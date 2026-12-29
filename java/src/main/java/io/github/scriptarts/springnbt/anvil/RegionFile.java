package io.github.scriptarts.springnbt.anvil;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.internal.Compressions;
import io.github.scriptarts.springnbt.internal.SafeFiles;
import io.github.scriptarts.springnbt.nbt.Compression;
import io.github.scriptarts.springnbt.nbt.NamedTag;
import io.github.scriptarts.springnbt.nbt.NbtCompound;
import io.github.scriptarts.springnbt.nbt.NbtIo;
import io.github.scriptarts.springnbt.nbt.NbtReadOptions;
import io.github.scriptarts.springnbt.nbt.NbtWriteOptions;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.NoSuchFileException;
import java.nio.file.Path;
import java.time.Instant;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.TreeMap;
import java.util.zip.GZIPOutputStream;

/**
 * Anvilのリージョンファイル ({@code r.X.Z.mca})
 * 32×32チャンクを格納する
 *
 * <p>ファイル全体をメモリに読み込んで扱う
 * 実データのリージョンは数MB程度で、この方が「触っていないチャンクのバイト配置をそのまま保つ」ことを保証しやすい
 * 開いて何も変えずに{@link #flush()}すると、バイト単位で元と同じファイルになる
 * ただし空のファイルは、8KiBのヘッダだけのファイルになる
 *
 * <p>書き込みと削除は{@link #flush()}までメモリに置く
 * 書き出すファイルは一時ファイルに書いてから置き換えるので、途中で失敗しても元のファイルが残る
 * 置き換えたあとはフォルダもディスクへ同期し、フォルダを新しく作ったときはその親も同期する
 */
public final class RegionFile implements AutoCloseable {

    /** セクタ長 */
    public static final int SECTOR_SIZE = 4096;

    /** ロケーションテーブルとタイムスタンプテーブルが占めるセクタ数 */
    private static final int HEADER_SECTORS = 2;

    /** 1リージョンに入るチャンク数 */
    private static final int CHUNK_COUNT = 1024;

    /** 1チャンクが確保できるセクタ数の上限（長さフィールドがu8のため） */
    private static final int MAX_SECTORS = 255;

    /**
     * リージョン内に収められるペイロードの上限
     * 超えると外部ファイルへ退避する
     */
    private static final int MAX_INLINE_PAYLOAD = (MAX_SECTORS * SECTOR_SIZE) - 5;

    private final Path path;
    private final Path directory;
    private final RegionFileMode mode;
    private final int regionX;
    private final int regionZ;
    private final int[] offsets = new int[CHUNK_COUNT];
    private final int[] sectorCounts = new int[CHUNK_COUNT];
    private final int[] timestamps = new int[CHUNK_COUNT];

    private byte[] data;
    private boolean dirty;
    private boolean closed;

    // 直前の書き出しに失敗し、そのあと成功していないか
    private boolean writeFailed;

    // ファイルの名前の変更や削除、フォルダの同期などの操作
    // テストで失敗や順番を確かめるときに差し替える
    SafeFiles.Operations fileOperations = SafeFiles.DEFAULT_OPERATIONS;

    // 開いたときにファイルがまだ無かったか
    // 無ければ、変更が無くても書き出すときに作る
    private boolean missingOnDisk;

    // まだ書き出していない.mccの変更
    // 添字ごとに、書く内容か、削除を表すnullを持つ
    private final Map<Integer, byte[]> pendingExternal = new TreeMap<>();

    private RegionFile(Path path, RegionFileMode mode, RegionPos position, byte[] data) {
        this.path = path;
        this.mode = mode;
        this.data = data;
        this.regionX = position.x();
        this.regionZ = position.z();

        Path parent = path.getParent();
        if (parent == null) {
            this.directory = Path.of(".");
        } else {
            this.directory = parent;
        }

        parseHeader();
    }

    /**
     * このリージョンのX座標
     *
     * @return 座標
     */
    public int regionX() {
        return regionX;
    }

    /**
     * このリージョンのZ座標
     *
     * @return 座標
     */
    public int regionZ() {
        return regionZ;
    }

    /**
     * リージョンファイルを開く
     *
     * @param path {@code r.X.Z.mca}という名前のファイル
     * 座標はファイル名から読み取る
     * @param mode 読み取り専用か読み書きか
     * @return 開いたリージョン
     * @throws SpringNbtException ファイル名から座標を読み取れない、または読み込みに失敗した場合と、
     * その場所にフォルダやFIFOのような通常のファイルでないものがある場合
     */
    public static RegionFile open(Path path, RegionFileMode mode) {
        Objects.requireNonNull(path, "path");
        Path fileName = path.getFileName();
        RegionPos position = null;
        // ルートのようにファイル名の無いパスは、座標を読み取れない
        if (fileName != null) {
            position = RegionPos.fromFileName(fileName.toString());
        }

        if (position == null) {
            throw SpringNbtException.invalidArgument(
                    "リージョンファイル名として解釈できない: " + path);
        }

        byte[] raw;

        // FIFOなどは開くと止まるので、読む前に種類を確かめる
        boolean exists = SafeFiles.regularFileExists(path);

        // 既にあるファイルは読み込み、無ければ空のヘッダだけを組み立てる
        if (exists) {
            try {
                raw = Files.readAllBytes(path);
            } catch (IOException error) {
                throw new SpringNbtException(ErrorCode.IO, "ファイルを読めない: " + path, error);
            }
        } else if (mode == RegionFileMode.READ_WRITE) {
            // 読み書きモードなら、存在しないファイルは空のリージョンとして扱う
            raw = new byte[HEADER_SECTORS * SECTOR_SIZE];
        } else {
            throw new SpringNbtException(ErrorCode.IO, "ファイルが存在しない: " + path);
        }

        RegionFile opened = new RegionFile(path, mode, position, raw);
        opened.missingOnDisk = !exists;
        return opened;
    }

    /**
     * 読み取り専用でリージョンファイルを開く
     *
     * @param path ファイルパス
     * @return 開いたリージョン
     */
    public static RegionFile open(Path path) {
        return open(path, RegionFileMode.READ_ONLY);
    }

    /** ヘッダを解析し、ロケーションとタイムスタンプを取り込む */
    private void parseHeader() {
        // 空ファイルは「チャンクが1つも無いリージョン」として受け入れる
        if (data.length == 0) {
            data = new byte[HEADER_SECTORS * SECTOR_SIZE];
            return;
        }

        if (data.length < HEADER_SECTORS * SECTOR_SIZE) {
            throw SpringNbtException.malformed("ヘッダが足りない: " + data.length + " バイト（最低 "
                    + (HEADER_SECTORS * SECTOR_SIZE) + " バイト必要）");
        }

        int fileLength = data.length;

        // 最後のチャンクのデータの直後でファイルが終わり、長さが4096の倍数になっていないことがある
        // 足りない分をゼロで埋め、ほかのファイルと同じようにセクタ単位で扱う
        if (fileLength % SECTOR_SIZE != 0) {
            data = Arrays.copyOf(data, fileLength + (SECTOR_SIZE - (fileLength % SECTOR_SIZE)));
        }

        int totalSectors = data.length / SECTOR_SIZE;
        Map<Integer, Integer> sectorOwner = new HashMap<>();

        // ロケーションテーブルの1024エントリを順に取り込む
        for (int index = 0; index < CHUNK_COUNT; index++) {
            long entry = readUnsigned(index * 4, 4);
            int offset = (int) (entry >>> 8);
            int count = (int) (entry & 0xFF);

            timestamps[index] = (int) readUnsigned(SECTOR_SIZE + (index * 4), 4);

            if (offset == 0 && count == 0) {
                continue;
            }

            if (offset < HEADER_SECTORS) {
                throw SpringNbtException.malformed(
                        "チャンク " + index + " のオフセットがヘッダ領域を指している: " + offset);
            }

            if (count == 0) {
                throw SpringNbtException.malformed(
                        "チャンク " + index + " のセクタ数が 0 なのにオフセットが設定されている");
            }

            if (offset + count > totalSectors) {
                throw SpringNbtException.malformed(
                        "チャンク " + index + " の割り当てがファイル外へはみ出している");
            }

            // ゼロで埋めた部分まで割り当てが続くチャンクは、データが元のファイルの中で終わっていなければならない
            if ((long) (offset + count) * SECTOR_SIZE > fileLength) {
                ensureDataWithinFile(index, offset * SECTOR_SIZE, fileLength);
            }

            // 同じセクタを2つのチャンクが指していたら、どちらかがおかしくなっている
            for (int sector = offset; sector < offset + count; sector++) {
                Integer owner = sectorOwner.put(sector, index);

                if (owner != null) {
                    throw SpringNbtException.malformed("セクタ " + sector + " がチャンク " + owner
                            + " とチャンク " + index + " で重複している");
                }
            }

            offsets[index] = offset;
            sectorCounts[index] = count;
        }
    }

    /** チャンクのデータ（長さの4バイトを含む）が元のファイルの中で終わっているかを確かめる */
    private void ensureDataWithinFile(int index, int start, int fileLength) {
        // 長さの4バイトを読み切れなければ、データの終わりが分からない
        if (start + 4 > fileLength) {
            throw SpringNbtException.malformed("チャンク" + index + "のデータがファイルの終わりで切れている");
        }

        int length = (int) readUnsigned(start, 4);

        // 埋めたゼロをデータとして読まないよう、元のファイルの長さと比べる
        if ((long) start + 4 + length > fileLength) {
            throw SpringNbtException.malformed("チャンク" + index + "のデータがファイルの終わりで切れている");
        }
    }

    /** 指定した座標がこのリージョンの担当範囲にあるか確認し、添字を返す */
    private int indexOf(int chunkX, int chunkZ) {
        ChunkPos position = new ChunkPos(chunkX, chunkZ);
        RegionPos region = position.region();

        if (region.x() != regionX || region.z() != regionZ) {
            throw SpringNbtException.invalidArgument("チャンク (" + chunkX + ", " + chunkZ
                    + ") はリージョン (" + regionX + ", " + regionZ + ") の担当外");
        }

        return position.index();
    }

    private void ensureWritable() {
        if (mode == RegionFileMode.READ_ONLY) {
            throw SpringNbtException.invalidArgument("読み取り専用で開いたリージョンには書き込めない");
        }
    }

    private void ensureOpen() {
        if (closed) {
            throw SpringNbtException.invalidArgument("既に閉じられたリージョンファイル");
        }
    }

    /**
     * チャンクが存在するか
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @return 存在すればtrue
     */
    public boolean hasChunk(int chunkX, int chunkZ) {
        ensureOpen();
        return sectorCounts[indexOf(chunkX, chunkZ)] > 0;
    }

    /**
     * 存在するチャンクの座標を、ロケーションテーブルの並び順で返す
     * 座標がintに収まらないチャンクは、どのメソッドでも指せないので含めない
     *
     * @return チャンク座標の一覧
     */
    public List<ChunkPos> chunkPositions() {
        ensureOpen();
        List<ChunkPos> result = new ArrayList<>();

        // 添字の昇順に走査する（localZが外、localXが内）
        for (int index = 0; index < CHUNK_COUNT; index++) {
            if (sectorCounts[index] == 0) {
                continue;
            }

            long chunkX = chunkXAt(index);
            long chunkZ = chunkZAt(index);

            // ファイル名のリージョン座標の絶対値が大きいと、チャンク座標がintの範囲を超える
            if (chunkX != (int) chunkX || chunkZ != (int) chunkZ) {
                continue;
            }

            result.add(new ChunkPos((int) chunkX, (int) chunkZ));
        }

        return result;
    }

    /**
     * チャンクの最終更新時刻（Unix秒）
     * タイムスタンプテーブルの値をそのまま返すため、チャンクが無くても0とは限らない
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @return 時刻
     */
    public int timestamp(int chunkX, int chunkZ) {
        ensureOpen();
        return timestamps[indexOf(chunkX, chunkZ)];
    }

    /**
     * チャンクの最終更新時刻を設定する
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @param value  時刻
     */
    public void setTimestamp(int chunkX, int chunkZ, int value) {
        ensureOpen();
        ensureWritable();
        timestamps[indexOf(chunkX, chunkZ)] = value;
        dirty = true;
    }

    /**
     * チャンクを圧縮されたまま取り出す
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @return チャンク
     * 存在しなければnull
     */
    public RawChunk readChunkRaw(int chunkX, int chunkZ) {
        ensureOpen();
        return readRawAt(indexOf(chunkX, chunkZ));
    }

    /**
     * 添字の位置のチャンクを圧縮されたまま取り出す
     * 座標を通さないので、チャンク座標がintに収まらないリージョンでも使える
     */
    private RawChunk readRawAt(int index) {
        if (sectorCounts[index] == 0) {
            return null;
        }

        int start = offsets[index] * SECTOR_SIZE;
        int length = (int) readUnsigned(start, 4);
        int schemeByte = data[start + 4] & 0xFF;

        if (length < 1) {
            throw SpringNbtException.malformed(
                    "チャンク " + describeChunk(index) + " の length が不正: " + length);
        }

        // 4を足すと桁あふれする値があるので、右辺から引いて比べる
        if (length > (sectorCounts[index] * SECTOR_SIZE) - 4) {
            throw SpringNbtException.malformed("チャンク " + describeChunk(index)
                    + " の length が確保セクタ数を超えている");
        }

        boolean external = (schemeByte & 0x80) != 0;
        ChunkCompression compression = ChunkCompression.fromId(schemeByte & 0x7F);

        if (external) {
            byte[] pending = pendingExternal.get(index);

            // まだ書き出していない内容があれば、ディスクの.mccより先に使う
            if (pending != null) {
                return new RawChunk(compression, pending.clone(), true);
            }

            // 最上位ビットが立っている場合、本体はc.X.Z.mccにある
            return new RawChunk(compression, readExternalFile(index), true);
        }

        byte[] body = Arrays.copyOfRange(data, start + 5, start + 4 + length);
        return new RawChunk(compression, body, false);
    }

    /** 添字の位置の、絶対チャンクX座標 */
    private long chunkXAt(int index) {
        return (regionX * 32L) + (index % 32);
    }

    /** 添字の位置の、絶対チャンクZ座標 */
    private long chunkZAt(int index) {
        return (regionZ * 32L) + (index / 32);
    }

    /** エラーの文に入れるチャンク座標 */
    private String describeChunk(int index) {
        return "(" + chunkXAt(index) + ", " + chunkZAt(index) + ")";
    }

    /**
     * チャンクをNBTとして読む
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @return チャンク
     * 存在しなければnull
     */
    public NbtCompound readChunk(int chunkX, int chunkZ) {
        RawChunk raw = readChunkRaw(chunkX, chunkZ);

        if (raw == null) {
            return null;
        }

        byte[] plain = ChunkCodec.decompress(raw);
        NbtReadOptions options = NbtReadOptions.defaults().setCompression(Compression.NONE);
        return NbtIo.readBytes(plain, options).tag();
    }

    /**
     * チャンクをNBTとして書き込む
     * 圧縮方式はZlib
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @param tag    書き込む内容
     */
    public void writeChunk(int chunkX, int chunkZ, NbtCompound tag) {
        writeChunk(chunkX, chunkZ, tag, ChunkCompression.ZLIB);
    }

    /**
     * チャンクをNBTとして、圧縮方式を指定して書き込む
     *
     * @param chunkX      絶対チャンクX座標
     * @param chunkZ      絶対チャンクZ座標
     * @param tag         書き込む内容
     * @param compression 圧縮方式
     */
    public void writeChunk(int chunkX, int chunkZ, NbtCompound tag, ChunkCompression compression) {
        Objects.requireNonNull(tag, "tag");
        NbtWriteOptions options = NbtWriteOptions.defaults().setCompression(Compression.NONE);
        byte[] plain = NbtIo.writeBytes(new NamedTag("", tag), options);
        writeChunkRaw(chunkX, chunkZ,
                new RawChunk(compression, ChunkCodec.compress(plain, compression)));
    }

    /**
     * 圧縮済みのチャンクをそのまま書き込む
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @param raw    書き込む内容
     */
    public void writeChunkRaw(int chunkX, int chunkZ, RawChunk raw) {
        Objects.requireNonNull(raw, "raw");
        ensureOpen();
        ensureWritable();

        int index = indexOf(chunkX, chunkZ);
        boolean useExternal = raw.data().length > MAX_INLINE_PAYLOAD;

        byte[] payload;
        int schemeByte;

        if (useExternal) {
            // 255セクタ（約1MiB）に収まらないチャンクは外部ファイルへ退避し、リージョンには目印だけ残す
            payload = new byte[0];
            schemeByte = raw.compression().id() | 0x80;
        } else {
            payload = raw.data();
            schemeByte = raw.compression().id();
        }

        int totalLength = 4 + 1 + payload.length;
        int needed = (totalLength + SECTOR_SIZE - 1) / SECTOR_SIZE;

        if (needed > MAX_SECTORS) {
            throw SpringNbtException.invalidArgument(
                    "チャンクが大きすぎる: " + needed + " セクタ（上限 " + MAX_SECTORS + "）");
        }

        int start = allocateSectors(index, needed);

        // 確保した領域をゼロで埋めてから書く（前の内容を残さないため）
        Arrays.fill(data, start * SECTOR_SIZE, (start + needed) * SECTOR_SIZE, (byte) 0);

        int position = start * SECTOR_SIZE;
        writeUnsigned(position, 1 + payload.length, 4);
        data[position + 4] = (byte) schemeByte;
        System.arraycopy(payload, 0, data, position + 5, payload.length);

        // .mccは書き出すまで触らない
        // 内部に収まる場合は、残っている.mccを書き出すときに消す
        if (useExternal) {
            pendingExternal.put(index, raw.data().clone());
        } else {
            pendingExternal.put(index, null);
        }

        offsets[index] = start;
        sectorCounts[index] = needed;
        timestamps[index] = (int) Instant.now().getEpochSecond();
        dirty = true;
    }

    /**
     * チャンクを削除する
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @return 削除できたらtrue
     */
    public boolean deleteChunk(int chunkX, int chunkZ) {
        ensureOpen();
        ensureWritable();

        int index = indexOf(chunkX, chunkZ);

        if (sectorCounts[index] == 0) {
            return false;
        }

        pendingExternal.put(index, null);
        offsets[index] = 0;
        sectorCounts[index] = 0;
        timestamps[index] = 0;
        dirty = true;
        return true;
    }

    /**
     * 必要なセクタ数を確保し、開始セクタ番号を返す
     *
     * <p>既存の割り当てがちょうど同じ大きさなら、その場所をそのまま使う
     * そうでなければ先頭から空き領域を探し、無ければ末尾へ追加する
     */
    private int allocateSectors(int index, int needed) {
        // 大きさが変わらないなら動かさない
        // 触っていないチャンクの配置を保つため
        if (sectorCounts[index] == needed) {
            return offsets[index];
        }

        boolean[] used = buildSectorUsage(index);
        int totalSectors = data.length / SECTOR_SIZE;
        int run = 0;

        // 先頭から連続した空き領域を探す
        for (int sector = HEADER_SECTORS; sector < totalSectors; sector++) {
            if (used[sector]) {
                run = 0;
                continue;
            }

            run += 1;

            if (run == needed) {
                return sector - needed + 1;
            }
        }

        // 見つからなければ末尾へ追加する
        // 末尾の空きは再利用できる
        int start = totalSectors - run;
        data = Arrays.copyOf(data, (start + needed) * SECTOR_SIZE);
        return start;
    }

    /**
     * セクタの使用状況を作る
     * {@code ignoreIndex}のチャンクは空きとして扱う
     */
    private boolean[] buildSectorUsage(int ignoreIndex) {
        int totalSectors = data.length / SECTOR_SIZE;
        boolean[] used = new boolean[totalSectors];

        // ヘッダの2セクタは常に使用中
        for (int sector = 0; sector < HEADER_SECTORS && sector < totalSectors; sector++) {
            used[sector] = true;
        }

        // 他のチャンクが占めているセクタに印を付ける
        for (int other = 0; other < CHUNK_COUNT; other++) {
            if (other == ignoreIndex || sectorCounts[other] == 0) {
                continue;
            }

            // 他のチャンクが占めるセクタに印を付ける
            for (int sector = offsets[other]; sector < offsets[other] + sectorCounts[other]; sector++) {
                if (sector < totalSectors) {
                    used[sector] = true;
                }
            }
        }

        return used;
    }

    /**
     * 全チャンクを隙間なく詰め直す
     * 断片化したファイルを縮めたいときに使う
     */
    public void optimize() {
        ensureOpen();
        ensureWritable();

        List<int[]> indices = new ArrayList<>();
        List<RawChunk> chunks = new ArrayList<>();

        // 先に全チャンクを取り出してから、新しい配置で書き直す
        for (int index = 0; index < CHUNK_COUNT; index++) {
            if (sectorCounts[index] == 0) {
                continue;
            }

            // 座標がintに収まらないリージョンもあるので、添字のまま取り出す
            indices.add(new int[] { index });
            chunks.add(readRawAt(index));
        }

        int[] savedTimestamps = timestamps.clone();
        data = new byte[HEADER_SECTORS * SECTOR_SIZE];
        Arrays.fill(offsets, 0);
        Arrays.fill(sectorCounts, 0);

        int nextSector = HEADER_SECTORS;

        // 添字の昇順に、先頭から詰めて配置する
        for (int position = 0; position < chunks.size(); position++) {
            int index = indices.get(position)[0];
            RawChunk raw = chunks.get(position);

            byte[] payload;
            int schemeByte;

            // 外部ファイルへ退避したチャンクは、本体を持たず印だけを書く
            if (raw.external()) {
                payload = new byte[0];
                schemeByte = raw.compression().id() | 0x80;
            } else {
                payload = raw.data();
                schemeByte = raw.compression().id();
            }

            int needed = (4 + 1 + payload.length + SECTOR_SIZE - 1) / SECTOR_SIZE;
            data = Arrays.copyOf(data, (nextSector + needed) * SECTOR_SIZE);

            int offset = nextSector * SECTOR_SIZE;
            writeUnsigned(offset, 1 + payload.length, 4);
            data[offset + 4] = (byte) schemeByte;
            System.arraycopy(payload, 0, data, offset + 5, payload.length);

            offsets[index] = nextSector;
            sectorCounts[index] = needed;
            nextSector += needed;
        }

        System.arraycopy(savedTimestamps, 0, timestamps, 0, CHUNK_COUNT);
        dirty = true;
    }

    /**
     * 変更をファイルへ書き出す
     *
     * <p>開いてから変更が無く、ファイルが既にあれば何もしない
     *
     * <p>新しい内容は一時ファイルに書いて同期してから、{@code .mcc}、{@code .mca}の順に置き換え、最後に要らない{@code .mcc}を消す
     *
     * @throws SpringNbtException 書き出せない場合（{@link ErrorCode#IO}）
     * 変更はメモリに残るので、もう一度呼べば書き出せる
     */
    public void flush() {
        ensureOpen();

        if (mode == RegionFileMode.READ_ONLY) {
            return;
        }

        // 変更が無く、ファイルも既にあるなら書き出さない
        // 読んだだけのリージョンを書き直すと、長さが4096の倍数でないファイルの末尾が埋まってしまう
        if (!dirty && !missingOnDisk) {
            return;
        }

        writeHeader();
        boolean written = false;

        try {
            // 読み書きで開いたフォルダがまだ無ければ、書き出す前に作る
            ensureDirectory();
            save();
            written = true;
        } catch (IOException error) {
            throw new SpringNbtException(ErrorCode.IO, "ファイルへ書けない: " + path, error);
        } finally {
            // RegionFolderがこのリージョンを後回しにして閉じられるよう、書き出せなかったことを覚えておく
            writeFailed = !written;
        }

        pendingExternal.clear();
        dirty = false;
        missingOnDisk = false;
    }

    /** {@code .mcc}と{@code .mca}を置き換えてから、要らない{@code .mcc}を消す */
    private void save() throws IOException {
        List<SafeFiles.FileWrite> writes = new ArrayList<>();
        List<Path> removals = new ArrayList<>();

        // 何かを変える前に、置き換えるファイルと消すファイルをすべて調べる
        for (Map.Entry<Integer, byte[]> entry : pendingExternal.entrySet()) {
            Path external = externalPath(entry.getKey());

            // 削除する.mccは場所を調べて覚えておく
            if (entry.getValue() == null) {
                // 通常のファイルでないものがあれば、消さずにIOにする
                SafeFiles.regularFileExists(external);
                removals.add(external);
                continue;
            }

            Path target = SafeFiles.resolveLink(external);
            SafeFiles.ensureReplaceable(target, fileOperations);
            writes.add(new SafeFiles.FileWrite(target, entry.getValue()));
        }

        Path regionTarget = SafeFiles.resolveLink(path);
        SafeFiles.ensureReplaceable(regionTarget, fileOperations);
        // .mccを先に置き換え、.mcaを最後にする
        writes.add(new SafeFiles.FileWrite(regionTarget, data));
        SafeFiles.replace(writes, fileOperations);

        // 新しい.mcaから参照されなくなった.mccを消す
        // 名前の変更がディスクへ届いてから消すので、途中で電源が切れても、消した.mccを指す.mcaは残らない
        for (Path external : removals) {
            SafeFiles.delete(external, fileOperations);
        }
    }

    /**
     * 現在の内容をバイト列として組み立てる
     * ファイルには書かない
     *
     * @return バイト列
     */
    public byte[] toBytes() {
        ensureOpen();
        writeHeader();
        return data.clone();
    }

    /** ロケーションテーブルとタイムスタンプテーブルを先頭2セクタへ書き戻す */
    private void writeHeader() {
        // ロケーションテーブルとタイムスタンプテーブルを、添字順に組み立て直す
        for (int index = 0; index < CHUNK_COUNT; index++) {
            long entry = ((long) offsets[index] << 8) | (long) sectorCounts[index];
            writeUnsigned(index * 4, entry, 4);
            writeUnsigned(SECTOR_SIZE + (index * 4), timestamps[index] & 0xFFFFFFFFL, 4);
        }
    }

    /** 変更があれば書き出してから閉じる */
    @Override
    public void close() {
        if (closed) {
            return;
        }

        if (dirty && mode == RegionFileMode.READ_WRITE) {
            flush();
        }

        closed = true;
    }

    /**
     * 変更の無いリージョンを初めて変える前に、ファイルを置き換えられるかを確かめる
     * ファイルを書けることに加えて、置き換え先のフォルダに一時ファイルを作れることも確かめる
     * 書けないリージョンが変更を持ったまま残ると、閉じられなくなり、ほかのリージョンを開けなくなる
     * 読み取り専用で開いたリージョンは、書き込みと削除の側でエラーになるので調べない
     *
     * @throws SpringNbtException 置き換えられない場合（{@link ErrorCode#IO}）
     */
    void ensureReplaceableBeforeChange() {
        // 変更のあるリージョンと、読み取り専用のリージョンは確かめない
        if (dirty || mode == RegionFileMode.READ_ONLY) {
            return;
        }

        try {
            Path target = SafeFiles.resolveLink(path);
            SafeFiles.ensureReplaceable(target, fileOperations);
            SafeFiles.ensureTemporaryCreatable(target);
        } catch (IOException error) {
            throw new SpringNbtException(ErrorCode.IO, "ファイルを置き換えられない: " + path, error);
        }
    }

    /** 直前の書き出しに失敗し、そのあと成功していないか */
    boolean writeFailed() {
        return writeFailed;
    }

    /**
     * ファイルがまだ無く、変更もしていないか
     * 書き出すと、チャンクの無いファイルができる
     */
    boolean isUntouched() {
        return missingOnDisk && !dirty;
    }

    /**
     * チャンクが1つでもあるか
     * 閉じたあとでも調べられる
     */
    boolean hasAnyChunk() {
        // 添字を順に調べる
        for (int count : sectorCounts) {
            if (count > 0) {
                return true;
            }
        }

        return false;
    }

    // -- バイト操作 ---------------------------------------------------------

    /** 指定位置からビッグエンディアンで読む */
    private long readUnsigned(int position, int count) {
        long value = 0;

        // 上位バイトから順に積み上げる
        for (int offset = 0; offset < count; offset++) {
            value = (value << 8) | (data[position + offset] & 0xFFL);
        }

        return value;
    }

    /** 指定位置へビッグエンディアンで書く */
    private void writeUnsigned(int position, long value, int count) {
        // 上位バイトから順に取り出す
        for (int offset = 0; offset < count; offset++) {
            data[position + offset] = (byte) ((value >>> ((count - 1 - offset) * 8)) & 0xFF);
        }
    }

    // -- 外部ファイル (.mcc) ------------------------------------------------

    /** 添字の位置のチャンクの外部ファイル */
    private Path externalPath(int index) {
        return directory.resolve("c." + chunkXAt(index) + "." + chunkZAt(index) + ".mcc");
    }

    private byte[] readExternalFile(int index) {
        Path external = externalPath(index);
        // FIFOなどは開くと止まるので、読む前に種類を確かめる
        SafeFiles.regularFileExists(external);

        try {
            return Files.readAllBytes(external);
        } catch (NoSuchFileException error) {
            throw new SpringNbtException(
                    ErrorCode.MALFORMED_DATA, "外部チャンクファイルが無い: " + external, error);
        } catch (IOException error) {
            throw new SpringNbtException(
                    ErrorCode.IO, "外部チャンクファイルを読めない: " + external, error);
        }
    }

    /**
     * ファイルを置くディレクトリが無ければ作る
     *
     * <p>読むだけの操作で空のディレクトリができないよう、書き出す直前にだけ呼ぶ
     */
    private void ensureDirectory() {
        List<Path> missing = new ArrayList<>();

        // これから作るフォルダを、深いほうから覚えておく
        for (Path current = directory.toAbsolutePath();
                current != null && !Files.exists(current);
                current = current.getParent()) {
            missing.add(current);
        }

        try {
            Files.createDirectories(directory);
        } catch (IOException error) {
            throw new SpringNbtException(ErrorCode.IO, "ディレクトリを作れない: " + directory, error);
        }

        // 作ったフォルダの名前もディスクへ届くよう、それぞれの親を同期する
        for (Path created : missing) {
            fileOperations.syncDirectory(created.getParent());
        }
    }
}

/** チャンクのペイロードを圧縮方式IDに従って展開・圧縮する */
final class ChunkCodec {

    /**
     * チャンク1つを展開した大きさの上限（1GiB）
     * 小さいファイルが極端に大きく展開されても、メモリを使い切らないようにする
     */
    static final long MAX_DECOMPRESSED_SIZE = 1L << 30;

    private ChunkCodec() {
        // ユーティリティクラス
    }

    /** 圧縮済みペイロードを展開する */
    static byte[] decompress(RawChunk raw) {
        return decompress(raw, MAX_DECOMPRESSED_SIZE);
    }

    /**
     * 展開した大きさの上限を指定して、圧縮済みペイロードを展開する
     * 無圧縮のチャンクは、すでに読み込んだ本体をそのまま返すので、上限の対象にしない
     */
    static byte[] decompress(RawChunk raw, long maxSize) {
        return switch (raw.compression()) {
            case NONE -> raw.data();
            // gzipとzlibはNBTの読み込みと同じ決まりで展開する
            case GZIP -> Compressions.gunzip(raw.data(), maxSize);
            case ZLIB -> Compressions.unzlib(raw.data(), maxSize);
            case LZ4 -> Lz4.decompress(raw.data(), maxSize);
            case CUSTOM -> throw SpringNbtException.unsupportedFeature(
                    "カスタム圧縮のチャンクは扱えない。生バイトAPI (readChunkRaw) を使うこと");
        };
    }

    /** ペイロードを指定の方式で圧縮する */
    static byte[] compress(byte[] plain, ChunkCompression compression) {
        if (compression == ChunkCompression.NONE) {
            return plain;
        }

        if (compression != ChunkCompression.GZIP && compression != ChunkCompression.ZLIB) {
            throw SpringNbtException.unsupportedFeature(
                    "この圧縮方式では書き込めない: " + compression.asString());
        }

        if (compression == ChunkCompression.ZLIB) {
            return Compressions.zlib(plain);
        }

        try (ByteArrayOutputStream destination = new ByteArrayOutputStream()) {
            // ストリームを閉じてフッタを書かせてからtoByteArrayする必要がある
            try (OutputStream encoder = new GZIPOutputStream(destination)) {
                encoder.write(plain);
            }

            return destination.toByteArray();
        } catch (IOException error) {
            throw new SpringNbtException(ErrorCode.IO, "チャンクを圧縮できない", error);
        }
    }
}
