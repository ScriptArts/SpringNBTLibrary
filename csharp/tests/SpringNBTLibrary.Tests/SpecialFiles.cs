using System.Diagnostics;
using System.Net.Sockets;
using System.Runtime.ExceptionServices;

namespace SpringNBTLibrary.Tests;

/// <summary>
/// 通常のファイルでないものを作り、止まらないことを確かめるテストの補助
/// </summary>
internal static class SpecialFiles
{
    /// <summary>pathにkindの種類のものを作る
    /// 作れない環境ではfalse</summary>
    /// <remarks>末尾がLinkの種類は、そこへのシンボリックリンクを作る
    /// デバイスは作るのに特権が要るので、/dev/nullへのリンクで指す</remarks>
    internal static bool Make(string path, string kind)
    {
        // フォルダはどの環境でも作れる
        if (kind == "folder")
        {
            Directory.CreateDirectory(path);
            return true;
        }

        // ほかの種類は、LinuxとmacOSでだけ作る
        if (OperatingSystem.IsWindows())
        {
            return false;
        }

        // FIFOはmkfifoで作る
        if (kind == "fifo")
        {
            return MakeFifo(path);
        }

        // 隣にFIFOを作って、pathはそこへのリンクにする
        if (kind == "fifoLink")
        {
            string fifo = path + ".fifo";

            // FIFOを作れなければ、リンクも作らない
            if (!MakeFifo(fifo))
            {
                return false;
            }

            File.CreateSymbolicLink(path, fifo);
            return true;
        }

        // デバイスはリンクで指す
        if (kind == "deviceLink")
        {
            File.CreateSymbolicLink(path, "/dev/null");
            return true;
        }

        MakeSocket(path);
        return true;
    }

    /// <summary>FIFOを作る
    /// 作れない環境ではfalse</summary>
    internal static bool MakeFifo(string path)
    {
        // WindowsにはFIFOのファイルが無い
        if (OperatingSystem.IsWindows())
        {
            return false;
        }

        using Process process = Process.Start("mkfifo", new[] { path });
        process.WaitForExit();
        return process.ExitCode == 0;
    }

    /// <summary>UNIXドメインソケットのファイルを作る</summary>
    private static void MakeSocket(string path)
    {
        // ソケットのパスは長さに上限があるので、短いパスで作ってから移す
        string shortPath = Path.Combine(Path.GetTempPath(), "s" + Guid.NewGuid().ToString("N")[..8]);
        using Socket socket = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
        socket.Bind(new UnixDomainSocketEndPoint(shortPath));
        File.Move(shortPath, path);
    }

    /// <summary>別のスレッドで処理して、時間内に終わることを確かめる
    /// FIFOを開くと、相手が現れるまで止まるため</summary>
    internal static void WithinTimeout(Action action)
    {
        Exception? failure = null;
        Thread worker = new Thread(() =>
        {
            try
            {
                action();
            }
            catch (Exception error)
            {
                failure = error;
            }
        }) { IsBackground = true };
        worker.Start();

        Assert.True(worker.Join(TimeSpan.FromSeconds(10)), "時間内に終わらない");

        // 別のスレッドの失敗は、呼んだ側で送出し直す
        if (failure is not null)
        {
            ExceptionDispatchInfo.Throw(failure);
        }
    }
}
