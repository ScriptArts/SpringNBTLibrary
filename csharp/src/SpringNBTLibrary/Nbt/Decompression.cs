using System.Buffers;
using System.Buffers.Binary;
using System.IO.Compression;

namespace SpringNBTLibrary.Nbt;

/// <summary>
/// gzipとzlibの展開
/// NBTの読み込みとリージョンのチャンクの展開で、同じ決まりを使う
/// </summary>
/// <remarks>
/// <para>
/// 途中で尽きた入力、チェックサムの不一致、壊れたヘッダー、辞書を使うzlibは<see cref="ErrorCode.MalformedData"/>
/// gzipのメンバーの直後が1f 8b 08で始まり、残りが10バイト以上なら、次のメンバーとして続けてつなぐ
/// それ以外の余分なバイトはgzipでもzlibでも無視する
/// 余分なバイトを無視するのは、Minecraftが使うJavaの標準の挙動に合わせるためである
/// </para>
/// <para>
/// .NETの展開は、途中で尽きた入力を例外にせず、読んだ入力の量も返さない
/// そこでまず.NETで展開し、ストリームが入力の末尾で終わっていて、チェックサムと長さが合えばその結果を使う
/// それ以外は、読んだ位置を追える<see cref="DeflateDecoder"/>で読み直す
/// </para>
/// </remarks>
internal static class Decompression
{
    /// <summary>gzipのヘッダーの固定部分の長さ</summary>
    private const int GzipHeaderLength = 10;

    /// <summary>gzipの末尾にある、CRC32と展開後の長さのバイト数</summary>
    private const int GzipTrailerLength = 8;

    /// <summary>zlibのヘッダーと末尾のAdler-32のバイト数</summary>
    private const int ZlibHeaderLength = 2;
    private const int ZlibTrailerLength = 4;

    // ヘッダーのフラグのうち、CRC、追加フィールド、ファイル名、コメント、予約の位置
    private const int FlagHeaderCrc = 0x02;
    private const int FlagExtra = 0x04;
    private const int FlagName = 0x08;
    private const int FlagComment = 0x10;
    private const int FlagReserved = 0xE0;

    /// <summary>gzipのメンバーの先頭3バイト</summary>
    private static ReadOnlySpan<byte> GzipMagic => new byte[] { 0x1F, 0x8B, 0x08 };

    /// <summary>
    /// 展開する
    /// <paramref name="maxSize"/>が0以上なら、展開した合計がそれを超えた時点で打ち切る
    /// </summary>
    internal static byte[] Decompress(byte[] data, bool gzip, long maxSize)
    {
        byte[]? plain;

        // まず.NETの展開を使い、結果を確かめられるかを調べる
        if (gzip)
        {
            plain = TryDecompressGzip(data, maxSize);
        }
        else
        {
            plain = TryDecompressZlib(data, maxSize);
        }

        if (plain is not null)
        {
            return plain;
        }

        // .NETの展開では確かめきれないので、読んだ位置を追いながら読み直す
        if (gzip)
        {
            return InflateGzip(data, maxSize);
        }

        return InflateZlib(data, maxSize);
    }

    /// <summary>
    /// メンバーが1つのgzipを.NETで展開する
    /// 本体が末尾の8バイトの直前で終わっていると確かめられなければnull
    /// </summary>
    private static byte[]? TryDecompressGzip(byte[] data, long maxSize)
    {
        int bodyStart = SkipGzipHeader(data, 0);
        int bodyEnd = data.Length - GzipTrailerLength;

        if (bodyEnd <= bodyStart)
        {
            return null;
        }

        // メンバーが末尾より手前で終わる場合も見分けたいので、最後の1バイトを分けて渡す
        using InputStream source = new InputStream(data, bodyStart, bodyEnd, holdLastByte: true);

        // 末尾の4バイトは展開後の長さなので、出力の置き場所をはじめから確保する
        // 壊れた値で大きく確保しないように、deflateで最も膨らむ場合の長さを超えないようにする
        uint recordedLength = BinaryPrimitives.ReadUInt32LittleEndian(data.AsSpan(data.Length - 4));
        long expected = Math.Min(recordedLength, (long)data.Length * 1032);
        byte[]? plain = TryDecompressWithStream(source, raw: true, maxSize, expected + 1);

        if (plain is null || !source.EndedAtLastByte || !MatchesGzipTrailer(data.AsSpan(bodyEnd), plain))
        {
            return null;
        }

        return plain;
    }

    /// <summary>
    /// zlibを.NETで展開する
    /// ストリームが途中で尽きておらず、入力の末尾がチェックサムと一致すると確かめられなければnull
    /// </summary>
    private static byte[]? TryDecompressZlib(byte[] data, long maxSize)
    {
        if (data.Length < ZlibHeaderLength + ZlibTrailerLength)
        {
            return null;
        }

        // zlibの後ろの余りは無視するので、ストリームが終わりに達したことだけを確かめる
        using InputStream source = new InputStream(data, 0, data.Length, holdLastByte: false);
        // チャンクは圧縮すると1/10前後になる
        byte[]? plain = TryDecompressWithStream(source, raw: false, maxSize, (long)data.Length * 12);

        // 途中で尽きたか、末尾がチェックサムと合わなければ、読み直して確かめる
        if (plain is null || source.ReadPastEnd
            || !MatchesZlibTrailer(data.AsSpan(data.Length - ZlibTrailerLength), plain))
        {
            return null;
        }

        return plain;
    }

    /// <summary>
    /// .NETの展開を使う
    /// 展開できなければnull
    /// </summary>
    private static byte[]? TryDecompressWithStream(Stream source, bool raw, long maxSize, long expectedLength)
    {
        using Stream decoder = CreateDecoder(source, raw);

        try
        {
            return ReadToEnd(decoder, maxSize, expectedLength);
        }
        catch (InvalidDataException)
        {
            // 失敗の理由は、読み直すときに決める
            return null;
        }
        catch (IOException)
        {
            // 辞書を使うzlibなどは、IOExceptionの派生の例外になる
            return null;
        }
    }

    private static Stream CreateDecoder(Stream source, bool raw)
    {
        if (raw)
        {
            return new DeflateStream(source, CompressionMode.Decompress, leaveOpen: true);
        }

        return new ZLibStream(source, CompressionMode.Decompress, leaveOpen: true);
    }

    /// <summary>
    /// 展開した出力を最後まで読む
    /// 上限を超えた時点で打ち切る
    /// </summary>
    private static byte[] ReadToEnd(Stream decoder, long maxSize, long expectedLength)
    {
        // 上限があれば、超えると分かる大きさより大きい配列は借りない
        if (maxSize >= 0 && maxSize < expectedLength)
        {
            expectedLength = maxSize + 1;
        }

        // 借りた配列へ直接読み、最後に1回だけ写す
        byte[] buffer = ArrayPool<byte>.Shared.Rent((int)Math.Clamp(expectedLength, 4096, 1 << 26));
        int total = 0;

        try
        {
            // 展開しながら読み進め、上限を超えた時点で打ち切る
            while (true)
            {
                // 配列がいっぱいになったら広げる
                if (total == buffer.Length)
                {
                    buffer = Grow(buffer, maxSize);
                }

                int read = decoder.Read(buffer, total, buffer.Length - total);

                if (read <= 0)
                {
                    return buffer.AsSpan(0, total).ToArray();
                }

                total += read;

                if (maxSize >= 0 && total > maxSize)
                {
                    throw DecompressedOutput.LimitExceeded(maxSize);
                }
            }
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(buffer);
        }
    }

    /// <summary>倍の大きさの配列を借りて中身を写し、元の配列は返却する</summary>
    /// <remarks>上限があれば、上限より1バイト大きい配列までしか広げない</remarks>
    private static byte[] Grow(byte[] buffer, long maxSize)
    {
        if (buffer.Length >= Array.MaxLength)
        {
            throw SpringNbtException.LimitExceeded("展開後のサイズが1つの配列に持てる大きさを超えた");
        }

        long size = Math.Min((long)buffer.Length * 2, Array.MaxLength);

        // 超えたと分かるには、上限より1バイト多く読めれば足りる
        if (maxSize >= 0)
        {
            size = Math.Min(size, maxSize + 1);
        }

        byte[] larger = ArrayPool<byte>.Shared.Rent((int)size);
        buffer.CopyTo(larger, 0);
        ArrayPool<byte>.Shared.Return(buffer);
        return larger;
    }

    private static bool MatchesGzipTrailer(ReadOnlySpan<byte> trailer, ReadOnlySpan<byte> plain)
    {
        // 長さは2の32乗で割った余りで記録される
        // 先に長さを比べると、合わないときはCRCを計算せずに済む
        return BinaryPrimitives.ReadUInt32LittleEndian(trailer[4..]) == (uint)plain.Length
            && BinaryPrimitives.ReadUInt32LittleEndian(trailer) == Checksums.Crc32(plain);
    }

    private static bool MatchesZlibTrailer(ReadOnlySpan<byte> trailer, ReadOnlySpan<byte> plain)
    {
        return BinaryPrimitives.ReadUInt32BigEndian(trailer) == Checksums.Adler32(plain);
    }

    /// <summary>gzipを読んだ位置を追いながら展開する</summary>
    private static byte[] InflateGzip(byte[] data, long maxSize)
    {
        DecompressedOutput output = new DecompressedOutput(maxSize);
        int position = 0;

        // 後ろに次のメンバーが続くあいだは、同じ決まりで展開してつなぐ
        do
        {
            int bodyStart = SkipGzipHeader(data, position);
            int memberStart = output.Length;
            position = DeflateDecoder.Decode(data, bodyStart, output);
            RequireLength(data, (long)position + GzipTrailerLength);

            if (!MatchesGzipTrailer(data.AsSpan(position, GzipTrailerLength), output.Since(memberStart)))
            {
                throw SpringNbtException.Malformed("gzipのチェックサムか長さが合わない");
            }

            position += GzipTrailerLength;
        }
        // 直後が次のメンバーの始まりなら続ける
        while (data.Length - position >= GzipHeaderLength && data.AsSpan(position).StartsWith(GzipMagic));

        return output.ToArray();
    }

    /// <summary>zlibを読んだ位置を追いながら展開する
    /// 後ろに余ったバイトは読まない</summary>
    private static byte[] InflateZlib(byte[] data, long maxSize)
    {
        RequireLength(data, ZlibHeaderLength);
        int method = data[0];
        int flags = data[1];

        // 圧縮法はdeflate（8）、ウィンドウは32KiB以下、2バイトは31の倍数で、辞書の指定は扱わない
        if ((method & 0x0F) != 8 || (method >> 4) > 7 || ((method << 8) | flags) % 31 != 0
            || (flags & 0x20) != 0)
        {
            throw SpringNbtException.Malformed("zlibのヘッダーが不正か、辞書の指定を含む");
        }

        DecompressedOutput output = new DecompressedOutput(maxSize);
        int end = DeflateDecoder.Decode(data, ZlibHeaderLength, output);
        RequireLength(data, (long)end + ZlibTrailerLength);

        if (!MatchesZlibTrailer(data.AsSpan(end, ZlibTrailerLength), output.Since(0)))
        {
            throw SpringNbtException.Malformed("zlibのチェックサムが合わない");
        }

        return output.ToArray();
    }

    /// <summary>startから始まるgzipのヘッダーを検査し、本体の始まりを返す</summary>
    private static int SkipGzipHeader(byte[] data, int start)
    {
        int position = start + GzipHeaderLength;
        RequireLength(data, position);

        // 先頭の2バイトと、圧縮法がdeflate（8）であることを確かめる
        if (!data.AsSpan(start).StartsWith(GzipMagic))
        {
            throw SpringNbtException.Malformed("gzipのヘッダーではない");
        }

        int flags = data[start + 3];

        if ((flags & FlagReserved) != 0)
        {
            throw SpringNbtException.Malformed("gzipのヘッダーに予約されたフラグがある");
        }

        // 追加フィールドは、2バイトの長さのぶんだけ読み飛ばす
        if ((flags & FlagExtra) != 0)
        {
            RequireLength(data, position + 2);
            position += 2 + BinaryPrimitives.ReadUInt16LittleEndian(data.AsSpan(position));
            RequireLength(data, position);
        }

        // ファイル名とコメントは、0で終わる文字列なので読み飛ばす
        if ((flags & FlagName) != 0)
        {
            position = SkipZeroTerminated(data, position);
        }

        // コメント
        if ((flags & FlagComment) != 0)
        {
            position = SkipZeroTerminated(data, position);
        }

        // ヘッダーのCRCは、ここまでのCRC32の下位2バイト
        if ((flags & FlagHeaderCrc) != 0)
        {
            RequireLength(data, position + 2);
            ushort stored = BinaryPrimitives.ReadUInt16LittleEndian(data.AsSpan(position));

            if ((ushort)Checksums.Crc32(data.AsSpan(start, position - start)) != stored)
            {
                throw SpringNbtException.Malformed("gzipのヘッダーのCRCが合わない");
            }

            position += 2;
        }

        return position;
    }

    /// <summary>0で終わる文字列を読み飛ばし、直後の位置を返す</summary>
    private static int SkipZeroTerminated(byte[] data, int position)
    {
        int offset = data.AsSpan(position).IndexOf((byte)0);

        if (offset < 0)
        {
            throw SpringNbtException.Malformed("gzipのヘッダーが途中で終わっている");
        }

        return position + offset + 1;
    }

    /// <summary>入力がlengthバイトに届くことを確かめる</summary>
    private static void RequireLength(byte[] data, long length)
    {
        if (length > data.Length)
        {
            throw SpringNbtException.Malformed("圧縮データが途中で終わっている");
        }
    }

    /// <summary>
    /// 入力のどこまで読まれたかを覚えるストリーム
    /// .NETの展開は、ストリームの終わりに達するまで続きの入力を読もうとする
    /// </summary>
    private sealed class InputStream : Stream
    {
        private readonly byte[] data;
        private readonly int end;
        private readonly bool holdLastByte;
        private int position;
        private bool lastByteRead;

        /// <summary><paramref name="holdLastByte"/>なら、最後の1バイトをほかと分けて渡す</summary>
        internal InputStream(byte[] data, int start, int end, bool holdLastByte)
        {
            this.data = data;
            this.end = end;
            this.holdLastByte = holdLastByte;
            position = start;
        }

        /// <summary>終わりより先を読もうとしたか
        /// 読もうとしたなら、ストリームは途中で尽きている</summary>
        internal bool ReadPastEnd { get; private set; }

        /// <summary>分けて渡した最後の1バイトまで読み、その先を読もうとしなかったか</summary>
        internal bool EndedAtLastByte => lastByteRead && !ReadPastEnd;

        public override bool CanRead => true;

        public override bool CanSeek => false;

        public override bool CanWrite => false;

        public override long Length => throw new NotSupportedException();

        public override long Position
        {
            get => throw new NotSupportedException();
            set => throw new NotSupportedException();
        }

        public override int Read(byte[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));

        public override int Read(Span<byte> buffer)
        {
            if (buffer.Length == 0)
            {
                return 0;
            }

            // 渡し切った後の読み込みは、覚えておく
            if (position >= end)
            {
                ReadPastEnd = true;
                return 0;
            }

            int available = end - position;

            // 手前を渡し終えてから、最後の1バイトを渡す
            if (holdLastByte)
            {
                // 残りが1バイトになるまでは、その手前で区切る
                if (available == 1)
                {
                    lastByteRead = true;
                }
                else
                {
                    available--;
                }
            }

            int count = Math.Min(available, buffer.Length);
            data.AsSpan(position, count).CopyTo(buffer);
            position += count;
            return count;
        }

        public override void Flush()
        {
        }

        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();

        public override void SetLength(long value) => throw new NotSupportedException();

        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    }
}
