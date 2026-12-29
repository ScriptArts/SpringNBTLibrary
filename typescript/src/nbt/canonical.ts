/**
 * 浮動小数点の正準10進表記
 *
 * 各言語の標準の数値書式（C#の`"R"`、Javaの`Float.toString`、
 * Pythonの`repr`、Rustの`{}`、JavaScriptの`String(x)`）は互いに一致しない
 * 指数表記へ切り替わる閾値も、指数部の桁数も、`E`の大文字小文字も処理系ごとに違う
 * そのままではSNBTの出力が言語間で一致しないため、書式をここで固定する
 */

import { exactDecimal, parseFloat32, roundHalfEven } from "./decimal.js";
import type { ExactDecimal } from "./decimal.js";

/** 固定小数点表記を使う10進指数の下限 */
const MIN_FIXED_EXPONENT = -4;

/** 固定小数点表記を使う10進指数の上限 */
const MAX_FIXED_EXPONENT = 16;

const scratch = new DataView(new ArrayBuffer(8));

/** 特殊値なら文字列を、そうでなければundefinedを返す */
function special(value: number): string | undefined {
  if (Number.isNaN(value)) {
    return "NaN";
  }

  if (value === Number.POSITIVE_INFINITY) {
    return "Infinity";
  }

  if (value === Number.NEGATIVE_INFINITY) {
    return "-Infinity";
  }

  return undefined;
}

/** binary32のビットパターンを取り出す */
function floatBits(value: number): number {
  scratch.setFloat32(0, value, false);
  return scratch.getUint32(0, false);
}

/** binary64のビットパターンを取り出す */
function doubleBits(value: number): bigint {
  scratch.setFloat64(0, value, false);
  return scratch.getBigUint64(0, false);
}

/** binary32を正準10進表記へ変換する */
export function fromFloat(value: number): string {
  const specialText = special(value);

  if (specialText !== undefined) {
    return specialText;
  }

  const target = floatBits(value);
  const negative = isNegative(value);
  const magnitude = Math.abs(value);

  // 0は有効数字が無いので、符号だけを見て書く
  if (magnitude === 0) {
    return compose(negative, "0", 0);
  }

  const exact = exactDecimal(magnitude);

  // 有効数字を1桁ずつ増やし、読み戻したときにビットが一致する最短の表記を探す
  for (let precision = 1; precision <= 9; precision++) {
    const candidate = roundHalfEven(exact, precision);

    // binary32の範囲を超える候補は無限大になるので、次の桁へ進む
    if (floatBits(parseFloat32(toExponentialText(candidate))) === (target & 0x7fffffff)) {
      return format(candidate, negative);
    }
  }

  // 9桁あればbinary32は必ず往復するので、ここへは来ない
  return format(roundHalfEven(exact, 9), negative);
}

/** binary64を正準10進表記へ変換する */
export function fromDouble(value: number): string {
  const specialText = special(value);

  if (specialText !== undefined) {
    return specialText;
  }

  const negative = isNegative(value);
  const magnitude = Math.abs(value);

  // 0は有効数字が無いので、符号だけを見て書く
  if (magnitude === 0) {
    return compose(negative, "0", 0);
  }

  const target = doubleBits(magnitude);
  const exact = exactDecimal(magnitude);

  // 有効数字を1桁ずつ増やし、読み戻したときにビットが一致する最短の表記を探す
  for (let precision = 1; precision <= 17; precision++) {
    const candidate = roundHalfEven(exact, precision);

    if (doubleBits(Number(toExponentialText(candidate))) === target) {
      return format(candidate, negative);
    }
  }

  // 17桁あればbinary64は必ず往復するので、ここへは来ない
  return format(roundHalfEven(exact, 17), negative);
}

/**
 * 符号が負かどうかを判定する
 *
 * `-0`を`< 0`では判定できないため、ビットの符号で見る
 */
function isNegative(value: number): boolean {
  if (value < 0) {
    return true;
  }

  return Object.is(value, -0);
}

/** 読み戻しに使う指数表記の文字列を作る */
function toExponentialText(decimal: ExactDecimal): string {
  const exponent = decimal.exponent - (decimal.digits.length - 1);
  return `${decimal.digits}e${exponent}`;
}

/** 丸めた10進の値から、仕様が定める正準表記を組み立てる */
function format(decimal: ExactDecimal, negative: boolean): string {
  return compose(negative, trimTrailingZeros(decimal.digits), decimal.exponent);
}

/**
 * 末尾のゼロを取り除く
 * すべてゼロなら"0"を残す
 */
function trimTrailingZeros(digits: string): string {
  let end = digits.length;

  // 末尾から連続するゼロを削る
  while (end > 1 && digits[end - 1] === "0") {
    end -= 1;
  }

  return digits.slice(0, end);
}

/** 数字列と10進指数から最終的な文字列を組み立てる */
function compose(negative: boolean, digits: string, exponent: number): string {
  let sign = "";

  if (negative) {
    sign = "-";
  }

  // 値が0のときは指数に関わらず0.0と書く
  if (digits === "0") {
    return `${sign}0.0`;
  }

  if (exponent < MIN_FIXED_EXPONENT || exponent > MAX_FIXED_EXPONENT) {
    // 指数表記
    let fraction = "0";

    if (digits.length > 1) {
      fraction = digits.slice(1);
    }

    return `${sign}${digits[0]}.${fraction}E${exponent}`;
  }

  if (exponent >= 0) {
    // 整数部は先頭 (exponent + 1)桁
    // 足りなければ数字の右側をゼロで埋める
    const integerDigits = exponent + 1;
    let integerPart: string;

    if (digits.length >= integerDigits) {
      integerPart = digits.slice(0, integerDigits);
    } else {
      integerPart = digits.padEnd(integerDigits, "0");
    }

    let fraction = "0";

    if (digits.length > integerDigits) {
      fraction = digits.slice(integerDigits);
    }

    return `${sign}${integerPart}.${fraction}`;
  }

  // 指数が負なら"0."に続けてゼロを詰めてから数字を置く
  return `${sign}0.${"0".repeat(-exponent - 1)}${digits}`;
}
