namespace SpringNBTLibrary.Anvil;

/// <summary>
/// リージョンのファイルを安全に書き換えるための内部の関数
/// </summary>
/// <remarks>
/// <para>
/// 新しい内容は同じフォルダの一時ファイルに書いてディスクへ同期し、名前を本来の名前に変えて元のファイルを置き換える
/// 名前を変えたあとは、置いたフォルダもディスクへ同期する
/// 元のファイルを直接は書き換えないので、途中で失敗しても元の内容が残る
/// Windowsで、ほかのプログラムがファイルを開いているために、書き込み用に開く確認、名前の変更、
/// 要らないファイルの削除が失敗した場合は、少し待って試し直す
/// </para>
/// </remarks>
internal static class RegionFiles
{
    /// <summary>シンボリックリンクをたどる回数の上限</summary>
    private const int MaxLinks = 40;

    // Windowsのアクセス拒否、共有違反、ロック違反を表すHResult
    private const int WindowsAccessDenied = unchecked((int)0x80070005);
    private const int WindowsSharingViolation = unchecked((int)0x80070020);
    private const int WindowsLockViolation = unchecked((int)0x80070021);

    /// <summary>失敗した操作を試し直すまで待つ時間（ミリ秒）
    /// この数だけ試し直すので、合わせて7回まで試す</summary>
    private static readonly int[] RetryDelays = { 10, 20, 40, 80, 160, 320 };

    /// <summary>一時ファイルの名前を本来の名前に変える直前に、一時ファイルと置き換え先を知らせる
    /// テストで順番を確かめたり、置き換えを失敗させたりするために使う</summary>
    internal static event Action<string, string>? Replacing;

    /// <summary>テストで置き換えの操作を差し替える
    /// 呼んだスレッドの置き換えにだけ効く</summary>
    [ThreadStatic]
    internal static ReplaceOperations? OperationsForTests;

    /// <summary>今のスレッドで使う置き換えの操作</summary>
    private static ReplaceOperations Operations
    {
        get
        {
            // テストで差し替えている場合はそちらを使う
            if (OperationsForTests is not null)
            {
                return OperationsForTests;
            }

            return ReplaceOperations.Default;
        }
    }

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

            // File.Existsはリンク先の無いリンクも真にするので、そうでないものを先に除く
            if (!File.Exists(parent))
            {
                continue;
            }

            // リンクはたどった先で判断し、リンク先が無ければファイルと数えない
            if (File.Exists(ResolveLink(parent)))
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
            string parent = RealDirectory(Path.GetDirectoryName(Path.GetFullPath(current))!);
            current = LinkedPath(parent, link);
        }

        throw new SpringNbtException(ErrorCode.Io, $"シンボリックリンクをたどれない: {path}");
    }

    /// <summary>実際のディレクトリ<paramref name="parent"/>にあるリンクの、次に調べるパスを返す</summary>
    /// <remarks>.NETはパスの".."を文字列の上で縮めるので、途中にリンクがあると違う場所になる
    /// そのため、縮める前にOSに実際の場所を問い合わせる</remarks>
    private static string LinkedPath(string parent, string link)
    {
        string combined = Path.Combine(parent, link);
        string? real = RealPaths.TryResolve(combined);

        // リンク先があれば、途中のリンクをすべてたどった場所が分かる
        if (real is not null)
        {
            return real;
        }

        string? directory = RealPaths.TryResolve(Path.GetDirectoryName(combined)!);

        // リンク先がまだ無ければ、置くフォルダだけを実際の場所にする
        if (directory is not null)
        {
            return Path.GetFullPath(Path.Combine(directory, Path.GetFileName(combined)));
        }

        return Path.GetFullPath(combined);
    }

    /// <summary>ディレクトリの絶対パスに含まれるシンボリックリンクを、すべてたどった場所を返す</summary>
    private static string RealDirectory(string directory)
    {
        string? real = RealPaths.TryResolve(directory);

        // OSが答えられれば、その場所を使う
        if (real is not null)
        {
            return real;
        }

        // OSに問い合わせられない場合は、先頭から順にたどる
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

    /// <summary>通常のファイルでないもの（フォルダ、FIFO、ソケット、デバイス）があるかを調べる
    /// リンクはたどり、何も無ければ偽</summary>
    /// <exception cref="SpringNbtException">
    /// 自分を指すリンクや権限の無いフォルダの中を指すリンクなど、種類を調べられない場合（<see cref="ErrorCode.Io"/>）
    /// </exception>
    private static bool IsSpecial(string path)
    {
        bool? regular = FileOwner.IsRegularFile(path, out int error);

        // 種類が分かれば、それで決める
        if (regular is not null)
        {
            return !regular.Value;
        }

        // 何も無い場合のほかの理由で調べられないときは、開くと止まることがあるのでIOにする
        if (error != 0 && !FileOwner.IsNothingThere(error))
        {
            throw new SpringNbtException(ErrorCode.Io, $"ファイルを調べられない: {path}");
        }

        // 種類を調べられない環境や何も無いパスでは、フォルダかだけを確かめる
        return Directory.Exists(path);
    }

    /// <summary>通常のファイルでないものがあればIOにする</summary>
    /// <remarks>FIFOは開くと相手が現れるまで止まるので、開く前に調べる</remarks>
    internal static void EnsureRegular(string path)
    {
        // 開いて読み書きする前に、種類で断る
        if (IsSpecial(path))
        {
            throw new SpringNbtException(ErrorCode.Io, $"通常のファイルではない: {path}");
        }
    }

    /// <summary>既にあるファイルを置き換えてよいかを確かめる</summary>
    internal static void EnsureReplaceable(string path)
    {
        if (!Exists(path))
        {
            return;
        }

        EnsureRegular(path);

        // 書き込み禁止のファイルは置き換えないので、書き込み用に開けることを確かめる
        // 書き込み禁止のファイルはいつもアクセス拒否になるので、待たずに失敗にする
        // ほかのプログラムが書き込みを許さずに開いているか、範囲をロックしている場合だけ試し直す
        ReplaceOperations operations = Operations;
        WithRetry(() => operations.OpenForWrite(path), IsSharedByAnother, operations);
    }

    /// <summary>消すファイルの場所に、通常のファイルでないものが無いことを確かめる</summary>
    internal static void EnsureRemovable(string path) => EnsureRegular(path);

    /// <summary>置き換えたあとに要らなくなったファイルを消す
    /// 無ければ何もしない
    /// Windowsで、ほかのプログラムが開いているために失敗した場合は、名前の変更と同じように試し直す</summary>
    internal static void Remove(string path)
    {
        ReplaceOperations operations = Operations;
        WithRetry(() => operations.Delete(path), IsHeldByAnother, operations);
    }

    /// <summary>置き換え先のフォルダに一時ファイルを作れることを、空のファイルを作ってすぐに消して確かめる
    /// フォルダがまだ無ければ、書き出すときに作るので確かめない</summary>
    /// <param name="path">置き換え先
    /// シンボリックリンクはたどってあること</param>
    internal static void EnsureTemporaryCreatable(string path)
    {
        // 無いフォルダには、試しに作るものも無い
        if (!Directory.Exists(Path.GetDirectoryName(Path.GetFullPath(path))))
        {
            return;
        }

        string probe = TemporaryPath(path);
        new FileStream(probe, FileMode.CreateNew, FileAccess.Write, FileShare.None).Dispose();
        Discard(probe);
    }

    /// <summary>置き換え先と同じフォルダの、重ならない一時ファイルのパスを返す</summary>
    private static string TemporaryPath(string path) => $"{path}.{Guid.NewGuid().ToString("N")[..8]}.tmp";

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
        ReplaceOperations operations = Operations;

        // 読み取り専用の置き換え先は、属性を覚えてから外す
        if (operations.IsWindows && File.Exists(path))
        {
            FileAttributes attributes = File.GetAttributes(path);

            // 読み取り専用でなければ、そのまま置き換えられる
            if ((attributes & FileAttributes.ReadOnly) != 0)
            {
                readOnly = attributes;
                operations.SetAttributes(path, attributes & ~FileAttributes.ReadOnly);
            }
        }

        try
        {
            // ウイルス対策ソフトなどがファイルを一瞬開いているだけで、保存に失敗しないようにする
            WithRetry(() => operations.Move(temporary, path), IsHeldByAnother, operations);
        }
        finally
        {
            // 置き換えに失敗した場合も、元の属性へ戻す
            if (readOnly is not null)
            {
                RestoreAttributes(path, readOnly.Value, operations);
            }
        }
    }

    /// <summary>操作を行う
    /// Windowsで、失敗が<paramref name="retryable"/>の条件に当たる場合は、間隔を延ばしながら試し直す</summary>
    private static void WithRetry(Action action, Func<Exception, bool> retryable, ReplaceOperations operations)
    {
        // 失敗するたびに次の時間だけ待って、試し直す
        foreach (int delay in RetryDelays)
        {
            try
            {
                action();
                return;
            }
            catch (Exception error) when (operations.IsWindows && retryable(error))
            {
                operations.Wait(delay);
            }
        }

        // 最後の1回の失敗は、そのまま呼び出し元へ返す
        action();
    }

    /// <summary>ほかのプログラムが開いているときに、名前の変更や削除で起きる失敗か</summary>
    private static bool IsHeldByAnother(Exception error) =>
        IsSharedByAnother(error)
        || ((error is IOException || error is UnauthorizedAccessException) && error.HResult == WindowsAccessDenied);

    /// <summary>ほかのプログラムが共有を許さずに開いているか、範囲をロックしているときの失敗か</summary>
    private static bool IsSharedByAnother(Exception error) =>
        error is IOException && error.HResult is WindowsSharingViolation or WindowsLockViolation;

    /// <summary>置き換える前に外した属性を付け直す</summary>
    private static void RestoreAttributes(string path, FileAttributes attributes, ReplaceOperations operations)
    {
        try
        {
            operations.SetAttributes(path, attributes);
        }
        catch (Exception error) when (error is IOException || error is UnauthorizedAccessException)
        {
            // 属性を戻せなくても置き換えの成否は変えず、置き換えの失敗のエラーも隠さない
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

        string temporary = TemporaryPath(path);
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

/// <summary>ファイルの置き換えで使う、OSの判定と操作
/// テストでは差し替えて、Windowsでの動きをほかの環境でも確かめる</summary>
/// <param name="IsWindows">読み取り専用の属性を外し、失敗した操作を試し直すか</param>
/// <param name="Wait">指定のミリ秒だけ待つ</param>
/// <param name="Move">一時ファイルの名前を変えて、置き換え先を置き換える</param>
/// <param name="SetAttributes">ファイルの属性を変える</param>
/// <param name="OpenForWrite">書き込み用に開けることを確かめて、すぐに閉じる</param>
/// <param name="Delete">ファイルを消す
/// 無ければ何もしない</param>
internal sealed record ReplaceOperations(
    bool IsWindows,
    Action<int> Wait,
    Action<string, string> Move,
    Action<string, FileAttributes> SetAttributes,
    Action<string> OpenForWrite,
    Action<string> Delete)
{
    /// <summary>実際のOSで行う操作</summary>
    internal static ReplaceOperations Default { get; } = new ReplaceOperations(
        OperatingSystem.IsWindows(),
        Thread.Sleep,
        (temporary, path) => File.Move(temporary, path, overwrite: true),
        File.SetAttributes,
        path => new FileStream(path, FileMode.Open, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete).Dispose(),
        File.Delete);
}
