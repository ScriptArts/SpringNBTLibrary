/**
 * NBTのファイル・バイト列からの読み書き
 */

import { readFileSync, writeFileSync } from "node:fs";
import { deflateSync, gzipSync, constants as zlibConstants } from "node:zlib";

import { ErrorCode, SpringNbtError } from "../errors.js";
import { gunzip, unzlib } from "./_inflate.js";
import * as mutf8 from "./mutf8.js";
import {
  NbtByte,
  NbtByteArray,
  NbtCompound,
  NbtDouble,
  NbtInt,
  NbtIntArray,
  NbtList,
  NbtLong,
  NbtLongArray,
  NbtShort,
  NbtString,
  NbtTag,
  TagType,
  float32BitsOf,
  float32FromBits,
  tagTypeAsString,
  tagTypeFromId,
} from "./tag.js";

/** NBTのルートタグの並び方 */
export enum NbtFormat {
  /**
   * ファイル形式
   * ルートは「タグID + 名前長 + 名前 + ペイロード」の順に並ぶ
   */
  Java = "java",
  /**
   * ネットワーク形式 (1.20.2以降)
   * ルートに名前が付かない
   */
  Network = "network",
}

/** 圧縮方式 */
export enum Compression {
  /** 無圧縮 */
  None = "none",
  /** GZip (RFC 1952) */
  Gzip = "gzip",
  /** Zlib (RFC 1950) */
  Zlib = "zlib",
  /**
   * 先頭バイトから自動判定する
   * 読み込み時のみ指定できる
   */
  Auto = "auto",
}

/** ルート名とルートタグの組 */
export class NamedTag {
  constructor(
    readonly name: string,
    readonly tag: NbtCompound,
  ) {}

  /**
   * 人が読むための表現
   * 中身の形式は決めていない
   */
  toString(): string {
    return `NamedTag("${this.name}", ${this.tag})`;
  }
}

/** NBT読み込みのオプション */
export interface NbtReadOptions {
  /**
   * ルートタグの並び方
   * 既定は{@link NbtFormat.Java}
   */
  format?: NbtFormat;
  /**
   * 圧縮方式
   * 既定は{@link Compression.Auto}
   */
  compression?: Compression;
  /**
   * ネストの深さ上限
   * 既定は512
   */
  maxDepth?: number;
  /**
   * 展開後の総バイト数の上限
   * 圧縮されたデータを展開するときだけ調べる
   * 負値なら無制限
   * 既定は-1
   */
  maxDecompressedSize?: number;
}

/** NBT書き込みのオプション */
export interface NbtWriteOptions {
  /**
   * ルートタグの並び方
   * 既定は{@link NbtFormat.Java}
   */
  format?: NbtFormat;
  /**
   * 圧縮方式
   * 既定は{@link Compression.Gzip}
   */
  compression?: Compression;
  /**
   * ネストの深さ上限
   * これより深いデータは書き出さない
   * 既定は512
   */
  maxDepth?: number;
}

/**
 * 位置を指定した読み込みの結果
 *
 * 読んだタグと、その直後の位置を持つ
 * 続けて読むときは`end`を次の開始位置として渡す
 */
export interface NbtReadResult {
  /** 読んだタグ */
  tag: NamedTag;
  /** 読み終わった直後の位置 */
  end: number;
}

const DEFAULT_MAX_DEPTH = 512;

// ---------------------------------------------------------------------------
// 読み込み
// ---------------------------------------------------------------------------

/**
 * 展開済みのバイト列からNBTを読み出す
 *
 * 入力全体をあらかじめメモリに持つ設計にしている
 * 「宣言された長さが残り入力長を超えていないか」を確保前に検査できるようにするため
 */
class Reader {
  readonly #data: Uint8Array;
  readonly #view: DataView;
  readonly #maxDepth: number;
  #position = 0;

  constructor(data: Uint8Array, maxDepth: number, start = 0) {
    this.#data = data;
    this.#view = new DataView(data.buffer, data.byteOffset, data.byteLength);
    this.#maxDepth = maxDepth;
    this.#position = start;
  }

  get #remaining(): number {
    return this.#data.length - this.#position;
  }

  /** 次に読む位置 */
  get position(): number {
    return this.#position;
  }

  /** まだ読んでいないバイトが残っているか */
  get hasMore(): boolean {
    return this.#remaining > 0;
  }

  /** ルートタグを読み、末尾に余りが無いことを確かめる */
  readRoot(format: NbtFormat): NamedTag {
    const tag = this.readRootTag(format);

    // 末尾に余分なバイトが残っていたら、読み違えている可能性が高い
    if (this.#remaining !== 0) {
      throw SpringNbtError.malformed(
        `ルートタグの後に ${this.#remaining} バイトの余分な入力がある`,
      );
    }

    return tag;
  }

  /**
   * ルートタグを1つ読む
   * 形式によって名前の有無が変わる
   */
  readRootTag(format: NbtFormat): NamedTag {
    const type = tagTypeFromId(this.#readByte());

    // Java版のファイル形式でもネットワーク形式でも、ルートは必ずTAG_Compound
    if (type !== TagType.Compound) {
      throw SpringNbtError.malformed(
        `ルートタグは compound でなければならないが ${tagTypeAsString(type)} だった`,
      );
    }

    let name: string;
    if (format === NbtFormat.Java) {
      // ファイル形式のルートには名前が付く（通常は空文字列）
      name = requireUtf8Representable(this.#readString(), "ルート名");
    } else {
      // ネットワーク形式 (1.20.2+) のルートに名前は無い
      name = "";
    }

    const root = this.#readCompoundPayload(1);
    return new NamedTag(name, root);
  }

  #readPayload(type: TagType, depth: number): NbtTag {
    // 深さ上限は型を問わず、ペイロードを読む前に検査する
    if (depth > this.#maxDepth) {
      throw SpringNbtError.limitExceeded(`ネストが深すぎる (上限 ${this.#maxDepth})`);
    }

    switch (type) {
      case TagType.Byte:
        return new NbtByte(this.#take(1, (offset) => this.#view.getInt8(offset)));
      case TagType.Short:
        return new NbtShort(this.#take(2, (offset) => this.#view.getInt16(offset, false)));
      case TagType.Int:
        return new NbtInt(this.#take(4, (offset) => this.#view.getInt32(offset, false)));
      case TagType.Long:
        return new NbtLong(this.#take(8, (offset) => this.#view.getBigInt64(offset, false)));
      case TagType.Float:
        // NaNのビットパターンを保つため、値ではなくビットとして読む
        return float32FromBits(this.#take(4, (offset) => this.#view.getInt32(offset, false)));
      case TagType.Double:
        return new NbtDouble(this.#take(8, (offset) => this.#view.getFloat64(offset, false)));
      case TagType.ByteArray:
        return new NbtByteArray(this.#readByteArrayPayload());
      case TagType.String:
        return new NbtString(this.#readString());
      case TagType.List:
        return this.#readListPayload(depth);
      case TagType.Compound:
        return this.#readCompoundPayload(depth);
      case TagType.IntArray:
        return new NbtIntArray(this.#readIntArrayPayload());
      case TagType.LongArray:
        return new NbtLongArray(this.#readLongArrayPayload());
      default:
        throw SpringNbtError.malformed("TAG_End のペイロードを読もうとした");
    }
  }

  #readCompoundPayload(depth: number): NbtCompound {
    const compound = new NbtCompound();

    // TAG_Endが現れるまで名前付きタグを読み続ける
    for (;;) {
      const type = tagTypeFromId(this.#readByte());

      if (type === TagType.End) {
        return compound;
      }

      const name = requireUtf8Representable(this.#readString(), "Compound のキー");
      compound.set(name, this.#readPayload(type, depth + 1));
    }
  }

  #readListPayload(depth: number): NbtList {
    const elementType = tagTypeFromId(this.#readByte());
    const count = this.#readLength();

    if (elementType === TagType.End) {
      // 要素型Endのリストは空でなければならない
      if (count !== 0) {
        throw SpringNbtError.malformed(`要素型 End のリストに ${count} 個の要素が宣言されている`);
      }

      return new NbtList(TagType.End);
    }

    // 1要素の最小バイト数から、宣言された個数が入力に収まるかを先に検査する
    this.#ensureAvailable(count * minimumPayloadSize(elementType));

    const list = new NbtList(elementType);

    // 宣言された個数だけペイロードを読む
    for (let index = 0; index < count; index++) {
      list.add(this.#readPayload(elementType, depth + 1));
    }

    return list;
  }

  #readByteArrayPayload(): Int8Array {
    const count = this.#readLength();
    this.#ensureAvailable(count);

    const result = new Int8Array(count);

    // バイト単位でそのまま写す
    for (let index = 0; index < count; index++) {
      result[index] = this.#view.getInt8(this.#position + index);
    }

    this.#position += count;
    return result;
  }

  #readIntArrayPayload(): Int32Array {
    const count = this.#readLength();
    this.#ensureAvailable(count * 4);

    const result = new Int32Array(count);

    // 4バイトずつビッグエンディアンで読む
    for (let index = 0; index < count; index++) {
      result[index] = this.#view.getInt32(this.#position + index * 4, false);
    }

    this.#position += count * 4;
    return result;
  }

  #readLongArrayPayload(): BigInt64Array {
    const count = this.#readLength();
    this.#ensureAvailable(count * 8);

    const result = new BigInt64Array(count);

    // 8バイトずつビッグエンディアンで読む
    for (let index = 0; index < count; index++) {
      result[index] = this.#view.getBigInt64(this.#position + index * 8, false);
    }

    this.#position += count * 8;
    return result;
  }

  /** MUTF-8の文字列（u16の長さ + 本体）を読む */
  #readString(): string {
    const length = this.#take(2, (offset) => this.#view.getUint16(offset, false));
    this.#ensureAvailable(length);

    const text = mutf8.decode(this.#data, this.#position, length);
    this.#position += length;
    return text;
  }

  /**
   * 配列・リストの長さフィールドを読む
   * 負値は不正
   */
  #readLength(): number {
    const length = this.#take(4, (offset) => this.#view.getInt32(offset, false));

    // 長さはi32だが、負値は仕様上ありえない
    if (length < 0) {
      throw SpringNbtError.malformed(`長さが負値: ${length}`);
    }

    return length;
  }

  #readByte(): number {
    this.#ensureAvailable(1);
    const value = this.#data[this.#position];
    this.#position += 1;
    return value;
  }

  /** 指定バイト数を読み進めて値を取り出す */
  #take<T>(count: number, read: (offset: number) => T): T {
    this.#ensureAvailable(count);
    const value = read(this.#position);
    this.#position += count;
    return value;
  }

  /**
   * 残り入力が必要バイト数を満たすか検査する
   * メモリを確保する前に呼ぶ
   */
  #ensureAvailable(required: number): void {
    if (required > this.#remaining) {
      throw SpringNbtError.malformed(
        `入力が足りない: ${required} バイト必要だが残り ${this.#remaining} バイト`,
      );
    }
  }
}

/**
 * その型のペイロードが最低何バイトになるかを返す
 * 長さの先行検証に使う
 */
function minimumPayloadSize(type: TagType): number {
  switch (type) {
    case TagType.Byte:
      return 1;
    case TagType.Short:
      return 2;
    case TagType.Int:
    case TagType.Float:
      return 4;
    case TagType.Long:
    case TagType.Double:
      return 8;
    // 長さフィールドの4バイトは必ずある
    case TagType.ByteArray:
    case TagType.IntArray:
    case TagType.LongArray:
      return 4;
    // 長さフィールドの2バイトは必ずある
    case TagType.String:
      return 2;
    // 要素型1バイト + 個数4バイト
    case TagType.List:
      return 5;
    // 終端のTAG_End 1バイトは必ずある
    default:
      return 1;
  }
}

/**
 * キーやルート名として使える文字列か検査する
 *
 * 値と違い、キーには孤立サロゲートを許さない
 * Minecraftが書き出すキーはASCIIの識別子のみで、
 * 孤立サロゲートが現れるのはデータ破損を意味する
 */
function requireUtf8Representable(text: string, role: string): string {
  // 対にならないサロゲートが含まれていないか調べる
  for (let index = 0; index < text.length; index++) {
    const unit = text.charCodeAt(index);

    if (unit >= 0xd800 && unit <= 0xdbff) {
      let next = 0;

      if (index + 1 < text.length) {
        next = text.charCodeAt(index + 1);
      }

      if (next >= 0xdc00 && next <= 0xdfff) {
        index += 1;
      } else {
        throw SpringNbtError.malformed(`${role}が UTF-8 に写せない（孤立サロゲートを含む）`);
      }
    } else if (unit >= 0xdc00 && unit <= 0xdfff) {
      throw SpringNbtError.malformed(`${role}が UTF-8 に写せない（孤立サロゲートを含む）`);
    }
  }

  return text;
}

// ---------------------------------------------------------------------------
// 書き込み
// ---------------------------------------------------------------------------

/**
 * NBTを展開済みのバイト列へ書き出す
 *
 * 出力は一意でなければならない（ラウンドトリップ検証が成立するため）
 * Compoundは挿入順のまま、浮動小数点はビットパターンのまま書き出す
 */
class Writer {
  #chunks: Uint8Array[] = [];
  #scratch = new DataView(new ArrayBuffer(8));
  readonly #maxDepth: number;

  constructor(maxDepth: number) {
    this.#maxDepth = maxDepth;
  }

  /**
   * ルートタグを1つ書き出す
   * 形式によって名前の有無が変わる
   */
  writeRoot(named: NamedTag, format: NbtFormat): Uint8Array {
    this.#pushByte(TagType.Compound);

    if (format === NbtFormat.Java) {
      // ファイル形式のルートには名前が付く
      this.#writeString(named.name);
    }

    this.#writeCompoundPayload(named.tag, 1);
    return this.#concat();
  }

  #writePayload(tag: NbtTag, depth: number): void {
    // 読み込みと同じ数え方で、深さの上限を超えるタグは書き出さない
    if (depth > this.#maxDepth) {
      throw SpringNbtError.limitExceeded(`ネストが深すぎる (上限 ${this.#maxDepth})`);
    }

    switch (tag.type) {
      case TagType.Byte:
        this.#pushByte(tag.value & 0xff);
        break;
      case TagType.Short:
        this.#writeScalar(2, (view) => view.setInt16(0, tag.value, false));
        break;
      case TagType.Int:
        this.#writeScalar(4, (view) => view.setInt32(0, tag.value, false));
        break;
      case TagType.Long:
        this.#writeScalar(8, (view) => view.setBigInt64(0, tag.value, false));
        break;
      case TagType.Float:
        // NaNや-0.0を保つため、値ではなくビットパターンを書く
        this.#writeScalar(4, (view) => view.setInt32(0, float32BitsOf(tag), false));
        break;
      case TagType.Double:
        this.#writeScalar(8, (view) => view.setFloat64(0, tag.value, false));
        break;
      case TagType.ByteArray:
        this.#writeScalar(4, (view) => view.setInt32(0, tag.value.length, false));
        this.#chunks.push(new Uint8Array(tag.value.buffer.slice(tag.value.byteOffset, tag.value.byteOffset + tag.value.byteLength)));
        break;
      case TagType.String:
        this.#writeString(tag.value);
        break;
      case TagType.List:
        this.#writeListPayload(tag, depth);
        break;
      case TagType.Compound:
        this.#writeCompoundPayload(tag, depth);
        break;
      case TagType.IntArray:
        this.#writeScalar(4, (view) => view.setInt32(0, tag.value.length, false));

        // 4バイトずつビッグエンディアンで書く
        for (const value of tag.value) {
          this.#writeScalar(4, (view) => view.setInt32(0, value, false));
        }

        break;
      case TagType.LongArray:
        this.#writeScalar(4, (view) => view.setInt32(0, tag.value.length, false));

        // 8バイトずつビッグエンディアンで書く
        for (const value of tag.value) {
          this.#writeScalar(8, (view) => view.setBigInt64(0, value, false));
        }

        break;
      default:
        throw SpringNbtError.malformed("書き出せないタグ");
    }
  }

  #writeCompoundPayload(compound: NbtCompound, depth: number): void {
    // 挿入順のまま「タグID + 名前 + ペイロード」を並べる
    for (const [key, value] of compound.entries()) {
      this.#pushByte(value.type);
      this.#writeString(key);
      this.#writePayload(value, depth + 1);
    }

    this.#pushByte(TagType.End);
  }

  #writeListPayload(list: NbtList, depth: number): void {
    this.#pushByte(list.elementType);
    this.#writeScalar(4, (view) => view.setInt32(0, list.size, false));

    // 要素型は共通なので、ペイロードだけを並べる
    for (const item of list) {
      this.#writePayload(item, depth + 1);
    }
  }

  #writeString(text: string): void {
    const encoded = mutf8.encode(text);

    // 長さフィールドはu16
    // キー名は素のstringなのでここでも検査する
    if (encoded.length > mutf8.MAX_BYTE_LENGTH) {
      throw SpringNbtError.invalidArgument(
        `文字列が長すぎる: MUTF-8 で ${encoded.length} バイト (上限 ${mutf8.MAX_BYTE_LENGTH})`,
      );
    }

    this.#writeScalar(2, (view) => view.setUint16(0, encoded.length, false));
    this.#chunks.push(encoded);
  }

  #writeScalar(size: number, write: (view: DataView) => void): void {
    write(this.#scratch);
    this.#chunks.push(new Uint8Array(this.#scratch.buffer.slice(0, size)));
  }

  #pushByte(value: number): void {
    this.#chunks.push(Uint8Array.of(value));
  }

  #concat(): Uint8Array {
    let total = 0;

    // 先に全体長を数えてから1回で確保する
    for (const chunk of this.#chunks) {
      total += chunk.length;
    }

    const result = new Uint8Array(total);
    let offset = 0;

    // 溜めた断片を1つの配列へ連結する
    for (const chunk of this.#chunks) {
      result.set(chunk, offset);
      offset += chunk.length;
    }

    return result;
  }
}

// ---------------------------------------------------------------------------
// 圧縮
// ---------------------------------------------------------------------------

/**
 * 先頭バイトから圧縮方式を判定する
 *
 * @throws {SpringNbtError} どの方式とも判定できない場合
 */
export function detectCompression(bytes: Uint8Array): Compression {
  if (bytes.length === 0) {
    throw SpringNbtError.malformed("入力が空で圧縮方式を判定できない");
  }

  // GZipは必ず1F 8Bで始まる
  if (bytes.length >= 2 && bytes[0] === 0x1f && bytes[1] === 0x8b) {
    return Compression.Gzip;
  }

  if (bytes.length >= 2) {
    // zlibヘッダは「圧縮法が8 (deflate)」かつ「先頭2バイトが31の倍数」
    const isDeflate = (bytes[0] & 0x0f) === 0x08;
    const header = (bytes[0] << 8) | bytes[1];

    if (isDeflate && header % 31 === 0) {
      return Compression.Zlib;
    }
  }

  // 無圧縮なら先頭はTAG_CompoundのタグID
  if (bytes[0] === TagType.Compound) {
    return Compression.None;
  }

  throw SpringNbtError.malformed(
    `圧縮方式を判定できない (先頭バイト 0x${bytes[0].toString(16).toUpperCase().padStart(2, "0")})`,
  );
}

function decompress(bytes: Uint8Array, options: Required<NbtReadOptions>): Uint8Array {
  let method: Compression;
  if (options.compression === Compression.Auto) {
    method = detectCompression(bytes);
  } else {
    method = options.compression;
  }

  // 無圧縮の入力はそのまま使う
  // 展開後のサイズ上限は圧縮されたデータにだけ当てる
  if (method === Compression.None) {
    return bytes;
  }

  // 方式ごとに、上限を調べながら展開する
  if (method === Compression.Gzip) {
    return gunzip(bytes, options.maxDecompressedSize);
  }

  if (method === Compression.Zlib) {
    return unzlib(bytes, options.maxDecompressedSize);
  }

  throw SpringNbtError.invalidArgument(`展開できない圧縮方式: ${method}`);
}

function compress(plain: Uint8Array, method: Compression): Uint8Array {
  if (method === Compression.None) {
    return plain;
  }

  if (method === Compression.Gzip) {
    return new Uint8Array(gzipSync(plain, { level: zlibConstants.Z_BEST_COMPRESSION }));
  }

  if (method === Compression.Zlib) {
    return new Uint8Array(deflateSync(plain, { level: zlibConstants.Z_BEST_COMPRESSION }));
  }

  throw SpringNbtError.invalidArgument(`圧縮できない方式: ${method}`);
}

// ---------------------------------------------------------------------------
// 公開API
// ---------------------------------------------------------------------------

/** 省略された項目を既定値で埋める */
function fillReadOptions(options?: NbtReadOptions): Required<NbtReadOptions> {
  const filled: Required<NbtReadOptions> = {
    format: NbtFormat.Java,
    compression: Compression.Auto,
    maxDepth: DEFAULT_MAX_DEPTH,
    maxDecompressedSize: -1,
  };

  if (options === undefined) {
    return filled;
  }

  // 指定された項目だけを上書きする
  if (options.format !== undefined) {
    filled.format = options.format;
  }

  if (options.compression !== undefined) {
    filled.compression = options.compression;
  }

  if (options.maxDepth !== undefined) {
    filled.maxDepth = options.maxDepth;
  }

  if (options.maxDecompressedSize !== undefined) {
    filled.maxDecompressedSize = options.maxDecompressedSize;
  }

  return filled;
}

/** 省略された項目を既定値で埋める */
function fillWriteOptions(options?: NbtWriteOptions): Required<NbtWriteOptions> {
  const filled: Required<NbtWriteOptions> = {
    format: NbtFormat.Java,
    compression: Compression.Gzip,
    maxDepth: DEFAULT_MAX_DEPTH,
  };

  if (options === undefined) {
    return filled;
  }

  // 指定された項目だけを上書きする
  if (options.format !== undefined) {
    filled.format = options.format;
  }

  if (options.compression !== undefined) {
    filled.compression = options.compression;
  }

  if (options.maxDepth !== undefined) {
    filled.maxDepth = options.maxDepth;
  }

  return filled;
}

/** バイト列からNBTを読む */
export function readBytes(bytes: Uint8Array, options?: NbtReadOptions): NamedTag {
  const effective = fillReadOptions(options);
  const plain = decompress(bytes, effective);
  return new Reader(plain, effective.maxDepth).readRoot(effective.format);
}

/**
 * バイト列の指定した位置からNBTを1つ読む
 *
 * 複数のNBTが連なっているデータを、先頭から順に読み進めるために使う
 * 戻り値の`end`が次の開始位置になる
 *
 * 位置は渡したバイト列そのものを指すので、圧縮されたデータは扱えない
 *
 * @throws {SpringNbtError} 読み込みに失敗した場合
 */
export function readBytesAt(
  bytes: Uint8Array,
  offset: number,
  options?: NbtReadOptions,
): NbtReadResult {
  const effective = fillReadOptions(options);
  requirePlainInput(effective);

  if (offset < 0 || offset > bytes.length) {
    throw SpringNbtError.invalidArgument(
      `読み始める位置が範囲外: ${offset} (長さ ${bytes.length})`,
    );
  }

  const reader = new Reader(bytes, effective.maxDepth, offset);
  const tag = reader.readRootTag(effective.format);
  return { tag, end: reader.position };
}

/**
 * バイト列に連なっているNBTをすべて読む
 *
 * 入力を使い切るまで読み続ける
 * 空のバイト列なら空の一覧を返す
 *
 * 圧縮は入力全体に1回かかっているものとして扱う
 *
 * @throws {SpringNbtError} 読み込みに失敗した場合
 */
export function readBytesAll(bytes: Uint8Array, options?: NbtReadOptions): NamedTag[] {
  const effective = fillReadOptions(options);
  const tags: NamedTag[] = [];

  // 空の入力は「0個」であってエラーではない
  if (bytes.length === 0) {
    return tags;
  }

  const plain = decompress(bytes, effective);
  const reader = new Reader(plain, effective.maxDepth);

  // 入力を使い切るまでルートタグを読み続ける
  while (reader.hasMore) {
    tags.push(reader.readRootTag(effective.format));
  }

  return tags;
}

/** 位置を指定する読み込みは、展開済みのバイト列だけを扱う */
function requirePlainInput(options: Required<NbtReadOptions>): void {
  if (options.compression === Compression.Gzip || options.compression === Compression.Zlib) {
    throw SpringNbtError.invalidArgument(
      "位置を指定した読み込みでは圧縮を扱えない。展開してから渡すこと",
    );
  }
}

/** ファイルからNBTを読む */
export function readFile(path: string, options?: NbtReadOptions): NamedTag {
  let raw: Uint8Array;

  try {
    raw = new Uint8Array(readFileSync(path));
  } catch (error) {
    // 下位の入出力エラーは情報を失わないよう原因として保持する
    throw new SpringNbtError(ErrorCode.Io, `ファイルを読めない: ${path}`, { cause: error });
  }

  return readBytes(raw, options);
}

/** NBTをバイト列へ書き出す */
export function writeBytes(named: NamedTag, options?: NbtWriteOptions): Uint8Array {
  const effective = fillWriteOptions(options);

  // 書き込み時にAutoは決められない
  if (effective.compression === Compression.Auto) {
    throw SpringNbtError.invalidArgument("書き込みで Compression.Auto は指定できない");
  }

  const plain = new Writer(effective.maxDepth).writeRoot(named, effective.format);
  return compress(plain, effective.compression);
}

/** NBTをファイルへ書き出す */
export function writeFile(path: string, named: NamedTag, options?: NbtWriteOptions): void {
  const bytes = writeBytes(named, options);

  try {
    writeFileSync(path, bytes);
  } catch (error) {
    throw new SpringNbtError(ErrorCode.Io, `ファイルへ書けない: ${path}`, { cause: error });
  }
}
