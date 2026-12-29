using SpringNBTLibrary.Anvil;
using SpringNBTLibrary.Nbt;

namespace SpringNBTLibrary.World;

/// <summary>
/// ワールド内の次元1つ分
/// <c>region/</c> <c>entities/</c> <c>poi/</c>をまとめて扱う
/// </summary>
/// <remarks>
/// <para>
/// ブロックの取得・設定は**絶対ワールド座標**で行い、リージョン・チャンク・セクションの解決は内部で済ませる
/// </para>
/// </remarks>
public sealed class Dimension : IDisposable
{
    /// <summary>オーバーワールドの次元ID</summary>
    public const string Overworld = "minecraft:overworld";

    /// <summary>ネザーの次元ID</summary>
    public const string TheNether = "minecraft:the_nether";

    /// <summary>エンドの次元ID</summary>
    public const string TheEnd = "minecraft:the_end";

    private readonly WorldOpenOptions options;
    private readonly WorldLayout layout;
    // キーは読んだ位置
    // xPosやzPosが食い違うチャンクも、読んだ位置へ書き戻す
    private readonly Dictionary<long, Chunk> chunkCache = new Dictionary<long, Chunk>();

    private RegionFolder? regions;
    private RegionFolder? entities;
    private RegionFolder? poi;
    private bool closed;

    internal Dimension(string id, string directory, WorldOpenOptions options, WorldLayout layout)
    {
        Id = id;
        Directory = directory;
        this.options = options;
        this.layout = layout;
    }

    /// <summary>次元ID（<c>minecraft:overworld</c>など）</summary>
    public string Id { get; }

    /// <summary>閉じたか</summary>
    internal bool IsClosed => closed;

    /// <summary>この次元のディレクトリ</summary>
    public string Directory { get; }

    /// <summary>地形のリージョンフォルダ
    /// 無ければnull</summary>
    public RegionFolder? RegionFolder => Folder(ref regions, "region");

    /// <summary>エンティティのリージョンフォルダ
    /// 無ければnull</summary>
    public RegionFolder? EntityFolder => Folder(ref entities, "entities");

    /// <summary>POIのリージョンフォルダ
    /// 無ければnull</summary>
    public RegionFolder? PoiFolder => Folder(ref poi, "poi");

    /// <summary>
    /// <c>data/minecraft/&lt;name&gt;.dat</c>を読む
    /// 存在しなければnull
    /// </summary>
    /// <remarks>
    /// 次元ごとの<c>world_border</c> / <c>raids</c> / <c>chunk_tickets</c>などが入る
    /// 26.1より前は<c>data/&lt;name&gt;.dat</c>を読む
    /// </remarks>
    public NbtCompound? DataFile(string name)
    {
        EnsureOpen();
        ArgumentNullException.ThrowIfNull(name);
        string path = layout.DataFilePath(Directory, name);

        // 通常のファイルでなければ、無いものとする
        if (!WorldLayout.IsRegularFile(path))
        {
            return null;
        }

        return NbtIo.ReadFile(path).Tag;
    }

    /// <summary>この次元に存在する全チャンクの座標を列挙する</summary>
    public IEnumerable<ChunkPos> ChunkPositions()
    {
        EnsureOpen();
        RegionFolder? folder = RegionFolder;

        if (folder is null)
        {
            return Array.Empty<ChunkPos>();
        }

        return folder.ChunkPositions();
    }

    /// <summary>
    /// チャンクを読む
    /// 存在しなければnull
    /// </summary>
    /// <remarks>読み込んだチャンクはキャッシュされ、次回は同じインスタンスが返る</remarks>
    public Chunk? Chunk(int chunkX, int chunkZ)
    {
        EnsureOpen();
        long key = ChunkKey(chunkX, chunkZ);

        if (chunkCache.TryGetValue(key, out Chunk? cached))
        {
            return cached;
        }

        RegionFolder? folder = RegionFolder;

        if (folder is null)
        {
            return null;
        }

        NbtCompound? nbt = folder.ReadChunk(chunkX, chunkZ);

        if (nbt is null)
        {
            return null;
        }

        Chunk chunk = World.Chunk.FromNbt(nbt, options.ChunkRead);
        chunk.MarkRead(chunkX, chunkZ);
        chunkCache[key] = chunk;
        return chunk;
    }

    /// <summary>チャンクを書き戻す</summary>
    /// <remarks>
    /// <para>
    /// <see cref="Chunk(int, int)"/>が返したチャンクは読んだ位置へ書く
    /// 読んだあとにxPosかzPosを書き換えたチャンクと、ほかのチャンクは、xPosとzPosの位置へ書く
    /// </para>
    /// <para>
    /// 渡されたチャンクが書いた位置のキャッシュにあるインスタンスそのものなら、そのまま残す
    /// それ以外のチャンクはキャッシュに置かない
    /// 書いた位置の別のインスタンスはキャッシュから外すので、次の<see cref="Chunk(int, int)"/>は読み直す
    /// </para>
    /// <para>
    /// 別の次元やワールドが返したチャンクと、この次元のキャッシュから外れたチャンクは、変更の印を下ろさない
    /// 読んだ次元のキャッシュに残っていれば、未保存の変更はその次元の<see cref="Flush"/>でも書き戻される
    /// </para>
    /// </remarks>
    /// <exception cref="SpringNbtException">
    /// 同じ位置のキャッシュに別のチャンクがあり、未保存の変更を持つ場合（<see cref="ErrorCode.InvalidArgument"/>）
    /// </exception>
    public void SaveChunk(Chunk chunk)
    {
        ArgumentNullException.ThrowIfNull(chunk);
        EnsureOpen();
        EnsureWritable();

        RegionFolder? folder = RegionFolder;

        if (folder is null)
        {
            throw SpringNbtException.InvalidArgument($"region/ が無い次元には書き込めない: {Id}");
        }

        (int X, int Z) target = chunk.SaveTarget();
        long key = ChunkKey(target.X, target.Z);

        // 別のチャンクに未保存の変更があれば、上書きで失わないようエラーにする
        if (chunkCache.TryGetValue(key, out Chunk? cached) && !ReferenceEquals(cached, chunk) && cached.IsModified)
        {
            throw SpringNbtException.InvalidArgument(
                $"チャンク ({target.X}, {target.Z}) には未保存の変更がある。先にFlushすること");
        }

        folder.WriteChunk(target.X, target.Z, chunk.BuildNbt(options.ChunkWrite));

        // 書いた位置のキャッシュにあるのが渡されたチャンク自身なら、残して変更の印を下ろす
        if (chunkCache.TryGetValue(key, out Chunk? written) && ReferenceEquals(written, chunk))
        {
            chunk.IsModified = false;
            // 次に書く位置を正しく決められるよう、書いた位置と今のxPosとzPosを覚え直す
            chunk.MarkRead(target.X, target.Z);
            return;
        }

        // ほかの次元やワールドも同じインスタンスを持ちうるので、渡されたチャンクはキャッシュに置かない
        // 書いた位置の古いインスタンスは外し、次のChunkで読み直す
        chunkCache.Remove(key);

        // どの次元も返していないチャンクは、変更の印だけを下ろす
        if (chunk.ReadPosition is null)
        {
            chunk.IsModified = false;
            return;
        }

        // 別の位置へ移したチャンクを元の位置のキャッシュに残すと、次のFlushが元の位置へ書き戻す
        // ほかの次元が返したチャンクなど、元の位置のキャッシュに無いものは、読んだ次元で未保存の変更を書けるよう何も変えない
        if (Forget(ChunkKey(chunk.ReadPosition.Value.X, chunk.ReadPosition.Value.Z), chunk))
        {
            chunk.IsModified = false;
            // 移した先を読んだ位置として覚え直す
            chunk.MarkRead(target.X, target.Z);
        }
    }

    /// <summary>キャッシュの<paramref name="key"/>にあるのが<paramref name="chunk"/>なら外してtrueを返す</summary>
    private bool Forget(long key, Chunk chunk)
    {
        // ほかのインスタンスはそのまま残す
        if (chunkCache.TryGetValue(key, out Chunk? cached) && ReferenceEquals(cached, chunk))
        {
            return chunkCache.Remove(key);
        }

        return false;
    }

    /// <summary>
    /// 絶対座標でブロックを取得する
    /// チャンクが無ければnull
    /// </summary>
    public BlockState? GetBlock(int x, int y, int z)
    {
        Chunk? chunk = Chunk(x >> 4, z >> 4);

        if (chunk is null)
        {
            return null;
        }

        return chunk.GetBlock(x & 15, y, z & 15);
    }

    /// <summary>
    /// 絶対座標でブロックを設定する
    /// <c>minecraft:oak_stairs[facing=north]</c>の形の文字列で指定する
    /// </summary>
    /// <exception cref="SpringNbtException">
    /// 文字列を解釈できない場合と、
    /// ブロックやプロパティの名前、値がMUTF-8で65535バイトを超える場合（<see cref="ErrorCode.InvalidArgument"/>）
    /// </exception>
    public void SetBlock(int x, int y, int z, string state)
    {
        ArgumentNullException.ThrowIfNull(state);
        SetBlock(x, y, z, BlockState.Parse(state));
    }

    /// <summary>
    /// 絶対座標でブロックを設定する
    /// </summary>
    /// <remarks>
    /// 変更したチャンクには印が付き、<see cref="Flush"/>でまとめて書き戻される
    /// 本ライブラリはチャンクを新規生成しないので、チャンクが存在しない座標はエラーになる
    /// </remarks>
    /// <exception cref="SpringNbtException">
    /// チャンクが無い場合と、
    /// ブロックやプロパティの名前、値がMUTF-8で65535バイトを超える場合（<see cref="ErrorCode.InvalidArgument"/>）
    /// </exception>
    public void SetBlock(int x, int y, int z, BlockState state)
    {
        ArgumentNullException.ThrowIfNull(state);
        EnsureWritable();

        int chunkX = x >> 4;
        int chunkZ = z >> 4;
        Chunk? chunk = Chunk(chunkX, chunkZ);

        if (chunk is null)
        {
            throw SpringNbtException.InvalidArgument(
                $"チャンク ({chunkX}, {chunkZ}) が存在しない。本ライブラリはチャンクを生成しない");
        }

        chunk.SetBlock(x & 15, y, z & 15, state);
    }

    /// <summary>絶対座標でバイオームを取得する
    /// 26.4以降の形式は1ブロックごと、26.3までの形式は4×4×4の単位</summary>
    public string? GetBiome(int x, int y, int z)
    {
        Chunk? chunk = Chunk(x >> 4, z >> 4);

        if (chunk is null)
        {
            return null;
        }

        return chunk.GetBiome(x & 15, y, z & 15);
    }

    /// <summary>絶対座標でバイオームを設定する
    /// 26.4以降の形式は1ブロックごと、26.3までの形式は4×4×4の単位</summary>
    /// <exception cref="SpringNbtException">
    /// チャンクが無い場合と、
    /// バイオーム名がMUTF-8で65535バイトを超える場合（<see cref="ErrorCode.InvalidArgument"/>）
    /// </exception>
    public void SetBiome(int x, int y, int z, string biome)
    {
        ArgumentNullException.ThrowIfNull(biome);
        EnsureWritable();

        int chunkX = x >> 4;
        int chunkZ = z >> 4;
        Chunk? chunk = Chunk(chunkX, chunkZ);

        if (chunk is null)
        {
            throw SpringNbtException.InvalidArgument(
                $"チャンク ({chunkX}, {chunkZ}) が存在しない。本ライブラリはチャンクを生成しない");
        }

        chunk.SetBiome(x & 15, y, z & 15, biome);
    }

    /// <summary>変更したチャンクをすべて書き戻し、リージョンをディスクへ反映する</summary>
    /// <remarks>
    /// 1つのチャンクやフォルダで失敗しても残りをすべて試し、最初のエラーを返す
    /// ただし開けないか書き込めないリージョンは、残りのチャンクを飛ばす
    /// 書き戻せなかったチャンクと飛ばしたチャンクの変更の印は残る
    /// </remarks>
    public void Flush()
    {
        EnsureOpen();

        if (!options.Writable)
        {
            return;
        }

        List<(int X, int Z, Chunk Chunk)> modified = new List<(int, int, Chunk)>();

        // 印の立っているチャンクだけを集める
        foreach ((long key, Chunk chunk) in chunkCache)
        {
            // 触っていないチャンクは書き戻さない
            if (chunk.IsModified)
            {
                // キーの上位32bitがX、下位32bitがZ
                modified.Add(((int)(key >> 32), unchecked((int)key), chunk));
            }
        }

        // 開いておけるリージョン数を超えても同じリージョンの書き出しと同期を繰り返さないよう、同じリージョンのチャンクを続けて書く
        modified.Sort((left, right) => (left.Z >> 5, left.X >> 5, left.Z, left.X)
            .CompareTo((right.Z >> 5, right.X >> 5, right.Z, right.X)));

        SpringNbtException? firstError = null;
        // 開けないか書き込めないと分かったリージョン
        HashSet<RegionPos> unwritable = new HashSet<RegionPos>();

        // 読んだ位置へ書き戻す
        foreach ((int x, int z, Chunk chunk) in modified)
        {
            RegionPos region = new ChunkPos(x, z).Region;

            // 書けないリージョンで、チャンクの数だけ同じ失敗を繰り返さない
            if (unwritable.Contains(region))
            {
                continue;
            }

            try
            {
                NbtCompound nbt = chunk.BuildNbt(options.ChunkWrite);
                RegionFile file;

                try
                {
                    file = RegionFolder!.ChangeableRegion(x, z);
                }
                catch (SpringNbtException)
                {
                    // 書き込み先を用意できなければ、同じリージョンの残りも書けない
                    unwritable.Add(region);
                    throw;
                }

                file.WriteChunk(x, z, nbt);
                chunk.IsModified = false;
            }
            catch (SpringNbtException error)
            {
                // 残りを書き戻してから、最初のエラーを知らせる
                if (firstError is null)
                {
                    firstError = error;
                }
            }
        }

        // 開いているフォルダだけを書き出す
        foreach (RegionFolder? folder in new[] { regions, entities, poi })
        {
            // 開いていないフォルダは触らない
            if (folder is null)
            {
                continue;
            }

            try
            {
                folder.Flush();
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

        Anvil.RegionFolder.Rethrow(firstError);
    }

    /// <summary>変更を書き戻してから閉じる</summary>
    /// <remarks>
    /// 1つ失敗しても残りをすべて試し、最初のエラーを返す
    /// 失敗した場合は次元を閉じた扱いにしないので、もう一度呼べばやり直せる
    /// </remarks>
    public void Close()
    {
        if (closed)
        {
            return;
        }

        SpringNbtException? firstError = null;

        // 書き込みモードなら、閉じる前に変更を反映する
        if (options.Writable)
        {
            try
            {
                Flush();
            }
            catch (SpringNbtException error)
            {
                // フォルダを閉じてから知らせる
                firstError = error;
            }
        }

        CloseFolder(ref regions, ref firstError);
        CloseFolder(ref entities, ref firstError);
        CloseFolder(ref poi, ref firstError);

        Anvil.RegionFolder.Rethrow(firstError);
        chunkCache.Clear();
        closed = true;
    }

    /// <inheritdoc/>
    public void Dispose() => Close();

    /// <summary>
    /// 開いているフォルダを閉じる
    /// 失敗した場合はフォルダを残し、まだエラーが無ければ<paramref name="firstError"/>に入れる
    /// </summary>
    private static void CloseFolder(ref RegionFolder? slot, ref SpringNbtException? firstError)
    {
        // 開いていないフォルダは触らない
        if (slot is null)
        {
            return;
        }

        try
        {
            slot.Close();
        }
        catch (SpringNbtException error)
        {
            // 残りのフォルダを閉じてから、最初のエラーを知らせる
            if (firstError is null)
            {
                firstError = error;
            }

            return;
        }

        // 閉じたフォルダは手放し、次元を閉じられなかった場合は次に使うときに開き直す
        slot = null;
    }

    /// <summary>フォルダを遅延して開く
    /// 存在しなければnullのまま</summary>
    private RegionFolder? Folder(ref RegionFolder? slot, string name)
    {
        EnsureOpen();

        if (slot is not null)
        {
            return slot;
        }

        string path = Path.Combine(Directory, name);

        // 生成されていない次元にはディレクトリ自体が無い
        // 権限が無くて調べられない場合は、無いものとせずにIOにする
        if (!WorldLayout.IsDirectory(path) && !options.Writable)
        {
            return null;
        }

        RegionFileMode mode;
        // ワールドを開いたモードに合わせる
        if (options.Writable)
        {
            mode = RegionFileMode.ReadWrite;
        }
        else
        {
            mode = RegionFileMode.ReadOnly;
        }

        slot = Anvil.RegionFolder.Open(path, mode);
        return slot;
    }

    private void EnsureWritable()
    {
        if (!options.Writable)
        {
            throw SpringNbtException.InvalidArgument("読み取り専用で開いたワールドには書き込めない");
        }
    }

    private void EnsureOpen()
    {
        if (closed)
        {
            throw SpringNbtException.InvalidArgument("既に閉じられた次元");
        }
    }

    /// <summary>チャンク座標を1つのlongに詰めてキャッシュのキーにする</summary>
    private static long ChunkKey(int chunkX, int chunkZ) =>
        ((long)chunkX << 32) | (uint)chunkZ;
}
