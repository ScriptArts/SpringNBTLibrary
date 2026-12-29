# 10. NBTバイナリ形式

NBT (Named Binary Tag)の読み書き仕様。**このレイヤはMinecraftのバージョンに一切依存しない。**
バージョン検査は[30 チャンク形式](30-chunk-format.md)以降でのみ行う。

前提: [00 共通規約](00-conventions.md)（ビッグエンディアン、エラー分類、安全上限）

---

## 1. タグ型

| ID | 論理型名 | 型名 (C#/Java/TypeScript/Python) | ペイロード |
|---:|---|---|---|
| 0  | `End`       | —              | なし |
| 1  | `Byte`      | `NbtByte`      | `i8` 1バイト |
| 2  | `Short`     | `NbtShort`     | `i16` 2バイト |
| 3  | `Int`       | `NbtInt`       | `i32` 4バイト |
| 4  | `Long`      | `NbtLong`      | `i64` 8バイト |
| 5  | `Float`     | `NbtFloat`     | `f32` 4バイト (IEEE 754 binary32) |
| 6  | `Double`    | `NbtDouble`    | `f64` 8バイト (IEEE 754 binary64) |
| 7  | `ByteArray` | `NbtByteArray` | `i32`長さ + `i8` × 長さ |
| 8  | `String`    | `NbtString`    | `u16`バイト長 + MUTF-8バイト列 |
| 9  | `List`      | `NbtList`      | `u8`要素型ID + `i32`個数 + ペイロード × 個数 |
| 10 | `Compound`  | `NbtCompound`  | 名前付きタグの並び + `TAG_End` (0x00) |
| 11 | `IntArray`  | `NbtIntArray`  | `i32`長さ + `i32` × 長さ |
| 12 | `LongArray` | `NbtLongArray` | `i32`長さ + `i64` × 長さ |

`End`は値として持てないため、対応する型は無い。
Rustは型を分けず、`NbtTag`列挙の`NbtTag::Byte(i8)`のようなバリアントで表す。
独立した型を持つのは`NbtString` / `NbtList` / `NbtCompound`だけである。

未知のタグID（13以上、または負値）を読んだ場合は`MALFORMED_DATA`。

### 1.1 名前付きタグ

`TAG_Compound`の中身は「名前付きタグ」の並びで、各要素はタグID・名前・ペイロードの3つからなる。
名前はバイト長とMUTF-8のバイト列で表すので、並びは次の4項目になる。

```
u8   タグID
u16  名前のバイト長      -- タグIDが 0 (TAG_End) の場合は名前ごと存在しない
...  MUTF-8 の名前
...  ペイロード
```

`TAG_End`は1バイトの`0x00`のみで、名前もペイロードも持たない。

### 1.2 長さフィールドの検証

`ByteArray` / `IntArray` / `LongArray` / `List`の長さは`i32`（符号付き）である。

- 負値 → `MALFORMED_DATA`
- 長さ × 要素バイト数が残り入力バイト数を超える → 確保する前に`MALFORMED_DATA`

この先行検証により、`0x7FFFFFFF`を宣言しただけの数バイトの入力でメモリを枯渇させられない。

---

## 2. 文字列: MUTF-8

NBTの文字列はUTF-8ではなく**Modified UTF-8 (MUTF-8)** である。
Javaの`DataInput.readUTF` / `DataOutput.writeUTF`と同じ符号化で、標準UTF-8と次の2点が異なる。

| 対象 | 標準UTF-8 | MUTF-8 |
|---|---|---|
| `U+0000` | `00`（1バイト） | `C0 80`（2バイト） |
| `U+10000`〜`U+10FFFF` | 4バイト1シーケンス | サロゲートペアに分解し、3バイト × 2（CESU-8） |

符号化規則は次のとおり。

```
U+0001 .. U+007F   ->  0xxxxxxx                                  (1 バイト)
U+0000, U+0080 ..
       U+07FF      ->  110xxxxx 10xxxxxx                         (2 バイト)
U+0800 .. U+FFFF   ->  1110xxxx 10xxxxxx 10xxxxxx                (3 バイト)
U+10000 ..         ->  上位/下位サロゲートへ分解し、各々を 3 バイトで符号化
```

長さフィールドは**符号化後のバイト数**を表す`u16`であり、最大65535バイト。
文字数ではないことに注意する。書き込み時に65535を超えたら`INVALID_ARGUMENT`。

### 2.1 復号時の扱い

- 孤立サロゲート（対にならない`U+D800`〜`U+DFFF`）は**そのまま保持する**。
  Minecraftの実データには通常現れないが、破損データが知らないうちに変換されるとラウンドトリップでバイトが変わってしまうため、失われないようにする。
- 冗長な符号化（例: `U+0041`を2バイトで表現）は`MALFORMED_DATA`とする。
  ただし`U+0000`の`C0 80`はMUTF-8として正当なので受理する。
- 継続バイトが`10xxxxxx`でない、途中で入力が尽きた → `MALFORMED_DATA`

### 2.2 Compoundのキー

`TAG_Compound`のキーもMUTF-8の文字列だが、**値と違い孤立サロゲートを許さない**。
UTF-8へ写せないキーを読んだ場合は`MALFORMED_DATA`とする。
APIで孤立サロゲートを含むキーを設定しようとした場合は`INVALID_ARGUMENT`とする（書き出すと読み戻せなくなるため）。

Minecraftが書き出すキーは実際にはASCIIの識別子のみであり、そこに孤立サロゲートが現れるのはデータ破損を意味する。
また、キーをすべての言語で「ただの文字列」として扱えると、マップ型をそのまま使えるという実装上の大きな利点がある。

Pythonの`str`は対になったサロゲートと補助文字を別の値として持てる。
ほかの言語と同じになるように、キーを設定するときも引くときも、対になったサロゲートを補助文字にまとめる。

### 2.3 各言語での保持方法

| 言語 | 内部表現 | 孤立サロゲートの扱い |
|---|---|---|
| C# | `string`（UTF-16） | そのまま保持できる |
| Java | `String`（UTF-16） | そのまま保持できる |
| TypeScript | `string`（UTF-16） | そのまま保持できる |
| Python | `str`（コードポイント列） | サロゲートを単独の文字として保持できる |
| Rust | `String`（UTF-8） | UTF-8に写せないため、専用の表現へ退避する |

RustだけはUTF-8の不変条件があるため、`NbtString`を次の2形態の型として定義する。

```
enum NbtString {
    Text(String),         // UTF-8として表せる通常の文字列。実データはほぼすべてこちら
    Surrogates(Vec<u16>), // UTF-8に写せないUTF-16コード単位の列
}
```

通常の入力では常に`Text`になる。

---

## 3. ファイル形式とルートタグ

`NbtFormat`は2種類。

| 値 | 用途 | ルートの構造 |
|---|---|---|
| `Java` | `level.dat`、チャンク、`.nbt`ファイル全般 | `u8`タグID(=10) + `u16`名前長 + 名前 + Compoundペイロード |
| `Network` | 1.20.2以降のネットワークプロトコル | `u8`タグID(=10) + Compoundペイロード（**名前なし**） |

`Java`形式のルート名は通常空文字列だが、値は保持し、書き込み時にそのまま出力する。
ルートタグが`TAG_Compound`以外だった場合は`MALFORMED_DATA`。

読み書きに使うAPIは次の論理APIに統一する。

```
NbtIo.read_file(path, options)        -> NamedTag
NbtIo.read_bytes(bytes, options)      -> NamedTag
NbtIo.write_file(path, named_tag, options)
NbtIo.write_bytes(named_tag, options) -> bytes

NamedTag { name: String, tag: NbtCompound }
```

`read_bytes`は入力を1つのNBTとして読む。
ルートタグの後にバイトが残っていたら`MALFORMED_DATA`とする。
読み違えを見逃さず、エラーとして知らせるためである。

### 3.1 連なったNBTを読む

1つのバイト列にNBTが複数並んでいることがある。
この形は`read_bytes`では読めないので、専用のAPIを用意する。

```
NbtIo.read_bytes_at(bytes, offset, options)  -> NbtReadResult
NbtIo.read_bytes_all(bytes, options)         -> NamedTag の一覧

NbtReadResult { tag: NamedTag, end: 整数 }
```

`read_bytes_at`は`offset`からNBTを1つ読み、読み終わった直後の位置を`end`に入れて返す。
`end`を次の`offset`として渡せば、順に読み進められる。

```
offset = 0
while offset < len(bytes):
    result = read_bytes_at(bytes, offset)
    使う(result.tag)
    offset = result.end
```

`read_bytes_all`は入力を使い切るまで読み、読んだ順に並べて返す。
空のバイト列は「0個」であってエラーではない。

| 条件 | 結果 |
|---|---|
| `offset`が負、または入力長を超える | `INVALID_ARGUMENT` |
| `read_bytes_at`に圧縮を指定した | `INVALID_ARGUMENT` |
| 途中で入力が尽きた | `MALFORMED_DATA` |

**`read_bytes_at`の位置は渡したバイト列そのものを指す。**
展開すると位置が変わってしまうので、圧縮されたデータは扱えない。
`read_bytes_all`は位置を返さないので、入力全体に1回かかった圧縮であれば展開してから読む。

---

## 4. 圧縮

`Compression`は4値。

| 値 | 内容 | 判定に使う先頭バイト |
|---|---|---|
| `None` | 無圧縮 | `0x0A`（TAG_CompoundのID） |
| `Gzip` | RFC 1952 | `1F 8B` |
| `Zlib` | RFC 1950 (zlibラッパ付きdeflate) | `78`（`78 01` / `78 9C` / `78 DA` など） |
| `Auto` | 読み込み時のみ指定可。上記から自動判定 | — |

`Auto`は先頭2バイトで判定する。

1. `1F 8B` → `Gzip`
2. 先頭バイトの下位4bitが`8`（=deflate圧縮法）、かつ先頭2バイトを`u16`ビッグエンディアンとして読んだ値が31の倍数 → `Zlib`
3. 先頭バイトが`0x0A` → `None`
4. いずれでもない → `MALFORMED_DATA`

書き込み時に`Auto`を指定した場合は`INVALID_ARGUMENT`。
`level.dat`の既定は`Gzip`、リージョン内チャンクの既定は`Zlib`（→ [20](20-anvil-region.md)）。

### 4.1 展開

`Gzip`と`Zlib`は次の決まりで展開する。
リージョン内のチャンクの展開にも同じ決まりを当てる。

| 入力 | 結果 |
|---|---|
| 途中で尽きている、チェックサムや長さが合わない、ヘッダーが壊れている、辞書を使うzlib | `MALFORMED_DATA` |
| gzipのメンバーの直後が`1f 8b 08`で始まり、残りが10バイト以上ある | 次のメンバーとして展開し、前の結果につなぐ。展開できなければ`MALFORMED_DATA` |
| 上の条件に当たらないバイトがgzipの後ろにある | 無視する |
| zlibの後ろにバイトがある | 無視する |

圧縮データの後ろの余りを無視するのは、Minecraftが使うJavaの標準の挙動に合わせるためである。
展開したあとのNBTに余りがあるかは、3章の決まりで調べる。

gzipのヘッダーは、予約されたフラグが立っていれば壊れているとみなす。
ヘッダーのCRC（FHCRC）がある場合は照合する。

### 4.2 展開後の大きさの上限

`max_decompressed_size`は、圧縮データを展開しながら調べる。超えた時点で打ち切り、`LIMIT_EXCEEDED`にする。
gzipに複数のメンバーがある場合は、合計で数える。
無圧縮の入力には当てない。

超えた時点で打ち切るので、それより後ろが壊れていても`LIMIT_EXCEEDED`になる。
ただし、上限を超える出力と壊れた箇所が圧縮データの同じ1バイトの中にあるときは、`LIMIT_EXCEEDED`と`MALFORMED_DATA`のどちらになるかを決めない。標準のzlibでは区別できない言語があるためである。

---

## 5. 正準書き出し (Canonical Writer)

ラウンドトリップ検証を成立させるため、書き出しは**一意**でなければならない。

- `NbtCompound`は**挿入順**で書き出す。ソートしない
- `NbtList`の要素型IDは、リストが持つ要素型をそのまま書く。要素が1つ以上あればその型、要素型が決まっていない空リストなら`End`(0)になる
- `f32` / `f64`はNaNも含めビットパターンをそのまま書く（正規化しない）
- 圧縮は結果バイト列が実装依存になるため、**ラウンドトリップ検証は展開後のバイト列で行う**

空の`NbtList`の要素型については、読み込んだ値が`End`以外（例: 実装によっては`Byte`）だった場合も**読んだ値をそのまま保持して書き戻す**。Minecraft側が生成した値を損なわないため。

入れ子の深さが`max_depth`を超えるタグは書き出さず、`LIMIT_EXCEEDED`にする。
数え方は読み込みと同じで、ルートのCompoundが1段目になる。中の値やリストの要素は、入れ物より1段深くなる。

---

## 6. 読み書きオプション

```
NbtReadOptions {
    format: NbtFormat = Java
    compression: Compression = Auto
    max_depth: i32 = 512
    max_decompressed_size: i64 = -1   // -1は無制限。圧縮データを展開するときだけ調べる
}

NbtWriteOptions {
    format: NbtFormat = Java
    compression: Compression = Gzip
    max_depth: i32 = 512
}
```

---

## 7. コンテナ型の振る舞い

### 7.1 `NbtCompound`

- **挿入順を保持**するマップ（Rust: `IndexMap`相当の自前実装 / C#: `OrderedDictionary`相当 / Java: `LinkedHashMap` / TypeScript: `Map` / Python: `dict`）
- 同名キーの再設定は**位置を維持したまま値を置き換える**
- 型付き取得子`get_int(key)`等は、キーが無い場合と型が違う場合を区別する
  - キーが無い → `None` / `null`を返す取得子（`opt_int`）と、エラーにする取得子（`get_int`）の両方を用意する
  - 型が違う → 常に`UNEXPECTED_TAG_TYPE`
- 型付き設定子`set_int(key, value)`等を、取得子と対で用意する
  - `set(key, NbtInt(42))`と書かずに済ませるための糖衣であり、動きは`set`と同じ
  - 真偽値は専用型が無いので、`set_bool`は`TAG_Byte`の0 / 1として書く
  - 対象は`byte` `short` `int` `long` `float` `double` `bool` `string` `byte_array` `int_array` `long_array`の11種

### 7.2 `NbtList`

- 要素型は1つに強制される。異なる型を追加しようとしたら`UNEXPECTED_TAG_TYPE`
- 空リストの要素型は`End`
- 空リストに最初の要素を追加すると、要素型がその型に確定する
- 全要素を削除しても、確定済みの要素型は**維持する**（読み書きの往復で型が消えないように）
- 範囲外の位置への挿入と差し替えは失敗させ、そのとき要素型を確定させない。失敗の返し方は言語の作法に合わせる（→ [言語ごとの差異](../features.md#言語ごとの差異)）

### 7.3 等値比較と複製

どのタグ型も値としての等値比較と深い複製を提供する。
言語ごとの綴りは[API対応表](../api/nbt.md)を参照。

等値比較の規則は全言語で同じでなければならない。

| 対象 | 規則 |
|---|---|
| タグ型が違うもの同士 | 値が同じでも**等しくない**（`NbtInt(1)` ≠ `NbtShort(1)`） |
| `Float` / `Double` | 値ではなく**ビットパターン**で比べる。`NaN`同士は等しく、`+0.0`と`-0.0`は等しくない |
| 配列 | 長さと、同じ位置の要素がすべて一致すること |
| `NbtList` | 要素型が一致し、同じ位置の要素がすべて一致すること |
| `NbtCompound` | キーと値が**挿入順も含めて**一致すること |

`Float` / `Double`をビットパターンで比べるのは、正準書き出し（5章）がビットパターンをそのまま書くためである。
値で比べると、「等しいのに書き出すと違うバイト列になる」組み合わせが生じる。

`NbtCompound`の並び順を等価性に含めるのも同じ理由で、順序が違えば書き出したバイト列も違う。

複製は**深いコピー**とする。複製したタグをいくら書き換えても元に影響しない。

### 7.4 人が読むための表現

どの型もデバッグ用の文字列表現を持つ（C# `ToString` / Java `toString` / TypeScript `toString` / Python `__repr__` / Rust `Debug`）。
Rustでは、`NbtString` / `NbtList` / `NbtCompound`が`Display`も実装する。

**中身の形式は決めない。** 言語ごとの作法に合わせてよい。
決めるのは「どの型にも用意する」ことだけである。

機械が読む形式が要るなら[SNBT](11-snbt.md)を使う。
こちらは形式を定めており、全言語で同じ文字列になる。

---

## 8. 関連

- SNBTテキスト表現 → [11 SNBT](11-snbt.md)
