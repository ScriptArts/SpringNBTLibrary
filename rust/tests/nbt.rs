//! NBTレイヤの統合テスト
//!
//! 他言語版と同じ検証項目を持つ
//! 共通テストベクタによる言語間比較は`spec/run-conformance.sh`が担当し、
//! ここではAPIの振る舞いを直接確かめる

use spring_nbt_library::error::ErrorCode;
use spring_nbt_library::nbt::snbt;
use spring_nbt_library::nbt::tag::{NbtCompound, NbtList, NbtString, NbtTag, TagType};
use spring_nbt_library::nbt::{
    detect_compression, mutf8, read_bytes, read_bytes_all, read_bytes_at, write_bytes,
    Compression, NamedTag, NbtFormat,
    NbtReadOptions, NbtWriteOptions,
};

fn uncompressed_read() -> NbtReadOptions {
    NbtReadOptions { compression: Compression::None, ..NbtReadOptions::default() }
}

fn uncompressed_write() -> NbtWriteOptions {
    NbtWriteOptions::uncompressed()
}

/// 仕様書どおりに組んだ最小のNBT
fn hello_world_bytes() -> Vec<u8> {
    let mut bytes: Vec<u8> = Vec::new();

    // ルート: TAG_Compound、名前 "hello world"
    bytes.push(0x0A);
    bytes.extend_from_slice(&[0x00, 0x0B]);
    bytes.extend_from_slice(b"hello world");

    // 子: TAG_String、名前 "name"、値 "Bananrama"
    bytes.push(0x08);
    bytes.extend_from_slice(&[0x00, 0x04]);
    bytes.extend_from_slice(b"name");
    bytes.extend_from_slice(&[0x00, 0x09]);
    bytes.extend_from_slice(b"Bananrama");

    // ルートの終端
    bytes.push(0x00);

    bytes
}

/// TAG_Endを除く12種のタグ型をすべて含むCompoundを作る
/// TAG_EndはCompoundの終端として書き出されるので、往復させれば13種すべてを読み書きする
fn build_all_tags() -> NbtCompound {
    let mut root = NbtCompound::new();
    root.set("byte", NbtTag::Byte(-128));
    root.set("short", NbtTag::Short(32767));
    root.set("int", NbtTag::Int(-2147483648));
    root.set("long", NbtTag::Long(9223372036854775807));
    root.set("float", NbtTag::Float(0.498_231_47));
    root.set("double", NbtTag::Double(0.493_128_713_218_231_5));
    root.set("byte_array", NbtTag::ByteArray(vec![-128, 0, 127]));
    root.set("string", NbtTag::String(NbtString::new("あいう")));
    root.set("int_array", NbtTag::IntArray(vec![i32::MIN, 0, i32::MAX]));
    root.set("long_array", NbtTag::LongArray(vec![i64::MIN, 0, i64::MAX]));

    let mut list = NbtList::with_element_type(TagType::Long);
    list.push(NbtTag::Long(11)).unwrap();
    list.push(NbtTag::Long(12)).unwrap();
    root.set("list", NbtTag::List(list));

    let mut nested = NbtCompound::new();
    nested.set("name", NbtTag::String(NbtString::new("Hampus")));
    nested.set("value", NbtTag::Float(0.75));
    root.set("compound", NbtTag::Compound(nested));

    root
}

/// 指定した深さまでCompoundを入れ子にしたバイト列を作る
fn build_nested_compound(depth: usize) -> Vec<u8> {
    let mut bytes: Vec<u8> = vec![0x0A, 0x00, 0x00];

    // ルート + (depth - 1)段の入れ子
    for _ in 0..depth - 1 {
        bytes.extend_from_slice(&[0x0A, 0x00, 0x01, b'c']);
    }

    // 内側から順に終端する
    for _ in 0..depth {
        bytes.push(0x00);
    }

    bytes
}

// ---------------------------------------------------------------------------
// MUTF-8
// ---------------------------------------------------------------------------

#[test]
fn mutf8_roundtrips_and_rejects_invalid_input() {
    // ASCII
    assert_eq!(mutf8::encode("Bananrama"), b"Bananrama");

    // U+0000はC0 80の2バイトになる
    assert_eq!(mutf8::encode("a\u{0000}b"), vec![0x61, 0xC0, 0x80, 0x62]);

    // 補助文字はCESU-8になる
    assert_eq!(
        mutf8::encode("\u{1F600}"),
        vec![0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]
    );

    // 素の0x00、冗長符号化、4バイト形式、途中で切れた入力のすべてを拒否する
    let invalid: Vec<Vec<u8>> = vec![
        vec![0x00],
        vec![0xC1, 0x81],
        vec![0xF0, 0x9F, 0x98, 0x80],
        vec![0xE3, 0x81],
    ];

    for data in invalid {
        let error = mutf8::decode_to_utf16(&data).unwrap_err();
        assert_eq!(error.code(), ErrorCode::MalformedData, "{data:?}");
    }
}

#[test]
fn lone_surrogate_is_kept_in_a_separate_representation() {
    // RustのStringはUTF-8に限られるため、専用の表現へ退避する
    let value = NbtString::from_utf16(vec![0xD83D]);
    assert!(matches!(value, NbtString::Surrogates(_)));
    assert_eq!(value.as_str(), None);
    assert_eq!(value.to_mutf8(), vec![0xED, 0xA0, 0xBD]);

    // 通常の文字列はTextになる
    let text = NbtString::from_utf16("あ".encode_utf16().collect());
    assert_eq!(text.as_str(), Some("あ"));
}

// ---------------------------------------------------------------------------
// バイナリ読み書き
// ---------------------------------------------------------------------------

#[test]
fn reads_hand_built_hello_world() {
    let named = read_bytes(&hello_world_bytes(), &uncompressed_read()).unwrap();

    assert_eq!(named.name, "hello world");
    assert_eq!(named.tag.len(), 1);
    assert_eq!(named.tag.get_string("name").unwrap(), "Bananrama");
}

#[test]
fn nan_bit_patterns_are_written_back_unchanged() {
    // ペイロード付き・負・シグナリングのNaNを、Float / Doubleの両方で持つCompound
    let original: Vec<u8> = vec![
        0x0a, 0x00, 0x00, 0x05, 0x00, 0x01, 0x61, 0x7f, 0xc0, 0x00, 0x01, 0x05, 0x00, 0x01, 0x62, 0xff, 0xc0, 0x00, 0x00, 0x05, 0x00, 0x01, 0x63, 0x7f, 0x80, 0x00, 0x01, 0x06, 0x00, 0x01, 0x64, 0x7f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x06, 0x00, 0x01, 0x65, 0xff, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00, 0x01, 0x66, 0x7f, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
    ];
    let named = read_bytes(&original, &uncompressed_read()).unwrap();

    assert_eq!(write_bytes(&named, &uncompressed_write()).unwrap(), original);
}

#[test]
fn writes_back_the_same_bytes() {
    let original = hello_world_bytes();
    let named = read_bytes(&original, &uncompressed_read()).unwrap();

    assert_eq!(write_bytes(&named, &uncompressed_write()).unwrap(), original);
}

#[test]
fn all_tag_types_roundtrip() {
    let root = build_all_tags();
    let named = NamedTag::new("", root.clone());

    let encoded = write_bytes(&named, &uncompressed_write()).unwrap();
    let decoded = read_bytes(&encoded, &uncompressed_read()).unwrap();

    assert_eq!(decoded.tag, root);
    assert_eq!(write_bytes(&decoded, &uncompressed_write()).unwrap(), encoded);
}

#[test]
fn float_specials_keep_their_bit_pattern() {
    let mut root = NbtCompound::new();
    root.set("negative_zero", NbtTag::Double(-0.0));
    root.set("nan", NbtTag::Float(f32::NAN));
    root.set("infinity", NbtTag::Double(f64::INFINITY));

    let encoded = write_bytes(&NamedTag::new("", root), &uncompressed_write()).unwrap();
    let decoded = read_bytes(&encoded, &uncompressed_read()).unwrap().tag;

    // -0.0と+0.0は == では区別できないので、ビットパターンで比較する
    assert_eq!(
        decoded.get_double("negative_zero").unwrap().to_bits(),
        (-0.0f64).to_bits()
    );
    assert!(decoded.get_float("nan").unwrap().is_nan());
    assert_eq!(decoded.get_double("infinity").unwrap(), f64::INFINITY);
}

#[test]
fn compound_keeps_insertion_order() {
    let mut root = NbtCompound::new();
    root.set("zebra", NbtTag::Int(1));
    root.set("apple", NbtTag::Int(2));
    root.set("mango", NbtTag::Int(3));

    // 既存キーへの再設定は位置を変えない
    root.set("zebra", NbtTag::Int(9));

    let keys: Vec<&str> = root.keys().collect();
    assert_eq!(keys, vec!["zebra", "apple", "mango"]);

    let encoded = write_bytes(&NamedTag::new("", root), &uncompressed_write()).unwrap();
    let decoded = read_bytes(&encoded, &uncompressed_read()).unwrap().tag;

    let keys: Vec<&str> = decoded.keys().collect();
    assert_eq!(keys, vec!["zebra", "apple", "mango"]);
}

#[test]
fn removing_a_key_keeps_the_remaining_order() {
    let mut root = NbtCompound::new();
    root.set("a", NbtTag::Int(1));
    root.set("b", NbtTag::Int(2));
    root.set("c", NbtTag::Int(3));

    assert!(root.remove("b"));
    assert!(!root.remove("b"));

    let keys: Vec<&str> = root.keys().collect();
    assert_eq!(keys, vec!["a", "c"]);
    assert_eq!(root.get_int("c").unwrap(), 3);
}

#[test]
fn empty_list_keeps_element_type_end() {
    let mut root = NbtCompound::new();
    root.set("empty", NbtTag::List(NbtList::new()));

    let encoded = write_bytes(&NamedTag::new("", root), &uncompressed_write()).unwrap();
    let decoded = read_bytes(&encoded, &uncompressed_read()).unwrap().tag;

    assert_eq!(decoded.get_list("empty").unwrap().element_type(), TagType::End);
}

#[test]
fn list_rejects_mixed_types() {
    let mut list = NbtList::new();
    list.push(NbtTag::Int(1)).unwrap();

    let error = list.push(NbtTag::String(NbtString::new("x"))).unwrap_err();
    assert_eq!(error.code(), ErrorCode::UnexpectedTagType);
}

#[test]
fn list_rejects_out_of_range_position_without_fixing_element_type() {
    let mut list = NbtList::new();

    let error = list.insert(1, NbtTag::Int(1)).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(list.get(0).is_none());

    // 失敗した操作で要素型が確定していない
    assert_eq!(list.element_type(), TagType::End);
}

#[test]
fn list_keeps_element_type_after_clear() {
    let mut list = NbtList::new();
    list.push(NbtTag::Int(1)).unwrap();
    list.clear();

    // 全要素を削除しても確定済みの要素型は維持する
    assert_eq!(list.element_type(), TagType::Int);
    assert!(list.is_empty());
}

#[test]
fn typed_getter_distinguishes_missing_key_from_wrong_type() {
    let mut root = NbtCompound::new();
    root.set("value", NbtTag::String(NbtString::new("text")));

    // キーが無い場合はNone
    assert_eq!(root.opt_int("missing").unwrap(), None);

    // 型が違う場合はキーの有無に関わらずエラー
    assert_eq!(
        root.opt_int("value").unwrap_err().code(),
        ErrorCode::UnexpectedTagType
    );
    assert_eq!(
        root.get_int("missing").unwrap_err().code(),
        ErrorCode::InvalidArgument
    );
}

#[test]
fn broken_compressed_data_is_malformed_data() {
    let named = read_bytes(&hello_world_bytes(), &uncompressed_read()).unwrap();
    let options =
        NbtWriteOptions { compression: Compression::Gzip, ..NbtWriteOptions::default() };
    let gzip = write_bytes(&named, &options).unwrap();
    let truncated = gzip[..gzip.len() / 2].to_vec();
    let broken_gzip: Vec<u8> = vec![
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff,
    ];
    let broken_zlib: Vec<u8> = vec![0x78, 0x9c, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];

    // 途中で切れたGZip、中身の壊れたGZip、中身の壊れたZlibは、どれも仕様に反するデータとして扱う
    for data in [truncated, broken_gzip, broken_zlib] {
        let error = read_bytes(&data, &NbtReadOptions::default()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::MalformedData);
    }
}

#[test]
fn compression_is_detected_automatically() {
    let named = read_bytes(&hello_world_bytes(), &uncompressed_read()).unwrap();

    // 3種の方式それぞれで、書き出した結果を方式指定なしで読み戻せること
    for method in [Compression::Gzip, Compression::Zlib, Compression::None] {
        let options = NbtWriteOptions { compression: method, ..NbtWriteOptions::default() };
        let encoded = write_bytes(&named, &options).unwrap();

        assert_eq!(detect_compression(&encoded).unwrap(), method);

        let decoded = read_bytes(&encoded, &NbtReadOptions::default()).unwrap();
        assert_eq!(decoded.tag.get_string("name").unwrap(), "Bananrama");
    }
}

#[test]
fn network_format_has_no_root_name() {
    let mut root = NbtCompound::new();
    root.set("x", NbtTag::Int(1));

    let write_options = NbtWriteOptions {
        format: NbtFormat::Network,
        ..NbtWriteOptions::uncompressed()
    };
    let encoded = write_bytes(&NamedTag::new("ignored", root), &write_options).unwrap();

    // タグID + ペイロードのみで、名前長の2バイトが無い
    assert_eq!(encoded[0], 0x0A);
    assert_eq!(encoded[1], 0x03);

    let read_options = NbtReadOptions {
        format: NbtFormat::Network,
        compression: Compression::None,
        ..NbtReadOptions::default()
    };
    let decoded = read_bytes(&encoded, &read_options).unwrap();

    assert_eq!(decoded.name, "");
    assert_eq!(decoded.tag.get_int("x").unwrap(), 1);
}

#[test]
fn malformed_inputs_are_rejected() {
    let full = hello_world_bytes();

    // 途中で切れた入力
    let truncated = &full[..full.len() - 3];
    assert_eq!(
        read_bytes(truncated, &uncompressed_read()).unwrap_err().code(),
        ErrorCode::MalformedData
    );

    // ルートの後に余分なバイトがある
    let mut trailing = full.clone();
    trailing.push(0xFF);
    assert_eq!(
        read_bytes(&trailing, &uncompressed_read()).unwrap_err().code(),
        ErrorCode::MalformedData
    );

    // 長さ0x7FFFFFFFを宣言するだけの入力（確保前に弾く）
    let huge = vec![0x0A, 0x00, 0x00, 0x07, 0x00, 0x01, b'a', 0x7F, 0xFF, 0xFF, 0xFF];
    assert_eq!(
        read_bytes(&huge, &uncompressed_read()).unwrap_err().code(),
        ErrorCode::MalformedData
    );

    // 未知のタグID
    let unknown = vec![0x0A, 0x00, 0x00, 0x0D];
    assert_eq!(
        read_bytes(&unknown, &uncompressed_read()).unwrap_err().code(),
        ErrorCode::MalformedData
    );

    // キーが孤立サロゲート（値と違いキーでは許さない）
    let lone_key = vec![
        0x0A, 0x00, 0x00, 0x03, 0x00, 0x03, 0xED, 0xA0, 0xBD, 0x00, 0x00, 0x00, 0x01, 0x00,
    ];
    assert_eq!(
        read_bytes(&lone_key, &uncompressed_read()).unwrap_err().code(),
        ErrorCode::MalformedData
    );
}

#[test]
fn excessive_nesting_is_rejected() {
    // 読み込みは再帰で行うため、深いネストはスタックを使う
    // debugビルドはフレームが大きく、テストスレッド既定の2 MiBでは512段に届かない
    // 実運用のreleaseビルドでは2 MiBでも2000段を超えて扱えるが、
    // ここでは測定対象を「深さ上限の判定」に絞るため、十分なスタックを与える
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let encoded = build_nested_compound(600);

            assert_eq!(
                read_bytes(&encoded, &uncompressed_read()).unwrap_err().code(),
                ErrorCode::LimitExceeded
            );

            // 上限を上げれば読める
            let relaxed = NbtReadOptions {
                compression: Compression::None,
                max_depth: 1000,
                ..NbtReadOptions::default()
            };
            read_bytes(&encoded, &relaxed).unwrap();
        })
        .unwrap();

    handle.join().unwrap();
}

#[test]
fn write_rejects_auto_compression() {
    let named = NamedTag::new("", NbtCompound::new());
    let options =
        NbtWriteOptions { compression: Compression::Auto, ..NbtWriteOptions::default() };

    assert_eq!(
        write_bytes(&named, &options).unwrap_err().code(),
        ErrorCode::InvalidArgument
    );
}

// ---------------------------------------------------------------------------
// SNBT
// ---------------------------------------------------------------------------

#[test]
fn suffix_decides_type() {
    let cases: Vec<(&str, TagType)> = vec![
        ("1b", TagType::Byte),
        ("1s", TagType::Short),
        ("1", TagType::Int),
        ("1L", TagType::Long),
        ("1.0f", TagType::Float),
        ("1.0", TagType::Double),
        ("1.0d", TagType::Double),
        ("true", TagType::Byte),
        ("false", TagType::Byte),
        ("hello", TagType::String),
        ("\"hello\"", TagType::String),
    ];

    for (source, expected) in cases {
        assert_eq!(snbt::parse(source).unwrap().tag_type(), expected, "{source}");
    }
}

#[test]
fn hex_suffix_rule_is_fixed() {
    // 16進ではb/d/fを数字として読む
    // 幅接尾辞はs/lのみ
    assert_eq!(snbt::parse("0xFF").unwrap(), NbtTag::Int(255));
    assert_eq!(snbt::parse("0xFFb").unwrap(), NbtTag::Int(4091));
    assert_eq!(snbt::parse("0xFFl").unwrap(), NbtTag::Long(255));
    assert_eq!(snbt::parse("0xFFs").unwrap(), NbtTag::Short(255));
}

#[test]
fn zero_byte_literal_is_not_binary() {
    // 0bは「10進の0にByte接尾辞」
    // 真偽値のfalseとして広く使われる形
    assert_eq!(snbt::parse("0b").unwrap(), NbtTag::Byte(0));
    assert_eq!(snbt::parse("0b1").unwrap(), NbtTag::Int(1));
    assert_eq!(snbt::parse("0b1001b").unwrap(), NbtTag::Byte(9));
}

#[test]
fn extended_integer_literals() {
    assert_eq!(snbt::parse("0x10").unwrap(), NbtTag::Int(16));
    assert_eq!(snbt::parse("0b1001").unwrap(), NbtTag::Int(9));
    assert_eq!(snbt::parse("123_456").unwrap(), NbtTag::Int(123456));
    assert_eq!(snbt::parse("+7").unwrap(), NbtTag::Int(7));
    assert_eq!(snbt::parse("-7").unwrap(), NbtTag::Int(-7));
}

#[test]
fn unsigned_suffix_wraps_to_signed() {
    assert_eq!(snbt::parse("255ub").unwrap(), NbtTag::Byte(-1));
    assert_eq!(snbt::parse("65535us").unwrap(), NbtTag::Short(-1));
    assert_eq!(
        snbt::parse("256ub").unwrap_err().code(),
        ErrorCode::MalformedData
    );
}

#[test]
fn suffixless_integer_is_not_promoted_to_long() {
    assert_eq!(
        snbt::parse("2147483648").unwrap_err().code(),
        ErrorCode::MalformedData
    );
    assert_eq!(snbt::parse("2147483648L").unwrap(), NbtTag::Long(2147483648));
}

#[test]
fn typed_arrays() {
    assert_eq!(snbt::parse("[B; 1b, 2b]").unwrap(), NbtTag::ByteArray(vec![1, 2]));
    assert_eq!(snbt::parse("[I; 1, 2]").unwrap(), NbtTag::IntArray(vec![1, 2]));
    assert_eq!(snbt::parse("[L; 1L, 2L]").unwrap(), NbtTag::LongArray(vec![1, 2]));

    // 接尾辞なしでも範囲内なら受理する（Minecraft自身がそう書き出すため）
    assert_eq!(snbt::parse("[B; 1, 2]").unwrap(), NbtTag::ByteArray(vec![1, 2]));
    assert_eq!(
        snbt::parse("[B; 200]").unwrap_err().code(),
        ErrorCode::MalformedData
    );
}

#[test]
fn trailing_commas_and_heterogeneous_lists() {
    assert_eq!(snbt::parse_compound("{a:1,b:2,}").unwrap().len(), 2);

    match snbt::parse("[1,2,]").unwrap() {
        NbtTag::List(list) => assert_eq!(list.len(), 2),
        other => panic!("リストではない: {other:?}"),
    }

    // 異種リストはバイナリNBTへ写せないため受理しない
    assert_eq!(
        snbt::parse("[1, \"a\"]").unwrap_err().code(),
        ErrorCode::MalformedData
    );
}

#[test]
fn escape_sequences() {
    assert_eq!(
        snbt::parse("\"\\n\"").unwrap(),
        NbtTag::String(NbtString::new("\n"))
    );
    assert_eq!(
        snbt::parse("\"\\x42\"").unwrap(),
        NbtTag::String(NbtString::new("B"))
    );
    assert_eq!(
        snbt::parse("\"\\u0048\"").unwrap(),
        NbtTag::String(NbtString::new("H"))
    );
    assert_eq!(
        snbt::parse("\"\\s\"").unwrap(),
        NbtTag::String(NbtString::new(" "))
    );
    assert_eq!(
        snbt::parse("\"\\U0001F600\"").unwrap(),
        NbtTag::String(NbtString::new("\u{1F600}"))
    );
    assert_eq!(
        snbt::parse("\"\\N{SNOWMAN}\"").unwrap_err().code(),
        ErrorCode::UnsupportedFeature
    );
}

#[test]
fn surrogate_escapes_follow_the_same_rules_everywhere() {
    let lone = NbtTag::String(NbtString::from_utf16(vec![0xD800]));

    // \Uでサロゲートの範囲を書くと、\uと同じく孤立サロゲートになる
    assert_eq!(snbt::parse("\"\\U0000D800\"").unwrap(), lone);
    assert_eq!(snbt::parse("\"\\uD800\"").unwrap(), lone);

    // 対になったサロゲートは補助文字1文字と同じ
    assert_eq!(
        snbt::parse("\"\\uD83D\\uDE00\"").unwrap(),
        NbtTag::String(NbtString::new("\u{1F600}"))
    );

    // コードポイントの範囲外と、キーの孤立サロゲートは仕様に反する
    // Rustのキーは`String`なので、APIから孤立サロゲートのキーを設定することはそもそもできない
    for source in ["\"\\U00110000\"", "{\"\\uD800\":1}", "{\"\\U0000D800\":1}"] {
        assert_eq!(snbt::parse(source).unwrap_err().code(), ErrorCode::MalformedData, "{source}");
    }
}

#[test]
fn functions() {
    assert_eq!(snbt::parse("bool(5)").unwrap(), NbtTag::Byte(1));
    assert_eq!(snbt::parse("bool(0)").unwrap(), NbtTag::Byte(0));
    assert_eq!(
        snbt::parse("uuid(\"00112233-4455-6677-8899-aabbccddeeff\")").unwrap(),
        NbtTag::IntArray(vec![
            0x00112233,
            0x44556677,
            0x8899AABBu32 as i32,
            0xCCDDEEFFu32 as i32,
        ])
    );
}

#[test]
fn snbt_to_nbt_to_snbt_to_nbt_is_stable() {
    // 保証するのは「SNBT -> NBT -> SNBT -> NBT」でNBTが一致すること
    let source = "{ name : 'Bananrama' , list : [ 1L , 2L ] , nested : { flag : true } , \
                  bytes : [B; 1b, -2b] , ratio : 0.5f }";

    let first = snbt::parse(source).unwrap();
    assert_eq!(snbt::parse(&snbt::write(&first).unwrap()).unwrap(), first);
    assert_eq!(snbt::parse(&snbt::write_pretty(&first).unwrap()).unwrap(), first);
}

#[test]
fn write_uses_bare_keys_when_possible() {
    let mut compound = NbtCompound::new();
    compound.set("plain", NbtTag::Int(1));
    compound.set("needs quote", NbtTag::Int(2));

    assert_eq!(
        snbt::write(&NbtTag::Compound(compound)).unwrap(),
        "{plain:1,\"needs quote\":2}"
    );
}

#[test]
fn write_pretty_indents_with_four_spaces() {
    let mut nested = NbtCompound::new();
    nested.set("x", NbtTag::Int(1));
    let mut compound = NbtCompound::new();
    compound.set("inner", NbtTag::Compound(nested));

    assert_eq!(
        snbt::write_pretty(&NbtTag::Compound(compound)).unwrap(),
        "{\n    inner: {\n        x: 1\n    }\n}"
    );
}

#[test]
fn trailing_garbage_is_rejected() {
    assert_eq!(
        snbt::parse("{a:1} junk").unwrap_err().code(),
        ErrorCode::MalformedData
    );
    assert_eq!(
        snbt::parse_compound("42").unwrap_err().code(),
        ErrorCode::UnexpectedTagType
    );
}

// ---------------------------------------------------------------------------
// 浮動小数点の正準10進表記
// ---------------------------------------------------------------------------

#[test]
fn float_formatting() {
    let cases: Vec<(f32, &str)> = vec![
        (1.0, "1.0f"),
        (-1.0, "-1.0f"),
        (0.0, "0.0f"),
        (0.75, "0.75f"),
        (0.498_231_47, "0.49823147f"),
        (2000.0, "2000.0f"),
        (1e20, "1.0E20f"),
        (1e-30, "1.0E-30f"),
        (0.5, "0.5f"),
        (123.456, "123.456f"),
    ];

    for (value, expected) in cases {
        assert_eq!(snbt::write(&NbtTag::Float(value)).unwrap(), expected, "{value}");
    }
}

#[test]
fn double_formatting() {
    let cases: Vec<(f64, &str)> = vec![
        (1.0, "1.0d"),
        (0.015, "0.015d"),
        (2000.0, "2000.0d"),
        (0.493_128_713_218_231_5, "0.4931287132182315d"),
        (3.141_592_653_589_793, "3.141592653589793d"),
        (1e20, "1.0E20d"),
        (1e17, "1.0E17d"),
        (1e16, "10000000000000000.0d"),
        (1e-4, "0.0001d"),
        (1e-5, "1.0E-5d"),
    ];

    for (value, expected) in cases {
        assert_eq!(snbt::write(&NbtTag::Double(value)).unwrap(), expected, "{value}");
    }
}

#[test]
fn negative_zero_keeps_its_sign() {
    assert_eq!(snbt::write(&NbtTag::Double(-0.0)).unwrap(), "-0.0d");
    assert_eq!(snbt::write(&NbtTag::Float(-0.0)).unwrap(), "-0.0f");
}

#[test]
fn special_values() {
    assert_eq!(snbt::write(&NbtTag::Double(f64::NAN)).unwrap(), "NaNd");
    assert_eq!(snbt::write(&NbtTag::Double(f64::INFINITY)).unwrap(), "Infinityd");
    assert_eq!(snbt::write(&NbtTag::Double(f64::NEG_INFINITY)).unwrap(), "-Infinityd");
    assert_eq!(snbt::write(&NbtTag::Float(f32::NAN)).unwrap(), "NaNf");
}

#[test]
fn every_formatted_value_parses_back_to_the_same_bits() {
    let doubles: Vec<f64> = vec![
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.1,
        1.0 / 3.0,
        1e300,
        1e-300,
        f64::MIN_POSITIVE,
        f64::MAX,
        4903.0,
    ];

    // 出力した文字列を読み戻して、ビットパターンが変わらないことを確かめる
    for value in doubles {
        let text = snbt::write(&NbtTag::Double(value)).unwrap();

        match snbt::parse(&text).unwrap() {
            NbtTag::Double(parsed) => assert_eq!(parsed.to_bits(), value.to_bits(), "{text}"),
            other => panic!("Double ではない: {other:?}"),
        }
    }

    let floats: Vec<f32> = vec![
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.1,
        1.0 / 3.0,
        1e30,
        1e-30,
        f32::MIN_POSITIVE,
        f32::MAX,
        4903.0,
    ];

    for value in floats {
        let text = snbt::write(&NbtTag::Float(value)).unwrap();

        match snbt::parse(&text).unwrap() {
            NbtTag::Float(parsed) => assert_eq!(parsed.to_bits(), value.to_bits(), "{text}"),
            other => panic!("Float ではない: {other:?}"),
        }
    }
}

// ---------------------------------------------------------------------------
// タグの等値比較と深い複製
//
// 規則は全言語で同じでなければならない
// 各言語の同名テストと見比べながら読むこと
// ---------------------------------------------------------------------------

#[test]
fn same_type_same_value_is_equal() {
    assert_eq!(NbtTag::Int(42), NbtTag::Int(42));
    assert_eq!(
        NbtTag::String(NbtString::from("あ")),
        NbtTag::String(NbtString::from("あ"))
    );
    assert_eq!(NbtTag::ByteArray(vec![1, 2]), NbtTag::ByteArray(vec![1, 2]));

    assert_ne!(NbtTag::Int(42), NbtTag::Int(43));
    assert_ne!(NbtTag::ByteArray(vec![1]), NbtTag::ByteArray(vec![1, 2]));
}

#[test]
fn different_tag_type_is_not_equal() {
    // 値が同じでもタグの型が違えば等しくない
    assert_ne!(NbtTag::Int(1), NbtTag::Short(1));
}

#[test]
fn floats_compare_by_bit_pattern() {
    // NaN同士は等しく、+0.0と-0.0は等しくない
    assert_eq!(NbtTag::Float(f32::NAN), NbtTag::Float(f32::NAN));
    assert_eq!(NbtTag::Double(f64::NAN), NbtTag::Double(f64::NAN));
    assert_ne!(NbtTag::Float(0.0), NbtTag::Float(-0.0));
    assert_ne!(NbtTag::Double(0.0), NbtTag::Double(-0.0));
}

#[test]
fn list_compares_element_type_and_order() {
    let mut left = NbtList::new();
    left.push(NbtTag::Int(1)).unwrap();
    left.push(NbtTag::Int(2)).unwrap();

    let mut same = NbtList::new();
    same.push(NbtTag::Int(1)).unwrap();
    same.push(NbtTag::Int(2)).unwrap();
    assert_eq!(left, same);

    let mut reversed = NbtList::new();
    reversed.push(NbtTag::Int(2)).unwrap();
    reversed.push(NbtTag::Int(1)).unwrap();
    assert_ne!(left, reversed);

    // 空でも要素型が違えば等しくない
    assert_ne!(
        NbtList::with_element_type(TagType::Int),
        NbtList::with_element_type(TagType::Byte)
    );
}

#[test]
fn compound_compares_insertion_order() {
    let mut left = NbtCompound::new();
    left.set("a", NbtTag::Int(1));
    left.set("b", NbtTag::Int(2));

    let mut same = NbtCompound::new();
    same.set("a", NbtTag::Int(1));
    same.set("b", NbtTag::Int(2));
    assert_eq!(left, same);

    // 中身は同じでも挿入順が違えば等しくない
    let mut reordered = NbtCompound::new();
    reordered.set("b", NbtTag::Int(2));
    reordered.set("a", NbtTag::Int(1));
    assert_ne!(left, reordered);
}

#[test]
fn clone_is_deep() {
    let mut original = NbtCompound::new();
    let mut inner = NbtList::new();
    inner.push(NbtTag::Int(1)).unwrap();
    original.set("l", NbtTag::List(inner));

    // 複製したほうのリストだけを差し替える
    let mut copied = original.clone();
    let mut inner = copied.get_list("l").unwrap().clone();
    inner.push(NbtTag::Int(2)).unwrap();
    copied.set("l", NbtTag::List(inner));

    assert_eq!(original.get_list("l").unwrap().len(), 1);
    assert_eq!(copied.get_list("l").unwrap().len(), 2);
    assert_ne!(original, copied);
}

// ---------------------------------------------------------------------------
// 連なったNBTの読み込み
//
// ---------------------------------------------------------------------------

#[test]
fn reads_concatenated_nbt_one_by_one() {
    let mut joined: Vec<u8> = Vec::new();

    // 同じNBTを3つ続けて並べる
    for _ in 0..3 {
        joined.extend_from_slice(&hello_world_bytes());
    }

    let mut offset = 0usize;
    let mut count = 0;

    // 直前の終了位置を次の開始位置にして読み進める
    while offset < joined.len() {
        let result = read_bytes_at(&joined, offset, &uncompressed_read()).unwrap();
        assert_eq!(result.tag.name, "hello world");
        assert_eq!(result.tag.tag.get_string("name").unwrap(), "Bananrama");
        offset = result.end;
        count += 1;
    }

    assert_eq!(count, 3);
    assert_eq!(offset, joined.len());
}

#[test]
fn reads_every_concatenated_nbt_at_once() {
    let mut joined = hello_world_bytes();
    joined.extend_from_slice(&hello_world_bytes());

    let tags = read_bytes_all(&joined, &uncompressed_read()).unwrap();
    assert_eq!(tags.len(), 2);
    assert_eq!(tags[0].name, "hello world");
    assert_eq!(tags[1].name, "hello world");
}

#[test]
fn reads_nothing_from_empty_input() {
    assert!(read_bytes_all(&[], &uncompressed_read()).unwrap().is_empty());
}

#[test]
fn rejects_offset_out_of_range() {
    let bytes = hello_world_bytes();
    let error = read_bytes_at(&bytes, bytes.len() + 1, &uncompressed_read()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
}

#[test]
fn rejects_compression_when_reading_at_offset() {
    let options = NbtReadOptions { compression: Compression::Gzip, ..NbtReadOptions::default() };
    let error = read_bytes_at(&hello_world_bytes(), 0, &options).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
}

// ---------------------------------------------------------------------------
// 型付き設定子
//
// ---------------------------------------------------------------------------

#[test]
fn typed_setters_mirror_the_getters() {
    let mut root = NbtCompound::new();
    root.set_byte("b", -128);
    root.set_short("s", 32767);
    root.set_int("i", -2147483648);
    root.set_long("l", 9223372036854775807);
    root.set_float("f", 1.5);
    root.set_double("d", -2.25);
    root.set_bool("t", true);
    root.set_bool("n", false);
    root.set_string("str", "Bananrama");
    root.set_byte_array("ba", vec![1, -1]);
    root.set_int_array("ia", vec![1, -1]);
    root.set_long_array("la", vec![1, -1]);

    assert_eq!(root.get_byte("b").unwrap(), -128);
    assert_eq!(root.get_short("s").unwrap(), 32767);
    assert_eq!(root.get_int("i").unwrap(), -2147483648);
    assert_eq!(root.get_long("l").unwrap(), 9223372036854775807);
    assert_eq!(root.get_float("f").unwrap(), 1.5);
    assert_eq!(root.get_double("d").unwrap(), -2.25);
    assert!(root.get_bool("t").unwrap());
    assert!(!root.get_bool("n").unwrap());
    assert_eq!(root.get_string("str").unwrap(), "Bananrama");
    assert_eq!(root.get_byte_array("ba").unwrap(), &[1, -1]);
    assert_eq!(root.get_int_array("ia").unwrap(), &[1, -1]);
    assert_eq!(root.get_long_array("la").unwrap(), &[1, -1]);

    // 真偽値はTAG_Byteの0 / 1として入る
    assert_eq!(root.get("t").unwrap().tag_type(), TagType::Byte);
}

#[test]
fn typed_setters_keep_the_insertion_order() {
    let mut root = NbtCompound::new();
    root.set_int("a", 1);
    root.set_int("b", 2);

    // 既存キーへの再設定は位置を変えない
    root.set_int("a", 3);

    let keys: Vec<&str> = root.keys().collect();
    assert_eq!(keys, vec!["a", "b"]);
    assert_eq!(root.get_int("a").unwrap(), 3);
}

#[test]
fn every_type_has_a_readable_string() {
    // 中身の形式は仕様で決めていないので、空にならないことだけを見る
    let mut list = NbtList::new();
    list.push(NbtTag::Int(1)).unwrap();

    let mut compound = NbtCompound::new();
    compound.set_int("a", 1);

    assert_eq!(NbtString::from("x").to_string(), "x");
    assert_eq!(list.to_string(), "[int; 1 要素]");
    assert_eq!(compound.to_string(), "{1 要素}");
    assert_eq!(
        NamedTag::new("root", compound).to_string(),
        "NamedTag(\"root\", {1 要素})"
    );
}

#[test]
fn remove_atは範囲外ならinvalid_argument() {
    let mut list = NbtList::new();
    assert_eq!(ErrorCode::InvalidArgument, list.remove_at(0).unwrap_err().code());
    list.push(NbtTag::Int(1)).unwrap();
    list.push(NbtTag::Int(2)).unwrap();

    // 範囲外の位置では何も取り除かない
    for index in [2, usize::MAX] {
        assert_eq!(ErrorCode::InvalidArgument, list.remove_at(index).unwrap_err().code());
    }

    assert_eq!(2, list.len());
    assert_eq!(NbtTag::Int(1), list.remove_at(0).unwrap());
    assert_eq!(Some(&NbtTag::Int(2)), list.get(0));
}
