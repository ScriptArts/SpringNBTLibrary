/**
 * 圧縮方式ID 4（LZ4）のチャンクを展開する
 *
 * 素のLZ4ブロックでもLZ4フレーム形式でもなく、独自ヘッダを持つブロックの連結である
 *
 * 書き込みには対応しない
 * NBTとして書き戻すときは既定でZlibになり、生バイトのまま書き戻すとLZ4のまま残る
 */

import { SpringNbtError } from "../errors.js";

/** ブロックの先頭に必ず置かれる8バイト */
const MAGIC = new Uint8Array([0x4c, 0x5a, 0x34, 0x42, 0x6c, 0x6f, 0x63, 0x6b]);

/** ブロックヘッダの長さ */
const HEADER_LENGTH = 21;

/** トークン上位4ビット: 本体が無圧縮 */
const METHOD_STORED = 0x10;

/** トークン上位4ビット: 本体がLZ4圧縮 */
const METHOD_COMPRESSED = 0x20;

/** マッチの最小長 */
const MIN_MATCH = 4;

/** 圧縮後の1バイトから作れるバイト数の上限 */
const MAX_EXPANSION = 255;

/** 展開後の長さの上限を計算するときに足す余裕 */
const EXPANSION_SLACK = 16;

/**
 * 展開先を最初に確保する大きさの目安
 * 圧縮後の長さに対する倍率で、足りなければ伸ばす
 */
const INITIAL_EXPANSION = 8;

/** 読み進めた位置を持ち回るための入れ物 */
interface Cursor {
  position: number;
}

/**
 * 展開先
 * 宣言された長さを先に確保せず、書き込みに合わせて伸ばす
 */
interface Output {
  bytes: Uint8Array;
  written: number;
  /**
   * 宣言された展開後の長さ
   * これを超えて書くことはできない
   */
  readonly limit: number;
}

/**
 * LZ4Blockの連結を展開する
 *
 * @param maxSize 展開した合計の上限
 * @throws {SpringNbtError} 形式に反する入力（MALFORMED_DATA）と、上限を超える入力（LIMIT_EXCEEDED）
 */
export function decompressLz4(payload: Uint8Array, maxSize: number): Uint8Array {
  const blocks: Uint8Array[] = [];
  let position = 0;
  let total = 0;

  // 入力を使い切るまでブロックを読み続ける
  while (position < payload.length) {
    const block = decompressBlock(payload, position, maxSize, total);
    blocks.push(block.data);
    total += block.data.length;
    position = block.next;
  }

  const output = new Uint8Array(total);
  let written = 0;

  // 読んだ順につなぐ
  for (const block of blocks) {
    output.set(block, written);
    written += block.length;
  }

  return output;
}

/**
 * ブロックを1つ展開し、中身と次のブロックの開始位置を返す
 * totalはここまでに展開した合計
 */
function decompressBlock(
  payload: Uint8Array,
  position: number,
  maxSize: number,
  total: number,
): { data: Uint8Array; next: number } {
  if (position + HEADER_LENGTH > payload.length) {
    throw SpringNbtError.malformed(
      `LZ4: ブロックヘッダが足りない（${payload.length - position} バイト）`,
    );
  }

  // マジックが違えばそもそもLZ4Blockではない
  for (let index = 0; index < MAGIC.length; index++) {
    if (payload[position + index] !== MAGIC[index]) {
      throw SpringNbtError.malformed("LZ4: ブロックが LZ4Block で始まっていない");
    }
  }

  const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  const method = payload[position + 8] & 0xf0;
  const compressedLength = view.getInt32(position + 9, true);
  const originalLength = view.getInt32(position + 13, true);
  const body = position + HEADER_LENGTH;

  validateLengths(compressedLength, originalLength);

  if (body + compressedLength > payload.length) {
    throw SpringNbtError.malformed("LZ4: ブロック本体が入力からはみ出している");
  }

  // 合計が上限を超えるブロックは、展開先を確保する前に打ち切る
  if (originalLength > maxSize - total) {
    throw SpringNbtError.limitExceeded(`展開後のサイズが上限 ${maxSize} バイトを超えた`);
  }

  if (method === METHOD_STORED) {
    // 無圧縮なら2つの長さは一致していなければならない
    if (compressedLength !== originalLength) {
      throw SpringNbtError.malformed(
        `LZ4: 無圧縮ブロックの長さが食い違う（${compressedLength} と ${originalLength}）`,
      );
    }

    return { data: payload.slice(body, body + compressedLength), next: body + compressedLength };
  }

  if (method === METHOD_COMPRESSED) {
    const data = decompressRawBlock(
      payload.subarray(body, body + compressedLength),
      originalLength,
    );
    return { data, next: body + compressedLength };
  }

  throw SpringNbtError.malformed(
    `LZ4: 未知の圧縮方式 0x${method.toString(16).toUpperCase().padStart(2, "0")}`,
  );
}

/** ヘッダに書かれた2つの長さが妥当か調べる */
function validateLengths(compressedLength: number, originalLength: number): void {
  if (compressedLength < 0 || originalLength < 0) {
    throw SpringNbtError.malformed("LZ4: ブロックの長さが負値");
  }

  // 片方だけが0になることはない
  if ((compressedLength === 0) !== (originalLength === 0)) {
    throw SpringNbtError.malformed("LZ4: ブロックの長さが片方だけ 0");
  }

  // 圧縮後の長さから作れる量を超える宣言は、展開する前に弾く
  if (originalLength > compressedLength * MAX_EXPANSION + EXPANSION_SLACK) {
    throw SpringNbtError.malformed(`LZ4: 展開後の長さが大きすぎる: ${originalLength}`);
  }
}

/** 素のLZ4ブロックを展開する */
function decompressRawBlock(source: Uint8Array, originalLength: number): Uint8Array {
  const output: Output = {
    // 宣言された長さではなく、実際にある入力の長さから見積もる
    bytes: new Uint8Array(Math.min(originalLength, source.length * INITIAL_EXPANSION)),
    written: 0,
    limit: originalLength,
  };
  const cursor: Cursor = { position: 0 };

  // シーケンスを順に読む
  while (cursor.position < source.length) {
    const token = source[cursor.position];
    cursor.position++;

    let literalLength = token >> 4;

    // 15なら追加バイトで長さが続く
    if (literalLength === 15) {
      literalLength += readLength(source, cursor);
    }

    copyLiterals(source, cursor, output, literalLength);

    // リテラルを出し切って入力が尽きたら、そこで終わり
    if (cursor.position >= source.length) {
      break;
    }

    if (cursor.position + 2 > source.length) {
      throw SpringNbtError.malformed("LZ4: オフセットが入力からはみ出している");
    }

    const offset = source[cursor.position] | (source[cursor.position + 1] << 8);
    cursor.position += 2;

    if (offset === 0 || offset > output.written) {
      throw SpringNbtError.malformed(`LZ4: マッチのオフセットが不正: ${offset}`);
    }

    let matchLength = (token & 0x0f) + MIN_MATCH;

    // 下位4ビットが15なら追加バイトで長さが続く
    if ((token & 0x0f) === 15) {
      matchLength += readLength(source, cursor);
    }

    copyMatch(output, offset, matchLength);
  }

  if (output.written !== originalLength) {
    throw SpringNbtError.malformed(
      `LZ4: 展開後の長さが合わない（${output.written} と ${originalLength}）`,
    );
  }

  return output.bytes.subarray(0, output.written);
}

/** 255が続く形式の追加長さを読む */
function readLength(source: Uint8Array, cursor: Cursor): number {
  let total = 0;

  // 255未満のバイトが出るまで足し続ける
  while (true) {
    if (cursor.position >= source.length) {
      throw SpringNbtError.malformed("LZ4: 長さの追加バイトが途中で切れた");
    }

    const value = source[cursor.position];
    cursor.position++;
    total += value;

    if (value !== 255) {
      return total;
    }
  }
}

/** これから書く分が入るように、展開先を伸ばす */
function reserve(output: Output, length: number): void {
  if (output.written + length > output.limit) {
    throw SpringNbtError.malformed("LZ4: 展開後の長さを超えた");
  }

  if (output.written + length <= output.bytes.length) {
    return;
  }

  // 何度も伸ばさないよう、少なくとも倍にする
  // 宣言された長さは超えない
  const size = Math.min(output.limit, Math.max(output.written + length, output.bytes.length * 2));
  const grown = new Uint8Array(size);
  grown.set(output.bytes.subarray(0, output.written));
  output.bytes = grown;
}

/** リテラルをそのまま出力へ写す */
function copyLiterals(source: Uint8Array, cursor: Cursor, output: Output, length: number): void {
  if (cursor.position + length > source.length) {
    throw SpringNbtError.malformed("LZ4: リテラルが入力からはみ出している");
  }

  reserve(output, length);
  output.bytes.set(source.subarray(cursor.position, cursor.position + length), output.written);
  cursor.position += length;
  output.written += length;
}

/** 出力済みのバイト列からマッチを写す */
function copyMatch(output: Output, offset: number, length: number): void {
  reserve(output, length);
  const bytes = output.bytes;
  const to = output.written;
  const from = to - offset;
  output.written += length;

  // コピー元と先が重ならなければ、まとめて写せる
  if (offset >= length) {
    bytes.copyWithin(to, from, from + length);
    return;
  }

  // コピー元と先が重なるので1バイトずつ写す
  for (let index = 0; index < length; index++) {
    bytes[to + index] = bytes[from + index];
  }
}
