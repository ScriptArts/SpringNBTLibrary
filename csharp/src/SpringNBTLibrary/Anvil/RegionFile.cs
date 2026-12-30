using System.Buffers.Binary;
using System.Globalization;
using System.IO.Compression;
using SpringNBTLibrary.Nbt;

namespace SpringNBTLibrary.Anvil;

/// <summary>リージョンファイルを開くときの動作</summary>
public enum RegionFileMode
{
    /// <summary>読み取り専用
    /// 書き込み系の操作はエラーになる（<c>Flush</c>は何もしない）</summary>
    ReadOnly,

    /// <summary>読み書き
    /// ファイルが無ければ空のリージョンとして扱う</summary>
    ReadWrite,
}

/// <summary>
/// Anvilのリージョンファイル (<c>r.X.Z.mca</c>)
/// 32×32チャンクを格納する
/// </summary>
/// <remarks>
/// <para>
/// ファイル全体をメモリに読み込んで扱う
/// 実データのリージョンは数MB程度で、この方が「触っていないチャンクのバイト配置をそのまま保つ」ことを保証しやすい
/// 開いて何も変えずに<see cref="Flush"/>すると、バイト単位で元と同じファイルになる
/// ただし空のファイルは、8KiBのヘッダだけのファイルになる
/// </para>
/// <para>
/// 書き込みと削除は<see cref="Flush"/>までメモリに置く
/// 書き出すファイルは一時ファイルに書いてから置き換えるので、途中で失敗しても元のファイルが残る
/// </para>
/// </remarks>
public sealed class RegionFile : IDisposable
{
    /// <summary>セクタ長</summary>
    public const int SectorSize = 4096;

    /// <summary>ロケーションテーブルとタイムスタンプテーブルが占めるセクタ数</summary>
    private const int HeaderSectors = 2;

    /// <summary>1リージョンに入るチャンク数</summary>
    private const int ChunkCount = 1024;

    /// <summary>1チャンクが確保できるセクタ数の上限（長さフィールドがu8のため）</summary>
    private const int MaxSectors = 255;

    /// <summary>リージョン内に収められるペイロードの上限
    /// 超えると外部ファイルへ退避する</summary>
    private const int MaxInlinePayload = (MaxSectors * SectorSize) - 5;

    private readonly string path;
    private readonly string directory;
    private readonly RegionFileMode mode;
    private readonly int[] offsets = new int[ChunkCount];
    private readonly int[] sectorCounts = new int[ChunkCount];
    private readonly int[] timestamps = new int[ChunkCount];

    private byte[] data;
    private bool dirty;
    private bool closed;

    // 開いたときにファイルがまだ無かったか
    // 無ければ、変更が無くても書き出すときに作る
    private bool missingOnDisk;

    /// <summary>ファイルがまだ無く、変更も無いか
    /// このまま書き出すと、チャンクの無いファイルができる</summary>
    internal bool IsUnchangedMissing => missingOnDisk && !dirty;

    /// <summary>最後の書き出しに失敗したままか
    /// <see cref="RegionFolder"/>は、こういうリージョンを閉じる順を後回しにする</summary>
    internal bool FlushFailed { get; private set; }

    // まだ書き出していない.mccの変更
    // 添字ごとに、書く内容か、削除を表すnullを持つ
    private readonly SortedDictionary<int, byte[]?> pendingExternal = new SortedDictionary<int, byte[]?>();

    private RegionFile(string path, RegionFileMode mode, RegionPos position, byte[] data)
    {
        this.path = path;
        this.mode = mode;
        this.data = data;

        string? parent = Path.GetDirectoryName(path);
        // パスが階層を含まない場合、.mccの置き場としてカレントディレクトリを使う
        if (string.IsNullOrEmpty(parent))
        {
            this.directory = ".";
        }
        else
        {
            this.directory = parent;
        }

        RegionX = position.X;
        RegionZ = position.Z;
        ParseHeader();
    }

    /// <summary>このリージョンのX座標</summary>
    public int RegionX { get; }

    /// <summary>このリージョンのZ座標</summary>
    public int RegionZ { get; }

    /// <summary>
    /// リージョンファイルを開く
    /// </summary>
    /// <param name="path">
    /// <c>r.X.Z.mca</c>という名前のファイル
    /// 座標はファイル名から読み取る
    /// </param>
    /// <param name="mode">読み取り専用か読み書きか</param>
    /// <exception cref="SpringNbtException">
    /// ファイル名から座標を読み取れない、または読み込みに失敗した場合
    /// </exception>
    public static RegionFile Open(string path, RegionFileMode mode = RegionFileMode.ReadOnly)
    {
        ArgumentNullException.ThrowIfNull(path);

        RegionPos? position = RegionPos.FromFileName(Path.GetFileName(path));

        if (position is null)
        {
            throw SpringNbtException.InvalidArgument(
                $"リージョンファイル名として解釈できない: {Path.GetFileName(path)}");
        }

        byte[] raw;

        bool exists = RegionFiles.Exists(path);

        // 既にあるファイルは読み込み、無ければ空のヘッダだけを組み立てる
        if (exists)
        {
            RegionFiles.EnsureRegular(path);

            try
            {
                raw = File.ReadAllBytes(path);
            }
            catch (IOException error)
            {
                throw new SpringNbtException(ErrorCode.Io, $"ファイルを読めない: {path}", error);
            }
            catch (UnauthorizedAccessException error)
            {
                throw new SpringNbtException(ErrorCode.Io, $"ファイルを読めない: {path}", error);
            }
        }
        else if (mode == RegionFileMode.ReadWrite)
        {
            // 読み書きモードなら、存在しないファイルは空のリージョンとして扱う
            raw = new byte[HeaderSectors * SectorSize];
        }
        else
        {
            throw new SpringNbtException(ErrorCode.Io, $"ファイルが存在しない: {path}");
        }

        RegionFile opened = new RegionFile(path, mode, position.Value, raw);
        opened.missingOnDisk = !exists;
        return opened;
    }

    /// <summary>ヘッダを解析し、ロケーションとタイムスタンプを取り込む</summary>
    private void ParseHeader()
    {
        // 空ファイルは「チャンクが1つも無いリージョン」として受け入れる
        if (data.Length == 0)
        {
            data = new byte[HeaderSectors * SectorSize];
            return;
        }

        if (data.Length < HeaderSectors * SectorSize)
        {
            throw SpringNbtException.Malformed(
                $"ヘッダが足りない: {data.Length} バイト（最低 {HeaderSectors * SectorSize} バイト必要）");
        }

        int fileLength = data.Length;

        // 最後のチャンクのデータの直後でファイルが終わり、長さが4096の倍数になっていないことがある
        // 足りない分をゼロで埋め、ほかのファイルと同じようにセクタ単位で扱う
        if (fileLength % SectorSize != 0)
        {
            Array.Resize(ref data, fileLength + (SectorSize - (fileLength % SectorSize)));
        }

        int totalSectors = data.Length / SectorSize;
        Dictionary<int, int> sectorOwner = new Dictionary<int, int>();

        // ロケーションテーブルの1024エントリを順に取り込む
        for (int index = 0; index < ChunkCount; index++)
        {
            uint entry = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(index * 4, 4));
            int offset = (int)(entry >> 8);
            int count = (int)(entry & 0xFF);

            timestamps[index] = BinaryPrimitives.ReadInt32BigEndian(
                data.AsSpan((SectorSize + (index * 4)), 4));

            if (offset == 0 && count == 0)
            {
                continue;
            }

            if (offset < HeaderSectors)
            {
                throw SpringNbtException.Malformed(
                    $"チャンク {index} のオフセットがヘッダ領域を指している: {offset}");
            }

            if (count == 0)
            {
                throw SpringNbtException.Malformed(
                    $"チャンク {index} のセクタ数が 0 なのにオフセットが設定されている");
            }

            if (offset + count > totalSectors)
            {
                throw SpringNbtException.Malformed(
                    $"チャンク {index} の割り当てがファイル外へはみ出している");
            }

            // ゼロで埋めた部分まで割り当てが続くチャンクは、データが元のファイルの中で終わっていなければならない
            if ((long)(offset + count) * SectorSize > fileLength)
            {
                EnsureDataWithinFile(index, offset * SectorSize, fileLength);
            }

            // 同じセクタを2つのチャンクが指していたら、どちらかがおかしくなっている
            for (int sector = offset; sector < offset + count; sector++)
            {
                if (sectorOwner.TryGetValue(sector, out int owner))
                {
                    throw SpringNbtException.Malformed(
                        $"セクタ {sector} がチャンク {owner} とチャンク {index} で重複している");
                }

                sectorOwner[sector] = index;
            }

            offsets[index] = offset;
            sectorCounts[index] = count;
        }
    }

    /// <summary>チャンクのデータ（長さの4バイトを含む）が元のファイルの中で終わっているかを確かめる</summary>
    private void EnsureDataWithinFile(int index, int start, int fileLength)
    {
        // 長さの4バイトを読み切れなければ、データの終わりが分からない
        if (start + 4 > fileLength)
        {
            throw SpringNbtException.Malformed($"チャンク{index}のデータがファイルの終わりで切れている");
        }

        int length = BinaryPrimitives.ReadInt32BigEndian(data.AsSpan(start, 4));

        // 埋めたゼロをデータとして読まないよう、元のファイルの長さと比べる
        if ((long)start + 4 + length > fileLength)
        {
            throw SpringNbtException.Malformed($"チャンク{index}のデータがファイルの終わりで切れている");
        }
    }

    /// <summary>指定した座標がこのリージョンの担当範囲にあるか確認し、添字を返す</summary>
    private int IndexOf(int chunkX, int chunkZ)
    {
        ChunkPos position = new ChunkPos(chunkX, chunkZ);
        RegionPos region = position.Region;

        if (region.X != RegionX || region.Z != RegionZ)
        {
            throw SpringNbtException.InvalidArgument(string.Create(
                CultureInfo.InvariantCulture,
                $"チャンク ({chunkX}, {chunkZ}) はリージョン ({RegionX}, {RegionZ}) の担当外"));
        }

        return position.Index;
    }

    private void EnsureWritable()
    {
        if (mode == RegionFileMode.ReadOnly)
        {
            throw SpringNbtException.InvalidArgument("読み取り専用で開いたリージョンには書き込めない");
        }
    }

    private void EnsureOpen()
    {
        if (closed)
        {
            throw SpringNbtException.InvalidArgument("既に閉じられたリージョンファイル");
        }
    }

    /// <summary>チャンクが存在するか</summary>
    public bool HasChunk(int chunkX, int chunkZ)
    {
        EnsureOpen();
        return sectorCounts[IndexOf(chunkX, chunkZ)] > 0;
    }

    /// <summary>存在するチャンクの座標を、ロケーションテーブルの並び順で列挙する</summary>
    /// <remarks>座標がintに収まらないチャンクは、どのメソッドでも指せないので含めない</remarks>
    public IEnumerable<ChunkPos> ChunkPositions()
    {
        EnsureOpen();

        // 1リージョンは32の倍数から始まる32チャンクなので、チャンク座標がintに収まるかはリージョンごとに決まる
        if (RegionX < int.MinValue / 32 || RegionX > int.MaxValue / 32
            || RegionZ < int.MinValue / 32 || RegionZ > int.MaxValue / 32)
        {
            yield break;
        }

        // 添字の昇順に走査する（localZが外、localXが内）
        for (int index = 0; index < ChunkCount; index++)
        {
            if (sectorCounts[index] == 0)
            {
                continue;
            }

            int localX = index % 32;
            int localZ = index / 32;
            yield return new ChunkPos((RegionX * 32) + localX, (RegionZ * 32) + localZ);
        }
    }

    /// <summary>チャンクの最終更新時刻（Unix秒）
    /// タイムスタンプテーブルの値をそのまま返すため、チャンクが無くても0とは限らない</summary>
    public int Timestamp(int chunkX, int chunkZ)
    {
        EnsureOpen();
        return timestamps[IndexOf(chunkX, chunkZ)];
    }

    /// <summary>チャンクの最終更新時刻を設定する</summary>
    public void SetTimestamp(int chunkX, int chunkZ, int value)
    {
        EnsureOpen();
        EnsureWritable();
        timestamps[IndexOf(chunkX, chunkZ)] = value;
        dirty = true;
    }

    /// <summary>
    /// チャンクを圧縮されたまま取り出す
    /// 存在しなければnull
    /// </summary>
    /// <exception cref="SpringNbtException">格納内容がおかしくなっている場合</exception>
    public RawChunk? ReadChunkRaw(int chunkX, int chunkZ)
    {
        EnsureOpen();
        return ReadRawAt(IndexOf(chunkX, chunkZ));
    }

    /// <summary>ロケーションテーブルの添字でチャンクを圧縮されたまま取り出す
    /// 存在しなければnull</summary>
    /// <remarks>チャンク座標がintに収まらないリージョンでも使える</remarks>
    private RawChunk? ReadRawAt(int index)
    {
        if (sectorCounts[index] == 0)
        {
            return null;
        }

        (long chunkX, long chunkZ) = ChunkCoordinates(index);
        int start = offsets[index] * SectorSize;
        int length = BinaryPrimitives.ReadInt32BigEndian(data.AsSpan(start, 4));
        int schemeByte = data[start + 4];

        if (length < 1)
        {
            throw SpringNbtException.Malformed(
                string.Create(CultureInfo.InvariantCulture,
                    $"チャンク ({chunkX}, {chunkZ}) の length が不正: {length}"));
        }

        // 4を足すと桁あふれする値があるので、右辺から引いて比べる
        if (length > (sectorCounts[index] * SectorSize) - 4)
        {
            throw SpringNbtException.Malformed(
                string.Create(CultureInfo.InvariantCulture,
                    $"チャンク ({chunkX}, {chunkZ}) の length が確保セクタ数を超えている"));
        }

        bool external = (schemeByte & 0x80) != 0;
        ChunkCompression compression = ChunkCompressionExtensions.FromId(schemeByte & 0x7F);

        if (external)
        {
            // まだ書き出していない内容があれば、ディスクの.mccより先に使う
            if (pendingExternal.TryGetValue(index, out byte[]? pending) && pending is not null)
            {
                return new RawChunk(compression, (byte[])pending.Clone(), external: true);
            }

            // 最上位ビットが立っている場合、本体はc.X.Z.mccにある
            byte[] payload = ReadExternalFile(index);
            return new RawChunk(compression, payload, external: true);
        }

        byte[] body = data.AsSpan(start + 5, length - 1).ToArray();
        return new RawChunk(compression, body, external: false);
    }

    /// <summary>
    /// チャンクをNBTとして読む
    /// 存在しなければnull
    /// </summary>
    /// <exception cref="SpringNbtException">
    /// 対応していない圧縮方式、またはNBTとしておかしくなっている場合
    /// </exception>
    public NbtCompound? ReadChunk(int chunkX, int chunkZ)
    {
        RawChunk? raw = ReadChunkRaw(chunkX, chunkZ);

        if (raw is null)
        {
            return null;
        }

        byte[] plain = ChunkCodec.Decompress(raw);
        NbtReadOptions options = new NbtReadOptions { Compression = Nbt.Compression.None };
        return NbtIo.ReadBytes(plain, options).Tag;
    }

    /// <summary>チャンクをNBTとして書き込む
    /// 圧縮方式はZlib</summary>
    public void WriteChunk(int chunkX, int chunkZ, NbtCompound tag)
    {
        WriteChunk(chunkX, chunkZ, tag, ChunkCompression.Zlib);
    }

    /// <summary>チャンクをNBTとして、圧縮方式を指定して書き込む</summary>
    public void WriteChunk(int chunkX, int chunkZ, NbtCompound tag, ChunkCompression compression)
    {
        ArgumentNullException.ThrowIfNull(tag);

        NbtWriteOptions options = new NbtWriteOptions { Compression = Nbt.Compression.None };
        byte[] plain = NbtIo.WriteBytes(new NamedTag(string.Empty, tag), options);
        WriteChunkRaw(chunkX, chunkZ, new RawChunk(compression, ChunkCodec.Compress(plain, compression)));
    }

    /// <summary>圧縮済みのチャンクをそのまま書き込む</summary>
    public void WriteChunkRaw(int chunkX, int chunkZ, RawChunk raw)
    {
        ArgumentNullException.ThrowIfNull(raw);
        EnsureOpen();
        EnsureWritable();

        int index = IndexOf(chunkX, chunkZ);
        bool useExternal = raw.Data.Length > MaxInlinePayload;

        byte[] payload;
        int schemeByte;

        if (useExternal)
        {
            // 255セクタ（約1MiB）に収まらないチャンクは外部ファイルへ退避し、リージョンには目印だけ残す
            payload = Array.Empty<byte>();
            schemeByte = (int)raw.Compression | 0x80;
        }
        else
        {
            payload = raw.Data;
            schemeByte = (int)raw.Compression;
        }

        int totalLength = 4 + 1 + payload.Length;
        int needed = (totalLength + SectorSize - 1) / SectorSize;

        if (needed > MaxSectors)
        {
            throw SpringNbtException.InvalidArgument(
                $"チャンクが大きすぎる: {needed} セクタ（上限 {MaxSectors}）");
        }

        int start = AllocateSectors(index, needed);

        // 確保した領域をゼロで埋めてから書く（前の内容を残さないため）
        data.AsSpan(start * SectorSize, needed * SectorSize).Clear();

        int position = start * SectorSize;
        BinaryPrimitives.WriteInt32BigEndian(data.AsSpan(position, 4), 1 + payload.Length);
        data[position + 4] = (byte)schemeByte;
        payload.CopyTo(data.AsSpan(position + 5));

        // .mccは書き出すまで触らない
        // 内部に収まる場合は、残っている.mccを書き出すときに消す
        if (useExternal)
        {
            pendingExternal[index] = (byte[])raw.Data.Clone();
        }
        else
        {
            pendingExternal[index] = null;
        }

        offsets[index] = start;
        sectorCounts[index] = needed;
        timestamps[index] = (int)DateTimeOffset.UtcNow.ToUnixTimeSeconds();
        dirty = true;
    }

    /// <summary>チャンクを削除する
    /// 削除できたらtrue</summary>
    public bool DeleteChunk(int chunkX, int chunkZ)
    {
        EnsureOpen();
        EnsureWritable();

        int index = IndexOf(chunkX, chunkZ);

        if (sectorCounts[index] == 0)
        {
            return false;
        }

        pendingExternal[index] = null;
        offsets[index] = 0;
        sectorCounts[index] = 0;
        timestamps[index] = 0;
        dirty = true;
        return true;
    }

    /// <summary>
    /// 必要なセクタ数を確保し、開始セクタ番号を返す
    /// </summary>
    /// <remarks>
    /// 既存の割り当てがちょうど同じ大きさなら、その場所をそのまま使う
    /// そうでなければ先頭から空き領域を探し、無ければ末尾へ追加する
    /// </remarks>
    private int AllocateSectors(int index, int needed)
    {
        // 大きさが変わらないなら動かさない
        // 触っていないチャンクの配置を保つため
        if (sectorCounts[index] == needed)
        {
            return offsets[index];
        }

        bool[] used = BuildSectorUsage(index);
        int totalSectors = data.Length / SectorSize;
        int run = 0;

        // 先頭から連続した空き領域を探す
        for (int sector = HeaderSectors; sector < totalSectors; sector++)
        {
            // 使用中のセクタに当たったら、空きの連続はそこで途切れる
            if (used[sector])
            {
                run = 0;
                continue;
            }

            run += 1;

            if (run == needed)
            {
                return sector - needed + 1;
            }
        }

        // 見つからなければ末尾へ追加する
        // 末尾の空きは再利用できる
        int start = totalSectors - run;
        int requiredSectors = start + needed;
        Array.Resize(ref data, requiredSectors * SectorSize);
        return start;
    }

    /// <summary>
    /// セクタの使用状況を作る
    /// <paramref name="ignoreIndex"/>のチャンクは空きとして扱う
    /// </summary>
    private bool[] BuildSectorUsage(int ignoreIndex)
    {
        int totalSectors = data.Length / SectorSize;
        bool[] used = new bool[totalSectors];

        // ヘッダの2セクタは常に使用中
        for (int sector = 0; sector < HeaderSectors && sector < totalSectors; sector++)
        {
            used[sector] = true;
        }

        // 他のチャンクが占めているセクタに印を付ける
        for (int other = 0; other < ChunkCount; other++)
        {
            if (other == ignoreIndex || sectorCounts[other] == 0)
            {
                continue;
            }

            // 他のチャンクが占めるセクタに印を付ける
            for (int sector = offsets[other]; sector < offsets[other] + sectorCounts[other]; sector++)
            {
                // ファイル長を超える位置は既に検証で弾いているが、念のため範囲を確かめる
                if (sector < totalSectors)
                {
                    used[sector] = true;
                }
            }
        }

        return used;
    }

    /// <summary>
    /// 全チャンクを隙間なく詰め直す
    /// 断片化したファイルを縮めたいときに使う
    /// </summary>
    public void Optimize()
    {
        EnsureOpen();
        EnsureWritable();

        List<(int Index, RawChunk Raw)> chunks = new List<(int, RawChunk)>();

        // 先に全チャンクを取り出してから、新しい配置で書き直す
        for (int index = 0; index < ChunkCount; index++)
        {
            if (sectorCounts[index] == 0)
            {
                continue;
            }

            // チャンク座標がintに収まらないリージョンもあるので、添字で読む
            RawChunk? raw = ReadRawAt(index);

            // 存在するチャンクだけを集める
            if (raw is not null)
            {
                chunks.Add((index, raw));
            }
        }

        int[] savedTimestamps = (int[])timestamps.Clone();
        data = new byte[HeaderSectors * SectorSize];
        Array.Clear(offsets);
        Array.Clear(sectorCounts);

        int nextSector = HeaderSectors;

        // 添字の昇順に、先頭から詰めて配置する
        foreach ((int index, RawChunk raw) in chunks)
        {
            byte[] payload;
            int schemeByte;

            // 外部ファイルへ退避したチャンクは、本体を持たず印だけを書く
            if (raw.External)
            {
                payload = Array.Empty<byte>();
                schemeByte = (int)raw.Compression | 0x80;
            }
            else
            {
                payload = raw.Data;
                schemeByte = (int)raw.Compression;
            }

            int needed = (4 + 1 + payload.Length + SectorSize - 1) / SectorSize;
            Array.Resize(ref data, (nextSector + needed) * SectorSize);

            int position = nextSector * SectorSize;
            BinaryPrimitives.WriteInt32BigEndian(data.AsSpan(position, 4), 1 + payload.Length);
            data[position + 4] = (byte)schemeByte;
            payload.CopyTo(data.AsSpan(position + 5));

            offsets[index] = nextSector;
            sectorCounts[index] = needed;
            nextSector += needed;
        }

        Array.Copy(savedTimestamps, timestamps, ChunkCount);
        dirty = true;
    }

    /// <summary>変更をファイルへ書き出す</summary>
    /// <remarks>
    /// <para>開いてから変更が無く、ファイルが既にあれば何もしない</para>
    /// <para>
    /// 新しい内容は一時ファイルに書いて同期してから、<c>.mcc</c>、<c>.mca</c>の順に置き換える
    /// 置いたフォルダを同期してから、要らない<c>.mcc</c>を消す
    /// </para>
    /// </remarks>
    /// <exception cref="SpringNbtException">
    /// 書き出せない場合（<see cref="ErrorCode.Io"/>）
    /// 変更はメモリに残るので、もう一度呼べば書き出せる
    /// </exception>
    public void Flush()
    {
        EnsureOpen();

        if (mode == RegionFileMode.ReadOnly)
        {
            return;
        }

        // 変更が無く、ファイルも既にあるなら書き出さない
        // 読んだだけのリージョンを書き直すと、長さが4096の倍数でないファイルの末尾が埋まってしまう
        if (!dirty && !missingOnDisk)
        {
            return;
        }

        WriteHeader();
        bool saved = false;

        try
        {
            // 読み書きで開いたフォルダがまだ無ければ、書き出す前に作る
            EnsureDirectory();
            Save();
            saved = true;
        }
        // ファイルの大きさの上限を超えた書き込みは、ArgumentOutOfRangeExceptionになる
        catch (Exception error) when (error is IOException || error is UnauthorizedAccessException
                                      || error is ArgumentOutOfRangeException)
        {
            throw new SpringNbtException(ErrorCode.Io, $"ファイルへ書けない: {path}", error);
        }
        finally
        {
            // 書き出せたかどうかを覚えておく
            FlushFailed = !saved;
        }

        pendingExternal.Clear();
        dirty = false;
        missingOnDisk = false;
    }

    /// <summary><c>.mcc</c>と<c>.mca</c>を置き換えてフォルダを同期してから、要らない<c>.mcc</c>を消す</summary>
    private void Save()
    {
        List<(string Path, byte[] Data)> writes = new List<(string, byte[])>();
        List<string> removals = new List<string>();

        // 何かを変える前に、置き換えるファイルと消すファイルをすべて調べる
        foreach ((int index, byte[]? payload) in pendingExternal)
        {
            string external = ExternalPath(index);

            // 削除する.mccは場所を調べて覚えておく
            if (payload is null)
            {
                RegionFiles.EnsureRemovable(external);
                removals.Add(external);
                continue;
            }

            string target = RegionFiles.ResolveLink(external);
            RegionFiles.EnsureReplaceable(target);
            writes.Add((target, payload));
        }

        string regionTarget = RegionFiles.ResolveLink(path);
        RegionFiles.EnsureReplaceable(regionTarget);
        // .mccを先に置き換え、.mcaを最後にする
        writes.Add((regionTarget, data));
        RegionFiles.Replace(writes);

        // 新しい.mcaから参照されなくなった.mccを消す
        foreach (string external in removals)
        {
            RegionFiles.Remove(external);
        }
    }

    /// <summary>現在の内容をバイト列として組み立てる
    /// ファイルには書かない</summary>
    public byte[] ToBytes()
    {
        EnsureOpen();
        WriteHeader();
        return (byte[])data.Clone();
    }

    /// <summary>ロケーションテーブルとタイムスタンプテーブルを先頭2セクタへ書き戻す</summary>
    private void WriteHeader()
    {
        // ロケーションテーブルとタイムスタンプテーブルを、添字順に組み立て直す
        for (int index = 0; index < ChunkCount; index++)
        {
            uint entry = ((uint)offsets[index] << 8) | (uint)sectorCounts[index];
            BinaryPrimitives.WriteUInt32BigEndian(data.AsSpan(index * 4, 4), entry);
            BinaryPrimitives.WriteInt32BigEndian(
                data.AsSpan(SectorSize + (index * 4), 4), timestamps[index]);
        }
    }

    /// <summary>変更があれば書き出してから閉じる</summary>
    public void Close()
    {
        if (closed)
        {
            return;
        }

        // 読み書きで開いていて変更があるなら、閉じる前に書き出す
        if (dirty && mode == RegionFileMode.ReadWrite)
        {
            Flush();
        }

        closed = true;
    }

    /// <inheritdoc/>
    public void Dispose() => Close();

    /// <summary>変更の無いリージョンを初めて変える前に、ファイルを置き換えられるかと、置き換え先のフォルダに一時ファイルを作れるかを確かめる</summary>
    /// <remarks>書けないリージョンが変更を持ったまま溜まると、<see cref="RegionFolder"/>がほかのリージョンを開けなくなる</remarks>
    /// <exception cref="SpringNbtException">置き換えられない場合（<see cref="ErrorCode.Io"/>）</exception>
    internal void EnsureChangeable()
    {
        // 既に変更のあるリージョンは調べ直さず、読み取り専用は書き込みの側で弾く
        if (dirty || mode == RegionFileMode.ReadOnly)
        {
            return;
        }

        try
        {
            // リンクなら、実際に置き換える先を調べる
            string target = RegionFiles.ResolveLink(path);
            RegionFiles.EnsureReplaceable(target);
            // ファイルが置き換えられても、フォルダに一時ファイルを作れなければ書き出せない
            RegionFiles.EnsureTemporaryCreatable(target);
        }
        catch (Exception error) when (error is IOException || error is UnauthorizedAccessException)
        {
            throw new SpringNbtException(ErrorCode.Io, $"ファイルを置き換えられない: {path}", error);
        }
    }

    /// <summary>チャンクが1つでもあるか
    /// 閉じたあとでも調べられる</summary>
    internal bool HasAnyChunk => Array.Exists(sectorCounts, count => count > 0);

    // -- 外部ファイル (.mcc) ------------------------------------------------

    /// <summary>ロケーションテーブルの添字が指すチャンクの座標</summary>
    /// <remarks>リージョンの座標によってはintに収まらないので、longで計算する</remarks>
    private (long X, long Z) ChunkCoordinates(int index) =>
        (((long)RegionX * 32) + (index % 32), ((long)RegionZ * 32) + (index / 32));

    private string ExternalPath(int index)
    {
        (long chunkX, long chunkZ) = ChunkCoordinates(index);
        return Path.Combine(directory, string.Create(CultureInfo.InvariantCulture, $"c.{chunkX}.{chunkZ}.mcc"));
    }

    private byte[] ReadExternalFile(int index)
    {
        string external = ExternalPath(index);
        RegionFiles.EnsureRegular(external);

        try
        {
            return File.ReadAllBytes(external);
        }
        catch (Exception error) when (error is FileNotFoundException || error is DirectoryNotFoundException)
        {
            throw new SpringNbtException(
                ErrorCode.MalformedData, $"外部チャンクファイルが無い: {external}", error);
        }
        catch (Exception error) when (error is IOException || error is UnauthorizedAccessException)
        {
            throw new SpringNbtException(ErrorCode.Io, $"外部チャンクファイルを読めない: {external}", error);
        }
    }

    /// <summary>
    /// ファイルを置くディレクトリが無ければ作る
    /// </summary>
    /// <remarks>
    /// 読むだけの操作で空のディレクトリができないよう、書き出す直前にだけ呼ぶ
    /// </remarks>
    private void EnsureDirectory()
    {
        try
        {
            RegionFiles.CreateDirectory(directory);
        }
        catch (IOException error)
        {
            throw new SpringNbtException(ErrorCode.Io, $"ディレクトリを作れない: {directory}", error);
        }
        catch (UnauthorizedAccessException error)
        {
            throw new SpringNbtException(ErrorCode.Io, $"ディレクトリを作れない: {directory}", error);
        }
    }
}

/// <summary>チャンクのペイロードを圧縮方式IDに従って展開・圧縮する</summary>
internal static class ChunkCodec
{
    /// <summary>リージョンのチャンク1つを展開した大きさの上限</summary>
    internal const long MaxDecompressedSize = 1L << 30;

    /// <summary>圧縮済みペイロードを展開する
    /// 展開した大きさが<see cref="MaxDecompressedSize"/>を超えたら打ち切る</summary>
    internal static byte[] Decompress(RawChunk raw) => Decompress(raw, MaxDecompressedSize);

    /// <summary>上限を指定して、圧縮済みペイロードを展開する</summary>
    /// <exception cref="SpringNbtException">展開した大きさが<paramref name="maxSize"/>を超える場合（<see cref="ErrorCode.LimitExceeded"/>）</exception>
    internal static byte[] Decompress(RawChunk raw, long maxSize)
    {
        switch (raw.Compression)
        {
            case ChunkCompression.None:
                return raw.Data;
            // gzipとzlibはNBTの読み込みと同じ決まりで展開する
            case ChunkCompression.Gzip:
                return Decompression.Decompress(raw.Data, gzip: true, maxSize);
            case ChunkCompression.Zlib:
                return Decompression.Decompress(raw.Data, gzip: false, maxSize);
            case ChunkCompression.Lz4:
                return Lz4.Decompress(raw.Data, maxSize);
            default:
                throw SpringNbtException.UnsupportedFeature(
                    "カスタム圧縮のチャンクは扱えない。生バイトAPI (ReadChunkRaw) を使うこと");
        }
    }

    /// <summary>ペイロードを指定の方式で圧縮する</summary>
    internal static byte[] Compress(byte[] plain, ChunkCompression compression)
    {
        if (compression == ChunkCompression.None)
        {
            return plain;
        }

        if (compression != ChunkCompression.Gzip && compression != ChunkCompression.Zlib)
        {
            throw SpringNbtException.UnsupportedFeature(
                $"この圧縮方式では書き込めない: {compression.AsString()}");
        }

        using MemoryStream destination = new MemoryStream();

        // usingを閉じてフッタを書かせてからToArrayする必要がある
        using (Stream encoder = CreateEncoder(destination, compression))
        {
            encoder.Write(plain, 0, plain.Length);
        }

        return destination.ToArray();
    }

    private static Stream CreateEncoder(Stream destination, ChunkCompression compression)
    {
        if (compression == ChunkCompression.Gzip)
        {
            return new GZipStream(destination, CompressionLevel.Optimal, leaveOpen: true);
        }

        return new ZLibStream(destination, CompressionLevel.Optimal, leaveOpen: true);
    }
}
