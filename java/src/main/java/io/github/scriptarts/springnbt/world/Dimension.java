package io.github.scriptarts.springnbt.world;

import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.anvil.ChunkPos;
import io.github.scriptarts.springnbt.anvil.RegionFileMode;
import io.github.scriptarts.springnbt.anvil.RegionFolder;
import io.github.scriptarts.springnbt.nbt.NbtCompound;
import io.github.scriptarts.springnbt.nbt.NbtIo;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;

/**
 * ワールド内の次元1つ分
 * {@code region/} {@code entities/} {@code poi/}をまとめて扱う
 *
 * <p>ブロックの取得・設定は<strong>絶対ワールド座標</strong>で行い、リージョン・チャンク・セクションの解決は内部で済ませる
 */
public final class Dimension implements AutoCloseable {

    /** オーバーワールドの次元ID */
    public static final String OVERWORLD = "minecraft:overworld";

    /** ネザーの次元ID */
    public static final String THE_NETHER = "minecraft:the_nether";

    /** エンドの次元ID */
    public static final String THE_END = "minecraft:the_end";

    private final String id;
    private final Path directory;
    private final WorldOpenOptions options;
    private final WorldLayout layout;
    // キーは読んだ位置
    // xPosやzPosが食い違うチャンクも、読んだ位置へ書き戻す
    private final Map<Long, Chunk> chunkCache = new HashMap<>();

    private RegionFolder regions;
    private RegionFolder entities;
    private RegionFolder poi;
    private boolean closed;

    Dimension(String id, Path directory, WorldOpenOptions options, WorldLayout layout) {
        this.id = id;
        this.directory = directory;
        this.options = options;
        this.layout = layout;
    }

    /**
     * 次元ID（{@code minecraft:overworld}など）
     *
     * @return 次元ID
     */
    public String id() {
        return id;
    }

    /**
     * この次元のディレクトリ
     *
     * @return パス
     */
    public Path directory() {
        return directory;
    }

    /**
     * 地形のリージョンフォルダ
     * 無ければnull
     *
     * @return フォルダ
     */
    public RegionFolder regionFolder() {
        regions = folder(regions, "region");
        return regions;
    }

    /**
     * エンティティのリージョンフォルダ
     * 無ければnull
     *
     * @return フォルダ
     */
    public RegionFolder entityFolder() {
        entities = folder(entities, "entities");
        return entities;
    }

    /**
     * POIのリージョンフォルダ
     * 無ければnull
     *
     * @return フォルダ
     */
    public RegionFolder poiFolder() {
        poi = folder(poi, "poi");
        return poi;
    }

    /**
     * {@code data/minecraft/<name>.dat}を読む
     *
     * <p>次元ごとの{@code world_border} / {@code raids} / {@code chunk_tickets}などが入る
     *
     * @param name ファイル名（拡張子なし）
     * @return NBT
     * 存在しなければnull
     */
    public NbtCompound dataFile(String name) {
        ensureOpen();
        Path path = layout.dataFilePath(directory, name);

        // 通常のファイルでなければ、無いものとする
        if (!Files.isRegularFile(path)) {
            return null;
        }

        return NbtIo.readFile(path, null).tag();
    }

    /**
     * この次元に存在する全チャンクの座標を返す
     *
     * @return チャンク座標の一覧
     */
    public List<ChunkPos> chunkPositions() {
        ensureOpen();
        RegionFolder folder = regionFolder();

        if (folder == null) {
            return new ArrayList<>();
        }

        return folder.chunkPositions();
    }

    /**
     * チャンクを読む
     * 読み込んだチャンクはキャッシュされ、次回は同じインスタンスが返る
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @return チャンク
     * 存在しなければnull
     */
    public Chunk chunk(int chunkX, int chunkZ) {
        ensureOpen();
        long key = chunkKey(chunkX, chunkZ);
        Chunk cached = chunkCache.get(key);

        if (cached != null) {
            return cached;
        }

        RegionFolder folder = regionFolder();

        if (folder == null) {
            return null;
        }

        NbtCompound nbt = folder.readChunk(chunkX, chunkZ);

        if (nbt == null) {
            return null;
        }

        Chunk chunk = Chunk.fromNbt(nbt, options.chunkRead());
        chunk.markRead(new ChunkPos(chunkX, chunkZ));
        chunkCache.put(key, chunk);
        return chunk;
    }

    /**
     * チャンクを書き戻し、キャッシュをそのチャンクに置き換える
     *
     * <p>{@link #chunk}が返したチャンクは読んだ位置へ書く
     * 読んだあとにxPosかzPosを書き換えたチャンクと、ほかのチャンクは、xPosとzPosの位置へ書く
     *
     * @param chunk チャンク
     * @throws SpringNbtException 同じ位置のキャッシュに別のチャンクがあり、未保存の変更を持つ場合（INVALID_ARGUMENT）
     */
    public void saveChunk(Chunk chunk) {
        Objects.requireNonNull(chunk, "chunk");
        ensureOpen();
        ensureWritable();

        RegionFolder folder = regionFolder();

        if (folder == null) {
            throw SpringNbtException.invalidArgument("region/ が無い次元には書き込めない: " + id);
        }

        ChunkPos target = chunk.saveTarget();
        long key = chunkKey(target.x(), target.z());
        Chunk cached = chunkCache.get(key);

        // 別のチャンクに未保存の変更があれば、上書きで失わないようエラーにする
        if (cached != null && cached != chunk && cached.isModified()) {
            throw SpringNbtException.invalidArgument(
                    "チャンク (" + target.x() + ", " + target.z() + ") には未保存の変更がある。先にflushすること");
        }

        folder.writeChunk(target.x(), target.z(), chunk.buildNbt(options.chunkWrite()));
        chunk.setIsModified(false);
        ChunkPos previous = chunk.readPosition();

        // 別の位置へ移したチャンクを元の位置のキャッシュに残すと、次のflushが元の位置へ書き戻す
        // ほかのインスタンスはそのまま残す
        if (previous != null && !previous.equals(target)) {
            chunkCache.remove(chunkKey(previous.x(), previous.z()), chunk);
        }

        chunk.markRead(target);
        chunkCache.put(key, chunk);
    }

    /**
     * 絶対座標でブロックを取得する
     *
     * @param x X座標
     * @param y Y座標
     * @param z Z座標
     * @return ブロック
     * チャンクが無ければnull
     */
    public BlockState getBlock(int x, int y, int z) {
        Chunk chunk = chunk(x >> 4, z >> 4);

        if (chunk == null) {
            return null;
        }

        return chunk.getBlock(x & 15, y, z & 15);
    }

    /**
     * 絶対座標でブロックを設定する
     *
     * <p>変更したチャンクには印が付き、{@link #flush()}でまとめて書き戻される
     * 本ライブラリはチャンクを新規生成しないので、チャンクが存在しない座標はエラーになる
     *
     * @param x     X座標
     * @param y     Y座標
     * @param z     Z座標
     * @param state ブロック
     */
    public void setBlock(int x, int y, int z, String state) {
        Objects.requireNonNull(state, "state");
        setBlock(x, y, z, BlockState.parse(state));
    }

    /**
     * 絶対座標でブロックを設定する
     *
     * <p>変更したチャンクには印が付き、{@link #flush()}でまとめて書き戻される
     *
     * @param x     絶対X座標
     * @param y     絶対Y座標
     * @param z     絶対Z座標
     * @param state ブロック
     * @throws SpringNbtException チャンクが無い場合
     */
    public void setBlock(int x, int y, int z, BlockState state) {
        Objects.requireNonNull(state, "state");
        ensureWritable();

        int chunkX = x >> 4;
        int chunkZ = z >> 4;
        Chunk chunk = chunk(chunkX, chunkZ);

        if (chunk == null) {
            throw SpringNbtException.invalidArgument("チャンク (" + chunkX + ", " + chunkZ
                    + ") が存在しない。本ライブラリはチャンクを生成しない");
        }

        chunk.setBlock(x & 15, y, z & 15, state);
    }

    /**
     * 絶対座標でバイオームを取得する
     * 26.4以降の形式は1ブロックごと、26.3までの形式は4×4×4の単位
     *
     * @param x X座標
     * @param y Y座標
     * @param z Z座標
     * @return バイオームID
     * チャンクが無ければnull
     */
    public String getBiome(int x, int y, int z) {
        Chunk chunk = chunk(x >> 4, z >> 4);

        if (chunk == null) {
            return null;
        }

        return chunk.getBiome(x & 15, y, z & 15);
    }

    /**
     * 絶対座標でバイオームを設定する
     * 26.4以降の形式は1ブロックごと、26.3までの形式は4×4×4の単位
     *
     * @param x     X座標
     * @param y     Y座標
     * @param z     Z座標
     * @param biome バイオームID
     */
    public void setBiome(int x, int y, int z, String biome) {
        Objects.requireNonNull(biome, "biome");
        ensureWritable();

        int chunkX = x >> 4;
        int chunkZ = z >> 4;
        Chunk chunk = chunk(chunkX, chunkZ);

        if (chunk == null) {
            throw SpringNbtException.invalidArgument("チャンク (" + chunkX + ", " + chunkZ
                    + ") が存在しない。本ライブラリはチャンクを生成しない");
        }

        chunk.setBiome(x & 15, y, z & 15, biome);
    }

    /** 変更したチャンクをすべて書き戻し、リージョンをディスクへ反映する */
    public void flush() {
        ensureOpen();

        if (!options.writable()) {
            return;
        }

        // 印の立っているチャンクだけを、読んだ位置へ書き戻す
        for (Map.Entry<Long, Chunk> cached : chunkCache.entrySet()) {
            long key = cached.getKey();
            Chunk chunk = cached.getValue();

            // 触っていないチャンクは書き戻さない
            if (chunk.isModified()) {
                // キーの上位32bitがX、下位32bitがZ
                regionFolder().writeChunk((int) (key >> 32), (int) key, chunk.buildNbt(options.chunkWrite()));
                chunk.setIsModified(false);
            }
        }

        if (regions != null) {
            regions.flush();
        }

        if (entities != null) {
            entities.flush();
        }

        if (poi != null) {
            poi.flush();
        }
    }

    /** 変更を書き戻してから閉じる */
    @Override
    public void close() {
        if (closed) {
            return;
        }

        // 書き込みモードなら、閉じる前に変更を反映する
        if (options.writable()) {
            flush();
        }

        if (regions != null) {
            regions.close();
        }

        if (entities != null) {
            entities.close();
        }

        if (poi != null) {
            poi.close();
        }

        chunkCache.clear();
        closed = true;
    }

    /**
     * フォルダを遅延して開く
     * 存在しなければnullのまま
     */
    private RegionFolder folder(RegionFolder slot, String name) {
        ensureOpen();

        if (slot != null) {
            return slot;
        }

        Path path = directory.resolve(name);

        // 生成されていない次元にはディレクトリ自体が無い
        if (!Files.isDirectory(path) && !options.writable()) {
            return null;
        }

        RegionFileMode mode;
        // ワールドを開いたモードに合わせる
        if (options.writable()) {
            mode = RegionFileMode.READ_WRITE;
        } else {
            mode = RegionFileMode.READ_ONLY;
        }

        return RegionFolder.open(path, mode);
    }

    private void ensureWritable() {
        if (!options.writable()) {
            throw SpringNbtException.invalidArgument("読み取り専用で開いたワールドには書き込めない");
        }
    }

    private void ensureOpen() {
        if (closed) {
            throw SpringNbtException.invalidArgument("既に閉じられた次元");
        }
    }

    /** 閉じたか */
    boolean isClosed() {
        return closed;
    }

    /** チャンク座標を1つのlongに詰めてキャッシュのキーにする */
    private static long chunkKey(int chunkX, int chunkZ) {
        return ((long) chunkX << 32) | (chunkZ & 0xFFFFFFFFL);
    }
}
