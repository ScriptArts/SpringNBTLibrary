namespace SpringNBTLibrary.Anvil;

/// <summary>
/// リージョンファイルに格納されたままの、圧縮済みチャンクデータ
/// </summary>
/// <remarks>
/// <para>
/// 本ライブラリが解釈できない圧縮方式（カスタム方式）のチャンクでも、これなら取り出せる
/// バックアップや別ツールへの受け渡しに使う
/// </para>
/// </remarks>
public sealed class RawChunk
{
    /// <summary>圧縮方式と本体を指定して作る</summary>
    /// <exception cref="SpringNbtException">定義に無い圧縮方式の場合（<see cref="ErrorCode.InvalidArgument"/>）</exception>
    public RawChunk(ChunkCompression compression, byte[] data, bool external = false)
    {
        ArgumentNullException.ThrowIfNull(data);

        // 定義に無い方式のまま書き込むと、読めないチャンクになる
        if (!Enum.IsDefined(compression))
        {
            throw SpringNbtException.InvalidArgument($"未知の ChunkCompression: {(int)compression}");
        }

        Compression = compression;
        Data = data;
        External = external;
    }

    /// <summary>この本体に使われている圧縮方式</summary>
    public ChunkCompression Compression { get; }

    /// <summary>圧縮されたままの本体</summary>
    public byte[] Data { get; }

    /// <summary>
    /// 外部ファイル<c>c.X.Z.mcc</c>に格納されていたか
    /// </summary>
    /// <remarks>
    /// 書き込み時にこの値を指定する必要はない
    /// サイズに応じて<see cref="RegionFile"/>が自動的に判断する
    /// </remarks>
    public bool External { get; }

    /// <inheritdoc/>
    public override string ToString() =>
        $"RawChunk({Compression.AsString()}, {Data.Length} バイト, external={External})";
}
