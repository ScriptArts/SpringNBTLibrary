//! 圧縮データの展開、書き出しの深さ、タグの扱いの統合テスト
//!
//! 他言語版と同じ検証項目を持つ
//! 共通テストベクタによる言語間比較は`spec/run-conformance.sh`が担当し、
//! ここではAPIの振る舞いを直接確かめる

use std::io::Write;
use std::path::PathBuf;

use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use flate2::{Compression as FlateLevel, Crc};

use spring_nbt_library::anvil::{ChunkCompression, RawChunk, RegionFile, RegionFileMode};
use spring_nbt_library::error::{ErrorCode, Result};
use spring_nbt_library::nbt::snbt;
use spring_nbt_library::nbt::tag::{NbtCompound, NbtList, NbtTag, TagType};
use spring_nbt_library::nbt::{
    read_bytes, read_bytes_all, write_bytes, Compression, NamedTag, NbtReadOptions,
    NbtWriteOptions,
};

/// 名前hello worldのCompoundに、name=Bananramaだけを持つ無圧縮のNBT
fn document() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"\x0a\x00\x0bhello world");
    bytes.extend_from_slice(b"\x08\x00\x04name\x00\x09Bananrama");
    bytes.push(0x00);
    bytes
}

fn gz(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), FlateLevel::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn zl(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), FlateLevel::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn concat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// 指定した位置の1ビットを反転する
fn flipped(data: &[u8], position: usize) -> Vec<u8> {
    let mut result = data.to_vec();
    result[position] ^= 0x01;
    result
}

fn limit(size: i64) -> NbtReadOptions {
    NbtReadOptions { max_decompressed_size: size, ..NbtReadOptions::default() }
}

fn uncompressed_read() -> NbtReadOptions {
    NbtReadOptions { compression: Compression::None, ..NbtReadOptions::default() }
}

fn assert_code<T: std::fmt::Debug>(result: Result<T>, expected: ErrorCode) {
    assert_eq!(result.unwrap_err().code(), expected);
}

/// 1件でも複数件でも読み込みがMALFORMED_DATAになることを確かめる
fn assert_rejected(data: &[u8]) {
    assert_code(read_bytes(data, &NbtReadOptions::default()), ErrorCode::MalformedData);
    assert_code(read_bytes_all(data, &NbtReadOptions::default()), ErrorCode::MalformedData);
}

fn name_of(data: &[u8]) -> String {
    let named = read_bytes(data, &NbtReadOptions::default()).unwrap();
    named.tag.get_string("name").unwrap().to_string()
}

/// 十分な大きさのスタックを持つスレッドで実行する
/// 既定の上限より深い入れ子も扱うので、テストスレッド既定の大きさに頼らない
fn with_large_stack(body: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(body)
        .unwrap()
        .join()
        .unwrap();
}

/// 一時フォルダーの新しいリージョンを開いて処理し、後始末する
fn with_region(label: &str, body: impl FnOnce(&mut RegionFile)) {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory: PathBuf = std::env::temp_dir().join(format!("springnbt-{label}-{unique}"));
    std::fs::create_dir_all(&directory).unwrap();

    let mut region =
        RegionFile::open(directory.join("r.0.0.mca"), RegionFileMode::ReadWrite).unwrap();
    body(&mut region);
    region.close().unwrap();
    std::fs::remove_dir_all(&directory).unwrap();
}

// ---------------------------------------------------------------------------
// 圧縮データの展開
// ---------------------------------------------------------------------------

#[test]
fn truncated_compressed_data_is_malformed() {
    for data in [gz(&document()), zl(&document())] {
        // どこで切れても、壊れたデータとして扱う
        for length in 1..data.len() {
            assert_rejected(&data[..length]);
        }
    }
}

#[test]
fn checksum_mismatch_is_malformed() {
    let gzipped = gz(&document());
    let zlibbed = zl(&document());

    assert_rejected(&flipped(&gzipped, gzipped.len() - 8));
    assert_rejected(&flipped(&gzipped, gzipped.len() - 1));
    assert_rejected(&flipped(&zlibbed, zlibbed.len() - 1));
}

/// zlibの辞書を使って圧縮する
fn dictionary_compressed(data: &[u8]) -> Vec<u8> {
    // flate2の既定の実装は辞書を設定できないので、辞書の指定を持つヘッダーを手で組む
    let body = zl(data);
    concat(&[&[0x78, 0xbb, 0x00, 0x00, 0x00, 0x01], &body[2..]])
}

#[test]
fn broken_header_and_preset_dictionary_are_malformed() {
    let gzipped = gz(&document());
    let zlibbed = zl(&document());

    // 予約されたフラグ
    assert_rejected(&concat(&[&gzipped[..3], &[0x20], &gzipped[4..]]));
    // deflate以外の圧縮法
    assert_rejected(&concat(&[&gzipped[..2], &[0x07], &gzipped[3..]]));
    // ヘッダーのCRCが合わない
    assert_rejected(&concat(&[
        b"\x1f\x8b\x08\x02\x00\x00\x00\x00\x00\x00\xff\xff",
        &gzipped[10..],
    ]));
    // 辞書を使うzlib
    assert_rejected(&dictionary_compressed(&document()));
    assert_rejected(&concat(&[&[0x78, 0x20, 0x00, 0x00, 0x00, 0x01], &zlibbed[2..]]));
}

/// 16進の文字列をバイト列にする
fn hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2).map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap()).collect()
}

#[test]
fn distance_before_the_output_is_malformed() {
    // 出力は空のCompoundになるが、2バイト目より後を出力より前の位置から写している
    assert_rejected(&hex("789ce3026200002c000b"));
    assert_rejected(&hex("1f8b08000000000000ffe3026200783ff94e04000000"));
}

#[test]
fn stream_without_the_final_block_is_malformed() {
    // 末尾はチェックサムと一致するが、最後の印が付いたブロックが無い
    let block = hex("002b00d4ff0a0000070001620000001f0000000000000000000000000000000000000000000000000000000000000000");

    assert_rejected(&concat(&[&[0x78, 0x01], &block, &hex("15400094")]));
    assert_rejected(&concat(&[
        &hex("1f8b08000000000000ff"),
        &block,
        &hex("6b608d2c2b000000"),
    ]));
}

/// 追加フィールド、ファイル名、コメント、ヘッダーのCRCをすべて持つgzipを作る
fn gzip_with_optional_fields(data: &[u8]) -> Vec<u8> {
    let mut header = b"\x1f\x8b\x08\x1e\x00\x00\x00\x00\x00\xff".to_vec();
    header.extend_from_slice(b"\x04\x00AB\x00\x00name\x00comment\x00");
    let mut header_crc = Crc::new();
    header_crc.update(&header);

    let mut encoder = DeflateEncoder::new(Vec::new(), FlateLevel::default());
    encoder.write_all(data).unwrap();
    let body = encoder.finish().unwrap();

    let mut crc = Crc::new();
    crc.update(data);

    concat(&[
        &header,
        &(header_crc.sum() as u16).to_le_bytes(),
        &body,
        &crc.sum().to_le_bytes(),
        &(data.len() as u32).to_le_bytes(),
    ])
}

#[test]
fn gzip_header_with_optional_fields_is_read() {
    assert_eq!(name_of(&gzip_with_optional_fields(&document())), "Bananrama");
}

#[test]
fn gzip_members_are_concatenated() {
    let doc = document();

    // 1つの文書を分けて圧縮してつないでも読める
    assert_eq!(name_of(&concat(&[&gz(&doc[..7]), &gz(&doc[7..])])), "Bananrama");
    assert_eq!(name_of(&concat(&[&gz(&doc[..3]), &gz(b""), &gz(&doc[3..])])), "Bananrama");

    // 文書2つをつないだものは、2つの文書として読む
    let twice = concat(&[&gz(&doc), &gz(&doc)]);
    assert_code(read_bytes(&twice, &NbtReadOptions::default()), ErrorCode::MalformedData);
    assert_eq!(read_bytes_all(&twice, &NbtReadOptions::default()).unwrap().len(), 2);
}

#[test]
fn broken_following_gzip_member_is_malformed() {
    let first = gz(&document());
    let second = gz(&document());

    assert_rejected(&concat(&[&first, &second[..10]]));
    assert_rejected(&concat(&[&first, &second[..second.len() - 1]]));
    assert_rejected(&concat(&[&first, b"\x1f\x8b\x08XXXXXXX"]));
    assert_rejected(&concat(&[&first, &flipped(&second, second.len() - 8)]));
}

#[test]
fn extra_bytes_after_compressed_data_are_ignored() {
    let gzipped = gz(&document());
    let zlibbed = zl(&document());
    let doc = document();
    let zeros = [0u8; 32];
    let wrong_method = concat(&[b"\x1f\x8b\x07", &zeros[..20]]);
    let gzip_tails: [&[u8]; 6] = [
        b"junk",
        b"\x1f\x8bXXXX",
        // 次のメンバーに見えても、10バイトに満たなければ読まない
        b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00",
        &wrong_method,
        &zeros,
        &doc,
    ];

    for tail in gzip_tails {
        let data = concat(&[&gzipped, tail]);
        assert_eq!(name_of(&data), "Bananrama");
        assert_eq!(read_bytes_all(&data, &NbtReadOptions::default()).unwrap().len(), 1);
    }

    // zlibの後ろは、何が続いても読まない
    let zlib_tails: [&[u8]; 5] = [b"junk", &zeros, &gzipped, &zlibbed, &doc];

    for tail in zlib_tails {
        let data = concat(&[&zlibbed, tail]);
        assert_eq!(name_of(&data), "Bananrama");
        assert_eq!(read_bytes_all(&data, &NbtReadOptions::default()).unwrap().len(), 1);
    }
}

#[test]
fn max_decompressed_size_is_checked_while_decompressing() {
    let doc = document();
    let length = doc.len() as i64;

    for compress in [gz, zl] {
        let data = compress(&doc);
        read_bytes(&data, &limit(length)).unwrap();
        assert_code(read_bytes(&data, &limit(length - 1)), ErrorCode::LimitExceeded);
        assert_code(read_bytes(&data, &limit(0)), ErrorCode::LimitExceeded);

        // 上限を超えたところで打ち切るので、その後ろが欠けていてもLIMIT_EXCEEDEDになる
        let zeros = compress(&vec![0u8; 1 << 20]);
        assert_code(read_bytes(&zeros[..zeros.len() / 2], &limit(1000)), ErrorCode::LimitExceeded);
    }
}

#[test]
fn max_decompressed_size_counts_every_gzip_member() {
    let doc = document();
    let data = concat(&[&gz(&doc[..7]), &gz(&doc[7..])]);

    read_bytes(&data, &limit(doc.len() as i64)).unwrap();
    assert_code(read_bytes(&data, &limit(doc.len() as i64 - 1)), ErrorCode::LimitExceeded);
}

/// 文書を出力し切ったところより後ろが壊れている圧縮データを作る
fn broken_after_the_output(data: &[u8]) -> Vec<Vec<u8>> {
    // 無圧縮ブロックで文書を出力し、その後に種類が不正なブロックを置く
    let length = data.len() as u16;
    let body = concat(&[&[0x00], &length.to_le_bytes(), &(!length).to_le_bytes(), data, &[0x07]]);
    let gzipped = gz(data);
    let zlibbed = zl(data);

    vec![
        concat(&[&[0x78, 0x01], &body]),
        concat(&[&hex("1f8b08000000000000ff"), &body]),
        flipped(&gzipped, gzipped.len() - 8),
        flipped(&zlibbed, zlibbed.len() - 1),
    ]
}

#[test]
fn corruption_after_the_limit_is_limit_exceeded() {
    let doc = document();
    let length = doc.len() as i64;

    // 上限を超えた時点で打ち切るので、その後ろの壊れは調べない
    for data in broken_after_the_output(&doc) {
        for size in [0, 10, length - 1] {
            assert_code(read_bytes(&data, &limit(size)), ErrorCode::LimitExceeded);
        }

        for size in [-1, length, length + 1] {
            assert_code(read_bytes(&data, &limit(size)), ErrorCode::MalformedData);
        }
    }
}

/// 終わりの符号（256）が無い符号表を持つdeflate
///
/// 動的ハフマンのブロックで、`A`と`B`だけが1ビットの符号を持つので、本体のビットはすべてリテラルになる
fn without_end_of_block(body_length: usize) -> Vec<u8> {
    let mut data = hex("05e081080000000020b0bdbf54");
    data.extend(std::iter::repeat(0xAA).take(body_length));
    data
}

#[test]
fn missing_end_of_block_code_is_malformed_with_or_without_a_limit() {
    // 本体が無いものと、上限より多く出力できる長さのもの
    for body_length in [0, 1, 2000] {
        let body = without_end_of_block(body_length);
        let zlibbed = concat(&[&[0x78, 0x9C], &body]);
        let gzipped = concat(&[&hex("1f8b08000000000000ff"), &body, &[0; 8]]);

        // 符号表を読んだ時点で壊れていると分かるので、上限を超える前にMALFORMED_DATAになる
        for data in [zlibbed, gzipped] {
            // 上限なしと、小さい上限から大きい上限まで
            for size in [-1, 0, 1, 1000, 1 << 20] {
                assert_code(read_bytes(&data, &limit(size)), ErrorCode::MalformedData);
            }
        }
    }
}

#[test]
fn missing_end_of_block_code_after_other_blocks_is_found() {
    // 固定ハフマンのブロックで3文字と7文字を出力し、終わりの符号が無いブロックを続ける
    // ブロックの切れ目はバイトの途中になる
    let fixed = hex("789caaa8a800a8b2b2b2b2b2b21250001e88000000000002dbfb4ba5aaaaaaaaaaaaaa0a");

    // 壊れたブロックに届く前に上限を超える
    // 9は、壊れたブロックの直前までの出力（10文字）を1文字だけ下回る
    for size in [0, 2, 3, 5, 8, 9] {
        assert_code(read_bytes(&fixed, &limit(size)), ErrorCode::LimitExceeded);
    }

    // 10文字を超える出力は壊れたブロックにしか無い
    for size in [-1, 10, 11, 100] {
        assert_code(read_bytes(&fixed, &limit(size)), ErrorCode::MalformedData);
    }

    // 符号表を持つ正しいブロックのあとに続けても同じ
    let mut state = 1u32;
    let text: Vec<u8> = (0..4000)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            b'a' + (state >> 28) as u8
        })
        .collect();
    let mut encoder = DeflateEncoder::new(Vec::new(), FlateLevel::default());
    encoder.write_all(&text).unwrap();
    // flushはブロックを閉じてバイトの切れ目にそろえる
    encoder.flush().unwrap();
    let written = encoder.get_ref().clone();
    assert_eq!(2, (written[0] >> 1) & 3, "先頭が符号表を持つブロックでない");
    let dynamic = concat(&[&[0x78, 0x9C], &written, &without_end_of_block(2000)]);

    assert_code(read_bytes(&dynamic, &limit(100)), ErrorCode::LimitExceeded);
    assert_code(read_bytes(&dynamic, &limit(3998)), ErrorCode::LimitExceeded);
    assert_code(read_bytes(&dynamic, &limit(3999)), ErrorCode::LimitExceeded);

    // 上限が無い場合と、壊れたブロックまで出力できる上限の場合
    for size in [-1, 4000, 4100] {
        assert_code(read_bytes(&dynamic, &limit(size)), ErrorCode::MalformedData);
    }
}

#[test]
fn missing_end_of_block_code_right_after_the_limit_is_limit_exceeded() {
    // 3バイトの無圧縮ブロックのあとに、終わりの符号が無い動的ブロックが続く
    let body = hex("000300fcff61626305972b09000014c4dcebf1aa5caa0bf06a3dfe81c6e0cf9f1605");
    let zlibbed = concat(&[&[0x78, 0x9C], &body]);
    let gzipped = concat(&[&hex("1f8b08000000000000ff"), &body, &[0; 8]]);

    for data in [zlibbed, gzipped] {
        // 壊れたブロックの手前の3バイトが上限を超える
        for size in [0, 1, 2] {
            assert_code(read_bytes(&data, &limit(size)), ErrorCode::LimitExceeded);
        }

        assert_code(read_bytes(&data, &limit(3)), ErrorCode::MalformedData);
    }

    // 壊れた箇所の手前の出力（10バイト）が、上限を1バイトだけ超える
    let other = hex("789c04e001040000008020000000000000000000000000680000000000000000000000000000000000000030003e");
    assert_code(read_bytes(&other, &limit(9)), ErrorCode::LimitExceeded);
}

#[test]
fn largest_max_decompressed_size_is_accepted() {
    let doc = document();
    let split = concat(&[&gz(&doc[..7]), &gz(&doc[7..])]);

    for data in [gz(&doc), zl(&doc), split] {
        let named = read_bytes(&data, &limit(i64::MAX)).unwrap();
        assert_eq!(named.tag.get_string("name").unwrap(), "Bananrama");
    }
}

#[test]
fn gzip_with_many_members_is_read() {
    // 空のメンバーが多数続いても、前の文書はそのまま読める
    let mut data = gz(&document());
    data.extend(gz(b"").repeat(20000));
    let start = std::time::Instant::now();

    assert_eq!(name_of(&data), "Bananrama");

    // 展開にかかる時間が、メンバーの数の2乗に比例して増えないことを確かめる
    assert!(start.elapsed().as_secs() < 30);
}

#[test]
fn max_decompressed_size_is_not_applied_to_uncompressed_input() {
    let doc = document();

    for size in [0, 10] {
        read_bytes(&doc, &limit(size)).unwrap();
        read_bytes(&doc, &NbtReadOptions { compression: Compression::None, ..limit(size) })
            .unwrap();
        let twice = concat(&[&doc, &doc]);
        assert_eq!(read_bytes_all(&twice, &limit(size)).unwrap().len(), 2);
    }
}

#[test]
fn repeated_zlib_writes_give_the_same_bytes() {
    let named = read_bytes(&document(), &NbtReadOptions::default()).unwrap();
    let options =
        NbtWriteOptions { compression: Compression::Zlib, ..NbtWriteOptions::default() };
    let first = write_bytes(&named, &options).unwrap();

    for _ in 0..200 {
        assert_eq!(write_bytes(&named, &options).unwrap(), first);
    }
}

#[test]
fn chunk_with_missing_trailer_is_malformed() {
    with_region("trailer", |region| {
        let cases = [
            (ChunkCompression::Gzip, gz(&document()), 8),
            (ChunkCompression::Zlib, zl(&document()), 4),
        ];

        for (compression, data, trailer) in cases {
            for cut in [1, trailer, data.len() / 2] {
                let raw = RawChunk::new(compression, data[..data.len() - cut].to_vec());
                region.write_chunk_raw(0, 0, &raw).unwrap();
                assert_code(region.read_chunk(0, 0), ErrorCode::MalformedData);
            }
        }
    });
}

#[test]
fn chunk_decompression_follows_the_same_rules_as_nbt() {
    with_region("rules", |region| {
        let doc = document();
        let readable = [
            RawChunk::new(ChunkCompression::Gzip, concat(&[&gz(&doc[..7]), &gz(&doc[7..])])),
            RawChunk::new(ChunkCompression::Gzip, concat(&[&gz(&doc), b"junk"])),
            RawChunk::new(ChunkCompression::Zlib, concat(&[&zl(&doc), b"junk"])),
        ];
        let broken = [
            RawChunk::new(ChunkCompression::Gzip, concat(&[&gz(&doc), &gz(&doc)[..10]])),
            RawChunk::new(ChunkCompression::Zlib, dictionary_compressed(&doc)),
        ];

        for raw in readable {
            region.write_chunk_raw(0, 0, &raw).unwrap();
            let chunk = region.read_chunk(0, 0).unwrap().unwrap();
            assert_eq!(chunk.get_string("name").unwrap(), "Bananrama");
        }

        for raw in broken {
            region.write_chunk_raw(0, 0, &raw).unwrap();
            assert_code(region.read_chunk(0, 0), ErrorCode::MalformedData);
        }
    });
}

// ---------------------------------------------------------------------------
// 深さの上限
// ---------------------------------------------------------------------------

/// ルートを含めてdepth段のCompoundを作る
fn nested(depth: usize) -> NbtCompound {
    let mut root = NbtCompound::new();

    for _ in 1..depth {
        let mut outer = NbtCompound::new();
        outer.set("a", NbtTag::Compound(root));
        root = outer;
    }

    root
}

/// ルートのCompoundの下に、リストを入れ子にして合わせてdepth段にする
fn nested_lists(depth: usize) -> NbtCompound {
    let mut inner = NbtList::new();

    for _ in 2..depth {
        let mut outer = NbtList::new();
        outer.push(NbtTag::List(inner)).unwrap();
        inner = outer;
    }

    let mut root = NbtCompound::new();
    root.set("a", NbtTag::List(inner));
    root
}

fn write_uncompressed(root: NbtCompound) -> Result<Vec<u8>> {
    write_bytes(&NamedTag::new("", root), &NbtWriteOptions::uncompressed())
}

#[test]
fn writing_deeper_than_max_depth_is_limit_exceeded() {
    with_large_stack(|| {
        write_uncompressed(nested(512)).unwrap();
        write_uncompressed(nested_lists(512)).unwrap();

        for root in [nested(513), nested_lists(513)] {
            let named = NamedTag::new("", root);
            assert_code(
                write_bytes(&named, &NbtWriteOptions::uncompressed()),
                ErrorCode::LimitExceeded,
            );
            assert_code(
                write_bytes(&named, &NbtWriteOptions::default()),
                ErrorCode::LimitExceeded,
            );
        }

        // 値も1段に数える
        let mut leaf = NbtCompound::new();
        leaf.set("v", NbtTag::Int(1));

        for _ in 1..512 {
            let mut outer = NbtCompound::new();
            outer.set("a", NbtTag::Compound(leaf));
            leaf = outer;
        }

        assert_code(write_uncompressed(leaf), ErrorCode::LimitExceeded);
    });
}

#[test]
fn max_depth_for_writing_can_be_raised() {
    with_large_stack(|| {
        let relaxed = NbtWriteOptions { max_depth: 600, ..NbtWriteOptions::uncompressed() };
        let data = write_bytes(&NamedTag::new("", nested(600)), &relaxed).unwrap();

        let read = NbtReadOptions { max_depth: 600, ..uncompressed_read() };
        read_bytes(&data, &read).unwrap();
        assert_code(read_bytes(&data, &uncompressed_read()), ErrorCode::LimitExceeded);
    });
}

#[test]
fn concurrent_deep_reads_succeed() {
    with_large_stack(|| {
        let deep = write_uncompressed(nested(511)).unwrap();
        let shallow = document();
        let threads: Vec<_> = [deep, shallow.clone(), shallow]
            .into_iter()
            .map(|data| {
                std::thread::Builder::new()
                    .stack_size(32 * 1024 * 1024)
                    .spawn(move || {
                        for _ in 0..100 {
                            read_bytes(&data, &NbtReadOptions::default()).unwrap();
                        }
                    })
                    .unwrap()
            })
            .collect();

        for thread in threads {
            thread.join().unwrap();
        }
    });
}

/// 値の深さが既定の上限の512ちょうどになるルート
/// `is_list`が真の段はList、ほかの段はCompoundにする
fn deepest(is_list: fn(usize) -> bool) -> NbtCompound {
    let mut value = NbtTag::Int(1);

    // 値が512段目、ルートが1段目なので、内側から順に残りの段を重ねる
    for depth in (2..512).rev() {
        // この段をListにするかCompoundにする
        if is_list(depth) {
            let mut list = NbtList::new();
            list.push(value).unwrap();
            value = NbtTag::List(list);
        } else {
            let mut compound = NbtCompound::new();
            compound.set("a", value);
            value = NbtTag::Compound(compound);
        }
    }

    let mut root = NbtCompound::new();
    root.set("a", value);
    root
}

#[test]
fn 既定の深さの上限までの入れ子を2mibのスタックで扱える() {
    // テストのスレッドの大きさは環境変数で変わるので、大きさを指定して確かめる
    let worker = std::thread::Builder::new().stack_size(2 * 1024 * 1024).spawn(|| {
        let shapes: [fn(usize) -> bool; 3] = [|_| false, |_| true, |depth| depth % 2 == 0];

        // Compoundだけ、Listだけ、交互の3通り
        for is_list in shapes {
            let named = NamedTag::new("", deepest(is_list));
            let bytes = write_bytes(&named, &NbtWriteOptions::uncompressed()).unwrap();
            let read = read_bytes(&bytes, &uncompressed_read()).unwrap();
            let copy = read.clone();
            // assert_eq!は失敗の表示で深い再帰をするので使わない
            assert!(copy == named);

            let tag = NbtTag::Compound(copy.tag);
            let text = snbt::write(&tag).unwrap();
            snbt::write_pretty(&tag).unwrap();
            assert!(snbt::parse(&text).unwrap() == tag);
        }
    });
    worker.unwrap().join().unwrap();
}

// ---------------------------------------------------------------------------
// タグの扱い
// ---------------------------------------------------------------------------

#[test]
fn array_boundary_values_are_written_and_read_back() {
    let mut root = NbtCompound::new();
    root.set("b", NbtTag::ByteArray(vec![i8::MIN, 0, i8::MAX]));
    root.set("i", NbtTag::IntArray(vec![i32::MIN, 0, i32::MAX]));
    root.set("l", NbtTag::LongArray(vec![i64::MIN, 0, i64::MAX]));

    let data = write_uncompressed(root.clone()).unwrap();

    assert_eq!(read_bytes(&data, &NbtReadOptions::default()).unwrap().tag, root);
    let tag = NbtTag::Compound(root);
    assert_eq!(snbt::parse(&snbt::write(&tag).unwrap()).unwrap(), tag);
}

#[test]
fn typed_getters_find_keys_written_as_surrogate_pairs() {
    // Rustの文字列はUTF-8なので、サロゲートペアは補助文字1文字として書く
    let key = "\u{1F600}";
    let mut root = NbtCompound::new();
    root.set_string(key, "x");

    assert_eq!(root.get_string(key).unwrap(), "x");

    root.set_int(key, 3);
    assert_eq!(root.get_int(key).unwrap(), 3);
}

/// リストの要素をIntの値として並べる
fn int_values(list: &NbtList) -> Vec<i32> {
    list.iter()
        .map(|item| match item {
            NbtTag::Int(value) => *value,
            other => panic!("Intではない: {other:?}"),
        })
        .collect()
}

#[test]
fn list_positions_out_of_range_are_rejected() {
    let mut empty = NbtList::new();

    for index in [1, 100] {
        assert_code(empty.insert(index, NbtTag::Int(1)), ErrorCode::InvalidArgument);
    }

    assert_code(empty.set(0, NbtTag::Int(1)), ErrorCode::InvalidArgument);

    // 失敗した操作で要素型が確定していない
    assert_eq!(empty.element_type(), TagType::End);

    let mut values = NbtList::new();
    values.push(NbtTag::Int(1)).unwrap();
    values.push(NbtTag::Int(2)).unwrap();

    for index in [3, 100] {
        assert_code(values.insert(index, NbtTag::Int(9)), ErrorCode::InvalidArgument);
    }

    assert_code(values.set(2, NbtTag::Int(9)), ErrorCode::InvalidArgument);

    values.insert(2, NbtTag::Int(3)).unwrap();
    values.insert(0, NbtTag::Int(0)).unwrap();
    assert_eq!(int_values(&values), vec![0, 1, 2, 3]);
}

#[test]
fn list_element_can_be_replaced() {
    let mut values = NbtList::new();
    values.push(NbtTag::Int(1)).unwrap();
    values.push(NbtTag::Int(2)).unwrap();

    values.set(1, NbtTag::Int(5)).unwrap();

    assert_eq!(int_values(&values), vec![1, 5]);
    assert_code(values.set(0, NbtTag::Byte(1)), ErrorCode::UnexpectedTagType);
    assert_eq!(values.get(0), Some(&NbtTag::Int(1)));
}
