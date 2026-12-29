/**
 * 圧縮データの展開、書き出しの深さ、タグの扱いの単体テスト
 *
 * 他言語版と同じ検証項目を持つ
 * 共通テストベクタによる言語間比較はspec/run-conformance.shが担当し、
 * ここではAPIの振る舞いを直接確かめる
 */

import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import zlib, { deflateRawSync, deflateSync, gzipSync } from "node:zlib";

import {
  ChunkCompression,
  RawChunk,
  RegionFile,
  RegionFileMode,
} from "../src/anvil/index.js";
import { ErrorCode, SpringNbtError } from "../src/errors.js";
import {
  Compression,
  NamedTag,
  NbtByteArray,
  NbtCompound,
  NbtInt,
  NbtIntArray,
  NbtList,
  NbtLongArray,
  NbtString,
  TagType,
  readBytes,
  readBytesAll,
  snbt,
  writeBytes,
} from "../src/nbt/index.js";
import { tableCrc32 } from "../src/nbt/_inflate.js";
import { syncBuiltinESMExports } from "node:module";
import type { ZlibOptions } from "node:zlib";

const UNCOMPRESSED = { compression: Compression.None };

/** 名前hello worldのCompoundに、name=Bananramaだけを持つ無圧縮のNBT */
function document(): Uint8Array {
  return Uint8Array.from([
    0x0a, 0x00, 0x0b, ...Buffer.from("hello world", "ascii"),
    0x08, 0x00, 0x04, ...Buffer.from("name", "ascii"),
    0x00, 0x09, ...Buffer.from("Bananrama", "ascii"),
    0x00,
  ]);
}

function gz(data: Uint8Array): Uint8Array {
  return Uint8Array.from(gzipSync(data));
}

function zl(data: Uint8Array): Uint8Array {
  return Uint8Array.from(deflateSync(data));
}

function concat(...parts: Uint8Array[]): Uint8Array {
  return Uint8Array.from(Buffer.concat(parts));
}

function hex(text: string): Uint8Array {
  return Uint8Array.from(Buffer.from(text, "hex"));
}

/** 指定した位置の1ビットを反転する */
function flipped(data: Uint8Array, position: number): Uint8Array {
  const result = data.slice();
  result[position] ^= 0x01;
  return result;
}

/** gzipの末尾にあるCRC32は、圧縮する前のバイト列のもの */
function crc32(data: Uint8Array): Uint8Array {
  const compressed = gz(data);
  return compressed.slice(compressed.length - 8, compressed.length - 4);
}

/** zlibの辞書を使って圧縮する */
function dictionaryCompressed(data: Uint8Array): Uint8Array {
  return Uint8Array.from(deflateSync(data, { dictionary: Buffer.from("Bananrama") }));
}

function expectCode(fn: () => unknown, expected: ErrorCode): void {
  assert.throws(fn, (error: unknown) => {
    assert.ok(error instanceof SpringNbtError, `SpringNbtError ではない: ${String(error)}`);
    assert.equal(error.code, expected, error.message);
    return true;
  });
}

function nameOf(bytes: Uint8Array): string {
  return readBytes(bytes).tag.getString("name");
}

/** 一時フォルダーのリージョンを開いて処理し、後始末する */
function withRegion(body: (region: RegionFile) => void): void {
  const work = mkdtempSync(join(tmpdir(), "springnbt-"));

  try {
    const region = RegionFile.open(join(work, "r.0.0.mca"), RegionFileMode.ReadWrite);
    body(region);
    region.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

// ---------------------------------------------------------------------------
// 圧縮データの展開
// ---------------------------------------------------------------------------

test("途中で切れた圧縮データはMALFORMED_DATAになる", () => {
  for (const data of [gz(document()), zl(document())]) {
    // どこで切れても、壊れたデータとして扱う
    for (let length = 1; length < data.length; length++) {
      expectCode(() => readBytes(data.subarray(0, length)), ErrorCode.MalformedData);
      expectCode(() => readBytesAll(data.subarray(0, length)), ErrorCode.MalformedData);
    }
  }
});

test("チェックサムや展開後の長さが合わなければMALFORMED_DATAになる", () => {
  const gzipped = gz(document());
  const zlibbed = zl(document());
  const broken = [
    flipped(gzipped, gzipped.length - 8),
    flipped(gzipped, gzipped.length - 1),
    flipped(zlibbed, zlibbed.length - 1),
  ];

  for (const data of broken) {
    expectCode(() => readBytes(data), ErrorCode.MalformedData);
    expectCode(() => readBytesAll(data), ErrorCode.MalformedData);
  }
});

test("壊れたヘッダーと辞書を使うzlibはMALFORMED_DATAになる", () => {
  const gzipped = gz(document());
  const zlibbed = zl(document());
  const broken = [
    // 予約されたフラグ
    concat(gzipped.subarray(0, 3), hex("20"), gzipped.subarray(4)),
    // deflate以外の圧縮法
    concat(gzipped.subarray(0, 2), hex("07"), gzipped.subarray(3)),
    // ヘッダーのCRCが合わない
    concat(hex("1f8b0802000000000000ffff"), gzipped.subarray(10)),
    // 辞書を使うzlib
    dictionaryCompressed(document()),
    concat(hex("782000000001"), zlibbed.subarray(2)),
    concat(hex("78bb00000001"), zlibbed.subarray(2)),
  ];

  for (const data of broken) {
    expectCode(() => readBytes(data), ErrorCode.MalformedData);
    expectCode(() => readBytesAll(data), ErrorCode.MalformedData);
  }
});

test("出力より前を指す距離はMALFORMED_DATAになる", () => {
  // 出力は空のCompoundになるが、2バイト目より後を出力より前の位置から写している
  expectCode(() => readBytes(hex("789ce3026200002c000b")), ErrorCode.MalformedData);
  expectCode(
    () => readBytes(hex("1f8b08000000000000ffe3026200783ff94e04000000")),
    ErrorCode.MalformedData,
  );
});

test("最後のブロックが無いストリームはMALFORMED_DATAになる", () => {
  // 末尾はチェックサムと一致するが、最後の印が付いたブロックが無い
  const block = hex("002b00d4ff0a0000070001620000001f0000000000000000000000000000000000000000000000000000000000000000");
  expectCode(
    () => readBytes(concat(hex("7801"), block, hex("15400094"))),
    ErrorCode.MalformedData,
  );
  expectCode(
    () => readBytes(concat(hex("1f8b08000000000000ff"), block, hex("6b608d2c2b000000"))),
    ErrorCode.MalformedData,
  );
});

/** 追加フィールド、ファイル名、コメント、ヘッダーのCRCをすべて持つgzipを作る */
function gzipWithOptionalFields(data: Uint8Array): Uint8Array {
  const header = concat(
    hex("1f8b081e0000000000ff"),
    hex("040041420000"),
    Buffer.from("name\0comment\0", "ascii"),
  );
  const length = Buffer.alloc(4);
  length.writeUInt32LE(data.length);

  return concat(
    header,
    crc32(header).subarray(0, 2),
    deflateRawSync(data),
    crc32(data),
    length,
  );
}

test("表で計算するCRC32はgzipの末尾の値と一致する", () => {
  // zlib.crc32が無い古いNodeでは、表の計算を使う
  for (const length of [0, 1, 7, 8, 255, 4096]) {
    const data = Uint8Array.from({ length }, (_, index) => (index * 31 + 7) & 0xff);
    const expected = Buffer.from(crc32(data)).readUInt32LE(0);
    assert.equal(tableCrc32(data), expected);
  }
});

test("追加の項目を持つgzipヘッダーを読める", () => {
  assert.equal(nameOf(gzipWithOptionalFields(document())), "Bananrama");
});

test("連なったgzipのメンバーは続けてつなぐ", () => {
  const doc = document();

  // 1つの文書を分けて圧縮してつないでも読める
  assert.equal(nameOf(concat(gz(doc.subarray(0, 7)), gz(doc.subarray(7)))), "Bananrama");
  assert.equal(
    nameOf(concat(gz(doc.subarray(0, 3)), gz(new Uint8Array(0)), gz(doc.subarray(3)))),
    "Bananrama",
  );

  // 文書2つをつないだものは、2つの文書として読む
  const twice = concat(gz(doc), gz(doc));
  expectCode(() => readBytes(twice), ErrorCode.MalformedData);
  assert.equal(readBytesAll(twice).length, 2);
});

test("次のメンバーに見えて読めないgzipはMALFORMED_DATAになる", () => {
  const first = gz(document());
  const second = gz(document());
  const tails = [
    second.subarray(0, 10),
    second.subarray(0, second.length - 1),
    hex("1f8b0858585858585858"),
    flipped(second, second.length - 8),
  ];

  for (const tail of tails) {
    expectCode(() => readBytes(concat(first, tail)), ErrorCode.MalformedData);
    expectCode(() => readBytesAll(concat(first, tail)), ErrorCode.MalformedData);
  }
});

test("圧縮データの後ろの余分なバイトは無視する", () => {
  const gzipped = gz(document());
  const zlibbed = zl(document());
  const gzipTails = [
    Buffer.from("junk"),
    hex("1f8b58585858"),
    // 次のメンバーに見えても、10バイトに満たなければ読まない
    hex("1f8b08000000000000"),
    concat(hex("1f8b07"), new Uint8Array(20)),
    new Uint8Array(32),
    document(),
  ];

  for (const tail of gzipTails) {
    assert.equal(nameOf(concat(gzipped, tail)), "Bananrama");
    assert.equal(readBytesAll(concat(gzipped, tail)).length, 1);
  }

  // zlibの後ろは、何が続いても読まない
  for (const tail of [Buffer.from("junk"), new Uint8Array(32), gzipped, zlibbed, document()]) {
    assert.equal(nameOf(concat(zlibbed, tail)), "Bananrama");
    assert.equal(readBytesAll(concat(zlibbed, tail)).length, 1);
  }
});

test("展開後サイズの上限は展開しながら調べる", () => {
  const doc = document();

  for (const compress of [gz, zl]) {
    const data = compress(doc);
    readBytes(data, { maxDecompressedSize: doc.length });
    expectCode(
      () => readBytes(data, { maxDecompressedSize: doc.length - 1 }),
      ErrorCode.LimitExceeded,
    );

    // 上限を超えたところで打ち切るので、その後ろが欠けていてもLIMIT_EXCEEDEDになる
    const zeros = compress(new Uint8Array(1 << 20));
    expectCode(
      () => readBytes(zeros.subarray(0, zeros.length >> 1), { maxDecompressedSize: 1000 }),
      ErrorCode.LimitExceeded,
    );
    expectCode(() => readBytes(data, { maxDecompressedSize: 0 }), ErrorCode.LimitExceeded);
  }
});

/** 文書を出力し切ったところより後ろが壊れている圧縮データを作る */
function brokenAfterTheOutput(data: Uint8Array): Uint8Array[] {
  // 無圧縮ブロックで文書を出力し、その後に種類が不正なブロックを置く
  const length = data.length;
  const header = Uint8Array.of(0x00, length & 0xff, length >> 8, ~length & 0xff, (~length >> 8) & 0xff);
  const body = concat(header, data, Uint8Array.of(0x07));
  const gzipped = gz(data);
  const zlibbed = zl(data);

  return [
    concat(hex("7801"), body),
    concat(hex("1f8b08000000000000ff"), body),
    flipped(gzipped, gzipped.length - 8),
    flipped(zlibbed, zlibbed.length - 1),
  ];
}

test("上限を超えた後ろが壊れていてもLIMIT_EXCEEDEDになる", () => {
  const doc = document();

  // 上限を超えた時点で打ち切るので、その後ろの壊れは調べない
  for (const data of brokenAfterTheOutput(doc)) {
    for (const size of [0, 10, doc.length - 1]) {
      expectCode(() => readBytes(data, { maxDecompressedSize: size }), ErrorCode.LimitExceeded);
    }

    for (const size of [-1, doc.length, doc.length + 1]) {
      expectCode(() => readBytes(data, { maxDecompressedSize: size }), ErrorCode.MalformedData);
    }
  }
});

/**
 * 無圧縮のブロックを作る
 * lengthは宣言する長さで、dataより長ければ途中で切れた形になる
 */
function storedBlock(data: Uint8Array, length = data.length): Uint8Array {
  const header = Uint8Array.of(0x00, length & 0xff, length >> 8, ~length & 0xff, (~length >> 8) & 0xff);
  return concat(header, data);
}

test("出力のちょうど上限で壊れていればMALFORMED_DATA、超えてから壊れていればLIMIT_EXCEEDED", () => {
  const output = Uint8Array.from({ length: 200 }, (_, index) => index % 251);
  // 出力の先頭より前を指す参照を作るため、辞書を使って圧縮し、辞書を渡さずに展開する
  const dictionary = Uint8Array.from({ length: 1000 }, (_, index) => (index * 7919) % 256);
  const bodies = [
    // 不正な種類のブロック、途中で切れたブロック、遠すぎる距離の参照
    concat(storedBlock(output), Uint8Array.of(0x07)),
    concat(storedBlock(output.subarray(0, 100)), storedBlock(output.subarray(100), 150)),
    concat(storedBlock(output), Uint8Array.from(deflateRawSync(dictionary.subarray(0, 100), { dictionary }))),
  ];

  // zlibとgzipのどちらの包みでも同じ
  for (const body of bodies) {
    // 壊れ方ごとに、2つの包みで確かめる
    for (const data of [concat(hex("7801"), body), concat(hex("1f8b08000000000000ff"), body)]) {
      expectCode(() => readBytes(data, { maxDecompressedSize: output.length }), ErrorCode.MalformedData);
      expectCode(() => readBytes(data, { maxDecompressedSize: output.length - 1 }), ErrorCode.LimitExceeded);
    }
  }
});

test("上限を指定して壊れた入力を読むとき、展開し直すのは1回だけ", () => {
  // 圧縮率が中くらいの入力は、壊れた位置を少しずつ探すと何度も展開することになる
  const plain = new Uint8Array(100000);

  // 8バイトに1つだけ違う値を置く
  for (let index = 0; index < plain.length; index += 8) {
    plain[index] = (index * 31) % 251;
  }

  const body = deflateRawSync(plain, { finishFlush: zlib.constants.Z_FULL_FLUSH });
  const inputs = [
    // 出力の場所が無くても見つかる壊れと、次の出力を書こうとして見つかる途中の切れ
    concat(hex("7801"), body, Uint8Array.of(0x07)),
    concat(hex("7801"), body),
  ];
  const original = zlib.inflateSync;
  let calls = 0;

  // ライブラリが取り込んだ名前も差し替わるようにする
  zlib.inflateSync = ((input: Uint8Array, options: ZlibOptions) => {
    calls += 1;
    return original(input, options);
  }) as typeof zlib.inflateSync;
  syncBuiltinESMExports();

  try {
    // 出力をため込む展開は、最初の1回と調べ直しの1回だけにする
    for (const data of inputs) {
      calls = 0;
      expectCode(() => readBytes(data, { maxDecompressedSize: plain.length }), ErrorCode.MalformedData);
      assert.equal(calls, 2);
      calls = 0;
      expectCode(() => readBytes(data, { maxDecompressedSize: plain.length - 1 }), ErrorCode.LimitExceeded);
      assert.equal(calls, 2);
    }
  } finally {
    zlib.inflateSync = original;
    syncBuiltinESMExports();
  }
});

test("小さいメンバーが多数あるgzipでも、出力に見合わないメモリを使わない", () => {
  const members = 20000;
  // 0を20000個持つバイト配列を、0の1バイトごとに別のメンバーにする
  const head = Uint8Array.of(0x0a, 0x00, 0x00, 0x07, 0x00, 0x01, 0x64, 0x00, 0x00, 0x4e, 0x20);
  const zero = gz(Uint8Array.of(0));
  const data = concat(gz(head), ...new Array<Uint8Array>(members).fill(zero), gz(Uint8Array.of(0)));
  const before = process.memoryUsage().arrayBuffers;

  assert.equal(readBytes(data).tag.getByteArray("d").length, members);

  // メンバーごとに出力の区切り（16KiB）を持ち続けると、300MBを超える
  assert.ok(process.memoryUsage().arrayBuffers - before < 200e6);
});

test("展開後サイズの上限はgzipの全メンバーの合計に当てる", () => {
  const doc = document();
  const data = concat(gz(doc.subarray(0, 7)), gz(doc.subarray(7)));

  readBytes(data, { maxDecompressedSize: doc.length });
  expectCode(
    () => readBytes(data, { maxDecompressedSize: doc.length - 1 }),
    ErrorCode.LimitExceeded,
  );
});

test("展開後サイズの上限に型の最大値を指定しても読める", () => {
  const doc = document();
  const options = { maxDecompressedSize: Number.MAX_SAFE_INTEGER };

  for (const data of [gz(doc), zl(doc), concat(gz(doc.subarray(0, 7)), gz(doc.subarray(7)))]) {
    assert.equal(readBytes(data, options).tag.getString("name"), "Bananrama");
  }
});

test("メンバーの多いgzipも展開できる", () => {
  // 空のメンバーが多数続いても、前の文書はそのまま読める
  const empty = gz(new Uint8Array(0));
  const data = concat(gz(document()), ...Array.from({ length: 20000 }, () => empty));

  assert.equal(nameOf(data), "Bananrama");
});

test("無圧縮の入力には展開後サイズの上限を当てない", () => {
  const doc = document();

  for (const size of [0, 10]) {
    readBytes(doc, { maxDecompressedSize: size });
    readBytes(doc, { compression: Compression.None, maxDecompressedSize: size });
    assert.equal(readBytesAll(concat(doc, doc), { maxDecompressedSize: size }).length, 2);
  }
});

test("zlibで繰り返し書いても同じバイト列になる", () => {
  const named = readBytes(document());
  const first = writeBytes(named, { compression: Compression.Zlib });

  for (let index = 0; index < 200; index++) {
    assert.deepEqual(writeBytes(named, { compression: Compression.Zlib }), first);
  }
});

test("末尾の欠けた圧縮データを持つチャンクはMALFORMED_DATAになる", () => {
  const cases: Array<[ChunkCompression, Uint8Array, number]> = [
    [ChunkCompression.Gzip, gz(document()), 8],
    [ChunkCompression.Zlib, zl(document()), 4],
  ];

  withRegion((region) => {
    for (const [compression, data, trailer] of cases) {
      for (const cut of [1, trailer, data.length >> 1]) {
        region.writeChunkRaw(0, 0, new RawChunk(compression, data.slice(0, data.length - cut)));
        expectCode(() => region.readChunk(0, 0), ErrorCode.MalformedData);
      }
    }
  });
});

test("チャンクの展開はNBTの読み込みと同じ決まりに従う", () => {
  const doc = document();
  const readable = [
    new RawChunk(ChunkCompression.Gzip, concat(gz(doc.subarray(0, 7)), gz(doc.subarray(7)))),
    new RawChunk(ChunkCompression.Gzip, concat(gz(doc), Buffer.from("junk"))),
    new RawChunk(ChunkCompression.Zlib, concat(zl(doc), Buffer.from("junk"))),
  ];
  const broken = [
    new RawChunk(ChunkCompression.Gzip, concat(gz(doc), gz(doc).subarray(0, 10))),
    new RawChunk(ChunkCompression.Zlib, dictionaryCompressed(doc)),
  ];

  withRegion((region) => {
    for (const raw of readable) {
      region.writeChunkRaw(0, 0, raw);
      assert.equal(region.readChunk(0, 0)!.getString("name"), "Bananrama");
    }

    for (const raw of broken) {
      region.writeChunkRaw(0, 0, raw);
      expectCode(() => region.readChunk(0, 0), ErrorCode.MalformedData);
    }
  });
});

// ---------------------------------------------------------------------------
// 深さの上限
// ---------------------------------------------------------------------------

/** ルートを含めてdepth段のCompoundを作る */
function nested(depth: number): NbtCompound {
  let root = new NbtCompound();

  for (let level = 1; level < depth; level++) {
    const outer = new NbtCompound();
    outer.set("a", root);
    root = outer;
  }

  return root;
}

/** ルートのCompoundの下に、リストを入れ子にして合わせてdepth段にする */
function nestedLists(depth: number): NbtCompound {
  let inner = new NbtList();

  for (let level = 2; level < depth; level++) {
    inner = new NbtList(TagType.List, [inner]);
  }

  const root = new NbtCompound();
  root.set("a", inner);
  return root;
}

function writeUncompressed(root: NbtCompound): Uint8Array {
  return writeBytes(new NamedTag("", root), UNCOMPRESSED);
}

test("上限より深いデータの書き出しはLIMIT_EXCEEDEDになる", () => {
  writeUncompressed(nested(512));
  writeUncompressed(nestedLists(512));

  for (const root of [nested(513), nestedLists(513)]) {
    expectCode(() => writeUncompressed(root), ErrorCode.LimitExceeded);
    expectCode(() => writeBytes(new NamedTag("", root)), ErrorCode.LimitExceeded);
  }

  // 値も1段に数える
  const leaf = nested(512);
  let deepest = leaf;

  while (deepest.containsKey("a")) {
    deepest = deepest.getCompound("a");
  }

  deepest.set("v", new NbtInt(1));
  expectCode(() => writeUncompressed(leaf), ErrorCode.LimitExceeded);
});

test("書き出しの深さ上限は引き上げられる", () => {
  const data = writeBytes(new NamedTag("", nested(600)), {
    compression: Compression.None,
    maxDepth: 600,
  });

  readBytes(data, { compression: Compression.None, maxDepth: 600 });
  expectCode(() => readBytes(data, UNCOMPRESSED), ErrorCode.LimitExceeded);
});

test("自分自身を含むCompoundの書き出しはLIMIT_EXCEEDEDになる", () => {
  const root = new NbtCompound();
  root.set("self", root);

  expectCode(() => writeUncompressed(root), ErrorCode.LimitExceeded);
});

test("深いデータと浅いデータを交互に繰り返し読める", () => {
  const deep = writeUncompressed(nested(511));

  // TypeScriptは1つのスレッドで動くので、繰り返し読んで確かめる
  for (let index = 0; index < 100; index++) {
    readBytes(deep);
    assert.equal(nameOf(document()), "Bananrama");
  }
});

// ---------------------------------------------------------------------------
// タグの扱い
// ---------------------------------------------------------------------------

test("配列の要素の境目の値を書き出して読み戻せる", () => {
  const root = new NbtCompound();
  root.set("b", new NbtByteArray(Int8Array.of(-128, 0, 127)));
  root.set("i", new NbtIntArray(Int32Array.of(-2147483648, 0, 2147483647)));
  root.set("l", new NbtLongArray(BigInt64Array.of(-9223372036854775808n, 0n, 9223372036854775807n)));

  assert.ok(readBytes(writeUncompressed(root)).tag.equals(root));
  assert.ok(snbt.parse(snbt.write(root)).equals(root));
});

test("サロゲートペアで指定したキーを型付き取得子で取り出せる", () => {
  const pair = "\ud83d\ude00";
  const root = new NbtCompound();
  root.setString(pair, "x");

  assert.equal(root.optString(pair), "x");
  assert.equal(root.getString(pair), "x");
  assert.equal(root.getString("\u{1F600}"), "x");

  root.setInt(pair, 3);
  assert.equal(root.optInt(pair), 3);
  assert.equal(root.getInt(pair), 3);
});

test("リストの範囲外の位置への挿入と差し替えは弾く", () => {
  const empty = new NbtList();

  for (const index of [1, -1, 100]) {
    assert.throws(() => empty.insert(index, new NbtInt(1)), RangeError);
    assert.throws(() => empty.set(index, new NbtInt(1)), RangeError);
  }

  // 失敗した操作で要素型が確定していない
  assert.equal(empty.elementType, TagType.End);

  const values = new NbtList(TagType.Int, [new NbtInt(1), new NbtInt(2)]);

  for (const index of [3, -3, 100]) {
    assert.throws(() => values.insert(index, new NbtInt(9)), RangeError);
  }

  values.insert(2, new NbtInt(3));
  values.insert(0, new NbtInt(0));
  assert.deepEqual([...values].map((value) => (value as NbtInt).value), [0, 1, 2, 3]);
});

test("リストの要素を差し替えられる", () => {
  const values = new NbtList(TagType.Int, [new NbtInt(1), new NbtInt(2)]);

  values.set(1, new NbtInt(5));

  assert.deepEqual([...values].map((value) => (value as NbtInt).value), [1, 5]);
  expectCode(() => values.set(0, new NbtString("x")), ErrorCode.UnexpectedTagType);
  assert.ok(values.get(0).equals(new NbtInt(1)));
});
