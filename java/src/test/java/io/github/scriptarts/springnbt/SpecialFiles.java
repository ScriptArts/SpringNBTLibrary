package io.github.scriptarts.springnbt;

import static org.junit.jupiter.api.Assumptions.assumeFalse;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import java.io.IOException;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.channels.ServerSocketChannel;
import java.nio.file.Files;
import java.nio.file.Path;

/**
 * 通常のファイルでないものをテスト用に作る
 * 作れない環境ではテストを飛ばす
 */
public final class SpecialFiles {

    private SpecialFiles() {
        // ユーティリティクラス
    }

    /**
     * kindの種類のものをpathに作る
     *
     * <p>kindは{@code folder}、{@code folder-link}、{@code fifo}、{@code fifo-link}、{@code socket}、{@code device-link}のどれか
     * linkが付くものは、そこへのシンボリックリンクを作る
     *
     * @param path 作る場所
     * @param kind 種類
     * @throws IOException フォルダを作れない場合
     * @throws InterruptedException mkfifoを待つ間に割り込まれた場合
     */
    public static void place(Path path, String kind) throws IOException, InterruptedException {
        // 種類ごとに作り方が違う
        switch (kind) {
            case "folder" -> Files.createDirectory(path);
            case "folder-link" -> link(path, Files.createDirectory(sibling(path, "folder")));
            case "fifo" -> fifo(path);
            case "fifo-link" -> {
                Path target = sibling(path, "fifo");
                fifo(target);
                link(path, target);
            }
            case "socket" -> socket(path);
            // デバイスは作るのに特権が要るので、リンクで指す
            case "device-link" -> {
                Path device = Path.of("/dev/null");
                assumeTrue(Files.exists(device), "デバイスのファイルが無い");
                link(path, device);
            }
            default -> throw new IllegalArgumentException("知らない種類: " + kind);
        }
    }

    /**
     * FIFOを作る
     *
     * @param path 作る場所
     * @throws IOException mkfifoを起動できない場合
     * @throws InterruptedException mkfifoを待つ間に割り込まれた場合
     */
    public static void fifo(Path path) throws IOException, InterruptedException {
        // WindowsのPATHにあるmkfifoは、FIFOでないファイルを作る
        assumeFalse(System.getProperty("os.name").startsWith("Windows"), "FIFOを作れない");
        assumeTrue(new ProcessBuilder("mkfifo", path.toString()).start().waitFor() == 0, "FIFOを作れない");
    }

    private static Path sibling(Path path, String suffix) {
        return path.resolveSibling(path.getFileName() + "." + suffix);
    }

    private static void link(Path path, Path target) {
        try {
            Files.createSymbolicLink(path, target.toAbsolutePath());
        } catch (IOException | UnsupportedOperationException error) {
            assumeTrue(false, "シンボリックリンクを作れない");
        }
    }

    private static void socket(Path path) {
        try (ServerSocketChannel server = ServerSocketChannel.open(StandardProtocolFamily.UNIX)) {
            server.bind(UnixDomainSocketAddress.of(path));
        } catch (IOException | UnsupportedOperationException error) {
            // パスが長すぎる環境などではソケットを作れない
            assumeTrue(false, "ソケットを作れない");
        }

        // Windowsのソケットのファイルは残らないことがある
        assumeTrue(Files.exists(path), "ソケットを作れない");
    }
}
