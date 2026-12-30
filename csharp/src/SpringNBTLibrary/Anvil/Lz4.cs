using System.Buffers.Binary;
using SpringNBTLibrary.Nbt;

namespace SpringNBTLibrary.Anvil;

/// <summary>
/// 圧縮方式ID 4（LZ4）のチャンクを展開する
/// </summary>
/// <remarks>
/// <para>
/// 素のLZ4ブロックでもLZ4フレーム形式でもなく、独自ヘッダを持つブロックの連結である
/// </para>
/// <para>書き込みには対応しない</para>
/// <para>NBTとして書き戻すときは既定でZlibになり、生バイトのまま書き戻すとLZ4のまま残る</para>
/// </remarks>
internal static class Lz4
{
    /// <summary>ブロックの先頭に必ず置かれる8バイト</summary>
    private static readonly byte[] Magic = "LZ4Block"u8.ToArray();

    /// <summary>ブロックヘッダの長さ</summary>
    private const int HeaderLength = 21;

    /// <summary>トークン上位4ビット: 本体が無圧縮</summary>
    private const int MethodStored = 0x10;

    /// <summary>トークン上位4ビット: 本体がLZ4圧縮</summary>
    private const int MethodCompressed = 0x20;

    /// <summary>マッチの最小長</summary>
    private const int MinMatch = 4;

    /// <summary>圧縮後の1バイトから作れるバイト数の上限</summary>
    private const int MaxExpansion = 255;

    /// <summary>展開後の長さの上限を計算するときに足す余裕</summary>
    private const int ExpansionSlack = 16;

    /// <summary>展開先を最初に確保する大きさの目安
    /// 圧縮後の長さに対する倍率で、足りなければ伸ばす</summary>
    private const int InitialExpansion = 8;

    /// <summary>LZ4Blockの連結を展開する</summary>
    /// <param name="payload">ブロックの連結</param>
    /// <param name="maxSize">展開した大きさの合計の上限</param>
    /// <exception cref="SpringNbtException">
    /// 形式に反する入力（<see cref="ErrorCode.MalformedData"/>）、
    /// 展開した大きさが上限を超える場合（<see cref="ErrorCode.LimitExceeded"/>）
    /// </exception>
    internal static byte[] Decompress(byte[] payload, long maxSize)
    {
        using MemoryStream output = new MemoryStream();
        int position = 0;

        // 入力を使い切るまでブロックを読み続ける
        while (position < payload.Length)
        {
            position = DecompressBlock(payload, position, output, maxSize);
        }

        return output.ToArray();
    }

    /// <summary>ブロックを1つ展開し、次のブロックの開始位置を返す</summary>
    private static int DecompressBlock(byte[] payload, int position, MemoryStream output, long maxSize)
    {
        if (position + HeaderLength > payload.Length)
        {
            throw SpringNbtException.Malformed(
                $"LZ4: ブロックヘッダが足りない（{payload.Length - position} バイト）");
        }

        // マジックが違えばそもそもLZ4Blockではない
        for (int index = 0; index < Magic.Length; index++)
        {
            if (payload[position + index] != Magic[index])
            {
                throw SpringNbtException.Malformed("LZ4: ブロックが LZ4Block で始まっていない");
            }
        }

        int method = payload[position + 8] & 0xF0;
        int compressedLength = BinaryPrimitives.ReadInt32LittleEndian(
            payload.AsSpan(position + 9, 4));
        int originalLength = BinaryPrimitives.ReadInt32LittleEndian(
            payload.AsSpan(position + 13, 4));
        int body = position + HeaderLength;

        ValidateLengths(compressedLength, originalLength);

        // 足すと桁あふれする値があるので、右辺から引いて比べる
        if (compressedLength > payload.Length - body)
        {
            throw SpringNbtException.Malformed("LZ4: ブロック本体が入力からはみ出している");
        }

        // 宣言された長さが上限を超えるブロックは、展開先を確保する前に打ち切る
        if (originalLength > maxSize - output.Length)
        {
            throw DecompressedOutput.LimitExceeded(maxSize);
        }

        if (method == MethodStored)
        {
            // 無圧縮なら2つの長さは一致していなければならない
            if (compressedLength != originalLength)
            {
                throw SpringNbtException.Malformed(
                    $"LZ4: 無圧縮ブロックの長さが食い違う（{compressedLength} と {originalLength}）");
            }

            output.Write(payload, body, compressedLength);
        }
        else if (method == MethodCompressed)
        {
            byte[] block = DecompressRawBlock(
                payload.AsSpan(body, compressedLength), originalLength);
            output.Write(block, 0, block.Length);
        }
        else
        {
            throw SpringNbtException.Malformed(
                $"LZ4: 未知の圧縮方式 0x{method:X2}");
        }

        return body + compressedLength;
    }

    /// <summary>ヘッダに書かれた2つの長さが妥当か調べる</summary>
    private static void ValidateLengths(int compressedLength, int originalLength)
    {
        if (compressedLength < 0 || originalLength < 0)
        {
            throw SpringNbtException.Malformed("LZ4: ブロックの長さが負値");
        }

        // 片方だけが0になることはない
        if ((compressedLength == 0) != (originalLength == 0))
        {
            throw SpringNbtException.Malformed("LZ4: ブロックの長さが片方だけ 0");
        }

        // 圧縮後の長さから作れる量を超える宣言は、展開する前に弾く
        if (originalLength > ((long)compressedLength * MaxExpansion) + ExpansionSlack)
        {
            throw SpringNbtException.Malformed($"LZ4: 展開後の長さが大きすぎる: {originalLength}");
        }
    }

    /// <summary>素のLZ4ブロックを展開する</summary>
    private static byte[] DecompressRawBlock(ReadOnlySpan<byte> source, int originalLength)
    {
        // 宣言された長さではなく実際にある入力の長さから見積もり、展開しながら伸ばす
        byte[] output = new byte[Math.Min(originalLength, (long)source.Length * InitialExpansion)];
        int input = 0;
        int written = 0;

        // シーケンスを順に読む
        while (input < source.Length)
        {
            int token = source[input];
            input++;

            long literalLength = token >> 4;

            // 15なら追加バイトで長さが続く
            if (literalLength == 15)
            {
                literalLength += ReadLength(source, ref input);
            }

            CopyLiterals(source, ref input, ref output, ref written, literalLength, originalLength);

            // リテラルを出し切って入力が尽きたら、そこで終わり
            if (input >= source.Length)
            {
                break;
            }

            if (input + 2 > source.Length)
            {
                throw SpringNbtException.Malformed("LZ4: オフセットが入力からはみ出している");
            }

            int offset = source[input] | (source[input + 1] << 8);
            input += 2;

            if (offset == 0 || offset > written)
            {
                throw SpringNbtException.Malformed($"LZ4: マッチのオフセットが不正: {offset}");
            }

            long matchLength = (token & 0x0F) + MinMatch;

            // 下位4ビットが15なら追加バイトで長さが続く
            if ((token & 0x0F) == 15)
            {
                matchLength += ReadLength(source, ref input);
            }

            CopyMatch(ref output, ref written, offset, matchLength, originalLength);
        }

        if (written != originalLength)
        {
            throw SpringNbtException.Malformed(
                $"LZ4: 展開後の長さが合わない（{written} と {originalLength}）");
        }

        // ちょうどの大きさで確保できていれば、ここでは写し直さない
        Array.Resize(ref output, written);
        return output;
    }

    /// <summary>255が続く形式の追加長さを読む</summary>
    private static long ReadLength(ReadOnlySpan<byte> source, ref int input)
    {
        // 合計はi32を超えることがあるので、64ビットで数える
        long total = 0;

        // 255未満のバイトが出るまで足し続ける
        while (true)
        {
            if (input >= source.Length)
            {
                throw SpringNbtException.Malformed("LZ4: 長さの追加バイトが途中で切れた");
            }

            int value = source[input];
            input++;
            total += value;

            if (value != 255)
            {
                return total;
            }
        }
    }

    /// <summary>これから書く分が入るように、展開先を伸ばす</summary>
    private static void Reserve(ref byte[] output, int written, long length, int limit)
    {
        if (length > limit - written)
        {
            throw SpringNbtException.Malformed("LZ4: 展開後の長さを超えた");
        }

        int needed = written + (int)length;

        if (needed <= output.Length)
        {
            return;
        }

        // 何度も伸ばさないよう、少なくとも倍にする
        // 宣言された長さは超えない
        long size = Math.Min(limit, Math.Max(needed, output.Length * 2L));
        Array.Resize(ref output, (int)size);
    }

    /// <summary>リテラルをそのまま出力へ写す</summary>
    private static void CopyLiterals(ReadOnlySpan<byte> source, ref int input,
                                     ref byte[] output, ref int written, long length, int limit)
    {
        if (length > source.Length - input)
        {
            throw SpringNbtException.Malformed("LZ4: リテラルが入力からはみ出している");
        }

        Reserve(ref output, written, length, limit);
        source.Slice(input, (int)length).CopyTo(output.AsSpan(written, (int)length));
        input += (int)length;
        written += (int)length;
    }

    /// <summary>出力済みのバイト列からマッチを写す</summary>
    private static void CopyMatch(ref byte[] output, ref int written, int offset, long length, int limit)
    {
        Reserve(ref output, written, length, limit);
        int from = written - offset;
        int count = (int)length;

        // コピー元と先が重ならなければ、まとめて写せる
        if (offset >= count)
        {
            Buffer.BlockCopy(output, from, output, written, count);
        }
        else
        {
            // コピー元と先が重なるので1バイトずつ写す
            for (int index = 0; index < count; index++)
            {
                output[written + index] = output[from + index];
            }
        }

        written += count;
    }
}
