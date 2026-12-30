using SpringNBTLibrary.Nbt;

namespace SpringNBTLibrary.Tests;

/// <summary>
/// SNBTの文法の境目
/// 同じ項目を全言語のテストに置く
/// </summary>
public class SnbtSyntaxTests
{
    private static void AssertFails(string source, ErrorCode expected)
    {
        SpringNbtException error = Assert.Throws<SpringNbtException>(() => Snbt.Parse(source));
        Assert.True(expected == error.Code, $"{source}: {error.Code} {error.Message}");
    }

    private static void AssertParses(string source, NbtTag expected)
    {
        NbtTag actual = Snbt.Parse(source);
        Assert.True(expected.Equals(actual), $"{source}: {Snbt.Write(actual)}");
    }

    [Fact]
    public void WhitespaceIsAFixedTable()
    {
        string accepted = "\u0009\u000A\u000B\u000C\u000D\u001C\u001D\u001E\u001F\u0020\u1680"
            + "\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2008\u2009\u200A\u2028\u2029\u205F\u3000";

        // 表にある文字は、値の前後で読み飛ばす
        foreach (char space in accepted)
        {
            AssertParses($"{space}[{space}1{space},{space}2{space}]{space}", new NbtList(TagType.Int, new NbtTag[] { new NbtInt(1), new NbtInt(2) }));
        }

        // 表に無い文字は空白にしない
        foreach (char other in "\u0085\u00A0\u2007\u202F\uFEFF")
        {
            AssertFails($"{other}1", ErrorCode.MalformedData);
            AssertFails($"1{other}", ErrorCode.MalformedData);
        }
    }

    [Theory]
    [InlineData("_1")]
    [InlineData("_1b")]
    [InlineData("__1")]
    [InlineData("_Infinity")]
    [InlineData("_0x10")]
    [InlineData("nand")]
    [InlineData("infd")]
    [InlineData("nanf")]
    [InlineData("nan")]
    [InlineData("infinityf")]
    [InlineData("Infinitys")]
    [InlineData("e5")]
    [InlineData("a+1")]
    public void UnquotedWordsStayStrings(string source)
    {
        AssertParses(source, new NbtString(source));
    }

    [Theory]
    [InlineData("1ff")]
    [InlineData("1dd")]
    [InlineData("2.5df")]
    [InlineData("0o7d")]
    [InlineData("1_")]
    [InlineData("0x_10")]
    [InlineData("0x10_")]
    [InlineData("1i2")]
    [InlineData("1.20.1")]
    [InlineData("007")]
    [InlineData("0_0")]
    [InlineData("0x")]
    [InlineData("0b2")]
    [InlineData("+")]
    [InlineData("-")]
    [InlineData(".")]
    [InlineData("-a")]
    [InlineData("+_1")]
    [InlineData("--1")]
    [InlineData("1.e")]
    [InlineData("1._5")]
    [InlineData(".e1")]
    [InlineData("1e")]
    [InlineData("1uf")]
    [InlineData("1sf")]
    [InlineData("5u")]
    [InlineData("-Infinitys")]
    [InlineData("[1.20.1]")]
    [InlineData("{a:1ff}")]
    public void BrokenNumbersAreRejected(string source)
    {
        AssertFails(source, ErrorCode.MalformedData);
    }

    [Fact]
    public void BooleanWordsIgnoreAsciiCase()
    {
        AssertParses("True", new NbtByte(1));
        AssertParses("TRUE", new NbtByte(1));
        AssertParses("False", new NbtByte(0));
        AssertParses("tRuE", new NbtByte(1));
    }

    [Theory]
    [InlineData("63000000000000000000L")]
    [InlineData("[L;63000000000000000000L]")]
    [InlineData("0x1123456789ABCDEF0L")]
    [InlineData("0x1FFFFFFFFFFFFFFFFuL")]
    [InlineData("18446744073709551616uL")]
    [InlineData("9223372036854775808L")]
    [InlineData("-9223372036854775809L")]
    public void IntegerOverflowIsRejected(string source)
    {
        AssertFails(source, ErrorCode.MalformedData);
    }

    [Fact]
    public void IntegerLimitsAreAccepted()
    {
        AssertParses("-9223372036854775808L", new NbtLong(long.MinValue));
        AssertParses("18446744073709551615uL", new NbtLong(-1));
        AssertParses("-2147483648", new NbtInt(int.MinValue));
    }

    [Theory]
    [InlineData("-1ub")]
    [InlineData("-200ub")]
    [InlineData("-1us")]
    [InlineData("-1uL")]
    [InlineData("-0ub")]
    [InlineData("-0x1")]
    [InlineData("-0b1")]
    public void NegativeUnsignedIsRejected(string source)
    {
        AssertFails(source, ErrorCode.MalformedData);
    }

    [Fact]
    public void HexAndBinaryAreUnsignedByDefault()
    {
        AssertParses("0xFFFFFFFF", new NbtInt(-1));
        AssertParses("0b11111111b", new NbtByte(-1));
        AssertParses("0xFFFFs", new NbtShort(-1));
        AssertParses("0xFFFFFFFFFFFFFFFFL", new NbtLong(-1));
        AssertFails("0x100000000", ErrorCode.MalformedData);
        AssertParses("0xFFub", new NbtByte(-1));
        AssertParses("0x7Fsb", new NbtByte(127));
        AssertFails("0x80sb", ErrorCode.MalformedData);
        AssertParses("-0x80sb", new NbtByte(-128));
        AssertParses("0x1b", new NbtInt(27));
        AssertParses("0X1F", new NbtInt(31));
        AssertParses("0B11", new NbtInt(3));
    }

    [Fact]
    public void IntegerSuffixes()
    {
        AssertParses("1i", new NbtInt(1));
        AssertParses("1I", new NbtInt(1));
        AssertParses("5ui", new NbtInt(5));
        AssertParses("5si", new NbtInt(5));
        AssertParses("1sb", new NbtByte(1));
        AssertParses("1SS", new NbtShort(1));
        AssertParses("1sl", new NbtLong(1));
        AssertParses("0sb", new NbtByte(0));
        AssertParses("0ub", new NbtByte(0));
        AssertParses("0b", new NbtByte(0));
    }

    [Fact]
    public void TypedArrayElementsUseTheElementWidth()
    {
        AssertParses("[B;0xFF]", new NbtByteArray(new sbyte[] { -1 }));
        AssertParses("[L;0xFFFFFFFFFFFFFFFF]", new NbtLongArray(new long[] { -1 }));
        AssertParses("[L;5000000000]", new NbtLongArray(new long[] { 5000000000 }));
        AssertParses("[I;0xFFFFFFFF]", new NbtIntArray(new[] { -1 }));
        AssertParses("[B;200ub]", new NbtByteArray(new sbyte[] { -56 }));
        AssertParses("[I;255ub]", new NbtIntArray(new[] { -1 }));
        AssertParses("[B;true,FALSE,1L,]", new NbtByteArray(new sbyte[] { 1, 0, 1 }));
        AssertParses("[B;bool(5)]", new NbtByteArray(new sbyte[] { 1 }));
    }

    [Theory]
    [InlineData("[B;200]")]
    [InlineData("[B;0x100]")]
    [InlineData("[B;128L]")]
    [InlineData("[I;2147483648]")]
    [InlineData("[I;\"1\"]")]
    [InlineData("[I;{}]")]
    [InlineData("[I;[1]]")]
    [InlineData("[I;1.0]")]
    [InlineData("[I;a]")]
    [InlineData("[B;bool(0xFF00000000)]")]
    [InlineData("[B;,]")]
    public void TypedArrayRejectsOtherElements(string source)
    {
        AssertFails(source, ErrorCode.MalformedData);
    }

    [Fact]
    public void TypedArrayPrefixAllowsWhitespace()
    {
        NbtByteArray one = new NbtByteArray(new sbyte[] { 1 });
        AssertParses("[ B;1b]", one);
        AssertParses("[B ;1b]", one);
        AssertParses("[ I ; 1, 2 ]", new NbtIntArray(new[] { 1, 2 }));
        AssertParses("[L\n;]", new NbtLongArray(Array.Empty<long>()));
    }

    [Theory]
    [InlineData("NaN")]
    [InlineData("-NaN")]
    [InlineData("+NaNd")]
    public void DoubleNaNUsesTheCanonicalBits(string source)
    {
        NbtDouble value = Assert.IsType<NbtDouble>(Snbt.Parse(source));
        Assert.Equal(0x7ff8000000000000L, BitConverter.DoubleToInt64Bits(value.Value));
    }

    [Theory]
    [InlineData("NaNf")]
    [InlineData("-NaNf")]
    public void FloatNaNUsesTheCanonicalBits(string source)
    {
        NbtFloat value = Assert.IsType<NbtFloat>(Snbt.Parse(source));
        Assert.Equal(0x7fc00000, BitConverter.SingleToInt32Bits(value.Value));
    }

    [Fact]
    public void InfinityTakesASignAndASuffix()
    {
        AssertParses("+Infinityd", new NbtDouble(double.PositiveInfinity));
        AssertParses("-Infinityf", new NbtFloat(float.NegativeInfinity));
        AssertParses("Infinity", new NbtDouble(double.PositiveInfinity));
    }

    [Theory]
    [InlineData("7.038531e-26f", 0x15ae43fdu)]
    [InlineData("-7.038531e-26f", 0x95ae43fdu)]
    [InlineData("1.00000005960464477539062500001f", 0x3f800001u)]
    [InlineData("340282356779733661637539395458142568447f", 0x7f7fffffu)]
    public void FloatIsRoundedOnce(string source, uint bits)
    {
        NbtFloat value = Assert.IsType<NbtFloat>(Snbt.Parse(source));
        Assert.Equal(bits, BitConverter.SingleToUInt32Bits(value.Value));
    }

    [Theory]
    [InlineData("1e999")]
    [InlineData("1e309d")]
    [InlineData("1e39f")]
    [InlineData("-1e39f")]
    [InlineData("340282356779733661637539395458142568448f")]
    public void DecimalOverflowIsRejected(string source)
    {
        AssertFails(source, ErrorCode.MalformedData);
    }

    [Fact]
    public void DecimalUnderflowBecomesZero()
    {
        AssertParses("1e-999", new NbtDouble(0.0));
        AssertParses("1e-999f", new NbtFloat(0.0f));
    }

    [Theory]
    [InlineData(2000)]
    [InlineData(700000)]
    public void LongDigitsAndLargeExponentCancelOut(int zeros)
    {
        // 指数の絶対値が大きくても、数字の並びと打ち消し合えば値は範囲に収まる
        string larger = $"1{new string('0', zeros)}e-{zeros}";
        string smaller = $"0.{new string('0', zeros)}1e{zeros + 1}";

        foreach (string source in new[] { larger, smaller })
        {
            AssertParses(source, new NbtDouble(1.0));
            AssertParses(source + "f", new NbtFloat(1.0f));
        }
    }

    [Fact]
    public void LongDigitsAreRoundedOnce()
    {
        // 中間の値より少しだけ大きければ切り上がる
        string middle = "1000000059604644775390625" + new string('0', 1500);
        AssertParses(middle + "0e-1525f", new NbtFloat(BitConverter.UInt32BitsToSingle(0x3f800000u)));
        AssertParses(middle + "1e-1525f", new NbtFloat(BitConverter.UInt32BitsToSingle(0x3f800001u)));
    }

    [Fact]
    public void HugeExponentOverflowsOrBecomesZero()
    {
        AssertFails("1e99999999999999999999", ErrorCode.MalformedData);
        AssertParses("1e-99999999999999999999", new NbtDouble(0.0));
        AssertParses("0e99999999999999999999", new NbtDouble(0.0));
    }

    [Theory]
    [InlineData("bool(1.5)", 1)]
    [InlineData("bool(0.5)", 1)]
    [InlineData("bool(0.0)", 0)]
    [InlineData("bool(-0.0d)", 0)]
    [InlineData("bool(NaN)", 1)]
    [InlineData("bool(2.5f)", 1)]
    [InlineData("bool(256)", 1)]
    [InlineData("bool(0L)", 0)]
    [InlineData("bool(true)", 1)]
    [InlineData("bool(1,)", 1)]
    [InlineData("bool (bool(1) , )", 1)]
    public void BoolAcceptsAnyNumber(string source, int expected)
    {
        AssertParses(source, new NbtByte((sbyte)expected));
    }

    [Theory]
    [InlineData("bool(\"1\")")]
    [InlineData("bool([1])")]
    [InlineData("bool()")]
    [InlineData("bool(,)")]
    [InlineData("bool(1,,)")]
    [InlineData("bool(1,2)")]
    public void BoolRejectsOtherArguments(string source)
    {
        AssertFails(source, ErrorCode.MalformedData);
    }

    [Theory]
    [InlineData("uuid(\"1-2-3-4-5\")", 1, 0x00020003, 0x00040000, 5)]
    [InlineData("uuid(\"123456789-1-2-3-4\")", 0x23456789, 0x00010002, 0x00030000, 4)]
    [InlineData("uuid(\"0123456789-abcdef-0123-4567-89abcdef\")", 0x23456789, unchecked((int)0xcdef0123), 0x45670000, unchecked((int)0x89abcdef))]
    [InlineData("uuid(\"7fffffffffffffff-1-2-3-4\")", -1, 0x00010002, 0x00030000, 4)]
    [InlineData("uuid(abcd-1-2-3-4)", 0xabcd, 0x00010002, 0x00030000, 4)]
    [InlineData("uuid(\"1-2-3-4-5\",)", 1, 0x00020003, 0x00040000, 5)]
    public void UuidFollowsFiveHexGroups(string source, int first, int second, int third, int fourth)
    {
        AssertParses(source, new NbtIntArray(new[] { first, second, third, fourth }));
    }

    [Theory]
    [InlineData("uuid(\"00112233445566778899aabbccddeeff\")")]
    [InlineData("uuid(\"{00112233-4455-6677-8899-aabbccddeeff}\")")]
    [InlineData("uuid(\"(00112233-4455-6677-8899-aabbccddeeff)\")")]
    [InlineData("uuid(\"urn:uuid:00112233-4455-6677-8899-aabbccddeeff\")")]
    [InlineData("uuid(\" 1-2-3-4-5\")")]
    [InlineData("uuid(\"+1-2-3-4-5\")")]
    [InlineData("uuid(\"1_1-2-3-4-5\")")]
    [InlineData("uuid(\"1-2-3-4-5-6\")")]
    [InlineData("uuid(\"1--3-4-5\")")]
    [InlineData("uuid(\"8000000000000000-1-2-3-4\")")]
    [InlineData("uuid(\"00112233-4455-6677-8899-aabbccddeeff0\")")]
    [InlineData("uuid(\"ああああああああああaa\")")]
    [InlineData("uuid(\"aaaaaaaあaaaaaaaaaaaaaaaaaaaaaa\")")]
    [InlineData("uuid(\"\uFF11-2-3-4-5\")")]
    [InlineData("uuid(1)")]
    public void UuidRejectsOtherForms(string source)
    {
        AssertFails(source, ErrorCode.MalformedData);
    }

    [Theory]
    [InlineData("\"\\N\"")]
    [InlineData("\"\\Nabc\"")]
    [InlineData("\"\\N{abc\"")]
    [InlineData("\"\\N{\"")]
    [InlineData("\"\\N{}\"")]
    [InlineData("\"\\N{a_b}\"")]
    [InlineData("\"\\N")]
    public void BrokenNamedEscapeIsMalformed(string source)
    {
        AssertFails(source, ErrorCode.MalformedData);
    }

    [Theory]
    [InlineData("\"\\N{SNOWMAN}\"")]
    [InlineData("\"\\N{Snow man-2}\"")]
    [InlineData("\"\\N{abc}")]
    public void NamedEscapeIsUnsupported(string source)
    {
        AssertFails(source, ErrorCode.UnsupportedFeature);
    }

    [Fact]
    public void StringsLongerThanTheBinaryLimitAreRejected()
    {
        string limit = new string('a', 65535);
        AssertParses($"\"{limit}\"", new NbtString(limit));
        AssertFails($"\"{limit}a\"", ErrorCode.InvalidArgument);
        AssertFails($"{limit}a", ErrorCode.InvalidArgument);
        AssertFails($"{{\"{limit}a\":1}}", ErrorCode.InvalidArgument);
        AssertFails($"{{{limit}a:1}}", ErrorCode.InvalidArgument);
        AssertFails($"\"{new string('あ', 21846)}\"", ErrorCode.InvalidArgument);
    }

    private static string Nest(string open, string inner, string close, int count)
    {
        return string.Concat(Enumerable.Repeat(open, count)) + inner + string.Concat(Enumerable.Repeat(close, count));
    }

    [Fact]
    public void NestingUpTo512IsAccepted()
    {
        Snbt.Parse(Nest("[", "", "]", 512));
        Snbt.Parse(Nest("{a:", "1", "}", 511));
        Snbt.Parse(Nest("{a:", "{}", "}", 511));
        Snbt.Parse(Nest("[", "[B;1b]", "]", 511));
        AssertParses(Nest("bool(", "1", ")", 512), new NbtByte(1));
    }

    [Fact]
    public void NestingBeyond512IsRejected()
    {
        AssertFails(Nest("[", "", "]", 513), ErrorCode.LimitExceeded);
        AssertFails(Nest("{a:", "1", "}", 512), ErrorCode.LimitExceeded);
        AssertFails(Nest("{a:", "{}", "}", 512), ErrorCode.LimitExceeded);
        AssertFails(new string('[', 200000), ErrorCode.LimitExceeded);
        AssertFails(Nest("bool(", "1", ")", 513), ErrorCode.LimitExceeded);
        AssertFails(string.Concat(Enumerable.Repeat("bool(", 100000)), ErrorCode.LimitExceeded);
        AssertFails(string.Concat(Enumerable.Repeat("[I;bool(", 100000)), ErrorCode.MalformedData);
    }

    [Fact]
    public void WritingBeyond512IsRejected()
    {
        NbtList list = new NbtList();

        // 512段のリストを組み立てる
        for (int i = 1; i < 512; i++)
        {
            NbtList outer = new NbtList();
            outer.Add(list);
            list = outer;
        }

        Assert.Equal(list, Snbt.Parse(Snbt.Write(list)));
        Assert.Equal(list, Snbt.Parse(Snbt.WritePretty(list)));

        NbtList tooDeep = new NbtList();
        tooDeep.Add(list);
        SpringNbtException error = Assert.Throws<SpringNbtException>(() => Snbt.Write(tooDeep));
        Assert.Equal(ErrorCode.LimitExceeded, error.Code);
        error = Assert.Throws<SpringNbtException>(() => Snbt.WritePretty(tooDeep));
        Assert.Equal(ErrorCode.LimitExceeded, error.Code);
    }

    [Fact]
    public void WritingCountsTheLeafValueAsALevel()
    {
        NbtTag tag = new NbtInt(1);

        // 末端の値を含めて512段のcompoundを組み立てる
        for (int i = 1; i < 512; i++)
        {
            NbtCompound outer = new NbtCompound();
            outer.Set("a", tag);
            tag = outer;
        }

        // Assert.Equalはcompoundを列挙して比べるのでスタックが尽きる
        // タグ自身の比較を使う
        Assert.True(tag.Equals(Snbt.Parse(Snbt.Write(tag))));
        Assert.True(tag.Equals(Snbt.Parse(Snbt.WritePretty(tag))));

        NbtCompound tooDeep = new NbtCompound();
        tooDeep.Set("a", tag);
        SpringNbtException error = Assert.Throws<SpringNbtException>(() => Snbt.Write(tooDeep));
        Assert.Equal(ErrorCode.LimitExceeded, error.Code);
        error = Assert.Throws<SpringNbtException>(() => Snbt.WritePretty(tooDeep));
        Assert.Equal(ErrorCode.LimitExceeded, error.Code);
    }

    [Theory]
    [InlineData(0x48575188u, "220486.12f")]
    [InlineData(0x39800000u, "0.00024414062f")]
    [InlineData(0x7f7fffffu, "3.4028235E38f")]
    [InlineData(0xff7fffffu, "-3.4028235E38f")]
    [InlineData(0x7f7ffffeu, "3.4028233E38f")]
    [InlineData(0x15ae43fdu, "7.038531E-26f")]
    [InlineData(0x00000001u, "1.0E-45f")]
    public void FloatUsesHalfEvenCanonicalDecimal(uint bits, string expected)
    {
        NbtFloat value = new NbtFloat(BitConverter.UInt32BitsToSingle(bits));
        Assert.Equal(expected, Snbt.Write(value));
        Assert.Equal(bits, BitConverter.SingleToUInt32Bits(((NbtFloat)Snbt.Parse(expected)).Value));
    }

    [Theory]
    [InlineData(0x3e70000000000000UL, "5.9604644775390625E-8d")]
    [InlineData(0x0060000000000000UL, "7.1202363472230444E-307d")]
    [InlineData(0x7fefffffffffffffUL, "1.7976931348623157E308d")]
    [InlineData(0x0000000000000001UL, "5.0E-324d")]
    public void DoubleUsesHalfEvenCanonicalDecimal(ulong bits, string expected)
    {
        NbtDouble value = new NbtDouble(BitConverter.UInt64BitsToDouble(bits));
        Assert.Equal(expected, Snbt.Write(value));
        Assert.Equal(bits, BitConverter.DoubleToUInt64Bits(((NbtDouble)Snbt.Parse(expected)).Value));
    }
}
