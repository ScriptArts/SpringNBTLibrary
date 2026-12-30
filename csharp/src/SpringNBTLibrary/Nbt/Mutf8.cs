using System.Text;

namespace SpringNBTLibrary.Nbt;

/// <summary>
/// Modified UTF-8 (MUTF-8)の符号化・復号
/// </summary>
/// <remarks>
/// <para>標準UTF-8との違いは2点だけ</para>
/// <list type="bullet">
///   <item><description><c>U+0000</c>を<c>C0 80</c>の2バイトで表す</description></item>
///   <item><description><c>U+10000</c>以上をサロゲートペアへ分解し、3バイト × 2で表す (CESU-8)</description></item>
/// </list>
/// <para>
/// C#の<see cref="string"/>はUTF-16コード単位の列なので、サロゲートペアも孤立サロゲートもそのまま保持できる
/// </para>
/// </remarks>
public static class Mutf8
{
    /// <summary>MUTF-8の文字列が取りうる最大バイト長（長さフィールドが<c>u16</c>のため）</summary>
    public const int MaxByteLength = 65535;

    /// <summary>
    /// MUTF-8バイト列を文字列へ復号する
    /// </summary>
    /// <exception cref="SpringNbtException">
    /// バイト列がMUTF-8として不正な場合（<see cref="ErrorCode.MalformedData"/>）
    /// </exception>
    public static string Decode(ReadOnlySpan<byte> bytes)
    {
        StringBuilder builder = new StringBuilder(bytes.Length);
        int i = 0;

        // 先頭から1文字ずつ取り出す
        while (i < bytes.Length)
        {
            byte b0 = bytes[i];

            if ((b0 & 0x80) == 0x00)
            {
                // 1バイト形式: 0xxxxxxx (U+0001..U+007F)
                if (b0 == 0x00)
                {
                    // 素の0x00はMUTF-8では現れてはならない (C0 80を使う)
                    throw SpringNbtException.Malformed("MUTF-8: 素の 0x00 が現れた (U+0000 は C0 80 で表す)");
                }

                builder.Append((char)b0);
                i += 1;
            }
            else if ((b0 & 0xE0) == 0xC0)
            {
                // 2バイト形式: 110xxxxx 10xxxxxx
                if (i + 1 >= bytes.Length)
                {
                    throw SpringNbtException.Malformed("MUTF-8: 2バイト形式が途中で切れた");
                }

                byte b1 = bytes[i + 1];
                if ((b1 & 0xC0) != 0x80)
                {
                    throw SpringNbtException.Malformed("MUTF-8: 2バイト形式の継続バイトが不正");
                }

                int value = ((b0 & 0x1F) << 6) | (b1 & 0x3F);

                // C0 80 (U+0000)だけは正当
                // それ以外の0x80未満は冗長符号化
                if (value < 0x80 && !(b0 == 0xC0 && b1 == 0x80))
                {
                    throw SpringNbtException.Malformed("MUTF-8: 冗長な2バイト符号化");
                }

                builder.Append((char)value);
                i += 2;
            }
            else if ((b0 & 0xF0) == 0xE0)
            {
                // 3バイト形式: 1110xxxx 10xxxxxx 10xxxxxx
                if (i + 2 >= bytes.Length)
                {
                    throw SpringNbtException.Malformed("MUTF-8: 3バイト形式が途中で切れた");
                }

                byte b1 = bytes[i + 1];
                byte b2 = bytes[i + 2];
                if ((b1 & 0xC0) != 0x80 || (b2 & 0xC0) != 0x80)
                {
                    throw SpringNbtException.Malformed("MUTF-8: 3バイト形式の継続バイトが不正");
                }

                int value = ((b0 & 0x0F) << 12) | ((b1 & 0x3F) << 6) | (b2 & 0x3F);

                // 3バイトで表すべき範囲はU+0800以上
                if (value < 0x800)
                {
                    throw SpringNbtException.Malformed("MUTF-8: 冗長な3バイト符号化");
                }

                builder.Append((char)value);
                i += 3;
            }
            else
            {
                // 4バイト形式 (標準UTF-8)や継続バイト単独はMUTF-8では不正
                throw SpringNbtException.Malformed($"MUTF-8: 不正な先頭バイト 0x{b0:X2}");
            }
        }

        return builder.ToString();
    }

    /// <summary>
    /// 文字列をMUTF-8バイト列へ符号化する
    /// </summary>
    /// <remarks>
    /// サロゲートは対になっているかどうかに関わらず1つずつ3バイトで符号化されるため、孤立サロゲートもそのまま往復できる
    /// </remarks>
    public static byte[] Encode(string text)
    {
        byte[] buffer = new byte[ByteLength(text)];
        int position = 0;

        // コード単位ごとに1〜3バイトへ展開する
        foreach (char unit in text)
        {
            // U+0001..U+007Fだけが1バイト
            // U+0000は2バイトになる
            if (unit >= 0x0001 && unit <= 0x007F)
            {
                buffer[position] = (byte)unit;
                position += 1;
            }
            else if (unit == 0x0000 || unit <= 0x07FF)
            {
                // U+0000もこの経路でC0 80になる
                buffer[position] = (byte)(0xC0 | ((unit >> 6) & 0x1F));
                buffer[position + 1] = (byte)(0x80 | (unit & 0x3F));
                position += 2;
            }
            else
            {
                buffer[position] = (byte)(0xE0 | ((unit >> 12) & 0x0F));
                buffer[position + 1] = (byte)(0x80 | ((unit >> 6) & 0x3F));
                buffer[position + 2] = (byte)(0x80 | (unit & 0x3F));
                position += 3;
            }
        }

        return buffer;
    }

    /// <summary>
    /// 文字列をMUTF-8で符号化したときのバイト長を求める
    /// 実際に符号化はしない
    /// </summary>
    public static int ByteLength(string text)
    {
        ArgumentNullException.ThrowIfNull(text);
        int length = 0;

        // 各コード単位が何バイトになるかを数える
        foreach (char unit in text)
        {
            // U+0001..U+007Fだけが1バイト
            // U+0000は2バイトになる
            if (unit >= 0x0001 && unit <= 0x007F)
            {
                length += 1;
            }
            else if (unit == 0x0000 || unit <= 0x07FF)
            {
                length += 2;
            }
            else
            {
                length += 3;
            }
        }

        return length;
    }

    /// <summary>対になっていないサロゲートを含むか</summary>
    /// <remarks>
    /// 正しいサロゲートペアは1文字として数え、孤立したものだけを探す
    /// Compoundのキーには孤立サロゲートを許さないので、その検査に使う
    /// </remarks>
    internal static bool HasLoneSurrogate(string text)
    {
        // コード単位を1つずつ見て、サロゲート対をまとめる
        for (int index = 0; index < text.Length; index++)
        {
            char c = text[index];

            // 上位サロゲートは、対になる下位サロゲートとまとめて1文字を成す
            if (char.IsHighSurrogate(c))
            {
                // 対が揃っていなければ孤立サロゲート
                if (index + 1 >= text.Length || !char.IsLowSurrogate(text[index + 1]))
                {
                    return true;
                }

                index += 1;
            }
            else if (char.IsLowSurrogate(c))
            {
                // 上位サロゲートを伴わない下位サロゲートは孤立している
                return true;
            }
        }

        return false;
    }
}
