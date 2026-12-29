/**
 * ワールドとチャンクの、データを失わないための振る舞い
 *
 * 他言語版と同じ検証項目を持つ
 */

import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync } from "node:fs";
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
  writeFile,
} from "../src/nbt/index.js";
import { RegionFile, RegionFileMode } from "../src/anvil/index.js";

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

function blockNames(chunk: Chunk, key: string): string[] {
  return [...chunk.raw.getList(key)].map((entry) => (entry as NbtCompound).getString("id"));
}

// ------------------------------------------------------------------
// ブロックを置き換えたときの付随データ
// ------------------------------------------------------------------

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

test("save_chunkは書いたチャンクをキャッシュに置く", () => {
  withTempWorld((work) => {
    makeWorld(work, [[0, 0]]);

    using(openWritable(work), (world) => {
      const dimension = world.dimension("overworld")!;
      assertBlock(dimension, 1, 0, 1, "minecraft:stone");
      const other = Chunk.fromNbt(dimension.regionFolder!.readChunk(0, 0)!);
      other.setBlock(1, 0, 1, "minecraft:dirt");

      dimension.saveChunk(other);

      assert.equal(other.isModified, false);
      assert.equal(dimension.chunk(0, 0), other);
      assertBlock(dimension, 1, 0, 1, "minecraft:dirt");
      dimension.setBlock(2, 0, 2, "minecraft:glass");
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
      chunk.raw.setInt("xPos", 5);
      dimension.saveChunk(chunk);

      assert.equal(dimension.chunk(5, 0), chunk);
      // 元の位置はディスクから読み直す
      assert.notEqual(dimension.chunk(0, 0), chunk);
      chunk.setBlock(1, 0, 1, "minecraft:dirt");
    });

    assert.ok(readSlot(work, 0, 0).equals(untouched));
    const saved = Chunk.fromNbt(readSlot(work, 5, 0));
    assert.equal(saved.x, 5);
    assert.equal(saved.getBlock(1, 0, 1)!.toString(), "minecraft:dirt");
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

test("上の階層を指すリンクはたどらない", () => {
  withTempWorld((work) => {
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

    using(MinecraftWorld.open(alias), (world) => {
      assert.deepEqual(world.dimensionIds(), ["mypack:a"]);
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

test("寛容モードで幅が1つに決まらなければMALFORMED_DATA", () => {
  const nbt = new NbtCompound();
  nbt.setLongArray("data", new BigInt64Array(4));
  nbt.set("palette", stringList(
    "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"));

  assert.equal(codeOf(() => PalettedContainer.fromNbt(nbt, 64, 1, true)), ErrorCode.MalformedData);

  // BitStorageだけで読むときは、長さに合う幅が3と4の2つあるので決まらない
  assert.equal(codeOf(() => BitStorage.fromLongs(new BigInt64Array(4), 2, 64, true)),
    ErrorCode.MalformedData);

  // 長さが指定の幅と合っていれば、その幅で読む
  assert.equal(BitStorage.fromLongs(new BigInt64Array(4), 4, 64, true).bitsPerEntry, 4);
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
