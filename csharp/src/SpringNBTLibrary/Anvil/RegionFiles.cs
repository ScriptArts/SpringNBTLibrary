namespace SpringNBTLibrary.Anvil;

/// <summary>
/// リージョンのファイルを安全に書き換えるための内部の関数
/// </summary>
/// <remarks>
/// <para>
/// 新しい内容は同じフォルダの一時ファイルに書いてディスクへ同期し、名前を本来の名前に変えて元のファイルを置き換える
/// 名前を変えたあとは、置いたフォルダもディスクへ同期する
/// 元のファイルを直接は書き換えないので、途中で失敗しても元の内容が残る
/// </para>
/// </remarks>
internal static class RegionFiles
{
    /// <summary>シンボリックリンクをたどる回数の上限</summary>
    private const int MaxLinks = 40;

    /// <summary>一時ファイルの名前を本来の名前に変える直前に、一時ファイルと置き換え先を知らせる
    /// テストで順番を確かめたり、置き換えを失敗させたりするために使う</summary>
    internal static event Action<string, string>? Replacing;

    /// <summary>
    /// ファイルやディレクトリがあるかを調べる
    /// </summary>
    /// <exception cref="SpringNbtException">
    /// 権限が無いなどの理由で調べられない場合（<see cref="ErrorCode.Io"/>）
    /// </exception>
    internal static bool Exists(string path)
    {
        if (path.Length == 0)
        {
            return false;
        }

        try
        {
            // ファイルの無いリージョンは何度も調べるので、ファイルが無いだけでは例外の出ない方法で調べる
            // ファイルが無い場合、親が無い場合、途中がファイルの場合は、どれも-1になる
            if (new FileInfo(ResolveLink(path)).Attributes != (FileAttributes)(-1))
            {
                return true;
            }

            // 親ディレクトリが無ければ途中の要素がファイルかを調べ、ファイルなら無いのと区別してIOにする
            EnsureNoFileAbove(path);
            return false;
        }
        catch (Exception error) when (error is IOException || error is UnauthorizedAccessException
                                      || error is ArgumentException)
        {
            throw new SpringNbtException(ErrorCode.Io, $"ファイルを調べられない: {path}", error);
        }
    }

    /// <summary>パスの途中にファイルがあればIOにする</summary>
    private static void EnsureNoFileAbove(string path)
    {
        // 親を順にさかのぼって調べる
        for (string? parent = Path.GetDirectoryName(path); !string.IsNullOrEmpty(parent);
             parent = Path.GetDirectoryName(parent))
        {
            // フォルダがあれば、その上はすべてフォルダなので調べない
            if (Directory.Exists(parent))
            {
                return;
            }

            if (File.Exists(parent))
            {
                throw new SpringNbtException(ErrorCode.Io, $"途中がディレクトリではない: {path}");
            }
        }
    }

    /// <summary>シンボリックリンクをたどり、実際に置き換えるファイルのパスを返す</summary>
    internal static string ResolveLink(string path)
    {
        string current = path;

        // リンクが循環していても止まるよう、たどる回数に上限を設ける
        for (int count = 0; count < MaxLinks; count++)
        {
            string? link = new FileInfo(current).LinkTarget;

            if (link is null)
            {
                return current;
            }

            // 相対パスのリンクは、リンクのある実際のディレクトリからたどる
            // .NETはパスの".."を文字列の上で縮めるので、先にディレクトリのリンクをたどっておく
            string parent = RealDirectory(Path.GetDirectoryName(Path.GetFullPath(current))!);
            current = Path.GetFullPath(Path.Combine(parent, link));
        }

        throw new SpringNbtException(ErrorCode.Io, $"シンボリックリンクをたどれない: {path}");
    }

    /// <summary>ディレクトリの絶対パスに含まれるシンボリックリンクを、先頭から順にたどる</summary>
    private static string RealDirectory(string directory)
    {
        string current = Path.GetPathRoot(directory)!;
        string[] names = directory[current.Length..].Split(
            Path.DirectorySeparatorChar, StringSplitOptions.RemoveEmptyEntries);

        // 要素を1つずつ足し、リンクならリンク先に置き換える
        foreach (string name in names)
        {
            current = Path.Combine(current, name);
            FileSystemInfo? target = Directory.ResolveLinkTarget(current, returnFinalTarget: true);

            // リンクなら、続きはリンク先からたどる
            if (target is not null)
            {
                current = target.FullName;
            }
        }

        return current;
    }

    /// <summary>既にあるファイルを置き換えてよいかを確かめる</summary>
    internal static void EnsureReplaceable(string path)
    {
        if (!Exists(path))
        {
            return;
        }

        if (Directory.Exists(path))
        {
            throw new SpringNbtException(ErrorCode.Io, $"ディレクトリは置き換えられない: {path}");
        }

        // 書き込み禁止のファイルは置き換えないので、書き込み用に開けることを確かめる
        using FileStream probe = new FileStream(
            path, FileMode.Open, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete);
    }

    /// <summary>消すファイルの場所にディレクトリが無いことを確かめる</summary>
    internal static void EnsureRemovable(string path)
    {
        if (Directory.Exists(path) && new FileInfo(path).LinkTarget is null)
        {
            throw new SpringNbtException(ErrorCode.Io, $"ディレクトリは削除できない: {path}");
        }
    }

    /// <summary>フォルダを作り、新しく作ったフォルダがあれば、その親をディスクへ同期する</summary>
    internal static void CreateDirectory(string directory)
    {
        List<string> missing = new List<string>();

        // 無いフォルダを、深いほうからさかのぼって調べる
        for (string? current = Path.GetFullPath(directory); current is not null && !Directory.Exists(current);
             current = Path.GetDirectoryName(current))
        {
            missing.Add(current);
        }

        Directory.CreateDirectory(directory);

        // 外側から順に、作ったフォルダの名前を持つ親を同期する
        for (int index = missing.Count - 1; index >= 0; index--)
        {
            DirectorySync.Sync(Path.GetDirectoryName(missing[index])!);
        }
    }

    /// <summary>
    /// すべての内容を一時ファイルに書いてから、並びの順に置き換え、置いたフォルダを同期する
    /// 失敗した場合は、残った一時ファイルを消す
    /// </summary>
    /// <param name="writes">置き換えるファイルのパスと内容</param>
    /// <param name="newFileModel">新しく作るファイルが権限と所有者を引き継ぐ元のファイル
    /// nullなら、新しく作るファイルは何も引き継がない</param>
    internal static void Replace(List<(string Path, byte[] Data)> writes, string? newFileModel = null)
    {
        List<(string Temporary, string Path)> temporaries = new List<(string, string)>();

        try
        {
            // すべて書き終えるまで、どのファイルも置き換えない
            foreach ((string path, byte[] data) in writes)
            {
                temporaries.Add((WriteTemporary(path, data, newFileModel), path));
            }

            // 書き終えた順に名前を本来の名前に変えて置き換える
            while (temporaries.Count > 0)
            {
                Action<string, string>? observer = Replacing;

                // テストで見ている場合だけ知らせる
                if (observer is not null)
                {
                    observer(temporaries[0].Temporary, temporaries[0].Path);
                }

                Rename(temporaries[0].Temporary, temporaries[0].Path);
                temporaries.RemoveAt(0);
            }
        }
        finally
        {
            // 置き換えに至らなかった一時ファイルを残さない
            foreach ((string temporary, string _) in temporaries)
            {
                Discard(temporary);
            }
        }

        // 名前の変更をディスクへ残すため、置いたフォルダを1回ずつ同期する
        foreach (string directory in writes
                     .Select(write => Path.GetDirectoryName(Path.GetFullPath(write.Path))!)
                     .Distinct(StringComparer.Ordinal))
        {
            DirectorySync.Sync(directory);
        }
    }

    /// <summary>一時ファイルの名前を本来の名前に変えて、置き換える</summary>
    /// <remarks>Windowsは読み取り専用のファイルを置き換えられないので、属性を外してから名前を変え、置き換えたファイルに付け直す</remarks>
    private static void Rename(string temporary, string path)
    {
        FileAttributes? readOnly = null;

        // 読み取り専用の置き換え先は、属性を覚えてから外す
        if (OperatingSystem.IsWindows() && File.Exists(path))
        {
            FileAttributes attributes = File.GetAttributes(path);

            // 読み取り専用でなければ、そのまま置き換えられる
            if ((attributes & FileAttributes.ReadOnly) != 0)
            {
                readOnly = attributes;
                File.SetAttributes(path, attributes & ~FileAttributes.ReadOnly);
            }
        }

        try
        {
            File.Move(temporary, path, overwrite: true);
        }
        finally
        {
            // 置き換えに失敗した場合も、元の属性へ戻す
            if (readOnly is not null)
            {
                File.SetAttributes(path, readOnly.Value);
            }
        }
    }

    /// <summary>置き換え先と同じフォルダの一時ファイルへ書き、ディスクへ同期する</summary>
    private static string WriteTemporary(string path, byte[] data, string? newFileModel)
    {
        UnixFileMode? original = null;
        (uint User, uint Group)? owner = null;
        string? model = newFileModel;

        // 置き換える前のファイルがあれば、その所有者と権限を引き継ぐ
        if (Exists(path))
        {
            model = path;
        }

        // 新しく作るファイルは、指定された元のファイルがあれば引き継ぐ
        if (!OperatingSystem.IsWindows() && model is not null && Exists(model))
        {
            original = File.GetUnixFileMode(model);
            owner = FileOwner.Read(model);
        }

        string temporary = $"{path}.{Guid.NewGuid().ToString("N")[..8]}.tmp";
        FileStream stream = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None);
        bool completed = false;

        try
        {
            using (stream)
            {
                // 所有者を変えると権限の一部が消えることがあるので、権限はあとで設定する
                if (owner is not null)
                {
                    FileOwner.TrySet(stream.SafeFileHandle, owner.Value.User, owner.Value.Group);
                }

                // 権限はumaskの影響を受けないよう、作ったあとに設定する
                if (!OperatingSystem.IsWindows() && original is not null)
                {
                    File.SetUnixFileMode(stream.SafeFileHandle, original.Value);
                }

                stream.Write(data);
                stream.Flush(flushToDisk: true);
            }

            completed = true;
        }
        finally
        {
            // 書き終えられなかった一時ファイルは消す
            if (!completed)
            {
                Discard(temporary);
            }
        }

        return temporary;
    }

    /// <summary>失敗の後始末として一時ファイルを消す</summary>
    internal static void Discard(string path)
    {
        try
        {
            File.Delete(path);
        }
        catch (Exception error) when (error is IOException || error is UnauthorizedAccessException)
        {
            // 後始末の失敗で、元のエラーを隠さない
        }
    }
}
