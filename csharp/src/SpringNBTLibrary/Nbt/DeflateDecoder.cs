namespace SpringNBTLibrary.Nbt;

/// <summary>
/// deflate（RFC 1951）を展開し、読み終えた位置を返す
/// </summary>
/// <remarks>
/// <para>
/// .NETの展開は読んだ入力の量を返さないので、後ろに何かが続くときや壊れているときに使う
/// 通常の入力では使わないので、速さより読みやすさを優先し、符号は1ビットずつ調べる
/// 受け付ける符号の決まりはzlibに合わせている
/// </para>
/// </remarks>
internal sealed class DeflateDecoder
{
    private const int MaxBits = 15;
    private const int EndOfBlock = 256;
    private const int MaxLiteralCodes = 286;
    private const int MaxDistanceCodes = 30;

    private static readonly int[] LengthBases =
    {
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    };

    private static readonly int[] LengthExtraBits =
    {
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    };

    private static readonly int[] DistanceBases =
    {
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    };

    private static readonly int[] DistanceExtraBits =
    {
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    };

    /// <summary>符号長の符号は、この順で長さが並ぶ</summary>
    private static readonly int[] CodeLengthOrder =
    {
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    };

    private readonly byte[] input;
    private readonly DecompressedOutput output;
    private readonly int outputStart;
    private int position;
    private int bitBuffer;
    private int bitCount;

    private DeflateDecoder(byte[] input, int offset, DecompressedOutput output)
    {
        this.input = input;
        this.output = output;
        this.position = offset;

        // 後方参照は、このストリームの出力だけを指せる
        this.outputStart = output.Length;
    }

    /// <summary>offsetから始まるストリームを展開して足し、直後の位置を返す</summary>
    internal static int Decode(byte[] input, int offset, DecompressedOutput output)
    {
        DeflateDecoder decoder = new DeflateDecoder(input, offset, output);
        decoder.DecodeBlocks();
        return decoder.position;
    }

    private void DecodeBlocks()
    {
        bool last;

        // 最後の印が付いたブロックまで順に展開する
        do
        {
            last = Bits(1) == 1;
            int type = Bits(2);

            // ブロックの種類ごとに展開する
            // 3は使われていない
            if (type == 0)
            {
                CopyStoredBlock();
            }
            else if (type == 1)
            {
                DecodeFixedBlock();
            }
            else if (type == 2)
            {
                DecodeDynamicBlock();
            }
            else
            {
                throw Invalid("ブロックの種類が不正");
            }
        }
        // 最後の印が付いたブロックで終わる
        while (!last);
    }

    /// <summary>指定した数のビットを下位から読む</summary>
    private int Bits(int need)
    {
        int value = bitBuffer;

        // 要る分だけを1バイトずつ読み足すので、読み終えた位置がそのままストリームの末尾になる
        while (bitCount < need)
        {
            if (position >= input.Length)
            {
                throw Truncated();
            }

            value |= input[position++] << bitCount;
            bitCount += 8;
        }

        bitBuffer = value >> need;
        bitCount -= need;
        return value & ((1 << need) - 1);
    }

    /// <summary>圧縮していないブロックを写す</summary>
    private void CopyStoredBlock()
    {
        // バイトの境目まで残りのビットを捨てる
        bitBuffer = 0;
        bitCount = 0;

        if (input.Length - position < 4)
        {
            throw Truncated();
        }

        int length = input[position] | (input[position + 1] << 8);
        int complement = input[position + 2] | (input[position + 3] << 8);
        position += 4;

        if ((length ^ 0xFFFF) != complement)
        {
            throw Invalid("無圧縮ブロックの長さが合わない");
        }

        // 途中で切れていても、ある分は出力してから上限を調べる
        int available = Math.Min(length, input.Length - position);
        output.Add(input.AsSpan(position, available));
        position += available;

        if (available < length)
        {
            throw Truncated();
        }
    }

    private void DecodeFixedBlock()
    {
        byte[] lengths = new byte[288];
        lengths.AsSpan(0, 144).Fill(8);
        lengths.AsSpan(144, 112).Fill(9);
        lengths.AsSpan(256, 24).Fill(7);
        lengths.AsSpan(280, 8).Fill(8);

        byte[] distanceLengths = new byte[MaxDistanceCodes];
        distanceLengths.AsSpan().Fill(5);

        Huffman literals = new Huffman(lengths);
        Huffman distances = new Huffman(distanceLengths);
        DecodeSymbols(literals, distances);
    }

    private void DecodeDynamicBlock()
    {
        int literalCount = Bits(5) + 257;
        int distanceCount = Bits(5) + 1;
        int codeLengthCount = Bits(4) + 4;

        if (literalCount > MaxLiteralCodes || distanceCount > MaxDistanceCodes)
        {
            throw Invalid("符号の数が多すぎる");
        }

        byte[] codeLengths = new byte[19];

        // 符号長の符号の長さは、決まった順で3ビットずつ並ぶ
        for (int index = 0; index < codeLengthCount; index++)
        {
            codeLengths[CodeLengthOrder[index]] = (byte)Bits(3);
        }

        Huffman lengthCode = new Huffman(codeLengths);

        if (lengthCode.Unused != 0)
        {
            throw Invalid("符号長の符号が不完全");
        }

        byte[] lengths = ReadCodeLengths(lengthCode, literalCount + distanceCount);

        if (lengths[EndOfBlock] == 0)
        {
            throw Invalid("ブロックの終わりの符号が無い");
        }

        Huffman literals = new Huffman(lengths.AsSpan(0, literalCount));
        Huffman distances = new Huffman(lengths.AsSpan(literalCount, distanceCount));
        literals.RequireUsable();
        distances.RequireUsable();
        DecodeSymbols(literals, distances);
    }

    /// <summary>リテラルと距離の符号の長さを、繰り返しの指定を展開しながら読む</summary>
    private byte[] ReadCodeLengths(Huffman lengthCode, int count)
    {
        byte[] lengths = new byte[count];
        int index = 0;

        // 指定した数の長さがそろうまで読む
        while (index < count)
        {
            int symbol = DecodeSymbol(lengthCode);

            // 16未満は長さそのもの、16以上は繰り返しの指定
            if (symbol < 16)
            {
                lengths[index++] = (byte)symbol;
                continue;
            }

            byte value = 0;
            int repeat;

            if (symbol == 16)
            {
                // 直前の長さを繰り返すので、先頭には置けない
                if (index == 0)
                {
                    throw Invalid("繰り返す長さが無い");
                }

                value = lengths[index - 1];
                repeat = 3 + Bits(2);
            }
            else if (symbol == 17)
            {
                repeat = 3 + Bits(3);
            }
            else
            {
                repeat = 11 + Bits(7);
            }

            if (index + repeat > count)
            {
                throw Invalid("符号の長さが多すぎる");
            }

            lengths.AsSpan(index, repeat).Fill(value);
            index += repeat;
        }

        return lengths;
    }

    /// <summary>ブロックの終わりの符号まで展開する</summary>
    private void DecodeSymbols(Huffman literals, Huffman distances)
    {
        // 記号を1つずつ読み、終わりの記号で抜ける
        while (true)
        {
            int symbol = DecodeSymbol(literals);

            // 256未満はそのまま出力する
            if (symbol < EndOfBlock)
            {
                output.Add((byte)symbol);
                continue;
            }

            if (symbol == EndOfBlock)
            {
                return;
            }

            int lengthIndex = symbol - EndOfBlock - 1;

            if (lengthIndex >= LengthBases.Length)
            {
                throw Invalid("長さの符号が不正");
            }

            int length = LengthBases[lengthIndex] + Bits(LengthExtraBits[lengthIndex]);
            int distanceIndex = DecodeSymbol(distances);
            int distance = DistanceBases[distanceIndex] + Bits(DistanceExtraBits[distanceIndex]);

            if (distance > output.Length - outputStart)
            {
                throw Invalid("出力より前を参照している");
            }

            output.CopyBack(distance, length);
        }
    }

    /// <summary>正準ハフマン符号を1ビットずつ読んで記号を返す</summary>
    private int DecodeSymbol(Huffman code)
    {
        int bits = 0;
        int first = 0;
        int index = 0;

        // 長さごとに、その長さの符号の範囲に入るかを調べる
        for (int length = 1; length <= MaxBits; length++)
        {
            bits |= Bits(1);
            int count = code.Counts[length];

            if (bits - first < count)
            {
                return code.Symbols[index + (bits - first)];
            }

            index += count;
            first = (first + count) << 1;
            bits <<= 1;
        }

        throw Invalid("符号が見つからない");
    }

    private static SpringNbtException Truncated()
    {
        return SpringNbtException.Malformed("圧縮データが途中で終わっている");
    }

    private static SpringNbtException Invalid(string reason)
    {
        return SpringNbtException.Malformed($"圧縮データを展開できない: {reason}");
    }

    /// <summary>符号の長さの並びから作る正準ハフマン符号</summary>
    private sealed class Huffman
    {
        private readonly int codes;

        internal Huffman(ReadOnlySpan<byte> lengths)
        {
            codes = lengths.Length;
            Symbols = new int[lengths.Length];

            // 長さごとの符号の数を数える
            foreach (byte length in lengths)
            {
                Counts[length]++;
            }

            // 符号が1つも無ければ、過不足は問わない（読もうとした時点で失敗する）
            if (Counts[0] == codes)
            {
                return;
            }

            Unused = 1;

            // 長さが1伸びるごとに使える符号は倍になり、その長さの数だけ減る
            for (int length = 1; length <= MaxBits; length++)
            {
                Unused = (Unused << 1) - Counts[length];

                // 符号が使える数を超えたら、ここで失敗にする
                if (Unused < 0)
                {
                    throw Invalid("符号が多すぎる");
                }
            }

            int[] offsets = new int[MaxBits + 1];

            // 記号を符号の長さの順に並べるため、長さごとの開始位置を求める
            for (int length = 1; length < MaxBits; length++)
            {
                offsets[length + 1] = offsets[length] + Counts[length];
            }

            // 長さが0の記号は使わない
            for (int symbol = 0; symbol < lengths.Length; symbol++)
            {
                // 長さのある記号を、長さごとの区画に順に置く
                if (lengths[symbol] != 0)
                {
                    Symbols[offsets[lengths[symbol]]++] = symbol;
                }
            }
        }

        /// <summary>長さごとの符号の数</summary>
        internal int[] Counts { get; } = new int[MaxBits + 1];

        /// <summary>符号の順に並べた記号</summary>
        internal int[] Symbols { get; }

        /// <summary>使っていない符号の数
        /// 0なら過不足が無い</summary>
        internal int Unused { get; }

        /// <summary>符号が足りないのは、長さ1の符号が1つだけの場合に限って許す</summary>
        internal void RequireUsable()
        {
            if (Unused > 0 && codes != Counts[0] + Counts[1])
            {
                throw Invalid("符号が不完全");
            }
        }
    }
}

/// <summary>展開した出力
/// 上限を超える前に打ち切る</summary>
internal sealed class DecompressedOutput
{
    private readonly long maxSize;
    private byte[] buffer = new byte[4096];

    internal DecompressedOutput(long maxSize)
    {
        this.maxSize = maxSize;
    }

    internal int Length { get; private set; }

    internal void Add(byte value)
    {
        Reserve(1);
        buffer[Length++] = value;
    }

    internal void Add(ReadOnlySpan<byte> values)
    {
        Reserve(values.Length);
        values.CopyTo(buffer.AsSpan(Length));
        Length += values.Length;
    }

    /// <summary>distanceバイト前からlengthバイトを写す
    /// 写した分も続けて参照できる</summary>
    internal void CopyBack(int distance, int length)
    {
        Reserve(length);

        // 写した分を参照することがあるので、1バイトずつ写す
        for (int index = 0; index < length; index++)
        {
            buffer[Length] = buffer[Length - distance];
            Length++;
        }
    }

    /// <summary>start以降の出力</summary>
    internal ReadOnlySpan<byte> Since(int start) => buffer.AsSpan(start, Length - start);

    internal byte[] ToArray() => buffer.AsSpan(0, Length).ToArray();

    internal static SpringNbtException LimitExceeded(long maxSize)
    {
        return SpringNbtException.LimitExceeded($"展開後のサイズが上限 {maxSize} バイトを超えた");
    }

    private void Reserve(int count)
    {
        long required = (long)Length + count;

        if (maxSize >= 0 && required > maxSize)
        {
            throw LimitExceeded(maxSize);
        }

        if (required > Array.MaxLength)
        {
            throw SpringNbtException.LimitExceeded("展開後のサイズが1つの配列に持てる大きさを超えた");
        }

        // 足りなければ、倍の大きさへ広げる
        if (required > buffer.Length)
        {
            long size = Math.Min(Math.Max(required, (long)buffer.Length * 2), Array.MaxLength);
            Array.Resize(ref buffer, (int)size);
        }
    }
}
