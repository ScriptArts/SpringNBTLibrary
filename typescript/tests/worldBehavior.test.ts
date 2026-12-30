/**
 * ワールドとチャンクの、データを失わないための振る舞い
 *
 * 他言語版と同じ検証項目を持つ
 */

import assert from "node:assert/strict";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  rmdirSync,
  statSync,
  symlinkSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import fs from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import { ErrorCode, SpringNbtError } from "../src/errors.js";
import {
  BitStorage,
  BlockPos,
  BlockState,
  Chunk,
  Cuboid,
  Dimension,
  MinecraftWorld,
  PalettedContainer,
  VersionMismatchAction,
  biomeIndex,
  blockIndex,
  ceilLog2,
} from "../src/world/index.js";
import type { NbtTag } from "../src/nbt/index.js";
import {
  NamedTag,
  NbtCompound,
  NbtFloat,
  NbtInt,
  NbtIntArray,
  NbtList,
  NbtString,
  TagType,
  readFile,
  writeFile,
  mutf8,
} from "../src/nbt/index.js";
import { RegionFile, RegionFileMode } from "../src/anvil/index.js";
import { canSyncDirectory, recordReplacements, withPatchedFs } from "./fsCalls.js";
import { makeFifo, withFifoRelease } from "./fifo.js";

const INT_MAX = 2147483647;
const INT_MIN = -2147483648;

function block(text: string): BlockState {
  return BlockState.parse(text);
}

function stringList(...values: string[]): NbtList {
  const result = new NbtList(TagType.String);

  // 渡された順に積む
  for (const value of values) {
    result.add(new NbtString(value));
  }

  return result;
}

function positionEntry(id: string, x: number, y: number, z: number): NbtCompound {
  const entry = new NbtCompound();
  entry.setString("id", id);
  entry.setInt("x", x);
  entry.setInt("y", y);
  entry.setInt("z", z);
  return entry;
}

function compoundList(...entries: NbtCompound[]): NbtList {
  const result = new NbtList(TagType.Compound);

  // 渡された順に積む
  for (const entry of entries) {
    result.add(entry);
  }

  return result;
}

function firstOf(list: NbtList): NbtCompound {
  return list.get(0) as NbtCompound;
}

/**
 * Y=0のセクション1つを持つ26.3のチャンクを作る
 * ブロックはすべて石、バイオームは平原
 */
function chunkNbt(chunkX: number, chunkZ: number, dataVersion = 5023): NbtCompound {
  const blockStates = new NbtCompound();
  blockStates.set("palette", stringList("minecraft:stone"));
  const biomes = new NbtCompound();
  biomes.set("palette", stringList("minecraft:plains"));

  const section = new NbtCompound();
  section.setByte("Y", 0);
  section.set("block_states", blockStates);
  section.set("biomes", biomes);

  const root = new NbtCompound();
  root.setInt("DataVersion", dataVersion);
  root.setInt("xPos", chunkX);
  root.setInt("zPos", chunkZ);
  root.setInt("yPos", 0);
  root.setString("Status", "minecraft:full");
  root.set("sections", compoundList(section));
  return root;
}

function writeLevel(directory: string, dataVersion = 5023, extra: Record<string, NbtTag> = {}): void {
  const data = new NbtCompound();
  data.setInt("DataVersion", dataVersion);

  // 追加の項目を足す
  for (const [key, value] of Object.entries(extra)) {
    data.set(key, value);
  }

  const root = new NbtCompound();
  root.set("Data", data);
  mkdirSync(directory, { recursive: true });
  writeFile(join(directory, "level.dat"), new NamedTag("", root));
}

function overworldRegion(directory: string): string {
  return join(directory, "dimensions", "minecraft", "overworld", "region");
}

function regionPath(directory: string, slotX: number, slotZ: number): string {
  return join(overworldRegion(directory), `r.${slotX >> 5}.${slotZ >> 5}.mca`);
}

function writeChunk(directory: string, slotX: number, slotZ: number, nbt: NbtCompound): void {
  mkdirSync(overworldRegion(directory), { recursive: true });
  const file = RegionFile.open(regionPath(directory, slotX, slotZ), RegionFileMode.ReadWrite);
  file.writeChunk(slotX, slotZ, nbt);
  file.close();
}

function readSlot(directory: string, slotX: number, slotZ: number): NbtCompound {
  const file = RegionFile.open(regionPath(directory, slotX, slotZ), RegionFileMode.ReadOnly);

  try {
    return file.readChunk(slotX, slotZ)!;
  } finally {
    file.close();
  }
}

function makeWorld(directory: string, chunks: [number, number][]): void {
  writeLevel(directory);

  // 指定の位置にチャンクを置く
  for (const [x, z] of chunks) {
    writeChunk(directory, x, z, chunkNbt(x, z));
  }
}

function openWritable(directory: string): MinecraftWorld {
  return MinecraftWorld.open(directory, {
    writable: true,
    chunkRead: { onVersionMismatch: VersionMismatchAction.Ignore },
  });
}

/** ワールドを開いて処理し、必ず閉じる */
function using(world: MinecraftWorld, body: (world: MinecraftWorld) => void): void {
  try {
    body(world);
  } finally {
    world.close();
  }
}

function withTempWorld(body: (directory: string) => void): void {
  const work = mkdtempSync(join(tmpdir(), "springnbt-behavior-"));

  try {
    body(work);
  } finally {
    // テストごとに作った一時ディレクトリを片付ける
    rmSync(work, { recursive: true, force: true });
  }
}

/** actionが送出したエラーのコードを返す */
function codeOf(action: () => unknown): ErrorCode {
  try {
    action();
  } catch (error) {
    assert.ok(error instanceof SpringNbtError, `ライブラリ外のエラー: ${error}`);
    return error.code;
  }

  assert.fail("エラーにならなかった");
}

/**
 * 権限を変える
 * 制限が効かない環境（rootなど）では元へ戻してfalseを返す
 */
function restrict(path: string, mode: number, enforced: () => boolean): boolean {
  const original = statSync(path).mode & 0o7777;
  chmodSync(path, mode);

  // 制限が効いていれば、変えた権限のまま使う
  if (enforced()) {
    return true;
  }

  chmodSync(path, original);
  return false;
}

function blockNames(chunk: Chunk, key: string): string[] {
  return [...chunk.raw.getList(key)].map((entry) => (entry as NbtCompound).getString("id"));
}

// ------------------------------------------------------------------
// ブロックを置き換えたときの付随データ
// ------------------------------------------------------------------

test("65535バイトを超える名前は、置くときにINVALID_ARGUMENTになりチャンクを変えない", () => {
  withTempWorld((work) => {
    const nbt = chunkNbt(0, 0);
    nbt.set("block_entities", compoundList(positionEntry("minecraft:chest", 0, 0, 0)));
    writeLevel(work);
    writeChunk(work, 0, 0, nbt);
    // MUTF-8では1文字が2バイトになる
    const long = "\u00e9".repeat(32768);

    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;
      const chunk = dimension.chunk(0, 0)!;
      const before = chunk.toNbt();
      const actions: (() => unknown)[] = [
        () => dimension.setBlock(0, 0, 0, new BlockState(`minecraft:${long}`)),
        () => dimension.setBlock(0, 0, 0, new BlockState("minecraft:chest", [[long, "north"]])),
        () => dimension.setBlock(0, 0, 0, new BlockState("minecraft:chest", [["facing", long]])),
        () => chunk.setBlock(0, 0, 0, new BlockState("minecraft:dirt", [["a", "b"], [long, "c"]])),
        () => dimension.setBiome(0, 0, 0, `minecraft:${long}`),
      ];

      // どの名前も、置く時点でエラーになる
      for (const [index, action] of actions.entries()) {
        assert.equal(codeOf(action), ErrorCode.InvalidArgument, `${index}`);
      }

      assert.equal(chunk.isModified, false);
      assert.ok(chunk.toNbt().equals(before));

      // ちょうど65535バイトのプロパティの名前は置ける
      const longest = "a".repeat(65535);
      dimension.setBlock(1, 0, 0, new BlockState("minecraft:dirt", [[longest, "x"]]));
      dimension.flush();
    });

    const saved = readSlot(work, 0, 0).getList("sections").get(0) as NbtCompound;
    assert.equal(saved.getCompound("block_states").getList("palette").size, 2);
  });
});

test("同じ種類のブロックの状態を変えても付随データは残る", () => {
  const chunk = Chunk.fromNbt(chunkNbt(0, 0));
  chunk.setBlock(1, 2, 3, "minecraft:chest[facing=north]");
  chunk.raw.set("block_entities", compoundList(positionEntry("minecraft:chest", 1, 2, 3)));
  chunk.raw.set("block_ticks", compoundList(positionEntry("minecraft:chest", 1, 2, 3)));
  chunk.raw.set("fluid_ticks", compoundList(positionEntry("minecraft:water", 1, 2, 3)));
  chunk.isModified = false;

  chunk.setBlock(1, 2, 3, "minecraft:chest[facing=east]");

  assert.equal(chunk.isModified, true);
  assert.ok(chunk.getBlock(1, 2, 3)!.equals(block("minecraft:chest[facing=east]")));
  assert.equal(chunk.raw.getList("block_entities").size, 1);
  assert.equal(chunk.raw.getList("block_ticks").size, 1);
  assert.equal(chunk.raw.getList("fluid_ticks").size, 1);

  // 別の種類へ置き換えれば取り除く
  chunk.setBlock(1, 2, 3, "minecraft:dirt");
  assert.equal(chunk.raw.getList("block_entities").size, 0);
  assert.equal(chunk.raw.getList("block_ticks").size, 0);
  assert.equal(chunk.raw.getList("fluid_ticks").size, 0);
});

test("座標がIntでない付随データは触らずに残す", () => {
  const nbt = chunkNbt(0, 0);
  const shortY = positionEntry("minecraft:sign", 1, 2, 3);
  shortY.setShort("y", 2);
  const noZ = new NbtCompound();
  noZ.setString("id", "minecraft:barrel");
  noZ.setInt("x", 1);
  noZ.setInt("y", 2);
  nbt.set("block_entities", compoundList(shortY, positionEntry("minecraft:chest", 1, 2, 3), noZ));
  const chunk = Chunk.fromNbt(nbt);

  chunk.setBlock(1, 2, 3, "minecraft:dirt");

  assert.equal(chunk.isModified, true);
  assert.deepEqual(blockNames(chunk, "block_entities"), ["minecraft:sign", "minecraft:barrel"]);
});

test("付随データがリストでなければチャンクを変えない", () => {
  const nbt = chunkNbt(0, 0);
  nbt.setInt("block_entities", 1);
  const chunk = Chunk.fromNbt(nbt);

  const code = codeOf(() => chunk.setBlock(1, 2, 3, "minecraft:dirt"));

  assert.equal(code, ErrorCode.UnexpectedTagType);
  assert.ok(chunk.getBlock(1, 2, 3)!.equals(block("minecraft:stone")));
  assert.equal(chunk.isModified, false);
});

// ------------------------------------------------------------------
// 変更の検出
// ------------------------------------------------------------------

test("コンテナを直接書き換えると変更とみなす", () => {
  const chunk = Chunk.fromNbt(chunkNbt(0, 0));
  const blocks = chunk.section(0)!.blockStates!;
  assert.equal(chunk.isModified, false);

  // 同じ値を書くだけなら中身は変わらない
  blocks.fill(new NbtString("minecraft:stone"));
  blocks.set(5, new NbtString("minecraft:stone"));
  assert.equal(chunk.isModified, false);

  blocks.set(5, new NbtString("minecraft:dirt"));
  assert.equal(chunk.isModified, true);

  chunk.isModified = false;
  assert.equal(chunk.isModified, false);

  blocks.set(5, new NbtString("minecraft:dirt"));
  assert.equal(chunk.isModified, false);

  blocks.fill(new NbtString("minecraft:glass"));
  assert.equal(chunk.isModified, true);

  chunk.isModified = false;
  chunk.section(0)!.biomes!.fill(new NbtString("minecraft:desert"));
  assert.equal(chunk.isModified, true);
});

test("compactで要素が減ると変更とみなす", () => {
  const chunk = Chunk.fromNbt(chunkNbt(0, 0));
  const blocks = chunk.section(0)!.blockStates!;
  blocks.set(0, new NbtString("minecraft:dirt"));
  blocks.set(0, new NbtString("minecraft:stone"));
  chunk.isModified = false;

  chunk.compact();
  assert.equal(chunk.isModified, true);
  assert.equal(blocks.palette.length, 1);

  // 捨てる要素が無ければ変わらない
  chunk.isModified = false;
  chunk.compact();
  assert.equal(chunk.isModified, false);
});

test("コンテナを直接書き換えた内容はflushで保存される", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);

    using(openWritable(work), (world) => {
      const chunk = world.dimension("overworld")!.chunk(0, 0)!;
      chunk.section(0)!.blockStates!.fill(new NbtString("minecraft:glass"));
    });

    using(MinecraftWorld.open(work), (world) => {
      assert.ok(world.dimension("overworld")!.getBlock(0, 0, 0)!.equals(block("minecraft:glass")));
    });
  });
});

// ------------------------------------------------------------------
// 書き戻しとチャンクのキャッシュ
// ------------------------------------------------------------------

function assertBlock(dimension: Dimension, x: number, y: number, z: number, expected: string): void {
  assert.equal(dimension.getBlock(x, y, z)!.toString(), expected);
}

test("chunkが返していないチャンクをsave_chunkしてもキャッシュに置かない", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);

    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;
      const old = dimension.chunk(0, 0)!;
      const other = Chunk.fromNbt(chunkNbt(0, 0));
      other.setBlock(1, 0, 1, "minecraft:dirt");

      dimension.saveChunk(other);
      assert.equal(other.isModified, false);
      // 渡したインスタンスの書き換えは、flushの対象にならない
      other.setBlock(2, 0, 2, "minecraft:glass");
      dimension.flush();

      const loaded = dimension.chunk(0, 0)!;
      assert.notEqual(loaded, other);
      assert.notEqual(loaded, old);
      assertBlock(dimension, 1, 0, 1, "minecraft:dirt");
      assertBlock(dimension, 2, 0, 2, "minecraft:stone");

      // もう一度書いても、同じように変更の印が下りる
      dimension.saveChunk(other);
      assert.equal(other.isModified, false);
      assertBlock(dimension, 2, 0, 2, "minecraft:glass");
    });
  });
});

test("chunkが返したチャンクをsave_chunkするとキャッシュに残る", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);

    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;
      const chunk = dimension.chunk(0, 0)!;
      chunk.setBlock(1, 0, 1, "minecraft:dirt");

      dimension.saveChunk(chunk);
      assert.equal(chunk.isModified, false);
      assert.equal(dimension.chunk(0, 0), chunk);
      chunk.setBlock(2, 0, 2, "minecraft:glass");
    });

    using(MinecraftWorld.open(work), (world) => {
      const dimension = world.dimension("overworld")!;
      assertBlock(dimension, 1, 0, 1, "minecraft:dirt");
      assertBlock(dimension, 2, 0, 2, "minecraft:glass");
    });
  });
});

test("未保存の変更がある位置へ別のチャンクをsave_chunkするとINVALID_ARGUMENT", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);

    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;
      dimension.setBlock(1, 0, 1, "minecraft:dirt");
      const other = Chunk.fromNbt(dimension.regionFolder!.readChunk(0, 0)!);
      other.setBlock(2, 0, 2, "minecraft:glass");

      assert.equal(codeOf(() => dimension.saveChunk(other)), ErrorCode.InvalidArgument);
      assertBlock(dimension, 2, 0, 2, "minecraft:stone");

      // キャッシュにあるチャンク自身は書ける
      dimension.saveChunk(dimension.chunk(0, 0)!);
      dimension.saveChunk(other);
    });

    using(MinecraftWorld.open(work), (world) => {
      assertBlock(world.dimension("overworld")!, 2, 0, 2, "minecraft:glass");
    });
  });
});

test("flushはxPosとzPosでなく読んだ位置へ書き戻す", () => {
  withTempWorld((work) => {
    makeWorld(work, [[1, 0]]);
    writeChunk(work, 0, 0, chunkNbt(1, 0));
    const untouched = readSlot(work, 1, 0);

    using(openWritable(work), (world) => {
      world.dimension("overworld")!.setBlock(1, 0, 1, "minecraft:dirt");
    });

    assert.ok(readSlot(work, 1, 0).equals(untouched));
    assert.equal(Chunk.fromNbt(readSlot(work, 0, 0)).getBlock(1, 0, 1)!.toString(), "minecraft:dirt");
  });
});

test("読んだチャンクのsave_chunkも読んだ位置へ書く", () => {
  withTempWorld((work) => {
    makeWorld(work, [[1, 0]]);
    writeChunk(work, 0, 0, chunkNbt(1, 0));
    const untouched = readSlot(work, 1, 0);

    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;
      const chunk = dimension.chunk(0, 0)!;
      chunk.setBlock(1, 0, 1, "minecraft:dirt");
      dimension.saveChunk(chunk);
    });

    assert.ok(readSlot(work, 1, 0).equals(untouched));
    assert.equal(Chunk.fromNbt(readSlot(work, 0, 0)).getBlock(1, 0, 1)!.toString(), "minecraft:dirt");
  });
});

test("読んだあとにxPosを書き換えたチャンクのsave_chunkは書き換えた位置へ書く", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);
    const untouched = readSlot(work, 0, 0);

    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;
      const chunk = dimension.chunk(0, 0)!;
      chunk.setBlock(2, 0, 2, "minecraft:glass");
      chunk.raw.setInt("xPos", 5);
      dimension.saveChunk(chunk);

      assert.equal(chunk.isModified, false);
      // 書いた位置にもキャッシュせず、元の位置と合わせてリージョンから読み直す
      assert.notEqual(dimension.chunk(5, 0), chunk);
      assert.notEqual(dimension.chunk(0, 0), chunk);
      assertBlock(dimension, 82, 0, 2, "minecraft:glass");
      dimension.setBlock(81, 0, 1, "minecraft:dirt");
    });

    assert.ok(readSlot(work, 0, 0).equals(untouched));
    const saved = Chunk.fromNbt(readSlot(work, 5, 0));
    assert.equal(saved.x, 5);
    assert.equal(saved.getBlock(1, 0, 1)!.toString(), "minecraft:dirt");
  });
});

test("save_chunkしたチャンクは、書いた位置とそのときのxPosとzPosを覚え直す", () => {
  withTempWorld((work) => {
    writeLevel(work);
    // xPosが位置と食い違うチャンクを2つ置く
    writeChunk(work, 0, 0, chunkNbt(7, 0));
    writeChunk(work, 0, 1, chunkNbt(7, 1));
    const untouched = readSlot(work, 0, 1);

    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;

      // キャッシュに残るチャンクは、xPosを0にして書いたあとで7に戻すと、(7, 0)へ書く
      const kept = dimension.chunk(0, 0)!;
      kept.raw.setInt("xPos", 0);
      dimension.saveChunk(kept);
      kept.raw.setInt("xPos", 7);
      kept.setBlock(1, 0, 1, "minecraft:dirt");
      dimension.saveChunk(kept);

      // 別の位置へ移したチャンクも、移した先を読んだ位置として覚え直す
      const moved = dimension.chunk(0, 1)!;
      moved.raw.setInt("xPos", 0);
      moved.raw.setInt("zPos", 2);
      dimension.saveChunk(moved);
      moved.raw.setInt("xPos", 7);
      moved.raw.setInt("zPos", 1);
      moved.setBlock(1, 0, 1, "minecraft:dirt");
      dimension.saveChunk(moved);
    });

    assert.equal(Chunk.fromNbt(readSlot(work, 0, 0)).getBlock(1, 0, 1)!.toString(), "minecraft:stone");
    assert.equal(Chunk.fromNbt(readSlot(work, 7, 0)).getBlock(1, 0, 1)!.toString(), "minecraft:dirt");
    assert.ok(readSlot(work, 0, 1).equals(untouched));
    assert.equal(Chunk.fromNbt(readSlot(work, 7, 1)).getBlock(1, 0, 1)!.toString(), "minecraft:dirt");
  });
});

test("save_chunkの書き込みに失敗したら、キャッシュも渡したチャンクも変えない", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0], [1, 0]]);
    const world = openWritable(work);
    const dimension = world.dimension("overworld")!;
    const own = dimension.chunk(0, 0)!;
    own.setBlock(0, 0, 0, "minecraft:dirt");
    const cached = dimension.chunk(1, 0)!;
    // 書いた位置に別のチャンクがキャッシュされていて、渡すチャンクはこの次元が読んだものでない
    const copy = Chunk.fromNbt(chunkNbt(1, 0));
    copy.isModified = true;
    // xPosを書き換えて、別の位置へ移すチャンク
    const moved = dimension.chunk(1, 0)!;

    // 読んだあとで書けなくする
    const blocked = regionPath(work, 0, 0);
    const original = readFileSync(blocked);
    rmSync(blocked);
    mkdirSync(blocked);

    // どちらのチャンクを書いても失敗する
    for (const chunk of [own, copy]) {
      assert.equal(codeOf(() => dimension.saveChunk(chunk)), ErrorCode.Io);
      assert.equal(chunk.isModified, true);
    }

    moved.raw.setInt("xPos", 2);
    assert.equal(codeOf(() => dimension.saveChunk(moved)), ErrorCode.Io);
    assert.equal(moved.isModified, false);
    // 読んだ位置も、覚えた座標も変わらない
    assert.deepEqual([moved.readPosition!.x, moved.saveTarget().x], [1, 2]);

    // キャッシュは元のまま
    assert.equal(dimension.chunk(0, 0), own);
    assert.equal(dimension.chunk(1, 0), cached);

    rmdirSync(blocked);
    writeFileSync(blocked, original);
    world.close();
    assert.equal(Chunk.fromNbt(readSlot(work, 0, 0)).getBlock(0, 0, 0)!.toString(), "minecraft:dirt");
  });
});

test("flushに失敗しても変更は残りやり直せば書ける", () => {
  withTempWorld((work) => {
    const slots: [number, number][] = [];

    // 32個のチャンクを置く
    for (let x = 0; x < 32; x++) {
      slots.push([x, 0]);
    }

    makeWorld(work, slots);
    // 1.13より前のチャンクは、書き戻そうとすると必ず失敗する
    writeChunk(work, 40, 0, chunkNbt(40, 0, 1400));

    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;

      for (const [x] of slots) {
        dimension.setBlock(x * 16, 0, 0, "minecraft:dirt");
      }

      const old = dimension.chunk(40, 0)!;
      old.isModified = true;
      assert.equal(codeOf(() => dimension.flush()), ErrorCode.UnsupportedDataVersion);

      old.isModified = false;
      dimension.flush();
    });

    using(MinecraftWorld.open(work), (world) => {
      const dimension = world.dimension("overworld")!;

      for (const [x] of slots) {
        assertBlock(dimension, x * 16, 0, 0, "minecraft:dirt");
      }
    });
  });
});

test("flushはリージョンのz、x、チャンクのz、xの順に書き戻す", () => {
  withTempWorld((work) => {
    // 順番がばらばらになるように読む
    const slots: [number, number][] = [[33, 0], [1, 0], [0, 32], [0, 1], [-1, 0], [32, 0], [0, 0]];
    makeWorld(work, slots);

    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;
      const written: string[] = [];

      // 書き戻すときの呼び出しを記録して、順番を調べる
      for (const [x, z] of slots) {
        const chunk = dimension.chunk(x, z)!;
        chunk.isModified = true;
        const build = chunk.buildNbt.bind(chunk);
        chunk.buildNbt = (options) => {
          written.push(`${x},${z}`);
          return build(options);
        };
      }

      dimension.flush();

      assert.deepEqual(written, ["-1,0", "0,0", "1,0", "0,1", "32,0", "33,0", "0,32"]);
    });
  });
});

test("flushは1つのチャンクで失敗しても残りを書き戻す", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);
    // 1.13より前のチャンクは書き戻せない
    writeChunk(work, -40, 0, chunkNbt(-40, 0, 1400));

    // 失敗の内容がcloseのエラーに隠れないよう、usingを使わない
    const world = openWritable(work);
    const dimension = world.dimension("overworld")!;
    const old = dimension.chunk(-40, 0)!;
    old.isModified = true;
    dimension.setBlock(1, 0, 1, "minecraft:dirt");

    // 書けないチャンクは変更の印が残り、ほかのチャンクは書かれる
    assert.equal(codeOf(() => dimension.flush()), ErrorCode.UnsupportedDataVersion);
    assert.equal(old.isModified, true);
    assert.equal(dimension.chunk(0, 0)!.isModified, false);
    assert.equal(Chunk.fromNbt(readSlot(work, 0, 0)).getBlock(1, 0, 1)!.toString(), "minecraft:dirt");

    old.isModified = false;
    world.close();
  });
});

/** 次元のチャンクをNBTにした順を、書き戻しの呼び出しを記録して返す */
function recordBuilds(dimension: Dimension, slots: [number, number][]): string[] {
  const built: string[] = [];

  // 読んだチャンクに変更の印を立て、NBTにする呼び出しを記録する
  for (const [x, z] of slots) {
    const chunk = dimension.chunk(x, z)!;
    chunk.isModified = true;
    const build = chunk.buildNbt.bind(chunk);
    chunk.buildNbt = (options) => {
      built.push(`${x},${z}`);
      return build(options);
    };
  }

  return built;
}

test("flushは書き込めないリージョンの残りのチャンクを飛ばす", () => {
  withTempWorld((work) => {
    const slots: [number, number][] = [[0, 0], [1, 0], [2, 0], [32, 0]];
    makeWorld(work, slots);
    const blocked = regionPath(work, 0, 0);
    const world = openWritable(work);
    const dimension = world.dimension("overworld")!;
    const built = recordBuilds(dimension, slots);

    // 読んだあとで書けなくする
    rmSync(blocked);
    mkdirSync(blocked);
    assert.equal(codeOf(() => dimension.flush()), ErrorCode.Io);

    // 書けないことは1つ目で分かるので、同じリージョンの残りはNBTにしない
    assert.deepEqual(built, ["0,0", "32,0"]);
    assert.deepEqual(slots.map(([x, z]) => dimension.chunk(x, z)!.isModified), [true, true, true, false]);

    rmdirSync(blocked);
    world.close();
    assert.equal(readSlot(work, 2, 0).getInt("xPos"), 2);
  });
});

test("flushは開けないリージョンの残りのチャンクを飛ばす", () => {
  withTempWorld((work) => {
    const slots: [number, number][] = [[0, 0], [1, 0]];

    // 開いておける数を超えるリージョンを用意する
    for (let region = 1; region <= 8; region++) {
      slots.push([region * 32, 0]);
    }

    makeWorld(work, slots);
    const broken = regionPath(work, 0, 0);
    const original = readFileSync(broken);
    const world = openWritable(work);
    const dimension = world.dimension("overworld")!;
    // 読んだ順に追い出されるので、r.0.0は閉じられる
    const built = recordBuilds(dimension, slots);

    writeFileSync(broken, "broken");
    assert.equal(codeOf(() => dimension.flush()), ErrorCode.MalformedData);
    assert.equal(built.filter((key) => key === "1,0").length, 0);
    assert.equal(dimension.chunk(1, 0)!.isModified, true);
    assert.equal(dimension.chunk(32, 0)!.isModified, false);

    writeFileSync(broken, original);
    world.close();
  });
});

test("flushは1つのチャンクの失敗では、同じリージョンの残りを続ける", () => {
  withTempWorld((work) => {
    makeWorld(work, [[1, 0], [2, 0]]);
    // 1.13より前のチャンクは書き戻せない
    writeChunk(work, 0, 0, chunkNbt(0, 0, 1400));
    const world = openWritable(work);
    const dimension = world.dimension("overworld")!;
    const old = dimension.chunk(0, 0)!;
    old.isModified = true;
    // 深すぎるタグを持つチャンクは、NBTの書き出しで失敗する
    const deep = dimension.chunk(1, 0)!;
    let list = new NbtList(TagType.Int);

    // 書き出せる深さを超えるまで重ねる
    for (let depth = 0; depth < 600; depth++) {
      const outer = new NbtList(TagType.List);
      outer.add(list);
      list = outer;
    }

    deep.raw.set("deep", list);
    deep.isModified = true;
    dimension.setBlock(32, 0, 0, "minecraft:dirt");

    assert.equal(codeOf(() => dimension.flush()), ErrorCode.UnsupportedDataVersion);
    assert.equal(old.isModified, true);
    assert.equal(deep.isModified, true);
    assert.equal(dimension.chunk(2, 0)!.isModified, false);
    old.isModified = false;
    deep.isModified = false;
    world.close();
  });
});

test("flushは1つのフォルダで失敗しても残りのフォルダを書き出す", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);
    const blocked = regionPath(work, 0, 0);
    const entities = join(work, "dimensions", "minecraft", "overworld", "entities", "r.0.0.mca");
    const poi = join(work, "dimensions", "minecraft", "overworld", "poi", "r.0.0.mca");

    // 失敗の内容がcloseのエラーに隠れないよう、usingを使わない
    const world = openWritable(work);
    const dimension = world.dimension("overworld")!;
    dimension.setBlock(1, 0, 1, "minecraft:dirt");
    dimension.entityFolder!.writeChunk(0, 0, chunkNbt(0, 0));
    dimension.poiFolder!.writeChunk(0, 0, chunkNbt(0, 0));

    // 地形のリージョンだけ書けなくする
    rmSync(blocked);
    mkdirSync(blocked);
    assert.equal(codeOf(() => dimension.flush()), ErrorCode.Io);
    // closeを待たず、flushだけで残りのフォルダが書かれる
    assert.ok(existsSync(entities));
    assert.ok(existsSync(poi));

    rmdirSync(blocked);
    world.close();
    assert.equal(Chunk.fromNbt(readSlot(work, 0, 0)).getBlock(1, 0, 1)!.toString(), "minecraft:dirt");
  });
});

test("closeは1つのフォルダで失敗しても残りのフォルダを閉じ、呼び直せる", () => {
  // 書けなくするフォルダを入れ替えて調べる
  for (const failing of ["region", "entities", "poi"]) {
    withTempWorld((work) => {
      makeWorld(work, [[0, 0]]);
      const blocked = join(work, "dimensions", "minecraft", "overworld", failing, "r.0.0.mca");

      // 失敗の内容がcloseのエラーに隠れないよう、usingを使わない
      const world = openWritable(work);
      const dimension = world.dimension("overworld")!;
      const folders = {
        region: dimension.regionFolder!,
        entities: dimension.entityFolder!,
        poi: dimension.poiFolder!,
      };

      // どのフォルダにも、まだ書き出していない変更を作る
      for (const folder of Object.values(folders)) {
        folder.writeChunk(0, 0, chunkNbt(0, 0));
      }

      rmSync(blocked, { force: true });
      mkdirSync(blocked, { recursive: true });
      assert.equal(codeOf(() => dimension.close()), ErrorCode.Io);
      assert.equal(world.dimension("overworld"), dimension);

      // 失敗していないフォルダは閉じ、失敗したフォルダは変更を持ったまま残る
      for (const [name, folder] of Object.entries(folders)) {
        // 失敗したフォルダは開いたままになる
        if (name === failing) {
          assert.equal(folder.cachedRegionCount, 1, `${failing}: ${name}`);
          continue;
        }

        assert.equal(folder.cachedRegionCount, 0, `${failing}: ${name}`);
        assert.equal(codeOf(() => folder.flush()), ErrorCode.InvalidArgument, `${failing}: ${name}`);
      }

      // 閉じ終わったフォルダは手放しているので、呼び直すと残りだけを閉じる
      rmdirSync(blocked);
      dimension.close();
      assert.equal(codeOf(() => dimension.chunk(0, 0)), ErrorCode.InvalidArgument);
      assert.ok(statSync(blocked).isFile());
      world.close();
    });
  }
});

test("closeに失敗した次元は、閉じ終わったフォルダを開き直して使える", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);
    const blocked = regionPath(work, 0, 0);
    const world = openWritable(work);
    const dimension = world.dimension("overworld")!;
    dimension.setBlock(1, 0, 1, "minecraft:dirt");
    const entities = dimension.entityFolder!;
    entities.writeChunk(0, 0, chunkNbt(0, 0));

    rmSync(blocked);
    mkdirSync(blocked);
    assert.equal(codeOf(() => dimension.close()), ErrorCode.Io);
    assert.notEqual(dimension.entityFolder, entities);
    assert.equal(dimension.entityFolder!.hasChunk(0, 0), true);

    rmdirSync(blocked);
    world.close();
  });
});

test("flushは開いておける数を超えるリージョンがあっても、書けないリージョンのほかをすべて書く", () => {
  withTempWorld((work) => {
    const slots: [number, number][] = [];

    // 10個のリージョンに1つずつチャンクを置く
    for (let region = 0; region < 10; region++) {
      slots.push([region * 32, 0]);
    }

    makeWorld(work, slots);
    const blocked = regionPath(work, 0, 0);
    const world = openWritable(work);
    const dimension = world.dimension("overworld")!;

    // 後ろのリージョンから順に編集し、r.0.0は開いたままにする
    for (const [chunkX] of [...slots].reverse()) {
      dimension.setBlock(chunkX * 16, 0, 0, "minecraft:dirt");
    }

    // 書き戻すあいだにいちばん古くなるr.0.0に変更を持たせてから、書けなくする
    dimension.regionFolder!.writeChunk(1, 0, chunkNbt(1, 0));
    rmSync(blocked);
    mkdirSync(blocked);
    assert.equal(codeOf(() => dimension.flush()), ErrorCode.Io);

    // ほかのリージョンはすべて書かれている
    for (const [chunkX] of slots.slice(1)) {
      const saved = Chunk.fromNbt(readSlot(work, chunkX, 0));
      assert.equal(saved.getBlock(0, 0, 0)!.toString(), "minecraft:dirt", `${chunkX}`);
    }

    // 書けるようにして呼び直すと、残りも書かれる
    rmdirSync(blocked);
    dimension.flush();
    assert.equal(Chunk.fromNbt(readSlot(work, 0, 0)).getBlock(0, 0, 0)!.toString(), "minecraft:dirt");
    world.close();
  });
});

// ------------------------------------------------------------------
// 次元やワールドをまたぐsave_chunk
// ------------------------------------------------------------------

/** overworldとthe_netherの(0, 0)にチャンクを置き、overworldの(0, 0, 0)だけをガラスにする */
function makeCopySource(directory: string): void {
  makeWorld(directory, []);
  const source = Chunk.fromNbt(chunkNbt(0, 0));
  source.setBlock(0, 0, 0, "minecraft:glass");
  writeChunk(directory, 0, 0, source.toNbt());

  const nether = join(directory, "dimensions", "minecraft", "the_nether", "region");
  mkdirSync(nether, { recursive: true });
  const file = RegionFile.open(join(nether, "r.0.0.mca"), RegionFileMode.ReadWrite);
  file.writeChunk(0, 0, chunkNbt(0, 0));
  file.close();
}

/** 保存されたワールドのブロックを調べる */
function assertSaved(directory: string, dimensionId: string, x: number, z: number, expected: string): void {
  using(MinecraftWorld.open(directory), (world) => {
    assertBlock(world.dimension(dimensionId)!, x, 0, z, expected);
  });
}

/** 次元を取得する順の違いを調べるための2通り */
const DIMENSION_ORDERS: string[][] = [
  ["overworld", "the_nether"],
  ["the_nether", "overworld"],
];

test("別の次元へ写したあとの編集は、編集した側だけに保存される", () => {
  // 次元を取得する順と、編集する側を入れ替えて調べる
  for (const order of DIMENSION_ORDERS) {
    // 編集する次元を入れ替える
    for (const edited of ["overworld", "the_nether"]) {
      withTempWorld((work) => {
        makeCopySource(work);

        using(openWritable(work), (world) => {
          // 指定の順に次元を取得する
          for (const id of order) {
            world.dimension(id);
          }

          const overworld = world.dimension("overworld")!;
          const nether = world.dimension("the_nether")!;
          nether.saveChunk(overworld.chunk(0, 0)!);
          world.dimension(edited)!.setBlock(1, 0, 1, "minecraft:dirt");
        });

        // 編集していない側は、写した時点の内容のまま
        for (const id of order) {
          let expected = "minecraft:stone";
          // 編集した側の次元だけ土になっている
          if (id === edited) {
            expected = "minecraft:dirt";
          }

          assertSaved(work, id, 1, 1, expected);
          assertSaved(work, id, 0, 0, "minecraft:glass");
        }
      });
    }
  }
});

test("別のワールドへ写したあとの編集は、編集した側だけに保存される", () => {
  // 閉じる順と、編集する側を入れ替えて調べる
  for (const sourceFirst of [true, false]) {
    // 編集する側を入れ替える
    for (const editSource of [true, false]) {
      withTempWorld((work) => {
        const sourceDirectory = join(work, "source");
        const targetDirectory = join(work, "target");
        makeWorld(sourceDirectory, [[0, 0]]);
        makeWorld(targetDirectory, [[0, 0]]);

        const source = openWritable(sourceDirectory);
        const target = openWritable(targetDirectory);
        const chunk = source.dimension("overworld")!.chunk(0, 0)!;
        target.dimension("overworld")!.saveChunk(chunk);

        let edited = target;
        // 写し元を編集する回
        if (editSource) {
          edited = source;
        }
        edited.dimension("overworld")!.setBlock(1, 0, 1, "minecraft:dirt");

        let order = [target, source];
        // 写し元を先に閉じる回
        if (sourceFirst) {
          order = [source, target];
        }
        // 指定の順に閉じる
        for (const world of order) {
          world.close();
        }

        let inSource = "minecraft:stone";
        let inTarget = "minecraft:dirt";
        // 写し元を編集した回は、土になる側が入れ替わる
        if (editSource) {
          inSource = "minecraft:dirt";
          inTarget = "minecraft:stone";
        }
        assertSaved(sourceDirectory, "overworld", 1, 1, inSource);
        assertSaved(targetDirectory, "overworld", 1, 1, inTarget);
      });
    }
  }
});

test("未保存の変更があるまま写すと、写し元と写し先の両方に保存される", () => {
  // 次元を取得する順を入れ替えて調べる
  for (const order of DIMENSION_ORDERS) {
    withTempWorld((work) => {
      makeCopySource(work);

      using(openWritable(work), (world) => {
        // 指定の順に次元を取得する
        for (const id of order) {
          world.dimension(id);
        }

        const overworld = world.dimension("overworld")!;
        overworld.setBlock(1, 0, 1, "minecraft:dirt");
        const chunk = overworld.chunk(0, 0)!;
        world.dimension("the_nether")!.saveChunk(chunk);

        // 写し元の次元が書くまで、変更の印は残る
        assert.equal(chunk.isModified, true);
      });

      assertSaved(work, "overworld", 1, 1, "minecraft:dirt");
      assertSaved(work, "the_nether", 1, 1, "minecraft:dirt");
    });
  }
});

test("1つの次元に書けなくても、closeはほかの次元を書き出し、呼び直せる", () => {
  withTempWorld((work) => {
    makeCopySource(work);
    writeChunk(work, 32, 0, chunkNbt(32, 0));
    const blocked = regionPath(work, 0, 0);
    const world = openWritable(work);
    // 先に取得した次元で失敗しても、後の次元が書かれることを調べる
    const overworld = world.dimension("overworld")!;
    const nether = world.dimension("the_nether")!;
    overworld.setBlock(1, 0, 1, "minecraft:dirt");
    overworld.setBlock(513, 0, 1, "minecraft:dirt");
    nether.setBlock(1, 0, 1, "minecraft:dirt");

    // overworldのr.0.0.mcaだけ書けなくする
    rmSync(blocked);
    mkdirSync(blocked);
    assert.equal(codeOf(() => world.close()), ErrorCode.Io);
    assertSaved(work, "the_nether", 1, 1, "minecraft:dirt");
    assert.equal(Chunk.fromNbt(readSlot(work, 32, 0)).getBlock(1, 0, 1)!.toString(), "minecraft:dirt");

    // ワールドも失敗した次元も、閉じた扱いにしない
    assert.equal(world.dimension("overworld"), overworld);
    assert.equal(codeOf(() => nether.chunk(0, 0)), ErrorCode.InvalidArgument);

    rmdirSync(blocked);
    world.close();
    assert.equal(codeOf(() => world.dimension("overworld")), ErrorCode.InvalidArgument);
    assertSaved(work, "overworld", 1, 1, "minecraft:dirt");
    assertSaved(work, "overworld", 0, 0, "minecraft:glass");
  });
});

test("閉じた次元は取り直すと使える", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);

    using(MinecraftWorld.open(work), (world) => {
      const first = world.dimension("overworld")!;
      assertBlock(first, 0, 0, 0, "minecraft:stone");
      first.close();

      const again = world.dimension("overworld")!;
      assert.notEqual(again, first);
      assertBlock(again, 0, 0, 0, "minecraft:stone");
    });
  });
});

// ------------------------------------------------------------------
// 書き出したNBTは元と独立している
// ------------------------------------------------------------------

test("to_nbtから作ったコンテナは元と独立している", () => {
  const original = PalettedContainer.filled(new NbtString("minecraft:air"), 4096, 4);
  original.set(0, new NbtString("minecraft:stone"));
  const copy = PalettedContainer.fromNbt(original.toNbt(), 4096, 4);

  copy.set(7, new NbtString("minecraft:stone"));
  copy.set(5, new NbtString("minecraft:dirt"));

  assert.ok(original.get(7).equals(new NbtString("minecraft:air")));
  assert.ok(original.get(5).equals(new NbtString("minecraft:air")));
});

test("コンテナのfrom_nbtとto_nbtは、パレットの要素を共有しない", () => {
  const stairs = new NbtCompound();
  stairs.setString("Name", "minecraft:oak_stairs");
  const source = new NbtCompound();
  source.set("palette", compoundList(stairs));
  const names = new NbtCompound();
  names.set("palette", stringList("minecraft:plains"));
  const blocks = PalettedContainer.fromNbt(source, 4096, 4);
  const biomes = PalettedContainer.fromNbt(names, 64, 1);

  // 渡したNBTの要素を書き換えても、コンテナは変わらない
  stairs.setString("Name", "minecraft:stone");
  (names.getList("palette").get(0) as NbtString).value = "minecraft:desert";
  assert.equal((blocks.get(0) as NbtCompound).getString("Name"), "minecraft:oak_stairs");
  assert.equal((biomes.get(0) as NbtString).value, "minecraft:plains");

  // 返したNBTの要素を書き換えても、コンテナは変わらない
  firstOf(blocks.toNbt().getList("palette")).setString("Name", "minecraft:dirt");
  (biomes.toNbt().getList("palette").get(0) as NbtString).value = "minecraft:swamp";
  assert.equal((blocks.get(0) as NbtCompound).getString("Name"), "minecraft:oak_stairs");
  assert.equal((biomes.get(0) as NbtString).value, "minecraft:plains");
});

test("from_nbtに渡した配列を書き換えてもコンテナは変わらない", () => {
  const source = PalettedContainer.filled(new NbtString("minecraft:air"), 4096, 4);
  source.set(0, new NbtString("minecraft:stone"));
  const nbt = source.toNbt();
  const container = PalettedContainer.fromNbt(nbt, 4096, 4);

  nbt.getLongArray("data")[0] = 0n;

  assert.ok(container.get(0).equals(new NbtString("minecraft:stone")));
});

test("チャンクを書き換えても読み込みに使った配列は変わらない", () => {
  const nbt = chunkNbt(0, 0);
  const blockStates = firstOf(nbt.getList("sections")).getCompound("block_states");
  blockStates.setLongArray("data", new BigInt64Array(256));
  blockStates.set("palette", stringList("minecraft:stone", "minecraft:dirt"));
  const source = blockStates.getLongArray("data");
  const chunk = Chunk.fromNbt(nbt);

  chunk.setBlock(0, 0, 0, "minecraft:dirt");

  assert.equal(chunk.getBlock(0, 0, 0)!.toString(), "minecraft:dirt");
  assert.equal(source[0], 0n);
});

test("チャンクとセクションのto_nbtは元と何も共有しない", () => {
  const nbt = chunkNbt(0, 0);
  nbt.set("block_entities", compoundList(positionEntry("minecraft:chest", 1, 2, 3)));
  const chunk = Chunk.fromNbt(nbt);
  chunk.setBlock(0, 0, 0, "minecraft:glass");

  const written = chunk.toNbt();
  written.setInt("xPos", 99);
  firstOf(written.getList("block_entities")).setInt("x", 99);
  firstOf(written.getList("sections")).getCompound("block_states").getLongArray("data")[0] = 0n;

  const section = chunk.section(0)!.toNbt();
  section.setByte("Y", 9);
  section.getCompound("block_states").getLongArray("data")[0] = 0n;

  assert.equal(chunk.x, 0);
  assert.equal(firstOf(chunk.raw.getList("block_entities")).getInt("x"), 1);
  assert.equal(chunk.section(0)!.raw.getByte("Y"), 0);
  assert.equal(chunk.getBlock(0, 0, 0)!.toString(), "minecraft:glass");

  const duplicate = Chunk.fromNbt(chunk.toNbt());
  duplicate.setBlock(1, 2, 3, "minecraft:dirt");
  assert.equal(chunk.getBlock(1, 2, 3)!.toString(), "minecraft:stone");
  assert.equal(chunk.raw.getList("block_entities").size, 1);
});

// ------------------------------------------------------------------
// level.datと次元
// ------------------------------------------------------------------

test("一つ目の構成でもData.spawnがあればそこから読む", () => {
  withTempWorld((work) => {
    const spawn = new NbtCompound();
    spawn.set("pos", new NbtIntArray(Int32Array.of(467, 4, -120)));
    spawn.setString("dimension", "minecraft:the_end");
    writeLevel(work, 4671, { spawn });

    using(MinecraftWorld.open(work), (world) => {
      assert.deepEqual(Array.from(world.level.spawnPos), [467, 4, -120]);
      assert.equal(world.level.spawnDimension, "minecraft:the_end");
    });
  });
});

/** ワールドの直下にある一時ファイルの名前 */
function temporaryFiles(directory: string): string[] {
  return readdirSync(directory).filter((name) => name.endsWith(".tmp") && name !== "level.dat.tmp");
}

/** level.datかlevel.dat_oldのLevelNameを読む */
function levelNameIn(path: string): string {
  return readFile(path).tag.getCompound("Data").getString("LevelName");
}

/** LevelNameをnameにして保存する */
function saveNamed(world: MinecraftWorld, name: string): void {
  world.level.data.setString("LevelName", name);
  world.saveLevel();
}

function writeNamedLevel(directory: string, name: string): void {
  writeLevel(directory, 5023, { LevelName: new NbtString(name) });
}

test("save_levelは一時ファイルを書いてから、level.dat_oldとlevel.datを置き換える", () => {
  withTempWorld((work) => {
    writeNamedLevel(work, "first");

    using(openWritable(work), (world) => {
      const events = recordReplacements(() => saveNamed(world, "second"));
      const renames = events.filter((event) => event.startsWith("rename "));
      assert.deepEqual(renames, ["rename level.dat_old", "rename level.dat"]);

      // 名前をすべて変えてから、ワールドのフォルダを同期する
      if (canSyncDirectory(work)) {
        assert.deepEqual(events.slice(renames.length), [`sync ${work}`]);
      }

      assert.equal(levelNameIn(join(work, "level.dat")), "second");
      assert.equal(levelNameIn(join(work, "level.dat_old")), "first");
      saveNamed(world, "third");
    });

    assert.equal(levelNameIn(join(work, "level.dat_old")), "second");
    assert.deepEqual(temporaryFiles(work), []);
  });
});

test("save_levelは書き込み禁止のlevel.datとlevel.dat_oldも、何度でも置き換える", () => {
  withTempWorld((work) => {
    writeNamedLevel(work, "first");
    const level = join(work, "level.dat");
    const backup = join(work, "level.dat_old");
    chmodSync(level, 0o444);
    const mode = statSync(level).mode & 0o777;

    using(openWritable(work), (world) => {
      saveNamed(world, "second");
      // Windowsでは書き込み禁止の属性を外して置き換える
      if (process.platform !== "win32") {
        // level.dat_oldが無ければ、level.datの権限を引き継ぐ
        assert.equal(statSync(level).mode & 0o777, mode);
        assert.equal(statSync(backup).mode & 0o777, mode);
      }

      chmodSync(backup, 0o444);
      saveNamed(world, "third");
      saveNamed(world, "fourth");
    });

    assert.equal(levelNameIn(level), "fourth");
    assert.equal(levelNameIn(backup), "third");
    // 一時ディレクトリを消せるようにする
    chmodSync(level, 0o644);
    chmodSync(backup, 0o644);
  });
});

test("save_levelはlevel.datかlevel.dat_oldがフォルダなら、何も変えずにIOになる", () => {
  // フォルダにする側と、変わらないことを確かめる側を入れ替える
  for (const [folder, kept] of [["level.dat", "level.dat_old"], ["level.dat_old", "level.dat"]]) {
    withTempWorld((work) => {
      writeNamedLevel(work, "first");

      using(openWritable(work), (world) => {
        saveNamed(world, "second");
        const other = join(work, kept);
        const before = readFileSync(other);
        // 中身が空のフォルダでも置き換えない
        rmSync(join(work, folder));
        mkdirSync(join(work, folder));

        // 一時ファイルも作らないうちに弾く
        const created: string[] = [];
        const open = fs.openSync;
        const recordingOpen: typeof fs.openSync = (path, flags, mode) => {
          // 一時ファイルを開いた順に記録する
          if (String(path).endsWith(".tmp")) {
            created.push(String(path));
          }

          return open(path, flags, mode);
        };
        withPatchedFs({ openSync: recordingOpen }, () => {
          assert.equal(codeOf(() => saveNamed(world, "third")), ErrorCode.Io, folder);
        });
        assert.deepEqual(created, []);
        assert.ok(statSync(join(work, folder)).isDirectory());
        assert.deepEqual(readFileSync(other), before);
        assert.deepEqual(temporaryFiles(work), []);
      });
    });
  }
});

test("save_levelはlevel.dat.tmpという名前のものがあっても、触らずに保存する", (context) => {
  withTempWorld((work) => {
    writeNamedLevel(work, "first");
    const temporary = join(work, "level.dat.tmp");

    using(openWritable(work), (world) => {
      mkdirSync(temporary);
      saveNamed(world, "second");
      assert.ok(statSync(temporary).isDirectory());

      rmdirSync(temporary);
      writeFileSync(temporary, "keep");
      chmodSync(temporary, 0o444);
      saveNamed(world, "third");
      assert.equal(readFileSync(temporary, "utf8"), "keep");
      chmodSync(temporary, 0o644);
      unlinkSync(temporary);

      // リンクを作れない環境では、ここから先は確かめられない
      if (!canLink(work)) {
        context.skip();
        return;
      }

      writeFileSync(join(work, "target"), "keep");
      symlinkSync(join(work, "target"), temporary, "file");
      saveNamed(world, "fourth");
      assert.ok(lstatSync(temporary).isSymbolicLink());
      assert.equal(readFileSync(join(work, "target"), "utf8"), "keep");
    });

    assert.equal(levelNameIn(join(work, "level.dat")), "fourth");
  });
});

test("save_levelはシンボリックリンクを残し、リンク先を置き換える", (context) => {
  withTempWorld((work) => {
    const body = join(work, "world");
    const real = join(work, "real");
    mkdirSync(body);
    writeNamedLevel(real, "first");
    writeFileSync(join(real, "old"), "");

    // リンクを作れない環境では確かめられない
    if (!canLink(work)) {
      context.skip();
      return;
    }

    symlinkSync(join(real, "level.dat"), join(body, "level.dat"), "file");
    symlinkSync(join(real, "old"), join(body, "level.dat_old"), "file");

    using(openWritable(body), (world) => saveNamed(world, "second"));

    assert.ok(lstatSync(join(body, "level.dat")).isSymbolicLink());
    assert.ok(lstatSync(join(body, "level.dat_old")).isSymbolicLink());
    assert.equal(levelNameIn(join(real, "level.dat")), "second");
    assert.equal(levelNameIn(join(real, "old")), "first");
  });
});

test("save_levelは最後の置き換えに失敗しても一時ファイルを残さず、後始末の失敗は元のエラーを隠さない", () => {
  withTempWorld((work) => {
    writeNamedLevel(work, "first");
    const original = readFileSync(join(work, "level.dat"));
    const rename = fs.renameSync;
    const failure = new Error("置き換えられない");
    // level.datへの名前の変更だけを失敗させる
    const failingRename: typeof fs.renameSync = (from, to) => {
      // level.datへの置き換えだけを失敗させ、level.dat_oldの置き換えは通す
      if (String(to).endsWith("level.dat")) {
        throw failure;
      }

      rename(from, to);
    };

    using(openWritable(work), (world) => {
      withPatchedFs({ renameSync: failingRename }, () => {
        assert.equal(codeOf(() => saveNamed(world, "second")), ErrorCode.Io);
      });
      assert.deepEqual(temporaryFiles(work), []);
      assert.deepEqual(readFileSync(join(work, "level.dat")), original);

      // 一時ファイルを消せなくても、置き換えの失敗を知らせる
      const failingUnlink: typeof fs.unlinkSync = () => {
        throw new Error("消せない");
      };
      withPatchedFs({ renameSync: failingRename, unlinkSync: failingUnlink }, () => {
        assert.throws(
          () => saveNamed(world, "third"),
          (error: SpringNbtError) => error.code === ErrorCode.Io && error.cause === failure,
        );
      });
    });
  });
});

test("次元はregionなどを持つフォルダを下までたどって探す", () => {
  withTempWorld((work) => {
    writeLevel(work);
    const root = join(work, "dimensions");

    for (const folder of [
      "minecraft/overworld/region", "mypack/sub/dim/region", "mypack/a/region",
      "mypack/a/b/entities", "mypack/c/poi", "mypack/d/data",
      "mypack/a/region/nested/region", "mypack/empty",
    ]) {
      mkdirSync(join(root, folder), { recursive: true });
    }

    using(MinecraftWorld.open(work), (world) => {
      assert.deepEqual(world.dimensionIds(), [
        "minecraft:overworld", "mypack:a", "mypack:a/b", "mypack:c", "mypack:d", "mypack:sub/dim",
      ]);
      assert.equal(world.dimension("mypack:sub/dim")!.directory, join(root, "mypack", "sub", "dim"));
      assert.equal(world.dimension("mypack:sub"), undefined);
      assert.equal(world.dimension("mypack:empty"), undefined);
      assert.equal(world.dimension("mypack:a/region/nested"), undefined);
      assert.equal(world.dimension("minecraft:the_nether"), undefined);
    });
  });
});

/** シンボリックリンクを作れる環境か */
function canLink(directory: string): boolean {
  const probe = join(directory, "link-probe");

  try {
    symlinkSync(directory, probe, "dir");
  } catch {
    return false;
  }

  unlinkSync(probe);
  return true;
}

test("上の階層を指すリンクはたどらない", (context) => {
  withTempWorld((work) => {
    // リンクを作れない環境では確かめられない
    if (!canLink(work)) {
      context.skip();
      return;
    }

    const body = join(work, "world");
    mkdirSync(body);
    writeLevel(body);
    const space = join(body, "dimensions", "mypack");
    mkdirSync(join(space, "a", "region"), { recursive: true });
    symlinkSync(space, join(space, "a", "back"), "dir");

    // ワールドを開くパスとリンク先の綴りが違っても、同じフォルダとみなす
    const alias = join(work, "alias");
    symlinkSync(body, alias, "dir");

    // dimensions/より上を指すリンクもたどらない
    symlinkSync(body, join(space, "world-link"), "dir");
    symlinkSync(work, join(space, "parent-link"), "dir");
    symlinkSync(join(body, "dimensions"), join(body, "dimensions", "self"), "dir");

    // たどると次元に見えるフォルダを、上の階層に置く
    mkdirSync(join(body, "backup", "region"), { recursive: true });
    mkdirSync(join(work, "neighbour", "region"), { recursive: true });

    // 上を指さないリンクは列挙でもたどる
    symlinkSync(join(space, "a"), join(space, "same"), "dir");

    using(MinecraftWorld.open(alias), (world) => {
      assert.deepEqual(world.dimensionIds(), ["mypack:a", "mypack:same"]);

      // 列挙で返すIDは開ける
      for (const id of world.dimensionIds()) {
        assert.ok(world.dimension(id) !== undefined, id);
      }

      // 列挙でたどらないリンクを通るIDは開けない
      for (const id of [
        "mypack:a/back/a", "mypack:same/back/a", "mypack:world-link/backup",
        "mypack:parent-link/neighbour", "self:mypack/a",
      ]) {
        assert.equal(world.dimension(id), undefined, id);
      }
    });
  });
});

test("大文字小文字だけを変えて上の階層を指すリンクもたどらない", (context) => {
  withTempWorld((work) => {
    const body = join(work, "world");
    const space = join(body, "dimensions", "ns");
    mkdirSync(join(space, "real", "region"), { recursive: true });
    mkdirSync(join(space, "a", "b", "region"), { recursive: true });
    writeLevel(body);

    // 大文字小文字を区別するファイルシステムでは、綴りを変えたリンクは別の場所を指す
    if (!existsSync(join(body, "dimensions", "NS")) || !canLink(work)) {
      context.skip();
      return;
    }

    symlinkSync(join("..", "NS"), join(space, "loop"), "dir");
    symlinkSync(join("..", "..", "DIMENSIONS"), join(space, "up"), "dir");
    symlinkSync(join("..", "..", "..", "WORLD"), join(space, "world-link"), "dir");

    using(MinecraftWorld.open(body), (world) => {
      assert.deepEqual(world.dimensionIds(), ["ns:a/b", "ns:real"]);

      // 一覧に出ないリンクを通るIDは開けない
      for (const id of ["ns:loop/real", "ns:up/ns/real", "ns:world-link/dimensions/ns/real"]) {
        assert.equal(world.dimension(id), undefined, id);
      }
    });
  });
});

test("次元は、一覧と同じ書き方のIDだけで開ける", () => {
  withTempWorld((work) => {
    writeLevel(work);
    mkdirSync(join(work, "dimensions", "mypack", "a", "region"), { recursive: true });

    using(MinecraftWorld.open(work), (world) => {
      // 大文字小文字を区別しないファイルシステムでも、違う書き方は開けない
      for (const id of ["MyPack:a", "mypack:A", "mypack:a/", "mypack:./a", "mypack:a/../a"]) {
        assert.equal(world.dimension(id), undefined, id);
      }

      assert.ok(world.dimension("mypack:a") !== undefined);
    });
  });
});

test("空の部分や.や..を含むIDは、フォルダを調べる前に無いものとする", () => {
  withTempWorld((work) => {
    writeLevel(work);
    mkdirSync(join(work, "dimensions", "mypack", "a", "region"), { recursive: true });

    using(MinecraftWorld.open(work), (world) => {
      const calls: string[] = [];
      const stat = fs.statSync;
      const readdir = fs.readdirSync;
      const found: unknown[] = [];

      withPatchedFs(
        {
          statSync: ((...args: Parameters<typeof fs.statSync>) => {
            calls.push(`stat ${String(args[0])}`);
            return stat(...args);
          }) as typeof fs.statSync,
          readdirSync: ((...args: Parameters<typeof fs.readdirSync>) => {
            calls.push(`readdir ${String(args[0])}`);
            return readdir(...args);
          }) as typeof fs.readdirSync,
        },
        () => {
          // どの形も一覧に出ないので、調べるまでもない
          for (const id of [
            "mypack:..", "mypack:.", "mypack:a/..", "mypack:./a", "mypack:a//a", "mypack:a/", "mypack:/a",
            "mypack:", "..:a", ".:a", ":a", "my/pack:a", "",
          ]) {
            found.push(world.dimension(id));
          }
        },
      );

      assert.deepEqual(found, new Array(13).fill(undefined));
      assert.deepEqual(calls, []);
    });
  });
});

test("名前空間にコロンを含むフォルダは、次元として返さない", (context) => {
  withTempWorld((work) => {
    writeLevel(work);

    // Windowsはコロンを含むフォルダを作れない
    try {
      mkdirSync(join(work, "dimensions", "a:b", "c", "region"), { recursive: true });
    } catch {
      context.skip();
      return;
    }

    using(MinecraftWorld.open(work), (world) => {
      assert.deepEqual(world.dimensionIds(), []);
    });
  });
});

/** ディレクトリの中身を一覧できるか */
function canList(directory: string): boolean {
  try {
    readdirSync(join(directory, "."));
    return true;
  } catch {
    return false;
  }
}

test("権限が無くて調べられないフォルダは、無いとみなさずIOになる", (context) => {
  withTempWorld((work) => {
    writeLevel(work);
    const space = join(work, "dimensions", "mypack");

    // 開いてから調べられなくする次元と、開く前に調べられなくする次元
    for (const name of ["a", "b"]) {
      mkdirSync(join(space, name, "region"), { recursive: true });
      mkdirSync(join(space, name, "data", "minecraft"), { recursive: true });
    }

    mkdirSync(join(work, "players", "data"), { recursive: true });
    mkdirSync(join(work, "data", "minecraft"), { recursive: true });

    using(MinecraftWorld.open(work), (world) => {
      const opened = world.dimension("mypack:a")!;
      const locked = [join(space, "a"), join(space, "b"), join(work, "players"), join(work, "data")];

      try {
        // 権限による制限が効かない環境では確かめられない
        for (const directory of locked) {
          // 制限が効かなければ、このテストは飛ばす
          if (!restrict(directory, 0o000, () => !canList(directory))) {
            context.skip();
            return;
          }
        }

        const actions: (() => unknown)[] = [
          () => opened.chunk(0, 0),
          () => opened.chunkPositions(),
          () => opened.regionFolder,
          () => opened.dataFile("raids"),
          () => world.dimension("mypack:b"),
          () => world.dimensionIds(),
          () => world.player("a"),
          () => world.playerIds(),
          () => world.dataFile("weather"),
        ];

        // どの呼び出しもIOになる
        for (const [index, action] of actions.entries()) {
          assert.equal(codeOf(action), ErrorCode.Io, `${index}`);
        }
      } finally {
        // 片付けられるように権限を戻す
        for (const directory of locked) {
          chmodSync(directory, 0o755);
        }
      }
    });
  });
});

test("player_idsは小文字のdatで終わる通常のファイルだけを返す", () => {
  withTempWorld((work) => {
    writeLevel(work);
    const players = join(work, "players", "data");
    mkdirSync(players, { recursive: true });
    const player = new NbtCompound();
    player.setInt("Health", 20);
    writeFile(join(players, "a.dat"), new NamedTag("", player));
    writeFile(join(players, "x.DAT"), new NamedTag("", player));
    mkdirSync(join(players, "dir.dat"));

    using(MinecraftWorld.open(work), (world) => {
      assert.deepEqual(world.playerIds(), ["a"]);
      assert.equal(world.player("dir"), undefined);
    });
  });
});

test("regionやプレイヤーのフォルダが通常のファイルなら、無いものとする", () => {
  withTempWorld((work) => {
    writeLevel(work);
    const overworld = join(work, "dimensions", "minecraft", "overworld");
    mkdirSync(join(overworld, "data"), { recursive: true });

    // フォルダの場所に通常のファイルを置く
    for (const name of ["region", "entities", "poi"]) {
      writeFileSync(join(overworld, name), "x");
    }

    mkdirSync(join(work, "players"));
    writeFileSync(join(work, "players", "data"), "x");

    using(MinecraftWorld.open(work), (world) => {
      const dimension = world.dimension("overworld")!;
      assert.equal(dimension.regionFolder, undefined);
      assert.equal(dimension.entityFolder, undefined);
      assert.equal(dimension.poiFolder, undefined);
      assert.equal(dimension.chunk(0, 0), undefined);
      assert.deepEqual(dimension.chunkPositions(), []);
      assert.deepEqual(world.playerIds(), []);
      assert.equal(world.player("a"), undefined);
    });

    // 書き込みで開いたときは、フォルダを作れないのでIOのまま
    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;
      assert.equal(codeOf(() => dimension.regionFolder), ErrorCode.Io);
      assert.deepEqual(world.playerIds(), []);
    });
  });
});

test("リンク先の無いリンクは通常のファイルとみなさない", () => {
  withTempWorld((work) => {
    writeLevel(work);
    const players = join(work, "players", "data");
    mkdirSync(players, { recursive: true });
    const data = join(work, "data", "minecraft");
    mkdirSync(data, { recursive: true });
    const player = new NbtCompound();
    player.setInt("Health", 20);
    writeFile(join(players, "a.dat"), new NamedTag("", player));
    symlinkSync(join(players, "a.dat"), join(players, "link.dat"), "file");
    symlinkSync(join(players, "nowhere"), join(players, "gone.dat"), "file");
    symlinkSync(players, join(players, "folder.dat"), "dir");
    symlinkSync(join(data, "nowhere"), join(data, "gone.dat"), "file");

    using(MinecraftWorld.open(work), (world) => {
      assert.deepEqual(world.playerIds(), ["a", "link"]);
      assert.equal(world.player("link")!.getInt("Health"), 20);
      assert.equal(world.player("gone"), undefined);
      assert.equal(world.player("folder"), undefined);
      assert.equal(world.dataFile("gone"), undefined);
    });
  });
});

test("level.datが通常のファイルでなければ、開くときにIOになる", (context) => {
  withTempWorld((work) => {
    writeLevel(work);
    const level = join(work, "level.dat");

    /** 読み取り専用と読み書きの両方で開けないことを確かめる */
    const assertRejected = (label: string) => {
      // 開き方によらず同じ結果になる
      for (const writable of [false, true]) {
        assert.equal(codeOf(() => MinecraftWorld.open(work, { writable })), ErrorCode.Io, `${label} ${writable}`);
      }
    };

    rmSync(level);
    mkdirSync(level);
    assertRejected("フォルダ");
    rmdirSync(level);

    const fifo = join(work, "pipe");

    // FIFOとリンクを作れない環境では、フォルダの場合だけを確かめる
    if (!makeFifo(fifo) || !canLink(work)) {
      context.skip();
      return;
    }

    symlinkSync(fifo, level, "file");
    withFifoRelease(fifo, () => assertRejected("FIFOへのリンク"));
    unlinkSync(level);
    symlinkSync("/dev/null", level, "file");
    assertRejected("デバイスへのリンク");
    unlinkSync(level);
    assert.ok(makeFifo(level));
    withFifoRelease(level, () => assertRejected("FIFO"));
  });
});

test("開いたあとでlevel.datがFIFOになっても、save_levelは止まらずに保存する", (context) => {
  withTempWorld((work) => {
    writeLevel(work);
    const level = join(work, "level.dat");

    using(openWritable(work), (world) => {
      unlinkSync(level);

      // FIFOを作れない環境では確かめられない
      if (!makeFifo(level)) {
        context.skip();
        return;
      }

      withFifoRelease(level, () => world.saveLevel());
    });

    // FIFOの中身は退避しないので、level.dat_oldは作らない
    if (existsSync(level)) {
      assert.ok(statSync(level).isFile());
      assert.ok(!existsSync(`${level}_old`));
    }
  });
});

test("閉じたワールドの呼び出しはINVALID_ARGUMENT", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);
    const world = openWritable(work);
    const dimension = world.dimension("overworld")!;
    world.close();

    const actions: (() => unknown)[] = [
      () => world.playerIds(),
      () => world.player("a"),
      () => world.dimensionIds(),
      () => world.dataFile("weather"),
      () => world.dimension("overworld"),
      () => world.saveLevel(),
      () => dimension.dataFile("raids"),
      () => dimension.chunk(0, 0),
    ];

    for (const action of actions) {
      assert.equal(codeOf(action), ErrorCode.InvalidArgument);
    }
  });
});

// ------------------------------------------------------------------
// ビット幅と寛容な読み方
// ------------------------------------------------------------------

test("ビット幅が1から31の外ならINVALID_ARGUMENT", () => {
  const container = new NbtCompound();
  container.set("palette", stringList("minecraft:air"));
  const actions: (() => unknown)[] = [
    () => BitStorage.create(0, 16),
    () => BitStorage.create(32, 16),
    () => BitStorage.fromLongs(new BigInt64Array(0), 0, 16),
    () => BitStorage.fromLongs(new BigInt64Array(0), 65, 16),
    () => BitStorage.fromLongs(new BigInt64Array(16), 32, 16),
    () => PalettedContainer.fromNbt(container, 64, 0),
    () => PalettedContainer.fromNbt(container, 64, 32),
    () => PalettedContainer.filled(new NbtString("minecraft:air"), 64, 0),
    () => PalettedContainer.filled(new NbtString("minecraft:air"), 64, 32),
  ];

  for (const action of actions) {
    assert.equal(codeOf(action), ErrorCode.InvalidArgument);
  }
});

test("ビット幅が整数でなければINVALID_ARGUMENT", () => {
  const container = new NbtCompound();
  container.set("palette", stringList("minecraft:air"));
  const air = new NbtString("minecraft:air");
  const storage = BitStorage.create(4, 16);

  // 型の合わない値は、型を偽って渡す
  for (const bad of [true, 4.5, "4", null, undefined] as unknown[]) {
    const bits = bad as number;
    const actions: (() => unknown)[] = [
      () => BitStorage.create(bits, 16),
      () => BitStorage.fromLongs(new BigInt64Array(1), bits, 16),
      () => BitStorage.fromLongs(new BigInt64Array(1), bits, 16, true),
      () => BitStorage.longCount(bits, 16),
      () => storage.resize(bits),
      () => PalettedContainer.filled(air, 16, bits),
      () => PalettedContainer.fromNbt(container, 16, bits),
    ];

    // 失敗した呼び出しが分かるように番号を付ける
    for (const [index, action] of actions.entries()) {
      assert.equal(codeOf(action), ErrorCode.InvalidArgument, `${String(bad)} ${index}`);
    }
  }
});

test("longCountはビット幅と要素数を確かめる", () => {
  const actions: (() => unknown)[] = [
    () => BitStorage.longCount(0, 4096),
    () => BitStorage.longCount(32, 4096),
    () => BitStorage.longCount(1.5, 4096),
    () => BitStorage.longCount(Number.NaN, 4096),
    () => BitStorage.longCount(4, -1),
    () => BitStorage.longCount(4, 1.5),
    () => BitStorage.longCount(4, Number.NaN),
    () => BitStorage.longCount(4, Number.POSITIVE_INFINITY),
    () => BitStorage.longCount(4, Number.MAX_SAFE_INTEGER + 1),
    () => BitStorage.longCount(4, 2 ** 31),
    () => BitStorage.longCount(4, Number.MAX_SAFE_INTEGER),
    () => BitStorage.create(4, -1),
    () => BitStorage.fromLongs(new BigInt64Array(0), 4, -1),
    () => BitStorage.fromLongs(new BigInt64Array(1), 4, 1.5, true),
  ];

  // どの呼び出しもINVALID_ARGUMENTになる
  for (const action of actions) {
    assert.equal(codeOf(action), ErrorCode.InvalidArgument);
  }

  assert.equal(BitStorage.longCount(4, 4096), 256);
  assert.equal(BitStorage.longCount(5, 4096), 342);
  assert.equal(BitStorage.longCount(31, 0), 0);
  assert.equal(BitStorage.longCount(1, INT_MAX), 33554432);
  assert.equal(BitStorage.longCount(31, INT_MAX), 1073741824);
});

test("要素数が0から2147483647の外ならINVALID_ARGUMENT", () => {
  const air = new NbtString("minecraft:air");
  const single = new NbtCompound();
  single.set("palette", stringList("minecraft:air"));
  const empty = new NbtCompound();
  const actions: (() => unknown)[] = [];

  // 負の数、整数でない数、上限を超える数を、要素数を受け取る入口に渡す
  for (const count of [-1, 1.5, Number.NaN, Number.POSITIVE_INFINITY, 2 ** 31, 2 ** 50]) {
    actions.push(
      () => BitStorage.create(4, count),
      () => BitStorage.fromLongs(new BigInt64Array(0), 4, count),
      () => BitStorage.fromLongs(new BigInt64Array(0), 4, count, true),
      () => BitStorage.longCount(4, count),
      () => PalettedContainer.filled(air, count, 4),
      () => PalettedContainer.fromNbt(single, count, 4),
      () => PalettedContainer.fromNbt(empty, count, 4),
    );
  }

  // 失敗した呼び出しが分かるように番号を付ける
  for (const [index, action] of actions.entries()) {
    assert.equal(codeOf(action), ErrorCode.InvalidArgument, `${index}`);
  }

  // 範囲の中なら、記憶域を持たないコンテナは大きさを問わず作れる
  assert.equal(PalettedContainer.filled(air, INT_MAX, 4).entryCount, INT_MAX);
  assert.equal(PalettedContainer.fromNbt(single, 0, 4).entryCount, 0);
});

/** 記憶域の配列を確保できない環境を作って処理を実行する */
function withoutAllocation(action: () => void): void {
  const original = globalThis.BigInt64Array;

  // 確保に失敗する環境を作り、大きなメモリは実際には確保しない
  globalThis.BigInt64Array = class extends original {
    constructor(length: number) {
      super(0);
      throw new RangeError(`Array buffer allocation failed: ${length}`);
    }
  } as unknown as BigInt64ArrayConstructor;
  // sliceは親の型から受け継いでいるので、この型にだけ上書きして、あとで消す
  Object.defineProperty(original.prototype, "slice", {
    configurable: true,
    value: () => {
      throw new RangeError("Array buffer allocation failed");
    },
  });

  try {
    action();
  } finally {
    globalThis.BigInt64Array = original;
    delete (original.prototype as { slice?: unknown }).slice;
  }
}

test("記憶域のメモリを確保できなければINVALID_ARGUMENT", () => {
  const single = PalettedContainer.filled(new NbtString("minecraft:air"), 16, 4);
  const nbt = new NbtCompound();
  nbt.set("palette", stringList("minecraft:air", "minecraft:stone"));
  nbt.setLongArray("data", new BigInt64Array(1));
  const storage = BitStorage.fromLongs(new BigInt64Array(1), 4, 16);

  withoutAllocation(() => {
    const actions: (() => unknown)[] = [
      () => BitStorage.create(4, 16),
      () => storage.resize(5),
      () => single.set(0, new NbtString("minecraft:stone")),
      () => PalettedContainer.fromNbt(nbt, 16, 4),
    ];

    // 失敗した呼び出しが分かるように番号を付ける
    for (const [index, action] of actions.entries()) {
      assert.equal(codeOf(action), ErrorCode.InvalidArgument, `${index}`);
    }
  });
});

test("setで記憶域を確保できなければ、足した要素を取り除いて呼ぶ前のままにする", () => {
  const air = new NbtString("minecraft:air");
  const stone = new NbtString("minecraft:stone");
  const dirt = new NbtString("minecraft:dirt");

  // 記憶域を新しく作る場合
  const single = PalettedContainer.filled(air, 16, 1);
  // 記憶域の幅を広げる場合
  const widening = PalettedContainer.filled(air, 16, 1);
  widening.set(1, stone);
  // 共有している配列を複製する場合
  const sharing = PalettedContainer.filled(air, 16, 4);
  sharing.set(1, stone);

  const cases = [single, widening, sharing].map((container) => {
    container.clearModified();
    return { container, before: container.toNbt(), size: container.palette.length, bits: container.bitsPerEntry };
  });
  sharing.toNbtShared();

  withoutAllocation(() => {
    // どの場合も、確保できなければ書き込めない
    for (const { container } of cases) {
      assert.equal(codeOf(() => container.set(2, dirt)), ErrorCode.InvalidArgument);
    }
  });

  // 失敗した呼び出しが分かるように番号を付ける
  for (const [index, { container, before, size, bits }] of cases.entries()) {
    assert.equal(container.palette.length, size, `${index}`);
    assert.equal(container.bitsPerEntry, bits, `${index}`);
    assert.equal(container.isModified, false, `${index}`);
    assert.ok(container.toNbt().equals(before), `${index}`);

    // 確保できるようになれば、同じ呼び出しが成功する
    container.set(2, dirt);
    assert.equal(container.palette.length, size + 1, `${index}`);
    assert.ok(container.get(2).equals(dirt), `${index}`);
  }
});

test("整数でない添字と値、確保できない要素数はINVALID_ARGUMENT", () => {
  const storage = BitStorage.create(4, 16);
  const single = PalettedContainer.filled(new NbtString("minecraft:air"), 16, 4);
  const mixed = PalettedContainer.filled(new NbtString("minecraft:air"), 16, 4);
  mixed.set(1, new NbtString("minecraft:stone"));
  const actions: (() => unknown)[] = [
    () => storage.get(0.5),
    () => storage.get(Number.NaN),
    () => storage.set(1.5, 1),
    () => storage.set(Number.NaN, 1),
    () => storage.set(0, 1.5),
    () => storage.set(0, Number.NaN),
    () => single.get(0.5),
    () => single.get(Number.NaN),
    () => mixed.get(Number.NaN),
    () => mixed.set(0.5, new NbtString("minecraft:stone")),
    () => mutf8.decode(Uint8Array.of(65), 5, 1),
    () => mutf8.decode(Uint8Array.of(65), -1, 1),
    () => mutf8.decode(Uint8Array.of(65), 0.5, 1),
    () => mutf8.decode(Uint8Array.of(65), 0, -1),
    () => mutf8.decode(Uint8Array.of(65), 0, 2 ** 31),
    () => mutf8.decode(Uint8Array.of(65), 2),
  ];

  // 失敗した呼び出しが分かるように番号を付ける
  for (const [index, action] of actions.entries()) {
    assert.equal(codeOf(action), ErrorCode.InvalidArgument, `${index}`);
  }

  assert.equal(mutf8.decode(Uint8Array.of(65, 66), 1, 1), "B");
  assert.equal(mutf8.decode(Uint8Array.of(65), 1), "");
});

test("ceilLog2は32ビットを超える数でも求まる", () => {
  const counts = [0, 1, 2, 3, 4, 5, 2 ** 31, 2 ** 31 + 1, 2 ** 32 + 1, Number.NaN];
  assert.deepEqual(counts.map((count) => ceilLog2(count)), [0, 0, 1, 2, 2, 3, 31, 32, 33, 0]);
});

test("幅31を読み書きできる", () => {
  const storage = BitStorage.create(31, 4);
  storage.set(0, INT_MAX);
  storage.set(1, 1);
  storage.set(3, INT_MAX - 1);

  const reread = BitStorage.fromLongs(storage.toLongs(), 31, 4);

  assert.deepEqual([0, 1, 2, 3].map((index) => reread.get(index)), [INT_MAX, 1, 0, INT_MAX - 1]);
});

test("寛容モードは長さの合わないdataを本来の幅へ詰め直す", () => {
  const storage = BitStorage.create(5, 4096);
  storage.set(7, 1);
  const nbt = new NbtCompound();
  nbt.setLongArray("data", storage.toLongs());
  nbt.set("palette", stringList("minecraft:air", "minecraft:stone"));

  const container = PalettedContainer.fromNbt(nbt, 4096, 4, true);
  assert.equal(container.bitsPerEntry, 4);
  assert.ok(container.get(7).equals(new NbtString("minecraft:stone")));
  container.set(0, new NbtString("minecraft:stone"));
  const written = container.toNbt();

  assert.equal(written.getLongArray("data").length, 256);
  const reread = PalettedContainer.fromNbt(written, 4096, 4);
  assert.ok(reread.get(0).equals(new NbtString("minecraft:stone")));
  assert.ok(reread.get(7).equals(new NbtString("minecraft:stone")));
  assert.ok(reread.get(8).equals(new NbtString("minecraft:air")));
});

for (const [bits, indexOne, expected] of [
  [4, 2, "minecraft:forest"],
  [3, 1, "minecraft:desert"],
] as const) {
  test(`寛容モードは添字がパレットに収まる幅を選ぶ: ${bits}bit`, () => {
    const storage = BitStorage.create(bits, 64);
    storage.set(1, indexOne);
    const nbt = new NbtCompound();
    nbt.setLongArray("data", storage.toLongs());
    nbt.set("palette", stringList(
      "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"));

    const container = PalettedContainer.fromNbt(nbt, 64, 1, true);

    assert.equal(container.bitsPerEntry, 2);
    assert.ok(container.get(0).equals(new NbtString("minecraft:plains")));
    assert.ok(container.get(1).equals(new NbtString(expected)));
  });
}

test("寛容モードは、合う幅が2つあっても中身が同じなら読む", () => {
  // 64エントリで4個の長さに合う幅は3と4
  const zeros = new BigInt64Array(4);
  const storage = BitStorage.fromLongs(zeros, 2, 64, true);
  assert.equal(storage.bitsPerEntry, 3);
  assert.equal(storage.get(63), 0);
  const first = BitStorage.fromLongs(BigInt64Array.of(5n, 0n, 0n, 0n), 2, 64, true);
  assert.deepEqual([first.bitsPerEntry, first.get(0), first.get(1)], [3, 5, 0]);

  const nbt = new NbtCompound();
  nbt.setLongArray("data", new BigInt64Array(4));
  nbt.set("palette", stringList(
    "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"));
  const container = PalettedContainer.fromNbt(nbt, 64, 1, true);
  assert.equal(container.bitsPerEntry, 2);
  assert.ok(container.get(63).equals(new NbtString("minecraft:plains")));

  // 長さが指定の幅と合っていれば、その幅で読む
  assert.equal(BitStorage.fromLongs(new BigInt64Array(4), 4, 64, true).bitsPerEntry, 4);
});

test("寛容モードで幅によって中身が変わればMALFORMED_DATA", () => {
  // 2個目の値の最下位ビットは、幅3なら21番目、幅4なら16番目のエントリ
  const data = BigInt64Array.of(0n, 1n, 0n, 0n);
  assert.equal(codeOf(() => BitStorage.fromLongs(data, 2, 64, true)), ErrorCode.MalformedData);

  const nbt = new NbtCompound();
  nbt.setLongArray("data", data);
  nbt.set("palette", stringList(
    "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"));
  assert.equal(codeOf(() => PalettedContainer.fromNbt(nbt, 64, 1, true)), ErrorCode.MalformedData);

  // 長さに合う幅が無い場合も読めない
  assert.equal(codeOf(() => BitStorage.fromLongs(new BigInt64Array(3), 2, 64, true)),
    ErrorCode.MalformedData);
});

/** パレットの要素に使う、idだけを持つCompoundを作る */
function idEntry(id: string): NbtCompound {
  const entry = new NbtCompound();
  entry.setString("id", id);
  return entry;
}

test("filled、set、fillに渡したタグをあとで書き換えても、コンテナは変わらない", () => {
  const first = idEntry("minecraft:stone");
  const container = PalettedContainer.filled(first, 16, 4);
  first.setString("id", "minecraft:a");
  assert.equal((container.get(0) as NbtCompound).getString("id"), "minecraft:stone");

  const second = idEntry("minecraft:dirt");
  container.set(1, second);
  second.setString("id", "minecraft:b");
  assert.equal((container.get(1) as NbtCompound).getString("id"), "minecraft:dirt");

  const third = idEntry("minecraft:sand");
  container.fill(third);
  third.setString("id", "minecraft:c");
  assert.equal((container.get(0) as NbtCompound).getString("id"), "minecraft:sand");
  assert.equal(container.palette.length, 1);
});

test("パレットにある値のsetとfillは、持っている要素をそのまま使う", () => {
  const container = PalettedContainer.filled(idEntry("minecraft:stone"), 16, 4);
  container.set(1, idEntry("minecraft:dirt"));
  const [stone, dirt] = container.palette;

  // getとpaletteが返すのは、コンテナが持つタグそのもの
  assert.equal(container.get(0), stone);
  assert.equal(container.get(1), dirt);

  container.set(2, idEntry("minecraft:dirt"));
  assert.equal(container.get(2), dirt);
  assert.equal(container.palette.length, 2);

  container.fill(idEntry("minecraft:dirt"));
  assert.equal(container.palette[0], dirt);
  assert.equal(container.palette.length, 1);
});

test("set_blockとset_biomeは、作ったタグを複製しないで持つ", () => {
  const chunk = Chunk.fromNbt(chunkNbt(0, 0), { onVersionMismatch: VersionMismatchAction.Ignore });
  const copies: string[] = [];
  const stringCopy = NbtString.prototype.copy;
  const compoundCopy = NbtCompound.prototype.copy;
  NbtString.prototype.copy = function (this: NbtString) {
    copies.push(this.value);
    return stringCopy.call(this);
  };
  NbtCompound.prototype.copy = function (this: NbtCompound) {
    copies.push("compound");
    return compoundCopy.call(this);
  };

  try {
    chunk.setBlock(0, 0, 0, "minecraft:dirt");
    chunk.setBlock(1, 0, 0, "minecraft:oak_stairs[facing=north]");
    chunk.setBlock(2, 0, 0, "minecraft:dirt");
    chunk.setBiome(0, 0, 0, "minecraft:desert");
  } finally {
    NbtString.prototype.copy = stringCopy;
    NbtCompound.prototype.copy = compoundCopy;
  }

  assert.deepEqual(copies, []);
  assert.equal(chunk.getBlock(1, 0, 0)!.toString(), "minecraft:oak_stairs[facing=north]");
  assert.equal(chunk.getBiome(0, 0, 0), "minecraft:desert");
});

test("パレットの要素はタグの等値で比べる", () => {
  const first = new NbtList(TagType.Int);
  first.add(new NbtInt(1));
  const second = new NbtList(TagType.Int);
  second.add(new NbtInt(2));
  const left = new NbtCompound();
  left.setIntArray("k", Int32Array.of(1));
  const right = new NbtCompound();
  right.setIntArray("k", Int32Array.of(2));
  const pairs: [NbtTag, NbtTag][] = [
    [first, second],
    [new NbtFloat(0), new NbtFloat(-0)],
    [left, right],
  ];

  for (const [before, after] of pairs) {
    const container = PalettedContainer.filled(before, 64, 1);
    container.set(0, after);

    assert.equal(container.palette.length, 2);
    assert.ok(container.get(0).equals(after));
    assert.ok(container.get(1).equals(before));
  }
});

// ------------------------------------------------------------------
// 座標の限界
// ------------------------------------------------------------------

test("長さと体積は32bitを超える", () => {
  const box = Cuboid.of(INT_MIN, 0, 0, INT_MAX, 0, 0);

  assert.equal(box.sizeX, 4294967296);
  assert.equal(box.volume, 4294967296);
});

test("体積が64bitに収まらなければINVALID_ARGUMENT", () => {
  const square = Cuboid.of(0, 0, 0, INT_MAX, INT_MAX, 0);
  const tooLarge = Cuboid.of(0, INT_MIN, 0, INT_MAX, INT_MAX, 0);
  const whole = Cuboid.of(INT_MIN, INT_MIN, INT_MIN, INT_MAX, INT_MAX, INT_MAX);

  assert.equal(square.volume, 4611686018427387904);
  assert.equal(codeOf(() => tooLarge.volume), ErrorCode.InvalidArgument);
  assert.equal(codeOf(() => whole.volume), ErrorCode.InvalidArgument);
});

test("positionsは座標の上限で終わる", () => {
  const box = Cuboid.of(INT_MAX - 1, INT_MAX, INT_MAX, INT_MAX, INT_MAX, INT_MAX);
  const found: number[] = [];

  for (const position of box.positions()) {
    found.push(position.x);

    // 終わらない場合に備えて打ち切る
    if (found.length > 4) {
      break;
    }
  }

  assert.deepEqual(found, [INT_MAX - 1, INT_MAX]);
});

test("i32に収まる整数でない座標はINVALID_ARGUMENT", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);

    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;
      const chunk = dimension.chunk(0, 0)!;
      const actions: (() => unknown)[] = [];

      // 小数、非数、i32の外の値を、各軸に入れる
      for (const bad of [-0.5, Number.NaN, 2 ** 32 + 3, -(2 ** 31) - 1]) {
        actions.push(
          () => dimension.getBlock(bad, 0, 0),
          () => dimension.getBlock(0, bad, 0),
          () => dimension.setBlock(0, 0, bad, "minecraft:dirt"),
          () => dimension.getBiome(bad, 0, 0),
          () => dimension.setBiome(0, bad, 0, "minecraft:desert"),
          () => dimension.chunk(bad, 0),
          () => chunk.getBlock(0, bad, 0),
          () => chunk.setBlock(0, bad, 0, "minecraft:dirt"),
          () => chunk.getBiome(0, bad, 0),
          () => chunk.setBiome(0, bad, 0, "minecraft:desert"),
          () => chunk.getBiomeId(0, bad, 0),
          () => chunk.setBiomeId(0, bad, 0, 1),
          () => chunk.section(bad),
          () => blockIndex(bad, 0, 0),
          () => biomeIndex(0, bad, 0),
          () => new BlockPos(bad, 0, 0),
          () => new BlockPos(0, 0, 0).offset(0, bad, 0),
          () => Cuboid.of(0, 0, 0, 0, 0, bad),
          () => Cuboid.of(0, 0, 0, 1, 1, 1).contains(bad, 0, 0),
        );
      }

      for (const action of actions) {
        assert.equal(codeOf(action), ErrorCode.InvalidArgument, action.toString());
      }

      assert.equal(chunk.isModified, false);
    });
  });
});
