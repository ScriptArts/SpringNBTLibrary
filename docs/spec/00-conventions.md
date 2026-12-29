# 00. 共通規約

本書はSpringNBTLibraryの全言語実装が従う共通規約を定める。
各言語の実装は本書と本ディレクトリ配下の仕様書を唯一の拠り所とする。

- 対象: 1.13の正式版（DataVersion `1519`）以降のワールド形式。形式の世代ごとに、読んだときの形式のまま読み書きする（→ [30 7章](30-chunk-format.md#7-形式の世代)、[40 5章](40-world-layout.md#5-261より前の構成)）
- 検証: Minecraft Java版26.4.1（DataVersion `5141` / Protocol `779`）の実データと、1.13.2から26.3までの各バージョンの実データ
- 1.13より前の形式のワールド改変と、バージョン間の変換は非サポート（→ [07 バージョンポリシー](../guide/07-version-policy.md)）

---

## 1. 用語

| 用語 | 意味 |
|---|---|
| タグ (Tag) | NBTの値の単位。13種の型を持つ |
| ルートタグ | ファイル／バイト列の最上位タグ。Java版では常にTAG_Compound |
| リージョン | 32×32チャンクをまとめた`.mca`ファイル |
| セクタ (Sector) | リージョンファイル内の4096バイト単位のブロック |
| チャンク (Chunk) | 16×16ブロック、Y方向はワールド全高の縦柱 |
| セクション (Section) | チャンクをY方向に16ブロックずつ区切った16×16×16の立方体 |
| パレット (Palette) | セクション内で使われるブロック状態／バイオームの一覧 |
| ビットストレージ (BitStorage) | パレット添字を64bit整数配列に詰めた表現 |
| 論理名 | 言語をまたいで同一の概念を指す名前。本仕様書での表記 |

---

## 2. バイト順と数値型

NBTおよびAnvilのすべての多バイト数値はビッグエンディアン、整数は2の補数表現の符号付き、浮動小数点はIEEE 754とする。

論理型と各言語の対応は以下で固定する。

| 論理型 | ビット幅 | C# | Java | TypeScript | Python | Rust |
|---|---|---|---|---|---|---|
| `i8`  | 8  | `sbyte`  | `byte`   | `number`（範囲検証あり） | `int`（範囲検証あり） | `i8`  |
| `i16` | 16 | `short`  | `short`  | `number`（範囲検証あり） | `int`（範囲検証あり） | `i16` |
| `i32` | 32 | `int`    | `int`    | `number`（範囲検証あり） | `int`（範囲検証あり） | `i32` |
| `i64` | 64 | `long`   | `long`   | **`bigint`** | `int`（範囲検証あり） | `i64` |
| `f32` | 32 | `float`  | `float`  | `number`（f32に丸めて保持） | `float`（f32に丸めて保持） | `f32` |
| `f64` | 64 | `double` | `double` | `number` | `float` | `f64` |

配列型は次のとおり。

| 論理型 | C# | Java | TypeScript | Python | Rust |
|---|---|---|---|---|---|
| `i8[]`  | `sbyte[]` | `byte[]` | `Int8Array`     | `list[int]` | `Vec<i8>`  |
| `i32[]` | `int[]`   | `int[]`  | `Int32Array`    | `list[int]` | `Vec<i32>` |
| `i64[]` | `long[]`  | `long[]` | `BigInt64Array` | `list[int]` | `Vec<i64>` |

**幅を持たない言語での注意点**

- Pythonは整数幅を持たないため、構築時と書き込み時の双方で範囲検証を行い、範囲外なら`ErrorCode.INVALID_ARGUMENT`を送出する。
  配列から取り出した`list`の要素は後から書き換えられるので、バイナリとSNBTへ書き出すときにも型と範囲を調べる。
  `f32`は`struct.pack('>f', ...)`相当の丸めを構築時に適用する
- TypeScriptの`number`は倍精度で、`i32`までは正確だが`i64`を表せない。
  そのため、`i64`だけは`bigint`を使う。
  `i8` / `i16` / `i32`は`number`のまま範囲検証を行い、`f32`は`Math.fround`で丸める

---

## 3. 命名変換規則

論理名は型名を`PascalCase`、メンバ名を`snake_case`、定数を`SCREAMING_SNAKE_CASE`で表記する。
各言語実装はこの論理名から下表の規則で機械的に変換した名前を用いる。
`spec/tools/check_docs_sync.py`はこの規則を使って全言語の公開APIを論理名へ変換して比べる。

| 種別 | 論理名 | C# | Java | TypeScript | Python | Rust |
|---|---|---|---|---|---|---|
| 型・列挙 | `NbtCompound` | `NbtCompound` | `NbtCompound` | `NbtCompound` | `NbtCompound` | `NbtCompound` |
| 列挙の値 | `LongArray` | `LongArray` | `LONG_ARRAY` | `LongArray` | `LONG_ARRAY` | `LongArray` |
| 関数・メソッド | `read_file` | `ReadFile` | `readFile` | `readFile` | `read_file` | `read_file` |
| 取得子 | `data_version` | `DataVersion`（プロパティ） | `dataVersion()` | `dataVersion`（getter） | `data_version`（`@property`） | `data_version()` |
| 設定子 | `set_data_version` | `DataVersion`（setter） | `setDataVersion()` | `dataVersion`（setter） | `data_version`（setter） | `set_data_version()` |
| 定数 | `TARGET_DATA_VERSION` | `TargetDataVersion` | `TARGET_DATA_VERSION` | `TARGET_DATA_VERSION` | `TARGET_DATA_VERSION` | `TARGET_DATA_VERSION` |
| モジュール | `nbt` | `SpringNBTLibrary.Nbt` | `...springnbt.nbt` | `spring-nbt-library/nbt` | `spring_nbt_library.nbt` | `spring_nbt_library::nbt` |

真偽値を返す取得子は論理名を`is_*` / `has_*`で始める。
C#は`Is*` / `Has*`のプロパティ、Javaは`is*()` / `has*()`のメソッドとする。

---

## 4. エラー分類

エラーは全言語で同一の`ErrorCode`を持つ単一の例外／エラー型で表す。
コード集合が一致していることはdocs-syncで検証される。

| `ErrorCode` | 意味 | 典型例 |
|---|---|---|
| `IO` | 下位の入出力失敗 | ファイルが無い、読み取り権限が無い |
| `MALFORMED_DATA` | バイト列が仕様に反する | 未知のタグID、途中で入力が尽きた、圧縮データのチェックサムが合わない |
| `UNEXPECTED_TAG_TYPE` | 期待した型と違うタグを取り出した | `get_int("x")`にStringが入っていた |
| `UNSUPPORTED_FEATURE` | 仕様上は妥当だが本ビルドで扱えない | 圧縮ID=127のチャンクを`read_chunk`で読んだ、圧縮ID=4（LZ4）を指定してチャンクを書こうとした、SNBTの`\N{...}`をパースした、チャンクやワールドの形式の世代に無い値を扱おうとした（1.17までの形式のチャンクで`get_biome`を呼んだ、など） |
| `LIMIT_EXCEEDED` | 安全上限を超えた | ネスト深さ512超（読み込みと書き出し）、展開後のサイズが`max_decompressed_size`を超えた、リージョンのチャンク1つが展開後に1GiBを超えた |
| `INVALID_ARGUMENT` | 呼び出し側の引数が不正 | 座標がチャンク範囲外、`i8`に300を渡した |
| `UNSUPPORTED_DATA_VERSION` | 扱える形式より古いデータ | DataVersion 1519未満のチャンクを既定設定で書き戻そうとした、そのチャンクのブロックを読もうとした |

各言語での表現は次のとおり。

| 言語 | 表現 |
|---|---|
| C# | `SpringNbtException : Exception`（`ErrorCode Code`プロパティ、`InnerException`に原因） |
| Java | `SpringNbtException extends RuntimeException`（`ErrorCode code()`、`getCause()`に原因） |
| TypeScript | `SpringNbtError extends Error`（`code`プロパティ、`cause`に原因） |
| Python | `SpringNbtError(Exception)`（`code`属性、`__cause__`に原因） |
| Rust | `pub struct Error { code: ErrorCode, message: String, source: Option<...> }`を`Result<T, Error>`で返す |

`IO`は下位の入出力例外を必ず原因として保持し、握り潰さない。
Javaは検査例外を使わず、`IOException`を`ErrorCode.IO`でラップして送出する（全言語でシグネチャを揃えるため）。

---

## 5. 安全上限（既定値）

悪意ある／破損した入力で無制限にメモリを確保しないため、読み込み時に上限を設ける。
ネスト深さは書き出しでも調べる。読み戻せないデータを書き出さないためである。
全言語で同じ既定値を用い、`NbtReadOptions`で変更できる。書き出しの深さは`NbtWriteOptions`で変更できる。

| 項目 | 既定値 | 超過時 |
|---|---|---|
| ネスト深さ | 512 | `LIMIT_EXCEEDED` |
| 配列・リストの要素数 | 制限なし（ただし宣言長 > 残り入力長なら即エラー） | `MALFORMED_DATA` |
| 展開後の総バイト数 | 制限なし（`max_decompressed_size`で設定可） | `LIMIT_EXCEEDED` |
| リージョンのチャンク1つを展開したバイト数 | 1GiB（変更できない。→ [20 3.3](20-anvil-region.md#33-展開後の大きさの上限)） | `LIMIT_EXCEEDED` |

**宣言長の先行検証**: `TAG_Byte_Array`などの長さフィールドを読んだ時点で、残り入力バイト数が必要バイト数に満たないと分かる場合は、確保する前にエラーとする。

**展開後の総バイト数**: 圧縮データを展開しながら調べ、超えた時点で打ち切る。全部を展開してから調べることはしない。無圧縮の入力には当てない（→ [10 4章](10-nbt-binary.md#4-圧縮)）。

### 5.1 深さ上限と実行スタック

読み込み・書き出し・SNBTの処理は、RustのSNBTの解析を除いて再帰で実装されている。
そのため深さ上限は、「実行時スタックが尽きる前に必ず`LIMIT_EXCEEDED`を返す」値でなければならない。
既定の512はどの言語でも通常の実行環境で安全に扱えるが、言語ごとに事情が違う。

| 言語 | 事情 | 対応 |
|---|---|---|
| C# / Java | 既定のスタック（1MiB前後）で512段を扱える | 対応不要 |
| TypeScript | V8の既定コールスタックで512段を扱える | 対応不要 |
| Python | **既定の再帰上限1000では512段に届かない** | 読み書きの間だけ再帰上限を引き上げる。上限はプロセス全体の設定なので、実行中の読み書きを数え、すべて終わったときに元へ戻す |
| Rust | 512段の読み込みに、releaseビルドは約0.5 MiB、debugビルドは約1 MiBのスタックを使う | 標準ライブラリで作るスレッドの既定（2 MiB）で扱える。1 MiB以下のスタックでdebugビルドを動かすときは注意 |

`max_depth`を既定より大きくすると、深いデータでスタックが尽きることがある。
C#とRustではプロセスが終わり、例外としては捕まえられない。
大きくするときは、スタックの大きいスレッドで処理する（C#は`new Thread(..., maxStackSize)`、Javaは`Thread`のコンストラクタの`stackSize`、Rustは`std::thread::Builder::stack_size(...)`か環境変数`RUST_MIN_STACK`、TypeScriptは`node --stack-size`）。
Minecraftの実データのネストは10段程度なので、既定値を触る必要は通常ない。

---

## 6. 正規化JSON（適合性検証の中間表現）

全言語のデコード結果を機械比較するための言語非依存な表現。
浮動小数点の文字列化やロング整数の精度で差が出ないよう、厳密に一意な形に定める。

```json
{
  "format": "java",
  "root_name": "",
  "root": { "type": "compound", "value": [] }
}
```

タグの表現は次のとおり。

| 型 | JSON |
|---|---|
| `byte` `short` `int` | `{"type":"int","value":42}`（JSON数値） |
| `long` | `{"type":"long","value":"-9223372036854775808"}`（**10進文字列**） |
| `float` | `{"type":"float","value":"0x3f800000"}`（**IEEE754ビットパターンの16進**） |
| `double` | `{"type":"double","value":"0x3ff0000000000000"}`（同上） |
| `byte_array` `int_array` | `{"type":"int_array","value":[1,2,3]}` |
| `long_array` | `{"type":"long_array","value":["1","2"]}`（10進文字列の配列） |
| `string` | `{"type":"string","value":"あ","mutf8":"e38182"}` |
| `list` | `{"type":"list","element_type":"int","value":[ ... ]}` |
| `compound` | `{"type":"compound","value":[["key",{...}],["key2",{...}]]}` |

設計意図は次のとおり。

- float/doubleはビットパターンで表す。10進表記は言語ごとの丸め・桁数差で不一致になるため
- longは文字列で表す。JSON数値を倍精度に落とす処理系があるため
- compoundはキーと値の組の配列で表す。JSONオブジェクトだと挿入順の保持が処理系依存になるため
- stringは`mutf8`を必ず併記する。孤立サロゲートなどUTF-8で表せない値を厳密に比較するため

適合性テストの回し方は[テストの回し方](../testing.md)を参照。

---

## 7. 関連文書

- [10 NBTバイナリ形式](10-nbt-binary.md)
- [11 SNBT](11-snbt.md)
- [20 Anvilリージョン形式](20-anvil-region.md)
- [30 チャンク形式](30-chunk-format.md)
- [31 パレット付きコンテナ](31-paletted-container.md)
- [40 ワールドのディレクトリ構成](40-world-layout.md)
