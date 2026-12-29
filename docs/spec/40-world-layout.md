# 40. ワールドのディレクトリ構成

Java版のセーブデータのディレクトリ構成と`level.dat`の扱い。

> 1〜4章は、26.1で入った構成（世代L2）を、Java版26.2の実データを走査して確認した内容に基づく。26.3と26.4.1でも構成が変わっていないことを実データで確かめた。
> この構成は1.21.xまでの構成（`region/`が直下、`DIM-1` / `DIM1`、`playerdata/`）とは大きく異なる。1.21.xまでの構成（世代L1）は5章にまとめる。

---

## 1. ディレクトリ構成

```
<ワールド名>/
├─ level.dat                  gzip 圧縮された NBT。ワールドの基本情報のみ
├─ level.dat_old              1つ前の level.dat（バックアップ）
├─ session.lock               起動中のロック
├─ icon.png
├─ datapacks/
│
├─ data/minecraft/            ★ワールド単位のデータ。用途ごとに別ファイル
│   ├─ game_rules.dat
│   ├─ weather.dat
│   ├─ world_clocks.dat
│   ├─ world_gen_settings.dat
│   ├─ random_sequences.dat
│   ├─ scheduled_events.dat
│   ├─ stopwatches.dat
│   ├─ scoreboard.dat
│   └─ custom_boss_events.dat
│
├─ players/                   ★プレイヤー関連（旧 playerdata/）
│   ├─ data/<uuid>.dat
│   ├─ data/<uuid>.dat_old
│   ├─ advancements/<uuid>.json
│   └─ stats/<uuid>.json
│
└─ dimensions/<名前空間>/<パス>/   ★すべての次元がここに並ぶ
    ├─ region/    r.<X>.<Z>.mca   地形
    ├─ entities/  r.<X>.<Z>.mca   エンティティ
    ├─ poi/       r.<X>.<Z>.mca   POI
    └─ data/minecraft/            次元単位のデータ
        ├─ chunk_tickets.dat
        ├─ raids.dat
        ├─ world_border.dat
        └─ ender_dragon_fight.dat   （the_end のみ）
```

### 1.1 次元の解決

**標準の3次元も`dimensions/`の下に置かれる。** 特別扱いはない。

| 次元ID | ディレクトリ |
|---|---|
| `minecraft:overworld` | `dimensions/minecraft/overworld/` |
| `minecraft:the_nether` | `dimensions/minecraft/the_nether/` |
| `minecraft:the_end` | `dimensions/minecraft/the_end/` |
| `<ns>:<path>` | `dimensions/<ns>/<path>/` |

つまり、解決規則は`dimensions/<名前空間>/<パス>/`の一本だけでよい。

> **1.21.xからの変更点**
>
> | 旧 | 新 |
> |---|---|
> | `<world>/region/` | `<world>/dimensions/minecraft/overworld/region/` |
> | `<world>/DIM-1/region/` | `<world>/dimensions/minecraft/the_nether/region/` |
> | `<world>/DIM1/region/` | `<world>/dimensions/minecraft/the_end/region/` |
> | `<world>/playerdata/<uuid>.dat` | `<world>/players/data/<uuid>.dat` |
> | `<world>/advancements/<uuid>.json` | `<world>/players/advancements/<uuid>.json` |
> | `<world>/stats/<uuid>.json` | `<world>/players/stats/<uuid>.json` |
> | `<world>/data/*.dat`（雑多） | `<world>/data/minecraft/<用途>.dat`に整理 |

次元のパスは`/`を含むことがあり、そのまま入れ子のフォルダになる（`mypack:sub/dim`は`dimensions/mypack/sub/dim/`）。
本ライブラリは`dimensions/<名前空間>/`の下を再帰でたどり、`region` `entities` `poi` `data`のどれかのフォルダを直接持つフォルダを次元とする。

- 次元IDは`<名前空間>:<パス>`で、パスの区切りは`/`
- 次元の中にさらに次元があれば、両方を次元とする
- `region` `entities` `poi` `data`という名前のフォルダの中へは降りない
- 上の階層を指すシンボリックリンクは、たどらない。ワールドのフォルダや、さらにその上を指すリンクも同じ
- 名前に`:`を含む名前空間のフォルダは数えない。次元IDとして読み戻せないためである

`dimension_ids`が返すIDは`dimension`で必ず開ける。返さないIDは無いものとする。
大文字と小文字の違うIDも、区別しないファイルシステムの上であっても無いものとする。

次元、データ、プレイヤーのフォルダやファイルを権限が無くて調べられないときは、無いものとせずに`IO`にする。
`dimensions/`の下に1つでも調べられないフォルダがあれば、`dimension_ids`は`IO`になる。

生成されていない次元のディレクトリは存在しないことがある（実データでは`the_nether` / `the_end`に`data/`だけがあり、`region/`は無かった）。
`region/`が無い次元は「チャンクが1つも無い次元」として扱う。

---

## 2. level.dat

Gzip圧縮されたNBT。ルートは空名の`TAG_Compound`で、`Data`キーの下に本体がある。

**26.xでは大幅に軽量化されている。** ゲームルール・ワールド生成設定・天候・スコアボードなどは、`data/minecraft/`配下の個別ファイルへ分離された。実データでは450バイトほどしかない。

| キー | 型 | 内容 |
|---|---|---|
| `Data.DataVersion` | `Int` | `5023`（26.3） |
| `Data.version_history` | `List<Int>` | このファイルを書いたDataVersionの履歴。26.3で追加。例: `[5023]` |
| `Data.version` | `Int` | NBT保存形式のバージョン。`19133` |
| `Data.LevelName` | `String` | ワールド名 |
| `Data.Time` | `Long` | ワールドの経過時間（tick） |
| `Data.LastPlayed` | `Long` | 最終プレイ時刻（Unixミリ秒） |
| `Data.GameType` | `Int` | 0=サバイバル 1=クリエイティブ 2=アドベンチャー 3=スペクテイター |
| `Data.allowCommands` | `Byte` | |
| `Data.initialized` | `Byte` | |
| `Data.WasModded` | `Byte` | |
| `Data.singleplayer_uuid` | `IntArray` | 4要素 |
| `Data.ServerBrands` | `List<String>` | 例: `["vanilla"]` |
| `Data.difficulty_settings` | `Compound` | `difficulty`(String) / `hardcore`(Byte) / `locked`(Byte) |
| `Data.spawn` | `Compound` | `pos`(IntArray 3要素) / `pitch`(Float) / `yaw`(Float) / `dimension`(String) |
| `Data.Version` | `Compound` | `Id`(Int) / `Name`(String) / `Series`(String) / `Snapshot`(Byte) |
| `Data.DataPacks` | `Compound` | `Enabled` / `Disabled`（どちらも`List<String>`） |

> **1.21.xからの変更点**
>
> | 旧 | 新 |
> |---|---|
> | `Data.SpawnX` / `SpawnY` / `SpawnZ` / `SpawnAngle` | `Data.spawn`のcompoundに統合 |
> | `Data.Difficulty` / `DifficultyLocked` / `hardcore` | `Data.difficulty_settings`に統合 |
> | `Data.GameRules` | `data/minecraft/game_rules.dat`へ分離 |
> | `Data.WorldGenSettings` | `data/minecraft/world_gen_settings.dat`へ分離 |
> | `Data.raining` / `thundering` / `rainTime` / `thunderTime` | `data/minecraft/weather.dat`へ分離 |
> | `Data.DayTime` | `data/minecraft/world_clocks.dat`へ分離（次元ごとの`total_ticks`） |
> | `Data.ScheduledEvents` | `data/minecraft/scheduled_events.dat`へ分離 |
> | `Data.BorderCenterX`ほか | 次元ごとの`data/minecraft/world_border.dat`へ分離 |
> | `Data.DragonFight` | `the_end`の`data/minecraft/ender_dragon_fight.dat`へ分離 |

スポーン地点の`Data.spawn`への統合は1.21.9で入ったので、1.21.9から1.21.11の`level.dat`にも`Data.spawn`がある（→ 5.2）。

`Chunk`と同様、**未知のキーもすべて保持する**。

### 2.1 分離されたデータファイル

`data/minecraft/*.dat`はどれも同じ形をしている。

```
{ data: { …本体… }, DataVersion: 5023 }
```

ルートは空名の`TAG_Compound`、その直下に`data`と`DataVersion`が並ぶ。
`level.dat`だけが大文字の`Data`である点に注意。

| ファイル | `data`の中身 |
|---|---|
| `game_rules.dat` | ゲームルール名（名前空間`minecraft:`つき）→ 値 |
| `weather.dat` | `raining` / `thundering` / `rain_time` / `thunder_time` / `clear_weather_time` |
| `world_clocks.dat` | 次元ID → `{ total_ticks: Long }` |
| `world_gen_settings.dat` | `seed`(Long) / `generate_structures` / `bonus_chest` / `dimensions` |
| `random_sequences.dat` | `salt`と、シーケンス名 → `{ source: LongArray[2] }` |
| `scheduled_events.dat` | `events`(List) |
| `stopwatches.dat` | `stopwatches`(Compound) |
| `world_border.dat`（次元ごと） | `center_x` / `center_z` / `size` / `damage_per_block` / `safe_zone` / `warning_blocks` / `warning_time` / `lerp_target` / `lerp_time` |
| `chunk_tickets.dat`（次元ごと） | 読み込み維持チケット。未使用なら空 |

ゲームルール名が名前空間つきになったことに注意。旧`doFireTick` → `minecraft:fire_spread_radius_around_player`のように、名前自体が変わっているものもある。

### 2.2 書き込み時の安全策

`level.dat`の中身がおかしくなるとワールド全体が開けなくなるため、書き込みは次の順で行う。

1. 今の`level.dat`の内容と新しい内容を、それぞれ同じフォルダの一時ファイルに書き、ディスクへ同期する
2. 今の内容の一時ファイルを`level.dat_old`へリネームする
3. 新しい内容の一時ファイルを`level.dat`へリネームする
4. フォルダをディスクへ同期する

一時ファイルの名前の付け方、シンボリックリンクの扱い、権限と所有者の引き継ぎ、Windowsでの試し直し、失敗したときの後始末は、リージョンファイルと同じ（→ [20 5.2](20-anvil-region.md#52-書き出しの手順)）。
リージョンファイルと違う点は次の2つ。

- `level.dat`と`level.dat_old`が書き込み禁止でも置き換える。書き込み禁止の権限は引き継ぐ
- `level.dat_old`がまだ無ければ、`level.dat`の権限と所有者を引き継いで作る

`level.dat`か`level.dat_old`の場所にフォルダがあれば、何も変えずに`IO`にする。
ワールドを開くとき、`level.dat`が通常のファイルでなければ`IO`にする。

`players/data/<uuid>.dat`も`.dat_old`を持つ。プレイヤーデータを書き込むAPIを設ける場合は、同じ手順を使う。

---

## 3. session.lock

Minecraftは起動中、このファイルを排他ロックする（実データでは3バイトだった）。
ロックされたワールドへ書き込むとデータがおかしくなるため、本ライブラリは**書き込みモードで開くときに確認する**。

- ロックを取得できない → `IO`（メッセージで「Minecraftが起動中の可能性」を示す）
- `WorldOpenOptions.ignore_session_lock = true`で明示的に無視できる（自己責任）

**ファイルの存在では判定できない。** `session.lock`はMinecraftを終了しても残り続けるため、「ロックを取れるか」を試すしかない。

### 3.1 言語による差異

排他ロックを標準ライブラリで扱えるかは言語で分かれるため、**この確認だけは全言語で揃わない**。

| 言語 | 確認する | 手段 |
|---|:--:|---|
| C# | ○ | `FileStream`を`FileShare.None`で開く。LinuxではPOSIXのレコードロック（`FileStream.Lock`）も試す |
| Java | ○ | `FileChannel.tryLock()` |
| Python | △ | `fcntl.lockf`と`fcntl.flock`の両方。`fcntl`の無い環境（Windows）では確認しない |
| TypeScript | ✕ | Nodeに移植性のあるファイルロックAPIが無い |
| Rust | ✕ | `std`に無い。外部クレートが要る |

Minecraftのロックは、LinuxとmacOSではPOSIXのレコードロックになる。
Linuxでは`flock`とレコードロックが干渉しないので、C#とPythonはレコードロックも試す。
macOSでは`flock`がレコードロックと干渉するので、C#は`FileShare.None`だけで確かめる（`FileStream.Lock`はmacOSで使えない）。

確認しない言語でも`ignore_session_lock`は受け取る。APIの形を揃えるためで、効果は無い。**確認しない言語を使う場合、Minecraftが起動していないことは呼び出し側で保証すること。**

読み取り専用で開く場合はロックを取得しないが、起動中のワールドでは書き込み途中の状態を読む可能性があることを警告する。

---

## 4. 論理API

```
MinecraftWorld
    open(dir, options) -> MinecraftWorld
    level() -> LevelData                     -- level.dat の内容
    save_level()
    data_file(name) -> Option<NbtCompound>   -- data/minecraft/<name>.dat
    dimension(dimension_id) -> Option<Dimension>
    dimension_ids() -> Iterator<DimensionId> -- 存在するものだけ
    player_ids() -> Iterator<Uuid>
    player(uuid) -> Option<NbtCompound>
    close()

Dimension
    id() -> DimensionId
    region_folder() -> Option<RegionFolder>  -- region/
    entity_folder() -> Option<RegionFolder>  -- entities/
    poi_folder() -> Option<RegionFolder>     -- poi/
    data_file(name) -> Option<NbtCompound>   -- data/minecraft/<name>.dat
    chunk(chunk_x, chunk_z) -> Option<Chunk>
    save_chunk(chunk)
    get_block(x, y, z) -> Option<BlockState>
    set_block(x, y, z, state)
    get_biome(x, y, z) -> Option<String>
    set_biome(x, y, z, biome)
```

`get_block` / `set_block`は**絶対ワールド座標**を取り、リージョン・チャンク・セクションを内部で解決する。存在しないチャンクに対する`get_block`は`None`、`set_block`は`INVALID_ARGUMENT`（チャンクを生成する機能は持たない）。

`dimension()`や`region_folder()`などが`Option`を返すのは、生成されていない次元にはディレクトリ自体が無いため。

`dimension()`は、前に返した次元が閉じられていれば新しく開く。
`MinecraftWorld`を閉じたあとの`dimension` / `dimension_ids` / `player_ids` / `player` / `data_file` / `save_level`と、閉じた次元の操作は`INVALID_ARGUMENT`。

`player_ids`は、名前が小文字の`.dat`で終わる通常のファイルだけを返す。`player`と`data_file`は、通常のファイルが無ければ`None`を返す。
シンボリックリンクはリンク先の種類で判定し、リンク先が無ければ通常のファイルとしない。
C#は`statx`の無い古いLinux（glibc 2.28より前、musl 1.2.5より前）ではFIFOやソケットを通常のファイルと見分けられない。

### 4.1 チャンクの書き戻しとキャッシュ

`Dimension.chunk`で読んだチャンクは読んだ位置ごとにキャッシュする。

- `flush`は、変更の印が立ったチャンク（[30 1.2](30-chunk-format.md#12-変更の検出と書き出した値の独立)）を、`xPos`と`zPos`ではなく読んだ位置へ書き戻す。`xPos`と`zPos`が位置と食い違うチャンクでも、ほかのチャンクを上書きしない
- 変更の印は`RegionFolder`へ渡せたあとに下ろす。渡せなかったチャンクには印が残る。渡せたあとでファイルへの書き出しに失敗した分は、`RegionFolder`が変更として持ち続ける。どちらも、もう一度`flush`すれば書き戻せる
- `flush`は、同じリージョンのチャンクをまとめて書き戻す。1つのチャンクやフォルダで失敗しても残りを続け、最初のエラーを返す
- リージョンのファイルを開けないか書き込めないときは、そのリージョンの残りのチャンクを飛ばして次のリージョンへ進む。飛ばしたチャンクにも変更の印が残る
- `save_chunk`は、`chunk`が返したチャンクなら読んだ位置へ、ほかのチャンクなら`xPos`と`zPos`の位置へ書く
- `chunk`が返したチャンクでも、読んだあとで`xPos`か`zPos`を書き換えていれば、書き換えた位置へ書く。元の位置のディスクの内容は変えず、そのチャンクは元の位置のキャッシュから外す
- `save_chunk`は渡されたチャンクをキャッシュに置かない。書いた位置に別のインスタンスがキャッシュされていれば外し、次の`chunk`はリージョンから読み直す。渡されたチャンクがキャッシュの同じ位置にあるインスタンスそのものなら、そのまま残す
- 別の次元やワールドの`chunk`が返したチャンクを`save_chunk`へ渡しても、そのチャンクの変更の印は下ろさない。未保存の変更は読んだ次元の`flush`でも書き戻す
- `save_chunk`で書く位置のキャッシュに別のインスタンスがあり、未保存の変更を持つなら、書かずに`INVALID_ARGUMENT`にする

Rustは借用の規則でキャッシュのチャンクをそのまま`save_chunk`へ渡せないので、複製を渡す。
複製は読んだ位置を引き継ぐが、別のインスタンスとして扱う。
また、引数が`&Chunk`なので、渡したチャンクの変更の印は下ろさない。

`MinecraftWorld.close`は、1つの次元で失敗しても残りの次元をすべて閉じてから、最初のエラーを返す。
失敗したワールドは閉じた扱いにならないので、もう一度`close`すればやり直せる。
`session.lock`のロックは持ち続けないので（→ 3章）、やり直しが終わるまでMinecraftでそのワールドを開かないこと。

---

## 5. 26.1より前の構成

ワールドの構成と`level.dat`の中身は、`level.dat`の`DataVersion`で次の2つの世代に分かれる。

| 世代 | `level.dat`のDataVersion | バージョン | 構成 |
|---|---|---|---|
| L1 | 4785以下 | 1.13〜1.21.x | この章 |
| L2 | 4786以降 | 26.1以降 | 1〜4章 |

世代はワールドを開いたときに決め、`level.dat`の読み書きと次元・プレイヤー・データファイルの場所に使う。
`level.dat`に`DataVersion`が無いワールド（1.9より前）はL1として扱う。

`WorldOpenOptions.format_data_version`を指定すると、`level.dat`の`DataVersion`の代わりにその値で世代を選ぶ。
指定した値はそのワールドから読むすべてのチャンクの世代の選び方にも使い、`ChunkReadOptions.format_data_version`より優先する（[30 7.1](30-chunk-format.md#71-世代の表)）。
指定できる値は`1519`以上で、それ未満は`INVALID_ARGUMENT`。

チャンクの世代はワールドの世代とは別に、チャンクごとに決まる。L1のワールドにも形式の違うチャンクが混ざりうる。

### 5.1 ディレクトリ構成

```
<ワールド名>/
├─ level.dat              ゲームルールや天候なども中に入っている
├─ level.dat_old
├─ session.lock
├─ region/                オーバーワールドの地形
├─ entities/              オーバーワールドのエンティティ（1.17以降）
├─ poi/                   オーバーワールドのPOI（1.14以降）
├─ data/<名前>.dat        オーバーワールドとワールド単位のデータ
├─ playerdata/<uuid>.dat  プレイヤー
├─ DIM-1/                 ネザー（region/ entities/ poi/ data/）
├─ DIM1/                  エンド（同上）
└─ dimensions/<名前空間>/<パス>/   データパックが足した次元
```

| 次元ID | ディレクトリ |
|---|---|
| `minecraft:overworld` | ワールドの直下 |
| `minecraft:the_nether` | `DIM-1/` |
| `minecraft:the_end` | `DIM1/` |
| `<ns>:<path>`（上の3つ以外） | `dimensions/<ns>/<path>/` |

- オーバーワールドは直下に`region/`があるときだけ存在するとみなす。ネザーとエンドは`DIM-1/` `DIM1/`のディレクトリの有無で判断する
- `dimensions/`の下の次元は1.1の方法で探す
- `dimension_ids`は、存在する標準の3次元をオーバーワールド、ネザー、エンドの順に並べ、そのあとに`dimensions/`の下の次元をIDの順に並べる。`dimensions/`の下に標準の3次元のIDと同じ名前のディレクトリがあっても、標準の次元としては数えない
- `player_ids` / `player`は`playerdata/`を読む
- `data_file`は`<次元のディレクトリ>/data/<名前>.dat`を読む。`MinecraftWorld.data_file`はワールドの直下の`data/<名前>.dat`を読むので、オーバーワールドの`Dimension.data_file`と同じファイルになる

### 5.2 level.dat

ゲームルール（`Data.GameRules`）などは`level.dat`の中に入っている（2章の「1.21.xからの変更点」）。
これらは`LevelData.data`から生のNBTとしてたどる。

名前つきの取得子はL1では次のキーを読む。

| 取得子 | L1のキー | 内容 |
|---|---|---|
| `spawn_pos` | `Data.spawn.pos`。無ければ`Data.SpawnX` / `SpawnY` / `SpawnZ`（`Int`） | `[x, y, z]`にまとめて返す |
| `difficulty` | `Data.Difficulty`（`Byte`） | `0` `peaceful`、`1` `easy`、`2` `normal`、`3` `hard`に直して返す。ほかの値は`MALFORMED_DATA` |
| `is_hardcore` | `Data.hardcore`（`Byte`） | |
| `spawn_dimension` | `Data.spawn.dimension` | `Data.spawn`が無ければ`UNSUPPORTED_FEATURE` |

`Data.spawn`は1.21.9から使われている。1.21.9から1.21.11の`level.dat`はL1だが、`SpawnX`などを持たない。

`data_version`、`version_name`、`level_name`、`time`、`game_type`はL2と同じキーを読む。
