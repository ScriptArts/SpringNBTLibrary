//! リージョンファイルが並ぶディレクトリ1つ分
//!
//! `region/`、`entities/`、`poi/`のいずれかを表す
//! 開いたリージョンファイルはキャッシュし、[`RegionFolder::close`]でまとめて閉じる
//! チャンク座標からリージョンを解決するので、利用側はリージョンの存在を意識しなくてよい
//! ファイルの無いリージョンは読むだけでは開かず、ファイルもフォルダも作らない
//!
//! [`RegionFile`]はファイル全体をメモリへ載せるため、キャッシュには[`RegionFolder::max_cached_regions`]件の上限がある
//! 上限を超えると、最も長く使われていないものから書き出して閉じる
//! 書き出せないリージョンは閉じずに残して次に古いものを閉じ、1つも閉じられなければIOエラーになる
//! 一度書き出せなかったリージョンは、書き出せるようになるまで閉じる順を後回しにする
//! 大きなワールドを端から走査してもメモリを使い切らない
//!
//! このため[`RegionFolder::region`]が返す参照は`&mut self`の借用に縛られ、別のリージョンへアクセスする前に手放す必要がある
//! 参照を保持せず、必要なたびに取得すること

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::error::{Error, ErrorCode, Result};
use crate::nbt::tag::NbtCompound;

use super::files;
use super::region::{ChunkPos, RegionFile, RegionFileMode, RegionPos};

/// 同時に開いておくリージョンファイル数の既定の上限
///
/// 1リージョンは最大255セクタ × 1024チャンク＝理論上1GiBになりうる
/// 実データでは数MBから数十MB程度
/// 8件なら通常のワールドで数百MBに収まる
pub const DEFAULT_MAX_CACHED_REGIONS: usize = 8;

/// リージョンフォルダ1つ分
pub struct RegionFolder {
    directory: PathBuf,
    mode: RegionFileMode,
    cache: HashMap<RegionPos, RegionFile>,
    /// 最近使った順のリージョン座標
    /// 末尾がいちばん新しい
    recently_used: VecDeque<RegionPos>,
    max_cached_regions: usize,
    closed: bool,
}

impl RegionFolder {
    /// リージョンフォルダを開く
    pub fn open(directory: impl AsRef<Path>, mode: RegionFileMode) -> Result<RegionFolder> {
        RegionFolder::open_with_limit(directory, mode, DEFAULT_MAX_CACHED_REGIONS)
    }

    /// 上限を指定してリージョンフォルダを開く
    pub fn open_with_limit(
        directory: impl AsRef<Path>,
        mode: RegionFileMode,
        max_cached_regions: usize,
    ) -> Result<RegionFolder> {
        let directory = directory.as_ref().to_path_buf();

        if max_cached_regions < 1 {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "max_cached_regions は 1 以上でなければならない",
            ));
        }

        let exists = files::exists(&directory)?;

        if exists && !directory.is_dir() {
            return Err(Error::new(
                ErrorCode::Io,
                format!("ディレクトリではない: {}", directory.display()),
            ));
        }

        if !exists && mode == RegionFileMode::ReadOnly {
            return Err(Error::new(
                ErrorCode::Io,
                format!("リージョンフォルダが存在しない: {}", directory.display()),
            ));
        }

        Ok(RegionFolder {
            directory,
            mode,
            cache: HashMap::new(),
            recently_used: VecDeque::new(),
            max_cached_regions,
            closed: false,
        })
    }

    /// 同時に開いておくリージョンファイル数の上限
    pub fn max_cached_regions(&self) -> usize {
        self.max_cached_regions
    }

    /// いま開いているリージョンファイル数
    pub fn cached_region_count(&self) -> usize {
        self.cache.len()
    }

    /// このフォルダのパス
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// このフォルダに存在するリージョンの座標を返す
    /// まだファイルの無いリージョンも、チャンクがあれば含める
    pub fn region_positions(&self) -> Result<Vec<RegionPos>> {
        self.ensure_open()?;
        let mut positions = HashSet::new();

        // フォルダがまだ無いなら、ファイルは1つも無い
        if files::exists(&self.directory)? {
            let scan_error = |error: std::io::Error| {
                Error::with_source(
                    ErrorCode::Io,
                    format!("リージョンフォルダを走査できない: {}", self.directory.display()),
                    error,
                )
            };

            // r.X.Z.mcaとして解釈できるファイルだけを拾う
            for entry in std::fs::read_dir(&self.directory).map_err(scan_error)? {
                let name = entry.map_err(scan_error)?.file_name().to_string_lossy().into_owned();

                // リージョンの名前でないファイルは無視する
                if let Some(position) = RegionPos::from_file_name(&name) {
                    positions.insert(position);
                }
            }
        }

        // まだ書き出していない新しいリージョンは、キャッシュから拾う
        for (position, file) in &self.cache {
            if file.has_any_chunk() {
                positions.insert(*position);
            }
        }

        // 走査順がファイルシステム依存にならないよう、座標で並べる
        let mut found: Vec<RegionPos> = positions.into_iter().collect();
        found.sort_by(|left, right| left.z.cmp(&right.z).then(left.x.cmp(&right.x)));
        Ok(found)
    }

    /// リージョンファイルを取得する
    /// 読み取り専用で存在しなければ`None`
    pub fn region(&mut self, region_x: i32, region_z: i32) -> Result<Option<&mut RegionFile>> {
        self.ensure_open()?;
        let position = RegionPos::new(region_x, region_z);

        if !self.cache.contains_key(&position) {
            let path = self.directory.join(position.file_name());

            // 読み取り専用では、存在しないリージョンは「チャンクが無い」としてNoneを返す
            if self.mode == RegionFileMode::ReadOnly && !files::exists(&path)? {
                return Ok(None);
            }

            // 開く前に空きを作る
            // 開いてからだと一瞬だけ上限を超える
            self.evict_until_below_limit()?;

            let opened = RegionFile::open(&path, self.mode)?;
            self.cache.insert(position, opened);
        }

        self.touch(position);
        Ok(self.cache.get_mut(&position))
    }

    /// 使ったリージョンを、最近使った列の末尾へ移す
    fn touch(&mut self, position: RegionPos) {
        // 既に列にあるなら、いったん外してから末尾へ積み直す
        if let Some(index) = self.recently_used.iter().position(|item| *item == position) {
            self.recently_used.remove(index);
        }

        self.recently_used.push_back(position);
    }

    /// 新しく1件開けるよう、上限を下回るまで古いものを閉じる
    ///
    /// 前に書き出せなかったリージョンは後回しにし、ほかに閉じられるものが無いときだけ試し直す
    /// 別のリージョンを開くたびに、同じ書き出しを繰り返さないため
    /// 書き出せないリージョンは開いたまま残し、次のものを閉じる
    /// 1つも閉じられなければ、最初のエラーを返す
    fn evict_until_below_limit(&mut self) -> Result<()> {
        let mut first_error = None;
        let mut candidates: Vec<RegionPos> = self.recently_used.iter().copied().collect();
        // 安定な並べ替えなので、それぞれの中では長く使っていない順のままになる
        candidates.sort_by_key(|position| {
            self.cache.get(position).is_some_and(RegionFile::flush_failed)
        });

        // 試す順に閉じ、上限を下回ったらやめる
        for position in candidates {
            // 空きができた
            if self.cache.len() < self.max_cached_regions {
                break;
            }

            // 列にあるリージョンは、必ずキャッシュにある
            if let Some(file) = self.cache.get_mut(&position) {
                // 閉じる前に必ず書き出す
                // 書き出せなければ、キャッシュに残し、使った順も変えずに次へ進む
                if let Err(error) = file.close() {
                    // 覚えるのは最初のエラーだけ
                    if first_error.is_none() {
                        first_error = Some(error);
                    }

                    continue;
                }
            }

            self.recently_used.retain(|item| *item != position);
            self.cache.remove(&position);
        }

        // 空きを作れなかった場合だけ、エラーを返す
        match first_error {
            Some(error) if self.cache.len() >= self.max_cached_regions => Err(error),
            _ => Ok(()),
        }
    }

    /// チャンクが存在するか
    pub fn has_chunk(&mut self, chunk_x: i32, chunk_z: i32) -> Result<bool> {
        match self.existing_region_for(chunk_x, chunk_z)? {
            Some(file) => file.has_chunk(chunk_x, chunk_z),
            None => Ok(false),
        }
    }

    /// チャンクをNBTとして読む
    /// 存在しなければ`None`
    pub fn read_chunk(&mut self, chunk_x: i32, chunk_z: i32) -> Result<Option<NbtCompound>> {
        match self.existing_region_for(chunk_x, chunk_z)? {
            Some(file) => file.read_chunk(chunk_x, chunk_z),
            None => Ok(None),
        }
    }

    /// チャンクをNBTとして書き込む
    ///
    /// 変更の無いリージョンを初めて変えるときは、ファイルを置き換えられるかを先に確かめる
    /// 置き換えられなければ、何も変えずに[`ErrorCode::Io`]を返す
    pub fn write_chunk(
        &mut self,
        chunk_x: i32,
        chunk_z: i32,
        tag: &NbtCompound,
        compression: super::region::ChunkCompression,
    ) -> Result<()> {
        let position = ChunkPos::new(chunk_x, chunk_z).region();
        self.changeable_region(position)?.write_chunk(chunk_x, chunk_z, tag, compression)
    }

    /// リージョンを開き、内容を変えられる状態かを確かめて返す
    pub(crate) fn changeable_region(&mut self, position: RegionPos) -> Result<&mut RegionFile> {
        let directory = self.directory.clone();

        match self.region(position.x, position.z)? {
            Some(file) => {
                // 書き出せないリージョンには変更を持たせない
                file.ensure_changeable()?;
                Ok(file)
            }
            None => Err(Error::new(
                ErrorCode::InvalidArgument,
                format!("読み取り専用のフォルダには書き込めない: {}", directory.display()),
            )),
        }
    }

    /// すでに組み立て済みのNBTをチャンクとして書き込む
    ///
    /// 既定のZlib圧縮を使う
    /// World層から呼ぶためのメソッド
    pub fn write_chunk_nbt(
        &mut self,
        chunk_x: i32,
        chunk_z: i32,
        tag: &NbtCompound,
    ) -> Result<()> {
        self.write_chunk(chunk_x, chunk_z, tag, super::region::ChunkCompression::Zlib)
    }

    /// チャンクを削除する
    /// 削除できたら`true`
    ///
    /// 消すチャンクがあり、変更の無いリージョンを初めて変えるときは、ファイルを置き換えられるかを先に確かめる
    /// 置き換えられなければ、何も変えずに[`ErrorCode::Io`]を返す
    pub fn delete_chunk(&mut self, chunk_x: i32, chunk_z: i32) -> Result<bool> {
        match self.existing_region_for(chunk_x, chunk_z)? {
            Some(file) => {
                // 消すチャンクが無ければ何も変わらないので、調べない
                if file.has_chunk(chunk_x, chunk_z)? {
                    file.ensure_changeable()?;
                }

                file.delete_chunk(chunk_x, chunk_z)
            }
            None => Ok(false),
        }
    }

    /// このフォルダに存在する全チャンクの座標を返す
    /// チャンク座標がi32に収まらないチャンクは返さない
    pub fn chunk_positions(&mut self) -> Result<Vec<ChunkPos>> {
        let positions = self.region_positions()?;
        let mut result = Vec::new();

        // リージョンごとに、その中のチャンクを順に集める
        for position in positions {
            // 存在するリージョンのチャンク座標を集める
            if let Some(file) = self.region(position.x, position.z)? {
                result.extend(file.chunk_positions()?);
            }
        }

        Ok(result)
    }

    /// 開いている全リージョンの変更を書き出す
    ///
    /// ファイルも変更も無いリージョンは書き出さず、空のファイルを作らない
    /// 1つ失敗しても残りをすべて試し、最初のエラーを返す
    pub fn flush(&mut self) -> Result<()> {
        self.ensure_open()?;
        let mut first_error = None;

        // 使われていない順に、開いているリージョンをすべて書き出す
        for position in &self.recently_used {
            // 列にあるリージョンは、必ずキャッシュにある
            if let Some(file) = self.cache.get_mut(position) {
                // 開いただけのリージョンから、空のファイルを作らない
                if file.is_untouched_new_file() {
                    continue;
                }

                if let Err(error) = file.flush() {
                    // 残りを書き出してから、最初のエラーを知らせる
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }

        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// 開いている全リージョンを閉じる
    ///
    /// 1つ失敗しても残りをすべて試し、最初のエラーを返す
    /// 失敗したリージョンは残り、フォルダは閉じないので、もう一度呼べば続きを行える
    pub fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }

        let mut first_error = None;
        // 閉じられたものから順にキャッシュから外すので、並びを写してからたどる
        let positions: Vec<RegionPos> = self.recently_used.iter().copied().collect();

        // 使われていない順に閉じ、閉じられたものをキャッシュから外す
        for position in positions {
            // 列にあるリージョンは、必ずキャッシュにある
            if let Some(file) = self.cache.get_mut(&position) {
                if let Err(error) = file.close() {
                    // 残りを閉じてから、最初のエラーを知らせる
                    if first_error.is_none() {
                        first_error = Some(error);
                    }

                    continue;
                }
            }

            self.cache.remove(&position);
            self.recently_used.retain(|item| *item != position);
        }

        if let Some(error) = first_error {
            return Err(error);
        }

        self.closed = true;
        Ok(())
    }

    /// 読み取りや削除の対象になるリージョンを返す
    /// ファイルもキャッシュも無ければ、開かずに`None`
    fn existing_region_for(&mut self, chunk_x: i32, chunk_z: i32) -> Result<Option<&mut RegionFile>> {
        self.ensure_open()?;
        let position = ChunkPos::new(chunk_x, chunk_z).region();

        // キャッシュに無いリージョンは、ファイルがあるかを調べる
        if !self.cache.contains_key(&position)
            && !files::exists(&self.directory.join(position.file_name()))?
        {
            return Ok(None);
        }

        self.region(position.x, position.z)
    }

    fn ensure_open(&self) -> Result<()> {
        if self.closed {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "既に閉じられたリージョンフォルダ",
            ));
        }

        Ok(())
    }
}
