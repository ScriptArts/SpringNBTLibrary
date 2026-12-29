using System.Diagnostics;
using SpringNBTLibrary.Anvil;
using SpringNBTLibrary.Nbt;
using SpringNBTLibrary.World;

namespace SpringNBTLibrary.Tests;

/// <summary>
/// ワールドとチャンクの、データを失わないための振る舞い
/// 他言語版と同じ検証項目を持つ
/// </summary>
public class WorldBehaviorTests
{
    // ------------------------------------------------------------------
    // 組み立て
    // ------------------------------------------------------------------

    private static BlockState Block(string text) => BlockState.Parse(text);

    private static NbtList StringList(params string[] values)
    {
        NbtList result = new NbtList(TagType.String);

        // 渡された順に積む
        foreach (string value in values)
        {
            result.Add(new NbtString(value));
        }

        return result;
    }

    private static NbtCompound PositionEntry(string id, int x, int y, int z)
    {
        NbtCompound entry = new NbtCompound();
        entry.SetString("id", id);
        entry.SetInt("x", x);
        entry.SetInt("y", y);
        entry.SetInt("z", z);
        return entry;
    }

    private static NbtList CompoundList(params NbtCompound[] entries)
    {
        NbtList result = new NbtList(TagType.Compound);

        // 渡された順に積む
        foreach (NbtCompound entry in entries)
        {
            result.Add(entry);
        }

        return result;
    }

    /// <summary>Y=0のセクション1つを持つ26.3のチャンクを作る
    /// ブロックはすべて石、バイオームは平原</summary>
    private static NbtCompound ChunkNbt(int chunkX, int chunkZ, int dataVersion = 5023)
    {
        NbtCompound blockStates = new NbtCompound();
        blockStates.Set("palette", StringList("minecraft:stone"));
        NbtCompound biomes = new NbtCompound();
        biomes.Set("palette", StringList("minecraft:plains"));

        NbtCompound section = new NbtCompound();
        section.SetByte("Y", 0);
        section.Set("block_states", blockStates);
        section.Set("biomes", biomes);

        NbtCompound root = new NbtCompound();
        root.SetInt("DataVersion", dataVersion);
        root.SetInt("xPos", chunkX);
        root.SetInt("zPos", chunkZ);
        root.SetInt("yPos", 0);
        root.SetString("Status", "minecraft:full");
        root.Set("sections", CompoundList(section));
        return root;
    }

    private static void WriteLevel(string directory, int dataVersion = 5023, params (string Key, NbtTag Value)[] extra)
    {
        NbtCompound data = new NbtCompound();
        data.SetInt("DataVersion", dataVersion);

        // 追加の項目を足す
        foreach ((string key, NbtTag value) in extra)
        {
            data.Set(key, value);
        }

        NbtCompound root = new NbtCompound();
        root.Set("Data", data);
        System.IO.Directory.CreateDirectory(directory);
        NbtIo.WriteFile(Path.Combine(directory, "level.dat"), new NamedTag("", root));
    }

    private static string OverworldRegion(string directory) =>
        Path.Combine(directory, "dimensions", "minecraft", "overworld", "region");

    private static string RegionPath(string directory, int slotX, int slotZ) =>
        Path.Combine(OverworldRegion(directory), $"r.{slotX >> 5}.{slotZ >> 5}.mca");

    private static void WriteChunk(string directory, int slotX, int slotZ, NbtCompound nbt)
    {
        System.IO.Directory.CreateDirectory(OverworldRegion(directory));
        using RegionFile file = RegionFile.Open(RegionPath(directory, slotX, slotZ), RegionFileMode.ReadWrite);
        file.WriteChunk(slotX, slotZ, nbt);
    }

    private static NbtCompound ReadSlot(string directory, int slotX, int slotZ)
    {
        using RegionFile file = RegionFile.Open(RegionPath(directory, slotX, slotZ), RegionFileMode.ReadOnly);
        return file.ReadChunk(slotX, slotZ)!;
    }

    private static void MakeWorld(string directory, params (int X, int Z)[] chunks)
    {
        WriteLevel(directory);

        // 指定の位置にチャンクを置く
        foreach ((int x, int z) in chunks)
        {
            WriteChunk(directory, x, z, ChunkNbt(x, z));
        }
    }

    private static MinecraftWorld OpenWritable(string directory)
    {
        WorldOpenOptions options = new WorldOpenOptions
        {
            Writable = true,
            ChunkRead = new ChunkReadOptions { OnVersionMismatch = VersionMismatchAction.Ignore },
        };
        return MinecraftWorld.Open(directory, options);
    }

    private static string NetherRegion(string directory) =>
        Path.Combine(directory, "dimensions", "minecraft", "the_nether", "region");

    /// <summary>overworldとthe_netherに、石だけのチャンクを1つずつ置く</summary>
    private static void MakeOverworldAndNether(string directory)
    {
        MakeWorld(directory, (0, 0));
        System.IO.Directory.CreateDirectory(NetherRegion(directory));
        using RegionFile file = RegionFile.Open(Path.Combine(NetherRegion(directory), "r.0.0.mca"), RegionFileMode.ReadWrite);
        file.WriteChunk(0, 0, ChunkNbt(0, 0));
    }

    /// <summary>指定した順に次元を取り出す
    /// ワールドのCloseは取り出した順に次元を閉じる</summary>
    private static (Dimension Overworld, Dimension Nether) OpenBoth(MinecraftWorld world, bool netherFirst)
    {
        // netherを先に閉じる場合は、先に取り出しておく
        if (netherFirst)
        {
            world.Dimension("the_nether");
        }

        return (world.Dimension("overworld")!, world.Dimension("the_nether")!);
    }

    /// <summary>ディスクに書かれたチャンクの、セクション内の位置のブロックを読む</summary>
    private static BlockState SavedBlock(string regionDirectory, int slotX, int slotZ, int x, int y, int z)
    {
        string path = Path.Combine(regionDirectory, $"r.{slotX >> 5}.{slotZ >> 5}.mca");
        using RegionFile file = RegionFile.Open(path, RegionFileMode.ReadOnly);
        return Chunk.FromNbt(file.ReadChunk(slotX, slotZ)!).GetBlock(x, y, z)!;
    }

    /// <summary>読み込み済みのリージョンファイルをディレクトリに置き換えて、書き出せなくする</summary>
    private static void BlockRegionFile(string path)
    {
        File.Delete(path);
        System.IO.Directory.CreateDirectory(path);
    }

    private static void WithTempWorld(Action<string> body)
    {
        string root = Path.Combine(Path.GetTempPath(), "springnbt-behavior-" + Guid.NewGuid().ToString("N"));
        System.IO.Directory.CreateDirectory(root);

        try
        {
            body(root);
        }
        finally
        {
            System.IO.Directory.Delete(root, recursive: true);
        }
    }

    private static ErrorCode CodeOf(Action action) => Assert.Throws<SpringNbtException>(action).Code;

    // ------------------------------------------------------------------
    // ブロックを置き換えたときの付随データ
    // ------------------------------------------------------------------

    [Fact]
    public void 同じ種類のブロックの状態を変えても付随データは残る()
    {
        Chunk chunk = Chunk.FromNbt(ChunkNbt(0, 0));
        chunk.SetBlock(1, 2, 3, "minecraft:chest[facing=north]");
        chunk.Raw.Set("block_entities", CompoundList(PositionEntry("minecraft:chest", 1, 2, 3)));
        chunk.Raw.Set("block_ticks", CompoundList(PositionEntry("minecraft:chest", 1, 2, 3)));
        chunk.Raw.Set("fluid_ticks", CompoundList(PositionEntry("minecraft:water", 1, 2, 3)));
        chunk.IsModified = false;

        chunk.SetBlock(1, 2, 3, "minecraft:chest[facing=east]");

        Assert.True(chunk.IsModified);
        Assert.Equal(Block("minecraft:chest[facing=east]"), chunk.GetBlock(1, 2, 3));
        Assert.Single(chunk.Raw.GetList("block_entities"));
        Assert.Single(chunk.Raw.GetList("block_ticks"));
        Assert.Single(chunk.Raw.GetList("fluid_ticks"));

        // 別の種類へ置き換えれば取り除く
        chunk.SetBlock(1, 2, 3, "minecraft:dirt");
        Assert.Empty(chunk.Raw.GetList("block_entities"));
        Assert.Empty(chunk.Raw.GetList("block_ticks"));
        Assert.Empty(chunk.Raw.GetList("fluid_ticks"));
    }

    [Fact]
    public void 座標がIntでない付随データは触らずに残す()
    {
        NbtCompound nbt = ChunkNbt(0, 0);
        NbtCompound shortY = PositionEntry("minecraft:sign", 1, 2, 3);
        shortY.SetShort("y", 2);
        NbtCompound noZ = new NbtCompound();
        noZ.SetString("id", "minecraft:barrel");
        noZ.SetInt("x", 1);
        noZ.SetInt("y", 2);
        nbt.Set("block_entities", CompoundList(shortY, PositionEntry("minecraft:chest", 1, 2, 3), noZ));
        Chunk chunk = Chunk.FromNbt(nbt);

        chunk.SetBlock(1, 2, 3, "minecraft:dirt");

        Assert.True(chunk.IsModified);
        Assert.Equal(
            new[] { "minecraft:sign", "minecraft:barrel" },
            chunk.Raw.GetList("block_entities").Select(entry => ((NbtCompound)entry).GetString("id")).ToArray());
    }

    [Fact]
    public void 付随データがリストでなければチャンクを変えない()
    {
        NbtCompound nbt = ChunkNbt(0, 0);
        nbt.SetInt("block_entities", 1);
        Chunk chunk = Chunk.FromNbt(nbt);

        ErrorCode code = CodeOf(() => chunk.SetBlock(1, 2, 3, "minecraft:dirt"));

        Assert.Equal(ErrorCode.UnexpectedTagType, code);
        Assert.Equal(Block("minecraft:stone"), chunk.GetBlock(1, 2, 3));
        Assert.False(chunk.IsModified);
    }

    // ------------------------------------------------------------------
    // 変更の検出
    // ------------------------------------------------------------------

    [Fact]
    public void コンテナを直接書き換えると変更とみなす()
    {
        Chunk chunk = Chunk.FromNbt(ChunkNbt(0, 0));
        PalettedContainer blocks = chunk.Section(0)!.BlockStates!;
        Assert.False(chunk.IsModified);

        // 同じ値を書くだけなら中身は変わらない
        blocks.Fill(new NbtString("minecraft:stone"));
        blocks.Set(5, new NbtString("minecraft:stone"));
        Assert.False(chunk.IsModified);

        blocks.Set(5, new NbtString("minecraft:dirt"));
        Assert.True(chunk.IsModified);

        chunk.IsModified = false;
        Assert.False(chunk.IsModified);

        blocks.Set(5, new NbtString("minecraft:dirt"));
        Assert.False(chunk.IsModified);

        blocks.Fill(new NbtString("minecraft:glass"));
        Assert.True(chunk.IsModified);

        chunk.IsModified = false;
        chunk.Section(0)!.Biomes!.Fill(new NbtString("minecraft:desert"));
        Assert.True(chunk.IsModified);
    }

    [Fact]
    public void compactで要素が減ると変更とみなす()
    {
        Chunk chunk = Chunk.FromNbt(ChunkNbt(0, 0));
        PalettedContainer blocks = chunk.Section(0)!.BlockStates!;
        blocks.Set(0, new NbtString("minecraft:dirt"));
        blocks.Set(0, new NbtString("minecraft:stone"));
        chunk.IsModified = false;

        chunk.Compact();
        Assert.True(chunk.IsModified);
        Assert.Single(blocks.Palette);

        // 捨てる要素が無ければ変わらない
        chunk.IsModified = false;
        chunk.Compact();
        Assert.False(chunk.IsModified);
    }

    [Fact]
    public void コンテナを直接書き換えた内容はflushで保存される()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));

            using (MinecraftWorld world = OpenWritable(root))
            {
                Chunk chunk = world.Dimension("overworld")!.Chunk(0, 0)!;
                chunk.Section(0)!.BlockStates!.Fill(new NbtString("minecraft:glass"));
            }

            using MinecraftWorld reopened = MinecraftWorld.Open(root);
            Assert.Equal(Block("minecraft:glass"), reopened.Dimension("overworld")!.GetBlock(0, 0, 0));
        });
    }

    // ------------------------------------------------------------------
    // 書き戻しとチャンクのキャッシュ
    // ------------------------------------------------------------------

    [Fact]
    public void chunkが返していないチャンクをsave_chunkすると次のchunkは読み直す()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));

            using (MinecraftWorld world = OpenWritable(root))
            {
                Dimension dimension = world.Dimension("overworld")!;
                Chunk before = dimension.Chunk(0, 0)!;
                Chunk other = Chunk.FromNbt(ChunkNbt(0, 0));
                other.SetBlock(1, 0, 1, "minecraft:dirt");

                dimension.SaveChunk(other);

                Assert.False(other.IsModified);
                Chunk after = dimension.Chunk(0, 0)!;
                Assert.NotSame(other, after);
                Assert.NotSame(before, after);
                Assert.Equal(Block("minecraft:dirt"), after.GetBlock(1, 0, 1));

                // 渡したインスタンスをあとから書き換えても、flushでは書かれない
                other.SetBlock(2, 0, 2, "minecraft:glass");
                dimension.Flush();
            }

            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 0, 0, 1, 0, 1));
            Assert.Equal(Block("minecraft:stone"), SavedBlock(OverworldRegion(root), 0, 0, 2, 0, 2));
        });
    }

    [Fact]
    public void chunkが返したチャンクをsave_chunkすると同じインスタンスが残る()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));

            using (MinecraftWorld world = OpenWritable(root))
            {
                Dimension dimension = world.Dimension("overworld")!;
                Chunk chunk = dimension.Chunk(0, 0)!;
                chunk.SetBlock(1, 0, 1, "minecraft:dirt");

                dimension.SaveChunk(chunk);

                Assert.False(chunk.IsModified);
                Assert.Same(chunk, dimension.Chunk(0, 0));
                chunk.SetBlock(2, 0, 2, "minecraft:glass");
            }

            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 0, 0, 1, 0, 1));
            Assert.Equal(Block("minecraft:glass"), SavedBlock(OverworldRegion(root), 0, 0, 2, 0, 2));
        });
    }

    [Fact]
    public void キャッシュから外れたチャンクのsave_chunkは変更の印を残す()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));
            using MinecraftWorld world = OpenWritable(root);
            Dimension dimension = world.Dimension("overworld")!;
            Chunk old = dimension.Chunk(0, 0)!;
            // 同じ位置へ別のチャンクを書くと、読んだチャンクはキャッシュから外れる
            dimension.SaveChunk(Chunk.FromNbt(ChunkNbt(0, 0)));
            old.SetBlock(1, 0, 1, "minecraft:dirt");

            dimension.SaveChunk(old);

            Assert.True(old.IsModified);
            Assert.NotSame(old, dimension.Chunk(0, 0));
            Assert.Equal(Block("minecraft:dirt"), dimension.GetBlock(1, 0, 1));
        });
    }

    // ------------------------------------------------------------------
    // 次元やワールドをまたぐsave_chunk
    // ------------------------------------------------------------------

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void 別の次元へ写したあと写し先を編集しても写し元は変わらない(bool netherFirst)
    {
        WithTempWorld(root =>
        {
            MakeOverworldAndNether(root);

            using (MinecraftWorld world = OpenWritable(root))
            {
                (Dimension overworld, Dimension nether) = OpenBoth(world, netherFirst);
                nether.SaveChunk(overworld.Chunk(0, 0)!);
                nether.SetBlock(1, 0, 1, "minecraft:dirt");
            }

            Assert.Equal(Block("minecraft:stone"), SavedBlock(OverworldRegion(root), 0, 0, 1, 0, 1));
            Assert.Equal(Block("minecraft:dirt"), SavedBlock(NetherRegion(root), 0, 0, 1, 0, 1));
        });
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void 別の次元へ写したあと写し元を編集しても写し先は写した時点のまま(bool netherFirst)
    {
        WithTempWorld(root =>
        {
            MakeOverworldAndNether(root);

            using (MinecraftWorld world = OpenWritable(root))
            {
                (Dimension overworld, Dimension nether) = OpenBoth(world, netherFirst);
                nether.SaveChunk(overworld.Chunk(0, 0)!);
                overworld.SetBlock(1, 0, 1, "minecraft:dirt");
            }

            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 0, 0, 1, 0, 1));
            Assert.Equal(Block("minecraft:stone"), SavedBlock(NetherRegion(root), 0, 0, 1, 0, 1));
        });
    }

    [Theory]
    [InlineData(false, false)]
    [InlineData(false, true)]
    [InlineData(true, false)]
    [InlineData(true, true)]
    public void 別のワールドへ写したあとの編集は編集した側だけに書かれる(bool editTarget, bool targetFirst)
    {
        WithTempWorld(root =>
        {
            string sourceRoot = Path.Combine(root, "source");
            string targetRoot = Path.Combine(root, "target");
            MakeWorld(sourceRoot, (0, 0));
            MakeWorld(targetRoot, (0, 0));
            MinecraftWorld sourceWorld = OpenWritable(sourceRoot);
            MinecraftWorld targetWorld = OpenWritable(targetRoot);
            Dimension source = sourceWorld.Dimension("overworld")!;
            Dimension target = targetWorld.Dimension("overworld")!;
            target.SaveChunk(source.Chunk(0, 0)!);

            Dimension edited = source;
            string editedRoot = sourceRoot;
            string keptRoot = targetRoot;
            // 写し先を編集する場合は、調べる側も入れ替える
            if (editTarget)
            {
                edited = target;
                editedRoot = targetRoot;
                keptRoot = sourceRoot;
            }

            edited.SetBlock(1, 0, 1, "minecraft:dirt");
            MinecraftWorld[] order = { sourceWorld, targetWorld };
            // 写し先を先に閉じる場合は、並びを逆にする
            if (targetFirst)
            {
                Array.Reverse(order);
            }

            // 指定の順にワールドを閉じる
            foreach (MinecraftWorld world in order)
            {
                world.Close();
            }

            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(editedRoot), 0, 0, 1, 0, 1));
            Assert.Equal(Block("minecraft:stone"), SavedBlock(OverworldRegion(keptRoot), 0, 0, 1, 0, 1));
        });
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void 未保存の変更があるまま写すと写し元と写し先の両方に書かれる(bool netherFirst)
    {
        WithTempWorld(root =>
        {
            MakeOverworldAndNether(root);

            using (MinecraftWorld world = OpenWritable(root))
            {
                (Dimension overworld, Dimension nether) = OpenBoth(world, netherFirst);
                overworld.SetBlock(1, 0, 1, "minecraft:dirt");
                Chunk source = overworld.Chunk(0, 0)!;

                nether.SaveChunk(source);

                Assert.True(source.IsModified);
                Assert.Same(source, overworld.Chunk(0, 0));
                Assert.NotSame(source, nether.Chunk(0, 0));
            }

            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 0, 0, 1, 0, 1));
            Assert.Equal(Block("minecraft:dirt"), SavedBlock(NetherRegion(root), 0, 0, 1, 0, 1));
        });
    }

    // ------------------------------------------------------------------
    // 書き戻しに失敗したとき
    // ------------------------------------------------------------------

    [Fact]
    public void flushはリージョン順に書き戻し失敗しても残りをすべて試す()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root);
            // 1.13より前のチャンクは、書き戻そうとすると必ず失敗する
            WriteChunk(root, 33, 0, ChunkNbt(33, 0, 1001));
            WriteChunk(root, 0, 32, ChunkNbt(0, 32, 1002));
            WriteChunk(root, 0, 1, ChunkNbt(0, 1, 1003));
            WriteChunk(root, 40, 40, ChunkNbt(40, 40));

            using (MinecraftWorld world = OpenWritable(root))
            {
                Dimension dimension = world.Dimension("overworld")!;
                Chunk eastRegion = dimension.Chunk(33, 0)!;
                Chunk southRegion = dimension.Chunk(0, 32)!;
                Chunk firstRegion = dimension.Chunk(0, 1)!;
                Chunk[] broken = { eastRegion, southRegion, firstRegion };

                // 必ず失敗する3つに、変更の印を立てる
                foreach (Chunk chunk in broken)
                {
                    chunk.IsModified = true;
                }

                dimension.SetBlock((40 * 16) + 1, 0, (40 * 16) + 1, "minecraft:dirt");

                // 最初のエラーは、リージョンのz、x、チャンクのz、xの順でいちばん前のチャンクのもの
                SpringNbtException error = Assert.Throws<SpringNbtException>(dimension.Flush);
                Assert.Contains("DataVersion 1003", error.Message);
                Assert.All(broken, chunk => Assert.True(chunk.IsModified));
                Assert.False(dimension.Chunk(40, 40)!.IsModified);
                Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 40, 40, 1, 0, 1));

                // リージョンのzが小さいほうが先になる
                firstRegion.IsModified = false;
                error = Assert.Throws<SpringNbtException>(dimension.Flush);
                Assert.Contains("DataVersion 1001", error.Message);
                eastRegion.IsModified = false;
                southRegion.IsModified = false;
            }
        });
    }

    /// <summary>チャンクのNBTの、最初のセクションのブロックパレットの要素数</summary>
    private static int PaletteCount(Chunk chunk)
    {
        NbtCompound section = (NbtCompound)chunk.Raw.GetList("sections")[0];
        return section.GetCompound("block_states").GetList("palette").Count;
    }

    [Fact]
    public void flushは書けないリージョンの残りのチャンクを飛ばす()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0), (1, 0), (32, 0));
            // 途中で失敗したときにCloseの例外で隠れないよう、usingにしない
            MinecraftWorld world = OpenWritable(root);
            Dimension dimension = world.Dimension("overworld")!;
            dimension.SetBlock(1, 0, 1, "minecraft:dirt");
            dimension.SetBlock(17, 0, 1, "minecraft:dirt");
            dimension.SetBlock((32 * 16) + 1, 0, 1, "minecraft:dirt");
            BlockRegionFile(RegionPath(root, 0, 0));

            Assert.Equal(ErrorCode.Io, CodeOf(dimension.Flush));

            // 2つ目のチャンクは書き戻しを試さないので、NBTを作り直さず、変更の印も残る
            Chunk skipped = dimension.Chunk(1, 0)!;
            Assert.Equal(1, PaletteCount(skipped));
            Assert.True(skipped.IsModified);
            Assert.True(dimension.Chunk(0, 0)!.IsModified);
            // ほかのリージョンは書かれる
            Assert.False(dimension.Chunk(32, 0)!.IsModified);
            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 32, 0, 1, 0, 1));

            // 書けるようにすれば、飛ばしたチャンクも書かれる
            System.IO.Directory.Delete(RegionPath(root, 0, 0));
            world.Close();
            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 1, 0, 1, 0, 1));
        });
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void flushは1つのチャンクの失敗では同じリージョンの残りを書く(bool failsInWriting)
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (1, 0));
            int dataVersion = 5023;

            // 1.13より前のチャンクは、NBTにする段階で失敗する
            if (!failsInWriting)
            {
                dataVersion = 1001;
            }

            WriteChunk(root, 0, 0, ChunkNbt(0, 0, dataVersion));
            using MinecraftWorld world = OpenWritable(root);
            Dimension dimension = world.Dimension("overworld")!;
            Chunk broken = dimension.Chunk(0, 0)!;
            broken.IsModified = true;

            // 長すぎるキーは、書き出す段階で失敗する
            if (failsInWriting)
            {
                broken.Raw.SetInt(new string('a', 70000), 1);
            }

            dimension.SetBlock(17, 0, 1, "minecraft:dirt");

            Assert.Throws<SpringNbtException>(dimension.Flush);

            Assert.True(broken.IsModified);
            Assert.False(dimension.Chunk(1, 0)!.IsModified);
            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 1, 0, 1, 0, 1));
            broken.IsModified = false;
        });
    }

    [Fact]
    public void flushとcloseは1つのフォルダで失敗しても残りを試しやり直せる()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));
            string blocked = RegionPath(root, 0, 0);
            string overworld = Path.GetDirectoryName(OverworldRegion(root))!;
            MinecraftWorld world = OpenWritable(root);
            Dimension dimension = world.Dimension("overworld")!;
            dimension.SetBlock(1, 0, 1, "minecraft:dirt");
            dimension.EntityFolder!.WriteChunk(0, 0, ChunkNbt(0, 0));
            dimension.PoiFolder!.WriteChunk(0, 0, ChunkNbt(0, 0));
            BlockRegionFile(blocked);

            Assert.Equal(ErrorCode.Io, CodeOf(dimension.Flush));
            Assert.True(File.Exists(Path.Combine(overworld, "entities", "r.0.0.mca")));
            Assert.True(File.Exists(Path.Combine(overworld, "poi", "r.0.0.mca")));

            Assert.Equal(ErrorCode.Io, CodeOf(dimension.Close));

            // 閉じた扱いにならないので、続けて使える
            Assert.Equal(Block("minecraft:dirt"), dimension.GetBlock(1, 0, 1));
            dimension.EntityFolder!.WriteChunk(1, 0, ChunkNbt(1, 0));

            System.IO.Directory.Delete(blocked);
            dimension.Close();
            world.Close();

            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 0, 0, 1, 0, 1));
            using RegionFile entities = RegionFile.Open(Path.Combine(overworld, "entities", "r.0.0.mca"));
            Assert.True(entities.HasChunk(1, 0));
        });
    }

    [Fact]
    public void closeに失敗しても書けるフォルダは閉じてやり直せる()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));
            string blocked = RegionPath(root, 0, 0);
            using MinecraftWorld world = OpenWritable(root);
            Dimension dimension = world.Dimension("overworld")!;
            dimension.SetBlock(1, 0, 1, "minecraft:dirt");
            RegionFolder entities = dimension.EntityFolder!;
            RegionFolder poi = dimension.PoiFolder!;
            entities.WriteChunk(0, 0, ChunkNbt(0, 0));
            poi.WriteChunk(0, 0, ChunkNbt(0, 0));
            BlockRegionFile(blocked);

            Assert.Equal(ErrorCode.Io, CodeOf(dimension.Close));

            // region/以外のフォルダは閉じていて、閉じたフォルダの参照は手放している
            Assert.Equal(0, entities.CachedRegionCount);
            Assert.Equal(0, poi.CachedRegionCount);
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(entities.Flush));
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(poi.Flush));
            Assert.NotSame(entities, dimension.EntityFolder);
            Assert.NotSame(poi, dimension.PoiFolder);

            System.IO.Directory.Delete(blocked);
            dimension.Close();

            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 0, 0, 1, 0, 1));
        });
    }

    [Fact]
    public void いちばん古いリージョンが書けなくてもほかのリージョンはflushで書かれる()
    {
        WithTempWorld(root =>
        {
            // 開いておける上限の8件を超える数のリージョンに、チャンクを1つずつ置く
            const int Regions = 12;
            MakeWorld(root, Enumerable.Range(0, Regions).Select(region => (region * 32, 0)).ToArray());
            string blocked = RegionPath(root, 0, 0);
            using MinecraftWorld world = OpenWritable(root);
            Dimension dimension = world.Dimension("overworld")!;

            // 後ろのリージョンから読み、書き戻しの順で最初のリージョンがいちばん古くなるようにする
            for (int region = Regions - 1; region >= 0; region--)
            {
                dimension.SetBlock((region * 32 * 16) + 1, 0, 1, "minecraft:dirt");
            }

            BlockRegionFile(blocked);

            Assert.Equal(ErrorCode.Io, CodeOf(dimension.Flush));

            // 書けないリージョンのほかは、すべて書かれている
            for (int region = 1; region < Regions; region++)
            {
                Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), region * 32, 0, 1, 0, 1));
            }

            System.IO.Directory.Delete(blocked);
            dimension.Flush();

            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 0, 0, 1, 0, 1));
        });
    }

    [Fact]
    public void closeでチャンクの書き戻しに失敗しても次元は使える()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));
            WriteChunk(root, 1, 0, ChunkNbt(1, 0, 1400));
            using MinecraftWorld world = OpenWritable(root);
            Dimension dimension = world.Dimension("overworld")!;
            Chunk old = dimension.Chunk(1, 0)!;
            old.IsModified = true;

            Assert.Equal(ErrorCode.UnsupportedDataVersion, CodeOf(dimension.Close));

            Assert.Equal(Block("minecraft:stone"), dimension.GetBlock(0, 0, 0));
            Assert.Same(old, dimension.Chunk(1, 0));
            old.IsModified = false;
            dimension.Close();
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => dimension.Chunk(0, 0)));
        });
    }

    [Fact]
    public void ワールドのcloseは1つの次元で失敗しても残りを書きやり直せる()
    {
        WithTempWorld(root =>
        {
            MakeOverworldAndNether(root);
            string blocked = RegionPath(root, 0, 0);
            MinecraftWorld world = OpenWritable(root);
            // 失敗する次元を先に閉じさせる
            (Dimension overworld, Dimension nether) = OpenBoth(world, netherFirst: false);
            overworld.SetBlock(1, 0, 1, "minecraft:dirt");
            nether.SetBlock(1, 0, 1, "minecraft:dirt");
            BlockRegionFile(blocked);

            Assert.Equal(ErrorCode.Io, CodeOf(world.Dispose));

            Assert.Equal(Block("minecraft:dirt"), SavedBlock(NetherRegion(root), 0, 0, 1, 0, 1));
            // ワールドは閉じた扱いにならず、書けなかった次元はそのまま使える
            Assert.Same(overworld, world.Dimension("overworld"));

            System.IO.Directory.Delete(blocked);
            world.Close();

            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 0, 0, 1, 0, 1));
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => world.Dimension("overworld")));
        });
    }

    [Fact]
    public void save_levelは権限の無いフォルダでIOになる()
    {
        WithTempWorld(root =>
        {
            // 権限による制限が効かない環境では確かめられない
            if (OperatingSystem.IsWindows() || Environment.IsPrivilegedProcess)
            {
                return;
            }

            WriteLevel(root);
            using MinecraftWorld world = OpenWritable(root);
            UnixFileMode original = File.GetUnixFileMode(root);
            File.SetUnixFileMode(root, UnixFileMode.UserRead | UnixFileMode.UserExecute);

            try
            {
                Assert.Equal(ErrorCode.Io, CodeOf(world.SaveLevel));
            }
            finally
            {
                File.SetUnixFileMode(root, original);
            }
        });
    }

    [Fact]
    public void save_levelに失敗すると一時ファイルを残さない()
    {
        WithTempWorld(root =>
        {
            WriteLevel(root);
            string level = Path.Combine(root, "level.dat");
            byte[] original = File.ReadAllBytes(level);
            using MinecraftWorld world = OpenWritable(root);
            // 空でないフォルダがあると、level.datを退避できない
            System.IO.Directory.CreateDirectory(Path.Combine(root, "level.dat_old", "child"));

            Assert.Equal(ErrorCode.Io, CodeOf(world.SaveLevel));

            Assert.Empty(TemporaryFiles(root));
            Assert.Equal(original, File.ReadAllBytes(level));
        });
    }

    [Fact]
    public void 未保存の変更がある位置へ別のチャンクをsave_chunkするとINVALID_ARGUMENT()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));

            using (MinecraftWorld world = OpenWritable(root))
            {
                Dimension dimension = world.Dimension("overworld")!;
                dimension.SetBlock(1, 0, 1, "minecraft:dirt");
                Chunk other = Chunk.FromNbt(dimension.RegionFolder!.ReadChunk(0, 0)!);
                other.SetBlock(2, 0, 2, "minecraft:glass");

                Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => dimension.SaveChunk(other)));
                Assert.Equal(Block("minecraft:stone"), dimension.GetBlock(2, 0, 2));

                // キャッシュにあるチャンク自身は書ける
                dimension.SaveChunk(dimension.Chunk(0, 0)!);
                dimension.SaveChunk(other);
            }

            using MinecraftWorld reopened = MinecraftWorld.Open(root);
            Assert.Equal(Block("minecraft:glass"), reopened.Dimension("overworld")!.GetBlock(2, 0, 2));
        });
    }

    [Fact]
    public void save_chunkの書き込みに失敗するとキャッシュと変更の印は変わらない()
    {
        WithTempWorld(root =>
        {
            MakeOverworldAndNether(root);
            // 途中で失敗したときにCloseの例外で隠れないよう、usingにしない
            MinecraftWorld world = OpenWritable(root);
            (Dimension overworld, Dimension nether) = OpenBoth(world, netherFirst: false);
            Chunk own = overworld.Chunk(0, 0)!;
            Chunk other = nether.Chunk(0, 0)!;
            nether.SetBlock(1, 0, 1, "minecraft:dirt");
            Chunk detached = Chunk.FromNbt(ChunkNbt(0, 0));
            detached.IsModified = true;
            BlockRegionFile(RegionPath(root, 0, 0));

            // 別の次元のチャンクと次元を通していないチャンクの書き込みに失敗する
            Assert.Equal(ErrorCode.Io, CodeOf(() => overworld.SaveChunk(other)));
            Assert.Equal(ErrorCode.Io, CodeOf(() => overworld.SaveChunk(detached)));
            Assert.True(other.IsModified);
            Assert.True(detached.IsModified);
            Assert.Same(own, overworld.Chunk(0, 0));
            Assert.False(own.IsModified);
            Assert.Same(other, nether.Chunk(0, 0));

            // その次元が返したチャンクの書き込みに失敗する
            own.SetBlock(1, 0, 1, "minecraft:glass");
            Assert.Equal(ErrorCode.Io, CodeOf(() => overworld.SaveChunk(own)));
            Assert.True(own.IsModified);
            Assert.Same(own, overworld.Chunk(0, 0));

            System.IO.Directory.Delete(RegionPath(root, 0, 0));
            world.Close();
            Assert.Equal(Block("minecraft:glass"), SavedBlock(OverworldRegion(root), 0, 0, 1, 0, 1));
            Assert.Equal(Block("minecraft:dirt"), SavedBlock(NetherRegion(root), 0, 0, 1, 0, 1));
        });
    }

    [Fact]
    public void flushはxPosとzPosでなく読んだ位置へ書き戻す()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (1, 0));
            WriteChunk(root, 0, 0, ChunkNbt(1, 0));
            NbtCompound untouched = ReadSlot(root, 1, 0);

            using (MinecraftWorld world = OpenWritable(root))
            {
                world.Dimension("overworld")!.SetBlock(1, 0, 1, "minecraft:dirt");
            }

            Assert.Equal(untouched, ReadSlot(root, 1, 0));
            Assert.Equal(Block("minecraft:dirt"), Chunk.FromNbt(ReadSlot(root, 0, 0)).GetBlock(1, 0, 1));
        });
    }

    [Fact]
    public void 読んだチャンクのsave_chunkも読んだ位置へ書く()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (1, 0));
            WriteChunk(root, 0, 0, ChunkNbt(1, 0));
            NbtCompound untouched = ReadSlot(root, 1, 0);

            using (MinecraftWorld world = OpenWritable(root))
            {
                Dimension dimension = world.Dimension("overworld")!;
                Chunk chunk = dimension.Chunk(0, 0)!;
                chunk.SetBlock(1, 0, 1, "minecraft:dirt");
                dimension.SaveChunk(chunk);
            }

            Assert.Equal(untouched, ReadSlot(root, 1, 0));
            Assert.Equal(Block("minecraft:dirt"), Chunk.FromNbt(ReadSlot(root, 0, 0)).GetBlock(1, 0, 1));
        });
    }

    [Fact]
    public void 読んだあとにxPosを書き換えたチャンクのsave_chunkは書き換えた位置へ書く()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));
            NbtCompound untouched = ReadSlot(root, 0, 0);

            using (MinecraftWorld world = OpenWritable(root))
            {
                Dimension dimension = world.Dimension("overworld")!;
                Chunk chunk = dimension.Chunk(0, 0)!;
                chunk.Raw.SetInt("xPos", 5);
                chunk.IsModified = true;
                dimension.SaveChunk(chunk);

                Assert.False(chunk.IsModified);
                // 書いた位置も元の位置もディスクから読み直す
                Chunk moved = dimension.Chunk(5, 0)!;
                Assert.NotSame(chunk, moved);
                Assert.NotSame(chunk, dimension.Chunk(0, 0));
                moved.SetBlock(1, 0, 1, "minecraft:dirt");
            }

            Assert.Equal(untouched, ReadSlot(root, 0, 0));
            Chunk saved = Chunk.FromNbt(ReadSlot(root, 5, 0));
            Assert.Equal(5, saved.X);
            Assert.Equal(Block("minecraft:dirt"), saved.GetBlock(1, 0, 1));
        });
    }

    [Theory]
    [InlineData(0)]
    [InlineData(1)]
    public void save_chunkのあとは書いた位置と今のxPosを読んだ位置にする(int firstX)
    {
        WithTempWorld(root =>
        {
            MakeWorld(root);
            // 位置(0,0)に、xPosが食い違うチャンクを置く
            WriteChunk(root, 0, 0, ChunkNbt(7, 0));

            using (MinecraftWorld world = OpenWritable(root))
            {
                Dimension dimension = world.Dimension("overworld")!;
                Chunk chunk = dimension.Chunk(0, 0)!;
                // 0はキャッシュに残る場合、1は別の位置へ移す場合
                chunk.Raw.SetInt("xPos", firstX);
                dimension.SaveChunk(chunk);
                chunk.Raw.SetInt("xPos", 7);
                chunk.SetBlock(1, 0, 1, "minecraft:dirt");

                dimension.SaveChunk(chunk);

                Assert.True(dimension.RegionFolder!.HasChunk(7, 0));
            }

            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 7, 0, 1, 0, 1));
            Assert.Equal(Block("minecraft:stone"), SavedBlock(OverworldRegion(root), firstX, 0, 1, 0, 1));
        });
    }

    [Fact]
    public void flushに失敗しても変更は残りやり直せば書ける()
    {
        WithTempWorld(root =>
        {
            (int X, int Z)[] slots = Enumerable.Range(0, 32).Select(x => (x, 0)).ToArray();
            MakeWorld(root, slots);
            // 1.13より前のチャンクは、書き戻そうとすると必ず失敗する
            WriteChunk(root, 40, 0, ChunkNbt(40, 0, 1400));

            using (MinecraftWorld world = OpenWritable(root))
            {
                Dimension dimension = world.Dimension("overworld")!;

                foreach ((int x, _) in slots)
                {
                    dimension.SetBlock(x * 16, 0, 0, "minecraft:dirt");
                }

                Chunk old = dimension.Chunk(40, 0)!;
                old.IsModified = true;
                Assert.Equal(ErrorCode.UnsupportedDataVersion, CodeOf(() => dimension.Flush()));

                old.IsModified = false;
                dimension.Flush();
            }

            using MinecraftWorld reopened = MinecraftWorld.Open(root);
            Dimension after = reopened.Dimension("overworld")!;

            foreach ((int x, _) in slots)
            {
                Assert.Equal(Block("minecraft:dirt"), after.GetBlock(x * 16, 0, 0));
            }
        });
    }

    [Fact]
    public void 閉じた次元は取り直すと使える()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));
            using MinecraftWorld world = MinecraftWorld.Open(root);
            Dimension first;

            using (first = world.Dimension("overworld")!)
            {
                Assert.Equal(Block("minecraft:stone"), first.GetBlock(0, 0, 0));
            }

            Dimension again = world.Dimension("overworld")!;
            Assert.NotSame(first, again);
            Assert.Equal(Block("minecraft:stone"), again.GetBlock(0, 0, 0));
        });
    }

    // ------------------------------------------------------------------
    // 書き出したNBTは元と独立している
    // ------------------------------------------------------------------

    [Fact]
    public void to_nbtから作ったコンテナは元と独立している()
    {
        PalettedContainer original = PalettedContainer.Filled(new NbtString("minecraft:air"), 4096, 4);
        original.Set(0, new NbtString("minecraft:stone"));
        PalettedContainer copy = PalettedContainer.FromNbt(original.ToNbt(), 4096, 4);

        copy.Set(7, new NbtString("minecraft:stone"));
        copy.Set(5, new NbtString("minecraft:dirt"));

        Assert.Equal(new NbtString("minecraft:air"), original.Get(7));
        Assert.Equal(new NbtString("minecraft:air"), original.Get(5));
    }

    [Fact]
    public void from_nbtとto_nbtはパレットの要素も共有しない()
    {
        NbtCompound stone = new NbtCompound();
        stone.SetString("id", "minecraft:oak_log");
        NbtCompound properties = new NbtCompound();
        properties.SetString("axis", "y");
        stone.Set("properties", properties);
        NbtList palette = new NbtList(TagType.Compound);
        palette.Add(stone);
        NbtCompound nbt = new NbtCompound();
        nbt.Set("palette", palette);

        PalettedContainer container = PalettedContainer.FromNbt(nbt, 4096, 4);
        // 渡したNBTの要素を書き換えても、コンテナは変わらない
        properties.SetString("axis", "x");
        Assert.Equal("y", ((NbtCompound)container.Get(0)).GetCompound("properties").GetString("axis"));

        NbtCompound written = container.ToNbt();
        // 返したNBTの要素を書き換えても、コンテナは変わらない
        NbtCompound entry = (NbtCompound)written.GetList("palette")[0];
        entry.GetCompound("properties").SetString("axis", "z");
        entry.SetString("id", "minecraft:stone");
        Assert.Equal("minecraft:oak_log", ((NbtCompound)container.Get(0)).GetString("id"));
        Assert.Equal("y", ((NbtCompound)container.Get(0)).GetCompound("properties").GetString("axis"));
    }

    [Fact]
    public void チャンクの読み書きはパレットの要素を読んだNBTと共有したままにする()
    {
        NbtCompound root = ChunkNbt(0, 0);
        Chunk chunk = Chunk.FromNbt(root);
        NbtTag entry = FirstPaletteEntry(root);

        // 読み込みと書き戻しでは複製を作らず、返すときにまとめて複製する
        Assert.Same(entry, chunk.Section(0)!.BlockStates!.Palette[0]);
        Assert.NotSame(entry, FirstPaletteEntry(chunk.ToNbt()));
    }

    /// <summary>最初のセクションの、最初のブロックのパレット要素</summary>
    private static NbtTag FirstPaletteEntry(NbtCompound root)
    {
        NbtCompound section = (NbtCompound)root.GetList("sections")[0];
        return section.GetCompound("block_states").GetList("palette")[0];
    }

    [Fact]
    public void from_nbtに渡した配列を書き換えてもコンテナは変わらない()
    {
        PalettedContainer source = PalettedContainer.Filled(new NbtString("minecraft:air"), 4096, 4);
        source.Set(0, new NbtString("minecraft:stone"));
        NbtCompound nbt = source.ToNbt();
        PalettedContainer container = PalettedContainer.FromNbt(nbt, 4096, 4);

        nbt.GetLongArray("data")[0] = 0;

        Assert.Equal(new NbtString("minecraft:stone"), container.Get(0));
    }

    [Fact]
    public void チャンクを書き換えても読み込みに使った配列は変わらない()
    {
        NbtCompound nbt = ChunkNbt(0, 0);
        NbtCompound blockStates = ((NbtCompound)nbt.GetList("sections")[0]).GetCompound("block_states");
        blockStates.SetLongArray("data", new long[256]);
        blockStates.Set("palette", StringList("minecraft:stone", "minecraft:dirt"));
        long[] source = blockStates.GetLongArray("data");
        Chunk chunk = Chunk.FromNbt(nbt);

        chunk.SetBlock(0, 0, 0, "minecraft:dirt");

        Assert.Equal(Block("minecraft:dirt"), chunk.GetBlock(0, 0, 0));
        Assert.Equal(0, source[0]);
    }

    [Fact]
    public void チャンクとセクションのto_nbtは元と何も共有しない()
    {
        NbtCompound nbt = ChunkNbt(0, 0);
        nbt.Set("block_entities", CompoundList(PositionEntry("minecraft:chest", 1, 2, 3)));
        Chunk chunk = Chunk.FromNbt(nbt);
        chunk.SetBlock(0, 0, 0, "minecraft:glass");

        NbtCompound written = chunk.ToNbt();
        written.SetInt("xPos", 99);
        ((NbtCompound)written.GetList("block_entities")[0]).SetInt("x", 99);
        ((NbtCompound)written.GetList("sections")[0]).GetCompound("block_states").GetLongArray("data")[0] = 0;

        NbtCompound section = chunk.Section(0)!.ToNbt();
        section.SetByte("Y", 9);
        section.GetCompound("block_states").GetLongArray("data")[0] = 0;

        Assert.Equal(0, chunk.X);
        Assert.Equal(1, ((NbtCompound)chunk.Raw.GetList("block_entities")[0]).GetInt("x"));
        Assert.Equal(0, chunk.Section(0)!.Raw.GetByte("Y"));
        Assert.Equal(Block("minecraft:glass"), chunk.GetBlock(0, 0, 0));

        Chunk duplicate = Chunk.FromNbt(chunk.ToNbt());
        duplicate.SetBlock(1, 2, 3, "minecraft:dirt");
        Assert.Equal(Block("minecraft:stone"), chunk.GetBlock(1, 2, 3));
        Assert.Single(chunk.Raw.GetList("block_entities"));
    }

    // ------------------------------------------------------------------
    // session.lock
    // ------------------------------------------------------------------

    [Fact]
    public void レコードロックで持たれていると書き込みで開けない()
    {
        // レコードロックを持つ別プロセスはPythonで用意するので、POSIXだけで確かめる
        if (OperatingSystem.IsWindows())
        {
            return;
        }

        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));
            string lockPath = Path.Combine(root, "session.lock");
            File.WriteAllText(lockPath, "x");

            // Minecraftと同じPOSIXのレコードロックを、別のプロセスで持つ
            ProcessStartInfo start = new ProcessStartInfo("python3")
            {
                RedirectStandardInput = true,
                RedirectStandardOutput = true,
            };
            start.ArgumentList.Add("-c");
            start.ArgumentList.Add(
                "import fcntl, sys\n"
                + "handle = open(sys.argv[1], 'r+b')\n"
                + "fcntl.lockf(handle.fileno(), fcntl.LOCK_EX)\n"
                + "print('locked', flush=True)\n"
                + "sys.stdin.read()\n");
            start.ArgumentList.Add(lockPath);
            using Process holder = Process.Start(start)!;

            try
            {
                Assert.Equal("locked", holder.StandardOutput.ReadLine());
                WorldOpenOptions options = new WorldOpenOptions { Writable = true };
                Assert.Equal(ErrorCode.Io, CodeOf(() => MinecraftWorld.Open(root, options)));
            }
            finally
            {
                holder.StandardInput.Close();
                holder.WaitForExit();
            }

            // 解放されれば開ける
            MinecraftWorld.Open(root, new WorldOpenOptions { Writable = true }).Close();
        });
    }

    // ------------------------------------------------------------------
    // level.datと次元
    // ------------------------------------------------------------------

    [Fact]
    public void 一つ目の構成でもData_spawnがあればそこから読む()
    {
        WithTempWorld(root =>
        {
            NbtCompound spawn = new NbtCompound();
            spawn.SetIntArray("pos", new[] { 467, 4, -120 });
            spawn.SetString("dimension", "minecraft:the_end");
            WriteLevel(root, 4671, ("spawn", spawn));

            using MinecraftWorld world = MinecraftWorld.Open(root);
            Assert.Equal(new[] { 467, 4, -120 }, world.Level.SpawnPos);
            Assert.Equal("minecraft:the_end", world.Level.SpawnDimension);
        });
    }

    [Fact]
    public void 次元はregionなどを持つフォルダを下までたどって探す()
    {
        WithTempWorld(root =>
        {
            WriteLevel(root);
            string dimensions = Path.Combine(root, "dimensions");

            foreach (string folder in new[]
            {
                "minecraft/overworld/region", "mypack/sub/dim/region", "mypack/a/region",
                "mypack/a/b/entities", "mypack/c/poi", "mypack/d/data",
                "mypack/a/region/nested/region", "mypack/empty",
            })
            {
                System.IO.Directory.CreateDirectory(Path.Combine(dimensions, folder));
            }

            using MinecraftWorld world = MinecraftWorld.Open(root);
            Assert.Equal(
                new[]
                {
                    "minecraft:overworld", "mypack:a", "mypack:a/b", "mypack:c", "mypack:d",
                    "mypack:sub/dim",
                },
                world.DimensionIds().ToArray());
            Assert.Equal(
                Path.GetFullPath(Path.Combine(dimensions, "mypack", "sub", "dim")),
                Path.GetFullPath(world.Dimension("mypack:sub/dim")!.Directory));
            Assert.Null(world.Dimension("mypack:sub"));
            Assert.Null(world.Dimension("mypack:empty"));
            Assert.Null(world.Dimension("mypack:a/region/nested"));
            Assert.Null(world.Dimension("minecraft:the_nether"));
        });
    }

    [Fact]
    public void 上の階層を指すリンクはたどらない()
    {
        WithTempWorld(root =>
        {
            string body = Path.Combine(root, "world");
            WriteLevel(body);
            string space = Path.Combine(body, "dimensions", "mypack");
            System.IO.Directory.CreateDirectory(Path.Combine(space, "a", "region"));
            System.IO.Directory.CreateSymbolicLink(Path.Combine(space, "a", "back"), space);

            // ワールドを開くパスとリンク先の綴りが違っても、同じフォルダとみなす
            string alias = Path.Combine(root, "alias");
            System.IO.Directory.CreateSymbolicLink(alias, body);

            // dimensions/より上を指すリンクもたどらない
            System.IO.Directory.CreateSymbolicLink(Path.Combine(space, "world-link"), body);
            System.IO.Directory.CreateSymbolicLink(Path.Combine(space, "parent-link"), root);
            string all = Path.Combine(body, "dimensions");
            System.IO.Directory.CreateSymbolicLink(Path.Combine(all, "self"), all);

            // たどると次元に見えるフォルダを、上の階層に置く
            System.IO.Directory.CreateDirectory(Path.Combine(body, "backup", "region"));
            System.IO.Directory.CreateDirectory(Path.Combine(root, "neighbour", "region"));

            using MinecraftWorld world = MinecraftWorld.Open(alias);
            Assert.Equal(new[] { "mypack:a" }, world.DimensionIds().ToArray());
        });
    }

    [Fact]
    public void dimension_idsが返すIDだけを開ける()
    {
        WithTempWorld(root =>
        {
            string body = Path.Combine(root, "world");
            WriteLevel(body);
            string dimensions = Path.Combine(body, "dimensions");
            string space = Path.Combine(dimensions, "mypack");
            System.IO.Directory.CreateDirectory(Path.Combine(space, "a", "region"));
            System.IO.Directory.CreateDirectory(Path.Combine(body, "backup", "region"));
            System.IO.Directory.CreateDirectory(Path.Combine(root, "neighbour", "region"));

            // 上の階層を指すリンクと、隣を指すリンクを作る
            try
            {
                System.IO.Directory.CreateSymbolicLink(Path.Combine(space, "a", "back"), space);
                System.IO.Directory.CreateSymbolicLink(Path.Combine(space, "alias"), "a");
                System.IO.Directory.CreateSymbolicLink(Path.Combine(space, "world-link"), body);
                System.IO.Directory.CreateSymbolicLink(Path.Combine(space, "parent-link"), root);
                System.IO.Directory.CreateSymbolicLink(Path.Combine(dimensions, "self"), dimensions);
            }
            catch (IOException)
            {
                // リンクを作れない環境では確かめられない
                return;
            }

            // コロンはWindowsのフォルダ名に使えない
            if (!OperatingSystem.IsWindows())
            {
                System.IO.Directory.CreateDirectory(Path.Combine(dimensions, "x:y", "z", "region"));
            }

            using MinecraftWorld world = MinecraftWorld.Open(body);
            string[] ids = world.DimensionIds().ToArray();

            // 返すIDは必ず開ける
            Assert.Equal(new[] { "mypack:a", "mypack:alias" }, ids);
            Assert.All(ids, id => Assert.NotNull(world.Dimension(id)));

            // 返さないIDは開けない
            string[] hidden =
            {
                "mypack:a/back/a", "mypack:world-link/backup", "mypack:parent-link/neighbour", "self:mypack/a",
                "mypack:A", "MYPACK:a", "mypack:a/", "mypack:a/../a", "x:y:z",
            };
            Assert.All(hidden, id => Assert.Null(world.Dimension(id)));
        });
    }

    [Fact]
    public void player_idsは小文字のdatで終わる通常のファイルだけを返す()
    {
        WithTempWorld(root =>
        {
            WriteLevel(root);
            string players = Path.Combine(root, "players", "data");
            System.IO.Directory.CreateDirectory(players);
            NbtCompound player = new NbtCompound();
            player.SetInt("Health", 20);
            NbtIo.WriteFile(Path.Combine(players, "a.dat"), new NamedTag("", player));
            NbtIo.WriteFile(Path.Combine(players, "x.DAT"), new NamedTag("", player));
            System.IO.Directory.CreateDirectory(Path.Combine(players, "dir.dat"));

            using MinecraftWorld world = MinecraftWorld.Open(root);
            Assert.Equal(new[] { "a" }, world.PlayerIds().ToArray());
            Assert.Null(world.Player("dir"));
        });
    }

    [Fact]
    public void リンク先の無いリンクは通常のファイルとみなさない()
    {
        WithTempWorld(root =>
        {
            WriteLevel(root);
            string players = Path.Combine(root, "players", "data");
            System.IO.Directory.CreateDirectory(players);
            string data = Path.Combine(root, "data", "minecraft");
            System.IO.Directory.CreateDirectory(data);
            NbtCompound player = new NbtCompound();
            player.SetInt("Health", 20);
            NbtIo.WriteFile(Path.Combine(players, "a.dat"), new NamedTag("", player));
            File.CreateSymbolicLink(Path.Combine(players, "link.dat"), Path.Combine(players, "a.dat"));
            File.CreateSymbolicLink(Path.Combine(players, "gone.dat"), Path.Combine(players, "nowhere"));
            System.IO.Directory.CreateSymbolicLink(Path.Combine(players, "folder.dat"), players);
            File.CreateSymbolicLink(Path.Combine(data, "gone.dat"), Path.Combine(data, "nowhere"));

            using MinecraftWorld world = MinecraftWorld.Open(root);
            Assert.Equal(new[] { "a", "link" }, world.PlayerIds().ToArray());
            Assert.Equal(20, world.Player("link")!.GetInt("Health"));
            Assert.Null(world.Player("gone"));
            Assert.Null(world.Player("folder"));
            Assert.Null(world.DataFile("gone"));
        });
    }

    [Fact]
    public void 閉じたワールドの呼び出しはINVALID_ARGUMENT()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));
            MinecraftWorld world = OpenWritable(root);
            Dimension dimension = world.Dimension("overworld")!;
            world.Close();

            Action[] actions =
            {
                () => world.PlayerIds().ToArray(),
                () => world.Player("a"),
                () => world.DimensionIds().ToArray(),
                () => world.DataFile("weather"),
                () => world.Dimension("overworld"),
                () => world.SaveLevel(),
                () => dimension.DataFile("raids"),
                () => dimension.Chunk(0, 0),
            };

            foreach (Action action in actions)
            {
                Assert.Equal(ErrorCode.InvalidArgument, CodeOf(action));
            }
        });
    }

    // ------------------------------------------------------------------
    // ビット幅と寛容な読み方
    // ------------------------------------------------------------------

    [Fact]
    public void ビット幅が1から31の外ならINVALID_ARGUMENT()
    {
        NbtCompound container = new NbtCompound();
        container.Set("palette", StringList("minecraft:air"));

        Action[] actions =
        {
            () => BitStorage.Create(0, 16),
            () => BitStorage.Create(32, 16),
            () => BitStorage.FromLongs(Array.Empty<long>(), 0, 16),
            () => BitStorage.FromLongs(Array.Empty<long>(), 65, 16),
            () => BitStorage.FromLongs(new long[16], 32, 16),
            () => PalettedContainer.FromNbt(container, 64, 0),
            () => PalettedContainer.FromNbt(container, 64, 32),
            () => PalettedContainer.Filled(new NbtString("minecraft:air"), 64, 0),
            () => PalettedContainer.Filled(new NbtString("minecraft:air"), 64, 32),
        };

        foreach (Action action in actions)
        {
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(action));
        }
    }

    [Fact]
    public void long_countは不正なビット幅と負の要素数をINVALID_ARGUMENTにする()
    {
        Action[] actions =
        {
            () => BitStorage.LongCount(0, 16),
            () => BitStorage.LongCount(32, 16),
            () => BitStorage.LongCount(-1, 16),
            () => BitStorage.LongCount(4, -1),
            () => BitStorage.Create(4, -100),
            () => BitStorage.FromLongs(Array.Empty<long>(), 4, -1),
            () => BitStorage.FromLongs(Array.Empty<long>(), 4, int.MinValue, true),
        };

        foreach (Action action in actions)
        {
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(action));
        }

        // 要素数がintの上限でも、途中の計算があふれない
        Assert.Equal(134217728, BitStorage.LongCount(4, int.MaxValue));
        Assert.Equal(1073741824, BitStorage.LongCount(31, int.MaxValue));
        Assert.Equal(33554432, BitStorage.LongCount(1, int.MaxValue));
        Assert.Equal(0, BitStorage.LongCount(4, 0));
    }

    [Fact]
    public void 幅31を読み書きできる()
    {
        BitStorage storage = BitStorage.Create(31, 4);
        storage.Set(0, int.MaxValue);
        storage.Set(1, 1);
        storage.Set(3, int.MaxValue - 1);

        BitStorage reread = BitStorage.FromLongs(storage.ToLongs(), 31, 4);

        Assert.Equal(
            new[] { int.MaxValue, 1, 0, int.MaxValue - 1 },
            Enumerable.Range(0, 4).Select(reread.Get).ToArray());
    }

    [Fact]
    public void 寛容モードは長さの合わないdataを本来の幅へ詰め直す()
    {
        BitStorage storage = BitStorage.Create(5, 4096);
        storage.Set(7, 1);
        NbtCompound nbt = new NbtCompound();
        nbt.SetLongArray("data", storage.ToLongs());
        nbt.Set("palette", StringList("minecraft:air", "minecraft:stone"));

        PalettedContainer container = PalettedContainer.FromNbt(nbt, 4096, 4, true);
        Assert.Equal(4, container.BitsPerEntry);
        Assert.Equal(new NbtString("minecraft:stone"), container.Get(7));
        container.Set(0, new NbtString("minecraft:stone"));
        NbtCompound written = container.ToNbt();

        Assert.Equal(256, written.GetLongArray("data").Length);
        PalettedContainer reread = PalettedContainer.FromNbt(written, 4096, 4);
        Assert.Equal(new NbtString("minecraft:stone"), reread.Get(0));
        Assert.Equal(new NbtString("minecraft:stone"), reread.Get(7));
        Assert.Equal(new NbtString("minecraft:air"), reread.Get(8));
    }

    [Theory]
    [InlineData(4, 2, "minecraft:forest")]
    [InlineData(3, 1, "minecraft:desert")]
    public void 寛容モードは添字がパレットに収まる幅を選ぶ(int bits, int indexOne, string expected)
    {
        BitStorage storage = BitStorage.Create(bits, 64);
        storage.Set(1, indexOne);
        NbtCompound nbt = new NbtCompound();
        nbt.SetLongArray("data", storage.ToLongs());
        nbt.Set("palette", StringList(
            "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"));

        PalettedContainer container = PalettedContainer.FromNbt(nbt, 64, 1, true);

        Assert.Equal(2, container.BitsPerEntry);
        Assert.Equal(new NbtString("minecraft:plains"), container.Get(0));
        Assert.Equal(new NbtString(expected), container.Get(1));
    }

    [Fact]
    public void 寛容モードで幅によって中身が変わればMALFORMED_DATA()
    {
        // ビット4だけを立てると、幅3では添字1が2、幅4では添字1が1になる
        long[] data = { 1L << 4, 0L, 0L, 0L };
        NbtCompound nbt = new NbtCompound();
        nbt.SetLongArray("data", data);
        nbt.Set("palette", StringList(
            "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"));

        Assert.Equal(ErrorCode.MalformedData, CodeOf(() => PalettedContainer.FromNbt(nbt, 64, 1, true)));

        // BitStorageだけで読むときも、長さに合う幅3と4で中身が違うので読まない
        Assert.Equal(ErrorCode.MalformedData, CodeOf(() => BitStorage.FromLongs(data, 2, 64, true)));

        // 長さが指定の幅と合っていれば、その幅で読む
        Assert.Equal(4, BitStorage.FromLongs(data, 4, 64, true).BitsPerEntry);

        // 長さに合う幅が無ければ読まない
        Assert.Equal(ErrorCode.MalformedData, CodeOf(() => BitStorage.FromLongs(new long[5], 4, 64, true)));
    }

    [Fact]
    public void 寛容モードはどの幅でも中身が同じなら小さい幅で読む()
    {
        // すべて0なら、長さに合う幅3と4のどちらで読んでも同じになる
        BitStorage storage = BitStorage.FromLongs(new long[4], 2, 64, true);
        Assert.Equal(3, storage.BitsPerEntry);

        // 先頭の添字だけを使うデータも、どの幅でも同じ値になる
        BitStorage first = BitStorage.FromLongs(new long[] { 5, 0, 0, 0 }, 2, 64, true);
        Assert.Equal(5, first.Get(0));

        NbtCompound nbt = new NbtCompound();
        nbt.SetLongArray("data", new long[1024]);
        nbt.Set("palette", StringList("minecraft:air", "minecraft:stone"));

        PalettedContainer container = PalettedContainer.FromNbt(nbt, 4096, 4, true);

        Assert.Equal(4, container.BitsPerEntry);
        Assert.Equal("minecraft:air", Assert.IsType<NbtString>(container.Get(4095)).Value);
    }

    [Fact]
    public void パレットの要素はタグの等値で比べる()
    {
        NbtList first = new NbtList(TagType.Int);
        first.Add(new NbtInt(1));
        NbtList second = new NbtList(TagType.Int);
        second.Add(new NbtInt(2));
        NbtCompound left = new NbtCompound();
        left.SetIntArray("k", new[] { 1 });
        NbtCompound right = new NbtCompound();
        right.SetIntArray("k", new[] { 2 });

        (NbtTag Before, NbtTag After)[] pairs =
        {
            (first, second),
            (new NbtFloat(0.0f), new NbtFloat(-0.0f)),
            (left, right),
        };

        foreach ((NbtTag before, NbtTag after) in pairs)
        {
            PalettedContainer container = PalettedContainer.Filled(before, 64, 1);
            container.Set(0, after);

            Assert.Equal(2, container.Palette.Count);
            Assert.Equal(after, container.Get(0));
            Assert.Equal(before, container.Get(1));
        }
    }

    // ------------------------------------------------------------------
    // 座標の限界
    // ------------------------------------------------------------------

    [Fact]
    public void 長さと体積は32bitを超える()
    {
        Cuboid box = Cuboid.Of(int.MinValue, 0, 0, int.MaxValue, 0, 0);

        Assert.Equal(4294967296L, box.SizeX);
        Assert.Equal(4294967296L, box.Volume);
    }

    [Fact]
    public void 体積が64bitに収まらなければINVALID_ARGUMENT()
    {
        Cuboid square = Cuboid.Of(0, 0, 0, int.MaxValue, int.MaxValue, 0);
        Cuboid tooLarge = Cuboid.Of(0, int.MinValue, 0, int.MaxValue, int.MaxValue, 0);
        Cuboid whole = Cuboid.Of(
            int.MinValue, int.MinValue, int.MinValue, int.MaxValue, int.MaxValue, int.MaxValue);

        Assert.Equal(4611686018427387904L, square.Volume);
        Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => _ = tooLarge.Volume));
        Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => _ = whole.Volume));
    }

    [Fact]
    public void positionsは座標の上限で終わる()
    {
        Cuboid box = Cuboid.Of(
            int.MaxValue - 1, int.MaxValue, int.MaxValue, int.MaxValue, int.MaxValue, int.MaxValue);

        // 終わらない場合に備えて打ち切る
        int[] found = box.Positions().Take(5).Select(position => position.X).ToArray();

        Assert.Equal(new[] { int.MaxValue - 1, int.MaxValue }, found);
    }

    // ------------------------------------------------------------------
    // 引数の値だけでは、ライブラリの外の例外やハングにならない
    // ------------------------------------------------------------------

    [Fact]
    public void 定義に無い列挙値はINVALID_ARGUMENT()
    {
        Action[] actions =
        {
            () => ((TagType)99).AsString(),
            () => ((ChunkCompression)99).AsString(),
            () => ((ErrorCode)99).AsString(),
            () => new NbtList((TagType)99),
            () => new RawChunk((ChunkCompression)99, new byte[1]),
        };

        foreach (Action action in actions)
        {
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(action));
        }
    }

    [Fact]
    public void 開けないパスのNBTはIOになる()
    {
        NamedTag tag = new NamedTag("", new NbtCompound());

        // 空のパスやNUL文字を含むパスは、ファイルとして開けない
        foreach (string path in new[] { "", "a\0b" })
        {
            Assert.Equal(ErrorCode.Io, CodeOf(() => NbtIo.ReadFile(path)));
            Assert.Equal(ErrorCode.Io, CodeOf(() => NbtIo.WriteFile(path, tag)));
        }
    }

    [Fact]
    public void nullの引数はArgumentNullException()
    {
        Assert.Throws<ArgumentNullException>(() => Mutf8.ByteLength(null!));
        Assert.Throws<ArgumentNullException>(() => Mutf8.Encode(null!));
        Assert.Throws<ArgumentNullException>(() => ChunkSection.FromNbt(ChunkSectionNbt(), null!));
        Assert.Throws<ArgumentNullException>(() => new NbtByteArray(new sbyte[1]).Value = null!);
        Assert.Throws<ArgumentNullException>(() => new NbtIntArray(new int[1]).Value = null!);
        Assert.Throws<ArgumentNullException>(() => new NbtLongArray(new long[1]).Value = null!);

        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));
            using MinecraftWorld world = MinecraftWorld.Open(root);
            Assert.Throws<ArgumentNullException>(() => world.DataFile(null!));
            Assert.Throws<ArgumentNullException>(() => world.Dimension("overworld")!.DataFile(null!));
        });
    }

    private static NbtCompound ChunkSectionNbt()
    {
        NbtCompound section = new NbtCompound();
        section.SetByte("Y", 0);
        return section;
    }

    [Fact]
    public void ビット数は大きな個数でも終わる()
    {
        // シフトが32ビットを超えると値が巡り、終わらなくなることがある
        // 終わらない場合もテストが止まらないよう、別のスレッドで数える
        int counted = 0;
        Thread worker = new Thread(() => counted = PalettedContainer.CeilLog2(int.MaxValue)) { IsBackground = true };
        worker.Start();

        Assert.True(worker.Join(TimeSpan.FromSeconds(10)));
        Assert.Equal(31, counted);
        Assert.Equal(30, PalettedContainer.CeilLog2(1 << 30));
        Assert.Equal(31, PalettedContainer.CeilLog2((1 << 30) + 1));
    }

    // ------------------------------------------------------------------
    // 権限が無くて調べられないフォルダ
    // ------------------------------------------------------------------

    /// <summary>次元、データファイル、プレイヤーを持つ26.3のワールドを作る</summary>
    private static void MakeDataWorld(string directory)
    {
        MakeWorld(directory, (0, 0));
        NamedTag named = new NamedTag("", ChunkNbt(0, 0));
        string overworld = Path.GetDirectoryName(OverworldRegion(directory))!;

        // 付随データとプレイヤーのファイルを置く
        foreach (string path in new[]
        {
            Path.Combine(directory, "data", "minecraft", "a.dat"),
            Path.Combine(directory, "players", "data", "u.dat"),
            Path.Combine(overworld, "data", "minecraft", "b.dat"),
        })
        {
            System.IO.Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            NbtIo.WriteFile(path, named);
        }
    }

    /// <summary>フォルダの権限を変えて処理し、IOになることを確かめる
    /// 権限による制限が効かない環境では確かめない</summary>
    private static void AssertIoWithMode(string folder, UnixFileMode mode, params Action[] actions)
    {
        if (OperatingSystem.IsWindows() || Environment.IsPrivilegedProcess)
        {
            return;
        }

        UnixFileMode original = File.GetUnixFileMode(folder);
        File.SetUnixFileMode(folder, mode);

        try
        {
            Assert.All(actions, action => Assert.Equal(ErrorCode.Io, CodeOf(action)));
        }
        finally
        {
            File.SetUnixFileMode(folder, original);
        }
    }

    [Fact]
    public void 調べられないフォルダはIOになる()
    {
        WithTempWorld(root =>
        {
            MakeDataWorld(root);
            using MinecraftWorld world = MinecraftWorld.Open(root);
            Action dimension = () => world.Dimension("overworld");
            Action ids = () => world.DimensionIds().ToArray();
            Action data = () => world.DataFile("a");
            Action playerIds = () => world.PlayerIds().ToArray();
            Action player = () => world.Player("u");

            AssertIoWithMode(Path.Combine(root, "dimensions"), UnixFileMode.None, dimension, ids);
            AssertIoWithMode(Path.Combine(root, "dimensions", "minecraft"), UnixFileMode.None, dimension, ids);
            AssertIoWithMode(Path.Combine(root, "dimensions", "minecraft", "overworld"), UnixFileMode.None, dimension, ids);
            AssertIoWithMode(Path.Combine(root, "data"), UnixFileMode.None, data);
            AssertIoWithMode(Path.Combine(root, "data", "minecraft"), UnixFileMode.None, data);
            AssertIoWithMode(Path.Combine(root, "players"), UnixFileMode.None, playerIds, player);
            AssertIoWithMode(Path.Combine(root, "players", "data"), UnixFileMode.None, playerIds, player);
            // 一覧は読めても、中のファイルを調べられない
            AssertIoWithMode(Path.Combine(root, "players", "data"), UnixFileMode.UserRead, playerIds);
        });
    }

    [Fact]
    public void 調べられない次元の中のフォルダはIOになる()
    {
        WithTempWorld(root =>
        {
            MakeDataWorld(root);
            using MinecraftWorld world = MinecraftWorld.Open(root);
            Dimension dimension = world.Dimension("overworld")!;

            AssertIoWithMode(
                dimension.Directory,
                UnixFileMode.None,
                () => _ = dimension.RegionFolder,
                () => _ = dimension.EntityFolder,
                () => _ = dimension.PoiFolder,
                () => dimension.Chunk(0, 0),
                () => dimension.ChunkPositions().ToArray(),
                () => dimension.DataFile("b"));
        });
    }

    [Fact]
    public void 調べられない場所を指すリンクもIOになる()
    {
        WithTempWorld(root =>
        {
            string body = Path.Combine(root, "world");
            MakeDataWorld(body);
            string locked = Path.Combine(root, "locked");
            System.IO.Directory.CreateDirectory(Path.Combine(locked, "players"));

            try
            {
                System.IO.Directory.Delete(Path.Combine(body, "players"), recursive: true);
                System.IO.Directory.CreateSymbolicLink(Path.Combine(body, "players"), Path.Combine(locked, "players"));
                File.CreateSymbolicLink(Path.Combine(body, "data", "minecraft", "c.dat"), Path.Combine(locked, "c.dat"));
            }
            catch (IOException)
            {
                // リンクを作れない環境では確かめられない
                return;
            }

            using MinecraftWorld world = MinecraftWorld.Open(body);

            AssertIoWithMode(
                locked,
                UnixFileMode.None,
                () => world.PlayerIds().ToArray(),
                () => world.DataFile("c"));
        });
    }

    [Fact]
    public void 無いファイルや途中がファイルのパスは今までどおり無いものとする()
    {
        WithTempWorld(root =>
        {
            MakeDataWorld(root);
            File.WriteAllBytes(Path.Combine(root, "dimensions", "plain"), new byte[] { 1 });
            using MinecraftWorld world = MinecraftWorld.Open(root);

            Assert.Null(world.DataFile("missing"));
            Assert.Null(world.DataFile("a.dat/b"));
            Assert.Null(world.DataFile(new string('x', 1000)));
            Assert.Null(world.DataFile("a\0b"));
            Assert.Null(world.Player("\ud800"));
            Assert.Null(world.Dimension("plain:x"));
            Assert.Null(world.Dimension("a\0:b"));
        });
    }

    // ------------------------------------------------------------------
    // level.datの置き換え
    // ------------------------------------------------------------------

    /// <summary>ワールド名を変えて保存する</summary>
    private static void RenameAndSave(MinecraftWorld world, string name)
    {
        world.Level.Data.SetString("LevelName", name);
        world.SaveLevel();
    }

    private static string LevelNameOf(string path) =>
        NbtIo.ReadFile(path).Tag.GetCompound("Data").GetString("LevelName");

    /// <summary>名前がbeforeのワールドを作る</summary>
    private static void MakeNamedWorld(string directory)
    {
        WriteLevel(directory, 5023, ("LevelName", new NbtString("before")));
    }

    /// <summary>置き換えに使った一時ファイルの名前</summary>
    private static string[] TemporaryFiles(string directory) =>
        System.IO.Directory.GetFiles(directory, "level.dat*.*.tmp").Select(path => Path.GetFileName(path)).ToArray();

    [Theory]
    [InlineData("file")]
    [InlineData("readOnlyFile")]
    [InlineData("folder")]
    [InlineData("link")]
    public void save_levelはlevel_dat_tmpという名前のものに触らない(string kind)
    {
        WithTempWorld(root =>
        {
            MakeNamedWorld(root);
            string leftover = Path.Combine(root, "level.dat.tmp");
            string linked = Path.Combine(root, "linked");

            // 種類ごとに、level.dat.tmpを置く
            if (kind == "folder")
            {
                System.IO.Directory.CreateDirectory(leftover);
            }
            else if (kind == "link")
            {
                File.WriteAllBytes(linked, new byte[] { 1 });

                try
                {
                    File.CreateSymbolicLink(leftover, linked);
                }
                catch (IOException)
                {
                    return;
                }
            }
            else
            {
                File.WriteAllBytes(leftover, new byte[] { 1 });

                if (kind == "readOnlyFile")
                {
                    File.SetAttributes(leftover, FileAttributes.ReadOnly);
                }
            }

            using (MinecraftWorld world = OpenWritable(root))
            {
                RenameAndSave(world, "after");
            }

            Assert.Equal("after", LevelNameOf(Path.Combine(root, "level.dat")));

            if (kind == "folder")
            {
                Assert.True(System.IO.Directory.Exists(leftover));
                return;
            }

            Assert.Equal(new byte[] { 1 }, File.ReadAllBytes(leftover));
            Assert.Equal(kind == "link", new FileInfo(leftover).LinkTarget is not null);
            File.SetAttributes(leftover, FileAttributes.Normal);
        });
    }

    [Fact]
    public void save_levelは書き込み禁止でも何度でも保存できる()
    {
        WithTempWorld(root =>
        {
            MakeNamedWorld(root);
            string level = Path.Combine(root, "level.dat");
            string backup = Path.Combine(root, "level.dat_old");

            using (MinecraftWorld world = OpenWritable(root))
            {
                RenameAndSave(world, "first");
                File.SetAttributes(level, FileAttributes.ReadOnly);
                File.SetAttributes(backup, FileAttributes.ReadOnly);
                RenameAndSave(world, "second");
                RenameAndSave(world, "third");
            }

            Assert.Equal("third", LevelNameOf(level));
            Assert.Equal("second", LevelNameOf(backup));
            Assert.Empty(TemporaryFiles(root));
            Assert.True(File.GetAttributes(level).HasFlag(FileAttributes.ReadOnly));

            // 後片付けできるように戻す
            File.SetAttributes(level, FileAttributes.Normal);
            File.SetAttributes(backup, FileAttributes.Normal);
        });
    }

    [Theory]
    [InlineData("level.dat")]
    [InlineData("level.dat_old")]
    public void save_levelは空のフォルダがあればIOになり何も変えない(string name)
    {
        WithTempWorld(root =>
        {
            MakeNamedWorld(root);
            using MinecraftWorld world = OpenWritable(root);
            RenameAndSave(world, "first");
            File.Delete(Path.Combine(root, name));
            System.IO.Directory.CreateDirectory(Path.Combine(root, name));
            Dictionary<string, byte[]> before = new[] { "level.dat", "level.dat_old" }
                .Where(other => other != name)
                .ToDictionary(other => other, other => File.ReadAllBytes(Path.Combine(root, other)));

            Assert.Equal(ErrorCode.Io, CodeOf(() => RenameAndSave(world, "second")));

            Assert.Empty(System.IO.Directory.GetFileSystemEntries(Path.Combine(root, name)));
            Assert.All(before, entry => Assert.Equal(entry.Value, File.ReadAllBytes(Path.Combine(root, entry.Key))));
            Assert.Empty(TemporaryFiles(root));
        });
    }

    [Fact]
    public void save_levelはリンクを残してリンク先を置き換える()
    {
        WithTempWorld(root =>
        {
            string body = Path.Combine(root, "world");
            string real = Path.Combine(root, "real");
            MakeNamedWorld(body);
            System.IO.Directory.CreateDirectory(real);
            File.Move(Path.Combine(body, "level.dat"), Path.Combine(real, "level.dat"));
            File.WriteAllBytes(Path.Combine(real, "backup"), new byte[] { 1 });

            try
            {
                File.CreateSymbolicLink(Path.Combine(body, "level.dat"), Path.Combine(real, "level.dat"));
                File.CreateSymbolicLink(Path.Combine(body, "level.dat_old"), Path.Combine("..", "real", "backup"));
            }
            catch (IOException)
            {
                return;
            }

            using (MinecraftWorld world = OpenWritable(body))
            {
                RenameAndSave(world, "after");
            }

            Assert.NotNull(new FileInfo(Path.Combine(body, "level.dat")).LinkTarget);
            Assert.NotNull(new FileInfo(Path.Combine(body, "level.dat_old")).LinkTarget);
            Assert.Equal("after", LevelNameOf(Path.Combine(real, "level.dat")));
            Assert.Equal("before", LevelNameOf(Path.Combine(real, "backup")));
            Assert.Empty(TemporaryFiles(body));
            Assert.Empty(TemporaryFiles(real));
        });
    }

    [Fact]
    public void save_levelは権限を引き継ぐ()
    {
        WithTempWorld(root =>
        {
            // 権限はPOSIXにしか無い
            if (OperatingSystem.IsWindows())
            {
                return;
            }

            MakeNamedWorld(root);
            string level = Path.Combine(root, "level.dat");
            string backup = Path.Combine(root, "level.dat_old");
            UnixFileMode privateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite;
            File.SetUnixFileMode(level, privateMode);

            using MinecraftWorld world = OpenWritable(root);
            RenameAndSave(world, "first");

            // 新しく作るlevel.dat_oldは、level.datの権限を引き継ぐ
            Assert.Equal(privateMode, File.GetUnixFileMode(level));
            Assert.Equal(privateMode, File.GetUnixFileMode(backup));

            // 既にあるlevel.dat_oldは、自分の権限を保つ
            UnixFileMode shared = privateMode | UnixFileMode.OtherRead;
            File.SetUnixFileMode(backup, shared);
            RenameAndSave(world, "second");
            Assert.Equal(privateMode, File.GetUnixFileMode(level));
            Assert.Equal(shared, File.GetUnixFileMode(backup));
        });
    }

    [Fact]
    public void save_levelはlevel_datが消えていれば新しく作る()
    {
        WithTempWorld(root =>
        {
            MakeNamedWorld(root);
            using MinecraftWorld world = OpenWritable(root);
            File.Delete(Path.Combine(root, "level.dat"));
            RenameAndSave(world, "after");

            Assert.Equal("after", LevelNameOf(Path.Combine(root, "level.dat")));
            Assert.False(File.Exists(Path.Combine(root, "level.dat_old")));
        });
    }

    /// <summary>このワールドの置き換えのたびにactionを呼んで、処理する</summary>
    private static void WhileReplacing(string root, Action<string, string> action, Action body)
    {
        // ほかのテストの置き換えには手を出さない
        void Observe(string temporary, string path)
        {
            if (path.StartsWith(root, StringComparison.Ordinal))
            {
                action(temporary, path);
            }
        }

        RegionFiles.Replacing += Observe;

        try
        {
            body();
        }
        finally
        {
            RegionFiles.Replacing -= Observe;
        }
    }

    [Fact]
    public void save_levelはlevel_dat_oldとlevel_datを置き換えてからフォルダを同期する()
    {
        WithTempWorld(root =>
        {
            MakeNamedWorld(root);
            using MinecraftWorld world = OpenWritable(root);
            List<string> events = new List<string>();

            void Synced(string folder)
            {
                if (folder == root)
                {
                    events.Add("sync");
                }
            }

            DirectorySync.Syncing += Synced;

            try
            {
                WhileReplacing(root, (_, path) => events.Add(Path.GetFileName(path)), () => RenameAndSave(world, "after"));
            }
            finally
            {
                DirectorySync.Syncing -= Synced;
            }

            Assert.Equal(new[] { "level.dat_old", "level.dat", "sync" }, events);
        });
    }

    [Theory]
    [InlineData("level.dat", false)]
    [InlineData("level.dat_old", false)]
    [InlineData("level.dat", true)]
    public void save_levelは置き換えに失敗しても一時ファイルを残さずIOになる(string failing, bool tooLarge)
    {
        WithTempWorld(root =>
        {
            MakeNamedWorld(root);
            string level = Path.Combine(root, "level.dat");
            byte[] original = File.ReadAllBytes(level);
            using MinecraftWorld world = OpenWritable(root);
            Exception failure = new IOException("置き換えられない");

            // ファイルの大きさの上限を超えた書き込みは、ArgumentOutOfRangeExceptionになる
            if (tooLarge)
            {
                failure = new ArgumentOutOfRangeException("value", "大きすぎる");
            }

            SpringNbtException? error = null;
            WhileReplacing(
                root,
                (_, path) =>
                {
                    if (Path.GetFileName(path) == failing)
                    {
                        throw failure;
                    }
                },
                () => error = Assert.Throws<SpringNbtException>(() => RenameAndSave(world, "after")));

            Assert.Equal(ErrorCode.Io, error!.Code);
            Assert.Same(failure, error.InnerException);
            Assert.Equal(original, File.ReadAllBytes(level));
            Assert.Empty(TemporaryFiles(root));
        });
    }

    [Fact]
    public void save_levelの後始末の失敗は元のエラーを隠さない()
    {
        WithTempWorld(root =>
        {
            MakeNamedWorld(root);
            using MinecraftWorld world = OpenWritable(root);
            IOException failure = new IOException("置き換えられない");
            string blocked = string.Empty;
            SpringNbtException? error = null;

            WhileReplacing(
                root,
                (temporary, _) =>
                {
                    // 一時ファイルを空でないフォルダに入れ替えると、後始末で消せなくなる
                    File.Delete(temporary);
                    System.IO.Directory.CreateDirectory(Path.Combine(temporary, "child"));
                    blocked = temporary;
                    throw failure;
                },
                () => error = Assert.Throws<SpringNbtException>(() => RenameAndSave(world, "after")));

            Assert.Equal(ErrorCode.Io, error!.Code);
            Assert.Same(failure, error.InnerException);
            Assert.True(System.IO.Directory.Exists(blocked));
        });
    }

    // ------------------------------------------------------------------
    // FIFOとソケット
    // ------------------------------------------------------------------

    [Fact]
    public void FIFOとソケットは通常のファイルとみなさない()
    {
        WithTempWorld(root =>
        {
            WriteLevel(root);
            string players = Path.Combine(root, "players", "data");
            string data = Path.Combine(root, "data", "minecraft");
            string dimensionData = Path.Combine(root, "dimensions", "minecraft", "overworld", "data", "minecraft");
            System.IO.Directory.CreateDirectory(players);
            System.IO.Directory.CreateDirectory(data);
            System.IO.Directory.CreateDirectory(dimensionData);
            NbtCompound player = new NbtCompound();
            player.SetInt("Health", 20);
            NbtIo.WriteFile(Path.Combine(players, "a.dat"), new NamedTag("", player));

            // FIFOを作れない環境では確かめられない
            if (!SpecialFiles.MakeFifo(Path.Combine(players, "pipe.dat")) || !SpecialFiles.MakeFifo(Path.Combine(data, "pipe.dat"))
                || !SpecialFiles.MakeFifo(Path.Combine(dimensionData, "pipe.dat")))
            {
                return;
            }

            File.CreateSymbolicLink(Path.Combine(players, "link.dat"), Path.Combine(players, "pipe.dat"));

            Assert.True(SpecialFiles.Make(Path.Combine(players, "socket.dat"), "socket"));

            using MinecraftWorld world = MinecraftWorld.Open(root);

            SpecialFiles.WithinTimeout(() =>
            {
                Assert.Equal(new[] { "a" }, world.PlayerIds().ToArray());
                Assert.Null(world.Player("pipe"));
                Assert.Null(world.Player("link"));
                Assert.Null(world.Player("socket"));
                Assert.Null(world.DataFile("pipe"));
                Assert.Null(world.Dimension("overworld")!.DataFile("pipe"));
            });
        });
    }

    [Fact]
    public void level_datがFIFOなら止まらずにIOになる()
    {
        WithTempWorld(root =>
        {
            // FIFOを作れない環境では確かめられない
            if (!SpecialFiles.MakeFifo(Path.Combine(root, "level.dat")))
            {
                return;
            }

            SpecialFiles.WithinTimeout(() => Assert.Equal(ErrorCode.Io, CodeOf(() => MinecraftWorld.Open(root))));
        });
    }

    // ------------------------------------------------------------------
    // level.datの置き換えのやり直しと後始末
    // ------------------------------------------------------------------

    /// <summary>ファイルの大きさや空きが足りない場合のような、試し直さない失敗</summary>
    private static IOException RenameFailure() => new IOException("置き換えられない", unchecked((int)0x80070070));

    /// <summary>置き換えの操作を差し替えて処理する</summary>
    private static void WithOperations(ReplaceOperations operations, Action body)
    {
        RegionFiles.OperationsForTests = operations;

        try
        {
            body();
        }
        finally
        {
            RegionFiles.OperationsForTests = null;
        }
    }

    [Fact]
    public void save_levelもWindowsでは開かれている間だけ試し直す()
    {
        WithTempWorld(root =>
        {
            MakeNamedWorld(root);
            using MinecraftWorld world = OpenWritable(root);
            List<int> waits = new List<int>();
            ReplaceOperations operations = ReplaceOperations.Default with
            {
                IsWindows = true,
                Wait = waits.Add,
                Move = (source, destination) =>
                {
                    // 2回目の試し直しまで、開かれているものとする
                    if (waits.Count < 2)
                    {
                        throw new IOException("開かれている", unchecked((int)0x80070020));
                    }

                    File.Move(source, destination, overwrite: true);
                },
            };

            WithOperations(operations, () => RenameAndSave(world, "after"));

            Assert.Equal(new[] { 10, 20 }, waits);
            Assert.Equal("after", LevelNameOf(Path.Combine(root, "level.dat")));
            Assert.Empty(TemporaryFiles(root));
        });
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public void 読み取り専用の属性を付け直せなくても置き換えの結果は変わらない(bool renameFails)
    {
        WithTempWorld(root =>
        {
            MakeNamedWorld(root);
            string level = Path.Combine(root, "level.dat");
            File.SetAttributes(level, FileAttributes.ReadOnly);
            using MinecraftWorld world = OpenWritable(root);
            IOException failure = RenameFailure();
            int restores = 0;
            ReplaceOperations operations = ReplaceOperations.Default with
            {
                IsWindows = true,
                Move = (source, destination) =>
                {
                    // level.datの置き換えだけを失敗させる
                    if (renameFails && Path.GetFileName(destination) == "level.dat")
                    {
                        throw failure;
                    }

                    File.Move(source, destination, overwrite: true);
                },
                SetAttributes = (path, attributes) =>
                {
                    // 属性を外すのは通し、付け直すのを失敗させる
                    if ((attributes & FileAttributes.ReadOnly) != 0)
                    {
                        restores += 1;
                        throw new UnauthorizedAccessException("付け直せない");
                    }

                    File.SetAttributes(path, attributes);
                },
            };

            Exception? error = null;
            WithOperations(operations, () => error = Record.Exception(() => RenameAndSave(world, "after")));

            Assert.Equal(1, restores);

            // 置き換えに失敗した場合は、そのエラーが残り、内容は前のまま
            if (renameFails)
            {
                Assert.Equal(ErrorCode.Io, Assert.IsType<SpringNbtException>(error).Code);
                Assert.Same(failure, error!.InnerException);
                Assert.Equal("before", LevelNameOf(level));
            }
            else
            {
                Assert.Null(error);
                Assert.Equal("after", LevelNameOf(level));
            }

            Assert.Empty(TemporaryFiles(root));
            File.SetAttributes(level, FileAttributes.Normal);
        });
    }

    [Fact]
    public void save_levelはlevel_datが無くてもlevel_dat_oldがフォルダならIOになる()
    {
        WithTempWorld(root =>
        {
            MakeNamedWorld(root);
            using MinecraftWorld world = OpenWritable(root);
            File.Delete(Path.Combine(root, "level.dat"));
            System.IO.Directory.CreateDirectory(Path.Combine(root, "level.dat_old"));

            Assert.Equal(ErrorCode.Io, CodeOf(() => RenameAndSave(world, "after")));

            Assert.False(File.Exists(Path.Combine(root, "level.dat")));
            Assert.Empty(System.IO.Directory.GetFileSystemEntries(Path.Combine(root, "level.dat_old")));
            Assert.Empty(TemporaryFiles(root));
        });
    }

    [Fact]
    public void save_chunkの書き込みに失敗すると移すチャンクのキャッシュは変わらない()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0), (1, 0));
            // 途中で失敗したときにCloseの例外で隠れないよう、usingにしない
            MinecraftWorld world = OpenWritable(root);
            Dimension overworld = world.Dimension("overworld")!;
            Chunk moved = overworld.Chunk(1, 0)!;
            moved.SetBlock(1, 0, 1, "minecraft:dirt");
            // 読んだあとでxPosを書き換えて、別の位置へ移す
            moved.Raw.SetInt("xPos", 2);
            BlockRegionFile(RegionPath(root, 0, 0));

            Assert.Equal(ErrorCode.Io, CodeOf(() => overworld.SaveChunk(moved)));

            // 元の位置には同じインスタンスが残り、移した先はキャッシュに置かない
            Assert.True(moved.IsModified);
            Assert.Same(moved, overworld.Chunk(1, 0));
            Assert.Null(overworld.Chunk(2, 0));

            System.IO.Directory.Delete(RegionPath(root, 0, 0));
            world.Close();
            Assert.Equal(Block("minecraft:dirt"), SavedBlock(OverworldRegion(root), 1, 0, 1, 0, 1));
        });
    }

    // ------------------------------------------------------------------
    // 次元の一覧とリンク
    // ------------------------------------------------------------------

    /// <summary>フォルダへのシンボリックリンクを作る
    /// 作れない環境ではfalse</summary>
    private static bool LinkDirectory(string path, string target)
    {
        try
        {
            System.IO.Directory.CreateSymbolicLink(path, target);
            return true;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            return false;
        }
    }

    [Theory]
    [InlineData("ns")]
    [InlineData("ns/x")]
    [InlineData("minecraft")]
    [InlineData("minecraft/overworld")]
    [InlineData("minecraft/overworld/data")]
    public void 調べられない場所を指す次元のリンクは一覧もIOになる(string linked)
    {
        WithTempWorld(root =>
        {
            string body = Path.Combine(root, "world");
            MakeDataWorld(body);
            string locked = Path.Combine(root, "locked");
            string target = Path.Combine(locked, "target");
            string link = Path.Combine(body, "dimensions", linked.Replace('/', Path.DirectorySeparatorChar));
            System.IO.Directory.CreateDirectory(Path.Combine(target, "region"));

            // リンクに置き換える場所は、いったん消す
            if (System.IO.Directory.Exists(link))
            {
                System.IO.Directory.Delete(link, recursive: true);
            }

            System.IO.Directory.CreateDirectory(Path.GetDirectoryName(link)!);

            // リンクを作れない環境では確かめられない
            if (!LinkDirectory(link, target))
            {
                return;
            }

            using MinecraftWorld world = MinecraftWorld.Open(body);

            AssertIoWithMode(locked, UnixFileMode.None, () => world.DimensionIds().ToArray());
        });
    }

    [Fact]
    public void 何段もたどる先が調べられないリンクも一覧はIOになる()
    {
        WithTempWorld(root =>
        {
            string body = Path.Combine(root, "world");
            WriteLevel(body);
            // dimensions/ns -> ../../links/hop/../locked/dim、hop -> ../a/b
            // 実際の先はa/locked/dimで、文字列の上で".."を縮めると無い場所になる
            string locked = Path.Combine(body, "a", "locked");
            System.IO.Directory.CreateDirectory(Path.Combine(locked, "dim", "x", "region"));
            System.IO.Directory.CreateDirectory(Path.Combine(body, "a", "b"));
            System.IO.Directory.CreateDirectory(Path.Combine(body, "links"));
            System.IO.Directory.CreateDirectory(Path.Combine(body, "dimensions"));

            // リンクを作れない環境では確かめられない
            if (!LinkDirectory(Path.Combine(body, "links", "hop"), Path.Combine("..", "a", "b"))
                || !LinkDirectory(
                    Path.Combine(body, "dimensions", "ns"),
                    Path.Combine("..", "links", "hop", "..", "locked", "dim")))
            {
                return;
            }

            using MinecraftWorld world = MinecraftWorld.Open(body);

            // Windowsはリンク先の".."を文字列の上で縮めるので、権限を変えて確かめるのはほかの環境だけ
            AssertIoWithMode(locked, UnixFileMode.None, () => world.DimensionIds().ToArray());
        });
    }

    [Fact]
    public void 大文字小文字を変えて上の階層を指すリンクもたどらない()
    {
        WithTempWorld(root =>
        {
            string body = Path.Combine(root, "world");
            WriteLevel(body);
            string space = Path.Combine(body, "dimensions", "ns");
            System.IO.Directory.CreateDirectory(Path.Combine(space, "real", "region"));
            System.IO.Directory.CreateDirectory(Path.Combine(space, "a", "b", "region"));

            // 大文字小文字を区別する環境では、リンク先の無いリンクになる
            if (!LinkDirectory(Path.Combine(space, "loop"), Path.Combine("..", "NS"))
                || !LinkDirectory(Path.Combine(space, "all"), Path.Combine("..", "..", "DIMENSIONS"))
                || !LinkDirectory(Path.Combine(space, "up"), Path.Combine("..", "..", "..", "WORLD")))
            {
                return;
            }

            using MinecraftWorld world = MinecraftWorld.Open(body);

            Assert.Equal(new[] { "ns:a/b", "ns:real" }, world.DimensionIds().ToArray());
            Assert.Null(world.Dimension("ns:loop/real"));
            Assert.Null(world.Dimension("ns:all/ns/real"));
            Assert.Null(world.Dimension("ns:up/dimensions/ns/real"));
        });
    }

    [Theory]
    [InlineData("ns:..")]
    [InlineData("ns:.")]
    [InlineData("ns:real/")]
    [InlineData("ns:/real")]
    [InlineData("ns:real//x")]
    [InlineData("ns:real/../real")]
    [InlineData("my:")]
    [InlineData(":real")]
    [InlineData("..:real")]
    [InlineData("a/b:real")]
    public void 空や点の部分を含むIDは調べる前に無いものとする(string id)
    {
        WithTempWorld(root =>
        {
            MakeDataWorld(root);
            string dimensions = Path.Combine(root, "dimensions");
            using MinecraftWorld world = MinecraftWorld.Open(root);

            Assert.Null(world.Dimension(id));

            // 権限による制限が効かない環境では確かめられない
            if (OperatingSystem.IsWindows() || Environment.IsPrivilegedProcess)
            {
                return;
            }

            UnixFileMode original = File.GetUnixFileMode(dimensions);
            File.SetUnixFileMode(dimensions, UnixFileMode.None);

            try
            {
                Assert.Null(world.Dimension(id));
            }
            finally
            {
                File.SetUnixFileMode(dimensions, original);
            }
        });
    }

    // ------------------------------------------------------------------
    // 長すぎる名前
    // ------------------------------------------------------------------

    /// <summary>26.2までの形式の、石だけのチャンク</summary>
    private static NbtCompound OldChunkNbt()
    {
        NbtCompound root = ChunkNbt(0, 0, 3955);
        NbtCompound stone = new NbtCompound();
        stone.SetString("Name", "minecraft:stone");
        ((NbtCompound)root.GetList("sections")[0]).GetCompound("block_states").Set("palette", CompoundList(stone));
        return root;
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void 長すぎる名前やプロパティはその場でINVALID_ARGUMENTにする(bool oldFormat)
    {
        WithTempWorld(root =>
        {
            WriteLevel(root);
            NbtCompound nbt = ChunkNbt(0, 0);

            // 26.2までの形式は、パレットの形が違う
            if (oldFormat)
            {
                nbt = OldChunkNbt();
            }

            WriteChunk(root, 0, 0, nbt);
            using MinecraftWorld world = OpenWritable(root);
            Dimension dimension = world.Dimension("overworld")!;
            Chunk chunk = dimension.Chunk(0, 0)!;

            // MUTF-8で65535バイトを超える文字列
            string name = "minecraft:" + new string('a', 70000);
            string wide = new string('あ', 22000);
            BlockState plain = Block("minecraft:dirt");
            BlockState[] states =
            {
                new BlockState(name),
                plain.With(new string('k', 65536), "v"),
                plain.With(wide, "v"),
                plain.With("k", new string('v', 65536)),
            };

            // どれもチャンクを変えずに失敗する
            foreach (BlockState state in states)
            {
                Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => dimension.SetBlock(1, 0, 1, state)));
            }

            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => dimension.SetBiome(1, 0, 1, name)));
            Assert.False(chunk.IsModified);
            Assert.Single(chunk.Section(0)!.BlockStates!.Palette);
            Assert.Single(chunk.Section(0)!.Biomes!.Palette);

            // 65535バイトちょうどは置ける
            BlockState longest = plain.With(new string('k', 65535), new string('v', 65535));
            dimension.SetBlock(1, 0, 1, longest);
            dimension.Flush();
            Assert.Equal(longest, SavedBlock(OverworldRegion(root), 0, 0, 1, 0, 1));
        });
    }

    // ------------------------------------------------------------------
    // 座標の桁あふれ
    // ------------------------------------------------------------------

    [Theory]
    // 16倍してintで計算すると、int.MinValue+1になる
    [InlineData(134217728, int.MinValue + 1)]
    // 16倍してintで計算すると、2147483633になる
    [InlineData(-134217729, 2147483633)]
    public void ブロック座標がintを超えるチャンクでほかの位置の付随データを消さない(int chunk, int wrapped)
    {
        NbtCompound nbt = ChunkNbt(chunk, chunk);
        nbt.Set("block_entities", CompoundList(PositionEntry("minecraft:chest", wrapped, 0, wrapped)));
        Chunk loaded = Chunk.FromNbt(nbt);

        loaded.SetBlock(1, 0, 1, "minecraft:dirt");

        Assert.Single(loaded.Raw.GetList("block_entities"));
    }

    [Fact]
    public void ブロック座標がintに収まるチャンクの端の付随データは消す()
    {
        NbtCompound nbt = ChunkNbt(-134217728, -134217728);
        nbt.Set("block_entities", CompoundList(PositionEntry("minecraft:chest", int.MinValue + 1, 0, int.MinValue + 1)));
        Chunk loaded = Chunk.FromNbt(nbt);

        loaded.SetBlock(1, 0, 1, "minecraft:dirt");

        Assert.Empty(loaded.Raw.GetList("block_entities"));
    }

    // ------------------------------------------------------------------
    // 要素数
    // ------------------------------------------------------------------

    /// <summary>パレットだけを持つコンテナのNBT</summary>
    private static NbtCompound SingleValueNbt()
    {
        NbtCompound nbt = new NbtCompound();
        nbt.Set("palette", StringList("minecraft:stone"));
        return nbt;
    }

    [Theory]
    [InlineData(-1)]
    [InlineData(int.MinValue)]
    public void 負の要素数はINVALID_ARGUMENT(int count)
    {
        NbtString stone = new NbtString("minecraft:stone");
        NbtCompound withData = SingleValueNbt();
        withData.SetLongArray("data", Array.Empty<long>());

        Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => BitStorage.Create(4, count)));
        Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => BitStorage.LongCount(4, count)));
        Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => BitStorage.FromLongs(Array.Empty<long>(), 4, count)));
        Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => PalettedContainer.Filled(stone, count, 4)));
        Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => PalettedContainer.FromNbt(SingleValueNbt(), count, 4)));
        Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => PalettedContainer.FromNbt(withData, count, 4)));
        // 引数の誤りは、NBTの中身より先に調べる
        Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => PalettedContainer.FromNbt(new NbtCompound(), count, 4)));
    }

    [Fact]
    public void 要素数0のコンテナは作れる()
    {
        PalettedContainer empty = PalettedContainer.Filled(new NbtString("minecraft:stone"), 0, 4);

        Assert.Equal(0, empty.EntryCount);
        Assert.Equal(0, PalettedContainer.FromNbt(SingleValueNbt(), 0, 4).EntryCount);
        Assert.Empty(BitStorage.Create(4, 0).ToLongs());
    }

    /// <summary>配列を確保できないものとして処理する
    /// 大きなメモリを実際には使わない</summary>
    private static void WithoutMemory(Action body)
    {
        BitStorage.AllocatorForTests = _ => throw new OutOfMemoryException();

        try
        {
            body();
        }
        finally
        {
            BitStorage.AllocatorForTests = null;
        }
    }

    [Fact]
    public void 配列を確保できなければINVALID_ARGUMENT()
    {
        NbtString stone = new NbtString("minecraft:stone");
        NbtString dirt = new NbtString("minecraft:dirt");
        NbtCompound two = new NbtCompound();
        two.Set("palette", StringList("minecraft:stone", "minecraft:dirt"));
        two.SetLongArray("data", new long[4]);
        BitStorage existing = BitStorage.Create(4, 64);
        PalettedContainer filled = PalettedContainer.Filled(stone, int.MaxValue, 4);
        PalettedContainer single = PalettedContainer.FromNbt(SingleValueNbt(), int.MaxValue, 4);

        WithoutMemory(() =>
        {
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => BitStorage.Create(31, int.MaxValue)));
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => existing.Resize(5)));
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => PalettedContainer.FromNbt(two, 64, 4)));
            // 寛容モードの詰め直しでも同じ
            Assert.Equal(
                ErrorCode.InvalidArgument,
                CodeOf(() => BitStorage.FromLongs(new long[4], 4, 64, lenient: true).Resize(5)));
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => filled.Set(0, dirt)));
            Assert.Equal(ErrorCode.InvalidArgument, CodeOf(() => single.Set(0, dirt)));
        });

        // 失敗したコンテナは、元のまま使える
        Assert.Equal(new NbtTag[] { stone }, filled.Palette);
        Assert.Equal(0, filled.BitsPerEntry);
        Assert.False(filled.IsModified);
        Assert.Equal(new NbtTag[] { stone }, single.Palette);
    }

    // ------------------------------------------------------------------
    // 渡したタグの複製
    // ------------------------------------------------------------------

    /// <summary>ブロックのパレットの要素</summary>
    private static NbtCompound Entry(string id)
    {
        NbtCompound entry = new NbtCompound();
        entry.SetString("id", id);
        return entry;
    }

    [Fact]
    public void filledとfillとsetに渡したタグを書き換えてもコンテナは変わらない()
    {
        NbtCompound first = Entry("minecraft:stone");
        NbtCompound second = Entry("minecraft:dirt");
        NbtCompound third = Entry("minecraft:glass");
        PalettedContainer container = PalettedContainer.Filled(first, 4096, 4);
        first.SetString("id", "minecraft:changed");
        container.Set(0, second);
        second.SetString("id", "minecraft:changed");

        Assert.Equal(Entry("minecraft:dirt"), container.Get(0));
        Assert.Equal(Entry("minecraft:stone"), container.Get(1));

        container.Fill(third);
        third.SetString("id", "minecraft:changed");

        Assert.Equal(Entry("minecraft:glass"), container.Get(0));
        Assert.Equal(new NbtTag[] { Entry("minecraft:glass") }, container.Palette);
    }

    [Fact]
    public void パレットにある値を渡しても要素は入れ替えない()
    {
        PalettedContainer container = PalettedContainer.Filled(Entry("minecraft:stone"), 4096, 4);
        container.Set(0, Entry("minecraft:dirt"));
        NbtTag stone = container.Palette[0];
        NbtTag dirt = container.Palette[1];

        container.Set(1, Entry("minecraft:dirt"));
        container.Set(2, container.Get(0));

        Assert.Same(stone, container.Palette[0]);
        Assert.Same(dirt, container.Palette[1]);
        Assert.Equal(2, container.Palette.Count);

        container.Fill(Entry("minecraft:dirt"));

        Assert.Same(dirt, Assert.Single(container.Palette));
        Assert.True(container.IsModified);
    }
}
