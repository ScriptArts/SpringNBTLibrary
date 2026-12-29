using System.Globalization;
using System.Text;

namespace SpringNBTLibrary.Nbt;

/// <summary>
/// SNBT (Stringified NBT)のパーサ
/// </summary>
internal sealed class SnbtParser
{
    /// <summary>ネストの深さの上限
    /// バイナリの読み込みの既定値と同じ</summary>
    internal const int MaxDepth = 512;

    /// <summary>.NETの小数の解析へそのまま渡せる指数の絶対値の上限
    /// これを超える指数は解析の側で別の値に置き換えられる</summary>
    private const int MaxNativeExponent = 1000;

    private readonly string text;
    private int position;

    /// <summary>入れ子になっているbool() / uuid()の数</summary>
    private int functionDepth;

    internal SnbtParser(string text)
    {
        this.text = text;
        this.position = 0;
    }

    /// <summary>入力全体を1つの値として読む
    /// 末尾に余りがあれば例外</summary>
    internal NbtTag ParseWhole()
    {
        NbtTag value = ParseValue(1);
        SkipWhitespace();

        // 値の後に余分な文字が残っていたら、書き手の意図と違う解釈をしている
        if (position < text.Length)
        {
            throw Malformed($"値の後に余分な文字がある: '{text[position]}'");
        }

        return value;
    }

    /// <summary>値を1つ読む
    /// 深さはバイナリの読み込みと同じく、ルートを1段目として数える</summary>
    private NbtTag ParseValue(int depth)
    {
        SkipWhitespace();
        CheckDepth(depth);

        if (position >= text.Length)
        {
            throw Malformed("値が来るべき位置で入力が尽きた");
        }

        char c = text[position];

        if (c == '{')
        {
            return ParseCompound(depth);
        }

        if (c == '[')
        {
            return ParseListOrArray(depth);
        }

        if (c == '"' || c == '\'')
        {
            return new NbtString(ParseQuotedString());
        }

        return ParseUnquoted(depth, TagType.Int);
    }

    /// <summary>深さが上限を超えていたら例外
    /// 再帰でスタックが尽きる前に止める</summary>
    internal static void CheckDepth(int depth)
    {
        if (depth > MaxDepth)
        {
            throw SpringNbtException.LimitExceeded($"SNBTのネストが深すぎる (上限 {MaxDepth})");
        }
    }

    private NbtCompound ParseCompound(int depth)
    {
        Expect('{');
        NbtCompound compound = new NbtCompound();
        SkipWhitespace();

        // 空のCompound
        if (Peek() == '}')
        {
            position += 1;
            return compound;
        }

        // 要素を1つずつ読む
        while (true)
        {
            SkipWhitespace();

            // 末尾カンマの直後に閉じ括弧が来る形を許す
            if (Peek() == '}')
            {
                position += 1;
                return compound;
            }

            string key = ParseKey();
            SkipWhitespace();
            Expect(':');
            NbtTag value = ParseValue(depth + 1);
            compound.Set(key, value);

            SkipWhitespace();
            char next = Peek();

            // カンマがあれば次の要素へ進む
            // 無ければ閉じ括弧のはず
            if (next == ',')
            {
                position += 1;
            }
            else if (next == '}')
            {
                position += 1;
                return compound;
            }
            else
            {
                throw Malformed($"Compound の区切りが不正: '{next}'");
            }
        }
    }

    private NbtTag ParseListOrArray(int depth)
    {
        Expect('[');
        int afterBracket = position;

        // "[B;"のような型付き配列かどうかを先に判定する
        // 型の文字の前後には空白を置ける
        SkipWhitespace();
        char marker = PeekOrNul();

        // 型の文字で始まる場合は、型付き配列かを調べる
        if (marker == 'B' || marker == 'I' || marker == 'L')
        {
            position += 1;
            SkipWhitespace();

            // 後ろに;があれば型付き配列
            if (PeekOrNul() == ';')
            {
                position += 1;
                return ParseTypedArray(marker, depth);
            }
        }

        // 型付き配列でなければ、角括弧の直後に戻ってListとして読む
        position = afterBracket;
        return ParseList(depth);
    }

    private NbtList ParseList(int depth)
    {
        NbtList list = new NbtList();
        SkipWhitespace();

        // 空のリスト
        if (Peek() == ']')
        {
            position += 1;
            return list;
        }

        // 要素を1つずつ読む
        while (true)
        {
            SkipWhitespace();

            // 末尾カンマの直後に閉じ括弧が来る形を許す
            if (Peek() == ']')
            {
                position += 1;
                return list;
            }

            NbtTag value = ParseValue(depth + 1);

            // 異種リストはバイナリNBTへ写せないため受理しない
            if (list.ElementType != TagType.End && list.ElementType != value.Type)
            {
                throw Malformed(
                    $"リストに異なる型が混在している: {list.ElementType.AsString()} と {value.Type.AsString()}");
            }

            list.Add(value);

            SkipWhitespace();
            char next = Peek();

            // カンマがあれば次の要素へ進む
            // 無ければ閉じ括弧のはず
            if (next == ',')
            {
                position += 1;
            }
            else if (next == ']')
            {
                position += 1;
                return list;
            }
            else
            {
                throw Malformed($"リストの区切りが不正: '{next}'");
            }
        }
    }

    private NbtTag ParseTypedArray(char marker, int depth)
    {
        TagType elementType = TagType.Int;

        // 接尾辞の無い整数は、配列の要素の型で読む
        if (marker == 'B')
        {
            elementType = TagType.Byte;
        }
        else if (marker == 'L')
        {
            elementType = TagType.Long;
        }

        List<long> values = new List<long>();
        SkipWhitespace();

        // 空でなければ要素を読む
        if (Peek() == ']')
        {
            position += 1;
        }
        else
        {
            // 閉じ括弧が来るまで要素を読み続ける
            while (true)
            {
                SkipWhitespace();

                // 末尾カンマの直後に閉じ括弧が来る形を許す
                if (Peek() == ']')
                {
                    position += 1;
                    break;
                }

                NbtTag element = ParseArrayElement(elementType, depth);
                values.Add(ToIntegral(element));

                SkipWhitespace();
                char next = Peek();

                // カンマがあれば次の要素へ進む
                // 無ければ閉じ括弧のはず
                if (next == ',')
                {
                    position += 1;
                }
                else if (next == ']')
                {
                    position += 1;
                    break;
                }
                else
                {
                    throw Malformed($"配列の区切りが不正: '{next}'");
                }
            }
        }

        // [B;はTAG_Byte_Array
        if (marker == 'B')
        {
            sbyte[] result = new sbyte[values.Count];

            // 各要素がByteの範囲に収まるか確認しながら詰める
            for (int i = 0; i < values.Count; i++)
            {
                if (values[i] < sbyte.MinValue || values[i] > sbyte.MaxValue)
                {
                    throw Malformed($"ByteArray の要素が範囲外: {values[i]}");
                }

                result[i] = (sbyte)values[i];
            }

            return new NbtByteArray(result);
        }

        // [I;はTAG_Int_Array
        // 残りはTAG_Long_Array
        if (marker == 'I')
        {
            int[] result = new int[values.Count];

            // 各要素がIntの範囲に収まるか確認しながら詰める
            for (int i = 0; i < values.Count; i++)
            {
                if (values[i] < int.MinValue || values[i] > int.MaxValue)
                {
                    throw Malformed($"IntArray の要素が範囲外: {values[i]}");
                }

                result[i] = (int)values[i];
            }

            return new NbtIntArray(result);
        }

        return new NbtLongArray(values.ToArray());
    }

    /// <summary>型付き配列の要素を1つ読む
    /// 要素は配列の中に直接並ぶので、深さには数えない</summary>
    private NbtTag ParseArrayElement(TagType elementType, int depth)
    {
        SkipWhitespace();
        char first = Peek();

        // 入れ子や文字列は整数にならないので、読み進める前に弾く
        // ここで読み進めると、深さを数えないまま再帰が続いてしまう
        if (first == '{' || first == '[' || first == '"' || first == '\'')
        {
            throw Malformed($"型付き配列の要素が整数でない: '{first}'");
        }

        return ParseUnquoted(depth, elementType);
    }

    /// <summary>整数タグから値を取り出す
    /// 整数以外なら例外</summary>
    private long ToIntegral(NbtTag tag)
    {
        switch (tag)
        {
            case NbtByte value:
                return value.Value;
            case NbtShort value:
                return value.Value;
            case NbtInt value:
                return value.Value;
            case NbtLong value:
                return value.Value;
            default:
                throw Malformed($"型付き配列の要素が整数でない: {tag.Type.AsString()}");
        }
    }

    private string ParseKey()
    {
        char c = Peek();

        // 引用符で始まるキーは、エスケープを解いて読む
        if (c == '"' || c == '\'')
        {
            string quoted = ParseQuotedString();

            // バイナリの読み込みと同じく、キーには孤立サロゲートを許さない
            if (Mutf8.HasLoneSurrogate(quoted))
            {
                throw Malformed("Compound のキーが UTF-8 に写せない（孤立サロゲートを含む）");
            }

            CheckKeyLength(quoted);
            return quoted;
        }

        string bare = ReadBareToken();

        if (bare.Length == 0)
        {
            throw Malformed("Compound のキーが空");
        }

        CheckKeyLength(bare);
        return bare;
    }

    /// <summary>バイナリNBTに書けない長さのキーは、解析の時点で弾く
    /// 文字列の値は<see cref="NbtString"/>が同じ検査をする</summary>
    private static void CheckKeyLength(string key)
    {
        // 1文字は最大3バイトなので、短いキーは数えなくてよい
        if (key.Length <= Mutf8.MaxByteLength / 3)
        {
            return;
        }

        if (Mutf8.ByteLength(key) > Mutf8.MaxByteLength)
        {
            throw SpringNbtException.InvalidArgument(
                $"キーが長すぎる: MUTF-8で{Mutf8.MaxByteLength}バイトを超える");
        }
    }

    private string ParseQuotedString()
    {
        char quote = text[position];
        position += 1;
        StringBuilder builder = new StringBuilder();

        // 閉じ引用符が来るまで読む
        while (true)
        {
            if (position >= text.Length)
            {
                throw Malformed("文字列が閉じられていない");
            }

            char c = text[position];

            // 開いたときと同じ引用符に出会ったら文字列の終わり
            if (c == quote)
            {
                position += 1;
                return builder.ToString();
            }

            // 逆スラッシュの次はエスケープとして読む
            if (c == '\\')
            {
                position += 1;
                AppendEscape(builder);
            }
            else
            {
                builder.Append(c);
                position += 1;
            }
        }
    }

    private void AppendEscape(StringBuilder builder)
    {
        if (position >= text.Length)
        {
            throw Malformed("エスケープが途中で切れている");
        }

        char c = text[position];
        position += 1;

        switch (c)
        {
            case '\\':
                builder.Append('\\');
                return;
            case '"':
                builder.Append('"');
                return;
            case '\'':
                builder.Append('\'');
                return;
            case 'b':
                builder.Append('\b');
                return;
            case 's':
                builder.Append(' ');
                return;
            case 't':
                builder.Append('\t');
                return;
            case 'n':
                builder.Append('\n');
                return;
            case 'f':
                builder.Append('\f');
                return;
            case 'r':
                builder.Append('\r');
                return;
            case 'x':
                builder.Append((char)ReadHexDigits(2));
                return;
            case 'u':
                builder.Append((char)ReadHexDigits(4));
                return;
            case 'U':
                AppendCodePoint(builder, ReadHexDigits(8));
                return;
            case 'N':
                AppendNamedCharacter(builder);
                return;
            default:
                throw Malformed($"未知のエスケープ: '\\{c}'");
        }
    }

    private long ReadHexDigits(int count)
    {
        if (position + count > text.Length)
        {
            throw Malformed("エスケープの16進数字が足りない");
        }

        long value = 0;

        // 指定桁数ぶん16進数字を読む
        for (int i = 0; i < count; i++)
        {
            char c = text[position + i];
            int digit = HexDigitValue(c);

            if (digit < 0)
            {
                throw Malformed($"エスケープに16進数字でない文字がある: '{c}'");
            }

            value = (value * 16) + digit;
        }

        position += count;
        return value;
    }

    private void AppendCodePoint(StringBuilder builder, long codePoint)
    {
        // Unicodeのコードポイント範囲を外れていないか確認する
        if (codePoint < 0 || codePoint > 0x10FFFF)
        {
            throw Malformed($"コードポイントが範囲外: U+{codePoint:X}");
        }

        // サロゲートの範囲は、\uXXXXと同じくそのコード単位を1つ置く
        if (codePoint >= 0xD800 && codePoint <= 0xDFFF)
        {
            builder.Append((char)codePoint);
            return;
        }

        builder.Append(char.ConvertFromUtf32((int)codePoint));
    }

    /// <summary>Unicode文字名によるエスケープ<c>\N{...}</c>を読む</summary>
    private void AppendNamedCharacter(StringBuilder builder)
    {
        // \N{名前}の形になっていなければ、壊れた入力とする
        if (PeekOrNul() != '{')
        {
            throw Malformed("文字名エスケープに '{' が無い");
        }

        position += 1;
        int start = position;

        // 名前に使える文字を読み進める
        while (position < text.Length && IsNameChar(text[position]))
        {
            position += 1;
        }

        if (position == start || PeekOrNul() != '}')
        {
            throw Malformed("文字名エスケープの名前が不正");
        }

        string name = text.Substring(start, position - start);
        position += 1;

        // .NETにはUnicode文字名の表が無い
        // 実装間で表が揃わないため対応しない
        throw new SpringNbtException(
            ErrorCode.UnsupportedFeature,
            $"文字名によるエスケープには対応していない: \\N{{{name}}}");
    }

    /// <summary>Unicodeの文字名に使える文字か</summary>
    private static bool IsNameChar(char c)
    {
        return char.IsAsciiLetterOrDigit(c) || c == '-' || c == ' ';
    }

    /// <summary>引用符なしの値を読む
    /// 接尾辞の無い整数は<paramref name="integerType"/>で読む</summary>
    private NbtTag ParseUnquoted(int depth, TagType integerType)
    {
        string token = ReadBareToken();

        if (token.Length == 0)
        {
            throw Malformed($"値が来るべき位置に解釈できない文字がある: '{PeekOrNul()}'");
        }

        // bool(...) / uuid(...)の関数呼び出し
        SkipWhitespace();
        if (PeekOrNul() == '(' && (token == "bool" || token == "uuid"))
        {
            return ParseFunction(token, depth);
        }

        // trueとfalseは、ASCIIの大文字と小文字を区別しない
        if (string.Equals(token, "true", StringComparison.OrdinalIgnoreCase))
        {
            return new NbtByte(1);
        }

        if (string.Equals(token, "false", StringComparison.OrdinalIgnoreCase))
        {
            return new NbtByte(0);
        }

        NbtTag? special = TryParseSpecial(token);

        if (special is not null)
        {
            return special;
        }

        // 数字や符号で始まる値は数値として読む
        // 文法に合わなければ文字列にせずエラーにする
        char head = token[0];

        if (head == '+' || head == '-' || head == '.' || char.IsAsciiDigit(head))
        {
            return ParseNumber(token, integerType);
        }

        return new NbtString(token);
    }

    private NbtTag ParseFunction(string name, int depth)
    {
        Expect('(');

        // 引数の入れ子は値の深さに含めず、関数だけで数える
        functionDepth += 1;
        CheckDepth(functionDepth);
        SkipWhitespace();
        char first = PeekOrNul();

        // 引数は数値か文字列だけなので、入れ子は読み進める前に弾く
        if (first == '{' || first == '[')
        {
            throw Malformed($"{name}()の引数に入れ子は渡せない");
        }

        NbtTag argument = ParseValue(depth);
        SkipWhitespace();

        // 引数の後ろのカンマは許す
        if (PeekOrNul() == ',')
        {
            position += 1;
        }

        Expect(')');
        functionDepth -= 1;

        if (name == "bool")
        {
            return ToBoolean(argument);
        }

        return UuidToIntArray(argument);
    }

    /// <summary><c>bool()</c>の結果を作る
    /// 0以外の数値は1、NaNも1になる</summary>
    private NbtByte ToBoolean(NbtTag argument)
    {
        double number = argument switch
        {
            NbtByte value => value.Value,
            NbtShort value => value.Value,
            NbtInt value => value.Value,
            NbtLong value => value.Value,
            NbtFloat value => value.Value,
            NbtDouble value => value.Value,
            _ => throw Malformed($"bool()の引数が数値でない: {argument.Type.AsString()}"),
        };

        if (number != 0)
        {
            return new NbtByte(1);
        }

        return new NbtByte(0);
    }

    /// <summary>
    /// <c>uuid()</c>の引数をIntArrayへ変換する
    /// Minecraftと同じく、5つの16進数字の並びを<c>-</c>でつないだ36文字以下の文字列を受け取る
    /// </summary>
    private NbtIntArray UuidToIntArray(NbtTag argument)
    {
        if (argument is not NbtString stringTag)
        {
            throw Malformed("uuid() の引数は文字列でなければならない");
        }

        string source = stringTag.Value;
        string[] parts = source.Split('-');

        if (source.Length > 36 || parts.Length != 5)
        {
            throw Malformed($"UUID として解釈できない: {source}");
        }

        ulong[] groups = new ulong[5];

        // 各部分は短くても長くてもよく、下位の桁だけを使う
        for (int i = 0; i < parts.Length; i++)
        {
            groups[i] = ParseUuidGroup(parts[i], source);
        }

        ulong most = ((groups[0] & 0xFFFFFFFFUL) << 32) | ((groups[1] & 0xFFFFUL) << 16) | (groups[2] & 0xFFFFUL);
        ulong least = ((groups[3] & 0xFFFFUL) << 48) | (groups[4] & 0xFFFFFFFFFFFFUL);

        // UUIDを上位から32bitずつ4要素のIntArrayへ写す
        return new NbtIntArray(new[]
        {
            unchecked((int)(most >> 32)),
            unchecked((int)most),
            unchecked((int)(least >> 32)),
            unchecked((int)least),
        });
    }

    /// <summary>UUIDの1つの部分を16進数として読む
    /// 2の63乗以上は受け取らない</summary>
    private ulong ParseUuidGroup(string part, string source)
    {
        if (part.Length == 0)
        {
            throw Malformed($"UUID として解釈できない: {source}");
        }

        ulong value = 0;

        // 1桁ずつ積み上げ、桁があふれる前に打ち切る
        foreach (char c in part)
        {
            int digit = HexDigitValue(c);

            if (digit < 0 || value > (long.MaxValue - (ulong)digit) / 16)
            {
                throw Malformed($"UUID として解釈できない: {source}");
            }

            value = (value * 16) + (ulong)digit;
        }

        return value;
    }

    /// <summary><c>Infinity</c>と<c>NaN</c>を読む
    /// 特殊値の綴りでなければnullを返す</summary>
    private static NbtTag? TryParseSpecial(string token)
    {
        bool negative = token[0] == '-';
        int start = 0;
        int end = token.Length;
        char width = '\0';

        // 先頭の符号を外す
        if (token[0] == '+' || token[0] == '-')
        {
            start = 1;
        }

        char last = token[end - 1];

        // 末尾のfとdは型の接尾辞
        if (last == 'f' || last == 'F' || last == 'd' || last == 'D')
        {
            width = char.ToLowerInvariant(last);
            end -= 1;
        }

        if (end <= start)
        {
            return null;
        }

        ReadOnlySpan<char> body = token.AsSpan(start, end - start);

        // NaNは符号に関わらず、決まったビット列にする
        if (body.SequenceEqual("NaN"))
        {
            if (width == 'f')
            {
                return new NbtFloat(BitConverter.Int32BitsToSingle(0x7fc00000));
            }

            return new NbtDouble(BitConverter.Int64BitsToDouble(0x7ff8000000000000L));
        }

        if (!body.SequenceEqual("Infinity"))
        {
            return null;
        }

        double infinity = double.PositiveInfinity;

        // -Infinityは負の無限大
        if (negative)
        {
            infinity = double.NegativeInfinity;
        }

        if (width == 'f')
        {
            return new NbtFloat((float)infinity);
        }

        return new NbtDouble(infinity);
    }

    /// <summary>数値の文法に全体が一致すれば値を返し、一致しなければ例外にする</summary>
    private NbtTag ParseNumber(string token, TagType integerType)
    {
        bool negative = token[0] == '-';
        int start = 0;

        // 先頭の符号を飛ばし、数字の並びから読む
        if (token[0] == '+' || token[0] == '-')
        {
            start = 1;
        }

        NbtTag? integer = TryParseInteger(token, start, negative, integerType);

        if (integer is not null)
        {
            return integer;
        }

        return ParseDecimal(token, start, negative);
    }

    /// <summary>
    /// 整数の文法で読む
    /// 文法に合わなければnullを返し、合っていて範囲に収まらなければ例外にする
    /// </summary>
    private NbtTag? TryParseInteger(string token, int start, bool negative, TagType integerType)
    {
        int radix = 10;
        int digitsStart = start;

        // 0xは16進、後ろに2進の数字がある0bは2進
        // それ以外の0bは「0にByte接尾辞」
        if (HasPrefix(token, start, 'x'))
        {
            radix = 16;
            digitsStart = start + 2;
        }
        else if (HasPrefix(token, start, 'b')
            && start + 2 < token.Length && (token[start + 2] == '0' || token[start + 2] == '1'))
        {
            radix = 2;
            digitsStart = start + 2;
        }

        int digitsEnd = ScanDigits(token, digitsStart, radix);

        if (!IsDigitRun(token, digitsStart, digitsEnd))
        {
            return null;
        }

        // 10進の整数は、0そのもの以外を0で始められない
        if (radix == 10 && token[digitsStart] == '0' && digitsEnd - digitsStart > 1)
        {
            return null;
        }

        char sign = '\0';
        char width = '\0';

        // 接尾辞は型の1文字か、符号の印と型の2文字
        if (token.Length - digitsEnd == 1)
        {
            width = char.ToLowerInvariant(token[digitsEnd]);
        }
        else if (token.Length - digitsEnd == 2)
        {
            sign = char.ToLowerInvariant(token[digitsEnd]);
            width = char.ToLowerInvariant(token[digitsEnd + 1]);

            if (sign != 'u' && sign != 's')
            {
                return null;
            }
        }
        else if (token.Length != digitsEnd)
        {
            return null;
        }

        TagType type = integerType;

        // 接尾辞があれば、その型で読む
        if (width != '\0')
        {
            // 接尾辞があれば、その型で読む
            if (width == 'b')
            {
                type = TagType.Byte;
            }
            else if (width == 's')
            {
                type = TagType.Short;
            }
            else if (width == 'i')
            {
                type = TagType.Int;
            }
            else if (width == 'l')
            {
                type = TagType.Long;
            }
            else
            {
                return null;
            }
        }

        // 符号の印が無いとき、10進は符号付き、16進と2進は符号なし
        bool unsigned = radix != 10;

        // 符号の印があれば、基数の既定より優先する
        if (sign != '\0')
        {
            unsigned = sign == 'u';
        }

        ulong magnitude = ReadMagnitude(token, digitsStart, digitsEnd, radix);
        return MakeIntegral(magnitude, negative, unsigned, type);
    }

    private static bool HasPrefix(string token, int start, char marker)
    {
        return start + 1 < token.Length && token[start] == '0' && char.ToLowerInvariant(token[start + 1]) == marker;
    }

    /// <summary>数字と桁区切りが続く範囲の終わりを返す</summary>
    private static int ScanDigits(string token, int start, int radix)
    {
        int index = start;

        // 基数の数字と_を読み進める
        while (index < token.Length && (token[index] == '_' || DigitValue(token[index], radix) >= 0))
        {
            index += 1;
        }

        return index;
    }

    /// <summary>空でなく、先頭と末尾が桁区切りでない数字の並びか</summary>
    private static bool IsDigitRun(string token, int start, int end)
    {
        return end > start && token[start] != '_' && token[end - 1] != '_';
    }

    private ulong ReadMagnitude(string token, int start, int end, int radix)
    {
        ulong magnitude = 0;

        // 桁を1つずつ積み上げ、64bitを超える前に打ち切る
        for (int i = start; i < end; i++)
        {
            if (token[i] == '_')
            {
                continue;
            }

            ulong digit = (ulong)DigitValue(token[i], radix);

            if (magnitude > (ulong.MaxValue - digit) / (ulong)radix)
            {
                throw Malformed($"整数が大きすぎる: {token}");
            }

            magnitude = (magnitude * (ulong)radix) + digit;
        }

        return magnitude;
    }

    /// <summary>絶対値と符号から、指定した型の整数タグを作る</summary>
    private NbtTag MakeIntegral(ulong magnitude, bool negative, bool unsigned, TagType type)
    {
        int bits = 64;

        // 型の幅（ビット数）を求める
        if (type == TagType.Byte)
        {
            bits = 8;
        }
        else if (type == TagType.Short)
        {
            bits = 16;
        }
        else if (type == TagType.Int)
        {
            bits = 32;
        }

        long value;

        if (unsigned)
        {
            // 符号なしの値に-は付けられない
            if (negative)
            {
                throw Malformed($"符号なしの整数にマイナスは付けられない: {magnitude}");
            }

            if (magnitude > ulong.MaxValue >> (64 - bits))
            {
                throw Malformed($"符号なし整数が範囲外: {magnitude}");
            }

            // 同じビット列の符号付きの値へ読み替える
            value = unchecked((long)(magnitude << (64 - bits))) >> (64 - bits);
        }
        else
        {
            ulong limit = 1UL << (bits - 1);

            // 負の側は1つ多く表せる
            if (magnitude > limit || (!negative && magnitude == limit))
            {
                throw Malformed($"整数が範囲外: {magnitude}");
            }

            // 負の値は、絶対値の符号を反転して作る
            if (negative)
            {
                value = unchecked((long)(0UL - magnitude));
            }
            else
            {
                value = unchecked((long)magnitude);
            }
        }

        if (type == TagType.Byte)
        {
            return new NbtByte((sbyte)value);
        }

        if (type == TagType.Short)
        {
            return new NbtShort((short)value);
        }

        if (type == TagType.Int)
        {
            return new NbtInt((int)value);
        }

        return new NbtLong(value);
    }

    /// <summary>
    /// 小数の文法で読む
    /// <c>D.D? | .D | D指数 | D幅</c>（指数と幅は後ろに続けられる）
    /// </summary>
    private NbtTag ParseDecimal(string token, int start, bool negative)
    {
        int index = ScanDigits(token, start, 10);
        bool hasWhole = index > start;
        bool valid = !hasWhole || IsDigitRun(token, start, index);
        bool hasPoint = false;
        bool hasFraction = false;
        bool hasExponent = false;
        char width = '\0';

        // 小数点と小数部
        if (index < token.Length && token[index] == '.')
        {
            hasPoint = true;
            int fractionStart = index + 1;
            index = ScanDigits(token, fractionStart, 10);
            hasFraction = index > fractionStart;
            valid = valid && (!hasFraction || IsDigitRun(token, fractionStart, index));
        }

        // 指数部
        if (index < token.Length && (token[index] == 'e' || token[index] == 'E'))
        {
            hasExponent = true;
            int exponentStart = index + 1;

            // 指数の符号は数字の前に置ける
            if (exponentStart < token.Length && (token[exponentStart] == '+' || token[exponentStart] == '-'))
            {
                exponentStart += 1;
            }

            index = ScanDigits(token, exponentStart, 10);
            valid = valid && IsDigitRun(token, exponentStart, index);
        }

        int end = index;

        // 型の接尾辞
        if (index < token.Length && "fFdD".IndexOf(token[index]) >= 0)
        {
            width = char.ToLowerInvariant(token[index]);
            index += 1;
        }

        bool hasDigits = hasWhole || hasFraction;
        bool isDecimal = hasPoint || hasExponent || width != '\0';

        if (!valid || !hasDigits || !isDecimal || index != token.Length)
        {
            throw Malformed($"数値として解釈できない: {token}");
        }

        string body = NormalizeExponent(token.Substring(start, end - start).Replace("_", string.Empty));

        // Floatは10進の値から直接binary32へ丸める
        if (width == 'f')
        {
            float single = float.Parse(body, NumberStyles.Float, CultureInfo.InvariantCulture);

            if (float.IsInfinity(single))
            {
                throw Malformed($"小数が大きすぎる: {token}");
            }

            // 符号は丸めた後で付ける
            if (negative)
            {
                single = -single;
            }

            return new NbtFloat(single);
        }

        double number = double.Parse(body, NumberStyles.Float, CultureInfo.InvariantCulture);

        if (double.IsInfinity(number))
        {
            throw Malformed($"小数が大きすぎる: {token}");
        }

        // 符号は丸めた後で付ける
        if (negative)
        {
            number = -number;
        }

        return new NbtDouble(number);
    }

    /// <summary>指数の絶対値が大きい小数を、<c>0.数字の並びe指数</c>の形に書き直す
    /// 長い数字の並びと大きい指数が打ち消し合う値を、0や無限大にしないため</summary>
    private static string NormalizeExponent(string body)
    {
        int marker = body.AsSpan().IndexOfAny('e', 'E');

        // 指数が無ければ書き直さない
        if (marker < 0)
        {
            return body;
        }

        int index = marker + 1;
        bool negative = body[index] == '-';

        // 指数の符号を飛ばす
        if (body[index] == '+' || body[index] == '-')
        {
            index += 1;
        }

        long exponent = 0;

        // 桁あふれしないように、十分に大きい値で頭打ちにする
        for (; index < body.Length; index++)
        {
            exponent = Math.Min((exponent * 10) + (body[index] - '0'), 1_000_000_000_000L);
        }

        // 指数が小さければ、そのまま解析できる
        if (exponent <= MaxNativeExponent)
        {
            return body;
        }

        // 指数の符号を値に戻す
        if (negative)
        {
            exponent = -exponent;
        }

        string mantissa = body.Substring(0, marker);
        int point = mantissa.IndexOf('.', StringComparison.Ordinal);

        // 小数点が無ければ、数字の並びの直後にあるとみなす
        if (point < 0)
        {
            point = mantissa.Length;
        }

        string digits = mantissa.Replace(".", string.Empty, StringComparison.Ordinal);
        string significant = digits.TrimStart('0');

        // すべて0なら、指数に関わらず0
        if (significant.Length == 0)
        {
            return "0";
        }

        // 値は0.significant × 10^scale
        // 範囲の外まで離れたscaleは、頭打ちにしても0か無限大のまま
        long scale = point - (digits.Length - significant.Length) + exponent;
        scale = Math.Clamp(scale, -MaxNativeExponent, MaxNativeExponent);
        return string.Create(CultureInfo.InvariantCulture, $"0.{significant}e{scale}");
    }

    private static int DigitValue(char c, int radix)
    {
        int value = HexDigitValue(c);

        if (value < 0 || value >= radix)
        {
            return -1;
        }

        return value;
    }

    private static int HexDigitValue(char c)
    {
        if (c >= '0' && c <= '9')
        {
            return c - '0';
        }

        if (c >= 'a' && c <= 'f')
        {
            return (c - 'a') + 10;
        }

        if (c >= 'A' && c <= 'F')
        {
            return (c - 'A') + 10;
        }

        return -1;
    }

    private string ReadBareToken()
    {
        int start = position;

        // 引用符なしトークンに使える文字を読み進める
        while (position < text.Length && IsBareChar(text[position]))
        {
            position += 1;
        }

        return text.Substring(start, position - start);
    }

    /// <summary>引用符なしで書ける文字か</summary>
    internal static bool IsBareChar(char c)
    {
        if (c >= 'a' && c <= 'z')
        {
            return true;
        }

        if (c >= 'A' && c <= 'Z')
        {
            return true;
        }

        if (c >= '0' && c <= '9')
        {
            return true;
        }

        return c == '_' || c == '-' || c == '.' || c == '+';
    }

    private void SkipWhitespace()
    {
        // 空白・改行・タブを読み飛ばす
        while (position < text.Length && IsWhitespace(text[position]))
        {
            position += 1;
        }
    }

    /// <summary>
    /// SNBTと<c>BlockState.Parse</c>で空白とみなす文字か
    /// 言語の標準の判定は集合が違うため、表を持つ
    /// </summary>
    internal static bool IsWhitespace(char c)
    {
        // U+0009〜U+000DとU+001C〜U+0020
        if (c <= ' ')
        {
            return (c >= '\t' && c <= '\r') || c >= '\u001C';
        }

        // 大半の文字はここで空白でないと分かる
        if (c < '\u1680')
        {
            return false;
        }

        return c == '\u1680'
            || (c >= '\u2000' && c <= '\u2006')
            || (c >= '\u2008' && c <= '\u200A')
            || c == '\u2028'
            || c == '\u2029'
            || c == '\u205F'
            || c == '\u3000';
    }

    /// <summary>前後の空白を<see cref="IsWhitespace"/>の表で取り除く</summary>
    internal static string TrimWhitespace(string value)
    {
        int start = 0;
        int end = value.Length;

        // 先頭の空白を飛ばす
        while (start < end && IsWhitespace(value[start]))
        {
            start += 1;
        }

        // 末尾の空白を削る
        while (end > start && IsWhitespace(value[end - 1]))
        {
            end -= 1;
        }

        return value.Substring(start, end - start);
    }

    private char Peek()
    {
        if (position >= text.Length)
        {
            throw Malformed("入力が途中で尽きた");
        }

        return text[position];
    }

    /// <summary>末尾でも例外にしない先読み
    /// 入力が尽きていればNULを返す</summary>
    private char PeekOrNul()
    {
        if (position >= text.Length)
        {
            return '\0';
        }

        return text[position];
    }

    private void Expect(char expected)
    {
        SkipWhitespace();

        if (position >= text.Length)
        {
            throw Malformed($"'{expected}' が来るべき位置で入力が尽きた");
        }

        if (text[position] != expected)
        {
            throw Malformed($"'{expected}' を期待したが '{text[position]}' だった");
        }

        position += 1;
    }

    private SpringNbtException Malformed(string message)
    {
        return SpringNbtException.Malformed($"SNBT ({position} 文字目): {message}");
    }
}
