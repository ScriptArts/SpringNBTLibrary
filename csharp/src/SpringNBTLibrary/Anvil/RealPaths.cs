using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace SpringNBTLibrary.Anvil;

/// <summary>
/// 途中のシンボリックリンクをすべてたどった実際の場所を、OSに問い合わせる内部の関数
/// </summary>
/// <remarks>
/// <para>.NETの<c>ResolveLinkTarget</c>は、リンク先の途中にあるリンクをたどらず、".."を文字列の上で縮める</para>
/// <para>LinuxとmacOSではlibcの<c>realpath</c>、Windowsでは<c>GetFinalPathNameByHandle</c>を呼ぶ</para>
/// <para>大文字小文字を区別しないmacOSとWindowsでは、実際の綴りに直した場所が返る</para>
/// </remarks>
internal static class RealPaths
{
    // realpathが書き込む領域の大きさ
    // PATH_MAXは、Linuxが4096、macOSが1024
    private const int BufferSize = 4096;

    // LinuxとmacOSのerrnoで、権限が無いことを表す値
    private const int NotPermitted = 1;
    private const int AccessDenied = 13;

    // CreateFileWで、ほかのプログラムの読み書きと削除を妨げない指定
    private const uint ShareAll = 0x00000007;

    // CreateFileWで、既にあるものだけを開く指定
    private const uint OpenExisting = 3;

    // CreateFileWで、フォルダも開けるようにする指定
    private const uint BackupSemantics = 0x02000000;

    /// <summary>実際の場所を返す
    /// 何も無いパスや、問い合わせる方法の無い環境ではnull</summary>
    /// <exception cref="UnauthorizedAccessException">権限が無くて調べられない場合</exception>
    internal static string? TryResolve(string path)
    {
        // NUL文字があると、そこで切れた別のパスとして扱われる
        if (path.Contains('\0', StringComparison.Ordinal))
        {
            return null;
        }

        try
        {
            // LinuxとmacOSとWindowsでは呼ぶ関数が違う
            if (OperatingSystem.IsLinux() || OperatingSystem.IsMacOS())
            {
                return ResolveUnix(path);
            }

            // WindowsはWin32の関数で調べる
            if (OperatingSystem.IsWindows())
            {
                return ResolveWindows(path);
            }

            return null;
        }
        catch (Exception error) when (error is DllNotFoundException || error is EntryPointNotFoundException)
        {
            // 関数が無い環境では問い合わせない
            return null;
        }
    }

    private static string? ResolveUnix(string path)
    {
        byte[] buffer = new byte[BufferSize];

        // 失敗した場合は、権限が無いのかほかの理由かを見分ける
        if (realpath(Encoding.UTF8.GetBytes(path + "\0"), buffer) == IntPtr.Zero)
        {
            int error = Marshal.GetLastWin32Error();

            // 権限が無いのは、無いのとは区別する
            if (error == AccessDenied || error == NotPermitted)
            {
                throw new UnauthorizedAccessException($"パスをたどる権限が無い: {path}");
            }

            return null;
        }

        return Encoding.UTF8.GetString(buffer, 0, Array.IndexOf(buffer, (byte)0));
    }

    private static string? ResolveWindows(string path)
    {
        // 260文字を超えるパスは、完全なパスに前置きを付けないと開けない
        string name = AddDevicePrefix(Path.GetFullPath(path));

        // 中身は読まないので、読み書きの権限を求めずに開く
        using SafeFileHandle handle = CreateFileW(
            name, 0, ShareAll, IntPtr.Zero, OpenExisting, BackupSemantics, IntPtr.Zero);

        // 開けなければ分からないとする
        if (handle.IsInvalid)
        {
            return null;
        }

        char[] buffer = new char[1024];
        uint length = GetFinalPathNameByHandleW(handle, buffer, (uint)buffer.Length, 0);

        // 領域が足りなければ、必要な大きさが返るので取り直す
        if (length > buffer.Length)
        {
            buffer = new char[length];
            length = GetFinalPathNameByHandleW(handle, buffer, (uint)buffer.Length, 0);
        }

        // 問い合わせに失敗した場合は分からないとする
        if (length == 0 || length > buffer.Length)
        {
            return null;
        }

        return RemoveDevicePrefix(new string(buffer, 0, (int)length));
    }

    /// <summary><c>GetFinalPathNameByHandle</c>が付ける<c>\\?\</c>を外し、ふつうのパスにする</summary>
    internal static string RemoveDevicePrefix(string path)
    {
        const string Network = @"\\?\UNC\";
        const string Local = @"\\?\";

        // ネットワーク上のパスは、\\で始まる形に戻す
        if (path.StartsWith(Network, StringComparison.Ordinal))
        {
            return @"\\" + path.Substring(Network.Length);
        }

        // ドライブ文字で始まるパスは、前置きを外すだけでよい
        if (path.StartsWith(Local, StringComparison.Ordinal))
        {
            return path.Substring(Local.Length);
        }

        return path;
    }

    /// <summary>260文字を超えるパスもWindowsの関数へ渡せるように、完全なパスに<c>\\?\</c>を付ける
    /// ネットワーク上のパスには<c>\\?\UNC\</c>を付け、すでに前置きのあるパスはそのまま返す</summary>
    internal static string AddDevicePrefix(string path)
    {
        // デバイスを指す\\.\も前置きの1つなので、\\?\と同じく変えない
        if (path.StartsWith(@"\\?\", StringComparison.Ordinal) || path.StartsWith(@"\\.\", StringComparison.Ordinal))
        {
            return path;
        }

        // ネットワーク上のパスは、先頭の\\を置き換える
        if (path.StartsWith(@"\\", StringComparison.Ordinal))
        {
            return @"\\?\UNC\" + path.Substring(2);
        }

        return @"\\?\" + path;
    }

    [DllImport("libc", SetLastError = true)]
    private static extern IntPtr realpath(byte[] path, byte[] resolved);

    [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern SafeFileHandle CreateFileW(
        string name, uint access, uint share, IntPtr security, uint disposition, uint flags, IntPtr template);

    [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetFinalPathNameByHandleW(SafeFileHandle file, [Out] char[] path, uint length, uint flags);
}
