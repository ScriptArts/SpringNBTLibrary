package io.github.scriptarts.springnbt.world;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.anvil.ChunkPos;
import io.github.scriptarts.springnbt.anvil.RegionFileMode;
import io.github.scriptarts.springnbt.anvil.RegionFolder;
import io.github.scriptarts.springnbt.anvil.RegionPos;
import io.github.scriptarts.springnbt.nbt.NbtCompound;
import io.github.scriptarts.springnbt.nbt.NbtIo;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;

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

    /** リージョンのz、x、チャンクのz、xの昇順 */
    private static final Comparator<ChunkPos> REGION_ORDER = Comparator
            .<ChunkPos>comparingInt(position -> position.region().z())
            .thenComparingInt(position -> position.region().x())
            .thenComparingInt(ChunkPos::z)
            .thenComparingInt(ChunkPos::x);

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
        if (path == null || !WorldLayout.isRegularFile(path)) {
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
     * チャンクを書き戻す
     *
     * <p>{@link #chunk}が返したチャンクは読んだ位置へ書く
     * 読んだあとにxPosかzPosを書き換えたチャンクと、ほかのチャンクは、xPosとzPosの位置へ書く
     *
     * <p>渡されたチャンクをキャッシュに加えない
     * 書いた位置にこの次元がキャッシュしているインスタンスそのものを渡した場合は、そのままキャッシュに残る
     * ほかの場合は、書いた位置のチャンクを次の{@link #chunk}がリージョンから読み直す
     * ほかの次元やワールドで読んだチャンクと、この次元のキャッシュから外れたチャンクは、変更の印も読んだ位置も変えない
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

        // 書いた位置にキャッシュしているインスタンスそのものなら、キャッシュに残す
        if (cached == chunk) {
            chunk.setIsModified(false);
            chunk.markRead(target);
            return;
        }

        // 書いた位置のほかのインスタンスは古くなったので外し、次のchunkで読み直す
        chunkCache.remove(key);
        ChunkPos previous = chunk.readPosition();

        // どの次元のchunkからも返されていないチャンクは、変更の印だけを下ろす
        if (previous == null) {
            chunk.setIsModified(false);
            return;
        }

        // 別の位置へ移したチャンクは元の位置のキャッシュから外す
        // 残すと次のflushが元の位置へ書き戻す
        // ここに当たらないチャンク（ほかの次元で読んだものなど）は何も変えず、読んだ次元のflushで書けるようにする
        if (chunkCache.remove(chunkKey(previous.x(), previous.z()), chunk)) {
            chunk.setIsModified(false);
            chunk.markRead(target);
        }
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
     * @throws SpringNbtException チャンクが無い場合と、
     * ブロックやプロパティの名前、値がMUTF-8で65535バイトを超える場合（INVALID_ARGUMENT）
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
     * @throws SpringNbtException チャンクが無い場合と、
     * ブロックやプロパティの名前、値がMUTF-8で65535バイトを超える場合（INVALID_ARGUMENT）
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
     * @throws SpringNbtException チャンクが無い場合と、
     * バイオーム名がMUTF-8で65535バイトを超える場合（INVALID_ARGUMENT）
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

    /**
     * 変更したチャンクをすべて書き戻し、リージョンをディスクへ反映する
     *
     * <p>1つのチャンクやフォルダで失敗しても残りをすべて試し、最初のエラーを返す
     * 開けないか書き込めないリージョンは、残りのチャンクを飛ばして次のリージョンへ進む
     * チャンクのエラーは最初の1つだけを残し、フォルダの書き出しのエラーは最初のエラーのsuppressedに入る
     * 書けなかったチャンクと飛ばしたチャンクの変更の印は残る
     */
    public void flush() {
        ensureOpen();

        if (!options.writable()) {
            return;
        }

        List<Chunk> modified = new ArrayList<>();

        // 印の立っているチャンクだけを集める
        for (Chunk chunk : chunkCache.values()) {
            // 触っていないチャンクは書き戻さない
            if (chunk.isModified()) {
                modified.add(chunk);
            }
        }

        // 同じリージョンのチャンクを続けて書く
        // 順番がばらばらだと、開いておけるリージョンの数を超えたときに、同じリージョンの書き出しを繰り返す
        modified.sort(Comparator.comparing(Chunk::readPosition, REGION_ORDER));
        List<SpringNbtException> errors = new ArrayList<>();
        RegionPos unwritable = null;

        // キャッシュにあるチャンクの読んだ位置は、キャッシュの位置と同じ
        for (Chunk chunk : modified) {
            ChunkPos position = chunk.readPosition();
            RegionPos region = position.region();

            // 開けないか書けないと分かったリージョンのチャンクは試さない
            // 同じリージョンのチャンクは続けて並んでいる
            if (region.equals(unwritable)) {
                continue;
            }

            boolean opening = false;

            try {
                NbtCompound nbt = chunk.buildNbt(options.chunkWrite());
                opening = true;
                RegionFolder folder = regionFolder();
                // 開けないリージョンは、ここでエラーになる
                folder.region(region.x(), region.z());
                opening = false;
                folder.writeChunk(position.x(), position.z(), nbt);
                chunk.setIsModified(false);
            } catch (SpringNbtException error) {
                // 開くときの失敗と、書くときのIO（ファイルを置き換えられない）は、このリージョンの残りのチャンクでも起きる
                // ほかはこのチャンクだけの失敗なので、同じリージョンの残りを続ける
                if (opening || error.code() == ErrorCode.IO) {
                    unwritable = region;
                }

                // 同じ原因のエラーがチャンクの数だけ並ばないよう、最初のエラーだけを残す
                if (errors.isEmpty()) {
                    errors.add(error);
                }
            }
        }

        // 開いているフォルダをディスクへ反映する
        for (RegionFolder folder : Arrays.asList(regions, entities, poi)) {
            // 開いていないフォルダには、書き出すものが無い
            if (folder == null) {
                continue;
            }

            try {
                folder.flush();
            } catch (SpringNbtException error) {
                errors.add(error);
            }
        }

        throwFirstError(errors);
    }

    /**
     * 変更を書き戻してから閉じる
     *
     * <p>1つ失敗しても残りをすべて試し、最初のエラーを返す
     * 失敗した次元は閉じた扱いにしないので、もう一度呼べばやり直せる
     * 閉じ終わったフォルダは、次に取得するときに開き直す
     */
    @Override
    public void close() {
        if (closed) {
            return;
        }

        List<SpringNbtException> errors = new ArrayList<>();

        // 書き込みモードなら、閉じる前に変更を反映する
        if (options.writable()) {
            try {
                flush();
            } catch (SpringNbtException error) {
                // 書けないものがあっても、フォルダを閉じる処理は試す
                errors.add(error);
            }
        }

        regions = closeFolder(regions, errors);
        entities = closeFolder(entities, errors);
        poi = closeFolder(poi, errors);

        // 失敗があれば閉じた扱いにせず、キャッシュを残して呼び直せるようにする
        throwFirstError(errors);
        chunkCache.clear();
        closed = true;
    }

    /**
     * フォルダを閉じる
     * 閉じ終わればnull、失敗すればエラーを集めてフォルダをそのまま返す
     */
    private static RegionFolder closeFolder(RegionFolder folder, List<SpringNbtException> errors) {
        // 開いていないフォルダには、閉じるものが無い
        if (folder == null) {
            return null;
        }

        try {
            folder.close();
        } catch (SpringNbtException error) {
            errors.add(error);
            return folder;
        }

        return null;
    }

    /** エラーがあれば、最初のエラーに後のエラーを添えて投げる */
    static void throwFirstError(List<SpringNbtException> errors) {
        // すべて成功していれば何もしない
        if (errors.isEmpty()) {
            return;
        }

        SpringNbtException first = errors.get(0);

        // 後のエラーも調べられるようにする
        for (SpringNbtException error : errors.subList(1, errors.size())) {
            first.addSuppressed(error);
        }

        throw first;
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
        // 権限が無くて調べられない場合は、無いとせずにIOにする
        if (!WorldLayout.isDirectory(path) && !options.writable()) {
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
