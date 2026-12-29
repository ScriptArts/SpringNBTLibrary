//! Minecraft Java版のセーブデータ1つ分と、その中の次元
//!
//! 26.1以降は構成が大きく変わっており、標準の3次元も`dimensions/<名前空間>/<パス>/`の下に並ぶ
//! それより前の構成も、`level.dat`のDataVersionで見分けて読み書きできる

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::anvil::{ChunkPos, RegionFileMode, RegionFolder};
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
        if !path.is_file() {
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
    /// 1つのチャンクやフォルダで失敗しても残りをすべて試し、最初のエラーを返す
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

        // 並べた順に、読んだ位置へ書き戻す
        for (key, chunk) in modified {
            // フォルダを開けなかった場合は書き戻せないので、印を残す
            if let Some(folder) = self.regions.as_mut() {
                let written = chunk
                    .to_nbt(&write_options)
                    .and_then(|nbt| folder.write_chunk_nbt(key.0, key.1, &nbt));

                // 印は、書けたあとに下ろす
                // 失敗したら次のflushでもう一度書く
                if written.is_ok() {
                    chunk.set_is_modified(false);
                }

                keep_first_error(&mut first_error, written);
            }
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
        if !path.is_dir() && !self.writable {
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
    pub fn open(directory: impl AsRef<Path>, mut options: WorldOpenOptions) -> Result<MinecraftWorld> {
        let directory = directory.as_ref().to_path_buf();

        if !directory.is_dir() {
            return Err(Error::new(
                ErrorCode::Io,
                format!("ワールドディレクトリが無い: {}", directory.display()),
            ));
        }

        let level_path = directory.join("level.dat");

        if !level_path.exists() {
            return Err(Error::new(
                ErrorCode::Io,
                format!("level.dat が無い: {}", level_path.display()),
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
        if !path.is_file() {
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
            if !self.layout.has_dimension(&self.directory, &normalized) {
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

        if !path.is_dir() {
            return Ok(found);
        }

        // <uuid>.datの名前部分がUUIDにあたる
        for entry in std::fs::read_dir(&path)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();

            // 拡張子は小文字の.datだけを対象にし、同じ名前のフォルダなどは除く
            if let Some(stripped) = name.strip_suffix(".dat") {
                // 通常のファイルだけを数える
                if entry.path().is_file() {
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
        if !path.is_file() {
            return Ok(None);
        }

        Ok(Some(read_file(&path, &NbtReadOptions::default())?.tag))
    }

    /// `level.dat`を書き戻す
    ///
    /// `level.dat`がおかしくなるとワールド全体が開けなくなるため、
    /// 一時ファイルへ書いて内容をディスクへ確実に書き出してから、既存の`level.dat`を`level.dat_old`へ退避し、最後に置き換える
    /// 失敗した場合は、作った一時ファイル`level.dat.tmp`を消してからエラーを返す
    pub fn save_level(&mut self) -> Result<()> {
        self.ensure_open()?;

        if !self.options.writable {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "読み取り専用で開いたワールドには書き込めない",
            ));
        }

        let path = self.directory.join("level.dat");
        let temporary = self.directory.join("level.dat.tmp");
        let backup = self.directory.join("level.dat_old");

        let encoded = write_bytes(&self.level.to_named_tag(), &NbtWriteOptions::default())?;

        // 作れなかった場合は、同じ名前のものがあっても自分で作っていないので消さない
        let mut file = std::fs::File::create(&temporary)?;
        // 置き換える前に、内容をディスクへ確実に書き出す
        let written = file.write_all(&encoded).and_then(|()| file.sync_all());
        // 名前を変えたり消したりする前に閉じる
        drop(file);

        let replaced = written.and_then(|()| {
            // 既存のlevel.datは、置き換える前にlevel.dat_oldへ退避する
            if path.exists() {
                std::fs::copy(&path, &backup)?;
            }

            std::fs::rename(&temporary, &path)
        });

        // 置き換えに至らなければ、作った一時ファイルを消す
        if let Err(error) = replaced {
            // 後始末の失敗で、元のエラーを隠さない
            let _ = std::fs::remove_file(&temporary);
            return Err(error.into());
        }

        Ok(())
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

/// 名前空間が省略されていたら`minecraft:`を補う
fn normalize_dimension_id(dimension_id: &str) -> String {
    if dimension_id.contains(':') {
        return dimension_id.to_string();
    }

    format!("minecraft:{dimension_id}")
}
