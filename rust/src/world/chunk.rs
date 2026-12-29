//! チャンク1つ分
//! 地形の読み書きはここから行う
//!
//! 読んだNBTをそのまま保持し、書き戻すときに作り直すのはセクションだけにする
//! 未知のキーを落とさないので、将来の追加要素があってもデータをおかしくしない

use std::collections::BTreeMap;

use crate::error::{Error, ErrorCode, Result};
use crate::nbt::mutf8;
use crate::nbt::tag::{NbtCompound, NbtList, NbtString, NbtTag, TagType};
use crate::MIN_SUPPORTED_DATA_VERSION;

use super::block_state::{BlockState, IntoBlockState};
use super::chunk_format::{
    BiomeStorage, BlockStorage, ChunkFormat, DEFAULT_STATUS_KEY, FULL_STATUSES,
    OLDEST_FORMAT_DATA_VERSION, STATUS_KEYS,
};
use super::paletted_container::PalettedContainer;

/// セクション1つに入るブロック数
pub const BLOCKS_PER_SECTION: usize = 4096;

/// セクション1つに入るバイオームのエントリ数（26.3までの4×4×4単位）
///
/// 26.4以降は1ブロックごとに持つので[`BLOCKS_PER_SECTION`]と同じ数になる
pub const BIOMES_PER_SECTION: usize = 64;

/// 1.15から1.17までの形式で、チャンクの`Biomes`が持つ数値のバイオームIDの数（4×4×4単位で高さ256まで）
const BIOME_IDS_3D_LENGTH: usize = 1024;

/// 1.14までの形式で、チャンクの`Biomes`が持つ数値のバイオームIDの数（列ごと）
const BIOME_IDS_2D_LENGTH: usize = 256;

/// DataVersionの無いチャンクで、世代の指定も無いときの[`Chunk::format_data_version`]
const MISSING_DATA_VERSION: i32 = -1;

/// 1.17までの形式で、バイオームIDを持つ最も高いY座標
const BIOME_IDS_MAX_Y: i32 = 255;

/// 生成段階の名前空間
const MINECRAFT_NAMESPACE: &str = "minecraft:";

/// バイオームを決める生成段階（名前空間を外した形）
const BIOMES_STATUS: &str = "biomes";

/// 付随データの要素が指定の絶対座標を指しているか
fn matches_position(entry: &NbtCompound, x: i64, y: i32, z: i64) -> bool {
    // 座標がそろっていないか、Intでない要素は、対象かどうか判断できないので触らない
    let entry_x = match entry.opt_int("x") {
        Ok(Some(value)) => value,
        _ => return false,
    };
    let entry_y = match entry.opt_int("y") {
        Ok(Some(value)) => value,
        _ => return false,
    };
    let entry_z = match entry.opt_int("z") {
        Ok(Some(value)) => value,
        _ => return false,
    };

    i64::from(entry_x) == x && entry_y == y && i64::from(entry_z) == z
}

/// エラーや警告の文で、チャンクをDataVersionで言い表す
fn describe_chunk(data_version: Option<i32>) -> String {
    // 1.9より前のチャンクはDataVersionを持たない
    match data_version {
        Some(version) => format!("DataVersion {version}のチャンク"),
        None => "DataVersionの無いチャンク".to_string(),
    }
}

/// NBTの文字列に書ける長さを超えていれば[`ErrorCode::InvalidArgument`]
fn check_name_length(name: &str) -> Result<()> {
    // MUTF-8はUTF-8の2倍より長くならないので、短い名前は数えない
    if name.len() <= mutf8::MAX_BYTE_LENGTH / 2 {
        return Ok(());
    }

    let length = mutf8::byte_length(name);

    // NBTの文字列の長さは2バイトで書くので、65535が上限
    if length > mutf8::MAX_BYTE_LENGTH {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            format!("名前が長すぎる: MUTF-8で{length}バイト（上限{}）", mutf8::MAX_BYTE_LENGTH),
        ));
    }

    Ok(())
}

/// ブロックの名前とプロパティが、NBTに書ける長さかを確かめる
pub(super) fn check_state_lengths(state: &BlockState) -> Result<()> {
    check_name_length(state.name())?;

    // プロパティの名前と値も、それぞれ1つの文字列として書く
    for (key, value) in state.properties() {
        check_name_length(key)?;
        check_name_length(value)?;
    }

    Ok(())
}

/// ブロック状態を置くときに使うパレット要素を決める
///
/// 同じ状態の要素がパレットにあれば、キーやプロパティの並びが違ってもそれを使う
/// 無ければ世代の形式で作る
fn palette_entry_for(
    container: &PalettedContainer,
    state: &BlockState,
    data_version: i32,
) -> Result<NbtTag> {
    // 実データの{Properties, Name}の並びの要素も、状態として比べて使い回す
    for entry in container.palette() {
        // 状態が同じ要素が見つかれば、パレットを増やさずにそれを置く
        if &BlockState::from_nbt_for_data_version(entry, data_version)? == state {
            return Ok(entry.clone());
        }
    }

    state.to_nbt_for_data_version(data_version)
}

/// DataVersionが扱える形式より古いときの動作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionMismatchAction {
    /// 警告コールバックを呼んで続行する
    /// 既定
    Warn,
    /// [`ErrorCode::UnsupportedDataVersion`]の例外にする
    Error,
    /// 何もしない
    Ignore,
}

/// チャンク読み込みのオプション
pub struct ChunkReadOptions {
    /// DataVersionが扱える形式より古いときの動作
    pub on_version_mismatch: VersionMismatchAction,
    /// 警告の通知先
    /// `None`なら何もしない
    pub on_warning: Option<Box<dyn Fn(&str)>>,
    /// dataの長さが期待値と違うとき、長さからビット幅を逆算して読むか
    pub lenient_bit_storage: bool,
    /// チャンクの形式の世代を選ぶDataVersion
    ///
    /// `None`なら、チャンク自身のDataVersionで選ぶ
    /// 1519以上でなければならない
    /// 扱える形式の下限との比較には使わず、常にチャンク自身のDataVersionで比べる
    pub format_data_version: Option<i32>,
}

impl Default for ChunkReadOptions {
    fn default() -> Self {
        ChunkReadOptions {
            on_version_mismatch: VersionMismatchAction::Warn,
            on_warning: None,
            lenient_bit_storage: false,
            format_data_version: None,
        }
    }
}

impl std::fmt::Debug for ChunkReadOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChunkReadOptions")
            .field("on_version_mismatch", &self.on_version_mismatch)
            .field("lenient_bit_storage", &self.lenient_bit_storage)
            .field("format_data_version", &self.format_data_version)
            .finish()
    }
}

/// チャンク書き込みのオプション
#[derive(Debug, Clone, Copy, Default)]
pub struct ChunkWriteOptions {
    /// 扱える形式より古いDataVersionを持つチャンクの書き戻しを許すか
    ///
    /// 既定は`false`
    /// エラーを出さずに古いワールドを新形式で上書きし、
    /// 利用者が気づかないうちに使えなくすることを防ぐため
    pub allow_foreign_data_version: bool,
}

/// チャンクをY方向に16ブロックずつ区切った16×16×16の立方体
///
/// `BlockLight` / `SkyLight`などの解釈していないキーは元のNBTに残り、
/// 書き戻しでそのまま出力される
#[derive(Debug, Clone)]
pub struct ChunkSection {
    raw: NbtCompound,
    y: i32,
    block_states: Option<PalettedContainer>,
    biomes: Option<PalettedContainer>,
    /// ブロックの持ち方
    /// 書き戻すときに読んだときと同じキーへ書くため、覚えておく
    block_storage: BlockStorage,
    /// `block_states`を読んだときのキーの並び
    /// 書き戻しで同じ並びにするため、覚えておく
    block_states_keys: Option<Vec<String>>,
    /// `biomes`を読んだときのキーの並び
    biomes_keys: Option<Vec<String>>,
}

impl ChunkSection {
    /// セクションのY位置
    /// オーバーワールドは-5..20
    pub fn y(&self) -> i32 {
        self.y
    }

    /// ブロック状態
    /// 持たないセクション（光源専用）では`None`
    pub fn block_states(&self) -> Option<&PalettedContainer> {
        self.block_states.as_ref()
    }

    /// ブロック状態への可変参照
    pub fn block_states_mut(&mut self) -> Option<&mut PalettedContainer> {
        self.block_states.as_mut()
    }

    /// バイオーム
    /// 持たないセクションでは`None`
    pub fn biomes(&self) -> Option<&PalettedContainer> {
        self.biomes.as_ref()
    }

    /// バイオームへの可変参照
    pub fn biomes_mut(&mut self) -> Option<&mut PalettedContainer> {
        self.biomes.as_mut()
    }

    /// ブロック状態を持つか
    pub fn has_block_states(&self) -> bool {
        self.block_states.is_some()
    }

    /// バイオームを持つか
    pub fn has_biomes(&self) -> bool {
        self.biomes.is_some()
    }

    /// 元のNBT
    /// 解釈していないキーもここに残っている
    pub fn raw(&self) -> &NbtCompound {
        &self.raw
    }

    /// NBTからセクションを読む
    /// 1.18から26.3までの形式（`block_states`と、4×4×4単位の`biomes`）として読む
    /// 26.4以降のセクションは[`Chunk::from_nbt`]で読む
    pub fn from_nbt(nbt: &NbtCompound, options: &ChunkReadOptions) -> Result<ChunkSection> {
        ChunkSection::from_containers(nbt, options, BIOMES_PER_SECTION)
    }

    /// `block_states`と`biomes`を持つセクションを読む
    fn from_containers(
        nbt: &NbtCompound,
        options: &ChunkReadOptions,
        biome_count: usize,
    ) -> Result<ChunkSection> {
        let mut section = ChunkSection {
            raw: nbt.clone(),
            y: nbt.get_byte("Y")? as i32,
            block_states: None,
            biomes: None,
            block_storage: BlockStorage::Container,
            block_states_keys: None,
            biomes_keys: None,
        };

        // 光源専用のセクションはblock_statesを持たない
        if let Some(block_states) = nbt.opt_compound("block_states")? {
            section.block_states = Some(PalettedContainer::from_nbt(
                block_states,
                BLOCKS_PER_SECTION,
                4,
                options.lenient_bit_storage,
            )?);
            section.block_states_keys = Some(block_states.keys().map(String::from).collect());
        }

        // 光源だけを持つセクションにはバイオームが無い
        if let Some(biomes) = nbt.opt_compound("biomes")? {
            section.biomes = Some(PalettedContainer::from_nbt(
                biomes,
                biome_count,
                1,
                options.lenient_bit_storage,
            )?);
            section.biomes_keys = Some(biomes.keys().map(String::from).collect());
        }

        Ok(section)
    }

    /// 世代の持ち方に従ってNBTからセクションを読む
    pub(crate) fn from_nbt_for_format(
        nbt: &NbtCompound,
        options: &ChunkReadOptions,
        format: &ChunkFormat,
    ) -> Result<ChunkSection> {
        // 1.18以降の形式は、バイオームのエントリ数だけが世代で違う
        if format.block_storage == BlockStorage::Container {
            return ChunkSection::from_containers(nbt, options, biome_entry_count(format));
        }

        let mut section = ChunkSection {
            raw: nbt.clone(),
            y: nbt.get_byte("Y")? as i32,
            block_states: None,
            biomes: None,
            block_storage: format.block_storage,
            block_states_keys: None,
            biomes_keys: None,
        };

        let palette = nbt.opt_list("Palette")?;
        let block_states = nbt.opt_long_array("BlockStates")?;

        // Minecraftも両方がそろったセクションだけを読むので、
        // 片方しか無いセクション（光源だけを持つものなど）はブロックを持たない
        let (palette, block_states) = match (palette, block_states) {
            (Some(palette), Some(block_states)) => (palette, block_states),
            _ => return Ok(section),
        };

        let mut entries = Vec::with_capacity(palette.len());

        // 書き戻すときにCompoundのリストとして書くので、要素の型をここで確かめる
        for entry in palette.iter() {
            // Compound以外の要素は1.17までの形式に無い
            if !matches!(entry, NbtTag::Compound(_)) {
                return Err(Error::new(
                    ErrorCode::UnexpectedTagType,
                    format!(
                        "Paletteの要素がcompoundでない: {}",
                        entry.tag_type().as_str()
                    ),
                ));
            }

            entries.push(entry.clone());
        }

        // BlockStatesはパレットが1要素でも必ず書かれる
        section.block_states = Some(PalettedContainer::from_parts(
            entries,
            Some(block_states.to_vec()),
            BLOCKS_PER_SECTION,
            4,
            format.spanning_bit_storage,
            true,
            options.lenient_bit_storage,
        )?);
        Ok(section)
    }

    /// 持っているコンテナのどれかが書き換えられたか
    pub(crate) fn is_modified(&self) -> bool {
        self.block_states.iter().chain(self.biomes.iter()).any(PalettedContainer::is_modified)
    }

    /// コンテナの変更の印を下ろす
    pub(crate) fn clear_modified(&mut self) {
        // 持っているコンテナだけが印を持つ
        for container in self.block_states.iter_mut().chain(self.biomes.iter_mut()) {
            container.clear_modified();
        }
    }

    /// NBTへ書き戻す
    /// 解釈していないキーはそのまま残る
    /// 戻り値は元のNBTと何も共有しない複製
    pub fn to_nbt(&self) -> Result<NbtCompound> {
        let mut result = self.raw.clone();

        // 1.17までの形式は、セクションの直下のPaletteとBlockStatesへ書き戻す
        if self.block_storage == BlockStorage::SectionPalette {
            // ブロックを持たないセクションは元のまま残す
            if let Some(block_states) = &self.block_states {
                let (palette, data) = block_states.to_parts()?;
                let mut palette_tag = NbtList::with_element_type(TagType::Compound);

                // 要素は読んだときのまま並べる
                for entry in palette {
                    palette_tag.push(entry)?;
                }

                // dataが必ず書かれる持ち方なので、無ければ壊れた状態として扱う
                // 空の配列を書くと、元に無い形のBlockStatesを作ってしまう
                let data = match data {
                    Some(data) => data,
                    None => {
                        return Err(Error::new(
                            ErrorCode::MalformedData,
                            "BlockStatesを書くためのdataが無い",
                        ))
                    }
                };

                // 既存のキーへ書くので、キーの並びは読んだときのまま残る
                result.set("BlockStates", NbtTag::LongArray(data));
                result.set("Palette", NbtTag::List(palette_tag));
            }

            return Ok(result);
        }

        // 解釈したコンテナだけを書き戻す
        // 持たないキーは元のまま残す
        if let Some(block_states) = &self.block_states {
            write_container(
                &mut result,
                "block_states",
                block_states.to_nbt()?,
                self.block_states_keys.as_deref(),
            )?;
        }

        // 解釈したコンテナだけを書き戻す
        // 持たないキーは元のまま残す
        if let Some(biomes) = &self.biomes {
            write_container(&mut result, "biomes", biomes.to_nbt()?, self.biomes_keys.as_deref())?;
        }

        Ok(result)
    }

    /// 使われていないパレット要素を取り除く
    pub fn compact(&mut self) -> Result<()> {
        // 持っているコンテナだけを掃除する
        if let Some(block_states) = &mut self.block_states {
            block_states.compact()?;
        }

        // 持っているコンテナだけを掃除する
        if let Some(biomes) = &mut self.biomes {
            biomes.compact()?;
        }

        Ok(())
    }
}

/// チャンクの本体への可変参照
/// 1.17までの形式では`Level`の中、1.18以降はルートが本体
///
/// `Level`を複製せずに、その場で書き換えるために使う
fn body_mut(root: &mut NbtCompound) -> Result<&mut NbtCompound> {
    // Levelが無ければルートが本体
    if root.opt_compound("Level")?.is_none() {
        return Ok(root);
    }

    // 世代とLevelの有無は読み込みで突き合わせてあるので、Levelがあればその中が本体
    root.get_compound_mut("Level")
}

/// パレット付きコンテナを、読んだときのキーの並びを保ってセクションへ書き戻す
///
/// 読んだときにあったキーはその並びで置き、要らなくなった`data`は落とす
/// 読んだときに無かった`data`を足すときだけ、ライブラリの並び（`data`、`palette`の順）を先に置く
/// どちらの場合も、読んだときにあったほかのキーは残す
/// 並びは読んだときのキーで決めるので、何度書き戻しても同じ結果になる
fn write_container(
    section: &mut NbtCompound,
    key: &str,
    written: NbtCompound,
    read_keys: Option<&[String]>,
) -> Result<()> {
    // 読んだときにコンテナが無ければ、書き出した形をそのまま置く
    let (current, read_keys) = match (section.opt_compound(key)?, read_keys) {
        (Some(current), Some(read_keys)) => (current.clone(), read_keys),
        _ => {
            section.set(key, NbtTag::Compound(written));
            return Ok(());
        }
    };

    let mut order: Vec<String> = Vec::new();
    let read_has_data = read_keys.iter().any(|name| name == "data");
    // 読んだときに無かったdataを足すときだけ、ライブラリの並びを先に置く
    if written.contains_key("data") && !read_has_data {
        order.extend(written.keys().map(String::from));
    }

    // 読んだときの並びで、残すキーを後ろに続ける
    for name in read_keys {
        // 先に並べたキーは二度入れない
        if order.contains(name) {
            continue;
        }

        // 要らなくなったdataは落とす
        if name == "data" && !written.contains_key("data") {
            continue;
        }

        order.push(name.clone());
    }

    let mut result = NbtCompound::new();

    // 書き出した形にあるキーはその値で、ほかのキーは元の値で並べる
    for name in &order {
        // コンテナの中身は書き出した形の値にする
        if written.contains_key(name) {
            result.set(name.clone(), written.get(name)?.clone());
        } else {
            result.set(name.clone(), current.get(name)?.clone());
        }
    }

    section.set(key, NbtTag::Compound(result));
    Ok(())
}

/// チャンク1つ分
#[derive(Debug, Clone)]
pub struct Chunk {
    raw: NbtCompound,
    sections: BTreeMap<i32, ChunkSection>,
    /// セクションのYを読んだ順に並べたもの
    /// 書き戻しで読んだときと同じ並びにするため
    read_order: Vec<i32>,
    modified: bool,
    /// チャンクの形式の世代
    /// 引けなかったチャンクは`None`のままで、元のNBTだけを持つ
    format: Option<&'static ChunkFormat>,
    /// チャンクの形式の世代を選ぶのに使ったDataVersion
    /// 読み込みのオプションで指定していればその値、指定が無ければチャンク自身のDataVersion
    format_data_version: i32,
    /// 次元がこのチャンクを読んだ位置
    /// 次元を通さずに作ったチャンクは`None`
    pub(crate) read_position: Option<(i32, i32)>,
}

impl Chunk {
    /// チャンク構造のバージョン
    ///
    /// `DataVersion`の無いチャンク（1.9より前）ではエラーを返す
    pub fn data_version(&self) -> Result<i32> {
        self.raw.get_int("DataVersion")
    }

    /// チャンク自身のDataVersion
    /// 無ければ`None`
    fn own_data_version(&self) -> Result<Option<i32>> {
        self.raw.opt_int("DataVersion")
    }

    /// チャンクの形式の世代を選ぶのに使ったDataVersion
    ///
    /// 読み込みのオプションで指定していればその値、指定が無ければ[`Chunk::data_version`]
    /// [`Chunk::data_version`]が1519未満のチャンクでは、世代を選ばずに指定の値をそのまま返す
    /// `DataVersion`の無いチャンクで指定も無ければ-1
    pub fn format_data_version(&self) -> i32 {
        self.format_data_version
    }

    /// 絶対チャンクX座標
    pub fn x(&self) -> Result<i32> {
        self.body()?.get_int("xPos")
    }

    /// 絶対チャンクZ座標
    pub fn z(&self) -> Result<i32> {
        self.body()?.get_int("zPos")
    }

    /// 最下段セクションのY位置
    /// オーバーワールドは-4
    /// 1.17までの形式では0
    ///
    /// 元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]を返す
    pub fn min_section_y(&self) -> Result<i32> {
        let format = self.require_format()?;

        // 1.17までの形式はyPosを持たず、セクションは0段目から始まる
        if !format.has_y_pos {
            return Ok(0);
        }

        self.raw.get_int("yPos")
    }

    /// 生成段階（`minecraft:full`など）
    /// 1.19までは名前空間の無い`full`などで入る
    pub fn status(&self) -> Result<&str> {
        // 26.4以降はキーの名前が違う
        let key = match self.format {
            Some(format) => format.status_key,
            None => DEFAULT_STATUS_KEY,
        };

        self.body()?.get_string(key)
    }

    /// 生成が完了しているか
    /// ブロック改変の対象にしてよいのはこれだけ
    ///
    /// 1.14までの形式では、1.13の`postprocessed`と`fullchunk`も生成済みとみなす
    /// 26.4以降の形式では、古い形式から変換され、バイオームの計算だけが残るチャンクも生成済みとみなす
    /// 生成段階のキーが無いか文字列でないチャンク（1.13より前のものなど）は生成済みとみなさない
    pub fn is_fully_generated(&self) -> bool {
        // 1.13より前のチャンクなど、生成段階を文字列として読めないものは生成済みとみなさない
        let status = match self.status() {
            Ok(status) => status,
            Err(_) => return false,
        };

        // 生成済みとみなす値は世代で違う
        let full_statuses = match self.format {
            Some(format) => format.full_statuses,
            None => FULL_STATUSES,
        };

        // 名前空間の有無はバージョンで違うので、外してから比べる
        if full_statuses.contains(&strip_namespace(status)) {
            return true;
        }

        // 形の違うretrogenは、生成が終わっている根拠にしない
        self.awaits_only_biomes().unwrap_or(false)
    }

    /// 古い形式から変換され、バイオームの計算だけが残るチャンクか
    ///
    /// 「ワールドを最適化」などで26.4の形式へ変換すると、生成済みのチャンクも途中の段階に戻る
    /// ブロックは完成していて、Minecraftは読み込んだときにバイオームだけを計算する
    fn awaits_only_biomes(&self) -> Result<bool> {
        // 残りの生成段階を持たない世代では、途中の段階のチャンクはそのまま生成途中
        let (format, retrogen_key) = match self.format {
            Some(format) => match format.retrogen_key {
                Some(key) => (format, key),
                None => return Ok(false),
            },
            None => return Ok(false),
        };

        // retrogenを持たないチャンクはふつうの生成途中
        let retrogen = match self.body()?.opt_compound(retrogen_key)? {
            Some(retrogen) => retrogen,
            None => return Ok(false),
        };

        // 変換する前に生成済みだったチャンクだけを対象にする
        if !format.full_statuses.contains(&strip_namespace(retrogen.get_string("target_status")?)) {
            return Ok(false);
        }

        // バイオームのほかにもやり直す段階があれば、ブロックが変わりうる
        for entry in retrogen.get_list("statuses_to_rerun")?.iter() {
            let is_biomes = match entry {
                NbtTag::String(text) => text.as_str().map(strip_namespace) == Some(BIOMES_STATUS),
                _ => false,
            };

            // バイオームでない段階が1つでもあれば生成途中とみなす
            if !is_biomes {
                return Ok(false);
            }
        }

        Ok(true)
    }

    /// このチャンクに変更が加わったか
    ///
    /// ブロックやバイオームを書き換えると立つ
    /// セクションのコンテナを直接書き換えた場合も立つ
    /// [`Dimension::flush`](crate::world::Dimension::flush)は
    /// これが立っているチャンクだけを書き戻す
    ///
    /// [`Chunk::raw`]を直接いじった場合は立たないので、自分で[`Chunk::set_is_modified`]を呼ぶこと
    pub fn is_modified(&self) -> bool {
        // コンテナを直接書き換えた場合は、コンテナの側に印がある
        self.modified || self.sections.values().any(ChunkSection::is_modified)
    }

    /// 変更の印を付け外しする
    pub fn set_is_modified(&mut self, value: bool) {
        self.modified = value;

        // 下ろすときは、コンテナの印もあわせて下ろす
        if !value {
            // すべてのセクションの印を下ろす
            for section in self.sections.values_mut() {
                section.clear_modified();
            }
        }
    }

    /// 存在するセクションのY位置
    /// 昇順
    pub fn section_ys(&self) -> Vec<i32> {
        self.sections.keys().copied().collect()
    }

    /// 元のNBT
    /// 解釈していないキーもここに残っている
    pub fn raw(&self) -> &NbtCompound {
        &self.raw
    }

    /// NBTからチャンクを読む
    ///
    /// 形式の世代は、オプションで指定したDataVersionか、チャンク自身のDataVersionで選ぶ
    /// DataVersionが1519未満のチャンクは、指定があってもどの世代でも解釈せず、元のNBTだけを持つ
    ///
    /// 世代を選ぶDataVersionが1519未満なら[`ErrorCode::InvalidArgument`]、
    /// 選んだ世代とチャンクの構造が合わなければ[`ErrorCode::MalformedData`]を返す
    pub fn from_nbt(nbt: NbtCompound, options: &ChunkReadOptions) -> Result<Chunk> {
        // 1.13より前の形式は、どの世代の部品でも読めない
        if let Some(requested) = options.format_data_version {
            // 下限より古い値は指定として受け付けない
            if requested < OLDEST_FORMAT_DATA_VERSION {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "世代を選ぶDataVersionは{OLDEST_FORMAT_DATA_VERSION}以上でなければならない: {requested}"
                    ),
                ));
            }
        }

        let mut chunk = Chunk {
            raw: nbt,
            sections: BTreeMap::new(),
            read_order: Vec::new(),
            modified: false,
            format: None,
            format_data_version: 0,
            read_position: None,
        };
        chunk.check_data_version(options)?;
        let data_version = chunk.own_data_version()?;
        chunk.format_data_version = MISSING_DATA_VERSION;
        // DataVersionを持つチャンクは、指定が無ければそれで世代を選ぶ
        if let Some(version) = data_version {
            chunk.format_data_version = version;
        }

        // 指定があれば、チャンク自身のDataVersionの代わりにその値で世代を選ぶ
        if let Some(requested) = options.format_data_version {
            chunk.format_data_version = requested;
        }

        // 1.13より前のチャンクはブロックが数値IDで、どの世代で読んでも誤った値になる
        // DataVersionの無いチャンクは1.9より前のものなので、同じく解釈しない
        match data_version {
            Some(version) if version >= OLDEST_FORMAT_DATA_VERSION => {}
            _ => return Ok(chunk),
        }

        // 表に無い世代のチャンクは、解釈せずに元のNBTだけを持つ
        let format = match ChunkFormat::for_data_version(chunk.format_data_version) {
            Some(format) => format,
            None => return Ok(chunk),
        };

        chunk.format = Some(format);
        let has_level = chunk.raw.opt_compound("Level")?.is_some();

        // 選んだ世代と本体の包み方が食い違うなら、空のチャンクとして読み進めずにエラーにする
        if has_level != format.wrapped_in_level {
            return Err(Error::new(
                ErrorCode::MalformedData,
                format!(
                    "DataVersion {}で選んだ形式と、ルートのLevelの有無が合わない",
                    chunk.format_data_version
                ),
            ));
        }

        chunk.check_status_key(format)?;

        let section_list = match chunk.body()?.opt_list(format.sections_key)? {
            Some(list) => list.clone(),
            None => return Ok(chunk),
        };

        // 並び順に依存しないよう、Yから索引を作る
        for entry in section_list.iter() {
            let section_tag = match entry {
                NbtTag::Compound(compound) => compound,
                other => {
                    return Err(Error::new(
                        ErrorCode::UnexpectedTagType,
                        format!(
                            "sections の要素が compound でない: {}",
                            other.tag_type().as_str()
                        ),
                    ))
                }
            };

            // セクションのブロックの持ち方は世代で違う
            let section = ChunkSection::from_nbt_for_format(section_tag, options, format)?;

            // 書き戻しの並びのため、初めて出たYだけを読んだ順に覚える
            if !chunk.sections.contains_key(&section.y) {
                chunk.read_order.push(section.y);
            }

            chunk.sections.insert(section.y, section);
        }

        Ok(chunk)
    }

    /// 生成段階のキーが、選んだ世代のものか確かめる
    ///
    /// バイオームが1種類のセクションは`data`を持たず、26.3までと26.4以降の見分けがつかない
    /// 違う世代で読み進めると、バイオームを書き換えたときにMinecraftが読めない長さの`data`を書いてしまう
    ///
    /// ほかの世代の生成段階のキーだけを持つなら[`ErrorCode::MalformedData`]を返す
    fn check_status_key(&self, format: &ChunkFormat) -> Result<()> {
        let body = self.body()?;

        // 選んだ世代のキーがあれば、ほかのキーは解釈しない
        if body.contains_key(format.status_key) {
            return Ok(());
        }

        // どちらのキーも無いチャンクは、食い違いとはみなさない
        for key in STATUS_KEYS {
            // ほかの世代のキーがあれば、形式を取り違えている
            if body.contains_key(key) {
                return Err(Error::new(
                    ErrorCode::MalformedData,
                    format!(
                        "DataVersion {}で選んだ形式の生成段階のキーは{}だが、{key}を持つ",
                        self.format_data_version, format.status_key
                    ),
                ));
            }
        }

        Ok(())
    }

    /// DataVersionを検査し、オプションに従って警告またはエラーにする
    fn check_data_version(&self, options: &ChunkReadOptions) -> Result<()> {
        let version = self.own_data_version()?;

        // 形式が同じであれば、新しいバージョンでもそのまま読める
        if let Some(found) = version {
            // 下限に届いていれば何もしない
            if found >= MIN_SUPPORTED_DATA_VERSION {
                return Ok(());
            }
        }

        let message = format!(
            "{}はこのライブラリが扱う形式より古い（{MIN_SUPPORTED_DATA_VERSION}以降が対象）",
            describe_chunk(version)
        );

        if options.on_version_mismatch == VersionMismatchAction::Error {
            return Err(Error::new(ErrorCode::UnsupportedDataVersion, message));
        }

        // 警告として扱う設定のときだけ知らせる
        if options.on_version_mismatch == VersionMismatchAction::Warn {
            // 通知先が設定されているときだけ呼ぶ
            if let Some(callback) = &options.on_warning {
                callback(&message);
            }
        }

        Ok(())
    }

    /// NBTへ書き戻す
    /// 全セクションを読んだときの世代の形式で、読んだときの並びのまま書き戻し、他のキーはそのまま残す
    /// 戻り値は元のNBTと何も共有しない複製
    pub fn to_nbt(&self, options: &ChunkWriteOptions) -> Result<NbtCompound> {
        let version = self.own_data_version()?;
        let supported = match version {
            Some(found) => found >= MIN_SUPPORTED_DATA_VERSION,
            None => false,
        };

        // 形式の違う古いチャンクは、書き戻すと使えなくなりかねない
        if !supported && !options.allow_foreign_data_version {
            return Err(Error::new(
                ErrorCode::UnsupportedDataVersion,
                format!(
                    "{}は書き戻せない（{MIN_SUPPORTED_DATA_VERSION}以降が対象）。\
                     許可するなら ChunkWriteOptions.allow_foreign_data_version を立てること",
                    describe_chunk(version)
                ),
            ));
        }

        // DataVersionは読んだ値のまま残す
        // 書き換えると、そのワールドを開くゲーム側の判断を誤らせる
        let mut result = self.raw.clone();

        // 元のNBTだけを持つチャンクは、セクションも読んでいないのでそのまま返す
        let format = match self.format {
            Some(format) if !self.sections.is_empty() => format,
            _ => return Ok(result),
        };

        let mut section_list = NbtList::with_element_type(TagType::Compound);

        // 読んだときの並びで書き出す
        for section_y in &self.read_order {
            // 読んだYは必ずセクションの索引にある
            if let Some(section) = self.sections.get(section_y) {
                section_list.push(NbtTag::Compound(section.to_nbt()?))?;
            }
        }

        body_mut(&mut result)?.set(format.sections_key, NbtTag::List(section_list));
        Ok(result)
    }

    /// チャンクの本体
    /// 1.17までの形式では`Level`の中、1.18以降はルート
    fn body(&self) -> Result<&NbtCompound> {
        // 世代とLevelの有無は読み込みで突き合わせてあるので、Levelがあればその中が本体
        match self.raw.opt_compound("Level")? {
            Some(level) => Ok(level),
            None => Ok(&self.raw),
        }
    }

    /// チャンクの形式の世代を返す
    ///
    /// 世代を引けず、元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]を返す
    fn require_format(&self) -> Result<&'static ChunkFormat> {
        // 世代を引けなかったチャンクは、ブロックなどの場所が分からない
        match self.format {
            Some(format) => Ok(format),
            None => Err(Error::new(
                ErrorCode::UnsupportedDataVersion,
                format!(
                    "{}は形式を解釈せず元のNBTだけを持つので、この操作はできない",
                    describe_chunk(self.own_data_version()?)
                ),
            )),
        }
    }

    /// バイオームを名前で読み書きできる世代を返す
    ///
    /// 元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]、
    /// バイオームを数値のIDで持つ世代なら[`ErrorCode::UnsupportedFeature`]を返す
    fn require_named_biomes(&self) -> Result<&'static ChunkFormat> {
        let format = self.require_format()?;

        // 1.17まではバイオームを数値のIDで持ち、名前では読み書きできない
        if !has_named_biomes(format) {
            return Err(Error::new(
                ErrorCode::UnsupportedFeature,
                format!(
                    "DataVersion {}のチャンクはバイオームを数値のIDで持つ。get_biome_id / set_biome_idを使うこと",
                    self.format_data_version
                ),
            ));
        }

        Ok(format)
    }

    /// バイオームを数値のIDで読み書きできる世代を返す
    ///
    /// 元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]、
    /// バイオームを名前で持つ世代なら[`ErrorCode::UnsupportedFeature`]を返す
    fn require_biome_ids(&self) -> Result<&'static ChunkFormat> {
        let format = self.require_format()?;

        // 1.18以降はバイオームを名前で持ち、数値のIDでは読み書きできない
        if has_named_biomes(format) {
            return Err(Error::new(
                ErrorCode::UnsupportedFeature,
                format!(
                    "DataVersion {}のチャンクはバイオームを名前で持つ。get_biome / set_biomeを使うこと",
                    self.format_data_version
                ),
            ));
        }

        Ok(format)
    }

    /// Y位置からセクションを得る
    /// 無ければ`None`
    pub fn section(&self, section_y: i32) -> Option<&ChunkSection> {
        self.sections.get(&section_y)
    }

    /// Y位置からセクションへの可変参照を得る
    pub fn section_mut(&mut self, section_y: i32) -> Option<&mut ChunkSection> {
        self.sections.get_mut(&section_y)
    }

    /// ブロックを取得する
    /// XとZはチャンク内相対 (0..15)、Yは絶対座標
    ///
    /// 元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]を返す
    pub fn get_block(&self, x: i32, y: i32, z: i32) -> Result<Option<BlockState>> {
        let format = self.require_format()?;
        check_local_coordinates(x, z)?;

        let section = match self.section(y >> 4) {
            Some(section) if section.has_block_states() => section,
            _ => return Ok(None),
        };

        let entry = section.block_states().unwrap().get(block_index(x, y, z))?;

        // パレットの要素の形は世代で違うので、世代ごとに決めたDataVersionで読む
        Ok(Some(BlockState::from_nbt_for_data_version(
            entry,
            format.palette_data_version,
        )?))
    }

    /// ブロックを設定する
    ///
    /// `&BlockState`のほか、`"minecraft:oak_stairs[facing=north]"`の形の文字列でも指定できる
    ///
    /// 別の種類のブロックへ置き換えると不整合になる付随データ（`block_entities` /
    /// `block_ticks` / `fluid_ticks`のうち、その座標を指すもの）は同時に取り除く
    /// 同じ種類でプロパティだけを変えた場合は残す
    /// 1.17までの形式では、`Level`の中の`TileEntities` / `TileTicks` / `LiquidTicks`から取り除く
    /// パレットには、チャンクを読んだときの世代の形式で入れる
    ///
    /// ブロックやプロパティの名前、値がMUTF-8で65535バイトを超える場合は[`ErrorCode::InvalidArgument`]、
    /// 元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]を返す
    pub fn set_block<S>(&mut self, x: i32, y: i32, z: i32, state: &S) -> Result<()>
    where
        S: IntoBlockState + ?Sized,
    {
        // すでにBlockStateを持っているなら借りるだけで済ませる
        let borrowed = state.as_block_state()?;
        let state: &BlockState = &borrowed;
        let format = self.require_format()?;
        check_local_coordinates(x, z)?;
        // 書き出せない名前は、チャンクを変える前に断る
        check_state_lengths(state)?;
        let section_y = y >> 4;
        let index = block_index(x, y, z);

        // 同じ状態を置き直すだけなら、付随データを触る理由がない
        // プロパティの並び順に左右されないよう、NBTではなくBlockStateとして比べる
        let current = self.get_block(x, y, z)?;

        if current.as_ref() == Some(state) {
            return Ok(());
        }

        // セクションが無ければ、付随データを調べる前にエラーにする
        if !matches!(self.sections.get(&section_y), Some(section) if section.has_block_states()) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!(
                    "Y={y} を含むセクション（Y={section_y}）が無いか、ブロックを持たない。\
                     本ライブラリはセクションを新規生成しない"
                ),
            ));
        }

        // 同じ種類のブロックなら、中身やティックの予約はそのまま有効
        // 途中で失敗してチャンクが半端に変わらないよう、取り除いたあとのリストはブロックを置く前に作る
        let replaced = match &current {
            Some(current) => current.name() != state.name(),
            None => true,
        };
        let filtered = if replaced {
            self.without_block_data(format, x, y, z)?
        } else {
            Vec::new()
        };

        // 書き戻すときに読んだときと同じ形式になるよう、世代ごとに決めたDataVersionで読み書きする
        if let Some(container) = self.sections.get_mut(&section_y).and_then(ChunkSection::block_states_mut) {
            let entry = palette_entry_for(container, state, format.palette_data_version)?;
            container.set(index, entry)?;
        }

        // 要素が減ったリストだけを書き戻す
        for (key, list) in filtered {
            body_mut(&mut self.raw)?.set(key, NbtTag::List(list));
        }

        self.modified = true;
        Ok(())
    }

    /// その座標を指す付随データを除いたリストを、キーと組にして返す
    /// 要素が減らないリストは返さない
    ///
    /// `block_entities` / `block_ticks` / `fluid_ticks`の要素は
    /// いずれも`x` `y` `z`を**絶対座標**で持つ
    /// 1.17までの形式の`TileEntities` / `TileTicks` / `LiquidTicks`も同じ
    fn without_block_data(
        &self,
        format: &ChunkFormat,
        x: i32,
        y: i32,
        z: i32,
    ) -> Result<Vec<(&'static str, NbtList)>> {
        // xPosとzPosはデータの値なので、16倍してもあふれない幅で計算する
        let absolute_x = (i64::from(self.x()?) * 16) + i64::from(x);
        let absolute_z = (i64::from(self.z()?) * 16) + i64::from(z);
        let mut result = Vec::new();

        // 座標を持たない要素は、対象か判断できないので触らない
        let is_target = |entry: &NbtTag| match entry {
            NbtTag::Compound(compound) => matches_position(compound, absolute_x, y, absolute_z),
            _ => false,
        };

        // 3つのリストは形が同じなので、まとめて同じ処理をかける
        for key in format.block_data_keys {
            let list = match self.body()?.opt_list(key)? {
                Some(list) if !list.is_empty() => list,
                _ => continue,
            };

            // 指定の位置を指す要素が無いリストは、複製せず、書き戻しもしない
            // ブロックを置くたびに通るので、付随データの多いチャンクで遅くならないようにする
            if !list.iter().any(is_target) {
                continue;
            }

            // 全要素を消しても要素型が変わらないよう、元の型で作り直す
            let mut kept = NbtList::with_element_type(list.element_type());

            // 指定の位置を指さない要素だけを新しいリストへ積む
            for entry in list.iter() {
                // 指定の位置を指す要素は取り除く
                if !is_target(entry) {
                    kept.push(entry.clone())?;
                }
            }

            result.push((key, kept));
        }

        Ok(result)
    }

    /// バイオームを取得する
    /// 26.4以降の形式は1ブロックごとの値を返す
    /// 26.3までの形式は4×4×4の単位なので、座標は自動的に丸められる
    ///
    /// 元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]、
    /// バイオームを数値のIDで持つ1.17までの形式なら[`ErrorCode::UnsupportedFeature`]を返す
    pub fn get_biome(&self, x: i32, y: i32, z: i32) -> Result<Option<String>> {
        let format = self.require_named_biomes()?;
        check_local_coordinates(x, z)?;

        let section = match self.section(y >> 4) {
            Some(section) if section.has_biomes() => section,
            _ => return Ok(None),
        };

        let entry = section.biomes().unwrap().get(named_biome_index(format, x, y, z))?;

        match entry {
            NbtTag::String(text) => match text.as_str() {
                Some(plain) => Ok(Some(plain.to_string())),
                None => Err(Error::new(
                    ErrorCode::MalformedData,
                    "バイオーム名が UTF-8 に写せない",
                )),
            },
            other => Err(Error::new(
                ErrorCode::UnexpectedTagType,
                format!(
                    "バイオームのパレット要素が string でない: {}",
                    other.tag_type().as_str()
                ),
            )),
        }
    }

    /// バイオームを設定する
    /// 26.4以降の形式は指定した1ブロックだけ、26.3までの形式はその座標を含む4×4×4の枠を変える
    ///
    /// バイオーム名がMUTF-8で65535バイトを超える場合は[`ErrorCode::InvalidArgument`]、
    /// 元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]、
    /// バイオームを数値のIDで持つ1.17までの形式なら[`ErrorCode::UnsupportedFeature`]を返す
    pub fn set_biome(&mut self, x: i32, y: i32, z: i32, biome: &str) -> Result<()> {
        let format = self.require_named_biomes()?;
        check_local_coordinates(x, z)?;
        // 書き出せない名前は、チャンクを変える前に断る
        check_name_length(biome)?;
        let section_y = y >> 4;
        let index = named_biome_index(format, x, y, z);

        let section = match self.sections.get_mut(&section_y) {
            Some(section) if section.has_biomes() => section,
            _ => {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    format!("Y={y} を含むセクション（Y={section_y}）が無いか、バイオームを持たない"),
                ))
            }
        };

        section
            .biomes_mut()
            .unwrap()
            .set(index, NbtTag::String(NbtString::new(biome)))?;

        self.modified = true;
        Ok(())
    }

    /// 数値のバイオームIDを取得する（1.17までの形式）
    /// 1.15以降の形式は4×4×4の単位なので、座標は自動的に丸められる
    /// 1.14までの形式は列ごとに持つので、Yは見ない
    ///
    /// IDは名前に直さない
    /// 1.16.2以降はデータパックで独自のバイオームを足せるので、固定の表では正しく引けないため
    ///
    /// 1.15以降の形式でYが0..255の外の場合と、`Biomes`が無いか形が違う場合は`None`を返す
    /// 元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]、
    /// バイオームを名前で持つ1.18以降の形式なら[`ErrorCode::UnsupportedFeature`]を返す
    pub fn get_biome_id(&self, x: i32, y: i32, z: i32) -> Result<Option<i32>> {
        let format = self.require_biome_ids()?;
        check_local_coordinates(x, z)?;
        let length = biome_ids_length(format);

        // 生成途中のチャンクなどは、Biomesを持たないか別の形で持つ
        let values = match self.body()?.opt("Biomes") {
            Some(NbtTag::IntArray(values)) if values.len() == length => values,
            _ => return Ok(None),
        };

        // 列ごとに持つ形式は高さを見ない
        if format.biome_storage == BiomeStorage::Ids2D {
            return Ok(Some(values[biome_id_2d_index(x, z)]));
        }

        // 高さの範囲外は値を持たない
        if !(0..=BIOME_IDS_MAX_Y).contains(&y) {
            return Ok(None);
        }

        Ok(Some(values[biome_id_index(x, y, z)]))
    }

    /// 数値のバイオームIDを設定する（1.17までの形式）
    /// 1.15以降の形式は4×4×4の単位
    /// 1.14までの形式は列ごとに持つので、Yは見ない
    ///
    /// 1.15以降の形式でYが0..255の外の場合と、`Biomes`が無いか形が違う場合は
    /// [`ErrorCode::InvalidArgument`]、
    /// 元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]、
    /// バイオームを名前で持つ1.18以降の形式なら[`ErrorCode::UnsupportedFeature`]を返す
    pub fn set_biome_id(&mut self, x: i32, y: i32, z: i32, biome_id: i32) -> Result<()> {
        let format = self.require_biome_ids()?;
        check_local_coordinates(x, z)?;
        let length = biome_ids_length(format);
        let mut index = biome_id_2d_index(x, z);
        // 4×4×4ごとに持つ形式は、高さ0..255の分だけある
        if format.biome_storage == BiomeStorage::Ids3D {
            // 範囲外の高さはどの値にも当たらない
            if !(0..=BIOME_IDS_MAX_Y).contains(&y) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    format!("Y={y}はバイオームIDを持つ高さ（0..{BIOME_IDS_MAX_Y}）の外"),
                ));
            }

            index = biome_id_index(x, y, z);
        }

        // 読めないBiomesを作り直すと元のデータを失うので、書き込まない
        let biomes = match body_mut(&mut self.raw)?.opt_mut("Biomes") {
            Some(NbtTag::IntArray(values)) if values.len() == length => values,
            _ => {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    format!("Biomesが無いか、int[{length}]でない"),
                ))
            }
        };

        biomes[index] = biome_id;
        self.modified = true;
        Ok(())
    }

    /// `Heightmaps`を削除し、Minecraftに再計算させる
    ///
    /// 本ライブラリは高さマップを再計算しない
    /// ブロックを改変したら呼ぶこと
    ///
    /// 元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]を返す
    pub fn clear_heightmaps(&mut self) -> Result<()> {
        self.require_format()?;
        body_mut(&mut self.raw)?.remove("Heightmaps");
        self.modified = true;
        Ok(())
    }

    /// `isLightOn`を0にし、光源の再計算を促す
    ///
    /// 元のNBTだけを持つチャンクなら[`ErrorCode::UnsupportedDataVersion`]、
    /// `isLightOn`の無い1.17までの形式のチャンクなら[`ErrorCode::UnsupportedFeature`]を返す
    pub fn invalidate_lighting(&mut self) -> Result<()> {
        let format = self.require_format()?;

        // 書き足さない世代では、isLightOnの無いチャンクは光源の印を持たない
        if !format.adds_light_flag && !self.body()?.contains_key("isLightOn") {
            return Err(Error::new(
                ErrorCode::UnsupportedFeature,
                format!(
                    "DataVersion {}のチャンクはisLightOnを持たない",
                    self.format_data_version
                ),
            ));
        }

        body_mut(&mut self.raw)?.set_byte("isLightOn", 0);
        self.modified = true;
        Ok(())
    }

    /// 使われていないパレット要素を全セクションから取り除く
    pub fn compact(&mut self) -> Result<()> {
        // 全セクションのパレットをまとめて掃除する
        for section in self.sections.values_mut() {
            section.compact()?;
        }

        Ok(())
    }
}

/// セクション内のブロック添字
///
/// `& 15`により負のY座標でも正しく求まる
pub fn block_index(x: i32, y: i32, z: i32) -> usize {
    (((y & 15) * 256) + ((z & 15) * 16) + (x & 15)) as usize
}

/// 26.3までの形式の、セクション内のバイオーム添字
/// 1エントリが4×4×4ブロック
///
/// 26.4以降の形式は1ブロックごとなので[`block_index`]を使う
pub fn biome_index(x: i32, y: i32, z: i32) -> usize {
    ((((y & 15) / 4) * 16) + (((z & 15) / 4) * 4) + ((x & 15) / 4)) as usize
}

/// 生成段階の値から名前空間を外す
/// 付いていなければそのまま返す
fn strip_namespace(status: &str) -> &str {
    match status.strip_prefix(MINECRAFT_NAMESPACE) {
        Some(rest) => rest,
        None => status,
    }
}

/// バイオームを名前で持つ世代か
fn has_named_biomes(format: &ChunkFormat) -> bool {
    matches!(format.biome_storage, BiomeStorage::Paletted | BiomeStorage::PalettedPerBlock)
}

/// 名前でバイオームを持つ世代の、セクション1つに入るエントリ数
fn biome_entry_count(format: &ChunkFormat) -> usize {
    // 26.4以降は1ブロックごとに持つ
    if format.biome_storage == BiomeStorage::PalettedPerBlock {
        return BLOCKS_PER_SECTION;
    }

    BIOMES_PER_SECTION
}

/// 名前でバイオームを持つ世代の、セクション内のバイオーム添字
fn named_biome_index(format: &ChunkFormat, x: i32, y: i32, z: i32) -> usize {
    // 26.4以降はブロックと同じ並びで1ブロックごとに持つ
    if format.biome_storage == BiomeStorage::PalettedPerBlock {
        return block_index(x, y, z);
    }

    biome_index(x, y, z)
}

/// 1.15から1.17までの形式の`Biomes`の添字
/// 1エントリが4×4×4ブロック
fn biome_id_index(x: i32, y: i32, z: i32) -> usize {
    ((((y >> 2) & 63) * 16) + ((z >> 2) * 4) + (x >> 2)) as usize
}

/// 1.14までの形式の`Biomes`の添字
/// 1エントリが1列
fn biome_id_2d_index(x: i32, z: i32) -> usize {
    ((z * 16) + x) as usize
}

/// 世代の`Biomes`が持つ数値のバイオームIDの数
fn biome_ids_length(format: &ChunkFormat) -> usize {
    // 列ごとに持つ形式は256個
    if format.biome_storage == BiomeStorage::Ids2D {
        return BIOME_IDS_2D_LENGTH;
    }

    BIOME_IDS_3D_LENGTH
}

fn check_local_coordinates(x: i32, z: i32) -> Result<()> {
    // チャンク内相対座標は0..15でなければならない
    if !(0..=15).contains(&x) || !(0..=15).contains(&z) {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            format!("チャンク内相対座標が範囲外: ({x}, {z})。X も Z も 0..15 であること"),
        ));
    }

    Ok(())
}
