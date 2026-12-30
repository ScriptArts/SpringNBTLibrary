package io.github.scriptarts.springnbt.anvil;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import com.sun.nio.file.ExtendedOpenOption;
import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbt;
import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.SpecialFiles;
import io.github.scriptarts.springnbt.internal.Compressions;
import io.github.scriptarts.springnbt.internal.SafeFiles;
import io.github.scriptarts.springnbt.nbt.NbtByteArray;
import io.github.scriptarts.springnbt.nbt.NbtCompound;
import io.github.scriptarts.springnbt.nbt.NbtInt;
import io.github.scriptarts.springnbt.nbt.NbtString;
import java.io.ByteArrayOutputStream;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.nio.channels.FileChannel;
import java.nio.file.AccessDeniedException;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.FileSystemException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.NoSuchFileException;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.nio.file.attribute.PosixFilePermissions;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Base64;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.function.BooleanSupplier;
import java.util.function.Supplier;
import java.util.stream.Stream;
import java.util.zip.GZIPOutputStream;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;
import org.junit.jupiter.api.condition.DisabledOnOs;
import org.junit.jupiter.api.condition.EnabledOnOs;
import org.junit.jupiter.api.condition.OS;
import org.junit.jupiter.api.function.Executable;
import org.junit.jupiter.api.io.TempDir;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;
import org.junit.jupiter.params.provider.ValueSource;

/**
 * Anvilリージョンファイルの読み書き
 *
 * <p>他言語版と同じ検証項目を持つ
 * 共通テストベクタによる言語間比較は{@code spec/run-conformance.sh}が担当し、
 * ここではAPIの振る舞いを直接確かめる
 */
class RegionFileTest {

    @TempDir
    Path work;

    /** 共通テストベクタのディレクトリ */
    private static Path vectorDir(String name) {
        Path current = Path.of("").toAbsolutePath();

        // 実行ディレクトリからリポジトリ直下まで遡ってspec/testdataを探す
        while (current != null) {
            Path candidate = current.resolve("spec").resolve("testdata").resolve("anvil").resolve(name);

            if (Files.isDirectory(candidate)) {
                return candidate;
            }

            current = current.getParent();
        }

        throw new IllegalStateException("テストベクタが見つからない: anvil/" + name);
    }

    /** ベクタを一時ディレクトリへ複製し、書き込みテストで原本を汚さないようにする */
    private Path copyVector(String name) throws IOException {
        Path source = vectorDir(name);
        Path destination = work.resolve(name);
        Files.createDirectories(destination);

        try (Stream<Path> files = Files.list(source)) {
            for (Path file : files.toList()) {
                Files.copy(file, destination.resolve(file.getFileName()));
            }
        }

        return destination;
    }

    private static NbtCompound sampleChunk(int x, int z) {
        NbtCompound chunk = new NbtCompound();
        chunk.set("DataVersion", new NbtInt(SpringNbt.TARGET_DATA_VERSION));
        chunk.set("xPos", new NbtInt(x));
        chunk.set("zPos", new NbtInt(z));
        chunk.set("yPos", new NbtInt(-4));
        chunk.set("Status", new NbtString("minecraft:full"));
        return chunk;
    }

    @Test
    void 読み書きのフォルダは書き出すときにだけ無いディレクトリを作る() {
        Path missing = work.resolve("missing").resolve("region");

        // 読むだけなら、無いディレクトリは作らない
        try (RegionFolder folder = RegionFolder.open(missing, RegionFileMode.READ_WRITE)) {
            assertNull(folder.readChunk(0, 0));
        }

        assertFalse(Files.exists(missing));

        // 書き出すときに作る
        try (RegionFolder folder = RegionFolder.open(missing, RegionFileMode.READ_WRITE)) {
            folder.writeChunk(0, 0, sampleChunk(0, 0));
        }

        try (RegionFolder reopened = RegionFolder.open(missing)) {
            assertEquals(0, reopened.readChunk(0, 0).getInt("xPos"));
        }
    }

    @Test
    void キャッシュ上限を超えると古いリージョンから閉じる() {
        // 上限2で4リージョンへ書く
        // 古いものは閉じられるが、内容は失われない
        try (RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, 2)) {
            for (int region = 0; region < 4; region++) {
                folder.writeChunk(region * 32, 0, sampleChunk(region * 32, 0));
                assertTrue(folder.cachedRegionCount() <= 2);
            }

            folder.flush();
        }

        // 追い出されたリージョンも、書き出されてから閉じられている
        try (RegionFolder reopened = RegionFolder.open(work)) {
            assertEquals(4, reopened.regionPositions().size());

            for (int region = 0; region < 4; region++) {
                assertEquals(region * 32, reopened.readChunk(region * 32, 0).getInt("xPos"));
            }
        }
    }

    @Test
    void キャッシュ上限が0以下ならINVALID_ARGUMENT() {
        SpringNbtException error = assertThrows(SpringNbtException.class,
                () -> RegionFolder.open(work, RegionFileMode.READ_ONLY, 0));
        assertEquals(ErrorCode.INVALID_ARGUMENT, error.code());
    }

    /**
     * 圧縮しても縮まないバイト列を作る
     * サイズを狙いどおりに制御できるようにするため
     */
    private static byte[] incompressible(int length) {
        byte[] result = new byte[length];
        int state = 0x12345678;

        // 線形合同法で疑似乱数を作る
        // テストの再現性を保つため、固定の種を使う
        for (int index = 0; index < length; index++) {
            state = (state * 1664525) + 1013904223;
            result[index] = (byte) (state >>> 24);
        }

        return result;
    }

    private static ErrorCode codeOf(Runnable action) {
        return assertThrows(SpringNbtException.class, action::run).code();
    }

    // -- 座標計算 -----------------------------------------------------------

    @ParameterizedTest
    @CsvSource({
        "0, 0, 0, 0, 0, 0",
        "31, 31, 0, 0, 31, 31",
        "32, 32, 1, 1, 0, 0",
        "-1, -1, -1, -1, 31, 31",
        "-32, -32, -1, -1, 0, 0",
        "-33, -33, -2, -2, 31, 31",
    })
    void chunkPositionMathHandlesNegativeCoordinates(
            int chunkX, int chunkZ, int regionX, int regionZ, int localX, int localZ) {
        ChunkPos position = new ChunkPos(chunkX, chunkZ);

        // 算術右シフトなので負の座標でも正しく求まる
        assertEquals(new RegionPos(regionX, regionZ), position.region());
        assertEquals(localX, position.localX());
        assertEquals(localZ, position.localZ());
        assertEquals(localX + (localZ * 32), position.index());
    }

    @Test
    void regionFileNameRoundtrips() {
        assertEquals("r.-1.2.mca", new RegionPos(-1, 2).fileName());
        assertEquals(new RegionPos(-1, 2), RegionPos.fromFileName("r.-1.2.mca"));

        // 形式が違うものは受け付けない
        assertNull(RegionPos.fromFileName("r.0.0.mcr"));
        assertNull(RegionPos.fromFileName("region.mca"));
        assertNull(RegionPos.fromFileName("r.a.0.mca"));
    }

    // -- 読み込み -----------------------------------------------------------

    @Test
    void emptyRegionHasNoChunks() {
        try (RegionFile region = RegionFile.open(vectorDir("empty").resolve("r.0.0.mca"))) {
            assertTrue(region.chunkPositions().isEmpty());
            assertFalse(region.hasChunk(0, 0));
            assertNull(region.readChunk(0, 0));
        }
    }

    @Test
    void readsSingleChunk() {
        try (RegionFile region = RegionFile.open(vectorDir("single_chunk").resolve("r.0.0.mca"))) {
            assertEquals(List.of(new ChunkPos(0, 0)), region.chunkPositions());
            assertTrue(region.hasChunk(0, 0));

            NbtCompound chunk = region.readChunk(0, 0);
            assertNotNull(chunk);
            assertEquals(5023, chunk.getInt("DataVersion"));
            assertEquals("minecraft:full", chunk.getString("Status"));
            assertEquals(1700000000, region.timestamp(0, 0));
        }
    }

    @Test
    void readsEveryCompressionScheme() {
        try (RegionFile region =
                RegionFile.open(vectorDir("mixed_compression").resolve("r.0.0.mca"))) {
            assertEquals(ChunkCompression.GZIP, region.readChunkRaw(0, 0).compression());
            assertEquals(ChunkCompression.ZLIB, region.readChunkRaw(1, 0).compression());
            assertEquals(ChunkCompression.NONE, region.readChunkRaw(2, 0).compression());

            // 方式が違っても中身は同じように読める
            for (int x = 0; x < 3; x++) {
                assertEquals(x, region.readChunk(x, 0).getInt("xPos"));
            }
        }
    }

    @Test
    void readsLz4Chunks() {
        try (RegionFile region = RegionFile.open(vectorDir("lz4").resolve("r.0.0.mca"))) {
            // 1ブロック / 2ブロック連結 / 無圧縮ブロック / 重なりのあるマッチ
            for (int x = 0; x < 4; x++) {
                assertEquals(ChunkCompression.LZ4, region.readChunkRaw(x, 0).compression());
                assertEquals(x, region.readChunk(x, 0).getInt("xPos"));
            }

            // 同じバイトの繰り返しは、重なりのあるマッチとして詰められている
            assertEquals("A".repeat(4000), region.readChunk(3, 0).getString("filler"));
        }
    }

    @Test
    void rejectsLz4BlockWithBrokenMagic() {
        try (RegionFile region =
                RegionFile.open(vectorDir("lz4_bad_magic").resolve("r.0.0.mca"))) {
            SpringNbtException error =
                    assertThrows(SpringNbtException.class, () -> region.readChunk(0, 0));
            assertEquals(ErrorCode.MALFORMED_DATA, error.code());
        }
    }

    @Test
    void truncatedGzipChunkIsMalformedData() throws IOException {
        Path path = copyVector("lz4").resolve("r.0.0.mca");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            // GZipのヘッダだけで本体が無い、途中で切れたチャンク
            byte[] truncated = { 0x1F, (byte) 0x8B, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, (byte) 0xFF };
            region.writeChunkRaw(0, 0, new RawChunk(ChunkCompression.GZIP, truncated));

            SpringNbtException error = assertThrows(SpringNbtException.class, () -> region.readChunk(0, 0));
            assertEquals(ErrorCode.MALFORMED_DATA, error.code());
        }
    }

    @Test
    void writingLz4IsRejected() throws IOException {
        Path path = copyVector("lz4").resolve("r.0.0.mca");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            // LZ4は読み込みのみ対応なので、圧縮して書き出すことはできない
            NbtCompound chunk = region.readChunk(0, 0);
            SpringNbtException error = assertThrows(
                    SpringNbtException.class,
                    () -> region.writeChunk(0, 0, chunk, ChunkCompression.LZ4));
            assertEquals(ErrorCode.UNSUPPORTED_FEATURE, error.code());
        }
    }

    @Test
    void untouchedLz4ChunksKeepTheirCompression() throws IOException {
        Path path = copyVector("lz4").resolve("r.0.0.mca");
        byte[] before = Files.readAllBytes(path);

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            // 触らずに閉じるだけ
            // 生バイトに手を加えないので、LZ4のまま残る
            assertNotNull(region);
        }

        assertArrayEquals(before, Files.readAllBytes(path));
    }

    @Test
    void readsChunkStoredInExternalFile() {
        try (RegionFile region =
                RegionFile.open(vectorDir("external_mcc").resolve("r.0.0.mca"))) {
            RawChunk raw = region.readChunkRaw(0, 0);
            assertNotNull(raw);
            assertTrue(raw.external());
            assertEquals(ChunkCompression.ZLIB, raw.compression());
            assertEquals("minecraft:full", region.readChunk(0, 0).getString("Status"));
        }
    }

    @ParameterizedTest
    @ValueSource(strings = {
        "bad_offset", "overlapping_sectors", "offset_out_of_file", "truncated_chunk",
        "truncated_length",
    })
    void brokenHeadersAreRejected(String vector) {
        assertEquals(ErrorCode.MALFORMED_DATA,
                codeOf(() -> RegionFile.open(vectorDir(vector).resolve("r.0.0.mca")).close()));
    }

    @ParameterizedTest
    @CsvSource({"unaligned_tail, 2", "unaligned_extra_byte, 1"})
    void unalignedFileIsReadAsIfPaddedWithZeros(String vector, int chunkCount) throws IOException {
        Path path = vectorDir(vector).resolve("r.0.0.mca");
        byte[] original = Files.readAllBytes(path);

        // 長さが4096の倍数でないことを前提にしたベクタ
        assertTrue(original.length % RegionFile.SECTOR_SIZE != 0);

        try (RegionFile region = RegionFile.open(path)) {
            List<ChunkPos> positions = region.chunkPositions();
            assertEquals(chunkCount, positions.size());

            // すべてのチャンクを最後まで読めること
            for (ChunkPos position : positions) {
                assertEquals(position.x(),
                        region.readChunk(position.x(), position.z()).getInt("xPos"));
            }

            // 組み立て直すと、元のバイト列の後ろに次のセクタ境界までゼロが続く
            int padding = RegionFile.SECTOR_SIZE - (original.length % RegionFile.SECTOR_SIZE);
            assertArrayEquals(Arrays.copyOf(original, original.length + padding), region.toBytes());
        }
    }

    @Test
    void unalignedFileIsNotRewrittenWithoutChanges() throws IOException {
        Path directory = copyVector("unaligned_tail");
        Path path = directory.resolve("r.0.0.mca");
        byte[] original = Files.readAllBytes(path);

        // 読み書きで開いても、変えなければ書き出しても閉じてもファイルは元のまま
        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.readChunk(1, 0);
            region.flush();
        }

        // ワールドが使うフォルダの書き出しでも同じ
        try (RegionFolder folder = RegionFolder.open(directory, RegionFileMode.READ_WRITE)) {
            folder.readChunk(1, 0);
            folder.flush();
        }

        assertArrayEquals(original, Files.readAllBytes(path));
    }

    @Test
    void writingToUnalignedFilePadsItToSectorBoundary() throws IOException {
        Path path = copyVector("unaligned_tail").resolve("r.0.0.mca");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunk(2, 0, sampleChunk(2, 0));
        }

        // 書き出したファイルは4096の倍数になり、元からあったチャンクも読める
        assertEquals(0, Files.size(path) % RegionFile.SECTOR_SIZE);

        try (RegionFile reopened = RegionFile.open(path)) {
            assertEquals(3, reopened.chunkPositions().size());
            assertEquals(0, reopened.readChunk(0, 0).getInt("xPos"));
            assertEquals(1, reopened.readChunk(1, 0).getInt("xPos"));
            assertEquals(2, reopened.readChunk(2, 0).getInt("xPos"));
        }
    }

    @Test
    void chunkOutsideTheRegionIsRejected() {
        try (RegionFile region = RegionFile.open(vectorDir("empty").resolve("r.0.0.mca"))) {
            // r.0.0が担当するのは0..31の範囲だけ
            assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> region.hasChunk(32, 0)));
        }
    }

    @Test
    void readOnlyRegionRejectsWrites() {
        try (RegionFile region = RegionFile.open(vectorDir("empty").resolve("r.0.0.mca"))) {
            assertEquals(ErrorCode.INVALID_ARGUMENT,
                    codeOf(() -> region.writeChunk(0, 0, sampleChunk(0, 0))));
        }
    }

    // -- 書き込み -----------------------------------------------------------

    @Test
    void openingAndFlushingWithoutChangesKeepsBytesIdentical() throws IOException {
        // 触っていないチャンクの配置を保つことが、既存ワールドをおかしくしないための前提になる
        Path path = copyVector("fragmented").resolve("r.0.0.mca");
        byte[] original = Files.readAllBytes(path);

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.flush();
        }

        assertArrayEquals(original, Files.readAllBytes(path));
    }

    @Test
    void writesAndReadsBackAChunk() throws IOException {
        Path path = work.resolve("r.0.0.mca");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunk(3, 4, sampleChunk(3, 4));
            region.flush();
        }

        try (RegionFile reopened = RegionFile.open(path)) {
            assertTrue(reopened.hasChunk(3, 4));
            assertEquals(3, reopened.readChunk(3, 4).getInt("xPos"));
        }

        // 書き出したファイルは必ずセクタ境界に揃う
        assertEquals(0, Files.size(path) % RegionFile.SECTOR_SIZE);
    }

    @Test
    void rewritingTheSameSizeKeepsTheChunkInPlace() throws IOException {
        Path path = copyVector("fragmented").resolve("r.0.0.mca");
        long originalLength = Files.size(path);

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            // 同じ内容を書き直すので、必要セクタ数は変わらない
            region.writeChunk(0, 0, region.readChunk(0, 0));
            region.flush();
        }

        // その場で上書きされるので、ファイルは伸びない
        assertEquals(originalLength, Files.size(path));

        try (RegionFile reopened = RegionFile.open(path)) {
            assertEquals(3, reopened.chunkPositions().size());
        }
    }

    @Test
    void growingChunkIsRelocatedWithoutBreakingOthers() throws IOException {
        Path path = copyVector("fragmented").resolve("r.0.0.mca");

        // 5セクタぶんになる大きなチャンクを作る
        NbtCompound big = sampleChunk(0, 0);
        big.set("filler", new NbtByteArray(incompressible(5 * RegionFile.SECTOR_SIZE)));

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunk(0, 0, big);
            region.flush();
        }

        try (RegionFile reopened = RegionFile.open(path)) {
            // 動かした結果、他の2チャンクがおかしくなっていないこと
            assertEquals(3, reopened.chunkPositions().size());
            assertEquals(5, reopened.readChunk(5, 3).getInt("xPos"));
            assertEquals(31, reopened.readChunk(31, 31).getInt("xPos"));
            assertEquals(5 * RegionFile.SECTOR_SIZE,
                    reopened.readChunk(0, 0).getByteArray("filler").length);
        }
    }

    @Test
    void deletedChunkDisappearsAndOthersSurvive() throws IOException {
        Path path = copyVector("fragmented").resolve("r.0.0.mca");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            assertTrue(region.deleteChunk(5, 3));
            assertFalse(region.deleteChunk(5, 3));
            region.flush();
        }

        try (RegionFile reopened = RegionFile.open(path)) {
            assertFalse(reopened.hasChunk(5, 3));
            assertEquals(0, reopened.timestamp(5, 3));
            assertEquals(2, reopened.chunkPositions().size());
        }
    }

    @Test
    void freedSectorsAreReused() throws IOException {
        Path path = copyVector("fragmented").resolve("r.0.0.mca");
        long originalLength = Files.size(path);

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.deleteChunk(5, 3);
            region.writeChunk(7, 7, sampleChunk(7, 7));
            region.flush();
        }

        // 空いたセクタへ収まるので、ファイルは伸びない
        assertEquals(originalLength, Files.size(path));

        try (RegionFile reopened = RegionFile.open(path)) {
            assertEquals(7, reopened.readChunk(7, 7).getInt("xPos"));
        }
    }

    @Test
    void optimizeCompactsTheFile() throws IOException {
        Path path = copyVector("fragmented").resolve("r.0.0.mca");
        long originalLength = Files.size(path);

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.optimize();
            region.flush();
        }

        long optimizedLength = Files.size(path);

        // 隙間が詰まるぶん小さくなる
        assertTrue(optimizedLength < originalLength,
                "詰め直しても縮んでいない: " + originalLength + " -> " + optimizedLength);
        assertEquals(0, optimizedLength % RegionFile.SECTOR_SIZE);

        try (RegionFile reopened = RegionFile.open(path)) {
            assertEquals(3, reopened.chunkPositions().size());
            assertEquals(1700000000, reopened.timestamp(0, 0));
            assertEquals(31, reopened.readChunk(31, 31).getInt("xPos"));
        }
    }

    @Test
    void hugeChunkGoesToExternalFileAndComesBack() throws IOException {
        Path path = work.resolve("r.0.0.mca");

        // 1MiBを超えるよう、圧縮しても縮まないデータを詰める
        NbtCompound huge = sampleChunk(1, 2);
        huge.set("filler", new NbtByteArray(incompressible(1200 * 1024)));

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunk(1, 2, huge, ChunkCompression.NONE);
            region.flush();
        }

        Path external = work.resolve("c.1.2.mcc");
        assertTrue(Files.exists(external), "外部ファイルへ退避されていない");

        try (RegionFile reopened = RegionFile.open(path)) {
            assertTrue(reopened.readChunkRaw(1, 2).external());
            assertEquals(1200 * 1024, reopened.readChunk(1, 2).getByteArray("filler").length);
        }

        // 小さく書き直すと内部へ戻り、外部ファイルは消える
        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunk(1, 2, sampleChunk(1, 2));
            region.flush();
        }

        assertFalse(Files.exists(external), "内部へ戻ったのに外部ファイルが残っている");

        try (RegionFile finalRegion = RegionFile.open(path)) {
            assertFalse(finalRegion.readChunkRaw(1, 2).external());
        }
    }

    @Test
    void timestampCanBeSetExplicitly() {
        Path path = work.resolve("r.0.0.mca");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunk(0, 0, sampleChunk(0, 0));
            region.setTimestamp(0, 0, 1234567890);
            region.flush();
        }

        try (RegionFile reopened = RegionFile.open(path)) {
            assertEquals(1234567890, reopened.timestamp(0, 0));
        }
    }

    // -- RegionFolder -------------------------------------------------------

    @Test
    void folderResolvesChunksAcrossRegions() {
        try (RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE)) {
            folder.writeChunk(0, 0, sampleChunk(0, 0));
            folder.writeChunk(-1, -1, sampleChunk(-1, -1));
            folder.writeChunk(40, 40, sampleChunk(40, 40));
            folder.flush();
        }

        // 3つの異なるリージョンへ振り分けられる
        assertTrue(Files.exists(work.resolve("r.0.0.mca")));
        assertTrue(Files.exists(work.resolve("r.-1.-1.mca")));
        assertTrue(Files.exists(work.resolve("r.1.1.mca")));

        try (RegionFolder reopened = RegionFolder.open(work)) {
            assertEquals(3, reopened.regionPositions().size());
            assertEquals(3, reopened.chunkPositions().size());
            assertEquals(-1, reopened.readChunk(-1, -1).getInt("xPos"));
            assertNull(reopened.readChunk(100, 100));
            assertFalse(reopened.hasChunk(100, 100));
        }
    }

    // -- 書き出しの安全性 ---------------------------------------------------

    /**
     * リージョンの中に収まる本体の上限
     * 超えると.mccへ退避する
     */
    private static final int MAX_INLINE = (255 * RegionFile.SECTOR_SIZE) - 5;

    /** .mccへ退避される大きさのデータを作る */
    private static byte[] externalBytes(int fill) {
        return filled(1100000, fill);
    }

    private static byte[] filled(int length, int fill) {
        byte[] result = new byte[length];
        Arrays.fill(result, (byte) fill);
        return result;
    }

    private static RawChunk raw(byte[] data) {
        return new RawChunk(ChunkCompression.NONE, data);
    }

    private static byte[] readData(RegionFile region, int chunkX, int chunkZ) {
        RawChunk raw = region.readChunkRaw(chunkX, chunkZ);
        assertNotNull(raw);
        return raw.data();
    }

    /** ディレクトリの中身を、名前と内容の組にする */
    private static List<String> snapshot(Path directory) throws IOException {
        List<String> result = new ArrayList<>();

        // 直下の要素をすべて調べる
        for (String name : names(directory)) {
            Path path = directory.resolve(name);

            // ディレクトリは内容を持たない
            if (Files.isDirectory(path)) {
                result.add(name + " directory");
                continue;
            }

            result.add(name + " " + Base64.getEncoder().encodeToString(Files.readAllBytes(path)));
        }

        return result;
    }

    private static List<String> names(Path directory) throws IOException {
        try (Stream<Path> files = Files.list(directory)) {
            return files.map(path -> path.getFileName().toString()).sorted().toList();
        }
    }

    private static void assertIo(Executable action) {
        SpringNbtException error = assertThrows(SpringNbtException.class, action);
        assertEquals(ErrorCode.IO, error.code());
    }

    private static boolean canWrite(Path path) {
        try (FileChannel channel = FileChannel.open(path, StandardOpenOption.WRITE)) {
            return true;
        } catch (IOException error) {
            return false;
        }
    }

    private static boolean canCreateIn(Path directory) {
        Path probe = directory.resolve("probe");

        try {
            Files.createFile(probe);
            Files.delete(probe);
            return true;
        } catch (IOException error) {
            return false;
        }
    }

    private static void setMode(Path path, String mode) throws IOException {
        // 権限はPOSIXにしか無い
        if (path.getFileSystem().supportedFileAttributeViews().contains("posix")) {
            Files.setPosixFilePermissions(path, PosixFilePermissions.fromString(mode));
        }
    }

    private static String mode(Path path) throws IOException {
        return PosixFilePermissions.toString(Files.getPosixFilePermissions(path));
    }

    /** 権限を変え、制限が効かない環境（rootやWindowsなど）ではテストを飛ばす */
    private static void restrict(Path path, String restricted, BooleanSupplier enforced) throws IOException {
        assumeTrue(path.getFileSystem().supportedFileAttributeViews().contains("posix"));
        String original = mode(path);
        setMode(path, restricted);

        if (enforced.getAsBoolean()) {
            return;
        }

        setMode(path, original);
        assumeTrue(false, "この環境では権限による制限が効かない");
    }

    /** 小さいチャンクと外部のチャンクを1つずつ持つリージョンを作る */
    private static Path makeRegion(Path directory) {
        Path path = directory.resolve("r.0.0.mca");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunkRaw(0, 0, raw(externalBytes(1)));
            region.writeChunk(1, 0, sampleChunk(1, 0));
        }

        return path;
    }

    @Test
    void 書き出すまで外部ファイルに触らない() throws IOException {
        Path path = makeRegion(work);
        List<String> before = snapshot(work);

        // 削除しても、書き出すまでは.mccが残る
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        assertTrue(region.deleteChunk(0, 0));
        assertNull(region.readChunkRaw(0, 0));
        assertEquals(before, snapshot(work));

        // 小さく書き直しても、書き出すまでは.mccが残る
        region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.writeChunk(0, 0, sampleChunk(0, 0));
        assertFalse(region.readChunkRaw(0, 0).external());
        assertEquals(before, snapshot(work));

        // 大きいまま書き直すと、書き出す前でも新しい内容が読める
        region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.writeChunkRaw(0, 0, raw(externalBytes(2)));
        assertArrayEquals(externalBytes(2), readData(region, 0, 0));
        assertTrue(region.readChunkRaw(0, 0).external());
        assertEquals(before, snapshot(work));

        // 書き出さずに捨てたので、ディスクには元の内容が残る
        assertArrayEquals(externalBytes(1), readData(RegionFile.open(path), 0, 0));
    }

    @Test
    void 新しい外部ファイルは書き出したときにできる() throws IOException {
        Path path = work.resolve("r.0.0.mca");
        Path external = work.resolve("c.0.0.mcc");
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        byte[] data = externalBytes(3);
        region.writeChunkRaw(0, 0, raw(data));
        // 書き込んだあとに呼び出し側の配列を変えても、影響しない
        Arrays.fill(data, (byte) 0);
        assertEquals(List.of(), names(work));
        assertArrayEquals(externalBytes(3), readData(region, 0, 0));

        // 詰め直しても、メモリに置いた内容は失われない
        region.optimize();
        assertArrayEquals(externalBytes(3), readData(region, 0, 0));
        region.flush();
        assertArrayEquals(externalBytes(3), Files.readAllBytes(external));

        // 書き出す前に消した外部のチャンクは、ファイルを作らない
        region.writeChunkRaw(1, 0, raw(externalBytes(4)));
        assertTrue(region.deleteChunk(1, 0));
        region.close();
        assertEquals(List.of("c.0.0.mcc", "r.0.0.mca"), names(work));
    }

    /** 開いたままのファイルを、先頭から読み直す */
    private static byte[] readHeld(FileChannel channel) throws IOException {
        ByteBuffer buffer = ByteBuffer.allocate((int) channel.size());
        channel.position(0);

        // すべて読み終えるまで繰り返す
        while (buffer.hasRemaining() && channel.read(buffer) >= 0) {
            continue;
        }

        return buffer.array();
    }

    @Test
    @DisabledOnOs(OS.WINDOWS)
    void 書き直さずにファイルを置き換える() throws IOException {
        Path path = makeRegion(work);
        Path external = work.resolve("c.0.0.mcc");
        byte[] oldRegion = Files.readAllBytes(path);

        // 置き換え前のファイルを開いたままにすると、上書きされていないことが分かる
        try (FileChannel heldRegion = FileChannel.open(path, StandardOpenOption.READ);
             FileChannel heldExternal = FileChannel.open(external, StandardOpenOption.READ)) {
            try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
                region.writeChunkRaw(0, 0, raw(externalBytes(5)));
                region.writeChunk(2, 0, sampleChunk(2, 0));
            }

            assertArrayEquals(oldRegion, readHeld(heldRegion));
            assertArrayEquals(externalBytes(1), readHeld(heldExternal));
        }

        assertArrayEquals(externalBytes(5), Files.readAllBytes(external));
        assertEquals(List.of("c.0.0.mcc", "r.0.0.mca"), names(work));
    }

    @Test
    void 書き込み禁止のリージョンは置き換えずやり直せる() throws IOException {
        Path path = makeRegion(work);
        List<String> before = snapshot(work);
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.writeChunkRaw(0, 0, raw(externalBytes(6)));
        region.writeChunk(1, 0, sampleChunk(1, 0));
        restrict(path, "r--r--r--", () -> !canWrite(path));

        // 書き込み禁止のファイルは置き換えず、何も変えない
        assertIo(region::flush);
        assertEquals(before, snapshot(work));
        assertIo(region::close);

        // 原因を取り除けば、もう一度書き出せる
        setMode(path, "rw-r--r--");
        region.close();

        try (RegionFile reopened = RegionFile.open(path)) {
            assertArrayEquals(externalBytes(6), readData(reopened, 0, 0));
            assertEquals(1, reopened.readChunk(1, 0).getInt("xPos"));
        }
    }

    @Test
    void ファイルの場所のディレクトリはIO() throws IOException {
        Path path = work.resolve("r.0.0.mca");
        Path external = work.resolve("c.0.0.mcc");
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.writeChunkRaw(0, 0, raw(externalBytes(7)));

        // .mcaの場所にディレクトリがある
        Files.createDirectory(path);
        assertIo(region::flush);
        assertEquals(List.of("r.0.0.mca directory"), snapshot(work));
        Files.delete(path);

        // .mccの場所にディレクトリがある
        Files.createDirectory(external);
        assertIo(region::flush);
        assertEquals(List.of("c.0.0.mcc directory"), snapshot(work));
        Files.delete(external);

        region.flush();
        assertEquals(List.of("c.0.0.mcc", "r.0.0.mca"), names(work));

        // 消すはずの.mccの場所がディレクトリなら、何も変えない
        String before = Base64.getEncoder().encodeToString(Files.readAllBytes(path));
        assertTrue(region.deleteChunk(0, 0));
        Files.delete(external);
        Files.createDirectory(external);
        assertIo(region::flush);
        assertEquals(List.of("c.0.0.mcc directory", "r.0.0.mca " + before), snapshot(work));
        Files.delete(external);
        region.close();

        // ディレクトリはリージョンファイルとして開けない
        Path directory = work.resolve("r.5.0.mca");
        Files.createDirectory(directory);
        assertIo(() -> RegionFile.open(directory, RegionFileMode.READ_WRITE));
        assertIo(() -> RegionFile.open(directory, RegionFileMode.READ_ONLY));
    }

    @Test
    void 一時ファイルを書いたあとの失敗では何も残さない() throws IOException {
        Path regionDirectory = Files.createDirectory(work.resolve("region"));
        Path store = Files.createDirectory(work.resolve("store"));
        Path path = regionDirectory.resolve("r.0.0.mca");
        Path target = store.resolve("data.mca");

        try (RegionFile first = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            first.writeChunk(1, 0, sampleChunk(1, 0));
        }

        // .mcaを別のディレクトリへ移し、シンボリックリンクにする
        Files.move(path, target);

        try {
            Files.createSymbolicLink(path, Path.of("..", "store", "data.mca"));
        } catch (IOException | UnsupportedOperationException error) {
            assumeTrue(false, "シンボリックリンクを作れない");
        }

        String original = Base64.getEncoder().encodeToString(Files.readAllBytes(target));
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.writeChunkRaw(0, 0, raw(externalBytes(8)));

        // .mccの一時ファイルを書いたあと、.mcaの一時ファイルを作れない
        restrict(store, "r-xr-xr-x", () -> !canCreateIn(store));
        assertIo(region::flush);
        assertEquals(List.of("r.0.0.mca"), names(regionDirectory));
        assertEquals(List.of("data.mca " + original), snapshot(store));

        setMode(store, "rwxr-xr-x");
        region.close();
        assertTrue(Files.isSymbolicLink(path));
        assertEquals(List.of("c.0.0.mcc", "r.0.0.mca"), names(regionDirectory));
        assertEquals(List.of("data.mca"), names(store));
        assertArrayEquals(externalBytes(8), readData(RegionFile.open(path), 0, 0));
    }

    /** 所有者とグループの番号を"uid:gid"の形で返す */
    private static String owner(Path path) throws IOException {
        return Files.getAttribute(path, "unix:uid") + ":" + Files.getAttribute(path, "unix:gid");
    }

    private static void setOwner(Path path, int uid, int gid) throws IOException {
        Files.setAttribute(path, "unix:uid", uid);
        Files.setAttribute(path, "unix:gid", gid);
    }

    /**
     * 新しく作るファイルとは違う所有者とグループを返す
     * 用意できない環境ではnull
     */
    private static int[] otherOwner(Path directory) throws IOException, InterruptedException {
        Path probe = Files.createFile(directory.resolve("owner-probe"));

        // 所有者はPOSIXにしか無い
        if (!probe.getFileSystem().supportedFileAttributeViews().contains("unix")) {
            return null;
        }

        int uid = (Integer) Files.getAttribute(probe, "unix:uid");
        int gid = (Integer) Files.getAttribute(probe, "unix:gid");

        // rootなら所有者も変えられる
        if (uid == 0) {
            return new int[] {1234, 1234};
        }

        Process process = new ProcessBuilder("id", "-G").start();
        String groups = new String(process.getInputStream().readAllBytes(), StandardCharsets.UTF_8);
        process.waitFor();

        // 一般の利用者は、所属している別のグループへだけ変えられる
        for (String text : groups.trim().split(" ")) {
            int other = Integer.parseInt(text);

            // 新しいファイルと同じグループでは確かめられない
            if (other == gid) {
                continue;
            }

            try {
                Files.setAttribute(probe, "unix:gid", other);
            } catch (IOException error) {
                continue;
            }

            return new int[] {uid, other};
        }

        return null;
    }

    @Test
    void 置き換えても所有者とグループを保つ() throws IOException, InterruptedException {
        Path path = makeRegion(work);
        Path external = work.resolve("c.0.0.mcc");
        int[] owner = otherOwner(work);
        assumeTrue(owner != null, "違う所有者やグループを用意できない");
        setOwner(path, owner[0], owner[1]);
        setOwner(external, owner[0], owner[1]);
        setMode(path, "rw-rw----");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunkRaw(0, 0, raw(externalBytes(9)));
        }

        // 置き換えたファイルが元の所有者とグループを引き継ぐ
        assertEquals(owner[0] + ":" + owner[1], owner(path));
        assertEquals(owner[0] + ":" + owner[1], owner(external));
        // 所有者を変えたあとも、権限は元のまま
        assertEquals("rw-rw----", mode(path));
    }

    @Test
    void 置き換えても権限とシンボリックリンクを保つ() throws IOException {
        Path path = makeRegion(work);
        Path external = work.resolve("c.0.0.mcc");
        setMode(path, "rw-------");
        setMode(external, "rw-r-----");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunkRaw(0, 0, raw(externalBytes(9)));
        }

        // POSIXでは、置き換えたファイルが元の権限を引き継ぐ
        if (path.getFileSystem().supportedFileAttributeViews().contains("posix")) {
            assertEquals("rw-------", mode(path));
            assertEquals("rw-r-----", mode(external));
        }

        // .mccもシンボリックリンクならリンク先を置き換える
        Path target = work.resolve("data.bin");
        Files.move(external, target);

        try {
            Files.createSymbolicLink(external, Path.of("data.bin"));
        } catch (IOException | UnsupportedOperationException error) {
            assumeTrue(false, "シンボリックリンクを作れない");
        }

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunkRaw(0, 0, raw(externalBytes(10)));
        }

        assertTrue(Files.isSymbolicLink(external));
        assertArrayEquals(externalBytes(10), Files.readAllBytes(target));
    }

    @Test
    void ディレクトリのリンクの中の相対リンクもOSと同じようにたどる() throws IOException {
        Path regionDirectory = Files.createDirectories(work.resolve("real").resolve("region"));
        Path store = Files.createDirectory(work.resolve("real").resolve("store"));
        Path target = Files.createFile(store.resolve("data.mca"));

        // ディレクトリのリンクの中に、相対パスで".."を含むリンクを置く
        try {
            Files.createSymbolicLink(regionDirectory.resolve("r.0.0.mca"), Path.of("..", "store", "data.mca"));
            Files.createSymbolicLink(work.resolve("link"), Path.of("real", "region"));
        } catch (IOException | UnsupportedOperationException error) {
            assumeTrue(false, "シンボリックリンクを作れない");
        }

        Path path = work.resolve("link").resolve("r.0.0.mca");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunk(1, 0, sampleChunk(1, 0));
        }

        // OSがたどるのと同じファイルを置き換える
        assertEquals(3L * RegionFile.SECTOR_SIZE, Files.size(target));
        assertTrue(Files.isSymbolicLink(path));
        assertEquals(List.of("data.mca"), names(store));
        assertEquals(List.of("link", "real"), names(work));
    }

    @Test
    void タイムスタンプはi32の範囲をすべて受け取る() {
        Path path = work.resolve("r.0.0.mca");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.setTimestamp(0, 0, Integer.MAX_VALUE);
            region.setTimestamp(1, 0, Integer.MIN_VALUE);
        }

        try (RegionFile reopened = RegionFile.open(path)) {
            assertEquals(Integer.MAX_VALUE, reopened.timestamp(0, 0));
            assertEquals(Integer.MIN_VALUE, reopened.timestamp(1, 0));
        }
    }

    @ParameterizedTest
    @ValueSource(ints = {0x7FFFFFFF, 0x7FFFFFFC, 0x7FFFFFFB})
    void 大きすぎるlengthはMALFORMED_DATA(int length) throws IOException {
        Path path = work.resolve("r.0.0.mca");

        try (RegionFile writer = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            writer.writeChunk(0, 0, sampleChunk(0, 0));
        }

        // 最初のチャンクはセクタ2から始まる
        byte[] data = Files.readAllBytes(path);
        ByteBuffer.wrap(data).putInt(2 * RegionFile.SECTOR_SIZE, length);
        Files.write(path, data);

        try (RegionFile region = RegionFile.open(path)) {
            SpringNbtException raw = assertThrows(SpringNbtException.class, () -> region.readChunkRaw(0, 0));
            assertEquals(ErrorCode.MALFORMED_DATA, raw.code());
            SpringNbtException chunk = assertThrows(SpringNbtException.class, () -> region.readChunk(0, 0));
            assertEquals(ErrorCode.MALFORMED_DATA, chunk.code());
        }
    }

    /** LZ4Blockのブロックを1つ組み立てる */
    private static byte[] lz4Block(int method, int compressed, int original, byte[] body) {
        ByteBuffer buffer = ByteBuffer.allocate(21 + body.length).order(java.nio.ByteOrder.LITTLE_ENDIAN);
        buffer.put("LZ4Block".getBytes(StandardCharsets.US_ASCII));
        buffer.put((byte) method);
        buffer.putInt(compressed);
        buffer.putInt(original);
        buffer.putInt(0);
        buffer.put(body);
        return buffer.array();
    }

    /** LZ4の本体を書き込んで、チャンクとして読む */
    private NbtCompound readLz4(byte[] payload) {
        Path path = work.resolve("r.0.0.mca");

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.writeChunkRaw(0, 0, new RawChunk(ChunkCompression.LZ4, payload));
            return region.readChunk(0, 0);
        }
    }

    @Test
    void LZ4の大きすぎる長さはMALFORMED_DATA() {
        // 長さの追加バイトの合計がi32を超えるブロック
        byte[] overflow = filled(8421507, 0xFF);
        overflow[0] = (byte) 0xF0;
        overflow[overflow.length - 1] = 0;

        List<byte[]> payloads = List.of(
                lz4Block(0x20, 1, Integer.MAX_VALUE, new byte[1]),
                lz4Block(0x10, Integer.MAX_VALUE, Integer.MAX_VALUE, new byte[1]),
                lz4Block(0x20, Integer.MAX_VALUE, 1, new byte[1]),
                lz4Block(0x20, 2, 527, new byte[] {0x10, 0x41}),
                lz4Block(0x20, overflow.length, 16, overflow));

        // どれもMALFORMED_DATAになる
        for (byte[] payload : payloads) {
            SpringNbtException error = assertThrows(SpringNbtException.class, () -> readLz4(payload));
            assertEquals(ErrorCode.MALFORMED_DATA, error.code());
        }
    }

    @Test
    void よく縮むLZ4ブロックも読める() {
        // 100000バイトの0を持つByteArrayを、1つの長いマッチに詰める
        byte[] head = {0x0A, 0x00, 0x00, 0x07, 0x00, 0x01, 0x61, 0x00, 0x01, (byte) 0x86, (byte) 0xA0, 0x00};
        int matchLength = 100000 - 1;
        int extra = matchLength - 4 - 15;
        ByteBuffer sequence = ByteBuffer.allocate(1024);
        sequence.put((byte) ((head.length << 4) | 0x0F));
        sequence.put(head);
        sequence.put((byte) 0x01);
        sequence.put((byte) 0x00);

        // 追加の長さは255ずつに分ける
        while (extra >= 255) {
            sequence.put((byte) 255);
            extra -= 255;
        }

        sequence.put((byte) extra);
        sequence.put((byte) 0x10);
        sequence.put((byte) 0x00);
        byte[] body = Arrays.copyOf(sequence.array(), sequence.position());
        int original = head.length + matchLength + 1;
        NbtCompound chunk = readLz4(lz4Block(0x20, body.length, original, body));

        assertEquals(100000, chunk.getByteArray("a").length);
    }

    @Test
    void ファイル名の無いパスはINVALID_ARGUMENT() {
        // ルートのパスにはファイル名が無い
        assertEquals(ErrorCode.INVALID_ARGUMENT,
                codeOf(() -> RegionFile.open(work.toAbsolutePath().getRoot(), RegionFileMode.READ_ONLY)));
    }

    // -- 展開した大きさの上限 ------------------------------------------------

    private static byte[] gzip(byte[] plain) throws IOException {
        ByteArrayOutputStream destination = new ByteArrayOutputStream();

        try (OutputStream encoder = new GZIPOutputStream(destination)) {
            encoder.write(plain);
        }

        return destination.toByteArray();
    }

    @Test
    void チャンクを展開した大きさが上限を超えるとLIMIT_EXCEEDED() throws IOException {
        byte[] plain = new byte[1000];
        // LZ4は、無圧縮のブロックを2つ並べて合計を上限と比べる
        byte[] block = lz4Block(0x10, 500, 500, new byte[500]);
        byte[] blocks = Arrays.copyOf(block, block.length * 2);
        System.arraycopy(block, 0, blocks, block.length, block.length);

        List<RawChunk> chunks = List.of(
                new RawChunk(ChunkCompression.ZLIB, Compressions.zlib(plain)),
                new RawChunk(ChunkCompression.GZIP, gzip(plain)),
                new RawChunk(ChunkCompression.LZ4, blocks));

        // どの圧縮方式でも、上限ちょうどは読めて、1バイトでも超えれば打ち切る
        for (RawChunk chunk : chunks) {
            assertArrayEquals(plain, ChunkCodec.decompress(chunk, 1000), chunk.compression().asString());
            assertEquals(ErrorCode.LIMIT_EXCEEDED, codeOf(() -> ChunkCodec.decompress(chunk, 999)),
                    chunk.compression().asString());
        }

        assertEquals(1L << 30, ChunkCodec.MAX_DECOMPRESSED_SIZE);
    }

    @Test
    void LZ4の宣言された長さが上限を超えれば展開せずにLIMIT_EXCEEDED() {
        // 本体は4バイトしか無いので、展開を始めればMALFORMED_DATAになる
        RawChunk chunk = new RawChunk(ChunkCompression.LZ4, lz4Block(0x20, 4, 100, new byte[4]));

        assertEquals(ErrorCode.LIMIT_EXCEEDED, codeOf(() -> ChunkCodec.decompress(chunk, 99)));
        assertEquals(ErrorCode.MALFORMED_DATA, codeOf(() -> ChunkCodec.decompress(chunk, 100)));
    }

    // -- フォルダの同期 ------------------------------------------------------

    /** 名前の変更と同期を、順にeventsへ記録する */
    private SafeFiles.Operations recording(List<String> events, Path watched) {
        return new SafeFiles.Operations() {
            @Override
            public void rename(Path temporary, Path target) throws IOException {
                events.add("rename " + target.getFileName());
                SafeFiles.Operations.super.rename(temporary, target);
            }

            @Override
            public void syncDirectory(Path directory) {
                events.add("sync " + work.toAbsolutePath().relativize(directory) + " " + Files.exists(watched));
                SafeFiles.Operations.super.syncDirectory(directory);
            }
        };
    }

    @Test
    void すべての名前を変えたあとフォルダを同期してから要らないmccを消す() {
        Path path = makeRegion(work);
        Path external = work.resolve("c.0.0.mcc");
        List<String> events = new ArrayList<>();

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.fileOperations = recording(events, external);
            // (0, 0)は内部に収まるので.mccが要らなくなり、(2, 0)は新しい.mccを持つ
            region.writeChunk(0, 0, sampleChunk(0, 0));
            region.writeChunkRaw(2, 0, raw(externalBytes(2)));
            region.flush();
        }

        assertEquals(List.of("rename c.2.0.mcc", "rename r.0.0.mca", "sync  true"), events);
        assertFalse(Files.exists(external));
    }

    @Test
    void 新しく作ったフォルダの親も同期する() {
        Path directory = work.resolve("a").resolve("region");
        List<String> events = new ArrayList<>();

        try (RegionFile region = RegionFile.open(directory.resolve("r.0.0.mca"), RegionFileMode.READ_WRITE)) {
            region.fileOperations = recording(events, directory.resolve("r.0.0.mca"));
            region.writeChunk(0, 0, sampleChunk(0, 0));
            region.flush();
        }

        // 作ったフォルダの親を深いほうから同期し、置き換えたあとに置いたフォルダを同期する
        assertEquals(
                List.of("sync a false", "sync  false", "rename r.0.0.mca",
                        "sync " + work.getFileSystem().getPath("a", "region") + " true"),
                events);
    }

    @Test
    void 追い出しに失敗したリージョンは残す() throws IOException {
        Path path = work.resolve("r.0.0.mca");

        try (RegionFolder writer = RegionFolder.open(work, RegionFileMode.READ_WRITE)) {
            writer.writeChunk(0, 0, sampleChunk(0, 0));
        }

        RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, 1);
        NbtCompound changed = sampleChunk(0, 0);
        changed.set("Status", new NbtString("minecraft:noise"));
        folder.writeChunk(0, 0, changed);
        restrict(path, "r--r--r--", () -> !canWrite(path));

        // 追い出せない間は、何度試してもIOになり、変更はキャッシュに残る
        assertIo(() -> folder.writeChunk(32, 0, sampleChunk(32, 0)));
        assertEquals(1, folder.cachedRegionCount());
        assertIo(() -> folder.region(1, 0));
        assertEquals(1, folder.cachedRegionCount());

        setMode(path, "rw-r--r--");
        folder.writeChunk(32, 0, sampleChunk(32, 0));
        assertEquals(1, folder.cachedRegionCount());
        assertEquals("minecraft:noise", RegionFile.open(path).readChunk(0, 0).getString("Status"));
        folder.close();
    }

    @Test
    void 追い出せないリージョンがあれば次に古いものを閉じる() throws IOException {
        Path blocked = work.resolve("r.0.0.mca");
        RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, 3);

        // 上限の数だけリージョンを開く
        for (int chunkX : new int[] {0, 32, 64}) {
            folder.writeChunk(chunkX, 0, sampleChunk(chunkX, 0));
        }

        // いちばん古いリージョンだけ書けなくする
        Files.createDirectory(blocked);

        folder.writeChunk(96, 0, sampleChunk(96, 0));
        assertEquals(3, folder.cachedRegionCount());
        assertEquals(32, RegionFile.open(work.resolve("r.1.0.mca")).readChunk(32, 0).getInt("xPos"));
        assertFalse(Files.exists(work.resolve("r.2.0.mca")));

        // 一度書き出せなかったリージョンは後回しにするので、書けるようになっても先にほかを閉じる
        Files.delete(blocked);
        folder.writeChunk(128, 0, sampleChunk(128, 0));
        assertEquals(3, folder.cachedRegionCount());
        assertFalse(Files.exists(blocked));
        assertEquals(64, RegionFile.open(work.resolve("r.2.0.mca")).readChunk(64, 0).getInt("xPos"));

        // 後回しにしたリージョンの変更は失われない
        folder.close();
        assertEquals(0, RegionFile.open(blocked).readChunk(0, 0).getInt("xPos"));
    }

    @Test
    void 書き出せたリージョンは後回しをやめる() throws IOException {
        Path blocked = work.resolve("r.0.0.mca");
        RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, 3);
        folder.writeChunk(0, 0, sampleChunk(0, 0));
        // いちばん古いままにするため、参照は開いた直後に取る
        RegionFile first = folder.region(0, 0);
        folder.writeChunk(32, 0, sampleChunk(32, 0));
        folder.writeChunk(64, 0, sampleChunk(64, 0));

        // いちばん古いリージョンの追い出しに、一度失敗させる
        Files.createDirectory(blocked);
        folder.writeChunk(96, 0, sampleChunk(96, 0));
        Files.delete(blocked);

        // flushで書き出せたあとは、また古い順に閉じる
        folder.flush();
        assertTrue(first.hasChunk(0, 0));
        folder.writeChunk(128, 0, sampleChunk(128, 0));
        assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(() -> first.hasChunk(0, 0)));
        folder.close();
    }

    @Test
    void 後回しのリージョンもほかを閉じられなければ試す() throws IOException {
        Path first = work.resolve("r.0.0.mca");
        Path second = work.resolve("r.1.0.mca");
        RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, 2);
        folder.writeChunk(0, 0, sampleChunk(0, 0));
        folder.writeChunk(32, 0, sampleChunk(32, 0));
        Files.createDirectory(first);
        Files.createDirectory(second);
        assertIo(() -> folder.writeChunk(64, 0, sampleChunk(64, 0)));

        // どちらも後回しになったあとも、書けるようになったほうは閉じられる
        Files.delete(second);
        folder.writeChunk(64, 0, sampleChunk(64, 0));
        assertEquals(2, folder.cachedRegionCount());
        assertEquals(32, RegionFile.open(second).readChunk(32, 0).getInt("xPos"));
        Files.delete(first);
        folder.close();
        assertEquals(0, RegionFile.open(first).readChunk(0, 0).getInt("xPos"));
    }

    // -- 書けないリージョンとファイルの無いリージョン -------------------------

    /** チャンク(0, 0)と(1, 0)を持つr.0.0.mcaを作る */
    private Path makeTwoChunkRegion() {
        try (RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE)) {
            folder.writeChunk(0, 0, sampleChunk(0, 0));
            folder.writeChunk(1, 0, sampleChunk(1, 0));
        }

        return work.resolve("r.0.0.mca");
    }

    @Test
    void 置き換えられないリージョンは変える前にIOになる() throws IOException {
        Path path = makeTwoChunkRegion();
        RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, 1);
        byte[] before = folder.region(0, 0).toBytes();

        // 読み込んだあとで、ファイルの場所をフォルダに変える
        Files.delete(path);
        Files.createDirectory(path);
        assertIo(() -> folder.writeChunk(2, 0, sampleChunk(2, 0)));
        assertIo(() -> folder.deleteChunk(1, 0));
        // 消すチャンクが無ければ確かめない
        assertFalse(folder.deleteChunk(5, 0));
        assertArrayEquals(before, folder.region(0, 0).toBytes());

        // 変更が無いので、書き出すものも無く、ほかのリージョンを開ける
        folder.flush();
        folder.writeChunk(32, 0, sampleChunk(32, 0));
        assertEquals(1, folder.cachedRegionCount());
        folder.close();
        assertTrue(Files.isDirectory(path));
    }

    @Test
    void 書き込み禁止のリージョンは変える前にIOになりやり直せる() throws IOException {
        Path path = makeTwoChunkRegion();
        byte[] before = Files.readAllBytes(path);
        assumeTrue(path.toFile().setReadOnly(), "読み取り専用にできない");

        // rootなどは読み取り専用のファイルにも書けるので、確かめられない
        if (canWrite(path)) {
            path.toFile().setWritable(true);
            assumeTrue(false, "この環境では権限による制限が効かない");
        }

        try (RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE)) {
            assertIo(() -> folder.writeChunk(2, 0, sampleChunk(2, 0)));
            assertIo(() -> folder.deleteChunk(0, 0));
            assertFalse(folder.hasChunk(2, 0));
            assertTrue(folder.hasChunk(0, 0));
            folder.flush();
            assertArrayEquals(before, Files.readAllBytes(path));

            // 書けるようにすれば、同じフォルダで書ける
            assertTrue(path.toFile().setWritable(true));
            folder.writeChunk(2, 0, sampleChunk(2, 0));
            assertTrue(folder.deleteChunk(0, 0));
        }

        try (RegionFile region = RegionFile.open(path)) {
            assertTrue(region.hasChunk(2, 0));
            assertFalse(region.hasChunk(0, 0));
        }
    }

    @Test
    void 変更のあるリージョンは置き換えられるかを調べ直さない() throws IOException {
        Path path = work.resolve("r.0.0.mca");
        RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE);
        folder.writeChunk(0, 0, sampleChunk(0, 0));
        Files.createDirectory(path);

        // すでに変更を持つリージョンは、メモリの中だけで変えられる
        folder.writeChunk(1, 0, sampleChunk(1, 0));
        assertTrue(folder.deleteChunk(0, 0));
        assertIo(folder::flush);
        Files.delete(path);
        folder.close();
        assertTrue(RegionFile.open(path).hasChunk(1, 0));
    }

    @Test
    void フォルダはファイルも変更も無いリージョンを書き出さない() throws IOException {
        Path directory = work.resolve("region");

        try (RegionFolder folder = RegionFolder.open(directory, RegionFileMode.READ_WRITE, 1)) {
            // flushでは、ファイルもフォルダも作らない
            folder.region(0, 0);
            folder.flush();
            assertFalse(Files.exists(directory));

            // 追い出しとcloseでも作らない
            folder.region(1, 0);
            assertFalse(Files.exists(directory));
        }

        assertFalse(Files.exists(directory));

        // ほかに変更のあるリージョンがあれば、そのファイルだけを作る
        try (RegionFolder folder = RegionFolder.open(directory, RegionFileMode.READ_WRITE)) {
            folder.region(0, 0);
            folder.writeChunk(32, 0, sampleChunk(32, 0));
            folder.flush();
            assertEquals(List.of("r.1.0.mca"), names(directory));
        }

        // 直接開いたリージョンは、flushで空のファイルを作る
        try (RegionFile region = RegionFile.open(directory.resolve("r.2.0.mca"), RegionFileMode.READ_WRITE)) {
            region.flush();
        }

        assertEquals(List.of("r.1.0.mca", "r.2.0.mca"), names(directory));
    }

    @ParameterizedTest
    @CsvSource({
        "67108864, 0",
        "-67108865, 0",
        "0, 67108864",
        "0, -67108865",
        "2147483647, -2147483648",
    })
    void intに収まらない座標のリージョンもoptimizeできる(int regionX, int regionZ) throws IOException {
        Path source = makeRegion(work);
        Path directory = Files.createDirectory(work.resolve("far"));
        Path path = directory.resolve(new RegionPos(regionX, regionZ).fileName());
        Files.copy(source, path);
        // .mccの名前には、intに丸めないチャンク座標が入る
        Path external = directory.resolve("c." + (regionX * 32L) + "." + (regionZ * 32L) + ".mcc");
        Files.copy(work.resolve("c.0.0.mcc"), external);

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.optimize();
            region.flush();

            // 座標をintに丸めた値は、このリージョンの担当にならない
            int chunkX = (int) (regionX * 32L);
            int chunkZ = (int) (regionZ * 32L);
            List<Runnable> actions = List.of(
                    () -> region.hasChunk(chunkX, chunkZ),
                    () -> region.timestamp(chunkX, chunkZ),
                    () -> region.setTimestamp(chunkX, chunkZ, 1),
                    () -> region.readChunkRaw(chunkX, chunkZ),
                    () -> region.readChunk(chunkX, chunkZ),
                    () -> region.writeChunk(chunkX, chunkZ, sampleChunk(0, 0)),
                    () -> region.writeChunkRaw(chunkX, chunkZ, raw(new byte[1])),
                    () -> region.deleteChunk(chunkX, chunkZ));

            // どの操作もライブラリのエラーになる
            for (Runnable action : actions) {
                assertEquals(ErrorCode.INVALID_ARGUMENT, codeOf(action));
            }

            assertEquals(List.of(), region.chunkPositions());
            assertTrue(region.toBytes().length > 0);
        }

        // 名前を戻すと、同じ内容が読める
        Path back = Files.createDirectory(work.resolve("back"));
        Files.copy(path, back.resolve("r.0.0.mca"));
        Files.copy(external, back.resolve("c.0.0.mcc"));

        try (RegionFile region = RegionFile.open(back.resolve("r.0.0.mca"))) {
            assertArrayEquals(externalBytes(1), readData(region, 0, 0));
            assertEquals(1, region.readChunk(1, 0).getInt("xPos"));
        }
    }

    @Test
    void どのリージョンも追い出せなければ最初のエラーを返す() throws IOException {
        Path oldest = work.resolve("r.0.0.mca");
        Path newer = work.resolve("r.1.0.mca");
        RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, 2);
        folder.writeChunk(0, 0, sampleChunk(0, 0));
        folder.writeChunk(32, 0, sampleChunk(32, 0));
        Files.createDirectory(oldest);
        Files.createDirectory(newer);

        SpringNbtException error = assertThrows(SpringNbtException.class,
                () -> folder.writeChunk(64, 0, sampleChunk(64, 0)));
        assertEquals(ErrorCode.IO, error.code());
        assertTrue(error.getMessage().contains("r.0.0.mca"), error.getMessage());
        assertEquals(2, folder.cachedRegionCount());

        // 両方の変更はキャッシュに残っている
        Files.delete(oldest);
        Files.delete(newer);
        folder.close();
        assertEquals(0, RegionFile.open(oldest).readChunk(0, 0).getInt("xPos"));
        assertEquals(32, RegionFile.open(newer).readChunk(32, 0).getInt("xPos"));
    }

    @ParameterizedTest
    @CsvSource({
        "67108863, 0, true",
        "67108864, 0, false",
        "-67108864, 0, true",
        "-67108865, 0, false",
        "0, 67108863, true",
        "0, 67108864, false",
        "0, -67108864, true",
        "0, -67108865, false",
    })
    void intに収まらない座標のチャンクは列挙しない(int regionX, int regionZ, boolean addressable) throws IOException {
        Path source = work.resolve("r.0.0.mca");

        try (RegionFile region = RegionFile.open(source, RegionFileMode.READ_WRITE)) {
            region.writeChunk(0, 0, sampleChunk(0, 0));
            region.writeChunk(31, 31, sampleChunk(31, 31));
        }

        // ファイル名だけを変えて、座標の大きいリージョンにする
        Path directory = Files.createDirectory(work.resolve("far"));
        Path path = directory.resolve(new RegionPos(regionX, regionZ).fileName());
        Files.copy(source, path);
        List<ChunkPos> expected = List.of();
        // 座標がintに収まるリージョンだけ、両端のチャンクが返る
        if (addressable) {
            int x = regionX * 32;
            int z = regionZ * 32;
            expected = List.of(new ChunkPos(x, z), new ChunkPos(x + 31, z + 31));
        }

        try (RegionFile region = RegionFile.open(path)) {
            assertEquals(expected, region.chunkPositions());
        }

        try (RegionFolder folder = RegionFolder.open(directory)) {
            assertEquals(expected, folder.chunkPositions());
        }
    }

    @Test
    void flushとcloseはすべてのリージョンを試す() throws IOException {
        Path blocked = work.resolve("r.0.0.mca");
        RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE);

        // 3つのリージョンに1つずつ書く
        for (int chunkX : new int[] {0, 32, 64}) {
            folder.writeChunk(chunkX, 0, sampleChunk(chunkX, 0));
        }

        // 最初のリージョンだけ書けなくする
        Files.createDirectory(blocked);
        assertIo(folder::flush);
        assertTrue(Files.isRegularFile(work.resolve("r.1.0.mca")));
        assertTrue(Files.isRegularFile(work.resolve("r.2.0.mca")));

        folder.writeChunk(33, 0, sampleChunk(33, 0));
        assertIo(folder::close);
        assertEquals(1, folder.cachedRegionCount());
        assertEquals(0, folder.readChunk(0, 0).getInt("xPos"));
        assertTrue(RegionFile.open(work.resolve("r.1.0.mca")).hasChunk(33, 0));

        Files.delete(blocked);
        folder.close();
        folder.close();
        assertEquals(0, RegionFile.open(blocked).readChunk(0, 0).getInt("xPos"));
    }

    @Test
    void ファイルの無いキャッシュ中のリージョンも列挙する() {
        Path missing = work.resolve("region");

        try (RegionFolder folder = RegionFolder.open(missing, RegionFileMode.READ_WRITE)) {
            folder.writeChunk(40, 40, sampleChunk(40, 40));
            folder.writeChunk(0, 0, sampleChunk(0, 0));
            // チャンクの無いリージョンは含めない
            folder.region(5, 5);
            folder.writeChunk(-1, -1, sampleChunk(-1, -1));
            folder.deleteChunk(-1, -1);

            assertEquals(List.of(new RegionPos(0, 0), new RegionPos(1, 1)), folder.regionPositions());
            assertEquals(List.of(new ChunkPos(0, 0), new ChunkPos(40, 40)), folder.chunkPositions());
            assertFalse(Files.exists(missing));
        }
    }

    @Test
    void 読むだけではファイルを作らない() throws IOException {
        Path missing = work.resolve("missing").resolve("region");

        // ディレクトリがある場合と無い場合の両方で確かめる
        for (Path directory : List.of(missing, work)) {
            try (RegionFolder folder = RegionFolder.open(directory, RegionFileMode.READ_WRITE)) {
                assertFalse(folder.hasChunk(0, 0));
                assertNull(folder.readChunk(0, 0));
                assertFalse(folder.deleteChunk(0, 0));
                assertEquals(0, folder.cachedRegionCount());
                assertEquals(List.of(), folder.chunkPositions());
                folder.flush();
            }
        }

        assertEquals(List.of(), names(work));
    }

    @Test
    void ディレクトリでないパスは開けない() throws IOException {
        Path path = Files.createFile(work.resolve("region"));

        // ディレクトリでないパスは開く時点でIOになる
        assertIo(() -> RegionFolder.open(path, RegionFileMode.READ_ONLY));
        assertIo(() -> RegionFolder.open(path, RegionFileMode.READ_WRITE));
    }

    @Test
    void 読めない外部ファイルはIO() throws IOException {
        Path path = makeRegion(work);
        Path external = work.resolve("c.0.0.mcc");
        restrict(external, "---------", () -> !canWrite(external));

        try (RegionFile region = RegionFile.open(path)) {
            assertIo(() -> region.readChunkRaw(0, 0));
        }
    }

    @Test
    void 書き込み禁止の外部ファイルは置き換えない() throws IOException {
        Path path = makeRegion(work);
        Path external = work.resolve("c.0.0.mcc");
        List<String> before = snapshot(work);
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.writeChunkRaw(0, 0, raw(externalBytes(11)));
        restrict(external, "r--r--r--", () -> !canWrite(external));

        assertIo(region::flush);
        assertEquals(before, snapshot(work));

        setMode(external, "rw-r--r--");
        region.close();
        assertArrayEquals(externalBytes(11), Files.readAllBytes(external));
    }

    @Test
    void 書き込み禁止のディレクトリはIO() throws IOException {
        Path directory = Files.createDirectory(work.resolve("region"));
        Path path = makeRegion(directory);
        List<String> before = snapshot(directory);
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        assertTrue(region.deleteChunk(0, 0));
        restrict(directory, "r-xr-xr-x", () -> !canCreateIn(directory));

        assertIo(region::flush);
        assertEquals(before, snapshot(directory));

        setMode(directory, "rwxr-xr-x");
        region.close();
        assertEquals(List.of("r.0.0.mca"), names(directory));
    }

    @Test
    void 権限の無いフォルダはIO() throws IOException {
        Path directory = Files.createDirectory(work.resolve("region"));
        makeRegion(directory);

        try (RegionFolder folder = RegionFolder.open(directory)) {
            restrict(directory, "---------", () -> !canCreateIn(directory));

            // 読めないフォルダを「チャンクが無い」とみなさない
            try {
                assertIo(folder::regionPositions);
                assertIo(folder::chunkPositions);
                assertIo(() -> folder.hasChunk(0, 0));
                assertIo(() -> folder.readChunk(0, 0));
                assertIo(() -> RegionFile.open(directory.resolve("r.0.0.mca")));
            } finally {
                setMode(directory, "rwxr-xr-x");
            }
        }
    }

    @ParameterizedTest
    @ValueSource(strings = {
        "r.+1.0.mca",
        "r.007.0.mca",
        "r.0.-0.mca",
        "r.1.2.mca\n",
        "r.1.2.mca.",
        "r.1.2.mca.tmp",
        "r.\u0661.2.mca",
        "r. 1.2.mca",
        "r.2147483648.0.mca",
        "r.0.-2147483649.mca",
        "r.0.99999999999999999999.mca",
        "R.1.2.mca",
    })
    void ファイル名はfileNameと同じ形だけを受け付ける(String name) {
        assertNull(RegionPos.fromFileName(name));
    }

    @Test
    void ファイル名はi32の範囲を受け付ける() {
        assertEquals(new RegionPos(Integer.MAX_VALUE, Integer.MIN_VALUE),
                RegionPos.fromFileName("r.2147483647.-2147483648.mca"));
    }

    // -- 乱数で操作を選ぶテスト ---------------------------------------------

    /** 5言語で同じ操作の列になる疑似乱数 */
    private static final class SequenceRandom {
        private int state;

        SequenceRandom(int seed) {
            this.state = seed;
        }

        int below(int bound) {
            state = (state * 1664525) + 1013904223;
            return (state >>> 8) % bound;
        }
    }

    /** 内部と外部の境目の前後を含む大きさ */
    private static final int[] SIZES = {
        1, 100, 4090, 4091, 4092, MAX_INLINE - 1, MAX_INLINE, MAX_INLINE + 1, MAX_INLINE + 2,
    };

    /** 同じバイトの繰り返しで表したチャンクの中身 */
    private record Content(int fill, int size) {
    }

    /** 読める内容がモデルと一致するかを確かめる */
    private static void checkModel(RegionFile region, Map<Integer, Content> expected) {
        // 使う座標はすべて調べる
        for (int index = 0; index < 6; index++) {
            RawChunk raw = region.readChunkRaw(index, 0);
            Content content = expected.get(index);

            // モデルに無い座標が読めないことを確かめる
            if (content == null) {
                assertNull(raw);
                continue;
            }

            assertNotNull(raw);
            assertArrayEquals(filled(content.size(), content.fill()), raw.data());
            assertEquals(content.size() > MAX_INLINE, raw.external());
        }
    }

    /** ディスク上のファイルが最後に書き出した状態と一致するかを確かめる */
    private static void checkFiles(Path directory, Map<Integer, Content> saved) throws IOException {
        List<String> names = new ArrayList<>();
        names.add("r.0.0.mca");

        // 大きいチャンクだけが.mccを持つ
        for (Map.Entry<Integer, Content> entry : saved.entrySet()) {
            // 内部に収まらないチャンクの分を足す
            if (entry.getValue().size() > MAX_INLINE) {
                names.add("c." + entry.getKey() + ".0.mcc");
            }
        }

        names.sort(null);
        assertEquals(names, names(directory));
        checkModel(RegionFile.open(directory.resolve("r.0.0.mca")), saved);
    }

    @Test
    void 乱数で選んだ操作がモデルと一致する() throws IOException {
        Path path = work.resolve("r.0.0.mca");
        SequenceRandom random = new SequenceRandom(20261229);
        Map<Integer, Content> current = new HashMap<>();
        Map<Integer, Content> saved = new HashMap<>();

        RegionFile.open(path, RegionFileMode.READ_WRITE).flush();
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);

        // 書き込み、削除、詰め直し、書き出し、開き直しを混ぜて繰り返す
        for (int step = 0; step < 120; step++) {
            int operation = random.below(10);
            int index = random.below(6);

            // 10通りのうち4つは書き込み、2つは削除にする
            if (operation < 4) {
                int size = SIZES[random.below(SIZES.length)];
                int fill = step % 251;
                region.writeChunkRaw(index, 0, raw(filled(size, fill)));
                current.put(index, new Content(fill, size));
            } else if (operation < 6) {
                assertEquals(current.containsKey(index), region.deleteChunk(index, 0));
                current.remove(index);
            } else if (operation == 6) {
                region.optimize();
            } else if (operation == 7) {
                region.flush();
                saved = new HashMap<>(current);
                checkFiles(work, saved);
            } else if (operation == 8) {
                region.close();
                saved = new HashMap<>(current);
                checkFiles(work, saved);
                region = RegionFile.open(path, RegionFileMode.READ_WRITE);
            } else {
                // 書き出さずに捨てると、最後に書き出した状態に戻る
                checkFiles(work, saved);
                region = RegionFile.open(path, RegionFileMode.READ_WRITE);
                current = new HashMap<>(saved);
            }

            checkModel(region, current);
        }

        region.close();
        checkFiles(work, current);
    }

    // -- 通常のファイルでないもの ------------------------------------------

    @ParameterizedTest
    @ValueSource(strings = {"folder", "folder-link", "fifo", "fifo-link", "socket", "device-link"})
    @Timeout(value = 30, threadMode = Timeout.ThreadMode.SEPARATE_THREAD)
    void 通常のファイルでないmcaは読みも書きもIO(String kind) throws IOException, InterruptedException {
        Path path = work.resolve("r.0.0.mca");
        SpecialFiles.place(path, kind);

        assertIo(() -> RegionFile.open(path, RegionFileMode.READ_ONLY));
        assertIo(() -> RegionFile.open(path, RegionFileMode.READ_WRITE));

        // 読み取り専用でも読み書きでも同じ
        for (RegionFileMode mode : RegionFileMode.values()) {
            try (RegionFolder folder = RegionFolder.open(work, mode)) {
                // 名前だけを見る一覧には含まれる
                assertEquals(List.of(new RegionPos(0, 0)), folder.regionPositions());
                assertIo(() -> folder.hasChunk(0, 0));
                assertIo(() -> folder.readChunk(0, 0));
                assertIo(folder::chunkPositions);
            }
        }

        try (RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE)) {
            assertIo(() -> folder.writeChunk(0, 0, sampleChunk(0, 0)));
            assertIo(() -> folder.deleteChunk(0, 0));
        }
    }

    @ParameterizedTest
    @ValueSource(strings = {"folder", "folder-link", "fifo", "fifo-link", "socket", "device-link"})
    @Timeout(value = 30, threadMode = Timeout.ThreadMode.SEPARATE_THREAD)
    void 通常のファイルでないmccは読みも書きもIO(String kind) throws IOException, InterruptedException {
        Path path = makeRegion(work);
        Path external = work.resolve("c.0.0.mcc");
        Files.delete(external);
        SpecialFiles.place(external, kind);
        byte[] before = Files.readAllBytes(path);
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);

        assertIo(() -> region.readChunkRaw(0, 0));

        // 外部へ退避する書き込みは、置き換えられない
        region.writeChunkRaw(0, 0, raw(externalBytes(3)));
        assertIo(region::flush);

        // 内部に収まる書き込みと削除は.mccを消すので、これもできない
        region.writeChunk(0, 0, sampleChunk(0, 0));
        assertIo(region::flush);
        assertTrue(region.deleteChunk(0, 0));
        assertIo(region::flush);

        assertArrayEquals(before, Files.readAllBytes(path));
        assertTrue(Files.exists(external, LinkOption.NOFOLLOW_LINKS));

        // 取り除けば書き出せる
        Files.delete(external);
        region.close();
        assertFalse(RegionFile.open(path).hasChunk(0, 0));
    }

    @Test
    @Timeout(value = 30, threadMode = Timeout.ThreadMode.SEPARATE_THREAD)
    void 開いたあとでFIFOに変わったmcaは書き出しがIO() throws IOException, InterruptedException {
        Path path = makeTwoChunkRegion();
        RegionFolder folder = RegionFolder.open(work, RegionFileMode.READ_WRITE);
        RegionFile region = folder.region(0, 0);
        Files.delete(path);
        SpecialFiles.fifo(path);

        // 変更の無いリージョンは、変える前に分かる
        assertIo(() -> folder.writeChunk(2, 0, sampleChunk(2, 0)));
        assertFalse(folder.hasChunk(2, 0));

        // 直接変更したリージョンは、書き出すときに分かる
        region.writeChunk(2, 0, sampleChunk(2, 0));
        assertIo(folder::flush);

        Files.delete(path);
        folder.close();
        assertTrue(RegionFile.open(path).hasChunk(2, 0));
    }

    // -- 一時ファイルを作れないフォルダ --------------------------------------

    @Test
    void 一時ファイルを作れないフォルダのリージョンは変える前にIOになる() throws IOException {
        Path directory = Files.createDirectory(work.resolve("region"));

        try (RegionFolder writer = RegionFolder.open(directory, RegionFileMode.READ_WRITE)) {
            writer.writeChunk(0, 0, sampleChunk(0, 0));
            writer.writeChunk(32, 0, sampleChunk(32, 0));
        }

        List<String> before = snapshot(directory);
        restrict(directory, "r-xr-xr-x", () -> !canCreateIn(directory));

        try (RegionFolder folder = RegionFolder.open(directory, RegionFileMode.READ_WRITE, 1)) {
            assertIo(() -> folder.writeChunk(1, 0, sampleChunk(1, 0)));
            assertFalse(folder.hasChunk(1, 0));
            assertIo(() -> folder.deleteChunk(0, 0));
            assertTrue(folder.hasChunk(0, 0));
            // 消すチャンクが無ければ確かめない
            assertFalse(folder.deleteChunk(5, 0));
            // ファイルの無いリージョンも、フォルダがあれば確かめる
            assertIo(() -> folder.writeChunk(64, 0, sampleChunk(64, 0)));

            // 書けないリージョンが変更を持たないので、ほかのリージョンを読める
            assertIo(() -> folder.writeChunk(33, 0, sampleChunk(33, 0)));
            assertTrue(folder.hasChunk(32, 0));
            assertTrue(folder.hasChunk(0, 0));
            folder.flush();
            assertEquals(before, snapshot(directory));

            setMode(directory, "rwxr-xr-x");
            folder.writeChunk(1, 0, sampleChunk(1, 0));
        } finally {
            setMode(directory, "rwxr-xr-x");
        }

        // 確かめに使ったファイルは残らない
        assertEquals(List.of("r.0.0.mca", "r.1.0.mca"), names(directory));
    }

    @Test
    void 一時ファイルはリンク先のフォルダに作れるかを確かめる() throws IOException {
        Path directory = Files.createDirectory(work.resolve("region"));
        Path store = Files.createDirectory(work.resolve("store"));
        makeTwoChunkRegion();
        Files.move(work.resolve("r.0.0.mca"), store.resolve("data.mca"));

        try {
            Files.createSymbolicLink(directory.resolve("r.0.0.mca"), Path.of("..", "store", "data.mca"));
        } catch (IOException | UnsupportedOperationException error) {
            assumeTrue(false, "シンボリックリンクを作れない");
        }

        // リンクのあるフォルダに書けなくても、置き換える先のフォルダに書ければ変えられる
        restrict(directory, "r-xr-xr-x", () -> !canCreateIn(directory));

        try (RegionFolder folder = RegionFolder.open(directory, RegionFileMode.READ_WRITE)) {
            folder.writeChunk(2, 0, sampleChunk(2, 0));
        } finally {
            setMode(directory, "rwxr-xr-x");
        }

        List<String> before = snapshot(store);
        restrict(store, "r-xr-xr-x", () -> !canCreateIn(store));

        try (RegionFolder folder = RegionFolder.open(directory, RegionFileMode.READ_WRITE)) {
            assertIo(() -> folder.writeChunk(3, 0, sampleChunk(3, 0)));
            folder.flush();
        } finally {
            setMode(store, "rwxr-xr-x");
        }

        assertEquals(before, snapshot(store));
    }

    @Test
    void フォルダがまだ無ければ一時ファイルを作れるかは確かめない() throws IOException {
        Path parent = Files.createDirectory(work.resolve("parent"));
        Path directory = parent.resolve("region");
        restrict(parent, "r-xr-xr-x", () -> !canCreateIn(parent));

        try (RegionFolder folder = RegionFolder.open(directory, RegionFileMode.READ_WRITE)) {
            folder.writeChunk(0, 0, sampleChunk(0, 0));
            assertIo(folder::flush);
            setMode(parent, "rwxr-xr-x");
        } finally {
            setMode(parent, "rwxr-xr-x");
        }

        assertEquals(List.of("r.0.0.mca"), names(directory));
    }

    // -- Windowsでの置き換えのやり直し ---------------------------------------

    /** 名前の変更、書き込み用に開く確認、削除のどれかを指定の回数だけ失敗させ、待った時間を記録する */
    private static final class Busy implements SafeFiles.Operations {

        private final String operation;
        private final boolean windows;
        private final Supplier<IOException> failure;
        private final List<Long> pauses = new ArrayList<>();
        private IOException last;
        private int failures;
        private int attempts;

        Busy(boolean windows, int failures, Supplier<IOException> failure) {
            this("rename", windows, failures, failure);
        }

        Busy(String operation, boolean windows, int failures, Supplier<IOException> failure) {
            this.operation = operation;
            this.windows = windows;
            this.failures = failures;
            this.failure = failure;
        }

        @Override
        public void rename(Path temporary, Path target) throws IOException {
            failIfBusy("rename");
            SafeFiles.Operations.super.rename(temporary, target);
        }

        @Override
        public void openForWrite(Path path) throws IOException {
            failIfBusy("open");
            SafeFiles.Operations.super.openForWrite(path);
        }

        @Override
        public void delete(Path path) throws IOException {
            failIfBusy("delete");
            SafeFiles.Operations.super.delete(path);
        }

        private void failIfBusy(String called) throws IOException {
            // 失敗させる操作だけを数える
            if (!called.equals(operation)) {
                return;
            }

            attempts++;

            // 指定の回数を使い切るまでは失敗させる
            if (failures > 0) {
                failures--;
                last = failure.get();
                throw last;
            }
        }

        @Override
        public boolean isWindows() {
            return windows;
        }

        @Override
        public void pause(long millis) {
            pauses.add(millis);
        }
    }

    private static final List<Long> RETRY_PAUSES = List.of(10L, 20L, 40L, 80L, 160L, 320L);

    /** 置き換えの失敗の種類 */
    private static Supplier<IOException> renameFailure(String kind) {
        return switch (kind) {
            case "access" -> () -> new AccessDeniedException("r.0.0.mca");
            // 共有違反とロック違反は、下位の型を持たないFileSystemExceptionになる
            case "sharing" -> () -> new FileSystemException("r.0.0.mca", null, "使用中");
            case "missing" -> () -> new NoSuchFileException("r.0.0.mca");
            case "exists" -> () -> new FileAlreadyExistsException("r.0.0.mca");
            case "atomic" -> () -> new AtomicMoveNotSupportedException("a", "b", "c");
            default -> () -> new IOException("置き換えの失敗");
        };
    }

    @ParameterizedTest
    @CsvSource({"access, 1", "access, 3", "access, 6", "sharing, 2"})
    void Windowsでは使用中の失敗を待ってやり直す(String kind, int failures) {
        Path path = work.resolve("r.0.0.mca");
        Busy busy = new Busy(true, failures, renameFailure(kind));

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.fileOperations = busy;
            region.writeChunk(0, 0, sampleChunk(0, 0));
            region.flush();
        }

        assertEquals(failures + 1, busy.attempts);
        assertEquals(RETRY_PAUSES.subList(0, failures), busy.pauses);
        assertTrue(RegionFile.open(path).hasChunk(0, 0));
    }

    @Test
    void Windowsで7回失敗すれば最後のエラーでIOになる() throws IOException {
        Path path = makeTwoChunkRegion();
        List<String> before = snapshot(work);
        Busy busy = new Busy(true, 7, renameFailure("access"));
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.fileOperations = busy;
        region.writeChunk(2, 0, sampleChunk(2, 0));

        SpringNbtException error = assertThrows(SpringNbtException.class, region::flush);

        assertEquals(ErrorCode.IO, error.code());
        assertSame(busy.last, error.getCause());
        assertEquals(7, busy.attempts);
        assertEquals(RETRY_PAUSES, busy.pauses);
        assertEquals(before, snapshot(work));

        // 変更は残っているので、あとから書き出せる
        region.close();
        assertTrue(RegionFile.open(path).hasChunk(2, 0));
    }

    @ParameterizedTest
    @CsvSource({
        "true, missing",
        "true, exists",
        "true, atomic",
        "true, other",
        "false, access",
        "false, sharing",
    })
    void ほかの環境やほかの失敗ではやり直さない(boolean windows, String kind) {
        Busy busy = new Busy(windows, 1, renameFailure(kind));
        RegionFile region = RegionFile.open(work.resolve("r.0.0.mca"), RegionFileMode.READ_WRITE);
        region.fileOperations = busy;
        region.writeChunk(0, 0, sampleChunk(0, 0));

        assertIo(region::flush);

        assertEquals(1, busy.attempts);
        assertEquals(List.of(), busy.pauses);
    }

    @Test
    void 待っている間に割り込まれたらやり直さずにIOになる() throws IOException {
        Busy busy = new Busy(true, 7, renameFailure("access"));
        SafeFiles.Operations interrupted = new SafeFiles.Operations() {
            @Override
            public void rename(Path temporary, Path target) throws IOException {
                busy.rename(temporary, target);
            }

            @Override
            public boolean isWindows() {
                return true;
            }

            @Override
            public void pause(long millis) throws InterruptedException {
                throw new InterruptedException("割り込み");
            }
        };
        RegionFile region = RegionFile.open(work.resolve("r.0.0.mca"), RegionFileMode.READ_WRITE);
        region.fileOperations = interrupted;
        region.writeChunk(0, 0, sampleChunk(0, 0));

        assertIo(region::flush);

        // 割り込みの状態は呼び出し側へ残す
        assertTrue(Thread.interrupted());
        assertEquals(1, busy.attempts);
        assertEquals(List.of(), names(work));
    }

    @Test
    void Windowsでは書き込み用に開く確認が共有違反ならやり直す() {
        Path path = makeTwoChunkRegion();
        Busy busy = new Busy("open", true, 2, renameFailure("sharing"));

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.fileOperations = busy;
            region.writeChunk(2, 0, sampleChunk(2, 0));
            region.flush();
        }

        assertEquals(3, busy.attempts);
        assertEquals(RETRY_PAUSES.subList(0, 2), busy.pauses);
        assertTrue(RegionFile.open(path).hasChunk(2, 0));
    }

    @Test
    void Windowsでは変更の前の確認も共有違反ならやり直す() {
        Path path = makeTwoChunkRegion();
        Busy busy = new Busy("open", true, 2, renameFailure("sharing"));

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.fileOperations = busy;
            region.ensureReplaceableBeforeChange();
        }

        assertEquals(3, busy.attempts);
        assertEquals(RETRY_PAUSES.subList(0, 2), busy.pauses);
    }

    @Test
    void Windowsで確認が7回とも失敗すればIOになり何も変えない() throws IOException {
        Path path = makeTwoChunkRegion();
        List<String> before = snapshot(work);
        Busy busy = new Busy("open", true, 7, renameFailure("sharing"));
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.fileOperations = busy;
        region.writeChunk(2, 0, sampleChunk(2, 0));

        SpringNbtException error = assertThrows(SpringNbtException.class, region::flush);

        assertEquals(ErrorCode.IO, error.code());
        assertSame(busy.last, error.getCause());
        assertEquals(7, busy.attempts);
        assertEquals(RETRY_PAUSES, busy.pauses);
        assertEquals(before, snapshot(work));

        // 変更は残っているので、あとから書き出せる
        region.close();
        assertTrue(RegionFile.open(path).hasChunk(2, 0));
    }

    @Test
    void Windowsでも書き込み用に開く確認のアクセス拒否は待たずにIOになる() throws IOException {
        Path path = makeTwoChunkRegion();
        List<String> before = snapshot(work);
        Busy busy = new Busy("open", true, 1, renameFailure("access"));
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.fileOperations = busy;
        region.writeChunk(2, 0, sampleChunk(2, 0));

        assertIo(region::flush);

        assertEquals(1, busy.attempts);
        assertEquals(List.of(), busy.pauses);
        assertEquals(before, snapshot(work));
    }

    @ParameterizedTest
    @ValueSource(strings = {"access", "sharing"})
    void Windowsでは要らないmccの削除もやり直す(String kind) {
        Path path = makeRegion(work);
        Busy busy = new Busy("delete", true, 2, renameFailure(kind));

        try (RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE)) {
            region.fileOperations = busy;
            // 内部に収まるチャンクに置き換えると、.mccが要らなくなる
            region.writeChunk(0, 0, sampleChunk(0, 0));
            region.flush();
        }

        assertEquals(3, busy.attempts);
        assertEquals(RETRY_PAUSES.subList(0, 2), busy.pauses);
        assertFalse(Files.exists(work.resolve("c.0.0.mcc")));
    }

    @Test
    void Windowsで削除が7回とも失敗すればIOになり次の書き出しで消える() {
        Path path = makeRegion(work);
        Path external = work.resolve("c.0.0.mcc");
        Busy busy = new Busy("delete", true, 7, renameFailure("access"));
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.fileOperations = busy;
        region.writeChunk(0, 0, sampleChunk(0, 0));

        SpringNbtException error = assertThrows(SpringNbtException.class, region::flush);

        assertEquals(ErrorCode.IO, error.code());
        assertSame(busy.last, error.getCause());
        assertEquals(7, busy.attempts);
        assertEquals(RETRY_PAUSES, busy.pauses);
        assertTrue(Files.exists(external));

        region.close();
        assertFalse(Files.exists(external));
    }

    @ParameterizedTest
    @CsvSource({"open, sharing", "delete, access", "delete, sharing"})
    void ほかの環境では確認と削除をやり直さない(String operation, String kind) {
        Path path = makeRegion(work);
        Busy busy = new Busy(operation, false, 1, renameFailure(kind));
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.fileOperations = busy;
        region.writeChunk(0, 0, sampleChunk(0, 0));

        assertIo(region::flush);

        assertEquals(1, busy.attempts);
        assertEquals(List.of(), busy.pauses);
    }

    @Test
    @EnabledOnOs(OS.WINDOWS)
    void Windowsで書き込みを共有せずに開かれているリージョンは閉じられるのを待って置き換える()
            throws IOException, InterruptedException {
        Path path = makeTwoChunkRegion();
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.writeChunk(2, 0, sampleChunk(2, 0));
        // 書き込みを共有せずに開くと、閉じるまで書き込み用に開けない
        FileChannel held = FileChannel.open(path, StandardOpenOption.READ, ExtendedOpenOption.NOSHARE_WRITE);
        Thread closer = new Thread(() -> {
            try {
                Thread.sleep(100);
                held.close();
            } catch (IOException | InterruptedException error) {
                throw new IllegalStateException(error);
            }
        });
        closer.start();

        region.flush();

        closer.join();
        region.close();
        assertTrue(RegionFile.open(path).hasChunk(2, 0));
    }

    @Test
    @EnabledOnOs(OS.WINDOWS)
    void Windowsで開かれているリージョンは閉じられるのを待って置き換える() throws IOException, InterruptedException {
        Path path = makeTwoChunkRegion();
        RegionFile region = RegionFile.open(path, RegionFileMode.READ_WRITE);
        region.writeChunk(2, 0, sampleChunk(2, 0));
        // java.ioで開いたファイルは、閉じるまで置き換えられない
        FileInputStream held = new FileInputStream(path.toFile());
        Thread closer = new Thread(() -> {
            try {
                Thread.sleep(100);
                held.close();
            } catch (IOException | InterruptedException error) {
                throw new IllegalStateException(error);
            }
        });
        closer.start();

        region.flush();

        closer.join();
        region.close();
        assertTrue(RegionFile.open(path).hasChunk(2, 0));
    }
}
