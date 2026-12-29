/**
 * SNBT (Stringified NBT)のパースと出力
 *
 * 対応範囲は「バイナリNBTへ損失なく写せる部分集合」
 * 1.21.5以降の異種リスト（`[1, "a"]`）は受理しない
 */

import { ErrorCode, SpringNbtError } from "../errors.js";
import * as canonical from "./canonical.js";
import { parseFloat32 } from "./decimal.js";
import { MAX_BYTE_LENGTH, byteLength } from "./mutf8.js";
import {
  NbtByte,
  NbtByteArray,
  NbtCompound,
  NbtDouble,
  NbtFloat,
  NbtInt,
  NbtIntArray,
  NbtList,
  NbtLong,
  NbtLongArray,
  NbtShort,
  NbtString,
  NbtTag,
  TagType,
  hasLoneSurrogate,
  tagTypeAsString,
} from "./tag.js";
import { isWhitespace } from "./whitespace.js";

const INDENT_UNIT = "    ";

/**
 * ネストの深さの上限
 * バイナリの読み込みの既定値と同じ
 */
const MAX_DEPTH = 512;

/** 特殊な浮動小数点値の綴り */
const SPECIAL_PATTERN = /^([+-]?)(Infinity|NaN)([fFdD]?)$/;

/**
 * 整数の文法
 * 16進、2進、10進の数字の並びと、型の接尾辞
 * 数字の並びは、先頭と末尾に`_`を置けない
 */
const INTEGER_PATTERN =
  /^(?:0[xX]([0-9a-fA-F](?:[0-9a-fA-F_]*[0-9a-fA-F])?)|0[bB]([01](?:[01_]*[01])?)|(0|[1-9](?:[0-9_]*[0-9])?))([uUsS]?[bBsSiIlL])?$/;

/** 小数の文法で使う数字の並び */
const DIGITS = "[0-9](?:[0-9_]*[0-9])?";

/** 小数の指数部 */
const EXPONENT = `[eE][+-]?${DIGITS}`;

/**
 * 小数の文法
 * `D.D? | .D | D指数 | D幅`で、指数と幅は後ろに続けられる
 */
const DECIMAL_PATTERN = new RegExp(
  `^(?:${DIGITS}\\.(?:${DIGITS})?(?:${EXPONENT})?[fFdD]?` +
    `|\\.${DIGITS}(?:${EXPONENT})?[fFdD]?` +
    `|${DIGITS}${EXPONENT}[fFdD]?` +
    `|${DIGITS}[fFdD])$`,
);

/** UUIDの1つの部分 */
const HEX_PATTERN = /^[0-9a-fA-F]+$/;

const SIMPLE_ESCAPES = new Map<string, string>([
  ["\\", "\\"],
  ['"', '"'],
  ["'", "'"],
  ["b", "\b"],
  ["s", " "],
  ["t", "\t"],
  ["n", "\n"],
  ["f", "\f"],
  ["r", "\r"],
]);

const LONG_MIN = -9223372036854775808n;
const LONG_MAX = 9223372036854775807n;

/** 引用符なしで書ける文字か */
function isBareChar(c: string): boolean {
  if (c >= "a" && c <= "z") {
    return true;
  }

  if (c >= "A" && c <= "Z") {
    return true;
  }

  if (c >= "0" && c <= "9") {
    return true;
  }

  return c === "_" || c === "-" || c === "." || c === "+";
}

function hexDigitValue(c: string): number {
  if (c >= "0" && c <= "9") {
    return c.charCodeAt(0) - 0x30;
  }

  if (c >= "a" && c <= "f") {
    return c.charCodeAt(0) - 0x61 + 10;
  }

  if (c >= "A" && c <= "F") {
    return c.charCodeAt(0) - 0x41 + 10;
  }

  return -1;
}

// ---------------------------------------------------------------------------
// パーサ
// ---------------------------------------------------------------------------

class Parser {
  readonly #chars: string[];
  #position = 0;
  /** 入れ子になっているbool() / uuid()の数 */
  #functionDepth = 0;

  constructor(text: string) {
    // サロゲートペアを2コード単位のまま扱うため、コードポイント単位に分けない
    this.#chars = text.split("");
  }

  /**
   * 入力全体を1つのタグとして読む
   * 末尾に余りがあればエラーにする
   */
  parseWhole(): NbtTag {
    const value = this.#parseValue(1);
    this.#skipWhitespace();

    // 値の後に余分な文字が残っていたら、書き手の意図と違う解釈をしている
    if (this.#position < this.#chars.length) {
      throw this.#malformed(`値の後に余分な文字がある: '${this.#chars[this.#position]}'`);
    }

    return value;
  }

  /**
   * 値を1つ読む
   * 深さはバイナリの読み込みと同じく、ルートを1段目として数える
   */
  #parseValue(depth: number): NbtTag {
    this.#skipWhitespace();
    checkDepth(depth);

    if (this.#position >= this.#chars.length) {
      throw this.#malformed("値が来るべき位置で入力が尽きた");
    }

    const c = this.#chars[this.#position];

    if (c === "{") {
      return this.#parseCompound(depth);
    }

    if (c === "[") {
      return this.#parseListOrArray(depth);
    }

    if (c === '"' || c === "'") {
      return new NbtString(this.#parseQuotedString());
    }

    return this.#parseUnquoted(depth, TagType.Int);
  }

  #parseCompound(depth: number): NbtCompound {
    this.#expect("{");
    const compound = new NbtCompound();
    this.#skipWhitespace();

    // 空のCompound
    if (this.#peek() === "}") {
      this.#position += 1;
      return compound;
    }

    // 要素を1つずつ読む
    for (;;) {
      this.#skipWhitespace();

      // 末尾カンマの直後に閉じ括弧が来る形を許す
      if (this.#peek() === "}") {
        this.#position += 1;
        return compound;
      }

      const key = this.#parseKey();
      this.#skipWhitespace();
      this.#expect(":");
      compound.set(key, this.#parseValue(depth + 1));

      this.#skipWhitespace();
      const next = this.#peek();

      if (next === ",") {
        this.#position += 1;
      } else if (next === "}") {
        this.#position += 1;
        return compound;
      } else {
        throw this.#malformed(`Compound の区切りが不正: '${next}'`);
      }
    }
  }

  #parseListOrArray(depth: number): NbtTag {
    this.#expect("[");
    const afterBracket = this.#position;

    // "[B;"のような型付き配列かどうかを先に判定する
    // 型の文字の前後には空白を置ける
    this.#skipWhitespace();
    const marker = this.#peekOrEmpty();

    if (marker === "B" || marker === "I" || marker === "L") {
      this.#position += 1;
      this.#skipWhitespace();

      // 型の文字の後ろに;があれば型付き配列
      if (this.#peekOrEmpty() === ";") {
        this.#position += 1;
        return this.#parseTypedArray(marker, depth);
      }
    }

    // 型付き配列でなければ、角括弧の直後に戻ってListとして読む
    this.#position = afterBracket;
    return this.#parseList(depth);
  }

  #parseList(depth: number): NbtList {
    const list = new NbtList();
    this.#skipWhitespace();

    // 空のリスト
    if (this.#peek() === "]") {
      this.#position += 1;
      return list;
    }

    // 要素を1つずつ読む
    for (;;) {
      this.#skipWhitespace();

      // 末尾カンマの直後に閉じ括弧が来る形を許す
      if (this.#peek() === "]") {
        this.#position += 1;
        return list;
      }

      const value = this.#parseValue(depth + 1);

      // 異種リストはバイナリNBTへ写せないため受理しない
      if (list.elementType !== TagType.End && list.elementType !== value.type) {
        throw this.#malformed(
          `リストに異なる型が混在している: ${tagTypeAsString(list.elementType)} と ` +
            `${tagTypeAsString(value.type)}`,
        );
      }

      list.add(value);

      this.#skipWhitespace();
      const next = this.#peek();

      if (next === ",") {
        this.#position += 1;
      } else if (next === "]") {
        this.#position += 1;
        return list;
      } else {
        throw this.#malformed(`リストの区切りが不正: '${next}'`);
      }
    }
  }

  #parseTypedArray(marker: string, depth: number): NbtTag {
    let elementType: TagType = TagType.Int;

    // 接尾辞の無い整数は、配列の要素の型で読む
    if (marker === "B") {
      elementType = TagType.Byte;
    } else if (marker === "L") {
      elementType = TagType.Long;
    }

    const values: bigint[] = [];
    this.#skipWhitespace();

    // 空でなければ要素を読む
    if (this.#peek() === "]") {
      this.#position += 1;
    } else {
      // 閉じ括弧が来るまで要素を読み続ける
      for (;;) {
        this.#skipWhitespace();

        // 末尾カンマの直後に閉じ括弧が来る形を許す
        if (this.#peek() === "]") {
          this.#position += 1;
          break;
        }

        values.push(this.#toIntegral(this.#parseArrayElement(elementType, depth)));

        this.#skipWhitespace();
        const next = this.#peek();

        if (next === ",") {
          this.#position += 1;
        } else if (next === "]") {
          this.#position += 1;
          break;
        } else {
          throw this.#malformed(`配列の区切りが不正: '${next}'`);
        }
      }
    }

    if (marker === "B") {
      const result = new Int8Array(values.length);

      // 各要素がByteの範囲に収まるか確認しながら詰める
      for (let index = 0; index < values.length; index++) {
        const value = values[index];

        if (value < -128n || value > 127n) {
          throw this.#malformed(`ByteArray の要素が範囲外: ${value}`);
        }

        result[index] = Number(value);
      }

      return new NbtByteArray(result);
    }

    if (marker === "I") {
      const result = new Int32Array(values.length);

      // 各要素がIntの範囲に収まるか確認しながら詰める
      for (let index = 0; index < values.length; index++) {
        const value = values[index];

        if (value < -2147483648n || value > 2147483647n) {
          throw this.#malformed(`IntArray の要素が範囲外: ${value}`);
        }

        result[index] = Number(value);
      }

      return new NbtIntArray(result);
    }

    return new NbtLongArray(BigInt64Array.from(values));
  }

  /**
   * 型付き配列の要素を1つ読む
   * 要素は配列の中に直接並ぶので、深さには数えない
   */
  #parseArrayElement(elementType: TagType, depth: number): NbtTag {
    this.#skipWhitespace();
    const first = this.#peek();

    // 入れ子や文字列は整数にならないので、読み進める前に弾く
    // ここで読み進めると、深さを数えないまま再帰が続いてしまう
    if (first === "{" || first === "[" || first === '"' || first === "'") {
      throw this.#malformed(`型付き配列の要素が整数でない: '${first}'`);
    }

    return this.#parseUnquoted(depth, elementType);
  }

  /**
   * 整数タグから値を取り出す
   * 整数以外なら例外
   */
  #toIntegral(tag: NbtTag): bigint {
    if (tag.type === TagType.Byte || tag.type === TagType.Short || tag.type === TagType.Int) {
      return BigInt(tag.value);
    }

    if (tag.type === TagType.Long) {
      return tag.value;
    }

    throw this.#malformed(`型付き配列の要素が整数でない: ${tagTypeAsString(tag.type)}`);
  }

  #parseKey(): string {
    const c = this.#peek();

    // 引用符で始まるキーは、エスケープを解いて読む
    if (c === '"' || c === "'") {
      const quoted = this.#parseQuotedString();

      // バイナリの読み込みと同じく、キーには孤立サロゲートを許さない
      if (hasLoneSurrogate(quoted)) {
        throw this.#malformed("Compound のキーが UTF-8 に写せない（孤立サロゲートを含む）");
      }

      checkKeyLength(quoted);
      return quoted;
    }

    const bare = this.#readBareToken();

    if (bare.length === 0) {
      throw this.#malformed("Compound のキーが空");
    }

    checkKeyLength(bare);
    return bare;
  }

  #parseQuotedString(): string {
    const quote = this.#chars[this.#position];
    this.#position += 1;
    let result = "";

    // 閉じ引用符が来るまで読む
    for (;;) {
      if (this.#position >= this.#chars.length) {
        throw this.#malformed("文字列が閉じられていない");
      }

      const c = this.#chars[this.#position];

      if (c === quote) {
        this.#position += 1;
        return result;
      }

      if (c === "\\") {
        this.#position += 1;
        result += this.#readEscape();
      } else {
        result += c;
        this.#position += 1;
      }
    }
  }

  #readEscape(): string {
    if (this.#position >= this.#chars.length) {
      throw this.#malformed("エスケープが途中で切れている");
    }

    const c = this.#chars[this.#position];
    this.#position += 1;

    const simple = SIMPLE_ESCAPES.get(c);

    if (simple !== undefined) {
      return simple;
    }

    if (c === "x") {
      return String.fromCharCode(this.#readHexDigits(2));
    }

    if (c === "u") {
      // \uXXXXはUTF-16コード単位を直接指定する
      // 孤立サロゲートもここで書ける
      return String.fromCharCode(this.#readHexDigits(4));
    }

    if (c === "U") {
      const codePoint = this.#readHexDigits(8);

      // Unicodeのコードポイント範囲を外れていないか確認する
      if (codePoint > 0x10ffff) {
        throw this.#malformed(`コードポイントが範囲外: U+${codePoint.toString(16).toUpperCase()}`);
      }

      // サロゲートの範囲は、\uXXXXと同じくそのコード単位を1つ置く（String.fromCodePointはそう扱う）
      return String.fromCodePoint(codePoint);
    }

    if (c === "N") {
      throw this.#readNamedCharacter();
    }

    throw this.#malformed(`未知のエスケープ: '\\${c}'`);
  }

  #readHexDigits(count: number): number {
    if (this.#position + count > this.#chars.length) {
      throw this.#malformed("エスケープの16進数字が足りない");
    }

    let value = 0;

    // 指定桁数ぶん16進数字を読む
    for (let offset = 0; offset < count; offset++) {
      const c = this.#chars[this.#position + offset];
      const digit = hexDigitValue(c);

      if (digit < 0) {
        throw this.#malformed(`エスケープに16進数字でない文字がある: '${c}'`);
      }

      value = value * 16 + digit;
    }

    this.#position += count;
    return value;
  }

  /** Unicode文字名によるエスケープ`\N{...}`を読む */
  #readNamedCharacter(): SpringNbtError {
    // \N{名前}の形になっていなければ、壊れた入力とする
    if (this.#peekOrEmpty() !== "{") {
      return this.#malformed("文字名エスケープに '{' が無い");
    }

    this.#position += 1;
    const start = this.#position;

    // 名前に使える文字を読み進める
    while (this.#position < this.#chars.length && /^[-a-zA-Z0-9 ]$/.test(this.#chars[this.#position])) {
      this.#position += 1;
    }

    if (this.#position === start || this.#peekOrEmpty() !== "}") {
      return this.#malformed("文字名エスケープの名前が不正");
    }

    const name = this.#chars.slice(start, this.#position).join("");
    this.#position += 1;

    // 実装間でUnicode文字名の表が揃わないため対応しない
    return new SpringNbtError(
      ErrorCode.UnsupportedFeature,
      `文字名によるエスケープには対応していない: \\N{${name}}`,
    );
  }

  /**
   * 引用符なしの値を読む
   * 接尾辞の無い整数は`integerType`で読む
   */
  #parseUnquoted(depth: number, integerType: TagType): NbtTag {
    const token = this.#readBareToken();

    if (token.length === 0) {
      throw this.#malformed(`値が来るべき位置に解釈できない文字がある: '${this.#peekOrEmpty()}'`);
    }

    // bool(...) / uuid(...)の関数呼び出し
    this.#skipWhitespace();
    if (this.#peekOrEmpty() === "(" && (token === "bool" || token === "uuid")) {
      return this.#parseFunction(token, depth);
    }

    // trueとfalseは、ASCIIの大文字と小文字を区別しない
    const lower = token.toLowerCase();

    if (lower === "true") {
      return new NbtByte(1);
    }

    if (lower === "false") {
      return new NbtByte(0);
    }

    const special = parseSpecial(token);

    if (special !== undefined) {
      return special;
    }

    // 数字や符号で始まる値は数値として読む
    // 文法に合わなければ文字列にせずエラーにする
    if (/^[-+.0-9]/.test(token)) {
      return this.#parseNumber(token, integerType);
    }

    return new NbtString(token);
  }

  #parseFunction(name: string, depth: number): NbtTag {
    this.#expect("(");

    // 引数の入れ子は値の深さに含めず、関数だけで数える
    this.#functionDepth += 1;
    checkDepth(this.#functionDepth);
    this.#skipWhitespace();
    const first = this.#peekOrEmpty();

    // 引数は数値か文字列だけなので、入れ子は読み進める前に弾く
    if (first === "{" || first === "[") {
      throw this.#malformed(`${name}()の引数に入れ子は渡せない`);
    }

    const argument = this.#parseValue(depth);
    this.#skipWhitespace();

    // 引数の後ろのカンマは許す
    if (this.#peekOrEmpty() === ",") {
      this.#position += 1;
    }

    this.#expect(")");
    this.#functionDepth -= 1;

    if (name === "bool") {
      return this.#toBoolean(argument);
    }

    return this.#uuidToIntArray(argument);
  }

  /**
   * `bool()`の結果を作る
   * 0以外の数値は1、NaNも1になる
   */
  #toBoolean(argument: NbtTag): NbtByte {
    let isZero: boolean;

    if (argument.type === TagType.Long) {
      isZero = argument.value === 0n;
    } else if (
      argument.type === TagType.Byte ||
      argument.type === TagType.Short ||
      argument.type === TagType.Int ||
      argument.type === TagType.Float ||
      argument.type === TagType.Double
    ) {
      isZero = argument.value === 0;
    } else {
      throw this.#malformed(`bool()の引数が数値でない: ${tagTypeAsString(argument.type)}`);
    }

    if (isZero) {
      return new NbtByte(0);
    }

    return new NbtByte(1);
  }

  /**
   * `uuid()`の引数をIntArrayへ変換する
   * Minecraftと同じく、5つの16進数字の並びを`-`でつないだ36文字以下の文字列を受け取る
   */
  #uuidToIntArray(argument: NbtTag): NbtIntArray {
    if (argument.type !== TagType.String) {
      throw this.#malformed("uuid() の引数は文字列でなければならない");
    }

    const source = argument.value;
    const parts = source.split("-");

    if (source.length > 36 || parts.length !== 5) {
      throw this.#malformed(`UUID として解釈できない: ${source}`);
    }

    // 各部分は短くても長くてもよく、下位の桁だけを使う
    const groups = parts.map((part) => this.#parseUuidGroup(part, source));
    const most = ((groups[0] & 0xffffffffn) << 32n) | ((groups[1] & 0xffffn) << 16n) | (groups[2] & 0xffffn);
    const least = ((groups[3] & 0xffffn) << 48n) | (groups[4] & 0xffffffffffffn);

    // UUIDを上位から32bitずつ4要素のIntArrayへ写す
    return new NbtIntArray(
      Int32Array.of(
        Number(BigInt.asIntN(32, most >> 32n)),
        Number(BigInt.asIntN(32, most)),
        Number(BigInt.asIntN(32, least >> 32n)),
        Number(BigInt.asIntN(32, least)),
      ),
    );
  }

  /**
   * UUIDの1つの部分を16進数として読む
   * 2の63乗以上は受け取らない
   */
  #parseUuidGroup(part: string, source: string): bigint {
    if (!HEX_PATTERN.test(part)) {
      throw this.#malformed(`UUID として解釈できない: ${source}`);
    }

    const value = BigInt(`0x${part}`);

    if (value > LONG_MAX) {
      throw this.#malformed(`UUID として解釈できない: ${source}`);
    }

    return value;
  }

  /** 数値の文法に全体が一致すれば値を返し、一致しなければ例外にする */
  #parseNumber(token: string, integerType: TagType): NbtTag {
    const negative = token[0] === "-";
    let body = token;

    // 先頭の符号を外し、数字の並びから読む
    if (token[0] === "+" || token[0] === "-") {
      body = token.slice(1);
    }

    const integer = INTEGER_PATTERN.exec(body);

    if (integer !== null) {
      return this.#parseInteger(integer, negative, integerType, token);
    }

    if (!DECIMAL_PATTERN.test(body)) {
      throw this.#malformed(`数値として解釈できない: ${token}`);
    }

    return this.#parseDecimal(body, negative, token);
  }

  /** 整数の文法に一致した結果を、型の範囲を調べて読む */
  #parseInteger(match: RegExpExecArray, negative: boolean, integerType: TagType, token: string): NbtTag {
    const [, hex, binary, decimal, suffix] = match;
    let radix = 10n;
    let digits = decimal;

    if (hex !== undefined) {
      radix = 16n;
      digits = hex;
    } else if (binary !== undefined) {
      radix = 2n;
      digits = binary;
    }

    let sign = "";
    let width = "";

    // 接尾辞は型の1文字か、符号の印と型の2文字
    if (suffix !== undefined) {
      width = suffix[suffix.length - 1].toLowerCase();

      if (suffix.length === 2) {
        sign = suffix[0].toLowerCase();
      }
    }

    let type = integerType;

    // 接尾辞があれば、その型で読む
    if (width === "b") {
      type = TagType.Byte;
    } else if (width === "s") {
      type = TagType.Short;
    } else if (width === "i") {
      type = TagType.Int;
    } else if (width === "l") {
      type = TagType.Long;
    }

    // 符号の印が無いとき、10進は符号付き、16進と2進は符号なし
    let unsigned = radix !== 10n;

    if (sign !== "") {
      unsigned = sign === "u";
    }

    const magnitude = this.#readMagnitude(digits, radix, token);
    return this.#makeIntegral(magnitude, negative, unsigned, type);
  }

  /** 数字の並びを読み、64bitを超えたら例外にする */
  #readMagnitude(digits: string, radix: bigint, token: string): bigint {
    let magnitude = 0n;

    // 桁を1つずつ積み上げ、64bitを超えたところで打ち切る
    for (const c of digits) {
      if (c === "_") {
        continue;
      }

      magnitude = magnitude * radix + BigInt(hexDigitValue(c));

      if (magnitude > 0xffffffffffffffffn) {
        throw this.#malformed(`整数が大きすぎる: ${token}`);
      }
    }

    return magnitude;
  }

  /** 絶対値と符号から、指定した型の整数タグを作る */
  #makeIntegral(magnitude: bigint, negative: boolean, unsigned: boolean, type: TagType): NbtTag {
    let bits = 64;

    if (type === TagType.Byte) {
      bits = 8;
    } else if (type === TagType.Short) {
      bits = 16;
    } else if (type === TagType.Int) {
      bits = 32;
    }

    let value = magnitude;

    if (unsigned) {
      // 符号なしの値に-は付けられない
      if (negative) {
        throw this.#malformed(`符号なしの整数にマイナスは付けられない: ${magnitude}`);
      }

      if (magnitude >= 1n << BigInt(bits)) {
        throw this.#malformed(`符号なし整数が範囲外: ${magnitude}`);
      }

      // 同じビット列の符号付きの値へ読み替える
      value = BigInt.asIntN(bits, magnitude);
    } else {
      if (negative) {
        value = -magnitude;
      }

      if (value !== BigInt.asIntN(bits, value)) {
        throw this.#malformed(`整数が範囲外: ${value}`);
      }
    }

    if (type === TagType.Byte) {
      return new NbtByte(Number(value));
    }

    if (type === TagType.Short) {
      return new NbtShort(Number(value));
    }

    if (type === TagType.Int) {
      return new NbtInt(Number(value));
    }

    return new NbtLong(value);
  }

  /** 小数の文法に一致した並びを読む */
  #parseDecimal(body: string, negative: boolean, token: string): NbtTag {
    let digits = body;
    let width = "";
    const last = body[body.length - 1];

    if (last === "f" || last === "F" || last === "d" || last === "D") {
      width = last.toLowerCase();
      digits = body.slice(0, -1);
    }

    digits = digits.replaceAll("_", "");

    let value: number;

    // Floatは10進の値から直接binary32へ丸める
    if (width === "f") {
      value = parseFloat32(digits);
    } else {
      value = Number(digits);
    }

    if (!Number.isFinite(value)) {
      throw this.#malformed(`小数が大きすぎる: ${token}`);
    }

    if (negative) {
      value = -value;
    }

    if (width === "f") {
      return new NbtFloat(value);
    }

    return new NbtDouble(value);
  }

  #readBareToken(): string {
    const start = this.#position;

    // 引用符なしトークンに使える文字を読み進める
    while (this.#position < this.#chars.length && isBareChar(this.#chars[this.#position])) {
      this.#position += 1;
    }

    return this.#chars.slice(start, this.#position).join("");
  }

  #skipWhitespace(): void {
    // 空白・改行・タブを読み飛ばす
    while (this.#position < this.#chars.length && isWhitespace(this.#chars[this.#position].charCodeAt(0))) {
      this.#position += 1;
    }
  }

  #peek(): string {
    if (this.#position >= this.#chars.length) {
      throw this.#malformed("入力が途中で尽きた");
    }

    return this.#chars[this.#position];
  }

  /**
   * 末尾でも例外にしない先読み
   * 入力が尽きていれば空文字列を返す
   */
  #peekOrEmpty(): string {
    if (this.#position >= this.#chars.length) {
      return "";
    }

    return this.#chars[this.#position];
  }

  #expect(expected: string): void {
    this.#skipWhitespace();

    if (this.#position >= this.#chars.length) {
      throw this.#malformed(`'${expected}' が来るべき位置で入力が尽きた`);
    }

    if (this.#chars[this.#position] !== expected) {
      throw this.#malformed(`'${expected}' を期待したが '${this.#chars[this.#position]}' だった`);
    }

    this.#position += 1;
  }

  #malformed(message: string): SpringNbtError {
    return SpringNbtError.malformed(`SNBT (${this.#position} 文字目): ${message}`);
  }
}

/**
 * 深さが上限を超えていたら例外
 * 再帰でスタックが尽きる前に止める
 */
function checkDepth(depth: number): void {
  if (depth > MAX_DEPTH) {
    throw SpringNbtError.limitExceeded(`SNBTのネストが深すぎる (上限 ${MAX_DEPTH})`);
  }
}

/**
 * バイナリNBTに書けない長さのキーは、解析の時点で弾く
 * 文字列の値は`NbtString`が同じ検査をする
 */
function checkKeyLength(key: string): void {
  // 1コード単位は最大3バイトなので、短いキーは数えなくてよい
  if (key.length <= MAX_BYTE_LENGTH / 3) {
    return;
  }

  if (byteLength(key) > MAX_BYTE_LENGTH) {
    throw SpringNbtError.invalidArgument(`キーが長すぎる: MUTF-8で${MAX_BYTE_LENGTH}バイトを超える`);
  }
}

/**
 * `Infinity`と`NaN`を読む
 * 特殊値の綴りでなければundefinedを返す
 */
function parseSpecial(token: string): NbtTag | undefined {
  const match = SPECIAL_PATTERN.exec(token);

  if (match === null) {
    return undefined;
  }

  const [, sign, body, width] = match;
  let value = Number.NaN;

  // NaNは符号を付けず、決まったビット列のまま使う
  if (body === "Infinity") {
    value = Number.POSITIVE_INFINITY;

    if (sign === "-") {
      value = Number.NEGATIVE_INFINITY;
    }
  }

  if (width === "f" || width === "F") {
    return new NbtFloat(value);
  }

  return new NbtDouble(value);
}

/** SNBT文字列をタグへ変換する */
export function parse(text: string): NbtTag {
  return new Parser(text).parseWhole();
}

/** SNBT文字列をCompoundへ変換する */
export function parseCompound(text: string): NbtCompound {
  const tag = parse(text);

  if (tag.type === TagType.Compound) {
    return tag;
  }

  throw SpringNbtError.unexpectedTagType(`ルートが compound でない: ${tagTypeAsString(tag.type)}`);
}

// ---------------------------------------------------------------------------
// ライタ
// ---------------------------------------------------------------------------

/**
 * タグを1行のSNBTへ変換する
 *
 * @throws SpringNbtError ネストが512段を超える場合（LIMIT_EXCEEDED）
 */
export function write(tag: NbtTag): string {
  const parts: string[] = [];
  writeTag(parts, tag, -1, 1);
  return parts.join("");
}

/**
 * タグを整形したSNBTへ変換する
 * インデントは空白4個
 *
 * @throws SpringNbtError ネストが512段を超える場合（LIMIT_EXCEEDED）
 */
export function writePretty(tag: NbtTag): string {
  const parts: string[] = [];
  writeTag(parts, tag, 0, 1);
  return parts.join("");
}

/**
 * タグを書き出す
 * `depth`が負なら1行、0以上なら整形して出力する
 * `level`はルートを1とする入れ子の段数で、解析と同じ上限を当てる
 */
function writeTag(parts: string[], tag: NbtTag, depth: number, level: number): void {
  checkDepth(level);

  switch (tag.type) {
    case TagType.Byte:
      parts.push(`${tag.value}b`);
      break;
    case TagType.Short:
      parts.push(`${tag.value}s`);
      break;
    case TagType.Int:
      parts.push(`${tag.value}`);
      break;
    case TagType.Long:
      parts.push(`${tag.value}L`);
      break;
    case TagType.Float:
      parts.push(`${canonical.fromFloat(tag.value)}f`);
      break;
    case TagType.Double:
      parts.push(`${canonical.fromDouble(tag.value)}d`);
      break;
    case TagType.String:
      parts.push(quoteString(tag.value));
      break;
    case TagType.ByteArray:
      writeTypedArray(parts, "B", Array.from(tag.value), "B");
      break;
    case TagType.IntArray:
      writeTypedArray(parts, "I", Array.from(tag.value), "");
      break;
    case TagType.LongArray:
      writeTypedArray(parts, "L", Array.from(tag.value), "L");
      break;
    case TagType.List:
      writeList(parts, tag, depth, level);
      break;
    case TagType.Compound:
      writeCompound(parts, tag, depth, level);
      break;
    default:
      throw SpringNbtError.unexpectedTagType("SNBT へ書けないタグ");
  }
}

function writeCompound(parts: string[], compound: NbtCompound, depth: number, level: number): void {
  if (compound.size === 0) {
    parts.push("{}");
    return;
  }

  parts.push("{");
  let first = true;

  // 挿入順のまま「キー: 値」を並べる
  for (const [key, value] of compound.entries()) {
    if (!first) {
      parts.push(",");
    }

    first = false;
    appendSeparator(parts, nextDepth(depth));
    parts.push(quoteKey(key));
    parts.push(":");

    // 整形時はコロンの後に空白を入れて読みやすくする
    if (depth >= 0) {
      parts.push(" ");
    }

    writeTag(parts, value, nextDepth(depth), level + 1);
  }

  appendSeparator(parts, depth);
  parts.push("}");
}

function writeList(parts: string[], list: NbtList, depth: number, level: number): void {
  if (list.size === 0) {
    parts.push("[]");
    return;
  }

  parts.push("[");
  let first = true;

  // 要素型は共通なので値だけを並べる
  for (const item of list) {
    if (!first) {
      parts.push(",");
    }

    first = false;
    appendSeparator(parts, nextDepth(depth));
    writeTag(parts, item, nextDepth(depth), level + 1);
  }

  appendSeparator(parts, depth);
  parts.push("]");
}

function writeTypedArray(
  parts: string[],
  marker: string,
  values: Array<number | bigint>,
  elementSuffix: string,
): void {
  parts.push(`[${marker};`);

  // 型付き配列は1行に収める
  for (let index = 0; index < values.length; index++) {
    if (index > 0) {
      parts.push(",");
    }

    parts.push(`${values[index]}${elementSuffix}`);
  }

  parts.push("]");
}

/** 整形出力なら改行とインデントを、1行出力なら何も入れない */
function appendSeparator(parts: string[], depth: number): void {
  if (depth < 0) {
    return;
  }

  parts.push("\n");
  parts.push(INDENT_UNIT.repeat(depth));
}

/** 整形出力のときだけ深さを1段進める */
function nextDepth(depth: number): number {
  if (depth < 0) {
    return -1;
  }

  return depth + 1;
}

/**
 * キーを出力する
 * 引用符なしで書ける場合はそのまま出す
 */
function quoteKey(key: string): string {
  if (isBareWritable(key)) {
    return key;
  }

  return quoteString(key);
}

function isBareWritable(text: string): boolean {
  if (text.length === 0) {
    return false;
  }

  // 引用符なしで書ける文字だけで構成されているか調べる
  for (const c of text) {
    if (!isBareChar(c)) {
      return false;
    }
  }

  return true;
}

const QUOTE_ESCAPES = new Map<number, string>([
  [0x22, '\\"'],
  [0x5c, "\\\\"],
  [0x08, "\\b"],
  [0x09, "\\t"],
  [0x0a, "\\n"],
  [0x0c, "\\f"],
  [0x0d, "\\r"],
]);

/**
 * 文字列を二重引用符で囲み、必要な文字だけエスケープする
 *
 * UTF-16コード単位で処理するのは、正しいサロゲートペアと孤立サロゲートを区別するため
 * ここを誤るとPython / Rustと出力が食い違う
 */
function quoteString(text: string): string {
  let result = '"';
  let index = 0;

  // 1コード単位ずつ見てエスケープが要るものだけ置き換える
  while (index < text.length) {
    const unit = text.charCodeAt(index);
    const escaped = QUOTE_ESCAPES.get(unit);

    if (escaped !== undefined) {
      result += escaped;
      index += 1;
      continue;
    }

    // 正しいサロゲートペアはそのまま出す
    if (unit >= 0xd800 && unit <= 0xdbff && index + 1 < text.length) {
      const low = text.charCodeAt(index + 1);

      if (low >= 0xdc00 && low <= 0xdfff) {
        result += text[index] + text[index + 1];
        index += 2;
        continue;
      }
    }

    if (unit < 0x20 || unit === 0x7f || (unit >= 0xd800 && unit <= 0xdfff)) {
      // 制御文字と孤立サロゲートは\uXXXXで表す
      result += `\\u${unit.toString(16).padStart(4, "0")}`;
    } else {
      result += text[index];
    }

    index += 1;
  }

  return `${result}"`;
}
