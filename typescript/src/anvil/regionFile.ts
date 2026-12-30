/**
 * Anvilのリージョンファイル (`r.X.Z.mca`)
 * 32×32チャンクを格納する
 *
 * ファイル全体をメモリに読み込んで扱う
 * 実データのリージョンは数MB程度で、この方が「触っていないチャンクのバイト配置をそのまま保つ」ことを保証しやすい
 * 開いて何も変えずに`flush()`すると、バイト単位で元と同じファイルになる
 * ただし空のファイルは、8KiBのヘッダだけのファイルになる
 *
 * 書き込みと削除は`flush()`までメモリに置く
 * 書き出すファイルは一時ファイルに書いてから置き換えるので、途中で失敗しても元のファイルが残る
 */

import { readFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { deflateSync, gzipSync, constants as zlibConstants } from "node:zlib";

import { ErrorCode, SpringNbtError } from "../errors.js";
import { gunzip, unzlib } from "../nbt/_inflate.js";
import {
  Compression,
  NamedTag,
  NbtCompound,
  readBytes,
  writeBytes,
} from "../nbt/index.js";
import {
  ChunkCompression,
  RawChunk,
  chunkCompressionAsString,
  chunkCompressionFromId,
} from "./compression.js";
import {
  FileWrite,
  ensureRemovable,
  ensureReplaceable,
  ensureTemporaryCreatable,
  makeDirectories,
  removeIfExists,
  replaceFiles,
  resolveLink,
  statRegularFile,
} from "./files.js";
import { decompressLz4 } from "./lz4.js";
import { ChunkPos, RegionPos, ensureInt32Coordinates } from "./pos.js";

/** セクタ長 */
export const SECTOR_SIZE = 4096;

/** ロケーションテーブルとタイムスタンプテーブルが占めるセクタ数 */
const HEADER_SECTORS = 2;

/** 1リージョンに入るチャンク数 */
const CHUNK_COUNT = 1024;

/** 1チャンクが確保できるセクタ数の上限（長さフィールドがu8のため） */
const MAX_SECTORS = 255;

/** チャンク1つを展開した大きさの上限 */
const MAX_CHUNK_SIZE = 1024 * 1024 * 1024;

/**
 * リージョン内に収められるペイロードの上限
 * 超えると外部ファイルへ退避する
 */
const MAX_INLINE_PAYLOAD = MAX_SECTORS * SECTOR_SIZE - 5;

/** リージョンファイルを開くときの動作 */
export enum RegionFileMode {
  /**
   * 読み取り専用
   * 書き込み系の操作はエラーになる（`flush`は何もしない）
   */
  ReadOnly = "read_only",
  /**
   * 読み書き
   * ファイルが無ければ空のリージョンとして扱う
   */
  ReadWrite = "read_write",
}

/**
 * リージョンにチャンクが1つでもあるかを調べる
 * 閉じたあとでも調べられる
 * クラスの外からは非公開のフィールドを読めないので、クラスの定義の中でこの変数に関数を代入する
 *
 * @internal
 */
export let hasAnyChunk: (region: RegionFile) => boolean;

/**
 * 変更の無いリージョンを初めて変える前に、ファイルを置き換えられるかを確かめる
 * ファイルに書き込めることと、置き換え先のフォルダに一時ファイルを作れることを見る
 * 変更を持つリージョンと、読み取り専用で開いたリージョンには何もしない
 *
 * 書けないリージョンに変更が溜まると、閉じられないままキャッシュに残り、ほかのリージョンを開けなくなる
 *
 * @internal
 * @throws {SpringNbtError} 置き換えられない場合（IO）
 */
export let ensureCanChange: (region: RegionFile) => void;

/**
 * 最後の書き出しに失敗して、変更が残っているかを調べる
 *
 * @internal
 */
export let hasFailedWrite: (region: RegionFile) => boolean;

/**
 * ファイルがまだ無く、変更も無いかを調べる
 *
 * @internal
 */
export let isUnchangedNewRegion: (region: RegionFile) => boolean;

/**
 * Anvilのリージョンファイル (`r.X.Z.mca`)
 * 32×32チャンクを格納する
 *
 * ファイル全体をメモリに読み込んで扱うので、開いて何も変えずに`flush()`すると、バイト単位で元と同じファイルになる
 * ただし空のファイルは、8KiBのヘッダだけのファイルになる
 */
export class RegionFile {
  readonly #path: string;
  readonly #directory: string;
  readonly #mode: RegionFileMode;
  readonly #offsets = new Int32Array(CHUNK_COUNT);
  readonly #sectorCounts = new Int32Array(CHUNK_COUNT);
  readonly #timestamps = new Int32Array(CHUNK_COUNT);

  #data: Uint8Array;
  #dirty = false;
  #closed = false;
  // 最後の書き出しが失敗したか
  #writeFailed = false;

  // 開いたときにファイルがまだ無かったか
  // 無ければ、変更が無くても書き出すときに作る
  #missingOnDisk = false;

  // まだ書き出していない.mccの変更
  // 添字ごとに、書く内容か、削除を表すnullを持つ
  readonly #external = new Map<number, Uint8Array | null>();

  static {
    hasAnyChunk = (region) => region.#sectorCounts.some((count) => count > 0);
    hasFailedWrite = (region) => region.#writeFailed && region.#dirty;
    isUnchangedNewRegion = (region) => region.#missingOnDisk && !region.#dirty;
    ensureCanChange = (region) => {
      // 変更を持つリージョンは初めて変えるときに確かめてある
      // 読み取り専用で開いたリージョンへの書き込みは、あとで引数の誤りとして弾く
      if (region.#dirty || region.#mode === RegionFileMode.ReadOnly) {
        return;
      }

      try {
        // リンクはたどった先のファイルと、そのフォルダを調べる
        const target = resolveLink(region.#path);
        ensureReplaceable(target);
        ensureTemporaryCreatable(target);
      } catch (error) {
        throw asIoError(error, `ファイルを置き換えられない: ${region.#path}`);
      }
    };
  }

  private constructor(path: string, mode: RegionFileMode, position: RegionPos, data: Uint8Array) {
    this.#path = path;
    this.#directory = dirname(path);
    this.#mode = mode;
    this.#data = data;
    this.regionX = position.x;
    this.regionZ = position.z;
    this.#parseHeader();
  }

  /** このリージョンのX座標 */
  readonly regionX: number;

  /** このリージョンのZ座標 */
  readonly regionZ: number;

  /**
   * リージョンファイルを開く
   *
   * @param path `r.X.Z.mca`という名前のファイル
   * 座標はファイル名から読み取る
   * @param mode 読み取り専用か読み書きか
   */
  static open(path: string, mode: RegionFileMode = RegionFileMode.ReadOnly): RegionFile {
    const position = RegionPos.fromFileName(basename(path));

    if (position === undefined) {
      throw SpringNbtError.invalidArgument(
        `リージョンファイル名として解釈できない: ${basename(path)}`,
      );
    }

    let raw: Uint8Array;

    // FIFOなどは開くと止まるので、通常のファイルでなければここでIOにする
    const exists = statRegularFile(path) !== undefined;

    // 既にあるファイルは読み込み、無ければ空のヘッダだけを組み立てる
    if (exists) {
      try {
        raw = new Uint8Array(readFileSync(path));
      } catch (error) {
        throw new SpringNbtError(ErrorCode.Io, `ファイルを読めない: ${path}`, { cause: error });
      }
    } else if (mode === RegionFileMode.ReadWrite) {
      // 読み書きモードなら、存在しないファイルは空のリージョンとして扱う
      raw = new Uint8Array(HEADER_SECTORS * SECTOR_SIZE);
    } else {
      throw new SpringNbtError(ErrorCode.Io, `ファイルが存在しない: ${path}`);
    }

    const opened = new RegionFile(path, mode, position, raw);
    opened.#missingOnDisk = !exists;
    return opened;
  }

  /** ヘッダを解析し、ロケーションとタイムスタンプを取り込む */
  #parseHeader(): void {
    // 空ファイルは「チャンクが1つも無いリージョン」として受け入れる
    if (this.#data.length === 0) {
      this.#data = new Uint8Array(HEADER_SECTORS * SECTOR_SIZE);
      return;
    }

    if (this.#data.length < HEADER_SECTORS * SECTOR_SIZE) {
      throw SpringNbtError.malformed(
        `ヘッダが足りない: ${this.#data.length} バイト（最低 ${HEADER_SECTORS * SECTOR_SIZE} バイト必要）`,
      );
    }

    const fileLength = this.#data.length;

    // 最後のチャンクのデータの直後でファイルが終わり、長さが4096の倍数になっていないことがある
    // 足りない分をゼロで埋め、ほかのファイルと同じようにセクタ単位で扱う
    if (fileLength % SECTOR_SIZE !== 0) {
      const padded = new Uint8Array(fileLength + (SECTOR_SIZE - (fileLength % SECTOR_SIZE)));
      padded.set(this.#data);
      this.#data = padded;
    }

    const totalSectors = this.#data.length / SECTOR_SIZE;
    const sectorOwner = new Map<number, number>();

    // ロケーションテーブルの1024エントリを順に取り込む
    for (let index = 0; index < CHUNK_COUNT; index++) {
      const entry = this.#readUnsigned(index * 4, 4);
      const offset = Math.floor(entry / 256);
      const count = entry & 0xff;

      this.#timestamps[index] = this.#readUnsigned(SECTOR_SIZE + index * 4, 4) | 0;

      if (offset === 0 && count === 0) {
        continue;
      }

      if (offset < HEADER_SECTORS) {
        throw SpringNbtError.malformed(
          `チャンク ${index} のオフセットがヘッダ領域を指している: ${offset}`,
        );
      }

      if (count === 0) {
        throw SpringNbtError.malformed(
          `チャンク ${index} のセクタ数が 0 なのにオフセットが設定されている`,
        );
      }

      if (offset + count > totalSectors) {
        throw SpringNbtError.malformed(`チャンク ${index} の割り当てがファイル外へはみ出している`);
      }

      // ゼロで埋めた部分まで割り当てが続くチャンクは、データが元のファイルの中で終わっていなければならない
      if ((offset + count) * SECTOR_SIZE > fileLength) {
        this.#ensureDataWithinFile(index, offset * SECTOR_SIZE, fileLength);
      }

      // 同じセクタを2つのチャンクが指していたら、どちらかがおかしくなっている
      for (let sector = offset; sector < offset + count; sector++) {
        const owner = sectorOwner.get(sector);

        if (owner !== undefined) {
          throw SpringNbtError.malformed(
            `セクタ ${sector} がチャンク ${owner} とチャンク ${index} で重複している`,
          );
        }

        sectorOwner.set(sector, index);
      }

      this.#offsets[index] = offset;
      this.#sectorCounts[index] = count;
    }
  }

  /** チャンクのデータ（長さの4バイトを含む）が元のファイルの中で終わっているかを確かめる */
  #ensureDataWithinFile(index: number, start: number, fileLength: number): void {
    // 長さの4バイトを読み切れなければ、データの終わりが分からない
    if (start + 4 > fileLength) {
      throw SpringNbtError.malformed(`チャンク${index}のデータがファイルの終わりで切れている`);
    }

    const length = this.#readUnsigned(start, 4) | 0;

    // 埋めたゼロをデータとして読まないよう、元のファイルの長さと比べる
    if (start + 4 + length > fileLength) {
      throw SpringNbtError.malformed(`チャンク${index}のデータがファイルの終わりで切れている`);
    }
  }

  /** 指定した座標がこのリージョンの担当範囲にあるか確認し、添字を返す */
  #indexOf(chunkX: number, chunkZ: number): number {
    // リージョン座標を計算すると値が変わるので、先に調べる
    ensureInt32Coordinates(chunkX, chunkZ);
    const position = new ChunkPos(chunkX, chunkZ);
    const region = position.region;

    if (region.x !== this.regionX || region.z !== this.regionZ) {
      throw SpringNbtError.invalidArgument(
        `チャンク (${chunkX}, ${chunkZ}) はリージョン (${this.regionX}, ${this.regionZ}) の担当外`,
      );
    }

    return position.index;
  }

  #ensureWritable(): void {
    if (this.#mode === RegionFileMode.ReadOnly) {
      throw SpringNbtError.invalidArgument("読み取り専用で開いたリージョンには書き込めない");
    }
  }

  #ensureOpen(): void {
    if (this.#closed) {
      throw SpringNbtError.invalidArgument("既に閉じられたリージョンファイル");
    }
  }

  /** チャンクが存在するか */
  hasChunk(chunkX: number, chunkZ: number): boolean {
    this.#ensureOpen();
    return this.#sectorCounts[this.#indexOf(chunkX, chunkZ)] > 0;
  }

  /**
   * 存在するチャンクの座標を、ロケーションテーブルの並び順で返す
   * 座標がi32に収まらないチャンクは、どのメソッドでも指せないので含めない
   */
  chunkPositions(): ChunkPos[] {
    this.#ensureOpen();
    const result: ChunkPos[] = [];

    // 添字の昇順に走査する（localZが外、localXが内）
    for (let index = 0; index < CHUNK_COUNT; index++) {
      if (this.#sectorCounts[index] === 0) {
        continue;
      }

      const localX = index % 32;
      const localZ = Math.floor(index / 32);
      const chunkX = this.regionX * 32 + localX;
      const chunkZ = this.regionZ * 32 + localZ;

      // ファイル名のリージョン座標の絶対値が大きいと、チャンク座標がi32の範囲を超える
      if ((chunkX | 0) !== chunkX || (chunkZ | 0) !== chunkZ) {
        continue;
      }

      result.push(new ChunkPos(chunkX, chunkZ));
    }

    return result;
  }

  /**
   * チャンクの最終更新時刻（Unix秒）
   * タイムスタンプテーブルの値をそのまま返すため、チャンクが無くても0とは限らない
   */
  timestamp(chunkX: number, chunkZ: number): number {
    this.#ensureOpen();
    return this.#timestamps[this.#indexOf(chunkX, chunkZ)];
  }

  /**
   * チャンクの最終更新時刻を設定する
   *
   * @throws {SpringNbtError} i32に収まる整数でない場合（INVALID_ARGUMENT）
   */
  setTimestamp(chunkX: number, chunkZ: number, value: number): void {
    this.#ensureOpen();
    this.#ensureWritable();
    const index = this.#indexOf(chunkX, chunkZ);

    // 整数でない値やi32に収まらない値は、桁あふれする前にここで弾く
    if (!Number.isInteger(value) || value < -2147483648 || value > 2147483647) {
      throw SpringNbtError.invalidArgument(`タイムスタンプがi32の整数でない: ${value}`);
    }

    this.#timestamps[index] = value;
    this.#dirty = true;
  }

  /**
   * チャンクを圧縮されたまま取り出す
   * 存在しなければundefined
   */
  readChunkRaw(chunkX: number, chunkZ: number): RawChunk | undefined {
    this.#ensureOpen();
    return this.#readRaw(this.#indexOf(chunkX, chunkZ));
  }

  /**
   * 添字のチャンクを圧縮されたまま取り出す
   * ファイル名のリージョン座標が大きいとチャンク座標はi32を超えるので、座標を引数にしない
   */
  #readRaw(index: number): RawChunk | undefined {
    if (this.#sectorCounts[index] === 0) {
      return undefined;
    }

    // エラーの文と外部ファイルの名前に使う
    const chunkX = this.regionX * 32 + (index % 32);
    const chunkZ = this.regionZ * 32 + Math.floor(index / 32);

    const start = this.#offsets[index] * SECTOR_SIZE;
    const length = this.#readUnsigned(start, 4) | 0;
    const schemeByte = this.#data[start + 4];

    if (length < 1) {
      throw SpringNbtError.malformed(
        `チャンク (${chunkX}, ${chunkZ}) の length が不正: ${length}`,
      );
    }

    if (4 + length > this.#sectorCounts[index] * SECTOR_SIZE) {
      throw SpringNbtError.malformed(
        `チャンク (${chunkX}, ${chunkZ}) の length が確保セクタ数を超えている`,
      );
    }

    const external = (schemeByte & 0x80) !== 0;
    const compression = chunkCompressionFromId(schemeByte & 0x7f);

    if (external) {
      const pending = this.#external.get(index);

      // まだ書き出していない内容があれば、ディスクの.mccより先に使う
      if (pending !== undefined && pending !== null) {
        return new RawChunk(compression, new Uint8Array(pending), true);
      }

      // 最上位ビットが立っている場合、本体はc.X.Z.mccにある
      return new RawChunk(compression, this.#readExternalFile(chunkX, chunkZ), true);
    }

    return new RawChunk(compression, this.#data.slice(start + 5, start + 4 + length), false);
  }

  /**
   * チャンクをNBTとして読む
   * 存在しなければundefined
   *
   * @throws {SpringNbtError} 展開した大きさが1GiBを超える場合（LIMIT_EXCEEDED）
   */
  readChunk(chunkX: number, chunkZ: number): NbtCompound | undefined {
    const raw = this.readChunkRaw(chunkX, chunkZ);

    if (raw === undefined) {
      return undefined;
    }

    return readBytes(decompressChunk(raw), { compression: Compression.None }).tag;
  }

  /** チャンクをNBTとして書き込む */
  writeChunk(
    chunkX: number,
    chunkZ: number,
    tag: NbtCompound,
    compression: ChunkCompression = ChunkCompression.Zlib,
  ): void {
    const plain = writeBytes(new NamedTag("", tag), { compression: Compression.None });
    this.writeChunkRaw(chunkX, chunkZ, new RawChunk(compression, compressChunk(plain, compression)));
  }

  /** 圧縮済みのチャンクをそのまま書き込む */
  writeChunkRaw(chunkX: number, chunkZ: number, raw: RawChunk): void {
    this.#ensureOpen();
    this.#ensureWritable();

    const index = this.#indexOf(chunkX, chunkZ);
    const useExternal = raw.data.length > MAX_INLINE_PAYLOAD;

    let payload: Uint8Array;
    let schemeByte: number;

    if (useExternal) {
      // 255セクタ（約1MiB）に収まらないチャンクは外部ファイルへ退避し、リージョンには目印だけ残す
      payload = new Uint8Array(0);
      schemeByte = raw.compression | 0x80;
    } else {
      payload = raw.data;
      schemeByte = raw.compression;
    }

    const needed = Math.ceil((4 + 1 + payload.length) / SECTOR_SIZE);

    if (needed > MAX_SECTORS) {
      throw SpringNbtError.invalidArgument(
        `チャンクが大きすぎる: ${needed} セクタ（上限 ${MAX_SECTORS}）`,
      );
    }

    const start = this.#allocateSectors(index, needed);

    // 確保した領域をゼロで埋めてから書く（前の内容を残さないため）
    this.#data.fill(0, start * SECTOR_SIZE, (start + needed) * SECTOR_SIZE);

    const position = start * SECTOR_SIZE;
    this.#writeUnsigned(position, 1 + payload.length, 4);
    this.#data[position + 4] = schemeByte;
    this.#data.set(payload, position + 5);

    // .mccは書き出すまで触らない
    // 内部に収まる場合は、残っている.mccを書き出すときに消す
    if (useExternal) {
      this.#external.set(index, new Uint8Array(raw.data));
    } else {
      this.#external.set(index, null);
    }

    this.#offsets[index] = start;
    this.#sectorCounts[index] = needed;
    this.#timestamps[index] = Math.floor(Date.now() / 1000);
    this.#dirty = true;
  }

  /**
   * チャンクを削除する
   * 削除できたらtrue
   */
  deleteChunk(chunkX: number, chunkZ: number): boolean {
    this.#ensureOpen();
    this.#ensureWritable();

    const index = this.#indexOf(chunkX, chunkZ);

    if (this.#sectorCounts[index] === 0) {
      return false;
    }

    this.#external.set(index, null);
    this.#offsets[index] = 0;
    this.#sectorCounts[index] = 0;
    this.#timestamps[index] = 0;
    this.#dirty = true;
    return true;
  }

  /**
   * 必要なセクタ数を確保し、開始セクタ番号を返す
   *
   * 既存の割り当てがちょうど同じ大きさなら、その場所をそのまま使う
   * そうでなければ先頭から空き領域を探し、無ければ末尾へ追加する
   */
  #allocateSectors(index: number, needed: number): number {
    // 大きさが変わらないなら動かさない
    // 触っていないチャンクの配置を保つため
    if (this.#sectorCounts[index] === needed) {
      return this.#offsets[index];
    }

    const used = this.#buildSectorUsage(index);
    const totalSectors = this.#data.length / SECTOR_SIZE;
    let run = 0;

    // 先頭から連続した空き領域を探す
    for (let sector = HEADER_SECTORS; sector < totalSectors; sector++) {
      if (used[sector]) {
        run = 0;
        continue;
      }

      run += 1;

      if (run === needed) {
        return sector - needed + 1;
      }
    }

    // 見つからなければ末尾へ追加する
    // 末尾の空きは再利用できる
    const start = totalSectors - run;
    this.#resize((start + needed) * SECTOR_SIZE);
    return start;
  }

  /**
   * セクタの使用状況を作る
   * `ignoreIndex`のチャンクは空きとして扱う
   */
  #buildSectorUsage(ignoreIndex: number): boolean[] {
    const totalSectors = this.#data.length / SECTOR_SIZE;
    const used = new Array<boolean>(totalSectors).fill(false);

    // ヘッダの2セクタは常に使用中
    for (let sector = 0; sector < HEADER_SECTORS && sector < totalSectors; sector++) {
      used[sector] = true;
    }

    // 他のチャンクが占めているセクタに印を付ける
    for (let other = 0; other < CHUNK_COUNT; other++) {
      if (other === ignoreIndex || this.#sectorCounts[other] === 0) {
        continue;
      }

      const from = this.#offsets[other];

      // 他のチャンクが占めるセクタに印を付ける
      for (let sector = from; sector < from + this.#sectorCounts[other]; sector++) {
        if (sector < totalSectors) {
          used[sector] = true;
        }
      }
    }

    return used;
  }

  /**
   * 全チャンクを隙間なく詰め直す
   * 断片化したファイルを縮めたいときに使う
   */
  optimize(): void {
    this.#ensureOpen();
    this.#ensureWritable();

    const collected: Array<{ index: number; raw: RawChunk }> = [];

    // 先に全チャンクを取り出してから、新しい配置で書き直す
    for (let index = 0; index < CHUNK_COUNT; index++) {
      const raw = this.#readRaw(index);

      if (raw !== undefined) {
        collected.push({ index, raw });
      }
    }

    const savedTimestamps = this.#timestamps.slice();
    this.#data = new Uint8Array(HEADER_SECTORS * SECTOR_SIZE);
    this.#offsets.fill(0);
    this.#sectorCounts.fill(0);

    let nextSector = HEADER_SECTORS;

    // 添字の昇順に、先頭から詰めて配置する
    for (const { index, raw } of collected) {
      let payload: Uint8Array;
      let schemeByte: number;

      if (raw.external) {
        payload = new Uint8Array(0);
        schemeByte = raw.compression | 0x80;
      } else {
        payload = raw.data;
        schemeByte = raw.compression;
      }

      const needed = Math.ceil((4 + 1 + payload.length) / SECTOR_SIZE);
      this.#resize((nextSector + needed) * SECTOR_SIZE);

      const position = nextSector * SECTOR_SIZE;
      this.#writeUnsigned(position, 1 + payload.length, 4);
      this.#data[position + 4] = schemeByte;
      this.#data.set(payload, position + 5);

      this.#offsets[index] = nextSector;
      this.#sectorCounts[index] = needed;
      nextSector += needed;
    }

    this.#timestamps.set(savedTimestamps);
    this.#dirty = true;
  }

  /**
   * 変更をファイルへ書き出す
   * 開いてから変更が無く、ファイルが既にあれば何もしない
   *
   * 新しい内容は一時ファイルに書いて同期してから、`.mcc`、`.mca`の順に置き換え、フォルダを同期し、最後に要らない`.mcc`を消す
   *
   * @throws {SpringNbtError} 書き出せない場合（IO）
   *   変更はメモリに残るので、もう一度呼べば書き出せる
   */
  flush(): void {
    this.#ensureOpen();

    if (this.#mode === RegionFileMode.ReadOnly) {
      return;
    }

    // 変更が無く、ファイルも既にあるなら書き出さない
    // 読んだだけのリージョンを書き直すと、長さが4096の倍数でないファイルの末尾が埋まってしまう
    if (!this.#dirty && !this.#missingOnDisk) {
      return;
    }

    this.#writeHeader();

    try {
      // 読み書きで開いたフォルダがまだ無ければ、書き出す前に作る
      this.#ensureDirectory();
      this.#save();
    } catch (error) {
      this.#writeFailed = true;
      throw asIoError(error, `ファイルへ書けない: ${this.#path}`);
    }

    this.#writeFailed = false;
    this.#external.clear();
    this.#dirty = false;
    this.#missingOnDisk = false;
  }

  /** `.mcc`と`.mca`を置き換えてフォルダを同期してから、要らない`.mcc`を消す */
  #save(): void {
    const writes: FileWrite[] = [];
    const removals: string[] = [];

    // 何かを変える前に、置き換えるファイルと消すファイルをすべて調べる
    for (const index of [...this.#external.keys()].sort((left, right) => left - right)) {
      const external = this.#externalPath(
        this.regionX * 32 + (index % 32),
        this.regionZ * 32 + Math.floor(index / 32),
      );
      const data = this.#external.get(index);

      if (data === undefined || data === null) {
        ensureRemovable(external);
        removals.push(external);
        continue;
      }

      const target = resolveLink(external);
      ensureReplaceable(target);
      writes.push({ path: target, data });
    }

    const regionTarget = resolveLink(this.#path);
    ensureReplaceable(regionTarget);
    // .mccを先に置き換え、.mcaを最後にする
    writes.push({ path: regionTarget, data: this.#data });
    replaceFiles(writes);

    // 新しい.mcaから参照されなくなった.mccを消す
    for (const external of removals) {
      removeIfExists(external);
    }
  }

  /**
   * 現在の内容をバイト列として組み立てる
   * ファイルには書かない
   */
  toBytes(): Uint8Array {
    this.#ensureOpen();
    this.#writeHeader();
    return this.#data.slice();
  }

  /** ロケーションテーブルとタイムスタンプテーブルを先頭2セクタへ書き戻す */
  #writeHeader(): void {
    // ロケーションテーブルとタイムスタンプテーブルを、添字順に組み立て直す
    for (let index = 0; index < CHUNK_COUNT; index++) {
      this.#writeUnsigned(index * 4, this.#offsets[index] * 256 + this.#sectorCounts[index], 4);
      this.#writeUnsigned(SECTOR_SIZE + index * 4, this.#timestamps[index] >>> 0, 4);
    }
  }

  /** 変更があれば書き出してから閉じる */
  close(): void {
    if (this.#closed) {
      return;
    }

    if (this.#dirty && this.#mode === RegionFileMode.ReadWrite) {
      this.flush();
    }

    this.#closed = true;
  }

  // -- バイト操作 ---------------------------------------------------------

  #resize(length: number): void {
    if (this.#data.length >= length) {
      return;
    }

    const grown = new Uint8Array(length);
    grown.set(this.#data);
    this.#data = grown;
  }

  /** 指定位置からビッグエンディアンで読む */
  #readUnsigned(position: number, count: number): number {
    let value = 0;

    // 上位バイトから順に積み上げる
    for (let offset = 0; offset < count; offset++) {
      value = value * 256 + this.#data[position + offset];
    }

    return value;
  }

  /** 指定位置へビッグエンディアンで書く */
  #writeUnsigned(position: number, value: number, count: number): void {
    let remaining = value >>> 0;

    // 下位バイトから詰めていく
    for (let offset = count - 1; offset >= 0; offset--) {
      this.#data[position + offset] = remaining & 0xff;
      remaining = Math.floor(remaining / 256);
    }
  }

  // -- 外部ファイル (.mcc) ------------------------------------------------

  #externalPath(chunkX: number, chunkZ: number): string {
    return join(this.#directory, `c.${chunkX}.${chunkZ}.mcc`);
  }

  #readExternalFile(chunkX: number, chunkZ: number): Uint8Array {
    const external = this.#externalPath(chunkX, chunkZ);
    // FIFOなどは開くと止まるので、通常のファイルでなければ開かない
    statRegularFile(external);

    try {
      return new Uint8Array(readFileSync(external));
    } catch (error) {
      // ファイルが無いのはデータの誤り、それ以外は入出力の失敗
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        throw new SpringNbtError(ErrorCode.MalformedData, `外部チャンクファイルが無い: ${external}`, {
          cause: error,
        });
      }

      throw new SpringNbtError(ErrorCode.Io, `外部チャンクファイルを読めない: ${external}`, {
        cause: error,
      });
    }
  }

  /**
   * ファイルを置くディレクトリが無ければ作る
   * 読むだけの操作で空のディレクトリができないよう、書き出す直前にだけ呼ぶ
   */
  #ensureDirectory(): void {
    try {
      makeDirectories(this.#directory);
    } catch (error) {
      throw new SpringNbtError(ErrorCode.Io, `ディレクトリを作れない: ${this.#directory}`, { cause: error });
    }
  }
}

/** ライブラリのエラーはそのまま返し、ほかの例外はIOのエラーに包んで返す */
function asIoError(error: unknown, message: string): SpringNbtError {
  // ライブラリのエラーは、分類を変えずにそのまま返す
  if (error instanceof SpringNbtError) {
    return error;
  }

  return new SpringNbtError(ErrorCode.Io, message, { cause: error });
}

/**
 * 圧縮済みペイロードを展開する
 * 展開した大きさがmaxSizeを超えたら、打ち切ってLIMIT_EXCEEDED
 * 無圧縮のチャンクは展開しないので、そのまま返す
 *
 * @internal
 */
export function decompressChunk(raw: RawChunk, maxSize = MAX_CHUNK_SIZE): Uint8Array {
  if (raw.compression === ChunkCompression.None) {
    return raw.data;
  }

  // gzipとzlibはNBTの読み込みと同じ決まりで展開する
  if (raw.compression === ChunkCompression.Gzip) {
    return gunzip(raw.data, maxSize);
  }

  if (raw.compression === ChunkCompression.Zlib) {
    return unzlib(raw.data, maxSize);
  }

  if (raw.compression === ChunkCompression.Lz4) {
    return decompressLz4(raw.data, maxSize);
  }

  throw SpringNbtError.unsupportedFeature(
    `${chunkCompressionAsString(raw.compression)} 圧縮のチャンクは扱えない。` +
      "生バイトAPI (readChunkRaw) を使うこと",
  );
}

/** ペイロードを指定の方式で圧縮する */
function compressChunk(plain: Uint8Array, compression: ChunkCompression): Uint8Array {
  if (compression === ChunkCompression.None) {
    return plain;
  }

  if (compression === ChunkCompression.Gzip) {
    return new Uint8Array(gzipSync(plain, { level: zlibConstants.Z_BEST_COMPRESSION }));
  }

  if (compression === ChunkCompression.Zlib) {
    return new Uint8Array(deflateSync(plain, { level: zlibConstants.Z_BEST_COMPRESSION }));
  }

  throw SpringNbtError.unsupportedFeature(
    `この圧縮方式では書き込めない: ${chunkCompressionAsString(compression)}`,
  );
}
