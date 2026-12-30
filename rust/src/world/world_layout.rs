//! ワールドの構成の世代
//! ライブラリの内部だけで使う
//!
//! 世代ごとの違いはこの表に集める
//! ワールドと`level.dat`の読み書きは表の値に従い、DataVersionによる分岐をほかの場所に書かない

use std::path::{Path, PathBuf};

use crate::anvil::files::is_directory;
use crate::error::{Error, ErrorCode, Result};
use crate::nbt::tag::NbtCompound;

use super::chunk_format::OLDEST_FORMAT_DATA_VERSION;

/// L2（26.1以降）が始まるDataVersion
pub(crate) const L2_MIN_DATA_VERSION: i32 = 4786;

/// 標準の次元のIDと、L1でのワールド直下からの相対ディレクトリ
/// 並びがL1の`dimension_ids`の並びになる
const L1_STANDARD_DIMENSIONS: [(&str, &str); 3] = [
    ("minecraft:overworld", ""),
    ("minecraft:the_nether", "DIM-1"),
    ("minecraft:the_end", "DIM1"),
];

/// 次元のフォルダの中身にあたるフォルダ
/// どれかを直接持つフォルダを次元とする
const DIMENSION_CONTENTS: [&str; 4] = ["region", "entities", "poi", "data"];

/// L1の`Difficulty`の数値に対応する名前
const L1_DIFFICULTIES: [&str; 4] = ["peaceful", "easy", "normal", "hard"];

/// L1の標準の次元のIDか
fn is_l1_standard(dimension_id: &str) -> bool {
    // 標準の次元のIDと一致するものがあれば真
    L1_STANDARD_DIMENSIONS.iter().any(|(standard_id, _)| *standard_id == dimension_id)
}

/// 1つのフォルダの名前になる文字列か
/// 空は名前にならず、`.`と`..`は今のフォルダと上の階層を指す
fn is_folder_name(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
}

/// `target`が`chain`のどれかと同じか、その上の階層か
fn leads_up(target: &Path, chain: &[PathBuf]) -> bool {
    chain.iter().any(|passed| passed.starts_with(target))
}

/// 次元の中身にあたるフォルダを直接持つか
fn holds_dimension(directory: &Path) -> Result<bool> {
    for name in DIMENSION_CONTENTS {
        // 1つでもあれば次元
        if is_directory(&directory.join(name))? {
            return Ok(true);
        }
    }

    Ok(false)
}

/// 直下のフォルダの名前を返す
fn child_directories(directory: &Path) -> Result<Vec<String>> {
    let mut children = Vec::new();

    // フォルダだけを集める
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;

        // ファイルは次元の候補にならない
        if is_directory(&entry.path())? {
            children.push(entry.file_name().to_string_lossy().into_owned());
        }
    }

    Ok(children)
}

/// 直下にその名前のものがあるか
fn lists_name(directory: &Path, name: &str) -> Result<bool> {
    for entry in std::fs::read_dir(directory)? {
        // 同じ書き方の名前があれば真
        if entry?.file_name() == name {
            return Ok(true);
        }
    }

    Ok(false)
}

/// `dimensions/`の下を`names`の順にたどり、着いたフォルダのパスを返す
///
/// 列挙でたどらないものがあれば`None`
fn walk_dimension(world_directory: &Path, names: &[&str]) -> Result<Option<PathBuf>> {
    let mut current = world_directory.join("dimensions");

    // dimensions/が無ければ、たどれる次元は無い
    if !is_directory(&current)? {
        return Ok(None);
    }

    let mut chain =
        vec![std::fs::canonicalize(world_directory)?, std::fs::canonicalize(&current)?];

    // 名前を1つずつ下る
    for name in names {
        // 大文字小文字を区別しないファイルシステムでも、一覧にある書き方だけを認める
        if !lists_name(&current, name)? {
            return Ok(None);
        }

        current.push(name);

        // 次元のパスはフォルダだけでできている
        if !is_directory(&current)? {
            return Ok(None);
        }

        let real = std::fs::canonicalize(&current)?;

        // 列挙と同じく、上の階層を指すリンクは通らない
        if leads_up(&real, &chain) {
            return Ok(None);
        }

        chain.push(real);
    }

    Ok(Some(current))
}

/// `directory`の下をたどり、次元のパスを`found`へ足す
///
/// `chain`は、ワールドのフォルダと、ここまでに通ってきたフォルダの実体のパス
fn collect_dimensions(
    directory: &Path,
    prefix: &str,
    chain: &mut Vec<PathBuf>,
    found: &mut Vec<String>,
) -> Result<()> {
    // 直下のフォルダを順に調べる
    for name in child_directories(directory)? {
        // 次元の中身のフォルダへは降りない
        if DIMENSION_CONTENTS.contains(&name.as_str()) {
            continue;
        }

        let child = directory.join(&name);
        let real = std::fs::canonicalize(&child)?;

        // 上の階層を指すリンクをたどると、終わらなくなるか、ワールドの外まで調べることになる
        if leads_up(&real, chain) {
            continue;
        }

        let relative = format!("{prefix}{name}");

        // 次元の中にさらに次元があることもあるので、下もたどる
        if holds_dimension(&child)? {
            found.push(relative.clone());
        }

        chain.push(real);
        collect_dimensions(&child, &format!("{relative}/"), chain, found)?;
        chain.pop();
    }

    Ok(())
}

/// ワールドの構成の世代1つ分
#[derive(Debug)]
pub(crate) struct WorldLayout {
    /// 標準の次元が直下と`DIM-1/` `DIM1/`に置かれ、`level.dat`にスポーンなどが直に入る構成か
    legacy: bool,
    /// ワールド直下からプレイヤーデータのフォルダまでの道
    player_folder: &'static [&'static str],
    /// 次元のフォルダから付随データのフォルダまでの道
    data_folder: &'static [&'static str],
}

/// L1: 1.13〜1.21.x
static L1: WorldLayout = WorldLayout {
    legacy: true,
    player_folder: &["playerdata"],
    data_folder: &["data"],
};

/// L2: 26.1以降
static L2: WorldLayout = WorldLayout {
    legacy: false,
    player_folder: &["players", "data"],
    data_folder: &["data", "minecraft"],
};

impl WorldLayout {
    /// DataVersionから世代を引く
    /// L1より古い値もL1として扱う
    pub(crate) fn for_data_version(data_version: i32) -> &'static WorldLayout {
        // 境界以上ならL2、それ未満はL1
        if data_version >= L2_MIN_DATA_VERSION {
            return &L2;
        }

        &L1
    }

    /// `level.dat`の`Data`と、利用者の指定から世代を決める
    ///
    /// 指定があればそれを使い、無ければ`Data.DataVersion`で決める
    /// `DataVersion`が無い古いワールドはL1として扱う
    ///
    /// 指定が扱える下限より小さい場合は`InvalidArgument`
    pub(crate) fn detect(data: &NbtCompound, requested: Option<i32>) -> Result<&'static WorldLayout> {
        if let Some(value) = requested {
            // 指定は下限より小さいと解釈のしようがない
            if value < OLDEST_FORMAT_DATA_VERSION {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "世代を選ぶDataVersionは{OLDEST_FORMAT_DATA_VERSION}以上でなければならない: {value}"
                    ),
                ));
            }

            return Ok(WorldLayout::for_data_version(value));
        }

        // DataVersionが無いのは1.9より前のワールドなのでL1
        match data.opt_int("DataVersion")? {
            Some(found) => Ok(WorldLayout::for_data_version(found)),
            None => Ok(&L1),
        }
    }

    /// 次元のフォルダのパス
    /// 次元のIDは名前空間つきで渡す
    pub(crate) fn dimension_directory(&self, world_directory: &Path, dimension_id: &str) -> PathBuf {
        // L1の標準の次元は、ワールド直下かDIM-1/ DIM1/に置かれる
        if self.legacy {
            for (standard_id, relative) in L1_STANDARD_DIMENSIONS {
                // 標準の次元ならその専用の場所を返す
                if dimension_id == standard_id {
                    // オーバーワールドはワールドのフォルダそのもの
                    if relative.is_empty() {
                        return world_directory.to_path_buf();
                    }

                    return world_directory.join(relative);
                }
            }
        }

        let colon = dimension_id.find(':').unwrap_or(0);
        world_directory
            .join("dimensions")
            .join(&dimension_id[..colon])
            .join(&dimension_id[colon + 1..])
    }

    /// 次元が存在するか
    /// [`WorldLayout::dimension_ids`]が返すIDだけを、存在するものとする
    pub(crate) fn has_dimension(&self, world_directory: &Path, dimension_id: &str) -> Result<bool> {
        // L1の標準の次元は、専用の場所で判断する
        if self.legacy && is_l1_standard(dimension_id) {
            let directory = self.dimension_directory(world_directory, dimension_id);

            // オーバーワールドはワールド直下なので、region/の有無で判断する
            if dimension_id == L1_STANDARD_DIMENSIONS[0].0 {
                return is_directory(&directory.join("region"));
            }

            return is_directory(&directory);
        }

        let (namespace, path) = dimension_id.split_once(':').unwrap_or(("", dimension_id));
        let parts: Vec<&str> = path.split('/').collect();

        // フォルダの名前にならない部分があれば、フォルダを調べずに無いものとする
        // 名前空間はフォルダ1つ分なので、/を含むものも同じ
        if namespace.contains('/')
            || !is_folder_name(namespace)
            || !parts.iter().all(|part| is_folder_name(part))
        {
            return Ok(false);
        }

        // 次元の中身のフォルダは次元のパスにならない
        if parts.iter().any(|part| DIMENSION_CONTENTS.contains(part)) {
            return Ok(false);
        }

        let names: Vec<&str> = std::iter::once(namespace).chain(parts).collect();

        // 列挙と同じたどり方で着けた場所だけを調べる
        match walk_dimension(world_directory, &names)? {
            Some(directory) => holds_dimension(&directory),
            None => Ok(false),
        }
    }

    /// 存在する次元のIDを返す
    /// L1では標準の3つを固定の順に並べ、そのあとにデータパックの次元をIDの順に並べる
    pub(crate) fn dimension_ids(&self, world_directory: &Path) -> Result<Vec<String>> {
        let mut found: Vec<String> = Vec::new();

        // L1の標準の次元は固定の順で先に並べる
        if self.legacy {
            for (standard_id, _) in L1_STANDARD_DIMENSIONS {
                // 存在する標準の次元だけを数える
                if self.has_dimension(world_directory, standard_id)? {
                    found.push(standard_id.to_string());
                }
            }
        }

        let mut extra: Vec<String> = Vec::new();
        let root = world_directory.join("dimensions");

        // dimensions/が無いワールドには、標準でない次元が無い
        if is_directory(&root)? {
            // ワールドのフォルダやその上を指すリンクもたどらないよう、ワールドの実体から比べる
            let above = [std::fs::canonicalize(world_directory)?, std::fs::canonicalize(&root)?];

            // dimensions/<名前空間>/の下を、次元のパスの深さまでたどる
            for namespace_name in child_directories(&root)? {
                // コロンを含む名前は、次元のIDにすると別の名前空間として読まれる
                if namespace_name.contains(':') {
                    continue;
                }

                let namespace_dir = root.join(&namespace_name);
                let real = std::fs::canonicalize(&namespace_dir)?;

                // 名前空間のフォルダが上の階層を指すリンクなら、たどらない
                if leads_up(&real, &above) {
                    continue;
                }

                let mut chain = above.to_vec();
                chain.push(real);
                let mut paths = Vec::new();
                collect_dimensions(&namespace_dir, "", &mut chain, &mut paths)?;

                // 見つけたパスに名前空間を付ける
                for path in paths {
                    let dimension_id = format!("{namespace_name}:{path}");

                    // L1では標準の次元をdimensions/の下からは探さない
                    if !(self.legacy && is_l1_standard(&dimension_id)) {
                        extra.push(dimension_id);
                    }
                }
            }
        }

        // 走査順がファイルシステム依存にならないよう並べる
        extra.sort();
        found.extend(extra);
        Ok(found)
    }

    /// プレイヤーデータのフォルダのパス
    pub(crate) fn player_directory(&self, world_directory: &Path) -> PathBuf {
        let mut result = world_directory.to_path_buf();

        // フォルダの道を1段ずつ辿る
        for part in self.player_folder {
            result.push(part);
        }

        result
    }

    /// 次元のフォルダの下の付随データのファイルのパス
    pub(crate) fn data_file_path(&self, dimension_directory: &Path, name: &str) -> PathBuf {
        let mut result = dimension_directory.to_path_buf();

        // フォルダの道を1段ずつ辿る
        for part in self.data_folder {
            result.push(part);
        }

        result.push(format!("{name}.dat"));
        result
    }

    /// スポーン地点の`[x, y, z]`
    pub(crate) fn spawn_pos(&self, data: &NbtCompound) -> Result<Vec<i32>> {
        // 1.21.8までは3つの整数に分かれて入っている
        // 1.21.9からはspawnにまとまっているので、あればそちらを読む
        if self.legacy && !data.contains_key("spawn") {
            return Ok(vec![
                data.get_int("SpawnX")?,
                data.get_int("SpawnY")?,
                data.get_int("SpawnZ")?,
            ]);
        }

        Ok(data.get_compound("spawn")?.get_int_array("pos")?.to_vec())
    }

    /// スポーン地点の次元ID
    ///
    /// この世代の`level.dat`に無い場合は`UnsupportedFeature`
    pub(crate) fn spawn_dimension<'a>(&self, data: &'a NbtCompound) -> Result<&'a str> {
        // 1.21.8までのlevel.datには、スポーン地点の次元を持つキーが無い
        if self.legacy && !data.contains_key("spawn") {
            return Err(Error::new(
                ErrorCode::UnsupportedFeature,
                "Data.spawnの無いlevel.dat（1.21.8まで）には、スポーン地点の次元が無い",
            ));
        }

        data.get_compound("spawn")?.get_string("dimension")
    }

    /// 難易度（`normal`など）
    ///
    /// 数値が0〜3の外の場合は`MalformedData`
    pub(crate) fn difficulty<'a>(&self, data: &'a NbtCompound) -> Result<&'a str> {
        // L1は0〜3の数値で入っている
        if self.legacy {
            let number = data.get_byte("Difficulty")?;

            // 負の値は符号なしに直すと大きな数になり、表の外として弾かれる
            return match L1_DIFFICULTIES.get(number as u8 as usize) {
                Some(name) => Ok(name),
                _ => Err(Error::new(
                    ErrorCode::MalformedData,
                    format!("Difficultyが0〜3の外: {number}"),
                )),
            };
        }

        data.get_compound("difficulty_settings")?.get_string("difficulty")
    }

    /// ハードコアか
    pub(crate) fn is_hardcore(&self, data: &NbtCompound) -> Result<bool> {
        // L1はDataの直下に入っている
        if self.legacy {
            return data.get_bool("hardcore");
        }

        data.get_compound("difficulty_settings")?.get_bool("hardcore")
    }
}
