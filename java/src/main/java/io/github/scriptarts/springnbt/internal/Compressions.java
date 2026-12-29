package io.github.scriptarts.springnbt.internal;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.util.zip.CRC32;
import java.util.zip.DataFormatException;
import java.util.zip.Deflater;
import java.util.zip.DeflaterOutputStream;
import java.util.zip.Inflater;

/**
 * gzipとzlibの展開と、zlibの圧縮
 *
 * <p>ライブラリの内部だけで使う
 * 利用者向けのAPIではない
 *
 * <p>NBTの読み込みとリージョンのチャンクの展開で、同じ決まりを使う
 * <ul>
 * <li>途中で尽きた入力、チェックサムの不一致、壊れたヘッダー、辞書を使うzlibは{@code MALFORMED_DATA}
 * <li>gzipのメンバーの直後が{@code 1f 8b 08}で始まり、残りが10バイト以上なら、次のメンバーとして続けてつなぐ
 * <li>それ以外の余分なバイトはgzipでもzlibでも無視する
 * </ul>
 *
 * <p>余分なバイトを無視するのは、Minecraftが使うJavaの標準の挙動に合わせるためである
 */
public final class Compressions {

    /** gzipのヘッダーの固定部分の長さ */
    private static final int GZIP_HEADER_LENGTH = 10;

    /** gzipの末尾にある、CRC32と展開後の長さのバイト数 */
    private static final int GZIP_TRAILER_LENGTH = 8;

    /** ヘッダーのフラグのうち、CRC、追加フィールド、ファイル名、コメント、予約の位置 */
    private static final int FLAG_HEADER_CRC = 0x02;
    private static final int FLAG_EXTRA = 0x04;
    private static final int FLAG_NAME = 0x08;
    private static final int FLAG_COMMENT = 0x10;
    private static final int FLAG_RESERVED = 0xE0;

    /** 1回で取り出す出力の最大バイト数 */
    private static final int OUTPUT_STEP = 1 << 16;

    private Compressions() {
        // ユーティリティクラス
    }

    /**
     * gzipを展開する
     *
     * @param data    圧縮されたバイト列
     * @param maxSize 展開した合計の上限
     * 負値なら無制限
     * @return 展開したバイト列
     * @throws SpringNbtException 壊れている、または上限を超えた場合
     */
    public static byte[] gunzip(byte[] data, long maxSize) {
        ByteArrayOutputStream output = new ByteArrayOutputStream();
        Inflater inflater = new Inflater(true);

        try {
            byte[] buffer = new byte[OUTPUT_STEP];
            int position = 0;

            // 後ろに次のメンバーが続くあいだは、同じ決まりで展開してつなぐ
            do {
                int bodyStart = skipGzipHeader(data, position);
                CRC32 checksum = new CRC32();
                inflater.reset();
                position = inflate(inflater, data, bodyStart, output, checksum, maxSize, buffer);
                checkGzipTrailer(data, position, checksum, inflater.getBytesWritten());
                position += GZIP_TRAILER_LENGTH;
            } while (startsNextMember(data, position));

            return output.toByteArray();
        } finally {
            inflater.end();
        }
    }

    /**
     * zlibを展開する
     *
     * @param data    圧縮されたバイト列
     * @param maxSize 展開した合計の上限
     * 負値なら無制限
     * @return 展開したバイト列
     * @throws SpringNbtException 壊れている、または上限を超えた場合
     */
    public static byte[] unzlib(byte[] data, long maxSize) {
        ByteArrayOutputStream output = new ByteArrayOutputStream();
        Inflater inflater = new Inflater();

        try {
            // ストリームの後ろに余ったバイトは読まない
            inflate(inflater, data, 0, output, null, maxSize, new byte[OUTPUT_STEP]);
            return output.toByteArray();
        } finally {
            inflater.end();
        }
    }

    /**
     * 最も強い圧縮でzlibに圧縮する
     *
     * @param plain 圧縮するバイト列
     * @return 圧縮したバイト列
     */
    public static byte[] zlib(byte[] plain) {
        return zlib(plain, new Deflater(Deflater.BEST_COMPRESSION));
    }

    /** 渡したDeflaterで圧縮し、使い終えたら終了する */
    static byte[] zlib(byte[] plain, Deflater deflater) {
        ByteArrayOutputStream destination = new ByteArrayOutputStream();

        try {
            // ストリームを閉じてフッタを書かせてからtoByteArrayする必要がある
            try (OutputStream encoder = new DeflaterOutputStream(destination, deflater)) {
                encoder.write(plain);
            } catch (IOException error) {
                throw new SpringNbtException(ErrorCode.IO, "圧縮に失敗した", error);
            }
        } finally {
            // 呼び出し側が渡したDeflaterは、DeflaterOutputStreamを閉じても終了しない
            deflater.end();
        }

        return destination.toByteArray();
    }

    /** offsetから圧縮ストリームを1つ展開してoutputへ足し、直後の位置を返す */
    private static int inflate(Inflater inflater, byte[] data, int offset, ByteArrayOutputStream output,
                               CRC32 checksum, long maxSize, byte[] buffer) {
        inflater.setInput(data, offset, data.length - offset);
        int before = output.size();

        // ストリームの終わりに達するまで、区切りながら取り出す
        while (!inflater.finished()) {
            int length = buffer.length;

            // 上限を大きく超える出力を作らないよう、超えると分かる1バイト先までにする
            // 上限がlongの最大値でも桁あふれしないように、残りが区切りより小さいときだけ足す
            if (maxSize >= 0 && maxSize - output.size() < length) {
                length = (int) (maxSize - output.size()) + 1;
            }

            int count;
            try {
                count = inflater.inflate(buffer, 0, length);
            } catch (DataFormatException error) {
                // zlibは出力がいっぱいになった後も先を調べるので、上限を超えた位置より後ろの壊れも同じ呼び出しで見つかることがある
                // gzipはヘッダーの無いストリームとして、zlibはヘッダーのあるストリームとして調べ直す
                if (maxSize >= 0 && exceedsBeforeError(data, offset, checksum != null, maxSize - before)) {
                    throw limitExceeded(maxSize);
                }

                throw new SpringNbtException(ErrorCode.MALFORMED_DATA, "圧縮データを展開できない", error);
            }

            // 終わりに達していないのに出力が無いのは、入力が尽きたか、辞書が要る場合
            if (count == 0 && !inflater.finished()) {
                throw SpringNbtException.malformed("圧縮データが途中で終わっているか、辞書を必要としている");
            }

            if (maxSize >= 0 && output.size() + (long) count > maxSize) {
                throw limitExceeded(maxSize);
            }

            output.write(buffer, 0, count);

            if (checksum != null) {
                checksum.update(buffer, 0, count);
            }
        }

        return data.length - inflater.getRemaining();
    }

    /**
     * 壊れた位置より手前で、出力がremainingバイトを超えるかを返す
     * 先頭から一部だけを渡し直し、失敗しない長さと失敗する長さの間を二分探索する
     */
    private static boolean exceedsBeforeError(byte[] data, int offset, boolean raw, long remaining) {
        int readable = 0;
        int broken = data.length - offset;

        // 間が1バイトになるまで狭める
        while (broken - readable > 1) {
            int middle = (readable + broken) >>> 1;
            long produced = producedLength(data, offset, middle, raw, remaining);

            // この長さでは壊れた位置まで届くので、短くする
            if (produced < 0) {
                broken = middle;
                continue;
            }

            // 壊れた位置より手前で上限を超えていた
            if (produced > remaining) {
                return true;
            }

            readable = middle;
        }

        return false;
    }

    /**
     * offsetからlengthバイトだけを展開して、出力の長さを返す
     * 出力がremainingを超えた時点で打ち切る
     * 展開できなければ-1
     */
    private static long producedLength(byte[] data, int offset, int length, boolean raw, long remaining) {
        Inflater inflater = new Inflater(raw);

        try {
            inflater.setInput(data, offset, length);
            byte[] buffer = new byte[OUTPUT_STEP];
            long total = 0;

            // 渡した分を使い切るまで取り出す
            while (!inflater.finished() && total <= remaining) {
                int step = buffer.length;

                // 超えると分かる1バイト先までにする
                if (remaining - total < step) {
                    step = (int) (remaining - total) + 1;
                }

                int count = inflater.inflate(buffer, 0, step);

                // 渡した分からはこれ以上出力できない
                if (count == 0) {
                    break;
                }

                total += count;
            }

            return total;
        } catch (DataFormatException error) {
            return -1;
        } finally {
            inflater.end();
        }
    }

    private static SpringNbtException limitExceeded(long maxSize) {
        return SpringNbtException.limitExceeded("展開後のサイズが上限 " + maxSize + " バイトを超えた");
    }

    /** startから始まるgzipのヘッダーを検査し、本体の始まりを返す */
    private static int skipGzipHeader(byte[] data, int start) {
        int position = start + GZIP_HEADER_LENGTH;
        requireLength(data, position);

        // 先頭の2バイトと、圧縮法がdeflate（8）であることを確かめる
        if ((data[start] & 0xFF) != 0x1F || (data[start + 1] & 0xFF) != 0x8B || data[start + 2] != 8) {
            throw SpringNbtException.malformed("gzipのヘッダーではない");
        }

        int flags = data[start + 3] & 0xFF;

        if ((flags & FLAG_RESERVED) != 0) {
            throw SpringNbtException.malformed("gzipのヘッダーに予約されたフラグがある");
        }

        // 追加フィールドは、2バイトの長さのぶんだけ読み飛ばす
        if ((flags & FLAG_EXTRA) != 0) {
            requireLength(data, position + 2);
            position += 2 + littleEndian16(data, position);
            requireLength(data, position);
        }

        // ファイル名は0で終わる文字列なので読み飛ばす
        if ((flags & FLAG_NAME) != 0) {
            position = skipZeroTerminated(data, position);
        }

        // コメントも同じ
        if ((flags & FLAG_COMMENT) != 0) {
            position = skipZeroTerminated(data, position);
        }

        // ヘッダーのCRCは、ここまでのCRC32の下位2バイト
        if ((flags & FLAG_HEADER_CRC) != 0) {
            requireLength(data, position + 2);
            CRC32 checksum = new CRC32();
            checksum.update(data, start, position - start);

            if ((checksum.getValue() & 0xFFFF) != littleEndian16(data, position)) {
                throw SpringNbtException.malformed("gzipのヘッダーのCRCが合わない");
            }

            position += 2;
        }

        return position;
    }

    /** 0で終わる文字列を読み飛ばし、直後の位置を返す */
    private static int skipZeroTerminated(byte[] data, int position) {
        // 終端の0を探す
        for (int index = position; index < data.length; index++) {
            if (data[index] == 0) {
                return index + 1;
            }
        }

        throw SpringNbtException.malformed("gzipのヘッダーが途中で終わっている");
    }

    /** 入力がlengthバイトに届くことを確かめる */
    private static void requireLength(byte[] data, long length) {
        if (length > data.length) {
            throw SpringNbtException.malformed("圧縮データが途中で終わっている");
        }
    }

    /** 本体の直後のCRC32と展開後の長さが、出力と一致するか調べる */
    private static void checkGzipTrailer(byte[] data, int position, CRC32 checksum, long length) {
        requireLength(data, (long) position + GZIP_TRAILER_LENGTH);

        // 展開後の長さは、2の32乗で割った余りで記録される
        if (littleEndian32(data, position) != checksum.getValue()
                || littleEndian32(data, position + 4) != (length & 0xFFFFFFFFL)) {
            throw SpringNbtException.malformed("gzipのチェックサムか長さが合わない");
        }
    }

    /** positionから次のメンバーが始まるか */
    private static boolean startsNextMember(byte[] data, int position) {
        return data.length - position >= GZIP_HEADER_LENGTH
                && (data[position] & 0xFF) == 0x1F
                && (data[position + 1] & 0xFF) == 0x8B
                && data[position + 2] == 8;
    }

    private static int littleEndian16(byte[] data, int position) {
        return (data[position] & 0xFF) | ((data[position + 1] & 0xFF) << 8);
    }

    private static long littleEndian32(byte[] data, int position) {
        return (littleEndian16(data, position) | ((long) littleEndian16(data, position + 2) << 16))
                & 0xFFFFFFFFL;
    }
}
