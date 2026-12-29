using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace SpringNBTLibrary.Anvil;

/// <summary>
/// 置き換えるファイルの所有者とグループを引き継ぐための内部の関数
/// </summary>
/// <remarks>
/// <para>.NETには所有者を扱うAPIが無いので、LinuxとmacOSではlibcの関数を呼ぶ</para>
/// <para>LinuxとmacOS以外の環境や、所有者を調べられない場合は何もしない</para>
/// </remarks>
internal static class FileOwner
{
    // Linuxのstatxで、相対パスを今のディレクトリからたどる指定
    private const int CurrentDirectory = -100;

    // Linuxのstatxで、所有者とグループを求める指定
    private const uint StatxOwnerAndGroup = 0x00000008 | 0x00000010;

    // macOSのgetattrlistで、所有者とグループを求める指定
    private const uint AttrOwnerAndGroup = 0x00008000 | 0x00010000;

    // 所有者を変えないことを表す値
    private const uint Unchanged = uint.MaxValue;

    /// <summary>所有者とグループの番号を調べる
    /// 調べられなければnull</summary>
    internal static (uint User, uint Group)? Read(string path)
    {
        byte[] name = Encoding.UTF8.GetBytes(Path.GetFullPath(path) + "\0");

        try
        {
            // LinuxとmacOSでは呼ぶ関数が違う
            if (OperatingSystem.IsLinux())
            {
                return ReadLinux(name);
            }

            if (OperatingSystem.IsMacOS())
            {
                return ReadMacOs(name);
            }

            return null;
        }
        catch (Exception error) when (error is DllNotFoundException || error is EntryPointNotFoundException)
        {
            // 関数が無い古い環境では引き継がない
            return null;
        }
    }

    /// <summary>開いているファイルの所有者とグループを変える
    /// 所有者を変える権限が無ければグループだけを変え、それもできなければそのままにする</summary>
    internal static void TrySet(SafeFileHandle handle, uint user, uint group)
    {
        // ハンドルの値がファイル記述子になる
        int descriptor = (int)handle.DangerousGetHandle();

        // 所有者は管理者でなければ変えられないので、失敗したらグループだけを試し直す
        if (fchown(descriptor, user, group) != 0)
        {
            // 変えられなくても書き出しは続けるので、結果は見ない
            _ = fchown(descriptor, Unchanged, group);
        }
    }

    private static (uint User, uint Group)? ReadLinux(byte[] name)
    {
        // struct statxはCPUによらず256バイトで、先頭から20バイトの位置に所有者、24バイトの位置にグループがある
        byte[] buffer = new byte[256];

        // 調べられなければ引き継がない
        if (statx(CurrentDirectory, name, 0, StatxOwnerAndGroup, buffer) != 0)
        {
            return null;
        }

        return (BitConverter.ToUInt32(buffer, 20), BitConverter.ToUInt32(buffer, 24));
    }

    private static (uint User, uint Group)? ReadMacOs(byte[] name)
    {
        // struct attrlistは24バイトで、先頭に組の数の5、4バイトの位置に求める項目を置く
        byte[] request = new byte[24];
        BitConverter.TryWriteBytes(request.AsSpan(0), (ushort)5);
        BitConverter.TryWriteBytes(request.AsSpan(4), AttrOwnerAndGroup);

        // 結果は全体の長さ、所有者、グループの順に4バイトずつ
        byte[] buffer = new byte[12];

        // 調べられなければ引き継がない
        if (getattrlist(name, request, buffer, (nuint)buffer.Length, 0) != 0)
        {
            return null;
        }

        return (BitConverter.ToUInt32(buffer, 4), BitConverter.ToUInt32(buffer, 8));
    }

    [DllImport("libc")]
    private static extern int statx(int directory, byte[] path, int flags, uint mask, byte[] buffer);

    [DllImport("libc")]
    private static extern int getattrlist(byte[] path, byte[] request, byte[] buffer, nuint size, nuint options);

    [DllImport("libc")]
    private static extern int fchown(int descriptor, uint user, uint group);
}
