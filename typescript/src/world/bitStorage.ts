/**
 * 添字を64bit整数の配列へ詰めた表現
 * 公開の入口は1.16以降の**跨ぎなし**パッキング
 *
 * 1つの`bigint`に入りきらない分は、その値の残りビットを未使用のまま捨て、
 * 次の値の最下位ビットから始める
 *
 * DataVersionが2529より前（1.13から1.15）の形式は、値が64bitの境目をまたぐ詰め方で、
 * 内部の入口からだけ使う
 */

import { ErrorCode, SpringNbtError } from "../errors.js";

/**
 * 扱えるビット幅の上限
 * 32ビット幅の値は、C#やJavaのintに収まらない
 */
const MAX_BITS = 31;

/**
 * 扱える要素数の上限
 * C#やJavaのintに収まる値にそろえる
 */
const MAX_ENTRY_COUNT = 2147483647;

/**
 * 添字を64bit整数の配列へ詰めた表現
 * 公開の入口は1.16以降の**跨ぎなし**パッキング
 *
 * 1つの`bigint`に入りきらない分は、その値の残りビットを未使用のまま捨て、
 * 次の値の最下位ビットから始める
 *
 * DataVersionが2529より前（1.13から1.15）の形式は、値が64bitの境目をまたぐ詰め方で、
 * 内部の入口からだけ使う
 */
export class BitStorage {
  readonly #data: BigInt64Array;
  readonly #bitsPerEntry: number;
  readonly #entryCount: number;
  readonly #spanning: boolean;

  private constructor(
    data: BigInt64Array,
    bitsPerEntry: number,
    entryCount: number,
    spanning: boolean,
  ) {
    this.#data = data;
    this.#bitsPerEntry = bitsPerEntry;
    this.#entryCount = entryCount;
    this.#spanning = spanning;
  }

  /** 1エントリあたりのビット数 */
  get bitsPerEntry(): number {
    return this.#bitsPerEntry;
  }

  /**
   * エントリ数
   * ブロックと26.4以降のバイオームなら4096、26.3までのバイオームなら64
   */
  get entryCount(): number {
    return this.#entryCount;
  }

  /** 1つの64bit値に入るエントリ数 */
  get valuesPerLong(): number {
    return Math.floor(64 / this.#bitsPerEntry);
  }

  /**
   * すべてゼロで初期化した記憶域を作る
   *
   * @throws {SpringNbtError} ビット幅が1〜31の外の場合と、要素数が0〜2147483647の外か確保できない大きさの場合
   * （INVALID_ARGUMENT）
   */
  static create(bitsPerEntry: number, entryCount: number): BitStorage {
    return BitStorage.createWith(bitsPerEntry, entryCount, false);
  }

  /**
   * 詰め方を指定して、すべてゼロで初期化した記憶域を作る
   *
   * @internal
   */
  static createWith(bitsPerEntry: number, entryCount: number, spanning: boolean): BitStorage {
    BitStorage.checkBits(bitsPerEntry);
    const length = BitStorage.longCountWith(bitsPerEntry, entryCount, spanning);
    const data = allocate(entryCount, () => new BigInt64Array(length));
    return new BitStorage(data, bitsPerEntry, entryCount, spanning);
  }

  /**
   * 既存の64bit配列から作る
   *
   * @param lenient trueなら、配列長が期待値と違う場合に配列長からビット幅を逆算して読む
   * 第三者ツールが書いたデータの救済用
   * 長さに合う幅が2つ以上あっても、どれで読んでも中身が同じなら、小さいほうの幅で読む
   * @throws SpringNbtError ビット幅が1〜31の外の場合と、要素数が0〜2147483647の外の場合（INVALID_ARGUMENT）、
   * 配列長が期待値と一致しない場合と、`lenient`でも長さに合う幅が無いか幅によって中身が変わる場合（MALFORMED_DATA）
   */
  static fromLongs(
    data: BigInt64Array,
    bitsPerEntry: number,
    entryCount: number,
    lenient = false,
  ): BitStorage {
    return BitStorage.fromLongsWith(data, bitsPerEntry, entryCount, lenient, false);
  }

  /**
   * 詰め方を指定して、既存の64bit配列から作る
   *
   * @internal
   */
  static fromLongsWith(
    data: BigInt64Array,
    bitsPerEntry: number,
    entryCount: number,
    lenient: boolean,
    spanning: boolean,
  ): BitStorage {
    BitStorage.checkBits(bitsPerEntry);
    const expected = BitStorage.longCountWith(bitsPerEntry, entryCount, spanning);

    if (data.length === expected) {
      return new BitStorage(data, bitsPerEntry, entryCount, spanning);
    }

    if (!lenient) {
      throw SpringNbtError.malformed(
        `bits=${bitsPerEntry} なら data は ${expected} long のはずだが ${data.length} long`,
      );
    }

    // 配列長からビット幅を逆算する
    const found = BitStorage.widthsForLength(data.length, entryCount, spanning)
      .map((width) => new BitStorage(data, width, entryCount, spanning));

    // 幅によって中身が変わると値を取り違えうるので、読まない
    if (found.length === 0 || !hasSameContent(found)) {
      throw SpringNbtError.malformed(
        `dataの長さ${data.length}に合うビット幅が無いか、幅によって中身が変わる` +
          `（候補${found.length}個、エントリ数${entryCount}）`,
      );
    }

    return found[0];
  }

  /**
   * 64bit値の個数が`length`になるビット幅を小さい順に返す
   *
   * @internal
   */
  static widthsForLength(length: number, entryCount: number, spanning: boolean): number[] {
    const widths: number[] = [];

    // 扱える幅をすべて調べる
    for (let bits = 1; bits <= MAX_BITS; bits++) {
      // 長さが合う幅だけを集める
      if (BitStorage.longCountWith(bits, entryCount, spanning) === length) {
        widths.push(bits);
      }
    }

    return widths;
  }

  /**
   * ビット幅が扱える範囲にあるか確かめる
   *
   * @internal
   */
  static checkBits(bitsPerEntry: number): void {
    // 範囲外の幅では添字を詰められない
    if (!Number.isInteger(bitsPerEntry) || bitsPerEntry < 1 || bitsPerEntry > MAX_BITS) {
      throw SpringNbtError.invalidArgument(`ビット幅が範囲外: ${bitsPerEntry}`);
    }
  }

  /**
   * 必要な64bit値の個数を求める
   *
   * @throws {SpringNbtError} ビット幅が1〜31の外の場合と、要素数が0〜2147483647の整数でない場合（INVALID_ARGUMENT）
   */
  static longCount(bitsPerEntry: number, entryCount: number): number {
    return BitStorage.longCountWith(bitsPerEntry, entryCount, false);
  }

  /**
   * 詰め方を指定して、必要な64bit値の個数を求める
   *
   * @internal
   */
  static longCountWith(bitsPerEntry: number, entryCount: number, spanning: boolean): number {
    BitStorage.checkBits(bitsPerEntry);
    checkEntryCount(entryCount);

    // またぐ詰め方なら、全ビットを隙間なく並べた長さになる
    if (spanning) {
      return Math.ceil((entryCount * bitsPerEntry) / 64);
    }

    const valuesPerLong = Math.floor(64 / bitsPerEntry);
    return Math.ceil(entryCount / valuesPerLong);
  }

  /** 添字の値を取り出す */
  get(index: number): number {
    this.#checkIndex(index);

    const mask = (1n << BigInt(this.#bitsPerEntry)) - 1n;

    // またぐ詰め方なら、隣の64bit値へ続く分を上位ビットとして足す
    if (this.#spanning) {
      const bitIndex = index * this.#bitsPerEntry;
      const spanLongIndex = Math.floor(bitIndex / 64);
      const spanOffset = bitIndex % 64;
      let spanValue = BigInt.asUintN(64, this.#data[spanLongIndex]) >> BigInt(spanOffset);

      // 次の64bit値へ続く場合は、続き分を左へずらして重ねる
      if (spanOffset + this.#bitsPerEntry > 64) {
        const next = BigInt.asUintN(64, this.#data[spanLongIndex + 1]);
        spanValue |= next << BigInt(64 - spanOffset);
      }

      return Number(spanValue & mask);
    }

    const perLong = this.valuesPerLong;
    const longIndex = Math.floor(index / perLong);
    const bitOffset = BigInt((index % perLong) * this.#bitsPerEntry);

    // 符号付きのままシフトすると上位ビットが伸びるので、符号なしへ直してから動かす
    const unsigned = BigInt.asUintN(64, this.#data[longIndex]);
    return Number((unsigned >> bitOffset) & mask);
  }

  /** 添字の値を書き換える */
  set(index: number, value: number): void {
    this.#checkIndex(index);

    // 幅31では`1 << 31`が負になるので、べき乗で求める
    const limit = 2 ** this.#bitsPerEntry;

    // 整数でない値はビット列にできない
    if (!Number.isInteger(value) || value < 0 || value >= limit) {
      throw SpringNbtError.invalidArgument(
        `値がビット幅に収まらない: ${value} (0..${limit - 1})`,
      );
    }

    // またぐ詰め方なら、隣の64bit値へ続く分も書き込む
    if (this.#spanning) {
      const bitIndex = index * this.#bitsPerEntry;
      const spanLongIndex = Math.floor(bitIndex / 64);
      const spanOffset = bitIndex % 64;
      const spanMask = (1n << BigInt(this.#bitsPerEntry)) - 1n;
      const spanValue = BigInt(value);
      const low = BigInt.asUintN(64, this.#data[spanLongIndex]);
      const lowUpdated = (low & ~(spanMask << BigInt(spanOffset))) | (spanValue << BigInt(spanOffset));
      this.#data[spanLongIndex] = BigInt.asIntN(64, lowUpdated);

      // 次の64bit値へ続く場合は、続き分の下位ビットを書き換える
      if (spanOffset + this.#bitsPerEntry > 64) {
        const shift = BigInt(64 - spanOffset);
        const high = BigInt.asUintN(64, this.#data[spanLongIndex + 1]);
        const highUpdated = (high & ~(spanMask >> shift)) | (spanValue >> shift);
        this.#data[spanLongIndex + 1] = BigInt.asIntN(64, highUpdated);
      }

      return;
    }

    const perLong = this.valuesPerLong;
    const longIndex = Math.floor(index / perLong);
    const bitOffset = BigInt((index % perLong) * this.#bitsPerEntry);
    const mask = ((1n << BigInt(this.#bitsPerEntry)) - 1n) << bitOffset;

    const current = BigInt.asUintN(64, this.#data[longIndex]);
    const updated = (current & ~mask) | ((BigInt(value) << bitOffset) & mask);
    this.#data[longIndex] = BigInt.asIntN(64, updated);
  }

  /**
   * packedな配列を返す
   * 内部の配列をそのまま返す（コピーしない）
   */
  toLongs(): BigInt64Array {
    return this.#data;
  }

  /**
   * 配列を複製した、同じ中身の記憶域を返す
   *
   * @internal
   */
  copy(): BitStorage {
    const data = allocate(this.#entryCount, () => this.#data.slice());
    return new BitStorage(data, this.#bitsPerEntry, this.#entryCount, this.#spanning);
  }

  /** 別のビット幅へ詰め直した新しい記憶域を返す */
  resize(newBitsPerEntry: number): BitStorage {
    const result = BitStorage.createWith(newBitsPerEntry, this.#entryCount, this.#spanning);

    // 全エントリを読み直して新しい幅で詰める
    for (let index = 0; index < this.#entryCount; index++) {
      result.set(index, this.get(index));
    }

    return result;
  }

  #checkIndex(index: number): void {
    // 小数の添字は別の添字の位置を読むので、整数でない値も弾く
    if (!Number.isInteger(index) || index < 0 || index >= this.#entryCount) {
      throw SpringNbtError.invalidArgument(
        `添字が範囲外: ${index} (0..${this.#entryCount - 1})`,
      );
    }
  }
}

/**
 * 要素数が0以上2147483647以下の整数であることを確かめる
 *
 * @internal
 * @throws {SpringNbtError} 範囲の外の場合（INVALID_ARGUMENT）
 */
export function checkEntryCount(entryCount: number): void {
  // 負の数、整数でない数、上限を超える数は要素数にできない
  if (!Number.isInteger(entryCount) || entryCount < 0 || entryCount > MAX_ENTRY_COUNT) {
    throw SpringNbtError.invalidArgument(`要素数が不正: ${entryCount}`);
  }
}

/**
 * 記憶域の配列を確保する
 *
 * @throws {SpringNbtError} 確保できない大きさの場合（INVALID_ARGUMENT）
 */
function allocate(entryCount: number, create: () => BigInt64Array): BigInt64Array {
  try {
    return create();
  } catch (error) {
    // 確保できない大きさは引数の誤りにする
    throw new SpringNbtError(ErrorCode.InvalidArgument, `要素数が大きすぎる: ${entryCount}`, { cause: error });
  }
}

/**
 * どの記憶域を読んでも、すべての添字が同じ値になるか
 * エントリ数は同じであること
 *
 * @internal
 */
export function hasSameContent(storages: readonly BitStorage[]): boolean {
  const [first, ...others] = storages;

  // 2つ目からを、1つ目と添字ごとに比べる
  for (const other of others) {
    // すべての添字を比べる
    for (let index = 0; index < first.entryCount; index++) {
      // 違う値が1つでもあれば、中身が違う
      if (other.get(index) !== first.get(index)) {
        return false;
      }
    }
  }

  return true;
}
