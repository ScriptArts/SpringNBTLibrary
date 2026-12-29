using SpringNBTLibrary.Anvil;
using SpringNBTLibrary.Nbt;

namespace SpringNBTLibrary.World;

/// <summary>ワールドを開くときの動作</summary>
public sealed class WorldOpenOptions
{
    /// <summary>既定のオプション</summary>
    public static WorldOpenOptions Default { get; } = new WorldOpenOptions();

    /// <summary>読み書きで開くか
    /// 既定は読み取り専用</summary>
    public bool Writable { get; set; }

    /// <summary>
    /// <c>session.lock</c>の確認を飛ばすか
    /// </summary>
    /// <remarks>
    /// Minecraftが起動中のワールドへ書き込むとデータがおかしくなる
    /// 既定では書き込みモードで開くときに必ず確認する
    /// これを立てるのは自己責任
    /// </remarks>
    public bool IgnoreSessionLock { get; set; }

    /// <summary>チャンク読み込みのオプション</summary>
    public ChunkReadOptions ChunkRead { get; set; } = ChunkReadOptions.Default;

    /// <summary>チャンク書き込みのオプション</summary>
    public ChunkWriteOptions ChunkWrite { get; set; } = ChunkWriteOptions.Default;

    /// <summary>
    /// ワールドの構成の世代を選ぶDataVersion
    /// </summary>
    /// <remarks>
    /// nullなら、<c>level.dat</c>のDataVersionで選ぶ
    /// 1519以上でなければならない
    /// そのワールドから読むすべてのチャンクの世代にも効き、<see cref="ChunkRead"/>の<see cref="ChunkReadOptions.FormatDataVersion"/>より優先する
    /// </remarks>
    public int? FormatDataVersion { get; set; }
}

/// <summary>
/// Minecraft Java版のセーブデータ1つ分
/// </summary>
/// <remarks>
/// <para>
/// 26.1以降は構成が大きく変わっており、標準の3次元も<c>dimensions/&lt;名前空間&gt;/&lt;パス&gt;/</c>の下に並ぶ
/// それより前の構成も、<c>level.dat</c>のDataVersionで見分けて読み書きできる
/// </para>
/// </remarks>
public sealed class MinecraftWorld : IDisposable
{
    private readonly Dictionary<string, Dimension> dimensions = new Dictionary<string, Dimension>(StringComparer.Ordinal);
    private readonly WorldOpenOptions options;
    private bool closed;

    private readonly WorldLayout layout;

    private MinecraftWorld(string directory, WorldOpenOptions options, NamedTag level)
    {
        Directory = directory;
        Level = new LevelData(level, options.FormatDataVersion);
        layout = Level.Layout;
        this.options = WithFormatDataVersion(options);
    }

    /// <summary>ワールドディレクトリのパス</summary>
    public string Directory { get; }

    /// <summary><c>level.dat</c>の内容</summary>
    public LevelData Level { get; }

    /// <summary>
    /// ワールドを開く
    /// </summary>
    /// <exception cref="SpringNbtException">
    /// ディレクトリや<c>level.dat</c>が無い場合と、
    /// <c>level.dat</c>が通常のファイルでない場合（<see cref="ErrorCode.Io"/>）、
    /// または書き込みモードで<c>session.lock</c>を取得できない場合、
    /// または<see cref="WorldOpenOptions.FormatDataVersion"/>が1519未満の場合
    /// </exception>
    public static MinecraftWorld Open(string directory, WorldOpenOptions? options = null)
    {
        ArgumentNullException.ThrowIfNull(directory);

        WorldOpenOptions effective;
        // 省略されたら既定のオプションで開く
        if (options is null)
        {
            effective = WorldOpenOptions.Default;
        }
        else
        {
            effective = options;
        }

        if (!System.IO.Directory.Exists(directory))
        {
            throw new SpringNbtException(ErrorCode.Io, $"ワールドディレクトリが無い: {directory}");
        }

        string levelPath = Path.Combine(directory, "level.dat");

        // FIFOなどは開くと止まるので、通常のファイルだけを読む
        if (!WorldLayout.IsRegularFile(levelPath))
        {
            throw new SpringNbtException(ErrorCode.Io, $"level.dat が無い: {levelPath}");
        }

        // 書き込むなら、Minecraftが起動中でないことを先に確かめる
        if (effective.Writable && !effective.IgnoreSessionLock)
        {
            CheckSessionLock(directory);
        }

        NamedTag level = NbtIo.ReadFile(levelPath);
        return new MinecraftWorld(directory, effective, level);
    }

    /// <summary>
    /// <c>session.lock</c>を排他で開けるか確かめる
    /// </summary>
    private static void CheckSessionLock(string directory)
    {
        string lockPath = Path.Combine(directory, "session.lock");

        if (!File.Exists(lockPath))
        {
            return;
        }

        try
        {
            using FileStream stream = new FileStream(
                lockPath, FileMode.Open, FileAccess.ReadWrite, FileShare.None);

            // LinuxのFileShare.Noneはflockになり、MinecraftのPOSIXのレコードロックと干渉しないので、レコードロックも試す
            if (OperatingSystem.IsLinux())
            {
                stream.Lock(0, long.MaxValue);
                stream.Unlock(0, long.MaxValue);
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            throw new SpringNbtException(
                ErrorCode.Io,
                "session.lock を排他で開けない。Minecraft が起動中の可能性がある。"
                    + "無視するなら WorldOpenOptions.IgnoreSessionLock を立てること",
                error);
        }
    }

    /// <summary>
    /// <c>data/minecraft/&lt;name&gt;.dat</c>を読む
    /// 存在しなければnull
    /// </summary>
    /// <remarks>
    /// 26.1以降は<c>game_rules</c> / <c>weather</c> / <c>world_gen_settings</c>などがこの形で<c>level.dat</c>から分離されている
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

    /// <summary>
    /// 存在する次元のIDを列挙する
    /// 26.1より前は標準の3次元を固定の順で先に並べ、データパックの次元を<c>dimensions/</c>から探す
    /// </summary>
    public IEnumerable<string> DimensionIds()
    {
        EnsureOpen();
        return layout.DimensionIds(Directory);
    }

    /// <summary>
    /// 次元を得る
    /// ディレクトリが無ければnull
    /// </summary>
    /// <param name="dimensionId">
    /// <c>minecraft:overworld</c>のような名前空間つきのID
    /// 名前空間が省略されていたら<c>minecraft:</c>を補う
    /// </param>
    public Dimension? Dimension(string dimensionId)
    {
        EnsureOpen();
        ArgumentNullException.ThrowIfNull(dimensionId);

        string normalized = NormalizeDimensionId(dimensionId);

        // 閉じられた次元は使えないので、開き直す
        if (dimensions.TryGetValue(normalized, out Dimension? cached) && !cached.IsClosed)
        {
            return cached;
        }

        // 存在しない次元はnullのまま
        if (!layout.HasDimension(Directory, normalized))
        {
            return null;
        }

        string directory = layout.DimensionDirectory(Directory, normalized);
        Dimension opened = new Dimension(normalized, directory, options, layout);
        dimensions[normalized] = opened;
        return opened;
    }

    /// <summary>プレイヤーのUUID一覧</summary>
    public IEnumerable<string> PlayerIds()
    {
        EnsureOpen();
        string directory = layout.PlayerDirectory(Directory);

        List<string> found = new List<string>();

        // プレイヤーのフォルダが無ければプレイヤーは1人もいない
        if (!WorldLayout.IsDirectory(directory))
        {
            return found;
        }

        try
        {
            // <uuid>.datの名前部分がUUIDにあたる
            foreach (string path in System.IO.Directory.EnumerateFiles(directory))
            {
                string name = Path.GetFileName(path);

                // 拡張子は小文字の.datだけを対象にする
                if (name.EndsWith(".dat", StringComparison.Ordinal) && WorldLayout.IsRegularFile(path))
                {
                    found.Add(name.Substring(0, name.Length - 4));
                }
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            throw new SpringNbtException(ErrorCode.Io, $"プレイヤーのフォルダを走査できない: {directory}", error);
        }

        found.Sort(StringComparer.Ordinal);
        return found;
    }

    /// <summary>プレイヤーデータを読む
    /// 存在しなければnull</summary>
    public NbtCompound? Player(string uuid)
    {
        EnsureOpen();
        ArgumentNullException.ThrowIfNull(uuid);

        string path = Path.Combine(layout.PlayerDirectory(Directory), uuid + ".dat");

        // 通常のファイルでなければ、無いものとする
        if (!WorldLayout.IsRegularFile(path))
        {
            return null;
        }

        return NbtIo.ReadFile(path).Tag;
    }

    /// <summary>
    /// <c>level.dat</c>を書き戻す
    /// </summary>
    /// <remarks>
    /// <para>
    /// <c>level.dat</c>がおかしくなるとワールド全体が開けなくなるため、リージョンと同じく一時ファイルに書いてから置き換える
    /// 既存の<c>level.dat</c>は<c>level.dat_old</c>へ退避し、<c>level.dat_old</c>、<c>level.dat</c>の順に置き換える
    /// </para>
    /// <para>
    /// シンボリックリンクはリンク先を置き換え、権限と所有者は引き継ぐ
    /// 書き込み禁止のファイルも置き換える
    /// </para>
    /// </remarks>
    /// <exception cref="SpringNbtException">
    /// 書き込めない場合と、<c>level.dat</c>か<c>level.dat_old</c>がフォルダの場合（<see cref="ErrorCode.Io"/>）
    /// </exception>
    public void SaveLevel()
    {
        EnsureOpen();

        if (!options.Writable)
        {
            throw SpringNbtException.InvalidArgument("読み取り専用で開いたワールドには書き込めない");
        }

        string path = Path.Combine(Directory, "level.dat");

        try
        {
            byte[] encoded = NbtIo.WriteBytes(Level.ToNamedTag());
            string target = RegionFiles.ResolveLink(path);
            string backup = RegionFiles.ResolveLink(path + "_old");

            // フォルダは置き換えられないので、何も変える前に調べる
            if (System.IO.Directory.Exists(target) || System.IO.Directory.Exists(backup))
            {
                throw new SpringNbtException(ErrorCode.Io, $"level.datかlevel.dat_oldがフォルダ: {path}");
            }

            List<(string Path, byte[] Data)> writes = new List<(string, byte[])>();

            // 既存のlevel.datは、置き換える前にlevel.dat_oldへ退避する
            if (WorldLayout.IsRegularFile(target))
            {
                writes.Add((backup, File.ReadAllBytes(target)));
            }

            writes.Add((target, encoded));
            // 新しく作るlevel.dat_oldは、level.datの権限と所有者を引き継ぐ
            RegionFiles.Replace(writes, newFileModel: target);
        }
        // ファイルの大きさの上限を超えた書き込みは、ArgumentOutOfRangeExceptionになる
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentOutOfRangeException)
        {
            throw new SpringNbtException(ErrorCode.Io, $"level.dat を書けない: {path}", error);
        }
    }

    /// <summary>開いている次元をすべて閉じる</summary>
    /// <remarks>
    /// 1つ失敗しても残りをすべて閉じ、最初のエラーを返す
    /// 失敗した場合はワールドを閉じた扱いにしないので、もう一度呼べばやり直せる
    /// </remarks>
    public void Close()
    {
        if (closed)
        {
            return;
        }

        SpringNbtException? firstError = null;

        // 開いている次元をすべて閉じる
        // 前の呼び出しで閉じ終わった次元のCloseは何もしない
        foreach (Dimension dimension in dimensions.Values)
        {
            try
            {
                dimension.Close();
            }
            catch (SpringNbtException error)
            {
                // 残りを閉じてから、最初のエラーを知らせる
                if (firstError is null)
                {
                    firstError = error;
                }
            }
        }

        Anvil.RegionFolder.Rethrow(firstError);
        dimensions.Clear();
        closed = true;
    }

    /// <inheritdoc/>
    public void Dispose() => Close();

    private void EnsureOpen()
    {
        if (closed)
        {
            throw SpringNbtException.InvalidArgument("既に閉じられたワールド");
        }
    }

    /// <summary>
    /// ワールドで世代を指定されていれば、チャンクの読み込みにも同じ指定を入れた複製を返す
    /// 渡されたオプションは書き換えない
    /// </summary>
    private static WorldOpenOptions WithFormatDataVersion(WorldOpenOptions source)
    {
        // 指定が無ければ、チャンクごとの指定やチャンク自身のDataVersionに任せる
        if (source.FormatDataVersion is null)
        {
            return source;
        }

        ChunkReadOptions read = source.ChunkRead;

        return new WorldOpenOptions
        {
            Writable = source.Writable,
            IgnoreSessionLock = source.IgnoreSessionLock,
            ChunkRead = new ChunkReadOptions
            {
                OnVersionMismatch = read.OnVersionMismatch,
                OnWarning = read.OnWarning,
                LenientBitStorage = read.LenientBitStorage,
                FormatDataVersion = source.FormatDataVersion,
            },
            ChunkWrite = source.ChunkWrite,
            FormatDataVersion = source.FormatDataVersion,
        };
    }

    /// <summary>名前空間が省略されていたら<c>minecraft:</c>を補う</summary>
    private static string NormalizeDimensionId(string dimensionId)
    {
        if (dimensionId.Contains(':', StringComparison.Ordinal))
        {
            return dimensionId;
        }

        return "minecraft:" + dimensionId;
    }
}

/// <summary>
/// <c>level.dat</c>の内容
/// </summary>
/// <remarks>
/// 26.1以降は大幅に軽量化されており、ゲームルールやワールド生成設定は<c>data/minecraft/</c>配下の個別ファイルへ分離されている
/// それより前は、<c>level.dat</c>の中に入っている
/// スポーン地点・難易度・ハードコアの取得子は、構成の世代ごとのキーを読む
/// </remarks>
public sealed class LevelData
{
    private readonly string rootName;

    internal LevelData(NamedTag named, int? formatDataVersion)
    {
        rootName = named.Name;
        Raw = named.Tag;
        Data = named.Tag.GetCompound("Data");
        Layout = WorldLayout.Detect(Data, formatDataVersion);
    }

    /// <summary>ワールドの構成の世代</summary>
    internal WorldLayout Layout { get; }

    /// <summary>ルートのNBT
    /// <c>Data</c>を含む</summary>
    public NbtCompound Raw { get; }

    /// <summary><c>Data</c>の中身
    /// 実際の設定はここに入っている</summary>
    public NbtCompound Data { get; }

    /// <summary>チャンク構造のバージョン</summary>
    public int DataVersion => Data.GetInt("DataVersion");

    /// <summary>ワールド名</summary>
    public string LevelName => Data.GetString("LevelName");

    /// <summary>ワールドの経過時間（tick）</summary>
    public long Time => Data.GetLong("Time");

    /// <summary>ゲームモード
    /// 0=サバイバル 1=クリエイティブ 2=アドベンチャー 3=スペクテイター</summary>
    public int GameType => Data.GetInt("GameType");

    /// <summary>スポーン地点の<c>[x, y, z]</c></summary>
    public int[] SpawnPos => Layout.SpawnPos(Data);

    /// <summary>
    /// スポーン地点の次元ID
    /// </summary>
    /// <remarks><c>Data.spawn</c>の無い<c>level.dat</c>（1.21.8まで）でだけ、<c>UnsupportedFeature</c>になる</remarks>
    public string SpawnDimension => Layout.SpawnDimension(Data);

    /// <summary>
    /// 難易度（<c>normal</c>など）
    /// </summary>
    /// <remarks>26.1より前の数値は、0 <c>peaceful</c> 1 <c>easy</c> 2 <c>normal</c> 3 <c>hard</c>に直す</remarks>
    public string Difficulty => Layout.Difficulty(Data);

    /// <summary>ハードコアか</summary>
    public bool IsHardcore => Layout.IsHardcore(Data);

    /// <summary>バージョン名（<c>26.3</c>など）</summary>
    public string VersionName => Data.GetCompound("Version").GetString("Name");

    /// <summary>書き出し用の<see cref="NamedTag"/>を作る</summary>
    public NamedTag ToNamedTag() => new NamedTag(rootName, Raw);
}
