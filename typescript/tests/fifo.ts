/**
 * テストでFIFOを作り、開いて止まる実装でもテストが終わるようにする
 */

import { execFileSync, spawn } from "node:child_process";
import { statSync } from "node:fs";

/**
 * 10秒後にFIFOを読み書き両用で開き、少し待って閉じる処理
 * 相手を待って止まっている読み込みと書き込みが、ここで先へ進む
 */
const RELEASE = `
  const fs = require("node:fs");
  setTimeout(() => {
    const descriptor = fs.openSync(process.argv[1], "r+");
    setTimeout(() => fs.closeSync(descriptor), 500);
  }, 10000);
`;

/** FIFOを作り、作れない環境（Windowsなど）ではfalseを返す */
export function makeFifo(path: string): boolean {
  // Windowsには同じ仕組みが無いので作らない
  if (process.platform === "win32") {
    return false;
  }

  try {
    execFileSync("mkfifo", [path], { stdio: "ignore" });
    return statSync(path).isFIFO();
  } catch {
    return false;
  }
}

/**
 * FIFOを開いて止まる実装でも、テストが失敗として終わるようにして処理を実行する
 * 別のプロセスが時間をおいて相手側を開く
 */
export function withFifoRelease(path: string, action: () => void): void {
  const child = spawn(process.execPath, ["-e", RELEASE, path], { stdio: "ignore" });

  try {
    action();
  } finally {
    child.kill();
  }
}
