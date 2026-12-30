/**
 * SNBTの文法の境目
 * 同じ項目を全言語のテストに置く
 */

import assert from "node:assert/strict";
import test from "node:test";

import { ErrorCode, SpringNbtError } from "../src/errors.js";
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
  snbt,
} from "../src/nbt/index.js";

function assertFails(source: string, expected: ErrorCode): void {
  assert.throws(
    () => snbt.parse(source),
    (error: unknown) => error instanceof SpringNbtError && error.code === expected,
    source.slice(0, 80),
  );
}

function assertParses(source: string, expected: NbtTag): void {
  const actual = snbt.parse(source);
  assert.ok(actual.equals(expected), `${source.slice(0, 80)}: ${snbt.write(actual).slice(0, 80)}`);
}

function floatBits(value: number): number {
  const view = new DataView(new ArrayBuffer(4));
  view.setFloat32(0, value, false);
  return view.getUint32(0, false);
}

function doubleBits(value: number): bigint {
  const view = new DataView(new ArrayBuffer(8));
  view.setFloat64(0, value, false);
  return view.getBigUint64(0, false);
}

function parsedFloat(source: string): number {
  const tag = snbt.parse(source);
  assert.ok(tag instanceof NbtFloat, source);
  return tag.value;
}

function parsedDouble(source: string): number {
  const tag = snbt.parse(source);
  assert.ok(tag instanceof NbtDouble, source);
  return tag.value;
}

test("SNBT: 空白は決まった表の文字だけ", () => {
  const accepted = "\u0009\u000A\u000B\u000C\u000D\u001C\u001D\u001E\u001F\u0020\u1680"
    + "\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2008\u2009\u200A\u2028\u2029\u205F\u3000";
  const expected = new NbtList();
  expected.add(new NbtInt(1));
  expected.add(new NbtInt(2));

  // 表にある文字は、値の前後で読み飛ばす
  for (const space of accepted) {
    assertParses(`${space}[${space}1${space},${space}2${space}]${space}`, expected);
  }

  // 表に無い文字は空白にしない
  for (const other of "\u0085\u00A0\u2007\u202F\uFEFF") {
    assertFails(`${other}1`, ErrorCode.MalformedData);
    assertFails(`1${other}`, ErrorCode.MalformedData);
  }
});

test("SNBT: 数値の文法に当たらない語は文字列", () => {
  const sources = [
    "_1", "_1b", "__1", "_Infinity", "_0x10", "nand", "infd", "nanf", "nan", "infinityf", "Infinitys",
    "e5", "a+1",
  ];

  for (const source of sources) {
    assertParses(source, new NbtString(source));
  }
});

test("SNBT: 壊れた数値はエラー", () => {
  const sources = [
    "1ff", "1dd", "2.5df", "0o7d", "1_", "0x_10", "0x10_", "1i2", "1.20.1", "007", "0_0", "0x", "0b2",
    "+", "-", ".", "-a", "+_1", "--1", "1.e", "1._5", ".e1", "1e", "1uf", "1sf", "5u", "-Infinitys",
    "[1.20.1]", "{a:1ff}",
  ];

  for (const source of sources) {
    assertFails(source, ErrorCode.MalformedData);
  }
});

test("SNBT: 真偽値はASCIIの大文字と小文字を区別しない", () => {
  assertParses("True", new NbtByte(1));
  assertParses("TRUE", new NbtByte(1));
  assertParses("False", new NbtByte(0));
  assertParses("tRuE", new NbtByte(1));
});

test("SNBT: 64bitを超える整数はエラー", () => {
  const sources = [
    "63000000000000000000L", "[L;63000000000000000000L]", "0x1123456789ABCDEF0L",
    "0x1FFFFFFFFFFFFFFFFuL", "18446744073709551616uL", "9223372036854775808L", "-9223372036854775809L",
  ];

  for (const source of sources) {
    assertFails(source, ErrorCode.MalformedData);
  }

  assertParses("-9223372036854775808L", new NbtLong(-9223372036854775808n));
  assertParses("18446744073709551615uL", new NbtLong(-1n));
  assertParses("-2147483648", new NbtInt(-2147483648));
});

test("SNBT: 符号なしの値に-は付けられない", () => {
  for (const source of ["-1ub", "-200ub", "-1us", "-1uL", "-0ub", "-0x1", "-0b1"]) {
    assertFails(source, ErrorCode.MalformedData);
  }
});

test("SNBT: 16進と2進は符号なしが既定", () => {
  assertParses("0xFFFFFFFF", new NbtInt(-1));
  assertParses("0b11111111b", new NbtByte(-1));
  assertParses("0xFFFFs", new NbtShort(-1));
  assertParses("0xFFFFFFFFFFFFFFFFL", new NbtLong(-1n));
  assertFails("0x100000000", ErrorCode.MalformedData);
  assertParses("0xFFub", new NbtByte(-1));
  assertParses("0x7Fsb", new NbtByte(127));
  assertFails("0x80sb", ErrorCode.MalformedData);
  assertParses("-0x80sb", new NbtByte(-128));
  assertParses("0x1b", new NbtInt(27));
  assertParses("0X1F", new NbtInt(31));
  assertParses("0B11", new NbtInt(3));
});

test("SNBT: 整数の接尾辞", () => {
  assertParses("1i", new NbtInt(1));
  assertParses("1I", new NbtInt(1));
  assertParses("5ui", new NbtInt(5));
  assertParses("5si", new NbtInt(5));
  assertParses("1sb", new NbtByte(1));
  assertParses("1SS", new NbtShort(1));
  assertParses("1sl", new NbtLong(1n));
  assertParses("0sb", new NbtByte(0));
  assertParses("0ub", new NbtByte(0));
  assertParses("0b", new NbtByte(0));
});

test("SNBT: 型付き配列の要素は配列の型で読む", () => {
  assertParses("[B;0xFF]", new NbtByteArray(Int8Array.of(-1)));
  assertParses("[L;0xFFFFFFFFFFFFFFFF]", new NbtLongArray(BigInt64Array.of(-1n)));
  assertParses("[L;5000000000]", new NbtLongArray(BigInt64Array.of(5000000000n)));
  assertParses("[I;0xFFFFFFFF]", new NbtIntArray(Int32Array.of(-1)));
  assertParses("[B;200ub]", new NbtByteArray(Int8Array.of(-56)));
  assertParses("[I;255ub]", new NbtIntArray(Int32Array.of(-1)));
  assertParses("[B;true,FALSE,1L,]", new NbtByteArray(Int8Array.of(1, 0, 1)));
  assertParses("[B;bool(5)]", new NbtByteArray(Int8Array.of(1)));

  const rejected = [
    "[B;200]", "[B;0x100]", "[B;128L]", "[I;2147483648]", "[I;\"1\"]", "[I;{}]", "[I;[1]]", "[I;1.0]",
    "[I;a]", "[B;bool(0xFF00000000)]", "[B;,]",
  ];

  for (const source of rejected) {
    assertFails(source, ErrorCode.MalformedData);
  }
});

test("SNBT: 型付き配列の印の前後に空白を置ける", () => {
  const one = new NbtByteArray(Int8Array.of(1));
  assertParses("[ B;1b]", one);
  assertParses("[B ;1b]", one);
  assertParses("[ I ; 1, 2 ]", new NbtIntArray(Int32Array.of(1, 2)));
  assertParses("[L\n;]", new NbtLongArray(new BigInt64Array(0)));
});

test("SNBT: NaNは決まったビット列、無限大は符号と接尾辞を取る", () => {
  for (const source of ["NaN", "-NaN", "+NaNd"]) {
    assert.equal(doubleBits(parsedDouble(source)), 0x7ff8000000000000n, source);
  }

  for (const source of ["NaNf", "-NaNf"]) {
    assert.equal(floatBits(parsedFloat(source)), 0x7fc00000, source);
  }

  assertParses("+Infinityd", new NbtDouble(Number.POSITIVE_INFINITY));
  assertParses("-Infinityf", new NbtFloat(Number.NEGATIVE_INFINITY));
  assertParses("Infinity", new NbtDouble(Number.POSITIVE_INFINITY));
});

test("SNBT: Floatは10進の値から1回で丸める", () => {
  const cases: Array<[string, number]> = [
    ["7.038531e-26f", 0x15ae43fd],
    ["-7.038531e-26f", 0x95ae43fd],
    ["1.00000005960464477539062500001f", 0x3f800001],
    ["340282356779733661637539395458142568447f", 0x7f7fffff],
  ];

  for (const [source, bits] of cases) {
    assert.equal(floatBits(parsedFloat(source)), bits, source);
  }
});

test("SNBT: 小数が無限大になればエラー", () => {
  for (const source of ["1e999", "1e309d", "1e39f", "-1e39f", "340282356779733661637539395458142568448f"]) {
    assertFails(source, ErrorCode.MalformedData);
  }

  assertParses("1e-999", new NbtDouble(0));
  assertParses("1e-999f", new NbtFloat(0));
});

test("SNBT: 大きい指数は数字の並びと打ち消し合う", () => {
  // 指数の絶対値が大きくても、数字の並びと打ち消し合えば値は範囲に収まる
  for (const zeros of [2000, 700000]) {
    const larger = `1${"0".repeat(zeros)}e-${zeros}`;
    const smaller = `0.${"0".repeat(zeros)}1e${zeros + 1}`;

    for (const source of [larger, smaller]) {
      assert.equal(doubleBits(parsedDouble(source)), 0x3ff0000000000000n, source.slice(0, 80));
      assert.equal(floatBits(parsedFloat(`${source}f`)), 0x3f800000, source.slice(0, 80));
    }
  }

  // 中間の値より少しだけ大きければ切り上がる
  const middle = `1000000059604644775390625${"0".repeat(1500)}`;
  assert.equal(floatBits(parsedFloat(`${middle}0e-1525f`)), 0x3f800000);
  assert.equal(floatBits(parsedFloat(`${middle}1e-1525f`)), 0x3f800001);

  assertFails("1e99999999999999999999", ErrorCode.MalformedData);
  assert.equal(doubleBits(parsedDouble("1e-99999999999999999999")), 0n);
  assert.equal(doubleBits(parsedDouble("0e99999999999999999999")), 0n);
});

test("SNBT: bool()はどの数値型も受け取る", () => {
  const cases: Array<[string, number]> = [
    ["bool(1.5)", 1], ["bool(0.5)", 1], ["bool(0.0)", 0], ["bool(-0.0d)", 0], ["bool(NaN)", 1],
    ["bool(2.5f)", 1], ["bool(256)", 1], ["bool(0L)", 0], ["bool(true)", 1], ["bool(1,)", 1],
    ["bool (bool(1) , )", 1],
  ];

  for (const [source, expected] of cases) {
    assertParses(source, new NbtByte(expected));
  }

  for (const source of ["bool(\"1\")", "bool([1])", "bool()", "bool(,)", "bool(1,,)", "bool(1,2)"]) {
    assertFails(source, ErrorCode.MalformedData);
  }
});

test("SNBT: uuid()は5つの16進数字の並びを受け取る", () => {
  const cases: Array<[string, number[]]> = [
    ["uuid(\"1-2-3-4-5\")", [1, 0x00020003, 0x00040000, 5]],
    ["uuid(\"123456789-1-2-3-4\")", [0x23456789, 0x00010002, 0x00030000, 4]],
    ["uuid(\"0123456789-abcdef-0123-4567-89abcdef\")", [0x23456789, 0xcdef0123 | 0, 0x45670000, 0x89abcdef | 0]],
    ["uuid(\"7fffffffffffffff-1-2-3-4\")", [-1, 0x00010002, 0x00030000, 4]],
    ["uuid(abcd-1-2-3-4)", [0xabcd, 0x00010002, 0x00030000, 4]],
    ["uuid(\"1-2-3-4-5\",)", [1, 0x00020003, 0x00040000, 5]],
  ];

  for (const [source, values] of cases) {
    assertParses(source, new NbtIntArray(Int32Array.from(values)));
  }

  const rejected = [
    "uuid(\"00112233445566778899aabbccddeeff\")",
    "uuid(\"{00112233-4455-6677-8899-aabbccddeeff}\")",
    "uuid(\"(00112233-4455-6677-8899-aabbccddeeff)\")",
    "uuid(\"urn:uuid:00112233-4455-6677-8899-aabbccddeeff\")",
    "uuid(\" 1-2-3-4-5\")",
    "uuid(\"+1-2-3-4-5\")",
    "uuid(\"1_1-2-3-4-5\")",
    "uuid(\"1-2-3-4-5-6\")",
    "uuid(\"1--3-4-5\")",
    "uuid(\"8000000000000000-1-2-3-4\")",
    "uuid(\"00112233-4455-6677-8899-aabbccddeeff0\")",
    "uuid(\"ああああああああああaa\")",
    "uuid(\"aaaaaaaあaaaaaaaaaaaaaaaaaaaaaa\")",
    "uuid(\"\uFF11-2-3-4-5\")",
    "uuid(1)",
  ];

  for (const source of rejected) {
    assertFails(source, ErrorCode.MalformedData);
  }
});

test("SNBT: \\Nは名前の形のときだけ未対応、ほかは壊れた入力", () => {
  const broken = [
    "\"\\N\"", "\"\\Nabc\"", "\"\\N{abc\"", "\"\\N{\"", "\"\\N{}\"", "\"\\N{a_b}\"", "\"\\N",
  ];

  for (const source of broken) {
    assertFails(source, ErrorCode.MalformedData);
  }

  for (const source of ["\"\\N{SNOWMAN}\"", "\"\\N{Snow man-2}\"", "\"\\N{abc}"]) {
    assertFails(source, ErrorCode.UnsupportedFeature);
  }
});

test("SNBT: MUTF-8で65535バイトを超える文字列はエラー", () => {
  const limit = "a".repeat(65535);
  assertParses(`"${limit}"`, new NbtString(limit));
  assertFails(`"${limit}a"`, ErrorCode.InvalidArgument);
  assertFails(`${limit}a`, ErrorCode.InvalidArgument);
  assertFails(`{"${limit}a":1}`, ErrorCode.InvalidArgument);
  assertFails(`{${limit}a:1}`, ErrorCode.InvalidArgument);
  assertFails(`"${"あ".repeat(21846)}"`, ErrorCode.InvalidArgument);
});

function nest(open: string, inner: string, close: string, count: number): string {
  return open.repeat(count) + inner + close.repeat(count);
}

test("SNBT: 512段までは読める", () => {
  snbt.parse(nest("[", "", "]", 512));
  snbt.parse(nest("{a:", "1", "}", 511));
  snbt.parse(nest("{a:", "{}", "}", 511));
  snbt.parse(nest("[", "[B;1b]", "]", 511));
  assertParses(nest("bool(", "1", ")", 512), new NbtByte(1));
});

test("SNBT: 512段を超えるとLIMIT_EXCEEDED", () => {
  assertFails(nest("[", "", "]", 513), ErrorCode.LimitExceeded);
  assertFails(nest("{a:", "1", "}", 512), ErrorCode.LimitExceeded);
  assertFails(nest("{a:", "{}", "}", 512), ErrorCode.LimitExceeded);
  assertFails("[".repeat(200000), ErrorCode.LimitExceeded);
  assertFails(nest("bool(", "1", ")", 513), ErrorCode.LimitExceeded);
  assertFails("bool(".repeat(100000), ErrorCode.LimitExceeded);
  assertFails("[I;bool(".repeat(100000), ErrorCode.MalformedData);
});

test("SNBT: 512段を超える書き出しはLIMIT_EXCEEDED", () => {
  let list = new NbtList();

  // 512段のリストを組み立てる
  for (let index = 1; index < 512; index++) {
    const outer = new NbtList();
    outer.add(list);
    list = outer;
  }

  assert.ok(snbt.parse(snbt.write(list)).equals(list));
  assert.ok(snbt.parse(snbt.writePretty(list)).equals(list));

  const tooDeep = new NbtList();
  tooDeep.add(list);

  for (const write of [snbt.write, snbt.writePretty]) {
    assert.throws(
      () => write(tooDeep),
      (error: unknown) => error instanceof SpringNbtError && error.code === ErrorCode.LimitExceeded,
    );
  }
});

test("SNBT: 書き出しは末端の値も1段に数える", () => {
  let tag: NbtTag = new NbtInt(1);

  // 末端の値を含めて512段のcompoundを組み立てる
  for (let index = 1; index < 512; index++) {
    const outer = new NbtCompound();
    outer.set("a", tag);
    tag = outer;
  }

  assert.ok(snbt.parse(snbt.write(tag)).equals(tag));
  assert.ok(snbt.parse(snbt.writePretty(tag)).equals(tag));

  const tooDeep = new NbtCompound();
  tooDeep.set("a", tag);

  // 1行の出力と整形した出力の両方で弾く
  for (const write of [snbt.write, snbt.writePretty]) {
    assert.throws(
      () => write(tooDeep),
      (error: unknown) => error instanceof SpringNbtError && error.code === ErrorCode.LimitExceeded,
    );
  }
});

test("SNBT: floatの正準10進表記は偶数丸め", () => {
  const cases: Array<[number, string]> = [
    [0x48575188, "220486.12f"],
    [0x39800000, "0.00024414062f"],
    [0x7f7fffff, "3.4028235E38f"],
    [0xff7fffff, "-3.4028235E38f"],
    [0x7f7ffffe, "3.4028233E38f"],
    [0x15ae43fd, "7.038531E-26f"],
    [0x00000001, "1.0E-45f"],
  ];
  const view = new DataView(new ArrayBuffer(4));

  for (const [bits, expected] of cases) {
    view.setUint32(0, bits, false);
    assert.equal(snbt.write(new NbtFloat(view.getFloat32(0, false))), expected);
    assert.equal(floatBits(parsedFloat(expected)), bits, expected);
  }
});

test("SNBT: doubleの正準10進表記は偶数丸め", () => {
  const cases: Array<[bigint, string]> = [
    [0x3e70000000000000n, "5.9604644775390625E-8d"],
    [0x0060000000000000n, "7.1202363472230444E-307d"],
    [0x7fefffffffffffffn, "1.7976931348623157E308d"],
    [0x0000000000000001n, "5.0E-324d"],
  ];
  const view = new DataView(new ArrayBuffer(8));

  for (const [bits, expected] of cases) {
    view.setBigUint64(0, bits, false);
    assert.equal(snbt.write(new NbtDouble(view.getFloat64(0, false))), expected);
    assert.equal(doubleBits(parsedDouble(expected)), bits, expected);
  }
});
