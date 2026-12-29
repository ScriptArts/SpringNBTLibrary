package io.github.scriptarts.springnbt.world;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotSame;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.anvil.RegionFile;
import io.github.scriptarts.springnbt.anvil.RegionFileMode;
import io.github.scriptarts.springnbt.nbt.NamedTag;
import io.github.scriptarts.springnbt.nbt.NbtCompound;
import io.github.scriptarts.springnbt.nbt.NbtFloat;
import io.github.scriptarts.springnbt.nbt.NbtInt;
import io.github.scriptarts.springnbt.nbt.NbtIntArray;
import io.github.scriptarts.springnbt.nbt.NbtIo;
import io.github.scriptarts.springnbt.nbt.NbtList;
import io.github.scriptarts.springnbt.nbt.NbtString;
import io.github.scriptarts.springnbt.nbt.NbtTag;
import io.github.scriptarts.springnbt.nbt.TagType;
import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.channels.FileChannel;
import java.nio.channels.FileLock;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.DisabledOnOs;
import org.junit.jupiter.api.condition.OS;
import org.junit.jupiter.api.function.Executable;
import org.junit.jupiter.api.io.TempDir;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;

/**
 * ワールドとチャンクの、データを失わないための振る舞い
 *
 * <p>他言語版と同じ検証項目を持つ
 */
class WorldBehaviorTest {

    @TempDir
    private Path work;

    private static BlockState block(String text) {
        return BlockState.parse(text);
    }

    private static NbtList stringList(String... values) {
        NbtList result = new NbtList(TagType.STRING);

        // 渡された順に積む
        for (String value : values) {
            result.add(new NbtString(value));
        }

        return result;
    }

    private static NbtCompound positionEntry(String id, int x, int y, int z) {
        NbtCompound entry = new NbtCompound();
        entry.setString("id", id);
        entry.setInt("x", x);
        entry.setInt("y", y);
        entry.setInt("z", z);
        return entry;
    }

    private static NbtList compoundList(NbtCompound... entries) {
        NbtList result = new NbtList(TagType.COMPOUND);

        // 渡された順に積む
        for (NbtCompound entry : entries) {
            result.add(entry);
        }

        return result;
    }

    private static NbtCompound firstOf(NbtList list) {
        return (NbtCompound) list.get(0);
    }

    /**
     * Y=0のセクション1つを持つ26.3のチャンクを作る
     * ブロックはすべて石、バイオームは平原
     */
    private static NbtCompound chunkNbt(int chunkX, int chunkZ, int dataVersion) {
        NbtCompound blockStates = new NbtCompound();
        blockStates.set("palette", stringList("minecraft:stone"));
        NbtCompound biomes = new NbtCompound();
        biomes.set("palette", stringList("minecraft:plains"));

        NbtCompound section = new NbtCompound();
        section.setByte("Y", (byte) 0);
        section.set("block_states", blockStates);
        section.set("biomes", biomes);

        NbtCompound root = new NbtCompound();
        root.setInt("DataVersion", dataVersion);
        root.setInt("xPos", chunkX);
        root.setInt("zPos", chunkZ);
        root.setInt("yPos", 0);
        root.setString("Status", "minecraft:full");
        root.set("sections", compoundList(section));
        return root;
    }

    private static NbtCompound chunkNbt(int chunkX, int chunkZ) {
        return chunkNbt(chunkX, chunkZ, 5023);
    }

    private void writeLevel(int dataVersion, Map<String, NbtTag> extra) throws IOException {
        NbtCompound data = new NbtCompound();
        data.setInt("DataVersion", dataVersion);

        // 追加の項目を足す
        for (Map.Entry<String, NbtTag> entry : extra.entrySet()) {
            data.set(entry.getKey(), entry.getValue());
        }

        NbtCompound root = new NbtCompound();
        root.set("Data", data);
        NbtIo.writeFile(work.resolve("level.dat"), new NamedTag("", root), null);
    }

    private Path overworldRegion() {
        return work.resolve("dimensions/minecraft/overworld/region");
    }

    private Path regionPath(int slotX, int slotZ) {
        return overworldRegion().resolve("r." + (slotX >> 5) + "." + (slotZ >> 5) + ".mca");
    }

    private void writeChunk(int slotX, int slotZ, NbtCompound nbt) throws IOException {
        Files.createDirectories(overworldRegion());

        try (RegionFile file = RegionFile.open(regionPath(slotX, slotZ), RegionFileMode.READ_WRITE)) {
            file.writeChunk(slotX, slotZ, nbt);
        }
    }

    private NbtCompound readSlot(int slotX, int slotZ) {
        try (RegionFile file = RegionFile.open(regionPath(slotX, slotZ), RegionFileMode.READ_ONLY)) {
            return file.readChunk(slotX, slotZ);
        }
    }

    private void makeWorld(int[]... chunks) throws IOException {
        writeLevel(5023, Map.of());

        // 指定の位置にチャンクを置く
        for (int[] slot : chunks) {
            writeChunk(slot[0], slot[1], chunkNbt(slot[0], slot[1]));
        }
    }

    private MinecraftWorld openWritable() {
        WorldOpenOptions options = new WorldOpenOptions()
                .setWritable(true)
                .setChunkRead(new ChunkReadOptions().setOnVersionMismatch(VersionMismatchAction.IGNORE));
        return MinecraftWorld.open(work, options);
    }

    private static ErrorCode codeOf(Executable action) {
        return assertThrows(SpringNbtException.class, action).code();
    }

    // ------------------------------------------------------------------
    // ブロックを置き換えたときの付随データ
    // ------------------------------------------------------------------

    @Test
    void 同じ種類のブロックの状態を変えても付随データは残る() {
        Chunk chunk = Chunk.fromNbt(chunkNbt(0, 0), null);
        chunk.setBlock(1, 2, 3, "minecraft:chest[facing=north]");
        chunk.raw().set("block_entities", compoundList(positionEntry("minecraft:chest", 1, 2, 3)));
        chunk.raw().set("block_ticks", compoundList(positionEntry("minecraft:chest", 1, 2, 3)));
        chunk.raw().set("fluid_ticks", compoundList(positionEntry("minecraft:water", 1, 2, 3)));
        chunk.setIsModified(false);

        chunk.setBlock(1, 2, 3, "minecraft:chest[facing=east]");

        assertTrue(chunk.isModified());
        assertEquals(block("minecraft:chest[facing=east]"), chunk.getBlock(1, 2, 3));
        assertEquals(1, chunk.raw().getList("block_entities").size());
        assertEquals(1, chunk.raw().getList("block_ticks").size());
        assertEquals(1, chunk.raw().getList("fluid_ticks").size());

        // 別の種類へ置き換えれば取り除く
        chunk.setBlock(1, 2, 3, "minecraft:dirt");
        assertEquals(0, chunk.raw().getList("block_entities").size());
        assertEquals(0, chunk.raw().getList("block_ticks").size());
        assertEquals(0, chunk.raw().getList("fluid_ticks").size());
    }

    @Test
    void 座標がIntでない付随データは触らずに残す() {
        NbtCompound nbt = chunkNbt(0, 0);
        NbtCompound shortY = positionEntry("minecraft:sign", 1, 2, 3);
        shortY.setShort("y", (short) 2);
        NbtCompound noZ = new NbtCompound();
        noZ.setString("id", "minecraft:barrel");
        noZ.setInt("x", 1);
        noZ.setInt("y", 2);
        nbt.set("block_entities", compoundList(shortY, positionEntry("minecraft:chest", 1, 2, 3), noZ));
        Chunk chunk = Chunk.fromNbt(nbt, null);

        chunk.setBlock(1, 2, 3, "minecraft:dirt");

        assertTrue(chunk.isModified());
        List<String> remaining = new ArrayList<>();

        // 残った要素のidを順に集める
        for (NbtTag entry : chunk.raw().getList("block_entities")) {
            remaining.add(((NbtCompound) entry).getString("id"));
        }

        assertEquals(List.of("minecraft:sign", "minecraft:barrel"), remaining);
    }

    @Test
    void 付随データがリストでなければチャンクを変えない() {
        NbtCompound nbt = chunkNbt(0, 0);
        nbt.setInt("block_entities", 1);
        Chunk chunk = Chunk.fromNbt(nbt, null);

        ErrorCode code = codeOf(() -> chunk.setBlock(1, 2, 3, "minecraft:dirt"));

        assertEquals(ErrorCode.UNEXPECTED_TAG_TYPE, code);
        assertEquals(block("minecraft:stone"), chunk.getBlock(1, 2, 3));
        assertFalse(chunk.isModified());
    }

    // ------------------------------------------------------------------
    // 変更の検出
    // ------------------------------------------------------------------

    @Test
    void コンテナを直接書き換えると変更とみなす() {
        Chunk chunk = Chunk.fromNbt(chunkNbt(0, 0), null);
        PalettedContainer blocks = chunk.section(0).blockStates();
        assertFalse(chunk.isModified());

        // 同じ値を書くだけなら中身は変わらない
        blocks.fill(new NbtString("minecraft:stone"));
        blocks.set(5, new NbtString("minecraft:stone"));
        assertFalse(chunk.isModified());

        blocks.set(5, new NbtString("minecraft:dirt"));
        assertTrue(chunk.isModified());

        chunk.setIsModified(false);
        assertFalse(chunk.isModified());

        blocks.set(5, new NbtString("minecraft:dirt"));
        assertFalse(chunk.isModified());

        blocks.fill(new NbtString("minecraft:glass"));
        assertTrue(chunk.isModified());

        chunk.setIsModified(false);
        chunk.section(0).biomes().fill(new NbtString("minecraft:desert"));
        assertTrue(chunk.isModified());
    }

    @Test
    void compactで要素が減ると変更とみなす() {
        Chunk chunk = Chunk.fromNbt(chunkNbt(0, 0), null);
        PalettedContainer blocks = chunk.section(0).blockStates();
        blocks.set(0, new NbtString("minecraft:dirt"));
        blocks.set(0, new NbtString("minecraft:stone"));
        chunk.setIsModified(false);

        chunk.compact();
        assertTrue(chunk.isModified());
        assertEquals(1, blocks.palette().size());

        // 捨てる要素が無ければ変わらない
        chunk.setIsModified(false);
        chunk.compact();
        assertFalse(chunk.isModified());
    }

    @Test
    void コンテナを直接書き換えた内容はflushで保存される() throws IOException {
        makeWorld(new int[] {0, 0});

        try (MinecraftWorld world = openWritable()) {
            Chunk chunk = world.dimension("overworld").chunk(0, 0);
            chunk.section(0).blockStates().fill(new NbtString("minecraft:glass"));
        }

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            assertEquals(block("minecraft:glass"), world.dimension("overworld").getBlock(0, 0, 0));
        }
    }

    // ------------------------------------------------------------------
    // 書き戻しとチャンクのキャッシュ
    // ------------------------------------------------------------------

    @Test
    void save_chunkは書いたチャンクをキャッシュに置く() throws IOException {
        makeWorld(new int[] {0, 0});

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            assertEquals(block("minecraft:stone"), dimension.getBlock(1, 0, 1));
            Chunk other = Chunk.fromNbt(dimension.regionFolder().readChunk(0, 0), null);
            other.setBlock(1, 0, 1, "minecraft:dirt");

            dimension.saveChunk(other);

            assertFalse(other.isModified());
            assertSame(other, dimension.chunk(0, 0));
            assertEquals(block("minecraft:dirt"), dimension.getBlock(1, 0, 1));
            dimension.setBlock(2, 0, 2, "minecraft:glass");
        }

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            Dimension dimension = world.dimension("overworld");
            assertEquals(block("minecraft:dirt"), dimension.getBlock(1, 0, 1));
            assertEquals(block("minecraft:glass"), dimension.getBlock(2, 0, 2));
        }
    }

    @Test
    void 未保存の変更がある位置へ別のチャンクをsave_chunkするとINVALID_ARGUMENT() throws IOException {
        makeWorld(new int[] {0, 0});

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            dimension.setBlock(1, 0, 1, "minecraft:dirt");
            Chunk other = Chunk.fromNbt(dimension.regionFolder().readChunk(0, 0), null);
            other.setBlock(2, 0, 2, "minecraft:glass");

            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> dimension.saveChunk(other)));
            assertEquals(block("minecraft:stone"), dimension.getBlock(2, 0, 2));

            // キャッシュにあるチャンク自身は書ける
            dimension.saveChunk(dimension.chunk(0, 0));
            dimension.saveChunk(other);
        }

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            assertEquals(block("minecraft:glass"), world.dimension("overworld").getBlock(2, 0, 2));
        }
    }

    @Test
    void flushはxPosとzPosでなく読んだ位置へ書き戻す() throws IOException {
        makeWorld(new int[] {1, 0});
        writeChunk(0, 0, chunkNbt(1, 0));
        NbtCompound untouched = readSlot(1, 0);

        try (MinecraftWorld world = openWritable()) {
            world.dimension("overworld").setBlock(1, 0, 1, "minecraft:dirt");
        }

        assertEquals(untouched, readSlot(1, 0));
        assertEquals(block("minecraft:dirt"), Chunk.fromNbt(readSlot(0, 0), null).getBlock(1, 0, 1));
    }

    @Test
    void 読んだチャンクのsave_chunkも読んだ位置へ書く() throws IOException {
        makeWorld(new int[] {1, 0});
        writeChunk(0, 0, chunkNbt(1, 0));
        NbtCompound untouched = readSlot(1, 0);

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            Chunk chunk = dimension.chunk(0, 0);
            chunk.setBlock(1, 0, 1, "minecraft:dirt");
            dimension.saveChunk(chunk);
        }

        assertEquals(untouched, readSlot(1, 0));
        assertEquals(block("minecraft:dirt"), Chunk.fromNbt(readSlot(0, 0), null).getBlock(1, 0, 1));
    }

    @Test
    void 読んだあとにxPosを書き換えたチャンクのsave_chunkは書き換えた位置へ書く() throws IOException {
        makeWorld(new int[] {0, 0});
        NbtCompound untouched = readSlot(0, 0);

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            Chunk chunk = dimension.chunk(0, 0);
            chunk.raw().setInt("xPos", 5);
            dimension.saveChunk(chunk);

            assertSame(chunk, dimension.chunk(5, 0));
            // 元の位置はディスクから読み直す
            assertNotSame(chunk, dimension.chunk(0, 0));
            chunk.setBlock(1, 0, 1, "minecraft:dirt");
        }

        assertEquals(untouched, readSlot(0, 0));
        Chunk saved = Chunk.fromNbt(readSlot(5, 0), null);
        assertEquals(5, saved.x());
        assertEquals(block("minecraft:dirt"), saved.getBlock(1, 0, 1));
    }

    @Test
    void flushに失敗しても変更は残りやり直せば書ける() throws IOException {
        writeLevel(5023, Map.of());

        // 32個のチャンクを置く
        for (int x = 0; x < 32; x++) {
            writeChunk(x, 0, chunkNbt(x, 0));
        }

        // 1.13より前のチャンクは、書き戻そうとすると必ず失敗する
        writeChunk(40, 0, chunkNbt(40, 0, 1400));

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");

            // すべてのチャンクを書き換える
            for (int x = 0; x < 32; x++) {
                dimension.setBlock(x * 16, 0, 0, "minecraft:dirt");
            }

            Chunk old = dimension.chunk(40, 0);
            old.setIsModified(true);
            assertEquals(ErrorCode.UNSUPPORTED_DATA_VERSION, codeOf(dimension::flush));

            old.setIsModified(false);
            dimension.flush();
        }

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            Dimension dimension = world.dimension("overworld");

            // すべてのチャンクの編集が残っていることを確かめる
            for (int x = 0; x < 32; x++) {
                assertEquals(block("minecraft:dirt"), dimension.getBlock(x * 16, 0, 0));
            }
        }
    }

    @Test
    void 閉じた次元は取り直すと使える() throws IOException {
        makeWorld(new int[] {0, 0});

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            Dimension first = world.dimension("overworld");

            try (Dimension dimension = first) {
                assertEquals(block("minecraft:stone"), dimension.getBlock(0, 0, 0));
            }

            Dimension again = world.dimension("overworld");
            assertNotSame(first, again);
            assertEquals(block("minecraft:stone"), again.getBlock(0, 0, 0));
        }
    }

    // ------------------------------------------------------------------
    // 書き出したNBTは元と独立している
    // ------------------------------------------------------------------

    @Test
    void to_nbtから作ったコンテナは元と独立している() {
        PalettedContainer original = PalettedContainer.filled(new NbtString("minecraft:air"), 4096, 4);
        original.set(0, new NbtString("minecraft:stone"));
        PalettedContainer copy = PalettedContainer.fromNbt(original.toNbt(), 4096, 4, false);

        copy.set(7, new NbtString("minecraft:stone"));
        copy.set(5, new NbtString("minecraft:dirt"));

        assertEquals(new NbtString("minecraft:air"), original.get(7));
        assertEquals(new NbtString("minecraft:air"), original.get(5));
    }

    @Test
    void from_nbtに渡した配列を書き換えてもコンテナは変わらない() {
        PalettedContainer source = PalettedContainer.filled(new NbtString("minecraft:air"), 4096, 4);
        source.set(0, new NbtString("minecraft:stone"));
        NbtCompound nbt = source.toNbt();
        PalettedContainer container = PalettedContainer.fromNbt(nbt, 4096, 4, false);

        nbt.getLongArray("data")[0] = 0;

        assertEquals(new NbtString("minecraft:stone"), container.get(0));
    }

    @Test
    void チャンクを書き換えても読み込みに使った配列は変わらない() {
        NbtCompound nbt = chunkNbt(0, 0);
        NbtCompound blockStates = firstOf(nbt.getList("sections")).getCompound("block_states");
        blockStates.setLongArray("data", new long[256]);
        blockStates.set("palette", stringList("minecraft:stone", "minecraft:dirt"));
        long[] source = blockStates.getLongArray("data");
        Chunk chunk = Chunk.fromNbt(nbt, null);

        chunk.setBlock(0, 0, 0, "minecraft:dirt");

        assertEquals(block("minecraft:dirt"), chunk.getBlock(0, 0, 0));
        assertEquals(0L, source[0]);
    }

    @Test
    void チャンクとセクションのto_nbtは元と何も共有しない() {
        NbtCompound nbt = chunkNbt(0, 0);
        nbt.set("block_entities", compoundList(positionEntry("minecraft:chest", 1, 2, 3)));
        Chunk chunk = Chunk.fromNbt(nbt, null);
        chunk.setBlock(0, 0, 0, "minecraft:glass");

        NbtCompound written = chunk.toNbt(null);
        written.setInt("xPos", 99);
        firstOf(written.getList("block_entities")).setInt("x", 99);
        firstOf(written.getList("sections")).getCompound("block_states").getLongArray("data")[0] = 0;

        NbtCompound section = chunk.section(0).toNbt();
        section.setByte("Y", (byte) 9);
        section.getCompound("block_states").getLongArray("data")[0] = 0;

        assertEquals(0, chunk.x());
        assertEquals(1, firstOf(chunk.raw().getList("block_entities")).getInt("x"));
        assertEquals((byte) 0, chunk.section(0).raw().getByte("Y"));
        assertEquals(block("minecraft:glass"), chunk.getBlock(0, 0, 0));

        Chunk duplicate = Chunk.fromNbt(chunk.toNbt(null), null);
        duplicate.setBlock(1, 2, 3, "minecraft:dirt");
        assertEquals(block("minecraft:stone"), chunk.getBlock(1, 2, 3));
        assertEquals(1, chunk.raw().getList("block_entities").size());
    }

    // ------------------------------------------------------------------
    // session.lock
    // ------------------------------------------------------------------

    @Test
    @DisabledOnOs(OS.WINDOWS)
    void レコードロックで持たれていると書き込みで開けない() throws Exception {
        makeWorld(new int[] {0, 0});
        Path lockPath = work.resolve("session.lock");
        Files.writeString(lockPath, "x");

        // Minecraftと同じPOSIXのレコードロックを、別のプロセスで持つ
        Process holder = new ProcessBuilder("python3", "-c",
                "import fcntl, sys\n"
                        + "handle = open(sys.argv[1], 'r+b')\n"
                        + "fcntl.lockf(handle.fileno(), fcntl.LOCK_EX)\n"
                        + "print('locked', flush=True)\n"
                        + "sys.stdin.read()\n",
                lockPath.toString())
                .start();

        try (BufferedReader output = new BufferedReader(
                new InputStreamReader(holder.getInputStream(), StandardCharsets.UTF_8))) {
            assertEquals("locked", output.readLine());
            WorldOpenOptions options = new WorldOpenOptions().setWritable(true);
            assertEquals(ErrorCode.IO, codeOf(() -> MinecraftWorld.open(work, options)));
        } finally {
            holder.getOutputStream().close();
            holder.waitFor();
        }

        // 解放されれば開ける
        MinecraftWorld.open(work, new WorldOpenOptions().setWritable(true)).close();
    }

    @Test
    void 同じプロセスがロックを持っていてもIO() throws IOException {
        makeWorld(new int[] {0, 0});
        Path lockPath = work.resolve("session.lock");
        Files.writeString(lockPath, "x");

        // Javaは同じプロセス内の重複したロックを例外にするので、それもIOとして返す
        try (FileChannel channel = FileChannel.open(lockPath, StandardOpenOption.WRITE);
                FileLock lock = channel.lock()) {
            WorldOpenOptions options = new WorldOpenOptions().setWritable(true);
            assertEquals(ErrorCode.IO, codeOf(() -> MinecraftWorld.open(work, options)));
        }
    }

    // ------------------------------------------------------------------
    // level.datと次元
    // ------------------------------------------------------------------

    @Test
    void 一つ目の構成でもData_spawnがあればそこから読む() throws IOException {
        NbtCompound spawn = new NbtCompound();
        spawn.set("pos", new NbtIntArray(new int[] {467, 4, -120}));
        spawn.setString("dimension", "minecraft:the_end");
        writeLevel(4671, Map.of("spawn", spawn));

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            assertArrayEquals(new int[] {467, 4, -120}, world.level().spawnPos());
            assertEquals("minecraft:the_end", world.level().spawnDimension());
        }
    }

    @Test
    void 次元はregionなどを持つフォルダを下までたどって探す() throws IOException {
        writeLevel(5023, Map.of());
        Path root = work.resolve("dimensions");

        for (String folder : List.of(
                "minecraft/overworld/region", "mypack/sub/dim/region", "mypack/a/region",
                "mypack/a/b/entities", "mypack/c/poi", "mypack/d/data",
                "mypack/a/region/nested/region", "mypack/empty")) {
            Files.createDirectories(root.resolve(folder));
        }

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            assertEquals(
                    List.of("minecraft:overworld", "mypack:a", "mypack:a/b", "mypack:c", "mypack:d",
                            "mypack:sub/dim"),
                    world.dimensionIds());
            assertEquals(root.resolve("mypack/sub/dim"), world.dimension("mypack:sub/dim").directory());
            assertNull(world.dimension("mypack:sub"));
            assertNull(world.dimension("mypack:empty"));
            assertNull(world.dimension("mypack:a/region/nested"));
            assertNull(world.dimension("minecraft:the_nether"));
        }
    }

    @Test
    void 上の階層を指すリンクはたどらない() throws IOException {
        Path body = work.resolve("world");
        Path space = body.resolve("dimensions/mypack");
        Files.createDirectories(space.resolve("a/region"));
        Files.createSymbolicLink(space.resolve("a/back"), space);

        // level.datはワールドのフォルダへ移す
        writeLevel(5023, Map.of());
        Files.move(work.resolve("level.dat"), body.resolve("level.dat"));

        // ワールドを開くパスとリンク先の綴りが違っても、同じフォルダとみなす
        Path alias = work.resolve("alias");
        Files.createSymbolicLink(alias, body);

        // dimensions/より上を指すリンクもたどらない
        Files.createSymbolicLink(space.resolve("world-link"), body);
        Files.createSymbolicLink(space.resolve("parent-link"), work);
        Files.createSymbolicLink(body.resolve("dimensions/self"), body.resolve("dimensions"));

        // たどると次元に見えるフォルダを、上の階層に置く
        Files.createDirectories(body.resolve("backup/region"));
        Files.createDirectories(work.resolve("neighbour/region"));

        try (MinecraftWorld world = MinecraftWorld.open(alias)) {
            assertEquals(List.of("mypack:a"), world.dimensionIds());
        }
    }

    @Test
    void player_idsは小文字のdatで終わる通常のファイルだけを返す() throws IOException {
        writeLevel(5023, Map.of());
        Path players = work.resolve("players/data");
        Files.createDirectories(players);
        NbtCompound player = new NbtCompound();
        player.setInt("Health", 20);
        NbtIo.writeFile(players.resolve("a.dat"), new NamedTag("", player), null);
        NbtIo.writeFile(players.resolve("x.DAT"), new NamedTag("", player), null);
        Files.createDirectories(players.resolve("dir.dat"));

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            assertEquals(List.of("a"), world.playerIds());
            assertNull(world.player("dir"));
        }
    }

    @Test
    void リンク先の無いリンクは通常のファイルとみなさない() throws IOException {
        writeLevel(5023, Map.of());
        Path players = work.resolve("players/data");
        Files.createDirectories(players);
        Path data = work.resolve("data/minecraft");
        Files.createDirectories(data);
        NbtCompound player = new NbtCompound();
        player.setInt("Health", 20);
        NbtIo.writeFile(players.resolve("a.dat"), new NamedTag("", player), null);
        Files.createSymbolicLink(players.resolve("link.dat"), players.resolve("a.dat"));
        Files.createSymbolicLink(players.resolve("gone.dat"), players.resolve("nowhere"));
        Files.createSymbolicLink(players.resolve("folder.dat"), players);
        Files.createSymbolicLink(data.resolve("gone.dat"), data.resolve("nowhere"));

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            assertEquals(List.of("a", "link"), world.playerIds());
            assertEquals(20, world.player("link").getInt("Health"));
            assertNull(world.player("gone"));
            assertNull(world.player("folder"));
            assertNull(world.dataFile("gone"));
        }
    }

    @Test
    void 閉じたワールドの呼び出しはINVALID_ARGUMENT() throws IOException {
        makeWorld(new int[] {0, 0});
        MinecraftWorld world = openWritable();
        Dimension dimension = world.dimension("overworld");
        world.close();

        List<Executable> actions = List.of(
                world::playerIds,
                () -> world.player("a"),
                world::dimensionIds,
                () -> world.dataFile("weather"),
                () -> world.dimension("overworld"),
                world::saveLevel,
                () -> dimension.dataFile("raids"),
                () -> dimension.chunk(0, 0));

        for (Executable action : actions) {
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(action));
        }
    }

    // ------------------------------------------------------------------
    // ビット幅と寛容な読み方
    // ------------------------------------------------------------------

    @Test
    void ビット幅が1から31の外ならINVALID_ARGUMENT() {
        NbtCompound container = new NbtCompound();
        container.set("palette", stringList("minecraft:air"));

        List<Executable> actions = List.of(
                () -> BitStorage.create(0, 16),
                () -> BitStorage.create(32, 16),
                () -> BitStorage.fromLongs(new long[0], 0, 16, false),
                () -> BitStorage.fromLongs(new long[0], 65, 16, false),
                () -> BitStorage.fromLongs(new long[16], 32, 16, false),
                () -> PalettedContainer.fromNbt(container, 64, 0, false),
                () -> PalettedContainer.fromNbt(container, 64, 32, false),
                () -> PalettedContainer.filled(new NbtString("minecraft:air"), 64, 0),
                () -> PalettedContainer.filled(new NbtString("minecraft:air"), 64, 32));

        for (Executable action : actions) {
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(action));
        }
    }

    @Test
    void 幅31を読み書きできる() {
        BitStorage storage = BitStorage.create(31, 4);
        storage.set(0, Integer.MAX_VALUE);
        storage.set(1, 1);
        storage.set(3, Integer.MAX_VALUE - 1);

        BitStorage reread = BitStorage.fromLongs(storage.toLongs(), 31, 4, false);

        assertArrayEquals(
                new int[] {Integer.MAX_VALUE, 1, 0, Integer.MAX_VALUE - 1},
                new int[] {reread.get(0), reread.get(1), reread.get(2), reread.get(3)});
    }

    @Test
    void 寛容モードは長さの合わないdataを本来の幅へ詰め直す() {
        BitStorage storage = BitStorage.create(5, 4096);
        storage.set(7, 1);
        NbtCompound nbt = new NbtCompound();
        nbt.setLongArray("data", storage.toLongs());
        nbt.set("palette", stringList("minecraft:air", "minecraft:stone"));

        PalettedContainer container = PalettedContainer.fromNbt(nbt, 4096, 4, true);
        assertEquals(4, container.bitsPerEntry());
        assertEquals(new NbtString("minecraft:stone"), container.get(7));
        container.set(0, new NbtString("minecraft:stone"));
        NbtCompound written = container.toNbt();

        assertEquals(256, written.getLongArray("data").length);
        PalettedContainer reread = PalettedContainer.fromNbt(written, 4096, 4, false);
        assertEquals(new NbtString("minecraft:stone"), reread.get(0));
        assertEquals(new NbtString("minecraft:stone"), reread.get(7));
        assertEquals(new NbtString("minecraft:air"), reread.get(8));
    }

    @ParameterizedTest
    @CsvSource({"4,2,minecraft:forest", "3,1,minecraft:desert"})
    void 寛容モードは添字がパレットに収まる幅を選ぶ(int bits, int indexOne, String expected) {
        BitStorage storage = BitStorage.create(bits, 64);
        storage.set(1, indexOne);
        NbtCompound nbt = new NbtCompound();
        nbt.setLongArray("data", storage.toLongs());
        nbt.set("palette", stringList(
                "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"));

        PalettedContainer container = PalettedContainer.fromNbt(nbt, 64, 1, true);

        assertEquals(2, container.bitsPerEntry());
        assertEquals(new NbtString("minecraft:plains"), container.get(0));
        assertEquals(new NbtString(expected), container.get(1));
    }

    @Test
    void 寛容モードで幅が1つに決まらなければMALFORMED_DATA() {
        NbtCompound nbt = new NbtCompound();
        nbt.setLongArray("data", new long[4]);
        nbt.set("palette", stringList(
                "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"));

        assertEquals(ErrorCode.MALFORMED_DATA,
                codeOf(() -> PalettedContainer.fromNbt(nbt, 64, 1, true)));

        // BitStorageだけで読むときは、長さに合う幅が3と4の2つあるので決まらない
        assertEquals(ErrorCode.MALFORMED_DATA,
                codeOf(() -> BitStorage.fromLongs(new long[4], 2, 64, true)));

        // 長さが指定の幅と合っていれば、その幅で読む
        assertEquals(4, BitStorage.fromLongs(new long[4], 4, 64, true).bitsPerEntry());
    }

    @Test
    void パレットの要素はタグの等値で比べる() {
        NbtList first = new NbtList(TagType.INT);
        first.add(new NbtInt(1));
        NbtList second = new NbtList(TagType.INT);
        second.add(new NbtInt(2));
        NbtCompound left = new NbtCompound();
        left.setIntArray("k", new int[] {1});
        NbtCompound right = new NbtCompound();
        right.setIntArray("k", new int[] {2});

        NbtTag[][] pairs = {
            {first, second},
            {new NbtFloat(0.0f), new NbtFloat(-0.0f)},
            {left, right},
        };

        for (NbtTag[] pair : pairs) {
            PalettedContainer container = PalettedContainer.filled(pair[0], 64, 1);
            container.set(0, pair[1]);

            assertEquals(2, container.palette().size());
            assertEquals(pair[1], container.get(0));
            assertEquals(pair[0], container.get(1));
        }
    }

    // ------------------------------------------------------------------
    // 座標の限界
    // ------------------------------------------------------------------

    @Test
    void 長さと体積は32bitを超える() {
        Cuboid box = Cuboid.of(Integer.MIN_VALUE, 0, 0, Integer.MAX_VALUE, 0, 0);

        assertEquals(4294967296L, box.sizeX());
        assertEquals(4294967296L, box.volume());
    }

    @Test
    void 体積が64bitに収まらなければINVALID_ARGUMENT() {
        Cuboid square = Cuboid.of(0, 0, 0, Integer.MAX_VALUE, Integer.MAX_VALUE, 0);
        Cuboid tooLarge = Cuboid.of(0, Integer.MIN_VALUE, 0, Integer.MAX_VALUE, Integer.MAX_VALUE, 0);
        Cuboid whole = Cuboid.of(Integer.MIN_VALUE, Integer.MIN_VALUE, Integer.MIN_VALUE,
                Integer.MAX_VALUE, Integer.MAX_VALUE, Integer.MAX_VALUE);

        assertEquals(4611686018427387904L, square.volume());
        assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(tooLarge::volume));
        assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(whole::volume));
    }

    @Test
    void positionsは座標の上限で終わる() {
        Cuboid box = Cuboid.of(Integer.MAX_VALUE - 1, Integer.MAX_VALUE, Integer.MAX_VALUE,
                Integer.MAX_VALUE, Integer.MAX_VALUE, Integer.MAX_VALUE);
        List<Integer> found = new ArrayList<>();

        for (BlockPos position : box.positions()) {
            found.add(position.x());

            // 終わらない場合に備えて打ち切る
            if (found.size() > 4) {
                break;
            }
        }

        assertEquals(List.of(Integer.MAX_VALUE - 1, Integer.MAX_VALUE), found);
    }
}
