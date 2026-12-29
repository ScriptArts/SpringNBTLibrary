package io.github.scriptarts.springnbt.anvil;

import io.github.scriptarts.springnbt.SpringNbtException;
import java.io.ByteArrayOutputStream;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/**
 * 圧縮方式ID 4（LZ4）のチャンクを展開する
 *
 * <p>素のLZ4ブロックでもLZ4フレーム形式でもなく、独自ヘッダを持つブロックの連結である
 *
 * <p>書き込みには対応しない
 * NBTとして書き戻すときは既定でZlibになり、生バイトのまま書き戻すとLZ4のまま残る
 */
final class Lz4 {

    /** ブロックの先頭に必ず置かれる8バイト */
    private static final byte[] MAGIC = "LZ4Block".getBytes(StandardCharsets.US_ASCII);

    /** ブロックヘッダの長さ */
    private static final int HEADER_LENGTH = 21;

    /** トークン上位4ビット: 本体が無圧縮 */
    private static final int METHOD_STORED = 0x10;

    /** トークン上位4ビット: 本体がLZ4圧縮 */
    private static final int METHOD_COMPRESSED = 0x20;

    /** マッチの最小長 */
    private static final int MIN_MATCH = 4;

    /** 圧縮後の1バイトから作れるバイト数の上限 */
    private static final int MAX_EXPANSION = 255;

    /** 展開後の長さの上限を計算するときに足す余裕 */
    private static final int EXPANSION_SLACK = 16;

    /**
     * 展開先を最初に確保する大きさの目安
     * 圧縮後の長さに対する倍率で、足りなければ伸ばす
     */
    private static final int INITIAL_EXPANSION = 8;

    private Lz4() {
        // ユーティリティクラス
    }

    /**
     * LZ4Blockの連結を展開する
     *
     * @param payload 圧縮済みペイロード
     * @param maxSize 展開した合計の上限
     * @return 展開後のバイト列
     * @throws SpringNbtException 壊れている、または上限を超えた場合
     */
    static byte[] decompress(byte[] payload, long maxSize) {
        ByteArrayOutputStream output = new ByteArrayOutputStream();
        int position = 0;

        // 入力を使い切るまでブロックを読み続ける
        while (position < payload.length) {
            position = decompressBlock(payload, position, output, maxSize);
        }

        return output.toByteArray();
    }

    /** ブロックを1つ展開し、次のブロックの開始位置を返す */
    private static int decompressBlock(
            byte[] payload, int position, ByteArrayOutputStream output, long maxSize) {
        if (position + HEADER_LENGTH > payload.length) {
            throw SpringNbtException.malformed(
                    "LZ4: ブロックヘッダが足りない（" + (payload.length - position) + " バイト）");
        }

        // マジックが違えばそもそもLZ4Blockではない
        for (int index = 0; index < MAGIC.length; index++) {
            if (payload[position + index] != MAGIC[index]) {
                throw SpringNbtException.malformed("LZ4: ブロックが LZ4Block で始まっていない");
            }
        }

        int method = payload[position + 8] & 0xF0;
        int compressedLength = readInt32LittleEndian(payload, position + 9);
        int originalLength = readInt32LittleEndian(payload, position + 13);
        int body = position + HEADER_LENGTH;

        validateLengths(compressedLength, originalLength);

        // 足すと桁あふれする値があるので、右辺から引いて比べる
        if (compressedLength > payload.length - body) {
            throw SpringNbtException.malformed("LZ4: ブロック本体が入力からはみ出している");
        }

        // 合計が上限を超えるブロックは、展開先を確保する前に打ち切る
        if (originalLength > maxSize - output.size()) {
            throw SpringNbtException.limitExceeded("展開後のサイズが上限 " + maxSize + " バイトを超えた");
        }

        if (method == METHOD_STORED) {
            // 無圧縮なら2つの長さは一致していなければならない
            if (compressedLength != originalLength) {
                throw SpringNbtException.malformed(
                        "LZ4: 無圧縮ブロックの長さが食い違う（"
                                + compressedLength + " と " + originalLength + "）");
            }

            output.write(payload, body, compressedLength);
        } else if (method == METHOD_COMPRESSED) {
            byte[] block = decompressRawBlock(payload, body, compressedLength, originalLength);
            output.write(block, 0, block.length);
        } else {
            throw SpringNbtException.malformed(
                    "LZ4: 未知の圧縮方式 0x" + Integer.toHexString(method).toUpperCase());
        }

        return body + compressedLength;
    }

    /** ヘッダに書かれた2つの長さが妥当か調べる */
    private static void validateLengths(int compressedLength, int originalLength) {
        if (compressedLength < 0 || originalLength < 0) {
            throw SpringNbtException.malformed("LZ4: ブロックの長さが負値");
        }

        // 片方だけが0になることはない
        if ((compressedLength == 0) != (originalLength == 0)) {
            throw SpringNbtException.malformed("LZ4: ブロックの長さが片方だけ 0");
        }

        // 圧縮後の長さから作れる量を超える宣言は、展開する前に弾く
        if (originalLength > ((long) compressedLength * MAX_EXPANSION) + EXPANSION_SLACK) {
            throw SpringNbtException.malformed("LZ4: 展開後の長さが大きすぎる: " + originalLength);
        }
    }

    /**
     * 展開先
     * 宣言された長さを先に確保せず、書き込みに合わせて伸ばす
     */
    private static final class Output {
        private byte[] bytes;
        private int written;
        private final int limit;

        Output(int limit, int compressedLength) {
            // 宣言された長さではなく、実際にある入力の長さから見積もる
            this.bytes = new byte[(int) Math.min(limit, (long) compressedLength * INITIAL_EXPANSION)];
            this.limit = limit;
        }

        /** これから書く分が入るように伸ばす */
        private void reserve(long length) {
            if (length > limit - written) {
                throw SpringNbtException.malformed("LZ4: 展開後の長さを超えた");
            }

            int needed = written + (int) length;

            if (needed <= bytes.length) {
                return;
            }

            // 何度も伸ばさないよう、少なくとも倍にする
            // 宣言された長さは超えない
            long size = Math.min(limit, Math.max(needed, bytes.length * 2L));
            bytes = Arrays.copyOf(bytes, (int) size);
        }
    }

    /** 素のLZ4ブロックを展開する */
    private static byte[] decompressRawBlock(byte[] source, int start, int length,
                                             int originalLength) {
        Output output = new Output(originalLength, length);
        int end = start + length;
        int[] input = {start};

        // シーケンスを順に読む
        while (input[0] < end) {
            int token = source[input[0]] & 0xFF;
            input[0]++;

            long literalLength = token >> 4;

            // 15なら追加バイトで長さが続く
            if (literalLength == 15) {
                literalLength += readLength(source, input, end);
            }

            copyLiterals(source, input, end, output, literalLength);

            // リテラルを出し切って入力が尽きたら、そこで終わり
            if (input[0] >= end) {
                break;
            }

            if (input[0] + 2 > end) {
                throw SpringNbtException.malformed("LZ4: オフセットが入力からはみ出している");
            }

            int offset = (source[input[0]] & 0xFF) | ((source[input[0] + 1] & 0xFF) << 8);
            input[0] += 2;

            if (offset == 0 || offset > output.written) {
                throw SpringNbtException.malformed("LZ4: マッチのオフセットが不正: " + offset);
            }

            long matchLength = (token & 0x0F) + MIN_MATCH;

            // 下位4ビットが15なら追加バイトで長さが続く
            if ((token & 0x0F) == 15) {
                matchLength += readLength(source, input, end);
            }

            copyMatch(output, offset, matchLength);
        }

        if (output.written != originalLength) {
            throw SpringNbtException.malformed(
                    "LZ4: 展開後の長さが合わない（" + output.written + " と " + originalLength + "）");
        }

        // ちょうどの大きさで確保できていれば、写し直さない
        if (output.bytes.length == output.written) {
            return output.bytes;
        }

        return Arrays.copyOf(output.bytes, output.written);
    }

    /** 255が続く形式の追加長さを読む */
    private static long readLength(byte[] source, int[] input, int end) {
        // 合計はi32を超えることがあるので、64ビットで数える
        long total = 0;

        // 255未満のバイトが出るまで足し続ける
        while (true) {
            if (input[0] >= end) {
                throw SpringNbtException.malformed("LZ4: 長さの追加バイトが途中で切れた");
            }

            int value = source[input[0]] & 0xFF;
            input[0]++;
            total += value;

            if (value != 255) {
                return total;
            }
        }
    }

    /** リテラルをそのまま出力へ写す */
    private static void copyLiterals(byte[] source, int[] input, int end, Output output, long length) {
        if (length > end - input[0]) {
            throw SpringNbtException.malformed("LZ4: リテラルが入力からはみ出している");
        }

        output.reserve(length);
        System.arraycopy(source, input[0], output.bytes, output.written, (int) length);
        input[0] += (int) length;
        output.written += (int) length;
    }

    /** 出力済みのバイト列からマッチを写す */
    private static void copyMatch(Output output, int offset, long length) {
        output.reserve(length);
        byte[] bytes = output.bytes;
        int to = output.written;
        int from = to - offset;
        int count = (int) length;
        output.written += count;

        // コピー元と先が重ならなければ、まとめて写せる
        if (offset >= count) {
            System.arraycopy(bytes, from, bytes, to, count);
            return;
        }

        // コピー元と先が重なるので1バイトずつ写す
        for (int index = 0; index < count; index++) {
            bytes[to + index] = bytes[from + index];
        }
    }

    /**
     * リトルエンディアンのi32を読む
     * この形式だけ他と逆になる
     */
    private static int readInt32LittleEndian(byte[] source, int position) {
        return (source[position] & 0xFF)
                | ((source[position + 1] & 0xFF) << 8)
                | ((source[position + 2] & 0xFF) << 16)
                | ((source[position + 3] & 0xFF) << 24);
    }
}
