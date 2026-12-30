//! SNBTの文法の境目
//!
//! 同じ項目を全言語のテストに置く

use spring_nbt_library::error::ErrorCode;
use spring_nbt_library::nbt::snbt;
use spring_nbt_library::nbt::tag::{NbtCompound, NbtList, NbtString, NbtTag};

fn head(source: &str) -> String {
    source.chars().take(80).collect()
}

fn assert_fails(source: &str, expected: ErrorCode) {
    match snbt::parse(source) {
        Ok(tag) => panic!("{}: 成功してしまった: {tag:?}", head(source)),
        Err(error) => assert_eq!(expected, error.code(), "{}: {error}", head(source)),
    }
}

fn assert_parses(source: &str, expected: NbtTag) {
    match snbt::parse(source) {
        Ok(tag) => assert_eq!(expected, tag, "{}", head(source)),
        Err(error) => panic!("{}: {error}", head(source)),
    }
}

fn parsed_float(source: &str) -> f32 {
    match snbt::parse(source) {
        Ok(NbtTag::Float(value)) => value,
        other => panic!("{source}: Floatでない: {other:?}"),
    }
}

fn parsed_double(source: &str) -> f64 {
    match snbt::parse(source) {
        Ok(NbtTag::Double(value)) => value,
        other => panic!("{source}: Doubleでない: {other:?}"),
    }
}

fn text(value: &str) -> NbtTag {
    NbtTag::String(NbtString::new(value))
}

fn int_list(values: &[i32]) -> NbtTag {
    let mut list = NbtList::new();

    // 順に追加する
    for value in values {
        list.push(NbtTag::Int(*value)).unwrap();
    }

    NbtTag::List(list)
}

#[test]
fn whitespace_is_a_fixed_table() {
    let accepted = "\u{9}\n\u{B}\u{C}\r\u{1C}\u{1D}\u{1E}\u{1F}\u{20}\u{1680}\
        \u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2008}\u{2009}\u{200A}\u{2028}\u{2029}\u{205F}\u{3000}";

    // 表にある文字は、値の前後で読み飛ばす
    for space in accepted.chars() {
        let source = format!("{space}[{space}1{space},{space}2{space}]{space}");
        assert_parses(&source, int_list(&[1, 2]));
    }

    // 表に無い文字は空白にしない
    for other in "\u{85}\u{A0}\u{2007}\u{202F}\u{FEFF}".chars() {
        assert_fails(&format!("{other}1"), ErrorCode::MalformedData);
        assert_fails(&format!("1{other}"), ErrorCode::MalformedData);
    }
}

#[test]
fn unquoted_words_stay_strings() {
    let sources = [
        "_1", "_1b", "__1", "_Infinity", "_0x10", "nand", "infd", "nanf", "nan", "infinityf", "Infinitys",
        "e5", "a+1",
    ];

    for source in sources {
        assert_parses(source, text(source));
    }
}

#[test]
fn broken_numbers_are_rejected() {
    let sources = [
        "1ff", "1dd", "2.5df", "0o7d", "1_", "0x_10", "0x10_", "1i2", "1.20.1", "007", "0_0", "0x", "0b2",
        "+", "-", ".", "-a", "+_1", "--1", "1.e", "1._5", ".e1", "1e", "1uf", "1sf", "5u", "-Infinitys",
        "[1.20.1]", "{a:1ff}",
    ];

    for source in sources {
        assert_fails(source, ErrorCode::MalformedData);
    }
}

#[test]
fn boolean_words_ignore_ascii_case() {
    assert_parses("True", NbtTag::Byte(1));
    assert_parses("TRUE", NbtTag::Byte(1));
    assert_parses("False", NbtTag::Byte(0));
    assert_parses("tRuE", NbtTag::Byte(1));
}

#[test]
fn integer_overflow_is_rejected() {
    let sources = [
        "63000000000000000000L", "[L;63000000000000000000L]", "0x1123456789ABCDEF0L",
        "0x1FFFFFFFFFFFFFFFFuL", "18446744073709551616uL", "9223372036854775808L", "-9223372036854775809L",
    ];

    for source in sources {
        assert_fails(source, ErrorCode::MalformedData);
    }

    assert_parses("-9223372036854775808L", NbtTag::Long(i64::MIN));
    assert_parses("18446744073709551615uL", NbtTag::Long(-1));
    assert_parses("-2147483648", NbtTag::Int(i32::MIN));
}

#[test]
fn negative_unsigned_is_rejected() {
    for source in ["-1ub", "-200ub", "-1us", "-1uL", "-0ub", "-0x1", "-0b1"] {
        assert_fails(source, ErrorCode::MalformedData);
    }
}

#[test]
fn hex_and_binary_are_unsigned_by_default() {
    assert_parses("0xFFFFFFFF", NbtTag::Int(-1));
    assert_parses("0b11111111b", NbtTag::Byte(-1));
    assert_parses("0xFFFFs", NbtTag::Short(-1));
    assert_parses("0xFFFFFFFFFFFFFFFFL", NbtTag::Long(-1));
    assert_fails("0x100000000", ErrorCode::MalformedData);
    assert_parses("0xFFub", NbtTag::Byte(-1));
    assert_parses("0x7Fsb", NbtTag::Byte(127));
    assert_fails("0x80sb", ErrorCode::MalformedData);
    assert_parses("-0x80sb", NbtTag::Byte(-128));
    assert_parses("0x1b", NbtTag::Int(27));
    assert_parses("0X1F", NbtTag::Int(31));
    assert_parses("0B11", NbtTag::Int(3));
}

#[test]
fn integer_suffixes() {
    assert_parses("1i", NbtTag::Int(1));
    assert_parses("1I", NbtTag::Int(1));
    assert_parses("5ui", NbtTag::Int(5));
    assert_parses("5si", NbtTag::Int(5));
    assert_parses("1sb", NbtTag::Byte(1));
    assert_parses("1SS", NbtTag::Short(1));
    assert_parses("1sl", NbtTag::Long(1));
    assert_parses("0sb", NbtTag::Byte(0));
    assert_parses("0ub", NbtTag::Byte(0));
    assert_parses("0b", NbtTag::Byte(0));
}

#[test]
fn typed_array_elements_use_the_element_width() {
    assert_parses("[B;0xFF]", NbtTag::ByteArray(vec![-1]));
    assert_parses("[L;0xFFFFFFFFFFFFFFFF]", NbtTag::LongArray(vec![-1]));
    assert_parses("[L;5000000000]", NbtTag::LongArray(vec![5000000000]));
    assert_parses("[I;0xFFFFFFFF]", NbtTag::IntArray(vec![-1]));
    assert_parses("[B;200ub]", NbtTag::ByteArray(vec![-56]));
    assert_parses("[I;255ub]", NbtTag::IntArray(vec![-1]));
    assert_parses("[B;true,FALSE,1L,]", NbtTag::ByteArray(vec![1, 0, 1]));
    assert_parses("[B;bool(5)]", NbtTag::ByteArray(vec![1]));

    let rejected = [
        "[B;200]", "[B;0x100]", "[B;128L]", "[I;2147483648]", "[I;\"1\"]", "[I;{}]", "[I;[1]]", "[I;1.0]",
        "[I;a]", "[B;bool(0xFF00000000)]", "[B;,]",
    ];

    for source in rejected {
        assert_fails(source, ErrorCode::MalformedData);
    }
}

#[test]
fn typed_array_prefix_allows_whitespace() {
    assert_parses("[ B;1b]", NbtTag::ByteArray(vec![1]));
    assert_parses("[B ;1b]", NbtTag::ByteArray(vec![1]));
    assert_parses("[ I ; 1, 2 ]", NbtTag::IntArray(vec![1, 2]));
    assert_parses("[L\n;]", NbtTag::LongArray(vec![]));
}

#[test]
fn nan_uses_the_canonical_bits_and_infinity_takes_a_sign_and_a_suffix() {
    for source in ["NaN", "-NaN", "+NaNd"] {
        assert_eq!(0x7ff8000000000000, parsed_double(source).to_bits(), "{source}");
    }

    for source in ["NaNf", "-NaNf"] {
        assert_eq!(0x7fc00000, parsed_float(source).to_bits(), "{source}");
    }

    assert_parses("+Infinityd", NbtTag::Double(f64::INFINITY));
    assert_parses("-Infinityf", NbtTag::Float(f32::NEG_INFINITY));
    assert_parses("Infinity", NbtTag::Double(f64::INFINITY));
}

#[test]
fn float_is_rounded_once() {
    let cases = [
        ("7.038531e-26f", 0x15ae43fd_u32),
        ("-7.038531e-26f", 0x95ae43fd),
        ("1.00000005960464477539062500001f", 0x3f800001),
        ("340282356779733661637539395458142568447f", 0x7f7fffff),
    ];

    for (source, bits) in cases {
        assert_eq!(bits, parsed_float(source).to_bits(), "{source}");
    }
}

#[test]
fn decimal_overflow_is_rejected_and_underflow_becomes_zero() {
    for source in ["1e999", "1e309d", "1e39f", "-1e39f", "340282356779733661637539395458142568448f"] {
        assert_fails(source, ErrorCode::MalformedData);
    }

    assert_eq!(0, parsed_double("1e-999").to_bits());
    assert_eq!(0, parsed_float("1e-999f").to_bits());
}

#[test]
fn long_digits_and_large_exponent_cancel_out() {
    // 指数の絶対値が大きくても、数字の並びと打ち消し合えば値は範囲に収まる
    for zeros in [2000, 700_000] {
        let larger = format!("1{}e-{zeros}", "0".repeat(zeros));
        let smaller = format!("0.{}1e{}", "0".repeat(zeros), zeros + 1);

        for source in [larger, smaller] {
            assert_parses(&source, NbtTag::Double(1.0));
            assert_parses(&format!("{source}f"), NbtTag::Float(1.0));
        }
    }

    // 中間の値より少しだけ大きければ切り上がる
    let middle = format!("1000000059604644775390625{}", "0".repeat(1500));
    assert_parses(&format!("{middle}0e-1525f"), NbtTag::Float(f32::from_bits(0x3f800000)));
    assert_parses(&format!("{middle}1e-1525f"), NbtTag::Float(f32::from_bits(0x3f800001)));

    assert_fails("1e99999999999999999999", ErrorCode::MalformedData);
    assert_parses("1e-99999999999999999999", NbtTag::Double(0.0));
    assert_parses("0e99999999999999999999", NbtTag::Double(0.0));
}

#[test]
fn bool_accepts_any_number() {
    let cases = [
        ("bool(1.5)", 1), ("bool(0.5)", 1), ("bool(0.0)", 0), ("bool(-0.0d)", 0), ("bool(NaN)", 1),
        ("bool(2.5f)", 1), ("bool(256)", 1), ("bool(0L)", 0), ("bool(true)", 1), ("bool(1,)", 1),
        ("bool (bool(1) , )", 1),
    ];

    for (source, expected) in cases {
        assert_parses(source, NbtTag::Byte(expected));
    }

    for source in ["bool(\"1\")", "bool([1])", "bool()", "bool(,)", "bool(1,,)", "bool(1,2)"] {
        assert_fails(source, ErrorCode::MalformedData);
    }
}

#[test]
fn uuid_follows_five_hex_groups() {
    let cases: [(&str, [u32; 4]); 6] = [
        ("uuid(\"1-2-3-4-5\")", [1, 0x00020003, 0x00040000, 5]),
        ("uuid(\"123456789-1-2-3-4\")", [0x23456789, 0x00010002, 0x00030000, 4]),
        ("uuid(\"0123456789-abcdef-0123-4567-89abcdef\")", [0x23456789, 0xcdef0123, 0x45670000, 0x89abcdef]),
        ("uuid(\"7fffffffffffffff-1-2-3-4\")", [0xffffffff, 0x00010002, 0x00030000, 4]),
        ("uuid(abcd-1-2-3-4)", [0xabcd, 0x00010002, 0x00030000, 4]),
        ("uuid(\"1-2-3-4-5\",)", [1, 0x00020003, 0x00040000, 5]),
    ];

    for (source, values) in cases {
        assert_parses(source, NbtTag::IntArray(values.iter().map(|value| *value as i32).collect()));
    }

    let rejected = [
        "uuid(\"00112233445566778899aabbccddeeff\")",
        "uuid(\"{00112233-4455-6677-8899-aabbccddeeff}\")",
        "uuid(\"(00112233-4455-6677-8899-aabbccddeeff)\")",
        "uuid(\"urn:uuid:00112233-4455-6677-8899-aabbccddeeff\")",
        "uuid(\" 1-2-3-4-5\")",
        "uuid(\"+1-2-3-4-5\")",
        "uuid(\"1_1-2-3-4-5\")",
        "uuid(\"1-2-3-4-5-6\")",
        "uuid(\"1--3-4-5\")",
        "uuid(\"8000000000000000-1-2-3-4\")",
        "uuid(\"00112233-4455-6677-8899-aabbccddeeff0\")",
        "uuid(\"ああああああああああaa\")",
        "uuid(\"aaaaaaaあaaaaaaaaaaaaaaaaaaaaaa\")",
        "uuid(\"\u{FF11}-2-3-4-5\")",
        "uuid(1)",
    ];

    for source in rejected {
        assert_fails(source, ErrorCode::MalformedData);
    }
}

#[test]
fn named_escape_is_unsupported_only_in_the_name_form() {
    let broken = [
        "\"\\N\"", "\"\\Nabc\"", "\"\\N{abc\"", "\"\\N{\"", "\"\\N{}\"", "\"\\N{a_b}\"", "\"\\N",
    ];

    for source in broken {
        assert_fails(source, ErrorCode::MalformedData);
    }

    for source in ["\"\\N{SNOWMAN}\"", "\"\\N{Snow man-2}\"", "\"\\N{abc}"] {
        assert_fails(source, ErrorCode::UnsupportedFeature);
    }
}

#[test]
fn strings_longer_than_the_binary_limit_are_rejected() {
    let limit = "a".repeat(65535);
    assert_parses(&format!("\"{limit}\""), text(&limit));
    assert_fails(&format!("\"{limit}a\""), ErrorCode::InvalidArgument);
    assert_fails(&format!("{limit}a"), ErrorCode::InvalidArgument);
    assert_fails(&format!("{{\"{limit}a\":1}}"), ErrorCode::InvalidArgument);
    assert_fails(&format!("{{{limit}a:1}}"), ErrorCode::InvalidArgument);
    assert_fails(&format!("\"{}\"", "あ".repeat(21846)), ErrorCode::InvalidArgument);
}

fn nest(open: &str, inner: &str, close: &str, count: usize) -> String {
    format!("{}{inner}{}", open.repeat(count), close.repeat(count))
}

// テストのスレッドはスタックが2MiBしかないため、debugビルドでも尽きないことを確かめる
#[test]
fn nesting_up_to_512_is_accepted() {
    let sources = [
        nest("[", "", "]", 512),
        nest("{a:", "1", "}", 511),
        nest("{a:", "{}", "}", 511),
        nest("[", "[B;1b]", "]", 511),
    ];

    for source in &sources {
        assert!(snbt::parse(source).is_ok(), "{}", head(source));
    }

    assert_parses(&nest("bool(", "1", ")", 512), NbtTag::Byte(1));
}

#[test]
fn nesting_beyond_512_is_rejected() {
    assert_fails(&nest("[", "", "]", 513), ErrorCode::LimitExceeded);
    assert_fails(&nest("{a:", "1", "}", 512), ErrorCode::LimitExceeded);
    assert_fails(&nest("{a:", "{}", "}", 512), ErrorCode::LimitExceeded);
    assert_fails(&"[".repeat(200000), ErrorCode::LimitExceeded);
    assert_fails(&nest("bool(", "1", ")", 513), ErrorCode::LimitExceeded);
    assert_fails(&"bool(".repeat(100000), ErrorCode::LimitExceeded);
    assert_fails(&"[I;bool(".repeat(100000), ErrorCode::MalformedData);
}

/// 512段のリストを組み立てる
fn lists_of_512_levels() -> NbtTag {
    let mut list = NbtList::new();

    // 1段ずつ外側に包む
    for _ in 1..512 {
        let mut outer = NbtList::new();
        outer.push(NbtTag::List(list)).unwrap();
        list = outer;
    }

    NbtTag::List(list)
}

/// 末端の値を含めて512段のcompoundを組み立てる
fn compounds_of_512_levels() -> NbtTag {
    let mut tag = NbtTag::Int(1);

    // 1段ずつ外側に包む
    for _ in 1..512 {
        let mut outer = NbtCompound::new();
        outer.set("a", tag);
        tag = NbtTag::Compound(outer);
    }

    tag
}

#[test]
fn writing_512_levels_reads_back() {
    for tag in [lists_of_512_levels(), compounds_of_512_levels()] {
        assert_eq!(tag, snbt::parse(&snbt::write(&tag).unwrap()).unwrap());
        assert_eq!(tag, snbt::parse(&snbt::write_pretty(&tag).unwrap()).unwrap());
    }
}

#[test]
fn writing_beyond_512_is_rejected() {
    let mut too_deep_list = NbtList::new();
    too_deep_list.push(lists_of_512_levels()).unwrap();
    let mut too_deep_compound = NbtCompound::new();
    too_deep_compound.set("a", compounds_of_512_levels());

    for tag in [NbtTag::List(too_deep_list), NbtTag::Compound(too_deep_compound)] {
        assert_eq!(ErrorCode::LimitExceeded, snbt::write(&tag).unwrap_err().code());
        assert_eq!(ErrorCode::LimitExceeded, snbt::write_pretty(&tag).unwrap_err().code());
    }
}

#[test]
fn float_uses_half_even_canonical_decimal() {
    let cases = [
        (0x48575188_u32, "220486.12f"),
        (0x39800000, "0.00024414062f"),
        (0x7f7fffff, "3.4028235E38f"),
        (0xff7fffff, "-3.4028235E38f"),
        (0x7f7ffffe, "3.4028233E38f"),
        (0x15ae43fd, "7.038531E-26f"),
        (0x00000001, "1.0E-45f"),
    ];

    for (bits, expected) in cases {
        assert_eq!(expected, snbt::write(&NbtTag::Float(f32::from_bits(bits))).unwrap());
        assert_eq!(bits, parsed_float(expected).to_bits(), "{expected}");
    }
}

#[test]
fn double_uses_half_even_canonical_decimal() {
    let cases = [
        (0x3e70000000000000_u64, "5.9604644775390625E-8d"),
        (0x0060000000000000, "7.1202363472230444E-307d"),
        (0x7fefffffffffffff, "1.7976931348623157E308d"),
        (0x0000000000000001, "5.0E-324d"),
    ];

    for (bits, expected) in cases {
        assert_eq!(expected, snbt::write(&NbtTag::Double(f64::from_bits(bits))).unwrap());
        assert_eq!(bits, parsed_double(expected).to_bits(), "{expected}");
    }
}
