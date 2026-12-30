package io.github.scriptarts.springnbt.anvil;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.internal.SafeFiles;
import io.github.scriptarts.springnbt.nbt.NbtCompound;
import java.io.IOException;
import java.nio.file.DirectoryIteratorException;
import java.nio.file.DirectoryStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.LinkedList;
import java.util.Objects;
import java.util.Set;

/**
 * リージョンファイルが並ぶディレクトリ1つ分
 * （{@code region/}、{@code entities/}、{@code poi/}のいずれか）
 *
 * <p>開いたリージョンファイルはキャッシュし、{@link #close()}でまとめて閉じる
 * チャンク座標からリージョンを解決するので、利用側はリージョンの存在を意識しなくてよい
 * ファイルの無いリージョンは読むだけでは開かず、ファイルもフォルダも作らない
 *
 * <p>{@link RegionFile}はファイル全体をメモリへ載せるため、キャッシュには{@link #maxCachedRegions()}件の上限がある
 * 上限を超えると、最も長く使われていないものから書き出して閉じる
 * 書き出せなかったリージョンは閉じずに残し、次に長く使われていないものを閉じる
 * 前に書き出せなかったリージョンは、ほかに閉じられるものが無いときだけ試し直す
 * 1つも閉じられなければ、IOエラーになる
 * 大きなワールドを端から走査してもメモリを使い切らない
 *
 * <p>{@link #writeChunk}と{@link #deleteChunk}は、変更の無いリージョンを初めて変えるときに、ファイルを置き換えられるかを先に確かめる
 * ファイルに書けないか、フォルダに一時ファイルを作れなければ、何も変えずにIOエラーになる
 * ファイルが無く、変更もしていないリージョンは書き出さないので、空のファイルはできない
 *
 * <p>このため{@link #region(int, int)}が返した参照は、<b>別のリージョンへアクセスすると閉じられている場合がある</b>
 * 参照を保持せず、必要なたびに取得すること
 */
public final class RegionFolder implements AutoCloseable {

    /**
     * 同時に開いておくリージョンファイル数の既定の上限
     *
     * <p>1リージョンは最大255セクタ × 1024チャンク＝理論上1GiBになりうる
     * 実データでは数MBから数十MB程度
     * 8件なら通常のワールドで数百MBに収まる
     */
    public static final int DEFAULT_MAX_CACHED_REGIONS = 8;

    private final Map<RegionPos, RegionFile> cache = new HashMap<>();

    /**
     * 最近使った順のリージョン座標
     * 末尾がいちばん新しい
     */
    private final LinkedList<RegionPos> recentlyUsed = new LinkedList<>();

    private final Path directory;
    private final RegionFileMode mode;
    private final int maxCachedRegions;
    private boolean closed;

    private RegionFolder(Path directory, RegionFileMode mode, int maxCachedRegions) {
        this.directory = directory;
        this.mode = mode;
        this.maxCachedRegions = maxCachedRegions;
    }

    /**
     * 同時に開いておくリージョンファイル数の上限
     *
     * @return 上限
     */
    public int maxCachedRegions() {
        return maxCachedRegions;
    }

    /**
     * いま開いているリージョンファイル数
     *
     * @return 件数
     */
    public int cachedRegionCount() {
        return cache.size();
    }

    /**
     * このフォルダのパス
     *
     * @return パス
     */
    public Path directory() {
        return directory;
    }

    /**
     * リージョンフォルダを開く
     *
     * @param directory ディレクトリ
     * @param mode      読み取り専用か読み書きか
     * @return 開いたフォルダ
     * @throws SpringNbtException 読み取り専用でディレクトリが存在しない場合
     */
    public static RegionFolder open(Path directory, RegionFileMode mode) {
        return open(directory, mode, DEFAULT_MAX_CACHED_REGIONS);
    }

    /**
     * 上限を指定してリージョンフォルダを開く
     *
     * @param directory        ディレクトリ
     * @param mode             読み取り専用か読み書きか
     * @param maxCachedRegions 同時に開いておくリージョンファイル数の上限
     * @return 開いたフォルダ
     * @throws SpringNbtException 読み取り専用でディレクトリが存在しない場合、
     *                            ディレクトリでないパスを渡した場合、または上限が1未満の場合
     */
    public static RegionFolder open(Path directory, RegionFileMode mode, int maxCachedRegions) {
        Objects.requireNonNull(directory, "directory");

        if (maxCachedRegions < 1) {
            throw SpringNbtException.invalidArgument(
                    "maxCachedRegions は 1 以上でなければならない: " + maxCachedRegions);
        }

        boolean exists = SafeFiles.exists(directory);

        if (exists && !Files.isDirectory(directory)) {
            throw new SpringNbtException(ErrorCode.IO, "ディレクトリではない: " + directory);
        }

        if (!exists && mode == RegionFileMode.READ_ONLY) {
            throw new SpringNbtException(
                    ErrorCode.IO, "リージョンフォルダが存在しない: " + directory);
        }

        return new RegionFolder(directory, mode, maxCachedRegions);
    }

    /**
     * 読み取り専用でリージョンフォルダを開く
     *
     * @param directory ディレクトリ
     * @return 開いたフォルダ
     */
    public static RegionFolder open(Path directory) {
        return open(directory, RegionFileMode.READ_ONLY);
    }

    /**
     * このフォルダに存在するリージョンの座標を返す
     * まだファイルの無いリージョンも、チャンクがあれば含める
     *
     * @return リージョン座標の一覧
     */
    public List<RegionPos> regionPositions() {
        ensureOpen();
        Set<RegionPos> positions = new HashSet<>();

        // フォルダがまだ無いなら、ファイルは1つも無い
        if (SafeFiles.exists(directory)) {
            try (DirectoryStream<Path> stream = Files.newDirectoryStream(directory, "r.*.mca")) {
                // r.X.Z.mcaとして解釈できるファイルだけを拾う
                for (Path path : stream) {
                    RegionPos position = RegionPos.fromFileName(path.getFileName().toString());

                    if (position != null) {
                        positions.add(position);
                    }
                }
            } catch (IOException | DirectoryIteratorException error) {
                throw new SpringNbtException(
                        ErrorCode.IO, "リージョンフォルダを走査できない: " + directory, error);
            }
        }

        // まだ書き出していない新しいリージョンは、キャッシュから拾う
        for (Map.Entry<RegionPos, RegionFile> entry : cache.entrySet()) {
            // チャンクの無いリージョンは、ファイルが無ければ含めない
            if (entry.getValue().hasAnyChunk()) {
                positions.add(entry.getKey());
            }
        }

        // 走査順がファイルシステム依存にならないよう、座標で並べる
        List<RegionPos> found = new ArrayList<>(positions);
        found.sort(Comparator.comparingInt(RegionPos::z).thenComparingInt(RegionPos::x));
        return found;
    }

    /**
     * リージョンファイルを取得する
     *
     * @param regionX リージョンX座標
     * @param regionZ リージョンZ座標
     * @return リージョン
     * 読み取り専用で存在しなければnull
     */
    public RegionFile region(int regionX, int regionZ) {
        ensureOpen();
        RegionPos position = new RegionPos(regionX, regionZ);
        RegionFile cached = cache.get(position);

        if (cached != null) {
            touch(position);
            return cached;
        }

        Path path = directory.resolve(position.fileName());

        // 読み取り専用では、存在しないリージョンは「チャンクが無い」としてnullを返す
        if (mode == RegionFileMode.READ_ONLY && !SafeFiles.exists(path)) {
            return null;
        }

        // 開く前に空きを作る
        // 開いてからだと一瞬だけ上限を超える
        evictUntilBelowLimit();

        RegionFile opened = RegionFile.open(path, mode);
        cache.put(position, opened);
        touch(position);
        return opened;
    }

    /** 使ったリージョンを、最近使った列の末尾へ移す */
    private void touch(RegionPos position) {
        recentlyUsed.remove(position);
        recentlyUsed.addLast(position);
    }

    /**
     * 新しく1件開けるよう、上限を下回るまで古いものを閉じる
     * 前に書き出せなかったリージョンは後回しにする
     * 容量不足などのとき、別のリージョンを開くたびに同じ書き出しを試し直さないようにするため
     * 閉じられないリージョンは残し、1つも閉じられなければ最初のエラーを投げる
     */
    private void evictUntilBelowLimit() {
        SpringNbtException firstError = null;

        // 閉じたものはキャッシュから外すので、並びを写してからたどる
        List<RegionPos> candidates = new ArrayList<>(recentlyUsed);
        // 安定な並べ替えなので、それぞれの中では長く使っていない順のまま、書き出せなかったものが後ろに回る
        candidates.sort(Comparator.comparing(position -> cache.get(position).writeFailed()));

        // 先頭から順に試す
        for (RegionPos position : candidates) {
            // 上限を下回れば、残りは開いたままにする
            if (cache.size() < maxCachedRegions) {
                return;
            }

            try {
                // 閉じる前に必ず書き出す
                cache.get(position).close();
            } catch (SpringNbtException error) {
                // 変更を失わないようキャッシュに残し、次に古いものを試す
                if (firstError == null) {
                    firstError = error;
                }

                continue;
            }

            forget(position);
        }

        // 空きを作れなかった場合だけ、最初のエラーを知らせる
        if (cache.size() >= maxCachedRegions) {
            throw firstError;
        }
    }

    /** リージョンをキャッシュから外す */
    private void forget(RegionPos position) {
        cache.remove(position);
        recentlyUsed.remove(position);
    }

    /**
     * チャンクが存在するか
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @return 存在すればtrue
     */
    public boolean hasChunk(int chunkX, int chunkZ) {
        RegionFile file = existingRegionFor(chunkX, chunkZ);

        if (file == null) {
            return false;
        }

        return file.hasChunk(chunkX, chunkZ);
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
        RegionFile file = existingRegionFor(chunkX, chunkZ);

        if (file == null) {
            return null;
        }

        return file.readChunk(chunkX, chunkZ);
    }

    /**
     * チャンクをNBTとして書き込む
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @param tag    書き込む内容
     */
    public void writeChunk(int chunkX, int chunkZ, NbtCompound tag) {
        RegionFile file = regionFor(chunkX, chunkZ);

        if (file == null) {
            throw SpringNbtException.invalidArgument(
                    "読み取り専用のフォルダには書き込めない: " + directory);
        }

        // 書けないリージョンには、変更を持たせない
        file.ensureReplaceableBeforeChange();
        file.writeChunk(chunkX, chunkZ, tag);
    }

    /**
     * チャンクを削除する
     *
     * @param chunkX 絶対チャンクX座標
     * @param chunkZ 絶対チャンクZ座標
     * @return 削除できたらtrue
     */
    public boolean deleteChunk(int chunkX, int chunkZ) {
        RegionFile file = existingRegionFor(chunkX, chunkZ);

        if (file == null) {
            return false;
        }

        // 消すチャンクがあるときだけ、リージョンが変わるので確かめる
        if (file.hasChunk(chunkX, chunkZ)) {
            file.ensureReplaceableBeforeChange();
        }

        return file.deleteChunk(chunkX, chunkZ);
    }

    /**
     * このフォルダに存在する全チャンクの座標を返す
     *
     * @return チャンク座標の一覧
     */
    public List<ChunkPos> chunkPositions() {
        List<ChunkPos> result = new ArrayList<>();

        // リージョンごとに、その中のチャンクを順に集める
        for (RegionPos position : regionPositions()) {
            RegionFile file = region(position.x(), position.z());

            if (file == null) {
                continue;
            }

            result.addAll(file.chunkPositions());
        }

        return result;
    }

    /**
     * 開いている全リージョンの変更を書き出す
     * ファイルが無く、変更もしていないリージョンは書き出さない
     *
     * <p>1つ失敗しても残りをすべて試し、最初のエラーを返す
     */
    public void flush() {
        ensureOpen();
        SpringNbtException firstError = null;

        // 使われていない順に、開いているリージョンをすべて書き出す
        for (RegionPos position : recentlyUsed) {
            RegionFile file = cache.get(position);

            // 開いただけのリージョンから、空のファイルを作らない
            if (file.isUntouched()) {
                continue;
            }

            try {
                file.flush();
            } catch (SpringNbtException error) {
                // 残りを書き出してから、最初のエラーを知らせる
                if (firstError == null) {
                    firstError = error;
                }
            }
        }

        if (firstError != null) {
            throw firstError;
        }
    }

    /**
     * 開いている全リージョンを閉じる
     *
     * <p>1つ失敗しても残りをすべて試し、最初のエラーを返す
     * 失敗したリージョンは残り、フォルダは閉じないので、もう一度呼べば続きを行える
     */
    @Override
    public void close() {
        if (closed) {
            return;
        }

        SpringNbtException firstError = null;

        // 閉じられたものから順にキャッシュから外すので、並びを写してからたどる
        for (RegionPos position : new ArrayList<>(recentlyUsed)) {
            try {
                cache.get(position).close();
            } catch (SpringNbtException error) {
                // 残りを閉じてから、最初のエラーを知らせる
                if (firstError == null) {
                    firstError = error;
                }

                continue;
            }

            forget(position);
        }

        if (firstError != null) {
            throw firstError;
        }

        closed = true;
    }

    /**
     * 読み取りや削除の対象になるリージョンを返す
     * ファイルもキャッシュも無ければ、開かずにnull
     */
    private RegionFile existingRegionFor(int chunkX, int chunkZ) {
        ensureOpen();
        RegionPos position = new ChunkPos(chunkX, chunkZ).region();

        // ファイルもキャッシュも無いリージョンは、開かない
        if (!cache.containsKey(position) && !SafeFiles.exists(directory.resolve(position.fileName()))) {
            return null;
        }

        return region(position.x(), position.z());
    }

    private RegionFile regionFor(int chunkX, int chunkZ) {
        RegionPos position = new ChunkPos(chunkX, chunkZ).region();
        return region(position.x(), position.z());
    }

    private void ensureOpen() {
        if (closed) {
            throw SpringNbtException.invalidArgument("既に閉じられたリージョンフォルダ");
        }
    }
}
