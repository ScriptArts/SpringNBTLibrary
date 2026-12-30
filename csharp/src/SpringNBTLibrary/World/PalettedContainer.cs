using SpringNBTLibrary.Nbt;

namespace SpringNBTLibrary.World;

/// <summary>
/// パレットとビットストレージの組
/// セクション内のブロック状態やバイオームを格納する
/// </summary>
/// <remarks>
/// <para>
/// パレットの要素は**生の<see cref="NbtTag"/>のまま**持つ
/// こうすると、触っていないブロックについてはMinecraftが書き出したときの
/// プロパティの並び順まで含めてそのまま書き戻せる
/// </para>
/// <para>
/// 26.3からは、ブロックのパレットに文字列とCompoundが混ざる
/// Minecraftはこうした異種リストをCompoundのリストとして保存し、Compoundでない要素を<c>{"": &lt;値&gt;}</c>で包む
/// 読むときにこの包みを外して持ち、書くときに要素の型を見て包み直す
/// </para>
/// </remarks>
public sealed class PalettedContainer
{
    private readonly List<NbtTag> palette = new List<NbtTag>();
    private readonly bool spanning;
    private readonly bool alwaysHasData;
    private BitStorage? storage;

    /// <summary>記憶域の配列をNBTなどと共有しているか
    /// 共有している間は、書き換える前に複製する</summary>
    private bool sharesData;

    private PalettedContainer(int entryCount, int minBits, bool spanning, bool alwaysHasData)
    {
        BitStorage.CheckBits(minBits);
        BitStorage.CheckEntryCount(entryCount);
        EntryCount = entryCount;
        MinBits = minBits;
        this.spanning = spanning;
        this.alwaysHasData = alwaysHasData;
    }

    /// <summary>エントリ数
    /// ブロックと26.4以降のバイオームなら4096、26.3までのバイオームなら64</summary>
    public int EntryCount { get; }

    /// <summary>ビット幅の下限
    /// ブロックなら4、バイオームなら1</summary>
    public int MinBits { get; }

    /// <summary><c>Set</c> / <c>Fill</c> / <c>Compact</c>で中身が変わったか</summary>
    internal bool IsModified { get; private set; }

    /// <summary>変更の印を下ろす</summary>
    internal void ClearModified() => IsModified = false;

    /// <summary>パレット
    /// 読み取り専用
    /// 要素はコンテナが持つタグそのものなので、書き換えないこと</summary>
    public IReadOnlyList<NbtTag> Palette => palette;

    /// <summary>現在のビット幅
    /// パレットが1要素なら0（記憶域を持たない）</summary>
    public int BitsPerEntry
    {
        get
        {
            if (storage is null)
            {
                return 0;
            }

            return storage.BitsPerEntry;
        }
    }

    /// <summary>
    /// 単一の値で埋めたコンテナを作る
    /// 値は複製して持つ
    /// </summary>
    /// <exception cref="SpringNbtException">
    /// <paramref name="minBits"/>が1〜31の外の場合と、<paramref name="entryCount"/>が負の場合（<see cref="ErrorCode.InvalidArgument"/>）
    /// </exception>
    public static PalettedContainer Filled(NbtTag value, int entryCount, int minBits)
    {
        ArgumentNullException.ThrowIfNull(value);
        PalettedContainer result = new PalettedContainer(entryCount, minBits, false, false);
        result.palette.Add(value.Copy());
        return result;
    }

    /// <summary>
    /// NBTから読み込む
    /// パレットの要素とdataの配列は複製して持つので、渡したNBTとは何も共有しない
    /// </summary>
    /// <exception cref="SpringNbtException">
    /// <paramref name="minBits"/>が1〜31の外の場合、<paramref name="entryCount"/>が負の場合、
    /// メモリを確保できない場合（<see cref="ErrorCode.InvalidArgument"/>）、
    /// パレットが空、dataの長さが合わない、添字がパレット範囲外のいずれか（<see cref="ErrorCode.MalformedData"/>）
    /// </exception>
    public static PalettedContainer FromNbt(
        NbtCompound nbt, int entryCount, int minBits, bool lenientBitStorage = false)
    {
        PalettedContainer result = FromChunkNbt(nbt, entryCount, minBits, lenientBitStorage);

        // 渡されたNBTの配列やパレットの要素を後から書き換えられても変わらないよう、複製して持つ
        result.OwnData();

        // パレットの要素を1つずつ複製に置き換える
        for (int index = 0; index < result.palette.Count; index++)
        {
            result.palette[index] = result.palette[index].Copy();
        }

        return result;
    }

    /// <summary>
    /// チャンクの読み込みで使う<see cref="FromNbt"/>
    /// 読み込みを速くするため、パレットの要素はチャンクのNBTと共有し、dataの配列も書き換えるまで共有する
    /// </summary>
    internal static PalettedContainer FromChunkNbt(
        NbtCompound nbt, int entryCount, int minBits, bool lenientBitStorage)
    {
        ArgumentNullException.ThrowIfNull(nbt);
        // 引数の誤りは、NBTの中身より先に知らせる
        BitStorage.CheckBits(minBits);
        BitStorage.CheckEntryCount(entryCount);
        NbtList? paletteTag = nbt.OptList("palette");

        if (paletteTag is null || paletteTag.Count == 0)
        {
            throw SpringNbtException.Malformed("palette が無いか空");
        }

        // パレットの要素は生のNbtTagのまま持つ
        // 並び順まで元どおりに書き戻すため
        // 異種リストの包みだけは外しておき、書くときに包み直す
        List<NbtTag> entries = new List<NbtTag>();

        // 包みを外しながら、パレットの要素を順に集める
        foreach (NbtTag entry in paletteTag)
        {
            entries.Add(UnwrapListElement(entry));
        }

        return FromParts(entries, nbt.OptLongArray("data"), entryCount, minBits, false, false, lenientBitStorage);
    }

    /// <summary>
    /// パレットとdataから作る
    /// 1.13から1.15までの詰め方や、dataが必ず書かれる形式を読むための入口
    /// </summary>
    /// <param name="palette">パレットの要素（異種リストの包みは外してあること）</param>
    /// <param name="data">packedな配列（無ければnull）</param>
    /// <param name="entryCount">エントリ数</param>
    /// <param name="minBits">ビット幅の下限</param>
    /// <param name="spanning">64bitの境目をまたいで詰めるか</param>
    /// <param name="alwaysHasData">パレットが1要素でもdataを書く形式か</param>
    /// <param name="lenientBitStorage">dataの長さが合わないとき、長さからビット幅を逆算して読むか</param>
    internal static PalettedContainer FromParts(
        IReadOnlyList<NbtTag> palette, long[]? data, int entryCount, int minBits,
        bool spanning, bool alwaysHasData, bool lenientBitStorage)
    {
        ArgumentNullException.ThrowIfNull(palette);

        if (palette.Count == 0)
        {
            throw SpringNbtException.Malformed("palette が無いか空");
        }

        PalettedContainer result = new PalettedContainer(entryCount, minBits, spanning, alwaysHasData);
        result.palette.AddRange(palette);

        if (data is null)
        {
            // dataが必ず書かれる形式で無いなら、壊れたデータとして扱う
            // 書き戻しで元に無いdataを作ってしまわないため
            if (alwaysHasData)
            {
                throw SpringNbtException.Malformed("dataが必ず書かれる形式なのにdataが無い");
            }

            // パレットが1要素ならdataは無くてよい
            if (result.palette.Count != 1)
            {
                throw SpringNbtException.Malformed(
                    $"palette が {result.palette.Count} 要素なのに data が無い");
            }

            return result;
        }

        int bits = Math.Max(minBits, CeilLog2(result.palette.Count));

        // 寛容モードで長さが合わなければ、幅を逆算して本来の幅へ詰め直す
        if (lenientBitStorage && data.Length != BitStorage.LongCount(bits, entryCount, spanning))
        {
            result.storage = RecoverStorage(data, bits, entryCount, spanning, result.palette.Count);
            return result;
        }

        // 渡された配列は、書き換える前に複製する
        result.storage = BitStorage.FromLongs(data, bits, entryCount, false, spanning);
        result.sharesData = true;

        // 取り出した添字がパレットの範囲に収まっているか確かめる
        // エラーを出さずに0番目で代替すると、おかしくなったデータをそうと分からない形で書き戻してしまう
        for (int index = 0; index < entryCount; index++)
        {
            int value = result.storage.Get(index);

            if (value >= result.palette.Count)
            {
                throw SpringNbtException.Malformed(
                    $"添字 {index} の値 {value} がパレット（{result.palette.Count} 要素）の範囲外");
            }
        }

        return result;
    }

    /// <summary>
    /// 長さの合わないdataを読み、本来の幅へ詰め直した記憶域を返す
    /// </summary>
    /// <remarks>
    /// 長さに合う幅のうち、パレットの長さを表せて、すべての添字がパレットに収まるものを探す
    /// そのような幅が2つ以上あっても、どれで読んでも中身が同じなら読む
    /// </remarks>
    /// <exception cref="SpringNbtException">
    /// そのような幅が無いか、幅によって中身が変わる場合（<see cref="ErrorCode.MalformedData"/>）
    /// </exception>
    private static BitStorage RecoverStorage(
        long[] data, int bits, int entryCount, bool spanning, int paletteLength)
    {
        List<BitStorage> found = new List<BitStorage>();

        // 長さに合う幅を順に試す
        foreach (int candidate in BitStorage.WidthsForLength(data.Length, entryCount, spanning))
        {
            // パレットの添字を表しきれない幅は対象外
            if ((1L << candidate) < paletteLength)
            {
                continue;
            }

            BitStorage storage = BitStorage.FromLongs(data, candidate, entryCount, false, spanning);

            // すべての添字がパレットに収まる幅だけを残す
            if (Enumerable.Range(0, entryCount).All(index => storage.Get(index) < paletteLength))
            {
                found.Add(storage);
            }
        }

        // 幅によって中身が変わると値を取り違えうるので、読まない
        if (found.Count == 0 || !BitStorage.HaveSameContent(found))
        {
            throw SpringNbtException.Malformed(
                $"dataの長さ{data.Length}に合うビット幅が無いか、幅によって中身が変わる（候補{found.Count}個、パレット{paletteLength}要素）");
        }

        return found[0].Resize(bits);
    }

    /// <summary>
    /// パレットとdataに分けて返す
    /// パレットの要素は異種リストの包みを掛けないまま返す
    /// dataは、パレットが1要素なら（<c>alwaysHasData</c>でない限り）null
    /// </summary>
    internal (List<NbtTag> Palette, long[]? Data) ToParts()
    {
        List<NbtTag> entries = new List<NbtTag>(palette);

        // パレットが2要素以上なら、記憶域をそのまま返す
        if (storage is not null && palette.Count > 1)
        {
            // 配列を渡すので、次に書き換える前に複製する
            sharesData = true;
            return (entries, storage.ToLongs());
        }

        // 1要素でもdataを書く形式なら、記憶域が無くてもゼロで埋めた配列を作る
        if (alwaysHasData)
        {
            int bits = Math.Max(MinBits, CeilLog2(palette.Count));
            BitStorage zeroed = BitStorage.Create(bits, EntryCount, spanning);
            return (entries, zeroed.ToLongs());
        }

        return (entries, null);
    }

    /// <summary>NBTへ変換する</summary>
    /// <remarks>パレットの要素とdataの配列は複製して返すので、コンテナとは何も共有しない</remarks>
    public NbtCompound ToNbt() => BuildNbt(true);

    /// <summary>パレットの要素とdataの配列を複製せずにNBTへ変換する
    /// チャンクの書き戻しで使う</summary>
    internal NbtCompound ToNbtShared() => BuildNbt(false);

    private NbtCompound BuildNbt(bool detached)
    {
        NbtCompound result = new NbtCompound();

        // パレットの要素は読んだときのまま書き出す
        // 型が混ざっていれば、Minecraftと同じく包んでCompoundのリストにする
        NbtList paletteTag = PaletteToList(palette);
        // 呼び出し側へ返すときは、要素を共有しない
        if (detached)
        {
            paletteTag = (NbtList)paletteTag.Copy();
        }

        // パレットが1要素ならdataは書かない
        // Minecraftと同じ振る舞い
        if (storage is not null && palette.Count > 1)
        {
            long[] data = storage.ToLongs();

            // 呼び出し側へ返すときは、記憶域の配列を共有しない
            // 複製せずに渡すときは、次に書き換える前に複製する
            if (detached)
            {
                data = (long[])data.Clone();
            }
            else
            {
                sharesData = true;
            }

            result.Set("data", new NbtLongArray(data));
        }

        result.Set("palette", paletteTag);
        return result;
    }

    /// <summary>異種リストの包みを外す
    /// 包みでなければそのまま返す</summary>
    internal static NbtTag UnwrapListElement(NbtTag tag)
    {
        if (IsListWrapper(tag))
        {
            return ((NbtCompound)tag).Get("");
        }

        return tag;
    }

    /// <summary>異種リストの要素を包むCompoundか
    /// 空のキー1つだけを持つものがそれに当たる（MinecraftのListTagと同じ判定）</summary>
    private static bool IsListWrapper(NbtTag tag)
    {
        if (tag is not NbtCompound compound)
        {
            return false;
        }

        return compound.Count == 1 && compound.ContainsKey("");
    }

    /// <summary>パレットの要素をリストへ詰める</summary>
    /// <remarks>
    /// 要素の型がすべて同じならその型のリストにする
    /// 1つでも違えば、Minecraftと同じくCompoundのリストにして、Compoundでない要素と包みに見える要素を包む
    /// </remarks>
    private static NbtList PaletteToList(List<NbtTag> entries)
    {
        TagType elementType = entries[0].Type;

        // 先頭と型の違う要素があるか調べる
        foreach (NbtTag entry in entries)
        {
            // 1つでも違えば、異種リストとしてCompoundのリストにする
            if (entry.Type != elementType)
            {
                elementType = TagType.Compound;
                break;
            }
        }

        NbtList result = new NbtList(elementType);

        // 要素を順にリストへ入れる
        foreach (NbtTag entry in entries)
        {
            // Compoundのリストでは、Compoundでない要素と包みに見える要素を包む
            if (elementType == TagType.Compound && (entry is not NbtCompound || IsListWrapper(entry)))
            {
                NbtCompound wrapper = new NbtCompound();
                wrapper.Set("", entry);
                result.Add(wrapper);
            }
            else
            {
                result.Add(entry);
            }
        }

        return result;
    }

    /// <summary>添字の値を取り出す</summary>
    /// <remarks>返すタグはコンテナが持つものそのものなので、書き換えないこと</remarks>
    public NbtTag Get(int index)
    {
        if (index < 0 || index >= EntryCount)
        {
            throw SpringNbtException.InvalidArgument($"添字が範囲外: {index} (0..{EntryCount - 1})");
        }

        // 記憶域が無いということは、全エントリがパレットの0番目
        if (storage is null)
        {
            return palette[0];
        }

        return palette[storage.Get(index)];
    }

    /// <summary>添字の値を書き換える
    /// パレットに無ければ、複製して追加する</summary>
    /// <exception cref="SpringNbtException">
    /// 添字が範囲外の場合と、記憶域のメモリを確保できない場合（<see cref="ErrorCode.InvalidArgument"/>）
    /// </exception>
    public void Set(int index, NbtTag value)
    {
        ArgumentNullException.ThrowIfNull(value);
        Put(index, value, copy: true);
    }

    /// <summary>ほかで使わないタグか、パレットの要素を渡す<see cref="Set"/>
    /// 追加するときも複製しない</summary>
    internal void SetOwned(int index, NbtTag value) => Put(index, value, copy: false);

    private void Put(int index, NbtTag value, bool copy)
    {
        if (index < 0 || index >= EntryCount)
        {
            throw SpringNbtException.InvalidArgument($"添字が範囲外: {index} (0..{EntryCount - 1})");
        }

        int paletteLength = palette.Count;
        int paletteIndex = IndexOf(value);

        // パレットに無い値は末尾へ追加する
        if (paletteIndex < 0)
        {
            NbtTag added = value;

            // 呼び出し側が持つタグは、あとで書き換えられても変わらないよう複製する
            if (copy)
            {
                added = value.Copy();
            }

            palette.Add(added);
            paletteIndex = paletteLength;
        }

        // 記憶域が無く、書き込む値も0番目なら何もしなくてよい
        if (storage is null && paletteIndex == 0)
        {
            return;
        }

        try
        {
            EnsureStorage();

            // 指す添字が変わらなければ、中身は変わらない
            if (storage!.Get(index) == paletteIndex)
            {
                return;
            }

            OwnData();
        }
        catch (SpringNbtException)
        {
            // 記憶域を用意できなければ、足した要素を取り除いて元のまま残す
            palette.RemoveRange(paletteLength, palette.Count - paletteLength);
            throw;
        }

        storage!.Set(index, paletteIndex);
        IsModified = true;
    }

    /// <summary>全エントリを1つの値で埋める
    /// パレットもその1要素だけにする
    /// パレットに無い値は複製して持つ</summary>
    public void Fill(NbtTag value)
    {
        ArgumentNullException.ThrowIfNull(value);

        // パレットがその値1つだけなら、中身は変わらない
        if (palette.Count != 1 || !palette[0].Equals(value))
        {
            IsModified = true;
        }

        int found = IndexOf(value);
        NbtTag kept;

        // パレットにある値はその要素を使い、無ければ複製する
        if (found >= 0)
        {
            kept = palette[found];
        }
        else
        {
            kept = value.Copy();
        }

        palette.Clear();
        palette.Add(kept);
        storage = null;
    }

    /// <summary>
    /// どのエントリからも参照されていないパレット要素を取り除き、添字を振り直す
    /// </summary>
    /// <remarks>
    /// 大量の<c>Set</c>を行う用途で遅くならないよう、明示的に呼んだときだけ実行する
    /// </remarks>
    public void Compact()
    {
        if (storage is null)
        {
            return;
        }

        bool[] usedEntries = new bool[palette.Count];

        // どのパレット要素が実際に使われているかを数える
        for (int index = 0; index < EntryCount; index++)
        {
            usedEntries[storage.Get(index)] = true;
        }

        List<NbtTag> compacted = new List<NbtTag>();
        int[] remap = new int[palette.Count];

        // 使われている要素だけを詰め直し、新しい添字を割り当てる
        for (int old = 0; old < palette.Count; old++)
        {
            // 参照されていない要素は捨てる
            if (!usedEntries[old])
            {
                remap[old] = -1;
                continue;
            }

            remap[old] = compacted.Count;
            compacted.Add(palette[old]);
        }

        if (compacted.Count == palette.Count)
        {
            return;
        }

        int newBits = Math.Max(MinBits, CeilLog2(compacted.Count));
        BitStorage rebuilt = BitStorage.Create(newBits, EntryCount, spanning);

        // 新しい添字へ置き換えながら詰め直す
        for (int index = 0; index < EntryCount; index++)
        {
            rebuilt.Set(index, remap[storage.Get(index)]);
        }

        palette.Clear();
        palette.AddRange(compacted);
        IsModified = true;

        if (compacted.Count == 1)
        {
            // 1要素になったら記憶域を捨てる
            storage = null;
        }
        else
        {
            storage = rebuilt;
            sharesData = false;
        }
    }

    /// <summary>パレット内の位置を返す
    /// 無ければ-1</summary>
    private int IndexOf(NbtTag value)
    {
        // パレットは高々4096要素なので線形探索で足りる
        for (int index = 0; index < palette.Count; index++)
        {
            if (palette[index].Equals(value))
            {
                return index;
            }
        }

        return -1;
    }

    /// <summary>記憶域の配列をほかと共有していれば複製する</summary>
    private void OwnData()
    {
        // 共有している配列は書き換えない
        if (sharesData && storage is not null)
        {
            storage = storage.Copy();
            sharesData = false;
        }
    }

    /// <summary>現在のパレット長に合うビット幅の記憶域を用意する</summary>
    private void EnsureStorage()
    {
        int required = Math.Max(MinBits, CeilLog2(palette.Count));

        if (storage is null)
        {
            // これまで単一値だったので、全エントリが0番目のまま始まる
            storage = BitStorage.Create(required, EntryCount, spanning);
            sharesData = false;
            return;
        }

        if (storage.BitsPerEntry >= required)
        {
            return;
        }

        // パレットが増えてビット幅が足りなくなったら、全体を詰め直す
        storage = storage.Resize(required);
        sharesData = false;
    }

    /// <summary><paramref name="count"/>個の値を表すのに必要な最小ビット数
    /// 1なら0</summary>
    public static int CeilLog2(int count)
    {
        int bits = 0;

        // 1を超える分だけシフトして数える
        // intでシフトすると2の30乗を超える個数で値が巡るので、longで比べる
        while ((1L << bits) < count)
        {
            bits += 1;
        }

        return bits;
    }
}
