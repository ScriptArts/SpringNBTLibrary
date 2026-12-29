using SpringNBTLibrary.Nbt;

namespace SpringNBTLibrary.World;

/// <summary>
/// チャンクをY方向に16ブロックずつ区切った16×16×16の立方体
/// </summary>
/// <remarks>
/// <para>
/// <c>BlockLight</c> / <c>SkyLight</c>などの解釈していないキーは元のNBTに残り、
/// 書き戻しでそのまま出力される
/// </para>
/// </remarks>
public sealed class ChunkSection
{
    private readonly NbtCompound raw;

    /// <summary>
    /// ブロックの持ち方
    /// 書き戻すときに読んだときと同じキーへ書くため、覚えておく
    /// </summary>
    private BlockStorage blockStorage = BlockStorage.Container;

    /// <summary>
    /// パレット付きコンテナを読んだときのキーの並び
    /// 書き戻しで同じ並びにするため、コンテナのキーごとに覚えておく
    /// </summary>
    private readonly Dictionary<string, List<string>> containerKeys = new Dictionary<string, List<string>>();

    private ChunkSection(NbtCompound raw, int y)
    {
        this.raw = raw;
        Y = y;
    }

    /// <summary>セクションのY位置
    /// オーバーワールドは-5..20</summary>
    public int Y { get; }

    /// <summary>ブロック状態
    /// 持たないセクション（光源専用）ではnull</summary>
    public PalettedContainer? BlockStates { get; private set; }

    /// <summary>バイオーム
    /// 持たないセクションではnull</summary>
    public PalettedContainer? Biomes { get; private set; }

    /// <summary>ブロック状態を持つか</summary>
    public bool HasBlockStates => BlockStates is not null;

    /// <summary>バイオームを持つか</summary>
    public bool HasBiomes => Biomes is not null;

    /// <summary>元のNBT
    /// 解釈していないキーもここに残っている</summary>
    public NbtCompound Raw => raw;

    /// <summary>
    /// NBTからセクションを読む
    /// 1.18から26.3までの形式（<c>block_states</c>と、4×4×4単位の<c>biomes</c>）として読む
    /// 26.4以降のセクションは<see cref="Chunk.FromNbt"/>で読む
    /// </summary>
    public static ChunkSection FromNbt(NbtCompound nbt, ChunkReadOptions options)
    {
        ArgumentNullException.ThrowIfNull(nbt);
        ArgumentNullException.ThrowIfNull(options);
        return FromContainers(nbt, options, Chunk.BiomesPerSection);
    }

    /// <summary><c>block_states</c>と<c>biomes</c>を持つセクションを読む</summary>
    private static ChunkSection FromContainers(NbtCompound nbt, ChunkReadOptions options, int biomeCount)
    {
        ChunkSection section = new ChunkSection(nbt, nbt.GetByte("Y"));

        NbtCompound? blockStates = nbt.OptCompound("block_states");

        // 光源専用のセクションはblock_statesを持たない
        if (blockStates is not null)
        {
            section.BlockStates = PalettedContainer.FromChunkNbt(
                blockStates, Chunk.BlocksPerSection, 4, options.LenientBitStorage);
            section.containerKeys["block_states"] = blockStates.Keys.ToList();
        }

        NbtCompound? biomes = nbt.OptCompound("biomes");

        // 光源だけを持つセクションにはバイオームが無い
        if (biomes is not null)
        {
            section.Biomes = PalettedContainer.FromChunkNbt(
                biomes, biomeCount, 1, options.LenientBitStorage);
            section.containerKeys["biomes"] = biomes.Keys.ToList();
        }

        return section;
    }

    /// <summary>世代の持ち方に従ってNBTからセクションを読む</summary>
    internal static ChunkSection FromNbtForFormat(
        NbtCompound nbt, ChunkReadOptions options, ChunkFormat format)
    {
        // 1.18以降の形式は、バイオームのエントリ数だけが世代で違う
        if (format.BlockStorage == BlockStorage.Container)
        {
            return FromContainers(nbt, options, Chunk.BiomeEntryCount(format));
        }

        ChunkSection section = new ChunkSection(nbt, nbt.GetByte("Y"));
        section.blockStorage = format.BlockStorage;
        NbtList? palette = nbt.OptList("Palette");
        long[]? blockStates = nbt.OptLongArray("BlockStates");

        // Minecraftも両方がそろったセクションだけを読むので、
        // 片方しか無いセクション（光源だけを持つものなど）はブロックを持たない
        if (palette is null || blockStates is null)
        {
            return section;
        }

        List<NbtTag> entries = new List<NbtTag>(palette.Count);

        // 書き戻すときにCompoundのリストとして書くので、要素の型をここで確かめる
        foreach (NbtTag entry in palette)
        {
            // Compound以外の要素は1.17までの形式に無い
            if (entry is not NbtCompound)
            {
                throw SpringNbtException.UnexpectedTagType(
                    $"Paletteの要素がcompoundでない: {entry.Type.AsString()}");
            }

            entries.Add(entry);
        }

        // BlockStatesはパレットが1要素でも必ず書かれる
        section.BlockStates = PalettedContainer.FromParts(
            entries, blockStates, Chunk.BlocksPerSection, 4,
            format.SpanningBitStorage, true, options.LenientBitStorage);
        return section;
    }

    /// <summary>NBTへ書き戻す
    /// 解釈していないキーはそのまま残る
    /// 戻り値は元のNBTと何も共有しない複製</summary>
    public NbtCompound ToNbt() => (NbtCompound)BuildNbt().Copy();

    /// <summary>解釈した部分を元のNBTへ書き戻し、そのNBTを返す</summary>
    internal NbtCompound BuildNbt()
    {
        // 1.17までの形式は、セクションの直下のPaletteとBlockStatesへ書き戻す
        if (BlockStates is not null && blockStorage == BlockStorage.SectionPalette)
        {
            (List<NbtTag> palette, long[]? data) = BlockStates.ToParts();
            NbtList paletteTag = new NbtList(TagType.Compound);

            // 要素は読んだときのまま並べる
            foreach (NbtTag entry in palette)
            {
                paletteTag.Add(entry);
            }

            // 既存のキーへ書くので、キーの並びは読んだときのまま残る
            raw.SetLongArray("BlockStates", data!);
            raw.Set("Palette", paletteTag);
            return raw;
        }

        // 解釈したコンテナだけを書き戻す
        // 持たないキーは元のまま残す
        if (BlockStates is not null)
        {
            WriteContainer(raw, "block_states", BlockStates.ToNbtShared(), ReadKeys("block_states"));
        }

        // 解釈したコンテナだけを書き戻す
        // 持たないキーは元のまま残す
        if (Biomes is not null)
        {
            WriteContainer(raw, "biomes", Biomes.ToNbtShared(), ReadKeys("biomes"));
        }

        return raw;
    }

    /// <summary>コンテナを読んだときのキーの並び
    /// 読んでいなければnull</summary>
    private List<string>? ReadKeys(string key)
    {
        // 読んだコンテナのキーだけを返す
        if (containerKeys.TryGetValue(key, out List<string>? keys))
        {
            return keys;
        }

        return null;
    }

    /// <summary>
    /// パレット付きコンテナを、読んだときのキーの並びを保ってセクションへ書き戻す
    /// </summary>
    /// <remarks>
    /// 読んだときにあったキーはその並びで置き、要らなくなった<c>data</c>は落とす
    /// 読んだときに無かった<c>data</c>を足すときだけ、ライブラリの並び（<c>data</c>、<c>palette</c>の順）を先に置く
    /// どちらの場合も、読んだときにあったほかのキーは残す
    /// 並びは読んだときのキーで決めるので、何度書き戻しても同じ結果になる
    /// </remarks>
    private static void WriteContainer(
        NbtCompound section, string key, NbtCompound written, List<string>? readKeys)
    {
        NbtCompound? current = section.OptCompound(key);

        // 読んだときにコンテナが無ければ、書き出した形をそのまま置く
        if (current is null || readKeys is null)
        {
            section.Set(key, written);
            return;
        }

        List<string> order = new List<string>();
        // 読んだときに無かったdataを足すときだけ、ライブラリの並びを先に置く
        if (written.ContainsKey("data") && !readKeys.Contains("data"))
        {
            order.AddRange(written.Keys);
        }

        // 読んだときの並びで、残すキーを後ろに続ける
        foreach (string name in readKeys)
        {
            // 先に並べたキーは二度入れない
            if (order.Contains(name))
            {
                continue;
            }

            // 要らなくなったdataは落とす
            if (name == "data" && !written.ContainsKey("data"))
            {
                continue;
            }

            order.Add(name);
        }

        NbtCompound result = new NbtCompound();

        // 書き出した形にあるキーはその値で、ほかのキーは元の値で並べる
        foreach (string name in order)
        {
            // コンテナの中身は書き出した形の値にする
            if (written.ContainsKey(name))
            {
                result.Set(name, written.Get(name));
            }
            else
            {
                result.Set(name, current.Get(name));
            }
        }

        section.Set(key, result);
    }

    /// <summary>使われていないパレット要素を取り除く</summary>
    public void Compact()
    {
        // 持っているコンテナだけを掃除する
        if (BlockStates is not null)
        {
            BlockStates.Compact();
        }

        // 持っているコンテナだけを掃除する
        if (Biomes is not null)
        {
            Biomes.Compact();
        }
    }

    /// <summary>持っているコンテナのどれかが書き換えられたか</summary>
    internal bool IsModified
    {
        get
        {
            // ブロックのコンテナの印を見る
            if (BlockStates is not null && BlockStates.IsModified)
            {
                return true;
            }

            return Biomes is not null && Biomes.IsModified;
        }
    }

    /// <summary>コンテナの変更の印を下ろす</summary>
    internal void ClearModified()
    {
        // 持っているコンテナだけが印を持つ
        if (BlockStates is not null)
        {
            BlockStates.ClearModified();
        }

        // 持っているコンテナだけが印を持つ
        if (Biomes is not null)
        {
            Biomes.ClearModified();
        }
    }
}
