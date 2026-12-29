/**
 * リージョンファイルが並ぶディレクトリ1つ分
 * （`region/`、`entities/`、`poi/`のいずれか）
 *
 * 開いたリージョンファイルはキャッシュし、`close()`でまとめて閉じる
 * チャンク座標からリージョンを解決するので、利用側はリージョンの存在を意識しなくてよい
 * ファイルの無いリージョンは読むだけでは開かず、ファイルもフォルダも作らない
 *
 * `RegionFile`はファイル全体をメモリへ載せるため、キャッシュには`maxCachedRegions`件の上限がある
 * 上限を超えると、最も長く使われていないものから書き出して閉じる
 * 書き出せなかったリージョンは閉じずに残して次に古いものを閉じ、1つも閉じられなければIOエラーになる
 * 大きなワールドを端から走査してもメモリを使い切らない
 *
 * このため`region()`が返した参照は、**別のリージョンへアクセスすると閉じられている場合がある**
 * 参照を保持せず、必要なたびに取得すること
 */

import { readdirSync } from "node:fs";
import { join } from "node:path";

import { ErrorCode, SpringNbtError } from "../errors.js";
import { NbtCompound } from "../nbt/index.js";
import { statIfExists } from "./files.js";
import { ChunkPos, RegionPos, ensureInt32Coordinates } from "./pos.js";
import { RegionFile, RegionFileMode, hasAnyChunk } from "./regionFile.js";

/**
 * 同時に開いておくリージョンファイル数の既定の上限
 *
 * 1リージョンは最大255セクタ × 1024チャンク＝理論上1GiBになりうる
 * 実データでは数MBから数十MB程度
 * 8件なら通常のワールドで数百MBに収まる
 */
export const DEFAULT_MAX_CACHED_REGIONS = 8;

/**
 * リージョンファイルが並ぶディレクトリ1つ分
 * （`region/`、`entities/`、`poi/`のいずれか）
 *
 * チャンク座標からリージョンを解決するので、利用側はリージョンの存在を意識しなくてよい
 */
export class RegionFolder {
  readonly #cache = new Map<string, RegionFile>();

  /**
   * 最近使った順のリージョンキー
   * 末尾がいちばん新しい
   */
  readonly #recentlyUsed: string[] = [];

  readonly #mode: RegionFileMode;
  #closed = false;

  private constructor(
    readonly directory: string,
    mode: RegionFileMode,
    readonly maxCachedRegions: number,
  ) {
    this.#mode = mode;
  }

  /** いま開いているリージョンファイル数 */
  get cachedRegionCount(): number {
    return this.#cache.size;
  }

  /**
   * リージョンフォルダを開く
   *
   * @throws {SpringNbtError} 読み取り専用でディレクトリが存在しない場合、
   *   ディレクトリでないパスを渡した場合、または上限が1未満の場合
   */
  static open(
    directory: string,
    mode: RegionFileMode = RegionFileMode.ReadOnly,
    maxCachedRegions: number = DEFAULT_MAX_CACHED_REGIONS,
  ): RegionFolder {
    if (maxCachedRegions < 1) {
      throw SpringNbtError.invalidArgument(
        `maxCachedRegions は 1 以上でなければならない: ${maxCachedRegions}`,
      );
    }

    const info = statIfExists(directory);

    if (info !== undefined && !info.isDirectory()) {
      throw new SpringNbtError(ErrorCode.Io, `ディレクトリではない: ${directory}`);
    }

    if (info === undefined && mode === RegionFileMode.ReadOnly) {
      throw new SpringNbtError(ErrorCode.Io, `リージョンフォルダが存在しない: ${directory}`);
    }

    return new RegionFolder(directory, mode, maxCachedRegions);
  }

  /**
   * このフォルダに存在するリージョンの座標を返す
   * まだファイルの無いリージョンも、チャンクがあれば含める
   */
  regionPositions(): RegionPos[] {
    this.#ensureOpen();
    const found = new Map<string, RegionPos>();

    // フォルダがまだ無いなら、ファイルは1つも無い
    if (statIfExists(this.directory) !== undefined) {
      let names: string[];

      try {
        names = readdirSync(this.directory);
      } catch (error) {
        throw new SpringNbtError(ErrorCode.Io, `リージョンフォルダを走査できない: ${this.directory}`, {
          cause: error,
        });
      }

      // r.X.Z.mcaとして解釈できるファイルだけを拾う
      for (const name of names) {
        const position = RegionPos.fromFileName(name);

        if (position !== undefined) {
          found.set(position.key, position);
        }
      }
    }

    // まだ書き出していない新しいリージョンは、キャッシュから拾う
    for (const file of this.#cache.values()) {
      // チャンクの無いリージョンは、ファイルが無ければ含めない
      if (hasAnyChunk(file)) {
        const position = new RegionPos(file.regionX, file.regionZ);
        found.set(position.key, position);
      }
    }

    // 走査順がファイルシステム依存にならないよう、座標で並べる
    return [...found.values()].sort((left, right) => {
      if (left.z !== right.z) {
        return left.z - right.z;
      }

      return left.x - right.x;
    });
  }

  /**
   * リージョンファイルを取得する
   * 読み取り専用で存在しなければundefined
   */
  region(regionX: number, regionZ: number): RegionFile | undefined {
    this.#ensureOpen();
    // ファイル名を作る前に、座標の値を調べる
    ensureInt32Coordinates(regionX, regionZ);
    const position = new RegionPos(regionX, regionZ);
    const cached = this.#cache.get(position.key);

    if (cached !== undefined) {
      this.#touch(position.key);
      return cached;
    }

    const path = join(this.directory, position.fileName);

    // 読み取り専用では、存在しないリージョンは「チャンクが無い」としてundefinedを返す
    if (this.#mode === RegionFileMode.ReadOnly && statIfExists(path) === undefined) {
      return undefined;
    }

    // 開く前に空きを作る
    // 開いてからだと一瞬だけ上限を超える
    this.#evictUntilBelowLimit();

    const opened = RegionFile.open(path, this.#mode);
    this.#cache.set(position.key, opened);
    this.#touch(position.key);
    return opened;
  }

  /** 使ったリージョンを、最近使った列の末尾へ移す */
  #touch(key: string): void {
    const index = this.#recentlyUsed.indexOf(key);

    if (index >= 0) {
      this.#recentlyUsed.splice(index, 1);
    }

    this.#recentlyUsed.push(key);
  }

  /**
   * 新しく1件開けるよう、上限を下回るまで古いものから閉じる
   *
   * 閉じられないリージョンは変更を持ったまま残し、次に古いものを閉じる
   * 閉じられなかったリージョンの並びは変えない
   * 1つも閉じられなければ、最初のエラーを投げる
   */
  #evictUntilBelowLimit(): void {
    let firstError: SpringNbtError | undefined;

    // 閉じられたものから順にキャッシュから外すので、並びを写してから古い順にたどる
    for (const key of [...this.#recentlyUsed]) {
      // 空きができたら、残りは開いたままにする
      if (this.#cache.size < this.maxCachedRegions) {
        return;
      }

      try {
        // 閉じる前に必ず書き出す
        this.#cache.get(key)!.close();
      } catch (error) {
        // ライブラリのエラー以外は、そのまま呼び出し元へ伝える
        if (!(error instanceof SpringNbtError)) {
          throw error;
        }

        // 1つも閉じられないときに知らせるのは最初のエラー
        if (firstError === undefined) {
          firstError = error;
        }

        continue;
      }

      this.#cache.delete(key);
      this.#recentlyUsed.splice(this.#recentlyUsed.indexOf(key), 1);
    }

    // 空きを作れないまま開くと、上限を超える
    if (firstError !== undefined && this.#cache.size >= this.maxCachedRegions) {
      throw firstError;
    }
  }

  /** チャンクが存在するか */
  hasChunk(chunkX: number, chunkZ: number): boolean {
    const file = this.#existingRegionFor(chunkX, chunkZ);

    if (file === undefined) {
      return false;
    }

    return file.hasChunk(chunkX, chunkZ);
  }

  /**
   * チャンクをNBTとして読む
   * 存在しなければundefined
   */
  readChunk(chunkX: number, chunkZ: number): NbtCompound | undefined {
    const file = this.#existingRegionFor(chunkX, chunkZ);

    if (file === undefined) {
      return undefined;
    }

    return file.readChunk(chunkX, chunkZ);
  }

  /** チャンクをNBTとして書き込む */
  writeChunk(chunkX: number, chunkZ: number, tag: NbtCompound): void {
    const file = this.#regionFor(chunkX, chunkZ);

    if (file === undefined) {
      throw SpringNbtError.invalidArgument(
        `読み取り専用のフォルダには書き込めない: ${this.directory}`,
      );
    }

    file.writeChunk(chunkX, chunkZ, tag);
  }

  /**
   * チャンクを削除する
   * 削除できたらtrue
   */
  deleteChunk(chunkX: number, chunkZ: number): boolean {
    const file = this.#existingRegionFor(chunkX, chunkZ);

    if (file === undefined) {
      return false;
    }

    return file.deleteChunk(chunkX, chunkZ);
  }

  /** このフォルダに存在する全チャンクの座標を返す */
  chunkPositions(): ChunkPos[] {
    const result: ChunkPos[] = [];

    // リージョンごとに、その中のチャンクを順に集める
    for (const position of this.regionPositions()) {
      const file = this.region(position.x, position.z);

      if (file === undefined) {
        continue;
      }

      result.push(...file.chunkPositions());
    }

    return result;
  }

  /**
   * 開いている全リージョンの変更を書き出す
   *
   * 1つ失敗しても残りをすべて試し、最初のエラーを返す
   */
  flush(): void {
    this.#ensureOpen();
    let firstError: SpringNbtError | undefined;

    // 使われていない順に、開いているリージョンをすべて書き出す
    for (const key of [...this.#recentlyUsed]) {
      try {
        this.#cache.get(key)!.flush();
      } catch (error) {
        if (!(error instanceof SpringNbtError)) {
          throw error;
        }

        // 残りを書き出してから、最初のエラーを知らせる
        if (firstError === undefined) {
          firstError = error;
        }
      }
    }

    if (firstError !== undefined) {
      throw firstError;
    }
  }

  /**
   * 開いている全リージョンを閉じる
   *
   * 1つ失敗しても残りをすべて試し、最初のエラーを返す
   * 失敗したリージョンは残り、フォルダは閉じないので、もう一度呼べば続きを行える
   */
  close(): void {
    if (this.#closed) {
      return;
    }

    let firstError: SpringNbtError | undefined;

    // 閉じられたものから順にキャッシュから外すので、並びを写してからたどる
    for (const key of [...this.#recentlyUsed]) {
      try {
        this.#cache.get(key)!.close();
      } catch (error) {
        if (!(error instanceof SpringNbtError)) {
          throw error;
        }

        // 残りを閉じてから、最初のエラーを知らせる
        if (firstError === undefined) {
          firstError = error;
        }

        continue;
      }

      this.#cache.delete(key);
      this.#recentlyUsed.splice(this.#recentlyUsed.indexOf(key), 1);
    }

    if (firstError !== undefined) {
      throw firstError;
    }

    this.#closed = true;
  }

  /**
   * 読み取りや削除の対象になるリージョンを返す
   * ファイルもキャッシュも無ければ、開かずにundefined
   */
  #existingRegionFor(chunkX: number, chunkZ: number): RegionFile | undefined {
    this.#ensureOpen();
    // リージョン座標を計算すると値が変わるので、先に調べる
    ensureInt32Coordinates(chunkX, chunkZ);
    const position = new ChunkPos(chunkX, chunkZ).region;

    if (!this.#cache.has(position.key) && statIfExists(join(this.directory, position.fileName)) === undefined) {
      return undefined;
    }

    return this.region(position.x, position.z);
  }

  #regionFor(chunkX: number, chunkZ: number): RegionFile | undefined {
    // リージョン座標を計算すると値が変わるので、先に調べる
    ensureInt32Coordinates(chunkX, chunkZ);
    const position = new ChunkPos(chunkX, chunkZ).region;
    return this.region(position.x, position.z);
  }

  #ensureOpen(): void {
    if (this.#closed) {
      throw SpringNbtError.invalidArgument("既に閉じられたリージョンフォルダ");
    }
  }
}
