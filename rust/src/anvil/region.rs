//! Anvilのリージョンファイル (`r.X.Z.mca`)
//! 32×32チャンクを格納する
//!
//! ファイル全体をメモリに読み込んで扱う
//! 実データのリージョンは数MB程度で、この方が「触っていないチャンクのバイト配置をそのまま保つ」ことを保証しやすい
//! 開いて何も変えずに[`RegionFile::flush`]すると、バイト単位で元と同じファイルになる
//! ただし空のファイルは、8KiBのヘッダだけのファイルになる
//!
//! 書き込みと削除は[`RegionFile::flush`]までメモリに置く
//! 書き出すファイルは一時ファイルに書いてから置き換えるので、途中で失敗しても元のファイルが残る

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::Compression as FlateLevel;

use crate::error::{Error, ErrorCode, Result};
use super::{files, lz4};
use crate::nbt::inflate;
use crate::nbt::tag::NbtCompound;
use crate::nbt::{read_bytes, write_bytes, Compression, NamedTag, NbtReadOptions, NbtWriteOptions};

/// セクタ長
pub const SECTOR_SIZE: usize = 4096;

/// ロケーションテーブルとタイムスタンプテーブルが占めるセクタ数
const HEADER_SECTORS: usize = 2;

/// 1リージョンに入るチャンク数
const CHUNK_COUNT: usize = 1024;

/// 1チャンクが確保できるセクタ数の上限（長さフィールドがu8のため）
const MAX_SECTORS: usize = 255;

/// リージョン内に収められるペイロードの上限
/// 超えると外部ファイルへ退避する
const MAX_INLINE_PAYLOAD: usize = (MAX_SECTORS * SECTOR_SIZE) - 5;

/// 1チャンクを展開した大きさの上限
/// 壊れたデータや悪意のあるデータで、メモリを使い切らないため
const MAX_CHUNK_BYTES: usize = 1 << 30;

/// リージョンファイル内でチャンクに使われる圧縮方式
///
/// NBT層の[`Compression`]とは違うものであることに注意
/// あちらはファイル全体の圧縮を表し、こちらはリージョン内の1チャンクに付く1バイトのIDを表す
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkCompression {
    /// GZip (RFC 1952)
    /// 実データではほぼ使われない
    Gzip,
    /// Zlib (RFC 1950)
    /// Minecraftが実際に書き出す方式
    Zlib,
    /// 無圧縮
    None,
    /// LZ4（独自ヘッダ付きのブロック連結）
    /// 読み込みのみ対応
    /// 展開は自前で行い、外部の依存は使わない
    Lz4,
    /// サードパーティ製サーバのカスタム方式
    /// 中身は解釈できない
    Custom,
}

impl ChunkCompression {
    /// 仕様が定める圧縮方式ID
    pub fn id(self) -> u8 {
        match self {
            ChunkCompression::Gzip => 1,
            ChunkCompression::Zlib => 2,
            ChunkCompression::None => 3,
            ChunkCompression::Lz4 => 4,
            ChunkCompression::Custom => 127,
        }
    }

    /// 適合性テストで言語間比較に使う識別子
    pub fn as_str(self) -> &'static str {
        match self {
            ChunkCompression::Gzip => "gzip",
            ChunkCompression::Zlib => "zlib",
            ChunkCompression::None => "none",
            ChunkCompression::Lz4 => "lz4",
            ChunkCompression::Custom => "custom",
        }
    }

    /// 圧縮方式IDから[`ChunkCompression`]を得る
    /// 未知のIDならエラー
    pub fn from_id(id: u8) -> Result<ChunkCompression> {
        // 仕様が定めるのは1・2・3・4・127の5種類だけ
        match id {
            1 => Ok(ChunkCompression::Gzip),
            2 => Ok(ChunkCompression::Zlib),
            3 => Ok(ChunkCompression::None),
            4 => Ok(ChunkCompression::Lz4),
            127 => Ok(ChunkCompression::Custom),
            other => Err(Error::new(
                ErrorCode::MalformedData,
                format!("未知の圧縮方式ID: {other}"),
            )),
        }
    }
}

/// リージョンファイルを開くときの動作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionFileMode {
    /// 読み取り専用
    /// 書き込み系の操作はエラーになる（`flush`は何もしない）
    ReadOnly,
    /// 読み書き
    /// ファイルが無ければ空のリージョンとして扱う
    ReadWrite,
}

/// リージョンの座標
/// 1リージョンは32×32チャンクを担当する
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RegionPos {
    /// リージョンX座標
    pub x: i32,
    /// リージョンZ座標
    pub z: i32,
}

impl RegionPos {
    /// 座標を指定して作る
    pub fn new(x: i32, z: i32) -> RegionPos {
        RegionPos { x, z }
    }

    /// このリージョンのファイル名（`r.X.Z.mca`）
    pub fn file_name(&self) -> String {
        format!("r.{}.{}.mca", self.x, self.z)
    }

    /// `r.X.Z.mca`形式のファイル名から座標を得る
    /// 解釈できなければ`None`
    ///
    /// 読んだ座標から[`RegionPos::file_name`]で作り直した名前が、入力と同じものだけを受け付ける
    pub fn from_file_name(file_name: &str) -> Option<RegionPos> {
        let parts: Vec<&str> = file_name.split('.').collect();

        // "r" "<x>" "<z>" "mca"の4つに分かれるはず
        if parts.len() != 4 || parts[0] != "r" || parts[3] != "mca" {
            return None;
        }

        let x = match parts[1].parse::<i32>() {
            Ok(value) => value,
            Err(_) => return None,
        };

        let z = match parts[2].parse::<i32>() {
            Ok(value) => value,
            Err(_) => return None,
        };

        let position = RegionPos { x, z };

        // +1や007のような別の書き方は受け付けない
        if position.file_name() != file_name {
            return None;
        }

        Some(position)
    }
}

/// チャンクの絶対座標
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkPos {
    /// 絶対チャンクX座標
    pub x: i32,
    /// 絶対チャンクZ座標
    pub z: i32,
}

impl ChunkPos {
    /// 座標を指定して作る
    pub fn new(x: i32, z: i32) -> ChunkPos {
        ChunkPos { x, z }
    }

    /// このチャンクを含むリージョンの座標
    ///
    /// Rustの`>>`は符号付き整数では算術右シフトなので、負の座標でも正しく求まる
    pub fn region(&self) -> RegionPos {
        RegionPos::new(self.x >> 5, self.z >> 5)
    }

    /// リージョン内でのX位置 (0..31)
    pub fn local_x(&self) -> i32 {
        self.x & 31
    }

    /// リージョン内でのZ位置 (0..31)
    pub fn local_z(&self) -> i32 {
        self.z & 31
    }

    /// ロケーションテーブル内の添字 (0..1023)
    pub fn index(&self) -> usize {
        (self.local_x() + (self.local_z() * 32)) as usize
    }
}

/// リージョンファイルに格納されたままの、圧縮済みチャンクデータ
///
/// 本ライブラリが解釈できない圧縮方式（カスタム方式）のチャンクでも、これなら取り出せる
/// バックアップや別ツールへの受け渡しに使う
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawChunk {
    /// この本体に使われている圧縮方式
    pub compression: ChunkCompression,
    /// 圧縮されたままの本体
    pub data: Vec<u8>,
    /// 外部ファイル`c.X.Z.mcc`に格納されていたか
    pub external: bool,
}

impl RawChunk {
    /// 内部格納のチャンクとして作る
    pub fn new(compression: ChunkCompression, data: Vec<u8>) -> RawChunk {
        RawChunk { compression, data, external: false }
    }
}

/// リージョンファイル1つ分
pub struct RegionFile {
    path: PathBuf,
    directory: PathBuf,
    mode: RegionFileMode,
    region_x: i32,
    region_z: i32,
    offsets: Vec<usize>,
    sector_counts: Vec<usize>,
    timestamps: Vec<i32>,
    data: Vec<u8>,
    dirty: bool,
    closed: bool,
    /// 最後の書き出しに失敗したか
    flush_failed: bool,
    /// 開いたときにファイルがまだ無かったか
    /// 無ければ、変更が無くても書き出すときに作る
    missing_on_disk: bool,
    /// まだ書き出していない`.mcc`の変更
    /// 添字ごとに、書く内容か、削除を表す`None`を持つ
    pending_external: BTreeMap<usize, Option<Vec<u8>>>,
}

impl RegionFile {
    /// リージョンファイルを開く
    ///
    /// `path`は`r.X.Z.mca`という名前でなければならない
    /// 座標はファイル名から読み取る
    pub fn open(path: impl AsRef<Path>, mode: RegionFileMode) -> Result<RegionFile> {
        let path = path.as_ref();

        let file_name = match path.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => String::new(),
        };

        let position = match RegionPos::from_file_name(&file_name) {
            Some(value) => value,
            None => {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    format!("リージョンファイル名として解釈できない: {file_name}"),
                ))
            }
        };

        // FIFOやデバイスは読まずにIOにする
        let exists = files::regular_file_exists(path)?;

        let data = if exists {
            match std::fs::read(path) {
                Ok(bytes) => bytes,
                Err(error) => {
                    return Err(Error::with_source(
                        ErrorCode::Io,
                        format!("ファイルを読めない: {}", path.display()),
                        error,
                    ))
                }
            }
        } else if mode == RegionFileMode::ReadWrite {
            // 読み書きモードなら、存在しないファイルは空のリージョンとして扱う
            vec![0u8; HEADER_SECTORS * SECTOR_SIZE]
        } else {
            return Err(Error::new(
                ErrorCode::Io,
                format!("ファイルが存在しない: {}", path.display()),
            ));
        };

        let directory = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };

        let mut region = RegionFile {
            path: path.to_path_buf(),
            directory,
            mode,
            region_x: position.x,
            region_z: position.z,
            offsets: vec![0; CHUNK_COUNT],
            sector_counts: vec![0; CHUNK_COUNT],
            timestamps: vec![0; CHUNK_COUNT],
            data,
            dirty: false,
            closed: false,
            flush_failed: false,
            missing_on_disk: !exists,
            pending_external: BTreeMap::new(),
        };

        region.parse_header()?;
        Ok(region)
    }

    /// このリージョンのX座標
    pub fn region_x(&self) -> i32 {
        self.region_x
    }

    /// このリージョンのZ座標
    pub fn region_z(&self) -> i32 {
        self.region_z
    }

    /// ヘッダを解析し、ロケーションとタイムスタンプを取り込む
    fn parse_header(&mut self) -> Result<()> {
        // 空ファイルは「チャンクが1つも無いリージョン」として受け入れる
        if self.data.is_empty() {
            self.data = vec![0u8; HEADER_SECTORS * SECTOR_SIZE];
            return Ok(());
        }

        if self.data.len() < HEADER_SECTORS * SECTOR_SIZE {
            return Err(Error::new(
                ErrorCode::MalformedData,
                format!(
                    "ヘッダが足りない: {} バイト（最低 {} バイト必要）",
                    self.data.len(),
                    HEADER_SECTORS * SECTOR_SIZE
                ),
            ));
        }

        let file_length = self.data.len();

        // 最後のチャンクのデータの直後でファイルが終わり、長さが4096の倍数になっていないことがある
        // 足りない分をゼロで埋め、ほかのファイルと同じようにセクタ単位で扱う
        if file_length % SECTOR_SIZE != 0 {
            self.data
                .resize(file_length + (SECTOR_SIZE - (file_length % SECTOR_SIZE)), 0);
        }

        let total_sectors = self.data.len() / SECTOR_SIZE;
        let mut sector_owner: HashMap<usize, usize> = HashMap::new();

        // ロケーションテーブルの1024エントリを順に取り込む
        for index in 0..CHUNK_COUNT {
            let entry = self.read_unsigned(index * 4, 4);
            let offset = (entry >> 8) as usize;
            let count = (entry & 0xFF) as usize;

            self.timestamps[index] =
                self.read_unsigned(SECTOR_SIZE + (index * 4), 4) as u32 as i32;

            if offset == 0 && count == 0 {
                continue;
            }

            if offset < HEADER_SECTORS {
                return Err(Error::new(
                    ErrorCode::MalformedData,
                    format!("チャンク {index} のオフセットがヘッダ領域を指している: {offset}"),
                ));
            }

            if count == 0 {
                return Err(Error::new(
                    ErrorCode::MalformedData,
                    format!("チャンク {index} のセクタ数が 0 なのにオフセットが設定されている"),
                ));
            }

            if offset + count > total_sectors {
                return Err(Error::new(
                    ErrorCode::MalformedData,
                    format!("チャンク {index} の割り当てがファイル外へはみ出している"),
                ));
            }

            // ゼロで埋めた部分まで割り当てが続くチャンクは、データが元のファイルの中で終わっていなければならない
            if (offset + count) * SECTOR_SIZE > file_length {
                self.ensure_data_within_file(index, offset * SECTOR_SIZE, file_length)?;
            }

            // 同じセクタを2つのチャンクが指していたら、どちらかがおかしくなっている
            for sector in offset..offset + count {
                if let Some(owner) = sector_owner.insert(sector, index) {
                    return Err(Error::new(
                        ErrorCode::MalformedData,
                        format!("セクタ {sector} がチャンク {owner} とチャンク {index} で重複している"),
                    ));
                }
            }

            self.offsets[index] = offset;
            self.sector_counts[index] = count;
        }

        Ok(())
    }

    /// チャンクのデータ（長さの4バイトを含む）が元のファイルの中で終わっているかを確かめる
    fn ensure_data_within_file(&self, index: usize, start: usize, file_length: usize) -> Result<()> {
        // 長さの4バイトを読み切れなければ、データの終わりが分からない
        if start + 4 > file_length {
            return Err(Error::new(
                ErrorCode::MalformedData,
                format!("チャンク{index}のデータがファイルの終わりで切れている"),
            ));
        }

        let length = self.read_unsigned(start, 4) as u32 as i32;

        // 埋めたゼロをデータとして読まないよう、元のファイルの長さと比べる
        if start as i64 + 4 + length as i64 > file_length as i64 {
            return Err(Error::new(
                ErrorCode::MalformedData,
                format!("チャンク{index}のデータがファイルの終わりで切れている"),
            ));
        }

        Ok(())
    }

    /// ロケーションテーブルとタイムスタンプテーブルを先頭2セクタへ書き戻す
    fn write_header(&mut self) {
        // ロケーションテーブルとタイムスタンプテーブルを、添字順に組み立て直す
        for index in 0..CHUNK_COUNT {
            let entry = ((self.offsets[index] as u64) << 8) | (self.sector_counts[index] as u64);
            self.write_unsigned(index * 4, entry, 4);
            self.write_unsigned(
                SECTOR_SIZE + (index * 4),
                self.timestamps[index] as u32 as u64,
                4,
            );
        }
    }

    /// 指定した座標がこのリージョンの担当範囲にあるか確認し、添字を返す
    fn index_of(&self, chunk_x: i32, chunk_z: i32) -> Result<usize> {
        let position = ChunkPos::new(chunk_x, chunk_z);
        let region = position.region();

        if region.x != self.region_x || region.z != self.region_z {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!(
                    "チャンク ({chunk_x}, {chunk_z}) はリージョン ({}, {}) の担当外",
                    self.region_x, self.region_z
                ),
            ));
        }

        Ok(position.index())
    }

    fn ensure_writable(&self) -> Result<()> {
        if self.mode == RegionFileMode::ReadOnly {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "読み取り専用で開いたリージョンには書き込めない",
            ));
        }

        Ok(())
    }

    fn ensure_open(&self) -> Result<()> {
        if self.closed {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "既に閉じられたリージョンファイル",
            ));
        }

        Ok(())
    }

    /// チャンクが存在するか
    pub fn has_chunk(&self, chunk_x: i32, chunk_z: i32) -> Result<bool> {
        self.ensure_open()?;
        let index = self.index_of(chunk_x, chunk_z)?;
        Ok(self.sector_counts[index] > 0)
    }

    /// 存在するチャンクの座標を、ロケーションテーブルの並び順で返す
    /// チャンク座標がi32に収まらないチャンクは返さない
    pub fn chunk_positions(&self) -> Result<Vec<ChunkPos>> {
        self.ensure_open()?;
        let mut result = Vec::new();

        // i32の範囲の両端はリージョンの境目と一致するので、先頭のチャンクが収まれば全チャンクが収まる
        let (Some(base_x), Some(base_z)) =
            (self.region_x.checked_mul(32), self.region_z.checked_mul(32))
        else {
            return Ok(result);
        };

        // 添字の昇順に走査する（local_zが外、local_xが内）
        for index in 0..CHUNK_COUNT {
            if self.sector_counts[index] == 0 {
                continue;
            }

            let local_x = (index % 32) as i32;
            let local_z = (index / 32) as i32;
            result.push(ChunkPos::new(base_x + local_x, base_z + local_z));
        }

        Ok(result)
    }

    /// チャンクの最終更新時刻（Unix秒）
    /// タイムスタンプテーブルの値をそのまま返すため、チャンクが無くても0とは限らない
    pub fn timestamp(&self, chunk_x: i32, chunk_z: i32) -> Result<i32> {
        self.ensure_open()?;
        let index = self.index_of(chunk_x, chunk_z)?;
        Ok(self.timestamps[index])
    }

    /// チャンクの最終更新時刻を設定する
    pub fn set_timestamp(&mut self, chunk_x: i32, chunk_z: i32, value: i32) -> Result<()> {
        self.ensure_open()?;
        self.ensure_writable()?;
        let index = self.index_of(chunk_x, chunk_z)?;
        self.timestamps[index] = value;
        self.dirty = true;
        Ok(())
    }

    /// チャンクを圧縮されたまま取り出す
    /// 存在しなければ`None`
    pub fn read_chunk_raw(&self, chunk_x: i32, chunk_z: i32) -> Result<Option<RawChunk>> {
        self.ensure_open()?;
        let index = self.index_of(chunk_x, chunk_z)?;
        self.read_raw_at(index)
    }

    /// 添字のチャンクを圧縮されたまま取り出す
    /// 存在しなければ`None`
    fn read_raw_at(&self, index: usize) -> Result<Option<RawChunk>> {
        if self.sector_counts[index] == 0 {
            return Ok(None);
        }

        let start = self.offsets[index] * SECTOR_SIZE;
        let length = self.read_unsigned(start, 4) as u32 as i32;
        let scheme_byte = self.data[start + 4];

        let (chunk_x, chunk_z) = self.coordinates_of(index);

        if length < 1 {
            return Err(Error::new(
                ErrorCode::MalformedData,
                format!("チャンク ({chunk_x}, {chunk_z}) の length が不正: {length}"),
            ));
        }

        // 4を足すと桁あふれする値があるので、右辺から引いて比べる
        if length as usize > (self.sector_counts[index] * SECTOR_SIZE) - 4 {
            return Err(Error::new(
                ErrorCode::MalformedData,
                format!("チャンク ({chunk_x}, {chunk_z}) の length が確保セクタ数を超えている"),
            ));
        }

        let external = (scheme_byte & 0x80) != 0;
        let compression = ChunkCompression::from_id(scheme_byte & 0x7F)?;

        if external {
            // まだ書き出していない内容があれば、ディスクの.mccより先に使う
            if let Some(Some(pending)) = self.pending_external.get(&index) {
                let data = pending.clone();
                return Ok(Some(RawChunk { compression, data, external: true }));
            }

            // 最上位ビットが立っている場合、本体はc.X.Z.mccにある
            let payload = self.read_external_file(index)?;
            return Ok(Some(RawChunk { compression, data: payload, external: true }));
        }

        let body = self.data[start + 5..start + 4 + length as usize].to_vec();
        Ok(Some(RawChunk { compression, data: body, external: false }))
    }

    /// チャンクをNBTとして読む
    /// 存在しなければ`None`
    ///
    /// 圧縮されたチャンクは、展開した大きさが1GiBを超えると[`ErrorCode::LimitExceeded`]
    pub fn read_chunk(&self, chunk_x: i32, chunk_z: i32) -> Result<Option<NbtCompound>> {
        let raw = match self.read_chunk_raw(chunk_x, chunk_z)? {
            Some(value) => value,
            None => return Ok(None),
        };

        let plain = decompress_chunk(&raw, MAX_CHUNK_BYTES)?;
        let options =
            NbtReadOptions { compression: Compression::None, ..NbtReadOptions::default() };
        Ok(Some(read_bytes(&plain, &options)?.tag))
    }

    /// チャンクをNBTとして書き込む
    pub fn write_chunk(
        &mut self,
        chunk_x: i32,
        chunk_z: i32,
        tag: &NbtCompound,
        compression: ChunkCompression,
    ) -> Result<()> {
        let options = NbtWriteOptions::uncompressed();
        let plain = write_bytes(&NamedTag::new("", tag.clone()), &options)?;
        let payload = compress_chunk(&plain, compression)?;
        self.write_chunk_raw(chunk_x, chunk_z, &RawChunk::new(compression, payload))
    }

    /// 圧縮済みのチャンクをそのまま書き込む
    pub fn write_chunk_raw(&mut self, chunk_x: i32, chunk_z: i32, raw: &RawChunk) -> Result<()> {
        self.ensure_open()?;
        self.ensure_writable()?;

        let index = self.index_of(chunk_x, chunk_z)?;
        let use_external = raw.data.len() > MAX_INLINE_PAYLOAD;

        let payload: Vec<u8>;
        let scheme_byte: u8;

        if use_external {
            // 255セクタ（約1MiB）に収まらないチャンクは外部ファイルへ退避し、リージョンには目印だけ残す
            payload = Vec::new();
            scheme_byte = raw.compression.id() | 0x80;
        } else {
            payload = raw.data.clone();
            scheme_byte = raw.compression.id();
        }

        let needed = (4 + 1 + payload.len()).div_ceil(SECTOR_SIZE);

        if needed > MAX_SECTORS {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!("チャンクが大きすぎる: {needed} セクタ（上限 {MAX_SECTORS}）"),
            ));
        }

        let start = self.allocate_sectors(index, needed);

        // 確保した領域をゼロで埋めてから書く（前の内容を残さないため）
        for offset in start * SECTOR_SIZE..(start + needed) * SECTOR_SIZE {
            self.data[offset] = 0;
        }

        let position = start * SECTOR_SIZE;
        self.write_unsigned(position, (1 + payload.len()) as u64, 4);
        self.data[position + 4] = scheme_byte;
        self.data[position + 5..position + 5 + payload.len()].copy_from_slice(&payload);

        // .mccは書き出すまで触らない
        // 内部に収まる場合は、残っている.mccを書き出すときに消す
        if use_external {
            self.pending_external.insert(index, Some(raw.data.clone()));
        } else {
            self.pending_external.insert(index, None);
        }

        self.offsets[index] = start;
        self.sector_counts[index] = needed;
        self.timestamps[index] = current_unix_seconds();
        self.dirty = true;
        Ok(())
    }

    /// チャンクを削除する
    /// 削除できたら`true`
    pub fn delete_chunk(&mut self, chunk_x: i32, chunk_z: i32) -> Result<bool> {
        self.ensure_open()?;
        self.ensure_writable()?;

        let index = self.index_of(chunk_x, chunk_z)?;

        if self.sector_counts[index] == 0 {
            return Ok(false);
        }

        self.pending_external.insert(index, None);
        self.offsets[index] = 0;
        self.sector_counts[index] = 0;
        self.timestamps[index] = 0;
        self.dirty = true;
        Ok(true)
    }

    /// 必要なセクタ数を確保し、開始セクタ番号を返す
    ///
    /// 既存の割り当てがちょうど同じ大きさなら、その場所をそのまま使う
    /// そうでなければ先頭から空き領域を探し、無ければ末尾へ追加する
    fn allocate_sectors(&mut self, index: usize, needed: usize) -> usize {
        // 大きさが変わらないなら動かさない
        // 触っていないチャンクの配置を保つため
        if self.sector_counts[index] == needed {
            return self.offsets[index];
        }

        let used = self.build_sector_usage(index);
        let total_sectors = self.data.len() / SECTOR_SIZE;
        let mut run = 0usize;

        // 先頭から連続した空き領域を探す
        for sector in HEADER_SECTORS..total_sectors {
            // 使用中のセクタに当たったら、空きの連続はそこで途切れる
            if used[sector] {
                run = 0;
                continue;
            }

            run += 1;

            if run == needed {
                return sector - needed + 1;
            }
        }

        // 見つからなければ末尾へ追加する
        // 末尾の空きは再利用できる
        let start = total_sectors - run;
        self.data.resize((start + needed) * SECTOR_SIZE, 0);
        start
    }

    /// セクタの使用状況を作る
    /// `ignore_index`のチャンクは空きとして扱う
    fn build_sector_usage(&self, ignore_index: usize) -> Vec<bool> {
        let total_sectors = self.data.len() / SECTOR_SIZE;
        let mut used = vec![false; total_sectors];

        // ヘッダの2セクタは常に使用中
        for sector in used.iter_mut().take(HEADER_SECTORS.min(total_sectors)) {
            *sector = true;
        }

        // 他のチャンクが占めているセクタに印を付ける
        for other in 0..CHUNK_COUNT {
            if other == ignore_index || self.sector_counts[other] == 0 {
                continue;
            }

            let start = self.offsets[other];

            // 他のチャンクが占めるセクタに印を付ける
            for sector in start..start + self.sector_counts[other] {
                // ファイル長を超える位置は既に検証で弾いているが、念のため範囲を確かめる
                if sector < total_sectors {
                    used[sector] = true;
                }
            }
        }

        used
    }

    /// 全チャンクを隙間なく詰め直す
    /// 断片化したファイルを縮めたいときに使う
    pub fn optimize(&mut self) -> Result<()> {
        self.ensure_open()?;
        self.ensure_writable()?;

        let mut collected: Vec<(usize, RawChunk)> = Vec::new();

        // 先に全チャンクを取り出してから、新しい配置で書き直す
        for index in 0..CHUNK_COUNT {
            if self.sector_counts[index] == 0 {
                continue;
            }

            // 座標はi32に収まらないことがあるので、添字のまま読む
            if let Some(value) = self.read_raw_at(index)? {
                collected.push((index, value));
            }
        }

        let saved_timestamps = self.timestamps.clone();
        self.data = vec![0u8; HEADER_SECTORS * SECTOR_SIZE];
        self.offsets = vec![0; CHUNK_COUNT];
        self.sector_counts = vec![0; CHUNK_COUNT];

        let mut next_sector = HEADER_SECTORS;

        // 添字の昇順に、先頭から詰めて配置する
        for (index, raw) in collected {
            let payload: Vec<u8>;
            let scheme_byte: u8;

            // 外部ファイルへ退避したチャンクは、本体を持たず印だけを書く
            if raw.external {
                payload = Vec::new();
                scheme_byte = raw.compression.id() | 0x80;
            } else {
                payload = raw.data;
                scheme_byte = raw.compression.id();
            }

            let needed = (4 + 1 + payload.len()).div_ceil(SECTOR_SIZE);
            self.data.resize((next_sector + needed) * SECTOR_SIZE, 0);

            let position = next_sector * SECTOR_SIZE;
            self.write_unsigned(position, (1 + payload.len()) as u64, 4);
            self.data[position + 4] = scheme_byte;
            self.data[position + 5..position + 5 + payload.len()].copy_from_slice(&payload);

            self.offsets[index] = next_sector;
            self.sector_counts[index] = needed;
            next_sector += needed;
        }

        self.timestamps = saved_timestamps;
        self.dirty = true;
        Ok(())
    }

    /// 変更をファイルへ書き出す
    /// 開いてから変更が無く、ファイルが既にあれば何もしない
    ///
    /// 新しい内容は一時ファイルに書いて同期してから、`.mcc`、`.mca`の順に置き換え、最後に要らない`.mcc`を消す
    ///
    /// 書き出せない場合は[`ErrorCode::Io`]を返す
    /// 変更はメモリに残るので、もう一度呼べば書き出せる
    pub fn flush(&mut self) -> Result<()> {
        self.flush_with(&files::Disk)
    }

    /// ファイル操作を指定して書き出す
    fn flush_with(&mut self, ops: &dyn files::FileOps) -> Result<()> {
        self.ensure_open()?;

        if self.mode == RegionFileMode::ReadOnly {
            return Ok(());
        }

        // 変更が無く、ファイルも既にあるなら書き出さない
        // 読んだだけのリージョンを書き直すと、長さが4096の倍数でないファイルの末尾が埋まってしまう
        if !self.dirty && !self.missing_on_disk {
            return Ok(());
        }

        self.write_header();
        // 読み書きで開いたフォルダがまだ無ければ、書き出す前に作る
        let saved = self.ensure_directory(ops).and_then(|()| {
            self.save(ops).map_err(|error| {
                Error::with_source(
                    ErrorCode::Io,
                    format!("ファイルへ書けない: {}", self.path.display()),
                    error,
                )
            })
        });
        // フォルダが追い出しの順を決められるよう、書き出せたかを覚えておく
        self.flush_failed = saved.is_err();
        saved?;

        self.pending_external.clear();
        self.dirty = false;
        self.missing_on_disk = false;
        Ok(())
    }

    /// `.mcc`と`.mca`を置き換えてから、要らない`.mcc`を消す
    fn save(&self, ops: &dyn files::FileOps) -> Result<()> {
        let mut writes = Vec::new();
        let mut removals = Vec::new();

        // 何かを変える前に、置き換えるファイルと消すファイルをすべて調べる
        for (&index, data) in &self.pending_external {
            let external = self.external_path(index);

            match data {
                None => {
                    // 消すのは、通常のファイル、それを指すリンク、リンク先の無いリンクだけ
                    files::regular_file_exists(&external)?;
                    removals.push(external);
                }
                Some(bytes) => {
                    let target = files::resolve_link(&external)?;
                    files::ensure_replaceable(&target, ops)?;
                    writes.push(files::Replacement::new(target, bytes.as_slice()));
                }
            }
        }

        let region_target = files::resolve_link(&self.path)?;
        files::ensure_replaceable(&region_target, ops)?;
        // .mccを先に置き換え、.mcaを最後にする
        writes.push(files::Replacement::new(region_target, self.data.as_slice()));
        files::replace(&writes, ops)?;

        // 新しい.mcaから参照されなくなった.mccを消す
        for external in removals {
            files::remove_if_exists(&external, ops)?;
        }

        Ok(())
    }

    /// ファイルがまだ無く、変更も無いか
    /// このまま書き出すと、チャンクの無いファイルができる
    pub(super) fn is_untouched_new_file(&self) -> bool {
        self.missing_on_disk && !self.dirty
    }

    /// 最後の書き出しに失敗したままか
    pub(super) fn flush_failed(&self) -> bool {
        self.flush_failed
    }

    /// 変更の無いリージョンを初めて変える前に、ファイルを置き換えられるか確かめる
    /// ファイルが書き込めることに加えて、置き換え先のフォルダに一時ファイルを作れることを調べる
    ///
    /// 書き出せないリージョンが変更を持つと追い出せなくなるので、フォルダはメモリを変える前にここで断る
    pub(super) fn ensure_changeable(&self) -> Result<()> {
        // すでに変更があるリージョンと、書き出さないリージョンは調べない
        if self.dirty || self.mode == RegionFileMode::ReadOnly {
            return Ok(());
        }

        // リンクなら、実際に置き換える先を調べる
        let checked = files::resolve_link(&self.path).and_then(|target| {
            files::ensure_replaceable(&target, &files::Disk)?;
            files::ensure_temporary_creatable(&target)
        });
        checked.map_err(|error| {
            Error::with_source(
                ErrorCode::Io,
                format!("ファイルを置き換えられない: {}", self.path.display()),
                error,
            )
        })
    }

    /// チャンクが1つでもあるか
    /// 閉じたあとでも調べられる
    pub(super) fn has_any_chunk(&self) -> bool {
        self.sector_counts.iter().any(|&count| count > 0)
    }

    /// 現在の内容をバイト列として組み立てる
    /// ファイルには書かない
    pub fn to_bytes(&mut self) -> Result<Vec<u8>> {
        self.ensure_open()?;
        self.write_header();
        Ok(self.data.clone())
    }

    /// 変更があれば書き出してから閉じる
    pub fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }

        // 読み書きで開いていて変更があるなら、閉じる前に書き出す
        if self.dirty && self.mode == RegionFileMode::ReadWrite {
            self.flush()?;
        }

        self.closed = true;
        Ok(())
    }

    // -- バイト操作 ---------------------------------------------------------

    /// 指定位置からビッグエンディアンで読む
    fn read_unsigned(&self, position: usize, count: usize) -> u64 {
        let mut value: u64 = 0;

        // 上位バイトから順に積み上げる
        for offset in 0..count {
            value = (value << 8) | self.data[position + offset] as u64;
        }

        value
    }

    /// 指定位置へビッグエンディアンで書く
    fn write_unsigned(&mut self, position: usize, value: u64, count: usize) {
        // 上位バイトから順に取り出す
        for offset in 0..count {
            self.data[position + offset] =
                ((value >> ((count - 1 - offset) * 8)) & 0xFF) as u8;
        }
    }

    // -- 外部ファイル (.mcc) ------------------------------------------------

    /// 添字のチャンクの絶対座標
    /// ファイル名のリージョン座標が大きいとi32に収まらないので、64ビットで返す
    fn coordinates_of(&self, index: usize) -> (i64, i64) {
        (
            (i64::from(self.region_x) * 32) + (index % 32) as i64,
            (i64::from(self.region_z) * 32) + (index / 32) as i64,
        )
    }

    fn external_path(&self, index: usize) -> PathBuf {
        let (chunk_x, chunk_z) = self.coordinates_of(index);
        self.directory.join(format!("c.{chunk_x}.{chunk_z}.mcc"))
    }

    fn read_external_file(&self, index: usize) -> Result<Vec<u8>> {
        let external = self.external_path(index);
        // FIFOやデバイスは読まずにIOにする
        files::regular_file_exists(&external)?;

        std::fs::read(&external).map_err(|error| {
            // ファイルが無いのはデータの誤り、それ以外は入出力の失敗
            if error.kind() == std::io::ErrorKind::NotFound {
                return Error::with_source(
                    ErrorCode::MalformedData,
                    format!("外部チャンクファイルが無い: {}", external.display()),
                    error,
                );
            }

            Error::with_source(
                ErrorCode::Io,
                format!("外部チャンクファイルを読めない: {}", external.display()),
                error,
            )
        })
    }

    /// ファイルを置くディレクトリが無ければ作る
    /// 読むだけの操作で空のディレクトリができないよう、書き出す直前にだけ呼ぶ
    fn ensure_directory(&self, ops: &dyn files::FileOps) -> Result<()> {
        files::create_directories(&self.directory, ops).map_err(|error| {
            Error::with_source(
                ErrorCode::Io,
                format!("ディレクトリを作れない: {}", self.directory.display()),
                error,
            )
        })
    }
}

impl Drop for RegionFile {
    fn drop(&mut self) {
        // 書き忘れを防ぐため、破棄時にも書き出しを試みる
        // 失敗は握り潰すしかない
        let _ = self.close();
    }
}

fn current_unix_seconds() -> i32 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_secs() as i32,
        Err(_) => 0,
    }
}

/// 圧縮済みペイロードを展開する
/// 展開した大きさが`max_size`バイトを超えたら、途中で打ち切って`LIMIT_EXCEEDED`
/// 無圧縮のチャンクは展開しないので、そのまま返す
fn decompress_chunk(raw: &RawChunk, max_size: usize) -> Result<Vec<u8>> {
    match raw.compression {
        ChunkCompression::None => Ok(raw.data.clone()),
        // gzipとzlibはNBTの読み込みと同じ決まりで展開する
        ChunkCompression::Gzip => inflate::gunzip(&raw.data, max_size as i64),
        ChunkCompression::Zlib => inflate::unzlib(&raw.data, max_size as i64),
        // LZ4は読み込みのみ対応
        ChunkCompression::Lz4 => lz4::decompress(&raw.data, max_size),
        other => Err(Error::new(
            ErrorCode::UnsupportedFeature,
            format!(
                "{} 圧縮のチャンクは扱えない。生バイトAPI (read_chunk_raw) を使うこと",
                other.as_str()
            ),
        )),
    }
}

/// ペイロードを指定の方式で圧縮する
fn compress_chunk(plain: &[u8], compression: ChunkCompression) -> Result<Vec<u8>> {
    match compression {
        ChunkCompression::None => Ok(plain.to_vec()),
        ChunkCompression::Gzip => {
            let mut encoder = GzEncoder::new(Vec::new(), FlateLevel::best());
            encoder.write_all(plain)?;
            Ok(encoder.finish()?)
        }
        ChunkCompression::Zlib => {
            let mut encoder = ZlibEncoder::new(Vec::new(), FlateLevel::best());
            encoder.write_all(plain)?;
            Ok(encoder.finish()?)
        }
        other => Err(Error::new(
            ErrorCode::UnsupportedFeature,
            format!("この圧縮方式では書き込めない: {}", other.as_str()),
        )),
    }
}

impl fmt::Display for RegionPos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RegionPos({}, {})", self.x, self.z)
    }
}

impl fmt::Display for ChunkPos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ChunkPos({}, {})", self.x, self.z)
    }
}

impl fmt::Display for RawChunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RawChunk({}, {} バイト, external={})",
            self.compression.as_str(),
            self.data.len(),
            self.external
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::time::Duration;

    use super::*;
    use crate::anvil::files::recording::Recorder;
    use crate::anvil::files::FileOps;

    /// テストごとの一時フォルダを空にして作る
    fn work_directory(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("springnbt-region-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// .mccへ退避される大きさの生データ
    fn external() -> RawChunk {
        RawChunk::new(ChunkCompression::None, vec![7; MAX_INLINE_PAYLOAD + 1])
    }

    /// 上限を指定して展開した結果の長さかエラーの分類を返す
    fn decompressed_length(
        compression: ChunkCompression,
        data: &[u8],
        max_size: usize,
    ) -> std::result::Result<usize, ErrorCode> {
        // エラーは分類だけを比べる
        match decompress_chunk(&RawChunk::new(compression, data.to_vec()), max_size) {
            Ok(plain) => Ok(plain.len()),
            Err(error) => Err(error.code()),
        }
    }

    /// LZ4Blockのブロックを1つ組み立てる
    fn lz4_block(method: u8, original: i32, body: &[u8]) -> Vec<u8> {
        let mut block = b"LZ4Block".to_vec();
        block.push(method);
        block.extend_from_slice(&(body.len() as i32).to_le_bytes());
        block.extend_from_slice(&original.to_le_bytes());
        block.extend_from_slice(&0i32.to_le_bytes());
        block.extend_from_slice(body);
        block
    }

    #[test]
    fn zlibとgzipは展開した大きさが上限を超えるとlimit_exceeded() {
        let plain = vec![0u8; 100_000];

        // zlibとgzipの両方で確かめる
        for compression in [ChunkCompression::Zlib, ChunkCompression::Gzip] {
            let data = compress_chunk(&plain, compression).unwrap();
            assert_eq!(Ok(100_000), decompressed_length(compression, &data, 100_000));
            assert_eq!(
                Err(ErrorCode::LimitExceeded),
                decompressed_length(compression, &data, 99_999)
            );
        }
    }

    #[test]
    fn gzipは後ろに続くメンバーも上限に数える() {
        let member = compress_chunk(&[0u8; 100], ChunkCompression::Gzip).unwrap();
        let data = [member.clone(), member].concat();

        assert_eq!(Ok(200), decompressed_length(ChunkCompression::Gzip, &data, 200));
        assert_eq!(
            Err(ErrorCode::LimitExceeded),
            decompressed_length(ChunkCompression::Gzip, &data, 199)
        );
    }

    #[test]
    fn lz4は全ブロックの合計が上限を超えるとlimit_exceeded() {
        // 無圧縮の100バイトのブロックと、1つのマッチで100バイトになる圧縮ブロック
        let stored = lz4_block(0x10, 100, &[1; 100]);
        let packed = lz4_block(0x20, 100, &[0x1F, 0x41, 0x01, 0x00, 80]);
        let data = [stored, packed].concat();

        assert_eq!(Ok(200), decompressed_length(ChunkCompression::Lz4, &data, 200));
        assert_eq!(
            Err(ErrorCode::LimitExceeded),
            decompressed_length(ChunkCompression::Lz4, &data, 199)
        );
        assert_eq!(
            Err(ErrorCode::LimitExceeded),
            decompressed_length(ChunkCompression::Lz4, &data, 99)
        );
    }

    #[test]
    fn lz4は宣言だけが上限を超えるブロックも展開しない() {
        // 本体は1バイトしか無いが、宣言は上限を超える
        let data = lz4_block(0x20, 200, &[0]);

        assert_eq!(
            Err(ErrorCode::LimitExceeded),
            decompressed_length(ChunkCompression::Lz4, &data, 100)
        );
        // 上限に収まる宣言なら、壊れたデータとして扱う
        assert_eq!(
            Err(ErrorCode::MalformedData),
            decompressed_length(ChunkCompression::Lz4, &data, 200)
        );
    }

    #[test]
    fn 名前の変更をすべて終えてからフォルダを同期し_そのあと要らないmccを消す() {
        let work = work_directory("sync-order");
        let path = work.join("r.0.0.mca");
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region.write_chunk_raw(0, 0, &external()).unwrap();
        region.flush().unwrap();

        // (0, 0)の.mccは要らなくなり、(1, 0)の.mccは新しく置く
        let small = RawChunk::new(ChunkCompression::None, vec![1]);
        region.write_chunk_raw(0, 0, &small).unwrap();
        region.write_chunk_raw(1, 0, &external()).unwrap();
        let recorder = Recorder::new(&work);
        region.flush_with(&recorder).unwrap();

        assert_eq!(
            vec!["rename c.1.0.mcc", "rename r.0.0.mca", "sync ", "remove c.0.0.mcc"],
            *recorder.events.borrow()
        );
        drop(region);
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn 作ったフォルダの親を同期する() {
        let work = work_directory("sync-created");
        let path = work.join("new/region/r.0.0.mca");
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region.write_chunk_raw(0, 0, &RawChunk::new(ChunkCompression::None, vec![1])).unwrap();
        let recorder = Recorder::new(&work);
        region.flush_with(&recorder).unwrap();

        // newの親、regionの親、ファイルを置いたregionの順
        assert_eq!(
            vec![
                "sync ",
                "sync new",
                "rename new/region/r.0.0.mca",
                "sync new/region",
                "remove new/region/c.0.0.mcc",
            ],
            *recorder.events.borrow()
        );
        drop(region);
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn リンクの先のフォルダを同期する() {
        // リンクを作れない環境では確かめない
        #[cfg(unix)]
        {
            let work = work_directory("sync-link");
            std::fs::create_dir(work.join("real")).unwrap();
            std::fs::create_dir(work.join("region")).unwrap();
            std::os::unix::fs::symlink(work.join("real/r.0.0.mca"), work.join("region/r.0.0.mca"))
                .unwrap();
            let mut region =
                RegionFile::open(work.join("region/r.0.0.mca"), RegionFileMode::ReadWrite).unwrap();
            region.write_chunk_raw(0, 0, &RawChunk::new(ChunkCompression::None, vec![1])).unwrap();
            let recorder = Recorder::new(&work);
            region.flush_with(&recorder).unwrap();

            // リンクを置いたフォルダから、要らない.mccを消す
            assert_eq!(
                vec!["rename real/r.0.0.mca", "sync real", "remove region/c.0.0.mcc"],
                *recorder.events.borrow()
            );
            drop(region);
            std::fs::remove_dir_all(&work).unwrap();
        }
    }

    /// Windowsかどうかを指定し、書き込み用に開く確認と削除を決めた回数だけ失敗させる
    /// 待った時間も記録する
    struct BusyTarget {
        windows: bool,
        /// 失敗で返すエラーの番号
        code: i32,
        /// 書き込み用に開く確認を失敗させる回数
        open_failures: usize,
        /// 削除を失敗させる回数
        remove_failures: usize,
        opens: Cell<usize>,
        removes: Cell<usize>,
        waits: RefCell<Vec<u128>>,
    }

    impl BusyTarget {
        fn new(windows: bool, code: i32, open_failures: usize, remove_failures: usize) -> BusyTarget {
            BusyTarget {
                windows,
                code,
                open_failures,
                remove_failures,
                opens: Cell::new(0),
                removes: Cell::new(0),
                waits: RefCell::new(Vec::new()),
            }
        }
    }

    impl FileOps for BusyTarget {
        fn is_windows(&self) -> bool {
            self.windows
        }

        fn wait(&self, duration: Duration) {
            self.waits.borrow_mut().push(duration.as_millis());
        }

        fn open_for_write(&self, path: &Path) -> std::io::Result<()> {
            self.opens.set(self.opens.get() + 1);

            // 決めた回数までは失敗させる
            if self.opens.get() <= self.open_failures {
                return Err(std::io::Error::from_raw_os_error(self.code));
            }

            files::Disk.open_for_write(path)
        }

        fn remove_file(&self, path: &Path) -> std::io::Result<()> {
            self.removes.set(self.removes.get() + 1);

            // 決めた回数までは失敗させる
            if self.removes.get() <= self.remove_failures {
                return Err(std::io::Error::from_raw_os_error(self.code));
            }

            files::Disk.remove_file(path)
        }
    }

    const ALL_WAITS: [u128; 6] = [10, 20, 40, 80, 160, 320];

    /// 書き出し済みのファイルを持ち、次の書き出しで置き換えることになるリージョンを作る
    fn changed_region(work: &Path) -> RegionFile {
        let path = work.join("r.0.0.mca");
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region.write_chunk_raw(0, 0, &RawChunk::new(ChunkCompression::None, vec![1])).unwrap();
        region.flush().unwrap();
        region.write_chunk_raw(0, 0, &RawChunk::new(ChunkCompression::None, vec![2])).unwrap();
        region
    }

    /// フォルダの中のファイル名を順に並べる
    fn file_names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn windowsでは書き込み用に開く確認が共有やロックの違反なら試し直す() {
        // 共有違反とロック違反
        for code in [32, 33] {
            let work = work_directory(&format!("busy-open-{code}"));
            let mut region = changed_region(&work);
            let ops = BusyTarget::new(true, code, 2, 0);

            region.flush_with(&ops).unwrap();

            assert_eq!(3, ops.opens.get(), "{code}");
            assert_eq!(ALL_WAITS[..2].to_vec(), *ops.waits.borrow(), "{code}");
            drop(region);
            let written = RegionFile::open(work.join("r.0.0.mca"), RegionFileMode::ReadOnly).unwrap();
            assert_eq!(vec![2], written.read_chunk_raw(0, 0).unwrap().unwrap().data, "{code}");
            std::fs::remove_dir_all(&work).unwrap();
        }
    }

    #[test]
    fn windowsで書き込み用に開く確認が7回とも失敗すればioになり内容は変わらない() {
        let work = work_directory("busy-open-give-up");
        let mut region = changed_region(&work);
        let before = std::fs::read(work.join("r.0.0.mca")).unwrap();
        let ops = BusyTarget::new(true, 32, 7, 0);

        assert_eq!(ErrorCode::Io, region.flush_with(&ops).unwrap_err().code());

        assert_eq!(7, ops.opens.get());
        assert_eq!(ALL_WAITS.to_vec(), *ops.waits.borrow());
        assert_eq!(before, std::fs::read(work.join("r.0.0.mca")).unwrap());
        assert_eq!(vec!["r.0.0.mca"], file_names(&work));
        drop(region);
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn アクセス拒否とwindows以外では書き込み用に開く確認を待たない() {
        // Windowsのアクセス拒否と、Windowsでない環境の共有違反と同じ番号
        for (label, windows, code) in [("denied", true, 5), ("other-os", false, 32)] {
            let work = work_directory(&format!("busy-open-{label}"));
            let mut region = changed_region(&work);
            let before = std::fs::read(work.join("r.0.0.mca")).unwrap();
            let ops = BusyTarget::new(windows, code, 1, 0);

            assert_eq!(ErrorCode::Io, region.flush_with(&ops).unwrap_err().code(), "{label}");

            assert_eq!(1, ops.opens.get(), "{label}");
            assert!(ops.waits.borrow().is_empty(), "{label}");
            assert_eq!(before, std::fs::read(work.join("r.0.0.mca")).unwrap(), "{label}");
            drop(region);
            std::fs::remove_dir_all(&work).unwrap();
        }
    }

    /// 書き出し済みの.mccを持ち、次の書き出しでそれが要らなくなるリージョンを作る
    fn region_dropping_external(work: &Path) -> RegionFile {
        let path = work.join("r.0.0.mca");
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region.write_chunk_raw(0, 0, &external()).unwrap();
        region.flush().unwrap();
        region.write_chunk_raw(0, 0, &RawChunk::new(ChunkCompression::None, vec![1])).unwrap();
        region
    }

    #[test]
    fn windowsでは要らないmccの削除がほかが開いているための失敗なら試し直す() {
        // アクセス拒否、共有違反、ロック違反
        for code in [5, 32, 33] {
            let work = work_directory(&format!("busy-remove-{code}"));
            let mut region = region_dropping_external(&work);
            let ops = BusyTarget::new(true, code, 0, 2);

            region.flush_with(&ops).unwrap();

            assert_eq!(3, ops.removes.get(), "{code}");
            assert_eq!(ALL_WAITS[..2].to_vec(), *ops.waits.borrow(), "{code}");
            assert_eq!(vec!["r.0.0.mca"], file_names(&work), "{code}");
            drop(region);
            std::fs::remove_dir_all(&work).unwrap();
        }
    }

    #[test]
    fn windowsで要らないmccの削除が7回とも失敗すればioになる() {
        let work = work_directory("busy-remove-give-up");
        let mut region = region_dropping_external(&work);
        let ops = BusyTarget::new(true, 32, 0, 7);

        assert_eq!(ErrorCode::Io, region.flush_with(&ops).unwrap_err().code());

        assert_eq!(7, ops.removes.get());
        assert_eq!(ALL_WAITS.to_vec(), *ops.waits.borrow());
        // 変更は残るので、もう一度書き出せば消える
        region.flush().unwrap();
        assert_eq!(vec!["r.0.0.mca"], file_names(&work));
        drop(region);
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn windows以外では要らないmccの削除を試し直さない() {
        let work = work_directory("busy-remove-other-os");
        let mut region = region_dropping_external(&work);
        let ops = BusyTarget::new(false, 5, 0, 1);

        assert_eq!(ErrorCode::Io, region.flush_with(&ops).unwrap_err().code());

        assert_eq!(1, ops.removes.get());
        assert!(ops.waits.borrow().is_empty());
        drop(region);
        std::fs::remove_dir_all(&work).unwrap();
    }
}
