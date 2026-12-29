using System.Diagnostics;
using System.Runtime.ExceptionServices;
using System.Runtime.InteropServices;
using SpringNBTLibrary.Anvil;
using SpringNBTLibrary.Nbt;

namespace SpringNBTLibrary.Tests;

/// <summary>
/// Anvilリージョンファイルの読み書き
/// </summary>
public class RegionFileTests : IDisposable
{
    private readonly string workDirectory;

    public RegionFileTests()
    {
        workDirectory = Path.Combine(Path.GetTempPath(), "springnbt-test-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(workDirectory);
    }

    public void Dispose()
    {
        // テストごとに作った一時ディレクトリを片付ける
        if (Directory.Exists(workDirectory))
        {
            Directory.Delete(workDirectory, recursive: true);
        }

        GC.SuppressFinalize(this);
    }

    /// <summary>共通テストベクタのディレクトリ</summary>
    private static string VectorDirectory(string name)
    {
        string current = AppContext.BaseDirectory;

        // ビルド出力からリポジトリ直下まで遡ってspec/testdataを探す
        while (current is not null)
        {
            string candidate = Path.Combine(current, "spec", "testdata", "anvil", name);

            if (Directory.Exists(candidate))
            {
                return candidate;
            }

            DirectoryInfo? parent = Directory.GetParent(current);

            if (parent is null)
            {
                break;
            }

            current = parent.FullName;
        }

        throw new DirectoryNotFoundException($"テストベクタが見つからない: anvil/{name}");
    }

    /// <summary>ベクタを一時ディレクトリへ複製し、書き込みテストで原本を汚さないようにする</summary>
    private string CopyVector(string name)
    {
        string source = VectorDirectory(name);
        string destination = Path.Combine(workDirectory, name);
        Directory.CreateDirectory(destination);

        foreach (string file in Directory.EnumerateFiles(source))
        {
            File.Copy(file, Path.Combine(destination, Path.GetFileName(file)));
        }

        return destination;
    }

    private static NbtCompound SampleChunk(int x, int z)
    {
        NbtCompound chunk = new NbtCompound();
        chunk.Set("DataVersion", new NbtInt(SpringNbt.TargetDataVersion));
        chunk.Set("xPos", new NbtInt(x));
        chunk.Set("zPos", new NbtInt(z));
        chunk.Set("yPos", new NbtInt(-4));
        chunk.Set("Status", new NbtString("minecraft:full"));
        return chunk;
    }

    // -- 座標計算 -----------------------------------------------------------

    [Theory]
    [InlineData(0, 0, 0, 0, 0, 0)]
    [InlineData(31, 31, 0, 0, 31, 31)]
    [InlineData(32, 32, 1, 1, 0, 0)]
    [InlineData(-1, -1, -1, -1, 31, 31)]
    [InlineData(-32, -32, -1, -1, 0, 0)]
    [InlineData(-33, -33, -2, -2, 31, 31)]
    public void ChunkPositionMathHandlesNegativeCoordinates(
        int chunkX, int chunkZ, int regionX, int regionZ, int localX, int localZ)
    {
        ChunkPos position = new ChunkPos(chunkX, chunkZ);

        // 算術右シフトなので負の座標でも正しく求まる
        Assert.Equal(regionX, position.Region.X);
        Assert.Equal(regionZ, position.Region.Z);
        Assert.Equal(localX, position.LocalX);
        Assert.Equal(localZ, position.LocalZ);
        Assert.Equal(localX + (localZ * 32), position.Index);
    }

    [Fact]
    public void RegionFileNameRoundtrips()
    {
        Assert.Equal("r.-1.2.mca", new RegionPos(-1, 2).FileName);

        RegionPos? parsed = RegionPos.FromFileName("r.-1.2.mca");
        Assert.NotNull(parsed);
        Assert.Equal(new RegionPos(-1, 2), parsed.Value);

        // 形式が違うものは受け付けない
        Assert.Null(RegionPos.FromFileName("r.0.0.mcr"));
        Assert.Null(RegionPos.FromFileName("region.mca"));
        Assert.Null(RegionPos.FromFileName("r.a.0.mca"));
    }

    // -- 読み込み -----------------------------------------------------------

    [Fact]
    public void EmptyRegionHasNoChunks()
    {
        using RegionFile region = RegionFile.Open(
            Path.Combine(VectorDirectory("empty"), "r.0.0.mca"));

        Assert.Empty(region.ChunkPositions());
        Assert.False(region.HasChunk(0, 0));
        Assert.Null(region.ReadChunk(0, 0));
    }

    [Fact]
    public void ReadsSingleChunk()
    {
        using RegionFile region = RegionFile.Open(
            Path.Combine(VectorDirectory("single_chunk"), "r.0.0.mca"));

        Assert.Equal(new[] { new ChunkPos(0, 0) }, region.ChunkPositions().ToArray());
        Assert.True(region.HasChunk(0, 0));

        NbtCompound? chunk = region.ReadChunk(0, 0);
        Assert.NotNull(chunk);
        Assert.Equal(5023, chunk.GetInt("DataVersion"));
        Assert.Equal("minecraft:full", chunk.GetString("Status"));
        Assert.Equal(1700000000, region.Timestamp(0, 0));
    }

    [Fact]
    public void ReadsEveryCompressionScheme()
    {
        using RegionFile region = RegionFile.Open(
            Path.Combine(VectorDirectory("mixed_compression"), "r.0.0.mca"));

        Assert.Equal(ChunkCompression.Gzip, region.ReadChunkRaw(0, 0)!.Compression);
        Assert.Equal(ChunkCompression.Zlib, region.ReadChunkRaw(1, 0)!.Compression);
        Assert.Equal(ChunkCompression.None, region.ReadChunkRaw(2, 0)!.Compression);

        // 方式が違っても中身は同じように読める
        for (int x = 0; x < 3; x++)
        {
            Assert.Equal(x, region.ReadChunk(x, 0)!.GetInt("xPos"));
        }
    }

    [Fact]
    public void ReadsLz4Chunks()
    {
        using RegionFile region = RegionFile.Open(
            Path.Combine(VectorDirectory("lz4"), "r.0.0.mca"));

        // 1ブロック / 2ブロック連結 / 無圧縮ブロック / 重なりのあるマッチ
        for (int x = 0; x < 4; x++)
        {
            Assert.Equal(ChunkCompression.Lz4, region.ReadChunkRaw(x, 0)!.Compression);
            Assert.Equal(x, region.ReadChunk(x, 0)!.GetInt("xPos"));
        }

        // 同じバイトの繰り返しは、重なりのあるマッチとして詰められている
        Assert.Equal(new string('A', 4000), region.ReadChunk(3, 0)!.GetString("filler"));
    }

    [Fact]
    public void RejectsLz4BlockWithBrokenMagic()
    {
        using RegionFile region = RegionFile.Open(
            Path.Combine(VectorDirectory("lz4_bad_magic"), "r.0.0.mca"));

        SpringNbtException error = Assert.Throws<SpringNbtException>(
            () => region.ReadChunk(0, 0));
        Assert.Equal(ErrorCode.MalformedData, error.Code);
    }

    [Fact]
    public void TruncatedGzipChunkIsMalformedData()
    {
        string directory = CopyVector("lz4");
        using RegionFile region = RegionFile.Open(
            Path.Combine(directory, "r.0.0.mca"), RegionFileMode.ReadWrite);

        // GZipのヘッダだけで本体が無い、途中で切れたチャンク
        byte[] truncated = { 0x1F, 0x8B, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF };
        region.WriteChunkRaw(0, 0, new RawChunk(ChunkCompression.Gzip, truncated));

        SpringNbtException error = Assert.Throws<SpringNbtException>(() => region.ReadChunk(0, 0));
        Assert.Equal(ErrorCode.MalformedData, error.Code);
    }

    [Fact]
    public void WritingLz4IsRejected()
    {
        string directory = CopyVector("lz4");
        using RegionFile region = RegionFile.Open(
            Path.Combine(directory, "r.0.0.mca"), RegionFileMode.ReadWrite);

        // LZ4は読み込みのみ対応なので、圧縮して書き出すことはできない
        NbtCompound chunk = region.ReadChunk(0, 0)!;
        SpringNbtException error = Assert.Throws<SpringNbtException>(
            () => region.WriteChunk(0, 0, chunk, ChunkCompression.Lz4));
        Assert.Equal(ErrorCode.UnsupportedFeature, error.Code);
    }

    [Fact]
    public void UntouchedLz4ChunksKeepTheirCompression()
    {
        string directory = CopyVector("lz4");
        string path = Path.Combine(directory, "r.0.0.mca");
        byte[] before = File.ReadAllBytes(path);

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            // 触らずに閉じるだけ
            // 生バイトに手を加えないので、LZ4のまま残る
        }

        Assert.Equal(before, File.ReadAllBytes(path));
    }

    [Fact]
    public void ReadsChunkStoredInExternalFile()
    {
        using RegionFile region = RegionFile.Open(
            Path.Combine(VectorDirectory("external_mcc"), "r.0.0.mca"));

        RawChunk? raw = region.ReadChunkRaw(0, 0);
        Assert.NotNull(raw);
        Assert.True(raw.External);
        Assert.Equal(ChunkCompression.Zlib, raw.Compression);

        Assert.Equal("minecraft:full", region.ReadChunk(0, 0)!.GetString("Status"));
    }

    [Theory]
    [InlineData("bad_offset")]
    [InlineData("overlapping_sectors")]
    [InlineData("offset_out_of_file")]
    [InlineData("truncated_chunk")]
    [InlineData("truncated_length")]
    public void BrokenHeadersAreRejected(string vector)
    {
        SpringNbtException error = Assert.Throws<SpringNbtException>(
            () => RegionFile.Open(Path.Combine(VectorDirectory(vector), "r.0.0.mca")));

        Assert.Equal(ErrorCode.MalformedData, error.Code);
    }

    [Theory]
    [InlineData("unaligned_tail", 2)]
    [InlineData("unaligned_extra_byte", 1)]
    public void UnalignedFileIsReadAsIfPaddedWithZeros(string vector, int chunkCount)
    {
        string path = Path.Combine(VectorDirectory(vector), "r.0.0.mca");
        byte[] original = File.ReadAllBytes(path);

        // 長さが4096の倍数でないことを前提にしたベクタ
        Assert.NotEqual(0, original.Length % RegionFile.SectorSize);

        using RegionFile region = RegionFile.Open(path);
        List<ChunkPos> positions = region.ChunkPositions().ToList();
        Assert.Equal(chunkCount, positions.Count);

        // すべてのチャンクを最後まで読めること
        foreach (ChunkPos position in positions)
        {
            Assert.Equal(position.X, region.ReadChunk(position.X, position.Z)!.GetInt("xPos"));
        }

        // 組み立て直すと、元のバイト列の後ろに次のセクタ境界までゼロが続く
        int padding = RegionFile.SectorSize - (original.Length % RegionFile.SectorSize);
        byte[] expected = original.Concat(new byte[padding]).ToArray();
        Assert.Equal(expected, region.ToBytes());
    }

    [Fact]
    public void UnalignedFileIsNotRewrittenWithoutChanges()
    {
        string directory = CopyVector("unaligned_tail");
        string path = Path.Combine(directory, "r.0.0.mca");
        byte[] original = File.ReadAllBytes(path);

        // 読み書きで開いても、変えなければ書き出しても閉じてもファイルは元のまま
        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.ReadChunk(1, 0);
            region.Flush();
        }

        // ワールドが使うフォルダの書き出しでも同じ
        using (RegionFolder folder = RegionFolder.Open(directory, RegionFileMode.ReadWrite))
        {
            folder.ReadChunk(1, 0);
            folder.Flush();
        }

        Assert.Equal(original, File.ReadAllBytes(path));
    }

    [Fact]
    public void WritingToUnalignedFilePadsItToSectorBoundary()
    {
        string path = Path.Combine(CopyVector("unaligned_tail"), "r.0.0.mca");

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.WriteChunk(2, 0, SampleChunk(2, 0));
        }

        // 書き出したファイルは4096の倍数になり、元からあったチャンクも読める
        Assert.Equal(0, new FileInfo(path).Length % RegionFile.SectorSize);

        using RegionFile reopened = RegionFile.Open(path);
        Assert.Equal(3, reopened.ChunkPositions().Count());
        Assert.Equal(0, reopened.ReadChunk(0, 0)!.GetInt("xPos"));
        Assert.Equal(1, reopened.ReadChunk(1, 0)!.GetInt("xPos"));
        Assert.Equal(2, reopened.ReadChunk(2, 0)!.GetInt("xPos"));
    }

    [Fact]
    public void ChunkOutsideTheRegionIsRejected()
    {
        using RegionFile region = RegionFile.Open(
            Path.Combine(VectorDirectory("empty"), "r.0.0.mca"));

        // r.0.0が担当するのは0..31の範囲だけ
        SpringNbtException error = Assert.Throws<SpringNbtException>(() => region.HasChunk(32, 0));
        Assert.Equal(ErrorCode.InvalidArgument, error.Code);
    }

    [Fact]
    public void ReadOnlyRegionRejectsWrites()
    {
        using RegionFile region = RegionFile.Open(
            Path.Combine(VectorDirectory("empty"), "r.0.0.mca"));

        SpringNbtException error = Assert.Throws<SpringNbtException>(
            () => region.WriteChunk(0, 0, SampleChunk(0, 0)));
        Assert.Equal(ErrorCode.InvalidArgument, error.Code);
    }

    // -- 書き込み -----------------------------------------------------------

    [Fact]
    public void OpeningAndFlushingWithoutChangesKeepsBytesIdentical()
    {
        // 触っていないチャンクの配置を保つことが、既存ワールドをおかしくしないための前提になる
        string directory = CopyVector("fragmented");
        string path = Path.Combine(directory, "r.0.0.mca");
        byte[] original = File.ReadAllBytes(path);

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.Flush();
        }

        Assert.Equal(original, File.ReadAllBytes(path));
    }

    [Fact]
    public void WritesAndReadsBackAChunk()
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.WriteChunk(3, 4, SampleChunk(3, 4));
            region.Flush();
        }

        using RegionFile reopened = RegionFile.Open(path);
        Assert.True(reopened.HasChunk(3, 4));
        Assert.Equal(3, reopened.ReadChunk(3, 4)!.GetInt("xPos"));

        // 書き出したファイルは必ずセクタ境界に揃う
        Assert.Equal(0, new FileInfo(path).Length % RegionFile.SectorSize);
    }

    [Fact]
    public void RewritingTheSameSizeKeepsTheChunkInPlace()
    {
        string directory = CopyVector("fragmented");
        string path = Path.Combine(directory, "r.0.0.mca");

        long originalLength = new FileInfo(path).Length;

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            // 同じ内容を書き直すので、必要セクタ数は変わらない
            NbtCompound chunk = region.ReadChunk(0, 0)!;
            region.WriteChunk(0, 0, chunk);
            region.Flush();
        }

        // その場で上書きされるので、ファイルは伸びない
        Assert.Equal(originalLength, new FileInfo(path).Length);

        using RegionFile reopened = RegionFile.Open(path);
        Assert.Equal(3, reopened.ChunkPositions().Count());
    }

    [Fact]
    public void GrowingChunkIsRelocatedWithoutBreakingOthers()
    {
        string directory = CopyVector("fragmented");
        string path = Path.Combine(directory, "r.0.0.mca");

        // 5セクタぶんになる大きなチャンクを作る
        NbtCompound big = SampleChunk(0, 0);
        big.Set("filler", new NbtByteArray(BuildIncompressibleBytes(5 * RegionFile.SectorSize)));

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.WriteChunk(0, 0, big);
            region.Flush();
        }

        using RegionFile reopened = RegionFile.Open(path);

        // 動かした結果、他の2チャンクがおかしくなっていないこと
        Assert.Equal(3, reopened.ChunkPositions().Count());
        Assert.Equal(5, reopened.ReadChunk(5, 3)!.GetInt("xPos"));
        Assert.Equal(31, reopened.ReadChunk(31, 31)!.GetInt("xPos"));
        Assert.Equal(
            big.GetByteArray("filler").Length,
            reopened.ReadChunk(0, 0)!.GetByteArray("filler").Length);
    }

    [Fact]
    public void DeletedChunkDisappearsAndOthersSurvive()
    {
        string directory = CopyVector("fragmented");
        string path = Path.Combine(directory, "r.0.0.mca");

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            Assert.True(region.DeleteChunk(5, 3));
            Assert.False(region.DeleteChunk(5, 3));
            region.Flush();
        }

        using RegionFile reopened = RegionFile.Open(path);
        Assert.False(reopened.HasChunk(5, 3));
        Assert.Equal(0, reopened.Timestamp(5, 3));
        Assert.Equal(2, reopened.ChunkPositions().Count());
    }

    [Fact]
    public void FreedSectorsAreReused()
    {
        string directory = CopyVector("fragmented");
        string path = Path.Combine(directory, "r.0.0.mca");
        long originalLength = new FileInfo(path).Length;

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.DeleteChunk(5, 3);
            region.WriteChunk(7, 7, SampleChunk(7, 7));
            region.Flush();
        }

        // 空いたセクタへ収まるので、ファイルは伸びない
        Assert.Equal(originalLength, new FileInfo(path).Length);

        using RegionFile reopened = RegionFile.Open(path);
        Assert.Equal(7, reopened.ReadChunk(7, 7)!.GetInt("xPos"));
    }

    [Fact]
    public void OptimizeCompactsTheFile()
    {
        string directory = CopyVector("fragmented");
        string path = Path.Combine(directory, "r.0.0.mca");
        long originalLength = new FileInfo(path).Length;

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.Optimize();
            region.Flush();
        }

        long optimizedLength = new FileInfo(path).Length;

        // 隙間が詰まるぶん小さくなる
        Assert.True(optimizedLength < originalLength,
            $"詰め直しても縮んでいない: {originalLength} -> {optimizedLength}");
        Assert.Equal(0, optimizedLength % RegionFile.SectorSize);

        using RegionFile reopened = RegionFile.Open(path);
        Assert.Equal(3, reopened.ChunkPositions().Count());
        Assert.Equal(1700000000, reopened.Timestamp(0, 0));
        Assert.Equal(31, reopened.ReadChunk(31, 31)!.GetInt("xPos"));
    }

    [Fact]
    public void HugeChunkGoesToExternalFileAndComesBack()
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");

        // 1MiBを超えるよう、圧縮しても縮まないデータを詰める
        NbtCompound huge = SampleChunk(1, 2);
        huge.Set("filler", new NbtByteArray(BuildIncompressibleBytes(1200 * 1024)));

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.WriteChunk(1, 2, huge, ChunkCompression.None);
            region.Flush();
        }

        string external = Path.Combine(workDirectory, "c.1.2.mcc");
        Assert.True(File.Exists(external), "外部ファイルへ退避されていない");

        using (RegionFile reopened = RegionFile.Open(path))
        {
            Assert.True(reopened.ReadChunkRaw(1, 2)!.External);
            Assert.Equal(
                huge.GetByteArray("filler").Length,
                reopened.ReadChunk(1, 2)!.GetByteArray("filler").Length);
        }

        // 小さく書き直すと内部へ戻り、外部ファイルは消える
        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.WriteChunk(1, 2, SampleChunk(1, 2));
            region.Flush();
        }

        Assert.False(File.Exists(external), "内部へ戻ったのに外部ファイルが残っている");

        using RegionFile final = RegionFile.Open(path);
        Assert.False(final.ReadChunkRaw(1, 2)!.External);
    }

    [Fact]
    public void TimestampCanBeSetExplicitly()
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.WriteChunk(0, 0, SampleChunk(0, 0));
            region.SetTimestamp(0, 0, 1234567890);
            region.Flush();
        }

        using RegionFile reopened = RegionFile.Open(path);
        Assert.Equal(1234567890, reopened.Timestamp(0, 0));
    }

    // -- RegionFolder -------------------------------------------------------

    [Fact]
    public void FolderResolvesChunksAcrossRegions()
    {
        using (RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite))
        {
            folder.WriteChunk(0, 0, SampleChunk(0, 0));
            folder.WriteChunk(-1, -1, SampleChunk(-1, -1));
            folder.WriteChunk(40, 40, SampleChunk(40, 40));
            folder.Flush();
        }

        // 3つの異なるリージョンへ振り分けられる
        Assert.True(File.Exists(Path.Combine(workDirectory, "r.0.0.mca")));
        Assert.True(File.Exists(Path.Combine(workDirectory, "r.-1.-1.mca")));
        Assert.True(File.Exists(Path.Combine(workDirectory, "r.1.1.mca")));

        using RegionFolder reopened = RegionFolder.Open(workDirectory);
        Assert.Equal(3, reopened.RegionPositions().Count());
        Assert.Equal(3, reopened.ChunkPositions().Count());
        Assert.Equal(-1, reopened.ReadChunk(-1, -1)!.GetInt("xPos"));
        Assert.Null(reopened.ReadChunk(100, 100));
        Assert.False(reopened.HasChunk(100, 100));
    }

    [Fact]
    public void ReadWriteFolderCreatesMissingDirectoryOnlyWhenWriting()
    {
        string missing = Path.Combine(workDirectory, "missing", "region");

        // 読むだけなら、無いディレクトリは作らない
        using (RegionFolder folder = RegionFolder.Open(missing, RegionFileMode.ReadWrite))
        {
            Assert.Null(folder.ReadChunk(0, 0));
        }

        Assert.False(Directory.Exists(missing));

        // 書き出すときに作る
        using (RegionFolder folder = RegionFolder.Open(missing, RegionFileMode.ReadWrite))
        {
            folder.WriteChunk(0, 0, SampleChunk(0, 0));
        }

        using RegionFolder reopened = RegionFolder.Open(missing);
        Assert.Equal(0, reopened.ReadChunk(0, 0)!.GetInt("xPos"));
    }

    [Fact]
    public void FolderKeepsCachedRegionsUnderTheLimit()
    {
        // 上限2で4リージョンへ書く
        // 古いものは閉じられるが、内容は失われない
        using (RegionFolder folder = RegionFolder.Open(
            workDirectory, RegionFileMode.ReadWrite, maxCachedRegions: 2))
        {
            for (int region = 0; region < 4; region++)
            {
                folder.WriteChunk(region * 32, 0, SampleChunk(region * 32, 0));
                Assert.True(folder.CachedRegionCount <= 2);
            }

            folder.Flush();
        }

        // 追い出されたリージョンも、書き出されてから閉じられている
        using RegionFolder reopened = RegionFolder.Open(workDirectory);
        Assert.Equal(4, reopened.RegionPositions().Count());

        for (int region = 0; region < 4; region++)
        {
            Assert.Equal(region * 32, reopened.ReadChunk(region * 32, 0)!.GetInt("xPos"));
        }
    }

    [Fact]
    public void FolderRejectsInvalidCacheLimit()
    {
        SpringNbtException error = Assert.Throws<SpringNbtException>(
            () => RegionFolder.Open(workDirectory, RegionFileMode.ReadOnly, maxCachedRegions: 0));
        Assert.Equal(ErrorCode.InvalidArgument, error.Code);
    }

    // -- 書き出しの安全性 ---------------------------------------------------

    /// <summary>リージョンの中に収まる本体の上限
    /// 超えると.mccへ退避する</summary>
    private const int MaxInline = (255 * RegionFile.SectorSize) - 5;

    /// <summary>.mccへ退避される大きさのデータを作る</summary>
    private static byte[] ExternalBytes(byte fill) => Filled(1100000, fill);

    private static byte[] Filled(int length, byte fill)
    {
        byte[] result = new byte[length];
        Array.Fill(result, fill);
        return result;
    }

    private static RawChunk Raw(byte[] data) => new RawChunk(ChunkCompression.None, data);

    private static byte[] ReadData(RegionFile region, int chunkX, int chunkZ)
    {
        RawChunk? raw = region.ReadChunkRaw(chunkX, chunkZ);
        Assert.NotNull(raw);
        return raw.Data;
    }

    /// <summary>ディレクトリの中身を、名前と内容の組にする</summary>
    private static List<string> Snapshot(string directory)
    {
        List<string> result = new List<string>();

        // 直下の要素をすべて調べる
        foreach (string path in Directory.EnumerateFileSystemEntries(directory))
        {
            // ディレクトリは内容を持たない
            if (Directory.Exists(path))
            {
                result.Add(Path.GetFileName(path) + " directory");
                continue;
            }

            result.Add(Path.GetFileName(path) + " " + Convert.ToBase64String(File.ReadAllBytes(path)));
        }

        result.Sort(StringComparer.Ordinal);
        return result;
    }

    private static List<string> Names(string directory)
    {
        List<string> result = new List<string>();

        // 直下の要素の名前を集める
        foreach (string path in Directory.EnumerateFileSystemEntries(directory))
        {
            result.Add(Path.GetFileName(path));
        }

        result.Sort(StringComparer.Ordinal);
        return result;
    }

    private static void AssertIo(Action action)
    {
        SpringNbtException error = Assert.Throws<SpringNbtException>(action);
        Assert.Equal(ErrorCode.Io, error.Code);
    }

    private static bool CanWrite(string path)
    {
        try
        {
            using FileStream stream = new FileStream(path, FileMode.Open, FileAccess.Write);
            return true;
        }
        catch (UnauthorizedAccessException)
        {
            return false;
        }
    }

    private static bool CanCreateIn(string directory)
    {
        string probe = Path.Combine(directory, "probe");

        try
        {
            File.WriteAllBytes(probe, Array.Empty<byte>());
        }
        catch (UnauthorizedAccessException)
        {
            return false;
        }

        File.Delete(probe);
        return true;
    }

    /// <summary>
    /// 権限を変える
    /// 制限が効かない環境（rootやWindowsなど）では元へ戻してfalseを返す
    /// </summary>
    private static bool Restrict(string path, int mode, Func<bool> enforced)
    {
        if (OperatingSystem.IsWindows())
        {
            return false;
        }

        UnixFileMode original = File.GetUnixFileMode(path);
        File.SetUnixFileMode(path, (UnixFileMode)mode);

        if (enforced())
        {
            return true;
        }

        File.SetUnixFileMode(path, original);
        return false;
    }

    private static void SetMode(string path, int mode)
    {
        // 権限はPOSIXにしか無い
        if (!OperatingSystem.IsWindows())
        {
            File.SetUnixFileMode(path, (UnixFileMode)mode);
        }
    }

    /// <summary>小さいチャンクと外部のチャンクを1つずつ持つリージョンを作る</summary>
    private static string MakeRegion(string directory)
    {
        string path = Path.Combine(directory, "r.0.0.mca");

        using RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunkRaw(0, 0, Raw(ExternalBytes(1)));
        region.WriteChunk(1, 0, SampleChunk(1, 0));
        return path;
    }

    [Fact]
    public void ExternalFileIsNotTouchedBeforeFlush()
    {
        string path = MakeRegion(workDirectory);
        List<string> before = Snapshot(workDirectory);

        // 削除しても、書き出すまでは.mccが残る
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        Assert.True(region.DeleteChunk(0, 0));
        Assert.Null(region.ReadChunkRaw(0, 0));
        Assert.Equal(before, Snapshot(workDirectory));

        // 小さく書き直しても、書き出すまでは.mccが残る
        region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(0, 0, SampleChunk(0, 0));
        Assert.False(region.ReadChunkRaw(0, 0)!.External);
        Assert.Equal(before, Snapshot(workDirectory));

        // 大きいまま書き直すと、書き出す前でも新しい内容が読める
        region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunkRaw(0, 0, Raw(ExternalBytes(2)));
        Assert.Equal(ExternalBytes(2), ReadData(region, 0, 0));
        Assert.True(region.ReadChunkRaw(0, 0)!.External);
        Assert.Equal(before, Snapshot(workDirectory));

        // 書き出さずに捨てたので、ディスクには元の内容が残る
        Assert.Equal(ExternalBytes(1), ReadData(RegionFile.Open(path), 0, 0));
    }

    [Fact]
    public void NewExternalFileAppearsAtFlush()
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");
        string external = Path.Combine(workDirectory, "c.0.0.mcc");
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        byte[] data = ExternalBytes(3);
        region.WriteChunkRaw(0, 0, Raw(data));
        // 書き込んだあとに呼び出し側の配列を変えても、影響しない
        Array.Clear(data);
        Assert.Empty(Names(workDirectory));
        Assert.Equal(ExternalBytes(3), ReadData(region, 0, 0));

        // 詰め直しても、メモリに置いた内容は失われない
        region.Optimize();
        Assert.Equal(ExternalBytes(3), ReadData(region, 0, 0));
        region.Flush();
        Assert.Equal(ExternalBytes(3), File.ReadAllBytes(external));

        // 書き出す前に消した外部のチャンクは、ファイルを作らない
        region.WriteChunkRaw(1, 0, Raw(ExternalBytes(4)));
        Assert.True(region.DeleteChunk(1, 0));
        region.Close();
        Assert.Equal(new[] { "c.0.0.mcc", "r.0.0.mca" }, Names(workDirectory));
    }

    /// <summary>開いたままのファイルを、先頭から読み直す</summary>
    private static byte[] ReadHeld(FileStream held)
    {
        using MemoryStream destination = new MemoryStream();
        held.Position = 0;
        held.CopyTo(destination);
        return destination.ToArray();
    }

    [Fact]
    public void FlushReplacesFilesInsteadOfRewritingThem()
    {
        // Windowsでは、ほかで開いているファイルを置き換えられない
        if (OperatingSystem.IsWindows())
        {
            return;
        }

        string path = MakeRegion(workDirectory);
        string external = Path.Combine(workDirectory, "c.0.0.mcc");
        byte[] oldRegion = File.ReadAllBytes(path);
        FileShare share = FileShare.ReadWrite | FileShare.Delete;

        // 置き換え前のファイルを開いたままにすると、上書きされていないことが分かる
        using (FileStream heldRegion = new FileStream(path, FileMode.Open, FileAccess.Read, share))
        using (FileStream heldExternal = new FileStream(external, FileMode.Open, FileAccess.Read, share))
        {
            using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
            {
                region.WriteChunkRaw(0, 0, Raw(ExternalBytes(5)));
                region.WriteChunk(2, 0, SampleChunk(2, 0));
            }

            Assert.Equal(oldRegion, ReadHeld(heldRegion));
            Assert.Equal(ExternalBytes(1), ReadHeld(heldExternal));
        }

        Assert.Equal(ExternalBytes(5), File.ReadAllBytes(external));
        Assert.Equal(new[] { "c.0.0.mcc", "r.0.0.mca" }, Names(workDirectory));
    }

    [Fact]
    public void FlushFailsWhileTheFileIsOpenOnWindowsAndCanBeRetried()
    {
        // ほかのOSでは、開いているファイルも置き換えられる
        if (!OperatingSystem.IsWindows())
        {
            return;
        }

        string path = MakeRegion(workDirectory);
        List<string> before = Snapshot(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(2, 0, SampleChunk(2, 0));

        // ほかで開いているあいだは置き換えられず、何も変わらない
        using (new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
        {
            AssertIo(region.Flush);
            Assert.Equal(before, Snapshot(workDirectory));
        }

        // 閉じられたら、もう一度書き出せる
        region.Close();

        using RegionFile reopened = RegionFile.Open(path);
        Assert.True(reopened.HasChunk(2, 0));
    }

    [Fact]
    public void ReadOnlyRegionFileFailsAndCanBeRetried()
    {
        string path = MakeRegion(workDirectory);
        List<string> before = Snapshot(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunkRaw(0, 0, Raw(ExternalBytes(6)));
        region.WriteChunk(1, 0, SampleChunk(1, 0));

        // 権限による制限が効かない環境では確かめられない
        if (!Restrict(path, 0b100_100_100, () => !CanWrite(path)))
        {
            return;
        }

        // 書き込み禁止のファイルは置き換えず、何も変えない
        AssertIo(region.Flush);
        Assert.Equal(before, Snapshot(workDirectory));
        AssertIo(region.Close);

        // 原因を取り除けば、もう一度書き出せる
        SetMode(path, 0b110_100_100);
        region.Close();

        using RegionFile reopened = RegionFile.Open(path);
        Assert.Equal(ExternalBytes(6), ReadData(reopened, 0, 0));
        Assert.Equal(1, reopened.ReadChunk(1, 0)!.GetInt("xPos"));
    }

    [Fact]
    public void DirectoryInPlaceOfAFileIsAnIoError()
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");
        string external = Path.Combine(workDirectory, "c.0.0.mcc");
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunkRaw(0, 0, Raw(ExternalBytes(7)));

        // .mcaの場所にディレクトリがある
        Directory.CreateDirectory(path);
        AssertIo(region.Flush);
        Assert.Equal(new[] { "r.0.0.mca directory" }, Snapshot(workDirectory));
        Directory.Delete(path);

        // .mccの場所にディレクトリがある
        Directory.CreateDirectory(external);
        AssertIo(region.Flush);
        Assert.Equal(new[] { "c.0.0.mcc directory" }, Snapshot(workDirectory));
        Directory.Delete(external);

        region.Flush();
        Assert.Equal(new[] { "c.0.0.mcc", "r.0.0.mca" }, Names(workDirectory));

        // 消すはずの.mccの場所がディレクトリなら、何も変えない
        string before = Convert.ToBase64String(File.ReadAllBytes(path));
        Assert.True(region.DeleteChunk(0, 0));
        File.Delete(external);
        Directory.CreateDirectory(external);
        AssertIo(region.Flush);
        Assert.Equal(new[] { "c.0.0.mcc directory", "r.0.0.mca " + before }, Snapshot(workDirectory));
        Directory.Delete(external);
        region.Close();

        // ディレクトリはリージョンファイルとして開けない
        string directory = Path.Combine(workDirectory, "r.5.0.mca");
        Directory.CreateDirectory(directory);
        AssertIo(() => RegionFile.Open(directory, RegionFileMode.ReadWrite));
        AssertIo(() => RegionFile.Open(directory, RegionFileMode.ReadOnly));
    }

    [Fact]
    public void FailureAfterWritingTemporaryFilesLeavesNothingBehind()
    {
        string regionDirectory = Path.Combine(workDirectory, "region");
        string store = Path.Combine(workDirectory, "store");
        Directory.CreateDirectory(regionDirectory);
        Directory.CreateDirectory(store);
        string path = Path.Combine(regionDirectory, "r.0.0.mca");
        string target = Path.Combine(store, "data.mca");

        using (RegionFile first = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            first.WriteChunk(1, 0, SampleChunk(1, 0));
        }

        // .mcaを別のディレクトリへ移し、シンボリックリンクにする
        File.Move(path, target);

        try
        {
            File.CreateSymbolicLink(path, Path.Combine("..", "store", "data.mca"));
        }
        catch (IOException)
        {
            return;
        }

        string original = Convert.ToBase64String(File.ReadAllBytes(target));
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunkRaw(0, 0, Raw(ExternalBytes(8)));

        // .mccの一時ファイルを書いたあと、.mcaの一時ファイルを作れない
        if (!Restrict(store, 0b101_101_101, () => !CanCreateIn(store)))
        {
            return;
        }

        AssertIo(region.Flush);
        Assert.Equal(new[] { "r.0.0.mca" }, Names(regionDirectory));
        Assert.Equal(new[] { "data.mca " + original }, Snapshot(store));

        SetMode(store, 0b111_101_101);
        region.Close();
        Assert.NotNull(new FileInfo(path).LinkTarget);
        Assert.Equal(new[] { "c.0.0.mcc", "r.0.0.mca" }, Names(regionDirectory));
        Assert.Equal(new[] { "data.mca" }, Names(store));
        Assert.Equal(ExternalBytes(8), ReadData(RegionFile.Open(path), 0, 0));
    }

    /// <summary>コマンドを実行して標準出力を返す
    /// 失敗した場合はnull</summary>
    private static string? Run(string command, params string[] arguments)
    {
        ProcessStartInfo info = new ProcessStartInfo(command)
        {
            RedirectStandardOutput = true,
            RedirectStandardError = true,
        };

        // 引数は1つずつ渡す
        foreach (string argument in arguments)
        {
            info.ArgumentList.Add(argument);
        }

        using Process process = Process.Start(info)!;
        string output = process.StandardOutput.ReadToEnd();
        process.WaitForExit();

        // コマンドが失敗した場合は出力を使わない
        if (process.ExitCode != 0)
        {
            return null;
        }

        return output.Trim();
    }

    /// <summary>所有者とグループの番号を"uid:gid"の形で返す</summary>
    private static string Owner(string path)
    {
        // lsの3列目と4列目が所有者とグループの番号
        string[] columns = Run("ls", "-ln", path)!.Split(' ', StringSplitOptions.RemoveEmptyEntries);
        return $"{columns[2]}:{columns[3]}";
    }

    /// <summary>新しく作るファイルとは違う所有者とグループを返す
    /// 用意できない環境ではnull</summary>
    private static string? OtherOwner(string directory)
    {
        // 所有者はPOSIXにしか無い
        if (OperatingSystem.IsWindows())
        {
            return null;
        }

        string probe = Path.Combine(directory, "owner-probe");
        File.WriteAllBytes(probe, Array.Empty<byte>());
        string[] created = Owner(probe).Split(':');

        // rootなら所有者も変えられる
        if (created[0] == "0")
        {
            return "1234:1234";
        }

        // 一般の利用者は、所属している別のグループへだけ変えられる
        foreach (string gid in Run("id", "-G")!.Split(' '))
        {
            // 新しいファイルと同じグループでは確かめられない
            if (gid == created[1])
            {
                continue;
            }

            // 実際に変えられたグループを使う
            if (Run("chgrp", gid, probe) is not null)
            {
                return $"{created[0]}:{gid}";
            }
        }

        return null;
    }

    [Fact]
    public void FlushKeepsOwnerAndGroup()
    {
        string path = MakeRegion(workDirectory);
        string external = Path.Combine(workDirectory, "c.0.0.mcc");
        string? owner = OtherOwner(workDirectory);

        // 違う所有者やグループを用意できない環境では確かめられない
        if (owner is null)
        {
            return;
        }

        Assert.NotNull(Run("chown", owner, path, external));
        SetMode(path, 0b110_110_000);

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.WriteChunkRaw(0, 0, Raw(ExternalBytes(9)));
        }

        // 置き換えたファイルが元の所有者とグループを引き継ぐ
        Assert.Equal(owner, Owner(path));
        Assert.Equal(owner, Owner(external));

        // 所有者を変えたあとも、権限は元のまま
        if (!OperatingSystem.IsWindows())
        {
            Assert.Equal((UnixFileMode)0b110_110_000, File.GetUnixFileMode(path));
        }
    }

    [Fact]
    public void FlushKeepsPermissionsAndSymlinks()
    {
        string path = MakeRegion(workDirectory);
        string external = Path.Combine(workDirectory, "c.0.0.mcc");
        SetMode(path, 0b110_000_000);
        SetMode(external, 0b110_100_000);

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.WriteChunkRaw(0, 0, Raw(ExternalBytes(9)));
        }

        // POSIXでは、置き換えたファイルが元の権限を引き継ぐ
        if (!OperatingSystem.IsWindows())
        {
            Assert.Equal((UnixFileMode)0b110_000_000, File.GetUnixFileMode(path));
            Assert.Equal((UnixFileMode)0b110_100_000, File.GetUnixFileMode(external));
        }

        // .mccもシンボリックリンクならリンク先を置き換える
        string target = Path.Combine(workDirectory, "data.bin");
        File.Move(external, target);

        try
        {
            File.CreateSymbolicLink(external, "data.bin");
        }
        catch (IOException)
        {
            return;
        }

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.WriteChunkRaw(0, 0, Raw(ExternalBytes(10)));
        }

        Assert.NotNull(new FileInfo(external).LinkTarget);
        Assert.Equal(ExternalBytes(10), File.ReadAllBytes(target));
    }

    [Fact]
    public void RelativeLinkInsideALinkedDirectoryIsFollowed()
    {
        string regionDirectory = Path.Combine(workDirectory, "real", "region");
        string store = Path.Combine(workDirectory, "real", "store");
        Directory.CreateDirectory(regionDirectory);
        Directory.CreateDirectory(store);
        string target = Path.Combine(store, "data.mca");
        File.WriteAllBytes(target, Array.Empty<byte>());

        // ディレクトリのリンクの中に、相対パスで".."を含むリンクを置く
        try
        {
            File.CreateSymbolicLink(
                Path.Combine(regionDirectory, "r.0.0.mca"), Path.Combine("..", "store", "data.mca"));
            Directory.CreateSymbolicLink(Path.Combine(workDirectory, "link"), Path.Combine("real", "region"));
        }
        catch (IOException)
        {
            return;
        }

        string path = Path.Combine(workDirectory, "link", "r.0.0.mca");

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.WriteChunk(1, 0, SampleChunk(1, 0));
        }

        // OSがたどるのと同じファイルを置き換える
        Assert.Equal(3 * RegionFile.SectorSize, new FileInfo(target).Length);
        Assert.NotNull(new FileInfo(path).LinkTarget);
        Assert.Equal(new[] { "data.mca" }, Names(store));
        Assert.Equal(new[] { "link", "real" }, Names(workDirectory));
    }

    [Fact]
    public void SetTimestampAcceptsTheWholeI32Range()
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.SetTimestamp(0, 0, int.MaxValue);
            region.SetTimestamp(1, 0, int.MinValue);
        }

        using RegionFile reopened = RegionFile.Open(path);
        Assert.Equal(int.MaxValue, reopened.Timestamp(0, 0));
        Assert.Equal(int.MinValue, reopened.Timestamp(1, 0));
    }

    [Theory]
    [InlineData(0x7FFFFFFF)]
    [InlineData(0x7FFFFFFC)]
    [InlineData(0x7FFFFFFB)]
    public void HugeChunkLengthIsMalformed(int length)
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");

        using (RegionFile writer = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            writer.WriteChunk(0, 0, SampleChunk(0, 0));
        }

        // 最初のチャンクはセクタ2から始まる
        byte[] data = File.ReadAllBytes(path);
        System.Buffers.Binary.BinaryPrimitives.WriteInt32BigEndian(
            data.AsSpan(2 * RegionFile.SectorSize), length);
        File.WriteAllBytes(path, data);

        using RegionFile region = RegionFile.Open(path);
        SpringNbtException raw = Assert.Throws<SpringNbtException>(() => region.ReadChunkRaw(0, 0));
        Assert.Equal(ErrorCode.MalformedData, raw.Code);
        SpringNbtException chunk = Assert.Throws<SpringNbtException>(() => region.ReadChunk(0, 0));
        Assert.Equal(ErrorCode.MalformedData, chunk.Code);
    }

    /// <summary>LZ4Blockのブロックを1つ組み立てる</summary>
    private static byte[] Lz4Block(byte method, int compressed, int original, byte[] body)
    {
        byte[] block = new byte[21 + body.Length];
        "LZ4Block"u8.CopyTo(block);
        block[8] = method;
        System.Buffers.Binary.BinaryPrimitives.WriteInt32LittleEndian(block.AsSpan(9), compressed);
        System.Buffers.Binary.BinaryPrimitives.WriteInt32LittleEndian(block.AsSpan(13), original);
        body.CopyTo(block, 21);
        return block;
    }

    /// <summary>LZ4の本体を書き込んで、チャンクとして読む</summary>
    private NbtCompound? ReadLz4(byte[] payload)
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");
        using RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunkRaw(0, 0, new RawChunk(ChunkCompression.Lz4, payload));
        return region.ReadChunk(0, 0);
    }

    [Fact]
    public void Lz4HugeDeclaredLengthsAreMalformed()
    {
        // 長さの追加バイトの合計がi32を超えるブロック
        byte[] overflow = Filled(8421507, 0xFF);
        overflow[0] = 0xF0;
        overflow[^1] = 0;

        byte[][] payloads =
        {
            Lz4Block(0x20, 1, int.MaxValue, new byte[1]),
            Lz4Block(0x10, int.MaxValue, int.MaxValue, new byte[1]),
            Lz4Block(0x20, int.MaxValue, 1, new byte[1]),
            Lz4Block(0x20, 2, 527, new byte[] { 0x10, 0x41 }),
            Lz4Block(0x20, overflow.Length, 16, overflow),
        };

        // どれもMALFORMED_DATAになる
        foreach (byte[] payload in payloads)
        {
            SpringNbtException error = Assert.Throws<SpringNbtException>(() => ReadLz4(payload));
            Assert.Equal(ErrorCode.MalformedData, error.Code);
        }
    }

    [Fact]
    public void Lz4ReadsHighlyCompressibleBlocks()
    {
        // 100000バイトの0を持つByteArrayを、1つの長いマッチに詰める
        byte[] head = { 0x0A, 0x00, 0x00, 0x07, 0x00, 0x01, 0x61, 0x00, 0x01, 0x86, 0xA0, 0x00 };
        int matchLength = 100000 - 1;
        int extra = matchLength - 4 - 15;
        List<byte> sequence = new List<byte> { (byte)((head.Length << 4) | 0x0F) };
        sequence.AddRange(head);
        sequence.Add(0x01);
        sequence.Add(0x00);

        // 追加の長さは255ずつに分ける
        while (extra >= 255)
        {
            sequence.Add(255);
            extra -= 255;
        }

        sequence.Add((byte)extra);
        sequence.Add(0x10);
        sequence.Add(0x00);
        int original = head.Length + matchLength + 1;
        NbtCompound? chunk = ReadLz4(Lz4Block(0x20, sequence.Count, original, sequence.ToArray()));

        Assert.Equal(100000, chunk!.GetByteArray("a").Length);
    }

    [Fact]
    public void FolderEvictionFailureKeepsTheRegion()
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");

        using (RegionFolder writer = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite))
        {
            writer.WriteChunk(0, 0, SampleChunk(0, 0));
        }

        RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite, 1);
        NbtCompound changed = SampleChunk(0, 0);
        changed.Set("Status", new NbtString("minecraft:noise"));
        folder.WriteChunk(0, 0, changed);

        // 権限による制限が効かない環境では確かめられない
        if (!Restrict(path, 0b100_100_100, () => !CanWrite(path)))
        {
            return;
        }

        // 追い出せない間は、何度試してもIOになり、変更はキャッシュに残る
        AssertIo(() => folder.WriteChunk(32, 0, SampleChunk(32, 0)));
        Assert.Equal(1, folder.CachedRegionCount);
        AssertIo(() => folder.Region(1, 0));
        Assert.Equal(1, folder.CachedRegionCount);

        SetMode(path, 0b110_100_100);
        folder.WriteChunk(32, 0, SampleChunk(32, 0));
        Assert.Equal(1, folder.CachedRegionCount);
        Assert.Equal("minecraft:noise", RegionFile.Open(path).ReadChunk(0, 0)!.GetString("Status"));
        folder.Close();
    }

    [Fact]
    public void FolderEvictionSkipsARegionThatCannotBeClosed()
    {
        string blocked = Path.Combine(workDirectory, "r.0.0.mca");
        using RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite, 3);
        folder.WriteChunk(0, 0, SampleChunk(0, 0));
        RegionFile first = folder.Region(0, 0)!;
        // いちばん古いリージョンだけ書けなくする
        Directory.CreateDirectory(blocked);
        folder.WriteChunk(32, 0, SampleChunk(32, 0));
        folder.WriteChunk(64, 0, SampleChunk(64, 0));

        // 次に古いリージョンを閉じるので、上限を超えずに開ける
        folder.WriteChunk(96, 0, SampleChunk(96, 0));
        Assert.Equal(3, folder.CachedRegionCount);
        Assert.True(File.Exists(Path.Combine(workDirectory, "r.1.0.mca")));

        // 閉じられなかったリージョンは後回しにするので、書けるようになっても次に古いものから閉じる
        Directory.Delete(blocked);
        folder.WriteChunk(128, 0, SampleChunk(128, 0));
        Assert.Equal(3, folder.CachedRegionCount);
        Assert.True(File.Exists(Path.Combine(workDirectory, "r.2.0.mca")));
        Assert.False(File.Exists(blocked));

        // 書き出しに成功すれば、最近使った扱いにしていないので最初に閉じる
        folder.Flush();
        folder.WriteChunk(160, 0, SampleChunk(160, 0));
        Assert.Equal(3, folder.CachedRegionCount);
        Assert.NotSame(first, folder.Region(0, 0));
        Assert.Equal(0, RegionFile.Open(blocked).ReadChunk(0, 0)!.GetInt("xPos"));
    }

    [Fact]
    public void FolderEvictionFailsWithTheFirstErrorWhenNothingCanBeClosed()
    {
        using RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite, 2);
        folder.WriteChunk(0, 0, SampleChunk(0, 0));
        folder.WriteChunk(32, 0, SampleChunk(32, 0));
        string first = Path.Combine(workDirectory, "r.0.0.mca");
        string second = Path.Combine(workDirectory, "r.1.0.mca");
        Directory.CreateDirectory(first);
        Directory.CreateDirectory(second);

        SpringNbtException error = Assert.Throws<SpringNbtException>(
            () => folder.WriteChunk(64, 0, SampleChunk(64, 0)));

        // いちばん古いリージョンのエラーを返し、どちらの変更も残す
        Assert.Equal(ErrorCode.Io, error.Code);
        Assert.Contains("r.0.0.mca", error.Message);
        Assert.Equal(2, folder.CachedRegionCount);

        Directory.Delete(first);
        Directory.Delete(second);
        folder.Flush();
        Assert.True(RegionFile.Open(first).HasChunk(0, 0));
        Assert.True(RegionFile.Open(second).HasChunk(32, 0));
    }

    [Fact]
    public void FolderFlushAndCloseTryEveryRegion()
    {
        string blocked = Path.Combine(workDirectory, "r.0.0.mca");
        RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite);

        // 3つのリージョンに1つずつ書く
        foreach (int chunkX in new[] { 0, 32, 64 })
        {
            folder.WriteChunk(chunkX, 0, SampleChunk(chunkX, 0));
        }

        // 最初のリージョンだけ書けなくする
        Directory.CreateDirectory(blocked);
        AssertIo(folder.Flush);
        Assert.True(File.Exists(Path.Combine(workDirectory, "r.1.0.mca")));
        Assert.True(File.Exists(Path.Combine(workDirectory, "r.2.0.mca")));

        folder.WriteChunk(33, 0, SampleChunk(33, 0));
        AssertIo(folder.Close);
        Assert.Equal(1, folder.CachedRegionCount);
        Assert.Equal(0, folder.ReadChunk(0, 0)!.GetInt("xPos"));
        Assert.True(RegionFile.Open(Path.Combine(workDirectory, "r.1.0.mca")).HasChunk(33, 0));

        Directory.Delete(blocked);
        folder.Close();
        folder.Close();
        Assert.Equal(0, RegionFile.Open(blocked).ReadChunk(0, 0)!.GetInt("xPos"));
    }

    [Fact]
    public void FolderListsCachedRegionsWithoutFiles()
    {
        string missing = Path.Combine(workDirectory, "region");
        using RegionFolder folder = RegionFolder.Open(missing, RegionFileMode.ReadWrite);
        folder.WriteChunk(40, 40, SampleChunk(40, 40));
        folder.WriteChunk(0, 0, SampleChunk(0, 0));
        // チャンクの無いリージョンは含めない
        folder.Region(5, 5);
        folder.WriteChunk(-1, -1, SampleChunk(-1, -1));
        folder.DeleteChunk(-1, -1);

        Assert.Equal(new[] { new RegionPos(0, 0), new RegionPos(1, 1) }, folder.RegionPositions().ToArray());
        Assert.Equal(new[] { new ChunkPos(0, 0), new ChunkPos(40, 40) }, folder.ChunkPositions().ToArray());
        Assert.False(Directory.Exists(missing));
    }

    [Fact]
    public void FolderReadingNeverCreatesFiles()
    {
        string missing = Path.Combine(workDirectory, "missing", "region");

        // ディレクトリがある場合と無い場合の両方で確かめる
        foreach (string directory in new[] { missing, workDirectory })
        {
            using RegionFolder folder = RegionFolder.Open(directory, RegionFileMode.ReadWrite);
            Assert.False(folder.HasChunk(0, 0));
            Assert.Null(folder.ReadChunk(0, 0));
            Assert.False(folder.DeleteChunk(0, 0));
            Assert.Equal(0, folder.CachedRegionCount);
            Assert.Empty(folder.ChunkPositions());
            folder.Flush();
        }

        Assert.Empty(Names(workDirectory));
    }

    [Fact]
    public void FolderChecksMissingRegionsWithoutExceptions()
    {
        int thread = Environment.CurrentManagedThreadId;
        int thrown = 0;
        EventHandler<FirstChanceExceptionEventArgs> count = (_, _) =>
        {
            // 同時に動くほかのテストの例外は数えない
            if (Environment.CurrentManagedThreadId == thread)
            {
                thrown++;
            }
        };

        // フォルダがある場合と無い場合の両方で確かめる
        foreach (string directory in new[] { workDirectory, Path.Combine(workDirectory, "missing", "region") })
        {
            using RegionFolder folder = RegionFolder.Open(directory, RegionFileMode.ReadWrite);
            AppDomain.CurrentDomain.FirstChanceException += count;

            try
            {
                Assert.False(folder.HasChunk(0, 0));
                Assert.Null(folder.ReadChunk(0, 0));
                Assert.False(folder.DeleteChunk(0, 0));
            }
            finally
            {
                AppDomain.CurrentDomain.FirstChanceException -= count;
            }
        }

        Assert.Equal(0, thrown);

        // 途中がファイルのパスは、無いものとはみなさない
        string file = Path.Combine(workDirectory, "file");
        File.WriteAllBytes(file, Array.Empty<byte>());
        AssertIo(() => RegionFolder.Open(Path.Combine(file, "region"), RegionFileMode.ReadWrite));
        AssertIo(() => RegionFolder.Open(Path.Combine(file, "a", "region"), RegionFileMode.ReadWrite));
    }

    [Fact]
    public void FolderRequiresADirectory()
    {
        string path = Path.Combine(workDirectory, "region");
        File.WriteAllBytes(path, Array.Empty<byte>());

        // ディレクトリでないパスは開く時点でIOになる
        AssertIo(() => RegionFolder.Open(path, RegionFileMode.ReadOnly));
        AssertIo(() => RegionFolder.Open(path, RegionFileMode.ReadWrite));
    }

    [Fact]
    public void UnreadableExternalFileIsAnIoError()
    {
        string path = MakeRegion(workDirectory);
        string external = Path.Combine(workDirectory, "c.0.0.mcc");

        // 権限による制限が効かない環境では確かめられない
        if (!Restrict(external, 0, () => !CanWrite(external)))
        {
            return;
        }

        using RegionFile region = RegionFile.Open(path);
        AssertIo(() => region.ReadChunkRaw(0, 0));
    }

    [Fact]
    public void ReadOnlyExternalFileIsNotReplaced()
    {
        string path = MakeRegion(workDirectory);
        string external = Path.Combine(workDirectory, "c.0.0.mcc");
        List<string> before = Snapshot(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunkRaw(0, 0, Raw(ExternalBytes(11)));

        // 権限による制限が効かない環境では確かめられない
        if (!Restrict(external, 0b100_100_100, () => !CanWrite(external)))
        {
            return;
        }

        AssertIo(region.Flush);
        Assert.Equal(before, Snapshot(workDirectory));

        SetMode(external, 0b110_100_100);
        region.Close();
        Assert.Equal(ExternalBytes(11), File.ReadAllBytes(external));
    }

    [Fact]
    public void ReadOnlyDirectoryIsAnIoError()
    {
        string directory = Path.Combine(workDirectory, "region");
        Directory.CreateDirectory(directory);
        string path = MakeRegion(directory);
        List<string> before = Snapshot(directory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        Assert.True(region.DeleteChunk(0, 0));

        // 権限による制限が効かない環境では確かめられない
        if (!Restrict(directory, 0b101_101_101, () => !CanCreateIn(directory)))
        {
            return;
        }

        AssertIo(region.Flush);
        Assert.Equal(before, Snapshot(directory));

        SetMode(directory, 0b111_101_101);
        region.Close();
        Assert.Equal(new[] { "r.0.0.mca" }, Names(directory));
    }

    [Fact]
    public void FolderWithoutPermissionIsAnIoError()
    {
        string directory = Path.Combine(workDirectory, "region");
        Directory.CreateDirectory(directory);
        MakeRegion(directory);
        using RegionFolder folder = RegionFolder.Open(directory);

        // 権限による制限が効かない環境では確かめられない
        if (!Restrict(directory, 0, () => !CanCreateIn(directory)))
        {
            return;
        }

        // 読めないフォルダを「チャンクが無い」とみなさない
        try
        {
            AssertIo(() => folder.RegionPositions().ToList());
            AssertIo(() => folder.ChunkPositions().ToList());
            AssertIo(() => folder.HasChunk(0, 0));
            AssertIo(() => folder.ReadChunk(0, 0));
            AssertIo(() => RegionFile.Open(Path.Combine(directory, "r.0.0.mca")));
        }
        finally
        {
            SetMode(directory, 0b111_101_101);
        }
    }

    [Theory]
    [InlineData("r.+1.0.mca")]
    [InlineData("r.007.0.mca")]
    [InlineData("r.0.-0.mca")]
    [InlineData("r.1.2.mca\n")]
    [InlineData("r.1.2.mca.")]
    [InlineData("r.1.2.mca.tmp")]
    [InlineData("r.\u0661.2.mca")]
    [InlineData("r. 1.2.mca")]
    [InlineData("r.1\0.2.mca")]
    [InlineData("r.2147483648.0.mca")]
    [InlineData("r.0.-2147483649.mca")]
    [InlineData("r.0.99999999999999999999.mca")]
    [InlineData("R.1.2.mca")]
    public void RegionFileNameMustMatchExactly(string name)
    {
        Assert.Null(RegionPos.FromFileName(name));
    }

    [Fact]
    public void RegionFileNameAcceptsTheI32Range()
    {
        Assert.Equal(
            new RegionPos(int.MaxValue, int.MinValue),
            RegionPos.FromFileName("r.2147483647.-2147483648.mca"));
    }

    [Theory]
    [InlineData(67108863, 0, true)]
    [InlineData(67108864, 0, false)]
    [InlineData(-67108864, 0, true)]
    [InlineData(-67108865, 0, false)]
    [InlineData(0, 67108863, true)]
    [InlineData(0, 67108864, false)]
    [InlineData(0, -67108864, true)]
    [InlineData(0, -67108865, false)]
    public void ChunkPositionsSkipCoordinatesOutsideTheI32Range(int regionX, int regionZ, bool listed)
    {
        // 両端のチャンクを持つリージョンを作り、ファイル名だけを差し替える
        string source = Path.Combine(workDirectory, "r.0.0.mca");

        using (RegionFile writer = RegionFile.Open(source, RegionFileMode.ReadWrite))
        {
            writer.WriteChunk(0, 0, SampleChunk(0, 0));
            writer.WriteChunk(31, 31, SampleChunk(31, 31));
        }

        string path = Path.Combine(workDirectory, new RegionPos(regionX, regionZ).FileName);
        File.Move(source, path);
        List<ChunkPos> expected = new List<ChunkPos>();

        // 座標がintに収まるリージョンだけ、チャンクを返す
        if (listed)
        {
            expected.Add(new ChunkPos(regionX * 32, regionZ * 32));
            expected.Add(new ChunkPos((regionX * 32) + 31, (regionZ * 32) + 31));
        }

        using RegionFile file = RegionFile.Open(path);
        using RegionFolder folder = RegionFolder.Open(workDirectory);
        Assert.Equal(expected, file.ChunkPositions().ToList());
        Assert.Equal(expected, folder.ChunkPositions().ToList());
    }

    // -- フォルダが書けないリージョンを扱うとき ------------------------------

    [Fact]
    public void FolderRejectsTheFirstChangeToAnUnreplaceableRegion()
    {
        string path = MakeRegion(workDirectory);
        byte[] original = File.ReadAllBytes(path);
        using RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite);
        Assert.True(folder.HasChunk(1, 0));

        // 読んだあとでディレクトリに置き換えると、権限に頼らず置き換えられなくなる
        File.Delete(path);
        Directory.CreateDirectory(path);
        AssertIo(() => folder.WriteChunk(2, 0, SampleChunk(2, 0)));
        AssertIo(() => folder.DeleteChunk(1, 0));

        // メモリの内容は変わらず、書き出すものも無い
        Assert.False(folder.HasChunk(2, 0));
        Assert.True(folder.HasChunk(1, 0));
        // 消すチャンクが無ければ、置き換えられるかを調べない
        Assert.False(folder.DeleteChunk(3, 0));
        folder.Flush();

        // 原因を取り除けば書ける
        Directory.Delete(path);
        File.WriteAllBytes(path, original);
        folder.WriteChunk(2, 0, SampleChunk(2, 0));
        folder.Flush();
        using RegionFile reopened = RegionFile.Open(path);
        Assert.True(reopened.HasChunk(2, 0));
    }

    [Fact]
    public void FolderRejectsTheFirstChangeToAReadOnlyRegionFile()
    {
        string path = MakeRegion(workDirectory);
        List<string> before = Snapshot(workDirectory);

        // 権限による制限が効かない環境では確かめられない
        if (!Restrict(path, 0b100_100_100, () => !CanWrite(path)))
        {
            return;
        }

        using (RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite))
        {
            AssertIo(() => folder.WriteChunk(2, 0, SampleChunk(2, 0)));
            AssertIo(() => folder.DeleteChunk(1, 0));
            Assert.False(folder.HasChunk(2, 0));
            Assert.True(folder.HasChunk(1, 0));
            folder.Flush();
        }

        // 読み取り専用で開いたフォルダは、今までどおり引数の誤りにする
        using (RegionFolder folder = RegionFolder.Open(workDirectory))
        {
            SpringNbtException error = Assert.Throws<SpringNbtException>(
                () => folder.WriteChunk(2, 0, SampleChunk(2, 0)));
            Assert.Equal(ErrorCode.InvalidArgument, error.Code);
        }

        Assert.Equal(before, Snapshot(workDirectory));
        SetMode(path, 0b110_100_100);
    }

    [Fact]
    public void EvictionPostponesRegionsThatFailedToWrite()
    {
        string blocked = Path.Combine(workDirectory, "r.0.0.mca");
        using RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite, maxCachedRegions: 2);
        folder.WriteChunk(0, 0, SampleChunk(0, 0));
        RegionFile first = folder.Region(0, 0)!;
        Directory.CreateDirectory(blocked);
        folder.WriteChunk(32, 0, SampleChunk(32, 0));
        // いちばん古いr.0.0は書けないので、次に古いr.1.0を閉じる
        folder.WriteChunk(64, 0, SampleChunk(64, 0));
        Directory.Delete(blocked);

        // 一度失敗したリージョンは後回しになり、ほかに閉じられるものがあれば書き直さない
        folder.WriteChunk(96, 0, SampleChunk(96, 0));
        Assert.False(File.Exists(blocked));
        Assert.Same(first, folder.Region(0, 0));

        // 書き出しに成功したら後回しをやめ、古い順に閉じる
        folder.Flush();
        Assert.True(folder.HasChunk(96, 0));
        folder.Region(4, 0);
        Assert.NotSame(first, folder.Region(0, 0));
    }

    [Fact]
    public void EvictionRetriesPostponedRegionsWhenNothingElseCanClose()
    {
        string blocked = Path.Combine(workDirectory, "r.0.0.mca");
        using RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite, maxCachedRegions: 1);
        folder.WriteChunk(0, 0, SampleChunk(0, 0));
        Directory.CreateDirectory(blocked);

        // 閉じられるものが無ければ、最初のエラーを返す
        AssertIo(() => folder.WriteChunk(32, 0, SampleChunk(32, 0)));
        AssertIo(() => folder.WriteChunk(32, 0, SampleChunk(32, 0)));
        Directory.Delete(blocked);
        folder.WriteChunk(32, 0, SampleChunk(32, 0));

        Assert.True(File.Exists(blocked));
    }

    [Fact]
    public void FolderDoesNotCreateFilesForUnchangedMissingRegions()
    {
        string directory = Path.Combine(workDirectory, "region");
        using (RegionFolder folder = RegionFolder.Open(directory, RegionFileMode.ReadWrite, maxCachedRegions: 2))
        {
            Assert.NotNull(folder.Region(0, 0));
            folder.Flush();

            // 書き込みが途中で失敗して、何も変わらなかったリージョン
            NbtCompound broken = new NbtCompound();
            broken.SetInt(new string('a', 70000), 1);
            SpringNbtException error = Assert.Throws<SpringNbtException>(() => folder.WriteChunk(32, 0, broken));
            Assert.Equal(ErrorCode.InvalidArgument, error.Code);
            Assert.False(folder.DeleteChunk(32, 0));
            folder.Flush();

            // 追い出しとCloseでも作らない
            folder.Region(2, 0);
            folder.Region(3, 0);
        }

        Assert.False(Directory.Exists(directory));

        // RegionFileを直接開いた場合は、今までどおり書き出すときに作る
        string path = Path.Combine(directory, "r.0.0.mca");

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.Flush();
        }

        Assert.True(File.Exists(path));
    }

    [Theory]
    [InlineData(67108864, 0)]
    [InlineData(0, -67108865)]
    [InlineData(int.MaxValue, int.MinValue)]
    public void RegionsOutsideTheChunkRangeCanBeOptimized(int regionX, int regionZ)
    {
        // 普通の位置で作ったリージョンを、チャンク座標がintに収まらない名前に変える
        string original = MakeRegion(workDirectory);
        string originalExternal = Path.Combine(workDirectory, "c.0.0.mcc");
        string path = Path.Combine(workDirectory, $"r.{regionX}.{regionZ}.mca");
        string external = Path.Combine(workDirectory, $"c.{32L * regionX}.{32L * regionZ}.mcc");
        File.Move(original, path);
        File.Move(originalExternal, external);

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.Optimize();
            region.Flush();

            // どのチャンク座標もこのリージョンの外なので、引数の誤りになる
            Action[] actions =
            {
                () => region.HasChunk(0, 0),
                () => region.Timestamp(0, 0),
                () => region.SetTimestamp(0, 0, 1),
                () => region.ReadChunkRaw(0, 0),
                () => region.ReadChunk(0, 0),
                () => region.WriteChunk(0, 0, SampleChunk(0, 0)),
                () => region.WriteChunkRaw(0, 0, Raw(new byte[1])),
                () => region.DeleteChunk(0, 0),
            };

            foreach (Action action in actions)
            {
                Assert.Equal(ErrorCode.InvalidArgument, Assert.Throws<SpringNbtException>(action).Code);
            }

            Assert.Empty(region.ChunkPositions());
            Assert.NotEmpty(region.ToBytes());
        }

        using (RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite))
        {
            Assert.Equal(new[] { new RegionPos(regionX, regionZ) }, folder.RegionPositions());
            Assert.Empty(folder.ChunkPositions());
            folder.Flush();
        }

        // 中身は元の位置の名前へ戻して確かめる
        File.Move(path, original);
        File.Move(external, originalExternal);
        using RegionFile reopened = RegionFile.Open(original);
        Assert.Equal(ExternalBytes(1), ReadData(reopened, 0, 0));
        Assert.Equal(1, reopened.ReadChunk(1, 0)!.GetInt("xPos"));
    }

    // -- 展開後の大きさの上限 ----------------------------------------------

    /// <summary>無圧縮のLZ4ブロックを2つ並べる</summary>
    private static byte[] Lz4Stored(byte[] plain)
    {
        int half = plain.Length / 2;
        byte[] first = plain[..half];
        byte[] second = plain[half..];
        return Lz4Block(0x10, first.Length, first.Length, first)
            .Concat(Lz4Block(0x10, second.Length, second.Length, second))
            .ToArray();
    }

    private static byte[] Pack(ChunkCompression compression, byte[] plain)
    {
        // LZ4は書き込みに対応しないので、テストで組み立てる
        if (compression == ChunkCompression.Lz4)
        {
            return Lz4Stored(plain);
        }

        return ChunkCodec.Compress(plain, compression);
    }

    [Theory]
    [InlineData(ChunkCompression.Zlib)]
    [InlineData(ChunkCompression.Gzip)]
    [InlineData(ChunkCompression.Lz4)]
    public void DecompressedChunksAreLimited(ChunkCompression compression)
    {
        byte[] plain = Filled(100_000, 7);
        RawChunk raw = new RawChunk(compression, Pack(compression, plain));

        Assert.Equal(plain, ChunkCodec.Decompress(raw, plain.Length));

        // 1バイトでも超えれば打ち切る
        foreach (long limit in new long[] { plain.Length - 1, 1, 0 })
        {
            SpringNbtException error = Assert.Throws<SpringNbtException>(() => ChunkCodec.Decompress(raw, limit));
            Assert.Equal(ErrorCode.LimitExceeded, error.Code);
        }
    }

    [Fact]
    public void GzipMembersAreLimitedInTotal()
    {
        byte[] member = ChunkCodec.Compress(Filled(1000, 7), ChunkCompression.Gzip);
        RawChunk raw = new RawChunk(ChunkCompression.Gzip, member.Concat(member).ToArray());

        Assert.Equal(2000, ChunkCodec.Decompress(raw, 2000).Length);
        SpringNbtException error = Assert.Throws<SpringNbtException>(() => ChunkCodec.Decompress(raw, 1999));
        Assert.Equal(ErrorCode.LimitExceeded, error.Code);
    }

    [Fact]
    public void Lz4BlocksOverTheLimitAreRejectedBeforeDecompressing()
    {
        // 本体が壊れていても、宣言された長さが上限を超えれば、展開せずに打ち切る
        RawChunk raw = new RawChunk(ChunkCompression.Lz4, Lz4Block(0x20, 1000, 200_000, Filled(1000, 0xFF)));

        SpringNbtException error = Assert.Throws<SpringNbtException>(() => ChunkCodec.Decompress(raw, 100_000));
        Assert.Equal(ErrorCode.LimitExceeded, error.Code);
    }

    [Fact]
    public void ChunkLimitIsOneGibibyte()
    {
        Assert.Equal(1L << 30, ChunkCodec.MaxDecompressedSize);
    }

    // -- フォルダの同期 ----------------------------------------------------

    [Fact]
    public void FlushSyncsFoldersAfterRenamingAndBeforeRemovingExternalFiles()
    {
        string directory = Path.Combine(workDirectory, "dimension", "region");
        string path = Path.Combine(directory, "r.0.0.mca");
        string external = Path.Combine(directory, "c.0.0.mcc");
        List<(string Folder, bool External, long Length)> synced = new List<(string, bool, long)>();

        // このテストのフォルダの同期だけを、そのときのファイルの様子と一緒に記録する
        void Record(string folder)
        {
            // ほかのテストの同期は数えない
            if (folder.StartsWith(workDirectory, StringComparison.Ordinal))
            {
                long length = 0;

                if (File.Exists(path))
                {
                    length = new FileInfo(path).Length;
                }

                synced.Add((folder, File.Exists(external), length));
            }
        }

        DirectorySync.Syncing += Record;

        try
        {
            using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
            {
                region.WriteChunkRaw(0, 0, Raw(ExternalBytes(1)));
            }

            // 新しく作ったフォルダの親を外側から順に同期し、置き換えたあとに置いたフォルダを同期する
            Assert.Equal(
                new[] { workDirectory, Path.Combine(workDirectory, "dimension"), directory },
                synced.Select(entry => entry.Folder));
            Assert.Equal(new FileInfo(path).Length, synced[^1].Length);
            synced.Clear();

            using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
            {
                region.WriteChunk(0, 0, SampleChunk(0, 0));
            }

            // 要らない.mccを消すのは、フォルダを同期したあと
            var single = Assert.Single(synced);
            Assert.Equal(directory, single.Folder);
            Assert.True(single.External);
            Assert.False(File.Exists(external));
        }
        finally
        {
            DirectorySync.Syncing -= Record;
        }
    }

    [Fact]
    public void DirectorySyncIgnoresFoldersThatCannotBeSynced()
    {
        // 対応しない環境や開けないフォルダでは、何もせずに戻る
        Assert.False(DirectorySync.Sync(Path.Combine(workDirectory, "missing")));
        Assert.Equal(!OperatingSystem.IsWindows(), DirectorySync.Sync(workDirectory));
    }

    // -- 通常のファイルでないもの ------------------------------------------

    [Theory]
    [InlineData("folder")]
    [InlineData("fifo")]
    [InlineData("fifoLink")]
    [InlineData("socket")]
    [InlineData("deviceLink")]
    public void NonRegularRegionFilesAreIoErrors(string kind)
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");

        // 管理者は/devにも書けるので、不具合があるとデバイスを置き換えてしまう
        if ((kind == "deviceLink" && Environment.IsPrivilegedProcess) || !SpecialFiles.Make(path, kind))
        {
            return;
        }

        List<string> before = Names(workDirectory);

        SpecialFiles.WithinTimeout(() =>
        {
            AssertIo(() => RegionFile.Open(path));
            AssertIo(() => RegionFile.Open(path, RegionFileMode.ReadWrite));

            // 読み取り専用と読み書きのどちらでも同じ
            foreach (RegionFileMode mode in new[] { RegionFileMode.ReadOnly, RegionFileMode.ReadWrite })
            {
                using RegionFolder folder = RegionFolder.Open(workDirectory, mode);
                // 一覧はファイル名だけで決めるので、今までどおり含める
                Assert.Equal(new[] { new RegionPos(0, 0) }, folder.RegionPositions());
                AssertIo(() => folder.HasChunk(0, 0));
                AssertIo(() => folder.ReadChunk(0, 0));
                AssertIo(() => folder.ChunkPositions().ToArray());
                AssertIo(() => folder.Region(0, 0));
            }

            using RegionFolder writable = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite);
            AssertIo(() => writable.WriteChunk(0, 0, SampleChunk(0, 0)));
            AssertIo(() => writable.DeleteChunk(0, 0));
        });

        Assert.Equal(before, Names(workDirectory));
    }

    [Theory]
    [InlineData("folder")]
    [InlineData("fifo")]
    [InlineData("fifoLink")]
    [InlineData("socket")]
    [InlineData("deviceLink")]
    public void FilesThatBecomeNonRegularAreNotWritten(string kind)
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");
        string loaded = Path.Combine(workDirectory, "r.1.0.mca");

        using (RegionFile existing = RegionFile.Open(loaded, RegionFileMode.ReadWrite))
        {
            existing.WriteChunk(32, 0, SampleChunk(32, 0));
        }

        // 失敗したときにCloseの例外で隠れないよう、usingにしない
        RegionFile fresh = RegionFile.Open(path, RegionFileMode.ReadWrite);
        fresh.WriteChunk(0, 0, SampleChunk(0, 0));
        RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite);
        Assert.True(folder.HasChunk(32, 0));

        File.Delete(loaded);

        // 管理者は/devにも書けるので、不具合があるとデバイスを置き換えてしまう
        if ((kind == "deviceLink" && Environment.IsPrivilegedProcess)
            || !SpecialFiles.Make(path, kind) || !SpecialFiles.Make(loaded, kind))
        {
            return;
        }

        SpecialFiles.WithinTimeout(() =>
        {
            // 開いたあとで置き換わった場所へは書かない
            AssertIo(fresh.Flush);
            // 変更の無いリージョンを変える前にも確かめる
            AssertIo(() => folder.WriteChunk(32, 0, SampleChunk(32, 0)));
            AssertIo(() => folder.DeleteChunk(32, 0));
        });
    }

    [Theory]
    [InlineData("folder")]
    [InlineData("fifo")]
    [InlineData("fifoLink")]
    [InlineData("socket")]
    [InlineData("deviceLink")]
    public void NonRegularExternalFilesAreIoErrors(string kind)
    {
        string path = MakeRegion(workDirectory);
        string external = Path.Combine(workDirectory, "c.0.0.mcc");
        byte[] original = File.ReadAllBytes(path);
        File.Delete(external);

        // 管理者は/devにも書けるので、不具合があるとデバイスを置き換えてしまう
        if ((kind == "deviceLink" && Environment.IsPrivilegedProcess) || !SpecialFiles.Make(external, kind))
        {
            return;
        }

        List<string> before = Names(workDirectory);

        SpecialFiles.WithinTimeout(() =>
        {
            AssertIo(() => RegionFile.Open(path).ReadChunkRaw(0, 0));

            // 内部に収まるチャンクを書くと.mccを消し、外部のチャンクを書くと.mccを置き換える
            // 削除も.mccを消すので、どれも何も変えずにIOにする
            Action<RegionFile>[] changes =
            {
                region => region.WriteChunk(0, 0, SampleChunk(0, 0)),
                region => region.WriteChunkRaw(0, 0, Raw(ExternalBytes(2))),
                region => region.DeleteChunk(0, 0),
            };

            // 変え方ごとに開き直す
            foreach (Action<RegionFile> change in changes)
            {
                RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
                change(region);
                AssertIo(region.Flush);
            }
        });

        Assert.Equal(original, File.ReadAllBytes(path));
        Assert.Equal(before, Names(workDirectory));
    }

    /// <summary>pathに、たどった先を調べられないリンクか、何も指さないリンクを作る
    /// 作れない環境ではfalse</summary>
    /// <remarks>kindは、自分を指すloop、権限の無いフォルダの中を指すlocked、
    /// 指す先の無いmissing、ファイルの下を指すthroughFile</remarks>
    private bool MakeLink(string path, string kind)
    {
        // ファイルの種類を調べる関数を呼ばないWindowsでは確かめない
        if (OperatingSystem.IsWindows())
        {
            return false;
        }

        // 自分の名前を指すと、たどる先が終わらない
        if (kind == "loop")
        {
            File.CreateSymbolicLink(path, Path.GetFileName(path));
            return true;
        }

        // 無い名前を指すリンクにする
        if (kind == "missing")
        {
            File.CreateSymbolicLink(path, "nowhere");
            return true;
        }

        // 通常のファイルの下は、何も置けない場所になる
        if (kind == "throughFile")
        {
            File.WriteAllBytes(Path.Combine(workDirectory, "plain"), Array.Empty<byte>());
            File.CreateSymbolicLink(path, Path.Combine(workDirectory, "plain", "below"));
            return true;
        }

        // 管理者は権限の制限を受けないので確かめない
        if (Environment.IsPrivilegedProcess)
        {
            return false;
        }

        string locked = Path.Combine(workDirectory, "locked");
        Directory.CreateDirectory(locked);
        File.WriteAllBytes(Path.Combine(locked, "data.mcc"), new byte[] { 1 });
        File.CreateSymbolicLink(path, Path.Combine(locked, "data.mcc"));
        SetMode(locked, 0);
        return true;
    }

    /// <summary>後片付けで消せるように、権限を戻す</summary>
    private void UnlockFolder()
    {
        string locked = Path.Combine(workDirectory, "locked");

        // 権限を外したフォルダがある場合だけ戻す
        if (Directory.Exists(locked))
        {
            SetMode(locked, 0b111_000_000);
        }
    }

    [Theory]
    [InlineData("loop", true)]
    [InlineData("locked", true)]
    [InlineData("missing", false)]
    [InlineData("throughFile", false)]
    public void UncheckableKindsAreIoErrorsUnlessNothingIsThere(string kind, bool fails)
    {
        string path = Path.Combine(workDirectory, "c.0.0.mcc");

        // リンクを作れない環境では確かめない
        if (!MakeLink(path, kind))
        {
            return;
        }

        try
        {
            // 何も無い場合を除き、種類を調べられなければIOになる
            if (fails)
            {
                AssertIo(() => RegionFiles.EnsureRegular(path));
            }
            else
            {
                RegionFiles.EnsureRegular(path);
            }
        }
        finally
        {
            UnlockFolder();
        }
    }

    [Theory]
    [InlineData("loop")]
    [InlineData("locked")]
    public void UncheckableExternalFilesAreNotRemoved(string kind)
    {
        string path = MakeRegion(workDirectory);
        string external = Path.Combine(workDirectory, "c.0.0.mcc");
        byte[] original = File.ReadAllBytes(path);
        File.Delete(external);

        // リンクを作れない環境では確かめない
        if (!MakeLink(external, kind))
        {
            return;
        }

        try
        {
            // 内部に収まるチャンクを書くと.mccを消すので、調べられなければ何も変えない
            RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
            region.WriteChunk(0, 0, SampleChunk(0, 0));
            AssertIo(region.Flush);
        }
        finally
        {
            UnlockFolder();
        }

        Assert.Equal(original, File.ReadAllBytes(path));
        Assert.NotNull(new FileInfo(external).LinkTarget);
    }

    [Theory]
    [InlineData("missing")]
    [InlineData("throughFile")]
    public void LinksToNothingAreRemovedAsExternalFiles(string kind)
    {
        string path = MakeRegion(workDirectory);
        string external = Path.Combine(workDirectory, "c.0.0.mcc");
        File.Delete(external);

        // リンクを作れない環境では確かめない
        if (!MakeLink(external, kind))
        {
            return;
        }

        using (RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite))
        {
            region.WriteChunk(0, 0, SampleChunk(0, 0));
        }

        Assert.Null(new FileInfo(external).LinkTarget);
    }

    // -- statxの無い古いLinux ----------------------------------------------

    [Theory]
    [InlineData(Architecture.X64, 332)]
    [InlineData(Architecture.Arm64, 291)]
    [InlineData(Architecture.X86, null)]
    [InlineData(Architecture.Arm, null)]
    public void StatxSystemCallNumbersDependOnTheProcessor(Architecture processor, int? expected)
    {
        Assert.Equal(expected, (int?)FileOwner.StatxSystemCallNumber(processor));
    }

    [Fact]
    public void KindsAreCheckedByTheSystemCallWhenStatxIsMissing()
    {
        // システムコールの番号はLinuxのものなので、ほかでは確かめない
        if (!OperatingSystem.IsLinux()
            || FileOwner.StatxSystemCallNumber(RuntimeInformation.ProcessArchitecture) is null)
        {
            return;
        }

        string plain = Path.Combine(workDirectory, "plain");
        File.WriteAllBytes(plain, Array.Empty<byte>());
        string fifo = Path.Combine(workDirectory, "fifo");

        // FIFOを作れなければ確かめない
        if (!SpecialFiles.MakeFifo(fifo))
        {
            return;
        }

        // statxの呼び出しを、古いglibcのように関数が見つからないものにする
        FileOwner.StatxForTests = () => throw new EntryPointNotFoundException();

        try
        {
            Assert.True(FileOwner.IsRegularFile(plain));
            Assert.False(FileOwner.IsRegularFile(fifo));
            Assert.Null(FileOwner.IsRegularFile(Path.Combine(workDirectory, "nothing"), out int error));
            Assert.Equal(2, error);
        }
        finally
        {
            FileOwner.StatxForTests = null;
        }
    }

    [Theory]
    [InlineData(@"\\?\C:\world\region", @"C:\world\region")]
    [InlineData(@"\\?\UNC\server\share\world", @"\\server\share\world")]
    [InlineData(@"C:\world", @"C:\world")]
    public void DevicePrefixesAreRemovedFromRealPaths(string given, string expected)
    {
        // Windowsで実際の場所を問い合わせると付く前置きを外す
        Assert.Equal(expected, RealPaths.RemoveDevicePrefix(given));
    }

    // -- 置き換え先のフォルダの確認 ----------------------------------------

    [Fact]
    public void RegionsInUnwritableFoldersAreNotChanged()
    {
        string directory = Path.Combine(workDirectory, "region");
        Directory.CreateDirectory(directory);
        string first = MakeRegion(directory);
        string second = Path.Combine(directory, "r.1.0.mca");

        using (RegionFile region = RegionFile.Open(second, RegionFileMode.ReadWrite))
        {
            region.WriteChunk(32, 0, SampleChunk(32, 0));
        }

        List<string> before = Snapshot(directory);

        // 権限による制限が効かない環境では確かめられない
        if (!Restrict(directory, 0b101_101_101, () => !CanCreateIn(directory)))
        {
            return;
        }

        try
        {
            RegionFolder folder = RegionFolder.Open(directory, RegionFileMode.ReadWrite, maxCachedRegions: 1);
            AssertIo(() => folder.WriteChunk(1, 0, SampleChunk(1, 0)));
            AssertIo(() => folder.DeleteChunk(1, 0));
            // 消すチャンクが無ければ確かめない
            Assert.False(folder.DeleteChunk(2, 0));
            // 何も変えていないので、ほかのリージョンを開ける
            Assert.NotNull(folder.ReadChunk(32, 0));
            AssertIo(() => folder.WriteChunk(32, 0, SampleChunk(32, 0)));
            Assert.NotNull(folder.ReadChunk(1, 0));
            folder.Close();

            // RegionFileを直接開いた場合は、書き出すときに失敗する
            RegionFile direct = RegionFile.Open(first, RegionFileMode.ReadWrite);
            Assert.True(direct.DeleteChunk(1, 0));
            AssertIo(direct.Flush);
        }
        finally
        {
            SetMode(directory, 0b111_101_101);
        }

        Assert.Equal(before, Snapshot(directory));
    }

    [Fact]
    public void TheFolderOfALinkTargetIsChecked()
    {
        string directory = Path.Combine(workDirectory, "region");
        string store = Path.Combine(workDirectory, "store");
        Directory.CreateDirectory(directory);
        Directory.CreateDirectory(store);
        string path = MakeRegion(directory);
        string target = Path.Combine(store, "data.mca");
        File.Move(path, target);

        try
        {
            File.CreateSymbolicLink(path, Path.Combine("..", "store", "data.mca"));
        }
        catch (IOException)
        {
            return;
        }

        // 権限による制限が効かない環境では確かめられない
        if (!Restrict(store, 0b101_101_101, () => !CanCreateIn(store)))
        {
            return;
        }

        try
        {
            RegionFolder folder = RegionFolder.Open(directory, RegionFileMode.ReadWrite);
            AssertIo(() => folder.WriteChunk(1, 0, SampleChunk(1, 0)));
            folder.Close();
        }
        finally
        {
            SetMode(store, 0b111_101_101);
        }

        Assert.Equal(new[] { "data.mca" }, Names(store));
        Assert.Equal(new[] { "c.0.0.mcc", "r.0.0.mca" }, Names(directory));
    }

    [Fact]
    public void CheckingTheFolderLeavesNoTemporaryFiles()
    {
        MakeRegion(workDirectory);
        List<string> before = Names(workDirectory);

        RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite);
        folder.WriteChunk(1, 0, SampleChunk(1, 0));

        // 確かめるために作った空のファイルは、すぐに消す
        Assert.Equal(before, Names(workDirectory));
        folder.Close();
        Assert.Equal(before, Names(workDirectory));
    }

    // -- 置き換えの試し直し ------------------------------------------------

    /// <summary>ディスクの空きが無い場合のHResult</summary>
    private const int DiskFull = unchecked((int)0x80070070);

    /// <summary>ほかのプログラムが開いているために、名前の変更が失敗した場合の例外</summary>
    private static Exception Held(uint hresult)
    {
        // アクセス拒否は、.NETではUnauthorizedAccessExceptionになる
        if (hresult == 0x80070005)
        {
            return new UnauthorizedAccessException("開かれている");
        }

        return new IOException("開かれている", unchecked((int)hresult));
    }

    /// <summary>OSの判定と名前の変更を差し替えて処理し、待った時間を返す</summary>
    private static List<int> WithRenaming(bool windows, Action<string, string> move, Action body)
    {
        List<int> waits = new List<int>();
        RegionFiles.OperationsForTests = ReplaceOperations.Default with
        {
            IsWindows = windows,
            Wait = waits.Add,
            Move = move,
        };

        try
        {
            body();
        }
        finally
        {
            RegionFiles.OperationsForTests = null;
        }

        return waits;
    }

    [Theory]
    [InlineData(0x80070005u)]
    [InlineData(0x80070020u)]
    [InlineData(0x80070021u)]
    public void RenamingIsRetriedWhileTheFileIsHeldOnWindows(uint hresult)
    {
        string path = MakeRegion(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(2, 0, SampleChunk(2, 0));
        int failures = 0;

        List<int> waits = WithRenaming(
            true,
            (source, destination) =>
            {
                // 3回だけ失敗させる
                if (failures < 3)
                {
                    failures += 1;
                    throw Held(hresult);
                }

                File.Move(source, destination, overwrite: true);
            },
            region.Flush);

        Assert.Equal(new[] { 10, 20, 40 }, waits);
        Assert.True(RegionFile.Open(path).HasChunk(2, 0));
        Assert.Equal(new[] { "c.0.0.mcc", "r.0.0.mca" }, Names(workDirectory));
    }

    [Fact]
    public void RenamingGivesUpAfterSevenAttempts()
    {
        string path = MakeRegion(workDirectory);
        List<string> before = Snapshot(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(2, 0, SampleChunk(2, 0));
        List<Exception> failures = new List<Exception>();
        SpringNbtException? error = null;

        List<int> waits = WithRenaming(
            true,
            (_, _) =>
            {
                Exception failure = Held(0x80070020);
                failures.Add(failure);
                throw failure;
            },
            () => error = Assert.Throws<SpringNbtException>(region.Flush));

        Assert.Equal(new[] { 10, 20, 40, 80, 160, 320 }, waits);
        Assert.Equal(7, failures.Count);
        Assert.Equal(ErrorCode.Io, error!.Code);
        // 最後の失敗をそのまま原因にする
        Assert.Same(failures[^1], error.InnerException);
        Assert.Equal(before, Snapshot(workDirectory));

        region.Flush();
        Assert.True(RegionFile.Open(path).HasChunk(2, 0));
    }

    [Theory]
    [InlineData(true, 0x80070070u)]
    [InlineData(true, 0x80131620u)]
    [InlineData(false, 0x80070020u)]
    [InlineData(false, 0x80070005u)]
    public void OtherRenameFailuresAreNotRetried(bool windows, uint hresult)
    {
        string path = MakeRegion(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(2, 0, SampleChunk(2, 0));
        int attempts = 0;

        List<int> waits = WithRenaming(
            windows,
            (_, _) =>
            {
                attempts += 1;
                throw Held(hresult);
            },
            () => AssertIo(region.Flush));

        Assert.Empty(waits);
        Assert.Equal(1, attempts);
    }

    [Fact]
    public void FlushWaitsForAFileThatIsClosedSoonOnWindows()
    {
        // ほかのOSでは、開いているファイルも置き換えられる
        if (!OperatingSystem.IsWindows())
        {
            return;
        }

        string path = MakeRegion(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(2, 0, SampleChunk(2, 0));

        // 削除の共有を許さずに開いている間は、名前を変えられない
        FileStream held = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite);
        Thread closer = new Thread(() =>
        {
            Thread.Sleep(100);
            held.Dispose();
        });
        closer.Start();

        region.Flush();
        closer.Join();
        Assert.True(RegionFile.Open(path).HasChunk(2, 0));
    }

    [Fact]
    public void FlushWaitsForAFileSharedOnlyForReadingOnWindows()
    {
        // 書き込みの共有を許さない指定は、ほかのOSでは妨げにならない
        if (!OperatingSystem.IsWindows())
        {
            return;
        }

        string path = MakeRegion(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(2, 0, SampleChunk(2, 0));

        // 読み取りだけを共有している間は、書き込み用に開けない
        FileStream held = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read);
        Thread closer = new Thread(() =>
        {
            Thread.Sleep(100);
            held.Dispose();
        });
        closer.Start();

        region.Flush();
        closer.Join();
        Assert.True(RegionFile.Open(path).HasChunk(2, 0));
    }

    /// <summary>OSの判定と一部の操作を差し替えて処理し、待った時間を返す</summary>
    private static List<int> WithReplaced(
        bool windows, Func<ReplaceOperations, ReplaceOperations> change, Action body)
    {
        List<int> waits = new List<int>();
        RegionFiles.OperationsForTests = change(ReplaceOperations.Default with
        {
            IsWindows = windows,
            Wait = waits.Add,
        });

        try
        {
            body();
        }
        finally
        {
            RegionFiles.OperationsForTests = null;
        }

        return waits;
    }

    [Theory]
    [InlineData(0x80070020u)]
    [InlineData(0x80070021u)]
    public void OpeningForWriteIsRetriedWhileTheFileIsSharedOnWindows(uint hresult)
    {
        string path = MakeRegion(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(2, 0, SampleChunk(2, 0));
        int attempts = 0;

        List<int> waits = WithReplaced(
            true,
            operations => operations with
            {
                OpenForWrite = target =>
                {
                    attempts += 1;

                    // 2回だけ失敗させる
                    if (attempts <= 2)
                    {
                        throw Held(hresult);
                    }

                    ReplaceOperations.Default.OpenForWrite(target);
                },
            },
            region.Flush);

        Assert.Equal(new[] { 10, 20 }, waits);
        Assert.Equal(3, attempts);
        Assert.True(RegionFile.Open(path).HasChunk(2, 0));
    }

    [Fact]
    public void OpeningForWriteGivesUpAfterSevenAttempts()
    {
        string path = MakeRegion(workDirectory);
        List<string> before = Snapshot(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(2, 0, SampleChunk(2, 0));
        List<Exception> failures = new List<Exception>();
        SpringNbtException? error = null;

        List<int> waits = WithReplaced(
            true,
            operations => operations with
            {
                OpenForWrite = _ =>
                {
                    Exception failure = Held(0x80070020);
                    failures.Add(failure);
                    throw failure;
                },
            },
            () => error = Assert.Throws<SpringNbtException>(region.Flush));

        Assert.Equal(new[] { 10, 20, 40, 80, 160, 320 }, waits);
        Assert.Equal(7, failures.Count);
        Assert.Equal(ErrorCode.Io, error!.Code);
        Assert.Same(failures[^1], error.InnerException);
        Assert.Equal(before, Snapshot(workDirectory));

        region.Flush();
        Assert.True(RegionFile.Open(path).HasChunk(2, 0));
    }

    [Theory]
    [InlineData(true, 0x80070005u)]
    [InlineData(true, 0x80070070u)]
    [InlineData(false, 0x80070020u)]
    [InlineData(false, 0x80070021u)]
    public void OtherOpenFailuresAreNotRetried(bool windows, uint hresult)
    {
        string path = MakeRegion(workDirectory);
        List<string> before = Snapshot(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(2, 0, SampleChunk(2, 0));
        int attempts = 0;

        List<int> waits = WithReplaced(
            windows,
            operations => operations with
            {
                OpenForWrite = _ =>
                {
                    attempts += 1;
                    throw Held(hresult);
                },
            },
            () => AssertIo(region.Flush));

        Assert.Empty(waits);
        Assert.Equal(1, attempts);
        Assert.Equal(before, Snapshot(workDirectory));
    }

    [Fact]
    public void ChangingARegionWaitsForASharedFileOnWindows()
    {
        MakeRegion(workDirectory);
        RegionFolder folder = RegionFolder.Open(workDirectory, RegionFileMode.ReadWrite);
        int attempts = 0;

        // 変更の無いリージョンを初めて変える前の確認も、同じように試し直す
        List<int> waits = WithReplaced(
            true,
            operations => operations with
            {
                OpenForWrite = target =>
                {
                    attempts += 1;

                    // 2回だけ失敗させる
                    if (attempts <= 2)
                    {
                        throw Held(0x80070020);
                    }

                    ReplaceOperations.Default.OpenForWrite(target);
                },
            },
            () => folder.WriteChunk(2, 0, SampleChunk(2, 0)));

        Assert.Equal(new[] { 10, 20 }, waits);
        folder.Close();
        Assert.True(RegionFile.Open(Path.Combine(workDirectory, "r.0.0.mca")).HasChunk(2, 0));
    }

    [Theory]
    [InlineData(0x80070005u)]
    [InlineData(0x80070020u)]
    [InlineData(0x80070021u)]
    public void RemovingAnExternalFileIsRetriedWhileItIsHeldOnWindows(uint hresult)
    {
        string path = MakeRegion(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        // 内部に収まる大きさへ書き直すと、c.0.0.mccは要らなくなる
        region.WriteChunk(0, 0, SampleChunk(0, 0));
        int attempts = 0;

        List<int> waits = WithReplaced(
            true,
            operations => operations with
            {
                Delete = target =>
                {
                    attempts += 1;

                    // 2回だけ失敗させる
                    if (attempts <= 2)
                    {
                        throw Held(hresult);
                    }

                    File.Delete(target);
                },
            },
            region.Flush);

        Assert.Equal(new[] { 10, 20 }, waits);
        Assert.Equal(3, attempts);
        Assert.Equal(new[] { "r.0.0.mca" }, Names(workDirectory));
    }

    [Fact]
    public void RemovingAnExternalFileGivesUpAfterSevenAttempts()
    {
        string path = MakeRegion(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(0, 0, SampleChunk(0, 0));
        List<Exception> failures = new List<Exception>();
        SpringNbtException? error = null;

        List<int> waits = WithReplaced(
            true,
            operations => operations with
            {
                Delete = _ =>
                {
                    Exception failure = Held(0x80070020);
                    failures.Add(failure);
                    throw failure;
                },
            },
            () => error = Assert.Throws<SpringNbtException>(region.Flush));

        Assert.Equal(new[] { 10, 20, 40, 80, 160, 320 }, waits);
        Assert.Equal(7, failures.Count);
        Assert.Equal(ErrorCode.Io, error!.Code);
        Assert.Same(failures[^1], error.InnerException);

        // 原因を取り除けば、もう一度書き出して消せる
        region.Flush();
        Assert.Equal(new[] { "r.0.0.mca" }, Names(workDirectory));
    }

    [Theory]
    [InlineData(true, 0x80070070u)]
    [InlineData(false, 0x80070020u)]
    [InlineData(false, 0x80070005u)]
    public void OtherRemovalFailuresAreNotRetried(bool windows, uint hresult)
    {
        string path = MakeRegion(workDirectory);
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);
        region.WriteChunk(0, 0, SampleChunk(0, 0));
        int attempts = 0;

        List<int> waits = WithReplaced(
            windows,
            operations => operations with
            {
                Delete = _ =>
                {
                    attempts += 1;
                    throw Held(hresult);
                },
            },
            () => AssertIo(region.Flush));

        Assert.Empty(waits);
        Assert.Equal(1, attempts);
    }

    // -- 長いパス ----------------------------------------------------------

    [Theory]
    [InlineData(@"C:\world\region", @"\\?\C:\world\region")]
    [InlineData(@"\\server\share\world", @"\\?\UNC\server\share\world")]
    [InlineData(@"\\?\C:\world\region", @"\\?\C:\world\region")]
    [InlineData(@"\\?\UNC\server\share\world", @"\\?\UNC\server\share\world")]
    [InlineData(@"\\.\NUL", @"\\.\NUL")]
    public void DevicePrefixesAreAddedToFullPaths(string given, string expected)
    {
        // 260文字を超えるパスをWindowsの関数へ渡せるように、前置きを付ける
        Assert.Equal(expected, RealPaths.AddDevicePrefix(given));
    }

    [Fact]
    public void RealPathsOfLongPathsAreResolved()
    {
        string deep = Path.Combine(workDirectory, new string('a', 100), new string('b', 100), new string('c', 100));
        Directory.CreateDirectory(deep);

        string? real = RealPaths.TryResolve(deep);

        Assert.NotNull(real);
        Assert.EndsWith(Path.Combine(new string('b', 100), new string('c', 100)), real, StringComparison.Ordinal);
    }

    // -- リンク ------------------------------------------------------------

    /// <summary>フォルダへのシンボリックリンクを作る
    /// 作れない環境ではfalse</summary>
    private static bool LinkDirectory(string path, string target)
    {
        try
        {
            Directory.CreateSymbolicLink(path, target);
            return true;
        }
        catch (Exception error) when (error is IOException || error is UnauthorizedAccessException)
        {
            return false;
        }
    }

    [Theory]
    [InlineData("region", "region")]
    [InlineData("parent", "parent/region")]
    public void BrokenLinksAboveTheFolderAreNotFiles(string link, string folderName)
    {
        // リンク先の無いリンクは、ファイルとは数えない
        if (!LinkDirectory(Path.Combine(workDirectory, link), Path.Combine(workDirectory, "missing")))
        {
            return;
        }

        using RegionFolder folder = RegionFolder.Open(Path.Combine(workDirectory, folderName), RegionFileMode.ReadWrite);
        Assert.False(folder.HasChunk(0, 0));
        Assert.Null(folder.ReadChunk(0, 0));
        Assert.False(folder.DeleteChunk(0, 0));
    }

    [Fact]
    public void LinksToFilesAboveTheFolderAreIoErrors()
    {
        File.WriteAllBytes(Path.Combine(workDirectory, "plain"), new byte[] { 1 });
        string link = Path.Combine(workDirectory, "link");

        try
        {
            File.CreateSymbolicLink(link, "plain");
        }
        catch (Exception error) when (error is IOException || error is UnauthorizedAccessException)
        {
            return;
        }

        AssertIo(() => RegionFolder.Open(Path.Combine(link, "region"), RegionFileMode.ReadWrite));
    }

    [Theory]
    [InlineData(false, true)]
    [InlineData(true, true)]
    [InlineData(false, false)]
    [InlineData(true, false)]
    public void LinksInTheMiddleOfALinkTargetAreFollowed(bool absolute, bool exists)
    {
        // Windowsは絶対パスのリンク先の".."を、リンクを作るときに文字列の上で縮める
        if (absolute && OperatingSystem.IsWindows())
        {
            return;
        }

        // region/r.0.0.mca -> ../links/hop/r.0.0.mca、hop -> ../x/y、x -> p/q
        // そこにある r.0.0.mca -> ../../real/r.0.0.mca は、p/real/r.0.0.mcaを指す
        // 文字列の上で".."を縮めると、real/r.0.0.mcaになる
        string region = Path.Combine(workDirectory, "region");
        string links = Path.Combine(workDirectory, "links");
        string hop = Path.Combine(workDirectory, "p", "q", "y");
        string real = Path.Combine(workDirectory, "p", "real");
        string decoy = Path.Combine(workDirectory, "real");

        // 本物と、取り違える先の両方を作っておく
        foreach (string directory in new[] { region, links, hop, real, decoy })
        {
            Directory.CreateDirectory(directory);
        }

        string expected = Path.Combine(real, "r.0.0.mca");

        // リンク先のファイルが既にある場合と、まだ無い場合を確かめる
        if (exists)
        {
            MakeRegion(real);
        }

        string last = Path.Combine("..", "..", "real", "r.0.0.mca");

        // 絶対パスのリンクの途中に".."がある場合も同じ
        if (absolute)
        {
            last = Path.Combine(workDirectory, "x", "y", last);
        }

        // リンクを作れない環境では確かめられない
        if (!LinkDirectory(Path.Combine(workDirectory, "x"), Path.Combine("p", "q"))
            || !LinkDirectory(Path.Combine(links, "hop"), Path.Combine("..", "x", "y")))
        {
            return;
        }

        File.CreateSymbolicLink(Path.Combine(hop, "r.0.0.mca"), last);
        File.CreateSymbolicLink(Path.Combine(region, "r.0.0.mca"), Path.Combine("..", "links", "hop", "r.0.0.mca"));

        using (RegionFile file = RegionFile.Open(Path.Combine(region, "r.0.0.mca"), RegionFileMode.ReadWrite))
        {
            file.WriteChunk(2, 0, SampleChunk(2, 0));
        }

        Assert.True(RegionFile.Open(expected).HasChunk(2, 0));
        Assert.Empty(Directory.GetFileSystemEntries(decoy));
        Assert.NotNull(new FileInfo(Path.Combine(hop, "r.0.0.mca")).LinkTarget);
        Assert.NotNull(new FileInfo(Path.Combine(region, "r.0.0.mca")).LinkTarget);
    }

    [Fact]
    public void TheFolderOfALinkIsFollowedThroughEveryLink()
    {
        // links/deep -> ../x/..、x -> p/q なので、links/deepはpを指す
        // p/r.0.0.mca -> real/r.0.0.mca は、p/real/r.0.0.mcaを指す
        // 文字列の上で"x/.."を縮めると、real/r.0.0.mcaになる
        string links = Path.Combine(workDirectory, "links");
        string parent = Path.Combine(workDirectory, "p");
        string real = Path.Combine(parent, "real");
        string decoy = Path.Combine(workDirectory, "real");

        // Windowsはリンク先の".."を文字列の上で縮めるので、この形のリンクは作れない
        if (OperatingSystem.IsWindows())
        {
            return;
        }

        // 本物と、取り違える先の両方を作っておく
        foreach (string directory in new[] { links, Path.Combine(parent, "q"), real, decoy })
        {
            Directory.CreateDirectory(directory);
        }

        Directory.CreateSymbolicLink(Path.Combine(workDirectory, "x"), Path.Combine("p", "q"));
        Directory.CreateSymbolicLink(Path.Combine(links, "deep"), Path.Combine("..", "x", ".."));
        File.CreateSymbolicLink(Path.Combine(parent, "r.0.0.mca"), Path.Combine("real", "r.0.0.mca"));

        using (RegionFile file = RegionFile.Open(Path.Combine(links, "deep", "r.0.0.mca"), RegionFileMode.ReadWrite))
        {
            file.WriteChunk(2, 0, SampleChunk(2, 0));
        }

        Assert.True(RegionFile.Open(Path.Combine(real, "r.0.0.mca")).HasChunk(2, 0));
        Assert.Empty(Directory.GetFileSystemEntries(decoy));
    }

    // -- 乱数で操作を選ぶテスト ---------------------------------------------

    /// <summary>5言語で同じ操作の列になる疑似乱数</summary>
    private sealed class SequenceRandom
    {
        private uint state;

        public SequenceRandom(uint seed)
        {
            state = seed;
        }

        public int Below(int bound)
        {
            state = (state * 1664525) + 1013904223;
            return (int)((state >> 8) % (uint)bound);
        }
    }

    /// <summary>内部と外部の境目の前後を含む大きさ</summary>
    private static readonly int[] Sizes =
    {
        1, 100, 4090, 4091, 4092, MaxInline - 1, MaxInline, MaxInline + 1, MaxInline + 2,
    };

    /// <summary>読める内容がモデルと一致するかを確かめる</summary>
    private static void CheckModel(RegionFile region, Dictionary<int, (byte Fill, int Size)> expected)
    {
        // 使う座標はすべて調べる
        for (int index = 0; index < 6; index++)
        {
            RawChunk? raw = region.ReadChunkRaw(index, 0);

            // モデルに無い座標が読めないことを確かめる
            if (!expected.TryGetValue(index, out (byte Fill, int Size) content))
            {
                Assert.Null(raw);
                continue;
            }

            Assert.NotNull(raw);
            Assert.True(raw.Data.AsSpan().SequenceEqual(Filled(content.Size, content.Fill)), "内容が一致しない");
            Assert.Equal(content.Size > MaxInline, raw.External);
        }
    }

    /// <summary>ディスク上のファイルが最後に書き出した状態と一致するかを確かめる</summary>
    private static void CheckFiles(string directory, Dictionary<int, (byte Fill, int Size)> saved)
    {
        List<string> names = new List<string> { "r.0.0.mca" };

        // 大きいチャンクだけが.mccを持つ
        foreach ((int index, (byte _, int size)) in saved)
        {
            // 内部に収まらないチャンクの分を足す
            if (size > MaxInline)
            {
                names.Add($"c.{index}.0.mcc");
            }
        }

        names.Sort(StringComparer.Ordinal);
        Assert.Equal(names, Names(directory));
        CheckModel(RegionFile.Open(Path.Combine(directory, "r.0.0.mca")), saved);
    }

    [Fact]
    public void RandomOperationsMatchAModel()
    {
        string path = Path.Combine(workDirectory, "r.0.0.mca");
        SequenceRandom random = new SequenceRandom(20261229);
        Dictionary<int, (byte Fill, int Size)> current = new Dictionary<int, (byte, int)>();
        Dictionary<int, (byte Fill, int Size)> saved = new Dictionary<int, (byte, int)>();

        RegionFile.Open(path, RegionFileMode.ReadWrite).Flush();
        RegionFile region = RegionFile.Open(path, RegionFileMode.ReadWrite);

        // 書き込み、削除、詰め直し、書き出し、開き直しを混ぜて繰り返す
        for (int step = 0; step < 120; step++)
        {
            int operation = random.Below(10);
            int index = random.Below(6);

            // 10通りのうち4つは書き込み、2つは削除にする
            if (operation < 4)
            {
                int size = Sizes[random.Below(Sizes.Length)];
                byte fill = (byte)(step % 251);
                region.WriteChunkRaw(index, 0, Raw(Filled(size, fill)));
                current[index] = (fill, size);
            }
            else if (operation < 6)
            {
                Assert.Equal(current.ContainsKey(index), region.DeleteChunk(index, 0));
                current.Remove(index);
            }
            else if (operation == 6)
            {
                region.Optimize();
            }
            else if (operation == 7)
            {
                region.Flush();
                saved = new Dictionary<int, (byte, int)>(current);
                CheckFiles(workDirectory, saved);
            }
            else if (operation == 8)
            {
                region.Close();
                saved = new Dictionary<int, (byte, int)>(current);
                CheckFiles(workDirectory, saved);
                region = RegionFile.Open(path, RegionFileMode.ReadWrite);
            }
            else
            {
                // 書き出さずに捨てると、最後に書き出した状態に戻る
                CheckFiles(workDirectory, saved);
                region = RegionFile.Open(path, RegionFileMode.ReadWrite);
                current = new Dictionary<int, (byte, int)>(saved);
            }

            CheckModel(region, current);
        }

        region.Close();
        CheckFiles(workDirectory, current);
    }

    /// <summary>
    /// 圧縮しても縮まないバイト列を作る
    /// サイズを狙いどおりに制御できるようにするため
    /// </summary>
    private static sbyte[] BuildIncompressibleBytes(int length)
    {
        sbyte[] result = new sbyte[length];
        uint state = 0x12345678;

        // 線形合同法で疑似乱数を作る
        // テストの再現性を保つため、固定の種を使う
        for (int index = 0; index < length; index++)
        {
            state = (state * 1664525) + 1013904223;
            result[index] = (sbyte)(state >> 24);
        }

        return result;
    }
}
