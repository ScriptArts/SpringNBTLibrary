using SpringNBTLibrary.Anvil;
using SpringNBTLibrary.World;

namespace SpringNBTLibrary.Tests;

/// <summary>
/// ブロック座標と範囲
/// </summary>
public class BlockPosTests
{
    [Fact]
    public void ResolvesChunkAndLocalCoordinates()
    {
        BlockPos pos = new BlockPos(100, 64, -200);

        // 算術右シフトなので負の座標でも正しく求まる
        Assert.Equal(new ChunkPos(6, -13), pos.ChunkPos);
        Assert.Equal(4, pos.LocalX);
        Assert.Equal(8, pos.LocalZ);
    }

    [Fact]
    public void OffsetsEachAxis()
    {
        BlockPos moved = new BlockPos(1, 2, 3).Offset(10, -20, 30);

        Assert.Equal(new BlockPos(11, -18, 33), moved);
        Assert.False(moved.Equals(new BlockPos(11, -18, 34)));
    }

    [Theory]
    [InlineData(int.MaxValue, 0, 0, 1, 0, 0)]
    [InlineData(0, int.MaxValue, 0, 0, 1, 0)]
    [InlineData(0, 0, int.MaxValue, 0, 0, 1)]
    [InlineData(int.MinValue, 0, 0, -1, 0, 0)]
    [InlineData(0, int.MinValue, 0, 0, -1, 0)]
    [InlineData(0, 0, -1, 0, 0, int.MinValue)]
    public void OffsetsOverflowingIntAreInvalid(int x, int y, int z, int dx, int dy, int dz)
    {
        // 収まらない結果は、丸めずにエラーにする
        SpringNbtException error = Assert.Throws<SpringNbtException>(() => new BlockPos(x, y, z).Offset(dx, dy, dz));
        Assert.Equal(ErrorCode.InvalidArgument, error.Code);
    }

    [Fact]
    public void OffsetsReachBothEndsOfInt()
    {
        BlockPos moved = new BlockPos(int.MaxValue - 1, int.MinValue + 1, -1).Offset(1, -1, int.MinValue + 1);

        Assert.Equal(new BlockPos(int.MaxValue, int.MinValue, int.MinValue), moved);
    }

    [Fact]
    public void NormalizesTheOrderOfTheTwoCorners()
    {
        // 両端の順序は問わない
        Cuboid box = Cuboid.Of(10, 20, 30, 0, 5, 15);

        Assert.Equal(0, box.MinX);
        Assert.Equal(10, box.MaxX);
        Assert.Equal(11, box.SizeX);
        Assert.Equal(16, box.SizeY);
        Assert.Equal(16, box.SizeZ);
    }

    [Fact]
    public void ContainsOnlyThePositionsInside()
    {
        Cuboid box = Cuboid.Of(0, 0, 0, 1, 1, 1);

        Assert.True(box.Contains(0, 0, 0));
        Assert.True(box.Contains(1, 1, 1));
        Assert.False(box.Contains(2, 0, 0));
        Assert.False(box.Contains(0, -1, 0));
    }

    [Fact]
    public void WalksEveryPositionInside()
    {
        Cuboid box = Cuboid.Of(0, 0, 0, 1, 2, 3);
        List<BlockPos> positions = box.Positions().ToList();

        Assert.Equal(box.Volume, positions.Count);
        Assert.Equal(2 * 3 * 4, positions.Count);

        // 並びはY、Z、Xの順で、Xがいちばん内側で動く
        Assert.Equal(new BlockPos(0, 0, 0), positions[0]);
        Assert.Equal(new BlockPos(1, 0, 0), positions[1]);
        Assert.Equal(new BlockPos(0, 0, 1), positions[2]);
        Assert.Equal(new BlockPos(1, 2, 3), positions[^1]);
    }

    [Fact]
    public void OneBlockBoxHasVolumeOne()
    {
        Cuboid box = Cuboid.Of(5, 5, 5, 5, 5, 5);

        Assert.Equal(1, box.Volume);
        Assert.Single(box.Positions());
    }
}
