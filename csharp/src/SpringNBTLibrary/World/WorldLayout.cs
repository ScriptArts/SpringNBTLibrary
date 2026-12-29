using System.Globalization;
using SpringNBTLibrary.Anvil;
using SpringNBTLibrary.Nbt;

namespace SpringNBTLibrary.World;

/// <summary>
/// ワールドの構成の世代1つ分
/// ライブラリの内部だけで使う
/// </summary>
/// <remarks>
/// 世代ごとの違いはこの表に集める
/// ワールドと<c>level.dat</c>の読み書きは表の値に従い、DataVersionによる分岐をほかの場所に書かない
/// </remarks>
internal sealed class WorldLayout
{
    /// <summary>L2（26.1以降）が始まるDataVersion</summary>
    internal const int L2MinDataVersion = 4786;

    /// <summary>
    /// 標準の次元のIDと、L1でのワールド直下からの相対ディレクトリ
    /// 並びがL1の<c>DimensionIds</c>の並びになる
    /// </summary>
    private static readonly (string Id, string Relative)[] L1StandardDimensions =
    {
        ("minecraft:overworld", string.Empty),
        ("minecraft:the_nether", "DIM-1"),
        ("minecraft:the_end", "DIM1"),
    };

    /// <summary>次元のフォルダの中身にあたるフォルダ
    /// どれかを直接持つフォルダを次元とする</summary>
    private static readonly string[] DimensionContents = { "region", "entities", "poi", "data" };

    /// <summary>L1の<c>Difficulty</c>の数値に対応する名前</summary>
    private static readonly string[] L1Difficulties = { "peaceful", "easy", "normal", "hard" };

    /// <summary>L1: 1.13〜1.21.x</summary>
    private static readonly WorldLayout L1 = new WorldLayout(
        legacy: true,
        playerFolder: new[] { "playerdata" },
        dataFolder: new[] { "data" });

    /// <summary>L2: 26.1以降</summary>
    private static readonly WorldLayout L2 = new WorldLayout(
        legacy: false,
        playerFolder: new[] { "players", "data" },
        dataFolder: new[] { "data", "minecraft" });

    private WorldLayout(bool legacy, string[] playerFolder, string[] dataFolder)
    {
        Legacy = legacy;
        PlayerFolder = playerFolder;
        DataFolder = dataFolder;
    }

    /// <summary>標準の次元が直下と<c>DIM-1/</c> <c>DIM1/</c>に置かれ、<c>level.dat</c>にスポーンなどが直に入る構成か</summary>
    internal bool Legacy { get; }

    /// <summary>ワールド直下からプレイヤーデータのフォルダまでの道</summary>
    private string[] PlayerFolder { get; }

    /// <summary>次元のフォルダから付随データのフォルダまでの道</summary>
    private string[] DataFolder { get; }

    /// <summary>
    /// DataVersionから世代を引く
    /// L1より古い値もL1として扱う
    /// </summary>
    internal static WorldLayout ForDataVersion(int dataVersion)
    {
        // 境界以上ならL2、それ未満はL1
        if (dataVersion >= L2MinDataVersion)
        {
            return L2;
        }

        return L1;
    }

    /// <summary>
    /// <c>level.dat</c>の<c>Data</c>と、利用者の指定から世代を決める
    /// </summary>
    /// <remarks>
    /// 指定があればそれを使い、無ければ<c>Data.DataVersion</c>で決める
    /// <c>DataVersion</c>が無い古いワールドはL1として扱う
    /// </remarks>
    /// <exception cref="SpringNbtException">指定が扱える下限より小さい場合</exception>
    internal static WorldLayout Detect(NbtCompound data, int? requested)
    {
        if (requested is not null)
        {
            // 指定は下限より小さいと解釈のしようがない
            if (requested.Value < ChunkFormat.OldestFormatDataVersion)
            {
                throw SpringNbtException.InvalidArgument(string.Create(
                    CultureInfo.InvariantCulture,
                    $"世代を選ぶDataVersionは{ChunkFormat.OldestFormatDataVersion}以上でなければならない: {requested.Value}"));
            }

            return ForDataVersion(requested.Value);
        }

        int? found = data.OptInt("DataVersion");

        // DataVersionが無いのは1.9より前のワールドなのでL1
        if (found is null)
        {
            return L1;
        }

        return ForDataVersion(found.Value);
    }

    /// <summary>
    /// 次元のフォルダのパス
    /// 次元のIDは名前空間つきで渡す
    /// </summary>
    internal string DimensionDirectory(string worldDirectory, string dimensionId)
    {
        // L1の標準の次元は、ワールド直下か<c>DIM-1/</c> <c>DIM1/</c>に置かれる
        if (Legacy)
        {
            foreach ((string id, string relative) in L1StandardDimensions)
            {
                // 標準の次元ならその専用の場所を返す
                if (dimensionId == id)
                {
                    // オーバーワールドはワールドのフォルダそのもの
                    if (relative.Length == 0)
                    {
                        return worldDirectory;
                    }

                    return Path.Combine(worldDirectory, relative);
                }
            }
        }

        int colon = dimensionId.IndexOf(':', StringComparison.Ordinal);
        return Path.Combine(
            worldDirectory, "dimensions", dimensionId.Substring(0, colon), dimensionId.Substring(colon + 1));
    }

    /// <summary>次元が存在するか
    /// <see cref="DimensionIds"/>が返すIDだけを、存在するものとする</summary>
    internal bool HasDimension(string worldDirectory, string dimensionId)
    {
        // L1の標準の次元は、専用の場所で判断する
        if (Legacy && IsL1Standard(dimensionId))
        {
            string standard = DimensionDirectory(worldDirectory, dimensionId);

            // オーバーワールドはワールド直下なので、region/の有無で判断する
            if (dimensionId == L1StandardDimensions[0].Id)
            {
                return IsDirectory(Path.Combine(standard, "region"));
            }

            return IsDirectory(standard);
        }

        int colon = dimensionId.IndexOf(':', StringComparison.Ordinal);
        string namespaceName = dimensionId.Substring(0, colon);
        string[] parts = dimensionId.Substring(colon + 1).Split('/');

        // 空の部分、.、..を含むIDは一覧に出ないので、フォルダを調べる前に無いものとする
        if (namespaceName.Contains('/', StringComparison.Ordinal) || !parts.Prepend(namespaceName).All(IsFolderName))
        {
            return false;
        }

        // 次元の中身のフォルダは、次元のパスにならない
        if (parts.Any(part => DimensionContents.Contains(part)))
        {
            return false;
        }

        string? directory = WalkDimension(worldDirectory, parts.Prepend(namespaceName));
        return directory is not null && HoldsDimension(directory);
    }

    /// <summary>次元IDの部分が、フォルダの名前になりうるか</summary>
    private static bool IsFolderName(string part) => part.Length > 0 && part != "." && part != "..";

    /// <summary>
    /// <c>dimensions/</c>の下を<paramref name="names"/>の順にたどり、着いたフォルダのパスを返す
    /// 列挙でたどらないものがあればnull
    /// </summary>
    private static string? WalkDimension(string worldDirectory, IEnumerable<string> names)
    {
        string current = Path.Combine(worldDirectory, "dimensions");

        // dimensions/が無ければ、たどるものが無い
        if (!IsDirectory(current))
        {
            return null;
        }

        // 列挙と同じく、ワールドとdimensions/の実体から比べる
        string real = RealPath(current);
        List<string> chain = new List<string> { RealPath(worldDirectory), real };

        // 名前を1つずつ下る
        foreach (string name in names)
        {
            // 大文字小文字を区別しないファイルシステムでも、一覧にある書き方だけを認める
            // 一覧には区切り文字を含む名前は無い
            if (!EntryNames(current).Contains(name, StringComparer.Ordinal))
            {
                return null;
            }

            current = Path.Combine(current, name);

            // 途中がフォルダでなければ、次元にたどり着かない
            if (!IsDirectory(current))
            {
                return null;
            }

            real = RealPath(real, name);

            // 列挙と同じく、上の階層を指すリンクは通らない
            if (LeadsUp(real, chain))
            {
                return null;
            }

            chain.Add(real);
        }

        return current;
    }

    /// <summary>フォルダか
    /// リンクはたどる</summary>
    /// <exception cref="SpringNbtException">権限が無くて調べられない場合（<see cref="ErrorCode.Io"/>）</exception>
    internal static bool IsDirectory(string path)
    {
        // フォルダがあれば、権限を調べ直すまでもない
        if (Directory.Exists(path))
        {
            return true;
        }

        // Directory.Existsは権限が無くても偽になるので、無いのとは区別する
        EnsureInspectable(path);
        return false;
    }

    /// <summary>無いと判定したパスが、権限が無くて調べられないだけではないかを確かめる</summary>
    private static void EnsureInspectable(string path)
    {
        try
        {
            FileInfo info = new FileInfo(path);
            // 親を調べる権限が無いと、属性の取得で例外になる
            // 無いファイルや、途中がファイルの場合は例外にならない
            _ = info.Attributes;
            // 下の.NETの解決はリンク先の".."を文字列の上で縮めるので、先にOSにたどらせて権限を確かめる
            _ = RealPaths.TryResolve(path);
            FileSystemInfo? target = info.ResolveLinkTarget(true);

            // リンクは、たどった先を調べられるかも確かめる
            // 権限の取得は、調べられない先を無いファイルと同じ例外にするので使わない
            if (target is not null)
            {
                _ = new FileInfo(target.FullName).Attributes;
            }
        }
        catch (UnauthorizedAccessException error)
        {
            throw new SpringNbtException(ErrorCode.Io, $"ファイルを調べられない: {path}", error);
        }
        // リンク先の無いリンク、長すぎる名前、NUL文字を含む名前は、無いものとする
        catch (Exception error) when (error is IOException or ArgumentException)
        {
        }
    }

    /// <summary>通常のファイルか
    /// リンクはたどり、リンク先が無ければ偽
    /// FIFOやソケットは偽
    /// ただしLinuxとmacOS以外の環境など、種類を調べられない場合は真になる</summary>
    /// <exception cref="SpringNbtException">権限が無くて調べられない場合（<see cref="ErrorCode.Io"/>）</exception>
    internal static bool IsRegularFile(string path)
    {
        // フォルダと、何も無いパスを除く
        if (!File.Exists(path))
        {
            // File.Existsは権限が無くても偽になるので、無いのとは区別する
            EnsureInspectable(path);
            return false;
        }

        // File.Existsはリンク先の無いリンクも真にするので、リンク先まで調べる
        try
        {
            // Windowsには権限を取得するAPIが無いので、リンク先の有無を確かめる
            if (OperatingSystem.IsWindows())
            {
                FileSystemInfo? target = new FileInfo(path).ResolveLinkTarget(true);

                // リンクでないか、リンク先にファイルがある
                if (target is null || File.Exists(target.FullName))
                {
                    return true;
                }

                EnsureInspectable(path);
                return false;
            }

            // 権限の取得はリンクをたどるので、リンク先が無ければ失敗する
            File.GetUnixFileMode(path);
            // FIFOやソケットは.NETの公開APIで見分けられないので、libcで種類を調べる
            return FileOwner.IsRegularFile(path) != false;
        }
        catch (UnauthorizedAccessException error)
        {
            throw new SpringNbtException(ErrorCode.Io, $"ファイルを調べられない: {path}", error);
        }
        catch (IOException)
        {
            // リンク先を調べる権限が無い場合も、無いファイルと同じ例外になる
            EnsureInspectable(path);
            return false;
        }
    }

    /// <summary><paramref name="target"/>が<paramref name="chain"/>のどれかと同じか、その上の階層か</summary>
    private static bool LeadsUp(string target, IReadOnlyList<string> chain)
    {
        string prefix = target;

        // 区切りで終わらせて、名前の前半が同じだけのフォルダと区別する
        if (!Path.EndsInDirectorySeparator(prefix))
        {
            prefix += Path.DirectorySeparatorChar;
        }

        return chain.Any(passed => passed == target || passed.StartsWith(prefix, StringComparison.Ordinal));
    }

    /// <summary>次元の中身にあたるフォルダを直接持つか</summary>
    private static bool HoldsDimension(string directory) =>
        DimensionContents.Any(name => IsDirectory(Path.Combine(directory, name)));

    /// <summary>直下にあるものの名前を返す</summary>
    private static IEnumerable<string> EntryNames(string directory)
    {
        try
        {
            return Directory.GetFileSystemEntries(directory).Select(path => Path.GetFileName(path));
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            throw new SpringNbtException(ErrorCode.Io, $"dimensionsを走査できない: {directory}", error);
        }
    }

    /// <summary>直下のフォルダのパスを返す</summary>
    /// <exception cref="SpringNbtException">権限が無くて調べられないものがある場合（<see cref="ErrorCode.Io"/>）</exception>
    private static string[] ChildDirectories(string directory)
    {
        try
        {
            // Directory.GetDirectoriesは調べられないリンク先をフォルダに数えないので、すべての項目を調べる
            return Directory.GetFileSystemEntries(directory).Where(IsDirectory).ToArray();
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            throw new SpringNbtException(ErrorCode.Io, $"dimensionsを走査できない: {directory}", error);
        }
    }

    /// <summary>フォルダの実体のパス
    /// <paramref name="parent"/>は親フォルダの実体のパス
    /// <paramref name="name"/>は一覧にある書き方の名前</summary>
    private static string RealPath(string parent, string name)
    {
        string path = Path.Combine(parent, name);

        try
        {
            // リンクでなければ、親の実体の下がそのまま実体
            if (new DirectoryInfo(path).LinkTarget is null)
            {
                return path;
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            throw new SpringNbtException(ErrorCode.Io, $"dimensionsを走査できない: {path}", error);
        }

        return RealPath(path);
    }

    /// <summary>途中のリンクもすべてたどった、フォルダの実体のパス</summary>
    /// <remarks>大文字小文字を区別しないファイルシステムでは実際の綴りに直すので、実体どうしは文字列で比べられる</remarks>
    private static string RealPath(string directory)
    {
        string full = Path.GetFullPath(directory);

        try
        {
            string? resolved = RealPaths.TryResolve(full);

            // OSが答えられれば、その場所を使う
            if (resolved is not null)
            {
                return resolved;
            }

            // OSに問い合わせられない場合は、先頭から1段ずつリンクを解きながら組み立てる
            string real = Path.GetPathRoot(full)!;
            string[] parts = full.Substring(real.Length)
                .Split(Path.DirectorySeparatorChar, StringSplitOptions.RemoveEmptyEntries);

            // 要素を1つずつ足し、リンクならリンク先をたどり直す
            foreach (string part in parts)
            {
                real = Path.Combine(real, part);
                FileSystemInfo? target = new DirectoryInfo(real).ResolveLinkTarget(true);

                // リンク先の途中にもリンクがありうるので、先頭からたどり直す
                if (target is not null)
                {
                    real = RealPath(target.FullName);
                }
            }

            return real;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            throw new SpringNbtException(ErrorCode.Io, $"dimensionsを走査できない: {directory}", error);
        }
    }

    /// <summary>
    /// <paramref name="directory"/>の下をたどり、次元のパスを<paramref name="found"/>へ足す
    /// </summary>
    /// <param name="directory">たどるフォルダ</param>
    /// <param name="real">たどるフォルダの実体のパス</param>
    /// <param name="prefix">ここまでの次元のパス</param>
    /// <param name="chain">ワールドのフォルダと、ここまでに通ってきたフォルダの実体のパス</param>
    /// <param name="found">見つけた次元のパス</param>
    private static void CollectDimensions(
        string directory, string real, string prefix, List<string> chain, List<string> found)
    {
        // 直下のフォルダを順に調べる
        foreach (string child in ChildDirectories(directory))
        {
            string name = Path.GetFileName(child);

            // 次元の中身のフォルダへは降りない
            if (DimensionContents.Contains(name))
            {
                continue;
            }

            string childReal = RealPath(real, name);

            // 上の階層を指すリンクをたどると、終わらなくなるか、ワールドの外まで調べることになる
            if (LeadsUp(childReal, chain))
            {
                continue;
            }

            string relative = prefix + name;

            // 次元の中にさらに次元があることもあるので、下もたどる
            if (HoldsDimension(child))
            {
                found.Add(relative);
            }

            chain.Add(childReal);
            CollectDimensions(child, childReal, relative + "/", chain, found);
            chain.RemoveAt(chain.Count - 1);
        }
    }

    /// <summary>
    /// 存在する次元のIDを返す
    /// L1では標準の3つを固定の順に並べ、そのあとにデータパックの次元をIDの順に並べる
    /// </summary>
    internal List<string> DimensionIds(string worldDirectory)
    {
        List<string> found = new List<string>();

        // L1の標準の次元は固定の順で先に並べる
        if (Legacy)
        {
            foreach ((string id, _) in L1StandardDimensions)
            {
                // 存在する標準の次元だけを数える
                if (HasDimension(worldDirectory, id))
                {
                    found.Add(id);
                }
            }
        }

        List<string> extra = new List<string>();
        string root = Path.Combine(worldDirectory, "dimensions");

        // dimensions/が無ければ、データパックが足した次元は無い
        if (IsDirectory(root))
        {
            string realRoot = RealPath(root);
            // ワールドのフォルダやその上を指すリンクもたどらないよう、ワールドの実体から比べる
            string[] above = { RealPath(worldDirectory), realRoot };

            // dimensions/<名前空間>/の下を、次元のパスの深さまでたどる
            foreach (string namespaceDir in ChildDirectories(root))
            {
                string namespaceName = Path.GetFileName(namespaceDir);

                // コロンを含む名前は、次元のIDにすると別の名前空間として読まれる
                if (namespaceName.Contains(':', StringComparison.Ordinal))
                {
                    continue;
                }

                string real = RealPath(realRoot, namespaceName);

                // 名前空間のフォルダが上の階層を指すリンクなら、たどらない
                if (LeadsUp(real, above))
                {
                    continue;
                }

                List<string> chain = new List<string>(above) { real };
                List<string> paths = new List<string>();
                CollectDimensions(namespaceDir, real, string.Empty, chain, paths);

                // 見つけたパスに名前空間を付ける
                foreach (string path in paths)
                {
                    string dimensionId = namespaceName + ":" + path;

                    // L1では標準の次元をdimensions/の下からは探さない
                    if (!Legacy || !IsL1Standard(dimensionId))
                    {
                        extra.Add(dimensionId);
                    }
                }
            }
        }

        // 走査順がファイルシステム依存にならないよう並べる
        extra.Sort(StringComparer.Ordinal);
        found.AddRange(extra);
        return found;
    }

    /// <summary>L1の標準の次元のIDか</summary>
    private static bool IsL1Standard(string dimensionId)
    {
        foreach ((string id, _) in L1StandardDimensions)
        {
            // 標準の次元のIDと一致すれば真
            if (dimensionId == id)
            {
                return true;
            }
        }

        return false;
    }

    /// <summary>プレイヤーデータのフォルダのパス</summary>
    internal string PlayerDirectory(string worldDirectory)
    {
        return Path.Combine(worldDirectory, Path.Combine(PlayerFolder));
    }

    /// <summary>次元のフォルダの下の付随データのファイルのパス</summary>
    internal string DataFilePath(string dimensionDirectory, string name)
    {
        return Path.Combine(dimensionDirectory, Path.Combine(DataFolder), name + ".dat");
    }

    /// <summary>スポーン地点の<c>[x, y, z]</c></summary>
    internal int[] SpawnPos(NbtCompound data)
    {
        // 1.21.8までは3つの整数に分かれて入っている
        // 1.21.9からはspawnにまとまっているので、あればそちらを読む
        if (Legacy && !data.ContainsKey("spawn"))
        {
            return new[] { data.GetInt("SpawnX"), data.GetInt("SpawnY"), data.GetInt("SpawnZ") };
        }

        return data.GetCompound("spawn").GetIntArray("pos");
    }

    /// <summary>
    /// スポーン地点の次元ID
    /// </summary>
    /// <exception cref="SpringNbtException">この世代の<c>level.dat</c>に無い場合（<c>UnsupportedFeature</c>）</exception>
    internal string SpawnDimension(NbtCompound data)
    {
        // 1.21.8までのlevel.datには、スポーン地点の次元を持つキーが無い
        if (Legacy && !data.ContainsKey("spawn"))
        {
            throw SpringNbtException.UnsupportedFeature("Data.spawnの無いlevel.dat（1.21.8まで）には、スポーン地点の次元が無い");
        }

        return data.GetCompound("spawn").GetString("dimension");
    }

    /// <summary>
    /// 難易度（<c>normal</c>など）
    /// </summary>
    /// <exception cref="SpringNbtException">数値が0〜3の外の場合（<c>MalformedData</c>）</exception>
    internal string Difficulty(NbtCompound data)
    {
        // L1は0〜3の数値で入っている
        if (Legacy)
        {
            sbyte number = data.GetByte("Difficulty");

            if (number < 0 || number >= L1Difficulties.Length)
            {
                throw SpringNbtException.Malformed(string.Create(
                    CultureInfo.InvariantCulture, $"Difficultyが0〜3の外: {number}"));
            }

            return L1Difficulties[number];
        }

        return data.GetCompound("difficulty_settings").GetString("difficulty");
    }

    /// <summary>ハードコアか</summary>
    internal bool IsHardcore(NbtCompound data)
    {
        // L1はDataの直下に入っている
        if (Legacy)
        {
            return data.GetBool("hardcore");
        }

        return data.GetCompound("difficulty_settings").GetBool("hardcore");
    }
}
