"""適合性検証ツール
全言語が同じインターフェースで同じ出力を出す

``spec/run-conformance.sh``がこのツールを全言語ぶん起動し、
出力を相互にdiffすることで「全言語が同一に振る舞う」ことを機械的に確かめる
"""

from __future__ import annotations

import os
import sys

from . import TARGET_DATA_VERSION
from .anvil import ChunkCompression, RegionFile, RegionFileMode
from .world import BlockState, Chunk, ChunkReadOptions, VersionMismatchAction
from .errors import ErrorCode, SpringNbtError
from .nbt import (
    Compression,
    NamedTag,
    NbtByte,
    NbtByteArray,
    NbtCompound,
    NbtDouble,
    NbtFloat,
    NbtFormat,
    NbtInt,
    NbtIntArray,
    NbtList,
    NbtLong,
    NbtLongArray,
    NbtReadOptions,
    NbtShort,
    NbtString,
    NbtTag,
    NbtWriteOptions,
    mutf8,
    read_bytes_all,
    read_bytes_at,
    read_file,
    write_bytes,
)
from .nbt import snbt as snbt_module

def nbt_list(data: bytes, fmt) -> str:
    """連なったNBTを、位置を追いながら一覧として書き出す"""
    options = NbtReadOptions(fmt=fmt, compression=Compression.NONE)
    all_tags = read_bytes_all(data, options)
    lines = ["count %d" % len(all_tags)]

    offset = 0
    index = 0

    # 位置を指定した読み込みでも同じ並びになることを確かめる
    while offset < len(data):
        result = read_bytes_at(data, offset, options)
        lines.append("%d %d %d %s %d"
                     % (index, offset, result.end, result.tag.name, len(result.tag.tag)))
        offset = result.end
        index += 1

    lines.append("total %d %d" % (index, offset))
    return "\n".join(lines) + "\n"


USAGE = """使い方:
  python -m spring_nbt_library.conformance decode  <入力パス> <出力JSONパス> [--format network]
  python -m spring_nbt_library.conformance encode  <入力パス> <出力バイナリパス> [--format network]
  python -m spring_nbt_library.conformance snbt    <入力パス> <出力SNBTパス> [--format network]
  python -m spring_nbt_library.conformance nbt-list <入力パス> <出力テキストパス> [--format network]
  python -m spring_nbt_library.conformance region-list    <入力mcaパス> <出力テキストパス>
  python -m spring_nbt_library.conformance region-rewrite <入力mcaパス> <出力mcaパス>
  python -m spring_nbt_library.conformance chunk-report   <入力チャンクnbt> <出力テキストパス>
  python -m spring_nbt_library.conformance chunk-edit     <入力チャンクnbt> <出力nbtパス>
  python -m spring_nbt_library.conformance snbt-parse         <入力テキストパス> <出力テキストパス>
  python -m spring_nbt_library.conformance block-state-parse  <入力テキストパス> <出力テキストパス>
  python -m spring_nbt_library.conformance version
  """


# ---------------------------------------------------------------------------
# 正規化JSON
#
# 浮動小数点をビットパターンで、64bit整数を10進文字列で表すのが要
# 10進表記の丸めやJSON数値の精度は処理系ごとに差が出るため、
# そのまま出すと言語間で出力が一致しない
#
# ---------------------------------------------------------------------------

_JSON_ESCAPES = {
    '"': '\\"',
    "\\": "\\\\",
    "\b": "\\b",
    "\f": "\\f",
    "\n": "\\n",
    "\r": "\\r",
    "\t": "\\t",
}


def _json_string(text: str) -> str:
    """JSON文字列を書き出す
    非ASCIIは必ず``\\uXXXX``へエスケープする

    エスケープの単位は**UTF-16コード単位**
    C# / Javaと桁数を揃えるため、補助文字はサロゲートペアの2つに分けて出す
    """
    parts = ['"']

    # コードポイントごとに、必要ならUTF-16コード単位へ分解して書く
    for character in text:
        # 決まった置き換えがある文字は、そのまま使う
        if character in _JSON_ESCAPES:
            parts.append(_JSON_ESCAPES[character])
            continue

        code = ord(character)

        # ASCIIの印字可能文字だけ生で出す
        if 0x20 <= code <= 0x7E:
            parts.append(character)
        elif code >= 0x10000:
            offset = code - 0x10000
            parts.append("\\u%04x" % (0xD800 + (offset >> 10)))
            parts.append("\\u%04x" % (0xDC00 + (offset & 0x3FF)))
        else:
            parts.append("\\u%04x" % code)

    parts.append('"')
    return "".join(parts)


def _hex_bits(data: bytes) -> str:
    return "0x" + data.hex()


def _to_hex(data: bytes) -> str:
    return data.hex()


def _json_tag(tag: NbtTag) -> str:
    parts = ['{"type":', _json_string(tag.type.as_string())]

    # listだけはvalueの前にelement_typeが入る（仕様が定めるキー順）
    if isinstance(tag, NbtList):
        parts.append(',"element_type":')
        parts.append(_json_string(tag.element_type.as_string()))

    parts.append(',"value":')

    import struct

    # 型ごとに、正規化JSONでの表し方を変える
    if isinstance(tag, (NbtByte, NbtShort, NbtInt)):
        parts.append("%d" % tag.value)
    elif isinstance(tag, NbtLong):
        # 64bit整数はJSON数値だと処理系によって精度が落ちるため10進文字列で表す
        parts.append(_json_string("%d" % tag.value))
    elif isinstance(tag, NbtFloat):
        parts.append(_json_string(_hex_bits(struct.pack(">f", tag.value))))
    elif isinstance(tag, NbtDouble):
        parts.append(_json_string(_hex_bits(struct.pack(">d", tag.value))))
    elif isinstance(tag, NbtString):
        parts.append(_json_string(tag.value))

        # MUTF-8のバイト列も併記する
        # 孤立サロゲートなどUTF-8に写せない値を厳密に比較するため
        parts.append(',"mutf8":')
        parts.append(_json_string(_to_hex(mutf8.encode(tag.value))))
    elif isinstance(tag, (NbtByteArray, NbtIntArray)):
        parts.append("[" + ",".join("%d" % value for value in tag.value) + "]")
    elif isinstance(tag, NbtLongArray):
        # 64bit整数は10進文字列の配列で表す
        parts.append("[" + ",".join(_json_string("%d" % value) for value in tag.value) + "]")
    elif isinstance(tag, NbtList):
        parts.append("[" + ",".join(_json_tag(item) for item in tag) + "]")
    elif isinstance(tag, NbtCompound):
        # JSONオブジェクトだと挿入順の保持が処理系依存になるため、組の配列で表す
        entries = []
        # compoundはキーと値の組の配列として写す
        # 挿入順を保つため
        for key, value in tag.items():
            entries.append("[" + _json_string(key) + "," + _json_tag(value) + "]")
        parts.append("[" + ",".join(entries) + "]")
    else:
        raise SpringNbtError.malformed("JSON へ写せないタグ: %s" % tag.type.as_string())

    parts.append("}")
    return "".join(parts)


def normalized_json(named: NamedTag, fmt: NbtFormat) -> str:
    """ルートを含む全体をJSON文字列へ変換する
    末尾に改行を1つ付ける
    """
    return "".join([
        '{"format":', _json_string(fmt.value),
        ',"root_name":', _json_string(named.name),
        ',"root":', _json_tag(named.tag),
        "}\n",
    ])



# ---------------------------------------------------------------------------
# リージョンファイル
#
# ---------------------------------------------------------------------------


def region_list(region: RegionFile) -> str:
    """存在するチャンクを1行1チャンクで書き出す
    並びはロケーションテーブルの添字順

    各行は「絶対X 絶対Z タイムスタンプ 圧縮方式 圧縮後バイト数 展開後バイト数 ルート直下キー数」
    """
    lines = ["region %d %d" % (region.region_x, region.region_z)]
    total = 0

    # 存在するチャンクを順に読み、要約を組み立てる
    for position in region.chunk_positions():
        raw = region.read_chunk_raw(position.x, position.z)

        # 一覧にあっても中身の無いチャンクは数えない
        if raw is None:
            continue

        chunk = region.read_chunk(position.x, position.z)
        key_count = 0
        plain_length = 0

        # 読めたチャンクだけを数える
        if chunk is not None:
            key_count = len(chunk)
            plain_length = len(write_bytes(
                NamedTag("", chunk), NbtWriteOptions(compression=Compression.NONE)))

        lines.append("%d %d %d %s %d %d %d" % (
            position.x, position.z, region.timestamp(position.x, position.z),
            raw.compression.as_string(), len(raw.data), plain_length, key_count))
        total += 1

    lines.append("total %d" % total)
    return "\n".join(lines) + "\n"


def region_rewrite(source: RegionFile, output_path: str) -> None:
    """全チャンクを読み直し、無圧縮で新しいリージョンへ詰め直して書き出す

    無圧縮にするのは、zlibの出力が処理系ごとに違い、
    圧縮したままでは言語間でバイトが一致しないため
    """
    # 途中結果が残らないよう、書き出し先は必ず作り直す
    if os.path.exists(output_path):
        os.remove(output_path)

    with RegionFile.open(output_path, RegionFileMode.READ_WRITE) as destination:
        # 読み込んだチャンクを、そのまま出力側へ詰め直す
        for position in source.chunk_positions():
            chunk = source.read_chunk(position.x, position.z)

            # 中身の無いチャンクは詰め直す対象にしない
            if chunk is None:
                continue

            destination.write_chunk(position.x, position.z, chunk, ChunkCompression.NONE)
            destination.set_timestamp(
                position.x, position.z, source.timestamp(position.x, position.z))

        destination.flush()



# ---------------------------------------------------------------------------
# チャンク（Worldレイヤ）
#
# ---------------------------------------------------------------------------


def uses_biome_ids(chunk: Chunk, y: int) -> bool:
    """バイオームを数値のIDで持つチャンクか

    ``get_biome``が``UNSUPPORTED_FEATURE``になれば、数値のIDで持つ1.17までの形式
    """
    try:
        chunk.get_biome(0, y, 0)
    except SpringNbtError as error:
        # ほかのエラーは検証の失敗としてそのまま伝える
        if error.code != ErrorCode.UNSUPPORTED_FEATURE:
            raise

        return True

    return False


def chunk_describe(chunk: Chunk) -> str:
    """チャンクの全ブロック・全バイオームを走査して集計する

    パレットとビットストレージを端から端まで通すので、
    ビット詰めの実装が1か所でもずれれば集計値が変わる
    """
    lines = ["chunk %d %d %d %s" % (chunk.x, chunk.z, chunk.min_section_y, chunk.status)]
    blocks = {}
    biomes = {}
    biome_ids = {}
    numeric_biomes = False
    section_ys = chunk.section_ys

    # 最初に読む位置で、バイオームを名前とIDのどちらで持つかを決める
    if len(section_ys) > 0:
        numeric_biomes = uses_biome_ids(chunk, section_ys[0] * 16)

    # セクションごとにブロックとバイオームを数え上げる
    for section_y in chunk.section_ys:
        section = chunk.section(section_y)
        block_palette = 0
        biome_palette = 0
        block_bits = 0
        biome_bits = 0

        # ブロックを持つセクションだけ、パレットの形を記録する
        if section.has_block_states:
            block_palette = len(section.block_states.palette)
            block_bits = section.block_states.bits_per_entry

        # バイオームを持つセクションだけ、パレットの形を記録する
        if section.has_biomes:
            biome_palette = len(section.biomes.palette)
            biome_bits = section.biomes.bits_per_entry

        lines.append("section %d %d %d %d %d"
                     % (section_y, block_palette, block_bits, biome_palette, biome_bits))

        # 全ブロックを1つずつ読んで、状態の文字列表現ごとに数える
        for y in range(16):
            for z in range(16):
                for x in range(16):
                    block = chunk.get_block(x, (section_y * 16) + y, z)

                    # ブロックを持たないセクションの位置は数えない
                    if block is None:
                        continue

                    key = str(block)
                    blocks[key] = blocks.get(key, 0) + 1

        # バイオームは世代で単位が違うので、1ブロックずつ読んで数える
        for y in range(16):
            for z in range(16):
                for x in range(16):
                    # 数値のIDで持つチャンクは、IDごとに数える
                    if numeric_biomes:
                        biome_id = chunk.get_biome_id(x, (section_y * 16) + y, z)

                        # Biomesを読めない位置は数えない
                        if biome_id is None:
                            continue

                        biome_ids[biome_id] = biome_ids.get(biome_id, 0) + 1
                        continue

                    biome = chunk.get_biome(x, (section_y * 16) + y, z)

                    # バイオームを持たないセクションの位置は数えない
                    if biome is None:
                        continue

                    biomes[biome] = biomes.get(biome, 0) + 1

    # 名前の昇順で出すので、内部の並びに関係なく同じ出力になる
    for key in sorted(blocks):
        lines.append("block %s %d" % (key, blocks[key]))

    # 名前の昇順で出すので、内部の並びに関係なく同じ出力になる
    for key in sorted(biomes):
        lines.append("biome %s %d" % (key, biomes[key]))

    # IDの数値の昇順で出す
    for key in sorted(biome_ids):
        lines.append("biome-id %d %d" % (key, biome_ids[key]))

    return "\n".join(lines) + "\n"


def chunk_edit(chunk: Chunk) -> None:
    """決まった手順でチャンクを編集する
    全言語で同じ結果になるはず

    パレット拡張・ビット幅の再計算・未使用要素の掃除を一通り通す
    """
    base_y = chunk.min_section_y * 16

    # パレットに無いブロックを次々に置き、ビット幅の拡張を起こす
    for index in range(20):
        state = BlockState.parse("minecraft:edited_%d[step=%d]" % (index, index))
        chunk.set_block(index % 16, base_y + (index // 16), index % 16, state)

    # プロパティ付きのブロックを置く
    # 1つ目と2つ目はプロパティの並び順だけが違う同じ状態、3つ目は名前空間を省いて書いた別の状態
    chunk.set_block(1, base_y + 2, 1, BlockState.parse("minecraft:oak_stairs[facing=north,half=top]"))
    chunk.set_block(2, base_y + 2, 2, BlockState.parse("minecraft:oak_stairs[half=top,facing=north]"))
    chunk.set_block(3, base_y + 2, 3, BlockState.parse("oak_stairs[facing=south]"))

    # プロパティの無いブロックを置く
    # パレットには文字列で入るので、Compoundの要素と混ざったリストの書き出しを通る
    chunk.set_block(4, base_y + 2, 4, BlockState.parse("minecraft:edited_plain"))

    # バイオームも書き換える
    # 数値のIDで持つチャンクは、名前の代わりにID（2は砂漠、21はジャングル）で書く
    if uses_biome_ids(chunk, base_y):
        chunk.set_biome_id(0, base_y, 0, 2)
        chunk.set_biome_id(8, base_y + 8, 8, 21)
    else:
        chunk.set_biome(0, base_y, 0, "minecraft:desert")
        chunk.set_biome(8, base_y + 8, 8, "minecraft:jungle")

    # 使われなくなったパレット要素を掃除する
    chunk.compact()

    # 高さマップと光源は再計算しないので、無効化してMinecraftに任せる
    chunk.clear_heightmaps()
    chunk.invalidate_lighting()


def read_chunk_file(path: str) -> Chunk:
    """チャンクNBTのファイルを読む"""
    named = read_file(path)

    # 検証では、DataVersionが扱える形式より古くても警告にせずそのまま読む
    options = ChunkReadOptions(on_version_mismatch=VersionMismatchAction.IGNORE)
    return Chunk.from_nbt(named.tag, options)


# ---------------------------------------------------------------------------
# コマンド
# ---------------------------------------------------------------------------


def _parse_format(args) -> NbtFormat:
    """``--format network``が指定されていればネットワーク形式として読む"""
    # 3番目以降の引数からオプションを探す
    for index in range(3, len(args) - 1):
        if args[index] == "--format" and args[index + 1] == "network":
            return NbtFormat.NETWORK

    return NbtFormat.JAVA


def _write_text_file(path: str, content: str) -> None:
    """改行を変換せず、BOMも付けずにUTF-8で書く

    孤立サロゲートを含みうるため``surrogatepass``で符号化する
    """
    with open(path, "wb") as handle:
        handle.write(content.encode("utf-8", "surrogatepass"))


def _parse_lines(content: str, parse) -> str:
    """1行に1件の入力（UTF-8の16進）を順に解析し、入力に続けて結果かエラーコードを書く"""
    lines = content.split("\n")

    # 末尾の改行の後ろは1件に数えない
    if lines[-1] == "":
        lines.pop()

    result = []

    # 1件ずつ解析し、失敗しても次へ進む
    for line in lines:
        text = bytes.fromhex(line).decode("utf-8")

        try:
            result.append("%s OK %s\n" % (line, parse(text)))
        except SpringNbtError as error:
            result.append("%s ERROR %s\n" % (line, error.code.as_string()))

    return "".join(result)


def _parse_snbt_line(text: str) -> str:
    """SNBTを解析し、``{"": 値}``の無圧縮NBTの16進を返す"""
    root = NbtCompound()
    root.set("", snbt_module.parse(text))
    # 値を1段包むので、深さの上限いっぱいの値も書けるように上限を上げておく
    options = NbtWriteOptions(compression=Compression.NONE, max_depth=1024)
    return write_bytes(NamedTag("", root), options).hex()


def _parse_block_state_line(text: str) -> str:
    """ブロック状態を解析し、文字列表現のUTF-8の16進を返す"""
    return str(BlockState.parse(text)).encode("utf-8").hex()


def main(argv=None) -> int:
    # 省略されたらコマンドライン引数を使う
    if argv is None:
        argv = sys.argv[1:]

    # 引数が無ければ使い方を出して終わる
    if len(argv) == 0:
        sys.stderr.write(USAGE + "\n")
        return 2

    command = argv[0]

    # versionは入力ファイルを取らない
    if command == "version":
        sys.stdout.write(
            "python spring-nbt-library target_data_version=%d\n" % TARGET_DATA_VERSION)
        return 0

    # 知らないコマンドなら使い方を出して終わる
    if command not in ("decode", "encode", "snbt", "nbt-list",
                       "region-list", "region-rewrite",
                       "chunk-report", "chunk-edit",
                       "snbt-parse", "block-state-parse"):
        sys.stderr.write(USAGE + "\n")
        return 2

    # ここから先は入力と出力のパスが要る
    if len(argv) < 3:
        sys.stderr.write(USAGE + "\n")
        return 2

    fmt = _parse_format(argv)

    try:
        # 1行に1件の文字列を解析する
        if command in ("snbt-parse", "block-state-parse"):
            parse = _parse_snbt_line

            # ブロック状態のときは解析する関数を差し替える
            if command == "block-state-parse":
                parse = _parse_block_state_line

            with open(argv[1], "rb") as handle:
                content = handle.read().decode("utf-8")

            _write_text_file(argv[2], _parse_lines(content, parse))
            return 0

        # チャンクの要約を書き出す
        if command == "chunk-report":
            _write_text_file(argv[2], chunk_describe(read_chunk_file(argv[1])))
            return 0

        # 決まった手順で編集したチャンクを書き出す
        if command == "chunk-edit":
            chunk = read_chunk_file(argv[1])
            chunk_edit(chunk)
            options = NbtWriteOptions(compression=Compression.NONE)

            with open(argv[2], "wb") as handle:
                handle.write(write_bytes(NamedTag("", chunk.to_nbt()), options))

            return 0

        # 連なったNBTを一覧にする
        if command == "nbt-list":
            with open(argv[1], "rb") as handle:
                data = handle.read()

            _write_text_file(argv[2], nbt_list(data, fmt))
            return 0

        # リージョン系はNBTの読み込みを経由しない
        if command in ("region-list", "region-rewrite"):
            with RegionFile.open(argv[1], RegionFileMode.READ_ONLY) as region:
                # チャンク一覧を書き出す
                if command == "region-list":
                    _write_text_file(argv[2], region_list(region))
                else:
                    region_rewrite(region, argv[2])

            return 0

        named = read_file(argv[1], NbtReadOptions(fmt=fmt))

        # 正規化JSONを書き出す
        if command == "decode":
            _write_text_file(argv[2], normalized_json(named, fmt))
        elif command == "encode":
            options = NbtWriteOptions(fmt=fmt, compression=Compression.NONE)
            with open(argv[2], "wb") as handle:
                handle.write(write_bytes(named, options))
        else:
            _write_text_file(argv[2], snbt_module.write(named.tag) + "\n")
    except SpringNbtError as error:
        # 言語間で同じErrorCodeを出すことが検証対象なので、コードを機械可読な形で出す
        sys.stderr.write("ERROR %s %s\n" % (error.code.as_string(), error.message))
        return 1

    return 0


if __name__ == "__main__":
    sys.exit(main())
