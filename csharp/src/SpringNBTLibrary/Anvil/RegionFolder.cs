using System.Runtime.ExceptionServices;
using SpringNBTLibrary.Nbt;

namespace SpringNBTLibrary.Anvil;

/// <summary>
/// リージョンファイルが並ぶディレクトリ1つ分（<c>region/</c>、<c>entities/</c>、<c>poi/</c>のいずれか）
/// </summary>
/// <remarks>
/// <para>
/// 開いたリージョンファイルはキャッシュし、<see cref="Close"/>でまとめて閉じる
/// チャンク座標からリージョンを解決するので、利用側はリージョンの存在を意識しなくてよい
/// ファイルの無いリージョンは読むだけでは開かず、ファイルもフォルダも作らない
/// 開いただけで変更の無いリージョンも、ファイルを作らない
/// 変更の無いリージョンを初めて変えるときは、ファイルを置き換えられないか、フォルダに一時ファイルを作れなければ、何も変えずにIOエラーにする
/// </para>
/// <para>
/// <see cref="RegionFile"/>はファイル全体をメモリへ載せるため、キャッシュには<see cref="MaxCachedRegions"/>件の上限がある
/// 上限を超えると、最も長く使われていないものから書き出して閉じる
/// 書き出せなかったリージョンは閉じずに残して次に古いものを閉じ、1つも閉じられなければIOエラーになる
/// 書き出しに失敗したリージョンは、成功するまで閉じる順を後回しにする
/// 大きなワールドを端から走査してもメモリを使い切らない
/// </para>
/// <para>
/// このため<see cref="Region(int, int)"/>が返した参照は、**別のリージョンへアクセスすると閉じられている場合がある**
/// 参照を保持せず、必要なたびに取得すること
/// </para>
/// </remarks>
public sealed class RegionFolder : IDisposable
{
    /// <summary>同時に開いておくリージョンファイル数の既定の上限</summary>
    /// <remarks>
    /// 1リージョンは最大255セクタ × 1024チャンク＝理論上1GiBになりうる
    /// 実データでは数MBから数十MB程度
    /// 8件なら通常のワールドで数百MBに収まる
    /// </remarks>
    public const int DefaultMaxCachedRegions = 8;

    private readonly Dictionary<RegionPos, RegionFile> cache = new Dictionary<RegionPos, RegionFile>();

    /// <summary>最近使った順のリージョン座標
    /// 末尾がいちばん新しい</summary>
    private readonly LinkedList<RegionPos> recentlyUsed = new LinkedList<RegionPos>();

    private readonly Dictionary<RegionPos, LinkedListNode<RegionPos>> recentlyUsedNodes =
        new Dictionary<RegionPos, LinkedListNode<RegionPos>>();

    private readonly RegionFileMode mode;
    private bool closed;

    private RegionFolder(string directory, RegionFileMode mode, int maxCachedRegions)
    {
        Directory = directory;
        this.mode = mode;
        MaxCachedRegions = maxCachedRegions;
    }

    /// <summary>このフォルダのパス</summary>
    public string Directory { get; }

    /// <summary>同時に開いておくリージョンファイル数の上限</summary>
    public int MaxCachedRegions { get; }

    /// <summary>いま開いているリージョンファイル数</summary>
    public int CachedRegionCount => cache.Count;

    /// <summary>
    /// リージョンフォルダを開く
    /// </summary>
    /// <exception cref="SpringNbtException">
    /// 読み取り専用でディレクトリが存在しない場合とディレクトリでないパスを渡した場合（<see cref="ErrorCode.Io"/>）、
    /// または上限が1未満の場合（<see cref="ErrorCode.InvalidArgument"/>）
    /// </exception>
    /// <param name="directory">リージョンファイルが並ぶディレクトリ</param>
    /// <param name="mode">読み取り専用か、読み書きか</param>
    /// <param name="maxCachedRegions">
    /// 同時に開いておくリージョンファイル数の上限
    /// 既定は<see cref="DefaultMaxCachedRegions"/>
    /// </param>
    public static RegionFolder Open(
        string directory,
        RegionFileMode mode = RegionFileMode.ReadOnly,
        int maxCachedRegions = DefaultMaxCachedRegions)
    {
        ArgumentNullException.ThrowIfNull(directory);

        if (maxCachedRegions < 1)
        {
            throw SpringNbtException.InvalidArgument(
                $"maxCachedRegions は 1 以上でなければならない: {maxCachedRegions}");
        }

        bool exists = RegionFiles.Exists(directory);

        if (exists && !System.IO.Directory.Exists(directory))
        {
            throw new SpringNbtException(ErrorCode.Io, $"ディレクトリではない: {directory}");
        }

        if (!exists && mode == RegionFileMode.ReadOnly)
        {
            throw new SpringNbtException(
                ErrorCode.Io, $"リージョンフォルダが存在しない: {directory}");
        }

        return new RegionFolder(directory, mode, maxCachedRegions);
    }

    /// <summary>このフォルダに存在するリージョンの座標を列挙する</summary>
    /// <remarks>まだファイルの無いリージョンも、チャンクがあれば含める</remarks>
    public IEnumerable<RegionPos> RegionPositions()
    {
        EnsureOpen();
        HashSet<RegionPos> positions = new HashSet<RegionPos>();

        // フォルダがまだ無いなら、ファイルは1つも無い
        if (RegionFiles.Exists(Directory))
        {
            try
            {
                // r.X.Z.mcaとして解釈できるファイルだけを拾う
                foreach (string path in System.IO.Directory.EnumerateFileSystemEntries(Directory, "r.*.mca"))
                {
                    RegionPos? position = RegionPos.FromFileName(Path.GetFileName(path));

                    // リージョンの名前でないファイルは無視する
                    if (position is not null)
                    {
                        positions.Add(position.Value);
                    }
                }
            }
            catch (Exception error) when (error is IOException || error is UnauthorizedAccessException)
            {
                throw new SpringNbtException(ErrorCode.Io, $"リージョンフォルダを走査できない: {Directory}", error);
            }
        }

        // まだ書き出していない新しいリージョンは、キャッシュから拾う
        foreach ((RegionPos position, RegionFile file) in cache)
        {
            // チャンクの無いリージョンは、ファイルが無ければ含めない
            if (file.HasAnyChunk)
            {
                positions.Add(position);
            }
        }

        List<RegionPos> found = new List<RegionPos>(positions);

        // 走査順がファイルシステム依存にならないよう、座標で並べる
        found.Sort((left, right) =>
        {
            int compared = left.Z.CompareTo(right.Z);

            if (compared != 0)
            {
                return compared;
            }

            return left.X.CompareTo(right.X);
        });

        // 座標順に並べたものを、1件ずつ返す
        foreach (RegionPos position in found)
        {
            yield return position;
        }
    }

    /// <summary>
    /// リージョンファイルを取得する
    /// 読み取り専用で存在しなければnull
    /// </summary>
    public RegionFile? Region(int regionX, int regionZ)
    {
        EnsureOpen();
        RegionPos position = new RegionPos(regionX, regionZ);

        // 既に開いているものは、使った印を付けて使い回す
        if (cache.TryGetValue(position, out RegionFile? cached))
        {
            Touch(position);
            return cached;
        }

        string path = Path.Combine(Directory, position.FileName);

        // 読み取り専用では、存在しないリージョンは「チャンクが無い」としてnullを返す
        if (mode == RegionFileMode.ReadOnly && !RegionFiles.Exists(path))
        {
            return null;
        }

        // 開く前に空きを作る
        // 開いてからだと一瞬だけ上限を超える
        EvictUntilBelowLimit();

        RegionFile opened = RegionFile.Open(path, mode);
        cache[position] = opened;
        Touch(position);
        return opened;
    }

    /// <summary>使ったリージョンを、最近使った列の末尾へ移す</summary>
    private void Touch(RegionPos position)
    {
        // 既に列にあるなら、いったん外してから末尾へ積み直す
        if (recentlyUsedNodes.TryGetValue(position, out LinkedListNode<RegionPos>? node))
        {
            recentlyUsed.Remove(node);
            recentlyUsed.AddLast(node);
            return;
        }

        recentlyUsedNodes[position] = recentlyUsed.AddLast(position);
    }

    /// <summary>新しく1件開けるよう、上限を下回るまで古いものを閉じる</summary>
    /// <remarks>
    /// 閉じられないリージョンは開いたまま残し、次に古いものを閉じる
    /// 前に書き出しに失敗したリージョンは、ほかに閉じられるものが無いときだけ試し直す
    /// 別のリージョンを開くたびに、同じ書き出しを繰り返さないため
    /// 1つも閉じられない場合は、最初のエラーを返す
    /// </remarks>
    private void EvictUntilBelowLimit()
    {
        // 上限に達していなければ何もしない
        if (cache.Count < MaxCachedRegions)
        {
            return;
        }

        SpringNbtException? firstError = null;
        // 安定な並べ替えなので、失敗していないものも失敗したものも、それぞれ長く使っていない順に並ぶ
        List<RegionPos> candidates = recentlyUsed.OrderBy(position => cache[position].FlushFailed).ToList();

        // 上限を下回るまで、候補の順に閉じる
        foreach (RegionPos position in candidates)
        {
            // 空きができたら終える
            if (cache.Count < MaxCachedRegions)
            {
                break;
            }

            // 閉じる前に必ず書き出す
            try
            {
                cache[position].Close();
            }
            catch (SpringNbtException error)
            {
                // 書き出せないリージョンは並びを変えずに残す
                if (firstError is null)
                {
                    firstError = error;
                }

                continue;
            }

            Forget(position);
        }

        // 1つも閉じられなければ、上限を超えて開かないよう、最初のエラーを知らせる
        if (cache.Count >= MaxCachedRegions)
        {
            Rethrow(firstError);
        }
    }

    /// <summary>リージョンをキャッシュから外す</summary>
    private void Forget(RegionPos position)
    {
        cache.Remove(position);

        // 最近使った列からも外す
        if (recentlyUsedNodes.Remove(position, out LinkedListNode<RegionPos>? node))
        {
            recentlyUsed.Remove(node);
        }
    }

    /// <summary>チャンクが存在するか</summary>
    public bool HasChunk(int chunkX, int chunkZ)
    {
        RegionFile? file = ExistingRegionFor(chunkX, chunkZ);

        if (file is null)
        {
            return false;
        }

        return file.HasChunk(chunkX, chunkZ);
    }

    /// <summary>チャンクをNBTとして読む
    /// 存在しなければnull</summary>
    public NbtCompound? ReadChunk(int chunkX, int chunkZ)
    {
        RegionFile? file = ExistingRegionFor(chunkX, chunkZ);

        if (file is null)
        {
            return null;
        }

        return file.ReadChunk(chunkX, chunkZ);
    }

    /// <summary>チャンクをNBTとして書き込む</summary>
    /// <remarks>変更の無いリージョンのファイルが置き換えられない場合と、フォルダに一時ファイルを作れない場合は、何も変えずにIOエラーにする</remarks>
    public void WriteChunk(int chunkX, int chunkZ, NbtCompound tag)
    {
        ChangeableRegion(chunkX, chunkZ).WriteChunk(chunkX, chunkZ, tag);
    }

    /// <summary>チャンクを書き込むリージョンを開き、変えられることを確かめて返す</summary>
    internal RegionFile ChangeableRegion(int chunkX, int chunkZ)
    {
        RegionPos region = new ChunkPos(chunkX, chunkZ).Region;
        RegionFile? file = Region(region.X, region.Z);

        if (file is null)
        {
            throw SpringNbtException.InvalidArgument(
                $"読み取り専用のフォルダには書き込めない: {Directory}");
        }

        file.EnsureChangeable();
        return file;
    }

    /// <summary>チャンクを削除する
    /// 削除できたらtrue</summary>
    public bool DeleteChunk(int chunkX, int chunkZ)
    {
        RegionFile? file = ExistingRegionFor(chunkX, chunkZ);

        if (file is null)
        {
            return false;
        }

        // 消すチャンクがあるときだけ、リージョンを変えられるかを確かめる
        if (file.HasChunk(chunkX, chunkZ))
        {
            file.EnsureChangeable();
        }

        return file.DeleteChunk(chunkX, chunkZ);
    }

    /// <summary>このフォルダに存在する全チャンクの座標を列挙する</summary>
    public IEnumerable<ChunkPos> ChunkPositions()
    {
        // リージョンごとに、その中のチャンクを順に返す
        foreach (RegionPos position in RegionPositions())
        {
            RegionFile? file = Region(position.X, position.Z);

            if (file is null)
            {
                continue;
            }

            // そのリージョンにあるチャンクの座標を順に返す
            foreach (ChunkPos chunk in file.ChunkPositions())
            {
                yield return chunk;
            }
        }
    }

    /// <summary>開いている全リージョンの変更を書き出す</summary>
    /// <remarks>
    /// 1つ失敗しても残りをすべて試し、最初のエラーを返す
    /// ファイルも変更も無いリージョンは、空のファイルを作らないよう書き出さない
    /// </remarks>
    public void Flush()
    {
        EnsureOpen();
        SpringNbtException? firstError = null;

        // 使われていない順に、開いているリージョンをすべて書き出す
        foreach (RegionPos position in recentlyUsed)
        {
            RegionFile file = cache[position];

            // 開いただけの新しいリージョンは書き出さない
            if (file.IsUnchangedMissing)
            {
                continue;
            }

            try
            {
                file.Flush();
            }
            catch (SpringNbtException error)
            {
                // 残りを書き出してから、最初のエラーを知らせる
                if (firstError is null)
                {
                    firstError = error;
                }
            }
        }

        Rethrow(firstError);
    }

    /// <summary>開いている全リージョンを閉じる</summary>
    /// <remarks>
    /// 1つ失敗しても残りをすべて試し、最初のエラーを返す
    /// 失敗したリージョンは残り、フォルダは閉じないので、もう一度呼べば続きを行える
    /// </remarks>
    public void Close()
    {
        if (closed)
        {
            return;
        }

        SpringNbtException? firstError = null;

        // 閉じられたものから順にキャッシュから外すので、並びを写してからたどる
        foreach (RegionPos position in new List<RegionPos>(recentlyUsed))
        {
            try
            {
                cache[position].Close();
            }
            catch (SpringNbtException error)
            {
                // 残りを閉じてから、最初のエラーを知らせる
                if (firstError is null)
                {
                    firstError = error;
                }

                continue;
            }

            Forget(position);
        }

        Rethrow(firstError);
        closed = true;
    }

    /// <summary>覚えておいたエラーがあれば、元のスタックトレースのまま送出する</summary>
    internal static void Rethrow(SpringNbtException? error)
    {
        // 失敗が1つも無ければ何もしない
        if (error is not null)
        {
            ExceptionDispatchInfo.Throw(error);
        }
    }

    /// <inheritdoc/>
    public void Dispose() => Close();

    /// <summary>読み取りや削除の対象になるリージョンを返す
    /// ファイルもキャッシュも無ければ、開かずにnull</summary>
    private RegionFile? ExistingRegionFor(int chunkX, int chunkZ)
    {
        EnsureOpen();
        RegionPos region = new ChunkPos(chunkX, chunkZ).Region;

        if (!cache.ContainsKey(region) && !RegionFiles.Exists(Path.Combine(Directory, region.FileName)))
        {
            return null;
        }

        return Region(region.X, region.Z);
    }

    private void EnsureOpen()
    {
        if (closed)
        {
            throw SpringNbtException.InvalidArgument("既に閉じられたリージョンフォルダ");
        }
    }
}
