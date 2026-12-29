/**
 * Minecraft Java版のセーブデータ1つ分と、その中の次元
 *
 * 26.1以降は構成が大きく変わっており、標準の3次元も`dimensions/<名前空間>/<パス>/`の下に並ぶ
 * それより前の構成も、`level.dat`のDataVersionで見分けて読み書きできる
 */

import {
  closeSync,
  copyFileSync,
  existsSync,
  fsyncSync,
  openSync,
  readdirSync,
  renameSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";

import { ChunkPos, RegionFileMode, RegionFolder } from "../anvil/index.js";
import { ErrorCode, SpringNbtError } from "../errors.js";
import { NamedTag, NbtCompound, readFile, writeBytes } from "../nbt/index.js";
import { checkCoordinates } from "./blockPos.js";
import { Chunk, ChunkReadOptions, ChunkWriteOptions } from "./chunk.js";
import { BlockState } from "./blockState.js";
import { WorldLayout } from "./worldLayout.js";

/** `LevelData`が決めた構成の世代 */
const LEVEL_LAYOUTS = new WeakMap<LevelData, WorldLayout>();

/** `LevelData`が決めた構成の世代を引く */
function layoutOf(level: LevelData): WorldLayout {
  return LEVEL_LAYOUTS.get(level)!;
}

/**
 * 通常のファイルか
 * 調べられないものはファイルでないとみなす
 */
function isFile(path: string): boolean {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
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
   * 26.1より前の`level.dat`には無いので、`UnsupportedFeature`になる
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

  /** キャッシュの`key`にあるのが`chunk`なら外す */
  #forget(key: string, chunk: Chunk): void {
    // ほかのインスタンスはそのまま残す
    if (this.#chunkCache.get(key) === chunk) {
      this.#chunkCache.delete(key);
    }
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
   * チャンクを書き戻し、キャッシュをそのチャンクに置き換える
   *
   * `chunk()`が返したチャンクは読んだ位置へ書く
   * 読んだあとにxPosかzPosを書き換えたチャンクと、ほかのチャンクは、xPosとzPosの位置へ書く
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
    chunk.isModified = false;

    // 別の位置へ移したチャンクを元の位置のキャッシュに残すと、次のflushが元の位置へ書き戻す
    if (chunk.readPosition !== undefined && !chunk.readPosition.equals(position)) {
      this.#forget(`${chunk.readPosition.x},${chunk.readPosition.z}`, chunk);
    }

    chunk.markRead(position);
    this.#chunkCache.set(key, chunk);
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

  /** 変更したチャンクをすべて書き戻し、リージョンをディスクへ反映する */
  flush(): void {
    this.#ensureOpen();

    if (!this.#writable) {
      return;
    }

    // 印の立っているチャンクだけを、読んだ位置へ書き戻す
    for (const [key, chunk] of this.#chunkCache) {
      if (chunk.isModified) {
        const [chunkX, chunkZ] = key.split(",").map(Number);
        this.regionFolder!.writeChunk(chunkX!, chunkZ!, chunk.buildNbt(this.#chunkWrite));
        chunk.isModified = false;
      }
    }

    this.#flushFolders();
  }

  /** 変更を書き戻してから閉じる */
  close(): void {
    if (this.#closed) {
      return;
    }

    if (this.#writable) {
      this.flush();
    }

    this.#closeFolders();
    this.#chunkCache.clear();
    this.#closed = true;
  }

  /** 開いているフォルダだけを書き出す */
  #flushFolders(): void {
    // 開いているフォルダだけを書き出す
    for (const folder of [this.#regions, this.#entities, this.#poi]) {
      if (folder !== undefined) {
        folder.flush();
      }
    }
  }

  /** 開いているフォルダだけを閉じる */
  #closeFolders(): void {
    // 開いているフォルダだけを閉じる
    for (const folder of [this.#regions, this.#entities, this.#poi]) {
      if (folder !== undefined) {
        folder.close();
      }
    }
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
    if (!existsSync(path) && !this.#writable) {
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
   * @throws SpringNbtError `formatDataVersion`が1519未満の場合など
   */
  static open(directory: string, options: WorldOpenOptions = {}): MinecraftWorld {
    if (!existsSync(directory) || !statSync(directory).isDirectory()) {
      throw new SpringNbtError(ErrorCode.Io, `ワールドディレクトリが無い: ${directory}`);
    }

    const levelPath = join(directory, "level.dat");

    if (!existsSync(levelPath)) {
      throw new SpringNbtError(ErrorCode.Io, `level.dat が無い: ${levelPath}`);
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

    if (!existsSync(path)) {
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
   * `level.dat`がおかしくなるとワールド全体が開けなくなるため、
   * 一時ファイルへ書いて内容をディスクへ確実に書き出してから、既存の`level.dat`を`level.dat_old`へ退避し、最後に置き換える
   */
  saveLevel(): void {
    this.#ensureOpen();

    if (this.#options.writable !== true) {
      throw SpringNbtError.invalidArgument("読み取り専用で開いたワールドには書き込めない");
    }

    const path = join(this.directory, "level.dat");
    const temporary = `${path}.tmp`;
    const backup = `${path}_old`;

    const encoded = writeBytes(this.level.toNamedTag());

    try {
      // 一時ファイルへ書き、置き換える前に内容をディスクへ確実に書き出す
      const descriptor = openSync(temporary, "w");

      try {
        writeFileSync(descriptor, encoded);
        fsyncSync(descriptor);
      } finally {
        closeSync(descriptor);
      }

      // 既存のlevel.datは、置き換える前にlevel.dat_oldへ退避する
      if (existsSync(path)) {
        copyFileSync(path, backup);
      }

      renameSync(temporary, path);
    } catch (error) {
      throw new SpringNbtError(ErrorCode.Io, `level.dat を書けない: ${path}`, { cause: error });
    }
  }

  /** 開いている次元をすべて閉じる */
  close(): void {
    if (this.#closed) {
      return;
    }

    // 開いている次元をすべて閉じる
    for (const dimension of this.#dimensions.values()) {
      dimension.close();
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
