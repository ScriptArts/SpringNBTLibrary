using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace SpringNBTLibrary.Anvil;

/// <summary>
/// ファイルを置き換えたフォルダを、ディスクへ同期するための内部の関数
/// </summary>
/// <remarks>
/// <para>.NETではフォルダを開けないので、LinuxとmacOSではlibcの関数で開く</para>
/// <para>同期はファイルと同じ方法で行う</para>
/// <para>LinuxとmacOS以外の環境や、ファイルシステムが対応せずに失敗した場合は何もしない</para>
/// </remarks>
internal static class DirectorySync
{
    // 読み取り専用で開く指定
    private const int OpenReadOnly = 0;

    /// <summary>フォルダを同期する直前に、そのパスを知らせる
    /// テストで同期の順番を確かめるために使う</summary>
    internal static event Action<string>? Syncing;

    /// <summary>フォルダを同期する
    /// 同期できたらtrue</summary>
    internal static bool Sync(string directory)
    {
        string path = Path.GetFullPath(directory);
        Action<string>? observer = Syncing;

        // テストで見ている場合だけ知らせる
        if (observer is not null)
        {
            observer(path);
        }

        // 開き方の分からない環境では何もしない
        if (!OperatingSystem.IsLinux() && !OperatingSystem.IsMacOS())
        {
            return false;
        }

        try
        {
            int descriptor = open(Encoding.UTF8.GetBytes(path + "\0"), OpenReadOnly);

            // 開けなければ同期しない
            if (descriptor < 0)
            {
                return false;
            }

            using SafeFileHandle handle = new SafeFileHandle(new IntPtr(descriptor), ownsHandle: true);
            RandomAccess.FlushToDisk(handle);
            return true;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or NotSupportedException
                                      or DllNotFoundException or EntryPointNotFoundException)
        {
            // 置き換えは終わっているので、同期できなくても失敗にしない
            return false;
        }
    }

    [DllImport("libc")]
    private static extern int open(byte[] path, int flags);
}
