"""SNBTの文法の境目

同じ項目を全言語のテストに置く
"""

from __future__ import annotations

import struct

import pytest

from spring_nbt_library.errors import ErrorCode, SpringNbtError
from spring_nbt_library.nbt import (
    NbtByte,
    NbtByteArray,
    NbtCompound,
    NbtDouble,
    NbtFloat,
    NbtInt,
    NbtIntArray,
    NbtList,
    NbtLong,
    NbtLongArray,
    NbtShort,
    NbtString,
    TagType,
    snbt,
)

_ACCEPTED_SPACES = (
    "\u0009\u000A\u000B\u000C\u000D\u001C\u001D\u001E\u001F\u0020\u1680"
    "\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2008\u2009\u200A\u2028\u2029\u205F\u3000"
)


def assert_fails(source: str, expected: ErrorCode) -> None:
    with pytest.raises(SpringNbtError) as error:
        snbt.parse(source)

    assert error.value.code == expected, source[:80]


def float_bits(source: str) -> int:
    tag = snbt.parse(source)
    assert isinstance(tag, NbtFloat), source
    return struct.unpack(">I", struct.pack(">f", tag.value))[0]


def double_bits(source: str) -> int:
    tag = snbt.parse(source)
    assert isinstance(tag, NbtDouble), source
    return struct.unpack(">Q", struct.pack(">d", tag.value))[0]


class TestSnbtSyntax:
    def test_whitespace_is_a_fixed_table(self):
        expected = NbtList(TagType.INT, [NbtInt(1), NbtInt(2)])

        # 表にある文字は、値の前後で読み飛ばす
        for space in _ACCEPTED_SPACES:
            source = space + "[" + space + "1" + space + "," + space + "2" + space + "]" + space
            assert snbt.parse(source) == expected

        # 表に無い文字は空白にしない
        for other in "\u0085\u00A0\u2007\u202F\uFEFF":
            assert_fails(other + "1", ErrorCode.MALFORMED_DATA)
            assert_fails("1" + other, ErrorCode.MALFORMED_DATA)

    @pytest.mark.parametrize("source", [
        "_1", "_1b", "__1", "_Infinity", "_0x10", "nand", "infd", "nanf", "nan", "infinityf", "Infinitys",
        "e5", "a+1",
    ])
    def test_unquoted_words_stay_strings(self, source):
        assert snbt.parse(source) == NbtString(source)

    @pytest.mark.parametrize("source", [
        "1ff", "1dd", "2.5df", "0o7d", "1_", "0x_10", "0x10_", "1i2", "1.20.1", "007", "0_0", "0x", "0b2",
        "+", "-", ".", "-a", "+_1", "--1", "1.e", "1._5", ".e1", "1e", "1uf", "1sf", "5u", "-Infinitys",
        "[1.20.1]", "{a:1ff}",
    ])
    def test_broken_numbers_are_rejected(self, source):
        assert_fails(source, ErrorCode.MALFORMED_DATA)

    def test_boolean_words_ignore_ascii_case(self):
        assert snbt.parse("True") == NbtByte(1)
        assert snbt.parse("TRUE") == NbtByte(1)
        assert snbt.parse("False") == NbtByte(0)
        assert snbt.parse("tRuE") == NbtByte(1)

    @pytest.mark.parametrize("source", [
        "63000000000000000000L", "[L;63000000000000000000L]", "0x1123456789ABCDEF0L",
        "0x1FFFFFFFFFFFFFFFFuL", "18446744073709551616uL", "9223372036854775808L", "-9223372036854775809L",
    ])
    def test_integer_overflow_is_rejected(self, source):
        assert_fails(source, ErrorCode.MALFORMED_DATA)

    def test_integer_limits_are_accepted(self):
        assert snbt.parse("-9223372036854775808L") == NbtLong(-9223372036854775808)
        assert snbt.parse("18446744073709551615uL") == NbtLong(-1)
        assert snbt.parse("-2147483648") == NbtInt(-2147483648)

    @pytest.mark.parametrize("source", ["-1ub", "-200ub", "-1us", "-1uL", "-0ub", "-0x1", "-0b1"])
    def test_negative_unsigned_is_rejected(self, source):
        assert_fails(source, ErrorCode.MALFORMED_DATA)

    def test_hex_and_binary_are_unsigned_by_default(self):
        assert snbt.parse("0xFFFFFFFF") == NbtInt(-1)
        assert snbt.parse("0b11111111b") == NbtByte(-1)
        assert snbt.parse("0xFFFFs") == NbtShort(-1)
        assert snbt.parse("0xFFFFFFFFFFFFFFFFL") == NbtLong(-1)
        assert_fails("0x100000000", ErrorCode.MALFORMED_DATA)
        assert snbt.parse("0xFFub") == NbtByte(-1)
        assert snbt.parse("0x7Fsb") == NbtByte(127)
        assert_fails("0x80sb", ErrorCode.MALFORMED_DATA)
        assert snbt.parse("-0x80sb") == NbtByte(-128)
        assert snbt.parse("0x1b") == NbtInt(27)
        assert snbt.parse("0X1F") == NbtInt(31)
        assert snbt.parse("0B11") == NbtInt(3)

    def test_integer_suffixes(self):
        assert snbt.parse("1i") == NbtInt(1)
        assert snbt.parse("1I") == NbtInt(1)
        assert snbt.parse("5ui") == NbtInt(5)
        assert snbt.parse("5si") == NbtInt(5)
        assert snbt.parse("1sb") == NbtByte(1)
        assert snbt.parse("1SS") == NbtShort(1)
        assert snbt.parse("1sl") == NbtLong(1)
        assert snbt.parse("0sb") == NbtByte(0)
        assert snbt.parse("0ub") == NbtByte(0)
        assert snbt.parse("0b") == NbtByte(0)

    def test_typed_array_elements_use_the_element_width(self):
        assert snbt.parse("[B;0xFF]") == NbtByteArray([-1])
        assert snbt.parse("[L;0xFFFFFFFFFFFFFFFF]") == NbtLongArray([-1])
        assert snbt.parse("[L;5000000000]") == NbtLongArray([5000000000])
        assert snbt.parse("[I;0xFFFFFFFF]") == NbtIntArray([-1])
        assert snbt.parse("[B;200ub]") == NbtByteArray([-56])
        assert snbt.parse("[I;255ub]") == NbtIntArray([-1])
        assert snbt.parse("[B;true,FALSE,1L,]") == NbtByteArray([1, 0, 1])
        assert snbt.parse("[B;bool(5)]") == NbtByteArray([1])

    @pytest.mark.parametrize("source", [
        "[B;200]", "[B;0x100]", "[B;128L]", "[I;2147483648]", "[I;\"1\"]", "[I;{}]", "[I;[1]]", "[I;1.0]",
        "[I;a]", "[B;bool(0xFF00000000)]", "[B;,]",
    ])
    def test_typed_array_rejects_other_elements(self, source):
        assert_fails(source, ErrorCode.MALFORMED_DATA)

    def test_typed_array_prefix_allows_whitespace(self):
        assert snbt.parse("[ B;1b]") == NbtByteArray([1])
        assert snbt.parse("[B ;1b]") == NbtByteArray([1])
        assert snbt.parse("[ I ; 1, 2 ]") == NbtIntArray([1, 2])
        assert snbt.parse("[L\n;]") == NbtLongArray([])

    @pytest.mark.parametrize("source", ["NaN", "-NaN", "+NaNd"])
    def test_double_nan_uses_the_canonical_bits(self, source):
        assert double_bits(source) == 0x7FF8000000000000

    @pytest.mark.parametrize("source", ["NaNf", "-NaNf"])
    def test_float_nan_uses_the_canonical_bits(self, source):
        assert float_bits(source) == 0x7FC00000

    def test_infinity_takes_a_sign_and_a_suffix(self):
        assert snbt.parse("+Infinityd") == NbtDouble(float("inf"))
        assert snbt.parse("-Infinityf") == NbtFloat(float("-inf"))
        assert snbt.parse("Infinity") == NbtDouble(float("inf"))

    @pytest.mark.parametrize("source,bits", [
        ("7.038531e-26f", 0x15AE43FD),
        ("-7.038531e-26f", 0x95AE43FD),
        ("1.00000005960464477539062500001f", 0x3F800001),
        ("340282356779733661637539395458142568447f", 0x7F7FFFFF),
    ])
    def test_float_is_rounded_once(self, source, bits):
        assert float_bits(source) == bits

    @pytest.mark.parametrize("source", [
        "1e999", "1e309d", "1e39f", "-1e39f", "340282356779733661637539395458142568448f",
    ])
    def test_decimal_overflow_is_rejected(self, source):
        assert_fails(source, ErrorCode.MALFORMED_DATA)

    def test_decimal_underflow_becomes_zero(self):
        assert double_bits("1e-999") == 0
        assert float_bits("1e-999f") == 0

    def test_long_digits_and_large_exponent_cancel_out(self):
        # 指数の絶対値が大きくても、数字の並びと打ち消し合えば値は範囲に収まる
        for zeros in (2000, 700000):
            larger = "1" + ("0" * zeros) + "e-%d" % zeros
            smaller = "0." + ("0" * zeros) + "1e%d" % (zeros + 1)

            for source in (larger, smaller):
                assert double_bits(source) == 0x3FF0000000000000, source[:80]
                assert float_bits(source + "f") == 0x3F800000, source[:80]

        # 中間の値より少しだけ大きければ切り上がる
        middle = "1000000059604644775390625" + ("0" * 1500)
        assert float_bits(middle + "0e-1525f") == 0x3F800000
        assert float_bits(middle + "1e-1525f") == 0x3F800001

    def test_huge_exponent_overflows_or_becomes_zero(self):
        assert_fails("1e99999999999999999999", ErrorCode.MALFORMED_DATA)
        assert double_bits("1e-99999999999999999999") == 0
        assert double_bits("0e99999999999999999999") == 0

    @pytest.mark.parametrize("source,expected", [
        ("bool(1.5)", 1), ("bool(0.5)", 1), ("bool(0.0)", 0), ("bool(-0.0d)", 0), ("bool(NaN)", 1),
        ("bool(2.5f)", 1), ("bool(256)", 1), ("bool(0L)", 0), ("bool(true)", 1), ("bool(1,)", 1),
        ("bool (bool(1) , )", 1),
    ])
    def test_bool_accepts_any_number(self, source, expected):
        assert snbt.parse(source) == NbtByte(expected)

    @pytest.mark.parametrize("source", [
        "bool(\"1\")", "bool([1])", "bool()", "bool(,)", "bool(1,,)", "bool(1,2)",
    ])
    def test_bool_rejects_other_arguments(self, source):
        assert_fails(source, ErrorCode.MALFORMED_DATA)

    @pytest.mark.parametrize("source,values", [
        ("uuid(\"1-2-3-4-5\")", [1, 0x00020003, 0x00040000, 5]),
        ("uuid(\"123456789-1-2-3-4\")", [0x23456789, 0x00010002, 0x00030000, 4]),
        ("uuid(\"0123456789-abcdef-0123-4567-89abcdef\")",
         [0x23456789, 0xCDEF0123 - (1 << 32), 0x45670000, 0x89ABCDEF - (1 << 32)]),
        ("uuid(\"7fffffffffffffff-1-2-3-4\")", [-1, 0x00010002, 0x00030000, 4]),
        ("uuid(abcd-1-2-3-4)", [0xABCD, 0x00010002, 0x00030000, 4]),
        ("uuid(\"1-2-3-4-5\",)", [1, 0x00020003, 0x00040000, 5]),
    ])
    def test_uuid_follows_five_hex_groups(self, source, values):
        assert snbt.parse(source) == NbtIntArray(values)

    @pytest.mark.parametrize("source", [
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
        "uuid(\"\uFF11-2-3-4-5\")",
        "uuid(1)",
    ])
    def test_uuid_rejects_other_forms(self, source):
        assert_fails(source, ErrorCode.MALFORMED_DATA)

    @pytest.mark.parametrize("source", [
        "\"\\N\"", "\"\\Nabc\"", "\"\\N{abc\"", "\"\\N{\"", "\"\\N{}\"", "\"\\N{a_b}\"", "\"\\N",
    ])
    def test_broken_named_escape_is_malformed(self, source):
        assert_fails(source, ErrorCode.MALFORMED_DATA)

    @pytest.mark.parametrize("source", ["\"\\N{SNOWMAN}\"", "\"\\N{Snow man-2}\"", "\"\\N{abc}"])
    def test_named_escape_is_unsupported(self, source):
        assert_fails(source, ErrorCode.UNSUPPORTED_FEATURE)

    def test_strings_longer_than_the_binary_limit_are_rejected(self):
        limit = "a" * 65535
        assert snbt.parse("\"%s\"" % limit) == NbtString(limit)
        assert_fails("\"%sa\"" % limit, ErrorCode.INVALID_ARGUMENT)
        assert_fails("%sa" % limit, ErrorCode.INVALID_ARGUMENT)
        assert_fails("{\"%sa\":1}" % limit, ErrorCode.INVALID_ARGUMENT)
        assert_fails("{%sa:1}" % limit, ErrorCode.INVALID_ARGUMENT)
        assert_fails("\"%s\"" % ("あ" * 21846), ErrorCode.INVALID_ARGUMENT)


def nest(opening: str, inner: str, closing: str, count: int) -> str:
    return opening * count + inner + closing * count


class TestSnbtDepth:
    def test_nesting_up_to_512_is_accepted(self):
        snbt.parse(nest("[", "", "]", 512))
        snbt.parse(nest("{a:", "1", "}", 511))
        snbt.parse(nest("{a:", "{}", "}", 511))
        snbt.parse(nest("[", "[B;1b]", "]", 511))
        assert snbt.parse(nest("bool(", "1", ")", 512)) == NbtByte(1)

    @pytest.mark.parametrize("source", [
        nest("[", "", "]", 513),
        nest("{a:", "1", "}", 512),
        nest("{a:", "{}", "}", 512),
        "[" * 200000,
        nest("bool(", "1", ")", 513),
        "bool(" * 100000,
    ], ids=["list", "compound_int", "compound_empty", "unclosed", "function", "long_function"])
    def test_nesting_beyond_512_is_rejected(self, source):
        assert_fails(source, ErrorCode.LIMIT_EXCEEDED)

    def test_containers_are_not_read_inside_functions(self):
        # 型付き配列と関数を交互に並べても、再帰が深くならないうちに弾く
        assert_fails("[I;bool(" * 100000, ErrorCode.MALFORMED_DATA)

    def test_writing_beyond_512_is_rejected(self):
        value = NbtList()

        # 512段のリストを組み立てる
        for _ in range(511):
            value = NbtList(TagType.LIST, [value])

        text = snbt.write(value)
        assert snbt.write(snbt.parse(text)) == text
        assert snbt.write(snbt.parse(snbt.write_pretty(value))) == text

        too_deep = NbtList(TagType.LIST, [value])

        # 1行の出力と整形した出力の両方で弾く
        for write in (snbt.write, snbt.write_pretty):
            with pytest.raises(SpringNbtError) as error:
                write(too_deep)

            assert error.value.code == ErrorCode.LIMIT_EXCEEDED

    def test_writing_counts_the_leaf_value_as_a_level(self):
        value = NbtInt(1)

        # 末端の値を含めて512段のcompoundを組み立てる
        for _ in range(511):
            outer = NbtCompound()
            outer.set("a", value)
            value = outer

        text = snbt.write(value)
        assert snbt.write(snbt.parse(text)) == text
        assert snbt.write(snbt.parse(snbt.write_pretty(value))) == text

        too_deep = NbtCompound()
        too_deep.set("a", value)

        # 1行の出力と整形した出力の両方で弾く
        for write in (snbt.write, snbt.write_pretty):
            with pytest.raises(SpringNbtError) as error:
                write(too_deep)

            assert error.value.code == ErrorCode.LIMIT_EXCEEDED


class TestSnbtCanonicalDecimal:
    @pytest.mark.parametrize("bits,expected", [
        (0x48575188, "220486.12f"),
        (0x39800000, "0.00024414062f"),
        (0x7F7FFFFF, "3.4028235E38f"),
        (0xFF7FFFFF, "-3.4028235E38f"),
        (0x7F7FFFFE, "3.4028233E38f"),
        (0x15AE43FD, "7.038531E-26f"),
        (0x00000001, "1.0E-45f"),
    ])
    def test_float_uses_half_even_canonical_decimal(self, bits, expected):
        value = struct.unpack(">f", struct.pack(">I", bits))[0]
        assert snbt.write(NbtFloat(value)) == expected
        assert float_bits(expected) == bits

    @pytest.mark.parametrize("bits,expected", [
        (0x3E70000000000000, "5.9604644775390625E-8d"),
        (0x0060000000000000, "7.1202363472230444E-307d"),
        (0x7FEFFFFFFFFFFFFF, "1.7976931348623157E308d"),
        (0x0000000000000001, "5.0E-324d"),
    ])
    def test_double_uses_half_even_canonical_decimal(self, bits, expected):
        value = struct.unpack(">d", struct.pack(">Q", bits))[0]
        assert snbt.write(NbtDouble(value)) == expected
        assert double_bits(expected) == bits
