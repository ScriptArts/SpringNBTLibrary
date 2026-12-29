package io.github.scriptarts.springnbt.world;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNotSame;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeFalse;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.SpecialFiles;
import io.github.scriptarts.springnbt.anvil.RegionFile;
import io.github.scriptarts.springnbt.anvil.RegionFileMode;
import io.github.scriptarts.springnbt.anvil.RegionFolder;
import io.github.scriptarts.springnbt.internal.SafeFiles;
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
import java.nio.file.AccessDeniedException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.nio.file.attribute.PosixFilePermission;
import java.nio.file.attribute.PosixFilePermissions;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.IntFunction;
import java.util.stream.Stream;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;
import org.junit.jupiter.api.condition.DisabledOnOs;
import org.junit.jupiter.api.condition.OS;
import org.junit.jupiter.api.function.Executable;
import org.junit.jupiter.api.io.TempDir;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;
import org.junit.jupiter.params.provider.ValueSource;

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
        writeLevel(work, dataVersion, extra);
    }

    private static void writeLevel(Path directory, int dataVersion, Map<String, NbtTag> extra) throws IOException {
        NbtCompound data = new NbtCompound();
        data.setInt("DataVersion", dataVersion);

        // 追加の項目を足す
        for (Map.Entry<String, NbtTag> entry : extra.entrySet()) {
            data.set(entry.getKey(), entry.getValue());
        }

        NbtCompound root = new NbtCompound();
        root.set("Data", data);
        NbtIo.writeFile(directory.resolve("level.dat"), new NamedTag("", root), null);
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
        return openWritable(work);
    }

    private static MinecraftWorld openWritable(Path directory) {
        WorldOpenOptions options = new WorldOpenOptions()
                .setWritable(true)
                .setChunkRead(new ChunkReadOptions().setOnVersionMismatch(VersionMismatchAction.IGNORE));
        return MinecraftWorld.open(directory, options);
    }

    private static Path dimensionRegion(Path world, String dimension) {
        return world.resolve("dimensions/minecraft/" + dimension + "/region/r.0.0.mca");
    }

    /** 指定の次元に、1種類のブロックで埋めたチャンク(0, 0)を置く */
    private static void writeDimensionChunk(Path world, String dimension, String fill) throws IOException {
        NbtCompound nbt = chunkNbt(0, 0);
        firstOf(nbt.getList("sections")).getCompound("block_states").set("palette", stringList(fill));
        Path path = dimensionRegion(world, dimension);
        Files.createDirectories(path.getParent());

        try (RegionFile file = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            file.writeChunk(0, 0, nbt);
        }
    }

    /** overworldが石、the_netherがネザーラックのチャンク(0, 0)を持つワールドを作る */
    private Path makeCopyWorld(String folder) throws IOException {
        Path world = work.resolve(folder);
        Files.createDirectories(world);
        writeLevel(world, 5023, Map.of());
        writeDimensionChunk(world, "overworld", "minecraft:stone");
        writeDimensionChunk(world, "the_nether", "minecraft:netherrack");
        return world;
    }

    /** ディスクに書かれたチャンク(0, 0)のブロック(x, 0, 0) */
    private static BlockState stored(Path world, String dimension, int x) {
        try (RegionFile file = RegionFile.open(dimensionRegion(world, dimension), RegionFileMode.READ_ONLY)) {
            return Chunk.fromNbt(file.readChunk(0, 0), null).getBlock(x, 0, 0);
        }
    }

    /** 写し元と写し先を、指定の順に閉じる */
    private static void closeInOrder(boolean sourceFirst, Runnable closeSource, Runnable closeTarget) {
        // 先に閉じた側の書き出しが、あとで閉じる側に影響しないことを両方の順で確かめる
        if (sourceFirst) {
            closeSource.run();
            closeTarget.run();
        } else {
            closeTarget.run();
            closeSource.run();
        }
    }

    /**
     * ファイルを読み取り専用にする
     * 権限が効かない環境（rootなど）ではテストを飛ばす
     */
    private static void makeReadOnly(Path path) throws IOException {
        Files.setPosixFilePermissions(path, PosixFilePermissions.fromString("r--r--r--"));
        assumeFalse(Files.isWritable(path), "この環境では権限による制限が効かない");
    }

    private static void makeWritable(Path path) throws IOException {
        Files.setPosixFilePermissions(path, PosixFilePermissions.fromString("rw-r--r--"));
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
    void save_chunkで別のチャンクを書くとキャッシュを外して読み直す() throws IOException {
        makeWorld(new int[] {0, 0});

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            Chunk cached = dimension.chunk(0, 0);
            Chunk other = Chunk.fromNbt(dimension.regionFolder().readChunk(0, 0), null);
            other.setBlock(1, 0, 1, "minecraft:dirt");

            dimension.saveChunk(other);

            assertFalse(other.isModified());
            Chunk reread = dimension.chunk(0, 0);
            assertNotSame(cached, reread);
            assertNotSame(other, reread);
            assertEquals(block("minecraft:dirt"), reread.getBlock(1, 0, 1));
            dimension.setBlock(2, 0, 2, "minecraft:glass");
        }

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            Dimension dimension = world.dimension("overworld");
            assertEquals(block("minecraft:dirt"), dimension.getBlock(1, 0, 1));
            assertEquals(block("minecraft:glass"), dimension.getBlock(2, 0, 2));
        }
    }

    @Test
    void from_nbtで作ったチャンクはsave_chunkのあとキャッシュに置かない() throws IOException {
        makeWorld(new int[] {0, 0});
        Chunk made = Chunk.fromNbt(chunkNbt(0, 0), null);
        made.setBlock(1, 0, 1, "minecraft:dirt");

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            dimension.saveChunk(made);

            assertFalse(made.isModified());
            Chunk reread = dimension.chunk(0, 0);
            assertNotSame(made, reread);
            assertEquals(block("minecraft:dirt"), reread.getBlock(1, 0, 1));

            // 渡したインスタンスを書き換えても、flushでは書かれない
            made.setBlock(2, 0, 2, "minecraft:glass");
            dimension.flush();
        }

        Chunk saved = Chunk.fromNbt(readSlot(0, 0), null);
        assertEquals(block("minecraft:dirt"), saved.getBlock(1, 0, 1));
        assertEquals(block("minecraft:stone"), saved.getBlock(2, 0, 2));
    }

    @Test
    void その次元が読んだチャンクはsave_chunkのあともキャッシュに残る() throws IOException {
        makeWorld(new int[] {0, 0});

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            Chunk chunk = dimension.chunk(0, 0);
            chunk.setBlock(1, 0, 1, "minecraft:dirt");

            dimension.saveChunk(chunk);

            assertFalse(chunk.isModified());
            assertSame(chunk, dimension.chunk(0, 0));
            chunk.setBlock(2, 0, 2, "minecraft:glass");
            dimension.flush();

            Chunk saved = Chunk.fromNbt(readSlot(0, 0), null);
            assertEquals(block("minecraft:dirt"), saved.getBlock(1, 0, 1));
            assertEquals(block("minecraft:glass"), saved.getBlock(2, 0, 2));
        }
    }

    @Test
    void キャッシュから外れたチャンクのsave_chunkは変更の印を下ろさない() throws IOException {
        makeWorld(new int[] {0, 0});

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            Chunk stale = dimension.chunk(0, 0);
            // 別のチャンクを書くと、読んだチャンクはキャッシュから外れる
            dimension.saveChunk(Chunk.fromNbt(chunkNbt(0, 0), null));
            stale.setBlock(1, 0, 1, "minecraft:dirt");

            dimension.saveChunk(stale);

            assertTrue(stale.isModified());
            assertNotSame(stale, dimension.chunk(0, 0));
            assertEquals(block("minecraft:dirt"), dimension.getBlock(1, 0, 1));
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
            chunk.setBlock(1, 0, 1, "minecraft:dirt");
            chunk.raw().setInt("xPos", 5);
            dimension.saveChunk(chunk);

            assertFalse(chunk.isModified());
            // 元の位置も書いた位置も、ディスクから読み直す
            assertNotSame(chunk, dimension.chunk(5, 0));
            assertNotSame(chunk, dimension.chunk(0, 0));
        }

        assertEquals(untouched, readSlot(0, 0));
        Chunk saved = Chunk.fromNbt(readSlot(5, 0), null);
        assertEquals(5, saved.x());
        assertEquals(block("minecraft:dirt"), saved.getBlock(1, 0, 1));
    }

    @Test
    void キャッシュに残したチャンクは書いた位置を読んだ位置として覚え直す() throws IOException {
        writeLevel(5023, Map.of());
        // 位置(0, 0)に、xPosが食い違うチャンクを置く
        writeChunk(0, 0, chunkNbt(7, 0));

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            Chunk chunk = dimension.chunk(0, 0);
            chunk.raw().setInt("xPos", 0);
            dimension.saveChunk(chunk);

            // 覚え直した値と比べるので、もう一度xPosを7にすると書き換えとみなす
            chunk.raw().setInt("xPos", 7);
            chunk.setBlock(1, 0, 1, "minecraft:dirt");
            dimension.saveChunk(chunk);
        }

        assertEquals(block("minecraft:dirt"), Chunk.fromNbt(readSlot(7, 0), null).getBlock(1, 0, 1));
        assertEquals(block("minecraft:stone"), Chunk.fromNbt(readSlot(0, 0), null).getBlock(1, 0, 1));
    }

    @Test
    void 別の位置へ移したチャンクは書いた位置を読んだ位置として覚え直す() throws IOException {
        writeLevel(5023, Map.of());
        writeChunk(0, 0, chunkNbt(7, 0));
        NbtCompound untouched = readSlot(0, 0);

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            Chunk chunk = dimension.chunk(0, 0);
            chunk.raw().setInt("xPos", 3);
            dimension.saveChunk(chunk);

            chunk.raw().setInt("xPos", 7);
            chunk.setBlock(1, 0, 1, "minecraft:dirt");
            dimension.saveChunk(chunk);
        }

        assertEquals(untouched, readSlot(0, 0));
        assertEquals(block("minecraft:stone"), Chunk.fromNbt(readSlot(3, 0), null).getBlock(1, 0, 1));
        assertEquals(block("minecraft:dirt"), Chunk.fromNbt(readSlot(7, 0), null).getBlock(1, 0, 1));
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

    // ------------------------------------------------------------------
    // 別の次元やワールドへの写し
    // ------------------------------------------------------------------

    @ParameterizedTest
    @ValueSource(booleans = {true, false})
    void 別の次元へ写したあと写し先だけを編集すると写し元は変わらない(boolean sourceFirst) throws IOException {
        Path path = makeCopyWorld("world");

        try (MinecraftWorld world = openWritable(path)) {
            Dimension source = world.dimension("overworld");
            Dimension target = world.dimension("the_nether");
            target.saveChunk(source.chunk(0, 0));
            target.setBlock(0, 0, 0, "minecraft:diamond_block");
            closeInOrder(sourceFirst, source::close, target::close);
        }

        assertEquals(block("minecraft:stone"), stored(path, "overworld", 0));
        assertEquals(block("minecraft:diamond_block"), stored(path, "the_nether", 0));
        assertEquals(block("minecraft:stone"), stored(path, "the_nether", 1));
    }

    @ParameterizedTest
    @ValueSource(booleans = {true, false})
    void 別の次元へ写したあと写し元だけを編集すると写し先は変わらない(boolean sourceFirst) throws IOException {
        Path path = makeCopyWorld("world");

        try (MinecraftWorld world = openWritable(path)) {
            Dimension source;
            Dimension target;
            // 次元を取得する順を入れ替える
            if (sourceFirst) {
                source = world.dimension("overworld");
                target = world.dimension("the_nether");
            } else {
                target = world.dimension("the_nether");
                source = world.dimension("overworld");
            }

            target.saveChunk(source.chunk(0, 0));
            source.setBlock(0, 0, 0, "minecraft:diamond_block");
            closeInOrder(sourceFirst, source::close, target::close);
        }

        assertEquals(block("minecraft:diamond_block"), stored(path, "overworld", 0));
        assertEquals(block("minecraft:stone"), stored(path, "the_nether", 0));
    }

    @ParameterizedTest
    @CsvSource({"true,true", "true,false", "false,true", "false,false"})
    void 別のワールドへ写したチャンクは写し元と切り離される(boolean sourceFirst, boolean editSource) throws IOException {
        Path sourcePath = makeCopyWorld("source");
        Path targetPath = makeCopyWorld("target");
        writeDimensionChunk(targetPath, "overworld", "minecraft:netherrack");

        try (MinecraftWorld source = openWritable(sourcePath);
                MinecraftWorld target = openWritable(targetPath)) {
            Dimension from = source.dimension("overworld");
            Dimension to = target.dimension("overworld");
            to.saveChunk(from.chunk(0, 0));

            // 写し元か写し先の片方だけを編集する
            if (editSource) {
                from.setBlock(0, 0, 0, "minecraft:diamond_block");
            } else {
                to.setBlock(0, 0, 0, "minecraft:diamond_block");
            }

            closeInOrder(sourceFirst, source::close, target::close);
        }

        BlockState expectedSource = block("minecraft:stone");
        BlockState expectedTarget = block("minecraft:diamond_block");
        // 編集した側だけが変わる
        if (editSource) {
            expectedSource = block("minecraft:diamond_block");
            expectedTarget = block("minecraft:stone");
        }

        assertEquals(expectedSource, stored(sourcePath, "overworld", 0));
        assertEquals(expectedTarget, stored(targetPath, "overworld", 0));
    }

    @Test
    void 未保存の変更があるまま写すと写し元と写し先の両方に保存される() throws IOException {
        Path path = makeCopyWorld("world");

        try (MinecraftWorld world = openWritable(path)) {
            Dimension source = world.dimension("overworld");
            source.setBlock(0, 0, 0, "minecraft:diamond_block");
            Chunk chunk = source.chunk(0, 0);

            world.dimension("the_nether").saveChunk(chunk);

            // 写し元のflushで書けるように、変更の印は残る
            assertTrue(chunk.isModified());
        }

        assertEquals(block("minecraft:diamond_block"), stored(path, "overworld", 0));
        assertEquals(block("minecraft:diamond_block"), stored(path, "the_nether", 0));
    }

    // ------------------------------------------------------------------
    // 書けないときの書き出しと閉じる処理
    // ------------------------------------------------------------------

    @Test
    void flushはリージョンの順に書き戻し失敗しても残りをすべて試す() throws IOException {
        writeLevel(5023, Map.of());
        // 1.13より前のチャンクは書き戻せないので、DataVersionを変えて処理の順を見分ける
        // リージョンのz、x、チャンクのz、xの昇順に並べている
        int[][] broken = {{-1, 0, 1399}, {1, 0, 1400}, {0, 1, 1401}, {33, 0, 1402}, {0, 32, 1403}};

        // 書き戻せないチャンクを置く
        for (int[] slot : broken) {
            writeChunk(slot[0], slot[1], chunkNbt(slot[0], slot[1], slot[2]));
        }

        // 順番が最後になる位置と、書き戻せないチャンクと同じリージョンには、書けるチャンクを置く
        writeChunk(2, 40, chunkNbt(2, 40));
        writeChunk(5, 5, chunkNbt(5, 5));

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            List<Chunk> failing = new ArrayList<>();

            // 書き戻せないチャンクに変更の印を立てる
            for (int[] slot : broken) {
                Chunk chunk = dimension.chunk(slot[0], slot[1]);
                chunk.setIsModified(true);
                failing.add(chunk);
            }

            dimension.setBlock(2 * 16, 0, 40 * 16, "minecraft:dirt");
            dimension.setBlock(5 * 16, 0, 5 * 16, "minecraft:dirt");

            SpringNbtException error = assertThrows(SpringNbtException.class, dimension::flush);

            assertEquals(ErrorCode.UNSUPPORTED_DATA_VERSION, error.code());
            // 失敗したチャンクの数だけエラーを添えない
            assertEquals(0, error.getSuppressed().length);
            assertEquals(block("minecraft:dirt"),
                    Chunk.fromNbt(readSlot(2, 40), null).getBlock(0, 0, 0));
            assertEquals(block("minecraft:dirt"),
                    Chunk.fromNbt(readSlot(5, 5), null).getBlock(0, 0, 0));

            // 書けなかったチャンクの印は残る
            // 先に処理するチャンクから順に印を下ろすと、次のflushの最初のエラーが処理の順に変わる
            for (int index = 0; index < broken.length; index++) {
                SpringNbtException next = assertThrows(SpringNbtException.class, dimension::flush);
                assertTrue(next.getMessage().contains("DataVersion " + broken[index][2] + "の"), next.getMessage());
                assertTrue(failing.get(index).isModified());
                failing.get(index).setIsModified(false);
            }

            dimension.flush();
        }
    }

    @Test
    @DisabledOnOs(OS.WINDOWS)
    void 書けないフォルダがあっても残りを書き次元のcloseをやり直せる() throws IOException {
        makeWorld(new int[] {0, 0});
        Path region = regionPath(0, 0);
        Path entityFile = work.resolve("dimensions/minecraft/overworld/entities/r.0.0.mca");

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            dimension.setBlock(1, 0, 1, "minecraft:dirt");
            dimension.entityFolder().writeChunk(0, 0, chunkNbt(0, 0));
            makeReadOnly(region);

            assertEquals(ErrorCode.IO, codeOf(dimension::close));
            assertTrue(Files.exists(entityFile));
            // 閉じた扱いにならず、閉じ終わったフォルダは開き直して使える
            assertEquals(chunkNbt(0, 0), dimension.entityFolder().readChunk(0, 0));

            makeWritable(region);
            dimension.close();
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> dimension.chunk(0, 0)));
        }

        assertEquals(block("minecraft:dirt"), Chunk.fromNbt(readSlot(0, 0), null).getBlock(1, 0, 1));
    }

    @ParameterizedTest
    @ValueSource(strings = {"overworld", "the_nether"})
    @DisabledOnOs(OS.WINDOWS)
    void 一つの次元に書けなくてもほかの次元は書きcloseをやり直せる(String broken) throws IOException {
        Path path = makeCopyWorld("world");
        String other = "overworld";
        // 壊す次元ではない方を、書ける次元にする
        if (broken.equals("overworld")) {
            other = "the_nether";
        }

        MinecraftWorld world = openWritable(path);
        world.dimension("overworld").setBlock(0, 0, 0, "minecraft:diamond_block");
        world.dimension("the_nether").setBlock(0, 0, 0, "minecraft:diamond_block");
        makeReadOnly(dimensionRegion(path, broken));

        assertEquals(ErrorCode.IO, codeOf(world::close));
        assertEquals(block("minecraft:diamond_block"), stored(path, other, 0));
        // 閉じた扱いにならないので、ワールドはまだ使える
        assertEquals(2, world.dimensionIds().size());

        makeWritable(dimensionRegion(path, broken));
        world.close();

        assertEquals(block("minecraft:diamond_block"), stored(path, broken, 0));
        assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(world::dimensionIds));
    }

    @Test
    @DisabledOnOs(OS.WINDOWS)
    void regionに書けなくてもflushはentitiesとpoiを書き出す() throws IOException {
        makeWorld(new int[] {0, 0});
        Path region = regionPath(0, 0);
        Path overworld = work.resolve("dimensions/minecraft/overworld");

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            dimension.setBlock(1, 0, 1, "minecraft:dirt");
            dimension.entityFolder().writeChunk(0, 0, chunkNbt(0, 0));
            dimension.poiFolder().writeChunk(0, 0, chunkNbt(0, 0));
            // 変更を持つリージョンにしてから書けなくし、フォルダの書き出しで失敗させる
            dimension.regionFolder().writeChunk(0, 0, chunkNbt(0, 0));
            makeReadOnly(region);

            assertEquals(ErrorCode.IO, codeOf(dimension::flush));
            // closeはフォルダを閉じるときにも書き出すので、呼ぶ前に確かめる
            assertTrue(Files.exists(overworld.resolve("entities/r.0.0.mca")));
            assertTrue(Files.exists(overworld.resolve("poi/r.0.0.mca")));
            makeWritable(region);
        }
    }

    @Test
    @DisabledOnOs(OS.WINDOWS)
    void regionを閉じられなくてもcloseはentitiesとpoiを閉じる() throws IOException {
        makeWorld(new int[] {0, 0});
        Path region = regionPath(0, 0);

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            dimension.setBlock(1, 0, 1, "minecraft:dirt");
            RegionFolder regions = dimension.regionFolder();
            RegionFolder entities = dimension.entityFolder();
            RegionFolder poi = dimension.poiFolder();
            entities.writeChunk(0, 0, chunkNbt(0, 0));
            poi.writeChunk(0, 0, chunkNbt(0, 0));
            // 変更を持つリージョンにしてから書けなくし、フォルダを閉じるときに失敗させる
            regions.writeChunk(0, 0, chunkNbt(0, 0));
            makeReadOnly(region);

            assertEquals(ErrorCode.IO, codeOf(dimension::close));
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> entities.readChunk(0, 0)));
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> poi.readChunk(0, 0)));
            // 閉じられなかったフォルダは同じものを返し、閉じ終わったフォルダは開き直す
            assertSame(regions, dimension.regionFolder());
            assertNotSame(entities, dimension.entityFolder());
            assertNotSame(poi, dimension.poiFolder());

            makeWritable(region);
            dimension.close();
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> regions.readChunk(0, 0)));
        }

        assertEquals(block("minecraft:dirt"), Chunk.fromNbt(readSlot(0, 0), null).getBlock(1, 0, 1));
    }

    @Test
    @DisabledOnOs(OS.WINDOWS)
    void 上限を超える数のリージョンは一つに書けなくてもほかをすべて書く() throws IOException {
        writeLevel(5023, Map.of());
        int count = RegionFolder.DEFAULT_MAX_CACHED_REGIONS + 4;

        // リージョンごとに1つずつチャンクを置く
        for (int region = 0; region < count; region++) {
            writeChunk(region * 32, 0, chunkNbt(region * 32, 0));
        }

        // 書き戻す順がいちばん早いリージョンを書けなくする
        Path blocked = regionPath(0, 0);

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            // 先に変更を持たせて、追い出しでも書き出しに失敗するようにする
            dimension.regionFolder().writeChunk(0, 0, chunkNbt(0, 0));
            makeReadOnly(blocked);

            // すべてのリージョンのチャンクを書き換える
            for (int region = 0; region < count; region++) {
                dimension.setBlock(region * 512, 0, 0, "minecraft:dirt");
            }

            SpringNbtException error = assertThrows(SpringNbtException.class, dimension::flush);
            assertEquals(ErrorCode.IO, error.code());
            assertEquals(0, error.getSuppressed().length);

            // 書けないリージョンのほかは、すべて書かれている
            for (int region = 1; region < count; region++) {
                Chunk saved = Chunk.fromNbt(readSlot(region * 32, 0), null);
                assertEquals(block("minecraft:dirt"), saved.getBlock(0, 0, 0), "リージョン" + region);
            }

            makeWritable(blocked);
            dimension.flush();
            assertEquals(block("minecraft:dirt"), Chunk.fromNbt(readSlot(0, 0), null).getBlock(0, 0, 0));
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
    void save_levelに失敗したら一時ファイルを残さない() throws IOException {
        writeLevel(5023, Map.of());
        // level.dat_oldが空でないフォルダだと、退避に失敗する
        Path backup = work.resolve("level.dat_old");
        Files.createDirectory(backup);
        Files.writeString(backup.resolve("keep"), "keep");

        try (MinecraftWorld world = openWritable()) {
            assertEquals(ErrorCode.IO, codeOf(world::saveLevel));
        }

        assertFalse(Files.exists(work.resolve("level.dat.tmp")));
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
    void 寛容モードで合う幅が無いか幅によって中身が変わればMALFORMED_DATA() {
        String message = "に合うビット幅が無いか、幅によって中身が変わる";

        // 3個のlongに合う幅は無い
        SpringNbtException none = assertThrows(SpringNbtException.class,
                () -> BitStorage.fromLongs(new long[3], 4, 64, true));
        assertEquals(ErrorCode.MALFORMED_DATA, none.code());
        assertTrue(none.getMessage().contains(message), none.getMessage());

        // 4個のlongに合う幅は3と4で、この内容は幅によって添字の値が変わる
        BitStorage four = BitStorage.create(4, 64);
        four.set(1, 1);
        NbtCompound nbt = new NbtCompound();
        nbt.setLongArray("data", four.toLongs());
        nbt.set("palette", stringList(
                "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"));

        SpringNbtException container = assertThrows(SpringNbtException.class,
                () -> PalettedContainer.fromNbt(nbt, 64, 1, true));
        assertEquals(ErrorCode.MALFORMED_DATA, container.code());
        assertTrue(container.getMessage().contains(message), container.getMessage());

        // BitStorageだけで読むときも決まらない
        SpringNbtException storage = assertThrows(SpringNbtException.class,
                () -> BitStorage.fromLongs(four.toLongs(), 2, 64, true));
        assertEquals(ErrorCode.MALFORMED_DATA, storage.code());
        assertTrue(storage.getMessage().contains(message), storage.getMessage());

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

    @Test
    void 絶対座標がintを超えるチャンクは別の場所の付随データを触らない() {
        // 16倍するとintに収まらないxPosとzPosで、丸めると座標が0になる
        NbtCompound nbt = chunkNbt(1 << 28, 1 << 28);
        nbt.set("block_entities", compoundList(positionEntry("minecraft:chest", 0, 0, 0)));
        Chunk chunk = Chunk.fromNbt(nbt, null);

        chunk.setBlock(0, 0, 0, "minecraft:glass");

        assertEquals(1, chunk.raw().getList("block_entities").size());
    }

    // ------------------------------------------------------------------
    // ビット幅と要素数の範囲
    // ------------------------------------------------------------------

    @ParameterizedTest
    @CsvSource({"0,4096", "32,4096", "65,4096", "-1,4096", "4,-1", "1,-100", "31,-2147483648"})
    void long_countはビット幅か要素数が範囲外ならINVALID_ARGUMENT(int bits, int count) {
        assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> BitStorage.longCount(bits, count)));
        assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> BitStorage.create(bits, count)));
        assertEquals(ErrorCode.INVALID_ARGUMENT,
                codeOf(() -> BitStorage.fromLongs(new long[0], bits, count, true)));
    }

    @Test
    void long_countは要素数が大きくても桁あふれしない() {
        assertEquals(33_554_432, BitStorage.longCount(1, Integer.MAX_VALUE));
        assertEquals(134_217_728, BitStorage.longCount(4, Integer.MAX_VALUE));
        assertEquals(1_073_741_824, BitStorage.longCount(31, Integer.MAX_VALUE));
        assertEquals(0, BitStorage.longCount(4, 0));
    }

    @Test
    @Timeout(value = 10, threadMode = Timeout.ThreadMode.SEPARATE_THREAD)
    void ceilLog2はintの最大値でも終わる() {
        assertEquals(30, PalettedContainer.ceilLog2(1 << 30));
        assertEquals(31, PalettedContainer.ceilLog2((1 << 30) + 1));
        assertEquals(31, PalettedContainer.ceilLog2(Integer.MAX_VALUE));
    }

    @Test
    void 寛容モードは合う幅が複数でも中身が同じなら読む() {
        // 16個のlongに合う幅は13から16で、値が各longの先頭にだけあればどの幅でも同じになる
        long[] data = new long[16];
        data[0] = 1;
        data[3] = 1;
        BitStorage storage = BitStorage.fromLongs(data, 1, 64, true);

        assertEquals(13, storage.bitsPerEntry());
        assertEquals(1, storage.get(0));
        assertEquals(1, storage.get(12));
        assertEquals(0, storage.get(1));

        NbtCompound nbt = new NbtCompound();
        nbt.setLongArray("data", data);
        nbt.set("palette", stringList("minecraft:plains", "minecraft:desert"));
        PalettedContainer container = PalettedContainer.fromNbt(nbt, 64, 1, true);

        assertEquals(1, container.bitsPerEntry());
        assertEquals(new NbtString("minecraft:desert"), container.get(0));
        assertEquals(new NbtString("minecraft:desert"), container.get(12));
        assertEquals(new NbtString("minecraft:plains"), container.get(1));
    }

    // ------------------------------------------------------------------
    // パレットの要素の複製
    // ------------------------------------------------------------------

    private static NbtCompound blockEntry(String name) {
        NbtCompound entry = new NbtCompound();
        entry.setString("Name", name);
        return entry;
    }

    @Test
    void from_nbtとto_nbtはパレットの要素を共有しない() {
        NbtCompound stone = blockEntry("minecraft:stone");
        NbtCompound nbt = new NbtCompound();
        nbt.set("palette", compoundList(stone));
        PalettedContainer container = PalettedContainer.fromNbt(nbt, 4096, 4, false);

        stone.setString("Name", "minecraft:changed");
        assertEquals(blockEntry("minecraft:stone"), container.get(0));

        NbtCompound written = container.toNbt();
        firstOf(written.getList("palette")).setString("Name", "minecraft:changed");
        assertEquals(blockEntry("minecraft:stone"), container.get(0));
    }

    // ------------------------------------------------------------------
    // dimensionとdimension_ids
    // ------------------------------------------------------------------

    /** シンボリックリンクを作れない環境では、テストを飛ばす */
    private static void link(Path path, Path target) {
        try {
            Files.createSymbolicLink(path, target);
        } catch (IOException | UnsupportedOperationException error) {
            assumeTrue(false, "シンボリックリンクを作れない");
        }
    }

    @Test
    void dimensionはdimension_idsがたどらないリンクを通るIDを開かない() throws IOException {
        Path body = work.resolve("world");
        Path space = body.resolve("dimensions/mypack");
        Files.createDirectories(space.resolve("a/region"));
        writeLevel(body, 5023, Map.of());
        // たどると次元に見えるフォルダを、上の階層に置く
        Files.createDirectories(body.resolve("backup/region"));
        Files.createDirectories(work.resolve("neighbour/region"));
        link(space.resolve("a/back"), space);
        link(space.resolve("world-link"), body);
        link(space.resolve("parent-link"), work);
        link(body.resolve("dimensions/self"), body.resolve("dimensions"));
        // 横を指すリンクはたどる
        link(space.resolve("b"), space.resolve("a"));

        try (MinecraftWorld world = MinecraftWorld.open(body)) {
            assertEquals(List.of("mypack:a", "mypack:b"), world.dimensionIds());
            assertNotNull(world.dimension("mypack:a"));
            assertNotNull(world.dimension("mypack:b"));

            // 一覧に無いIDは、フォルダの実体があっても開かない
            for (String id : List.of("mypack:a/back/a", "mypack:b/back/a", "mypack:world-link/backup",
                    "mypack:parent-link/neighbour", "self:mypack/a")) {
                assertNull(world.dimension(id), id);
            }
        }
    }

    @Test
    void dimensionは一覧と違う綴りのIDを開かない() throws IOException {
        writeLevel(5023, Map.of());
        Files.createDirectories(work.resolve("dimensions/minecraft/overworld/region"));
        Files.createDirectories(work.resolve("dimensions/mymap/arena/region"));

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            // 大文字と小文字を区別しないファイルシステムでも、返さないIDは開かない
            for (String id : List.of("minecraft:Overworld", "Minecraft:overworld", "MyMap:arena",
                    "mymap:Arena", "mymap:arena/", "mymap:arena\\region", "mymap:\\arena", "mymap:a\u0000b")) {
                assertNull(world.dimension(id), id);
            }

            assertNotNull(world.dimension("mymap:arena"));
        }
    }

    @Test
    void ファイル名にできないIDのプレイヤーとデータは無いものとする() throws IOException {
        makeWorld(new int[] {0, 0});

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            assertNull(world.player("a\u0000b"));
            assertNull(world.dataFile("a\u0000b"));
            assertNull(world.dimension("overworld").dataFile("a\u0000b"));
            assertNull(world.dimension("a\u0000b:c"));
            assertNull(world.dimension("mypack:a\u0000b"));
        }
    }

    // ------------------------------------------------------------------
    // 権限が無くて調べられないフォルダ
    // ------------------------------------------------------------------

    /** フォルダに入れないようにしてから調べ、権限を元に戻す */
    private static void whileLocked(Path directory, Executable action) throws Throwable {
        assumeTrue(directory.getFileSystem().supportedFileAttributeViews().contains("posix"));
        Set<PosixFilePermission> original = Files.getPosixFilePermissions(directory);
        Files.setPosixFilePermissions(directory, Set.of());

        try {
            assumeFalse(Files.isExecutable(directory), "この環境では権限による制限が効かない");
            action.execute();
        } finally {
            Files.setPosixFilePermissions(directory, original);
        }
    }

    @Test
    void 権限が無くて調べられない次元とデータはIOにする() throws Throwable {
        makeWorld(new int[] {0, 0});
        Path overworld = work.resolve("dimensions/minecraft/overworld");
        Path nether = work.resolve("dimensions/minecraft/the_nether");
        Files.createDirectories(nether.resolve("region"));
        NbtCompound data = new NbtCompound();
        data.setInt("Value", 1);

        // 次元のデータ、ワールドのデータ、プレイヤーを1つずつ置く
        for (Path file : List.of(overworld.resolve("data/minecraft/raids.dat"),
                work.resolve("data/minecraft/weather.dat"), work.resolve("players/data/a.dat"))) {
            Files.createDirectories(file.getParent());
            NbtIo.writeFile(file, new NamedTag("", data), null);
        }

        try (MinecraftWorld world = MinecraftWorld.open(work)) {
            Dimension dimension = world.dimension("overworld");

            whileLocked(nether, () -> {
                assertEquals(ErrorCode.IO, codeOf(() -> world.dimension("the_nether")));
                assertEquals(ErrorCode.IO, codeOf(world::dimensionIds));
            });
            whileLocked(overworld.resolve("data"),
                    () -> assertEquals(ErrorCode.IO, codeOf(() -> dimension.dataFile("raids"))));
            whileLocked(work.resolve("data"),
                    () -> assertEquals(ErrorCode.IO, codeOf(() -> world.dataFile("weather"))));
            whileLocked(work.resolve("players"), () -> {
                assertEquals(ErrorCode.IO, codeOf(() -> world.player("a")));
                assertEquals(ErrorCode.IO, codeOf(world::playerIds));
            });
            whileLocked(overworld,
                    () -> assertEquals(ErrorCode.IO, codeOf(dimension::regionFolder)));
        }
    }

    // ------------------------------------------------------------------
    // 書けないリージョンとflush
    // ------------------------------------------------------------------

    /**
     * ファイルを読み取り専用にする
     * 権限が効かない環境ではテストを飛ばす
     */
    private static void setReadOnly(Path path) {
        assumeTrue(path.toFile().setReadOnly(), "読み取り専用にできない");

        // rootなどは読み取り専用のファイルにも書ける
        if (Files.isWritable(path)) {
            path.toFile().setWritable(true);
            assumeTrue(false, "この環境では権限による制限が効かない");
        }
    }

    /**
     * 読んだときのNBTのパレットに土があるか
     * 書き戻しを試したチャンクだけが持つ
     */
    private static boolean rawHasDirt(Chunk chunk) {
        NbtList sections = chunk.raw().getList("sections");
        NbtList palette = firstOf(sections).getCompound("block_states").getList("palette");

        // パレットの要素を順に調べる
        for (NbtTag entry : palette) {
            // 土が1つでもあれば終わる
            if (entry.equals(new NbtString("minecraft:dirt"))) {
                return true;
            }
        }

        return false;
    }

    @Test
    void 書けないリージョンの残りのチャンクは飛ばして次のリージョンへ進む() throws IOException {
        makeWorld(new int[] {0, 0}, new int[] {1, 0}, new int[] {32, 0});
        Path blocked = regionPath(0, 0);
        setReadOnly(blocked);

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            List<Chunk> chunks = new ArrayList<>();

            // 3つのチャンクを書き換える
            for (int chunkX : new int[] {0, 1, 32}) {
                dimension.setBlock(chunkX * 16, 0, 0, "minecraft:dirt");
                chunks.add(dimension.chunk(chunkX, 0));
            }

            SpringNbtException error = assertThrows(SpringNbtException.class, dimension::flush);

            assertEquals(ErrorCode.IO, error.code());
            assertEquals(0, error.getSuppressed().length);
            // 同じリージョンの2つ目は試さず、次のリージョンは書く
            assertFalse(rawHasDirt(chunks.get(1)));
            assertTrue(chunks.get(0).isModified());
            assertTrue(chunks.get(1).isModified());
            assertFalse(chunks.get(2).isModified());
            assertEquals(block("minecraft:dirt"), Chunk.fromNbt(readSlot(32, 0), null).getBlock(0, 0, 0));

            blocked.toFile().setWritable(true);
            dimension.flush();
            assertEquals(block("minecraft:dirt"), Chunk.fromNbt(readSlot(1, 0), null).getBlock(0, 0, 0));
        }
    }

    @Test
    void 開けないリージョンの残りのチャンクも飛ばす() throws IOException {
        makeWorld(new int[] {0, 0}, new int[] {1, 0});
        int count = RegionFolder.DEFAULT_MAX_CACHED_REGIONS;

        // 開いておける数だけ、ほかのリージョンにもチャンクを置く
        for (int region = 1; region <= count; region++) {
            writeChunk(region * 32, 0, chunkNbt(region * 32, 0));
        }

        byte[] original = Files.readAllBytes(regionPath(0, 0));

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            dimension.setBlock(0, 0, 0, "minecraft:dirt");
            dimension.setBlock(16, 0, 0, "minecraft:dirt");
            Chunk second = dimension.chunk(1, 0);

            // ほかのリージョンを読んで、r.0.0を閉じさせてから壊す
            for (int region = 1; region <= count; region++) {
                dimension.chunk(region * 32, 0);
            }

            Files.write(regionPath(0, 0), new byte[100]);

            assertEquals(ErrorCode.MALFORMED_DATA, codeOf(dimension::flush));
            assertFalse(rawHasDirt(second));
            assertTrue(second.isModified());

            Files.write(regionPath(0, 0), original);
            dimension.flush();
            assertEquals(block("minecraft:dirt"), Chunk.fromNbt(readSlot(1, 0), null).getBlock(0, 0, 0));
        }
    }

    // ------------------------------------------------------------------
    // save_chunkの書き込みの失敗
    // ------------------------------------------------------------------

    @Test
    void save_chunkの書き込みに失敗したらキャッシュと変更の印を変えない() throws IOException {
        makeWorld(new int[] {0, 0}, new int[] {1, 0});
        Path region = regionPath(0, 0);
        setReadOnly(region);

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            Chunk cached = dimension.chunk(0, 0);
            cached.setBlock(0, 0, 0, "minecraft:dirt");

            // キャッシュにある自身を書く場合
            assertEquals(ErrorCode.IO, codeOf(() -> dimension.saveChunk(cached)));
            assertTrue(cached.isModified());
            assertSame(cached, dimension.chunk(0, 0));

            // ほかのインスタンスをキャッシュしている位置へ書く場合
            Chunk atTarget = dimension.chunk(1, 0);
            Chunk other = Chunk.fromNbt(chunkNbt(1, 0), null);
            other.setBlock(0, 0, 0, "minecraft:dirt");
            assertEquals(ErrorCode.IO, codeOf(() -> dimension.saveChunk(other)));
            assertTrue(other.isModified());
            assertSame(atTarget, dimension.chunk(1, 0));

            // 別の位置へ移す場合
            cached.raw().setInt("xPos", 2);
            assertEquals(ErrorCode.IO, codeOf(() -> dimension.saveChunk(cached)));
            assertTrue(cached.isModified());
            assertSame(cached, dimension.chunk(0, 0));
            assertNull(dimension.chunk(2, 0));

            region.toFile().setWritable(true);
            dimension.flush();
        }

        assertEquals(2, readSlot(0, 0).getInt("xPos"));
    }

    // ------------------------------------------------------------------
    // save_level
    // ------------------------------------------------------------------

    /** ワールドのフォルダに残った一時ファイル */
    private List<Path> temporaries() throws IOException {
        try (Stream<Path> files = Files.list(work)) {
            return files.filter(path -> path.getFileName().toString().endsWith(".tmp")).toList();
        }
    }

    /** level.datのLevelName */
    private static String levelName(Path path) {
        return NbtIo.readFile(path, null).tag().getCompound("Data").getString("LevelName");
    }

    @Test
    void level_datとlevel_dat_oldが書き込み禁止でも何度でも保存できる() throws IOException {
        writeLevel(5023, Map.of("LevelName", new NbtString("first")));
        Path level = work.resolve("level.dat");
        Path backup = work.resolve("level.dat_old");
        Files.copy(level, backup);
        setReadOnly(level);
        setReadOnly(backup);

        try (MinecraftWorld world = openWritable()) {
            world.level().data().setString("LevelName", "second");
            world.saveLevel();
            assertEquals("second", levelName(level));
            assertEquals("first", levelName(backup));

            world.level().data().setString("LevelName", "third");
            world.saveLevel();
            assertEquals("third", levelName(level));
            assertEquals("second", levelName(backup));
        }

        // 読み取り専用の設定は引き継ぐ
        assertFalse(Files.isWritable(level));
        assertFalse(Files.isWritable(backup));
        assertEquals(List.of(), temporaries());
        level.toFile().setWritable(true);
        backup.toFile().setWritable(true);
    }

    @ParameterizedTest
    @ValueSource(strings = {"level.dat", "level.dat_old"})
    void level_datかlevel_dat_oldがフォルダならIOにして何も変えない(String name) throws IOException {
        writeLevel(5023, Map.of());
        Path level = work.resolve("level.dat");

        try (MinecraftWorld world = openWritable()) {
            byte[] before = Files.readAllBytes(level);
            Path folder = work.resolve(name);
            Files.deleteIfExists(folder);
            // 中身が空のフォルダでも置き換えない
            Files.createDirectory(folder);
            List<Path> renamed = new ArrayList<>();
            world.fileOperations = new SafeFiles.Operations() {
                @Override
                public void rename(Path temporary, Path target) throws IOException {
                    renamed.add(target);
                    SafeFiles.Operations.super.rename(temporary, target);
                }
            };

            assertEquals(ErrorCode.IO, codeOf(world::saveLevel));
            assertTrue(Files.isDirectory(folder));
            // 何かを置き換え始める前にやめる
            assertEquals(List.of(), renamed);

            // もう一方は作らないし、書き換えない
            if (name.equals("level.dat")) {
                assertFalse(Files.exists(work.resolve("level.dat_old")));
            } else {
                assertArrayEquals(before, Files.readAllBytes(level));
            }
        }

        assertEquals(List.of(), temporaries());
    }

    @ParameterizedTest
    @ValueSource(strings = {"file", "folder", "link"})
    void level_dat_tmpという名前のものがあっても保存でき触らない(String kind) throws IOException {
        writeLevel(5023, Map.of("LevelName", new NbtString("first")));
        Path temporary = work.resolve("level.dat.tmp");
        Path linked = work.resolve("linked");
        Files.writeString(linked, "linked");

        // 同じ名前のファイル、フォルダ、リンクのどれかを置く
        if (kind.equals("file")) {
            Files.writeString(temporary, "keep");
        } else if (kind.equals("folder")) {
            Files.createDirectory(temporary);
        } else {
            link(temporary, linked);
        }

        try (MinecraftWorld world = openWritable()) {
            world.level().data().setString("LevelName", "second");
            world.saveLevel();
        }

        assertEquals("second", levelName(work.resolve("level.dat")));
        assertEquals("linked", Files.readString(linked));

        // 置いたものはそのまま残る
        if (kind.equals("file")) {
            assertEquals("keep", Files.readString(temporary));
        } else if (kind.equals("folder")) {
            assertTrue(Files.isDirectory(temporary));
        } else {
            assertTrue(Files.isSymbolicLink(temporary));
        }
    }

    @Test
    void level_datとlevel_dat_oldのリンクは残してリンク先を置き換える() throws IOException {
        writeLevel(5023, Map.of("LevelName", new NbtString("first")));
        Path store = Files.createDirectory(work.resolve("store"));
        Path level = work.resolve("level.dat");
        Path backup = work.resolve("level.dat_old");
        Files.move(level, store.resolve("level"));
        Files.copy(store.resolve("level"), store.resolve("old"));
        link(level, store.resolve("level"));
        link(backup, store.resolve("old"));

        try (MinecraftWorld world = openWritable()) {
            world.level().data().setString("LevelName", "second");
            world.saveLevel();
        }

        assertTrue(Files.isSymbolicLink(level));
        assertTrue(Files.isSymbolicLink(backup));
        assertEquals("second", levelName(store.resolve("level")));
        assertEquals("first", levelName(store.resolve("old")));
    }

    @Test
    void 置き換えるlevel_datと退避の権限を保つ() throws IOException {
        assumeTrue(work.getFileSystem().supportedFileAttributeViews().contains("posix"));
        writeLevel(5023, Map.of());
        Path level = work.resolve("level.dat");
        Path backup = work.resolve("level.dat_old");
        Files.setPosixFilePermissions(level, PosixFilePermissions.fromString("rw-------"));

        try (MinecraftWorld world = openWritable()) {
            // level.dat_oldを新しく作るときは、level.datの権限を引き継ぐ
            world.saveLevel();
            assertEquals("rw-------", PosixFilePermissions.toString(Files.getPosixFilePermissions(level)));
            assertEquals("rw-------", PosixFilePermissions.toString(Files.getPosixFilePermissions(backup)));

            // 既にあるlevel.dat_oldは、自分の権限を保つ
            Files.setPosixFilePermissions(backup, PosixFilePermissions.fromString("rw-r-----"));
            world.saveLevel();
            assertEquals("rw-r-----", PosixFilePermissions.toString(Files.getPosixFilePermissions(backup)));
        }
    }

    @Test
    void save_levelは名前を変えたあとにワールドのフォルダを同期する() throws IOException {
        writeLevel(5023, Map.of());
        List<String> events = new ArrayList<>();

        try (MinecraftWorld world = openWritable()) {
            world.fileOperations = new SafeFiles.Operations() {
                @Override
                public void rename(Path temporary, Path target) throws IOException {
                    events.add("rename " + target.getFileName());
                    SafeFiles.Operations.super.rename(temporary, target);
                }

                @Override
                public void syncDirectory(Path directory) {
                    events.add("sync " + directory.equals(work.toAbsolutePath()));
                }
            };
            world.saveLevel();
        }

        assertEquals(List.of("rename level.dat_old", "rename level.dat", "sync true"), events);
    }

    /** level.datへの置き換えだけを失敗させる */
    private static SafeFiles.Operations failingLevelRename(IOException failure, boolean blockCleanup) {
        return new SafeFiles.Operations() {
            @Override
            public void rename(Path temporary, Path target) throws IOException {
                // level.dat以外は、そのまま名前を変える
                if (!target.getFileName().toString().equals("level.dat")) {
                    SafeFiles.Operations.super.rename(temporary, target);
                    return;
                }

                // 後始末も失敗するよう、一時ファイルを空でないフォルダに置き換える
                if (blockCleanup) {
                    Files.delete(temporary);
                    Files.createDirectories(temporary.resolve("keep"));
                }

                throw failure;
            }
        };
    }

    @Test
    void 最後の置き換えに失敗しても一時ファイルを残さない() throws IOException {
        writeLevel(5023, Map.of("LevelName", new NbtString("first")));
        IOException failure = new IOException("置き換えの失敗");
        byte[] before = Files.readAllBytes(work.resolve("level.dat"));

        try (MinecraftWorld world = openWritable()) {
            world.level().data().setString("LevelName", "second");
            world.fileOperations = failingLevelRename(failure, false);

            SpringNbtException error = assertThrows(SpringNbtException.class, world::saveLevel);
            assertEquals(ErrorCode.IO, error.code());
            assertSame(failure, error.getCause());
        }

        assertEquals(List.of(), temporaries());
        assertArrayEquals(before, Files.readAllBytes(work.resolve("level.dat")));
    }

    @Test
    void 後始末の失敗は元のエラーを隠さない() throws IOException {
        writeLevel(5023, Map.of());
        IOException failure = new IOException("置き換えの失敗");

        try (MinecraftWorld world = openWritable()) {
            world.fileOperations = failingLevelRename(failure, true);

            SpringNbtException error = assertThrows(SpringNbtException.class, world::saveLevel);
            assertEquals(ErrorCode.IO, error.code());
            assertSame(failure, error.getCause());
        }

        // 消せなかった一時ファイルは残る
        assertEquals(1, temporaries().size());
    }

    // ------------------------------------------------------------------
    // level.datが通常のファイルでない場合
    // ------------------------------------------------------------------

    @ParameterizedTest
    @ValueSource(strings = {"folder", "folder-link", "fifo", "fifo-link", "socket", "device-link"})
    @Timeout(value = 30, threadMode = Timeout.ThreadMode.SEPARATE_THREAD)
    void level_datが通常のファイルでなければ開くときにIO(String kind) throws IOException, InterruptedException {
        SpecialFiles.place(work.resolve("level.dat"), kind);

        assertEquals(ErrorCode.IO, codeOf(() -> MinecraftWorld.open(work)));
        assertEquals(ErrorCode.IO, codeOf(() -> openWritable()));
    }

    @Test
    @Timeout(value = 30, threadMode = Timeout.ThreadMode.SEPARATE_THREAD)
    void 開いたあとでFIFOに変わったlevel_datは読まずに置き換える() throws IOException, InterruptedException {
        writeLevel(5023, Map.of("LevelName", new NbtString("first")));
        Path level = work.resolve("level.dat");

        try (MinecraftWorld world = openWritable()) {
            Files.delete(level);
            SpecialFiles.fifo(level);
            world.saveLevel();
        }

        assertEquals("first", levelName(level));
        // 通常のファイルでないものは、level.dat_oldへ写さない
        assertFalse(Files.exists(work.resolve("level.dat_old")));
    }

    @Test
    void Windowsではlevel_datの置き換えもやり直す() throws IOException {
        writeLevel(5023, Map.of("LevelName", new NbtString("first")));
        List<Long> pauses = new ArrayList<>();
        AtomicInteger failures = new AtomicInteger(2);

        try (MinecraftWorld world = openWritable()) {
            world.fileOperations = new SafeFiles.Operations() {
                @Override
                public void rename(Path temporary, Path target) throws IOException {
                    // 最初の2回は、ほかのプログラムが開いているときと同じ失敗にする
                    if (failures.getAndDecrement() > 0) {
                        throw new AccessDeniedException(target.toString());
                    }

                    SafeFiles.Operations.super.rename(temporary, target);
                }

                @Override
                public boolean isWindows() {
                    return true;
                }

                @Override
                public void pause(long millis) {
                    pauses.add(millis);
                }
            };
            world.level().data().setString("LevelName", "second");
            world.saveLevel();
        }

        assertEquals(List.of(10L, 20L), pauses);
        assertEquals("second", levelName(work.resolve("level.dat")));
        assertEquals("first", levelName(work.resolve("level.dat_old")));
        assertEquals(List.of(), temporaries());
    }

    // ------------------------------------------------------------------
    // 長すぎる名前
    // ------------------------------------------------------------------

    @Test
    void 長すぎる名前はset_blockとset_biomeがINVALID_ARGUMENTにしてチャンクを変えない() throws IOException {
        makeWorld(new int[] {0, 0});
        String tooLong = "a".repeat(65536);

        try (MinecraftWorld world = openWritable()) {
            Dimension dimension = world.dimension("overworld");
            Chunk chunk = dimension.chunk(0, 0);
            NbtCompound before = chunk.toNbt(null);
            List<BlockState> states = List.of(
                    new BlockState("minecraft:" + tooLong),
                    new BlockState("minecraft:stone", Map.of(tooLong, "a")),
                    new BlockState("minecraft:stone", Map.of("a", tooLong)),
                    // MUTF-8ではU+0000が2バイトになるので、文字数は少なくても超える
                    new BlockState("minecraft:stone", Map.of("\0".repeat(32768), "a")));

            // 名前、プロパティ名、値のどれが長くても置けない
            for (BlockState state : states) {
                assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> dimension.setBlock(0, 0, 0, state)));
                assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> chunk.setBlock(1, 0, 0, state)));
            }

            assertEquals(ErrorCode.INVALID_ARGUMENT,
                    codeOf(() -> dimension.setBiome(0, 0, 0, "minecraft:" + tooLong)));
            assertFalse(chunk.isModified());
            assertEquals(before, chunk.toNbt(null));
            dimension.flush();

            // 65535バイトちょうどのプロパティ名は置ける
            dimension.setBlock(0, 0, 0, new BlockState("minecraft:stone", Map.of("a".repeat(65535), "a")));
            dimension.flush();
        }
    }

    @ParameterizedTest
    @ValueSource(ints = {1519, 5023})
    void 長すぎるプロパティ名はパレット要素にできない(int dataVersion) {
        BlockState state = new BlockState("minecraft:stone", Map.of("a".repeat(65536), "a"));

        assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> state.toNbtForDataVersion(dataVersion)));
    }

    @ParameterizedTest
    @ValueSource(ints = {1519, 5023})
    void 長すぎるブロック名と値はパレット要素にできない(int dataVersion) {
        String tooLong = "a".repeat(65536);
        // ブロック名はプロパティの有無で書く形が変わる
        List<BlockState> states = List.of(
                new BlockState("minecraft:" + tooLong),
                new BlockState("minecraft:" + tooLong, Map.of("a", "a")),
                new BlockState("minecraft:stone", Map.of("a", tooLong)));

        // DataVersionを指定しない変換も同じ結果になる
        for (BlockState state : states) {
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> state.toNbtForDataVersion(dataVersion)));
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(state::toNbt));
        }
    }

    // ------------------------------------------------------------------
    // 要素数とメモリの確保
    // ------------------------------------------------------------------

    @ParameterizedTest
    @ValueSource(ints = {-1, Integer.MIN_VALUE})
    void 要素数が負ならINVALID_ARGUMENT(int entryCount) {
        NbtString air = new NbtString("minecraft:air");
        NbtCompound single = new NbtCompound();
        single.set("palette", stringList("minecraft:air"));
        NbtCompound packed = new NbtCompound();
        packed.set("palette", stringList("minecraft:air", "minecraft:stone"));
        packed.setLongArray("data", new long[0]);
        List<Executable> actions = List.of(
                () -> PalettedContainer.filled(air, entryCount, 4),
                () -> PalettedContainer.fromNbt(single, entryCount, 4, false),
                () -> PalettedContainer.fromNbt(packed, entryCount, 4, false),
                () -> PalettedContainer.fromNbt(packed, entryCount, 4, true),
                () -> BitStorage.create(4, entryCount),
                () -> BitStorage.fromLongs(new long[0], 4, entryCount, false),
                () -> BitStorage.fromLongs(new long[0], 4, entryCount, true),
                () -> BitStorage.longCount(4, entryCount));

        // どの入口でも同じ
        for (Executable action : actions) {
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(action));
        }
    }

    @Test
    void 要素数は0からintの最大値まで受け付ける() {
        NbtString air = new NbtString("minecraft:air");

        assertEquals(0, PalettedContainer.filled(air, 0, 4).entryCount());
        // 単一の値のコンテナは、要素数が大きくても記憶域を持たない
        assertEquals(Integer.MAX_VALUE, PalettedContainer.filled(air, Integer.MAX_VALUE, 4).entryCount());
        assertEquals(0, BitStorage.create(4, 0).toLongs().length);
    }

    @Test
    void メモリを確保できない大きさはINVALID_ARGUMENT() {
        NbtString air = new NbtString("minecraft:air");
        PalettedContainer source = PalettedContainer.filled(air, 64, 1);
        source.set(1, new NbtString("minecraft:stone"));
        NbtCompound packed = source.toNbt();
        BitStorage wide = BitStorage.create(4, 64);
        PalettedContainer container = PalettedContainer.filled(air, 64, 1);
        IntFunction<long[]> original = BitStorage.allocator;
        // 巨大な配列は実際には作らず、確保の失敗だけを起こす
        BitStorage.allocator = length -> {
            throw new OutOfMemoryError("テスト");
        };

        try {
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> BitStorage.create(4, 64)));
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> wide.resize(5)));
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> PalettedContainer.fromNbt(packed, 64, 1, false)));
            assertEquals(ErrorCode.INVALID_ARGUMENT,
                    codeOf(() -> container.set(0, new NbtString("minecraft:dirt"))));
        } finally {
            BitStorage.allocator = original;
        }

        // 記憶域を作れなければ、パレットも増やさない
        assertEquals(List.of(air), container.palette());
        assertEquals(List.of("palette"), List.copyOf(container.toNbt().keys()));
    }

    // ------------------------------------------------------------------
    // コンテナに渡したタグ
    // ------------------------------------------------------------------

    private static NbtCompound named(String name) {
        NbtCompound result = new NbtCompound();
        result.setString("Name", name);
        return result;
    }

    @Test
    void filledとsetとfillは足すタグを複製して持つ() {
        NbtCompound air = named("minecraft:air");
        PalettedContainer container = PalettedContainer.filled(air, 64, 4);
        air.setString("Name", "changed");
        assertEquals(named("minecraft:air"), container.get(0));

        NbtCompound stone = named("minecraft:stone");
        container.set(1, stone);
        stone.setString("Name", "changed");
        assertEquals(named("minecraft:stone"), container.get(1));

        NbtCompound dirt = named("minecraft:dirt");
        container.fill(dirt);
        dirt.setString("Name", "changed");
        assertEquals(named("minecraft:dirt"), container.get(0));
        assertEquals(List.of(named("minecraft:dirt")), container.palette());
    }

    @Test
    void パレットにある値を渡すと持っている要素を使う() {
        PalettedContainer container = PalettedContainer.filled(named("minecraft:air"), 64, 4);
        container.set(1, named("minecraft:stone"));
        NbtTag air = container.get(0);
        NbtTag stone = container.get(1);

        container.set(2, named("minecraft:stone"));
        assertSame(stone, container.get(2));
        container.set(2, named("minecraft:air"));
        assertSame(air, container.get(2));
        container.fill(named("minecraft:stone"));
        assertSame(stone, container.get(0));
        // getとpaletteは、コンテナが持つタグをそのまま返す
        assertSame(stone, container.palette().get(0));
    }

    @Test
    void set_ownedは渡したタグをそのまま持つ() {
        PalettedContainer container = PalettedContainer.filled(named("minecraft:air"), 64, 4);
        NbtCompound stone = named("minecraft:stone");

        // ライブラリの中で作ったタグは、もう一度複製しない
        container.setOwned(1, stone);

        assertSame(stone, container.get(1));
    }
}
