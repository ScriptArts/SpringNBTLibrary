package io.github.scriptarts.springnbt.nbt;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.anvil.ChunkCompression;
import io.github.scriptarts.springnbt.anvil.RawChunk;
import io.github.scriptarts.springnbt.anvil.RegionFile;
import io.github.scriptarts.springnbt.anvil.RegionFileMode;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import java.util.zip.CRC32;
import java.util.zip.Deflater;
import java.util.zip.DeflaterOutputStream;
import java.util.zip.GZIPOutputStream;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

/**
 * 圧縮データの展開、書き出しの深さ、タグの扱いの単体テスト
 *
 * <p>他言語版と同じ検証項目を持つ
 * 共通テストベクタによる言語間比較は{@code spec/run-conformance.sh}が担当し、
 * ここではAPIの振る舞いを直接確かめる
 */
class NbtBinaryTest {

    @TempDir
    Path work;

    // -- 圧縮データの展開 -------------------------------------------------------

    @Test
    @DisplayName("途中で切れた圧縮データはMALFORMED_DATAになる")
    void truncatedCompressedDataIsMalformed() {
        for (byte[] data : List.of(gz(document()), zl(document()))) {
            // どこで切れても、壊れたデータとして扱う
            for (int length = 1; length < data.length; length++) {
                assertRejected(Arrays.copyOf(data, length));
            }
        }
    }

    @Test
    @DisplayName("チェックサムや展開後の長さが合わなければMALFORMED_DATAになる")
    void checksumMismatchIsMalformed() {
        byte[] gzipped = gz(document());
        byte[] zlibbed = zl(document());

        assertRejected(flipped(gzipped, gzipped.length - 8));
        assertRejected(flipped(gzipped, gzipped.length - 1));
        assertRejected(flipped(zlibbed, zlibbed.length - 1));
    }

    @Test
    @DisplayName("壊れたヘッダーと辞書を使うzlibはMALFORMED_DATAになる")
    void brokenHeaderAndPresetDictionaryAreMalformed() {
        byte[] gzipped = gz(document());
        byte[] zlibbed = zl(document());

        // 予約されたフラグ
        assertRejected(concat(slice(gzipped, 0, 3), hex("20"), slice(gzipped, 4)));
        // deflate以外の圧縮法
        assertRejected(concat(slice(gzipped, 0, 2), hex("07"), slice(gzipped, 3)));
        // ヘッダーのCRCが合わない
        assertRejected(concat(hex("1f8b0802000000000000ffff"), slice(gzipped, 10)));
        // 辞書を使うzlib
        assertRejected(dictionaryCompressed(document()));
        assertRejected(concat(hex("782000000001"), slice(zlibbed, 2)));
        assertRejected(concat(hex("78bb00000001"), slice(zlibbed, 2)));
    }

    @Test
    @DisplayName("出力より前を指す距離はMALFORMED_DATAになる")
    void distanceBeforeTheOutputIsMalformed() {
        // 出力は空のCompoundになるが、2バイト目より後を出力より前の位置から写している
        assertRejected(hex("789ce3026200002c000b"));
        assertRejected(hex("1f8b08000000000000ffe3026200783ff94e04000000"));
    }

    @Test
    @DisplayName("最後のブロックが無いストリームはMALFORMED_DATAになる")
    void streamWithoutTheFinalBlockIsMalformed() {
        // 末尾はチェックサムと一致するが、最後の印が付いたブロックが無い
        byte[] block = hex("002b00d4ff0a0000070001620000001f0000000000000000000000000000000000000000000000000000000000000000");

        assertRejected(concat(hex("7801"), block, hex("15400094")));
        assertRejected(concat(hex("1f8b08000000000000ff"), block, hex("6b608d2c2b000000")));
    }

    @Test
    @DisplayName("追加の項目を持つgzipヘッダーを読める")
    void gzipHeaderWithOptionalFieldsIsRead() {
        assertEquals("Bananrama", nameOf(gzipWithOptionalFields(document())));
    }

    @Test
    @DisplayName("連なったgzipのメンバーは続けてつなぐ")
    void gzipMembersAreConcatenated() {
        byte[] doc = document();

        // 1つの文書を分けて圧縮してつないでも読める
        assertEquals("Bananrama", nameOf(concat(gz(slice(doc, 0, 7)), gz(slice(doc, 7)))));
        assertEquals("Bananrama",
                nameOf(concat(gz(slice(doc, 0, 3)), gz(new byte[0]), gz(slice(doc, 3)))));

        // 文書2つをつないだものは、2つの文書として読む
        byte[] twice = concat(gz(doc), gz(doc));
        assertCode(ErrorCode.MALFORMED_DATA, () -> NbtIo.readBytes(twice, null));
        assertEquals(2, NbtIo.readBytesAll(twice, null).size());
    }

    @Test
    @DisplayName("次のメンバーに見えて読めないgzipはMALFORMED_DATAになる")
    void brokenFollowingGzipMemberIsMalformed() {
        byte[] first = gz(document());
        byte[] second = gz(document());

        assertRejected(concat(first, slice(second, 0, 10)));
        assertRejected(concat(first, slice(second, 0, second.length - 1)));
        assertRejected(concat(first, hex("1f8b0858585858585858")));
        assertRejected(concat(first, flipped(second, second.length - 8)));
    }

    @Test
    @DisplayName("圧縮データの後ろの余分なバイトは無視する")
    void extraBytesAfterCompressedDataAreIgnored() {
        byte[] gzipped = gz(document());
        byte[] zlibbed = zl(document());
        List<byte[]> gzipTails = List.of(
                "junk".getBytes(StandardCharsets.US_ASCII),
                hex("1f8b58585858"),
                // 次のメンバーに見えても、10バイトに満たなければ読まない
                hex("1f8b08000000000000"),
                concat(hex("1f8b07"), new byte[20]),
                new byte[32],
                document());

        for (byte[] tail : gzipTails) {
            assertEquals("Bananrama", nameOf(concat(gzipped, tail)));
            assertEquals(1, NbtIo.readBytesAll(concat(gzipped, tail), null).size());
        }

        // zlibの後ろは、何が続いても読まない
        List<byte[]> zlibTails = List.of(
                "junk".getBytes(StandardCharsets.US_ASCII), new byte[32], gzipped, zlibbed, document());

        for (byte[] tail : zlibTails) {
            assertEquals("Bananrama", nameOf(concat(zlibbed, tail)));
            assertEquals(1, NbtIo.readBytesAll(concat(zlibbed, tail), null).size());
        }
    }

    @Test
    @DisplayName("展開後サイズの上限は展開しながら調べる")
    void maxDecompressedSizeIsCheckedWhileDecompressing() {
        byte[] doc = document();

        for (boolean gzip : new boolean[] {true, false}) {
            byte[] data = compress(doc, gzip);
            NbtIo.readBytes(data, limit(doc.length));
            assertCode(ErrorCode.LIMIT_EXCEEDED, () -> NbtIo.readBytes(data, limit(doc.length - 1)));
            assertCode(ErrorCode.LIMIT_EXCEEDED, () -> NbtIo.readBytes(data, limit(0)));

            // 上限を超えたところで打ち切るので、その後ろが欠けていてもLIMIT_EXCEEDEDになる
            byte[] zeros = compress(new byte[1 << 20], gzip);
            byte[] half = Arrays.copyOf(zeros, zeros.length / 2);
            assertCode(ErrorCode.LIMIT_EXCEEDED, () -> NbtIo.readBytes(half, limit(1000)));
        }
    }

    @Test
    @DisplayName("展開後サイズの上限はgzipの全メンバーの合計に当てる")
    void maxDecompressedSizeCountsEveryGzipMember() {
        byte[] doc = document();
        byte[] data = concat(gz(slice(doc, 0, 7)), gz(slice(doc, 7)));

        NbtIo.readBytes(data, limit(doc.length));
        assertCode(ErrorCode.LIMIT_EXCEEDED, () -> NbtIo.readBytes(data, limit(doc.length - 1)));
    }

    @Test
    @DisplayName("上限を超えた後ろが壊れていてもLIMIT_EXCEEDEDになる")
    void corruptionAfterTheLimitIsLimitExceeded() {
        byte[] doc = document();

        // 上限を超えた時点で打ち切るので、その後ろの壊れは調べない
        for (byte[] data : brokenAfterTheOutput(doc)) {
            for (long size : new long[] {0, 10, doc.length - 1}) {
                assertCode(ErrorCode.LIMIT_EXCEEDED, () -> NbtIo.readBytes(data, limit(size)));
            }

            for (long size : new long[] {-1, doc.length, doc.length + 1}) {
                assertCode(ErrorCode.MALFORMED_DATA, () -> NbtIo.readBytes(data, limit(size)));
            }
        }
    }

    @Test
    @DisplayName("壊れた位置の手前の出力が上限を超えていればLIMIT_EXCEEDEDになる")
    void outputBeforeTheCorruptionDecidesTheErrorKind() {
        // 値は、壊れた位置の手前までに出力されるバイト数
        Map<String, Long> cases = Map.of(
                "789c04e001040000008020000000000000000000000000680000000000000000000000000000000000000030003e",
                10L,
                "789c04e00104000000802000000000000000000000000068000000000000000000000000000000000000003000000000"
                        + "0000000000000000f8",
                100L,
                "789c000300fcff61626305972b09000014c4dcebf1aa5caa0bf06a3dfe81c6e0cf9f1605",
                3L,
                "789caaa8a800a8b2b2b2b2b2b21250001e88000000000002dbfb4ba5aaaaaaaaaaaaaa0a",
                10L);

        // どの入力も、手前の出力より1小さい上限でだけ超える
        for (Map.Entry<String, Long> entry : cases.entrySet()) {
            byte[] data = hex(entry.getKey());
            long produced = entry.getValue();

            assertCode(ErrorCode.LIMIT_EXCEEDED, () -> NbtIo.readBytes(data, limit(produced - 1)));
            assertCode(ErrorCode.MALFORMED_DATA, () -> NbtIo.readBytes(data, limit(produced)));
        }
    }

    @Test
    @DisplayName("壊れたgzipのメンバーは、前のメンバーの出力も上限に数える")
    void earlierGzipMembersCountBeforeTheCorruption() {
        byte[] zlibbed = hex("789c04e001040000008020000000000000000000000000680000000000000000000000000000000000000030003e");
        // 10バイトを出力するメンバーの後ろに、10バイトを出力してから壊れるメンバーを置く
        byte[] data = concat(gz(new byte[10]), hex("1f8b08000000000000ff"), slice(zlibbed, 2));

        assertCode(ErrorCode.LIMIT_EXCEEDED, () -> NbtIo.readBytes(data, limit(19)));
        assertCode(ErrorCode.MALFORMED_DATA, () -> NbtIo.readBytes(data, limit(20)));
    }

    /** 文書を出力し切ったところより後ろが壊れている圧縮データを作る */
    private static byte[][] brokenAfterTheOutput(byte[] data) {
        // 無圧縮ブロックで文書を出力し、その後に種類が不正なブロックを置く
        int length = data.length;
        byte[] header = {0x00, (byte) length, (byte) (length >> 8), (byte) ~length, (byte) (~length >> 8)};
        byte[] body = concat(header, data, new byte[] {0x07});
        byte[] gzipped = gz(data);
        byte[] zlibbed = zl(data);

        return new byte[][] {
            concat(hex("7801"), body),
            concat(hex("1f8b08000000000000ff"), body),
            flipped(gzipped, gzipped.length - 8),
            flipped(zlibbed, zlibbed.length - 1),
        };
    }

    @Test
    @DisplayName("展開後サイズの上限に型の最大値を指定しても読める")
    void largestMaxDecompressedSizeIsAccepted() {
        byte[] doc = document();

        for (byte[] data : List.of(gz(doc), zl(doc), concat(gz(slice(doc, 0, 7)), gz(slice(doc, 7))))) {
            assertEquals("Bananrama",
                    NbtIo.readBytes(data, limit(Long.MAX_VALUE)).tag().getString("name"));
        }
    }

    @Test
    @DisplayName("メンバーの多いgzipも展開できる")
    void gzipWithManyMembersIsRead() {
        byte[] empty = gz(new byte[0]);
        ByteArrayOutputStream data = new ByteArrayOutputStream();
        data.writeBytes(gz(document()));

        // 空のメンバーが多数続いても、前の文書はそのまま読める
        for (int index = 0; index < 20000; index++) {
            data.writeBytes(empty);
        }

        assertEquals("Bananrama", nameOf(data.toByteArray()));
    }

    @Test
    @DisplayName("無圧縮の入力には展開後サイズの上限を当てない")
    void maxDecompressedSizeIsNotAppliedToUncompressedInput() {
        byte[] doc = document();

        for (long size : new long[] {0, 10}) {
            NbtIo.readBytes(doc, limit(size));
            NbtIo.readBytes(doc, limit(size).setCompression(Compression.NONE));
            assertEquals(2, NbtIo.readBytesAll(concat(doc, doc), limit(size)).size());
        }
    }

    @Test
    @DisplayName("zlibで繰り返し書いても同じバイト列になる")
    void repeatedZlibWritesGiveTheSameBytes() {
        NamedTag named = NbtIo.readBytes(document(), null);
        NbtWriteOptions options = new NbtWriteOptions().setCompression(Compression.ZLIB);
        byte[] first = NbtIo.writeBytes(named, options);

        for (int index = 0; index < 200; index++) {
            assertArrayEquals(first, NbtIo.writeBytes(named, options));
        }
    }

    @Test
    @DisplayName("末尾の欠けた圧縮データを持つチャンクはMALFORMED_DATAになる")
    void chunkWithMissingTrailerIsMalformed() {
        try (RegionFile region = openRegion()) {
            for (boolean gzip : new boolean[] {true, false}) {
                ChunkCompression compression;
                int trailer;

                if (gzip) {
                    compression = ChunkCompression.GZIP;
                    trailer = 8;
                } else {
                    compression = ChunkCompression.ZLIB;
                    trailer = 4;
                }

                byte[] data = compress(document(), gzip);

                for (int cut : new int[] {1, trailer, data.length / 2}) {
                    region.writeChunkRaw(0, 0,
                            new RawChunk(compression, Arrays.copyOf(data, data.length - cut)));
                    assertCode(ErrorCode.MALFORMED_DATA, () -> region.readChunk(0, 0));
                }
            }
        }
    }

    @Test
    @DisplayName("チャンクの展開はNBTの読み込みと同じ決まりに従う")
    void chunkDecompressionFollowsTheSameRulesAsNbt() {
        byte[] doc = document();
        List<RawChunk> readable = List.of(
                new RawChunk(ChunkCompression.GZIP, concat(gz(slice(doc, 0, 7)), gz(slice(doc, 7)))),
                new RawChunk(ChunkCompression.GZIP, concat(gz(doc), hex("6a756e6b"))),
                new RawChunk(ChunkCompression.ZLIB, concat(zl(doc), hex("6a756e6b"))));
        List<RawChunk> broken = List.of(
                new RawChunk(ChunkCompression.GZIP, concat(gz(doc), slice(gz(doc), 0, 10))),
                new RawChunk(ChunkCompression.ZLIB, dictionaryCompressed(doc)));

        try (RegionFile region = openRegion()) {
            for (RawChunk raw : readable) {
                region.writeChunkRaw(0, 0, raw);
                assertEquals("Bananrama", region.readChunk(0, 0).getString("name"));
            }

            for (RawChunk raw : broken) {
                region.writeChunkRaw(0, 0, raw);
                assertCode(ErrorCode.MALFORMED_DATA, () -> region.readChunk(0, 0));
            }
        }
    }

    // -- 深さの上限 -------------------------------------------------------------

    @Test
    @DisplayName("上限より深いデータの書き出しはLIMIT_EXCEEDEDになる")
    void writingDeeperThanMaxDepthIsLimitExceeded() {
        writeUncompressed(nested(512));
        writeUncompressed(nestedLists(512));

        for (NbtCompound root : List.of(nested(513), nestedLists(513))) {
            assertCode(ErrorCode.LIMIT_EXCEEDED, () -> writeUncompressed(root));
            assertCode(ErrorCode.LIMIT_EXCEEDED,
                    () -> NbtIo.writeBytes(new NamedTag("", root), null));
        }

        // 値も1段に数える
        NbtCompound leaf = nested(512);
        NbtCompound deepest = leaf;

        while (deepest.containsKey("a")) {
            deepest = deepest.getCompound("a");
        }

        deepest.set("v", new NbtInt(1));
        assertCode(ErrorCode.LIMIT_EXCEEDED, () -> writeUncompressed(leaf));
    }

    @Test
    @DisplayName("書き出しの深さ上限は引き上げられる")
    void maxDepthForWritingCanBeRaised() {
        NbtWriteOptions relaxed = NbtWriteOptions.uncompressed().setMaxDepth(600);
        byte[] data = NbtIo.writeBytes(new NamedTag("", nested(600)), relaxed);

        assertEquals(600, relaxed.maxDepth());
        NbtIo.readBytes(data, new NbtReadOptions().setMaxDepth(600));
        assertCode(ErrorCode.LIMIT_EXCEEDED, () -> NbtIo.readBytes(data, null));
    }

    @Test
    @DisplayName("自分自身を含むCompoundの書き出しはLIMIT_EXCEEDEDになる")
    void selfContainingCompoundIsLimitExceededWhenWritten() {
        NbtCompound root = new NbtCompound();
        root.set("self", root);

        assertCode(ErrorCode.LIMIT_EXCEEDED, () -> writeUncompressed(root));
    }

    @Test
    @DisplayName("深いデータを並行して読める")
    void concurrentDeepReadsSucceed() throws InterruptedException {
        byte[] deep = writeUncompressed(nested(511));
        byte[] shallow = document();
        List<Throwable> failures = Collections.synchronizedList(new ArrayList<>());
        List<Thread> threads = new ArrayList<>();

        for (byte[] data : List.of(deep, shallow, shallow)) {
            Thread thread = new Thread(() -> {
                for (int index = 0; index < 100; index++) {
                    NbtIo.readBytes(data, null);
                }
            });
            thread.setUncaughtExceptionHandler((source, error) -> failures.add(error));
            threads.add(thread);
        }

        for (Thread thread : threads) {
            thread.start();
        }

        for (Thread thread : threads) {
            thread.join();
        }

        assertTrue(failures.isEmpty(), () -> failures.toString());
    }

    // -- タグの扱い -------------------------------------------------------------

    @Test
    @DisplayName("配列の要素の境目の値を書き出して読み戻せる")
    void arrayBoundaryValuesAreWrittenAndReadBack() {
        NbtCompound root = new NbtCompound();
        root.set("b", new NbtByteArray(new byte[] {-128, 0, 127}));
        root.set("i", new NbtIntArray(new int[] {Integer.MIN_VALUE, 0, Integer.MAX_VALUE}));
        root.set("l", new NbtLongArray(new long[] {Long.MIN_VALUE, 0, Long.MAX_VALUE}));

        assertEquals(root, NbtIo.readBytes(writeUncompressed(root), null).tag());
        assertEquals(root, Snbt.parse(Snbt.write(root)));
    }

    @Test
    @DisplayName("サロゲートペアで指定したキーを型付き取得子で取り出せる")
    void typedGettersFindKeysWrittenAsSurrogatePairs() {
        String pair = "\ud83d\ude00";
        NbtCompound root = new NbtCompound();
        root.setString(pair, "x");

        assertEquals("x", root.optString(pair));
        assertEquals("x", root.getString(pair));
        assertEquals("x", root.getString(Character.toString(0x1F600)));

        root.setInt(pair, 3);
        assertEquals(3, root.getInt(pair));
    }

    @Test
    @DisplayName("リストの範囲外の位置への挿入と差し替えは弾く")
    void listPositionsOutOfRangeAreRejected() {
        NbtList empty = new NbtList();

        for (int index : new int[] {1, -1, 100}) {
            assertThrows(IndexOutOfBoundsException.class, () -> empty.insert(index, new NbtInt(1)));
            assertThrows(IndexOutOfBoundsException.class, () -> empty.set(index, new NbtInt(1)));
        }

        // 失敗した操作で要素型が確定していない
        assertEquals(TagType.END, empty.elementType());

        NbtList values = new NbtList(TagType.INT);
        values.add(new NbtInt(1));
        values.add(new NbtInt(2));

        for (int index : new int[] {3, -3, 100}) {
            assertThrows(IndexOutOfBoundsException.class, () -> values.insert(index, new NbtInt(9)));
        }

        values.insert(2, new NbtInt(3));
        values.insert(0, new NbtInt(0));
        assertEquals(List.of(0, 1, 2, 3), intValues(values));
    }

    @Test
    @DisplayName("リストの要素を差し替えられる")
    void listElementCanBeReplaced() {
        NbtList values = new NbtList(TagType.INT);
        values.add(new NbtInt(1));
        values.add(new NbtInt(2));

        values.set(1, new NbtInt(5));

        assertEquals(List.of(1, 5), intValues(values));
        assertCode(ErrorCode.UNEXPECTED_TAG_TYPE, () -> values.set(0, new NbtString("x")));
        assertEquals(new NbtInt(1), values.get(0));
    }

    // -- 補助 -------------------------------------------------------------------

    /** 名前hello worldのCompoundに、name=Bananramaだけを持つ無圧縮のNBT */
    private static byte[] document() {
        return concat(
                hex("0a000b"), "hello world".getBytes(StandardCharsets.US_ASCII),
                hex("080004"), "name".getBytes(StandardCharsets.US_ASCII),
                hex("0009"), "Bananrama".getBytes(StandardCharsets.US_ASCII),
                hex("00"));
    }

    private static byte[] hex(String text) {
        return HexFormat.of().parseHex(text);
    }

    private static byte[] concat(byte[]... parts) {
        ByteArrayOutputStream out = new ByteArrayOutputStream();

        for (byte[] part : parts) {
            out.writeBytes(part);
        }

        return out.toByteArray();
    }

    private static byte[] slice(byte[] data, int from, int to) {
        return Arrays.copyOfRange(data, from, to);
    }

    private static byte[] slice(byte[] data, int from) {
        return Arrays.copyOfRange(data, from, data.length);
    }

    /** 指定した位置の1ビットを反転する */
    private static byte[] flipped(byte[] data, int position) {
        byte[] result = data.clone();
        result[position] ^= 0x01;
        return result;
    }

    private static byte[] gz(byte[] data) {
        return compress(data, true);
    }

    private static byte[] zl(byte[] data) {
        return compress(data, false);
    }

    private static byte[] compress(byte[] data, boolean gzip) {
        ByteArrayOutputStream out = new ByteArrayOutputStream();

        try {
            OutputStream encoder;

            if (gzip) {
                encoder = new GZIPOutputStream(out);
            } else {
                encoder = new DeflaterOutputStream(out);
            }

            try (encoder) {
                encoder.write(data);
            }
        } catch (IOException error) {
            throw new AssertionError(error);
        }

        return out.toByteArray();
    }

    /** zlibの辞書を使って圧縮する */
    private static byte[] dictionaryCompressed(byte[] data) {
        Deflater deflater = new Deflater();

        try {
            deflater.setDictionary("Bananrama".getBytes(StandardCharsets.US_ASCII));
            deflater.setInput(data);
            deflater.finish();
            byte[] buffer = new byte[data.length + 64];
            int length = deflater.deflate(buffer);
            return Arrays.copyOf(buffer, length);
        } finally {
            deflater.end();
        }
    }

    /** 追加フィールド、ファイル名、コメント、ヘッダーのCRCをすべて持つgzipを作る */
    private static byte[] gzipWithOptionalFields(byte[] data) {
        byte[] header = concat(
                hex("1f8b081e0000000000ff"),
                hex("040041420000"),
                "name\0comment\0".getBytes(StandardCharsets.US_ASCII));
        Deflater deflater = new Deflater(Deflater.DEFAULT_COMPRESSION, true);
        byte[] body;

        try {
            deflater.setInput(data);
            deflater.finish();
            byte[] buffer = new byte[data.length + 64];
            body = Arrays.copyOf(buffer, deflater.deflate(buffer));
        } finally {
            deflater.end();
        }

        return concat(header, Arrays.copyOf(littleEndian(crc32(header)), 2), body,
                littleEndian(crc32(data)), littleEndian(data.length));
    }

    private static int crc32(byte[] data) {
        CRC32 crc = new CRC32();
        crc.update(data);
        return (int) crc.getValue();
    }

    private static byte[] littleEndian(int value) {
        return new byte[] {
            (byte) value, (byte) (value >>> 8), (byte) (value >>> 16), (byte) (value >>> 24)
        };
    }

    private static NbtReadOptions limit(long size) {
        return new NbtReadOptions().setMaxDecompressedSize(size);
    }

    private static String nameOf(byte[] data) {
        return NbtIo.readBytes(data, null).tag().getString("name");
    }

    /** 1件でも複数件でも読み込みがMALFORMED_DATAになることを確かめる */
    private static void assertRejected(byte[] data) {
        assertCode(ErrorCode.MALFORMED_DATA, () -> NbtIo.readBytes(data, null));
        assertCode(ErrorCode.MALFORMED_DATA, () -> NbtIo.readBytesAll(data, null));
    }

    private static void assertCode(ErrorCode expected, Runnable action) {
        SpringNbtException error = assertThrows(SpringNbtException.class, action::run);
        assertEquals(expected, error.code(), error.getMessage());
    }

    private RegionFile openRegion() {
        return RegionFile.open(work.resolve("r.0.0.mca"), RegionFileMode.READ_WRITE);
    }

    /** ルートを含めてdepth段のCompoundを作る */
    private static NbtCompound nested(int depth) {
        NbtCompound root = new NbtCompound();

        for (int level = 1; level < depth; level++) {
            NbtCompound outer = new NbtCompound();
            outer.set("a", root);
            root = outer;
        }

        return root;
    }

    /** ルートのCompoundの下に、リストを入れ子にして合わせてdepth段にする */
    private static NbtCompound nestedLists(int depth) {
        NbtList inner = new NbtList();

        for (int level = 2; level < depth; level++) {
            NbtList outer = new NbtList(TagType.LIST);
            outer.add(inner);
            inner = outer;
        }

        NbtCompound root = new NbtCompound();
        root.set("a", inner);
        return root;
    }

    private static byte[] writeUncompressed(NbtCompound root) {
        return NbtIo.writeBytes(new NamedTag("", root), NbtWriteOptions.uncompressed());
    }

    private static List<Integer> intValues(NbtList list) {
        List<Integer> values = new ArrayList<>();

        for (NbtTag item : list) {
            values.add(((NbtInt) item).value());
        }

        return values;
    }
}
