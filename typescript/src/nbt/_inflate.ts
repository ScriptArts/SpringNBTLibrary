/**
 * gzipとzlibの展開
 *
 * NBTの読み込みとリージョンのチャンクの展開で、同じ決まりを使う
 *
 * - 途中で尽きた入力、チェックサムの不一致、壊れたヘッダー、辞書を使うzlibはMALFORMED_DATA
 * - gzipのメンバーの直後が1f 8b 08で始まり、残りが10バイト以上なら、次のメンバーとして続けてつなぐ
 * - それ以外の余分なバイトはgzipでもzlibでも無視する
 *
 * 余分なバイトを無視するのは、Minecraftが使うJavaの標準の挙動に合わせるためである
 */

import { constants as bufferConstants } from "node:buffer";
import * as zlib from "node:zlib";

import { ErrorCode, SpringNbtError } from "../errors.js";

/** gzipのヘッダーの固定部分の長さ */
const GZIP_HEADER_LENGTH = 10;

/** gzipの末尾にある、CRC32と展開後の長さのバイト数 */
const GZIP_TRAILER_LENGTH = 8;

/** ヘッダーのフラグのうち、CRC、追加フィールド、ファイル名、コメント、予約の位置 */
const FLAG_HEADER_CRC = 0x02;
const FLAG_EXTRA = 0x04;
const FLAG_NAME = 0x08;
const FLAG_COMMENT = 0x10;
const FLAG_RESERVED = 0xe0;

/** deflateが入力の1バイトから出力できる最大のバイト数 */
const MAX_EXPANSION = 1032;

/**
 * 出力の区切りに指定できる最大の大きさ
 * zlibは区切りの大きさを32ビットで持つ
 */
const MAX_OUTPUT_CHUNK = 0x7fffffff;

/** 入力をまとめて展開するNodeの関数 */
type InflateFunction = (input: Uint8Array, options: zlib.ZlibOptions) => unknown;

/** 展開した出力と、そのために読んだ入力のバイト数 */
interface InflateResult {
  buffer: Uint8Array;
  engine: { bytesWritten: number };
}

/**
 * gzipを展開する
 * maxSizeが0以上なら、展開した合計がそれを超えた時点でLIMIT_EXCEEDED
 */
export function gunzip(data: Uint8Array, maxSize = -1): Uint8Array {
  const parts: Uint8Array[] = [];
  let total = 0;
  let position = 0;

  // 後ろに次のメンバーが続くあいだは、同じ決まりで展開してつなぐ
  do {
    const bodyStart = skipGzipHeader(data, position);
    const result = inflate(
      zlib.inflateRawSync,
      data.subarray(bodyStart),
      maxSize,
      total,
      true,
    ) as InflateResult;
    total += result.buffer.length;
    checkLimit(total, maxSize);
    position = bodyStart + result.engine.bytesWritten;
    checkGzipTrailer(data, position, result.buffer);
    position += GZIP_TRAILER_LENGTH;
    parts.push(compacted(result.buffer));
  } while (startsNextMember(data, position));

  // メンバーが1つなら、写しを作らずに返す
  if (parts.length === 1) {
    return asUint8Array(parts[0]);
  }

  return asUint8Array(Buffer.concat(parts));
}

/**
 * zlibを展開する
 * maxSizeが0以上なら、展開した合計がそれを超えた時点でLIMIT_EXCEEDED
 */
export function unzlib(data: Uint8Array, maxSize = -1): Uint8Array {
  // inflateSyncはストリームの後ろに余ったバイトを無視する
  const plain = inflate(zlib.inflateSync, data, maxSize, 0, false) as Uint8Array;
  checkLimit(plain.length, maxSize);
  return asUint8Array(plain);
}

/**
 * 持ち続けても余分なメモリを使わない形にする
 * Nodeは出力の置き場所を区切りの単位で確保するので、小さい結果をそのまま持ち続けると、メンバーの多いgzipで大量のメモリを使う
 */
function compacted(bytes: Uint8Array): Uint8Array {
  // 確保された領域の半分も使っていなければ、写して領域を手放す
  if (bytes.length * 2 < bytes.buffer.byteLength) {
    return new Uint8Array(bytes);
  }

  return bytes;
}

/** BufferをUint8Arrayとして見る（写しは作らない） */
function asUint8Array(bytes: Uint8Array): Uint8Array {
  return new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength);
}

/**
 * 展開を実行し、失敗をライブラリのエラーへ写す
 * totalはここまでに展開した合計で、infoがtrueなら読んだ入力のバイト数も返させる
 */
function inflate(
  run: InflateFunction,
  input: Uint8Array,
  maxSize: number,
  total: number,
  info: boolean,
): unknown {
  const options: zlib.ZlibOptions = { info };

  // 上限があれば、超えた時点で打ち切らせる
  if (maxSize >= 0) {
    options.maxOutputLength = outputLimit(maxSize - total);
  }

  try {
    return run(input, options);
  } catch (error) {
    // 出力が上限を超えると、Nodeはこのコードで打ち切る
    if (isTooLarge(error)) {
      throw exceeded(maxSize);
    }

    // Nodeは区切りごとにまとめて展開するので、上限を超えた位置より後ろの壊れも同じ区切りで見つかることがある
    if (maxSize >= 0 && exceedsBeforeError(run, input, maxSize - total)) {
      throw exceeded(maxSize);
    }

    throw new SpringNbtError(ErrorCode.MalformedData, "圧縮データを展開できない", { cause: error });
  }
}

/** maxOutputLengthに指定できる範囲へ収める */
function outputLimit(remaining: number): number {
  return Math.min(Math.max(remaining, 1), bufferConstants.MAX_LENGTH);
}

function isTooLarge(error: unknown): boolean {
  return (error as NodeJS.ErrnoException).code === "ERR_BUFFER_TOO_LARGE";
}

/**
 * 壊れた位置より手前で、出力がremainingバイトを超えるかを返す
 * 展開し直すのは2回までで、どちらの出力もremainingバイト程度に収まる
 *
 * 出力の区切りを上限の大きさにすると、zlibは区切りが埋まったところで止まり、Nodeがそこで上限と比べる
 * 区切りが埋まる前に壊れに当たれば、展開は失敗する
 */
function exceedsBeforeError(run: InflateFunction, input: Uint8Array, remaining: number): boolean {
  // 出力が届かないほど上限が大きければ、調べ直さない
  if (remaining >= input.length * MAX_EXPANSION) {
    return false;
  }

  // 区切りに指定できない大きさの上限は、入力を伸ばしながら調べる
  if (remaining < zlib.constants.Z_MIN_CHUNK || remaining >= MAX_OUTPUT_CHUNK) {
    return exceedsWithinPrefix(run, input, remaining);
  }

  // 区切りを上限の大きさにして、区切りが埋まるかを見る
  const filled = failureOf(run, input, { chunkSize: remaining, maxOutputLength: remaining - 1 });

  if (filled === undefined || !isTooLarge(filled)) {
    return false;
  }

  // 区切りが埋まっただけでは、上限ちょうどまで出力して壊れた場合と区別できないので、1バイト大きくして確かめる
  const failure = failureOf(run, input, { chunkSize: remaining + 1, maxOutputLength: remaining });

  if (failure === undefined || isTooLarge(failure)) {
    return true;
  }

  // 次の出力を書こうとして初めて見つかる壊れ方なら、出力は上限ちょうどで終わっている
  // ほかの壊れ方は上限を超えて出力したあとで見つかったもの
  return !failsOnNextOutput(failure);
}

/**
 * 展開して、失敗すれば例外を返す
 * 成功すればundefined
 */
function failureOf(run: InflateFunction, input: Uint8Array, options: zlib.ZlibOptions): unknown {
  try {
    run(input, options);
  } catch (error) {
    return error;
  }

  return undefined;
}

/** 区切りが埋まるとzlibが止まるので、次の区切りで見つかる種類の失敗か */
function failsOnNextOutput(error: unknown): boolean {
  const failure = error as NodeJS.ErrnoException;
  // 入力が途中で切れた場合と、参照の距離が遠すぎる場合がこれに当たる
  return failure.code === "Z_BUF_ERROR" || failure.message === "invalid distance too far back";
}

/**
 * 先頭から一部だけを渡し直して、出力がremainingバイトを超えるかを返す
 * 失敗しない長さと失敗する長さの間を二分探索する
 * 何度も展開し直すので、区切りで調べられない大きさの上限にだけ使う
 */
function exceedsWithinPrefix(run: InflateFunction, input: Uint8Array, remaining: number): boolean {
  // 途中までの入力を渡しても失敗しないように、出力できるところで展開を止めさせる
  const options: zlib.ZlibOptions = {
    finishFlush: zlib.constants.Z_SYNC_FLUSH,
    maxOutputLength: outputLimit(remaining),
  };
  let readable = 0;
  let broken = input.length;

  // 切れただけの入力は展開を途中で止める指定なら失敗しないので、最初は全体を渡す
  let length = input.length;

  // 間が1バイトになるまで狭める
  for (;;) {
    try {
      const output = run(input.subarray(0, length), options) as Uint8Array;

      // 壊れた位置より手前で上限を超えていた
      if (output.length > remaining) {
        return true;
      }

      readable = length;
    } catch (error) {
      // 上限を超えた打ち切りは壊れた位置より手前で起きている
      if (isTooLarge(error)) {
        return true;
      }

      broken = length;
    }

    // 壊れた位置まで狭めても上限を超えなければ、超える前に壊れている
    if (broken - readable <= 1) {
      return false;
    }

    length = Math.floor((readable + broken) / 2);
  }
}

/** 展開した合計が上限を超えていないか調べる */
function checkLimit(total: number, maxSize: number): void {
  if (maxSize >= 0 && total > maxSize) {
    throw exceeded(maxSize);
  }
}

function exceeded(maxSize: number): SpringNbtError {
  // 上限の指定が無いのに打ち切られるのは、この環境で1つの配列に持てる大きさを超えた場合
  if (maxSize < 0) {
    return SpringNbtError.limitExceeded("展開後のサイズがこの環境で扱える大きさを超えた");
  }

  return SpringNbtError.limitExceeded(`展開後のサイズが上限 ${maxSize} バイトを超えた`);
}

/** startから始まるgzipのヘッダーを検査し、本体の始まりを返す */
function skipGzipHeader(data: Uint8Array, start: number): number {
  let position = start + GZIP_HEADER_LENGTH;
  requireLength(data, position);

  // 先頭の2バイトと、圧縮法がdeflate（8）であることを確かめる
  if (data[start] !== 0x1f || data[start + 1] !== 0x8b || data[start + 2] !== 0x08) {
    throw SpringNbtError.malformed("gzipのヘッダーではない");
  }

  const flags = data[start + 3];

  if ((flags & FLAG_RESERVED) !== 0) {
    throw SpringNbtError.malformed("gzipのヘッダーに予約されたフラグがある");
  }

  // 追加フィールドは、2バイトの長さのぶんだけ読み飛ばす
  if ((flags & FLAG_EXTRA) !== 0) {
    requireLength(data, position + 2);
    position += 2 + (data[position] | (data[position + 1] << 8));
    requireLength(data, position);
  }

  // ファイル名は0で終わる文字列なので読み飛ばす
  if ((flags & FLAG_NAME) !== 0) {
    position = skipZeroTerminated(data, position);
  }

  // コメントも同じ
  if ((flags & FLAG_COMMENT) !== 0) {
    position = skipZeroTerminated(data, position);
  }

  // ヘッダーのCRCは、ここまでのCRC32の下位2バイト
  if ((flags & FLAG_HEADER_CRC) !== 0) {
    requireLength(data, position + 2);
    const stored = data[position] | (data[position + 1] << 8);

    if ((crc32(data.subarray(start, position)) & 0xffff) !== stored) {
      throw SpringNbtError.malformed("gzipのヘッダーのCRCが合わない");
    }

    position += 2;
  }

  return position;
}

/** 0で終わる文字列を読み飛ばし、直後の位置を返す */
function skipZeroTerminated(data: Uint8Array, position: number): number {
  const end = data.indexOf(0, position);

  if (end < 0) {
    throw SpringNbtError.malformed("gzipのヘッダーが途中で終わっている");
  }

  return end + 1;
}

/** 入力がlengthバイトに届くことを確かめる */
function requireLength(data: Uint8Array, length: number): void {
  if (length > data.length) {
    throw SpringNbtError.malformed("圧縮データが途中で終わっている");
  }
}

/** 本体の直後のCRC32と展開後の長さが、出力と一致するか調べる */
function checkGzipTrailer(data: Uint8Array, position: number, output: Uint8Array): void {
  requireLength(data, position + GZIP_TRAILER_LENGTH);
  const view = new DataView(data.buffer, data.byteOffset + position, GZIP_TRAILER_LENGTH);

  // 展開後の長さは、2の32乗で割った余りで記録される
  if (
    view.getUint32(0, true) !== crc32(output) ||
    view.getUint32(4, true) !== output.length % 0x100000000
  ) {
    throw SpringNbtError.malformed("gzipのチェックサムか長さが合わない");
  }
}

/** positionから次のメンバーが始まるか */
function startsNextMember(data: Uint8Array, position: number): boolean {
  return (
    data.length - position >= GZIP_HEADER_LENGTH &&
    data[position] === 0x1f &&
    data[position + 1] === 0x8b &&
    data[position + 2] === 0x08
  );
}

/** Node 20.15より前にはzlib.crc32が無いので、そのときは表で計算する */
const nativeCrc32 = (zlib as { crc32?: (data: Uint8Array) => number }).crc32;

let crcTable: Uint32Array | undefined;

function crc32(data: Uint8Array): number {
  if (nativeCrc32 !== undefined) {
    return nativeCrc32(data);
  }

  return tableCrc32(data);
}

/** CRC32（多項式0xEDB88320）を表を使って計算する */
export function tableCrc32(data: Uint8Array): number {
  // 表は最初に使うときに作る
  if (crcTable === undefined) {
    crcTable = new Uint32Array(256);

    // 1バイトぶんの値ごとに、8回の割り算の結果を覚える
    for (let index = 0; index < 256; index++) {
      let value = index;

      // 下位のビットから1つずつ割る
      for (let bit = 0; bit < 8; bit++) {
        // 最下位ビットが立っていれば、多項式を引く
        if ((value & 1) !== 0) {
          value = 0xedb88320 ^ (value >>> 1);
        } else {
          value >>>= 1;
        }
      }

      crcTable[index] = value;
    }
  }

  let crc = 0xffffffff;

  // 1バイトずつ表を引いて畳み込む
  for (let index = 0; index < data.length; index++) {
    crc = crcTable[(crc ^ data[index]) & 0xff] ^ (crc >>> 8);
  }

  return (crc ^ 0xffffffff) >>> 0;
}
