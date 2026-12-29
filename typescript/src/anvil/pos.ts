/**
 * チャンクとリージョンの座標
 */

import { SpringNbtError } from "../errors.js";

/**
 * チャンクやリージョンの座標が、i32に収まる整数であることを確かめる
 *
 * 小数やi32の外の値はシフトやマスクで別の座標になるので、計算する前に弾く
 *
 * @internal
 */
export function ensureInt32Coordinates(x: number, z: number): void {
  // 座標を作るたびに呼ぶので、配列を作らずに1つずつ調べる
  ensureInt32(x);
  ensureInt32(z);
}

/** 座標の片方が、i32に収まる整数であることを確かめる */
function ensureInt32(value: number): void {
  // 整数でない値とi32の外の値を弾く
  if (!Number.isInteger(value) || value < -2147483648 || value > 2147483647) {
    throw SpringNbtError.invalidArgument(`座標がi32の整数でない: ${value}`);
  }
}

/**
 * リージョンの座標
 * 1リージョンは32×32チャンクを担当する
 */
export class RegionPos {
  /**
   * @throws {SpringNbtError} i32に収まる整数でない座標の場合（INVALID_ARGUMENT）
   */
  constructor(
    readonly x: number,
    readonly z: number,
  ) {
    // 小数やi32の外の値を持つ座標は作らせない
    ensureInt32Coordinates(x, z);
  }

  /** このリージョンのファイル名（`r.X.Z.mca`） */
  get fileName(): string {
    return `r.${this.x}.${this.z}.mca`;
  }

  /** 座標が等しいか */
  equals(other: RegionPos): boolean {
    return other.x === this.x && other.z === this.z;
  }

  /** マップの鍵として使える文字列 */
  get key(): string {
    return `${this.x},${this.z}`;
  }

  /**
   * `r.X.Z.mca`形式のファイル名から座標を得る
   * 解釈できなければundefined
   *
   * 読んだ座標から`fileName`で作り直した名前が、入力と同じものだけを受け付ける
   */
  static fromFileName(fileName: string): RegionPos | undefined {
    const parts = fileName.split(".");

    // "r" "<x>" "<z>" "mca"の4つに分かれるはず
    if (parts.length !== 4 || parts[0] !== "r" || parts[3] !== "mca") {
      return undefined;
    }

    // 整数として厳密に読めるものだけを受け付ける
    if (!/^-?\d+$/.test(parts[1]) || !/^-?\d+$/.test(parts[2])) {
      return undefined;
    }

    const x = Number.parseInt(parts[1], 10);
    const z = Number.parseInt(parts[2], 10);

    // i32に収まらない座標は受け付けない
    if (x < -2147483648 || x > 2147483647 || z < -2147483648 || z > 2147483647) {
      return undefined;
    }

    const position = new RegionPos(x, z);

    // 007や-0のような別の書き方は受け付けない
    if (position.fileName !== fileName) {
      return undefined;
    }

    return position;
  }

  /**
   * 人が読むための表現
   * 中身の形式は決めていない
   */
  toString(): string {
    return `RegionPos(${this.x}, ${this.z})`;
  }
}

/** チャンクの絶対座標 */
export class ChunkPos {
  /**
   * @throws {SpringNbtError} i32に収まる整数でない座標の場合（INVALID_ARGUMENT）
   */
  constructor(
    readonly x: number,
    readonly z: number,
  ) {
    // 小数やi32の外の値を持つ座標は作らせない
    ensureInt32Coordinates(x, z);
  }

  /**
   * このチャンクを含むリージョンの座標
   *
   * 算術右シフトなので負の座標でも正しく求まる
   */
  get region(): RegionPos {
    return new RegionPos(this.x >> 5, this.z >> 5);
  }

  /** リージョン内でのX位置 (0..31) */
  get localX(): number {
    return this.x & 31;
  }

  /** リージョン内でのZ位置 (0..31) */
  get localZ(): number {
    return this.z & 31;
  }

  /** ロケーションテーブル内の添字 (0..1023) */
  get index(): number {
    return this.localX + this.localZ * 32;
  }

  /** 座標が等しいか */
  equals(other: ChunkPos): boolean {
    return other.x === this.x && other.z === this.z;
  }

  /**
   * 人が読むための表現
   * 中身の形式は決めていない
   */
  toString(): string {
    return `ChunkPos(${this.x}, ${this.z})`;
  }
}
