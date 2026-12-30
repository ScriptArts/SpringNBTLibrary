# 変更履歴

このファイルの書式は[Keep a Changelog](https://keepachangelog.com/ja/1.1.0/)に従う。

## バージョン番号の付け方

`x.y.z`の各桁は次を表す。

| 桁 | 上がるとき |
|---|---|
| `x` | ワールドの保存形式が変わったとき |
| `y` | 機能を足した、または外したとき |
| `z` | 不具合を直したとき |

対応言語はすべて常に同じバージョン番号で公開する。

## [4.0.0]

Java版26.4以降のワールド形式に対応し、5言語で見つかった不具合をまとめて直した。1.13から26.3までの形式はこれまでどおり読んだときの形式のまま読み書きする。
動作はJava版1.13.2から26.4.1までの実ワールドで確かめている。

**バージョン3.0.1以前で26.4以降のワールドのバイオームを書き換えないこと。** エラーにならないまま、Minecraftが読めないチャンクを書き出すことがある。

ワールドの保存形式が変わったので、`x`を上げた。使う側のコードの修正が要ることのある変更は「互換性の崩れる変更」にまとめた。

### 互換性の崩れる変更

- C# / Java / Rust: `Cuboid`の`size_x` / `size_y` / `size_z`が64ビット整数を返す（C#とJavaは`long`、Rustは`i64`）
- Rust: `Cuboid::volume`の戻り値が`i64`から`Result<i64>`になった
- Rust: `snbt::write`と`snbt::write_pretty`の戻り値が`String`から`Result<String>`になった
- Rust: `NbtList::remove_at`、`BlockPos::offset`、`BitStorage::long_count`の戻り値が`Result`になった。範囲外の値を渡すと`INVALID_ARGUMENT`になる
- Rust: `NbtWriteOptions`に公開の項目`max_depth`が増えた。構造体リテラルですべての項目を書いて作っているコードは、`..Default::default()`を足す必要がある
- `save_chunk`は、書く位置のチャンクに`flush`していない変更があると`INVALID_ARGUMENT`にする。先に`flush`する。Rustでは`chunk_mut`で書き換えたチャンクの複製を渡すとこのエラーになるので、書き換えたチャンクは`flush`で書き出す
- 別のチャンクを`save_chunk`した位置で、前に`chunk`から受け取ったチャンクを変えても、その変更は`flush`で書き出されない。`chunk`で読み直してから変える
- C# / Java / TypeScript / Python: `chunk`で受け取ったチャンクを変えてから別の次元やワールドの`save_chunk`へ渡すと、その変更は読んだ側の`flush`でも書き出される。これまでは渡した先にだけ書かれていた。写し先だけを変えるときは、写したあとに写し先を変える
- ワールドを書き込みモードで開くとき、Minecraftが起動中かを確かめなくなった。これまではC#・Java・Python（Windowsを除く）が`session.lock`のロックを試し、起動中だと分かれば`IO`にしていた。書き込む前にMinecraftを終了する
- `WorldOpenOptions`から`ignore_session_lock`を外した。指定しているコードからは消す。Pythonで`chunk_read`以降の引数を位置で渡しているコードは、位置が1つ前へずれる
- TypeScript: 小数の座標と32ビットを超える座標は`INVALID_ARGUMENT`になる。プレイヤーの座標は`Math.floor`で切り捨ててから渡す
- Python: `int`でない座標（`float`や`bool`）と32ビットを超える座標は`INVALID_ARGUMENT`になる。プレイヤーの座標は`math.floor`で切り捨ててから渡す。NumPyの整数などはそのまま渡せる
- Python: `NbtList.insert`は範囲外の位置で`IndexError`を出す。末尾に足すときは`append`を使う
- Python: 配列タグの`value`に`int`以外の値（`bool`も含む）を入れて書き出すと`INVALID_ARGUMENT`になる。`int()`で変換してから入れる
- 入れ子の深さが512を超えるデータをバイナリへ書き出すときは、`NbtWriteOptions`の`max_depth`を上げる必要がある
- 26.4以降のチャンクでは`get_biome` / `set_biome`が1ブロック単位で動く。26.3までのチャンクは4×4×4ブロック単位のまま変わらない。4ブロックおきに`set_biome`を呼ぶコードは26.4以降のチャンクでは一部のブロックしか変えない（[ガイド05](docs/guide/05-blocks-and-biomes.md#4-バイオーム)）
- SNBTで、数字、`+`、`-`、`.`で始まる引用符の無い値は数値の文法に合わなければ`MALFORMED_DATA`にする。`1.20.1`や`1ff`はこれまで文字列か数値として読めていた。文字列として書くときは引用符で囲む
- SNBTで、`True`、`5i`、`0xFFub`、`0x7Fsb`のような引用符の無い値はこれまで文字列だったが数値になる。文字列として書くときは引用符で囲む
- SNBTで、`-0x1`や`-0b1`のように接尾辞の無い16進と2進に`-`を付けた値は`MALFORMED_DATA`になる。これまでは`-1`になっていた
- `Chunk.to_nbt`と`ChunkSection.to_nbt`はチャンクと何も共有しない複製を返す。戻り値を書き換えても、チャンクには反映されない

### 追加

- 26.4以降のチャンクの形式を世代C6（DataVersion `5116`以降）として読み書きする。26.4では、バイオームが4×4×4ブロックごとから1ブロックごとになり、生成段階のキーが`Status`から`status`になった（[仕様30 7.6](docs/spec/30-chunk-format.md#76-264以降の形式c6)）
- `NbtWriteOptions`に、書き出しの深さの上限`max_depth`（既定512）を足した
- Rustに`NbtList::set`を足した。位置が範囲外なら`INVALID_ARGUMENT`になる
- SNBTで、整数の接尾辞`i`、大文字を含む`true` / `false`、型の文字の前後に空白がある型付き配列、`bool()`の小数の引数、関数の引数の末尾カンマを受け付ける
- SNBTで、接尾辞の無い16進と2進を符号なしの値として読み、`0xFFFFFFFF`などを受け付ける。型付き配列の接尾辞の無い整数は配列の型で読み、`[B;0xFF]`などを受け付ける

### 変更

#### NBTとSNBT

- 入れ子の深さが上限を超えるデータの書き出しは`LIMIT_EXCEEDED`にする。バイナリの上限は`NbtWriteOptions`の`max_depth`で決まる。読み取りの上限を上げて読んだデータを書き戻すときは、書き出しの`max_depth`も上げる
- SNBTの解析と書き出しは深さが512を超えると`LIMIT_EXCEEDED`にする
- gzipとzlibの展開の決まりを5言語でそろえた。途中で尽きた入力、チェックサムや長さの不一致、壊れたヘッダー、辞書を使うzlibは`MALFORMED_DATA`にする。つないだgzipは続けて読み、次のメンバーではない後ろの余分なバイトは無視する。リージョンのチャンクにも同じ決まりを当てる
- `max_decompressed_size`は圧縮データを展開するときだけ当てる。Pythonは無圧縮の入力にも当てていた。超えた時点で打ち切るので、それより後ろが壊れていても`LIMIT_EXCEEDED`になる
- SNBTで、`007`のように0で始まる整数と、無限大になる小数（`1e39f`、`1e999`）を`MALFORMED_DATA`にする
- SNBTの`uuid()`は5つの16進数字の並びを`-`でつないだ36文字以下の文字列だけを受け付ける。ハイフンの無い32桁、`{…}`、`urn:uuid:`などは`MALFORMED_DATA`になる
- SNBTの解析はMUTF-8で65535バイトを超える文字列とキーを`INVALID_ARGUMENT`にする
- SNBTと`BlockState.parse`で空白とみなす文字を、全言語で同じ表にそろえた。`U+00A0`、`U+0085`、`U+FEFF`などは空白にしない
- `BlockState.parse`は、名前空間かパスが空の名前（`[]`、`minecraft:`、`:x`）を`INVALID_ARGUMENT`にする
- `BlockState`をNBTへ変換するとき、MUTF-8で65535バイトを超える名前や値は`INVALID_ARGUMENT`にする。Rustの`to_nbt`はエラーを返せないので、`to_nbt_for_data_version`だけが調べる
- ブロックのプロパティ名の並びを、PythonとRustでもUTF-16のコード単位の順にした

#### リージョンファイル

- `flush`は一時ファイルに書いてディスクへ同期してから、元のファイルを置き換え、フォルダも同期する。同期する分だけ書き出しは遅くなる（macOSでは1リージョンあたり10ミリ秒ほど）。ファイルを置くフォルダにも書き込みの権限が要る
- Windowsで、ほかのプログラムが開いているために元のファイルを置き換えられなければ、約0.6秒のあいだ試し直してから`IO`にする
- 置き換えたファイルは元の権限を引き継ぎ、シンボリックリンクはリンク先を置き換える。LinuxとmacOSでは、変えられる場合に所有者とグループも引き継ぐ。ACLと拡張属性は引き継がない。ハードリンクは古い内容のままになる
- `RegionFile`の書き込みと削除は、外部ファイル`.mcc`の分も`flush`まで反映しない。これまでは`write_chunk`や`delete_chunk`の時点で`.mcc`を書き換えていた
- `RegionFolder`の`has_chunk` / `read_chunk` / `delete_chunk`はファイルの無いリージョンを開かない
- `RegionFolder`の`write_chunk` / `delete_chunk`は、書き込めないリージョンだと分かればその場で`IO`にする。書き込めるかはフォルダに空の一時ファイルを作ってすぐに消すことでも調べる
- リージョンのチャンク1つを展開した大きさは1GiBまでにする。超えると`LIMIT_EXCEEDED`になる
- `.mca`や`.mcc`の場所にフォルダやFIFOなど通常のファイルでないものがあれば`IO`にする
- `RegionFolder`の`flush`と`close`は1つのリージョンで失敗しても残りをすべて試し、最初のエラーを返す。失敗した`close`は呼び直せる
- `RegionFolder.open`は、ディレクトリでないパスをどのモードでも`IO`にする。開いておくリージョンの数は1以上の整数だけを受け付ける。TypeScriptで上限を無くすために`Infinity`を渡していたコードは、大きい整数に変える
- `RegionPos.from_file_name`は、`file_name`で作り直した名前が入力と同じときだけ座標を返す。`r.+1.0.mca`や`r.007.0.mca`は受け付けない

#### ワールドとチャンク

- 生成段階のキー（`Status`か`status`）が、選んだ世代のものと違うチャンクは`MALFORMED_DATA`にする。どちらのキーも無いチャンクはこれまでどおり読む
- `save_chunk`は、`chunk`で読んだチャンクを読んだ位置へ書く。読んだあとで`xPos`か`zPos`を書き換えたチャンクは書き換えた位置へ書く（[仕様40 4.1](docs/spec/40-world-layout.md#41-チャンクの書き戻しとキャッシュ)）
- `region` / `entities` / `poi` / `data`のどれかのフォルダを直接持つフォルダだけを次元とする。上の階層を指すシンボリックリンクはたどらない
- `dimension`は`dimension_ids`が返すIDだけを開く。大文字と小文字の違うIDや、名前に`:`を含む名前空間のフォルダは無いものとする
- 次元、データ、プレイヤーのフォルダやファイルを権限が無くて調べられないときは、無いものとせずに`IO`にする
- `player_ids`は小文字の`.dat`で終わる通常のファイルだけを返す。`player`と`data_file`は通常のファイルでなければ無いものとし、`level.dat`が通常のファイルでなければワールドを開くときに`IO`にする
- `save_level`は、`level.dat`と`level.dat_old`をリージョンと同じ手順で置き換える。一時ファイルの名前は毎回変え、シンボリックリンクはリンク先を置き換え、権限と所有者を引き継ぐ
- C#の`PlayerIds`は呼んだ時点でフォルダを読む
- `Cuboid`の`volume`が64ビット整数に収まらない範囲は`INVALID_ARGUMENT`にする
- `BlockPos.offset`などの座標の計算は、結果が32ビットに収まらなければ`INVALID_ARGUMENT`にする
- `BitStorage`と`PalettedContainer`のビット幅は1〜31、要素数は0〜2147483647だけを受け付ける。ビット幅の32や、メモリを確保できない要素数は`INVALID_ARGUMENT`になる
- 寛容モード（`lenient_bit_storage`）は、長さに合うビット幅のどれで読んでも中身が同じときだけ読み、本来の幅へ詰め直す。決まらなければ`MALFORMED_DATA`にする
- `PalettedContainer`は、`from_nbt`に渡したNBT、`to_nbt`が返すNBT、`set`や`fill`に渡したタグと何も共有しない
- 動作を確かめたバージョン`TARGET_DATA_VERSION`を`5023`（26.3）から`5141`（26.4.1）へ上げた。扱える形式の下限は`1519`（1.13）のまま変わらない
- 実ワールド走査ツール（`spec/tools/scan_world.py`）が、26.4以降の`status`、1ブロックごとの`biomes`、`noise_biomes`を確かめる

### 修正

#### NBTとSNBT

- C#が途中で切れたgzipやzlib（リージョンのチャンクを含む）をエラーにせず、欠けたデータや違う内容を返すことがあった
- C#が、辞書を使うzlibで、ライブラリの外の例外`ZLibException`を出していた
- Javaの`read_bytes_all`が、辞書を使うzlibを0件の成功として返していた
- Javaがzlibで書くたびに`Deflater`を終了せず、ネイティブメモリが膨らんでいた
- Rustが複数のメンバーを持つgzipの先頭のメンバーしか展開していなかった
- PythonとTypeScriptが、`max_decompressed_size`を指定しても全部を展開してから調べていて、小さな入力で大量のメモリを使うことがあった
- PythonとTypeScriptが、gzipの後ろに余分なバイトがあるファイルを読めなかった
- Pythonを複数のスレッドで使うと、正しいデータで`LIMIT_EXCEEDED`になったり、再帰上限が元に戻らなかったりした
- Pythonで、取り出した配列に型や範囲の合わない値を入れて書き出すと、バイナリは`struct.error`になり、SNBTは読み戻せない文字列などを返していた。`INVALID_ARGUMENT`にする
- Pythonの型付き取得子がサロゲートペアで指定したキーを見つけなかった
- Pythonの`NbtList.insert`が範囲外の位置を末尾や先頭に丸めていた
- C#とJavaが、SNBTの64bitを超える整数を別の値として受け付けていた
- SNBTで、`-1ub`のように符号なしの値に`-`を付けると、エラーにならず符号が消えていた
- SNBTで、`_1`が数値になり、`nand`などが言語によって`NaN`になっていた
- SNBTの`Float`を`Double`経由で読んでいたため、一部の値が1ULPずれていた
- JavaとTypeScriptで、`Float`と`Double`の一部の値のSNBT表記がほかの言語と違っていた
- C#とRustで、数字の並びが非常に長く指数の絶対値も大きい小数が、0や無限大になることがあった
- C#で、SNBTの`NaN`のビット列がほかの言語と違っていた
- Pythonで、`Float`の最大値に近い値をSNBTに書くと`OverflowError`になっていた
- Rustで、`uuid()`に多バイト文字を渡すとpanicしていた
- Rustのdebugビルドで、上限の512に近い深さの入れ子を読むと、スタックが尽きてプロセスが終わることがあった
- 深い入れ子のSNBTを解析すると、プロセスが落ちることがあった
- SNBTの壊れた`\N`エスケープのエラーコードが言語ごとに違っていた
- Javaの`BlockState.parse`が末尾のカンマを受け付けていた

#### リージョンファイル

- `flush`が途中で失敗すると、リージョン内の全チャンクや外部ファイルのチャンクが失われることがあった
- `flush`の前にプロセスが終わると、外部ファイルに入るチャンクが失われることがあった
- 開いているリージョンの数が上限に達して古いものを閉じるとき、書き出しに失敗すると、そのリージョンの変更を捨てていた（Java・Python・Rust）。C#とTypeScriptは、開くリージョンの数が上限を超えていた
- `close`が書き出せないリージョンで止まり、残りのリージョンを書き出さなかった（C#・Java・TypeScript・Python）
- まだ書き出していない新しいリージョンとそのチャンクを、`region_positions` / `chunk_positions`が返さなかった
- 書き込みモードで存在しない場所を読むだけで、空の`region/`と`.mca`ができていた
- `set_timestamp`が`i32`に収まらない値を受け付けていた（TypeScript・Python）
- 壊れた長さの値で、`MALFORMED_DATA`ではなく言語の例外やメモリ不足になることがあった
- 権限が無いなどの失敗で、統一エラーではない例外が出ていた（C#・TypeScript・Python）
- `optimize`が、チャンク座標が`i32`に収まらないリージョンで失敗していた（C#・Java・TypeScript・Rust）

#### ワールドとチャンク

- 26.4以降のチャンクで、`is_fully_generated`が常に偽を返し、`status`が`INVALID_ARGUMENT`になっていた
- 26.4以降のチャンクで、2種類以上のバイオームを持つセクションがあると`MALFORMED_DATA`になっていた
- 26.4以降のチャンクで、バイオームが1種類だけのセクションに`set_biome`を使うと、Minecraftが読めない長さの`data`を書き出していた
- 同じ種類のブロックのプロパティだけを変えると、チェストの中身やティックの予約が消えていた
- 座標が`Int`でない付随データがあると、C#・Java・TypeScript・Pythonの`set_block`が途中で失敗し、チャンクが半端に書き換わっていた
- 別に読んだチャンクを`save_chunk`すると、キャッシュに古い内容が残り、後の`flush`で書き戻した内容が失われることがあった
- 未保存の変更があるチャンクを別の次元やワールドの`save_chunk`へ渡すと、変更が元の次元に保存されなかった
- ワールドの`close`が書き出せない次元で止まり、残りの次元を書き出さなかった
- Rustの`set_block`が付随データの多いチャンクで遅くなっていた
- Rustの`flush`が失敗すると、書けていないチャンクの変更の印が下り、やり直しても保存されないことがあった
- C#・Java・TypeScriptで、`to_nbt`の結果から作ったコンテナやチャンクを編集すると、元のチャンクがおかしくなることがあった
- セクションのコンテナを直接書き換えた内容と`compact`の結果が、`flush`で保存されなかった
- `xPos`と`zPos`が位置と食い違うチャンクを`flush`や`save_chunk`で書き戻すと、別のチャンクを上書きしていた
- 閉じた次元を`dimension`で取り直しても使えなかった
- 1.21.9から1.21.11の`level.dat`で、`spawn_pos`と`spawn_dimension`がエラーになっていた
- パスに`/`を含む次元を、`dimension_ids`が正しく列挙していなかった
- Rustで、閉じたワールドの`player_ids`や`data_file`がエラーにならなかった
- `player_ids`が、`.dat`で終わる名前のフォルダやリンク先の無いリンク、macOSのC#では大文字の`.DAT`のファイルも返していた
- C#の`player`と`data_file`が、リンク先の無いリンクで`IO`になっていた
- 範囲外のビット幅を`from_longs`などに渡すと、ライブラリの外の例外やpanicになることがあった
- TypeScriptの`PalettedContainer.set`が、違うリストや`-0.0`を同じ値とみなして書き込まなかった
- TypeScriptの`BitStorage`で、幅31の値を書けなかった
- C#・Java・Rustの`Cuboid`が端の座標で桁あふれしていた
- C#・Java・Rustで、座標の大きいチャンクに`set_block`を使うと、別の座標の付随データを消すことがあった
- `set_block`が65535バイトを超えるプロパティの名前を受け付け、そのあとの`flush`が失敗し続けていた。Rustではブロック名、プロパティの値、`set_biome`のバイオーム名も同じだった
- `ceil_log2`に大きい値を渡すと、処理が終わらないことがあった
- Windowsで、Pythonが返す次元のフォルダのパスに`/`と`\`が混ざっていた
- TypeScriptが小数や32ビットを超える座標を、エラーを出さずに別のブロックやチャンクとして扱っていた
- API対応表に、その言語には無いメンバーが載っていた

### 知っておくこと

- 26.3以前に作ったワールドを26.4の「ワールドを最適化」で変換すると、Minecraftがチャンクを読み込むまでバイオームが無い。そのあいだ`get_biome`は`None`、`set_biome`は`INVALID_ARGUMENT`になる。ブロックは読み書きでき、`is_fully_generated`は真を返す（[仕様30 7.6](docs/spec/30-chunk-format.md#76-264以降の形式c6)）
- `ChunkSection.from_nbt`は、1.18から26.3までの形式としてセクションを読む。26.4以降のセクションは`Chunk.from_nbt`で読む
- `biome_index`と`BIOMES_PER_SECTION`は26.3までの形式の値である。26.4以降の`biomes`には`block_index`と`BLOCKS_PER_SECTION`を使う

## [3.0.1]

ライブラリの中身は3.0.0と同じで、配り方だけを変えた。

### 変更

- C#・TypeScript・Pythonを、NuGet・npm・PyPIへも公開するようにした。`dotnet add package SpringNBTLibrary`、`npm install spring-nbt-library`、`pip install spring-nbt-library`で入れられる
- パッケージに同梱するREADMEの相対リンクを、そのタグを指す絶対URLへ直してからパッケージを組み立てる。パッケージのページからもリンクを辿れるようにするため

## [3.0.0]

Java版1.13以降のワールドを扱えるようにした。チャンクとワールドの構成を形式の世代に分け、読んだときの形式のまま読み書きする。バージョン間の変換はしない。
26.2で作ったワールドを26.3で開いたときに残る26.2の形式のチャンクも、読み書きできる。
動作はJava版1.13.2から26.3までの実ワールドで確かめている。

Rustの公開APIに互換性の崩れる変更（下の「互換性の崩れる変更（Rust）」）があるので、`x`を上げた。ワールドの保存形式は変わっていない。

### 追加

- チャンクの形式を5つの世代（1.13〜1.14.x、1.15、1.16〜1.17.x、1.18〜26.2、26.3以降）に分け、チャンクごとに自身の`DataVersion`で選ぶ。書き戻すときも読んだときの世代の形式で書き、`DataVersion`は書き換えない（[仕様30 7章](docs/spec/30-chunk-format.md#7-形式の世代)）
- 1.21.xまでのワールドの構成（直下の`region/`、`DIM-1/` / `DIM1/`、`playerdata/`、`data/<名前>.dat`）を読む。構成は`level.dat`の`DataVersion`で選ぶ（[仕様40 5章](docs/spec/40-world-layout.md#5-261より前の構成)）
- 1.21.xまでの`level.dat`では、`spawn_pos`が`SpawnX` / `SpawnY` / `SpawnZ`を、`difficulty`が数値の`Difficulty`を、`is_hardcore`が`hardcore`を読む。`difficulty`は数値を名前に直して返し、`spawn_dimension`は`UNSUPPORTED_FEATURE`になる
- `ChunkReadOptions.format_data_version`と`WorldOpenOptions.format_data_version`: 世代を選ぶDataVersionを指定する。指定できる値は`1519`以上
- `Chunk.format_data_version`: 世代を選ぶのに使ったDataVersionを返す。`DataVersion`の無いチャンクで指定も無ければ`-1`
- `Chunk.get_biome_id` / `set_biome_id`: 1.17までの形式の数値のバイオームIDを、名前に直さずに読み書きする。1.14までの形式では`y`を見ない。1.18以降の形式では`UNSUPPORTED_FEATURE`になる
- `BlockState.from_nbt_for_data_version` / `to_nbt_for_data_version`: DataVersionを指定して、パレットの要素を読み書きする。26.2までの形式は`{Name, Properties}`
- 1.15までの、値が64bitの境目をまたぐビット詰めを読み書きする（[仕様31 2.3](docs/spec/31-paletted-container.md#23-またぐ詰め方115まで)）

### 変更

- 扱える形式の下限`MIN_SUPPORTED_DATA_VERSION`を`5006`（26.3）から`1519`（1.13）へ下げた。`TARGET_DATA_VERSION`は`5023`のまま
- 新しい形式が出たら、下限を上げずに世代を足して対応する
- 1.13より前（DataVersionが`1519`未満か、無い）のチャンクは解釈せず、元のNBTだけを持つ。ブロックとバイオームのAPI、`min_section_y`、`clear_heightmaps`、`invalidate_lighting`は`UNSUPPORTED_DATA_VERSION`になる
- 1.17までの形式のチャンクでは、`get_biome` / `set_biome`が`UNSUPPORTED_FEATURE`になる。`isLightOn`の無いチャンクでは、`invalidate_lighting`も`UNSUPPORTED_FEATURE`になる
- DataVersionが`5006`未満のチャンクのパレット（`{Name, Properties}`）を、`MALFORMED_DATA`にせず、その形式のまま読み書きする
- `is_fully_generated`は`Status`から`minecraft:`を外して比べる。1.13の`postprocessed`と`fullchunk`も生成済みとみなす
- `Chunk.to_nbt`はセクションの並びと、`block_states` / `biomes`のキーの並びを、読んだときのまま書き戻す。以前は`Y`の昇順と、`data`、`palette`の順に並べ直していた（[仕様31 4.1](docs/spec/31-paletted-container.md#41-キーの並び順)）
- `set_block`は、パレットに同じ`BlockState`を表す要素があれば、キーの並びが違ってもその要素を使う
- Python / TypeScript: `Dimension`のコンストラクタに、内部の型を受け取る必須の引数が増えた。利用者は直接作らず、`MinecraftWorld.dimension()`で得る
- 実ワールド走査ツール（`spec/tools/scan_world.py`）が、1.21.xまでの構成のワールドを開き、世代ごとに集計する。`uid.dat`と0バイトの`.mca`は失敗に数えずに飛ばす
- `RegionFile`の`flush()`は、開いてから変更が無く、ファイルが既にあれば何もしないようにした。これまでは同じ内容で書き直していた。そのままでは、長さが4096の倍数でないファイルが読んだだけで末尾を埋めて書き直されてしまう。ワールドと`RegionFolder`の`flush()`も読んだだけのリージョンを書き出さなくなる

### 修正

- C# / Java / TypeScript / Python: `is_fully_generated`が、`Status`の無いチャンクと`Status`が文字列でないチャンクで例外を投げていた。Rustと同じく偽を返す
- `block_states` / `biomes`に`data`と`palette`のほかのキーがあると、書き戻すときに落としていた。読んだまま残す
- 長さが4096の倍数でないリージョンファイルを`MALFORMED_DATA`にしていた。最後のチャンクのデータの直後でファイルが終わっているものが実ワールドにあり、そのリージョンのチャンクが1つも読めなかった。末尾をゼロで埋めたものとして読み、書き出すときは4096の倍数にする（[仕様20 2.3](docs/spec/20-anvil-region.md#23-長さが4096の倍数でないファイル)）
  - 最後のチャンクのデータがファイルの終わりで切れているものは、開いた時点で`MALFORMED_DATA`にする
  - 埋めるのはメモリの上だけで、変更しなければファイルは元のまま残る。変更して書き出すときに、末尾をゼロで埋める

### 互換性の崩れる変更（Rust）

- `ChunkReadOptions`と`WorldOpenOptions`に、公開の項目`format_data_version`が増えた。構造体リテラルですべての項目を書いて作っているコードは、`..Default::default()`を足す必要がある
- `Chunk::clear_heightmaps` / `invalidate_lighting`が`Result<()>`を返すようになった
- `LevelData::spawn_pos`の戻り値の型が`Result<&[i32]>`から`Result<Vec<i32>>`になった

### 知っておくこと

- バージョン間の変換はしない。1.12.2で作ったワールドを26.3の形式に直す、といった使い方はできない
- バイオームの数値のIDは名前に直さない。1.16.2以降はデータパックで独自のバイオームを足せるので、固定の表では正しく引けないため
- 世代の境界のDataVersionは、実ワールドでは観測したDataVersionの間にあることまでしか確かめていない（[仕様30 7.1](docs/spec/30-chunk-format.md#71-世代の表)）
- 開発版（スナップショット）で書かれたチャンクのうち、正式版と形式が違うものは扱わない

## [2.0.0]

Java版26.3のワールド形式に対応した。26.3でブロックのパレットの形式が変わったため、26.1 / 26.2のワールドは扱わなくなる。
動作はJava版26.3（DataVersion 5023）の実ワールドで確かめている。

### 変更

- 扱える形式の下限`MIN_SUPPORTED_DATA_VERSION`を`4786`（26.1）から`5006`（26.3）へ上げた。動作を確かめたバージョン`TARGET_DATA_VERSION`は`5023`（26.3）にした
- ブロックのパレット要素を26.3の形式で読み書きする（[仕様30 2.1](docs/spec/30-chunk-format.md#21-ブロック状態のパレット要素)）
  - 既定の状態のブロックはブロックIDだけの文字列、それ以外は`{id, properties}`。26.2までの`{Name, Properties}`は`MALFORMED_DATA`
  - 文字列とCompoundが混ざったパレットの包み`{"": <値>}`を、読むときに外し、書くときにMinecraftと同じ規則で包み直す
- `BlockState`の`from_nbt`は`NbtTag`を受け取り、`to_nbt`は`NbtTag`を返すようにした。プロパティが空なら`NbtString`、それ以外は`NbtCompound`になる
- `PalettedContainer`の`palette`は包みを外した要素を返す
- 実ワールド走査ツール（`spec/tools/scan_world.py`）が、パレットの要素の形を数えて出すようにした

### 知っておくこと

- 文字列で保存された既定の状態のブロックは、プロパティが空の`BlockState`として読む。ブロックごとの既定値は持たないので、`minecraft:oak_stairs`と、既定値をすべて書いた`minecraft:oak_stairs[facing=north,…]`は等しくならない（[ガイド05](docs/guide/05-blocks-and-biomes.md#既定の状態のブロック)）
- 26.2で作ったワールドを26.3で開いても、読み込まれなかったチャンクは古い形式のまま残る。ゲームの「ワールドを最適化」で変換してから使う

## [1.0.1]

不具合の修正のみ。公開APIの型・メソッドと、保存形式は変わらない。

### 変更

- ドキュメントとコメントを読みやすく書き直し、実装と食い違っていた記述を直した（SNBTの異種リストの扱い、書き戻しを止めるDataVersionの条件など）
- バージョンをリリースのタグだけで決めるようにした。リポジトリ内のパッケージ設定のバージョンは常に`0.0.0`で、Releasesの成果物にはタグのバージョンが入る。gitのタグで参照したRustのクレートは、バージョンが`0.0.0`と表示される（中身はそのタグのもの）

### 修正

- Rust: ワールド経由でチャンクを読むと、`WorldOpenOptions`に渡した警告の通知先が呼ばれなかった
- Python: binary32の範囲を超える値を`NbtFloat`に渡すと`OverflowError`が出ていた。他の言語と同じく符号付きの無限大にする
- Python: 途中で切れたGZipや中身の壊れた圧縮データを読むと、`MALFORMED_DATA`ではなく標準の例外がそのまま出ていた
- Python / TypeScript: `TAG_Float`のシグナリングNaNを読んで書き戻すと、ビットパターンが変わっていた
- Python: SNBTの`"\uD83D\uDE00"`のように対になったサロゲートが、補助文字1文字と別の文字列として扱われていた
- SNBTの`\U`でサロゲートの範囲を書いたときの扱いが言語ごとに違っていた（C#は想定外の例外が漏れていた）。`\u`と同じく孤立サロゲートとして読む
- C# / Java / TypeScript / Python: SNBTやAPIで、孤立サロゲートを含むCompoundのキーを受け付けていた。書き出すと読み戻せないため、SNBTでは`MALFORMED_DATA`、APIでは`INVALID_ARGUMENT`にする
- TypeScript: `NbtList`の`get` / `set` / `insert` / `removeAt`が位置を検査せず、範囲外へ`set`すると配列が伸びていた。`RangeError`にする
- C# / Java / Python / TypeScript / Rust: リストの範囲外の位置へ`set` / `insert`して失敗したときに、空のリストの要素型が確定していた
- Rust: `NbtList::insert`で範囲外の位置を渡すとパニックしていた。`INVALID_ARGUMENT`にする
- 存在しないリージョンフォルダを読み書きモードで開くと、書き出しの時点でディレクトリが無く失敗していた。書き出すときにディレクトリを作る
- `level.dat`の保存で、一時ファイルの内容をディスクへ書き出してから置き換えるようにした（fsync）
- TypeScript / Rust: SNBTの`\N{…}`のエラーメッセージで波括弧が抜けていた

## [1.0.0]

最初のリリース。対象は**26.1で導入されたワールド形式**（DataVersion 4786以降）。
動作はJava版26.2（DataVersion 4903）の実ワールドで確かめている。

対応言語は**C# / Java / TypeScript / Python / Rust**。
標準ライブラリだけで動き、外部の依存は要らない（Rustの`flate2`を除く）。

### NBT

[ガイド](docs/guide/01-nbt.md) / [仕様](docs/spec/10-nbt-binary.md)

- 全13タグの読み書き
- MUTF-8の文字列（`U+0000`の2バイト表現、補助文字のサロゲートペア表現、孤立サロゲートの保持）
- 圧縮Gzip / Zlib / 無圧縮と、先頭バイトからの自動判定
- Java形式（名前付きルート）とNetwork形式（1.20.2以降の無名ルート）
- 挿入順を保持する`NbtCompound`
- 型付き取得子`get_int` / `opt_int`。「キーが無い」と「型が違う」を区別する
- 型付き設定子`set_int(key, 42)`。取得子と対になる
- 位置を指定した読み込み`read_bytes_at` / `read_bytes_all`。連なったNBTを順に読める
- 等値比較と深い複製。浮動小数点はビットパターンで、`NbtCompound`は挿入順も含めて比べる
- SNBTのパースと出力（1行 / 整形）。1.21.5以降の拡張構文に対応
- 浮動小数点の正準10進表記
- 安全上限。ネスト深さ512、宣言長の先行検証、展開後サイズの上限

### Anvil

[ガイド](docs/guide/03-anvil-region.md) / [仕様](docs/spec/20-anvil-region.md)

- `.mca`リージョンファイルの読み書き
- 無変更で書き戻すと、原本とバイト単位で一致する
- セクタの再配置と、解放したセクタの再利用
- 圧縮ID 1 (GZip) / 2 (Zlib) / 3 (無圧縮)の読み書き
- 圧縮ID 4 (LZ4)の読み込み。書き込みはZlibになる
- 外部ファイル`.mcc`への自動退避と復帰
- 生バイトでのチャンク入出力。扱えない圧縮方式でもそのまま移せる
- 断片化解消`optimize()`
- セクタ重複・不正オフセット・ファイル長の整列検査
- `region/` `entities/` `poi/`の横断アクセス
- 同時に開くリージョンの上限管理（既定8件）

### World / Block

[ガイド](docs/guide/05-blocks-and-biomes.md) / [仕様](docs/spec/30-chunk-format.md)

- `level.dat`の読み込みと、一時ファイル経由の安全な書き込み
- 26.xのディレクトリ構成（`dimensions/`への集約、`players/`への改名、`data/minecraft/*.dat`への分離）
- 標準3次元とカスタム次元の解決。次元IDは定数で参照できる
- 絶対座標でのブロック・バイオームの取得と設定
- ブロックは`BlockState`でも`"minecraft:oak_stairs[facing=north]"`の文字列でも置ける
- 置き換え時に、その座標を指す`block_entities` / `block_ticks` / `fluid_ticks`を取り除く
- ブロック座標`BlockPos`と範囲`Cuboid`。範囲内の座標を順に走査できる
- チャンクの変更フラグ`is_modified`。書き戻す対象を決める
- パレットの自動拡張とビット幅の再計算、未使用パレットの掃除`compact()`
- 非正準なBitStorageの救済読み

### 共通

- 全言語で一致する`ErrorCode`
- ワールド形式による対応判定。下限（26.1）以降なら警告を出さず、書き戻すときも`DataVersion`を書き換えない
- 扱えない形式を見つけたときの警告／エラー切り替え
- クロス言語適合性検証（`spec/run-conformance.sh`）
- 実ワールド走査ツール（`spec/tools/scan_world.py`）
- 実装から生成する[API対応表](docs/api/overview.md)

### 対応していないもの

- `Heightmaps`と光源の再計算（無効化のみ提供）
- 圧縮ID 4 (LZ4)での書き込み、圧縮ID 127（カスタム方式）の展開
- SNBTの異種リストと`\N{文字名}`エスケープ
- `entities` / `poi`の型付きAPI（生NBTとしてなら読み書きできる）
- チャンクの新規生成（ワールド生成は本ライブラリの範囲外）
- 過去バージョンのワールド改変
- Bedrock版（LevelDB形式）

### 言語ごとの差異

言語の性質上どうしても揃えられない箇所は、[機能一覧の「言語ごとの差異」](docs/features.md#言語ごとの差異)にまとめてある。

- `session.lock`の確認はC# / Java / Python(POSIX)のみ
- TypeScriptは`i64`に`bigint`を使う
- TypeScriptにストリーム入出力は無い。Nodeのストリームは非同期しか無いため
- Rustのみ例外ではなく`Result<T, Error>`を返す
- Rustの`NbtString`は2形態の列挙型。孤立サロゲートを保持するため
