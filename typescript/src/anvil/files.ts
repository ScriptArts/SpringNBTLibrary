/**
 * リージョンのファイルを安全に書き換えるための内部の関数
 *
 * 新しい内容は同じフォルダの一時ファイルに書いてディスクへ同期し、名前を本来の名前に変えて元のファイルを置き換える
 * 元のファイルを直接は書き換えないので、途中で失敗しても元の内容が残る
 */

import { randomBytes } from "node:crypto";
import {
  closeSync,
  constants,
  fchmodSync,
  fchownSync,
  fsyncSync,
  lstatSync,
  openSync,
  readlinkSync,
  realpathSync,
  renameSync,
  statSync,
  Stats,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname, isAbsolute } from "node:path";

import { ErrorCode, SpringNbtError } from "../errors.js";

/** シンボリックリンクをたどる回数の上限 */
const MAX_LINKS = 40;

/**
 * 置き換え先のパスと、書き込む内容
 *
 * @internal
 */
export interface FileWrite {
  path: string;
  data: Uint8Array;
}

/** 下位の例外が「ファイルが無い」ことを表すか */
function isNotFound(error: unknown): boolean {
  return (error as NodeJS.ErrnoException).code === "ENOENT";
}

/**
 * ファイルやディレクトリの情報を読み、無ければundefinedを返す
 * 権限が無いなどの理由で調べられない場合はIOにする
 *
 * @internal
 */
export function statIfExists(path: string): Stats | undefined {
  const info = statWithoutNotFound(path);

  if (info !== undefined) {
    return info;
  }

  // 途中の要素がファイルの場合もundefinedになるので、親をさかのぼって区別する
  let current = path;

  // 実際にある要素が見つかるまで親をたどる
  // ルートと「.」は親が自分自身なので、そこで終わる
  while (dirname(current) !== current) {
    current = dirname(current);
    const parent = statWithoutNotFound(current);

    if (parent !== undefined) {
      if (!parent.isDirectory()) {
        throw new SpringNbtError(ErrorCode.Io, `途中がディレクトリではない: ${path}`);
      }

      break;
    }
  }

  return undefined;
}

/**
 * 情報を読む
 * 「無い」という例外は作るのに時間がかかるので、無ければundefinedを受け取る
 */
function statWithoutNotFound(path: string): Stats | undefined {
  try {
    return statSync(path, { throwIfNoEntry: false });
  } catch (error) {
    // 調べられないのと無いのとは区別する
    throw new SpringNbtError(ErrorCode.Io, `ファイルを調べられない: ${path}`, { cause: error });
  }
}

/**
 * シンボリックリンクをたどり、実際に置き換えるファイルのパスを返す
 *
 * @internal
 */
export function resolveLink(path: string): string {
  let current = path;

  // リンクが循環していても止まるよう、たどる回数に上限を設ける
  for (let count = 0; count < MAX_LINKS; count++) {
    let info: Stats;

    try {
      info = lstatSync(current);
    } catch (error) {
      // まだ無いファイルは、そのままの名前で作る
      if (isNotFound(error)) {
        return current;
      }

      throw error;
    }

    if (!info.isSymbolicLink()) {
      return current;
    }

    const link = readlinkSync(current);

    // 相対パスのリンクは、リンクのある実際のディレクトリからたどる
    // Windowsはパスの".."を文字列の上で縮めるので、先にディレクトリのリンクをたどっておく
    // ほかのOSのために、".."を含むリンクは縮めずにそのままつなげる
    if (isAbsolute(link)) {
      current = link;
    } else {
      current = `${realpathSync(dirname(current))}/${link}`;
    }
  }

  throw new SpringNbtError(ErrorCode.Io, `シンボリックリンクをたどれない: ${path}`);
}

/**
 * 既にあるファイルを置き換えてよいかを確かめる
 *
 * @internal
 */
export function ensureReplaceable(path: string): void {
  const info = statIfExists(path);

  if (info === undefined) {
    return;
  }

  if (info.isDirectory()) {
    throw new SpringNbtError(ErrorCode.Io, `ディレクトリは置き換えられない: ${path}`);
  }

  // 書き込み禁止のファイルは置き換えないので、書き込み用に開けることを確かめる
  closeSync(openSync(path, constants.O_WRONLY));
}

/**
 * 消すファイルの場所にディレクトリが無いことを確かめる
 *
 * @internal
 */
export function ensureRemovable(path: string): void {
  let info: Stats;

  try {
    info = lstatSync(path);
  } catch (error) {
    if (isNotFound(error)) {
      return;
    }

    throw error;
  }

  if (info.isDirectory()) {
    throw new SpringNbtError(ErrorCode.Io, `ディレクトリは削除できない: ${path}`);
  }
}

/**
 * ファイルがあれば消す
 *
 * @internal
 */
export function removeIfExists(path: string): void {
  try {
    unlinkSync(path);
  } catch (error) {
    if (!isNotFound(error)) {
      throw error;
    }
  }
}

/**
 * すべての内容を一時ファイルに書いてから、並びの順に置き換える
 * 失敗した場合は、残った一時ファイルを消す
 *
 * @internal
 */
export function replaceFiles(writes: FileWrite[]): void {
  const temporaries: Array<{ temporary: string; path: string }> = [];

  try {
    // すべて書き終えるまで、どのファイルも置き換えない
    for (const write of writes) {
      temporaries.push({ temporary: writeTemporary(write), path: write.path });
    }

    // 書き終えた順に名前を本来の名前に変えて置き換える
    while (temporaries.length > 0) {
      renameSync(temporaries[0].temporary, temporaries[0].path);
      temporaries.shift();
    }
  } finally {
    // 置き換えに至らなかった一時ファイルを残さない
    for (const { temporary } of temporaries) {
      discard(temporary);
    }
  }
}

/** 置き換え先と同じフォルダの一時ファイルへ書き、ディスクへ同期する */
function writeTemporary(write: FileWrite): string {
  const original = statIfExists(write.path);
  const temporary = `${write.path}.${randomBytes(4).toString("hex")}.tmp`;
  const descriptor = openSync(temporary, "wx", 0o666);
  let completed = false;

  try {
    // 置き換える前のファイルがあれば、所有者と権限を引き継ぐ
    if (original !== undefined) {
      // 所有者を変えると権限の一部が消えることがあるので、権限はあとで設定する
      inheritOwner(descriptor, original);
      // umaskの影響を受けないよう、作ったあとに設定する
      fchmodSync(descriptor, original.mode & 0o7777);
    }

    writeFileSync(descriptor, write.data);
    fsyncSync(descriptor);
    completed = true;
  } finally {
    closeSync(descriptor);

    // 書き終えられなかった一時ファイルは消す
    if (!completed) {
      discard(temporary);
    }
  }

  return temporary;
}

/**
 * 一時ファイルの所有者とグループを、置き換える前のファイルに合わせる
 * 変えられないものはそのままにして、書き出しを続ける
 */
function inheritOwner(descriptor: number, original: Stats): void {
  try {
    fchownSync(descriptor, original.uid, original.gid);
    return;
  } catch {
    // 所有者は管理者でなければ変えられないので、グループだけを試し直す
  }

  try {
    fchownSync(descriptor, -1, original.gid);
  } catch {
    // 変えられなくても書き出しは続ける
  }
}

/**
 * 失敗の後始末として一時ファイルを消す
 *
 * @internal
 */
export function discard(path: string): void {
  try {
    unlinkSync(path);
  } catch {
    // 後始末の失敗で、元のエラーを隠さない
  }
}
