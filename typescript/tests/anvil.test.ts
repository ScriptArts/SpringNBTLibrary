/**
 * Anvilリージョンファイルの読み書き
 *
 * 他言語版と同じ検証項目を持つ
 * 共通テストベクタによる言語間比較はspec/run-conformance.shが担当し、
 * ここではAPIの振る舞いを直接確かめる
 */

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import {
  chmodSync,
  chownSync,
  closeSync,
  cpSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmdirSync,
  rmSync,
  statSync,
  symlinkSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import fs from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test, { type TestContext } from "node:test";
import { fileURLToPath } from "node:url";
import { deflateSync, gzipSync } from "node:zlib";

import { TARGET_DATA_VERSION } from "../src/index.js";
import { ErrorCode, SpringNbtError } from "../src/errors.js";
import {
  ChunkCompression,
  ChunkPos,
  RawChunk,
  RegionFile,
  RegionFileMode,
  RegionFolder,
  RegionPos,
  SECTOR_SIZE,
} from "../src/anvil/index.js";
import { NbtByteArray, NbtCompound, NbtInt, NbtString } from "../src/nbt/index.js";
import { canSyncDirectory, recordReplacements, withPatchedFs } from "./fsCalls.js";
import { makeFifo, withFifoRelease } from "./fifo.js";
import { renameRetry } from "../src/anvil/files.js";
import { decompressChunk } from "../src/anvil/regionFile.js";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const REPO_ROOT = join(HERE, "..", "..", "..");
const VECTORS = join(REPO_ROOT, "spec", "testdata", "anvil");

/** 共通テストベクタのディレクトリ */
function vectorDir(name: string): string {
  const path = join(VECTORS, name);

  if (!existsSync(path)) {
    throw new Error(`テストベクタが見つからない: anvil/${name}`);
  }

  return path;
}

/** テストごとの一時ディレクトリを作る */
function makeWorkDir(): string {
  return mkdtempSync(join(tmpdir(), "springnbt-test-"));
}

/** ベクタを一時ディレクトリへ複製し、書き込みテストで原本を汚さないようにする */
function copyVector(name: string, work: string): string {
  const destination = join(work, name);
  cpSync(vectorDir(name), destination, { recursive: true });
  return destination;
}

/**
 * チャンクを読んでxPosを返す
 * チャンクが無ければテストを失敗させる
 */
function readXPos(region: RegionFile, chunkX: number, chunkZ: number): number {
  const chunk = region.readChunk(chunkX, chunkZ);
  assert.ok(chunk !== undefined);
  return chunk.getInt("xPos");
}

function sampleChunk(x: number, z: number): NbtCompound {
  const chunk = new NbtCompound();
  chunk.set("DataVersion", new NbtInt(TARGET_DATA_VERSION));
  chunk.set("xPos", new NbtInt(x));
  chunk.set("zPos", new NbtInt(z));
  chunk.set("yPos", new NbtInt(-4));
  chunk.set("Status", new NbtString("minecraft:full"));
  return chunk;
}

/**
 * 圧縮しても縮まないバイト列を作る
 * サイズを狙いどおりに制御できるようにするため
 */
function incompressible(length: number): Int8Array {
  const result = new Int8Array(length);
  let state = 0x12345678;

  // 線形合同法で疑似乱数を作る
  // テストの再現性を保つため、固定の種を使う
  for (let index = 0; index < length; index++) {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    result[index] = (state >>> 24) << 24 >> 24;
  }

  return result;
}

function assertErrorCode(fn: () => unknown, expected: ErrorCode): void {
  try {
    fn();
  } catch (error) {
    assert.ok(error instanceof SpringNbtError, `SpringNbtError ではない: ${String(error)}`);
    assert.equal(error.code, expected);
    return;
  }

  assert.fail(`例外が送出されなかった (期待 ${expected})`);
}

// ---------------------------------------------------------------------------
// 座標計算
// ---------------------------------------------------------------------------

test("チャンク座標は負の値でも正しく求まる", () => {
  const cases: Array<[number, number, number, number, number, number]> = [
    [0, 0, 0, 0, 0, 0],
    [31, 31, 0, 0, 31, 31],
    [32, 32, 1, 1, 0, 0],
    [-1, -1, -1, -1, 31, 31],
    [-32, -32, -1, -1, 0, 0],
    [-33, -33, -2, -2, 31, 31],
  ];

  // 算術右シフトなので負の座標でも正しく求まる
  for (const [chunkX, chunkZ, regionX, regionZ, localX, localZ] of cases) {
    const position = new ChunkPos(chunkX, chunkZ);
    assert.equal(position.region.x, regionX);
    assert.equal(position.region.z, regionZ);
    assert.equal(position.localX, localX);
    assert.equal(position.localZ, localZ);
    assert.equal(position.index, localX + localZ * 32);
  }
});

test("リージョンのファイル名を往復できる", () => {
  assert.equal(new RegionPos(-1, 2).fileName, "r.-1.2.mca");
  assert.ok(RegionPos.fromFileName("r.-1.2.mca")?.equals(new RegionPos(-1, 2)));

  // 形式が違うものは受け付けない
  assert.equal(RegionPos.fromFileName("r.0.0.mcr"), undefined);
  assert.equal(RegionPos.fromFileName("region.mca"), undefined);
  assert.equal(RegionPos.fromFileName("r.a.0.mca"), undefined);
});

// ---------------------------------------------------------------------------
// 読み込み
// ---------------------------------------------------------------------------

test("空のリージョンにはチャンクが無い", () => {
  const region = RegionFile.open(join(vectorDir("empty"), "r.0.0.mca"));
  assert.equal(region.chunkPositions().length, 0);
  assert.equal(region.hasChunk(0, 0), false);
  assert.equal(region.readChunk(0, 0), undefined);
  region.close();
});

test("チャンクが 1 つのリージョンを読める", () => {
  const region = RegionFile.open(join(vectorDir("single_chunk"), "r.0.0.mca"));
  const positions = region.chunkPositions();

  assert.equal(positions.length, 1);
  assert.ok(positions[0].equals(new ChunkPos(0, 0)));
  const chunk = region.readChunk(0, 0);
  assert.ok(chunk !== undefined);
  assert.equal(chunk.getInt("DataVersion"), 5023);
  assert.equal(chunk.getString("Status"), "minecraft:full");
  assert.equal(region.timestamp(0, 0), 1700000000);
  region.close();
});

test("圧縮方式が混在していても読める", () => {
  const region = RegionFile.open(join(vectorDir("mixed_compression"), "r.0.0.mca"));

  assert.equal(region.readChunkRaw(0, 0)?.compression, ChunkCompression.Gzip);
  assert.equal(region.readChunkRaw(1, 0)?.compression, ChunkCompression.Zlib);
  assert.equal(region.readChunkRaw(2, 0)?.compression, ChunkCompression.None);

  // 方式が違っても中身は同じように読める
  for (let x = 0; x < 3; x++) {
    assert.equal(region.readChunk(x, 0)?.getInt("xPos"), x);
  }

  region.close();
});

test("LZ4 圧縮のチャンクを読める", () => {
  const region = RegionFile.open(join(vectorDir("lz4"), "r.0.0.mca"));

  // 1ブロック / 2ブロック連結 / 無圧縮ブロック / 重なりのあるマッチ
  for (let x = 0; x < 4; x++) {
    assert.equal(region.readChunkRaw(x, 0)?.compression, ChunkCompression.Lz4);
    assert.equal(region.readChunk(x, 0)?.getInt("xPos"), x);
  }

  // 同じバイトの繰り返しは、重なりのあるマッチとして詰められている
  assert.equal(region.readChunk(3, 0)?.getString("filler"), "A".repeat(4000));
  region.close();
});

test("LZ4Block のマジックが壊れていたら弾く", () => {
  const region = RegionFile.open(join(vectorDir("lz4_bad_magic"), "r.0.0.mca"));

  assert.throws(
    () => region.readChunk(0, 0),
    (error: SpringNbtError) => error.code === ErrorCode.MalformedData,
  );

  region.close();
});

test("途中で切れたGZipのチャンクはMALFORMED_DATAになる", () => {
  const work = makeWorkDir();

  try {
    const directory = copyVector("lz4", work);
    const region = RegionFile.open(join(directory, "r.0.0.mca"), RegionFileMode.ReadWrite);

    // GZipのヘッダだけで本体が無い、途中で切れたチャンク
    const truncated = Uint8Array.from([0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);
    region.writeChunkRaw(0, 0, new RawChunk(ChunkCompression.Gzip, truncated));

    assert.throws(
      () => region.readChunk(0, 0),
      (error: SpringNbtError) => error.code === ErrorCode.MalformedData,
    );

    region.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("LZ4 では書き出せない", () => {
  const work = makeWorkDir();

  try {
    const directory = copyVector("lz4", work);
    const region = RegionFile.open(join(directory, "r.0.0.mca"), RegionFileMode.ReadWrite);

    // LZ4は読み込みのみ対応なので、圧縮して書き出すことはできない
    const chunk = region.readChunk(0, 0)!;
    assert.throws(
      () => region.writeChunk(0, 0, chunk, ChunkCompression.Lz4),
      (error: SpringNbtError) => error.code === ErrorCode.UnsupportedFeature,
    );

    region.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("触っていない LZ4 チャンクは圧縮方式が保たれる", () => {
  const work = makeWorkDir();

  try {
    const directory = copyVector("lz4", work);
    const path = join(directory, "r.0.0.mca");
    const before = readFileSync(path);

    // 触らずに閉じるだけ
    // 生バイトに手を加えないので、LZ4のまま残る
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.close();

    assert.deepEqual(readFileSync(path), before);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("外部ファイルへ退避されたチャンクを読める", () => {
  const region = RegionFile.open(join(vectorDir("external_mcc"), "r.0.0.mca"));
  const raw = region.readChunkRaw(0, 0);

  assert.equal(raw?.external, true);
  assert.equal(raw?.compression, ChunkCompression.Zlib);
  assert.equal(region.readChunk(0, 0)?.getString("Status"), "minecraft:full");
  region.close();
});

test("壊れたヘッダを弾く", () => {
  for (const vector of [
    "bad_offset",
    "overlapping_sectors",
    "offset_out_of_file",
    "truncated_chunk",
    "truncated_length",
  ]) {
    assertErrorCode(
      () => RegionFile.open(join(vectorDir(vector), "r.0.0.mca")),
      ErrorCode.MalformedData,
    );
  }
});

test("長さが4096の倍数でないファイルは、末尾をゼロで埋めたものとして読む", () => {
  for (const [vector, chunkCount] of [
    ["unaligned_tail", 2],
    ["unaligned_extra_byte", 1],
  ] as const) {
    const path = join(vectorDir(vector), "r.0.0.mca");
    const original = readFileSync(path);

    // 長さが4096の倍数でないことを前提にしたベクタ
    assert.notEqual(original.length % SECTOR_SIZE, 0);

    const region = RegionFile.open(path);
    const positions = region.chunkPositions();
    assert.equal(positions.length, chunkCount);

    // すべてのチャンクを最後まで読めること
    for (const position of positions) {
      assert.equal(readXPos(region, position.x, position.z), position.x);
    }

    // 組み立て直すと、元のバイト列の後ろに次のセクタ境界までゼロが続く
    const padding = SECTOR_SIZE - (original.length % SECTOR_SIZE);
    const expected = new Uint8Array(original.length + padding);
    expected.set(original);
    assert.deepEqual(region.toBytes(), expected);
    region.close();
  }
});

test("長さが4096の倍数でないファイルは、変えなければ書き直さない", () => {
  const work = makeWorkDir();

  try {
    const directory = copyVector("unaligned_tail", work);
    const path = join(directory, "r.0.0.mca");
    const original = readFileSync(path);

    // 読み書きで開いても、変えなければ書き出しても閉じてもファイルは元のまま
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.readChunk(1, 0);
    region.flush();
    region.close();

    // ワールドが使うフォルダの書き出しでも同じ
    const folder = RegionFolder.open(directory, RegionFileMode.ReadWrite);
    folder.readChunk(1, 0);
    folder.flush();
    folder.close();

    assert.deepEqual(readFileSync(path), original);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("長さが4096の倍数でないファイルに書き込むと、セクタ境界まで埋めて書き出す", () => {
  const work = makeWorkDir();

  try {
    const path = join(copyVector("unaligned_tail", work), "r.0.0.mca");

    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(2, 0, sampleChunk(2, 0));
    region.close();

    // 書き出したファイルは4096の倍数になり、元からあったチャンクも読める
    assert.equal(statSync(path).size % SECTOR_SIZE, 0);

    const reopened = RegionFile.open(path);
    assert.equal(reopened.chunkPositions().length, 3);
    assert.equal(readXPos(reopened, 0, 0), 0);
    assert.equal(readXPos(reopened, 1, 0), 1);
    assert.equal(readXPos(reopened, 2, 0), 2);
    reopened.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("担当外のチャンク座標を弾く", () => {
  const region = RegionFile.open(join(vectorDir("empty"), "r.0.0.mca"));

  // r.0.0が担当するのは0..31の範囲だけ
  assertErrorCode(() => region.hasChunk(32, 0), ErrorCode.InvalidArgument);
  region.close();
});

test("読み取り専用では書き込めない", () => {
  const region = RegionFile.open(join(vectorDir("empty"), "r.0.0.mca"));
  assertErrorCode(() => region.writeChunk(0, 0, sampleChunk(0, 0)), ErrorCode.InvalidArgument);
  region.close();
});

// ---------------------------------------------------------------------------
// 書き込み
// ---------------------------------------------------------------------------

test("開いて何も変えずに書き戻すとバイトが変わらない", () => {
  // 触っていないチャンクの配置を保つことが、既存ワールドをおかしくしないための前提になる
  const work = makeWorkDir();

  try {
    const directory = copyVector("fragmented", work);
    const path = join(directory, "r.0.0.mca");
    const original = readFileSync(path);

    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.flush();
    region.close();

    assert.deepEqual(readFileSync(path), original);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("チャンクを書いて読み戻せる", () => {
  const work = makeWorkDir();

  try {
    const path = join(work, "r.0.0.mca");
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(3, 4, sampleChunk(3, 4));
    region.flush();
    region.close();

    const reopened = RegionFile.open(path);
    assert.equal(reopened.hasChunk(3, 4), true);
    assert.equal(reopened.readChunk(3, 4)?.getInt("xPos"), 3);
    reopened.close();

    // 書き出したファイルは必ずセクタ境界に揃う
    assert.equal(statSync(path).size % SECTOR_SIZE, 0);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("同じ大きさで書き直すとその場に留まる", () => {
  const work = makeWorkDir();

  try {
    const directory = copyVector("fragmented", work);
    const path = join(directory, "r.0.0.mca");
    const originalLength = statSync(path).size;

    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    // 同じ内容を書き直すので、必要セクタ数は変わらない
    region.writeChunk(0, 0, region.readChunk(0, 0)!);
    region.flush();
    region.close();

    // その場で上書きされるので、ファイルは伸びない
    assert.equal(statSync(path).size, originalLength);

    const reopened = RegionFile.open(path);
    assert.equal(reopened.chunkPositions().length, 3);
    reopened.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("大きくなったチャンクは移動し、他を壊さない", () => {
  const work = makeWorkDir();

  try {
    const directory = copyVector("fragmented", work);
    const path = join(directory, "r.0.0.mca");

    // 5セクタぶんになる大きなチャンクを作る
    const big = sampleChunk(0, 0);
    big.set("filler", new NbtByteArray(incompressible(5 * SECTOR_SIZE)));

    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(0, 0, big);
    region.flush();
    region.close();

    const reopened = RegionFile.open(path);
    // 動かした結果、他の2チャンクがおかしくなっていないこと
    assert.equal(reopened.chunkPositions().length, 3);
    assert.equal(reopened.readChunk(5, 3)?.getInt("xPos"), 5);
    assert.equal(reopened.readChunk(31, 31)?.getInt("xPos"), 31);
    assert.equal(reopened.readChunk(0, 0)?.getByteArray("filler").length, 5 * SECTOR_SIZE);
    reopened.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("削除したチャンクは消え、他は残る", () => {
  const work = makeWorkDir();

  try {
    const directory = copyVector("fragmented", work);
    const path = join(directory, "r.0.0.mca");

    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    assert.equal(region.deleteChunk(5, 3), true);
    assert.equal(region.deleteChunk(5, 3), false);
    region.flush();
    region.close();

    const reopened = RegionFile.open(path);
    assert.equal(reopened.hasChunk(5, 3), false);
    assert.equal(reopened.timestamp(5, 3), 0);
    assert.equal(reopened.chunkPositions().length, 2);
    reopened.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("空いたセクタは再利用される", () => {
  const work = makeWorkDir();

  try {
    const directory = copyVector("fragmented", work);
    const path = join(directory, "r.0.0.mca");
    const originalLength = statSync(path).size;

    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.deleteChunk(5, 3);
    region.writeChunk(7, 7, sampleChunk(7, 7));
    region.flush();
    region.close();

    // 空いたセクタへ収まるので、ファイルは伸びない
    assert.equal(statSync(path).size, originalLength);

    const reopened = RegionFile.open(path);
    assert.equal(reopened.readChunk(7, 7)?.getInt("xPos"), 7);
    reopened.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("optimize でファイルが詰まる", () => {
  const work = makeWorkDir();

  try {
    const directory = copyVector("fragmented", work);
    const path = join(directory, "r.0.0.mca");
    const originalLength = statSync(path).size;

    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.optimize();
    region.flush();
    region.close();

    const optimizedLength = statSync(path).size;

    // 隙間が詰まるぶん小さくなる
    assert.ok(optimizedLength < originalLength, `縮んでいない: ${originalLength} -> ${optimizedLength}`);
    assert.equal(optimizedLength % SECTOR_SIZE, 0);

    const reopened = RegionFile.open(path);
    assert.equal(reopened.chunkPositions().length, 3);
    assert.equal(reopened.timestamp(0, 0), 1700000000);
    assert.equal(reopened.readChunk(31, 31)?.getInt("xPos"), 31);
    reopened.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("巨大なチャンクは外部ファイルへ退避され、縮めば戻る", () => {
  const work = makeWorkDir();

  try {
    const path = join(work, "r.0.0.mca");

    // 1MiBを超えるよう、圧縮しても縮まないデータを詰める
    const huge = sampleChunk(1, 2);
    huge.set("filler", new NbtByteArray(incompressible(1200 * 1024)));

    let region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(1, 2, huge, ChunkCompression.None);
    region.flush();
    region.close();

    const external = join(work, "c.1.2.mcc");
    assert.ok(existsSync(external), "外部ファイルへ退避されていない");

    let reopened = RegionFile.open(path);
    assert.equal(reopened.readChunkRaw(1, 2)?.external, true);
    assert.equal(reopened.readChunk(1, 2)?.getByteArray("filler").length, 1200 * 1024);
    reopened.close();

    // 小さく書き直すと内部へ戻り、外部ファイルは消える
    region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(1, 2, sampleChunk(1, 2));
    region.flush();
    region.close();

    assert.ok(!existsSync(external), "内部へ戻ったのに外部ファイルが残っている");

    reopened = RegionFile.open(path);
    assert.equal(reopened.readChunkRaw(1, 2)?.external, false);
    reopened.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("タイムスタンプを明示的に設定できる", () => {
  const work = makeWorkDir();

  try {
    const path = join(work, "r.0.0.mca");
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(0, 0, sampleChunk(0, 0));
    region.setTimestamp(0, 0, 1234567890);
    region.flush();
    region.close();

    const reopened = RegionFile.open(path);
    assert.equal(reopened.timestamp(0, 0), 1234567890);
    reopened.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

// ---------------------------------------------------------------------------
// RegionFolder
// ---------------------------------------------------------------------------

test("フォルダは複数リージョンへチャンクを振り分ける", () => {
  const work = makeWorkDir();

  try {
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite);
    folder.writeChunk(0, 0, sampleChunk(0, 0));
    folder.writeChunk(-1, -1, sampleChunk(-1, -1));
    folder.writeChunk(40, 40, sampleChunk(40, 40));
    folder.flush();
    folder.close();

    // 3つの異なるリージョンへ振り分けられる
    for (const name of ["r.0.0.mca", "r.-1.-1.mca", "r.1.1.mca"]) {
      assert.ok(existsSync(join(work, name)), `${name} が作られていない`);
    }

    const reopened = RegionFolder.open(work);
    assert.equal(reopened.regionPositions().length, 3);
    assert.equal(reopened.chunkPositions().length, 3);
    assert.equal(reopened.readChunk(-1, -1)?.getInt("xPos"), -1);
    assert.equal(reopened.readChunk(100, 100), undefined);
    assert.equal(reopened.hasChunk(100, 100), false);
    reopened.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("読み書きのフォルダは書き出すときにだけ無いディレクトリを作る", () => {
  const work = makeWorkDir();

  try {
    const missing = join(work, "missing", "region");

    // 読むだけなら、無いディレクトリは作らない
    const reader = RegionFolder.open(missing, RegionFileMode.ReadWrite);
    assert.equal(reader.readChunk(0, 0), undefined);
    reader.close();
    assert.equal(existsSync(missing), false);

    // 書き出すときに作る
    const writer = RegionFolder.open(missing, RegionFileMode.ReadWrite);
    writer.writeChunk(0, 0, sampleChunk(0, 0));
    writer.close();

    const reopened = RegionFolder.open(missing);
    assert.equal(reopened.readChunk(0, 0)?.getInt("xPos"), 0);
    reopened.close();
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("RegionFolder: キャッシュ上限を超えると古いリージョンから閉じる", () => {
  const work = mkdtempSync(join(tmpdir(), "springnbt-lru-"));

  try {
    // 上限2で4リージョンへ書く
    // 古いものは閉じられるが、内容は失われない
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite, 2);

    for (let region = 0; region < 4; region++) {
      folder.writeChunk(region * 32, 0, sampleChunk(region * 32, 0));
      assert.ok(folder.cachedRegionCount <= 2);
    }

    folder.flush();
    folder.close();

    // 追い出されたリージョンも、書き出されてから閉じられている
    const reopened = RegionFolder.open(work);

    try {
      assert.equal(reopened.regionPositions().length, 4);

      for (let region = 0; region < 4; region++) {
        assert.equal(reopened.readChunk(region * 32, 0)?.getInt("xPos"), region * 32);
      }
    } finally {
      reopened.close();
    }
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("RegionFolder: キャッシュ上限が 0 以下なら INVALID_ARGUMENT", () => {
  const work = mkdtempSync(join(tmpdir(), "springnbt-lru-"));

  try {
    assert.throws(
      () => RegionFolder.open(work, RegionFileMode.ReadOnly, 0),
      (error: unknown) => {
        assert.ok(error instanceof SpringNbtError);
        assert.equal(error.code, ErrorCode.InvalidArgument);
        return true;
      },
    );
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

// ---------------------------------------------------------------------------
// 書き出しの安全性
// ---------------------------------------------------------------------------

/**
 * リージョンの中に収まる本体の上限
 * 超えると.mccへ退避する
 */
const MAX_INLINE = 255 * SECTOR_SIZE - 5;

/** .mccへ退避される大きさのデータを作る */
function externalBytes(fill: number): Uint8Array {
  return new Uint8Array(1100000).fill(fill);
}

function rawChunk(data: Uint8Array): RawChunk {
  return new RawChunk(ChunkCompression.None, data);
}

/**
 * チャンクの圧縮されたままの本体を読む
 * 無ければテストを失敗させる
 */
function readData(region: RegionFile, chunkX: number, chunkZ: number): Uint8Array {
  const raw = region.readChunkRaw(chunkX, chunkZ);
  assert.ok(raw !== undefined);
  return raw.data;
}

/**
 * チャンクが外部ファイルへ退避されているかを返す
 * チャンクが無ければテストを失敗させる
 */
function isExternal(region: RegionFile, chunkX: number, chunkZ: number): boolean {
  const raw = region.readChunkRaw(chunkX, chunkZ);
  assert.ok(raw !== undefined);
  return raw.external;
}

/**
 * フォルダかリージョンからチャンクを読む
 * チャンクが無ければテストを失敗させる
 */
function readExisting(source: RegionFile | RegionFolder, chunkX: number, chunkZ: number): NbtCompound {
  const chunk = source.readChunk(chunkX, chunkZ);
  assert.ok(chunk !== undefined);
  return chunk;
}

/** 大きいバイト列が一致することを確かめる */
function assertSameBytes(actual: Uint8Array, expected: Uint8Array): void {
  assert.equal(actual.length, expected.length);
  assert.ok(Buffer.from(actual).equals(Buffer.from(expected)), "内容が一致しない");
}

/** ディレクトリの中身を、名前と内容の組にする */
function snapshot(directory: string): Array<[string, string]> {
  const result: Array<[string, string]> = [];

  // 直下の要素をすべて調べる
  for (const name of readdirSync(directory).sort()) {
    const path = join(directory, name);

    // ディレクトリは内容を持たない
    if (statSync(path).isDirectory()) {
      result.push([name, "directory"]);
      continue;
    }

    result.push([name, readFileSync(path).toString("base64")]);
  }

  return result;
}

/** 読み書きのテストを一時ディレクトリで行う */
function withWorkDir(body: (work: string) => void): void {
  const work = makeWorkDir();

  try {
    body(work);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

/** 書き込み用に開けるかを調べる */
function canWrite(path: string): boolean {
  try {
    closeSync(openSync(path, "r+"));
    return true;
  } catch {
    return false;
  }
}

/** 読み込み用に開けるかを調べる */
function canRead(path: string): boolean {
  try {
    closeSync(openSync(path, "r"));
    return true;
  } catch {
    return false;
  }
}

/** ディレクトリにファイルを作れるかを調べる */
function canCreateIn(directory: string): boolean {
  const probe = join(directory, "probe");

  try {
    closeSync(openSync(probe, "wx"));
  } catch {
    return false;
  }

  unlinkSync(probe);
  return true;
}

/**
 * 権限を変える
 * 制限が効かない環境（rootなど）では元へ戻してfalseを返す
 */
function restrict(path: string, mode: number, enforced: () => boolean): boolean {
  const original = statSync(path).mode & 0o7777;
  chmodSync(path, mode);

  if (enforced()) {
    return true;
  }

  chmodSync(path, original);
  return false;
}

/** 小さいチャンクと外部のチャンクを1つずつ持つリージョンを作る */
function makeRegion(directory: string): string {
  const path = join(directory, "r.0.0.mca");
  const region = RegionFile.open(path, RegionFileMode.ReadWrite);
  region.writeChunkRaw(0, 0, rawChunk(externalBytes(1)));
  region.writeChunk(1, 0, sampleChunk(1, 0));
  region.close();
  return path;
}

test("RegionFile: 書き出すまで.mccに触らない", () => {
  withWorkDir((work) => {
    const path = makeRegion(work);
    const before = snapshot(work);

    // 削除しても、書き出すまでは.mccが残る
    let region = RegionFile.open(path, RegionFileMode.ReadWrite);
    assert.ok(region.deleteChunk(0, 0));
    assert.equal(region.readChunkRaw(0, 0), undefined);
    assert.deepEqual(snapshot(work), before);

    // 小さく書き直しても、書き出すまでは.mccが残る
    region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(0, 0, sampleChunk(0, 0));
    assert.equal(isExternal(region, 0, 0), false);
    assert.deepEqual(snapshot(work), before);

    // 大きいまま書き直すと、書き出す前でも新しい内容が読める
    region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunkRaw(0, 0, rawChunk(externalBytes(2)));
    assertSameBytes(readData(region, 0, 0), externalBytes(2));
    assert.equal(isExternal(region, 0, 0), true);
    assert.deepEqual(snapshot(work), before);

    // 書き出さずに捨てたので、ディスクには元の内容が残る
    assertSameBytes(readData(RegionFile.open(path), 0, 0), externalBytes(1));
  });
});

test("RegionFile: 新しい.mccは書き出したときにできる", () => {
  withWorkDir((work) => {
    const path = join(work, "r.0.0.mca");
    const external = join(work, "c.0.0.mcc");
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    const data = externalBytes(3);
    region.writeChunkRaw(0, 0, rawChunk(data));
    // 書き込んだあとに呼び出し側の配列を変えても、影響しない
    data.fill(0);
    assert.deepEqual(readdirSync(work), []);
    assertSameBytes(readData(region, 0, 0), externalBytes(3));

    // 詰め直しても、メモリに置いた内容は失われない
    region.optimize();
    assertSameBytes(readData(region, 0, 0), externalBytes(3));
    region.flush();
    assertSameBytes(readFileSync(external), externalBytes(3));

    // 書き出す前に消した外部のチャンクは、ファイルを作らない
    region.writeChunkRaw(1, 0, rawChunk(externalBytes(4)));
    assert.ok(region.deleteChunk(1, 0));
    region.close();
    assert.deepEqual(readdirSync(work).sort(), ["c.0.0.mcc", "r.0.0.mca"]);
  });
});

test("RegionFile: 書き直さずにファイルを置き換える", (context) => {
  // Windowsでは開いたままのファイルを置き換えられないことがある
  if (process.platform === "win32") {
    context.skip();
    return;
  }

  withWorkDir((work) => {
    const path = makeRegion(work);
    const external = join(work, "c.0.0.mcc");
    const oldRegion = readFileSync(path);

    // 置き換え前のファイルを開いたままにすると、上書きされていないことが分かる
    const heldRegion = openSync(path, "r");
    const heldExternal = openSync(external, "r");

    try {
      const region = RegionFile.open(path, RegionFileMode.ReadWrite);
      region.writeChunkRaw(0, 0, rawChunk(externalBytes(5)));
      region.writeChunk(2, 0, sampleChunk(2, 0));
      region.close();

      assertSameBytes(readFileSync(heldRegion), oldRegion);
      assertSameBytes(readFileSync(heldExternal), externalBytes(1));
    } finally {
      closeSync(heldRegion);
      closeSync(heldExternal);
    }

    assertSameBytes(readFileSync(external), externalBytes(5));
    assert.deepEqual(readdirSync(work).sort(), ["c.0.0.mcc", "r.0.0.mca"]);
  });
});

test("RegionFile: 書き込み禁止の.mcaは置き換えず、やり直せる", (context) => {
  withWorkDir((work) => {
    const path = makeRegion(work);
    const before = snapshot(work);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunkRaw(0, 0, rawChunk(externalBytes(6)));
    region.writeChunk(1, 0, sampleChunk(1, 0));

    // 権限による制限が効かない環境では確かめられない
    if (!restrict(path, 0o444, () => !canWrite(path))) {
      context.skip();
      return;
    }

    // 書き込み禁止のファイルは置き換えず、何も変えない
    assertErrorCode(() => region.flush(), ErrorCode.Io);
    assert.deepEqual(snapshot(work), before);
    assertErrorCode(() => region.close(), ErrorCode.Io);

    // 原因を取り除けば、もう一度書き出せる
    chmodSync(path, 0o644);
    region.close();

    const reopened = RegionFile.open(path);
    assertSameBytes(readData(reopened, 0, 0), externalBytes(6));
    assert.equal(readXPos(reopened, 1, 0), 1);
  });
});

test("RegionFile: ファイルの場所にディレクトリがあればIO", () => {
  withWorkDir((work) => {
    const path = join(work, "r.0.0.mca");
    const external = join(work, "c.0.0.mcc");
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunkRaw(0, 0, rawChunk(externalBytes(7)));

    // .mcaの場所にディレクトリがある
    mkdirSync(path);
    assertErrorCode(() => region.flush(), ErrorCode.Io);
    assert.deepEqual(snapshot(work), [["r.0.0.mca", "directory"]]);
    rmdirSync(path);

    // .mccの場所にディレクトリがある
    mkdirSync(external);
    assertErrorCode(() => region.flush(), ErrorCode.Io);
    assert.deepEqual(snapshot(work), [["c.0.0.mcc", "directory"]]);
    rmdirSync(external);

    region.flush();
    assert.deepEqual(readdirSync(work).sort(), ["c.0.0.mcc", "r.0.0.mca"]);

    // 消すはずの.mccの場所がディレクトリなら、何も変えない
    const before = readFileSync(path).toString("base64");
    assert.ok(region.deleteChunk(0, 0));
    unlinkSync(external);
    mkdirSync(external);
    assertErrorCode(() => region.flush(), ErrorCode.Io);
    assert.deepEqual(snapshot(work), [["c.0.0.mcc", "directory"], ["r.0.0.mca", before]]);
    rmdirSync(external);
    region.close();

    // ディレクトリはリージョンファイルとして開けない
    const directory = join(work, "r.5.0.mca");
    mkdirSync(directory);
    assertErrorCode(() => RegionFile.open(directory, RegionFileMode.ReadWrite), ErrorCode.Io);
    assertErrorCode(() => RegionFile.open(directory, RegionFileMode.ReadOnly), ErrorCode.Io);
  });
});

test("RegionFile: 一時ファイルを書いたあとの失敗では何も残さない", (context) => {
  withWorkDir((work) => {
    const regionDirectory = join(work, "region");
    const store = join(work, "store");
    mkdirSync(regionDirectory);
    mkdirSync(store);
    const path = join(regionDirectory, "r.0.0.mca");
    const target = join(store, "data.mca");

    const first = RegionFile.open(path, RegionFileMode.ReadWrite);
    first.writeChunk(1, 0, sampleChunk(1, 0));
    first.close();

    // .mcaを別のディレクトリへ移し、シンボリックリンクにする
    renameSync(path, target);

    try {
      symlinkSync(join("..", "store", "data.mca"), path);
    } catch {
      context.skip();
      return;
    }

    const original = readFileSync(target).toString("base64");
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunkRaw(0, 0, rawChunk(externalBytes(8)));

    // .mccの一時ファイルを書いたあと、.mcaの一時ファイルを作れない
    if (!restrict(store, 0o555, () => !canCreateIn(store))) {
      context.skip();
      return;
    }

    assertErrorCode(() => region.flush(), ErrorCode.Io);
    assert.deepEqual(readdirSync(regionDirectory), ["r.0.0.mca"]);
    assert.deepEqual(snapshot(store), [["data.mca", original]]);

    chmodSync(store, 0o755);
    region.close();
    assert.ok(lstatSync(path).isSymbolicLink());
    assert.deepEqual(readdirSync(regionDirectory).sort(), ["c.0.0.mcc", "r.0.0.mca"]);
    assert.deepEqual(readdirSync(store), ["data.mca"]);
    assertSameBytes(readData(RegionFile.open(path), 0, 0), externalBytes(8));
  });
});

test("RegionFile: 置き換えても権限とシンボリックリンクを保つ", (context) => {
  withWorkDir((work) => {
    const path = makeRegion(work);
    const external = join(work, "c.0.0.mcc");
    chmodSync(path, 0o600);
    chmodSync(external, 0o640);

    let region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunkRaw(0, 0, rawChunk(externalBytes(9)));
    region.close();

    // POSIXでは、置き換えたファイルが元の権限を引き継ぐ
    if (process.platform !== "win32") {
      assert.equal(statSync(path).mode & 0o7777, 0o600);
      assert.equal(statSync(external).mode & 0o7777, 0o640);
    }

    // .mccもシンボリックリンクならリンク先を置き換える
    const target = join(work, "data.bin");
    renameSync(external, target);

    try {
      symlinkSync("data.bin", external);
    } catch {
      context.skip();
      return;
    }

    region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunkRaw(0, 0, rawChunk(externalBytes(10)));
    region.close();

    assert.ok(lstatSync(external).isSymbolicLink());
    assertSameBytes(readFileSync(target), externalBytes(10));
  });
});

test("RegionFile: ディレクトリのリンクの中の相対リンクもOSと同じようにたどる", (context) => {
  withWorkDir((work) => {
    const regionDirectory = join(work, "real", "region");
    const store = join(work, "real", "store");
    mkdirSync(regionDirectory, { recursive: true });
    mkdirSync(store);
    const target = join(store, "data.mca");
    writeFileSync(target, "");

    // ディレクトリのリンクの中に、相対パスで".."を含むリンクを置く
    try {
      symlinkSync(join("..", "store", "data.mca"), join(regionDirectory, "r.0.0.mca"));
      symlinkSync(join("real", "region"), join(work, "link"));
    } catch {
      context.skip();
      return;
    }

    const path = join(work, "link", "r.0.0.mca");
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(1, 0, sampleChunk(1, 0));
    region.close();

    // OSがたどるのと同じファイルを置き換える
    assert.equal(statSync(target).size, 3 * SECTOR_SIZE);
    assert.ok(lstatSync(path).isSymbolicLink());
    assert.deepEqual(readdirSync(store), ["data.mca"]);
    assert.deepEqual(readdirSync(work).sort(), ["link", "real"]);
  });
});

test("RegionFile: タイムスタンプはi32だけを受け取る", () => {
  withWorkDir((work) => {
    const path = join(work, "r.0.0.mca");
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.setTimestamp(0, 0, 2147483647);
    region.setTimestamp(1, 0, -2147483648);

    // 範囲外の値や整数でない値は、呼んだ時点で弾く
    for (const value of [2147483648, -2147483649, 1.5, Number.NaN, Date.now(), "1", undefined]) {
      assertErrorCode(
        () => region.setTimestamp(0, 0, value as unknown as number),
        ErrorCode.InvalidArgument,
      );
    }

    region.close();

    const reopened = RegionFile.open(path);
    assert.equal(reopened.timestamp(0, 0), 2147483647);
    assert.equal(reopened.timestamp(1, 0), -2147483648);
  });
});

test("RegionFile: 大きすぎるlengthはMALFORMED_DATA", () => {
  // 4を足すとi32を超える値と、超えない値の両方を調べる
  for (const length of [0x7fffffff, 0x7ffffffc, 0x7ffffffb]) {
    withWorkDir((work) => {
      const path = join(work, "r.0.0.mca");
      const writer = RegionFile.open(path, RegionFileMode.ReadWrite);
      writer.writeChunk(0, 0, sampleChunk(0, 0));
      writer.close();

      // 最初のチャンクはセクタ2から始まる
      const data = readFileSync(path);
      data.writeUInt32BE(length, 2 * SECTOR_SIZE);
      writeFileSync(path, data);

      const region = RegionFile.open(path);
      assertErrorCode(() => region.readChunkRaw(0, 0), ErrorCode.MalformedData);
      assertErrorCode(() => region.readChunk(0, 0), ErrorCode.MalformedData);
    });
  }
});

/** LZ4Blockのブロックを1つ組み立てる */
function lz4Block(method: number, compressed: number, original: number, body: Uint8Array): Uint8Array {
  const block = Buffer.alloc(21 + body.length);
  block.write("LZ4Block", 0, "ascii");
  block[8] = method;
  block.writeInt32LE(compressed, 9);
  block.writeInt32LE(original, 13);
  block.set(body, 21);
  return new Uint8Array(block);
}

/** LZ4の本体を書き込んで、チャンクとして読む */
function readLz4(work: string, payload: Uint8Array): NbtCompound | undefined {
  const region = RegionFile.open(join(work, "r.0.0.mca"), RegionFileMode.ReadWrite);
  region.writeChunkRaw(0, 0, new RawChunk(ChunkCompression.Lz4, payload));
  return region.readChunk(0, 0);
}

test("RegionFile: LZ4の大きすぎる長さはMALFORMED_DATA", () => {
  // 長さの追加バイトの合計がi32を超えるブロック
  const overflow = new Uint8Array(8421507).fill(0xff);
  overflow[0] = 0xf0;
  overflow[overflow.length - 1] = 0;

  const payloads = [
    lz4Block(0x20, 1, 0x7fffffff, new Uint8Array(1)),
    lz4Block(0x10, 0x7fffffff, 0x7fffffff, new Uint8Array(1)),
    lz4Block(0x20, 0x7fffffff, 1, new Uint8Array(1)),
    lz4Block(0x20, 2, 527, new Uint8Array([0x10, 0x41])),
    lz4Block(0x20, overflow.length, 16, overflow),
  ];

  // どれもMALFORMED_DATAになる
  for (const payload of payloads) {
    withWorkDir((work) => {
      assertErrorCode(() => readLz4(work, payload), ErrorCode.MalformedData);
    });
  }
});

test("RegionFile: よく縮むLZ4ブロックも読める", () => {
  // 100000バイトの0を持つByteArrayを、1つの長いマッチに詰める
  const head = [0x0a, 0x00, 0x00, 0x07, 0x00, 0x01, 0x61, 0x00, 0x01, 0x86, 0xa0, 0x00];
  const matchLength = 100000 - 1;
  let extra = matchLength - 4 - 15;
  const sequence = [(head.length << 4) | 0x0f, ...head, 0x01, 0x00];

  // 追加の長さは255ずつに分ける
  while (extra >= 255) {
    sequence.push(255);
    extra -= 255;
  }

  sequence.push(extra, 0x10, 0x00);
  const original = head.length + matchLength + 1;

  withWorkDir((work) => {
    const payload = lz4Block(0x20, sequence.length, original, new Uint8Array(sequence));
    const chunk = readLz4(work, payload);
    assert.ok(chunk !== undefined);
    assert.equal(chunk.getByteArray("a").length, 100000);
  });
});

test("RegionFolder: 追い出しに失敗したリージョンは残す", (context) => {
  withWorkDir((work) => {
    const path = join(work, "r.0.0.mca");
    const writer = RegionFolder.open(work, RegionFileMode.ReadWrite);
    writer.writeChunk(0, 0, sampleChunk(0, 0));
    writer.close();

    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite, 1);
    const changed = sampleChunk(0, 0);
    changed.set("Status", new NbtString("minecraft:noise"));
    folder.writeChunk(0, 0, changed);

    // 権限による制限が効かない環境では確かめられない
    if (!restrict(path, 0o444, () => !canWrite(path))) {
      context.skip();
      return;
    }

    // 追い出せない間は、何度試してもIOになり、変更はキャッシュに残る
    assertErrorCode(() => folder.writeChunk(32, 0, sampleChunk(32, 0)), ErrorCode.Io);
    assert.equal(folder.cachedRegionCount, 1);
    assertErrorCode(() => folder.region(1, 0), ErrorCode.Io);
    assert.equal(folder.cachedRegionCount, 1);

    chmodSync(path, 0o644);
    folder.writeChunk(32, 0, sampleChunk(32, 0));
    assert.equal(folder.cachedRegionCount, 1);
    assert.equal(readExisting(RegionFile.open(path), 0, 0).getString("Status"), "minecraft:noise");
    folder.close();
  });
});

test("RegionFolder: 閉じられないリージョンを残して、次に古いリージョンを閉じる", () => {
  withWorkDir((work) => {
    const blocked = join(work, "r.0.0.mca");
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite, 3);

    // 上限まで開く
    for (const chunkX of [0, 32, 64]) {
      folder.writeChunk(chunkX, 0, sampleChunk(chunkX, 0));
    }

    // いちばん古いリージョンだけ書けなくする
    mkdirSync(blocked);
    folder.writeChunk(96, 0, sampleChunk(96, 0));
    assert.equal(folder.cachedRegionCount, 3);
    assert.equal(readXPos(RegionFile.open(join(work, "r.1.0.mca")), 32, 0), 32);
    assert.ok(!existsSync(join(work, "r.2.0.mca")));

    // 書けるようにして閉じれば、残した変更も書き出される
    rmdirSync(blocked);
    folder.close();
    assert.equal(readXPos(RegionFile.open(blocked), 0, 0), 0);
  });
});

test("RegionFolder: 前に書き出せなかったリージョンは後回しにし、書き出せたら戻す", () => {
  withWorkDir((work) => {
    const blocked = join(work, "r.0.0.mca");
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite, 3);
    folder.writeChunk(0, 0, sampleChunk(0, 0));
    // いちばん古いままにするため、参照は開いた直後に取る
    const first = folder.region(0, 0)!;
    folder.writeChunk(32, 0, sampleChunk(32, 0));
    folder.writeChunk(64, 0, sampleChunk(64, 0));

    mkdirSync(blocked);
    folder.writeChunk(96, 0, sampleChunk(96, 0));
    rmdirSync(blocked);

    // 失敗したリージョンより先に、次に古いリージョンを閉じる
    folder.writeChunk(128, 0, sampleChunk(128, 0));
    assert.ok(existsSync(join(work, "r.2.0.mca")));
    assert.ok(!existsSync(blocked));
    assert.equal(first.hasChunk(0, 0), true);

    // 書き出せたあとは、また古い順に閉じる
    folder.flush();
    folder.writeChunk(160, 0, sampleChunk(160, 0));
    assertErrorCode(() => first.hasChunk(0, 0), ErrorCode.InvalidArgument);
    folder.close();
  });
});

test("RegionFolder: 後回しのリージョンも、ほかを閉じられなければ試す", () => {
  withWorkDir((work) => {
    const first = join(work, "r.0.0.mca");
    const second = join(work, "r.1.0.mca");
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite, 2);
    folder.writeChunk(0, 0, sampleChunk(0, 0));
    folder.writeChunk(32, 0, sampleChunk(32, 0));
    mkdirSync(first);
    mkdirSync(second);
    assertErrorCode(() => folder.writeChunk(64, 0, sampleChunk(64, 0)), ErrorCode.Io);

    // どちらも後回しになったあとも、書けるようになったほうは閉じられる
    rmdirSync(first);
    folder.writeChunk(64, 0, sampleChunk(64, 0));
    assert.equal(readXPos(RegionFile.open(first), 0, 0), 0);
    rmdirSync(second);
    folder.close();
  });
});

test("RegionFolder: 1つも閉じられないときは、最初のエラーを返す", () => {
  withWorkDir((work) => {
    const first = join(work, "r.0.0.mca");
    const second = join(work, "r.1.0.mca");
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite, 2);
    folder.writeChunk(0, 0, sampleChunk(0, 0));
    folder.writeChunk(32, 0, sampleChunk(32, 0));
    mkdirSync(first);
    mkdirSync(second);

    // 古いほうのリージョンのエラーを返し、上限を超えて開かない
    assert.throws(
      () => folder.writeChunk(64, 0, sampleChunk(64, 0)),
      (error: SpringNbtError) => error.code === ErrorCode.Io && error.message.includes("r.0.0.mca"),
    );
    assert.equal(folder.cachedRegionCount, 2);

    // 変更は残っているので、書けるようにすれば続けられる
    rmdirSync(first);
    rmdirSync(second);
    folder.writeChunk(64, 0, sampleChunk(64, 0));
    folder.close();

    // 3つのリージョンがすべて書かれている
    for (const chunkX of [0, 32, 64]) {
      const path = join(work, `r.${chunkX / 32}.0.mca`);
      assert.equal(readXPos(RegionFile.open(path), chunkX, 0), chunkX);
    }
  });
});

test("RegionFolder: flushとcloseはすべてのリージョンを試す", () => {
  withWorkDir((work) => {
    const blocked = join(work, "r.0.0.mca");
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite);

    // 3つのリージョンに1つずつ書く
    for (const chunkX of [0, 32, 64]) {
      folder.writeChunk(chunkX, 0, sampleChunk(chunkX, 0));
    }

    // 最初のリージョンだけ書けなくする
    mkdirSync(blocked);
    assertErrorCode(() => folder.flush(), ErrorCode.Io);
    assert.ok(statSync(join(work, "r.1.0.mca")).isFile());
    assert.ok(statSync(join(work, "r.2.0.mca")).isFile());

    folder.writeChunk(33, 0, sampleChunk(33, 0));
    assertErrorCode(() => folder.close(), ErrorCode.Io);
    assert.equal(folder.cachedRegionCount, 1);
    assert.equal(readExisting(folder, 0, 0).getInt("xPos"), 0);
    assert.ok(RegionFile.open(join(work, "r.1.0.mca")).hasChunk(33, 0));

    rmdirSync(blocked);
    folder.close();
    folder.close();
    assert.equal(readXPos(RegionFile.open(blocked), 0, 0), 0);
  });
});

test("RegionFolder: ファイルの無いキャッシュ中のリージョンも列挙する", () => {
  withWorkDir((work) => {
    const missing = join(work, "region");
    const folder = RegionFolder.open(missing, RegionFileMode.ReadWrite);
    folder.writeChunk(40, 40, sampleChunk(40, 40));
    folder.writeChunk(0, 0, sampleChunk(0, 0));
    // チャンクの無いリージョンは含めない
    folder.region(5, 5);
    folder.writeChunk(-1, -1, sampleChunk(-1, -1));
    folder.deleteChunk(-1, -1);

    assert.deepEqual(
      folder.regionPositions().map((position) => [position.x, position.z]),
      [[0, 0], [1, 1]],
    );
    assert.deepEqual(
      folder.chunkPositions().map((position) => [position.x, position.z]),
      [[0, 0], [40, 40]],
    );
    assert.ok(!existsSync(missing));
    folder.close();
  });
});

test("RegionFolder: 読むだけではファイルを作らない", () => {
  withWorkDir((work) => {
    // ディレクトリがある場合と無い場合の両方で確かめる
    for (const directory of [join(work, "missing", "region"), work]) {
      const folder = RegionFolder.open(directory, RegionFileMode.ReadWrite);
      assert.equal(folder.hasChunk(0, 0), false);
      assert.equal(folder.readChunk(0, 0), undefined);
      assert.equal(folder.deleteChunk(0, 0), false);
      assert.equal(folder.cachedRegionCount, 0);
      assert.deepEqual(folder.chunkPositions(), []);
      folder.flush();
      folder.close();
    }

    assert.deepEqual(readdirSync(work), []);
  });
});

test("RegionFolder: ディレクトリでないパスは開けない", () => {
  withWorkDir((work) => {
    const path = join(work, "region");
    writeFileSync(path, "");

    // ディレクトリでないパスは開く時点でIOになる
    for (const mode of [RegionFileMode.ReadOnly, RegionFileMode.ReadWrite]) {
      assertErrorCode(() => RegionFolder.open(path, mode), ErrorCode.Io);
    }
  });
});

test("途中にファイルがある深いパスは、無いとみなさずIOになる", () => {
  withWorkDir((work) => {
    const plain = join(work, "plain");
    writeFileSync(plain, "");

    // ファイルの直下だけでなく、何段深くても同じ扱いにする
    for (const parts of [["sub"], ["sub", "deeper"]]) {
      const directory = join(plain, ...parts);

      // 読み取り専用と読み書きの両方で確かめる
      for (const mode of [RegionFileMode.ReadOnly, RegionFileMode.ReadWrite]) {
        assertErrorCode(() => RegionFolder.open(directory, mode), ErrorCode.Io);
        assertErrorCode(() => RegionFile.open(join(directory, "r.0.0.mca"), mode), ErrorCode.Io);
      }
    }
  });
});

test("RegionFile: 読めない.mccはIO", (context) => {
  withWorkDir((work) => {
    const path = makeRegion(work);
    const external = join(work, "c.0.0.mcc");

    // 権限による制限が効かない環境では確かめられない
    // Windowsでは権限を外しても読めるので、読めなくなったことを確かめる
    if (!restrict(external, 0o000, () => !canRead(external))) {
      context.skip();
      return;
    }

    const region = RegionFile.open(path);
    assertErrorCode(() => region.readChunkRaw(0, 0), ErrorCode.Io);
  });
});

test("RegionFile: 書き込み禁止の.mccは置き換えない", (context) => {
  withWorkDir((work) => {
    const path = makeRegion(work);
    const external = join(work, "c.0.0.mcc");
    const before = snapshot(work);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunkRaw(0, 0, rawChunk(externalBytes(11)));

    // 権限による制限が効かない環境では確かめられない
    if (!restrict(external, 0o444, () => !canWrite(external))) {
      context.skip();
      return;
    }

    assertErrorCode(() => region.flush(), ErrorCode.Io);
    assert.deepEqual(snapshot(work), before);

    chmodSync(external, 0o644);
    region.close();
    assertSameBytes(readFileSync(external), externalBytes(11));
  });
});

test("RegionFile: 書き込み禁止のディレクトリはIO", (context) => {
  withWorkDir((work) => {
    const directory = join(work, "region");
    mkdirSync(directory);
    const path = makeRegion(directory);
    const before = snapshot(directory);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    assert.ok(region.deleteChunk(0, 0));

    // 権限による制限が効かない環境では確かめられない
    if (!restrict(directory, 0o555, () => !canCreateIn(directory))) {
      context.skip();
      return;
    }

    assertErrorCode(() => region.flush(), ErrorCode.Io);
    assert.deepEqual(snapshot(directory), before);

    chmodSync(directory, 0o755);
    region.close();
    assert.deepEqual(readdirSync(directory), ["r.0.0.mca"]);
  });
});

test("RegionFolder: 権限の無いフォルダはIO", (context) => {
  withWorkDir((work) => {
    const directory = join(work, "region");
    mkdirSync(directory);
    makeRegion(directory);
    const folder = RegionFolder.open(directory);

    // 権限による制限が効かない環境では確かめられない
    if (!restrict(directory, 0o000, () => !canCreateIn(directory))) {
      context.skip();
      return;
    }

    // 読めないフォルダを「チャンクが無い」とみなさない
    try {
      assertErrorCode(() => folder.regionPositions(), ErrorCode.Io);
      assertErrorCode(() => folder.chunkPositions(), ErrorCode.Io);
      assertErrorCode(() => folder.hasChunk(0, 0), ErrorCode.Io);
      assertErrorCode(() => folder.readChunk(0, 0), ErrorCode.Io);
      assertErrorCode(() => RegionFile.open(join(directory, "r.0.0.mca")), ErrorCode.Io);
    } finally {
      chmodSync(directory, 0o755);
      folder.close();
    }
  });
});

test("RegionPos: ファイル名はfileNameと同じ形だけを受け付ける", () => {
  const rejected = [
    "r.+1.0.mca",
    "r.007.0.mca",
    "r.0.-0.mca",
    "r.1.2.mca\n",
    "r.1.2.mca.",
    "r.1.2.mca.tmp",
    "r.\u0661.2.mca",
    "r. 1.2.mca",
    "r.2147483648.0.mca",
    "r.0.-2147483649.mca",
    "r.0.99999999999999999999.mca",
    `r.${"1".repeat(5000)}.0.mca`,
    "R.1.2.mca",
  ];

  // どれも解釈しない
  for (const name of rejected) {
    assert.equal(RegionPos.fromFileName(name), undefined, name);
  }

  const position = RegionPos.fromFileName("r.2147483647.-2147483648.mca");
  assert.ok(position !== undefined);
  assert.ok(position.equals(new RegionPos(2147483647, -2147483648)));
});

// ---------------------------------------------------------------------------
// 乱数で操作を選ぶテスト
// ---------------------------------------------------------------------------

/** 5言語で同じ操作の列になる疑似乱数 */
class SequenceRandom {
  #state: number;

  constructor(seed: number) {
    this.#state = seed;
  }

  below(bound: number): number {
    this.#state = (Math.imul(this.#state, 1664525) + 1013904223) >>> 0;
    return (this.#state >>> 8) % bound;
  }
}

/** 内部と外部の境目の前後を含む大きさ */
const SIZES = [1, 100, 4090, 4091, 4092, MAX_INLINE - 1, MAX_INLINE, MAX_INLINE + 1, MAX_INLINE + 2];

/** 同じバイトの繰り返しで表したチャンクの中身 */
type Content = { fill: number; size: number };

/** 読める内容がモデルと一致するかを確かめる */
function checkModel(region: RegionFile, expected: Map<number, Content>): void {
  // 使う座標はすべて調べる
  for (let index = 0; index < 6; index++) {
    const raw = region.readChunkRaw(index, 0);
    const content = expected.get(index);

    // モデルに無い座標が読めないことを確かめる
    if (content === undefined) {
      assert.equal(raw, undefined);
      continue;
    }

    assert.ok(raw !== undefined);
    assertSameBytes(raw.data, new Uint8Array(content.size).fill(content.fill));
    assert.equal(raw.external, content.size > MAX_INLINE);
  }
}

/** ディスク上のファイルが最後に書き出した状態と一致するかを確かめる */
function checkFiles(directory: string, saved: Map<number, Content>): void {
  const names = ["r.0.0.mca"];

  // 大きいチャンクだけが.mccを持つ
  for (const [index, content] of saved) {
    // 内部に収まらないチャンクの分を足す
    if (content.size > MAX_INLINE) {
      names.push(`c.${index}.0.mcc`);
    }
  }

  assert.deepEqual(readdirSync(directory).sort(), names.sort());
  checkModel(RegionFile.open(join(directory, "r.0.0.mca")), saved);
}

test("RegionFile: 乱数で選んだ操作がモデルと一致する", () => {
  withWorkDir((work) => {
    const path = join(work, "r.0.0.mca");
    const random = new SequenceRandom(20261229);
    let current = new Map<number, Content>();
    let saved = new Map<number, Content>();

    RegionFile.open(path, RegionFileMode.ReadWrite).flush();
    let region = RegionFile.open(path, RegionFileMode.ReadWrite);

    // 書き込み、削除、詰め直し、書き出し、開き直しを混ぜて繰り返す
    for (let step = 0; step < 120; step++) {
      const operation = random.below(10);
      const index = random.below(6);

      // 10通りのうち4つは書き込み、2つは削除にする
      if (operation < 4) {
        const size = SIZES[random.below(SIZES.length)];
        const fill = step % 251;
        region.writeChunkRaw(index, 0, rawChunk(new Uint8Array(size).fill(fill)));
        current.set(index, { fill, size });
      } else if (operation < 6) {
        assert.equal(region.deleteChunk(index, 0), current.has(index));
        current.delete(index);
      } else if (operation === 6) {
        region.optimize();
      } else if (operation === 7) {
        region.flush();
        saved = new Map(current);
        checkFiles(work, saved);
      } else if (operation === 8) {
        region.close();
        saved = new Map(current);
        checkFiles(work, saved);
        region = RegionFile.open(path, RegionFileMode.ReadWrite);
      } else {
        // 書き出さずに捨てると、最後に書き出した状態に戻る
        checkFiles(work, saved);
        region = RegionFile.open(path, RegionFileMode.ReadWrite);
        current = new Map(saved);
      }

      checkModel(region, current);
    }

    region.close();
    checkFiles(work, current);
  });
});

/**
 * 新しく作るファイルとは違う所有者とグループを返す
 * 用意できない環境ではundefined
 */
function otherOwner(work: string): { uid: number; gid: number } | undefined {
  // 所有者はPOSIXにしか無い
  if (process.getgroups === undefined) {
    return undefined;
  }

  const probe = join(work, "owner-probe");
  writeFileSync(probe, "");
  const created = statSync(probe);

  // rootなら所有者も変えられる
  if (created.uid === 0) {
    return { uid: 1234, gid: 1234 };
  }

  // 一般の利用者は、所属している別のグループへだけ変えられる
  for (const gid of process.getgroups()) {
    // 新しいファイルと同じグループでは確かめられない
    if (gid === created.gid) {
      continue;
    }

    try {
      chownSync(probe, created.uid, gid);
    } catch {
      continue;
    }

    return { uid: created.uid, gid };
  }

  return undefined;
}

test("置き換えても所有者とグループを保つ", (context) => {
  withWorkDir((work) => {
    const path = join(work, "r.0.0.mca");
    const external = join(work, "c.0.0.mcc");
    const first = RegionFile.open(path, RegionFileMode.ReadWrite);
    first.writeChunkRaw(0, 0, rawChunk(externalBytes(1)));
    first.close();
    const owner = otherOwner(work);

    // 違う所有者やグループを用意できない環境では確かめられない
    if (owner === undefined) {
      context.skip("違う所有者やグループを用意できない");
      return;
    }

    chownSync(path, owner.uid, owner.gid);
    chownSync(external, owner.uid, owner.gid);
    chmodSync(path, 0o660);

    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunkRaw(0, 0, rawChunk(externalBytes(9)));
    region.close();

    // 置き換えたファイルが元の所有者とグループを引き継ぐ
    for (const target of [path, external]) {
      const info = statSync(target);
      assert.deepEqual({ uid: info.uid, gid: info.gid }, owner);
    }

    // 所有者を変えたあとも、権限は元のまま
    assert.equal(statSync(path).mode & 0o7777, 0o660);
  });
});

test("RegionFileとRegionFolderは、i32の整数でない座標を弾く", () => {
  withWorkDir((work) => {
    const directory = join(work, "region");
    const region = RegionFile.open(join(work, "r.0.0.mca"), RegionFileMode.ReadWrite);
    region.writeChunk(0, 0, sampleChunk(0, 0));
    const folder = RegionFolder.open(directory, RegionFileMode.ReadWrite);
    const readOnly = RegionFolder.open(work, RegionFileMode.ReadOnly);
    const bytes = region.toBytes();

    // 小数、有限でない値、i32の外の値は、どのメソッドも受け付けない
    // 4294967296は32ビットに切り詰めると0になる
    for (const value of [0.5, -0.5, NaN, Infinity, -Infinity, 2147483648, -2147483649, 4294967296]) {
      // XとZの片方ずつに入れる
      for (const [x, z] of [
        [value, 0],
        [0, value],
      ]) {
        const calls: Array<() => unknown> = [
          () => region.hasChunk(x, z),
          () => region.timestamp(x, z),
          () => region.setTimestamp(x, z, 1),
          () => region.readChunkRaw(x, z),
          () => region.readChunk(x, z),
          () => region.writeChunk(x, z, sampleChunk(0, 0)),
          () => region.writeChunkRaw(x, z, rawChunk(new Uint8Array(1))),
          () => region.deleteChunk(x, z),
          () => folder.region(x, z),
          () => folder.hasChunk(x, z),
          () => folder.readChunk(x, z),
          () => folder.writeChunk(x, z, sampleChunk(0, 0)),
          () => folder.deleteChunk(x, z),
          () => readOnly.region(x, z),
          () => readOnly.hasChunk(x, z),
        ];

        // どの呼び出しもINVALID_ARGUMENTになる
        for (const call of calls) {
          assertErrorCode(call, ErrorCode.InvalidArgument);
        }
      }
    }

    // 弾いた呼び出しは、何も変えない
    assertSameBytes(region.toBytes(), bytes);
    assert.equal(folder.cachedRegionCount, 0);

    // i32の両端は受け付ける
    assert.equal(folder.hasChunk(2147483647, -2147483648), false);
    assert.equal(folder.deleteChunk(-2147483648, 2147483647), false);
    assert.equal(readOnly.region(2147483647, -2147483648), undefined);
    folder.close();
    readOnly.close();
    region.close();
  });
});

test("ChunkPosとRegionPosは、i32の整数でない座標を弾く", () => {
  // 小数、有限でない値、i32の外の値を、XとZの片方ずつに入れる
  for (const value of [0.5, -0.5, NaN, Infinity, -Infinity, 2147483648, -2147483649, 4294967296]) {
    assertErrorCode(() => new ChunkPos(value, 0), ErrorCode.InvalidArgument);
    assertErrorCode(() => new ChunkPos(0, value), ErrorCode.InvalidArgument);
    assertErrorCode(() => new RegionPos(value, 0), ErrorCode.InvalidArgument);
    assertErrorCode(() => new RegionPos(0, value), ErrorCode.InvalidArgument);
  }

  // i32の両端は受け付ける
  assert.equal(new ChunkPos(2147483647, -2147483648).region.x, 67108863);
  assert.equal(new RegionPos(2147483647, -2147483648).fileName, "r.2147483647.-2147483648.mca");
});

test("RegionFile: i32の座標で指せないチャンクは列挙しない", () => {
  withWorkDir((work) => {
    const directory = join(work, "region");
    mkdirSync(directory);
    const source = join(work, "r.0.0.mca");
    const writer = RegionFile.open(source, RegionFileMode.ReadWrite);
    writer.writeChunk(1, 0, sampleChunk(1, 0));
    writer.close();

    // このリージョンのチャンクの座標は、XもZもi32に収まらない
    cpSync(source, join(directory, "r.0.67108864.mca"));
    renameSync(source, join(directory, "r.67108864.0.mca"));
    // i32の端のリージョンは、チャンクを指せる
    const edge = RegionFile.open(join(directory, "r.67108863.0.mca"), RegionFileMode.ReadWrite);
    edge.writeChunk(2147483647, 0, sampleChunk(2147483647, 0));
    edge.close();

    const folder = RegionFolder.open(directory, RegionFileMode.ReadOnly);
    assert.deepEqual(
      folder.chunkPositions().map((position) => [position.x, position.z]),
      [[2147483647, 0]],
    );
    folder.close();
  });
});

/** チャンクを2つ持つリージョンr.0.0を作り、そのパスを返す */
function makeTwoChunkRegion(directory: string): string {
  const writer = RegionFolder.open(directory, RegionFileMode.ReadWrite);
  writer.writeChunk(0, 0, sampleChunk(0, 0));
  writer.writeChunk(1, 0, sampleChunk(1, 0));
  writer.close();
  return join(directory, "r.0.0.mca");
}

test("RegionFolder: 置き換えられないファイルのリージョンは、変える前にIOになる", () => {
  withWorkDir((work) => {
    const path = makeTwoChunkRegion(work);
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite, 1);
    const region = folder.region(0, 0)!;
    const before = region.toBytes();

    // 読み込んだあとで、ファイルの場所をフォルダに変える
    rmSync(path);
    mkdirSync(path);
    assertErrorCode(() => folder.writeChunk(2, 0, sampleChunk(2, 0)), ErrorCode.Io);
    assertErrorCode(() => folder.deleteChunk(1, 0), ErrorCode.Io);
    // 消すチャンクが無ければ確かめない
    assert.equal(folder.deleteChunk(5, 0), false);
    assertSameBytes(region.toBytes(), before);

    // 変更が溜まらないので、ほかのリージョンは開ける
    folder.writeChunk(32, 0, sampleChunk(32, 0));
    assert.equal(folder.cachedRegionCount, 1);

    rmdirSync(path);
    folder.close();
  });
});

test("RegionFolder: 書き込み禁止のリージョンは、変える前にIOになる", (context) => {
  withWorkDir((work) => {
    const path = makeTwoChunkRegion(work);
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite);
    const before = folder.region(0, 0)!.toBytes();

    // 権限による制限が効かない環境では確かめられない
    if (!restrict(path, 0o444, () => !canWrite(path))) {
      context.skip();
      return;
    }

    assertErrorCode(() => folder.writeChunk(2, 0, sampleChunk(2, 0)), ErrorCode.Io);
    assertErrorCode(() => folder.deleteChunk(0, 0), ErrorCode.Io);
    assertSameBytes(folder.region(0, 0)!.toBytes(), before);
    folder.flush();

    // 書けるようにすれば続けられる
    chmodSync(path, 0o644);
    folder.writeChunk(2, 0, sampleChunk(2, 0));
    folder.close();
    assert.equal(readXPos(RegionFile.open(path), 2, 0), 2);
  });
});

test("RegionFolder: 変更を持つリージョンは、続けて変えるときには確かめない", () => {
  withWorkDir((work) => {
    const path = makeTwoChunkRegion(work);
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite);
    folder.writeChunk(2, 0, sampleChunk(2, 0));

    // 1回目の変更のあとでフォルダに変える
    rmSync(path);
    mkdirSync(path);
    folder.writeChunk(3, 0, sampleChunk(3, 0));
    assert.equal(folder.deleteChunk(0, 0), true);
    assertErrorCode(() => folder.flush(), ErrorCode.Io);

    // 変更は残っているので、書けるようにすれば書き出せる
    rmdirSync(path);
    folder.close();
    assert.equal(readXPos(RegionFile.open(path), 3, 0), 3);
  });
});

test("RegionFolder: ファイルが無く変更も無いリージョンは書き出さない", () => {
  withWorkDir((work) => {
    const directory = join(work, "region");
    const folder = RegionFolder.open(directory, RegionFileMode.ReadWrite, 1);

    // 開くだけでは、flush、追い出し、closeのどれでもファイルを作らない
    folder.region(0, 0);
    folder.flush();
    folder.region(1, 0);
    folder.flush();
    folder.close();
    assert.ok(!existsSync(directory));
  });
});

test("RegionFolder: 書き込みに失敗しただけのリージョンは書き出さない", () => {
  withWorkDir((work) => {
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite);
    // キー名が長すぎるチャンクは、書き出す形にできない
    const tooLong = new NbtCompound();
    tooLong.setInt("a".repeat(70000), 1);
    assertErrorCode(() => folder.writeChunk(0, 0, tooLong), ErrorCode.InvalidArgument);
    folder.flush();
    assert.deepEqual(readdirSync(work), []);

    // 変更があれば、チャンクが無くなっても書き出す
    folder.writeChunk(0, 0, sampleChunk(0, 0));
    assert.equal(folder.deleteChunk(0, 0), true);
    folder.close();
    assert.deepEqual(readdirSync(work), ["r.0.0.mca"]);
  });
});

test("RegionFile: 直接開いたリージョンは、変更が無くてもflushで作る", () => {
  withWorkDir((work) => {
    const path = join(work, "r.0.0.mca");
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.flush();
    assert.equal(statSync(path).size, 2 * SECTOR_SIZE);
    region.close();
  });
});

test("RegionFile: 名前をすべて変えたあと、要らない.mccを消す前にフォルダを同期する", (context) => {
  withWorkDir((work) => {
    // ディレクトリを同期できない環境では確かめられない
    if (!canSyncDirectory(work)) {
      context.skip();
      return;
    }

    const region = RegionFile.open(makeRegion(work), RegionFileMode.ReadWrite);
    // 外部のチャンクを小さくして.mccを消し、別のチャンクを外部にする
    region.writeChunk(0, 0, sampleChunk(0, 0));
    region.writeChunkRaw(2, 0, rawChunk(externalBytes(2)));
    const events = recordReplacements(() => region.flush());
    assert.deepEqual(events, ["rename c.2.0.mcc", "rename r.0.0.mca", `sync ${work}`, "unlink c.0.0.mcc"]);
    region.close();
  });
});

test("RegionFile: 新しくフォルダを作ったら、その親も同期する", (context) => {
  withWorkDir((work) => {
    // ディレクトリを同期できない環境では確かめられない
    if (!canSyncDirectory(work)) {
      context.skip();
      return;
    }

    const first = join(work, "a");
    const second = join(first, "b");
    const directory = join(second, "region");
    const region = RegionFile.open(join(directory, "r.0.0.mca"), RegionFileMode.ReadWrite);
    region.writeChunk(0, 0, sampleChunk(0, 0));
    const events = recordReplacements(() => region.flush());
    const synced = events.filter((event) => event.startsWith("sync ")).sort();
    assert.deepEqual(synced, [work, first, second, directory].map((path) => `sync ${path}`).sort());

    // フォルダがあるときは、置いたフォルダだけを同期する
    region.writeChunk(1, 0, sampleChunk(1, 0));
    assert.deepEqual(recordReplacements(() => region.flush()), ["rename r.0.0.mca", `sync ${directory}`]);
    region.close();
  });
});

test("RegionFile: フォルダを同期できなくても書き出しは成功する", () => {
  withWorkDir((work) => {
    const path = join(work, "region", "r.0.0.mca");
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(0, 0, sampleChunk(0, 0));
    recordReplacements(() => region.flush(), true);
    region.close();
    assert.equal(readXPos(RegionFile.open(path), 0, 0), 0);
  });
});

test("RegionFile: i32の外の座標になるリージョンも、optimizeで詰め直せる", () => {
  withWorkDir((work) => {
    // 名前を変える前のリージョンで、内部と外部のチャンクを1つずつ作る
    const source = makeRegion(work);
    const path = join(work, "r.67108864.0.mca");
    renameSync(source, path);
    renameSync(join(work, "c.0.0.mcc"), join(work, "c.2147483648.0.mcc"));

    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    const before = region.toBytes();

    // このリージョンのチャンクはi32の座標で指せないので、どの操作も担当外になる
    assert.deepEqual(region.chunkPositions(), []);
    // 読む操作と書く操作のすべてを試す
    for (const call of [
      () => region.hasChunk(0, 0),
      () => region.timestamp(2147483647, 0),
      () => region.readChunkRaw(0, 0),
      () => region.readChunk(2147483647, 0),
      () => region.writeChunk(0, 0, sampleChunk(0, 0)),
      () => region.writeChunkRaw(2147483647, 0, rawChunk(new Uint8Array(1))),
      () => region.deleteChunk(2147483647, 0),
      () => region.setTimestamp(0, 0, 1),
    ]) {
      assertErrorCode(call, ErrorCode.InvalidArgument);
    }

    region.optimize();
    region.flush();
    region.close();
    assert.equal(statSync(path).size, before.length);
    assert.ok(existsSync(join(work, "c.2147483648.0.mcc")));

    // 名前を戻すと、詰め直した内容を読める
    renameSync(path, source);
    renameSync(join(work, "c.2147483648.0.mcc"), join(work, "c.0.0.mcc"));
    const reopened = RegionFile.open(source);
    assertSameBytes(readData(reopened, 0, 0), externalBytes(1));
    assert.equal(readXPos(reopened, 1, 0), 1);
  });
});

test("RegionFile: チャンクの展開は、上限を超えるとLIMIT_EXCEEDED", () => {
  const plain = new Uint8Array(10000).fill(7);
  const half = lz4Block(0x10, 5000, 5000, plain.subarray(0, 5000));
  const chunks = [
    new RawChunk(ChunkCompression.Zlib, deflateSync(plain)),
    new RawChunk(ChunkCompression.Gzip, gzipSync(plain)),
    // gzipのメンバーとLZ4のブロックは、合計で数える
    new RawChunk(ChunkCompression.Gzip, Buffer.concat([gzipSync(plain.subarray(0, 5000)), gzipSync(plain.subarray(5000))])),
    new RawChunk(ChunkCompression.Lz4, Buffer.concat([half, half])),
  ];

  // ちょうど上限の大きさは読めて、1バイトでも超えれば打ち切る
  for (const raw of chunks) {
    assert.equal(decompressChunk(raw, plain.length).length, plain.length);
    assertErrorCode(() => decompressChunk(raw, plain.length - 1), ErrorCode.LimitExceeded);
  }

  // LZ4は、宣言された長さが上限を超えるブロックを展開する前に打ち切る
  const declared = new RawChunk(ChunkCompression.Lz4, lz4Block(0x20, 10, 2000, new Uint8Array(10)));
  assertErrorCode(() => decompressChunk(declared, 1999), ErrorCode.LimitExceeded);
});

test("RegionFile: 1GiBを超える長さを宣言するチャンクは、読むとLIMIT_EXCEEDED", () => {
  // 圧縮後の長さから、宣言できる展開後の長さの上限が決まる
  const body = new Uint8Array(4210753);
  const payload = lz4Block(0x20, body.length, 1024 * 1024 * 1024 + 1, body);

  withWorkDir((work) => {
    assertErrorCode(() => readLz4(work, payload), ErrorCode.LimitExceeded);
  });
});

/** パスに通常のファイルでないものを置き、この環境で作れなければfalseを返す */
type Place = (path: string) => boolean;

/** シンボリックリンクを作り、作れない環境ではfalseを返す */
function tryLink(target: string, path: string, type: "file" | "dir"): boolean {
  try {
    symlinkSync(target, path, type);
    return true;
  } catch {
    return false;
  }
}

/**
 * 通常のファイルでないものの種類と、置き方の一覧
 * `pipe`と`folder`にはリンク先にするFIFOとフォルダを作る
 */
function notRegularFiles(work: string): Array<[string, Place]> {
  const pipe = join(work, "pipe");
  const folder = join(work, "folder");
  mkdirSync(folder);
  const hasPipe = makeFifo(pipe);

  return [
    ["フォルダ", (path) => mkdirSync(path, { recursive: true }) !== undefined],
    ["フォルダへのリンク", (path) => tryLink(folder, path, "dir")],
    ["FIFO", (path) => makeFifo(path)],
    ["FIFOへのリンク", (path) => hasPipe && tryLink(pipe, path, "file")],
    ["自分を指すリンク", (path) => tryLink(path, path, "file")],
    // /dev/nullはWindowsに無いので、FIFOを作れる環境でだけ確かめる
    ["デバイスへのリンク", (path) => hasPipe && tryLink("/dev/null", path, "file")],
  ];
}

/** 置いたものを開いて止まる実装でも、テストが終わるようにして処理する */
function guardFifo(path: string, action: () => void): void {
  // FIFOでなければ開いても止まらない
  // 自分を指すリンクは種類を調べられないので、FIFOでないとする
  let isPipe = false;

  try {
    isPipe = statSync(path).isFIFO();
  } catch {
    isPipe = false;
  }

  // FIFOは、別のプロセスが相手側を開くようにしてから処理する
  if (isPipe) {
    withFifoRelease(path, action);
    return;
  }

  action();
}

test("RegionFile: .mcaの場所が通常のファイルでなければ、読むときも書くときもIOになる", () => {
  withWorkDir((work) => {
    // 種類ごとに、別のフォルダのr.0.0.mcaの場所へ置く
    for (const [index, [label, place]] of notRegularFiles(work).entries()) {
      const directory = join(work, `case${index}`);
      mkdirSync(directory);
      const path = join(directory, "r.0.0.mca");

      // この環境で作れない種類は確かめない
      if (!place(path)) {
        continue;
      }

      guardFifo(path, () => {
        assertErrorCode(() => RegionFile.open(path), ErrorCode.Io);
        assertErrorCode(() => RegionFile.open(path, RegionFileMode.ReadWrite), ErrorCode.Io);
        const folder = RegionFolder.open(directory, RegionFileMode.ReadWrite);

        // 読む操作も書く操作も、開くところで失敗する
        for (const call of [
          () => folder.hasChunk(0, 0),
          () => folder.readChunk(0, 0),
          () => folder.region(0, 0),
          () => folder.writeChunk(0, 0, sampleChunk(0, 0)),
          () => folder.deleteChunk(0, 0),
        ]) {
          assertErrorCode(call, ErrorCode.Io);
        }

        // 一覧はフォルダの場合と同じく、名前だけで数える
        assert.deepEqual(folder.regionPositions(), [new RegionPos(0, 0)], label);
        assert.equal(folder.cachedRegionCount, 0, label);
        folder.close();
      });
    }
  });
});

test("RegionFile: 開いたあとで.mcaの場所がFIFOになったら、止まらずにIOになる", (context) => {
  withWorkDir((work) => {
    const path = makeTwoChunkRegion(work);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(2, 0, sampleChunk(2, 0));
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite);
    folder.region(0, 0);
    unlinkSync(path);

    // FIFOを作れない環境では確かめられない
    if (!makeFifo(path)) {
      context.skip();
      return;
    }

    withFifoRelease(path, () => {
      assertErrorCode(() => region.flush(), ErrorCode.Io);
      // 変更の無いリージョンは、変える前に弾く
      assertErrorCode(() => folder.writeChunk(2, 0, sampleChunk(2, 0)), ErrorCode.Io);
    });

    assert.ok(statSync(path).isFIFO());
    assert.deepEqual(readdirSync(work), ["r.0.0.mca"]);
    unlinkSync(path);
    region.close();
    folder.close();
    assert.equal(readXPos(RegionFile.open(path), 2, 0), 2);
  });
});

test("RegionFile: .mccの場所が通常のファイルでなければ、読むときも書くときもIOになる", () => {
  withWorkDir((work) => {
    // 種類ごとに、内部と外部のチャンクを持つリージョンの.mccを置き換える
    for (const [index, [label, place]] of notRegularFiles(work).entries()) {
      const directory = join(work, `case${index}`);
      mkdirSync(directory);
      const path = makeRegion(directory);
      const external = join(directory, "c.0.0.mcc");
      const before = readFileSync(path);
      unlinkSync(external);

      // この環境で作れない種類は確かめない
      if (!place(external)) {
        continue;
      }

      guardFifo(external, () => {
        const reader = RegionFile.open(path, RegionFileMode.ReadWrite);
        assertErrorCode(() => reader.readChunkRaw(0, 0), ErrorCode.Io);
        assertErrorCode(() => reader.optimize(), ErrorCode.Io);

        // .mccを書く変更も、要らなくなった.mccを消す変更も、書き出せない
        for (const change of [
          (region: RegionFile) => region.writeChunkRaw(0, 0, rawChunk(externalBytes(2))),
          (region: RegionFile) => region.writeChunk(0, 0, sampleChunk(0, 0)),
          (region: RegionFile) => region.deleteChunk(0, 0),
        ]) {
          const region = RegionFile.open(path, RegionFileMode.ReadWrite);
          change(region);
          assertErrorCode(() => region.flush(), ErrorCode.Io);
          assertSameBytes(readFileSync(path), before);
          assert.ok(lstatSync(external, { throwIfNoEntry: false }) !== undefined, label);
        }
      });
    }
  });
});

test("RegionFile: リンク先の無い.mccのリンクは、要らなくなれば消す", (context) => {
  withWorkDir((work) => {
    const path = makeRegion(work);
    const external = join(work, "c.0.0.mcc");
    unlinkSync(external);

    // リンクを作れない環境では確かめられない
    if (!tryLink(join(work, "nowhere"), external, "file")) {
      context.skip();
      return;
    }

    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    assertErrorCode(() => region.readChunkRaw(0, 0), ErrorCode.MalformedData);
    region.deleteChunk(0, 0);
    region.flush();
    assert.equal(lstatSync(external, { throwIfNoEntry: false }), undefined);
  });
});

test("RegionFolder: フォルダに一時ファイルを作れないリージョンは、変える前にIOになる", (context) => {
  withWorkDir((work) => {
    const directory = join(work, "region");
    mkdirSync(directory);
    const path = makeTwoChunkRegion(directory);
    const folder = RegionFolder.open(directory, RegionFileMode.ReadWrite, 1);
    const before = folder.region(0, 0)!.toBytes();

    // 権限による制限が効かない環境では確かめられない
    if (!restrict(directory, 0o555, () => !canCreateIn(directory))) {
      context.skip();
      return;
    }

    try {
      // 既にあるファイルは書き込めても、置き換えに使う一時ファイルを作れない
      assert.ok(canWrite(path));
      assertErrorCode(() => folder.writeChunk(2, 0, sampleChunk(2, 0)), ErrorCode.Io);
      assertErrorCode(() => folder.deleteChunk(1, 0), ErrorCode.Io);
      // 消すチャンクが無ければ確かめない
      assert.equal(folder.deleteChunk(5, 0), false);
      assertSameBytes(folder.region(0, 0)!.toBytes(), before);
      // ファイルの無いリージョンも同じ
      assertErrorCode(() => folder.writeChunk(32, 0, sampleChunk(32, 0)), ErrorCode.Io);
      // 変更が溜まらないので、ほかのリージョンは読める
      assert.equal(folder.readChunk(0, 0)!.getInt("xPos"), 0);
      folder.flush();
    } finally {
      chmodSync(directory, 0o755);
    }

    folder.writeChunk(2, 0, sampleChunk(2, 0));
    folder.close();
    assert.deepEqual(readdirSync(directory), ["r.0.0.mca"]);
  });
});

test("RegionFolder: 置き換え先のフォルダに空の一時ファイルを作って、すぐに消す", () => {
  withWorkDir((work) => {
    const path = makeTwoChunkRegion(work);
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite);
    folder.region(0, 0);
    const created: string[] = [];
    const open = fs.openSync;
    let deny = true;

    withPatchedFs(
      {
        openSync: (target, flags, mode) => {
          // 一時ファイルを作る呼び出しだけを記録し、指定があれば失敗させる
          if (String(target).endsWith(".tmp")) {
            created.push(String(target));

            // 権限が無いフォルダでの失敗を作る
            if (deny) {
              throw Object.assign(new Error("denied"), { code: "EACCES" });
            }
          }

          return open(target, flags, mode);
        },
      },
      () => {
        assertErrorCode(() => folder.writeChunk(2, 0, sampleChunk(2, 0)), ErrorCode.Io);
        deny = false;
        folder.writeChunk(2, 0, sampleChunk(2, 0));
      },
    );

    assert.equal(created.length, 2);
    // 一時ファイルは、置き換えのときと同じ形の名前で、毎回違う
    for (const temporary of created) {
      assert.match(temporary.slice(path.length), /^\.[0-9a-f]{8}\.tmp$/);
      assert.ok(temporary.startsWith(path));
    }
    assert.notEqual(created[0], created[1]);
    assert.deepEqual(readdirSync(work), ["r.0.0.mca"]);
    folder.close();
  });
});

test("RegionFolder: リンクのリージョンは、リンク先のフォルダに一時ファイルを作れるかを確かめる", (context) => {
  withWorkDir((work) => {
    const store = join(work, "store");
    const directory = join(work, "region");
    mkdirSync(store);
    mkdirSync(directory);
    renameSync(makeTwoChunkRegion(directory), join(store, "data.mca"));

    // リンクを作れないか、権限による制限が効かない環境では確かめられない
    if (!tryLink(join("..", "store", "data.mca"), join(directory, "r.0.0.mca"), "file")
        || !restrict(store, 0o555, () => !canCreateIn(store))) {
      context.skip();
      return;
    }

    const folder = RegionFolder.open(directory, RegionFileMode.ReadWrite);

    try {
      assertErrorCode(() => folder.writeChunk(2, 0, sampleChunk(2, 0)), ErrorCode.Io);
    } finally {
      chmodSync(store, 0o755);
    }

    folder.close();
  });
});

test("RegionFile: 直接開いたリージョンは、フォルダに書けなくても書き出すまで失敗しない", (context) => {
  withWorkDir((work) => {
    const path = makeTwoChunkRegion(work);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);

    // 権限による制限が効かない環境では確かめられない
    if (!restrict(work, 0o555, () => !canCreateIn(work))) {
      context.skip();
      return;
    }

    try {
      region.writeChunk(2, 0, sampleChunk(2, 0));
      assertErrorCode(() => region.flush(), ErrorCode.Io);
    } finally {
      chmodSync(work, 0o755);
    }

    region.close();
  });
});

/**
 * 試し直しのOSの判定と待ち方を差し替え、`node:fs`の差し替えと合わせて処理を実行する
 * 待った時間を順に返す
 */
function withPatchedRetry(windows: boolean, patches: Partial<typeof fs>, action: () => void): number[] {
  const delays: number[] = [];
  const isWindows = renameRetry.isWindows;
  const wait = renameRetry.wait;
  renameRetry.isWindows = () => windows;
  renameRetry.wait = (milliseconds) => {
    delays.push(milliseconds);
  };

  try {
    withPatchedFs(patches, action);
  } finally {
    renameRetry.isWindows = isWindows;
    renameRetry.wait = wait;
  }

  return delays;
}

/**
 * 試し直しのある操作を、OSの判定を差し替えて実行する
 * `operation`で選んだ呼び出しは、`failures`回だけ`code`の例外にする
 *
 * `rename`は`.mca`への名前の変更、`check`は`.mca`を書き込み用に開く確認、`remove`は`.mcc`の削除
 */
function withFailingCall(
  operation: "rename" | "check" | "remove",
  windows: boolean,
  failures: number,
  code: string,
  action: () => void,
): { attempts: number; delays: number[] } {
  let attempts = 0;
  const open = fs.openSync;
  const rename = fs.renameSync;
  const unlink = fs.unlinkSync;

  /** 選んだ操作を数え、指定の回数までは、ほかのプロセスが開いているときの失敗を作る */
  const count = (kind: string) => {
    // ほかの操作は数えずに、そのまま実行する
    if (kind !== operation) {
      return;
    }

    attempts += 1;

    // 指定の回数に届くまで失敗させる
    if (attempts <= failures) {
      throw Object.assign(new Error("held"), { code });
    }
  };

  const delays = withPatchedRetry(
    windows,
    {
      openSync: (path, flags, mode) => {
        // 一時ファイルとフォルダを開く呼び出しは数えない
        if (flags === fs.constants.O_WRONLY && String(path).endsWith(".mca")) {
          count("check");
        }

        return open(path, flags, mode);
      },
      renameSync: (from, to) => {
        // リージョンへの名前の変更だけを数える
        if (String(to).endsWith(".mca")) {
          count("rename");
        }

        rename(from, to);
      },
      unlinkSync: (path) => {
        // 一時ファイルの削除は数えない
        if (String(path).endsWith(".mcc")) {
          count("remove");
        }

        unlink(path);
      },
    },
    action,
  );

  return { attempts, delays };
}

test("RegionFile: Windowsでは、開かれていて失敗した名前の変更を待ってやり直す", () => {
  // アクセス拒否はEPERM、共有違反とロック違反はEBUSYになる
  for (const code of ["EPERM", "EBUSY"]) {
    withWorkDir((work) => {
      const path = makeTwoChunkRegion(work);
      const region = RegionFile.open(path, RegionFileMode.ReadWrite);
      region.writeChunk(2, 0, sampleChunk(2, 0));

      const result = withFailingCall("rename", true, 6, code, () => region.flush());

      assert.deepEqual(result, { attempts: 7, delays: [10, 20, 40, 80, 160, 320] }, code);
      region.close();
      assert.equal(readXPos(RegionFile.open(path), 2, 0), 2);
    });
  }
});

test("RegionFile: やり直しても失敗する名前の変更は、7回でIOになる", () => {
  withWorkDir((work) => {
    const path = makeTwoChunkRegion(work);
    const before = readFileSync(path);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(2, 0, sampleChunk(2, 0));

    const result = withFailingCall("rename", true, 100, "EPERM", () => {
      assertErrorCode(() => region.flush(), ErrorCode.Io);
    });

    assert.deepEqual(result, { attempts: 7, delays: [10, 20, 40, 80, 160, 320] });
    assertSameBytes(readFileSync(path), before);
    assert.deepEqual(readdirSync(work), ["r.0.0.mca"]);
    region.close();
  });
});

test("RegionFile: Windows以外と、ほかの種類の失敗では、名前の変更をやり直さない", () => {
  withWorkDir((work) => {
    const path = makeTwoChunkRegion(work);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(2, 0, sampleChunk(2, 0));

    // ほかのOSでの失敗と、開かれていることが原因でない失敗は、1回で知らせる
    for (const [windows, code] of [[false, "EPERM"], [false, "EBUSY"], [true, "EACCES"], [true, "ENOSPC"]] as const) {
      const result = withFailingCall("rename", windows, 1, code, () => {
        assertErrorCode(() => region.flush(), ErrorCode.Io);
      });
      assert.deepEqual(result, { attempts: 1, delays: [] }, `${windows} ${code}`);
    }

    region.close();
  });
});

test("RegionFile: Windowsでは、開かれていて書き込み用に開けない確認を待ってやり直す", () => {
  withWorkDir((work) => {
    const path = makeTwoChunkRegion(work);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(2, 0, sampleChunk(2, 0));

    // 共有違反とロック違反はEBUSYになる
    const flushing = withFailingCall("check", true, 2, "EBUSY", () => region.flush());

    assert.deepEqual(flushing, { attempts: 3, delays: [10, 20] });
    region.close();
    assert.equal(readXPos(RegionFile.open(path), 2, 0), 2);

    // リージョンを初めて変える前の確認も同じ
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite);
    const changing = withFailingCall("check", true, 2, "EBUSY", () => folder.writeChunk(3, 0, sampleChunk(3, 0)));
    assert.deepEqual(changing, { attempts: 3, delays: [10, 20] });
    folder.close();
  });
});

test("RegionFile: 書き込み用に開ける確認が7回とも失敗すれば、IOになり内容は変わらない", () => {
  withWorkDir((work) => {
    const path = makeTwoChunkRegion(work);
    const before = readFileSync(path);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(2, 0, sampleChunk(2, 0));

    const result = withFailingCall("check", true, 100, "EBUSY", () => {
      assertErrorCode(() => region.flush(), ErrorCode.Io);
    });

    assert.deepEqual(result, { attempts: 7, delays: [10, 20, 40, 80, 160, 320] });
    assertSameBytes(readFileSync(path), before);
    assert.deepEqual(readdirSync(work), ["r.0.0.mca"]);
    region.close();
    assert.equal(readXPos(RegionFile.open(path), 2, 0), 2);
  });
});

test("RegionFile: アクセス拒否と、Windows以外では、書き込み用に開ける確認を待たない", () => {
  withWorkDir((work) => {
    const path = makeTwoChunkRegion(work);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(2, 0, sampleChunk(2, 0));
    const folder = RegionFolder.open(work, RegionFileMode.ReadWrite);

    // 書き込み禁止のファイルはアクセス拒否（EPERM）になるので、書くたびに待たないようにする
    for (const [windows, code] of [[true, "EPERM"], [true, "EACCES"], [false, "EBUSY"]] as const) {
      // 書き出すときと、初めて変えるときの両方を確かめる
      for (const change of [() => region.flush(), () => folder.writeChunk(3, 0, sampleChunk(3, 0))]) {
        const result = withFailingCall("check", windows, 1, code, () => {
          assertErrorCode(change, ErrorCode.Io);
        });
        assert.deepEqual(result, { attempts: 1, delays: [] }, `${windows} ${code}`);
      }
    }

    region.close();
    folder.close();
  });
});

test("RegionFile: Windowsでは、要らない.mccの削除を待ってやり直す", () => {
  // 名前の変更と同じく、アクセス拒否と共有違反のどちらもやり直す
  for (const code of ["EPERM", "EBUSY"]) {
    withWorkDir((work) => {
      const path = makeRegion(work);
      const region = RegionFile.open(path, RegionFileMode.ReadWrite);
      region.deleteChunk(0, 0);

      const result = withFailingCall("remove", true, 2, code, () => region.flush());

      assert.deepEqual(result, { attempts: 3, delays: [10, 20] }, code);
      assert.deepEqual(readdirSync(work), ["r.0.0.mca"], code);
      region.close();
    });
  }
});

test("RegionFile: 要らない.mccを7回とも消せなければIOになり、もう一度flushすれば消える", () => {
  withWorkDir((work) => {
    const path = makeRegion(work);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.deleteChunk(0, 0);

    const result = withFailingCall("remove", true, 100, "EBUSY", () => {
      assertErrorCode(() => region.flush(), ErrorCode.Io);
    });

    assert.deepEqual(result, { attempts: 7, delays: [10, 20, 40, 80, 160, 320] });
    region.flush();
    assert.deepEqual(readdirSync(work), ["r.0.0.mca"]);
    region.close();
  });
});

test("RegionFile: Windows以外と、ほかの種類の失敗では、.mccの削除をやり直さない", () => {
  withWorkDir((work) => {
    const path = makeRegion(work);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.deleteChunk(0, 0);

    // 環境と失敗の種類の組を順に試す
    for (const [windows, code] of [[false, "EPERM"], [false, "EBUSY"], [true, "EACCES"]] as const) {
      const result = withFailingCall("remove", windows, 1, code, () => {
        assertErrorCode(() => region.flush(), ErrorCode.Io);
      });
      assert.deepEqual(result, { attempts: 1, delays: [] }, `${windows} ${code}`);
    }

    region.close();
  });
});

test("RegionFile: やり直す間に無くなった.mccは、消せたものとする", () => {
  withWorkDir((work) => {
    const path = makeRegion(work);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.deleteChunk(0, 0);
    const unlink = fs.unlinkSync;
    let attempts = 0;

    const delays = withPatchedRetry(
      true,
      {
        unlinkSync: (target) => {
          attempts += 1;

          // 1回目は開かれていて失敗し、待つ間にほかのプロセスが消した状態にする
          if (attempts === 1) {
            unlink(target);
            throw Object.assign(new Error("held"), { code: "EPERM" });
          }

          unlink(target);
        },
      },
      () => region.flush(),
    );

    assert.equal(attempts, 2);
    assert.deepEqual(delays, [10]);
    region.close();
  });
});

test("RegionFile: 試し直しの待ち時間は、指定の時間だけ止まる", () => {
  const started = performance.now();
  renameRetry.wait(30);
  // タイマーの粗い環境でも落ちないよう、少し短い時間と比べる
  assert.ok(performance.now() - started >= 20);
  assert.equal(renameRetry.isWindows(), process.platform === "win32");
});

/**
 * ほかのプロセスが置き換え先を`share`の共有の指定で開き、100ミリ秒で閉じる間に書き出す
 * 開いているファイルを置き換えられないのはWindowsだけなので、ほかの環境では飛ばす
 */
async function flushWhileHeld(context: TestContext, share: "Read" | "ReadWrite"): Promise<void> {
  if (process.platform !== "win32") {
    context.skip();
    return;
  }

  const work = makeWorkDir();

  try {
    const path = makeTwoChunkRegion(work);
    const region = RegionFile.open(path, RegionFileMode.ReadWrite);
    region.writeChunk(2, 0, sampleChunk(2, 0));
    // 開いて知らせ、100ミリ秒で閉じる
    const script =
      `$held = [System.IO.File]::Open($env:SPRINGNBT_HELD, 'Open', 'Read', '${share}'); ` +
      "[Console]::Out.WriteLine('ready'); [Console]::Out.Flush(); " +
      "Start-Sleep -Milliseconds 100; $held.Close()";
    const holder = spawn("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script], {
      env: { ...process.env, SPRINGNBT_HELD: path },
      stdio: ["ignore", "pipe", "inherit"],
    });
    const exited = once(holder, "exit");

    // 開けずに終わった場合は、知らせを待ち続けない
    const first = await Promise.race([once(holder.stdout, "data").then(() => "ready"), exited.then(() => "exit")]);
    assert.equal(first, "ready");
    region.flush();
    await exited;
    region.close();
    assert.equal(readXPos(RegionFile.open(path), 2, 0), 2);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

// ReadWriteの共有は削除を許さないので名前の変更が失敗し、Readの共有は書き込みも許さないので確認が失敗する
test("RegionFile: ほかのプロセスが置き換え先を短い間開いていても、flushは成功する", (context) => {
  return flushWhileHeld(context, "ReadWrite");
});

test("RegionFile: ほかのプロセスが、書き込みを許さない開き方で置き換え先を短い間開いていても、flushは成功する", (context) => {
  return flushWhileHeld(context, "Read");
});

test("RegionFolder: 開いておく数が1以上の整数でなければINVALID_ARGUMENT", () => {
  withWorkDir((work) => {
    const bad: unknown[] = [0, -1, 1.5, Number.NaN, Number.POSITIVE_INFINITY, "8", null, true, 8n, Symbol("8")];

    // 型の合わない値は、型を偽って渡す
    for (const value of bad) {
      const open = () => RegionFolder.open(work, RegionFileMode.ReadWrite, value as number);
      assertErrorCode(open, ErrorCode.InvalidArgument);
    }

    assert.equal(RegionFolder.open(work, RegionFileMode.ReadWrite, 1).maxCachedRegions, 1);
    assert.equal(RegionFolder.open(work, RegionFileMode.ReadWrite, undefined).maxCachedRegions, 8);
  });
});
