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
    public void save_chunkは書いたチャンクをキャッシュに置く()
    {
        WithTempWorld(root =>
        {
            MakeWorld(root, (0, 0));

            using (MinecraftWorld world = OpenWritable(root))
            {
                Dimension dimension = world.Dimension("overworld")!;
                Assert.Equal(Block("minecraft:stone"), dimension.GetBlock(1, 0, 1));
                Chunk other = Chunk.FromNbt(dimension.RegionFolder!.ReadChunk(0, 0)!);
                other.SetBlock(1, 0, 1, "minecraft:dirt");

                dimension.SaveChunk(other);

                Assert.False(other.IsModified);
                Assert.Same(other, dimension.Chunk(0, 0));
                Assert.Equal(Block("minecraft:dirt"), dimension.GetBlock(1, 0, 1));
                dimension.SetBlock(2, 0, 2, "minecraft:glass");
            }

            using MinecraftWorld reopened = MinecraftWorld.Open(root);
            Dimension after = reopened.Dimension("overworld")!;
            Assert.Equal(Block("minecraft:dirt"), after.GetBlock(1, 0, 1));
            Assert.Equal(Block("minecraft:glass"), after.GetBlock(2, 0, 2));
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
                dimension.SaveChunk(chunk);

                Assert.Same(chunk, dimension.Chunk(5, 0));
                // 元の位置はディスクから読み直す
                Assert.NotSame(chunk, dimension.Chunk(0, 0));
                chunk.SetBlock(1, 0, 1, "minecraft:dirt");
            }

            Assert.Equal(untouched, ReadSlot(root, 0, 0));
            Chunk saved = Chunk.FromNbt(ReadSlot(root, 5, 0));
            Assert.Equal(5, saved.X);
            Assert.Equal(Block("minecraft:dirt"), saved.GetBlock(1, 0, 1));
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
    public void 寛容モードで幅が1つに決まらなければMALFORMED_DATA()
    {
        NbtCompound nbt = new NbtCompound();
        nbt.SetLongArray("data", new long[4]);
        nbt.Set("palette", StringList(
            "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"));

        Assert.Equal(ErrorCode.MalformedData, CodeOf(() => PalettedContainer.FromNbt(nbt, 64, 1, true)));

        // BitStorageだけで読むときは、長さに合う幅が3と4の2つあるので決まらない
        Assert.Equal(ErrorCode.MalformedData, CodeOf(() => BitStorage.FromLongs(new long[4], 2, 64, true)));

        // 長さが指定の幅と合っていれば、その幅で読む
        Assert.Equal(4, BitStorage.FromLongs(new long[4], 4, 64, true).BitsPerEntry);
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
}
