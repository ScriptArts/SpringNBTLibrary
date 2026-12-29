package io.github.scriptarts.springnbt.world;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.anvil.ChunkPos;

/**
 * ブロックの絶対座標
 *
 * @param x X座標
 * @param y Y座標
 * @param z Z座標
 */
public record BlockPos(int x, int y, int z) {

    /**
     * この座標を含むチャンクの座標
     *
     * <p>算術右シフトなので負の座標でも正しく求まる
     *
     * @return チャンク座標
     */
    public ChunkPos chunkPos() {
        return new ChunkPos(x >> 4, z >> 4);
    }

    /**
     * チャンク内でのX位置 (0..15)
     *
     * @return 位置
     */
    public int localX() {
        return x & 15;
    }

    /**
     * チャンク内でのZ位置 (0..15)
     *
     * @return 位置
     */
    public int localZ() {
        return z & 15;
    }

    /**
     * 各軸へずらした座標を返す
     *
     * @param dx X方向のずれ
     * @param dy Y方向のずれ
     * @param dz Z方向のずれ
     * @return ずらした座標
     * @throws SpringNbtException ずらした座標がintに収まらない場合（INVALID_ARGUMENT）
     */
    public BlockPos offset(int dx, int dy, int dz) {
        try {
            return new BlockPos(Math.addExact(x, dx), Math.addExact(y, dy), Math.addExact(z, dz));
        } catch (ArithmeticException error) {
            // 桁あふれした座標は、離れた別のブロックを指す
            throw new SpringNbtException(ErrorCode.INVALID_ARGUMENT,
                    "ずらした座標がintに収まらない: " + this + "を(" + dx + ", " + dy + ", " + dz + ")ずらす", error);
        }
    }

    @Override
    public String toString() {
        return "(" + x + ", " + y + ", " + z + ")";
    }
}
