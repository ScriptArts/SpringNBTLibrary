package io.github.scriptarts.springnbt.nbt;

/**
 * NBT書き込みのオプション
 */
public final class NbtWriteOptions {

    private NbtFormat format = NbtFormat.JAVA;
    private Compression compression = Compression.GZIP;
    private int maxDepth = NbtReadOptions.DEFAULT_MAX_DEPTH;

    /**
     * 既定のオプションを作る
     *
     * @return 既定のオプション
     */
    public static NbtWriteOptions defaults() {
        return new NbtWriteOptions();
    }

    /**
     * 無圧縮で書き出すオプションを作る
     *
     * @return オプション
     */
    public static NbtWriteOptions uncompressed() {
        return new NbtWriteOptions().setCompression(Compression.NONE);
    }

    /**
     * ルートタグの並び方
     *
     * @return 並び方
     */
    public NbtFormat format() {
        return format;
    }

    /**
     * ルートタグの並び方を設定する
     *
     * @param value 並び方
     * @return このオブジェクト
     */
    public NbtWriteOptions setFormat(NbtFormat value) {
        this.format = value;
        return this;
    }

    /**
     * 圧縮方式
     * 既定は{@link Compression#GZIP}
     *
     * @return 圧縮方式
     */
    public Compression compression() {
        return compression;
    }

    /**
     * 圧縮方式を設定する
     *
     * @param value 圧縮方式
     * @return このオブジェクト
     */
    public NbtWriteOptions setCompression(Compression value) {
        this.compression = value;
        return this;
    }

    /**
     * ネストの深さ上限
     * これより深いデータは書き出さない
     * 既定は512
     *
     * @return 深さ上限
     */
    public int maxDepth() {
        return maxDepth;
    }

    /**
     * ネストの深さ上限を設定する
     * 上限を上げて読んだデータを書き戻すときに使う
     *
     * @param value 深さ上限
     * @return このオブジェクト
     */
    public NbtWriteOptions setMaxDepth(int value) {
        this.maxDepth = value;
        return this;
    }
}
