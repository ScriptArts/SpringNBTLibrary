/**
 * ブロックの絶対座標と、その範囲
 */

import { ChunkPos } from "../anvil/index.js";
import { SpringNbtError } from "../errors.js";

/** 64bit符号付き整数の最大値 */
const INT64_MAX = 9223372036854775807n;

/**
 * 座標がi32に収まる整数か確かめる
 *
 * @internal
 */
export function checkCoordinates(x: number, y: number, z: number): void {
  // i32へ直して値が変わるのは、小数、非数、範囲外の値
  // そのまま計算すると、別のブロックを指してしまう
  if ((x | 0) !== x || (y | 0) !== y || (z | 0) !== z) {
    throw SpringNbtError.invalidArgument(`座標はi32に収まる整数でなければならない: (${x}, ${y}, ${z})`);
  }
}

/** ブロックの絶対座標 */
export class BlockPos {
  constructor(
    readonly x: number,
    readonly y: number,
    readonly z: number,
  ) {
    checkCoordinates(x, y, z);
  }

  /**
   * この座標を含むチャンクの座標
   * 算術右シフトなので負の座標でも正しく求まる
   */
  get chunkPos(): ChunkPos {
    return new ChunkPos(this.x >> 4, this.z >> 4);
  }

  /** チャンク内でのX位置 (0..15) */
  get localX(): number {
    return this.x & 15;
  }

  /** チャンク内でのZ位置 (0..15) */
  get localZ(): number {
    return this.z & 15;
  }

  /** 各軸へずらした座標を返す */
  offset(dx: number, dy: number, dz: number): BlockPos {
    checkCoordinates(dx, dy, dz);
    return new BlockPos(this.x + dx, this.y + dy, this.z + dz);
  }

  /** 同じ座標か */
  equals(other: unknown): boolean {
    return (
      other instanceof BlockPos && other.x === this.x && other.y === this.y && other.z === this.z
    );
  }

  /** `(x, y, z)`の形の文字列にする */
  toString(): string {
    return `(${this.x}, ${this.y}, ${this.z})`;
  }
}

/**
 * ブロック座標の直方体の範囲
 *
 * 両端を含む
 * `Cuboid.of(0, 0, 0, 0, 0, 0)`は1ブロック
 *
 * 範囲内のブロックを順に処理したいときに使う
 */
export class Cuboid {
  readonly minX: number;
  readonly minY: number;
  readonly minZ: number;
  readonly maxX: number;
  readonly maxY: number;
  readonly maxZ: number;

  /**
   * 両端の座標から作る
   * 大小の順序は問わない
   * 内部で小さいほうを最小に揃える
   */
  constructor(first: BlockPos, second: BlockPos) {
    this.minX = Math.min(first.x, second.x);
    this.minY = Math.min(first.y, second.y);
    this.minZ = Math.min(first.z, second.z);
    this.maxX = Math.max(first.x, second.x);
    this.maxY = Math.max(first.y, second.y);
    this.maxZ = Math.max(first.z, second.z);
  }

  /** 両端の座標から作る */
  static of(x1: number, y1: number, z1: number, x2: number, y2: number, z2: number): Cuboid {
    return new Cuboid(new BlockPos(x1, y1, z1), new BlockPos(x2, y2, z2));
  }

  /** X方向の長さ */
  get sizeX(): number {
    return this.maxX - this.minX + 1;
  }

  /** Y方向の長さ */
  get sizeY(): number {
    return this.maxY - this.minY + 1;
  }

  /** Z方向の長さ */
  get sizeZ(): number {
    return this.maxZ - this.minZ + 1;
  }

  /**
   * 含まれるブロックの個数
   *
   * @throws SpringNbtError 個数が64bit整数に収まらない場合（INVALID_ARGUMENT）
   */
  get volume(): number {
    const exact = BigInt(this.sizeX) * BigInt(this.sizeY) * BigInt(this.sizeZ);

    // ほかの言語の64bit整数に合わせる
    if (exact > INT64_MAX) {
      throw SpringNbtError.invalidArgument(`体積が64bit整数に収まらない: ${exact}`);
    }

    return Number(exact);
  }

  /** その座標が範囲に含まれるか */
  contains(x: number, y: number, z: number): boolean {
    checkCoordinates(x, y, z);
    return (
      x >= this.minX &&
      x <= this.maxX &&
      y >= this.minY &&
      y <= this.maxY &&
      z >= this.minZ &&
      z <= this.maxZ
    );
  }

  /**
   * 範囲内の座標を順に返す
   * 並びはY、Z、Xの順で、Xがいちばん内側で動く
   */
  *positions(): IterableIterator<BlockPos> {
    // Xがいちばん内側で動くので、同じチャンクの並びを続けて扱える
    for (let y = this.minY; y <= this.maxY; y++) {
      for (let z = this.minZ; z <= this.maxZ; z++) {
        for (let x = this.minX; x <= this.maxX; x++) {
          yield new BlockPos(x, y, z);
        }
      }
    }
  }

  /** 同じ範囲か */
  equals(other: unknown): boolean {
    return (
      other instanceof Cuboid &&
      other.minX === this.minX &&
      other.minY === this.minY &&
      other.minZ === this.minZ &&
      other.maxX === this.maxX &&
      other.maxY === this.maxY &&
      other.maxZ === this.maxZ
    );
  }

  /** 両端を並べた文字列にする */
  toString(): string {
    return `(${this.minX}, ${this.minY}, ${this.minZ})-(${this.maxX}, ${this.maxY}, ${this.maxZ})`;
  }
}
