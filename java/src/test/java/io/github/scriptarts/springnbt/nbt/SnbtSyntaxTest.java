package io.github.scriptarts.springnbt.nbt;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertThrows;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;
import org.junit.jupiter.params.provider.ValueSource;

/**
 * SNBTの文法の境目
 * 同じ項目を全言語のテストに置く
 */
class SnbtSyntaxTest {

    private static void assertFails(String source, ErrorCode expected) {
        SpringNbtException error = assertThrows(SpringNbtException.class, () -> Snbt.parse(source), source);
        assertEquals(expected, error.code(), source);
    }

    private static void assertParses(String source, NbtTag expected) {
        assertEquals(expected, Snbt.parse(source), source);
    }

    private static NbtList intList(int... values) {
        NbtList list = new NbtList();

        // 順に追加する
        for (int value : values) {
            list.add(new NbtInt(value));
        }

        return list;
    }

    @Test
    void whitespaceIsAFixedTable() {
        String accepted = "\u0009\n\u000B\u000C\r\u001C\u001D\u001E\u001F\u0020\u1680"
                + "\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2008\u2009\u200A\u2028\u2029\u205F\u3000";

        // 表にある文字は、値の前後で読み飛ばす
        for (char space : accepted.toCharArray()) {
            String source = space + "[" + space + "1" + space + "," + space + "2" + space + "]" + space;
            assertParses(source, intList(1, 2));
        }

        // 表に無い文字は空白にしない
        for (char other : "\u0085\u00A0\u2007\u202F\uFEFF".toCharArray()) {
            assertFails(other + "1", ErrorCode.MALFORMED_DATA);
            assertFails("1" + other, ErrorCode.MALFORMED_DATA);
        }
    }

    @ParameterizedTest
    @ValueSource(strings = {
        "_1", "_1b", "__1", "_Infinity", "_0x10", "nand", "infd", "nanf", "nan", "infinityf", "Infinitys",
        "e5", "a+1",
    })
    void unquotedWordsStayStrings(String source) {
        assertParses(source, new NbtString(source));
    }

    @ParameterizedTest
    @ValueSource(strings = {
        "1ff", "1dd", "2.5df", "0o7d", "1_", "0x_10", "0x10_", "1i2", "1.20.1", "007", "0_0", "0x", "0b2",
        "+", "-", ".", "-a", "+_1", "--1", "1.e", "1._5", ".e1", "1e", "1uf", "1sf", "5u", "-Infinitys",
        "[1.20.1]", "{a:1ff}",
    })
    void brokenNumbersAreRejected(String source) {
        assertFails(source, ErrorCode.MALFORMED_DATA);
    }

    @Test
    void booleanWordsIgnoreAsciiCase() {
        assertParses("True", new NbtByte((byte) 1));
        assertParses("TRUE", new NbtByte((byte) 1));
        assertParses("False", new NbtByte((byte) 0));
        assertParses("tRuE", new NbtByte((byte) 1));
    }

    @ParameterizedTest
    @ValueSource(strings = {
        "63000000000000000000L", "[L;63000000000000000000L]", "0x1123456789ABCDEF0L",
        "0x1FFFFFFFFFFFFFFFFuL", "18446744073709551616uL", "9223372036854775808L", "-9223372036854775809L",
    })
    void integerOverflowIsRejected(String source) {
        assertFails(source, ErrorCode.MALFORMED_DATA);
    }

    @Test
    void integerLimitsAreAccepted() {
        assertParses("-9223372036854775808L", new NbtLong(Long.MIN_VALUE));
        assertParses("18446744073709551615uL", new NbtLong(-1));
        assertParses("-2147483648", new NbtInt(Integer.MIN_VALUE));
    }

    @ParameterizedTest
    @ValueSource(strings = {"-1ub", "-200ub", "-1us", "-1uL", "-0ub", "-0x1", "-0b1"})
    void negativeUnsignedIsRejected(String source) {
        assertFails(source, ErrorCode.MALFORMED_DATA);
    }

    @Test
    void hexAndBinaryAreUnsignedByDefault() {
        assertParses("0xFFFFFFFF", new NbtInt(-1));
        assertParses("0b11111111b", new NbtByte((byte) -1));
        assertParses("0xFFFFs", new NbtShort((short) -1));
        assertParses("0xFFFFFFFFFFFFFFFFL", new NbtLong(-1));
        assertFails("0x100000000", ErrorCode.MALFORMED_DATA);
        assertParses("0xFFub", new NbtByte((byte) -1));
        assertParses("0x7Fsb", new NbtByte((byte) 127));
        assertFails("0x80sb", ErrorCode.MALFORMED_DATA);
        assertParses("-0x80sb", new NbtByte((byte) -128));
        assertParses("0x1b", new NbtInt(27));
        assertParses("0X1F", new NbtInt(31));
        assertParses("0B11", new NbtInt(3));
    }

    @Test
    void integerSuffixes() {
        assertParses("1i", new NbtInt(1));
        assertParses("1I", new NbtInt(1));
        assertParses("5ui", new NbtInt(5));
        assertParses("5si", new NbtInt(5));
        assertParses("1sb", new NbtByte((byte) 1));
        assertParses("1SS", new NbtShort((short) 1));
        assertParses("1sl", new NbtLong(1));
        assertParses("0sb", new NbtByte((byte) 0));
        assertParses("0ub", new NbtByte((byte) 0));
        assertParses("0b", new NbtByte((byte) 0));
    }

    @Test
    void typedArrayElementsUseTheElementWidth() {
        assertParses("[B;0xFF]", new NbtByteArray(new byte[] {-1}));
        assertParses("[L;0xFFFFFFFFFFFFFFFF]", new NbtLongArray(new long[] {-1}));
        assertParses("[L;5000000000]", new NbtLongArray(new long[] {5000000000L}));
        assertParses("[I;0xFFFFFFFF]", new NbtIntArray(new int[] {-1}));
        assertParses("[B;200ub]", new NbtByteArray(new byte[] {-56}));
        assertParses("[I;255ub]", new NbtIntArray(new int[] {-1}));
        assertParses("[B;true,FALSE,1L,]", new NbtByteArray(new byte[] {1, 0, 1}));
        assertParses("[B;bool(5)]", new NbtByteArray(new byte[] {1}));
    }

    @ParameterizedTest
    @ValueSource(strings = {
        "[B;200]", "[B;0x100]", "[B;128L]", "[I;2147483648]", "[I;\"1\"]", "[I;{}]", "[I;[1]]", "[I;1.0]",
        "[I;a]", "[B;bool(0xFF00000000)]", "[B;,]",
    })
    void typedArrayRejectsOtherElements(String source) {
        assertFails(source, ErrorCode.MALFORMED_DATA);
    }

    @Test
    void typedArrayPrefixAllowsWhitespace() {
        NbtByteArray one = new NbtByteArray(new byte[] {1});
        assertParses("[ B;1b]", one);
        assertParses("[B ;1b]", one);
        assertParses("[ I ; 1, 2 ]", new NbtIntArray(new int[] {1, 2}));
        assertParses("[L\n;]", new NbtLongArray(new long[0]));
    }

    @ParameterizedTest
    @ValueSource(strings = {"NaN", "-NaN", "+NaNd"})
    void doubleNaNUsesTheCanonicalBits(String source) {
        NbtDouble value = assertInstanceOf(NbtDouble.class, Snbt.parse(source));
        assertEquals(0x7ff8000000000000L, Double.doubleToRawLongBits(value.value()));
    }

    @ParameterizedTest
    @ValueSource(strings = {"NaNf", "-NaNf"})
    void floatNaNUsesTheCanonicalBits(String source) {
        NbtFloat value = assertInstanceOf(NbtFloat.class, Snbt.parse(source));
        assertEquals(0x7fc00000, Float.floatToRawIntBits(value.value()));
    }

    @Test
    void infinityTakesASignAndASuffix() {
        assertParses("+Infinityd", new NbtDouble(Double.POSITIVE_INFINITY));
        assertParses("-Infinityf", new NbtFloat(Float.NEGATIVE_INFINITY));
        assertParses("Infinity", new NbtDouble(Double.POSITIVE_INFINITY));
    }

    @ParameterizedTest
    @CsvSource({
        "7.038531e-26f, 15ae43fd",
        "-7.038531e-26f, 95ae43fd",
        "1.00000005960464477539062500001f, 3f800001",
        "340282356779733661637539395458142568447f, 7f7fffff",
    })
    void floatIsRoundedOnce(String source, String bits) {
        NbtFloat value = assertInstanceOf(NbtFloat.class, Snbt.parse(source));
        assertEquals(Integer.parseUnsignedInt(bits, 16), Float.floatToRawIntBits(value.value()));
    }

    @ParameterizedTest
    @ValueSource(strings = {
        "1e999", "1e309d", "1e39f", "-1e39f", "340282356779733661637539395458142568448f",
    })
    void decimalOverflowIsRejected(String source) {
        assertFails(source, ErrorCode.MALFORMED_DATA);
    }

    @Test
    void decimalUnderflowBecomesZero() {
        assertParses("1e-999", new NbtDouble(0.0));
        assertParses("1e-999f", new NbtFloat(0.0f));
    }

    @ParameterizedTest
    @ValueSource(ints = {2000, 700000})
    void longDigitsAndLargeExponentCancelOut(int zeros) {
        // 指数の絶対値が大きくても、数字の並びと打ち消し合えば値は範囲に収まる
        String larger = "1" + "0".repeat(zeros) + "e-" + zeros;
        String smaller = "0." + "0".repeat(zeros) + "1e" + (zeros + 1);

        for (String source : new String[] {larger, smaller}) {
            assertParses(source, new NbtDouble(1.0));
            assertParses(source + "f", new NbtFloat(1.0f));
        }
    }

    @Test
    void longDigitsAreRoundedOnce() {
        // 中間の値より少しだけ大きければ切り上がる
        String middle = "1000000059604644775390625" + "0".repeat(1500);
        assertParses(middle + "0e-1525f", new NbtFloat(Float.intBitsToFloat(0x3f800000)));
        assertParses(middle + "1e-1525f", new NbtFloat(Float.intBitsToFloat(0x3f800001)));
    }

    @Test
    void hugeExponentOverflowsOrBecomesZero() {
        assertFails("1e99999999999999999999", ErrorCode.MALFORMED_DATA);
        assertParses("1e-99999999999999999999", new NbtDouble(0.0));
        assertParses("0e99999999999999999999", new NbtDouble(0.0));
    }

    @ParameterizedTest
    @CsvSource(delimiter = '|', value = {
        "bool(1.5)|1", "bool(0.5)|1", "bool(0.0)|0", "bool(-0.0d)|0", "bool(NaN)|1", "bool(2.5f)|1",
        "bool(256)|1", "bool(0L)|0", "bool(true)|1", "bool(1,)|1", "bool (bool(1) , )|1",
    })
    void boolAcceptsAnyNumber(String source, int expected) {
        assertParses(source, new NbtByte((byte) expected));
    }

    @ParameterizedTest
    @ValueSource(strings = {"bool(\"1\")", "bool([1])", "bool()", "bool(,)", "bool(1,,)", "bool(1,2)"})
    void boolRejectsOtherArguments(String source) {
        assertFails(source, ErrorCode.MALFORMED_DATA);
    }

    @Test
    void uuidFollowsFiveHexGroups() {
        assertParses("uuid(\"1-2-3-4-5\")", uuid(1, 0x00020003, 0x00040000, 5));
        assertParses("uuid(\"123456789-1-2-3-4\")", uuid(0x23456789, 0x00010002, 0x00030000, 4));
        assertParses("uuid(\"0123456789-abcdef-0123-4567-89abcdef\")",
                uuid(0x23456789, 0xcdef0123, 0x45670000, 0x89abcdef));
        assertParses("uuid(\"7fffffffffffffff-1-2-3-4\")", uuid(-1, 0x00010002, 0x00030000, 4));
        assertParses("uuid(abcd-1-2-3-4)", uuid(0xabcd, 0x00010002, 0x00030000, 4));
        assertParses("uuid(\"1-2-3-4-5\",)", uuid(1, 0x00020003, 0x00040000, 5));
    }

    private static NbtIntArray uuid(int first, int second, int third, int fourth) {
        return new NbtIntArray(new int[] {first, second, third, fourth});
    }

    @ParameterizedTest
    @ValueSource(strings = {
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
    })
    void uuidRejectsOtherForms(String source) {
        assertFails(source, ErrorCode.MALFORMED_DATA);
    }

    @ParameterizedTest
    @ValueSource(strings = {
        "\"\\N\"", "\"\\Nabc\"", "\"\\N{abc\"", "\"\\N{\"", "\"\\N{}\"", "\"\\N{a_b}\"", "\"\\N",
    })
    void brokenNamedEscapeIsMalformed(String source) {
        assertFails(source, ErrorCode.MALFORMED_DATA);
    }

    @ParameterizedTest
    @ValueSource(strings = {"\"\\N{SNOWMAN}\"", "\"\\N{Snow man-2}\"", "\"\\N{abc}"})
    void namedEscapeIsUnsupported(String source) {
        assertFails(source, ErrorCode.UNSUPPORTED_FEATURE);
    }

    @Test
    void stringsLongerThanTheBinaryLimitAreRejected() {
        String limit = "a".repeat(65535);
        assertParses("\"" + limit + "\"", new NbtString(limit));
        assertFails("\"" + limit + "a\"", ErrorCode.INVALID_ARGUMENT);
        assertFails(limit + "a", ErrorCode.INVALID_ARGUMENT);
        assertFails("{\"" + limit + "a\":1}", ErrorCode.INVALID_ARGUMENT);
        assertFails("{" + limit + "a:1}", ErrorCode.INVALID_ARGUMENT);
        assertFails("\"" + "あ".repeat(21846) + "\"", ErrorCode.INVALID_ARGUMENT);
    }

    private static String nest(String open, String inner, String close, int count) {
        return open.repeat(count) + inner + close.repeat(count);
    }

    @Test
    void nestingUpTo512IsAccepted() {
        Snbt.parse(nest("[", "", "]", 512));
        Snbt.parse(nest("{a:", "1", "}", 511));
        Snbt.parse(nest("{a:", "{}", "}", 511));
        Snbt.parse(nest("[", "[B;1b]", "]", 511));
        assertParses(nest("bool(", "1", ")", 512), new NbtByte((byte) 1));
    }

    @Test
    void nestingBeyond512IsRejected() {
        assertFails(nest("[", "", "]", 513), ErrorCode.LIMIT_EXCEEDED);
        assertFails(nest("{a:", "1", "}", 512), ErrorCode.LIMIT_EXCEEDED);
        assertFails(nest("{a:", "{}", "}", 512), ErrorCode.LIMIT_EXCEEDED);
        assertFails("[".repeat(200000), ErrorCode.LIMIT_EXCEEDED);
        assertFails(nest("bool(", "1", ")", 513), ErrorCode.LIMIT_EXCEEDED);
        assertFails("bool(".repeat(100000), ErrorCode.LIMIT_EXCEEDED);
        assertFails("[I;bool(".repeat(100000), ErrorCode.MALFORMED_DATA);
    }

    @Test
    void writingBeyond512IsRejected() {
        NbtList list = new NbtList();

        // 512段のリストを組み立てる
        for (int i = 1; i < 512; i++) {
            NbtList outer = new NbtList();
            outer.add(list);
            list = outer;
        }

        assertEquals(list, Snbt.parse(Snbt.write(list)));
        assertEquals(list, Snbt.parse(Snbt.writePretty(list)));

        NbtList tooDeep = new NbtList();
        tooDeep.add(list);
        SpringNbtException error = assertThrows(SpringNbtException.class, () -> Snbt.write(tooDeep));
        assertEquals(ErrorCode.LIMIT_EXCEEDED, error.code());
        error = assertThrows(SpringNbtException.class, () -> Snbt.writePretty(tooDeep));
        assertEquals(ErrorCode.LIMIT_EXCEEDED, error.code());
    }

    @Test
    void writingCountsTheLeafValueAsALevel() {
        NbtTag tag = new NbtInt(1);

        // 末端の値を含めて512段のcompoundを組み立てる
        for (int i = 1; i < 512; i++) {
            NbtCompound outer = new NbtCompound();
            outer.set("a", tag);
            tag = outer;
        }

        assertEquals(tag, Snbt.parse(Snbt.write(tag)));
        assertEquals(tag, Snbt.parse(Snbt.writePretty(tag)));

        NbtCompound tooDeep = new NbtCompound();
        tooDeep.set("a", tag);
        SpringNbtException error = assertThrows(SpringNbtException.class, () -> Snbt.write(tooDeep));
        assertEquals(ErrorCode.LIMIT_EXCEEDED, error.code());
        error = assertThrows(SpringNbtException.class, () -> Snbt.writePretty(tooDeep));
        assertEquals(ErrorCode.LIMIT_EXCEEDED, error.code());
    }

    @ParameterizedTest
    @CsvSource({
        "48575188, 220486.12f",
        "39800000, 0.00024414062f",
        "7f7fffff, 3.4028235E38f",
        "ff7fffff, -3.4028235E38f",
        "7f7ffffe, 3.4028233E38f",
        "15ae43fd, 7.038531E-26f",
        "00000001, 1.0E-45f",
    })
    void floatUsesHalfEvenCanonicalDecimal(String bits, String expected) {
        int value = Integer.parseUnsignedInt(bits, 16);
        assertEquals(expected, Snbt.write(new NbtFloat(Float.intBitsToFloat(value))));
        assertEquals(value, Float.floatToRawIntBits(((NbtFloat) Snbt.parse(expected)).value()));
    }

    @ParameterizedTest
    @CsvSource({
        "3e70000000000000, 5.9604644775390625E-8d",
        "0060000000000000, 7.1202363472230444E-307d",
        "7fefffffffffffff, 1.7976931348623157E308d",
        "0000000000000001, 5.0E-324d",
    })
    void doubleUsesHalfEvenCanonicalDecimal(String bits, String expected) {
        long value = Long.parseUnsignedLong(bits, 16);
        assertEquals(expected, Snbt.write(new NbtDouble(Double.longBitsToDouble(value))));
        assertEquals(value, Double.doubleToRawLongBits(((NbtDouble) Snbt.parse(expected)).value()));
    }
}
