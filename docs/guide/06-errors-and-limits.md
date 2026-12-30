# 06. エラーと安全上限

エラーの分類は全言語で完全に一致します。
言語ごとに違うのは、エラーを例外で投げるか`Result`で返すかだけです。

---

## 1. ErrorCode

| コード | 意味 | 例 |
|---|---|---|
| `IO` | 入出力の失敗 | ファイルが無い、権限が無い |
| `MALFORMED_DATA` | バイト列が仕様に反する | 未知のタグID、途中で入力が尽きた、圧縮データのチェックサムが合わない |
| `UNEXPECTED_TAG_TYPE` | 期待した型と違うタグを取り出した | `GetInt("x")`にStringが入っていた |
| `UNSUPPORTED_FEATURE` | 仕様上は妥当だが本ビルドで扱えない | 圧縮ID=127のチャンクを`ReadChunk`で読んだ、圧縮ID=4（LZ4）を指定してチャンクを書こうとした、1.17までのチャンクで`GetBiome`を呼んだ |
| `LIMIT_EXCEEDED` | 安全上限を超えた | ネスト深さ512超、展開後のサイズが上限超、リージョンのチャンク1つが展開後に1GiB超 |
| `INVALID_ARGUMENT` | 呼び出し側の引数が不正 | 座標がチャンク範囲外、`i8`に300を渡した |
| `UNSUPPORTED_DATA_VERSION` | 扱える形式より古いデータ | DataVersion 1519未満（1.13より前）のチャンクを既定設定で書き戻そうとした、そのチャンクのブロックを読もうとした |

### 使い分けの考え方

`MALFORMED_DATA`と`INVALID_ARGUMENT`の境目は「誰の間違いか」で決まります。

- ファイルの中身がおかしい → `MALFORMED_DATA`
- 呼び出し側が渡した値がおかしい → `INVALID_ARGUMENT`

たとえば`BlockState.Parse("minecraft:stone[")`は、呼び出し側が渡した文字列の誤りなので`INVALID_ARGUMENT`になります。

### 形式の世代に無い値

チャンクと`level.dat`の形式はMinecraftのバージョンによって世代が分かれます（[07](07-version-policy.md#1-形式の世代)）。
世代によって持たない値を扱うメソッドは、`UNSUPPORTED_FEATURE`になります。

| メソッド | `UNSUPPORTED_FEATURE`になるとき |
|---|---|
| `GetBiome` / `SetBiome` | バイオームを数値のIDで持つ1.17までのチャンク |
| `GetBiomeId` / `SetBiomeId` | バイオームを名前で持つ1.18以降のチャンク |
| `InvalidateLighting` | `isLightOn`を持たない1.17までのチャンク |
| `LevelData.SpawnDimension` | `Data.spawn`を持たない1.21.8までの`level.dat` |

1.13より前のチャンクは中身を解釈しないので、ブロックとバイオームを扱うメソッド、`MinSectionY`、`ClearHeightmaps`、`InvalidateLighting`が`UNSUPPORTED_DATA_VERSION`になります。

どちらのエラーも、ファイルの中身が壊れていることを表すものではありません。中身が壊れていれば`MALFORMED_DATA`になります。

---

## 2. 言語ごとの表現

| 言語 | 表現 |
|---|---|
| C# | `SpringNbtException : Exception`（`Code`プロパティ、`InnerException`に原因） |
| Java | `SpringNbtException extends RuntimeException`（`code()`、`getCause()`に原因） |
| TypeScript | `SpringNbtError extends Error`（`code`、`cause`に原因） |
| Python | `SpringNbtError(Exception)`（`code`属性、`__cause__`に原因） |
| Rust | `Result<T, Error>`（`Error`は`code()`と`message()`を持つ） |

```csharp
try
{
    NbtIo.ReadFile(path);
}
catch (SpringNbtException error) when (error.Code == ErrorCode.MalformedData)
{
    // 破損したファイルとして扱う
}
```

```rust
match read_file(path, &NbtReadOptions::default()) {
    Ok(named) => { /* ... */ }
    Err(error) if error.code() == ErrorCode::MalformedData => { /* ... */ }
    Err(error) => return Err(error),
}
```

### Javaは検査例外を使わない

`IOException`は`ErrorCode.IO`で包んで非検査例外として投げます。
全言語でメソッドのシグネチャを揃えるためです。
原因の例外は`getCause()`から取れるので、情報は失われません。

---

## 3. 安全上限

信用できないNBTファイルを読むときに、悪意ある入力で無制限にメモリを確保させられないよう、上限を設けています。

| 項目 | 既定値 | 超過時 |
|---|---|---|
| ネスト深さ（読み込みと書き出し） | 512 | `LIMIT_EXCEEDED` |
| 配列・リストの要素数 | 制限なし（宣言長 > 残り入力長なら即エラー） | `MALFORMED_DATA` |
| 展開後の総バイト数 | 制限なし（設定可） | `LIMIT_EXCEEDED` |
| リージョンのチャンク1つを展開したバイト数 | 1GiB（変更できない） | `LIMIT_EXCEEDED` |

展開後の総バイト数は展開しながら調べ、上限を超えた時点で打ち切ります。小さな入力が巨大に膨らむデータでも、全部を展開することはありません。
この上限は圧縮データを展開するときだけ当てます。無圧縮の入力には当てません。

```csharp
NbtReadOptions options = new NbtReadOptions
{
    MaxDepth = 64,
    MaxDecompressedSize = 16 * 1024 * 1024,
};
```

書き出しの深さは`NbtWriteOptions`の`MaxDepth`で変えます。

### 宣言長は確保前に検証する

`TAG_Byte_Array`の長さに`0x7FFFFFFF`と書いてあっても、実際の残り入力がそれに足りなければ、確保する前にエラーにします。
「2GB確保してから足りないと気づく」という動きはしません。

---

## 4. 深さの上限とスタック

バイナリの読み込みと書き出し、SNBTの書き出しは再帰で実装しています。
既定の深さ512はどの言語でも扱えます。
Rustでは、512段を読むのにreleaseビルドで約0.5 MiB、debugビルドで約1 MiBのスタックを使います。

`MaxDepth`を512より大きくすると、深いデータを読み書きしたときにスタックが尽きることがあります。
C#とRustではプロセスが終わり、例外としては捕まえられません。
大きくするなら、大きめのスタックを持つスレッドで動かしてください。次はRustの例です。

```rust
std::thread::Builder::new()
    .stack_size(32 * 1024 * 1024)
    .spawn(|| { /* 深いNBTを読む */ })?
    .join()
    .unwrap();
```

Pythonも既定の再帰上限（1000）では深さ512に届きませんが、ライブラリ側で一時的に引き上げているので、利用者の対応は不要です。
引き上げた上限は、ライブラリの読み書きがすべて終わったときに元へ戻します。

詳細は[spec/00 5.1](../spec/00-conventions.md#51-深さ上限と実行スタック)。

---

## 5. 破損したデータを推測で取り繕わない

破損したデータを推測で修復することはしません。

たとえばパレットの添字が範囲外を指しているとき、0番目で代替すれば「読める」ようにはなります。
しかし、それを書き戻すと、破損したデータが破損していないように見える形で保存されてしまいます。

そこで、明示的に`MALFORMED_DATA`を返します。

例外は1つだけで、第三者ツールが書いた非正準な`BitStorage`を救済するための`lenient_bit_storage`オプションがあります。
このオプションは明示的に有効にしたときだけ働きます。

```csharp
ChunkReadOptions options = new ChunkReadOptions { LenientBitStorage = true };
```

---

## 6. 次に読むもの

- [07. バージョンポリシー](07-version-policy.md)
- [仕様00: 共通規約](../spec/00-conventions.md)
