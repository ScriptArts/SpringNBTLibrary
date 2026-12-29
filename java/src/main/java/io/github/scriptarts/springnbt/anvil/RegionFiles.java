package io.github.scriptarts.springnbt.anvil;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.channels.FileChannel;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.NoSuchFileException;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.nio.file.StandardOpenOption;
import java.nio.file.attribute.BasicFileAttributes;
import java.nio.file.attribute.PosixFileAttributeView;
import java.nio.file.attribute.PosixFileAttributes;
import java.util.ArrayDeque;
import java.util.Deque;
import java.util.List;
import java.util.concurrent.ThreadLocalRandom;

/**
 * リージョンのファイルを安全に書き換えるための内部の関数
 *
 * <p>新しい内容は同じフォルダの一時ファイルに書いてディスクへ同期し、名前を本来の名前に変えて元のファイルを置き換える
 * 元のファイルを直接は書き換えないので、途中で失敗しても元の内容が残る
 */
final class RegionFiles {

    /** シンボリックリンクをたどる回数の上限 */
    private static final int MAX_LINKS = 40;

    private RegionFiles() {
        // ユーティリティクラス
    }

    /** 置き換え先のパスと、書き込む内容 */
    record FileWrite(Path path, byte[] data) {
    }

    /** 書き終えた一時ファイルと、置き換え先 */
    private record Temporary(Path temporary, Path path) {
    }

    /**
     * ファイルやディレクトリがあるかを調べる
     * 権限が無いなどの理由で調べられない場合はIOにする
     */
    static boolean exists(Path path) {
        try {
            Files.readAttributes(path, BasicFileAttributes.class);
            return true;
        } catch (NoSuchFileException error) {
            return false;
        } catch (IOException error) {
            // 調べられないのと無いのとは区別する
            throw new SpringNbtException(ErrorCode.IO, "ファイルを調べられない: " + path, error);
        }
    }

    /** シンボリックリンクをたどり、実際に置き換えるファイルのパスを返す */
    static Path resolveLink(Path path) throws IOException {
        Path current = path;

        // リンクが循環していても止まるよう、たどる回数に上限を設ける
        for (int count = 0; count < MAX_LINKS; count++) {
            if (!Files.isSymbolicLink(current)) {
                return current;
            }

            // 相対パスのリンクは、リンクのある実際のディレクトリからたどる
            // Windowsはパスの".."を文字列の上で縮めるので、先にディレクトリのリンクをたどっておく
            Path directory = current.toAbsolutePath().getParent().toRealPath();
            current = directory.resolve(Files.readSymbolicLink(current));
        }

        throw new SpringNbtException(ErrorCode.IO, "シンボリックリンクをたどれない: " + path);
    }

    /** 既にあるファイルを置き換えてよいかを確かめる */
    static void ensureReplaceable(Path path) throws IOException {
        if (!exists(path)) {
            return;
        }

        if (Files.isDirectory(path)) {
            throw new SpringNbtException(ErrorCode.IO, "ディレクトリは置き換えられない: " + path);
        }

        // 書き込み禁止のファイルは置き換えないので、書き込み用に開けることを確かめる
        FileChannel.open(path, StandardOpenOption.WRITE).close();
    }

    /** 消すファイルの場所にディレクトリが無いことを確かめる */
    static void ensureRemovable(Path path) {
        if (Files.isDirectory(path, LinkOption.NOFOLLOW_LINKS)) {
            throw new SpringNbtException(ErrorCode.IO, "ディレクトリは削除できない: " + path);
        }
    }

    /**
     * すべての内容を一時ファイルに書いてから、並びの順に置き換える
     * 失敗した場合は、残った一時ファイルを消す
     */
    static void replace(List<FileWrite> writes) throws IOException {
        Deque<Temporary> temporaries = new ArrayDeque<>();

        try {
            // すべて書き終えるまで、どのファイルも置き換えない
            for (FileWrite write : writes) {
                temporaries.add(new Temporary(writeTemporary(write), write.path()));
            }

            // 書き終えた順に名前を本来の名前に変えて置き換える
            while (!temporaries.isEmpty()) {
                Temporary next = temporaries.peek();
                Files.move(next.temporary(), next.path(), StandardCopyOption.ATOMIC_MOVE);
                temporaries.remove();
            }
        } finally {
            // 置き換えに至らなかった一時ファイルを残さない
            for (Temporary remaining : temporaries) {
                discard(remaining.temporary());
            }
        }
    }

    /** 置き換え先と同じフォルダの一時ファイルへ書き、ディスクへ同期する */
    private static Path writeTemporary(FileWrite write) throws IOException {
        Path path = write.path();
        PosixFileAttributes original = null;

        // 置き換える前のファイルがあれば、その所有者と権限を引き継ぐ
        if (path.getFileSystem().supportedFileAttributeViews().contains("posix") && exists(path)) {
            original = Files.readAttributes(path, PosixFileAttributes.class);
        }

        String suffix = Integer.toHexString(ThreadLocalRandom.current().nextInt());
        Path temporary = path.resolveSibling(path.getFileName() + "." + suffix + ".tmp");
        FileChannel channel = FileChannel.open(temporary, StandardOpenOption.CREATE_NEW, StandardOpenOption.WRITE);
        boolean completed = false;

        try {
            try (channel) {
                // 置き換える前のファイルがあれば、所有者と権限を引き継ぐ
                if (original != null) {
                    // 所有者を変えると権限の一部が消えることがあるので、権限はあとで設定する
                    inheritOwner(temporary, original);
                    // 権限はumaskの影響を受けないよう、作ったあとに設定する
                    Files.setPosixFilePermissions(temporary, original.permissions());
                }

                ByteBuffer buffer = ByteBuffer.wrap(write.data());

                // 一度で書き切れないことがあるので、残りが無くなるまで書く
                while (buffer.hasRemaining()) {
                    channel.write(buffer);
                }

                channel.force(true);
            }

            completed = true;
        } finally {
            // 書き終えられなかった一時ファイルは消す
            if (!completed) {
                discard(temporary);
            }
        }

        return temporary;
    }

    /**
     * 一時ファイルの所有者とグループを、置き換える前のファイルに合わせる
     * 変えられないものはそのままにして、書き出しを続ける
     */
    private static void inheritOwner(Path temporary, PosixFileAttributes original) {
        // シンボリックリンクに差し替えられてもリンク先を変えないよう、リンクはたどらない
        PosixFileAttributeView view = Files.getFileAttributeView(
                temporary, PosixFileAttributeView.class, LinkOption.NOFOLLOW_LINKS);

        // 所有者は管理者でなければ変えられないので、グループとは別に試す
        try {
            view.setOwner(original.owner());
        } catch (IOException error) {
            // 所有者を変えられなくても書き出しは続ける
        }

        try {
            view.setGroup(original.group());
        } catch (IOException error) {
            // グループを変えられなくても書き出しは続ける
        }
    }

    /** 失敗の後始末として一時ファイルを消す */
    private static void discard(Path path) {
        try {
            Files.deleteIfExists(path);
        } catch (IOException error) {
            // 後始末の失敗で、元のエラーを隠さない
        }
    }
}
