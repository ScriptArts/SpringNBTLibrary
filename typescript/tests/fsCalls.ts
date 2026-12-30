/**
 * テストで`node:fs`の呼び出しを差し替えたり記録したりする
 *
 * ライブラリが`node:fs`から取り込んだ名前も、同じように差し替わる
 */

import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { basename } from "node:path";

/** `node:fs`の関数を差し替えて処理を実行し、終わったら戻す */
export function withPatchedFs(patches: Partial<typeof fs>, action: () => void): void {
  const originals: Partial<typeof fs> = {};

  // 差し替える前の関数を覚えておく
  for (const name of Object.keys(patches) as Array<keyof typeof fs>) {
    Object.assign(originals, { [name]: fs[name] });
  }

  Object.assign(fs, patches);
  syncBuiltinESMExports();

  try {
    action();
  } finally {
    Object.assign(fs, originals);
    syncBuiltinESMExports();
  }
}

/** ディレクトリを開いて同期できる環境か */
export function canSyncDirectory(directory: string): boolean {
  try {
    const descriptor = fs.openSync(directory, "r");

    try {
      fs.fsyncSync(descriptor);
    } finally {
      fs.closeSync(descriptor);
    }

    return true;
  } catch {
    return false;
  }
}

/**
 * 処理の中の、名前の変更、ディレクトリの同期、`.mcc`の削除を順に記録する
 * `failSync`がtrueなら、ディレクトリの同期を失敗させる
 */
export function recordReplacements(action: () => void, failSync = false): string[] {
  const events: string[] = [];
  const directories = new Map<number, string>();
  const open = fs.openSync;
  const sync = fs.fsyncSync;
  const rename = fs.renameSync;
  const unlink = fs.unlinkSync;

  withPatchedFs(
    {
      openSync: (path, flags, mode) => {
        const descriptor = open(path, flags, mode);

        // ディレクトリを開いたら、同期のときに名前が分かるように覚える
        if (fs.fstatSync(descriptor).isDirectory()) {
          directories.set(descriptor, String(path));
        } else {
          directories.delete(descriptor);
        }

        return descriptor;
      },
      fsyncSync: (descriptor) => {
        const directory = directories.get(descriptor);

        // ファイルの同期は記録しない
        if (directory !== undefined) {
          events.push(`sync ${directory}`);

          // 同期できない環境やファイルシステムを装う
          if (failSync) {
            throw new Error("同期できない");
          }
        }

        sync(descriptor);
      },
      renameSync: (from, to) => {
        rename(from, to);
        events.push(`rename ${basename(String(to))}`);
      },
      unlinkSync: (path) => {
        unlink(path);

        // 一時ファイルの削除は数えない
        if (String(path).endsWith(".mcc")) {
          events.push(`unlink ${basename(String(path))}`);
        }
      },
    },
    action,
  );

  return events;
}
