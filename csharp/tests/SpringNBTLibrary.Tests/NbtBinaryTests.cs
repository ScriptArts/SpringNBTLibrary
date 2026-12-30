using System.Buffers.Binary;
using System.IO.Compression;
using System.Text;
using SpringNBTLibrary.Anvil;
using SpringNBTLibrary.Nbt;

namespace SpringNBTLibrary.Tests;

/// <summary>
/// 圧縮データの展開、書き出しの深さ、タグの扱い
/// </summary>
/// <remarks>
/// 他言語版と同じ検証項目を持つ
/// 共通テストベクタによる言語間比較はspec/run-conformance.shが担当し、
/// ここではAPIの振る舞いを直接確かめる
/// </remarks>
public class NbtBinaryTests : IDisposable
{
    private readonly string workDirectory;

    public NbtBinaryTests()
    {
        workDirectory = Path.Combine(Path.GetTempPath(), "springnbt-test-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(workDirectory);
    }

    public void Dispose()
    {
        Directory.Delete(workDirectory, recursive: true);
    }

    // -- 圧縮データの展開 -------------------------------------------------------

    [Fact]
    public void TruncatedCompressedDataIsMalformed()
    {
        foreach (byte[] data in new[] { Gz(Document()), Zl(Document()) })
        {
            // どこで切れても、壊れたデータとして扱う
            for (int length = 1; length < data.Length; length++)
            {
                AssertRejected(data[..length]);
            }
        }
    }

    [Fact]
    public void ChecksumMismatchIsMalformed()
    {
        byte[] gzipped = Gz(Document());
        byte[] zlibbed = Zl(Document());

        AssertRejected(Flipped(gzipped, gzipped.Length - 8));
        AssertRejected(Flipped(gzipped, gzipped.Length - 1));
        AssertRejected(Flipped(zlibbed, zlibbed.Length - 1));
    }

    [Fact]
    public void BrokenHeaderAndPresetDictionaryAreMalformed()
    {
        byte[] gzipped = Gz(Document());
        byte[] zlibbed = Zl(Document());

        // 予約されたフラグ
        AssertRejected(Concat(gzipped[..3], Hex("20"), gzipped[4..]));
        // deflate以外の圧縮法
        AssertRejected(Concat(gzipped[..2], Hex("07"), gzipped[3..]));
        // ヘッダーのCRCが合わない
        AssertRejected(Concat(Hex("1f8b0802000000000000ffff"), gzipped[10..]));
        // 辞書を使うzlib
        AssertRejected(Concat(Hex("782000000001"), zlibbed[2..]));
        AssertRejected(Concat(Hex("78bb00000001"), zlibbed[2..]));
    }

    [Fact]
    public void DistanceBeforeTheOutputIsMalformed()
    {
        // 出力は空のCompoundになるが、2バイト目より後を出力より前の位置から写している
        AssertRejected(Hex("789ce3026200002c000b"));
        AssertRejected(Hex("1f8b08000000000000ffe3026200783ff94e04000000"));
    }

    [Fact]
    public void StreamWithoutTheFinalBlockIsMalformed()
    {
        // 末尾はチェックサムと一致するが、最後の印が付いたブロックが無い
        byte[] block = Hex("002b00d4ff0a0000070001620000001f0000000000000000000000000000000000000000000000000000000000000000");

        AssertRejected(Concat(Hex("7801"), block, Hex("15400094")));
        AssertRejected(Concat(Hex("1f8b08000000000000ff"), block, Hex("6b608d2c2b000000")));
    }

    [Fact]
    public void GzipHeaderWithOptionalFieldsIsRead()
    {
        Assert.Equal("Bananrama", NameOf(GzipWithOptionalFields(Document())));
    }

    [Fact]
    public void GzipMembersAreConcatenated()
    {
        byte[] doc = Document();

        // 1つの文書を分けて圧縮してつないでも読める
        Assert.Equal("Bananrama", NameOf(Concat(Gz(doc[..7]), Gz(doc[7..]))));
        Assert.Equal("Bananrama", NameOf(Concat(Gz(doc[..3]), Gz(Array.Empty<byte>()), Gz(doc[3..]))));

        // 文書2つをつないだものは、2つの文書として読む
        byte[] twice = Concat(Gz(doc), Gz(doc));
        AssertCode(ErrorCode.MalformedData, () => NbtIo.ReadBytes(twice));
        Assert.Equal(2, NbtIo.ReadBytesAll(twice).Count);
    }

    [Fact]
    public void BrokenFollowingGzipMemberIsMalformed()
    {
        byte[] first = Gz(Document());
        byte[] second = Gz(Document());

        AssertRejected(Concat(first, second[..10]));
        AssertRejected(Concat(first, second[..^1]));
        AssertRejected(Concat(first, Hex("1f8b0858585858585858")));
        AssertRejected(Concat(first, Flipped(second, second.Length - 8)));
    }

    [Fact]
    public void ExtraBytesAfterCompressedDataAreIgnored()
    {
        byte[] gzipped = Gz(Document());
        byte[] zlibbed = Zl(Document());
        byte[][] gzipTails =
        {
            Encoding.ASCII.GetBytes("junk"),
            Hex("1f8b58585858"),
            // 次のメンバーに見えても、10バイトに満たなければ読まない
            Hex("1f8b08000000000000"),
            Concat(Hex("1f8b07"), new byte[20]),
            new byte[32],
            Document(),
        };

        foreach (byte[] tail in gzipTails)
        {
            Assert.Equal("Bananrama", NameOf(Concat(gzipped, tail)));
            Assert.Single(NbtIo.ReadBytesAll(Concat(gzipped, tail)));
        }

        // zlibの後ろは、何が続いても読まない
        byte[][] zlibTails =
        {
            Encoding.ASCII.GetBytes("junk"), new byte[32], gzipped, zlibbed, Document(),
        };

        foreach (byte[] tail in zlibTails)
        {
            Assert.Equal("Bananrama", NameOf(Concat(zlibbed, tail)));
            Assert.Single(NbtIo.ReadBytesAll(Concat(zlibbed, tail)));
        }
    }

    [Fact]
    public void MaxDecompressedSizeIsCheckedWhileDecompressing()
    {
        byte[] doc = Document();

        foreach (bool gzip in new[] { true, false })
        {
            byte[] data = Compress(doc, gzip);
            NbtIo.ReadBytes(data, Limit(doc.Length));
            AssertCode(ErrorCode.LimitExceeded, () => NbtIo.ReadBytes(data, Limit(doc.Length - 1)));
            AssertCode(ErrorCode.LimitExceeded, () => NbtIo.ReadBytes(data, Limit(0)));

            // 上限を超えたところで打ち切るので、その後ろが欠けていてもLIMIT_EXCEEDEDになる
            byte[] zeros = Compress(new byte[1 << 20], gzip);
            byte[] half = zeros[..(zeros.Length / 2)];
            AssertCode(ErrorCode.LimitExceeded, () => NbtIo.ReadBytes(half, Limit(1000)));
        }
    }

    [Fact]
    public void MaxDecompressedSizeCountsEveryGzipMember()
    {
        byte[] doc = Document();
        byte[] data = Concat(Gz(doc[..7]), Gz(doc[7..]));

        NbtIo.ReadBytes(data, Limit(doc.Length));
        AssertCode(ErrorCode.LimitExceeded, () => NbtIo.ReadBytes(data, Limit(doc.Length - 1)));
    }

    [Fact]
    public void LargestMaxDecompressedSizeIsAccepted()
    {
        byte[] doc = Document();

        foreach (byte[] data in new[] { Gz(doc), Zl(doc), Concat(Gz(doc[..7]), Gz(doc[7..])) })
        {
            Assert.Equal("Bananrama", NbtIo.ReadBytes(data, Limit(long.MaxValue)).Tag.GetString("name"));
        }
    }

    [Fact]
    public void CorruptionAfterTheLimitIsLimitExceeded()
    {
        byte[] doc = Document();

        // 上限を超えた時点で打ち切るので、その後ろの壊れは調べない
        foreach (byte[] data in BrokenAfterTheOutput(doc))
        {
            foreach (long size in new long[] { 0, 10, doc.Length - 1 })
            {
                AssertCode(ErrorCode.LimitExceeded, () => NbtIo.ReadBytes(data, Limit(size)));
            }

            foreach (long size in new long[] { -1, doc.Length, doc.Length + 1 })
            {
                AssertCode(ErrorCode.MalformedData, () => NbtIo.ReadBytes(data, Limit(size)));
            }
        }
    }

    /// <summary>文書を出力し切ったところより後ろが壊れている圧縮データを作る</summary>
    private static byte[][] BrokenAfterTheOutput(byte[] data)
    {
        // 無圧縮ブロックで文書を出力し、その後に種類が不正なブロックを置く
        int length = data.Length;
        byte[] header = { 0x00, (byte)length, (byte)(length >> 8), (byte)~length, (byte)(~length >> 8) };
        byte[] body = Concat(header, data, new byte[] { 0x07 });
        byte[] gzipped = Gz(data);
        byte[] zlibbed = Zl(data);

        return new[]
        {
            Concat(Hex("7801"), body),
            Concat(Hex("1f8b08000000000000ff"), body),
            Flipped(gzipped, gzipped.Length - 8),
            Flipped(zlibbed, zlibbed.Length - 1),
        };
    }

    [Fact]
    public void GzipWithManyMembersIsRead()
    {
        // 空のメンバーが多数続いても、前の文書はそのまま読める
        byte[] data = Concat(Gz(Document()), Concat(Enumerable.Repeat(Gz(Array.Empty<byte>()), 20000).ToArray()));

        Assert.Equal("Bananrama", NameOf(data));
    }

    [Fact]
    public void MaxDecompressedSizeIsNotAppliedToUncompressedInput()
    {
        byte[] doc = Document();

        foreach (long size in new long[] { 0, 10 })
        {
            NbtIo.ReadBytes(doc, Limit(size));
            NbtIo.ReadBytes(doc, new NbtReadOptions
            {
                Compression = Compression.None,
                MaxDecompressedSize = size,
            });
            Assert.Equal(2, NbtIo.ReadBytesAll(Concat(doc, doc), Limit(size)).Count);
        }
    }

    [Fact]
    public void RepeatedZlibWritesGiveTheSameBytes()
    {
        NamedTag named = NbtIo.ReadBytes(Document());
        NbtWriteOptions options = new NbtWriteOptions { Compression = Compression.Zlib };
        byte[] first = NbtIo.WriteBytes(named, options);

        for (int index = 0; index < 200; index++)
        {
            Assert.Equal(first, NbtIo.WriteBytes(named, options));
        }
    }

    [Theory]
    [InlineData(ChunkCompression.Gzip, 8)]
    [InlineData(ChunkCompression.Zlib, 4)]
    public void ChunkWithMissingTrailerIsMalformed(ChunkCompression compression, int trailer)
    {
        byte[] data = Compress(Document(), compression == ChunkCompression.Gzip);
        using RegionFile region = OpenRegion();

        foreach (int cut in new[] { 1, trailer, data.Length / 2 })
        {
            region.WriteChunkRaw(0, 0, new RawChunk(compression, data[..^cut]));
            AssertCode(ErrorCode.MalformedData, () => region.ReadChunk(0, 0));
        }
    }

    [Fact]
    public void ChunkDecompressionFollowsTheSameRulesAsNbt()
    {
        byte[] doc = Document();
        byte[] junk = Encoding.ASCII.GetBytes("junk");
        RawChunk[] readable =
        {
            new RawChunk(ChunkCompression.Gzip, Concat(Gz(doc[..7]), Gz(doc[7..]))),
            new RawChunk(ChunkCompression.Gzip, Concat(Gz(doc), junk)),
            new RawChunk(ChunkCompression.Zlib, Concat(Zl(doc), junk)),
        };
        RawChunk[] broken =
        {
            new RawChunk(ChunkCompression.Gzip, Concat(Gz(doc), Gz(doc)[..10])),
            new RawChunk(ChunkCompression.Zlib, Concat(Hex("782000000001"), Zl(doc)[2..])),
        };

        using RegionFile region = OpenRegion();

        foreach (RawChunk raw in readable)
        {
            region.WriteChunkRaw(0, 0, raw);
            Assert.Equal("Bananrama", region.ReadChunk(0, 0)!.GetString("name"));
        }

        foreach (RawChunk raw in broken)
        {
            region.WriteChunkRaw(0, 0, raw);
            AssertCode(ErrorCode.MalformedData, () => region.ReadChunk(0, 0));
        }
    }

    // -- 深さの上限 -------------------------------------------------------------

    [Fact]
    public void WritingDeeperThanMaxDepthIsLimitExceeded()
    {
        WriteUncompressed(Nested(512));
        WriteUncompressed(NestedLists(512));

        foreach (NbtCompound root in new[] { Nested(513), NestedLists(513) })
        {
            AssertCode(ErrorCode.LimitExceeded, () => WriteUncompressed(root));
            AssertCode(ErrorCode.LimitExceeded, () => NbtIo.WriteBytes(new NamedTag(string.Empty, root)));
        }

        // 値も1段に数える
        NbtCompound leaf = Nested(512);
        NbtCompound deepest = leaf;

        while (deepest.ContainsKey("a"))
        {
            deepest = deepest.GetCompound("a");
        }

        deepest.Set("v", new NbtInt(1));
        AssertCode(ErrorCode.LimitExceeded, () => WriteUncompressed(leaf));
    }

    [Fact]
    public void MaxDepthForWritingCanBeRaised()
    {
        NbtWriteOptions relaxed = new NbtWriteOptions { Compression = Compression.None, MaxDepth = 600 };
        byte[] data = NbtIo.WriteBytes(new NamedTag(string.Empty, Nested(600)), relaxed);

        NbtIo.ReadBytes(data, new NbtReadOptions { MaxDepth = 600 });
        AssertCode(ErrorCode.LimitExceeded, () => NbtIo.ReadBytes(data));
    }

    [Fact]
    public void SelfContainingCompoundIsLimitExceededWhenWritten()
    {
        NbtCompound root = new NbtCompound();
        root.Set("self", root);

        AssertCode(ErrorCode.LimitExceeded, () => WriteUncompressed(root));
    }

    [Fact]
    public void ConcurrentDeepReadsSucceed()
    {
        byte[] deep = WriteUncompressed(Nested(511));
        byte[] shallow = Document();

        // 深いデータと浅いデータを並行して読む
        Parallel.ForEach(new[] { deep, shallow, shallow }, data =>
        {
            for (int index = 0; index < 100; index++)
            {
                NbtIo.ReadBytes(data);
            }
        });
    }

    // -- タグの扱い -------------------------------------------------------------

    [Fact]
    public void ArrayBoundaryValuesAreWrittenAndReadBack()
    {
        NbtCompound root = new NbtCompound();
        root.Set("b", new NbtByteArray(new sbyte[] { -128, 0, 127 }));
        root.Set("i", new NbtIntArray(new[] { int.MinValue, 0, int.MaxValue }));
        root.Set("l", new NbtLongArray(new[] { long.MinValue, 0, long.MaxValue }));

        Assert.Equal(root, NbtIo.ReadBytes(WriteUncompressed(root)).Tag);
        Assert.Equal(root, Snbt.Parse(Snbt.Write(root)));
    }

    [Fact]
    public void TypedGettersFindKeysWrittenAsSurrogatePairs()
    {
        string pair = "\ud83d\ude00";
        NbtCompound root = new NbtCompound();
        root.SetString(pair, "x");

        Assert.Equal("x", root.OptString(pair));
        Assert.Equal("x", root.GetString(pair));
        Assert.Equal("x", root.GetString(char.ConvertFromUtf32(0x1F600)));

        root.SetInt(pair, 3);
        Assert.Equal(3, root.GetInt(pair));
    }

    [Fact]
    public void ListPositionsOutOfRangeAreRejected()
    {
        NbtList empty = new NbtList();

        foreach (int index in new[] { 1, -1, 100 })
        {
            Assert.Throws<ArgumentOutOfRangeException>(() => empty.Insert(index, new NbtInt(1)));
            Assert.Throws<ArgumentOutOfRangeException>(() => empty[index] = new NbtInt(1));
        }

        // 失敗した操作で要素型が確定していない
        Assert.Equal(TagType.End, empty.ElementType);

        NbtList values = new NbtList(TagType.Int, new NbtTag[] { new NbtInt(1), new NbtInt(2) });

        foreach (int index in new[] { 3, -3, 100 })
        {
            Assert.Throws<ArgumentOutOfRangeException>(() => values.Insert(index, new NbtInt(9)));
        }

        values.Insert(2, new NbtInt(3));
        values.Insert(0, new NbtInt(0));
        Assert.Equal(new[] { 0, 1, 2, 3 }, values.Select(value => ((NbtInt)value).Value));
    }

    [Fact]
    public void ListElementCanBeReplaced()
    {
        NbtList values = new NbtList(TagType.Int, new NbtTag[] { new NbtInt(1), new NbtInt(2) });

        values[1] = new NbtInt(5);

        Assert.Equal(new[] { 1, 5 }, values.Select(value => ((NbtInt)value).Value));
        AssertCode(ErrorCode.UnexpectedTagType, () => values[0] = new NbtString("x"));
        Assert.Equal(new NbtInt(1), values[0]);
    }

    // -- 補助 -------------------------------------------------------------------

    /// <summary>名前hello worldのCompoundに、name=Bananramaだけを持つ無圧縮のNBT</summary>
    private static byte[] Document()
    {
        return Concat(
            Hex("0a000b"), Encoding.ASCII.GetBytes("hello world"),
            Hex("080004"), Encoding.ASCII.GetBytes("name"),
            Hex("0009"), Encoding.ASCII.GetBytes("Bananrama"),
            Hex("00"));
    }

    private static byte[] Hex(string text) => Convert.FromHexString(text);

    private static byte[] Concat(params byte[][] parts) => parts.SelectMany(part => part).ToArray();

    /// <summary>指定した位置の1ビットを反転する</summary>
    private static byte[] Flipped(byte[] data, int position)
    {
        byte[] result = (byte[])data.Clone();
        result[position] ^= 0x01;
        return result;
    }

    private static byte[] Gz(byte[] data) => Compress(data, gzip: true);

    private static byte[] Zl(byte[] data) => Compress(data, gzip: false);

    private static byte[] Compress(byte[] data, bool gzip)
    {
        using MemoryStream destination = new MemoryStream();

        using (Stream encoder = CreateEncoder(destination, gzip))
        {
            encoder.Write(data, 0, data.Length);
        }

        return destination.ToArray();
    }

    private static Stream CreateEncoder(Stream destination, bool gzip)
    {
        if (gzip)
        {
            return new GZipStream(destination, CompressionLevel.Optimal, leaveOpen: true);
        }

        return new ZLibStream(destination, CompressionLevel.Optimal, leaveOpen: true);
    }

    /// <summary>gzipの末尾にあるCRC32は、圧縮する前のバイト列のもの</summary>
    private static byte[] Crc32(byte[] data)
    {
        byte[] compressed = Gz(data);
        return compressed[^8..^4];
    }

    /// <summary>追加フィールド、ファイル名、コメント、ヘッダーのCRCをすべて持つgzipを作る</summary>
    private static byte[] GzipWithOptionalFields(byte[] data)
    {
        byte[] header = Concat(
            Hex("1f8b081e0000000000ff"),
            Hex("040041420000"),
            Encoding.ASCII.GetBytes("name\0comment\0"));
        byte[] body;

        using (MemoryStream destination = new MemoryStream())
        {
            using (DeflateStream encoder = new DeflateStream(destination, CompressionLevel.Optimal, leaveOpen: true))
            {
                encoder.Write(data, 0, data.Length);
            }

            body = destination.ToArray();
        }

        byte[] length = new byte[4];
        BinaryPrimitives.WriteUInt32LittleEndian(length, (uint)data.Length);

        return Concat(header, Crc32(header)[..2], body, Crc32(data), length);
    }

    private static NbtReadOptions Limit(long size) => new NbtReadOptions { MaxDecompressedSize = size };

    private static string NameOf(byte[] data) => NbtIo.ReadBytes(data).Tag.GetString("name");

    /// <summary>1件でも複数件でも読み込みがMALFORMED_DATAになることを確かめる</summary>
    private static void AssertRejected(byte[] data)
    {
        AssertCode(ErrorCode.MalformedData, () => NbtIo.ReadBytes(data));
        AssertCode(ErrorCode.MalformedData, () => NbtIo.ReadBytesAll(data));
    }

    private static void AssertCode(ErrorCode expected, Action action)
    {
        SpringNbtException error = Assert.Throws<SpringNbtException>(action);
        Assert.Equal(expected, error.Code);
    }

    private RegionFile OpenRegion()
    {
        return RegionFile.Open(Path.Combine(workDirectory, "r.0.0.mca"), RegionFileMode.ReadWrite);
    }

    /// <summary>ルートを含めてdepth段のCompoundを作る</summary>
    private static NbtCompound Nested(int depth)
    {
        NbtCompound root = new NbtCompound();

        for (int level = 1; level < depth; level++)
        {
            NbtCompound outer = new NbtCompound();
            outer.Set("a", root);
            root = outer;
        }

        return root;
    }

    /// <summary>ルートのCompoundの下に、リストを入れ子にして合わせてdepth段にする</summary>
    private static NbtCompound NestedLists(int depth)
    {
        NbtList inner = new NbtList();

        for (int level = 2; level < depth; level++)
        {
            NbtList outer = new NbtList(TagType.List);
            outer.Add(inner);
            inner = outer;
        }

        NbtCompound root = new NbtCompound();
        root.Set("a", inner);
        return root;
    }

    private static byte[] WriteUncompressed(NbtCompound root)
    {
        return NbtIo.WriteBytes(new NamedTag(string.Empty, root), NbtWriteOptions.Uncompressed);
    }
}
