//! Minecraft Java版のセーブデータ1つ分と、その中の次元
//!
//! 26.1以降は構成が大きく変わっており、標準の3次元も`dimensions/<名前空間>/<パス>/`の下に並ぶ
//! それより前の構成も、`level.dat`のDataVersionで見分けて読み書きできる

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::anvil::files::{self, is_directory, is_regular_file, Disk, FileOps, Replacement};
use crate::anvil::{ChunkPos, RegionFileMode, RegionFolder, RegionPos};
use crate::error::{Error, ErrorCode, Result};
use crate::nbt::tag::NbtCompound;
use crate::nbt::{read_file, write_bytes, NamedTag, NbtReadOptions, NbtWriteOptions};

use super::block_state::{BlockState, IntoBlockState};
use super::chunk::{Chunk, ChunkReadOptions, ChunkWriteOptions};
use super::world_layout::WorldLayout;

/// ワールドを開くときの動作
#[derive(Debug, Default)]
pub struct WorldOpenOptions {
    /// 読み書きで開くか
    /// 既定は読み取り専用
    pub writable: bool,
    /// `session.lock`の確認を飛ばすか
    ///
    /// 標準ライブラリだけではファイルの排他ロックを扱えないため、Rust版はこの確認を行わない
    /// 他言語版とAPIを揃えるためにフィールドだけ用意してある
    ///
    /// Minecraftが起動中のワールドへ書き込むとデータがおかしくなるので、
    /// 起動していないことは呼び出し側で確かめること
    pub ignore_session_lock: bool,
    /// チャンク読み込みのオプション
    pub chunk_read: ChunkReadOptions,
    /// チャンク書き込みのオプション
    pub chunk_write: ChunkWriteOptions,
    /// ワールドの構成の世代を選ぶDataVersion
    ///
    /// `None`なら、`level.dat`のDataVersionで選ぶ
    /// 1519以上でなければならない
    /// そのワールドから読むすべてのチャンクの世代にも効き、`chunk_read.format_data_version`より優先する
    pub format_data_version: Option<i32>,
}

/// `level.dat`の内容
///
/// 26.1以降は大幅に軽量化されており、ゲームルールやワールド生成設定は`data/minecraft/`配下の個別ファイルへ分離されている
/// それより前は、`level.dat`の中に入っている
///
/// スポーン地点・難易度・ハードコアの取得子は、構成の世代ごとのキーを読む
#[derive(Debug, Clone)]
pub struct LevelData {
    root_name: String,
    raw: NbtCompound,
    layout: &'static WorldLayout,
}

impl LevelData {
    /// ルートのNBT
    /// `Data`を含む
    pub fn raw(&self) -> &NbtCompound {
        &self.raw
    }

    /// `Data`の中身
    /// 実際の設定はここに入っている
    pub fn data(&self) -> Result<&NbtCompound> {
        self.raw.get_compound("Data")
    }

    /// チャンク構造のバージョン
    pub fn data_version(&self) -> Result<i32> {
        self.data()?.get_int("DataVersion")
    }

    /// ワールド名
    pub fn level_name(&self) -> Result<&str> {
        self.data()?.get_string("LevelName")
    }

    /// ワールドの経過時間（tick）
    pub fn time(&self) -> Result<i64> {
        self.data()?.get_long("Time")
    }

    /// ゲームモード
    /// 0=サバイバル 1=クリエイティブ 2=アドベンチャー 3=スペクテイター
    pub fn game_type(&self) -> Result<i32> {
        self.data()?.get_int("GameType")
    }

    /// スポーン地点の`[x, y, z]`
    pub fn spawn_pos(&self) -> Result<Vec<i32>> {
        self.layout.spawn_pos(self.data()?)
    }

    /// スポーン地点の次元ID
    ///
    /// `Data.spawn`が無い`level.dat`（1.21.8まで）でだけ`UnsupportedFeature`になる
    pub fn spawn_dimension(&self) -> Result<&str> {
        self.layout.spawn_dimension(self.data()?)
    }

    /// 難易度（`normal`など）
    ///
    /// 26.1より前の数値は、0 `peaceful` 1 `easy` 2 `normal` 3 `hard`に直す
    pub fn difficulty(&self) -> Result<&str> {
        self.layout.difficulty(self.data()?)
    }

    /// ハードコアか
    pub fn is_hardcore(&self) -> Result<bool> {
        self.layout.is_hardcore(self.data()?)
    }

    /// バージョン名（`26.3`など）
    pub fn version_name(&self) -> Result<&str> {
        self.data()?.get_compound("Version")?.get_string("Name")
    }

    /// 書き出し用の[`NamedTag`]を作る
    pub fn to_named_tag(&self) -> NamedTag {
        NamedTag::new(self.root_name.clone(), self.raw.clone())
    }
}

/// ワールド内の次元1つ分
/// `region/` `entities/` `poi/`をまとめて扱う
///
/// ブロックの取得・設定は**絶対ワールド座標**で行い、リージョン・チャンク・セクションの解決は内部で済ませる
pub struct Dimension {
    id: String,
    directory: PathBuf,
    writable: bool,
    chunk_read: ChunkReadOptions,
    warning: Option<SharedWarning>,
    chunk_write: ChunkWriteOptions,
    layout: &'static WorldLayout,
    regions: Option<RegionFolder>,
    entities: Option<RegionFolder>,
    poi: Option<RegionFolder>,
    chunk_cache: HashMap<(i32, i32), Chunk>,
    closed: bool,
}

impl Dimension {
    /// オーバーワールドの次元ID
    pub const OVERWORLD: &'static str = "minecraft:overworld";

    /// ネザーの次元ID
    pub const THE_NETHER: &'static str = "minecraft:the_nether";

    /// エンドの次元ID
    pub const THE_END: &'static str = "minecraft:the_end";

    fn new(
        id: String,
        directory: PathBuf,
        options: &WorldOpenOptions,
        warning: Option<SharedWarning>,
        layout: &'static WorldLayout,
    ) -> Dimension {
        Dimension {
            id,
            directory,
            writable: options.writable,
            chunk_read: ChunkReadOptions {
                on_version_mismatch: options.chunk_read.on_version_mismatch,
                on_warning: None,
                lenient_bit_storage: options.chunk_read.lenient_bit_storage,
                format_data_version: options.chunk_read.format_data_version,
            },
            warning,
            chunk_write: options.chunk_write,
            layout,
            regions: None,
            entities: None,
            poi: None,
            chunk_cache: HashMap::new(),
            closed: false,
        }
    }

    /// 次元ID（`minecraft:overworld`など）
    pub fn id(&self) -> &str {
        &self.id
    }

    /// この次元のディレクトリ
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// 地形のリージョンフォルダ
    /// 無ければ`None`
    pub fn region_folder(&mut self) -> Result<Option<&mut RegionFolder>> {
        self.ensure_open()?;

        if self.regions.is_none() {
            self.regions = self.open_folder("region")?;
        }

        Ok(self.regions.as_mut())
    }

    /// エンティティのリージョンフォルダ
    /// 無ければ`None`
    pub fn entity_folder(&mut self) -> Result<Option<&mut RegionFolder>> {
        self.ensure_open()?;

        if self.entities.is_none() {
            self.entities = self.open_folder("entities")?;
        }

        Ok(self.entities.as_mut())
    }

    /// POIのリージョンフォルダ
    /// 無ければ`None`
    pub fn poi_folder(&mut self) -> Result<Option<&mut RegionFolder>> {
        self.ensure_open()?;

        if self.poi.is_none() {
            self.poi = self.open_folder("poi")?;
        }

        Ok(self.poi.as_mut())
    }

    /// `data/minecraft/<name>.dat`を読む
    /// 存在しなければ`None`
    ///
    /// 次元ごとの`world_border` / `raids` / `chunk_tickets`などが入る
    /// 26.1より前は`data/<name>.dat`を読む
    pub fn data_file(&self, name: &str) -> Result<Option<NbtCompound>> {
        self.ensure_open()?;
        let path = self.layout.data_file_path(&self.directory, name);

        // 通常のファイルでなければ、無いものとする
        if !is_regular_file(&path)? {
            return Ok(None);
        }

        Ok(Some(read_file(&path, &NbtReadOptions::default())?.tag))
    }

    /// この次元に存在する全チャンクの座標を返す
    pub fn chunk_positions(&mut self) -> Result<Vec<ChunkPos>> {
        match self.region_folder()? {
            Some(folder) => folder.chunk_positions(),
            None => Ok(Vec::new()),
        }
    }

    /// チャンクを読む
    /// 読み込んだチャンクはキャッシュされ、次回は同じインスタンスへの参照が返る
    pub fn chunk(&mut self, chunk_x: i32, chunk_z: i32) -> Result<Option<&Chunk>> {
        self.ensure_open()?;
        let key = (chunk_x, chunk_z);

        if !self.chunk_cache.contains_key(&key) {
            let nbt = match self.region_folder()? {
                Some(folder) => folder.read_chunk(chunk_x, chunk_z)?,
                None => None,
            };

            let nbt = match nbt {
                Some(value) => value,
                None => return Ok(None),
            };

            // 警告の通知先は、ワールドを開いたときに渡されたものを使う
            let options = ChunkReadOptions {
                on_version_mismatch: self.chunk_read.on_version_mismatch,
                on_warning: forward_warning(&self.warning),
                lenient_bit_storage: self.chunk_read.lenient_bit_storage,
                format_data_version: self.chunk_read.format_data_version,
            };
            let mut chunk = Chunk::from_nbt(nbt, &options)?;
            chunk.read_position = Some(key);
            self.chunk_cache.insert(key, chunk);
        }

        Ok(self.chunk_cache.get(&key))
    }

    /// チャンクへの可変参照を得る
    pub fn chunk_mut(&mut self, chunk_x: i32, chunk_z: i32) -> Result<Option<&mut Chunk>> {
        self.chunk(chunk_x, chunk_z)?;
        Ok(self.chunk_cache.get_mut(&(chunk_x, chunk_z)))
    }

    /// チャンクをリージョンへ書き戻す
    ///
    /// `flush`を待たずに反映したいときに使う
    /// [`Dimension::chunk`]で読んだチャンクの複製は読んだ位置へ、ほかのチャンクはxPosとzPosの位置へ書く
    /// 渡したチャンクはキャッシュに置かず、変更の印も下ろさない
    /// 書いた位置のキャッシュは外すので、次の[`Dimension::chunk`]はリージョンから読み直す
    ///
    /// 同じ位置のキャッシュに未保存の変更があれば[`ErrorCode::InvalidArgument`]を返す
    pub fn save_chunk(&mut self, chunk: &Chunk) -> Result<()> {
        self.ensure_open()?;

        // 読み取り専用で開いた次元には書き込めない
        if !self.writable {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "読み取り専用で開いた次元には書き込めない",
            ));
        }

        // 地形のフォルダが無ければ書き込めない
        if self.region_folder()?.is_none() {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "region/ が無い次元には書き込めない",
            ));
        }

        // 次元が読んだチャンクは読んだ位置へ、ほかはチャンクが持つ座標へ書く
        let target = match chunk.read_position {
            Some(position) => position,
            None => (chunk.x()?, chunk.z()?),
        };

        // 別のチャンクに未保存の変更があれば、上書きで失わないようエラーにする
        if self.chunk_cache.get(&target).is_some_and(Chunk::is_modified) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!(
                    "チャンク ({}, {}) には未保存の変更がある。先にflushすること",
                    target.0, target.1
                ),
            ));
        }

        let nbt = chunk.to_nbt(&self.chunk_write)?;

        // 有無は上で確かめたので、フォルダがあれば書く
        if let Some(folder) = self.region_folder()? {
            folder.write_chunk_nbt(target.0, target.1, &nbt)?;
        }

        // 書いた位置のキャッシュは古い内容なので外す
        // 書けなかった場合はここまで来ないので、キャッシュは残る
        self.chunk_cache.remove(&target);
        Ok(())
    }

    /// 絶対座標でブロックを取得する
    /// チャンクが無ければ`None`
    pub fn get_block(&mut self, x: i32, y: i32, z: i32) -> Result<Option<BlockState>> {
        match self.chunk(x >> 4, z >> 4)? {
            Some(chunk) => chunk.get_block(x & 15, y, z & 15),
            None => Ok(None),
        }
    }

    /// 絶対座標でブロックを設定する
    ///
    /// `&BlockState`のほか、`"minecraft:oak_stairs[facing=north]"`の形の文字列でも指定できる
    ///
    /// 変更したチャンクには印が付き、[`Dimension::flush`]でまとめて書き戻される
    /// 本ライブラリはチャンクを新規生成しないので、チャンクが存在しない座標はエラーになる
    /// ブロックやプロパティの名前、値がMUTF-8で65535バイトを超える場合は[`ErrorCode::InvalidArgument`]
    pub fn set_block<S>(&mut self, x: i32, y: i32, z: i32, state: &S) -> Result<()>
    where
        S: IntoBlockState + ?Sized,
    {
        self.ensure_writable()?;
        let chunk_x = x >> 4;
        let chunk_z = z >> 4;

        match self.chunk_mut(chunk_x, chunk_z)? {
            Some(chunk) => chunk.set_block(x & 15, y, z & 15, state)?,
            None => {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "チャンク ({chunk_x}, {chunk_z}) が存在しない。\
                         本ライブラリはチャンクを生成しない"
                    ),
                ))
            }
        }

        Ok(())
    }

    /// 絶対座標でバイオームを取得する
    /// 26.4以降の形式は1ブロックごと、26.3までの形式は4×4×4の単位
    pub fn get_biome(&mut self, x: i32, y: i32, z: i32) -> Result<Option<String>> {
        match self.chunk(x >> 4, z >> 4)? {
            Some(chunk) => chunk.get_biome(x & 15, y, z & 15),
            None => Ok(None),
        }
    }

    /// 絶対座標でバイオームを設定する
    /// 26.4以降の形式は1ブロックごと、26.3までの形式は4×4×4の単位
    ///
    /// バイオーム名がMUTF-8で65535バイトを超える場合は[`ErrorCode::InvalidArgument`]
    pub fn set_biome(&mut self, x: i32, y: i32, z: i32, biome: &str) -> Result<()> {
        self.ensure_writable()?;
        let chunk_x = x >> 4;
        let chunk_z = z >> 4;

        match self.chunk_mut(chunk_x, chunk_z)? {
            Some(chunk) => chunk.set_biome(x & 15, y, z & 15, biome)?,
            None => {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "チャンク ({chunk_x}, {chunk_z}) が存在しない。\
                         本ライブラリはチャンクを生成しない"
                    ),
                ))
            }
        }

        Ok(())
    }

    /// 変更したチャンクをすべて書き戻し、リージョンをディスクへ反映する
    ///
    /// 1つのチャンクやフォルダで失敗しても残りを試し、最初のエラーを返す
    /// 開けないか書き込めないリージョンは、残りのチャンクを飛ばして次のリージョンへ進む
    /// 書けなかったチャンクの変更の印は残る
    pub fn flush(&mut self) -> Result<()> {
        self.ensure_open()?;

        if !self.writable {
            return Ok(());
        }

        let write_options = self.chunk_write;
        let mut first_error = None;

        // 書き戻すチャンクがあるときだけ、地形のフォルダを開く
        if self.chunk_cache.values().any(Chunk::is_modified) {
            // 開けなくても、ほかのフォルダは書き出す
            if let Err(error) = self.region_folder() {
                first_error = Some(error);
            }
        }

        // 印の立っているチャンクだけを、リージョンごとにまとまる順に並べる
        // ばらばらの順では、開いておけるリージョンの数を超えると同じリージョンを何度も書き出す
        let mut modified: Vec<(&(i32, i32), &mut Chunk)> =
            self.chunk_cache.iter_mut().filter(|(_, chunk)| chunk.is_modified()).collect();
        // リージョンのz、x、チャンクのz、xの順に比べる
        modified.sort_unstable_by_key(|(key, _)| {
            let region = ChunkPos::new(key.0, key.1).region();
            (region.z, region.x, key.1, key.0)
        });

        // フォルダを開けなかった場合は書き戻せないので、印を残す
        if let Some(folder) = self.regions.as_mut() {
            write_back(modified, folder, &write_options, &mut first_error);
        }

        // 開いているフォルダは、失敗があってもすべて書き出す
        for folder in [&mut self.regions, &mut self.entities, &mut self.poi]
            .into_iter()
            .flatten()
        {
            keep_first_error(&mut first_error, folder.flush());
        }

        // 失敗があれば、最初のエラーを返す
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// 変更を書き戻してから閉じる
    ///
    /// 書き戻しやフォルダを閉じる処理が失敗しても残りをすべて試し、最初のエラーを返す
    /// 失敗した次元は閉じた扱いにならないので、もう一度呼べばやり直せる
    pub fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }

        let mut first_error = None;

        // 書き込みモードなら、閉じる前に変更を反映する
        if self.writable {
            keep_first_error(&mut first_error, self.flush());
        }

        // 開いているフォルダは、失敗があってもすべて閉じる
        for slot in [&mut self.regions, &mut self.entities, &mut self.poi] {
            // 開いていないフォルダは飛ばす
            if let Some(folder) = slot {
                let result = folder.close();

                // 閉じ終わったフォルダは外し、やり直しで必要になれば開き直す
                if result.is_ok() {
                    *slot = None;
                }

                keep_first_error(&mut first_error, result);
            }
        }

        // 失敗があれば、閉じた扱いにせずに返す
        if let Some(error) = first_error {
            return Err(error);
        }

        self.chunk_cache.clear();
        self.closed = true;
        Ok(())
    }

    /// フォルダを開く
    /// 存在しなければ`None`
    fn open_folder(&self, name: &str) -> Result<Option<RegionFolder>> {
        let path = self.directory.join(name);

        // 生成されていない次元にはディレクトリ自体が無い
        if !is_directory(&path)? && !self.writable {
            return Ok(None);
        }

        let mode = if self.writable {
            RegionFileMode::ReadWrite
        } else {
            RegionFileMode::ReadOnly
        };

        Ok(Some(RegionFolder::open(&path, mode)?))
    }

    fn ensure_writable(&self) -> Result<()> {
        if !self.writable {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "読み取り専用で開いたワールドには書き込めない",
            ));
        }

        Ok(())
    }

    fn ensure_open(&self) -> Result<()> {
        if self.closed {
            return Err(Error::new(ErrorCode::InvalidArgument, "既に閉じられた次元"));
        }

        Ok(())
    }
}

/// チャンクの書き戻し先
/// テストでは呼ばれた順を記録するものへ差し替える
trait ChunkSink {
    /// リージョンを開き、内容を変えられる状態にする
    fn prepare(&mut self, position: RegionPos) -> Result<()>;

    /// チャンクを書き込む
    fn write(&mut self, chunk_x: i32, chunk_z: i32, nbt: &NbtCompound) -> Result<()>;
}

impl ChunkSink for RegionFolder {
    fn prepare(&mut self, position: RegionPos) -> Result<()> {
        self.changeable_region(position).map(drop)
    }

    fn write(&mut self, chunk_x: i32, chunk_z: i32, nbt: &NbtCompound) -> Result<()> {
        self.write_chunk_nbt(chunk_x, chunk_z, nbt)
    }
}

/// リージョンごとにまとめて並べたチャンクを、順に書き戻す
/// 書けたチャンクは変更の印を下ろし、書けなかったチャンクの印は残す
///
/// リージョンを開けないか書き込めないと分かったら、そのリージョンの残りのチャンクは試さない
/// 同じ失敗を、チャンクの数だけ繰り返さないため
fn write_back(
    modified: Vec<(&(i32, i32), &mut Chunk)>,
    sink: &mut dyn ChunkSink,
    options: &ChunkWriteOptions,
    first_error: &mut Option<Error>,
) {
    // 開けないか書き込めないと分かったリージョン
    // 同じリージョンのチャンクは続けて並んでいるので、1つ覚えれば足りる
    let mut unwritable = None;

    // 並べた順に、読んだ位置へ書き戻す
    for (key, chunk) in modified {
        let position = ChunkPos::new(key.0, key.1).region();

        // 書けないリージョンのチャンクは、印を残して飛ばす
        if unwritable == Some(position) {
            continue;
        }

        // このチャンクだけの失敗なら、同じリージョンの残りを続ける
        let nbt = match chunk.to_nbt(options) {
            Ok(nbt) => nbt,
            Err(error) => {
                keep_first_error(first_error, Err(error));
                continue;
            }
        };

        // リージョンの失敗なら、残りのチャンクも書けない
        if let Err(error) = sink.prepare(position) {
            keep_first_error(first_error, Err(error));
            unwritable = Some(position);
            continue;
        }

        let written = sink.write(key.0, key.1, &nbt);

        // 印は書けたあとに下ろす
        // 失敗したら次のflushでもう一度書く
        if written.is_ok() {
            chunk.set_is_modified(false);
        }

        keep_first_error(first_error, written);
    }
}

/// 残りの処理を続けられるように、最初のエラーだけを覚えておく
fn keep_first_error(first_error: &mut Option<Error>, result: Result<()>) {
    // 覚えるのは失敗した場合だけ
    if let Err(error) = result {
        // 2つ目からのエラーは捨てる
        if first_error.is_none() {
            *first_error = Some(error);
        }
    }
}

/// 全次元で共有する警告の通知先
type SharedWarning = Rc<dyn Fn(&str)>;

/// 共有している警告の通知先を、チャンク読み込みのオプションへ渡せる形にする
///
/// [`ChunkReadOptions`]の通知先は`Box`で持つので複製できない
/// 次元ごと・チャンクごとに渡すため、`Rc`で共有したものを包み直す
fn forward_warning(shared: &Option<SharedWarning>) -> Option<Box<dyn Fn(&str)>> {
    match shared {
        Some(callback) => {
            let callback = Rc::clone(callback);
            Some(Box::new(move |message: &str| callback(message)))
        }
        None => None,
    }
}

/// Minecraft Java版のセーブデータ1つ分
pub struct MinecraftWorld {
    directory: PathBuf,
    options: WorldOpenOptions,
    warning: Option<SharedWarning>,
    layout: &'static WorldLayout,
    level: LevelData,
    dimensions: HashMap<String, Dimension>,
    closed: bool,
}

impl MinecraftWorld {
    /// ワールドを開く
    ///
    /// `format_data_version`が1519未満なら`InvalidArgument`
    /// `level.dat`が無い場合と、通常のファイルでない場合は`Io`
    pub fn open(directory: impl AsRef<Path>, mut options: WorldOpenOptions) -> Result<MinecraftWorld> {
        let directory = directory.as_ref().to_path_buf();

        if !directory.is_dir() {
            return Err(Error::new(
                ErrorCode::Io,
                format!("ワールドディレクトリが無い: {}", directory.display()),
            ));
        }

        let level_path = directory.join("level.dat");

        // FIFOは開くと止まり、デバイスは空に読めることがあるので、通常のファイルだけを読む
        if !is_regular_file(&level_path)? {
            return Err(Error::new(
                ErrorCode::Io,
                format!("level.dat が無いか、通常のファイルでない: {}", level_path.display()),
            ));
        }

        let named = read_file(&level_path, &NbtReadOptions::default())?;
        let layout = WorldLayout::detect(named.tag.get_compound("Data")?, options.format_data_version)?;

        // ワールドで世代を指定されていれば、チャンクの読み込みにも同じ指定を使う
        if options.format_data_version.is_some() {
            options.chunk_read.format_data_version = options.format_data_version;
        }

        // 警告の通知先は全次元で使うので、複製できる形にして持っておく
        let warning = options.chunk_read.on_warning.take().map(Rc::from);

        Ok(MinecraftWorld {
            directory,
            options,
            warning,
            layout,
            level: LevelData { root_name: named.name, raw: named.tag, layout },
            dimensions: HashMap::new(),
            closed: false,
        })
    }

    /// ワールドディレクトリのパス
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// `level.dat`の内容
    pub fn level(&self) -> &LevelData {
        &self.level
    }

    /// `data/minecraft/<name>.dat`を読む
    /// 存在しなければ`None`
    ///
    /// 26.1以降は`game_rules` / `weather` / `world_gen_settings`などがこの形で`level.dat`から分離されている
    /// 26.1より前は`data/<name>.dat`を読む
    pub fn data_file(&self, name: &str) -> Result<Option<NbtCompound>> {
        self.ensure_open()?;
        let path = self.layout.data_file_path(&self.directory, name);

        // 通常のファイルでなければ、無いものとする
        if !is_regular_file(&path)? {
            return Ok(None);
        }

        Ok(Some(read_file(&path, &NbtReadOptions::default())?.tag))
    }

    /// 存在する次元のIDを返す
    /// 26.1より前は標準の3次元を固定の順で先に並べ、データパックの次元を`dimensions/`から探す
    pub fn dimension_ids(&self) -> Result<Vec<String>> {
        self.ensure_open()?;
        self.layout.dimension_ids(&self.directory)
    }

    /// 次元を得る
    /// ディレクトリが無ければ`None`
    pub fn dimension(&mut self, dimension_id: &str) -> Result<Option<&mut Dimension>> {
        self.ensure_open()?;
        let normalized = normalize_dimension_id(dimension_id);
        // 閉じられた次元は使えないので、開き直す
        let reusable = self.dimensions.get(&normalized).is_some_and(|dimension| !dimension.closed);

        if !reusable {
            // 存在しない次元は`None`のまま
            if !self.layout.has_dimension(&self.directory, &normalized)? {
                return Ok(None);
            }

            let path = self.layout.dimension_directory(&self.directory, &normalized);
            let opened = Dimension::new(
                normalized.clone(),
                path,
                &self.options,
                self.warning.clone(),
                self.layout,
            );
            self.dimensions.insert(normalized.clone(), opened);
        }

        Ok(self.dimensions.get_mut(&normalized))
    }

    /// プレイヤーのUUID一覧
    pub fn player_ids(&self) -> Result<Vec<String>> {
        self.ensure_open()?;
        let path = self.layout.player_directory(&self.directory);
        let mut found = Vec::new();

        // フォルダが無ければ、プレイヤーはいない
        if !is_directory(&path)? {
            return Ok(found);
        }

        // <uuid>.datの名前部分がUUIDにあたる
        for entry in std::fs::read_dir(&path)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();

            // 拡張子は小文字の.datだけを対象にし、同じ名前のフォルダなどは除く
            if let Some(stripped) = name.strip_suffix(".dat") {
                // 通常のファイルだけを数える
                if is_regular_file(&entry.path())? {
                    found.push(stripped.to_string());
                }
            }
        }

        found.sort();
        Ok(found)
    }

    /// プレイヤーデータを読む
    /// 存在しなければ`None`
    pub fn player(&self, uuid: &str) -> Result<Option<NbtCompound>> {
        self.ensure_open()?;
        let path = self.layout.player_directory(&self.directory).join(format!("{uuid}.dat"));

        // 通常のファイルでなければ、無いものとする
        if !is_regular_file(&path)? {
            return Ok(None);
        }

        Ok(Some(read_file(&path, &NbtReadOptions::default())?.tag))
    }

    /// `level.dat`を書き戻す
    ///
    /// `level.dat`がおかしくなるとワールド全体が開けなくなるため、リージョンファイルと同じ手順で置き換える
    /// 今の`level.dat`の内容と新しい内容を一時ファイルに書いてから、`level.dat_old`、`level.dat`の順に名前を変える
    /// 書き込み禁止のファイルでも、2つとも置き換える
    /// シンボリックリンクはリンクを残し、リンク先を置き換える
    ///
    /// 書き出せない場合と、`level.dat`か`level.dat_old`がフォルダの場合は[`ErrorCode::Io`]を返す
    /// 失敗した場合は、作った一時ファイルを消す
    pub fn save_level(&mut self) -> Result<()> {
        self.save_level_with(&Disk)
    }

    /// ファイル操作を指定して`level.dat`を書き戻す
    fn save_level_with(&mut self, ops: &dyn FileOps) -> Result<()> {
        self.ensure_open()?;

        if !self.options.writable {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "読み取り専用で開いたワールドには書き込めない",
            ));
        }

        let path = self.directory.join("level.dat");
        let encoded = write_bytes(&self.level.to_named_tag(), &NbtWriteOptions::default())?;

        replace_level_files(&self.directory, &path, &encoded, ops).map_err(|error| {
            Error::with_source(
                ErrorCode::Io,
                format!("level.dat を書けない: {}", path.display()),
                error,
            )
        })
    }

    /// 開いている次元をすべて閉じる
    ///
    /// 1つの次元で失敗しても残りをすべて閉じ、最初のエラーを返す
    /// 失敗したワールドは閉じた扱いにならないので、もう一度呼べばやり直せる
    pub fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }

        let mut first_error = None;

        // 開いている次元をすべて閉じる
        // 前の呼び出しで閉じ終わった次元は、何もせずに戻る
        for dimension in self.dimensions.values_mut() {
            keep_first_error(&mut first_error, dimension.close());
        }

        // 失敗した次元があれば、閉じた扱いにせずに返す
        if let Some(error) = first_error {
            return Err(error);
        }

        self.dimensions.clear();
        self.closed = true;
        Ok(())
    }

    fn ensure_open(&self) -> Result<()> {
        if self.closed {
            return Err(Error::new(ErrorCode::InvalidArgument, "既に閉じられたワールド"));
        }

        Ok(())
    }
}

/// 今の`level.dat`を`level.dat_old`へ写し、`level.dat`を新しい内容へ置き換える
fn replace_level_files(
    directory: &Path,
    path: &Path,
    encoded: &[u8],
    ops: &dyn FileOps,
) -> Result<()> {
    // 何かを変える前に、2つとも置き換えられる場所かを確かめる
    let target = level_file_target(path)?;
    let backup = level_file_target(&directory.join("level.dat_old"))?;
    let mut previous = None;

    // 今のlevel.datがあれば、その内容を読んでおく
    // FIFOを開くと止まるので、通常のファイルだけを読む
    if is_regular_file(&target)? {
        previous = Some(std::fs::read(&target)?);
    }

    let mut writes = Vec::new();

    // level.dat_oldを先に置き換える
    if let Some(data) = &previous {
        // 新しく作るlevel.dat_oldが、写し元より緩い権限にならないようにする
        let attributes_from = Some(target.clone());
        writes.push(Replacement { path: backup, data, attributes_from });
    }

    writes.push(Replacement::new(target, encoded));
    files::replace(&writes, ops)
}

/// `level.dat`と`level.dat_old`で、実際に置き換えるファイルのパスを返す
/// リンクはたどる
/// フォルダは空でも置き換えない
fn level_file_target(path: &Path) -> Result<PathBuf> {
    let target = files::resolve_link(path)?;

    // level.dat_oldを書き換えない場合でもフォルダなら保存しないので、ここで断る
    if is_directory(&target)? {
        return Err(Error::new(
            ErrorCode::Io,
            format!("ディレクトリは置き換えられない: {}", target.display()),
        ));
    }

    Ok(target)
}

/// 名前空間が省略されていたら`minecraft:`を補う
fn normalize_dimension_id(dimension_id: &str) -> String {
    if dimension_id.contains(':') {
        return dimension_id.to_string();
    }

    format!("minecraft:{dimension_id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anvil::files::recording::Recorder;
    use crate::nbt::tag::NbtTag;
    use crate::nbt::write_file;

    /// level.datだけを持つワールドを、テストごとの一時フォルダに作る
    fn make_world(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("springnbt-level-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        let mut data = NbtCompound::new();
        data.set_int("DataVersion", 5023);
        let mut root = NbtCompound::new();
        root.set("Data", NbtTag::Compound(data));
        let named = NamedTag::new("", root);
        write_file(path.join("level.dat"), &named, &NbtWriteOptions::default()).unwrap();
        path
    }

    fn open_writable(directory: &Path) -> MinecraftWorld {
        let options = WorldOpenOptions { writable: true, ..WorldOpenOptions::default() };
        MinecraftWorld::open(directory, options).unwrap()
    }

    /// `level.dat`への最後の置き換えを失敗させ、指定すれば一時ファイルの削除も失敗させる
    struct FailingOps {
        remove_fails: bool,
    }

    impl FileOps for FailingOps {
        fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            // level.dat_oldの置き換えは成功させる
            if to.file_name() == Some("level.dat".as_ref()) {
                return Err(std::io::Error::other("置き換えに失敗させる"));
            }

            Disk.rename(from, to)
        }

        fn remove_file(&self, path: &Path) -> std::io::Result<()> {
            // 指定されたときだけ、後始末を失敗させる
            if self.remove_fails {
                return Err(std::io::Error::other("削除に失敗させる"));
            }

            Disk.remove_file(path)
        }
    }

    /// フォルダの直下にある名前の一覧
    fn names(directory: &Path) -> Vec<String> {
        let mut found: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        found.sort();
        found
    }

    /// エラーの文と、その原因の文をつなぐ
    fn with_causes(error: &Error) -> String {
        let mut text = error.to_string();
        let mut source = std::error::Error::source(error);

        // 原因が無くなるまでたどる
        while let Some(inner) = source {
            text.push_str(&format!(" / {inner}"));
            source = inner.source();
        }

        text
    }

    #[test]
    fn 最後の置き換えに失敗しても一時ファイルを残さない() {
        let work = make_world("last-rename");
        let mut world = open_writable(&work);
        let before = std::fs::read(work.join("level.dat")).unwrap();

        let error = world.save_level_with(&FailingOps { remove_fails: false }).unwrap_err();

        assert_eq!(ErrorCode::Io, error.code());
        assert_eq!(vec!["level.dat", "level.dat_old"], names(&work));
        assert_eq!(before, std::fs::read(work.join("level.dat")).unwrap());

        // 原因が無くなれば、同じワールドから保存できる
        world.save_level().unwrap();
        assert_eq!(vec!["level.dat", "level.dat_old"], names(&work));
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn 後始末に失敗しても元のエラーを返す() {
        let work = make_world("cleanup-failure");
        let mut world = open_writable(&work);

        let error = world.save_level_with(&FailingOps { remove_fails: true }).unwrap_err();

        assert_eq!(ErrorCode::Io, error.code());
        let text = with_causes(&error);
        assert!(text.contains("置き換えに失敗させる"), "{text}");
        assert!(!text.contains("削除に失敗させる"), "{text}");
        // 消せなかった一時ファイルが1つ残る
        assert_eq!(3, names(&work).len());
        std::fs::remove_dir_all(&work).unwrap();
    }

    /// 呼ばれた順を記録し、指定したリージョンと指定したチャンクで失敗する書き戻し先
    struct FakeSink {
        broken_region: RegionPos,
        broken_chunk: (i32, i32),
        calls: Vec<String>,
    }

    impl ChunkSink for FakeSink {
        fn prepare(&mut self, position: RegionPos) -> Result<()> {
            self.calls.push(format!("prepare {} {}", position.x, position.z));

            // 指定したリージョンは開けないことにする
            if position == self.broken_region {
                return Err(Error::new(ErrorCode::Io, "開けないリージョン"));
            }

            Ok(())
        }

        fn write(&mut self, chunk_x: i32, chunk_z: i32, _nbt: &NbtCompound) -> Result<()> {
            self.calls.push(format!("write {chunk_x} {chunk_z}"));

            // 指定したチャンクは書けないことにする
            if (chunk_x, chunk_z) == self.broken_chunk {
                return Err(Error::new(ErrorCode::LimitExceeded, "書けないチャンク"));
            }

            Ok(())
        }
    }

    /// 変更の印が立った、中身の無いチャンク
    fn modified_chunk(data_version: i32) -> Chunk {
        let mut nbt = NbtCompound::new();
        nbt.set_int("DataVersion", data_version);
        let options = ChunkReadOptions {
            on_version_mismatch: crate::world::VersionMismatchAction::Ignore,
            ..ChunkReadOptions::default()
        };
        let mut chunk = Chunk::from_nbt(nbt, &options).unwrap();
        chunk.set_is_modified(true);
        chunk
    }

    #[test]
    fn 書けないリージョンの残りは飛ばし_1つのチャンクの失敗では同じリージョンを続ける() {
        // リージョン(0, 0)は開けず、(1, 0)では真ん中のチャンクだけが書けない
        let keys = [(0, 0), (1, 0), (32, 0), (33, 0), (34, 0)];
        let mut chunks: Vec<Chunk> = keys.iter().map(|_| modified_chunk(5023)).collect();
        let mut sink = FakeSink {
            broken_region: RegionPos::new(0, 0),
            broken_chunk: (33, 0),
            calls: Vec::new(),
        };
        let mut first_error = None;
        let modified = keys.iter().zip(chunks.iter_mut()).collect();

        write_back(modified, &mut sink, &ChunkWriteOptions::default(), &mut first_error);

        assert_eq!(
            vec![
                "prepare 0 0",
                "prepare 1 0",
                "write 32 0",
                "prepare 1 0",
                "write 33 0",
                "prepare 1 0",
                "write 34 0",
            ],
            sink.calls
        );
        // 飛ばしたチャンクと書けなかったチャンクは、印が残る
        let marks: Vec<bool> = chunks.iter().map(Chunk::is_modified).collect();
        assert_eq!(vec![true, true, false, true, false], marks);
        assert_eq!(Some(ErrorCode::Io), first_error.map(|error| error.code()));
    }

    #[test]
    fn nbtにできないチャンクはリージョンを開かずに同じリージョンを続ける() {
        // 1.13より前のチャンクは書き戻せない
        let keys = [(0, 0), (1, 0)];
        let mut chunks = [modified_chunk(1400), modified_chunk(5023)];
        let mut sink = FakeSink {
            broken_region: RegionPos::new(9, 9),
            broken_chunk: (9, 9),
            calls: Vec::new(),
        };
        let mut first_error = None;
        let modified = keys.iter().zip(chunks.iter_mut()).collect();

        write_back(modified, &mut sink, &ChunkWriteOptions::default(), &mut first_error);

        assert_eq!(vec!["prepare 0 0", "write 1 0"], sink.calls);
        assert!(chunks[0].is_modified());
        assert!(!chunks[1].is_modified());
        let code = first_error.map(|error| error.code());
        assert_eq!(Some(ErrorCode::UnsupportedDataVersion), code);
    }

    /// Windowsで動いているものとして扱うファイル操作
    struct AsWindows;

    impl FileOps for AsWindows {
        fn is_windows(&self) -> bool {
            true
        }
    }

    #[test]
    fn windowsでは新しく作るlevel_dat_oldに読み取り専用の属性を付けない() {
        let work = make_world("read-only-backup");
        let mut world = open_writable(&work);
        let level = work.join("level.dat");
        let writable = std::fs::metadata(&level).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&level, read_only).unwrap();

        world.save_level_with(&AsWindows).unwrap();

        let backup = work.join("level.dat_old");
        assert!(!std::fs::metadata(&backup).unwrap().permissions().readonly());
        // level.datの属性はそのまま
        assert!(std::fs::metadata(&level).unwrap().permissions().readonly());

        // Windowsは読み取り専用のファイルを消せないので、戻してから片付ける
        std::fs::set_permissions(&level, writable).unwrap();
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn level_dat_oldを作ってからlevel_datを置き換えてフォルダを同期する() {
        let work = make_world("order");
        let mut world = open_writable(&work);
        let recorder = Recorder::new(&work);

        world.save_level_with(&recorder).unwrap();

        assert_eq!(
            vec!["rename level.dat_old", "rename level.dat", "sync "],
            *recorder.events.borrow()
        );
        std::fs::remove_dir_all(&work).unwrap();
    }
}
