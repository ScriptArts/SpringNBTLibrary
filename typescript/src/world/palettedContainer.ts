/**
 * パレットとビットストレージの組
 * セクション内のブロック状態やバイオームを格納する
 *
 * パレットの要素は**生の`NbtTag`のまま**持つ
 * こうすると、触っていないブロックについてはMinecraftが書き出したときの
 * プロパティの並び順まで含めてそのまま書き戻せる
 *
 * 26.3からは、ブロックのパレットに文字列とCompoundが混ざる
 * Minecraftはこうした異種リストをCompoundのリストとして保存し、Compoundでない要素を`{"": <値>}`で包む
 * 読むときにこの包みを外して持ち、書くときに要素の型を見て包み直す
 */

import { SpringNbtError } from "../errors.js";
import { NbtCompound, NbtList, NbtLongArray, NbtTag, TagType } from "../nbt/index.js";
import { BitStorage, checkEntryCount, hasSameContent } from "./bitStorage.js";

/**
 * パレットとビットストレージの組
 * セクション内のブロック状態やバイオームを格納する
 *
 * パレットの要素は**生の`NbtTag`のまま**持つ
 * こうすると、触っていないブロックについてはMinecraftが書き出したときの
 * プロパティの並び順まで含めてそのまま書き戻せる
 */
export class PalettedContainer {
  readonly #palette: NbtTag[] = [];
  readonly #entryCount: number;
  readonly #minBits: number;
  readonly #spanning: boolean;
  readonly #alwaysHasData: boolean;

  #storage: BitStorage | undefined;

  /**
   * 記憶域の配列をNBTなどと共有しているか
   * 共有している間は、書き換える前に複製する
   */
  #sharesData = false;

  /** set / fill / compactで中身が変わったか */
  #modified = false;

  private constructor(
    entryCount: number,
    minBits: number,
    spanning: boolean,
    alwaysHasData: boolean,
  ) {
    BitStorage.checkBits(minBits);
    checkEntryCount(entryCount);
    this.#entryCount = entryCount;
    this.#minBits = minBits;
    this.#spanning = spanning;
    this.#alwaysHasData = alwaysHasData;
  }

  /**
   * エントリ数
   * ブロックと26.4以降のバイオームなら4096、26.3までのバイオームなら64
   */
  get entryCount(): number {
    return this.#entryCount;
  }

  /**
   * ビット幅の下限
   * ブロックなら4、バイオームなら1
   */
  get minBits(): number {
    return this.#minBits;
  }

  /**
   * パレット
   * 読み取り専用
   */
  get palette(): readonly NbtTag[] {
    return this.#palette;
  }

  /**
   * 現在のビット幅
   * パレットが1要素なら0（記憶域を持たない）
   */
  get bitsPerEntry(): number {
    if (this.#storage === undefined) {
      return 0;
    }

    return this.#storage.bitsPerEntry;
  }

  /**
   * 単一の値で埋めたコンテナを作る
   * 渡したタグは複製して持つので、あとで書き換えてもコンテナは変わらない
   *
   * @throws SpringNbtError `minBits`が1〜31の外か、要素数が0〜2147483647の外の場合（INVALID_ARGUMENT）
   */
  static filled(value: NbtTag, entryCount: number, minBits: number): PalettedContainer {
    const result = new PalettedContainer(entryCount, minBits, false, false);
    result.#palette.push(value.copy());
    return result;
  }

  /**
   * set / fill / compactで中身が変わったか
   *
   * @internal
   */
  get isModified(): boolean {
    return this.#modified;
  }

  /**
   * 変更の印を下ろす
   *
   * @internal
   */
  clearModified(): void {
    this.#modified = false;
  }

  /**
   * NBTから読み込む
   * パレットの要素とdataの配列は複製して持つので、渡したNBTとは何も共有しない
   *
   * @throws SpringNbtError `minBits`が1〜31の外か、要素数が0〜2147483647の外の場合（INVALID_ARGUMENT）、
   * パレットが空、dataの長さが合わない、添字がパレット範囲外のいずれか（MALFORMED_DATA）
   */
  static fromNbt(
    nbt: NbtCompound,
    entryCount: number,
    minBits: number,
    lenientBitStorage = false,
  ): PalettedContainer {
    const result = PalettedContainer.fromChunkNbt(nbt, entryCount, minBits, lenientBitStorage);

    // 渡されたNBTの配列やパレットの要素を後から書き換えられても変わらないよう、複製して持つ
    result.#ownData();

    // パレットの要素を1つずつ複製に置き換える
    for (let index = 0; index < result.#palette.length; index++) {
      result.#palette[index] = result.#palette[index].copy();
    }

    return result;
  }

  /**
   * チャンクの読み込みで使う`fromNbt`
   * 読み込みを速くするため、パレットの要素はチャンクのNBTと共有し、dataの配列も書き換えるまで共有する
   *
   * @internal
   */
  static fromChunkNbt(
    nbt: NbtCompound,
    entryCount: number,
    minBits: number,
    lenientBitStorage: boolean,
  ): PalettedContainer {
    // 引数の誤りは、データを調べる前に知らせる
    BitStorage.checkBits(minBits);
    checkEntryCount(entryCount);
    const paletteTag = nbt.optList("palette");

    if (paletteTag === undefined || paletteTag.size === 0) {
      throw SpringNbtError.malformed("palette が無いか空");
    }

    // パレットの要素は生のNbtTagのまま持つ
    // 並び順まで元どおりに書き戻すため
    // 異種リストの包みだけは外しておき、書くときに包み直す
    const entries: NbtTag[] = [];

    // 包みを外しながら、パレットの要素を順に集める
    for (const entry of paletteTag) {
      entries.push(unwrapListElement(entry));
    }

    return PalettedContainer.fromParts(
      entries,
      nbt.optLongArray("data"),
      entryCount,
      minBits,
      false,
      false,
      lenientBitStorage,
    );
  }

  /**
   * パレットとdataから作る
   * 1.13から1.15までの詰め方や、dataが必ず書かれる形式を読むための入口
   *
   * @param palette パレットの要素（異種リストの包みは外してあること）
   * @param data packedな配列（無ければundefined）
   * @param spanning 64bitの境目をまたいで詰めるか
   * @param alwaysHasData パレットが1要素でもdataを書く形式か
   * @param lenientBitStorage dataの長さが合わないとき、長さからビット幅を逆算して読むか
   * @internal
   */
  static fromParts(
    palette: readonly NbtTag[],
    data: BigInt64Array | undefined,
    entryCount: number,
    minBits: number,
    spanning: boolean,
    alwaysHasData: boolean,
    lenientBitStorage: boolean,
  ): PalettedContainer {
    if (palette.length === 0) {
      throw SpringNbtError.malformed("palette が無いか空");
    }

    const result = new PalettedContainer(entryCount, minBits, spanning, alwaysHasData);
    result.#palette.push(...palette);

    if (data === undefined) {
      // dataが必ず書かれる形式で無いなら、壊れたデータとして扱う
      // 書き戻しで元に無いdataを作ってしまわないため
      if (alwaysHasData) {
        throw SpringNbtError.malformed("dataが必ず書かれる形式なのにdataが無い");
      }

      // パレットが1要素ならdataは無くてよい
      if (result.#palette.length !== 1) {
        throw SpringNbtError.malformed(
          `palette が ${result.#palette.length} 要素なのに data が無い`,
        );
      }

      return result;
    }

    const bits = Math.max(minBits, ceilLog2(result.#palette.length));

    // 寛容モードで長さが合わなければ、幅を逆算して本来の幅へ詰め直す
    if (lenientBitStorage && data.length !== BitStorage.longCountWith(bits, entryCount, spanning)) {
      result.#storage = recoverStorage(data, bits, entryCount, spanning, result.#palette.length);
      return result;
    }

    // 渡された配列は、書き換える前に複製する
    result.#storage = BitStorage.fromLongsWith(data, bits, entryCount, false, spanning);
    result.#sharesData = true;

    // 取り出した添字がパレットの範囲に収まっているか確かめる
    // エラーを出さずに0番目で代替すると、おかしくなったデータをそうと分からない形で書き戻してしまう
    for (let index = 0; index < entryCount; index++) {
      const value = result.#storage.get(index);

      if (value >= result.#palette.length) {
        throw SpringNbtError.malformed(
          `添字 ${index} の値 ${value} がパレット（${result.#palette.length} 要素）の範囲外`,
        );
      }
    }

    return result;
  }

  /**
   * パレットとdataに分けて返す
   * パレットの要素は異種リストの包みを掛けないまま返す
   * dataは、パレットが1要素なら（`alwaysHasData`でない限り）undefined
   *
   * @internal
   */
  toParts(): { palette: NbtTag[]; data: BigInt64Array | undefined } {
    const entries = [...this.#palette];

    // パレットが2要素以上なら、記憶域をそのまま返す
    if (this.#storage !== undefined && this.#palette.length > 1) {
      // 配列を渡すので、次に書き換える前に複製する
      this.#sharesData = true;
      return { palette: entries, data: this.#storage.toLongs() };
    }

    // 1要素でもdataを書く形式なら、記憶域が無くてもゼロで埋めた配列を作る
    if (this.#alwaysHasData) {
      const bits = Math.max(this.#minBits, ceilLog2(this.#palette.length));
      const zeroed = BitStorage.createWith(bits, this.#entryCount, this.#spanning);
      return { palette: entries, data: zeroed.toLongs() };
    }

    return { palette: entries, data: undefined };
  }

  /**
   * NBTへ変換する
   * パレットの要素とdataの配列は複製して返すので、コンテナとは何も共有しない
   */
  toNbt(): NbtCompound {
    return this.#buildNbt(true);
  }

  /**
   * パレットの要素とdataの配列を複製せずにNBTへ変換する
   * チャンクの書き戻しで使う
   *
   * @internal
   */
  toNbtShared(): NbtCompound {
    return this.#buildNbt(false);
  }

  #buildNbt(detached: boolean): NbtCompound {
    const result = new NbtCompound();

    // パレットの要素は読んだときのまま書き出す
    // 型が混ざっていれば、Minecraftと同じく包んでCompoundのリストにする
    let paletteTag = paletteToList(this.#palette);
    // 呼び出し側へ返すときは、要素を共有しない
    if (detached) {
      paletteTag = paletteTag.copy();
    }

    // パレットが1要素ならdataは書かない
    // Minecraftと同じ振る舞い
    if (this.#storage !== undefined && this.#palette.length > 1) {
      let data = this.#storage.toLongs();

      // 呼び出し側へ返すときは、記憶域の配列を共有しない
      // 複製せずに渡すときは、次に書き換える前に複製する
      if (detached) {
        data = data.slice();
      } else {
        this.#sharesData = true;
      }

      result.set("data", new NbtLongArray(data));
    }

    result.set("palette", paletteTag);
    return result;
  }

  /** 添字の値を取り出す */
  get(index: number): NbtTag {
    this.#checkIndex(index);

    // 記憶域が無いということは、全エントリがパレットの0番目
    if (this.#storage === undefined) {
      return this.#palette[0];
    }

    return this.#palette[this.#storage.get(index)];
  }

  /**
   * 添字の値を書き換える
   * パレットに無ければ、渡したタグを複製して追加する
   */
  set(index: number, value: NbtTag): void {
    this.#checkIndex(index);
    this.#put(index, value, true);
  }

  /**
   * 添字の値を、呼び出し元が作ったばかりのタグに書き換える
   * パレットに足すときも複製しないので、呼び出し元はこのあとタグを変えないこと
   *
   * @internal
   */
  setOwned(index: number, value: NbtTag): void {
    this.#checkIndex(index);
    this.#put(index, value, false);
  }

  /** 調べ済みの添字の値を書き換える */
  #put(index: number, value: NbtTag, copy: boolean): void {
    const paletteLength = this.#palette.length;
    const paletteIndex = this.#indexOfOrAdd(value, copy);

    // 記憶域が無く、書き込む値も0番目なら何もしなくてよい
    if (this.#storage === undefined && paletteIndex === 0) {
      return;
    }

    try {
      this.#ensureStorage();

      // 指す添字が変わらなければ、中身は変わらない
      if (this.#storage!.get(index) === paletteIndex) {
        return;
      }

      this.#ownData();
    } catch (error) {
      // 記憶域を確保できなければ、足した要素を取り除いて呼ぶ前のままにする
      this.#palette.length = paletteLength;
      throw error;
    }

    this.#storage!.set(index, paletteIndex);
    this.#modified = true;
  }

  /**
   * 全エントリを1つの値で埋める
   * パレットもその1要素だけにする
   * パレットに無い値は渡したタグを複製して持つ
   */
  fill(value: NbtTag): void {
    // パレットがその値1つだけなら、中身は変わらない
    if (this.#palette.length !== 1 || !this.#palette[0].equals(value)) {
      this.#modified = true;
    }

    const kept = this.#palette[this.#indexOfOrAdd(value, true)];
    this.#palette.length = 0;
    this.#palette.push(kept);
    this.#storage = undefined;
  }

  /**
   * どのエントリからも参照されていないパレット要素を取り除き、添字を振り直す
   *
   * 大量の`set`を行う用途で遅くならないよう、明示的に呼んだときだけ実行する
   */
  compact(): void {
    if (this.#storage === undefined) {
      return;
    }

    const usedEntries = new Array<boolean>(this.#palette.length).fill(false);

    // どのパレット要素が実際に使われているかを数える
    for (let index = 0; index < this.#entryCount; index++) {
      usedEntries[this.#storage.get(index)] = true;
    }

    const compacted: NbtTag[] = [];
    const remap = new Int32Array(this.#palette.length);

    // 使われている要素だけを詰め直し、新しい添字を割り当てる
    for (let old = 0; old < this.#palette.length; old++) {
      if (!usedEntries[old]) {
        remap[old] = -1;
        continue;
      }

      remap[old] = compacted.length;
      compacted.push(this.#palette[old]);
    }

    if (compacted.length === this.#palette.length) {
      return;
    }

    const newBits = Math.max(this.#minBits, ceilLog2(compacted.length));
    const rebuilt = BitStorage.createWith(newBits, this.#entryCount, this.#spanning);

    // 新しい添字へ置き換えながら詰め直す
    for (let index = 0; index < this.#entryCount; index++) {
      rebuilt.set(index, remap[this.#storage.get(index)]);
    }

    this.#palette.length = 0;
    this.#palette.push(...compacted);
    this.#modified = true;

    if (compacted.length === 1) {
      // 1要素になったら記憶域を捨てる
      this.#storage = undefined;
    } else {
      this.#storage = rebuilt;
      this.#sharesData = false;
    }
  }

  /**
   * パレット内の位置を返す
   * 無ければ末尾へ追加し、`copy`がtrueなら複製を持つ
   */
  #indexOfOrAdd(value: NbtTag, copy: boolean): number {
    // パレットは高々4096要素なので線形探索で足りる
    for (let index = 0; index < this.#palette.length; index++) {
      if (this.#palette[index].equals(value)) {
        return index;
      }
    }

    let added = value;
    // 呼び出し元が持ち続けるタグは、あとで書き換えられても変わらないよう複製する
    if (copy) {
      added = value.copy();
    }

    this.#palette.push(added);
    return this.#palette.length - 1;
  }

  /** 記憶域の配列をほかと共有していれば複製する */
  #ownData(): void {
    // 共有している配列は書き換えない
    if (this.#sharesData && this.#storage !== undefined) {
      this.#storage = this.#storage.copy();
      this.#sharesData = false;
    }
  }

  /** 現在のパレット長に合うビット幅の記憶域を用意する */
  #ensureStorage(): void {
    const required = Math.max(this.#minBits, ceilLog2(this.#palette.length));

    if (this.#storage === undefined) {
      // これまで単一値だったので、全エントリが0番目のまま始まる
      this.#storage = BitStorage.createWith(required, this.#entryCount, this.#spanning);
      this.#sharesData = false;
      return;
    }

    if (this.#storage.bitsPerEntry >= required) {
      return;
    }

    // パレットが増えてビット幅が足りなくなったら、全体を詰め直す
    this.#storage = this.#storage.resize(required);
    this.#sharesData = false;
  }

  #checkIndex(index: number): void {
    // 記憶域が無いと小数の添字も読めてしまうので、整数でない値も弾く
    if (!Number.isInteger(index) || index < 0 || index >= this.#entryCount) {
      throw SpringNbtError.invalidArgument(
        `添字が範囲外: ${index} (0..${this.#entryCount - 1})`,
      );
    }
  }
}

/**
 * `count`個の値を表すのに必要な最小ビット数
 * 1なら0
 */
export function ceilLog2(count: number): number {
  let bits = 0;
  let capacity = 1;

  // 表せる個数を2倍にしながら数える
  // 32ビットのシフトは大きい数であふれ、ループが終わらなくなる
  while (capacity < count) {
    capacity *= 2;
    bits += 1;
  }

  return bits;
}

/**
 * 長さの合わないdataを読み、本来の幅へ詰め直した記憶域を返す
 *
 * 長さに合う幅のうち、パレットの長さを表せて、すべての添字がパレットに収まるものを探す
 * そのような幅が2つ以上あっても、どれで読んでも中身が同じなら読む
 *
 * @throws SpringNbtError そのような幅が無いか、幅によって中身が変わる場合（MALFORMED_DATA）
 */
function recoverStorage(
  data: BigInt64Array,
  bits: number,
  entryCount: number,
  spanning: boolean,
  paletteLength: number,
): BitStorage {
  const found: BitStorage[] = [];

  // 長さに合う幅を順に試す
  for (const candidate of BitStorage.widthsForLength(data.length, entryCount, spanning)) {
    // パレットの添字を表しきれない幅は対象外
    if (2 ** candidate < paletteLength) {
      continue;
    }

    const storage = BitStorage.fromLongsWith(data, candidate, entryCount, false, spanning);
    let fits = true;

    // すべての添字がパレットに収まる幅だけを残す
    for (let index = 0; index < entryCount; index++) {
      // パレットの外を指す添字があれば、この幅ではない
      if (storage.get(index) >= paletteLength) {
        fits = false;
        break;
      }
    }

    // 条件を満たす幅を候補に残す
    if (fits) {
      found.push(storage);
    }
  }

  // 幅によって中身が変わると値を取り違えうるので、読まない
  if (found.length === 0 || !hasSameContent(found)) {
    throw SpringNbtError.malformed(
      `dataの長さ${data.length}に合うビット幅が無いか、幅によって中身が変わる` +
        `（候補${found.length}個、パレット${paletteLength}要素）`,
    );
  }

  return found[0].resize(bits);
}

/**
 * 異種リストの要素を包むCompoundか
 * 空のキー1つだけを持つものがそれに当たる（MinecraftのListTagと同じ判定）
 */
function isListWrapper(tag: NbtTag): boolean {
  if (!(tag instanceof NbtCompound)) {
    return false;
  }

  return tag.size === 1 && tag.containsKey("");
}

/**
 * 異種リストの包みを外す
 * 包みでなければそのまま返す
 */
function unwrapListElement(tag: NbtTag): NbtTag {
  if (isListWrapper(tag)) {
    return (tag as NbtCompound).get("");
  }

  return tag;
}

/**
 * パレットの要素をリストへ詰める
 *
 * 要素の型がすべて同じならその型のリストにする
 * 1つでも違えば、Minecraftと同じくCompoundのリストにして、Compoundでない要素と包みに見える要素を包む
 */
function paletteToList(entries: readonly NbtTag[]): NbtList {
  let elementType = entries[0].type;

  // 先頭と型の違う要素があるか調べる
  for (const entry of entries) {
    // 1つでも違えば、異種リストとしてCompoundのリストにする
    if (entry.type !== elementType) {
      elementType = TagType.Compound;
      break;
    }
  }

  const result = new NbtList(elementType);

  // 要素を順にリストへ入れる
  for (const entry of entries) {
    // Compoundのリストでは、Compoundでない要素と包みに見える要素を包む
    if (elementType === TagType.Compound && (!(entry instanceof NbtCompound) || isListWrapper(entry))) {
      const wrapper = new NbtCompound();
      wrapper.set("", entry);
      result.add(wrapper);
    } else {
      result.add(entry);
    }
  }

  return result;
}
