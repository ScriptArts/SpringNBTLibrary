package io.github.scriptarts.springnbt.world;

import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.nbt.NbtCompound;
import io.github.scriptarts.springnbt.nbt.NbtList;
import io.github.scriptarts.springnbt.nbt.NbtLongArray;
import io.github.scriptarts.springnbt.nbt.NbtTag;
import io.github.scriptarts.springnbt.nbt.TagType;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Objects;
import java.util.stream.IntStream;

/**
 * パレットとビットストレージの組
 * セクション内のブロック状態やバイオームを格納する
 *
 * <p>パレットの要素は<strong>生の{@link NbtTag}のまま</strong>持つ
 * こうすると、触っていないブロックについてはMinecraftが書き出したときの
 * プロパティの並び順まで含めてそのまま書き戻せる
 *
 * <p>26.3からは、ブロックのパレットに文字列とCompoundが混ざる
 * Minecraftはこうした異種リストをCompoundのリストとして保存し、Compoundでない要素を{@code {"": <値>}}で包む
 * 読むときにこの包みを外して持ち、書くときに要素の型を見て包み直す
 */
public final class PalettedContainer {

    private final List<NbtTag> palette = new ArrayList<>();
    private final int entryCount;
    private final int minBits;
    private final boolean spanning;
    private final boolean alwaysHasData;

    private BitStorage storage;

    /**
     * 記憶域の配列をNBTなどと共有しているか
     * 共有している間は、書き換える前に複製する
     */
    private boolean sharesData;

    /** set / fill / compactで中身が変わったか */
    private boolean modified;

    private PalettedContainer(int entryCount, int minBits, boolean spanning, boolean alwaysHasData) {
        BitStorage.checkBits(minBits);
        BitStorage.checkEntryCount(entryCount);
        this.entryCount = entryCount;
        this.minBits = minBits;
        this.spanning = spanning;
        this.alwaysHasData = alwaysHasData;
    }

    /**
     * パレットとdataに分けた結果
     *
     * @param palette パレットの要素
     * @param data    packedな配列（無ければnull）
     */
    record Parts(List<NbtTag> palette, long[] data) {
    }

    /**
     * エントリ数
     * ブロックと26.4以降のバイオームなら4096、26.3までのバイオームなら64
     *
     * @return エントリ数
     */
    public int entryCount() {
        return entryCount;
    }

    /**
     * ビット幅の下限
     * ブロックなら4、バイオームなら1
     *
     * @return 下限
     */
    public int minBits() {
        return minBits;
    }

    /**
     * パレット
     * 読み取り専用
     *
     * @return パレット
     */
    public List<NbtTag> palette() {
        return Collections.unmodifiableList(palette);
    }

    /**
     * 現在のビット幅
     * パレットが1要素なら0（記憶域を持たない）
     *
     * @return ビット幅
     */
    public int bitsPerEntry() {
        if (storage == null) {
            return 0;
        }

        return storage.bitsPerEntry();
    }

    /**
     * 単一の値で埋めたコンテナを作る
     * 値は複製して持つので、あとで書き換えてもコンテナは変わらない
     *
     * @param value      値
     * @param entryCount エントリ数
     * @param minBits    ビット幅の下限
     * @return コンテナ
     * @throws SpringNbtException minBitsが1〜31の外か、entryCountが負の場合（INVALID_ARGUMENT）
     */
    public static PalettedContainer filled(NbtTag value, int entryCount, int minBits) {
        Objects.requireNonNull(value, "value");
        PalettedContainer result = new PalettedContainer(entryCount, minBits, false, false);
        result.palette.add(value.copy());
        return result;
    }

    /**
     * NBTから読み込む
     *
     * @param nbt                 コンテナのNBT
     * @param entryCount          エントリ数
     * @param minBits             ビット幅の下限
     * @param lenientBitStorage   dataの長さが合わないとき、長さから逆算するか
     * @return コンテナ
     * @throws SpringNbtException minBitsが1〜31の外か、entryCountが負の場合と、
     * 記憶域のメモリを確保できない場合（INVALID_ARGUMENT）、
     * パレットが空、dataの長さが合わない、添字がパレット範囲外のいずれか（MALFORMED_DATA）
     */
    public static PalettedContainer fromNbt(
            NbtCompound nbt, int entryCount, int minBits, boolean lenientBitStorage) {
        PalettedContainer result = fromChunkNbt(nbt, entryCount, minBits, lenientBitStorage);

        // 渡されたNBTのパレットと配列を後から書き換えられても変わらないよう、複製して持つ
        result.palette.replaceAll(NbtTag::copy);
        result.ownData();
        return result;
    }

    /**
     * チャンクの読み込みで使う{@link #fromNbt}
     * 読み込みを速くするため、パレットの要素はチャンクのNBTと共有し、dataの配列も書き換えるまでは共有する
     */
    static PalettedContainer fromChunkNbt(
            NbtCompound nbt, int entryCount, int minBits, boolean lenientBitStorage) {
        Objects.requireNonNull(nbt, "nbt");
        BitStorage.checkBits(minBits);
        BitStorage.checkEntryCount(entryCount);
        NbtList paletteTag = nbt.optList("palette");

        if (paletteTag == null || paletteTag.size() == 0) {
            throw SpringNbtException.malformed("palette が無いか空");
        }

        // パレットの要素は生のNbtTagのまま持つ
        // 並び順まで元どおりに書き戻すため
        // 異種リストの包みだけは外しておき、書くときに包み直す
        List<NbtTag> entries = new ArrayList<>();

        // 包みを外しながら、パレットの要素を順に集める
        for (NbtTag entry : paletteTag) {
            entries.add(unwrapListElement(entry));
        }

        return fromParts(entries, nbt.optLongArray("data"), entryCount, minBits, false, false,
                lenientBitStorage);
    }

    /**
     * パレットとdataから作る
     * 1.13から1.15までの詰め方や、dataが必ず書かれる形式を読むための入口
     *
     * @param palette           パレットの要素（異種リストの包みは外してあること）
     * @param data              packedな配列（無ければnull）
     * @param entryCount        エントリ数
     * @param minBits           ビット幅の下限
     * @param spanning          64bitの境目をまたいで詰めるか
     * @param alwaysHasData     パレットが1要素でもdataを書く形式か
     * @param lenientBitStorage dataの長さが合わないとき、長さから逆算するか
     * @return コンテナ
     * @throws SpringNbtException パレットが空、dataの長さが合わない、添字がパレット範囲外、
     *                            dataが必ず書かれる形式なのにdataが無い、のいずれか
     */
    static PalettedContainer fromParts(List<NbtTag> palette, long[] data, int entryCount, int minBits,
            boolean spanning, boolean alwaysHasData, boolean lenientBitStorage) {
        Objects.requireNonNull(palette, "palette");

        if (palette.isEmpty()) {
            throw SpringNbtException.malformed("palette が無いか空");
        }

        PalettedContainer result = new PalettedContainer(entryCount, minBits, spanning, alwaysHasData);
        result.palette.addAll(palette);

        if (data == null) {
            // dataが必ず書かれる形式で無いなら、壊れたデータとして扱う
            // 書き戻しで元に無いdataを作ってしまわないため
            if (alwaysHasData) {
                throw SpringNbtException.malformed("dataが必ず書かれる形式なのにdataが無い");
            }

            // パレットが1要素ならdataは無くてよい
            if (result.palette.size() != 1) {
                throw SpringNbtException.malformed(
                        "palette が " + result.palette.size() + " 要素なのに data が無い");
            }

            return result;
        }

        int bits = Math.max(minBits, ceilLog2(result.palette.size()));

        // 寛容モードで長さが合わなければ、幅を逆算して本来の幅へ詰め直す
        if (lenientBitStorage && data.length != BitStorage.longCount(bits, entryCount, spanning)) {
            result.storage = recoverStorage(data, bits, entryCount, spanning, result.palette.size());
            return result;
        }

        // 渡された配列は、書き換える前に複製する
        result.storage = BitStorage.fromLongs(data, bits, entryCount, false, spanning);
        result.sharesData = true;

        // 取り出した添字がパレットの範囲に収まっているか確かめる
        // エラーを出さずに0番目で代替すると、おかしくなったデータをそうと分からない形で書き戻してしまう
        for (int index = 0; index < entryCount; index++) {
            int value = result.storage.get(index);

            if (value >= result.palette.size()) {
                throw SpringNbtException.malformed("添字 " + index + " の値 " + value
                        + " がパレット（" + result.palette.size() + " 要素）の範囲外");
            }
        }

        return result;
    }

    /**
     * 長さの合わないdataを読み、本来の幅へ詰め直した記憶域を返す
     *
     * <p>長さに合う幅のうち、パレットの長さを表せて、すべての添字がパレットに収まるものを探す
     * そのような幅が2つ以上あっても、どれで読んでも添字が同じなら読む
     *
     * @throws SpringNbtException そのような幅が無いか、幅によって添字が変わる場合（MALFORMED_DATA）
     */
    private static BitStorage recoverStorage(
            long[] data, int bits, int entryCount, boolean spanning, int paletteLength) {
        List<BitStorage> found = new ArrayList<>();

        // 長さに合う幅を順に試す
        for (int candidate : BitStorage.widthsForLength(data.length, entryCount, spanning)) {
            // パレットの添字を表しきれない幅は対象外
            if ((1L << candidate) < paletteLength) {
                continue;
            }

            BitStorage storage = BitStorage.fromLongs(data, candidate, entryCount, false, spanning);

            // すべての添字がパレットに収まる幅だけを残す
            if (IntStream.range(0, entryCount).allMatch(index -> storage.get(index) < paletteLength)) {
                found.add(storage);
            }
        }

        // 候補が無いか、幅によって添字が変わるなら、値を取り違えうるので読まない
        if (!BitStorage.hasSameValues(found)) {
            throw SpringNbtException.malformed("dataの長さ" + data.length
                    + "に合うビット幅が無いか、幅によって中身が変わる（候補" + found.size() + "個、パレット" + paletteLength + "要素）");
        }

        return found.get(0).resize(bits);
    }

    /**
     * パレットとdataに分けて返す
     * パレットの要素は異種リストの包みを掛けないまま返す
     * dataは、パレットが1要素なら（{@code alwaysHasData}でない限り）null
     *
     * @return パレットとdata
     */
    Parts toParts() {
        List<NbtTag> entries = new ArrayList<>(palette);

        // パレットが2要素以上なら、記憶域をそのまま返す
        if (storage != null && palette.size() > 1) {
            // 配列を渡すので、次に書き換える前に複製する
            sharesData = true;
            return new Parts(entries, storage.toLongs());
        }

        // 1要素でもdataを書く形式なら、記憶域が無くてもゼロで埋めた配列を作る
        if (alwaysHasData) {
            int bits = Math.max(minBits, ceilLog2(palette.size()));
            return new Parts(entries, BitStorage.create(bits, entryCount, spanning).toLongs());
        }

        return new Parts(entries, null);
    }

    /**
     * NBTへ変換する
     * パレットの要素とdataの配列は複製して返す
     *
     * @return NBT
     */
    public NbtCompound toNbt() {
        return buildNbt(true);
    }

    /**
     * パレットの要素とdataの配列を複製せずにNBTへ変換する
     * チャンクとセクションの書き戻しで使う
     */
    NbtCompound toNbtShared() {
        return buildNbt(false);
    }

    private NbtCompound buildNbt(boolean copy) {
        NbtCompound result = new NbtCompound();

        // パレットの要素は読んだときのまま書き出す
        // 型が混ざっていれば、Minecraftと同じく包んでCompoundのリストにする
        NbtList paletteTag = paletteToList(palette);
        // 呼び出し側へ返すときは、パレットの要素を共有しない
        if (copy) {
            paletteTag = (NbtList) paletteTag.copy();
        }

        // パレットが1要素ならdataは書かない
        // Minecraftと同じ振る舞い
        if (storage != null && palette.size() > 1) {
            long[] data = storage.toLongs();

            // 呼び出し側へ返すときは、記憶域の配列を共有しない
            // 複製せずに渡すときは、次に書き換える前に複製する
            if (copy) {
                data = data.clone();
            } else {
                sharesData = true;
            }

            result.set("data", new NbtLongArray(data));
        }

        result.set("palette", paletteTag);
        return result;
    }

    /**
     * 異種リストの包みを外す
     * 包みでなければそのまま返す
     */
    static NbtTag unwrapListElement(NbtTag tag) {
        if (isListWrapper(tag)) {
            return ((NbtCompound) tag).get("");
        }

        return tag;
    }

    /**
     * 異種リストの要素を包むCompoundか
     * 空のキー1つだけを持つものがそれに当たる（MinecraftのListTagと同じ判定）
     */
    private static boolean isListWrapper(NbtTag tag) {
        if (!(tag instanceof NbtCompound compound)) {
            return false;
        }

        return compound.size() == 1 && compound.containsKey("");
    }

    /**
     * パレットの要素をリストへ詰める
     *
     * <p>要素の型がすべて同じならその型のリストにする
     * 1つでも違えば、Minecraftと同じくCompoundのリストにして、Compoundでない要素と包みに見える要素を包む
     */
    private static NbtList paletteToList(List<NbtTag> entries) {
        TagType elementType = entries.get(0).type();

        // 先頭と型の違う要素があるか調べる
        for (NbtTag entry : entries) {
            // 1つでも違えば、異種リストとしてCompoundのリストにする
            if (entry.type() != elementType) {
                elementType = TagType.COMPOUND;
                break;
            }
        }

        NbtList result = new NbtList(elementType);

        // 要素を順にリストへ入れる
        for (NbtTag entry : entries) {
            // Compoundのリストでは、Compoundでない要素と包みに見える要素を包む
            if (elementType == TagType.COMPOUND && (!(entry instanceof NbtCompound) || isListWrapper(entry))) {
                NbtCompound wrapper = new NbtCompound();
                wrapper.set("", entry);
                result.add(wrapper);
            } else {
                result.add(entry);
            }
        }

        return result;
    }

    /**
     * 添字の値を取り出す
     *
     * @param index 添字
     * @return 値
     */
    public NbtTag get(int index) {
        checkIndex(index);

        // 記憶域が無いということは、全エントリがパレットの0番目
        if (storage == null) {
            return palette.get(0);
        }

        return palette.get(storage.get(index));
    }

    /**
     * 添字の値を書き換える
     * パレットに無ければ、複製して追加する
     *
     * @param index 添字
     * @param value 値
     * @throws SpringNbtException 添字が範囲外の場合と、記憶域のメモリを確保できない場合（INVALID_ARGUMENT）
     */
    public void set(int index, NbtTag value) {
        Objects.requireNonNull(value, "value");
        write(index, value, true);
    }

    /**
     * {@link #set}と同じだが、パレットに足すタグを複製しない
     * ライブラリの中で作ったばかりで、ほかから書き換えられないタグに使う
     */
    void setOwned(int index, NbtTag value) {
        write(index, value, false);
    }

    /**
     * {@link #set}と{@link #setOwned}の本体
     * copyWhenAddedがtrueなら、パレットに足すタグを複製する
     */
    private void write(int index, NbtTag value, boolean copyWhenAdded) {
        checkIndex(index);

        int paletteSize = palette.size();
        int paletteIndex = palette.indexOf(value);

        // パレットに無ければ末尾へ足す
        if (paletteIndex < 0) {
            NbtTag added = value;

            // 呼び出し側があとで書き換えても中身が変わらないようにする
            if (copyWhenAdded) {
                added = value.copy();
            }

            palette.add(added);
            paletteIndex = paletteSize;
        }

        // 記憶域が無く、書き込む値も0番目なら何もしなくてよい
        if (storage == null && paletteIndex == 0) {
            return;
        }

        try {
            ensureStorage();

            // 指す添字が変わらなければ、中身は変わらない
            if (storage.get(index) == paletteIndex) {
                return;
            }

            ownData();
        } catch (SpringNbtException error) {
            // 記憶域を用意できなければ、足した要素も取り消す
            palette.subList(paletteSize, palette.size()).clear();
            throw error;
        }

        storage.set(index, paletteIndex);
        modified = true;
    }

    /**
     * 全エントリを1つの値で埋める
     * パレットもその1要素だけにする
     * 値がパレットに無ければ、複製して持つ
     *
     * @param value 値
     */
    public void fill(NbtTag value) {
        Objects.requireNonNull(value, "value");

        // パレットがその値1つだけなら、中身は変わらない
        if (palette.size() != 1 || !palette.get(0).equals(value)) {
            modified = true;
        }

        int found = palette.indexOf(value);
        NbtTag entry;
        // パレットにある値は持っている要素を使い、新しく足すときだけ複製する
        if (found < 0) {
            entry = value.copy();
        } else {
            entry = palette.get(found);
        }

        palette.clear();
        palette.add(entry);
        storage = null;
    }

    /**
     * どのエントリからも参照されていないパレット要素を取り除き、添字を振り直す
     *
     * <p>大量の{@code set}を行う用途で遅くならないよう、明示的に呼んだときだけ実行する
     */
    public void compact() {
        if (storage == null) {
            return;
        }

        boolean[] usedEntries = new boolean[palette.size()];

        // どのパレット要素が実際に使われているかを数える
        for (int index = 0; index < entryCount; index++) {
            usedEntries[storage.get(index)] = true;
        }

        List<NbtTag> compacted = new ArrayList<>();
        int[] remap = new int[palette.size()];

        // 使われている要素だけを詰め直し、新しい添字を割り当てる
        for (int old = 0; old < palette.size(); old++) {
            if (!usedEntries[old]) {
                remap[old] = -1;
                continue;
            }

            remap[old] = compacted.size();
            compacted.add(palette.get(old));
        }

        if (compacted.size() == palette.size()) {
            return;
        }

        int newBits = Math.max(minBits, ceilLog2(compacted.size()));
        BitStorage rebuilt = BitStorage.create(newBits, entryCount, spanning);

        // 新しい添字へ置き換えながら詰め直す
        for (int index = 0; index < entryCount; index++) {
            rebuilt.set(index, remap[storage.get(index)]);
        }

        palette.clear();
        palette.addAll(compacted);
        modified = true;

        if (compacted.size() == 1) {
            // 1要素になったら記憶域を捨てる
            storage = null;
        } else {
            storage = rebuilt;
            sharesData = false;
        }
    }

    /** 記憶域の配列をほかと共有していれば複製する */
    private void ownData() {
        // 共有している配列は書き換えない
        if (sharesData && storage != null) {
            storage = storage.copy();
            sharesData = false;
        }
    }

    /** 現在のパレット長に合うビット幅の記憶域を用意する */
    private void ensureStorage() {
        int required = Math.max(minBits, ceilLog2(palette.size()));

        if (storage == null) {
            // これまで単一値だったので、全エントリが0番目のまま始まる
            storage = BitStorage.create(required, entryCount, spanning);
            sharesData = false;
            return;
        }

        if (storage.bitsPerEntry() >= required) {
            return;
        }

        // パレットが増えてビット幅が足りなくなったら、全体を詰め直す
        storage = storage.resize(required);
        sharesData = false;
    }

    /** set / fill / compactで中身が変わったか */
    boolean isModified() {
        return modified;
    }

    /** 変更の印を下ろす */
    void clearModified() {
        modified = false;
    }

    private void checkIndex(int index) {
        if (index < 0 || index >= entryCount) {
            throw SpringNbtException.invalidArgument(
                    "添字が範囲外: " + index + " (0.." + (entryCount - 1) + ")");
        }
    }

    /**
     * {@code count}個の値を表すのに必要な最小ビット数
     * 1なら0
     *
     * @param count 値の個数
     * @return ビット数
     */
    public static int ceilLog2(int count) {
        int bits = 0;

        // 1を超える分だけシフトして数える
        // countが2の30乗を超えても終わるよう、longでシフトする
        while ((1L << bits) < count) {
            bits += 1;
        }

        return bits;
    }
}
