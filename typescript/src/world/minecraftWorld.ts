/**
 * Minecraft Java版のセーブデータ1つ分と、その中の次元
 *
 * 26.1以降は構成が大きく変わっており、標準の3次元も`dimensions/<名前空間>/<パス>/`の下に並ぶ
 * それより前の構成も、`level.dat`のDataVersionで見分けて読み書きできる
 */

import { chmodSync, existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";

import { FileWrite, replaceFiles, resolveLink, statEntry } from "../anvil/files.js";
import { writableRegion } from "../anvil/regionFolder.js";
import { ChunkPos, RegionFile, RegionFileMode, RegionFolder } from "../anvil/index.js";
import { ErrorCode, SpringNbtError } from "../errors.js";
import { NamedTag, NbtCompound, readFile, writeBytes } from "../nbt/index.js";
import { checkCoordinates } from "./blockPos.js";
import { Chunk, ChunkReadOptions, ChunkWriteOptions } from "./chunk.js";
import { BlockState } from "./blockState.js";
import { WorldLayout, isDirectory } from "./worldLayout.js";

/** `LevelData`が決めた構成の世代 */
const LEVEL_LAYOUTS = new WeakMap<LevelData, WorldLayout>();

/** `LevelData`が決めた構成の世代を引く */
function layoutOf(level: LevelData): WorldLayout {
  return LEVEL_LAYOUTS.get(level)!;
}

/**
 * 通常のファイルか
 * 権限が無くて調べられない場合はIOになる
 */
function isFile(path: string): boolean {
  const info = statEntry(path);
  return info !== undefined && info.isFile();
}

/**
 * level.datとlevel.dat_oldで、実際に置き換えるファイルのパスを返す
 *
 * @throws {SpringNbtError} フォルダの場合（IO）
 */
function levelFileTarget(path: string): string {
  const target = resolveLink(path);
  const info = statEntry(target);

  // 中身が空のフォルダでも置き換えない
  if (info !== undefined && info.isDirectory()) {
    throw new SpringNbtError(ErrorCode.Io, `ディレクトリは置き換えられない: ${target}`);
  }

  return target;
}

/**
 * 書き込み禁止のファイルも置き換えられるようにして、処理を実行する
 * Windowsは読み取り専用の属性があるファイルを置き換えられないので、属性を外し、終わったら付け直す
 * ほかの環境では、ファイルの権限に関係なく名前の変更で置き換えられる
 */
function withReplaceable(paths: readonly string[], action: () => void): void {
  const readOnly: string[] = [];

  // Nodeでは、Windowsの読み取り専用の属性は書き込みの権限が無いことで表される
  if (process.platform === "win32") {
    // 属性を外したファイルは、あとで付け直すので覚えておく
    for (const path of paths) {
      const info = statEntry(path);

      // 読み取り専用の属性があるファイルだけを対象にする
      if (info !== undefined && (info.mode & 0o200) === 0) {
        chmodSync(path, 0o666);
        readOnly.push(path);
      }
    }
  }

  try {
    action();
  } finally {
    // 置き換えた新しいファイルにも、置き換えられなかった元のファイルにも、属性を付け直す
    for (const path of readOnly) {
      try {
        chmodSync(path, 0o444);
      } catch {
        // 属性を戻せなくても、保存の結果は変えない
      }
    }
  }
}

/**
 * 処理を実行し、ここまでで最初のライブラリのエラーを返す
 * 失敗しても呼び出し元が残りの処理を続けられるよう、投げずに返す
 */
function attempt(firstError: SpringNbtError | undefined, action: () => void): SpringNbtError | undefined {
  try {
    action();
  } catch (error) {
    // ライブラリのエラー以外は、そのまま呼び出し元へ伝える
    if (!(error instanceof SpringNbtError)) {
      throw error;
    }

    // 呼び出し元へ知らせるのは最初のエラー
    if (firstError === undefined) {
      return error;
    }
  }

  return firstError;
}

/** フォルダがあれば閉じ、呼び出し元が手放せるようにundefinedを返す */
function closeFolder(folder: RegionFolder | undefined): undefined {
  // 開いていないフォルダには何もしない
  if (folder !== undefined) {
    folder.close();
  }

  return undefined;
}

/**
 * チャンクを書き戻す順
 * 同じリージョンのチャンクが続くよう、リージョンのz、x、チャンクのz、xの昇順にする
 */
function compareWriteOrder(left: ChunkPos, right: ChunkPos): number {
  // リージョンが違えば、チャンク座標の大小がそのままリージョンの大小になる
  if (left.z >> 5 !== right.z >> 5) {
    return left.z - right.z;
  }

  // リージョンのzが同じなら、リージョンのxの昇順にする
  if (left.x >> 5 !== right.x >> 5) {
    return left.x - right.x;
  }

  // 同じリージョンの中はチャンクのz、xの順
  if (left.z !== right.z) {
    return left.z - right.z;
  }

  return left.x - right.x;
}

/** ワールドを開くときの動作 */
export interface WorldOpenOptions {
  /**
   * 読み書きで開くか
   * 既定は読み取り専用
   */
  writable?: boolean;
  /**
   * `session.lock`の確認を飛ばすか
   *
   * Nodeには移植性のあるファイルロックの手段が無いため、TypeScript版はこの確認を行わない
   * 他言語版とAPIを揃えるためにフィールドだけ用意してある
   *
   * Minecraftが起動中のワールドへ書き込むとデータがおかしくなるので、
   * 起動していないことは呼び出し側で確かめること
   */
  ignoreSessionLock?: boolean;
  /** チャンク読み込みのオプション */
  chunkRead?: ChunkReadOptions;
  /** チャンク書き込みのオプション */
  chunkWrite?: ChunkWriteOptions;
  /**
   * ワールドの構成の世代を選ぶDataVersion
   *
   * 未指定なら、`level.dat`のDataVersionで選ぶ
   * 1519以上でなければならない
   * そのワールドから読むすべてのチャンクの世代にも効き、`chunkRead.formatDataVersion`より優先する
   */
  formatDataVersion?: number;
}

/**
 * `level.dat`の内容
 *
 * 26.1以降は大幅に軽量化されており、ゲームルールやワールド生成設定は`data/minecraft/`配下の個別ファイルへ分離されている
 * それより前は、`level.dat`の中に入っている
 *
 * スポーン地点・難易度・ハードコアの取得子は、構成の世代ごとのキーを読む
 */
export class LevelData {
  readonly raw: NbtCompound;
  readonly data: NbtCompound;
  readonly #rootName: string;
  readonly #layout: WorldLayout;

  constructor(named: NamedTag, formatDataVersion?: number) {
    this.#rootName = named.name;
    this.raw = named.tag;
    this.data = named.tag.getCompound("Data");
    this.#layout = WorldLayout.detect(this.data, formatDataVersion);
    LEVEL_LAYOUTS.set(this, this.#layout);
  }

  /** チャンク構造のバージョン */
  get dataVersion(): number {
    return this.data.getInt("DataVersion");
  }

  /** ワールド名 */
  get levelName(): string {
    return this.data.getString("LevelName");
  }

  /** ワールドの経過時間（tick） */
  get time(): bigint {
    return this.data.getLong("Time");
  }

  /**
   * ゲームモード
   * 0=サバイバル 1=クリエイティブ 2=アドベンチャー 3=スペクテイター
   */
  get gameType(): number {
    return this.data.getInt("GameType");
  }

  /** スポーン地点の`[x, y, z]` */
  get spawnPos(): Int32Array {
    return this.#layout.spawnPos(this.data);
  }

  /**
   * スポーン地点の次元ID
   *
   * `Data.spawn`が無い`level.dat`（1.21.8まで）でだけ`UnsupportedFeature`になる
   */
  get spawnDimension(): string {
    return this.#layout.spawnDimension(this.data);
  }

  /**
   * 難易度（`normal`など）
   *
   * 26.1より前の数値は、0 `peaceful` 1 `easy` 2 `normal` 3 `hard`に直す
   */
  get difficulty(): string {
    return this.#layout.difficulty(this.data);
  }

  /** ハードコアか */
  get isHardcore(): boolean {
    return this.#layout.isHardcore(this.data);
  }

  /** バージョン名（`26.3`など） */
  get versionName(): string {
    return this.data.getCompound("Version").getString("Name");
  }

  /** 書き出し用の`NamedTag`を作る */
  toNamedTag(): NamedTag {
    return new NamedTag(this.#rootName, this.raw);
  }
}

/**
 * ワールド内の次元1つ分
 * `region/` `entities/` `poi/`をまとめて扱う
 *
 * ブロックの取得・設定は**絶対ワールド座標**で行い、リージョン・チャンク・セクションの解決は内部で済ませる
 */
export class Dimension {
  /** オーバーワールドの次元ID */
  static readonly OVERWORLD = "minecraft:overworld";

  /** ネザーの次元ID */
  static readonly THE_NETHER = "minecraft:the_nether";

  /** エンドの次元ID */
  static readonly THE_END = "minecraft:the_end";

  // キーは読んだ位置
  // xPosやzPosが食い違うチャンクも、読んだ位置へ書き戻す
  readonly #chunkCache = new Map<string, Chunk>();
  readonly #writable: boolean;
  readonly #chunkRead: ChunkReadOptions | undefined;
  readonly #chunkWrite: ChunkWriteOptions | undefined;
  readonly #layout: WorldLayout;

  #regions: RegionFolder | undefined;
  #entities: RegionFolder | undefined;
  #poi: RegionFolder | undefined;
  #closed = false;

  /**
   * ワールドが内部で作る
   * 利用者は直接作らず、`MinecraftWorld.dimension()`で得る
   *
   * @internal
   */
  constructor(
    readonly id: string,
    readonly directory: string,
    options: WorldOpenOptions,
    layout: WorldLayout,
  ) {
    this.#writable = options.writable === true;
    this.#chunkRead = options.chunkRead;
    this.#chunkWrite = options.chunkWrite;
    this.#layout = layout;
  }

  /** キャッシュの`key`にあるのが`chunk`なら外し、外したかを返す */
  #forget(key: string, chunk: Chunk): boolean {
    // ほかのインスタンスはそのまま残す
    if (this.#chunkCache.get(key) !== chunk) {
      return false;
    }

    this.#chunkCache.delete(key);
    return true;
  }

  /**
   * 閉じたか
   *
   * @internal
   */
  get isClosed(): boolean {
    return this.#closed;
  }

  /**
   * 地形のリージョンフォルダ
   * 無ければundefined
   */
  get regionFolder(): RegionFolder | undefined {
    this.#regions = this.#folder(this.#regions, "region");
    return this.#regions;
  }

  /**
   * エンティティのリージョンフォルダ
   * 無ければundefined
   */
  get entityFolder(): RegionFolder | undefined {
    this.#entities = this.#folder(this.#entities, "entities");
    return this.#entities;
  }

  /**
   * POIのリージョンフォルダ
   * 無ければundefined
   */
  get poiFolder(): RegionFolder | undefined {
    this.#poi = this.#folder(this.#poi, "poi");
    return this.#poi;
  }

  /**
   * `data/minecraft/<name>.dat`を読む
   * 存在しなければundefined
   *
   * 次元ごとの`world_border` / `raids` / `chunk_tickets`などが入る
   * 26.1より前は`data/<name>.dat`を読む
   */
  dataFile(name: string): NbtCompound | undefined {
    this.#ensureOpen();
    const path = this.#layout.dataFilePath(this.directory, name);

    // 通常のファイルでなければ、無いものとする
    if (!isFile(path)) {
      return undefined;
    }

    return readFile(path).tag;
  }

  /** この次元に存在する全チャンクの座標を返す */
  chunkPositions(): ChunkPos[] {
    this.#ensureOpen();
    const folder = this.regionFolder;

    if (folder === undefined) {
      return [];
    }

    return folder.chunkPositions();
  }

  /**
   * チャンクを読む
   * 読み込んだチャンクはキャッシュされ、次回は同じインスタンスが返る
   */
  chunk(chunkX: number, chunkZ: number): Chunk | undefined {
    checkCoordinates(chunkX, 0, chunkZ);
    this.#ensureOpen();
    const key = `${chunkX},${chunkZ}`;
    const cached = this.#chunkCache.get(key);

    if (cached !== undefined) {
      return cached;
    }

    const folder = this.regionFolder;

    if (folder === undefined) {
      return undefined;
    }

    const nbt = folder.readChunk(chunkX, chunkZ);

    if (nbt === undefined) {
      return undefined;
    }

    const chunk = Chunk.fromNbt(nbt, this.#chunkRead);
    chunk.markRead(new ChunkPos(chunkX, chunkZ));
    this.#chunkCache.set(key, chunk);
    return chunk;
  }

  /**
   * チャンクを書き戻す
   *
   * `chunk()`が返したチャンクは読んだ位置へ書く
   * 読んだあとにxPosかzPosを書き換えたチャンクと、ほかのチャンクは、xPosとzPosの位置へ書く
   *
   * この次元のキャッシュにあるチャンクを読んだ位置へ書くと、そのチャンクはキャッシュに残る
   * ほかの場合は書いた位置のキャッシュを外すので、次の`chunk()`はリージョンから読み直す
   * xPosやzPosを書き換えて移したチャンクは、元の位置のキャッシュからも外す
   *
   * 別の次元やワールドが読んだチャンクは、変更の印も読んだ位置も変えないので、読んだ次元の`flush()`で未保存の変更を書ける
   * この次元のキャッシュから外れたチャンクも変えない
   * それ以外のチャンクは、書いたあとに変更の印を下ろす
   *
   * @throws SpringNbtError 同じ位置のキャッシュに別のチャンクがあり、未保存の変更を持つ場合（INVALID_ARGUMENT）
   */
  saveChunk(chunk: Chunk): void {
    this.#ensureOpen();
    this.#ensureWritable();
    const folder = this.regionFolder;

    if (folder === undefined) {
      throw SpringNbtError.invalidArgument(`region/ が無い次元には書き込めない: ${this.id}`);
    }

    const position = chunk.saveTarget();
    const key = `${position.x},${position.z}`;
    const cached = this.#chunkCache.get(key);

    // 別のチャンクに未保存の変更があれば、上書きで失わないようエラーにする
    if (cached !== undefined && cached !== chunk && cached.isModified) {
      throw SpringNbtError.invalidArgument(
        `チャンク (${position.x}, ${position.z}) には未保存の変更がある。先にflushすること`,
      );
    }

    folder.writeChunk(position.x, position.z, chunk.buildNbt(this.#chunkWrite));

    // このキャッシュのチャンクを読んだ位置へ書いたなら、そのまま使い続ける
    if (cached === chunk) {
      chunk.isModified = false;
      chunk.markRead(position);
      return;
    }

    // 書いた位置の古いチャンクは外し、次のchunk()で読み直す
    // 渡されたチャンクは別の次元で使い続けることがあるので、キャッシュに置かない
    this.#chunkCache.delete(key);
    const origin = chunk.readPosition;

    // どの次元のchunk()も返していないチャンクは、変更の印だけを下ろす
    if (origin === undefined) {
      chunk.isModified = false;
      return;
    }

    // xPosやzPosを書き換えて移したチャンクを元の位置のキャッシュに残すと、次のflushが元の位置へ書き戻す
    if (this.#forget(`${origin.x},${origin.z}`, chunk)) {
      chunk.isModified = false;
      chunk.markRead(position);
    }
  }

  /**
   * 絶対座標でブロックを取得する
   * チャンクが無ければundefined
   */
  getBlock(x: number, y: number, z: number): BlockState | undefined {
    checkCoordinates(x, y, z);
    const chunk = this.chunk(x >> 4, z >> 4);

    if (chunk === undefined) {
      return undefined;
    }

    return chunk.getBlock(x & 15, y, z & 15);
  }

  /**
   * 絶対座標でブロックを設定する
   *
   * `minecraft:oak_stairs[facing=north]`の形の文字列でも指定できる
   *
   * 変更したチャンクには印が付き、`flush()`でまとめて書き戻される
   * 本ライブラリはチャンクを新規生成しないので、チャンクが存在しない座標はエラーになる
   *
   * @throws SpringNbtError ブロックかプロパティの名前、またはプロパティの値が、
   * MUTF-8で65535バイトを超える場合（INVALID_ARGUMENT）など
   */
  setBlock(x: number, y: number, z: number, state: BlockState | string): void {
    checkCoordinates(x, y, z);
    this.#ensureWritable();
    const chunkX = x >> 4;
    const chunkZ = z >> 4;
    const chunk = this.chunk(chunkX, chunkZ);

    if (chunk === undefined) {
      throw SpringNbtError.invalidArgument(
        `チャンク (${chunkX}, ${chunkZ}) が存在しない。本ライブラリはチャンクを生成しない`,
      );
    }

    chunk.setBlock(x & 15, y, z & 15, state);
  }

  /**
   * 絶対座標でバイオームを取得する
   * 26.4以降の形式は1ブロックごと、26.3までの形式は4×4×4の単位
   */
  getBiome(x: number, y: number, z: number): string | undefined {
    checkCoordinates(x, y, z);
    const chunk = this.chunk(x >> 4, z >> 4);

    if (chunk === undefined) {
      return undefined;
    }

    return chunk.getBiome(x & 15, y, z & 15);
  }

  /**
   * 絶対座標でバイオームを設定する
   * 26.4以降の形式は1ブロックごと、26.3までの形式は4×4×4の単位
   *
   * @throws SpringNbtError バイオームの名前がMUTF-8で65535バイトを超える場合（INVALID_ARGUMENT）など
   */
  setBiome(x: number, y: number, z: number, biome: string): void {
    checkCoordinates(x, y, z);
    this.#ensureWritable();
    const chunkX = x >> 4;
    const chunkZ = z >> 4;
    const chunk = this.chunk(chunkX, chunkZ);

    if (chunk === undefined) {
      throw SpringNbtError.invalidArgument(
        `チャンク (${chunkX}, ${chunkZ}) が存在しない。本ライブラリはチャンクを生成しない`,
      );
    }

    chunk.setBiome(x & 15, y, z & 15, biome);
  }

  /**
   * 変更したチャンクをすべて書き戻し、リージョンをディスクへ反映する
   *
   * 1つのチャンクやフォルダで失敗しても残りを試し、最初のエラーを投げる
   * リージョンを開けないか書き込めなければ、そのリージョンの残りのチャンクは飛ばす
   * 書けなかったチャンクと飛ばしたチャンクの変更の印は残る
   */
  flush(): void {
    this.#ensureOpen();

    if (!this.#writable) {
      return;
    }

    const targets: Array<{ position: ChunkPos; chunk: Chunk }> = [];

    // 印の立っているチャンクだけを、読んだ位置と組にして集める
    for (const [key, chunk] of this.#chunkCache) {
      if (chunk.isModified) {
        const [chunkX, chunkZ] = key.split(",").map(Number);
        targets.push({ position: new ChunkPos(chunkX!, chunkZ!), chunk });
      }
    }

    // 順番がばらばらだと、開いておけるリージョンの数を超えたときに同じリージョンを何度も書き出す
    targets.sort((left, right) => compareWriteOrder(left.position, right.position));
    let firstError: SpringNbtError | undefined;
    // 開けないか書き込めないと分かったリージョン
    // 同じリージョンのチャンクは続けて並んでいるので、直前の1つだけを覚える
    let blockedRegion: string | undefined;

    // 失敗したチャンクがあっても、残りを読んだ位置へ書き戻す
    for (const { position, chunk } of targets) {
      const regionKey = position.region.key;

      // 同じリージョンの残りは何度試しても書けない
      if (regionKey === blockedRegion) {
        continue;
      }

      firstError = attempt(firstError, () => {
        // NBTにできないのはそのチャンクだけの失敗なので、リージョンを用意する前に作る
        const nbt = chunk.buildNbt(this.#chunkWrite);
        let file: RegionFile;

        try {
          file = writableRegion(this.regionFolder!, position.x, position.z);
        } catch (error) {
          blockedRegion = regionKey;
          throw error;
        }

        file.writeChunk(position.x, position.z, nbt);
        chunk.isModified = false;
      });
    }

    firstError = this.#flushFolders(firstError);

    // すべて試してから、最初のエラーを知らせる
    if (firstError !== undefined) {
      throw firstError;
    }
  }

  /**
   * 変更を書き戻してから閉じる
   *
   * 書き戻しやフォルダを閉じる処理で失敗しても残りをすべて試し、最初のエラーを投げる
   * 失敗した場合は次元を閉じた扱いにしないので、もう一度呼べばやり直せる
   */
  close(): void {
    if (this.#closed) {
      return;
    }

    let firstError: SpringNbtError | undefined;

    // 書き込みで開いた次元は、閉じる前に書き戻す
    if (this.#writable) {
      firstError = attempt(firstError, () => this.flush());
    }

    firstError = this.#closeFolders(firstError);

    // 失敗があれば、次元を閉じた扱いにせず最初のエラーを知らせる
    if (firstError !== undefined) {
      throw firstError;
    }

    this.#chunkCache.clear();
    this.#closed = true;
  }

  /** 開いているフォルダだけを書き出し、ここまでで最初のエラーを返す */
  #flushFolders(firstError: SpringNbtError | undefined): SpringNbtError | undefined {
    // 開いているフォルダだけを書き出す
    for (const folder of [this.#regions, this.#entities, this.#poi]) {
      if (folder !== undefined) {
        firstError = attempt(firstError, () => folder.flush());
      }
    }

    return firstError;
  }

  /**
   * 開いているフォルダだけを閉じ、ここまでで最初のエラーを返す
   * 閉じられたフォルダは手放して次に使うときに開き直し、失敗したフォルダは残す
   */
  #closeFolders(firstError: SpringNbtError | undefined): SpringNbtError | undefined {
    firstError = attempt(firstError, () => {
      this.#regions = closeFolder(this.#regions);
    });
    firstError = attempt(firstError, () => {
      this.#entities = closeFolder(this.#entities);
    });
    firstError = attempt(firstError, () => {
      this.#poi = closeFolder(this.#poi);
    });
    return firstError;
  }

  /**
   * フォルダを遅延して開く
   * 存在しなければundefinedのまま
   */
  #folder(slot: RegionFolder | undefined, name: string): RegionFolder | undefined {
    this.#ensureOpen();

    if (slot !== undefined) {
      return slot;
    }

    const path = join(this.directory, name);

    // 生成されていない次元にはディレクトリ自体が無い
    // ディレクトリでないもの（通常のファイルなど）がある場合も、無いものとする
    if (!isDirectory(path) && !this.#writable) {
      return undefined;
    }

    let mode = RegionFileMode.ReadOnly;

    if (this.#writable) {
      mode = RegionFileMode.ReadWrite;
    }

    return RegionFolder.open(path, mode);
  }

  #ensureWritable(): void {
    if (!this.#writable) {
      throw SpringNbtError.invalidArgument("読み取り専用で開いたワールドには書き込めない");
    }
  }

  #ensureOpen(): void {
    if (this.#closed) {
      throw SpringNbtError.invalidArgument("既に閉じられた次元");
    }
  }
}

/**
 * Minecraft Java版のセーブデータ1つ分
 *
 * 26.1以降は構成が大きく変わっており、標準の3次元も`dimensions/<名前空間>/<パス>/`の下に並ぶ
 * それより前の構成も、`level.dat`のDataVersionで見分けて読み書きできる
 */
export class MinecraftWorld {
  readonly #dimensions = new Map<string, Dimension>();
  readonly #options: WorldOpenOptions;
  readonly #layout: WorldLayout;
  #closed = false;

  private constructor(
    readonly directory: string,
    options: WorldOpenOptions,
    readonly level: LevelData,
  ) {
    this.#layout = layoutOf(level);
    this.#options = withFormatDataVersion(options);
  }

  /**
   * ワールドを開く
   *
   * @throws SpringNbtError `formatDataVersion`が1519未満の場合（INVALID_ARGUMENT）、
   * ディレクトリか`level.dat`が無い場合と、`level.dat`が通常のファイルでない場合（IO）など
   */
  static open(directory: string, options: WorldOpenOptions = {}): MinecraftWorld {
    if (!existsSync(directory) || !statSync(directory).isDirectory()) {
      throw new SpringNbtError(ErrorCode.Io, `ワールドディレクトリが無い: ${directory}`);
    }

    const levelPath = join(directory, "level.dat");

    // FIFOは開くと止まるので、通常のファイルだけを読む
    if (!isFile(levelPath)) {
      throw new SpringNbtError(ErrorCode.Io, `level.dat が無いか、通常のファイルでない: ${levelPath}`);
    }

    // 書き込むなら、Minecraftが起動中でないことを先に確かめる
    if (options.writable === true && options.ignoreSessionLock !== true) {
      checkSessionLock(directory);
    }

    return new MinecraftWorld(directory, options, new LevelData(readFile(levelPath), options.formatDataVersion));
  }

  /**
   * `data/minecraft/<name>.dat`を読む
   * 存在しなければundefined
   *
   * 26.1以降は`game_rules` / `weather` / `world_gen_settings`などがこの形で`level.dat`から分離されている
   * 26.1より前は`data/<name>.dat`を読む
   */
  dataFile(name: string): NbtCompound | undefined {
    this.#ensureOpen();
    const path = this.#layout.dataFilePath(this.directory, name);

    // 通常のファイルでなければ、無いものとする
    if (!isFile(path)) {
      return undefined;
    }

    return readFile(path).tag;
  }

  /**
   * 存在する次元のIDを返す
   * 26.1より前は標準の3次元を固定の順で先に並べ、データパックの次元を`dimensions/`から探す
   */
  dimensionIds(): string[] {
    this.#ensureOpen();
    return this.#layout.dimensionIds(this.directory);
  }

  /**
   * 次元を得る
   * ディレクトリが無ければundefined
   */
  dimension(dimensionId: string): Dimension | undefined {
    this.#ensureOpen();
    const normalized = normalizeDimensionId(dimensionId);
    const cached = this.#dimensions.get(normalized);

    // 閉じられた次元は使えないので、開き直す
    if (cached !== undefined && !cached.isClosed) {
      return cached;
    }

    // 存在しない次元はundefinedのまま
    if (!this.#layout.hasDimension(this.directory, normalized)) {
      return undefined;
    }

    const path = this.#layout.dimensionDirectory(this.directory, normalized);
    const opened = new Dimension(normalized, path, this.#options, this.#layout);
    this.#dimensions.set(normalized, opened);
    return opened;
  }

  /** プレイヤーのUUID一覧 */
  playerIds(): string[] {
    this.#ensureOpen();
    const path = this.#layout.playerDirectory(this.directory);

    // フォルダが無いか、通常のファイルなどに置き換わっていれば、プレイヤーはいない
    if (!isDirectory(path)) {
      return [];
    }

    const found: string[] = [];
    let names: string[];

    try {
      names = readdirSync(path);
    } catch (error) {
      throw new SpringNbtError(ErrorCode.Io, `プレイヤーのフォルダを走査できない: ${path}`, { cause: error });
    }

    // <uuid>.datの名前部分がUUIDにあたる
    for (const name of names) {
      // 拡張子は小文字の.datだけを対象にし、同じ名前のフォルダなどは除く
      if (name.endsWith(".dat") && isFile(join(path, name))) {
        found.push(name.slice(0, -4));
      }
    }

    found.sort();
    return found;
  }

  /**
   * プレイヤーデータを読む
   * 存在しなければundefined
   */
  player(uuid: string): NbtCompound | undefined {
    this.#ensureOpen();
    const path = join(this.#layout.playerDirectory(this.directory), `${uuid}.dat`);

    // 通常のファイルでなければ、無いものとする
    if (!isFile(path)) {
      return undefined;
    }

    return readFile(path).tag;
  }

  /**
   * `level.dat`を書き戻す
   *
   * `level.dat`がおかしくなるとワールド全体が開けなくなるため、リージョンファイルと同じ手順で置き換える
   * 今の`level.dat`の内容と新しい内容を一時ファイルに書いてから、`level.dat_old`、`level.dat`の順に名前を変える
   * どちらも、書き込み禁止のファイルでも置き換える
   * シンボリックリンクはリンクを残し、リンク先を置き換える
   *
   * @throws {SpringNbtError} 書き出せない場合と、`level.dat`か`level.dat_old`がフォルダの場合（IO）
   */
  saveLevel(): void {
    this.#ensureOpen();

    if (this.#options.writable !== true) {
      throw SpringNbtError.invalidArgument("読み取り専用で開いたワールドには書き込めない");
    }

    const path = join(this.directory, "level.dat");
    const encoded = writeBytes(this.level.toNamedTag());

    try {
      // 何かを変える前に、2つとも置き換えられる場所かを確かめる
      const target = levelFileTarget(path);
      const backup = levelFileTarget(`${path}_old`);
      const writes: FileWrite[] = [{ path: target, data: encoded }];

      // 今のlevel.datがあれば、その内容を先にlevel.dat_oldへ置く
      // 開いたあとでFIFOなどに変わっていると読む操作が止まるので、通常のファイルだけを読む
      if (isFile(target)) {
        const write: FileWrite = { path: backup, data: readFileSync(target) };

        // level.dat_oldがまだ無ければ、level.datの所有者と権限を引き継ぐ
        if (statEntry(backup) === undefined) {
          write.attributesFrom = target;
        }

        writes.unshift(write);
      }

      withReplaceable(writes.map((write) => write.path), () => replaceFiles(writes));
    } catch (error) {
      // ライブラリのエラーは、分類を変えずにそのまま伝える
      if (error instanceof SpringNbtError) {
        throw error;
      }

      throw new SpringNbtError(ErrorCode.Io, `level.dat を書けない: ${path}`, { cause: error });
    }
  }

  /**
   * 開いている次元をすべて閉じる
   *
   * 1つの次元で失敗しても残りをすべて閉じてから、最初のエラーを投げる
   * 失敗した場合はワールドを閉じた扱いにしないので、もう一度呼べばやり直せる
   */
  close(): void {
    if (this.#closed) {
      return;
    }

    let firstError: SpringNbtError | undefined;

    // 閉じ終わった次元のcloseは何もしないので、呼び直すと残りだけを閉じる
    for (const dimension of this.#dimensions.values()) {
      firstError = attempt(firstError, () => dimension.close());
    }

    // 失敗があれば、ワールドを閉じた扱いにせず最初のエラーを知らせる
    if (firstError !== undefined) {
      throw firstError;
    }

    this.#dimensions.clear();
    this.#closed = true;
  }

  #ensureOpen(): void {
    if (this.#closed) {
      throw SpringNbtError.invalidArgument("既に閉じられたワールド");
    }
  }
}

/**
 * `session.lock`を確認する（TypeScript版では何もしない）
 *
 * Minecraftは起動中このファイルのロックを保持し続けるので、本来は「ロックを取れるか」で判定する
 * しかしNodeには移植性のあるファイルロックの手段が無く、ファイルの存在自体は起動していなくても残るため、
 * 存在確認だけでは何も判定できない
 *
 * 誤った判定を返すよりは何もしないほうが安全なので、確認せずに進める
 */
function checkSessionLock(directory: string): void {
  void directory;
}

/**
 * ワールドで世代を指定されていれば、チャンクの読み込みにも同じ指定を入れた複製を返す
 * 渡されたオプションは書き換えない
 */
function withFormatDataVersion(options: WorldOpenOptions): WorldOpenOptions {
  // 指定が無ければ、チャンクごとの指定やチャンク自身のDataVersionに任せる
  if (options.formatDataVersion === undefined) {
    return options;
  }

  return { ...options, chunkRead: { ...options.chunkRead, formatDataVersion: options.formatDataVersion } };
}

/** 名前空間が省略されていたら`minecraft:`を補う */
function normalizeDimensionId(dimensionId: string): string {
  if (dimensionId.includes(":")) {
    return dimensionId;
  }

  return `minecraft:${dimensionId}`;
}
