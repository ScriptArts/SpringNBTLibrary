package io.github.scriptarts.springnbt.internal;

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
import java.nio.file.attribute.DosFileAttributeView;
import java.nio.file.attribute.PosixFileAttributeView;
import java.nio.file.attribute.PosixFileAttributes;
import java.util.ArrayDeque;
import java.util.Deque;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;
import java.util.concurrent.ThreadLocalRandom;

/**
 * ファイルを安全に書き換えるための関数
 * リージョンのファイルと{@code level.dat}で使う
 *
 * <p>ライブラリの内部だけで使う
 * 利用者向けのAPIではない
 *
 * <p>新しい内容は同じフォルダの一時ファイルに書いてディスクへ同期し、名前を本来の名前に変えて元のファイルを置き換える
 * 元のファイルを直接は書き換えないので、途中で失敗しても元の内容が残る
 * すべての名前を変えたあとで、ファイルを置いたフォルダもディスクへ同期する
 */
public final class SafeFiles {

    /** シンボリックリンクをたどる回数の上限 */
    private static final int MAX_LINKS = 40;

    /** 実際のファイル操作をそのまま行う{@link Operations} */
    public static final Operations DEFAULT_OPERATIONS = new Operations() {
    };

    private SafeFiles() {
        // ユーティリティクラス
    }

    /**
     * 置き換え先のパスと、書き込む内容
     *
     * @param path           置き換え先
     * シンボリックリンクはたどってあること
     * @param data           書き込む内容
     * @param attributesFrom 所有者と権限を引き継ぐファイル
     * 無ければ引き継がない
     */
    public record FileWrite(Path path, byte[] data, Path attributesFrom) {

        /**
         * 置き換える前のファイルから所有者と権限を引き継ぐ
         *
         * @param path 置き換え先
         * @param data 書き込む内容
         */
        public FileWrite(Path path, byte[] data) {
            this(path, data, path);
        }
    }

    /**
     * 名前を変える操作とフォルダの同期
     * テストで失敗させたり、順番を確かめたりするときに差し替える
     */
    public interface Operations {

        /**
         * 一時ファイルの名前を置き換え先の名前に変える
         *
         * @param temporary 一時ファイル
         * @param target    置き換え先
         * @throws IOException 置き換えられない場合
         */
        default void rename(Path temporary, Path target) throws IOException {
            Files.move(temporary, target, StandardCopyOption.ATOMIC_MOVE);
        }

        /**
         * フォルダをディスクへ同期する
         *
         * @param directory フォルダ
         */
        default void syncDirectory(Path directory) {
            SafeFiles.syncDirectory(directory);
        }
    }

    /** 書き終えた一時ファイルと、置き換え先 */
    private record Temporary(Path temporary, Path path) {
    }

    /**
     * ファイルやディレクトリがあるかを調べる
     * 権限が無いなどの理由で調べられない場合はIOにする
     *
     * @param path パス
     * @return あればtrue
     */
    public static boolean exists(Path path) {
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

    /**
     * シンボリックリンクをたどり、実際に置き換えるファイルのパスを返す
     *
     * @param path パス
     * @return リンクをたどった先
     * @throws IOException リンクを読めない場合
     */
    public static Path resolveLink(Path path) throws IOException {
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

    /**
     * 既にあるファイルを置き換えてよいかを確かめる
     *
     * @param path パス
     * @throws IOException 書き込み用に開けない場合
     */
    public static void ensureReplaceable(Path path) throws IOException {
        if (!exists(path)) {
            return;
        }

        if (Files.isDirectory(path)) {
            throw new SpringNbtException(ErrorCode.IO, "ディレクトリは置き換えられない: " + path);
        }

        // 書き込み禁止のファイルは置き換えないので、書き込み用に開けることを確かめる
        FileChannel.open(path, StandardOpenOption.WRITE).close();
    }

    /**
     * 消すファイルの場所にディレクトリが無いことを確かめる
     *
     * @param path パス
     */
    public static void ensureRemovable(Path path) {
        if (Files.isDirectory(path, LinkOption.NOFOLLOW_LINKS)) {
            throw new SpringNbtException(ErrorCode.IO, "ディレクトリは削除できない: " + path);
        }
    }

    /**
     * フォルダをディスクへ同期し、中のファイルの名前の変更を確定させる
     *
     * @param directory フォルダ
     */
    public static void syncDirectory(Path directory) {
        try (FileChannel channel = FileChannel.open(directory, StandardOpenOption.READ)) {
            channel.force(true);
        } catch (IOException | UnsupportedOperationException error) {
            // Windowsのようにフォルダを同期できない環境もあるので、失敗しても書き出しは続ける
        }
    }

    /**
     * すべての内容を一時ファイルに書いてから、並びの順に置き換え、置き換えた先のフォルダを同期する
     * 失敗した場合は、残った一時ファイルを消す
     *
     * @param writes     置き換える内容
     * @param operations 名前を変える操作とフォルダの同期
     * @throws IOException 書けないか、置き換えられない場合
     */
    public static void replace(List<FileWrite> writes, Operations operations) throws IOException {
        Deque<Temporary> temporaries = new ArrayDeque<>();
        Set<Path> directories = new LinkedHashSet<>();

        try {
            // すべて書き終えるまで、どのファイルも置き換えない
            for (FileWrite write : writes) {
                temporaries.add(new Temporary(writeTemporary(write), write.path()));
            }

            // 書き終えた順に名前を本来の名前に変えて置き換える
            while (!temporaries.isEmpty()) {
                Temporary next = temporaries.peek();
                rename(next, operations);
                temporaries.remove();
                directories.add(next.path().toAbsolutePath().getParent());
            }
        } finally {
            // 置き換えに至らなかった一時ファイルを残さない
            for (Temporary remaining : temporaries) {
                discard(remaining.temporary());
            }
        }

        // 同じフォルダは一度だけ同期する
        for (Path directory : directories) {
            operations.syncDirectory(directory);
        }
    }

    /** 一時ファイルの名前を本来の名前に変える */
    private static void rename(Temporary next, Operations operations) throws IOException {
        DosFileAttributeView readOnly = readOnlyView(next.path());

        // Windowsは読み取り専用のファイルを置き換えられないので、属性を外してから置き換える
        if (readOnly != null) {
            readOnly.setReadOnly(false);
        }

        try {
            operations.rename(next.temporary(), next.path());
        } finally {
            // 置き換えた新しいファイルにも、置き換えられなかった元のファイルにも、属性を付け直す
            if (readOnly != null) {
                restoreReadOnly(readOnly);
            }
        }
    }

    /**
     * POSIXの権限が無いファイルシステムで、読み取り専用の属性を持つファイルの属性を返す
     * それ以外はnull
     */
    private static DosFileAttributeView readOnlyView(Path path) throws IOException {
        // POSIXの権限があれば、読み取り専用でも名前の変更で置き換えられる
        if (path.getFileSystem().supportedFileAttributeViews().contains("posix") || !Files.exists(path)) {
            return null;
        }

        DosFileAttributeView view = Files.getFileAttributeView(path, DosFileAttributeView.class);

        if (view == null || !view.readAttributes().isReadOnly()) {
            return null;
        }

        return view;
    }

    private static void restoreReadOnly(DosFileAttributeView view) {
        try {
            view.setReadOnly(true);
        } catch (IOException error) {
            // 属性を戻せなくても、書き出しの成否は変えない
        }
    }

    /** 置き換え先と同じフォルダの一時ファイルへ書き、ディスクへ同期する */
    private static Path writeTemporary(FileWrite write) throws IOException {
        Path path = write.path();
        Path source = write.attributesFrom();
        PosixFileAttributes original = null;

        // 引き継ぎ元のファイルがあれば、その所有者と権限を調べる
        if (path.getFileSystem().supportedFileAttributeViews().contains("posix") && exists(source)) {
            original = Files.readAttributes(source, PosixFileAttributes.class);
        }

        String suffix = Integer.toHexString(ThreadLocalRandom.current().nextInt());
        Path temporary = path.resolveSibling(path.getFileName() + "." + suffix + ".tmp");
        FileChannel channel = FileChannel.open(temporary, StandardOpenOption.CREATE_NEW, StandardOpenOption.WRITE);
        boolean completed = false;

        try {
            try (channel) {
                // 引き継ぎ元があれば、所有者と権限を引き継ぐ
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
     * 一時ファイルの所有者とグループを、引き継ぐ元のファイルに合わせる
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
