package io.github.scriptarts.springnbt.world;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.anvil.ChunkPos;
import java.util.ArrayList;
import java.util.List;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;

/**
 * ブロック座標と範囲
 */
class BlockPosTest {

    @Test
    @DisplayName("チャンク座標とチャンク内位置を求められる")
    void resolvesChunkAndLocalCoordinates() {
        BlockPos pos = new BlockPos(100, 64, -200);

        // 算術右シフトなので負の座標でも正しく求まる
        assertEquals(new ChunkPos(6, -13), pos.chunkPos());
        assertEquals(4, pos.localX());
        assertEquals(8, pos.localZ());
    }

    @Test
    @DisplayName("各軸へずらせる")
    void offsetsEachAxis() {
        BlockPos moved = new BlockPos(1, 2, 3).offset(10, -20, 30);

        assertEquals(new BlockPos(11, -18, 33), moved);
        assertFalse(moved.equals(new BlockPos(11, -18, 34)));
    }

    @Test
    @DisplayName("ずらした結果がintに収まらなければINVALID_ARGUMENT")
    void offsetBeyondTheIntRangeIsRejected() {
        BlockPos high = new BlockPos(Integer.MAX_VALUE, Integer.MAX_VALUE, Integer.MAX_VALUE);
        BlockPos low = new BlockPos(Integer.MIN_VALUE, Integer.MIN_VALUE, Integer.MIN_VALUE);

        // 軸ごとに、上と下の両方の端を超える
        for (int axis = 0; axis < 3; axis++) {
            int[] step = new int[3];
            step[axis] = 1;
            assertInvalid(() -> high.offset(step[0], step[1], step[2]));
            step[axis] = -1;
            assertInvalid(() -> low.offset(step[0], step[1], step[2]));
        }

        // 端ちょうどまではずらせる
        assertEquals(high, new BlockPos(0, 0, 0).offset(Integer.MAX_VALUE, Integer.MAX_VALUE, Integer.MAX_VALUE));
        assertEquals(low, new BlockPos(-1, -1, -1).offset(-Integer.MAX_VALUE, -Integer.MAX_VALUE, -Integer.MAX_VALUE));
    }

    private static void assertInvalid(Runnable action) {
        SpringNbtException error = assertThrows(SpringNbtException.class, action::run);
        assertEquals(ErrorCode.INVALID_ARGUMENT, error.code());
    }

    @Test
    @DisplayName("両端の順序は問わない")
    void normalizesTheOrderOfTheTwoCorners() {
        Cuboid box = Cuboid.of(10, 20, 30, 0, 5, 15);

        assertEquals(0, box.minX());
        assertEquals(10, box.maxX());
        assertEquals(11, box.sizeX());
        assertEquals(16, box.sizeY());
        assertEquals(16, box.sizeZ());
    }

    @Test
    @DisplayName("範囲の内側だけを含む")
    void containsOnlyThePositionsInside() {
        Cuboid box = Cuboid.of(0, 0, 0, 1, 1, 1);

        assertTrue(box.contains(0, 0, 0));
        assertTrue(box.contains(1, 1, 1));
        assertFalse(box.contains(2, 0, 0));
        assertFalse(box.contains(0, -1, 0));
    }

    @Test
    @DisplayName("範囲内の座標をすべて返す")
    void walksEveryPositionInside() {
        Cuboid box = Cuboid.of(0, 0, 0, 1, 2, 3);
        List<BlockPos> positions = new ArrayList<>();

        // 範囲内の座標を順に集める
        for (BlockPos pos : box.positions()) {
            positions.add(pos);
        }

        assertEquals(box.volume(), positions.size());
        assertEquals(2 * 3 * 4, positions.size());

        // 並びはY、Z、Xの順で、Xがいちばん内側で動く
        assertEquals(new BlockPos(0, 0, 0), positions.get(0));
        assertEquals(new BlockPos(1, 0, 0), positions.get(1));
        assertEquals(new BlockPos(0, 0, 1), positions.get(2));
        assertEquals(new BlockPos(1, 2, 3), positions.get(positions.size() - 1));
    }

    @Test
    @DisplayName("1ブロックの範囲は体積 1")
    void oneBlockBoxHasVolumeOne() {
        Cuboid box = Cuboid.of(5, 5, 5, 5, 5, 5);
        assertEquals(1, box.volume());

        int count = 0;

        // 1つだけ返ることを数えて確かめる
        for (BlockPos pos : box.positions()) {
            count++;
        }

        assertEquals(1, count);
    }
}
