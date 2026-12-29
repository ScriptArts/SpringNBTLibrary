//! チャンクの形式の世代
//! ライブラリの内部だけで使う
//!
//! 世代ごとの違いはこの表に集める
//! チャンクの読み書きは表の値に従い、DataVersionによる分岐をほかの場所に書かない

/// ブロックのパレット要素が`id` / `properties`の形式になるDataVersion（26.3）
/// これ未満は`Name` / `Properties`の形式
pub(crate) const PALETTE_ID_FORMAT_DATA_VERSION: i32 = 5006;

/// バイオームが1ブロックごとになり、生成段階のキーが`status`になるDataVersion（26.4）
const BLOCK_BIOMES_DATA_VERSION: i32 = 5116;

/// DataVersionを指定して読み書きできる最も古いDataVersion（1.13の正式版）
pub(crate) const OLDEST_FORMAT_DATA_VERSION: i32 = 1519;

/// ルートの直下に置かれる、ブロックに紐づく付随データのキー（1.18以降）
const ROOT_BLOCK_DATA_KEYS: [&str; 3] = ["block_entities", "block_ticks", "fluid_ticks"];

/// `Level`の中に置かれる、ブロックに紐づく付随データのキー（1.17まで）
const LEVEL_BLOCK_DATA_KEYS: [&str; 3] = ["TileEntities", "TileTicks", "LiquidTicks"];

/// 26.3までの生成段階のキー
/// 世代を引けないチャンクもこれで読む
pub(crate) const DEFAULT_STATUS_KEY: &str = "Status";

/// 26.4以降の生成段階のキー
const LOWER_STATUS_KEY: &str = "status";

/// 26.4以降で、古い形式から変換したチャンクが残りの生成段階を持つキー
const RETROGEN_KEY: &str = "retrogen";

/// いずれかの世代で使う生成段階のキー
pub(crate) const STATUS_KEYS: [&str; 2] = [DEFAULT_STATUS_KEY, LOWER_STATUS_KEY];

/// 生成済みとみなす生成段階の値（名前空間を外した形）
/// 世代を引けないチャンクもこれで判定する
pub(crate) const FULL_STATUSES: &[&str] = &["full"];

/// 1.14までの形式で生成済みとみなす`Status`の値
/// 1.13は生成を終えたチャンクを`fullchunk`や`postprocessed`で保存する
const FULL_STATUSES_1_13: &[&str] = &["full", "postprocessed", "fullchunk"];

/// セクションのブロックの持ち方
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockStorage {
    /// セクションの`block_states`にあるパレット付きコンテナ（`palette` / `data`）
    /// パレットが1要素なら`data`を持たない
    Container,
    /// セクションの直下の`Palette`と`BlockStates`
    /// `BlockStates`はパレットが1要素でも必ずある
    SectionPalette,
}

/// バイオームの持ち方
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BiomeStorage {
    /// 4×4×4ブロックごとに名前を持つ、セクションごとのパレット付きコンテナ
    Paletted,
    /// 1ブロックごとに名前を持つ、セクションごとのパレット付きコンテナ
    PalettedPerBlock,
    /// チャンクの列ごとの数値のバイオームID（`int[256]`）
    Ids2D,
    /// 4×4×4ブロックごとの数値のバイオームID（`int[1024]`）
    Ids3D,
}

/// チャンクの形式の世代1つ分
#[derive(Debug)]
pub(crate) struct ChunkFormat {
    /// この世代が始まるDataVersion
    pub(crate) min_data_version: i32,
    /// チャンクの本体が`Level`の中にあるか
    pub(crate) wrapped_in_level: bool,
    /// セクションの一覧のキー
    pub(crate) sections_key: &'static str,
    /// 生成段階のキー
    pub(crate) status_key: &'static str,
    /// 変換したあとに残る生成段階のキー
    /// 持たない世代では`None`
    pub(crate) retrogen_key: Option<&'static str>,
    /// パレットの要素と`BlockState`の変換に渡すDataVersion
    pub(crate) palette_data_version: i32,
    /// ビット詰めで値が64bitの境目をまたぐか
    pub(crate) spanning_bit_storage: bool,
    /// セクションのブロックの持ち方
    pub(crate) block_storage: BlockStorage,
    /// バイオームの持ち方
    pub(crate) biome_storage: BiomeStorage,
    /// ブロックを置き換えたときに取り除く付随データのキー
    pub(crate) block_data_keys: [&'static str; 3],
    /// ルートに最下段セクションのY位置（`yPos`）があるか
    /// 無い世代では、セクションは0段目から始まる
    pub(crate) has_y_pos: bool,
    /// `isLightOn`の無いチャンクで光源を無効化するとき、`isLightOn`を書き足すか
    /// 1.17までは生成途中のチャンクに`isLightOn`が無く（1.13はどのチャンクにも無い）、
    /// 書き足すと元に無いキーが増えるので足さない
    pub(crate) adds_light_flag: bool,
    /// 生成済みとみなす生成段階の値（名前空間を外した形）
    pub(crate) full_statuses: &'static [&'static str],
}

/// 世代の表
/// 境界のDataVersionの昇順に並べる
static FORMATS: [ChunkFormat; 6] = [
    // C1: 1.13〜1.14.x
    // C2と同じで、バイオームは列ごとの数値のID
    // 1.13の生成済みのチャンクはStatusがfullchunkかpostprocessed
    ChunkFormat {
        min_data_version: OLDEST_FORMAT_DATA_VERSION,
        wrapped_in_level: true,
        sections_key: "Sections",
        status_key: DEFAULT_STATUS_KEY,
        retrogen_key: None,
        palette_data_version: OLDEST_FORMAT_DATA_VERSION,
        spanning_bit_storage: true,
        block_storage: BlockStorage::SectionPalette,
        biome_storage: BiomeStorage::Ids2D,
        block_data_keys: LEVEL_BLOCK_DATA_KEYS,
        has_y_pos: false,
        adds_light_flag: false,
        full_statuses: FULL_STATUSES_1_13,
    },
    // C2: 1.15〜1.15.2
    // C3と同じで、ビット詰めが値を64bitの境目でまたぐ
    ChunkFormat {
        min_data_version: 2203,
        wrapped_in_level: true,
        sections_key: "Sections",
        status_key: DEFAULT_STATUS_KEY,
        retrogen_key: None,
        palette_data_version: 2203,
        spanning_bit_storage: true,
        block_storage: BlockStorage::SectionPalette,
        biome_storage: BiomeStorage::Ids3D,
        block_data_keys: LEVEL_BLOCK_DATA_KEYS,
        has_y_pos: false,
        adds_light_flag: false,
        full_statuses: FULL_STATUSES,
    },
    // C3: 1.16〜1.17.x
    // 本体はLevelの中で、ブロックはセクションの直下のPalette / BlockStates
    // バイオームは4×4×4ブロックごとの数値のID
    ChunkFormat {
        min_data_version: 2529,
        wrapped_in_level: true,
        sections_key: "Sections",
        status_key: DEFAULT_STATUS_KEY,
        retrogen_key: None,
        palette_data_version: 2529,
        spanning_bit_storage: false,
        block_storage: BlockStorage::SectionPalette,
        biome_storage: BiomeStorage::Ids3D,
        block_data_keys: LEVEL_BLOCK_DATA_KEYS,
        has_y_pos: false,
        adds_light_flag: false,
        full_statuses: FULL_STATUSES,
    },
    // C4: 1.18〜26.2
    // Levelが無くなり、パレットの要素はName / Properties
    ChunkFormat {
        min_data_version: 2844,
        wrapped_in_level: false,
        sections_key: "sections",
        status_key: DEFAULT_STATUS_KEY,
        retrogen_key: None,
        palette_data_version: 2844,
        spanning_bit_storage: false,
        block_storage: BlockStorage::Container,
        biome_storage: BiomeStorage::Paletted,
        block_data_keys: ROOT_BLOCK_DATA_KEYS,
        has_y_pos: true,
        adds_light_flag: true,
        full_statuses: FULL_STATUSES,
    },
    // C5: 26.3
    // パレットの要素は文字列かid / properties
    ChunkFormat {
        min_data_version: PALETTE_ID_FORMAT_DATA_VERSION,
        wrapped_in_level: false,
        sections_key: "sections",
        status_key: DEFAULT_STATUS_KEY,
        retrogen_key: None,
        palette_data_version: PALETTE_ID_FORMAT_DATA_VERSION,
        spanning_bit_storage: false,
        block_storage: BlockStorage::Container,
        biome_storage: BiomeStorage::Paletted,
        block_data_keys: ROOT_BLOCK_DATA_KEYS,
        has_y_pos: true,
        adds_light_flag: true,
        full_statuses: FULL_STATUSES,
    },
    // C6: 26.4以降
    // バイオームが1ブロックごとになり、生成段階のキーがstatusになる
    ChunkFormat {
        min_data_version: BLOCK_BIOMES_DATA_VERSION,
        wrapped_in_level: false,
        sections_key: "sections",
        status_key: LOWER_STATUS_KEY,
        retrogen_key: Some(RETROGEN_KEY),
        palette_data_version: PALETTE_ID_FORMAT_DATA_VERSION,
        spanning_bit_storage: false,
        block_storage: BlockStorage::Container,
        biome_storage: BiomeStorage::PalettedPerBlock,
        block_data_keys: ROOT_BLOCK_DATA_KEYS,
        has_y_pos: true,
        adds_light_flag: true,
        full_statuses: FULL_STATUSES,
    },
];

impl ChunkFormat {
    /// DataVersionから世代を引く
    /// 表にあるどの世代よりも古ければ`None`
    pub(crate) fn for_data_version(data_version: i32) -> Option<&'static ChunkFormat> {
        let mut result = None;

        // 表は境界の昇順に並ぶので、境界以上の最後の世代が当てはまる
        for format in FORMATS.iter() {
            // 境界に届いた世代だけを候補にする
            if data_version >= format.min_data_version {
                result = Some(format);
            }
        }

        result
    }
}
