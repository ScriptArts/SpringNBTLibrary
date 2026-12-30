/**
 * リージョンのファイルを安全に書き換えるための内部の関数
 *
 * 新しい内容は同じフォルダの一時ファイルに書いてディスクへ同期し、名前を本来の名前に変えて元のファイルを置き換える
 * 元のファイルを直接は書き換えないので、途中で失敗しても元の内容が残る
 * 名前を変えたあとは、置いたフォルダもディスクへ同期する
 */

import { randomBytes } from "node:crypto";
import {
  closeSync,
  constants,
  fchmodSync,
  fchownSync,
  fsyncSync,
  lstatSync,
  mkdirSync,
  openSync,
  readlinkSync,
  realpathSync,
  renameSync,
  statSync,
  Stats,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname, isAbsolute, resolve, toNamespacedPath } from "node:path";

import { ErrorCode, SpringNbtError } from "../errors.js";

/** シンボリックリンクをたどる回数の上限 */
const MAX_LINKS = 40;

/**
 * 名前の変更、書き込み用に開く確認、削除をやり直すときの決まり
 * テストでOSの判定と待ち方を差し替えられるように、1つにまとめる
 *
 * @internal
 */
export const renameRetry = {
  /** やり直す環境か */
  isWindows(): boolean {
    return process.platform === "win32";
  },

  /** やり直す前に待つ時間（ミリ秒）で、失敗するたびに順に使う */
  delays: [10, 20, 40, 80, 160, 320] as readonly number[],

  /** 指定の時間だけ処理を止めて待つ */
  wait(milliseconds: number): void {
    // 同期の処理なので、通知の来ない配列を時間切れまで待つ
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, milliseconds);
  },
};

/**
 * 置き換え先のパスと、書き込む内容
 *
 * @internal
 */
export interface FileWrite {
  path: string;
  data: Uint8Array;
  /**
   * 所有者と権限を引き継ぐファイル
   * 無ければ置き換え先
   */
  attributesFrom?: string;
}

/** 下位の例外が「ファイルが無い」ことを表すか */
function isNotFound(error: unknown): boolean {
  return (error as NodeJS.ErrnoException).code === "ENOENT";
}

/**
 * リンクをたどった先の情報を読み、そのパスに何も無いとみなせる場合はundefinedを返す
 * 途中がファイルの場合や、ファイル名にできない文字列の場合も、何も無いとみなす
 *
 * @internal
 * @throws {SpringNbtError} 権限が無くて調べられない場合（IO）
 */
export function statEntry(path: string): Stats | undefined {
  try {
    return statSync(path, { throwIfNoEntry: false });
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;

    // 権限が無いのは、無いのとは区別する
    if (code === "EACCES" || code === "EPERM") {
      throw new SpringNbtError(ErrorCode.Io, `ファイルを調べられない: ${path}`, { cause: error });
    }

    return undefined;
  }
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
 * リンクをたどった先が通常のファイルならその情報を返し、何も無ければundefinedを返す
 *
 * FIFOは開くと相手を待って止まり、デバイスは読み書きしても内容が残らないので、開く前に弾く
 *
 * @internal
 * @throws {SpringNbtError} フォルダなど通常のファイルでないものがある場合と、調べられない場合（IO）
 */
export function statRegularFile(path: string): Stats | undefined {
  const info = statIfExists(path);

  // 何かがあるのに通常のファイルでなければ、読み書きの対象にしない
  if (info !== undefined && !info.isFile()) {
    throw new SpringNbtError(ErrorCode.Io, `通常のファイルでない: ${path}`);
  }

  return info;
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
  // まだ無いファイルは新しく作るので、確かめることが無い
  if (statRegularFile(path) === undefined) {
    return;
  }

  // 書き込み禁止のファイルは置き換えないので、書き込み用に開けることを確かめる
  // 書き込み禁止のファイルはいつもアクセス拒否になるので、ほかのプロセスが共有を許していない場合だけ待つ
  closeSync(retryOnWindows(isSharingFailure, () => openSync(path, constants.O_WRONLY)));
}

/**
 * 置き換え先のフォルダに一時ファイルを作れることを、空のファイルを作ってすぐに消して確かめる
 * フォルダがまだ無ければ確かめない
 *
 * @internal
 */
export function ensureTemporaryCreatable(path: string): void {
  // 無いフォルダは書き出すときに作るので、確かめない
  if (statIfExists(dirname(path)) === undefined) {
    return;
  }

  const temporary = temporaryPath(path);
  closeSync(openSync(temporary, "wx", 0o666));
  // 作れることは確かめたので、消せなくても失敗にしない
  discard(temporary);
}

/**
 * 消すファイルの場所に、通常のファイルでないものが無いことを確かめる
 * リンクはたどった先で判断し、リンク先が無ければ消せる
 *
 * @internal
 */
export function ensureRemovable(path: string): void {
  statRegularFile(path);
}

/**
 * ファイルがあれば消す
 *
 * @internal
 */
export function removeIfExists(path: string): void {
  try {
    // ほかのプロセスが開いていて消せない場合は、時間をおいてやり直す
    retryOnWindows(isTemporaryFailure, () => unlinkSync(path));
  } catch (error) {
    if (!isNotFound(error)) {
      throw error;
    }
  }
}

/**
 * ディレクトリをディスクへ同期して、中の名前の変更を確定させる
 * Windowsなどの対応しない環境やファイルシステムがあるので、失敗しても何もしない
 */
function syncDirectory(directory: string): void {
  let descriptor: number;

  try {
    descriptor = openSync(directory, "r");
  } catch {
    return;
  }

  try {
    fsyncSync(descriptor);
  } catch {
    // ファイルの置き換えは済んでいるので、失敗として扱わない
  } finally {
    closeSync(descriptor);
  }
}

/**
 * ディレクトリが無ければ、親も含めて作る
 * 作ったディレクトリの名前がディスクに残るよう、それぞれの親を同期する
 *
 * @internal
 */
export function makeDirectories(directory: string): void {
  const first = mkdirSync(directory, { recursive: true });

  // 何も作らなければ同期しない
  if (first === undefined) {
    return;
  }

  // Windowsのmkdirは書き方の違うパスを返すことがあるので、そろえてから比べる
  const top = toNamespacedPath(resolve(first));
  let current = resolve(directory);

  // 作った中でいちばん上のディレクトリの親まで、下から順に同期する
  while (dirname(current) !== current) {
    syncDirectory(dirname(current));

    // 作った中でいちばん上のディレクトリの親まで同期したら終わる
    if (toNamespacedPath(current) === top) {
      return;
    }

    current = dirname(current);
  }
}

/**
 * すべての内容を一時ファイルに書いてから、並びの順に置き換え、置いたフォルダを同期する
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
      const { temporary, path } = temporaries[0];
      retryOnWindows(isTemporaryFailure, () => renameSync(temporary, path));
      temporaries.shift();
    }

    // 不要になったファイルを呼び出し元が消す前に、名前の変更を確定させる
    for (const directory of new Set(writes.map((write) => dirname(write.path)))) {
      syncDirectory(directory);
    }
  } finally {
    // 置き換えに至らなかった一時ファイルを残さない
    for (const { temporary } of temporaries) {
      discard(temporary);
    }
  }
}

/**
 * ファイルの操作を実行する
 * Windowsでは、ウイルス対策ソフトなどがファイルを一瞬開いているだけで失敗するので、時間をおいてやり直す
 *
 * やり直しても失敗すれば、最後の例外を投げる
 *
 * @param isTemporary 時間をおけば直りうる種類の失敗かを調べる関数
 */
function retryOnWindows<T>(isTemporary: (error: unknown) => boolean, action: () => T): T {
  // 失敗するたびに待ち時間を延ばし、使い切ったら次の1回を最後にする
  for (const delay of renameRetry.delays) {
    try {
      return action();
    } catch (error) {
      // Windows以外での失敗と、時間をおいても直らない種類の失敗はやり直さない
      if (!renameRetry.isWindows() || !isTemporary(error)) {
        throw error;
      }
    }

    renameRetry.wait(delay);
  }

  return action();
}

/** 名前の変更と削除で、ほかのプロセスがファイルを開いているときに起こりうる種類の失敗か */
function isTemporaryFailure(error: unknown): boolean {
  // Nodeは、Windowsのアクセス拒否（5）をEPERMに、共有違反（32）とロック違反（33）をEBUSYにする
  return (error as NodeJS.ErrnoException).code === "EPERM" || isSharingFailure(error);
}

/** ほかのプロセスが共有を許さずにファイルを開いているときの失敗か */
function isSharingFailure(error: unknown): boolean {
  return (error as NodeJS.ErrnoException).code === "EBUSY";
}

/** 置き換え先と同じフォルダにある、ほかと重ならない一時ファイルの名前 */
function temporaryPath(path: string): string {
  return `${path}.${randomBytes(4).toString("hex")}.tmp`;
}

/** 置き換え先と同じフォルダの一時ファイルへ書き、ディスクへ同期する */
function writeTemporary(write: FileWrite): string {
  let source = write.path;
  // 置き換え先とは別のファイルから引き継ぐ指定があれば、そちらを使う
  if (write.attributesFrom !== undefined) {
    source = write.attributesFrom;
  }

  const original = statIfExists(source);
  const temporary = temporaryPath(write.path);
  const descriptor = openSync(temporary, "wx", 0o666);
  let completed = false;

  try {
    // 引き継ぐ元のファイルがあれば、所有者と権限を引き継ぐ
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

/** 失敗の後始末として一時ファイルを消す */
function discard(path: string): void {
  try {
    unlinkSync(path);
  } catch {
    // 後始末の失敗で、元のエラーを隠さない
  }
}
