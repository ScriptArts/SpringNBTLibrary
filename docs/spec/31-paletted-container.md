# 31. パレット付きコンテナとBitStorage

セクション内のブロック状態・バイオームを格納する形式。
本ライブラリで最も間違いやすい箇所なので、ビット演算を厳密に定める。

前提: [30 チャンク形式](30-chunk-format.md)

---

## 1. 構造

```
block_states: {
    palette: [ {"": "minecraft:stone"}, {id: "minecraft:oak_stairs", properties: {facing: "north", …}} ],
    data: [L; ...]        // パレットが1要素のときは存在しない
}
```

ブロックのパレット要素の形と、文字列とCompoundが混ざったときのリストの書き方は、[30 チャンク形式 2.1](30-chunk-format.md#21-ブロック状態のパレット要素)で定める。

1.17までの形式（[30 7.3](30-chunk-format.md#73-113117の形式c1c3)）では、ブロックをセクションの直下の`Palette`と`BlockStates`で持つ。
添字の並びとビット幅の決め方は`block_states`と同じだが、次の2点が違う。

- `BlockStates`は、パレットが1要素のときも必ずある。1要素ならビット幅4で、256 longがすべて0になる
- 1.15までは値が64bitの境目をまたぐ詰め方（→ 2.3）を使う

バイオームはパレット付きコンテナではなくチャンクの`Biomes`に数値のIDの配列で持つ。

`data`はパレットへの添字を64bit整数の配列へ詰めたもの。

| 用途 | 要素数 | 添字の並び順 | ビット幅 | パレット上限 |
|---|---:|---|---|---:|
| `block_states` | 4096 | `y*256 + z*16 + x` | `max(4, ceil_log2(len))` | 4096 |
| `biomes`（26.3まで） | 64 | `y*16 + z*4 + x` | `max(1, ceil_log2(len))` | 64 |
| `biomes`（26.4以降） | 4096 | `y*256 + z*16 + x` | `max(1, ceil_log2(len))` | 4096 |

`x` `y` `z`はセクション内の相対座標。ブロックと26.4以降のバイオームは0..15、26.3までのバイオームは0..3（1エントリが4×4×4ブロック）。

バイオームのビット幅の下限は26.4以降の形式でも1で、ブロックの4とは違う。
生成途中のチャンクなどが持つ`noise_biomes`は、26.3までの`biomes`と同じ64要素のコンテナである（→ [30 7.6](30-chunk-format.md#76-264以降の形式c6)）。

`ceil_log2(n)`は「`n`個の値を表すのに必要な最小ビット数」で、`n = 1`のとき0を返す。

```
ceil_log2(1) = 0
ceil_log2(2) = 1
ceil_log2(3) = 2
ceil_log2(4) = 2
ceil_log2(5) = 3
...
ceil_log2(4096) = 12
```

したがってブロックのビット幅は4..12、バイオームのビット幅は26.3までが1..6、26.4以降が1..12になる。

パレットが1要素のとき`data`は存在しない（全エントリがその1種類）。
逆に`data`があるのにパレットが1要素の場合は、`data`を無視せず読み、全要素が0であることを確認する。

---

## 2. ビット詰め（跨ぎなし）

1.16以降、添字は64bit境界を跨がない。
1つの`i64`に入りきらない分は、その`i64`の残りビットを未使用のまま捨て、次の`i64`の最下位ビットから始める。

```
values_per_long = 64 / bits             (整数除算。切り捨て)
long_count      = ceil(entry_count / values_per_long)

entry i の位置:
    long_index = i / values_per_long    (整数除算)
    bit_offset = (i % values_per_long) * bits

読み出し:
    value = (data[long_index] >>> bit_offset) & ((1 << bits) - 1)

書き込み:
    mask = ((1 << bits) - 1) << bit_offset
    data[long_index] = (data[long_index] & ~mask) | ((value << bit_offset) & mask)
```

`>>>`は論理右シフトであること。`i64`は符号付きなので、算術シフトを使うと最上位ビット付近の値がおかしくなる。

| 言語 | 論理右シフトの書き方 |
|---|---|
| Rust | `(v as u64) >> n`（`u64`へキャストしてからシフト） |
| C# | `(long)((ulong)v >> n)` |
| Java | `v >>> n` |
| TypeScript | `BigInt.asUintN(64, v) >> n`（`bigint`は`>>>`を使えないので、符号なし64bitへ直してからシフト） |
| Python | `(v & 0xFFFFFFFFFFFFFFFF) >> n` |

Pythonは整数が無限精度なので、`i64`として扱う箇所では読み込み時に符号付き64bitへ、書き込み時に符号なし64bitへ明示的に変換する。

### 2.1 実データで確認した組み合わせ

Java版26.3の実ワールド（83,544セクション = 167,088個のコンテナ）を走査した結果、上式で求めた`long_count`はすべて実際の`data`の長さと一致した。

| コンテナ | パレット長 | bits | `data`の長さ | 出現数 |
|---|---:|---:|---|---:|
| `biomes` | 1 | — | **無し** | 72,167 |
| `block_states` | 1 | — | **無し** | 68,634 |
| `block_states` | 2〜16 | 4 | 256 long | 13,513 |
| `biomes` | 2 | 1 | 1 long | 10,285 |
| `block_states` | 17〜32 | 5 | 342 long | 1,191 |
| `biomes` | 3〜4 | 2 | 2 long | 1,092 |
| `block_states` | 33〜64 | 6 | 410 long | 206 |

パレットの要素の形は次のとおりだった。

| コンテナ | 要素の形 | 出現数 |
|---|---|---:|
| `block_states` | 文字列（すべて文字列のリスト） | 155,363 |
| `block_states` | `{"": <文字列>}`（混ざったリストの中の文字列） | 45,241 |
| `block_states` | `{id, properties}` | 22,274 |
| `biomes` | 文字列 | 96,016 |

26.4以降の形式もJava版26.4.1で生成したワールド（4,095チャンク）を走査し、すべてのコンテナで上式と一致することを確かめた。バイオームは次のとおりだった。

| コンテナ | パレット長 | bits | `data`の長さ | 出現数 |
|---|---:|---:|---|---:|
| `biomes` | 1 | — | **無し** | 80,044 |
| `biomes` | 2 | 1 | 64 long | 2,649 |
| `biomes` | 3〜4 | 2 | 128 long | 211 |
| `noise_biomes` | 1 | — | **無し** | 7,903 |
| `noise_biomes` | 2 | 1 | 1 long | 879 |
| `noise_biomes` | 3〜4 | 2 | 2 long | 114 |

`spec/tools/scan_world.py`がこの検証を行う。仕様を変えたら必ず実ワールドで再確認すること。

### 2.2 具体例

ブロック（4096エントリ）でパレットが5要素の場合は次のようになる。

```
bits            = max(4, ceil_log2(5)) = max(4, 3) = 4
values_per_long = 64 / 4 = 16
long_count      = ceil(4096 / 16) = 256      -- 端数なし。全ビット使用
```

パレットが17要素の場合は次のようになる。

```
bits            = max(4, ceil_log2(17)) = 5
values_per_long = 64 / 5 = 12                -- 60 ビット使用、上位 4 ビットは未使用
long_count      = ceil(4096 / 12) = 342
```

最後の`i64`には`4096 - 341*12 = 4`個しか入らないため、残り8スロット分のビットはゼロで埋める。

### 2.3 またぐ詰め方（1.15まで）

1.15まで（DataVersion `2528`以下。[30 7.1](30-chunk-format.md#71-世代の表)の世代C1とC2）は、添字を隙間なく並べ、値が64bitの境目をまたぐ。

```
long_count = ceil(entry_count * bits / 64)

entry i の位置:
    bit_index  = i * bits
    long_index = bit_index / 64         (整数除算)
    bit_offset = bit_index % 64

読み出し:
    value = data[long_index] >>> bit_offset
    bit_offset + bits > 64 なら:
        value = value | (data[long_index + 1] << (64 - bit_offset))
    value = value & ((1 << bits) - 1)
```

書き込みも同じ位置に書き、境目をまたぐ値は収まらない上位のビットを次の`i64`の最下位ビットから書く。
シフトはどれも符号なし64bitとして行う（論理右シフトの書き方は2章の表のとおり）。

ビット幅が4、8、16のように64を割り切る値なら、どちらの詰め方でも同じ配列になる。
それ以外のビット幅では`data`の長さが変わる。ブロック（4096エントリ）でビット幅5なら、またぐ詰め方は320 long、またがない詰め方は342 longになる。

実ワールドで、詰め方によって長さが変わるビット幅のセクションを調べると、C1の32,468とC2の1,556はまたぐ詰め方の長さ、C3の31,745はまたがない詰め方の長さと一致した。
またぐ詰め方はDataVersion 2230まで、またがない詰め方は2567から観測した。

---

## 3. 読み込み時の検証

1. `palette`が空 → `MALFORMED_DATA`
2. `data`の長さが上式の`long_count`と一致しない → `MALFORMED_DATA`
   - ただし寛容モードのときは、3.1の方法でビット幅を逆算して読む
3. 取り出した添字が`palette`の範囲外 → `MALFORMED_DATA`

いずれの場合も、エラーを出さずに0番目のパレット要素で代替してはならない。破損したデータを、そうと分からない形で書き戻してしまうため。

### 3.1 寛容モード

`ChunkReadOptions.lenient_bit_storage = true`は、第三者ツールが書いたデータを救済する。
`data`の長さが上式と合わないときは、次の条件をすべて満たすビット幅を1〜31から探す。

- その幅で詰めた長さが`data`の長さと同じ
- パレットの長さを表せる（`2^bits >= パレット長`）
- 読み出した添字がすべてパレットの範囲に収まる

ちょうど1つに決まれば、その幅で読む。読んだ値は本来の幅（1章の式）へ詰め直して持つので、書き戻すと正しい長さになる。
0個か2個以上なら`MALFORMED_DATA`。
64エントリのバイオームは、3ビットと4ビットがどちらも4 longになるため、値によっては決まらない。

`BitStorage.from_longs`を寛容モードで直接呼ぶ場合はパレットが分からないので、長さに合う幅が1つだけのときに読み、2つ以上なら`MALFORMED_DATA`にする。

---

## 4. 書き込み時のビット幅再計算

`set`でパレットに新しい要素を追加した結果、ビット幅が変わる場合は、`data`配列全体を新しいビット幅で詰め直す。

```
新しい bits を求める
  -> 変わらなければ該当エントリだけ書き換える
  -> 変わったら long_count を求め直し、全 entry_count 個を読み直して新配列へ詰める
```

パレットの要素が同じかは、NBTタグの等値（[10 7.3](10-nbt-binary.md#73-等値比較と複製)）で判定する。型、値、要素の並びがすべて一致すれば同じ要素である。

**未使用パレットの掃除**（`compact()`）: どのエントリからも参照されていないパレット要素を取り除き、添字を振り直す。ビット幅が縮む場合は詰め直す。
`compact()`は明示的に呼んだときだけ行い、`set`のたびに自動実行はしない（大量の`set`を行う用途で著しく遅くなるため）。

### 4.1 キーの並び順

チャンクから読んだコンテナは読んだときのキーの並びのまま書き戻す。
`data`と`palette`のほかのキーがあれば、それも値ごと残す。

- パレットが1要素になって`data`が要らなくなったら、`data`だけを除く
- 読んだときに`data`があったコンテナで、`data`がまた要るようになったら、読んだときの位置へ戻す
- 読んだときに無かった`data`を足すとき（1要素のパレットに新しい要素を追加したとき）は、`data`を先、`palette`を後に置き、ほかのキーをその後ろに続ける
- チャンクを通さずに`PalettedContainer.to_nbt`で書き出すときは、`data`、`palette`の順にする

Minecraft 26.3が実際に書き出したデータを走査したところ、`block_states` / `biomes`のどちらも例外なく`data`、`palette`の順だった。26.4.1のデータでも同じだった。

| コンテナ | キーの並び | 出現数 |
|---|---|---|
| `block_states` | `palette`のみ（`data`無し） | 68,634 |
| `block_states` | `data`, `palette` | 14,910 |
| `biomes` | `palette`のみ（`data`無し） | 72,167 |
| `biomes` | `data`, `palette` | 11,377 |

1.19と1.20.1の実ワールドには、`palette`、`data`の順のコンテナもあった。

NBTのcompoundは挿入順を保持するため、並びが変わると内容が同じでもバイト列が変わる。
触っていないセクションを書き戻しても元と一致させるために、並び順まで仕様として定める。

---

## 5. 論理API

ビット幅は1〜31とする。32ビット幅の値はC#やJavaの`int`に収まらない。
`BitStorage.create`と`from_longs`のビット幅、`PalettedContainer`の`min_bits`が範囲外なら`INVALID_ARGUMENT`。
Rustの`PalettedContainer.filled`はエラーを返せないので、最初の`set`で`INVALID_ARGUMENT`になる。

`set` / `fill` / `compact`で中身が変わると、コンテナに変更の印が付く。`Chunk.is_modified`はこの印も見る（→ [30 1.2](30-chunk-format.md#12-変更の検出と書き出した値の独立)）。

コンテナを書き換えても、読み込みに使ったNBTや書き出したNBTの配列は変わらない。
`PalettedContainer.from_nbt`は`data`の配列を複製して持ち、`to_nbt`は複製を返す。
言語によっては、チャンクの読み込みを速くするために複製を後回しにし、書き換える直前に複製する。

```
PalettedContainer<T>
    entry_count() -> i32                 -- 4096か、26.3までのバイオームなら64
    palette() -> List<T>                 -- 読み取り専用ビュー
    bits_per_entry() -> i32
    get(index) -> T
    set(index, value)
    fill(value)
    compact()                            -- 未使用パレット要素を除去して詰め直す
    to_nbt() -> NbtCompound
    from_nbt(nbt, entry_count, min_bits) -> PalettedContainer<T>
```

`min_bits`は`block_states`なら4、`biomes`なら1。
座標から`index`への変換はセクション側（[30](30-chunk-format.md)）の責務とする。
