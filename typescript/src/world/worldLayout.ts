/**
 * ワールドの構成の世代
 * ライブラリの内部だけで使う
 * `index.ts`からは出さない
 *
 * 世代ごとの違いはこの表に集める
 * ワールドと`level.dat`の読み書きは表の値に従い、DataVersionによる分岐をほかの場所に書かない
 */

import { readdirSync, realpathSync } from "node:fs";
import { join, sep } from "node:path";

import { statEntry } from "../anvil/files.js";
import { ErrorCode, SpringNbtError } from "../errors.js";
import type { NbtCompound } from "../nbt/index.js";
import { OLDEST_FORMAT_DATA_VERSION } from "./chunkFormat.js";

/** L2（26.1以降）が始まるDataVersion */
export const L2_MIN_DATA_VERSION = 4786;

/**
 * 標準の次元のIDと、L1でのワールド直下からの相対ディレクトリ
 * 並びがL1の`dimensionIds`の並びになる
 */
const L1_STANDARD_DIMENSIONS: ReadonlyArray<readonly [string, string]> = [
  ["minecraft:overworld", ""],
  ["minecraft:the_nether", "DIM-1"],
  ["minecraft:the_end", "DIM1"],
];

/**
 * 次元のフォルダの中身にあたるフォルダ
 * どれかを直接持つフォルダを次元とする
 */
const DIMENSION_CONTENTS: readonly string[] = ["region", "entities", "poi", "data"];

/** L1の`Difficulty`の数値に対応する名前 */
const L1_DIFFICULTIES: readonly string[] = ["peaceful", "easy", "normal", "hard"];

/**
 * ディレクトリか
 * 権限が無くて調べられない場合はIOになる
 *
 * @internal
 */
export function isDirectory(path: string): boolean {
  const info = statEntry(path);
  return info !== undefined && info.isDirectory();
}

/** L1の標準の次元のIDか */
function isL1Standard(dimensionId: string): boolean {
  // 標準の次元のIDと一致するものがあれば真
  return L1_STANDARD_DIMENSIONS.some(([standardId]) => standardId === dimensionId);
}

/** `target`が`chain`のどれかと同じか、その上の階層か */
function leadsUp(target: string, chain: readonly string[]): boolean {
  // 区切りで終わらせて、名前の前半が同じだけのフォルダと区別する
  const prefix = join(target, sep);
  return chain.some((passed) => passed === target || passed.startsWith(prefix));
}

/** 次元のIDの一部がフォルダの名前になりうるか */
function isFolderName(part: string): boolean {
  return part !== "" && part !== "." && part !== "..";
}

/** 次元の中身にあたるフォルダを直接持つか */
function holdsDimension(directory: string): boolean {
  return DIMENSION_CONTENTS.some((name) => isDirectory(join(directory, name)));
}

/** 直下にあるものの名前を返す */
function entryNames(directory: string): string[] {
  try {
    return readdirSync(directory);
  } catch (error) {
    throw new SpringNbtError(ErrorCode.Io, `dimensionsを走査できない: ${directory}`, { cause: error });
  }
}

/** 直下のフォルダの名前を返す */
function childDirectories(directory: string): string[] {
  return entryNames(directory).filter((name) => isDirectory(join(directory, name)));
}

/**
 * フォルダの実体のパス
 *
 * 大文字小文字を区別しないファイルシステムでも比べられるよう、実際の綴りに直す
 */
function realPath(directory: string): string {
  try {
    // realpathSyncはリンク先に書かれた綴りをそのまま返すので、OSの関数を使う
    return realpathSync.native(directory);
  } catch (error) {
    throw new SpringNbtError(ErrorCode.Io, `dimensionsを走査できない: ${directory}`, { cause: error });
  }
}

/**
 * `directory`の下をたどり、次元のパスを`found`へ足す
 *
 * `chain`は、ワールドのフォルダと、ここまでに通ってきたフォルダの実体のパス
 */
function collectDimensions(directory: string, prefix: string, chain: string[], found: string[]): void {
  // 直下のフォルダを順に調べる
  for (const name of childDirectories(directory)) {
    // 次元の中身のフォルダへは降りない
    if (DIMENSION_CONTENTS.includes(name)) {
      continue;
    }

    const child = join(directory, name);
    const real = realPath(child);

    // 上の階層を指すリンクをたどると、終わらなくなるか、ワールドの外まで調べることになる
    if (leadsUp(real, chain)) {
      continue;
    }

    const relative = prefix + name;

    // 次元の中にさらに次元があることもあるので、下もたどる
    if (holdsDimension(child)) {
      found.push(relative);
    }

    chain.push(real);
    collectDimensions(child, `${relative}/`, chain, found);
    chain.pop();
  }
}

/**
 * dimensions/の下を名前の順にたどり、着いたフォルダのパスを返す
 * 列挙でたどらないものがあればundefined
 */
function walkDimension(worldDirectory: string, names: readonly string[]): string | undefined {
  let current = join(worldDirectory, "dimensions");

  // dimensions/が無ければ、データパックの次元は無い
  if (!isDirectory(current)) {
    return undefined;
  }

  const chain = [realPath(worldDirectory), realPath(current)];

  // 名前を1つずつ下る
  for (const name of names) {
    // 大文字小文字を区別しないファイルシステムでも、一覧にある書き方だけを認める
    if (!entryNames(current).includes(name)) {
      return undefined;
    }

    current = join(current, name);

    // 途中にフォルダでないものがあれば、その次元は無い
    if (!isDirectory(current)) {
      return undefined;
    }

    const real = realPath(current);

    // 列挙と同じく、上の階層を指すリンクは通らない
    if (leadsUp(real, chain)) {
      return undefined;
    }

    chain.push(real);
  }

  return current;
}

/** ワールドの構成の世代1つ分 */
export class WorldLayout {
  private constructor(
    /** 標準の次元が直下と`DIM-1/` `DIM1/`に置かれ、`level.dat`にスポーンなどが直に入る構成か */
    readonly legacy: boolean,
    /** ワールド直下からプレイヤーデータのフォルダまでの道 */
    readonly playerFolder: readonly string[],
    /** 次元のフォルダから付随データのフォルダまでの道 */
    readonly dataFolder: readonly string[],
  ) {}

  /** L1: 1.13〜1.21.x */
  static readonly #L1 = new WorldLayout(true, ["playerdata"], ["data"]);

  /** L2: 26.1以降 */
  static readonly #L2 = new WorldLayout(false, ["players", "data"], ["data", "minecraft"]);

  /**
   * DataVersionから世代を引く
   * L1より古い値もL1として扱う
   */
  static forDataVersion(dataVersion: number): WorldLayout {
    // 境界以上ならL2、それ未満はL1
    if (dataVersion >= L2_MIN_DATA_VERSION) {
      return WorldLayout.#L2;
    }

    return WorldLayout.#L1;
  }

  /**
   * `level.dat`の`Data`と、利用者の指定から世代を決める
   *
   * 指定があればそれを使い、無ければ`Data.DataVersion`で決める
   * `DataVersion`が無い古いワールドはL1として扱う
   *
   * @throws SpringNbtError 指定が扱える下限より小さい場合
   */
  static detect(data: NbtCompound, requested: number | undefined): WorldLayout {
    if (requested !== undefined) {
      // 指定は下限より小さいと解釈のしようがない
      if (requested < OLDEST_FORMAT_DATA_VERSION) {
        throw SpringNbtError.invalidArgument(
          `世代を選ぶDataVersionは${OLDEST_FORMAT_DATA_VERSION}以上でなければならない: ${requested}`,
        );
      }

      return WorldLayout.forDataVersion(requested);
    }

    const found = data.optInt("DataVersion");

    // DataVersionが無いのは1.9より前のワールドなのでL1
    if (found === undefined) {
      return WorldLayout.#L1;
    }

    return WorldLayout.forDataVersion(found);
  }

  /**
   * 次元のフォルダのパス
   * 次元のIDは名前空間つきで渡す
   */
  dimensionDirectory(worldDirectory: string, dimensionId: string): string {
    // L1の標準の次元は、ワールド直下かDIM-1/ DIM1/に置かれる
    if (this.legacy) {
      for (const [standardId, relative] of L1_STANDARD_DIMENSIONS) {
        // 標準の次元ならその専用の場所を返す
        if (dimensionId === standardId) {
          // オーバーワールドはワールドのフォルダそのもの
          if (relative === "") {
            return worldDirectory;
          }

          return join(worldDirectory, relative);
        }
      }
    }

    const colon = dimensionId.indexOf(":");
    return join(worldDirectory, "dimensions", dimensionId.slice(0, colon), dimensionId.slice(colon + 1));
  }

  /**
   * 次元が存在するか
   * `dimensionIds`が返すIDだけを、存在するものとする
   */
  hasDimension(worldDirectory: string, dimensionId: string): boolean {
    // L1の標準の次元は、専用の場所で判断する
    if (this.legacy && isL1Standard(dimensionId)) {
      const directory = this.dimensionDirectory(worldDirectory, dimensionId);

      // オーバーワールドはワールド直下なので、region/の有無で判断する
      if (dimensionId === L1_STANDARD_DIMENSIONS[0]![0]) {
        return isDirectory(join(directory, "region"));
      }

      return isDirectory(directory);
    }

    const colon = dimensionId.indexOf(":");
    const namespaceName = dimensionId.slice(0, colon);
    const parts = dimensionId.slice(colon + 1).split("/");

    // 一覧に出ない形のIDは、フォルダを調べる前に無いものとする
    if (namespaceName.includes("/") || ![namespaceName, ...parts].every(isFolderName)) {
      return false;
    }

    // 次元の中身のフォルダは次元のパスにならない
    if (parts.some((part) => DIMENSION_CONTENTS.includes(part))) {
      return false;
    }

    const directory = walkDimension(worldDirectory, [namespaceName, ...parts]);
    return directory !== undefined && holdsDimension(directory);
  }

  /**
   * 存在する次元のIDを返す
   * L1では標準の3つを固定の順に並べ、そのあとにデータパックの次元をIDの順に並べる
   */
  dimensionIds(worldDirectory: string): string[] {
    const found: string[] = [];

    // L1の標準の次元は固定の順で先に並べる
    if (this.legacy) {
      for (const [standardId] of L1_STANDARD_DIMENSIONS) {
        // 存在する標準の次元だけを数える
        if (this.hasDimension(worldDirectory, standardId)) {
          found.push(standardId);
        }
      }
    }

    const extra: string[] = [];
    const root = join(worldDirectory, "dimensions");

    // dimensions/が無ければ、データパックが足した次元は無い
    if (isDirectory(root)) {
      // ワールドのフォルダやその上を指すリンクもたどらないよう、ワールドの実体から比べる
      const above = [realPath(worldDirectory), realPath(root)];

      // dimensions/<名前空間>/の下を、次元のパスの深さまでたどる
      for (const namespaceName of childDirectories(root)) {
        // コロンを含む名前は次元のIDにすると別の名前空間として読まれる
        if (namespaceName.includes(":")) {
          continue;
        }

        const namespaceDir = join(root, namespaceName);
        const real = realPath(namespaceDir);

        // 名前空間のフォルダが上の階層を指すリンクなら、たどらない
        if (leadsUp(real, above)) {
          continue;
        }

        const paths: string[] = [];
        collectDimensions(namespaceDir, "", [...above, real], paths);

        // 見つけたパスに名前空間を付ける
        for (const path of paths) {
          const dimensionId = `${namespaceName}:${path}`;

          // L1では標準の次元をdimensions/の下からは探さない
          if (!(this.legacy && isL1Standard(dimensionId))) {
            extra.push(dimensionId);
          }
        }
      }
    }

    // 走査順がファイルシステム依存にならないよう並べる
    extra.sort();
    return found.concat(extra);
  }

  /** プレイヤーデータのフォルダのパス */
  playerDirectory(worldDirectory: string): string {
    return join(worldDirectory, ...this.playerFolder);
  }

  /** 次元のフォルダの下の付随データのファイルのパス */
  dataFilePath(dimensionDirectory: string, name: string): string {
    return join(dimensionDirectory, ...this.dataFolder, `${name}.dat`);
  }

  /** スポーン地点の`[x, y, z]` */
  spawnPos(data: NbtCompound): Int32Array {
    // 1.21.8までは3つの整数に分かれて入っている
    // 1.21.9からはspawnにまとまっているので、あればそちらを読む
    if (this.legacy && !data.containsKey("spawn")) {
      return Int32Array.of(data.getInt("SpawnX"), data.getInt("SpawnY"), data.getInt("SpawnZ"));
    }

    return data.getCompound("spawn").getIntArray("pos");
  }

  /**
   * スポーン地点の次元ID
   *
   * @throws SpringNbtError この世代の`level.dat`に無い場合（`UnsupportedFeature`）
   */
  spawnDimension(data: NbtCompound): string {
    // 1.21.8までのlevel.datには、スポーン地点の次元を持つキーが無い
    if (this.legacy && !data.containsKey("spawn")) {
      throw SpringNbtError.unsupportedFeature("Data.spawnの無いlevel.dat（1.21.8まで）には、スポーン地点の次元が無い");
    }

    return data.getCompound("spawn").getString("dimension");
  }

  /**
   * 難易度（`normal`など）
   *
   * @throws SpringNbtError 数値が0〜3の外の場合（`MalformedData`）
   */
  difficulty(data: NbtCompound): string {
    // L1は0〜3の数値で入っている
    if (this.legacy) {
      const number = data.getByte("Difficulty");
      const name = L1_DIFFICULTIES[number];

      if (name === undefined) {
        throw SpringNbtError.malformed(`Difficultyが0〜3の外: ${number}`);
      }

      return name;
    }

    return data.getCompound("difficulty_settings").getString("difficulty");
  }

  /** ハードコアか */
  isHardcore(data: NbtCompound): boolean {
    // L1はDataの直下に入っている
    if (this.legacy) {
      return data.getBool("hardcore");
    }

    return data.getCompound("difficulty_settings").getBool("hardcore");
  }
}
