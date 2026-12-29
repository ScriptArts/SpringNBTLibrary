//! Anvilリージョンファイルの読み書き
//!
//! 他言語版と同じ検証項目を持つ
//! 共通テストベクタによる言語間比較は`spec/run-conformance.sh`が担当し、
//! ここではAPIの振る舞いを直接確かめる

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use spring_nbt_library::anvil::{
    ChunkCompression, ChunkPos, RawChunk, RegionFile, RegionFileMode, RegionFolder, RegionPos,
    SECTOR_SIZE,
};
use spring_nbt_library::error::ErrorCode;
use spring_nbt_library::nbt::tag::{NbtCompound, NbtString, NbtTag};
use spring_nbt_library::TARGET_DATA_VERSION;

/// 共通テストベクタのディレクトリ
fn vector_dir(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("リポジトリ直下が取れない")
        .join("spec")
        .join("testdata")
        .join("anvil")
        .join(name);

    assert!(path.is_dir(), "テストベクタが見つからない: anvil/{name}");
    path
}

/// テストごとの一時ディレクトリ
/// 破棄時に自動で片付ける
struct WorkDir {
    path: PathBuf,
}

impl WorkDir {
    fn new(label: &str) -> WorkDir {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("時刻を取得できない")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("springnbt-{label}-{unique}"));
        std::fs::create_dir_all(&path).expect("一時ディレクトリを作れない");
        WorkDir { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// ベクタを一時ディレクトリへ複製し、書き込みテストで原本を汚さないようにする
    fn copy_vector(&self, name: &str) -> PathBuf {
        let source = vector_dir(name);
        let destination = self.path.join(name);
        std::fs::create_dir_all(&destination).expect("複製先を作れない");

        for entry in std::fs::read_dir(&source).expect("ベクタを読めない").flatten() {
            let target = destination.join(entry.file_name());
            std::fs::copy(entry.path(), target).expect("ベクタを複製できない");
        }

        destination
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn sample_chunk(x: i32, z: i32) -> NbtCompound {
    let mut chunk = NbtCompound::new();
    chunk.set("DataVersion", NbtTag::Int(TARGET_DATA_VERSION));
    chunk.set("xPos", NbtTag::Int(x));
    chunk.set("zPos", NbtTag::Int(z));
    chunk.set("yPos", NbtTag::Int(-4));
    chunk.set("Status", NbtTag::String(NbtString::new("minecraft:full")));
    chunk
}

/// 圧縮しても縮まないバイト列を作る
/// サイズを狙いどおりに制御できるようにするため
fn incompressible(length: usize) -> Vec<i8> {
    let mut result = Vec::with_capacity(length);
    let mut state: u32 = 0x12345678;

    // 線形合同法で疑似乱数を作る
    // テストの再現性を保つため、固定の種を使う
    for _ in 0..length {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        result.push((state >> 24) as u8 as i8);
    }

    result
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).expect("ファイル情報を取れない").len()
}

// ---------------------------------------------------------------------------
// 座標計算
// ---------------------------------------------------------------------------

#[test]
fn chunk_position_math_handles_negative_coordinates() {
    let cases: Vec<(i32, i32, i32, i32, i32, i32)> = vec![
        (0, 0, 0, 0, 0, 0),
        (31, 31, 0, 0, 31, 31),
        (32, 32, 1, 1, 0, 0),
        (-1, -1, -1, -1, 31, 31),
        (-32, -32, -1, -1, 0, 0),
        (-33, -33, -2, -2, 31, 31),
    ];

    // 算術右シフトなので負の座標でも正しく求まる
    for (chunk_x, chunk_z, region_x, region_z, local_x, local_z) in cases {
        let position = ChunkPos::new(chunk_x, chunk_z);
        assert_eq!(position.region(), RegionPos::new(region_x, region_z));
        assert_eq!(position.local_x(), local_x);
        assert_eq!(position.local_z(), local_z);
        assert_eq!(position.index(), (local_x + local_z * 32) as usize);
    }
}

#[test]
fn region_file_name_roundtrips() {
    assert_eq!(RegionPos::new(-1, 2).file_name(), "r.-1.2.mca");
    assert_eq!(RegionPos::from_file_name("r.-1.2.mca"), Some(RegionPos::new(-1, 2)));

    // 形式が違うものは受け付けない
    assert_eq!(RegionPos::from_file_name("r.0.0.mcr"), None);
    assert_eq!(RegionPos::from_file_name("region.mca"), None);
    assert_eq!(RegionPos::from_file_name("r.a.0.mca"), None);
}

// ---------------------------------------------------------------------------
// 読み込み
// ---------------------------------------------------------------------------

#[test]
fn empty_region_has_no_chunks() {
    let region =
        RegionFile::open(vector_dir("empty").join("r.0.0.mca"), RegionFileMode::ReadOnly).unwrap();

    assert!(region.chunk_positions().unwrap().is_empty());
    assert!(!region.has_chunk(0, 0).unwrap());
    assert!(region.read_chunk(0, 0).unwrap().is_none());
}

#[test]
fn reads_single_chunk() {
    let region = RegionFile::open(
        vector_dir("single_chunk").join("r.0.0.mca"),
        RegionFileMode::ReadOnly,
    )
    .unwrap();

    assert_eq!(region.chunk_positions().unwrap(), vec![ChunkPos::new(0, 0)]);
    assert!(region.has_chunk(0, 0).unwrap());

    let chunk = region.read_chunk(0, 0).unwrap().unwrap();
    assert_eq!(chunk.get_int("DataVersion").unwrap(), 5023);
    assert_eq!(chunk.get_string("Status").unwrap(), "minecraft:full");
    assert_eq!(region.timestamp(0, 0).unwrap(), 1700000000);
}

#[test]
fn reads_every_compression_scheme() {
    let region = RegionFile::open(
        vector_dir("mixed_compression").join("r.0.0.mca"),
        RegionFileMode::ReadOnly,
    )
    .unwrap();

    assert_eq!(
        region.read_chunk_raw(0, 0).unwrap().unwrap().compression,
        ChunkCompression::Gzip
    );
    assert_eq!(
        region.read_chunk_raw(1, 0).unwrap().unwrap().compression,
        ChunkCompression::Zlib
    );
    assert_eq!(
        region.read_chunk_raw(2, 0).unwrap().unwrap().compression,
        ChunkCompression::None
    );

    // 方式が違っても中身は同じように読める
    for x in 0..3 {
        assert_eq!(
            region.read_chunk(x, 0).unwrap().unwrap().get_int("xPos").unwrap(),
            x
        );
    }
}

#[test]
fn reads_lz4_chunks() {
    let region =
        RegionFile::open(vector_dir("lz4").join("r.0.0.mca"), RegionFileMode::ReadOnly).unwrap();

    // 1ブロック / 2ブロック連結 / 無圧縮ブロック / 重なりのあるマッチ
    for x in 0..4 {
        assert_eq!(
            region.read_chunk_raw(x, 0).unwrap().unwrap().compression,
            ChunkCompression::Lz4
        );
        assert_eq!(
            region.read_chunk(x, 0).unwrap().unwrap().get_int("xPos").unwrap(),
            x
        );
    }

    // 同じバイトの繰り返しは、重なりのあるマッチとして詰められている
    assert_eq!(
        region.read_chunk(3, 0).unwrap().unwrap().get_string("filler").unwrap(),
        "A".repeat(4000)
    );
}

#[test]
fn rejects_lz4_block_with_broken_magic() {
    let region = RegionFile::open(
        vector_dir("lz4_bad_magic").join("r.0.0.mca"),
        RegionFileMode::ReadOnly,
    )
    .unwrap();

    let error = region.read_chunk(0, 0).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MalformedData);
}

#[test]
fn truncated_gzip_chunk_is_malformed_data() {
    let work = WorkDir::new("gziptruncated");
    let path = work.copy_vector("lz4").join("r.0.0.mca");
    let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();

    // GZipのヘッダだけで本体が無い、途中で切れたチャンク
    let truncated = vec![0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff];
    region.write_chunk_raw(0, 0, &RawChunk::new(ChunkCompression::Gzip, truncated)).unwrap();

    let error = region.read_chunk(0, 0).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MalformedData);
}

#[test]
fn writing_lz4_is_rejected() {
    let work = WorkDir::new("lz4write");
    let path = work.copy_vector("lz4").join("r.0.0.mca");
    let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();

    // LZ4は読み込みのみ対応なので、圧縮して書き出すことはできない
    let chunk = region.read_chunk(0, 0).unwrap().unwrap();
    let error = region
        .write_chunk(0, 0, &chunk, ChunkCompression::Lz4)
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::UnsupportedFeature);
}

#[test]
fn untouched_lz4_chunks_keep_their_compression() {
    let work = WorkDir::new("lz4keep");
    let path = work.copy_vector("lz4").join("r.0.0.mca");
    let before = std::fs::read(&path).unwrap();

    {
        // 触らずに閉じるだけ
        // 生バイトに手を加えないので、LZ4のまま残る
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region.close().unwrap();
    }

    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn reads_chunk_stored_in_external_file() {
    let region = RegionFile::open(
        vector_dir("external_mcc").join("r.0.0.mca"),
        RegionFileMode::ReadOnly,
    )
    .unwrap();

    let raw = region.read_chunk_raw(0, 0).unwrap().unwrap();
    assert!(raw.external);
    assert_eq!(raw.compression, ChunkCompression::Zlib);
    assert_eq!(
        region.read_chunk(0, 0).unwrap().unwrap().get_string("Status").unwrap(),
        "minecraft:full"
    );
}

#[test]
fn broken_headers_are_rejected() {
    let vectors = [
        "bad_offset",
        "overlapping_sectors",
        "offset_out_of_file",
        "truncated_chunk",
        "truncated_length",
    ];

    for vector in vectors {
        // RegionFileはDebugを実装していないため、unwrap_errではなくmatchで受ける
        match RegionFile::open(vector_dir(vector).join("r.0.0.mca"), RegionFileMode::ReadOnly) {
            Ok(_) => panic!("{vector}: エラーになるはずが成功した"),
            Err(error) => assert_eq!(error.code(), ErrorCode::MalformedData, "{vector}"),
        }
    }
}

/// チャンクを読んでxPosを返す
fn read_x_pos(region: &RegionFile, chunk_x: i32, chunk_z: i32) -> i32 {
    region
        .read_chunk(chunk_x, chunk_z)
        .unwrap()
        .expect("チャンクが無い")
        .get_int("xPos")
        .unwrap()
}

#[test]
fn unaligned_file_is_read_as_if_padded_with_zeros() {
    for (vector, chunk_count) in [("unaligned_tail", 2), ("unaligned_extra_byte", 1)] {
        let path = vector_dir(vector).join("r.0.0.mca");
        let original = std::fs::read(&path).expect("ベクタを読めない");

        // 長さが4096の倍数でないことを前提にしたベクタ
        assert_ne!(original.len() % SECTOR_SIZE, 0, "{vector}");

        let mut region = match RegionFile::open(&path, RegionFileMode::ReadOnly) {
            Ok(region) => region,
            Err(error) => panic!("{vector}: 開けない -> {error}"),
        };
        let positions = region.chunk_positions().unwrap();
        assert_eq!(positions.len(), chunk_count, "{vector}");

        // すべてのチャンクを最後まで読めること
        for position in positions {
            assert_eq!(read_x_pos(&region, position.x, position.z), position.x, "{vector}");
        }

        // 組み立て直すと、元のバイト列の後ろに次のセクタ境界までゼロが続く
        let padding = SECTOR_SIZE - (original.len() % SECTOR_SIZE);
        let mut expected = original.clone();
        expected.resize(original.len() + padding, 0);
        assert_eq!(region.to_bytes().unwrap(), expected, "{vector}");
    }
}

#[test]
fn unaligned_file_is_not_rewritten_without_changes() {
    let work = WorkDir::new("unaligned-close");
    let directory = work.copy_vector("unaligned_tail");
    let path = directory.join("r.0.0.mca");
    let original = std::fs::read(&path).expect("ベクタを読めない");

    // 読み書きで開いても、変えなければ書き出しても閉じてもファイルは元のまま
    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region.read_chunk(1, 0).unwrap();
        region.flush().unwrap();
        region.close().unwrap();
    }

    // ワールドが使うフォルダの書き出しでも同じ
    {
        let mut folder = RegionFolder::open(&directory, RegionFileMode::ReadWrite).unwrap();
        folder.read_chunk(1, 0).unwrap();
        folder.flush().unwrap();
        folder.close().unwrap();
    }

    assert_eq!(std::fs::read(&path).expect("ファイルを読めない"), original);
}

#[test]
fn writing_to_unaligned_file_pads_it_to_sector_boundary() {
    let work = WorkDir::new("unaligned-write");
    let path = work.copy_vector("unaligned_tail").join("r.0.0.mca");

    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region
            .write_chunk(2, 0, &sample_chunk(2, 0), ChunkCompression::Zlib)
            .unwrap();
        region.close().unwrap();
    }

    // 書き出したファイルは4096の倍数になり、元からあったチャンクも読める
    assert_eq!(file_len(&path) % SECTOR_SIZE as u64, 0);

    let reopened = RegionFile::open(&path, RegionFileMode::ReadOnly).unwrap();
    assert_eq!(reopened.chunk_positions().unwrap().len(), 3);
    assert_eq!(read_x_pos(&reopened, 0, 0), 0);
    assert_eq!(read_x_pos(&reopened, 1, 0), 1);
    assert_eq!(read_x_pos(&reopened, 2, 0), 2);
}

#[test]
fn chunk_outside_the_region_is_rejected() {
    let region =
        RegionFile::open(vector_dir("empty").join("r.0.0.mca"), RegionFileMode::ReadOnly).unwrap();

    // r.0.0が担当するのは0..31の範囲だけ
    assert_eq!(
        region.has_chunk(32, 0).unwrap_err().code(),
        ErrorCode::InvalidArgument
    );
}

#[test]
fn read_only_region_rejects_writes() {
    let mut region =
        RegionFile::open(vector_dir("empty").join("r.0.0.mca"), RegionFileMode::ReadOnly).unwrap();

    let error = region
        .write_chunk(0, 0, &sample_chunk(0, 0), ChunkCompression::Zlib)
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
}

// ---------------------------------------------------------------------------
// 書き込み
// ---------------------------------------------------------------------------

#[test]
fn opening_and_flushing_without_changes_keeps_bytes_identical() {
    // 触っていないチャンクの配置を保つことが、既存ワールドをおかしくしないための前提になる
    let work = WorkDir::new("noop");
    let path = work.copy_vector("fragmented").join("r.0.0.mca");
    let original = std::fs::read(&path).unwrap();

    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region.flush().unwrap();
        region.close().unwrap();
    }

    assert_eq!(std::fs::read(&path).unwrap(), original);
}

#[test]
fn writes_and_reads_back_a_chunk() {
    let work = WorkDir::new("write");
    let path = work.join("r.0.0.mca");

    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region
            .write_chunk(3, 4, &sample_chunk(3, 4), ChunkCompression::Zlib)
            .unwrap();
        region.flush().unwrap();
        region.close().unwrap();
    }

    let reopened = RegionFile::open(&path, RegionFileMode::ReadOnly).unwrap();
    assert!(reopened.has_chunk(3, 4).unwrap());
    assert_eq!(
        reopened.read_chunk(3, 4).unwrap().unwrap().get_int("xPos").unwrap(),
        3
    );

    // 書き出したファイルは必ずセクタ境界に揃う
    assert_eq!(file_len(&path) % SECTOR_SIZE as u64, 0);
}

#[test]
fn rewriting_the_same_size_keeps_the_chunk_in_place() {
    let work = WorkDir::new("inplace");
    let path = work.copy_vector("fragmented").join("r.0.0.mca");
    let original_length = file_len(&path);

    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        // 同じ内容を書き直すので、必要セクタ数は変わらない
        let chunk = region.read_chunk(0, 0).unwrap().unwrap();
        region
            .write_chunk(0, 0, &chunk, ChunkCompression::Zlib)
            .unwrap();
        region.flush().unwrap();
        region.close().unwrap();
    }

    // その場で上書きされるので、ファイルは伸びない
    assert_eq!(file_len(&path), original_length);

    let reopened = RegionFile::open(&path, RegionFileMode::ReadOnly).unwrap();
    assert_eq!(reopened.chunk_positions().unwrap().len(), 3);
}

#[test]
fn growing_chunk_is_relocated_without_breaking_others() {
    let work = WorkDir::new("grow");
    let path = work.copy_vector("fragmented").join("r.0.0.mca");

    // 5セクタぶんになる大きなチャンクを作る
    let mut big = sample_chunk(0, 0);
    big.set("filler", NbtTag::ByteArray(incompressible(5 * SECTOR_SIZE)));

    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region.write_chunk(0, 0, &big, ChunkCompression::Zlib).unwrap();
        region.flush().unwrap();
        region.close().unwrap();
    }

    let reopened = RegionFile::open(&path, RegionFileMode::ReadOnly).unwrap();

    // 動かした結果、他の2チャンクがおかしくなっていないこと
    assert_eq!(reopened.chunk_positions().unwrap().len(), 3);
    assert_eq!(
        reopened.read_chunk(5, 3).unwrap().unwrap().get_int("xPos").unwrap(),
        5
    );
    assert_eq!(
        reopened.read_chunk(31, 31).unwrap().unwrap().get_int("xPos").unwrap(),
        31
    );
    assert_eq!(
        reopened
            .read_chunk(0, 0)
            .unwrap()
            .unwrap()
            .get_byte_array("filler")
            .unwrap()
            .len(),
        5 * SECTOR_SIZE
    );
}

#[test]
fn deleted_chunk_disappears_and_others_survive() {
    let work = WorkDir::new("delete");
    let path = work.copy_vector("fragmented").join("r.0.0.mca");

    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        assert!(region.delete_chunk(5, 3).unwrap());
        assert!(!region.delete_chunk(5, 3).unwrap());
        region.flush().unwrap();
        region.close().unwrap();
    }

    let reopened = RegionFile::open(&path, RegionFileMode::ReadOnly).unwrap();
    assert!(!reopened.has_chunk(5, 3).unwrap());
    assert_eq!(reopened.timestamp(5, 3).unwrap(), 0);
    assert_eq!(reopened.chunk_positions().unwrap().len(), 2);
}

#[test]
fn freed_sectors_are_reused() {
    let work = WorkDir::new("reuse");
    let path = work.copy_vector("fragmented").join("r.0.0.mca");
    let original_length = file_len(&path);

    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region.delete_chunk(5, 3).unwrap();
        region
            .write_chunk(7, 7, &sample_chunk(7, 7), ChunkCompression::Zlib)
            .unwrap();
        region.flush().unwrap();
        region.close().unwrap();
    }

    // 空いたセクタへ収まるので、ファイルは伸びない
    assert_eq!(file_len(&path), original_length);

    let reopened = RegionFile::open(&path, RegionFileMode::ReadOnly).unwrap();
    assert_eq!(
        reopened.read_chunk(7, 7).unwrap().unwrap().get_int("xPos").unwrap(),
        7
    );
}

#[test]
fn optimize_compacts_the_file() {
    let work = WorkDir::new("optimize");
    let path = work.copy_vector("fragmented").join("r.0.0.mca");
    let original_length = file_len(&path);

    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region.optimize().unwrap();
        region.flush().unwrap();
        region.close().unwrap();
    }

    let optimized_length = file_len(&path);

    // 隙間が詰まるぶん小さくなる
    assert!(
        optimized_length < original_length,
        "詰め直しても縮んでいない: {original_length} -> {optimized_length}"
    );
    assert_eq!(optimized_length % SECTOR_SIZE as u64, 0);

    let reopened = RegionFile::open(&path, RegionFileMode::ReadOnly).unwrap();
    assert_eq!(reopened.chunk_positions().unwrap().len(), 3);
    assert_eq!(reopened.timestamp(0, 0).unwrap(), 1700000000);
    assert_eq!(
        reopened.read_chunk(31, 31).unwrap().unwrap().get_int("xPos").unwrap(),
        31
    );
}

#[test]
fn huge_chunk_goes_to_external_file_and_comes_back() {
    let work = WorkDir::new("mcc");
    let path = work.join("r.0.0.mca");

    // 1MiBを超えるよう、圧縮しても縮まないデータを詰める
    let mut huge = sample_chunk(1, 2);
    huge.set("filler", NbtTag::ByteArray(incompressible(1200 * 1024)));

    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region.write_chunk(1, 2, &huge, ChunkCompression::None).unwrap();
        region.flush().unwrap();
        region.close().unwrap();
    }

    let external = work.join("c.1.2.mcc");
    assert!(external.exists(), "外部ファイルへ退避されていない");

    {
        let reopened = RegionFile::open(&path, RegionFileMode::ReadOnly).unwrap();
        assert!(reopened.read_chunk_raw(1, 2).unwrap().unwrap().external);
        assert_eq!(
            reopened
                .read_chunk(1, 2)
                .unwrap()
                .unwrap()
                .get_byte_array("filler")
                .unwrap()
                .len(),
            1200 * 1024
        );
    }

    // 小さく書き直すと内部へ戻り、外部ファイルは消える
    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region
            .write_chunk(1, 2, &sample_chunk(1, 2), ChunkCompression::Zlib)
            .unwrap();
        region.flush().unwrap();
        region.close().unwrap();
    }

    assert!(!external.exists(), "内部へ戻ったのに外部ファイルが残っている");

    let final_region = RegionFile::open(&path, RegionFileMode::ReadOnly).unwrap();
    assert!(!final_region.read_chunk_raw(1, 2).unwrap().unwrap().external);
}

#[test]
fn timestamp_can_be_set_explicitly() {
    let work = WorkDir::new("timestamp");
    let path = work.join("r.0.0.mca");

    {
        let mut region = RegionFile::open(&path, RegionFileMode::ReadWrite).unwrap();
        region
            .write_chunk(0, 0, &sample_chunk(0, 0), ChunkCompression::Zlib)
            .unwrap();
        region.set_timestamp(0, 0, 1234567890).unwrap();
        region.flush().unwrap();
        region.close().unwrap();
    }

    let reopened = RegionFile::open(&path, RegionFileMode::ReadOnly).unwrap();
    assert_eq!(reopened.timestamp(0, 0).unwrap(), 1234567890);
}

// ---------------------------------------------------------------------------
// RegionFolder
// ---------------------------------------------------------------------------

#[test]
fn read_write_folder_creates_missing_directory_only_when_writing() {
    let work = WorkDir::new("missingfolder");
    let missing = work.join("missing").join("region");

    // 読むだけなら、無いディレクトリは作らない
    {
        let mut folder = RegionFolder::open(&missing, RegionFileMode::ReadWrite).unwrap();
        assert!(folder.read_chunk(0, 0).unwrap().is_none());
        folder.close().unwrap();
    }

    assert!(!missing.exists());

    // 書き出すときに作る
    {
        let mut folder = RegionFolder::open(&missing, RegionFileMode::ReadWrite).unwrap();
        folder
            .write_chunk(0, 0, &sample_chunk(0, 0), ChunkCompression::Zlib)
            .unwrap();
        folder.close().unwrap();
    }

    let mut reopened = RegionFolder::open(&missing, RegionFileMode::ReadOnly).unwrap();
    let chunk = reopened.read_chunk(0, 0).unwrap().unwrap();
    assert_eq!(chunk.get_int("xPos").unwrap(), 0);
}

#[test]
fn folder_resolves_chunks_across_regions() {
    let work = WorkDir::new("folder");

    {
        let mut folder = RegionFolder::open(&work.path, RegionFileMode::ReadWrite).unwrap();
        folder
            .write_chunk(0, 0, &sample_chunk(0, 0), ChunkCompression::Zlib)
            .unwrap();
        folder
            .write_chunk(-1, -1, &sample_chunk(-1, -1), ChunkCompression::Zlib)
            .unwrap();
        folder
            .write_chunk(40, 40, &sample_chunk(40, 40), ChunkCompression::Zlib)
            .unwrap();
        folder.flush().unwrap();
        folder.close().unwrap();
    }

    // 3つの異なるリージョンへ振り分けられる
    for name in ["r.0.0.mca", "r.-1.-1.mca", "r.1.1.mca"] {
        assert!(work.join(name).exists(), "{name} が作られていない");
    }

    let mut reopened = RegionFolder::open(&work.path, RegionFileMode::ReadOnly).unwrap();
    assert_eq!(reopened.region_positions().unwrap().len(), 3);
    assert_eq!(reopened.chunk_positions().unwrap().len(), 3);
    assert_eq!(
        reopened
            .read_chunk(-1, -1)
            .unwrap()
            .unwrap()
            .get_int("xPos")
            .unwrap(),
        -1
    );
    assert!(reopened.read_chunk(100, 100).unwrap().is_none());
    assert!(!reopened.has_chunk(100, 100).unwrap());
}

#[test]
fn キャッシュ上限を超えると古いリージョンから閉じる() {
    let work = WorkDir::new("lru");

    // 上限2で4リージョンへ書く
    // 古いものは閉じられるが、内容は失われない
    {
        let mut folder =
            RegionFolder::open_with_limit(&work.path, RegionFileMode::ReadWrite, 2).unwrap();

        for region in 0..4i32 {
            folder
                .write_chunk(
                    region * 32,
                    0,
                    &sample_chunk(region * 32, 0),
                    ChunkCompression::Zlib,
                )
                .unwrap();
            assert!(folder.cached_region_count() <= 2);
        }

        folder.flush().unwrap();
        folder.close().unwrap();
    }

    // 追い出されたリージョンも、書き出されてから閉じられている
    let mut reopened = RegionFolder::open(&work.path, RegionFileMode::ReadOnly).unwrap();
    assert_eq!(4, reopened.region_positions().unwrap().len());

    for region in 0..4i32 {
        let chunk = reopened.read_chunk(region * 32, 0).unwrap().expect("チャンクが無い");
        assert_eq!(region * 32, chunk.get_int("xPos").unwrap());
    }
}

#[test]
fn キャッシュ上限が0ならinvalid_argument() {
    let work = WorkDir::new("lru-limit");

    match RegionFolder::open_with_limit(&work.path, RegionFileMode::ReadOnly, 0) {
        Ok(_) => panic!("開けてしまった"),
        Err(error) => assert_eq!(ErrorCode::InvalidArgument, error.code()),
    }
}

#[test]
fn 書き出せないリージョンは残して次に古いリージョンを閉じる() {
    let work = WorkDir::new("lru-skip");
    let blocked = work.join("r.0.0.mca");
    let mut folder =
        RegionFolder::open_with_limit(&work.path, RegionFileMode::ReadWrite, 3).unwrap();

    // 3つのリージョンを変更してから、いちばん古いものを書けなくする
    for region in 0..3i32 {
        folder.write_chunk_nbt(region * 32, 0, &sample_chunk(region * 32, 0)).unwrap();
    }

    std::fs::create_dir(&blocked).unwrap();

    // 2番目に古いものを閉じて空きを作る
    folder.write_chunk_nbt(96, 0, &sample_chunk(96, 0)).unwrap();
    assert_eq!(3, folder.cached_region_count());
    assert!(work.join("r.1.0.mca").is_file());
    assert!(!work.join("r.2.0.mca").exists());

    // 一度書き出せなかったリージョンは後回しにするので、書けるようになっても先にほかを閉じる
    std::fs::remove_dir(&blocked).unwrap();
    folder.write_chunk_nbt(128, 0, &sample_chunk(128, 0)).unwrap();
    assert!(!blocked.exists());
    assert!(work.join("r.2.0.mca").is_file());

    // 後回しにしたリージョンの変更は失われない
    folder.close().unwrap();
    assert_eq!(0, read_x_pos(&open_read(&blocked), 0, 0));
}

#[test]
fn 書き出しに成功したリージョンは後回しをやめる() {
    let work = WorkDir::new("lru-recovered");
    let blocked = work.join("r.0.0.mca");
    let mut folder =
        RegionFolder::open_with_limit(&work.path, RegionFileMode::ReadWrite, 3).unwrap();

    // いちばん古いリージョンを書けなくして、追い出しに一度失敗させる
    for region in 0..3i32 {
        folder.write_chunk_nbt(region * 32, 0, &sample_chunk(region * 32, 0)).unwrap();
    }

    std::fs::create_dir(&blocked).unwrap();
    folder.write_chunk_nbt(96, 0, &sample_chunk(96, 0)).unwrap();

    // flushで書き出せたので、次の追い出しでは古い順のとおり最初に閉じる
    std::fs::remove_dir(&blocked).unwrap();
    folder.flush().unwrap();
    folder.write_chunk_nbt(128, 0, &sample_chunk(128, 0)).unwrap();

    // 閉じたリージョンは、ファイルを消すとチャンクが無くなる
    std::fs::remove_file(&blocked).unwrap();
    assert!(!folder.has_chunk(0, 0).unwrap());
    folder.close().unwrap();
}

#[test]
fn 後回しのリージョンしか閉じられなければそれを試す() {
    let work = WorkDir::new("lru-only-deferred");
    let blocked = [work.join("r.0.0.mca"), work.join("r.1.0.mca")];
    let mut folder =
        RegionFolder::open_with_limit(&work.path, RegionFileMode::ReadWrite, 2).unwrap();
    folder.write_chunk_nbt(0, 0, &sample_chunk(0, 0)).unwrap();
    folder.write_chunk_nbt(32, 0, &sample_chunk(32, 0)).unwrap();

    // 両方の追い出しに失敗させて、どちらも後回しにする
    for path in &blocked {
        std::fs::create_dir(path).unwrap();
    }

    assert_code(folder.write_chunk_nbt(64, 0, &sample_chunk(64, 0)), ErrorCode::Io);

    // 後ろの1つだけ書けるようにすると、それを閉じて空きを作る
    std::fs::remove_dir(&blocked[1]).unwrap();
    folder.write_chunk_nbt(64, 0, &sample_chunk(64, 0)).unwrap();
    assert!(blocked[1].is_file());
    assert_eq!(2, folder.cached_region_count());

    std::fs::remove_dir(&blocked[0]).unwrap();
    folder.close().unwrap();
    assert_eq!(0, read_x_pos(&open_read(&blocked[0]), 0, 0));
}

#[test]
fn どのリージョンも閉じられなければ最初のエラーを返す() {
    let work = WorkDir::new("lru-stuck");
    let blocked = [work.join("r.0.0.mca"), work.join("r.1.0.mca")];
    let mut folder =
        RegionFolder::open_with_limit(&work.path, RegionFileMode::ReadWrite, 2).unwrap();
    folder.write_chunk_nbt(0, 0, &sample_chunk(0, 0)).unwrap();
    folder.write_chunk_nbt(32, 0, &sample_chunk(32, 0)).unwrap();

    // 開いているリージョンをすべて書けなくする
    for path in &blocked {
        std::fs::create_dir(path).unwrap();
    }

    let error = folder.write_chunk_nbt(64, 0, &sample_chunk(64, 0)).unwrap_err();
    assert_eq!(ErrorCode::Io, error.code());
    assert!(error.message().ends_with("r.0.0.mca"), "{error}");
    assert_eq!(2, folder.cached_region_count());

    // 書けるようにすると、残っていた変更も書き出される
    for path in &blocked {
        std::fs::remove_dir(path).unwrap();
    }

    folder.write_chunk_nbt(64, 0, &sample_chunk(64, 0)).unwrap();
    folder.close().unwrap();

    // 3つのリージョンがすべて書かれている
    for region in 0..3i32 {
        let file = open_read(&work.join(&format!("r.{region}.0.mca")));
        assert_eq!(region * 32, read_x_pos(&file, region * 32, 0));
    }
}

/// チャンク(0, 0)を持つ`r.0.0.mca`を作り、それを読んだだけのフォルダを返す
fn folder_with_read_region(directory: &Path, limit: usize) -> RegionFolder {
    let mut folder =
        RegionFolder::open_with_limit(directory, RegionFileMode::ReadWrite, limit).unwrap();
    folder.write_chunk_nbt(0, 0, &sample_chunk(0, 0)).unwrap();
    folder.close().unwrap();

    // 読んだだけの、変更の無いリージョンをキャッシュに置く
    let mut folder =
        RegionFolder::open_with_limit(directory, RegionFileMode::ReadWrite, limit).unwrap();
    assert!(folder.has_chunk(0, 0).unwrap());
    folder
}

/// 読んだあとのファイルを同じ名前のディレクトリに置き換えて、書けなくする
fn block_file(path: &Path) {
    std::fs::rename(path, path.with_extension("aside")).unwrap();
    std::fs::create_dir(path).unwrap();
}

/// [`block_file`]で置き換えたファイルを元に戻す
fn unblock_file(path: &Path) {
    std::fs::remove_dir(path).unwrap();
    std::fs::rename(path.with_extension("aside"), path).unwrap();
}

#[test]
fn 置き換えられないリージョンは内容を変える前にioになる() {
    let work = WorkDir::new("check-before-change");
    let path = work.join("r.0.0.mca");
    let mut folder = folder_with_read_region(&work.path, 8);
    block_file(&path);

    assert_code(folder.write_chunk_nbt(1, 0, &sample_chunk(1, 0)), ErrorCode::Io);
    assert_code(folder.delete_chunk(0, 0), ErrorCode::Io);
    // 消すチャンクが無ければ、置き換えられるかを調べない
    assert!(!folder.delete_chunk(2, 0).unwrap());

    // メモリの内容は変わらないので、書き出すものは無い
    assert!(folder.has_chunk(0, 0).unwrap());
    assert!(!folder.has_chunk(1, 0).unwrap());
    folder.flush().unwrap();

    // 書けるようにすれば、同じフォルダで書ける
    unblock_file(&path);
    folder.write_chunk_nbt(1, 0, &sample_chunk(1, 0)).unwrap();
    assert!(folder.delete_chunk(0, 0).unwrap());
    folder.close().unwrap();
    let written = open_read(&path);
    assert!(!written.has_chunk(0, 0).unwrap());
    assert!(written.has_chunk(1, 0).unwrap());
}

#[test]
fn 書き込み禁止のリージョンは内容を変える前にioになる() {
    let work = WorkDir::new("check-readonly");
    let path = work.join("r.0.0.mca");
    let mut folder = folder_with_read_region(&work.path, 8);
    let original = std::fs::metadata(&path).unwrap().permissions();
    let mut read_only = original.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&path, read_only).unwrap();

    // 管理者などで書き込み禁止が効かない環境では確かめられない
    if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
        std::fs::set_permissions(&path, original).unwrap();
        return;
    }

    assert_code(folder.write_chunk_nbt(1, 0, &sample_chunk(1, 0)), ErrorCode::Io);
    assert_code(folder.delete_chunk(0, 0), ErrorCode::Io);
    assert!(!folder.has_chunk(1, 0).unwrap());
    folder.close().unwrap();
    std::fs::set_permissions(&path, original).unwrap();
}

#[test]
fn 置き換えられないリージョンがあっても上限を超えて別のリージョンを開ける() {
    let work = WorkDir::new("check-no-pileup");
    let paths = [work.join("r.0.0.mca"), work.join("r.1.0.mca")];
    let mut folder = folder_with_read_region(&work.path, 2);
    folder.write_chunk_nbt(32, 0, &sample_chunk(32, 0)).unwrap();
    folder.flush().unwrap();

    // 開いている2つのリージョンを、どちらも書けなくする
    for path in &paths {
        block_file(path);
    }

    assert_code(folder.write_chunk_nbt(1, 0, &sample_chunk(1, 0)), ErrorCode::Io);
    assert_code(folder.write_chunk_nbt(33, 0, &sample_chunk(33, 0)), ErrorCode::Io);

    // 変更が溜まっていないので、次のリージョンへ書ける
    folder.write_chunk_nbt(64, 0, &sample_chunk(64, 0)).unwrap();
    folder.close().unwrap();
    assert!(work.join("r.2.0.mca").is_file());
}

#[test]
fn フォルダはファイルも変更も無いリージョンを書き出さない() {
    let work = WorkDir::new("no-empty-region");
    let directory = work.join("region");
    let mut folder =
        RegionFolder::open_with_limit(&directory, RegionFileMode::ReadWrite, 1).unwrap();

    // flushではファイルもフォルダも作らない
    assert!(folder.region(0, 0).unwrap().is_some());
    folder.flush().unwrap();
    assert!(!directory.exists());

    // 追い出しとcloseでも作らない
    assert!(folder.region(1, 0).unwrap().is_some());
    assert!(!directory.exists());
    folder.close().unwrap();
    assert!(!directory.exists());

    // 直接開いたリージョンはflushで空のファイルを作る
    let mut direct = open_write(&directory.join("r.2.0.mca"));
    direct.flush().unwrap();
    assert_eq!(vec!["r.2.0.mca"], names(&directory));
}

// ---------------------------------------------------------------------------
// チャンク座標がi32に収まらないリージョン
// ---------------------------------------------------------------------------

#[test]
fn i32に収まらないリージョンでもoptimizeできる() {
    let names = [
        "r.67108864.0.mca",
        "r.0.67108864.mca",
        "r.-67108865.0.mca",
        "r.2147483647.2147483647.mca",
        "r.-2147483648.-2147483648.mca",
    ];

    // チャンク座標がi32を超える向きをすべて確かめる
    for name in names {
        let work = WorkDir::new("huge-region");
        let original = work.join("r.0.0.mca");
        let path = work.join(name);
        let mut region = open_write(&original);
        region.write_chunk(31, 31, &sample_chunk(31, 31), ChunkCompression::Zlib).unwrap();
        region.write_chunk(0, 0, &sample_chunk(0, 0), ChunkCompression::Zlib).unwrap();
        region.close().unwrap();
        std::fs::rename(&original, &path).unwrap();

        let mut region = open_write(&path);
        region.optimize().unwrap();
        region.close().unwrap();

        // 名前を戻すと、詰め直したあとも中身が同じだと読める
        std::fs::rename(&path, &original).unwrap();
        let reread = open_read(&original);
        assert_eq!(31, read_x_pos(&reread, 31, 31), "{name}");
        assert_eq!(0, read_x_pos(&reread, 0, 0), "{name}");
    }
}

#[test]
fn i32に収まらないリージョンの外部チャンクもoptimizeできる() {
    let work = WorkDir::new("huge-region-external");
    let original = work.join("r.0.0.mca");
    let path = work.join("r.67108864.0.mca");
    let mut region = open_write(&original);
    region.write_chunk_raw(1, 0, &raw_chunk(external_bytes(6))).unwrap();
    region.close().unwrap();
    std::fs::rename(&original, &path).unwrap();
    std::fs::rename(work.join("c.1.0.mcc"), work.join("c.2147483649.0.mcc")).unwrap();

    let mut region = open_write(&path);
    region.optimize().unwrap();
    region.close().unwrap();
    assert_eq!(vec!["c.2147483649.0.mcc", "r.67108864.0.mca"], names(&work.path));

    std::fs::rename(&path, &original).unwrap();
    std::fs::rename(work.join("c.2147483649.0.mcc"), work.join("c.1.0.mcc")).unwrap();
    assert_eq!(external_bytes(6), read_data(&open_read(&original), 1, 0));
}

#[test]
fn i32に収まらないリージョンのほかの操作はpanicしない() {
    let work = WorkDir::new("huge-region-api");
    let path = work.join("r.67108864.0.mca");
    let mut region = open_write(&path);
    let raw = raw_chunk(vec![1]);

    // どのi32の座標も担当外になる
    for chunk_x in [0, i32::MAX, i32::MIN] {
        assert_code(region.has_chunk(chunk_x, 0), ErrorCode::InvalidArgument);
        assert_code(region.timestamp(chunk_x, 0), ErrorCode::InvalidArgument);
        assert_code(region.set_timestamp(chunk_x, 0, 1), ErrorCode::InvalidArgument);
        assert_code(region.read_chunk_raw(chunk_x, 0), ErrorCode::InvalidArgument);
        assert_code(region.read_chunk(chunk_x, 0), ErrorCode::InvalidArgument);
        assert_code(region.write_chunk_raw(chunk_x, 0, &raw), ErrorCode::InvalidArgument);
        assert_code(
            region.write_chunk(chunk_x, 0, &sample_chunk(0, 0), ChunkCompression::Zlib),
            ErrorCode::InvalidArgument,
        );
        assert_code(region.delete_chunk(chunk_x, 0), ErrorCode::InvalidArgument);
    }

    assert_eq!(67_108_864, region.region_x());
    assert!(region.chunk_positions().unwrap().is_empty());
    assert_eq!(2 * SECTOR_SIZE, region.to_bytes().unwrap().len());
    region.optimize().unwrap();
    region.flush().unwrap();
    region.close().unwrap();
    assert!(path.is_file());
}

// ---------------------------------------------------------------------------
// 書き出しの安全性
// ---------------------------------------------------------------------------

/// リージョンの中に収まる本体の上限
/// 超えると.mccへ退避する
const MAX_INLINE: usize = 255 * SECTOR_SIZE - 5;

/// .mccへ退避される大きさのデータを作る
fn external_bytes(fill: u8) -> Vec<u8> {
    vec![fill; 1_100_000]
}

fn raw_chunk(data: Vec<u8>) -> RawChunk {
    RawChunk::new(ChunkCompression::None, data)
}

fn open_write(path: &Path) -> RegionFile {
    RegionFile::open(path, RegionFileMode::ReadWrite).unwrap()
}

fn open_read(path: &Path) -> RegionFile {
    RegionFile::open(path, RegionFileMode::ReadOnly).unwrap()
}

/// チャンクの圧縮されたままの本体を読む
fn read_data(region: &RegionFile, chunk_x: i32, chunk_z: i32) -> Vec<u8> {
    region.read_chunk_raw(chunk_x, chunk_z).unwrap().expect("チャンクが無い").data
}

/// ディレクトリの中身の名前を並べる
fn names(directory: &Path) -> Vec<String> {
    let mut result = Vec::new();

    // 直下の要素の名前を集める
    for entry in std::fs::read_dir(directory).unwrap() {
        result.push(entry.unwrap().file_name().to_string_lossy().into_owned());
    }

    result.sort();
    result
}

/// ディレクトリの中身を、名前と内容の組にする
fn snapshot(directory: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    let mut result = Vec::new();

    // 直下の要素をすべて調べる
    for name in names(directory) {
        let path = directory.join(&name);

        // ディレクトリは内容を持たない
        if path.is_dir() {
            result.push((name, None));
            continue;
        }

        result.push((name, Some(std::fs::read(&path).unwrap())));
    }

    result
}

fn assert_code<T>(result: spring_nbt_library::error::Result<T>, expected: ErrorCode) {
    match result {
        Ok(_) => panic!("エラーにならなかった（期待 {expected}）"),
        Err(error) => assert_eq!(expected, error.code(), "{error}"),
    }
}

/// 小さいチャンクと外部のチャンクを1つずつ持つリージョンを作る
fn make_region(directory: &Path) -> PathBuf {
    let path = directory.join("r.0.0.mca");
    let mut region = open_write(&path);
    region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(1))).unwrap();
    region.write_chunk(1, 0, &sample_chunk(1, 0), ChunkCompression::Zlib).unwrap();
    region.close().unwrap();
    path
}

#[test]
fn external_file_is_not_touched_before_flush() {
    let work = WorkDir::new("deferred");
    let path = make_region(&work.path);
    let before = snapshot(&work.path);

    // 削除しても、書き出すまでは.mccが残る
    let mut region = open_write(&path);
    assert!(region.delete_chunk(0, 0).unwrap());
    assert!(region.read_chunk_raw(0, 0).unwrap().is_none());
    assert_eq!(before, snapshot(&work.path));
    std::mem::forget(region);

    // 小さく書き直しても、書き出すまでは.mccが残る
    let mut region = open_write(&path);
    region.write_chunk(0, 0, &sample_chunk(0, 0), ChunkCompression::Zlib).unwrap();
    assert!(!region.read_chunk_raw(0, 0).unwrap().unwrap().external);
    assert_eq!(before, snapshot(&work.path));
    std::mem::forget(region);

    // 大きいまま書き直すと、書き出す前でも新しい内容が読める
    let mut region = open_write(&path);
    region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(2))).unwrap();
    assert_eq!(external_bytes(2), read_data(&region, 0, 0));
    assert!(region.read_chunk_raw(0, 0).unwrap().unwrap().external);
    assert_eq!(before, snapshot(&work.path));
    std::mem::forget(region);

    // 書き出さずに捨てたので、ディスクには元の内容が残る
    assert_eq!(external_bytes(1), read_data(&open_read(&path), 0, 0));
}

#[test]
fn new_external_file_appears_at_flush() {
    let work = WorkDir::new("new-external");
    let path = work.join("r.0.0.mca");
    let external = work.join("c.0.0.mcc");
    let mut region = open_write(&path);
    region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(3))).unwrap();
    assert!(names(&work.path).is_empty());
    assert_eq!(external_bytes(3), read_data(&region, 0, 0));

    // 詰め直しても、メモリに置いた内容は失われない
    region.optimize().unwrap();
    assert_eq!(external_bytes(3), read_data(&region, 0, 0));
    region.flush().unwrap();
    assert_eq!(external_bytes(3), std::fs::read(&external).unwrap());

    // 書き出す前に消した外部のチャンクは、ファイルを作らない
    region.write_chunk_raw(1, 0, &raw_chunk(external_bytes(4))).unwrap();
    assert!(region.delete_chunk(1, 0).unwrap());
    region.close().unwrap();
    assert_eq!(vec!["c.0.0.mcc", "r.0.0.mca"], names(&work.path));
}

/// 開いたままのファイルを、先頭から読み直す
fn read_held(file: &mut std::fs::File) -> Vec<u8> {
    let mut result = Vec::new();
    file.seek(SeekFrom::Start(0)).unwrap();
    file.read_to_end(&mut result).unwrap();
    result
}

#[test]
fn flush_replaces_files_instead_of_rewriting_them() {
    let work = WorkDir::new("replace");
    let path = make_region(&work.path);
    let external = work.join("c.0.0.mcc");
    let old_region = std::fs::read(&path).unwrap();

    // 置き換え前のファイルを開いたままにすると、上書きされていないことが分かる
    let mut held_region = std::fs::File::open(&path).unwrap();
    let mut held_external = std::fs::File::open(&external).unwrap();
    let mut region = open_write(&path);
    region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(5))).unwrap();
    region.write_chunk(2, 0, &sample_chunk(2, 0), ChunkCompression::Zlib).unwrap();
    region.close().unwrap();

    assert_eq!(old_region, read_held(&mut held_region));
    assert_eq!(external_bytes(1), read_held(&mut held_external));
    assert_eq!(external_bytes(5), std::fs::read(&external).unwrap());
    assert_eq!(vec!["c.0.0.mcc", "r.0.0.mca"], names(&work.path));
}

#[test]
fn directory_in_place_of_a_file_is_an_io_error() {
    let work = WorkDir::new("directory");
    let path = work.join("r.0.0.mca");
    let external = work.join("c.0.0.mcc");
    let mut region = open_write(&path);
    region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(7))).unwrap();

    // .mcaの場所にディレクトリがある
    std::fs::create_dir(&path).unwrap();
    assert_code(region.flush(), ErrorCode::Io);
    assert_eq!(vec![("r.0.0.mca".to_string(), None)], snapshot(&work.path));
    std::fs::remove_dir(&path).unwrap();

    // .mccの場所にディレクトリがある
    std::fs::create_dir(&external).unwrap();
    assert_code(region.flush(), ErrorCode::Io);
    assert_eq!(vec![("c.0.0.mcc".to_string(), None)], snapshot(&work.path));
    std::fs::remove_dir(&external).unwrap();

    region.flush().unwrap();
    assert_eq!(vec!["c.0.0.mcc", "r.0.0.mca"], names(&work.path));

    // 消すはずの.mccの場所がディレクトリなら、何も変えない
    let before = std::fs::read(&path).unwrap();
    assert!(region.delete_chunk(0, 0).unwrap());
    std::fs::remove_file(&external).unwrap();
    std::fs::create_dir(&external).unwrap();
    assert_code(region.flush(), ErrorCode::Io);
    assert_eq!(
        vec![("c.0.0.mcc".to_string(), None), ("r.0.0.mca".to_string(), Some(before))],
        snapshot(&work.path)
    );
    std::fs::remove_dir(&external).unwrap();
    region.close().unwrap();

    // ディレクトリはリージョンファイルとして開けない
    let directory = work.join("r.5.0.mca");
    std::fs::create_dir(&directory).unwrap();
    assert_code(RegionFile::open(&directory, RegionFileMode::ReadWrite), ErrorCode::Io);
    assert_code(RegionFile::open(&directory, RegionFileMode::ReadOnly), ErrorCode::Io);
}

#[test]
fn set_timestamp_accepts_the_whole_i32_range() {
    let work = WorkDir::new("timestamps");
    let path = work.join("r.0.0.mca");
    let mut region = open_write(&path);
    region.set_timestamp(0, 0, i32::MAX).unwrap();
    region.set_timestamp(1, 0, i32::MIN).unwrap();
    region.close().unwrap();

    let reopened = open_read(&path);
    assert_eq!(i32::MAX, reopened.timestamp(0, 0).unwrap());
    assert_eq!(i32::MIN, reopened.timestamp(1, 0).unwrap());
}

#[test]
fn huge_chunk_length_is_malformed() {
    // 4を足すとi32を超える値と、超えない値の両方を調べる
    for length in [0x7FFF_FFFFu32, 0x7FFF_FFFC, 0x7FFF_FFFB] {
        let work = WorkDir::new("length");
        let path = work.join("r.0.0.mca");
        let mut writer = open_write(&path);
        writer.write_chunk(0, 0, &sample_chunk(0, 0), ChunkCompression::Zlib).unwrap();
        writer.close().unwrap();

        // 最初のチャンクはセクタ2から始まる
        let mut data = std::fs::read(&path).unwrap();
        data[2 * SECTOR_SIZE..2 * SECTOR_SIZE + 4].copy_from_slice(&length.to_be_bytes());
        std::fs::write(&path, data).unwrap();

        let region = open_read(&path);
        assert_code(region.read_chunk_raw(0, 0), ErrorCode::MalformedData);
        assert_code(region.read_chunk(0, 0), ErrorCode::MalformedData);
    }
}

/// LZ4Blockのブロックを1つ組み立てる
fn lz4_block(method: u8, compressed: i32, original: i32, body: &[u8]) -> Vec<u8> {
    let mut block = b"LZ4Block".to_vec();
    block.push(method);
    block.extend_from_slice(&compressed.to_le_bytes());
    block.extend_from_slice(&original.to_le_bytes());
    block.extend_from_slice(&0i32.to_le_bytes());
    block.extend_from_slice(body);
    block
}

/// LZ4の本体を書き込んで、チャンクとして読む
fn read_lz4(payload: Vec<u8>) -> spring_nbt_library::error::Result<Option<NbtCompound>> {
    let work = WorkDir::new("lz4-length");
    let mut region = open_write(&work.join("r.0.0.mca"));
    region.write_chunk_raw(0, 0, &RawChunk::new(ChunkCompression::Lz4, payload)).unwrap();
    let result = region.read_chunk(0, 0);
    std::mem::forget(region);
    result
}

#[test]
fn lz4_huge_declared_lengths_are_malformed() {
    // 長さの追加バイトの合計がi32を超えるブロック
    let mut overflow = vec![0xFFu8; 8_421_507];
    overflow[0] = 0xF0;
    overflow[8_421_506] = 0;

    let payloads = vec![
        lz4_block(0x20, 1, i32::MAX, &[0]),
        lz4_block(0x10, i32::MAX, i32::MAX, &[0]),
        lz4_block(0x20, i32::MAX, 1, &[0]),
        lz4_block(0x20, 2, 527, &[0x10, 0x41]),
        lz4_block(0x20, 8_421_507, 16, &overflow),
    ];

    // どれもMALFORMED_DATAになる
    for payload in payloads {
        assert_code(read_lz4(payload), ErrorCode::MalformedData);
    }
}

#[test]
fn lz4_reads_highly_compressible_blocks() {
    // 100000バイトの0を持つByteArrayを、1つの長いマッチに詰める
    let head: [u8; 12] = [0x0A, 0x00, 0x00, 0x07, 0x00, 0x01, 0x61, 0x00, 0x01, 0x86, 0xA0, 0x00];
    let match_length = 100_000 - 1;
    let mut extra = match_length - 4 - 15;
    let mut sequence = vec![((head.len() as u8) << 4) | 0x0F];
    sequence.extend_from_slice(&head);
    sequence.extend_from_slice(&[0x01, 0x00]);

    // 追加の長さは255ずつに分ける
    while extra >= 255 {
        sequence.push(255);
        extra -= 255;
    }

    sequence.extend_from_slice(&[extra as u8, 0x10, 0x00]);
    let original = head.len() + match_length + 1;
    let payload = lz4_block(0x20, sequence.len() as i32, original as i32, &sequence);
    let chunk = read_lz4(payload).unwrap().expect("チャンクが無い");

    assert_eq!(100_000, chunk.get_byte_array("a").unwrap().len());
}

#[test]
fn folder_flush_and_close_try_every_region() {
    let work = WorkDir::new("try-all");
    let blocked = work.join("r.0.0.mca");
    let mut folder = RegionFolder::open(&work.path, RegionFileMode::ReadWrite).unwrap();

    // 3つのリージョンに1つずつ書く
    for chunk_x in [0, 32, 64] {
        folder.write_chunk_nbt(chunk_x, 0, &sample_chunk(chunk_x, 0)).unwrap();
    }

    // 最初のリージョンだけ書けなくする
    std::fs::create_dir(&blocked).unwrap();
    assert_code(folder.flush(), ErrorCode::Io);
    assert!(work.join("r.1.0.mca").is_file());
    assert!(work.join("r.2.0.mca").is_file());

    folder.write_chunk_nbt(33, 0, &sample_chunk(33, 0)).unwrap();
    assert_code(folder.close(), ErrorCode::Io);
    assert_eq!(1, folder.cached_region_count());
    assert!(folder.read_chunk(0, 0).unwrap().is_some());
    assert!(open_read(&work.join("r.1.0.mca")).has_chunk(33, 0).unwrap());

    std::fs::remove_dir(&blocked).unwrap();
    folder.close().unwrap();
    folder.close().unwrap();
    assert_eq!(0, read_x_pos(&open_read(&blocked), 0, 0));
}

#[test]
fn folder_lists_cached_regions_without_files() {
    let work = WorkDir::new("cached-list");
    let missing = work.join("region");
    let mut folder = RegionFolder::open(&missing, RegionFileMode::ReadWrite).unwrap();
    folder.write_chunk_nbt(40, 40, &sample_chunk(40, 40)).unwrap();
    folder.write_chunk_nbt(0, 0, &sample_chunk(0, 0)).unwrap();
    // チャンクの無いリージョンは含めない
    folder.region(5, 5).unwrap();
    folder.write_chunk_nbt(-1, -1, &sample_chunk(-1, -1)).unwrap();
    folder.delete_chunk(-1, -1).unwrap();

    assert_eq!(
        vec![RegionPos::new(0, 0), RegionPos::new(1, 1)],
        folder.region_positions().unwrap()
    );
    assert_eq!(
        vec![ChunkPos::new(0, 0), ChunkPos::new(40, 40)],
        folder.chunk_positions().unwrap()
    );
    assert!(!missing.exists());
    folder.close().unwrap();
}

#[test]
fn チャンク座標がi32に収まらないチャンクはchunk_positionsに含めない() {
    let work = WorkDir::new("position-range");
    let directory = work.join("region");
    std::fs::create_dir(&directory).unwrap();

    // 対角の2チャンクを持つリージョンを作り、別の座標を表す名前で複製して使う
    let source = work.join("r.0.0.mca");
    let mut region = open_write(&source);
    region.write_chunk(0, 0, &sample_chunk(0, 0), ChunkCompression::Zlib).unwrap();
    region.write_chunk(31, 31, &sample_chunk(31, 31), ChunkCompression::Zlib).unwrap();
    region.close().unwrap();

    // insideはチャンク座標がi32の両端に届くリージョン、outsideは境目のすぐ外とファイル名の両端
    let inside = [RegionPos::new(-67108864, -67108864), RegionPos::new(67108863, 67108863)];
    let outside = [
        RegionPos::new(67108864, 0),
        RegionPos::new(0, 67108864),
        RegionPos::new(-67108865, 0),
        RegionPos::new(0, -67108865),
        RegionPos::new(i32::MAX, 0),
        RegionPos::new(0, i32::MIN),
    ];

    // すべての名前で、同じ内容のファイルを置く
    for position in inside.iter().chain(&outside) {
        std::fs::copy(&source, directory.join(position.file_name())).unwrap();
    }

    // 範囲の外のリージョンは、チャンクを1つも返さない
    for position in outside {
        let file = open_read(&directory.join(position.file_name()));
        assert!(file.chunk_positions().unwrap().is_empty(), "{position}");
    }

    let mut folder = RegionFolder::open(&directory, RegionFileMode::ReadOnly).unwrap();
    assert_eq!(
        vec![
            ChunkPos::new(i32::MIN, i32::MIN),
            ChunkPos::new(i32::MIN + 31, i32::MIN + 31),
            ChunkPos::new(i32::MAX - 31, i32::MAX - 31),
            ChunkPos::new(i32::MAX, i32::MAX),
        ],
        folder.chunk_positions().unwrap()
    );
}

#[test]
fn folder_reading_never_creates_files() {
    let work = WorkDir::new("read-only-ops");
    let missing = work.join("missing").join("region");

    // ディレクトリがある場合と無い場合の両方で確かめる
    for directory in [missing, work.path.clone()] {
        let mut folder = RegionFolder::open(&directory, RegionFileMode::ReadWrite).unwrap();
        assert!(!folder.has_chunk(0, 0).unwrap());
        assert!(folder.read_chunk(0, 0).unwrap().is_none());
        assert!(!folder.delete_chunk(0, 0).unwrap());
        assert_eq!(0, folder.cached_region_count());
        assert!(folder.chunk_positions().unwrap().is_empty());
        folder.flush().unwrap();
        folder.close().unwrap();
    }

    assert!(names(&work.path).is_empty());
}

#[test]
fn folder_requires_a_directory() {
    let work = WorkDir::new("not-a-directory");
    let path = work.join("region");
    std::fs::write(&path, []).unwrap();

    // ディレクトリでないパスは開く時点でIOになる
    for mode in [RegionFileMode::ReadOnly, RegionFileMode::ReadWrite] {
        assert_code(RegionFolder::open(&path, mode), ErrorCode::Io);
    }
}

#[test]
fn region_file_name_must_match_exactly() {
    let long = format!("r.{}.0.mca", "1".repeat(5000));
    let rejected = [
        "r.+1.0.mca",
        "r.007.0.mca",
        "r.0.-0.mca",
        "r.1.2.mca\n",
        "r.1.2.mca.",
        "r.1.2.mca.tmp",
        "r.\u{0661}.2.mca",
        "r. 1.2.mca",
        "r.2147483648.0.mca",
        "r.0.-2147483649.mca",
        "r.0.99999999999999999999.mca",
        long.as_str(),
        "R.1.2.mca",
    ];

    // どれも解釈しない
    for name in rejected {
        assert_eq!(None, RegionPos::from_file_name(name), "{name}");
    }

    assert_eq!(
        Some(RegionPos::new(i32::MAX, i32::MIN)),
        RegionPos::from_file_name("r.2147483647.-2147483648.mca")
    );
}

// ---------------------------------------------------------------------------
// 権限とシンボリックリンク
// ---------------------------------------------------------------------------

/// シンボリックリンクを作る
/// 作れない環境ではfalseを返す
#[cfg(unix)]
fn try_symlink(target: &str, link: &Path, _directory: bool) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

/// シンボリックリンクを作る
/// 作れない環境ではfalseを返す
#[cfg(windows)]
fn try_symlink(target: &str, link: &Path, directory: bool) -> bool {
    // Windowsでは、フォルダへのリンクは作り方が違う
    if directory {
        return std::os::windows::fs::symlink_dir(target, link).is_ok();
    }

    std::os::windows::fs::symlink_file(target, link).is_ok()
}

#[test]
fn relative_link_inside_a_linked_directory_is_followed() {
    let work = WorkDir::new("linked-directory");
    let region_directory = work.join("real").join("region");
    let store = work.join("real").join("store");
    std::fs::create_dir_all(&region_directory).unwrap();
    std::fs::create_dir(&store).unwrap();
    let target = store.join("data.mca");
    std::fs::write(&target, []).unwrap();

    // ディレクトリのリンクの中に、相対パスで".."を含むリンクを置く
    let separator = std::path::MAIN_SEPARATOR_STR;
    let file_link = ["..", "store", "data.mca"].join(separator);
    let directory_link = ["real", "region"].join(separator);

    // リンクを作れない環境では確かめられない
    if !try_symlink(&file_link, &region_directory.join("r.0.0.mca"), false)
        || !try_symlink(&directory_link, &work.join("link"), true)
    {
        return;
    }

    let path = work.join("link").join("r.0.0.mca");
    let mut region = open_write(&path);
    region.write_chunk(1, 0, &sample_chunk(1, 0), ChunkCompression::Zlib).unwrap();
    region.close().unwrap();

    // OSがたどるのと同じファイルを置き換える
    assert_eq!(3 * SECTOR_SIZE as u64, file_len(&target));
    assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
    assert_eq!(vec!["data.mca"], names(&store));
    assert_eq!(vec!["link", "real"], names(&work.path));
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn set_mode(path: &Path, value: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(value)).unwrap();
    }

    fn can_write(path: &Path) -> bool {
        std::fs::OpenOptions::new().write(true).open(path).is_ok()
    }

    fn can_create_in(directory: &Path) -> bool {
        let probe = directory.join("probe");

        // 作れた場合は片付けてから知らせる
        if std::fs::write(&probe, []).is_err() {
            return false;
        }

        std::fs::remove_file(&probe).unwrap();
        true
    }

    /// 権限を変える
    /// 制限が効かない環境（rootなど）では元へ戻してfalseを返す
    fn restrict(path: &Path, value: u32, enforced: impl Fn() -> bool) -> bool {
        let original = mode(path);
        set_mode(path, value);

        if enforced() {
            return true;
        }

        set_mode(path, original);
        false
    }

    #[test]
    fn read_only_region_file_fails_and_can_be_retried() {
        let work = WorkDir::new("read-only-mca");
        let path = make_region(&work.path);
        let before = snapshot(&work.path);
        let mut region = open_write(&path);
        region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(6))).unwrap();
        region.write_chunk(1, 0, &sample_chunk(1, 0), ChunkCompression::Zlib).unwrap();

        // 権限による制限が効かない環境では確かめられない
        if !restrict(&path, 0o444, || !can_write(&path)) {
            return;
        }

        // 書き込み禁止のファイルは置き換えず、何も変えない
        assert_code(region.flush(), ErrorCode::Io);
        assert_eq!(before, snapshot(&work.path));
        assert_code(region.close(), ErrorCode::Io);

        // 原因を取り除けば、もう一度書き出せる
        set_mode(&path, 0o644);
        region.close().unwrap();

        let reopened = open_read(&path);
        assert_eq!(external_bytes(6), read_data(&reopened, 0, 0));
        assert_eq!(1, read_x_pos(&reopened, 1, 0));
    }

    #[test]
    fn failure_after_writing_temporary_files_leaves_nothing_behind() {
        let work = WorkDir::new("cleanup");
        let region_directory = work.join("region");
        let store = work.join("store");
        std::fs::create_dir(&region_directory).unwrap();
        std::fs::create_dir(&store).unwrap();
        let path = region_directory.join("r.0.0.mca");
        let target = store.join("data.mca");

        let mut first = open_write(&path);
        first.write_chunk(1, 0, &sample_chunk(1, 0), ChunkCompression::Zlib).unwrap();
        first.close().unwrap();

        // .mcaを別のディレクトリへ移し、シンボリックリンクにする
        std::fs::rename(&path, &target).unwrap();
        std::os::unix::fs::symlink("../store/data.mca", &path).unwrap();

        let original = std::fs::read(&target).unwrap();
        let mut region = open_write(&path);
        region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(8))).unwrap();

        // .mccの一時ファイルを書いたあと、.mcaの一時ファイルを作れない
        if !restrict(&store, 0o555, || !can_create_in(&store)) {
            return;
        }

        assert_code(region.flush(), ErrorCode::Io);
        assert_eq!(vec!["r.0.0.mca"], names(&region_directory));
        assert_eq!(vec![("data.mca".to_string(), Some(original))], snapshot(&store));

        set_mode(&store, 0o755);
        region.close().unwrap();
        assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
        assert_eq!(vec!["c.0.0.mcc", "r.0.0.mca"], names(&region_directory));
        assert_eq!(vec!["data.mca"], names(&store));
        assert_eq!(external_bytes(8), read_data(&open_read(&path), 0, 0));
    }

    /// 新しく作るファイルとは違う所有者とグループを返す
    /// 用意できない環境では`None`
    fn other_owner(directory: &Path) -> Option<(u32, u32)> {
        let probe = directory.join("owner-probe");
        std::fs::write(&probe, []).unwrap();
        let created = std::fs::metadata(&probe).unwrap();

        // rootなら所有者も変えられる
        if created.uid() == 0 {
            return Some((1234, 1234));
        }

        let output = std::process::Command::new("id").arg("-G").output().unwrap();

        // 一般の利用者は、所属している別のグループへだけ変えられる
        for text in String::from_utf8(output.stdout).unwrap().split_whitespace() {
            let gid: u32 = text.parse().unwrap();

            // 新しいファイルと同じグループでは確かめられない
            if gid == created.gid() {
                continue;
            }

            // 実際に変えられたグループを使う
            if std::os::unix::fs::chown(&probe, None, Some(gid)).is_ok() {
                return Some((created.uid(), gid));
            }
        }

        None
    }

    fn owner(path: &Path) -> (u32, u32) {
        let info = std::fs::metadata(path).unwrap();
        (info.uid(), info.gid())
    }

    #[test]
    fn flush_keeps_owner_and_group() {
        let work = WorkDir::new("owner");
        let path = make_region(&work.path);
        let external = work.join("c.0.0.mcc");

        // 違う所有者やグループを用意できない環境では確かめられない
        let Some((uid, gid)) = other_owner(&work.path) else {
            return;
        };

        std::os::unix::fs::chown(&path, Some(uid), Some(gid)).unwrap();
        std::os::unix::fs::chown(&external, Some(uid), Some(gid)).unwrap();
        set_mode(&path, 0o660);

        let mut region = open_write(&path);
        region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(9))).unwrap();
        region.close().unwrap();

        // 置き換えたファイルが元の所有者とグループを引き継ぐ
        assert_eq!((uid, gid), owner(&path));
        assert_eq!((uid, gid), owner(&external));
        // 所有者を変えたあとも、権限は元のまま
        assert_eq!(0o660, mode(&path));
    }

    #[test]
    fn flush_keeps_permissions_and_symlinks() {
        let work = WorkDir::new("permissions");
        let path = make_region(&work.path);
        let external = work.join("c.0.0.mcc");
        set_mode(&path, 0o600);
        set_mode(&external, 0o640);

        let mut region = open_write(&path);
        region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(9))).unwrap();
        region.close().unwrap();

        // 置き換えたファイルが元の権限を引き継ぐ
        assert_eq!(0o600, mode(&path));
        assert_eq!(0o640, mode(&external));

        // .mccもシンボリックリンクならリンク先を置き換える
        let target = work.join("data.bin");
        std::fs::rename(&external, &target).unwrap();
        std::os::unix::fs::symlink("data.bin", &external).unwrap();

        let mut region = open_write(&path);
        region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(10))).unwrap();
        region.close().unwrap();

        assert!(std::fs::symlink_metadata(&external).unwrap().file_type().is_symlink());
        assert_eq!(external_bytes(10), std::fs::read(&target).unwrap());
    }

    #[test]
    fn folder_eviction_failure_keeps_the_region() {
        let work = WorkDir::new("eviction");
        let path = work.join("r.0.0.mca");
        let mut writer = RegionFolder::open(&work.path, RegionFileMode::ReadWrite).unwrap();
        writer.write_chunk_nbt(0, 0, &sample_chunk(0, 0)).unwrap();
        writer.close().unwrap();

        let mut folder =
            RegionFolder::open_with_limit(&work.path, RegionFileMode::ReadWrite, 1).unwrap();
        let mut changed = sample_chunk(0, 0);
        changed.set("Status", NbtTag::String(NbtString::new("minecraft:noise")));
        folder.write_chunk_nbt(0, 0, &changed).unwrap();

        // 権限による制限が効かない環境では確かめられない
        if !restrict(&path, 0o444, || !can_write(&path)) {
            return;
        }

        // 追い出せない間は、何度試してもIOになり、変更はキャッシュに残る
        assert_code(folder.write_chunk_nbt(32, 0, &sample_chunk(32, 0)), ErrorCode::Io);
        assert_eq!(1, folder.cached_region_count());
        assert_code(folder.region(1, 0), ErrorCode::Io);
        assert_eq!(1, folder.cached_region_count());

        set_mode(&path, 0o644);
        folder.write_chunk_nbt(32, 0, &sample_chunk(32, 0)).unwrap();
        assert_eq!(1, folder.cached_region_count());
        let chunk = open_read(&path).read_chunk(0, 0).unwrap().unwrap();
        assert_eq!("minecraft:noise", chunk.get_string("Status").unwrap());
        folder.close().unwrap();
    }

    #[test]
    fn unreadable_external_file_is_an_io_error() {
        let work = WorkDir::new("unreadable");
        let path = make_region(&work.path);
        let external = work.join("c.0.0.mcc");

        // 権限による制限が効かない環境では確かめられない
        if !restrict(&external, 0o000, || !can_write(&external)) {
            return;
        }

        assert_code(open_read(&path).read_chunk_raw(0, 0), ErrorCode::Io);
    }

    #[test]
    fn read_only_external_file_is_not_replaced() {
        let work = WorkDir::new("read-only-mcc");
        let path = make_region(&work.path);
        let external = work.join("c.0.0.mcc");
        let before = snapshot(&work.path);
        let mut region = open_write(&path);
        region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(11))).unwrap();

        // 権限による制限が効かない環境では確かめられない
        if !restrict(&external, 0o444, || !can_write(&external)) {
            return;
        }

        assert_code(region.flush(), ErrorCode::Io);
        assert_eq!(before, snapshot(&work.path));

        set_mode(&external, 0o644);
        region.close().unwrap();
        assert_eq!(external_bytes(11), std::fs::read(&external).unwrap());
    }

    #[test]
    fn read_only_directory_is_an_io_error() {
        let work = WorkDir::new("read-only-directory");
        let directory = work.join("region");
        std::fs::create_dir(&directory).unwrap();
        let path = make_region(&directory);
        let before = snapshot(&directory);
        let mut region = open_write(&path);
        assert!(region.delete_chunk(0, 0).unwrap());

        // 権限による制限が効かない環境では確かめられない
        if !restrict(&directory, 0o555, || !can_create_in(&directory)) {
            return;
        }

        assert_code(region.flush(), ErrorCode::Io);
        assert_eq!(before, snapshot(&directory));

        set_mode(&directory, 0o755);
        region.close().unwrap();
        assert_eq!(vec!["r.0.0.mca"], names(&directory));
    }

    #[test]
    fn フォルダに書き込めないリージョンは内容を変える前にioになる() {
        let work = WorkDir::new("folder-read-only");
        let directory = work.join("region");
        let mut folder = folder_with_read_region(&directory, 1);
        folder.write_chunk_nbt(32, 0, &sample_chunk(32, 0)).unwrap();
        folder.flush().unwrap();
        assert!(folder.has_chunk(0, 0).unwrap());
        let before = snapshot(&directory);

        // 権限による制限が効かない環境では確かめられない
        if !restrict(&directory, 0o555, || !can_create_in(&directory)) {
            return;
        }

        assert_code(folder.write_chunk_nbt(1, 0, &sample_chunk(1, 0)), ErrorCode::Io);
        assert_code(folder.delete_chunk(0, 0), ErrorCode::Io);
        // ファイルの無いリージョンも同じ
        assert_code(folder.write_chunk_nbt(64, 0, &sample_chunk(64, 0)), ErrorCode::Io);
        // 消すチャンクが無ければ調べない
        assert!(!folder.delete_chunk(2, 0).unwrap());

        // メモリの内容は変わらないので、ほかのリージョンを開ける
        assert!(folder.has_chunk(32, 0).unwrap());
        assert!(folder.has_chunk(0, 0).unwrap());
        assert!(!folder.has_chunk(1, 0).unwrap());
        folder.flush().unwrap();
        assert_eq!(before, snapshot(&directory));

        // 書けるようにすれば、同じフォルダで書ける
        set_mode(&directory, 0o755);
        folder.write_chunk_nbt(1, 0, &sample_chunk(1, 0)).unwrap();
        // 調べるために作ったファイルは残らない
        assert_eq!(vec!["r.0.0.mca", "r.1.0.mca"], names(&directory));
        folder.close().unwrap();
        assert!(open_read(&directory.join("r.0.0.mca")).has_chunk(1, 0).unwrap());
    }

    #[test]
    fn リンク先のフォルダに書き込めないリージョンは内容を変える前にioになる() {
        let work = WorkDir::new("linked-folder-read-only");
        let directory = work.join("region");
        let store = work.join("store");
        std::fs::create_dir(&store).unwrap();
        folder_with_read_region(&directory, 8).close().unwrap();
        std::fs::rename(directory.join("r.0.0.mca"), store.join("data.mca")).unwrap();
        std::os::unix::fs::symlink("../store/data.mca", directory.join("r.0.0.mca")).unwrap();
        let mut folder = RegionFolder::open(&directory, RegionFileMode::ReadWrite).unwrap();

        // 権限による制限が効かない環境では確かめられない
        if !restrict(&store, 0o555, || !can_create_in(&store)) {
            return;
        }

        assert_code(folder.write_chunk_nbt(1, 0, &sample_chunk(1, 0)), ErrorCode::Io);
        assert!(!folder.has_chunk(1, 0).unwrap());

        set_mode(&store, 0o755);
        folder.write_chunk_nbt(1, 0, &sample_chunk(1, 0)).unwrap();
        assert_eq!(vec!["data.mca"], names(&store));
        folder.close().unwrap();
    }

    #[test]
    fn folder_without_permission_is_an_io_error() {
        let work = WorkDir::new("no-permission");
        let directory = work.join("region");
        std::fs::create_dir(&directory).unwrap();
        make_region(&directory);
        let mut folder = RegionFolder::open(&directory, RegionFileMode::ReadOnly).unwrap();

        // 権限による制限が効かない環境では確かめられない
        if !restrict(&directory, 0o000, || !can_create_in(&directory)) {
            return;
        }

        // 読めないフォルダを「チャンクが無い」とみなさない
        assert_code(folder.region_positions(), ErrorCode::Io);
        assert_code(folder.chunk_positions(), ErrorCode::Io);
        assert_code(folder.has_chunk(0, 0), ErrorCode::Io);
        assert_code(folder.read_chunk(0, 0), ErrorCode::Io);
        let file = RegionFile::open(directory.join("r.0.0.mca"), RegionFileMode::ReadOnly);
        assert_code(file, ErrorCode::Io);
        set_mode(&directory, 0o755);
    }
}

// ---------------------------------------------------------------------------
// 通常のファイルでないもの
// ---------------------------------------------------------------------------

/// 別のスレッドで操作し、結果を受け取る
/// FIFOを開いて止まった場合は、待ちきれずに失敗する
#[cfg(unix)]
fn without_blocking<T: Send + 'static>(action: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // 待つのをやめた後なら、送れなくてもよい
        let _ = sender.send(action());
    });
    receiver.recv_timeout(std::time::Duration::from_secs(10)).expect("操作が戻らない")
}

/// 通常のファイルでないものを`path`に置く
/// この環境で作れなければfalse
#[cfg(unix)]
fn place_special(kind: &str, path: &Path) -> bool {
    // FIFOはmkfifoで作る
    let fifo = |target: &Path| {
        std::process::Command::new("mkfifo").arg(target).status().is_ok_and(|status| status.success())
    };

    // 種類ごとに作り方が違う
    match kind {
        "fifo" => fifo(path),
        "fifoへのリンク" => {
            let target = path.with_extension("fifo");
            fifo(&target) && std::os::unix::fs::symlink(&target, path).is_ok()
        }
        "デバイスへのリンク" => std::os::unix::fs::symlink("/dev/null", path).is_ok(),
        // ソケットのパスは長さに限りがあるので、作れない環境がある
        "ソケット" => std::os::unix::net::UnixListener::bind(path).is_ok(),
        _ => std::fs::create_dir(path).is_ok(),
    }
}

/// [`place_special`]で置いたものを消す
#[cfg(unix)]
fn remove_special(path: &Path) {
    // フォルダだけは消し方が違う
    if std::fs::symlink_metadata(path).unwrap().is_dir() {
        std::fs::remove_dir(path).unwrap();
        return;
    }

    std::fs::remove_file(path).unwrap();
}

#[cfg(unix)]
const SPECIAL_KINDS: [&str; 5] = ["fifo", "fifoへのリンク", "デバイスへのリンク", "ソケット", "フォルダ"];

/// エラーの分類を返す
/// 成功した場合は`None`
#[cfg(unix)]
fn code_of<T>(result: spring_nbt_library::error::Result<T>) -> Option<ErrorCode> {
    result.err().map(|error| error.code())
}

#[cfg(unix)]
#[test]
fn mcaが通常のファイルでなければ止まらずにioになる() {
    // 通常のファイルでない種類を、1つずつ置いて確かめる
    for kind in SPECIAL_KINDS {
        let work = WorkDir::new("special-mca");
        let path = work.join("r.0.0.mca");

        // 作れないものは確かめない
        if !place_special(kind, &path) {
            continue;
        }

        // 直接開く場合
        for mode in [RegionFileMode::ReadOnly, RegionFileMode::ReadWrite] {
            let target = path.clone();
            let code = without_blocking(move || code_of(RegionFile::open(&target, mode)));
            assert_eq!(Some(ErrorCode::Io), code, "{kind}");
        }

        // フォルダを通して読み書きする場合
        let directory = work.path.clone();
        let codes = without_blocking(move || {
            let mut folder = RegionFolder::open(&directory, RegionFileMode::ReadWrite).unwrap();
            [
                code_of(folder.has_chunk(0, 0)),
                code_of(folder.read_chunk(0, 0)),
                code_of(folder.write_chunk_nbt(0, 0, &sample_chunk(0, 0))),
                code_of(folder.delete_chunk(0, 0)),
                code_of(folder.region(0, 0)),
                code_of(folder.chunk_positions()),
            ]
        });
        assert_eq!([Some(ErrorCode::Io); 6], codes, "{kind}");

        // region_positionsは、フォルダと同じように一覧に含める
        let folder = RegionFolder::open(&work.path, RegionFileMode::ReadOnly).unwrap();
        assert_eq!(vec![RegionPos::new(0, 0)], folder.region_positions().unwrap(), "{kind}");
        remove_special(&path);
    }
}

#[cfg(unix)]
#[test]
fn 開いたあとでmcaが通常のファイルでなくなればflushは止まらずにioになる() {
    // 通常のファイルでない種類を、1つずつ置いて確かめる
    for kind in SPECIAL_KINDS {
        let work = WorkDir::new("special-mca-late");
        let path = work.join("r.0.0.mca");
        let mut region = open_write(&path);
        region.write_chunk_raw(0, 0, &raw_chunk(vec![1])).unwrap();

        // 作れないものは確かめない
        if !place_special(kind, &path) {
            continue;
        }

        let (code, mut region) =
            without_blocking(move || (code_of(region.flush()), region));
        assert_eq!(Some(ErrorCode::Io), code, "{kind}");

        // 取り除けば書き出せる
        remove_special(&path);
        region.close().unwrap();
        assert_eq!(vec![1], read_data(&open_read(&path), 0, 0), "{kind}");
    }
}

#[cfg(unix)]
#[test]
fn mccが通常のファイルでなければ読むときも書くときもioになる() {
    // 通常のファイルでない種類を、1つずつ置いて確かめる
    for kind in SPECIAL_KINDS {
        let work = WorkDir::new("special-mcc");
        let path = make_region(&work.path);
        let external = work.join("c.0.0.mcc");
        std::fs::remove_file(&external).unwrap();

        // 作れないものは確かめない
        if !place_special(kind, &external) {
            continue;
        }

        // 読み込みは、圧縮されたままでも同じ
        let target = path.clone();
        let code = without_blocking(move || code_of(open_read(&target).read_chunk_raw(0, 0)));
        assert_eq!(Some(ErrorCode::Io), code, "読む {kind}");

        // 外部へ書く、内部へ書く、消す、のどれでも何も変えない
        let before = std::fs::read(&path).unwrap();

        // .mccを置き換える操作と、消す操作のすべてを確かめる
        for operation in ["外部へ書く", "内部へ書く", "消す"] {
            let target = path.clone();
            let code = without_blocking(move || {
                let mut region = open_write(&target);

                // 操作ごとに.mccの扱いが違う
                if operation == "消す" {
                    assert!(region.delete_chunk(0, 0).unwrap());
                } else if operation == "内部へ書く" {
                    region.write_chunk_raw(0, 0, &raw_chunk(vec![1])).unwrap();
                } else {
                    region.write_chunk_raw(0, 0, &raw_chunk(external_bytes(2))).unwrap();
                }

                let code = code_of(region.flush());
                // 破棄のときに、もう一度書き出さないようにする
                std::mem::forget(region);
                code
            });
            assert_eq!(Some(ErrorCode::Io), code, "{operation} {kind}");
            assert_eq!(before, std::fs::read(&path).unwrap(), "{operation} {kind}");
            assert!(std::fs::symlink_metadata(&external).is_ok(), "{operation} {kind}");
        }

        remove_special(&external);
    }
}

// ---------------------------------------------------------------------------
// Windowsでほかが開いているファイルの置き換え
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn 置き換え先が少しの間開かれていてもflushできる() {
    use std::os::windows::fs::OpenOptionsExt;

    let work = WorkDir::new("windows-busy");
    let path = make_region(&work.path);
    let mut region = open_write(&path);
    region.write_chunk(2, 0, &sample_chunk(2, 0), ChunkCompression::Zlib).unwrap();

    // 削除を共有せずに開くと、閉じるまで名前の変更で置き換えられない
    // 共有の指定の1は読み込み、2は書き込み
    let held = std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(&path).unwrap();
    let probe = work.join("probe");
    std::fs::write(&probe, []).unwrap();
    assert!(std::fs::rename(&probe, &path).is_err(), "開いている間は置き換えられないはず");
    std::fs::remove_file(&probe).unwrap();

    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(held);
    });
    region.flush().unwrap();
    release.join().unwrap();

    assert_eq!(2, read_x_pos(&open_read(&path), 2, 0));
}

#[cfg(windows)]
#[test]
fn 書き込みを共有せずに少しの間開かれていてもflushできる() {
    use std::os::windows::fs::OpenOptionsExt;

    let work = WorkDir::new("windows-write-locked");
    let path = make_region(&work.path);
    let mut region = open_write(&path);
    region.write_chunk(2, 0, &sample_chunk(2, 0), ChunkCompression::Zlib).unwrap();

    // 読み込みだけを共有して開くと、閉じるまで書き込み用には開けない
    // 共有の指定の1は読み込み
    let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
    let denied = std::fs::OpenOptions::new().write(true).open(&path).unwrap_err();
    // 32は共有違反
    assert_eq!(Some(32), denied.raw_os_error(), "開いている間は書き込み用に開けないはず");

    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(held);
    });
    region.flush().unwrap();
    release.join().unwrap();

    assert_eq!(2, read_x_pos(&open_read(&path), 2, 0));
}

// ---------------------------------------------------------------------------
// 乱数で操作を選ぶテスト
// ---------------------------------------------------------------------------

/// 5言語で同じ操作の列になる疑似乱数
struct SequenceRandom {
    state: u32,
}

impl SequenceRandom {
    fn below(&mut self, bound: usize) -> usize {
        self.state = self.state.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.state >> 8) as usize % bound
    }
}

/// 内部と外部の境目の前後を含む大きさ
const SIZES: [usize; 9] =
    [1, 100, 4090, 4091, 4092, MAX_INLINE - 1, MAX_INLINE, MAX_INLINE + 1, MAX_INLINE + 2];

/// 同じバイトの繰り返しで表したチャンクの中身を、値と長さで持つ
type Model = std::collections::BTreeMap<i32, (u8, usize)>;

/// 読める内容がモデルと一致するかを確かめる
fn check_model(region: &RegionFile, expected: &Model) {
    // 使う座標はすべて調べる
    for index in 0..6 {
        let raw = region.read_chunk_raw(index, 0).unwrap();

        match expected.get(&index) {
            None => assert!(raw.is_none()),
            Some((fill, size)) => {
                let raw = raw.expect("チャンクが無い");
                assert!(raw.data == vec![*fill; *size], "内容が一致しない");
                assert_eq!(*size > MAX_INLINE, raw.external);
            }
        }
    }
}

/// ディスク上のファイルが最後に書き出した状態と一致するかを確かめる
fn check_files(directory: &Path, saved: &Model) {
    let mut expected = vec!["r.0.0.mca".to_string()];

    // 大きいチャンクだけが.mccを持つ
    for (index, (_, size)) in saved {
        // 内部に収まらないチャンクの分を足す
        if *size > MAX_INLINE {
            expected.push(format!("c.{index}.0.mcc"));
        }
    }

    expected.sort();
    assert_eq!(expected, names(directory));
    check_model(&open_read(&directory.join("r.0.0.mca")), saved);
}

#[test]
fn random_operations_match_a_model() {
    let work = WorkDir::new("model");
    let path = work.join("r.0.0.mca");
    let mut random = SequenceRandom { state: 20261229 };
    let mut current = Model::new();
    let mut saved = Model::new();

    open_write(&path).flush().unwrap();
    let mut region = open_write(&path);

    // 書き込み、削除、詰め直し、書き出し、開き直しを混ぜて繰り返す
    for step in 0..120usize {
        let operation = random.below(10);
        let index = random.below(6) as i32;

        // 10通りのうち4つは書き込み、2つは削除にする
        if operation < 4 {
            let size = SIZES[random.below(SIZES.len())];
            let fill = (step % 251) as u8;
            region.write_chunk_raw(index, 0, &raw_chunk(vec![fill; size])).unwrap();
            current.insert(index, (fill, size));
        } else if operation < 6 {
            assert_eq!(current.contains_key(&index), region.delete_chunk(index, 0).unwrap());
            current.remove(&index);
        } else if operation == 6 {
            region.optimize().unwrap();
        } else if operation == 7 {
            region.flush().unwrap();
            saved = current.clone();
            check_files(&work.path, &saved);
        } else if operation == 8 {
            region.close().unwrap();
            saved = current.clone();
            check_files(&work.path, &saved);
            region = open_write(&path);
        } else {
            // 書き出さずに捨てると、最後に書き出した状態に戻る
            check_files(&work.path, &saved);
            std::mem::forget(std::mem::replace(&mut region, open_write(&path)));
            current = saved.clone();
        }

        check_model(&region, &current);
    }

    region.close().unwrap();
    check_files(&work.path, &current);
}
