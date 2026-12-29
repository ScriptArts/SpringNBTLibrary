/**
 * 10進の値と2進の浮動小数点を正確に変換する
 *
 * JavaScriptには10進の文字列をbinary32へ直接丸める手段が無く、`toExponential`は偶数丸めではない
 * そのため、この2つはBigIntで正確に計算する
 */

const view = new DataView(new ArrayBuffer(8));

/** binary32の無限大のビット列 */
const INFINITY_BITS = 0x7f800000;

/**
 * 値の正確な10進表記
 *
 * @internal
 */
export interface ExactDecimal {
  /** 有効数字の並び */
  digits: string;
  /** 先頭の数字の10進指数 */
  exponent: number;
}

/** 正で有限のbinary64を、整数の仮数と2の指数へ分ける */
function split(value: number): [bigint, number] {
  view.setFloat64(0, value, false);
  const bits = view.getBigUint64(0, false);
  const exponentField = Number((bits >> 52n) & 0x7ffn);
  const fraction = bits & 0xfffffffffffffn;

  // 非正規化数には暗黙の1が無い
  if (exponentField === 0) {
    return [fraction, -1074];
  }

  return [fraction | 0x10000000000000n, exponentField - 1075];
}

/**
 * 正で有限の値を、丸めずに10進へ展開する
 *
 * @internal
 */
export function exactDecimal(value: number): ExactDecimal {
  const [mantissa, binaryExponent] = split(value);

  if (binaryExponent >= 0) {
    const digits = (mantissa << BigInt(binaryExponent)).toString();
    return { digits, exponent: digits.length - 1 };
  }

  // 2^-nは5^n / 10^nと同じ
  const digits = (mantissa * 5n ** BigInt(-binaryExponent)).toString();
  return { digits, exponent: digits.length - 1 + binaryExponent };
}

/**
 * 有効数字を`precision`桁へ偶数丸めする
 *
 * @internal
 */
export function roundHalfEven(exact: ExactDecimal, precision: number): ExactDecimal {
  if (exact.digits.length <= precision) {
    return exact;
  }

  const head = exact.digits.slice(0, precision);
  const first = exact.digits[precision];
  let roundUp = first > "5";

  // ちょうど半分なら、残る末尾の桁が偶数になる方を選ぶ
  if (first === "5") {
    const hasRest = /[1-9]/.test(exact.digits.slice(precision + 1));
    roundUp = hasRest || Number(head[head.length - 1]) % 2 === 1;
  }

  if (!roundUp) {
    return { digits: head, exponent: exact.exponent };
  }

  const raised = (BigInt(head) + 1n).toString();

  // 繰り上がりで桁が増えたら、指数を1つ上げる
  if (raised.length > precision) {
    return { digits: raised.slice(0, precision), exponent: exact.exponent + 1 };
  }

  return { digits: raised, exponent: exact.exponent };
}

/** 10進の文字列（符号なし）が、値より大きければ1、小さければ-1、等しければ0を返す */
function compareDecimal(text: string, value: number): number {
  const match = /^(\d*)(?:\.(\d*))?(?:[eE]([+-]?\d+))?$/.exec(text) as RegExpExecArray;
  let fraction = "";

  if (match[2] !== undefined) {
    fraction = match[2];
  }

  let exponent = -fraction.length;

  if (match[3] !== undefined) {
    exponent += Number(match[3]);
  }

  let left = BigInt(match[1] + fraction);
  const [mantissa, binaryExponent] = split(value);
  let right = mantissa;

  // 両辺を整数にそろえて比べる
  if (exponent >= 0) {
    left *= 10n ** BigInt(exponent);
  } else {
    right *= 10n ** BigInt(-exponent);
  }

  if (binaryExponent >= 0) {
    right <<= BigInt(binaryExponent);
  } else {
    left <<= BigInt(-binaryExponent);
  }

  if (left > right) {
    return 1;
  }

  if (left < right) {
    return -1;
  }

  return 0;
}

function float32Bits(value: number): number {
  view.setFloat32(0, value, false);
  return view.getUint32(0, false);
}

function float32FromBits(bits: number): number {
  view.setUint32(0, bits, false);
  return view.getFloat32(0, false);
}

/**
 * 10進の文字列（符号なし）を、最も近いbinary32へ偶数丸めする
 * 範囲を超える値は無限大になる
 *
 * @internal
 */
export function parseFloat32(text: string): number {
  const wide = Number(text);
  const narrow = Math.fround(wide);

  if (narrow === wide) {
    return narrow;
  }

  // wideを挟むbinary32の2つの値を求める
  let lowerBits = float32Bits(narrow);

  if (narrow > wide) {
    lowerBits -= 1;
  }

  const lower = float32FromBits(lowerBits);
  let upper = float32FromBits(lowerBits + 1);

  // 最大値の次は、範囲があと1段あるものとして中間を求める
  if (lowerBits + 1 === INFINITY_BITS) {
    upper = 2 ** 128;
  }

  // binary64の値がちょうど中間でなければ、2回丸めても結果は変わらない
  if (wide !== (lower + upper) / 2) {
    return narrow;
  }

  // ちょうど中間のときは、元の10進の値がどちら側にあるかで決める
  const order = compareDecimal(text, wide);

  if (order > 0) {
    return float32FromBits(lowerBits + 1);
  }

  if (order < 0) {
    return lower;
  }

  return narrow;
}
