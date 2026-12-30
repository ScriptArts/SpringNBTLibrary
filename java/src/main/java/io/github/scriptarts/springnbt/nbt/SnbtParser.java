package io.github.scriptarts.springnbt.nbt;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import java.util.ArrayList;
import java.util.List;
import java.util.UUID;

/**
 * SNBT (Stringified NBT)のパーサ
 */
final class SnbtParser {

    /**
     * ネストの深さの上限
     * バイナリの読み込みの既定値と同じ
     */
    static final int MAX_DEPTH = 512;

    private final String text;
    private int position;

    /** 入れ子になっているbool() / uuid()の数 */
    private int functionDepth;

    SnbtParser(String text) {
        this.text = text;
        this.position = 0;
    }

    /**
     * 入力全体を1つの値として読む
     * 末尾に余りがあれば例外
     */
    NbtTag parseWhole() {
        NbtTag value = parseValue(1);
        skipWhitespace();

        // 値の後に余分な文字が残っていたら、書き手の意図と違う解釈をしている
        if (position < text.length()) {
            throw malformed("値の後に余分な文字がある: '" + text.charAt(position) + "'");
        }

        return value;
    }

    /**
     * 値を1つ読む
     * 深さはバイナリの読み込みと同じく、ルートを1段目として数える
     */
    private NbtTag parseValue(int depth) {
        skipWhitespace();
        checkDepth(depth);

        if (position >= text.length()) {
            throw malformed("値が来るべき位置で入力が尽きた");
        }

        char c = text.charAt(position);

        if (c == '{') {
            return parseCompound(depth);
        }

        if (c == '[') {
            return parseListOrArray(depth);
        }

        if (c == '"' || c == '\'') {
            return new NbtString(parseQuotedString());
        }

        return parseUnquoted(depth, TagType.INT);
    }

    /**
     * 深さが上限を超えていたら例外
     * 再帰でスタックが尽きる前に止める
     */
    static void checkDepth(int depth) {
        if (depth > MAX_DEPTH) {
            throw SpringNbtException.limitExceeded("SNBTのネストが深すぎる (上限 " + MAX_DEPTH + ")");
        }
    }

    private NbtCompound parseCompound(int depth) {
        expect('{');
        NbtCompound compound = new NbtCompound();
        skipWhitespace();

        // 空のCompound
        if (peek() == '}') {
            position += 1;
            return compound;
        }

        // 要素を1つずつ読む
        while (true) {
            skipWhitespace();

            // 末尾カンマの直後に閉じ括弧が来る形を許す
            if (peek() == '}') {
                position += 1;
                return compound;
            }

            String key = parseKey();
            skipWhitespace();
            expect(':');
            compound.set(key, parseValue(depth + 1));

            skipWhitespace();
            char next = peek();

            if (next == ',') {
                position += 1;
            } else if (next == '}') {
                position += 1;
                return compound;
            } else {
                throw malformed("Compound の区切りが不正: '" + next + "'");
            }
        }
    }

    private NbtTag parseListOrArray(int depth) {
        expect('[');
        int afterBracket = position;

        // "[B;"のような型付き配列かどうかを先に判定する
        // 型の文字の前後には空白を置ける
        skipWhitespace();
        char marker = peekOrNul();

        if (marker == 'B' || marker == 'I' || marker == 'L') {
            position += 1;
            skipWhitespace();

            // 型の文字の後ろに;があれば型付き配列
            if (peekOrNul() == ';') {
                position += 1;
                return parseTypedArray(marker, depth);
            }
        }

        // 型付き配列でなければ、角括弧の直後に戻ってListとして読む
        position = afterBracket;
        return parseList(depth);
    }

    private NbtList parseList(int depth) {
        NbtList list = new NbtList();
        skipWhitespace();

        // 空のリスト
        if (peek() == ']') {
            position += 1;
            return list;
        }

        // 要素を1つずつ読む
        while (true) {
            skipWhitespace();

            // 末尾カンマの直後に閉じ括弧が来る形を許す
            if (peek() == ']') {
                position += 1;
                return list;
            }

            NbtTag value = parseValue(depth + 1);

            // 異種リストはバイナリNBTへ写せないため受理しない
            if (list.elementType() != TagType.END && list.elementType() != value.type()) {
                throw malformed("リストに異なる型が混在している: "
                        + list.elementType().asString() + " と " + value.type().asString());
            }

            list.add(value);

            skipWhitespace();
            char next = peek();

            if (next == ',') {
                position += 1;
            } else if (next == ']') {
                position += 1;
                return list;
            } else {
                throw malformed("リストの区切りが不正: '" + next + "'");
            }
        }
    }

    private NbtTag parseTypedArray(char marker, int depth) {
        TagType elementType = TagType.INT;

        // 接尾辞の無い整数は、配列の要素の型で読む
        if (marker == 'B') {
            elementType = TagType.BYTE;
        } else if (marker == 'L') {
            elementType = TagType.LONG;
        }

        List<Long> values = new ArrayList<>();
        skipWhitespace();

        // 空でなければ要素を読む
        if (peek() == ']') {
            position += 1;
        } else {
            // 閉じ括弧が来るまで要素を読み続ける
            while (true) {
                skipWhitespace();

                // 末尾カンマの直後に閉じ括弧が来る形を許す
                if (peek() == ']') {
                    position += 1;
                    break;
                }

                values.add(toIntegral(parseArrayElement(elementType, depth)));

                skipWhitespace();
                char next = peek();

                if (next == ',') {
                    position += 1;
                } else if (next == ']') {
                    position += 1;
                    break;
                } else {
                    throw malformed("配列の区切りが不正: '" + next + "'");
                }
            }
        }

        if (marker == 'B') {
            byte[] result = new byte[values.size()];

            // 各要素がByteの範囲に収まるか確認しながら詰める
            for (int i = 0; i < values.size(); i++) {
                long value = values.get(i);

                if (value < Byte.MIN_VALUE || value > Byte.MAX_VALUE) {
                    throw malformed("ByteArray の要素が範囲外: " + value);
                }

                result[i] = (byte) value;
            }

            return new NbtByteArray(result);
        }

        if (marker == 'I') {
            int[] result = new int[values.size()];

            // 各要素がIntの範囲に収まるか確認しながら詰める
            for (int i = 0; i < values.size(); i++) {
                long value = values.get(i);

                if (value < Integer.MIN_VALUE || value > Integer.MAX_VALUE) {
                    throw malformed("IntArray の要素が範囲外: " + value);
                }

                result[i] = (int) value;
            }

            return new NbtIntArray(result);
        }

        long[] result = new long[values.size()];

        // 読み取った値を配列へ移す
        for (int i = 0; i < values.size(); i++) {
            result[i] = values.get(i);
        }

        return new NbtLongArray(result);
    }

    /**
     * 型付き配列の要素を1つ読む
     * 要素は配列の中に直接並ぶので、深さには数えない
     */
    private NbtTag parseArrayElement(TagType elementType, int depth) {
        skipWhitespace();
        char first = peek();

        // 入れ子や文字列は整数にならないので、読み進める前に弾く
        // ここで読み進めると、深さを数えないまま再帰が続いてしまう
        if (first == '{' || first == '[' || first == '"' || first == '\'') {
            throw malformed("型付き配列の要素が整数でない: '" + first + "'");
        }

        return parseUnquoted(depth, elementType);
    }

    /**
     * 整数タグから値を取り出す
     * 整数以外なら例外
     */
    private long toIntegral(NbtTag tag) {
        return switch (tag) {
            case NbtByte value -> value.value();
            case NbtShort value -> value.value();
            case NbtInt value -> value.value();
            case NbtLong value -> value.value();
            default -> throw malformed("型付き配列の要素が整数でない: " + tag.type().asString());
        };
    }

    private String parseKey() {
        char c = peek();

        // 引用符で始まるキーは、エスケープを解いて読む
        if (c == '"' || c == '\'') {
            String quoted = parseQuotedString();

            // バイナリの読み込みと同じく、キーには孤立サロゲートを許さない
            if (Mutf8.hasLoneSurrogate(quoted)) {
                throw malformed("Compound のキーが UTF-8 に写せない（孤立サロゲートを含む）");
            }

            checkKeyLength(quoted);
            return quoted;
        }

        String bare = readBareToken();

        if (bare.isEmpty()) {
            throw malformed("Compound のキーが空");
        }

        checkKeyLength(bare);
        return bare;
    }

    /**
     * バイナリNBTに書けない長さのキーは、解析の時点で弾く
     * 文字列の値は{@link NbtString}が同じ検査をする
     */
    private static void checkKeyLength(String key) {
        // 1文字は最大3バイトなので、短いキーは数えなくてよい
        if (key.length() <= Mutf8.MAX_BYTE_LENGTH / 3) {
            return;
        }

        if (Mutf8.byteLength(key) > Mutf8.MAX_BYTE_LENGTH) {
            throw SpringNbtException.invalidArgument(
                    "キーが長すぎる: MUTF-8で" + Mutf8.MAX_BYTE_LENGTH + "バイトを超える");
        }
    }

    private String parseQuotedString() {
        char quote = text.charAt(position);
        position += 1;
        StringBuilder builder = new StringBuilder();

        // 閉じ引用符が来るまで読む
        while (true) {
            if (position >= text.length()) {
                throw malformed("文字列が閉じられていない");
            }

            char c = text.charAt(position);

            if (c == quote) {
                position += 1;
                return builder.toString();
            }

            if (c == '\\') {
                position += 1;
                appendEscape(builder);
            } else {
                builder.append(c);
                position += 1;
            }
        }
    }

    private void appendEscape(StringBuilder builder) {
        if (position >= text.length()) {
            throw malformed("エスケープが途中で切れている");
        }

        char c = text.charAt(position);
        position += 1;

        switch (c) {
            case '\\' -> builder.append('\\');
            case '"' -> builder.append('"');
            case '\'' -> builder.append('\'');
            case 'b' -> builder.append('\b');
            case 's' -> builder.append(' ');
            case 't' -> builder.append('\t');
            case 'n' -> builder.append('\n');
            case 'f' -> builder.append('\f');
            case 'r' -> builder.append('\r');
            case 'x' -> builder.append((char) readHexDigits(2));
            case 'u' -> builder.append((char) readHexDigits(4));
            case 'U' -> appendCodePoint(builder, readHexDigits(8));
            case 'N' -> appendNamedCharacter(builder);
            default -> throw malformed("未知のエスケープ: '\\" + c + "'");
        }
    }

    private long readHexDigits(int count) {
        if (position + count > text.length()) {
            throw malformed("エスケープの16進数字が足りない");
        }

        long value = 0;

        // 指定桁数ぶん16進数字を読む
        for (int i = 0; i < count; i++) {
            char c = text.charAt(position + i);
            int digit = hexDigitValue(c);

            if (digit < 0) {
                throw malformed("エスケープに16進数字でない文字がある: '" + c + "'");
            }

            value = (value * 16) + digit;
        }

        position += count;
        return value;
    }

    private void appendCodePoint(StringBuilder builder, long codePoint) {
        // Unicodeのコードポイント範囲を外れていないか確認する
        if (codePoint < 0 || codePoint > 0x10FFFF) {
            throw malformed(String.format("コードポイントが範囲外: U+%X", codePoint));
        }

        builder.appendCodePoint((int) codePoint);
    }

    /** Unicode文字名によるエスケープ{@code \N{...}}を読む */
    private void appendNamedCharacter(StringBuilder builder) {
        // \N{名前}の形になっていなければ、壊れた入力とする
        if (peekOrNul() != '{') {
            throw malformed("文字名エスケープに '{' が無い");
        }

        position += 1;
        int start = position;

        // 名前に使える文字を読み進める
        while (position < text.length() && isNameChar(text.charAt(position))) {
            position += 1;
        }

        if (position == start || peekOrNul() != '}') {
            throw malformed("文字名エスケープの名前が不正");
        }

        String name = text.substring(start, position);
        position += 1;

        // 実装間でUnicode文字名の表が揃わないため対応しない（C# / TypeScript / Rustには表が無い）
        throw new SpringNbtException(
                ErrorCode.UNSUPPORTED_FEATURE,
                "文字名によるエスケープには対応していない: \\N{" + name + "}");
    }

    /** Unicodeの文字名に使える文字か */
    private static boolean isNameChar(char c) {
        return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '-' || c == ' ';
    }

    /**
     * 引用符なしの値を読む
     * 接尾辞の無い整数は{@code integerType}で読む
     */
    private NbtTag parseUnquoted(int depth, TagType integerType) {
        String token = readBareToken();

        if (token.isEmpty()) {
            throw malformed("値が来るべき位置に解釈できない文字がある: '" + peekOrNul() + "'");
        }

        // bool(...) / uuid(...)の関数呼び出し
        skipWhitespace();
        if (peekOrNul() == '(' && (token.equals("bool") || token.equals("uuid"))) {
            return parseFunction(token, depth);
        }

        // trueとfalseは、ASCIIの大文字と小文字を区別しない
        if (token.equalsIgnoreCase("true")) {
            return new NbtByte((byte) 1);
        }

        if (token.equalsIgnoreCase("false")) {
            return new NbtByte((byte) 0);
        }

        NbtTag special = tryParseSpecial(token);

        if (special != null) {
            return special;
        }

        // 数字や符号で始まる値は数値として読む
        // 文法に合わなければ文字列にせずエラーにする
        char head = token.charAt(0);

        if (head == '+' || head == '-' || head == '.' || (head >= '0' && head <= '9')) {
            return parseNumber(token, integerType);
        }

        return new NbtString(token);
    }

    private NbtTag parseFunction(String name, int depth) {
        expect('(');

        // 引数の入れ子は値の深さに含めず、関数だけで数える
        functionDepth += 1;
        checkDepth(functionDepth);
        skipWhitespace();
        char first = peekOrNul();

        // 引数は数値か文字列だけなので、入れ子は読み進める前に弾く
        if (first == '{' || first == '[') {
            throw malformed(name + "()の引数に入れ子は渡せない");
        }

        NbtTag argument = parseValue(depth);
        skipWhitespace();

        // 引数の後ろのカンマは許す
        if (peekOrNul() == ',') {
            position += 1;
        }

        expect(')');
        functionDepth -= 1;

        if (name.equals("bool")) {
            return toBoolean(argument);
        }

        return uuidToIntArray(argument);
    }

    /**
     * {@code bool()}の結果を作る
     * 0以外の数値は1、NaNも1になる
     */
    private NbtByte toBoolean(NbtTag argument) {
        double number = switch (argument) {
            case NbtByte value -> value.value();
            case NbtShort value -> value.value();
            case NbtInt value -> value.value();
            case NbtLong value -> value.value();
            case NbtFloat value -> value.value();
            case NbtDouble value -> value.value();
            default -> throw malformed("bool()の引数が数値でない: " + argument.type().asString());
        };

        if (number != 0) {
            return new NbtByte((byte) 1);
        }

        return new NbtByte((byte) 0);
    }

    /**
     * {@code uuid()}の引数をIntArrayへ変換する
     * Minecraftと同じく、5つの16進数字の並びを{@code -}でつないだ36文字以下の文字列を受け取る
     */
    private NbtIntArray uuidToIntArray(NbtTag argument) {
        if (!(argument instanceof NbtString stringTag)) {
            throw malformed("uuid() の引数は文字列でなければならない");
        }

        // UUID.fromStringは+や全角の数字も受け取るので、使わずに読む
        String source = stringTag.value();
        String[] parts = source.split("-", -1);

        if (source.length() > 36 || parts.length != 5) {
            throw malformed("UUID として解釈できない: " + source);
        }

        long[] groups = new long[5];

        // 各部分は短くても長くてもよく、下位の桁だけを使う
        for (int index = 0; index < parts.length; index++) {
            groups[index] = parseUuidGroup(parts[index], source);
        }

        long most = ((groups[0] & 0xFFFFFFFFL) << 32) | ((groups[1] & 0xFFFFL) << 16) | (groups[2] & 0xFFFFL);
        long least = ((groups[3] & 0xFFFFL) << 48) | (groups[4] & 0xFFFFFFFFFFFFL);

        // UUIDを上位から32bitずつ4要素のIntArrayへ写す
        return new NbtIntArray(new int[] {
            (int) (most >>> 32), (int) most, (int) (least >>> 32), (int) least,
        });
    }

    /**
     * UUIDの1つの部分を16進数として読む
     * 2の63乗以上は受け取らない
     */
    private long parseUuidGroup(String part, String source) {
        if (part.isEmpty()) {
            throw malformed("UUID として解釈できない: " + source);
        }

        long value = 0;

        // 1桁ずつ積み上げ、桁があふれる前に打ち切る
        for (int index = 0; index < part.length(); index++) {
            int digit = hexDigitValue(part.charAt(index));

            if (digit < 0 || value > (Long.MAX_VALUE - digit) / 16) {
                throw malformed("UUID として解釈できない: " + source);
            }

            value = (value * 16) + digit;
        }

        return value;
    }

    /**
     * {@code Infinity}と{@code NaN}を読む
     * 特殊値の綴りでなければnullを返す
     */
    private static NbtTag tryParseSpecial(String token) {
        boolean negative = token.charAt(0) == '-';
        int start = 0;
        int end = token.length();
        char width = '\0';

        // 先頭の符号を外す
        if (token.charAt(0) == '+' || token.charAt(0) == '-') {
            start = 1;
        }

        char last = token.charAt(end - 1);

        // 末尾のfとdは型の接尾辞
        if (last == 'f' || last == 'F' || last == 'd' || last == 'D') {
            width = Character.toLowerCase(last);
            end -= 1;
        }

        if (end <= start) {
            return null;
        }

        String body = token.substring(start, end);

        // NaNは符号に関わらず、決まったビット列にする
        if (body.equals("NaN")) {
            if (width == 'f') {
                return new NbtFloat(Float.intBitsToFloat(0x7fc00000));
            }

            return new NbtDouble(Double.longBitsToDouble(0x7ff8000000000000L));
        }

        if (!body.equals("Infinity")) {
            return null;
        }

        double infinity = Double.POSITIVE_INFINITY;

        if (negative) {
            infinity = Double.NEGATIVE_INFINITY;
        }

        if (width == 'f') {
            return new NbtFloat((float) infinity);
        }

        return new NbtDouble(infinity);
    }

    /** 数値の文法に全体が一致すれば値を返し、一致しなければ例外にする */
    private NbtTag parseNumber(String token, TagType integerType) {
        boolean negative = token.charAt(0) == '-';
        int start = 0;

        // 先頭の符号を飛ばし、数字の並びから読む
        if (token.charAt(0) == '+' || token.charAt(0) == '-') {
            start = 1;
        }

        NbtTag integer = tryParseInteger(token, start, negative, integerType);

        if (integer != null) {
            return integer;
        }

        return parseDecimal(token, start, negative);
    }

    /**
     * 整数の文法で読む
     * 文法に合わなければnullを返し、合っていて範囲に収まらなければ例外にする
     */
    private NbtTag tryParseInteger(String token, int start, boolean negative, TagType integerType) {
        int radix = 10;
        int digitsStart = start;

        // 0xは16進、後ろに2進の数字がある0bは2進
        // それ以外の0bは「0にByte接尾辞」
        if (hasPrefix(token, start, 'x')) {
            radix = 16;
            digitsStart = start + 2;
        } else if (hasPrefix(token, start, 'b') && start + 2 < token.length()
                && (token.charAt(start + 2) == '0' || token.charAt(start + 2) == '1')) {
            radix = 2;
            digitsStart = start + 2;
        }

        int digitsEnd = scanDigits(token, digitsStart, radix);

        if (!isDigitRun(token, digitsStart, digitsEnd)) {
            return null;
        }

        // 10進の整数は、0そのもの以外を0で始められない
        if (radix == 10 && token.charAt(digitsStart) == '0' && digitsEnd - digitsStart > 1) {
            return null;
        }

        char sign = '\0';
        char width = '\0';

        // 接尾辞は型の1文字か、符号の印と型の2文字
        if (token.length() - digitsEnd == 1) {
            width = Character.toLowerCase(token.charAt(digitsEnd));
        } else if (token.length() - digitsEnd == 2) {
            sign = Character.toLowerCase(token.charAt(digitsEnd));
            width = Character.toLowerCase(token.charAt(digitsEnd + 1));

            if (sign != 'u' && sign != 's') {
                return null;
            }
        } else if (token.length() != digitsEnd) {
            return null;
        }

        TagType type = integerType;

        // 接尾辞があれば、その型で読む
        if (width != '\0') {
            if (width == 'b') {
                type = TagType.BYTE;
            } else if (width == 's') {
                type = TagType.SHORT;
            } else if (width == 'i') {
                type = TagType.INT;
            } else if (width == 'l') {
                type = TagType.LONG;
            } else {
                return null;
            }
        }

        // 符号の印が無いとき、10進は符号付き、16進と2進は符号なし
        boolean unsigned = radix != 10;

        if (sign != '\0') {
            unsigned = sign == 'u';
        }

        long magnitude = readMagnitude(token, digitsStart, digitsEnd, radix);
        return makeIntegral(magnitude, negative, unsigned, type);
    }

    private static boolean hasPrefix(String token, int start, char marker) {
        return start + 1 < token.length() && token.charAt(start) == '0'
                && Character.toLowerCase(token.charAt(start + 1)) == marker;
    }

    /** 数字と桁区切りが続く範囲の終わりを返す */
    private static int scanDigits(String token, int start, int radix) {
        int index = start;

        // 基数の数字と_を読み進める
        while (index < token.length() && (token.charAt(index) == '_' || digitValue(token.charAt(index), radix) >= 0)) {
            index += 1;
        }

        return index;
    }

    /** 空でなく、先頭と末尾が桁区切りでない数字の並びか */
    private static boolean isDigitRun(String token, int start, int end) {
        return end > start && token.charAt(start) != '_' && token.charAt(end - 1) != '_';
    }

    /**
     * 数字の並びを符号なし64bitの値にする
     * 64bitを超えるときは例外
     */
    private long readMagnitude(String token, int start, int end, int radix) {
        long magnitude = 0;

        // 桁を1つずつ積み上げ、64bitを超える前に打ち切る
        for (int index = start; index < end; index++) {
            if (token.charAt(index) == '_') {
                continue;
            }

            int digit = digitValue(token.charAt(index), radix);

            // -1Lは符号なし64bitの最大値
            if (Long.compareUnsigned(magnitude, Long.divideUnsigned(-1L - digit, radix)) > 0) {
                throw malformed("整数が大きすぎる: " + token);
            }

            magnitude = (magnitude * radix) + digit;
        }

        return magnitude;
    }

    /** 絶対値と符号から、指定した型の整数タグを作る */
    private NbtTag makeIntegral(long magnitude, boolean negative, boolean unsigned, TagType type) {
        int bits = 64;

        if (type == TagType.BYTE) {
            bits = 8;
        } else if (type == TagType.SHORT) {
            bits = 16;
        } else if (type == TagType.INT) {
            bits = 32;
        }

        long value;

        if (unsigned) {
            // 符号なしの値に-は付けられない
            if (negative) {
                throw malformed("符号なしの整数にマイナスは付けられない: " + Long.toUnsignedString(magnitude));
            }

            if (Long.compareUnsigned(magnitude, -1L >>> (64 - bits)) > 0) {
                throw malformed("符号なし整数が範囲外: " + Long.toUnsignedString(magnitude));
            }

            // 同じビット列の符号付きの値へ読み替える
            value = (magnitude << (64 - bits)) >> (64 - bits);
        } else {
            long limit = 1L << (bits - 1);
            int order = Long.compareUnsigned(magnitude, limit);

            // 負の側は1つ多く表せる
            if (order > 0 || (!negative && order == 0)) {
                throw malformed("整数が範囲外: " + Long.toUnsignedString(magnitude));
            }

            if (negative) {
                value = -magnitude;
            } else {
                value = magnitude;
            }
        }

        if (type == TagType.BYTE) {
            return new NbtByte((byte) value);
        }

        if (type == TagType.SHORT) {
            return new NbtShort((short) value);
        }

        if (type == TagType.INT) {
            return new NbtInt((int) value);
        }

        return new NbtLong(value);
    }

    /**
     * 小数の文法で読む
     * {@code D.D? | .D | D指数 | D幅}（指数と幅は後ろに続けられる）
     */
    private NbtTag parseDecimal(String token, int start, boolean negative) {
        int length = token.length();
        int index = scanDigits(token, start, 10);
        boolean hasWhole = index > start;
        boolean valid = !hasWhole || isDigitRun(token, start, index);
        boolean hasPoint = false;
        boolean hasFraction = false;
        boolean hasExponent = false;
        char width = '\0';

        // 小数点と小数部
        if (index < length && token.charAt(index) == '.') {
            hasPoint = true;
            int fractionStart = index + 1;
            index = scanDigits(token, fractionStart, 10);
            hasFraction = index > fractionStart;
            valid = valid && (!hasFraction || isDigitRun(token, fractionStart, index));
        }

        // 指数部
        if (index < length && (token.charAt(index) == 'e' || token.charAt(index) == 'E')) {
            hasExponent = true;
            int exponentStart = index + 1;

            // 指数の符号は数字の前に置ける
            if (exponentStart < length && (token.charAt(exponentStart) == '+' || token.charAt(exponentStart) == '-')) {
                exponentStart += 1;
            }

            index = scanDigits(token, exponentStart, 10);
            valid = valid && isDigitRun(token, exponentStart, index);
        }

        int end = index;

        // 型の接尾辞
        if (index < length && "fFdD".indexOf(token.charAt(index)) >= 0) {
            width = Character.toLowerCase(token.charAt(index));
            index += 1;
        }

        boolean hasDigits = hasWhole || hasFraction;
        boolean isDecimal = hasPoint || hasExponent || width != '\0';

        if (!valid || !hasDigits || !isDecimal || index != length) {
            throw malformed("数値として解釈できない: " + token);
        }

        String body = token.substring(start, end).replace("_", "");

        // Floatは10進の値から直接binary32へ丸める
        if (width == 'f') {
            float single = Float.parseFloat(body);

            if (Float.isInfinite(single)) {
                throw malformed("小数が大きすぎる: " + token);
            }

            if (negative) {
                single = -single;
            }

            return new NbtFloat(single);
        }

        double number = Double.parseDouble(body);

        if (Double.isInfinite(number)) {
            throw malformed("小数が大きすぎる: " + token);
        }

        if (negative) {
            number = -number;
        }

        return new NbtDouble(number);
    }

    private static int digitValue(char c, int radix) {
        int value = hexDigitValue(c);

        if (value < 0 || value >= radix) {
            return -1;
        }

        return value;
    }

    private static int hexDigitValue(char c) {
        if (c >= '0' && c <= '9') {
            return c - '0';
        }

        if (c >= 'a' && c <= 'f') {
            return (c - 'a') + 10;
        }

        if (c >= 'A' && c <= 'F') {
            return (c - 'A') + 10;
        }

        return -1;
    }

    private String readBareToken() {
        int start = position;

        // 引用符なしトークンに使える文字を読み進める
        while (position < text.length() && isBareChar(text.charAt(position))) {
            position += 1;
        }

        return text.substring(start, position);
    }

    /** 引用符なしで書ける文字か */
    static boolean isBareChar(char c) {
        if (c >= 'a' && c <= 'z') {
            return true;
        }

        if (c >= 'A' && c <= 'Z') {
            return true;
        }

        if (c >= '0' && c <= '9') {
            return true;
        }

        return c == '_' || c == '-' || c == '.' || c == '+';
    }

    private void skipWhitespace() {
        // 空白・改行・タブを読み飛ばす
        while (position < text.length() && isWhitespace(text.charAt(position))) {
            position += 1;
        }
    }

    /**
     * SNBTで空白とみなす文字か
     * 全言語で同じ集合にするため、表を持つ
     */
    private static boolean isWhitespace(char c) {
        // U+0009〜U+000DとU+001C〜U+0020
        if (c <= ' ') {
            return (c >= '\t' && c <= '\r') || c >= '\u001C';
        }

        // 大半の文字はここで空白でないと分かる
        if (c < '\u1680') {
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

    private char peek() {
        if (position >= text.length()) {
            throw malformed("入力が途中で尽きた");
        }

        return text.charAt(position);
    }

    /**
     * 末尾でも例外にしない先読み
     * 入力が尽きていればNULを返す
     */
    private char peekOrNul() {
        if (position >= text.length()) {
            return '\0';
        }

        return text.charAt(position);
    }

    private void expect(char expected) {
        skipWhitespace();

        if (position >= text.length()) {
            throw malformed("'" + expected + "' が来るべき位置で入力が尽きた");
        }

        if (text.charAt(position) != expected) {
            throw malformed("'" + expected + "' を期待したが '" + text.charAt(position) + "' だった");
        }

        position += 1;
    }

    private SpringNbtException malformed(String message) {
        return SpringNbtException.malformed("SNBT (" + position + " 文字目): " + message);
    }
}
