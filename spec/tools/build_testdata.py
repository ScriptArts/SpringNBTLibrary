#!/usr/bin/env python3
"""共通テストベクタを生成する。

重要な設計方針として、このスクリプトは**ライブラリ本体を一切使わない**。
仕様書の記述だけを根拠に、独立した最小のNBTライタを内蔵してバイト列を組み立てる。
ライブラリでベクタを作ると、ライブラリのバグをそのまま期待値にしてしまうため。

使い方:
    python3 spec/tools/build_testdata.py
"""

from __future__ import annotations

import gzip
import json
import os
import struct
import zlib

# ---------------------------------------------------------------------------
# 独立した最小のNBTライタ（仕様書の記述だけを根拠に実装する）
# ---------------------------------------------------------------------------

TAG_END = 0
TAG_BYTE = 1
TAG_SHORT = 2
TAG_INT = 3
TAG_LONG = 4
TAG_FLOAT = 5
TAG_DOUBLE = 6
TAG_BYTE_ARRAY = 7
TAG_STRING = 8
TAG_LIST = 9
TAG_COMPOUND = 10
TAG_INT_ARRAY = 11
TAG_LONG_ARRAY = 12

#: テストベクタのチャンクに入れるDataVersion。26.3の値
DATA_VERSION = 5023

#: 26.4からの形式（バイオームが1ブロックごとで、生成段階のキーが`status`）のベクタに入れるDataVersion。26.4.1の値
BLOCK_BIOMES_DATA_VERSION = 5141

#: 26.2までの形式（パレットの要素がName / Properties）のベクタに入れるDataVersion。26.2の値
OLD_PALETTE_DATA_VERSION = 4903

#: 1.17までの形式（本体がLevelの中にある）のベクタに入れるDataVersion。1.16.5の値
LEVEL_DATA_VERSION = 2586

#: ビット詰めが64bitの境目をまたぎ、バイオームがint[1024]の形式のベクタに入れるDataVersion。1.15.2の値
SPANNING_DATA_VERSION = 2230

#: バイオームが列ごとのint[256]の形式のベクタに入れるDataVersion。1.14.4の値
BIOMES_2D_DATA_VERSION = 1976

#: ブロックを数値のIDで持つ形式のベクタに入れるDataVersion。1.12.2の値
NUMERIC_IDS_DATA_VERSION = 1343


def mutf8_encode(text: str) -> bytes:
    """文字列をMUTF-8へ符号化する。

    標準UTF-8との違いは、U+0000がC0 80になることと、
    補助文字がサロゲートペアへ分解されて3バイト × 2になること。
    """
    out = bytearray()

    # Pythonのstrはコードポイント単位なので、まずUTF-16コード単位へ落とす
    units = []
    for ch in text:
        code = ord(ch)
        if code >= 0x10000:
            # 補助文字はサロゲートペアへ分解する
            code -= 0x10000
            units.append(0xD800 + (code >> 10))
            units.append(0xDC00 + (code & 0x3FF))
        else:
            units.append(code)

    # コード単位ごとに1〜3バイトへ展開する
    for unit in units:
        if 0x0001 <= unit <= 0x007F:
            out.append(unit)
        elif unit == 0x0000 or unit <= 0x07FF:
            out.append(0xC0 | ((unit >> 6) & 0x1F))
            out.append(0x80 | (unit & 0x3F))
        else:
            out.append(0xE0 | ((unit >> 12) & 0x0F))
            out.append(0x80 | ((unit >> 6) & 0x3F))
            out.append(0x80 | (unit & 0x3F))

    return bytes(out)


def write_string(text: str) -> bytes:
    """u16のバイト長を前置したMUTF-8文字列。"""
    encoded = mutf8_encode(text)
    if len(encoded) > 65535:
        raise ValueError("文字列が長すぎる: %d バイト" % len(encoded))
    return struct.pack(">H", len(encoded)) + encoded


class Tag:
    """タグIDとペイロードの組。"""

    def __init__(self, tag_id: int, payload: bytes) -> None:
        self.tag_id = tag_id
        self.payload = payload


def t_byte(value: int) -> Tag:
    return Tag(TAG_BYTE, struct.pack(">b", value))


def t_short(value: int) -> Tag:
    return Tag(TAG_SHORT, struct.pack(">h", value))


def t_int(value: int) -> Tag:
    return Tag(TAG_INT, struct.pack(">i", value))


def t_long(value: int) -> Tag:
    return Tag(TAG_LONG, struct.pack(">q", value))


def t_float(value: float) -> Tag:
    return Tag(TAG_FLOAT, struct.pack(">f", value))


def t_float_bits(bits: int) -> Tag:
    """ビットパターンを直接指定する。NaNの表現を固定したい場合に使う。"""
    return Tag(TAG_FLOAT, struct.pack(">I", bits))


def t_double(value: float) -> Tag:
    return Tag(TAG_DOUBLE, struct.pack(">d", value))


def t_double_bits(bits: int) -> Tag:
    return Tag(TAG_DOUBLE, struct.pack(">Q", bits))


def t_byte_array(values: list) -> Tag:
    payload = struct.pack(">i", len(values))
    for value in values:
        payload += struct.pack(">b", value)
    return Tag(TAG_BYTE_ARRAY, payload)


def t_string(text: str) -> Tag:
    return Tag(TAG_STRING, write_string(text))


def t_string_raw(raw: bytes) -> Tag:
    """MUTF-8のバイト列を直接指定する。孤立サロゲートを書くために使う。"""
    return Tag(TAG_STRING, struct.pack(">H", len(raw)) + raw)


def t_list(element_id: int, elements: list) -> Tag:
    payload = struct.pack(">Bi", element_id, len(elements))
    for element in elements:
        payload += element.payload
    return Tag(TAG_LIST, payload)


def t_compound(entries: list) -> Tag:
    """entriesは (名前, Tag) の並び。挿入順がそのまま出力順になる。"""
    payload = b""
    for name, tag in entries:
        payload += struct.pack(">B", tag.tag_id)
        payload += write_string(name)
        payload += tag.payload
    payload += struct.pack(">B", TAG_END)
    return Tag(TAG_COMPOUND, payload)


def t_int_array(values: list) -> Tag:
    payload = struct.pack(">i", len(values))
    for value in values:
        payload += struct.pack(">i", value)
    return Tag(TAG_INT_ARRAY, payload)


def t_long_array(values: list) -> Tag:
    payload = struct.pack(">i", len(values))
    for value in values:
        payload += struct.pack(">q", value)
    return Tag(TAG_LONG_ARRAY, payload)


def to_java_file(name: str, root: Tag) -> bytes:
    """ファイル形式（名前付きルート）のバイト列にする。"""
    return struct.pack(">B", root.tag_id) + write_string(name) + root.payload


def to_network(root: Tag) -> bytes:
    """ネットワーク形式（無名ルート、1.20.2+）のバイト列にする。"""
    return struct.pack(">B", root.tag_id) + root.payload


# ---------------------------------------------------------------------------
# ベクタ定義
# ---------------------------------------------------------------------------

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
TESTDATA = os.path.join(REPO_ROOT, "spec", "testdata")

VECTORS = []


def write_if_changed(path, data):
    """内容が変わるときだけ書き出す。

    Gzip / Zlibの出力バイト列はzlibの実装とバージョンで変わる。
    毎回書き出すと、同じ内容なのに環境ごとに差分が出てしまい、
    「テストベクタが生成器から再現できる」ことをCIで確かめられなくなる。

    そこで**展開後の中身が同じなら書き換えない**。
    圧縮方式そのものを変えたときはバイト列も中身も変わるので、ちゃんと更新される。
    """
    os.makedirs(os.path.dirname(path), exist_ok=True)

    if os.path.exists(path):
        with open(path, "rb") as handle:
            existing = handle.read()

        # 中身が同じなら触らない
        if existing == data:
            return

        if same_after_decompression(existing, data):
            return

    with open(path, "wb") as handle:
        handle.write(data)


def same_after_decompression(existing, data):
    """2つのバイト列が、展開すると同じ内容になるか。

    どちらかが展開できない形式なら「違う」とみなす。
    """
    try:
        return decompress_for_compare(existing) == decompress_for_compare(data)
    except Exception:
        # 展開できない以上、同じとは言い切れない
        return False


def decompress_for_compare(data):
    """先頭バイトから方式を判定して展開する。判定できなければそのまま返す。"""
    if len(data) >= 2 and data[0] == 0x1F and data[1] == 0x8B:
        return gzip.decompress(data)

    if len(data) >= 2 and (data[0] & 0x0F) == 0x08 and (((data[0] << 8) | data[1]) % 31) == 0:
        return zlib.decompress(data)

    # リージョンファイルは中に複数のチャンクを抱えるので、構造を解いて比べる
    if looks_like_region(data):
        return region_contents(data)

    return data


def looks_like_region(data):
    """リージョンファイルらしい形をしているか。"""
    return len(data) >= 2 * SECTOR and len(data) % SECTOR == 0


def region_contents(data):
    """リージョンファイルを、圧縮に依存しない「論理的な中身」へ均す。

    位置表・タイムスタンプ表と、各チャンクの (圧縮方式ID, 展開後のバイト列) を並べる。
    圧縮結果そのものはzlibの実装で変わるため、比較には使わない。
    """
    parts = [data[:2 * SECTOR]]

    # 位置表の1024エントリを順に見て、存在するチャンクを取り出す
    for index in range(1024):
        offset, sectors = struct.unpack_from(">I", data, index * 4)[0] >> 8, data[index * 4 + 3]

        if offset == 0 or sectors == 0:
            continue

        start = offset * SECTOR

        if start + 5 > len(data):
            raise ValueError("位置表がファイルの外を指している")

        length = struct.unpack_from(">i", data, start)[0]
        scheme = data[start + 4]
        payload = data[start + 5:start + 4 + length]

        # 外部ファイルへ退避されている場合、本体はここに無い
        if (scheme & 0x80) != 0:
            parts.append(bytes([index & 0xFF, scheme]))
            continue

        if scheme == 1:
            plain = gzip.decompress(payload)
        elif scheme == 2:
            plain = zlib.decompress(payload)
        else:
            plain = payload

        parts.append(bytes([index & 0xFF, scheme]) + plain)

    return b"\x00".join(parts)


def add_concat_vector(vector_id, filename, data, description):
    """連なったNBTのベクタを1件登録する。

    期待値ファイルは持たず、言語間で出力が一致することだけを見る。
    """
    write_if_changed(os.path.join(TESTDATA, filename), data)

    VECTORS.append({
        "id": vector_id,
        "kind": vector_id.split("/")[0],
        "input": filename,
        "format": "java",
        "compression": "none",
        "description": description,
        "roundtrip": False,
    })


def add_vector(vector_id, filename, data, description,
               fmt="java", compression="none", roundtrip=True, expect_error=None):
    """ベクタを1件登録し、ファイルへ書き出す。"""
    write_if_changed(os.path.join(TESTDATA, filename), data)

    entry = {
        "id": vector_id,
        "kind": vector_id.split("/")[0],
        "input": filename,
        "format": fmt,
        "compression": compression,
        "description": description,
    }

    if expect_error is None:
        entry["expect"] = "expect/%s.json" % vector_id
        entry["roundtrip"] = roundtrip
    else:
        # 読み込みが失敗すること自体が期待値になるベクタ
        entry["expect_error"] = expect_error
        entry["roundtrip"] = False

    VECTORS.append(entry)


def hello_world_tag():
    """最小のNBT。ルート名"hello world"のCompoundに文字列がひとつ。"""
    return t_compound([("name", t_string("Bananrama"))])


def all_tags_tag():
    """TAG_Endを除く12種のタグ型をすべて含むCompound。

    TAG_EndはCompoundの終端として書き出されるので、バイト列には13種すべてが現れる。
    """
    return t_compound([
        ("byte", t_byte(-128)),
        ("short", t_short(32767)),
        ("int", t_int(-2147483648)),
        ("long", t_long(9223372036854775807)),
        ("float", t_float(0.49823147)),
        ("double", t_double(0.4931287132182315)),
        ("byte_array", t_byte_array([-128, 0, 127])),
        ("string", t_string("Bananrama")),
        ("list", t_list(TAG_LONG, [t_long(11), t_long(12), t_long(13)])),
        ("compound", t_compound([
            ("name", t_string("Hampus")),
            ("value", t_float(0.75)),
        ])),
        ("int_array", t_int_array([-2147483648, 0, 2147483647])),
        ("long_array", t_long_array([-9223372036854775808, 0, 9223372036854775807])),
    ])


def nested_compound(depth: int) -> Tag:
    """指定した深さまでCompoundを入れ子にする。ルートを含めた段数をdepthとする。"""
    tag = t_compound([])

    # 内側から外側へ包んでいく
    for _ in range(depth - 1):
        tag = t_compound([("c", tag)])

    return tag


def build_all():
    """全ベクタを組み立てて書き出す。"""
    hello = hello_world_tag()
    add_vector(
        "nbt/hello_world", "nbt/hello_world.nbt",
        to_java_file("hello world", hello),
        "最小の Compound。ルート名が空でない例でもある")

    all_tags = all_tags_tag()
    add_vector(
        "nbt/all_tags", "nbt/all_tags.nbt",
        to_java_file("", all_tags),
        "全13タグを含む。TAG_EndはCompoundの終端として現れる")

    add_vector(
        "nbt/nested_deep", "nbt/nested_deep.nbt",
        to_java_file("", nested_compound(500)),
        "ネスト深さ 500。既定の上限 512 の直下")

    add_vector(
        "nbt/nested_too_deep", "nbt/nested_too_deep.nbt",
        to_java_file("", nested_compound(600)),
        "ネスト深さ 600。既定の上限 512 を超える",
        expect_error="LIMIT_EXCEEDED")

    add_vector(
        "nbt/empty_list", "nbt/empty_list.nbt",
        to_java_file("", t_compound([("empty", t_list(TAG_END, []))])),
        "空リスト（要素型 End）")

    add_vector(
        "nbt/empty_list_typed", "nbt/empty_list_typed.nbt",
        to_java_file("", t_compound([("empty", t_list(TAG_BYTE, []))])),
        "空リストだが要素型が Byte。第三者ツールが書いた形を壊さず往復できること")

    add_vector(
        "nbt/numeric_bounds", "nbt/numeric_bounds.nbt",
        to_java_file("", t_compound([
            ("byte_min", t_byte(-128)),
            ("byte_max", t_byte(127)),
            ("short_min", t_short(-32768)),
            ("short_max", t_short(32767)),
            ("int_min", t_int(-2147483648)),
            ("int_max", t_int(2147483647)),
            ("long_min", t_long(-9223372036854775808)),
            ("long_max", t_long(9223372036854775807)),
        ])),
        "各整数型の最小値・最大値")

    add_vector(
        "nbt/float_specials", "nbt/float_specials.nbt",
        to_java_file("", t_compound([
            ("float_positive_zero", t_float_bits(0x00000000)),
            ("float_negative_zero", t_float_bits(0x80000000)),
            ("float_infinity", t_float_bits(0x7F800000)),
            ("float_negative_infinity", t_float_bits(0xFF800000)),
            ("float_nan", t_float_bits(0x7FC00000)),
            ("double_positive_zero", t_double_bits(0x0000000000000000)),
            ("double_negative_zero", t_double_bits(0x8000000000000000)),
            ("double_infinity", t_double_bits(0x7FF0000000000000)),
            ("double_negative_infinity", t_double_bits(0xFFF0000000000000)),
            ("double_nan", t_double_bits(0x7FF8000000000000)),
        ])),
        "浮動小数点の特殊値。ビットパターンが保たれること")

    add_vector(
        "nbt/mutf8_nul", "nbt/mutf8_nul.nbt",
        to_java_file("", t_compound([("value", t_string("a\u0000b"))])),
        "U+0000 を含む文字列。C0 80 で符号化される")

    add_vector(
        "nbt/mutf8_supplementary", "nbt/mutf8_supplementary.nbt",
        to_java_file("", t_compound([("value", t_string("\U0001F600あ"))])),
        "補助文字（絵文字）と3バイト文字。CESU-8 になる")

    add_vector(
        "nbt/mutf8_lone_surrogate", "nbt/mutf8_lone_surrogate.nbt",
        to_java_file("", t_compound([("value", t_string_raw(bytes([0xED, 0xA0, 0xBD])))])),
        "孤立サロゲート。UTF-8 に写せないが往復できること")

    add_vector(
        "nbt/mutf8_max_length", "nbt/mutf8_max_length.nbt",
        to_java_file("", t_compound([("value", t_string("a" * 65535))])),
        "MUTF-8 で 65535 バイトちょうどの文字列。長さフィールドの上限")

    # 同じ内容を3種の圧縮で用意し、自動判定が働くことを確かめる
    plain = to_java_file("hello world", hello)
    add_vector(
        "nbt/uncompressed", "nbt/uncompressed.nbt", plain,
        "無圧縮。自動判定で読めること", compression="none")
    add_vector(
        "nbt/gzip", "nbt/gzip.nbt", gzip.compress(plain, mtime=0),
        "GZip 圧縮。自動判定で読めること", compression="gzip")
    add_vector(
        "nbt/zlib", "nbt/zlib.nbt", zlib.compress(plain, 6),
        "Zlib 圧縮。自動判定で読めること", compression="zlib")

    add_vector(
        "nbt/network_format", "nbt/network_format.nbt",
        to_network(t_compound([("x", t_int(1))])),
        "ネットワーク形式（無名ルート、1.20.2+）", fmt="network")

    # --- 異常系 ---

    truncated = plain[:-3]
    add_vector(
        "nbt/truncated", "nbt/truncated.nbt", truncated,
        "途中で切れた入力", expect_error="MALFORMED_DATA")

    huge = (struct.pack(">B", TAG_COMPOUND) + write_string("")
            + struct.pack(">B", TAG_BYTE_ARRAY) + write_string("a")
            + struct.pack(">i", 0x7FFFFFFF))
    add_vector(
        "nbt/huge_declared_length", "nbt/huge_declared_length.nbt", huge,
        "長さ 0x7FFFFFFF を宣言するだけの入力。確保前に弾くこと",
        expect_error="MALFORMED_DATA")

    unknown = struct.pack(">B", TAG_COMPOUND) + write_string("") + struct.pack(">B", 13)
    add_vector(
        "nbt/unknown_tag_id", "nbt/unknown_tag_id.nbt", unknown,
        "未知のタグID 13", expect_error="MALFORMED_DATA")

    negative = (struct.pack(">B", TAG_COMPOUND) + write_string("")
                + struct.pack(">B", TAG_INT_ARRAY) + write_string("a")
                + struct.pack(">i", -1))
    add_vector(
        "nbt/negative_length", "nbt/negative_length.nbt", negative,
        "長さフィールドが負値", expect_error="MALFORMED_DATA")

    trailing = plain + b"\xff"
    add_vector(
        "nbt/trailing_bytes", "nbt/trailing_bytes.nbt", trailing,
        "ルートの後に余分なバイトがある", expect_error="MALFORMED_DATA")

    # キーに孤立サロゲートを置いたベクタ。値と違いキーでは許さない
    lone_key = (struct.pack(">B", TAG_COMPOUND) + write_string("")
                + struct.pack(">B", TAG_INT)
                + struct.pack(">H", 3) + bytes([0xED, 0xA0, 0xBD])
                + struct.pack(">i", 1)
                + struct.pack(">B", TAG_END))
    add_vector(
        "nbt/mutf8_lone_surrogate_key", "nbt/mutf8_lone_surrogate_key.nbt", lone_key,
        "Compound のキーが孤立サロゲート。値と違いキーでは許さない",
        expect_error="MALFORMED_DATA")

    raw_nul = to_java_file("", t_compound([("value", t_string_raw(b"\x00"))]))
    add_vector(
        "nbt/mutf8_raw_nul", "nbt/mutf8_raw_nul.nbt", raw_nul,
        "MUTF-8 に反する素の 0x00 を含む文字列", expect_error="MALFORMED_DATA")



# ---------------------------------------------------------------------------
# SNBTとブロック状態の文字列
# ---------------------------------------------------------------------------

MALFORMED = "MALFORMED_DATA"
UNSUPPORTED = "UNSUPPORTED_FEATURE"
INVALID = "INVALID_ARGUMENT"
TOO_DEEP = "LIMIT_EXCEEDED"


def add_text_vector(vector_id, filename, data, expected, description):
    """入力と期待する出力の両方を書き出すベクタを1件登録する。

    期待値は仕様の記述から手で書き下し、基準実装の出力は使わない。
    """
    expect = "expect/%s.txt" % vector_id
    write_if_changed(os.path.join(TESTDATA, filename), data)
    write_if_changed(os.path.join(TESTDATA, expect), expected)

    VECTORS.append({
        "id": vector_id,
        "kind": vector_id.split("/")[0],
        "input": filename,
        "expect": expect,
        "format": "java",
        "compression": "none",
        "description": description,
        "roundtrip": False,
    })


def add_lines_vector(vector_id, cases, encode_result, description):
    """1行に1件の文字列を解析するベクタを登録する。

    casesは (入力の文字列, 期待する結果) の並び。結果がエラーコードの名前ならエラーを期待する。
    """
    inputs = []
    outputs = []

    # 入力はUTF-8の16進、出力は入力に続けて結果を書く
    for text, result in cases:
        line = text.encode("utf-8").hex()
        inputs.append(line + "\n")

        if isinstance(result, str) and result in (MALFORMED, UNSUPPORTED, INVALID, TOO_DEEP):
            outputs.append("%s ERROR %s\n" % (line, result))
        else:
            outputs.append("%s OK %s\n" % (line, encode_result(result)))

    add_text_vector(
        vector_id, vector_id + ".txt", "".join(inputs).encode("ascii"),
        "".join(outputs).encode("ascii"), description)


def snbt_result(value: Tag) -> str:
    """値を{"": 値}のCompoundに入れた無圧縮NBTの16進にする。"""
    return to_java_file("", t_compound([("", value)])).hex()


def int_list(values: list) -> Tag:
    return t_list(TAG_INT, [t_int(value) for value in values])


def nested_list(depth: int) -> Tag:
    """指定した段数のListを入れ子にする。一番内側は空のList。"""
    tag = t_list(TAG_END, [])

    # 内側から外側へ包んでいく
    for _ in range(depth - 1):
        tag = t_list(TAG_LIST, [tag])

    return tag


def snbt_cases():
    """SNBTの解析の境目。"""
    cases = []

    # 空白は決まった表の文字だけ
    spaces = "\u0009\u000a\u000b\u000c\u000d\u001c\u001d\u001e\u001f\u0020\u1680"
    spaces += "\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2008\u2009\u200a\u2028\u2029\u205f\u3000"
    for space in spaces:
        cases.append((space + "[1," + space + "2]" + space, int_list([1, 2])))

    for other in "\u0085\u00a0\u2007\u202f\ufeff":
        cases.append((other + "1", MALFORMED))

    # 数値の文法に当たらない語は文字列
    for word in ["_1", "_1b", "__1", "_Infinity", "_0x10", "nand", "infd", "nanf", "nan", "infinityf",
                 "Infinitys", "e5", "a+1"]:
        cases.append((word, t_string(word)))

    # 数字や符号で始まるのに数値でないものはエラー
    for broken in ["1ff", "1dd", "2.5df", "0o7d", "1_", "0x_10", "0x10_", "1i2", "1.20.1", "007", "0_0",
                   "0x", "0b2", "+", "-", ".", "-a", "+_1", "--1", "1.e", "1._5", ".e1", "1e", "1uf",
                   "1sf", "5u", "-Infinitys", "1 b"]:
        cases.append((broken, MALFORMED))

    cases += [
        ("True", t_byte(1)), ("FALSE", t_byte(0)), ("tRuE", t_byte(1)),
        ("63000000000000000000L", MALFORMED), ("0x1123456789ABCDEF0L", MALFORMED),
        ("0x1FFFFFFFFFFFFFFFFuL", MALFORMED), ("18446744073709551616uL", MALFORMED),
        ("9223372036854775808L", MALFORMED), ("-9223372036854775809L", MALFORMED),
        ("-9223372036854775808L", t_long(-9223372036854775808)),
        ("18446744073709551615uL", t_long(-1)),
        ("2147483647", t_int(2147483647)), ("2147483648", MALFORMED), ("-2147483648", t_int(-2147483648)),
        ("-1ub", MALFORMED), ("-200ub", MALFORMED), ("-1us", MALFORMED), ("-1uL", MALFORMED),
        ("-0ub", MALFORMED), ("-0x1", MALFORMED), ("-0b1", MALFORMED),
        ("0xFFFFFFFF", t_int(-1)), ("0b11111111b", t_byte(-1)), ("0xFFFFs", t_short(-1)),
        ("0xFFFFFFFFFFFFFFFFL", t_long(-1)), ("0x100000000", MALFORMED), ("0xFFub", t_byte(-1)),
        ("0x7Fsb", t_byte(127)), ("0x80sb", MALFORMED), ("-0x80sb", t_byte(-128)), ("0x1b", t_int(27)),
        ("0X1F", t_int(31)), ("0B11", t_int(3)),
        ("1i", t_int(1)), ("5ui", t_int(5)), ("5si", t_int(5)), ("1sb", t_byte(1)), ("1SS", t_short(1)),
        ("1sl", t_long(1)), ("0sb", t_byte(0)), ("0ub", t_byte(0)), ("0b", t_byte(0)), ("0b1", t_int(1)),
        ("1_000_000", t_int(1000000)), ("007.5", t_double(7.5)), ("00f", t_float(0.0)), ("+7", t_int(7)),
        ("1.", t_double(1.0)), (".5", t_double(0.5)), ("2e3", t_double(2000.0)), ("1f", t_float(1.0)),
    ]

    # 型付き配列
    cases += [
        ("[B;0xFF]", t_byte_array([-1])), ("[L;0xFFFFFFFFFFFFFFFF]", t_long_array([-1])),
        ("[L;5000000000]", t_long_array([5000000000])), ("[I;0xFFFFFFFF]", t_int_array([-1])),
        ("[B;200ub]", t_byte_array([-56])), ("[I;255ub]", t_int_array([-1])),
        ("[B;true,FALSE,1L,]", t_byte_array([1, 0, 1])), ("[B;bool(5)]", t_byte_array([1])),
        ("[ B;1b]", t_byte_array([1])), ("[B ;1b]", t_byte_array([1])),
        ("[ I ; 1, 2 ]", t_int_array([1, 2])), ("[L\n;]", t_long_array([])),
        ("[B;200]", MALFORMED), ("[B;0x100]", MALFORMED), ("[B;128L]", MALFORMED),
        ("[I;2147483648]", MALFORMED), ("[I;\"1\"]", MALFORMED), ("[I;{}]", MALFORMED),
        ("[I;[1]]", MALFORMED), ("[I;1.0]", MALFORMED), ("[I;a]", MALFORMED), ("[B;,]", MALFORMED),
        ("[b;1]", MALFORMED), ("[B]", t_list(TAG_STRING, [t_string("B")])),
    ]

    # 特殊値と小数
    cases += [
        ("NaN", t_double_bits(0x7FF8000000000000)), ("-NaN", t_double_bits(0x7FF8000000000000)),
        ("+NaNd", t_double_bits(0x7FF8000000000000)), ("NaNf", t_float_bits(0x7FC00000)),
        ("-NaNf", t_float_bits(0x7FC00000)), ("+Infinityd", t_double_bits(0x7FF0000000000000)),
        ("-Infinityf", t_float_bits(0xFF800000)), ("-0.0", t_double_bits(0x8000000000000000)),
        ("-0.0f", t_float_bits(0x80000000)),
        ("7.038531e-26f", t_float_bits(0x15AE43FD)), ("-7.038531e-26f", t_float_bits(0x95AE43FD)),
        ("1.00000005960464477539062500001f", t_float_bits(0x3F800001)),
        ("340282356779733661637539395458142568447f", t_float_bits(0x7F7FFFFF)),
        ("340282356779733661637539395458142568448f", MALFORMED),
        ("1e999", MALFORMED), ("1e309d", MALFORMED), ("1e39f", MALFORMED), ("-1e39f", MALFORMED),
        ("1e-999", t_double_bits(0)), ("1e-999f", t_float_bits(0)),
    ]

    # 指数の絶対値が大きくても、数字の並びと打ち消し合えば値は範囲に収まる
    cases += [
        ("1" + "0" * 2000 + "e-2000", t_double(1.0)),
        ("0." + "0" * 2000 + "1e2001f", t_float(1.0)),
        ("1000000059604644775390625" + "0" * 1500 + "1e-1525f", t_float_bits(0x3F800001)),
        ("1e99999999999999999999", MALFORMED), ("1e-99999999999999999999", t_double_bits(0)),
    ]

    # bool()とuuid()
    cases += [
        ("bool(1.5)", t_byte(1)), ("bool(0.5)", t_byte(1)), ("bool(0.0)", t_byte(0)),
        ("bool(-0.0d)", t_byte(0)), ("bool(NaN)", t_byte(1)), ("bool(2.5f)", t_byte(1)),
        ("bool(256)", t_byte(1)), ("bool(0L)", t_byte(0)), ("bool(1,)", t_byte(1)),
        ("bool (bool(1) , )", t_byte(1)), ("bool(\"1\")", MALFORMED), ("bool([1])", MALFORMED),
        ("bool()", MALFORMED), ("bool(1,,)", MALFORMED), ("bool(1,2)", MALFORMED),
        ("BOOL(1)", MALFORMED),
        ("uuid(\"1-2-3-4-5\")", t_int_array([1, 0x00020003, 0x00040000, 5])),
        ("uuid(\"123456789-1-2-3-4\")", t_int_array([0x23456789, 0x00010002, 0x00030000, 4])),
        ("uuid(\"0123456789-abcdef-0123-4567-89abcdef\")",
         t_int_array([0x23456789, 0xCDEF0123 - (1 << 32), 0x45670000, 0x89ABCDEF - (1 << 32)])),
        ("uuid(\"7fffffffffffffff-1-2-3-4\")", t_int_array([-1, 0x00010002, 0x00030000, 4])),
        ("uuid(abcd-1-2-3-4)", t_int_array([0xABCD, 0x00010002, 0x00030000, 4])),
    ]

    for source in ["00112233445566778899aabbccddeeff", "{00112233-4455-6677-8899-aabbccddeeff}",
                   "urn:uuid:00112233-4455-6677-8899-aabbccddeeff", " 1-2-3-4-5", "+1-2-3-4-5",
                   "1_1-2-3-4-5", "1-2-3-4-5-6", "1--3-4-5", "8000000000000000-1-2-3-4",
                   "00112233-4455-6677-8899-aabbccddeeff0", "ああああああああああaa", "\uff11-2-3-4-5"]:
        cases.append(("uuid(\"%s\")" % source, MALFORMED))

    # 引用符付き文字列のエスケープ
    cases += [
        ("\"\\N\"", MALFORMED), ("\"\\Nabc\"", MALFORMED), ("\"\\N{abc\"", MALFORMED), ("\"\\N{\"", MALFORMED),
        ("\"\\N{}\"", MALFORMED), ("\"\\N{a_b}\"", MALFORMED), ("\"\\N{SNOWMAN}\"", UNSUPPORTED),
        ("\"\\N{abc}", UNSUPPORTED), ("{\"\\uD800\":1}", MALFORMED),
    ]

    # 長さの上限
    cases += [
        ("\"%s\"" % ("a" * 65536), INVALID),
        ("{\"%s\":1}" % ("あ" * 21846), INVALID),
    ]

    # 入れ子の深さ。ルートの値を1段目と数える
    cases += [
        ("[" * 512 + "]" * 512, nested_list(512)),
        ("[" * 513 + "]" * 513, TOO_DEEP),
        ("{a:" * 512 + "1" + "}" * 512, TOO_DEEP),
        ("bool(" * 513 + "1" + ")" * 513, TOO_DEEP),
    ]

    return cases


def block_state_cases():
    """BlockState.parseの境目。結果は文字列表現。"""
    cases = [
        ("stone", "minecraft:stone"),
        ("minecraft:oak_stairs[half=top,facing=north]", "minecraft:oak_stairs[facing=north,half=top]"),
        ("x[]", "minecraft:x"),
        ("x[ a = b\u3000]", "minecraft:x[a=b]"),
        ("x[\u001ca=\u2028b]", "minecraft:x[a=b]"),
        ("x[a=b\u00a0]", "minecraft:x[a=b\u00a0]"),
        ("x[a=\u0085b\ufeff]", "minecraft:x[a=\u0085b\ufeff]"),
        ("x[a=]", "minecraft:x[a=]"),
        # UTF-16の順では、サロゲートペアの文字がU+FFFFより前になる
        ("a[\uffff=2,\U0001F600=1]", "minecraft:a[\U0001F600=1,\uffff=2]"),
    ]

    for source in ["", "x[a=b,]", "x[,]", "x[a=b,,]", "x[,a=b]", "[]", "[a=b]", "minecraft:", ":x",
                   "x:[a=b]", "x[a=b", "x[]y", "x[a]", "x[=b]", "x[a=b,a=c]"]:
        cases.append((source, INVALID))

    return cases


def canonical_decimal_vector():
    """Float / Doubleの正準10進表記が言語で一致することを確かめるベクタ。"""
    floats = [
        (0x48575188, "220486.12f"), (0x39800000, "0.00024414062f"), (0x7F7FFFFF, "3.4028235E38f"),
        (0xFF7FFFFF, "-3.4028235E38f"), (0x7F7FFFFE, "3.4028233E38f"), (0x15AE43FD, "7.038531E-26f"),
        (0x00000001, "1.0E-45f"), (0x80000000, "-0.0f"), (0x7FC00000, "NaNf"),
    ]
    doubles = [
        (0x3E70000000000000, "5.9604644775390625E-8d"), (0x0060000000000000, "7.1202363472230444E-307d"),
        (0x7FEFFFFFFFFFFFFF, "1.7976931348623157E308d"), (0x0000000000000001, "5.0E-324d"),
        (0x3FF0000000000001, "1.0000000000000002d"), (0x8000000000000000, "-0.0d"),
    ]
    tag = t_compound([
        ("f", t_list(TAG_FLOAT, [t_float_bits(bits) for bits, _ in floats])),
        ("d", t_list(TAG_DOUBLE, [t_double_bits(bits) for bits, _ in doubles])),
    ])
    expected = "{f:[%s],d:[%s]}\n" % (
        ",".join(text for _, text in floats), ",".join(text for _, text in doubles))
    add_text_vector(
        "snbt_write/canonical_decimal", "snbt_write/canonical_decimal.nbt", to_java_file("", tag),
        expected.encode("ascii"), "正準10進表記が偶数丸めになる値と、binary32の上限の近くの値")


def build_text():
    """文字列の解析と書き出しのベクタを組み立てる。"""
    add_lines_vector("snbt/parse", snbt_cases(), snbt_result, "SNBTの解析の境目")
    add_lines_vector(
        "block_state/parse", block_state_cases(), lambda text: text.encode("utf-8").hex(),
        "BlockState.parseの境目")
    canonical_decimal_vector()


# ---------------------------------------------------------------------------
# Anvilリージョンファイル
# ---------------------------------------------------------------------------

SECTOR = 4096


class RegionBuilder:
    """リージョンファイルを手で組み立てる。

    ライブラリのセクタ確保ロジックを検証する側なので、ここでも実装を使わず
    仕様書の記述だけを根拠にバイト列を組む。
    """

    def __init__(self):
        # ヘッダ2セクタぶんをゼロで確保する
        self.sectors = [bytearray(SECTOR), bytearray(SECTOR)]
        self.locations = [(0, 0)] * 1024
        self.timestamps = [0] * 1024

    def _index(self, local_x, local_z):
        return local_x + local_z * 32

    def add_chunk(self, local_x, local_z, payload, compression=2,
                  timestamp=1700000000, external=False, at_sector=None):
        """チャンクを1つ置く。at_sectorを指定すると配置先を固定できる。"""
        if external:
            body = b""
            scheme = compression | 0x80
        else:
            body = payload
            scheme = compression

        block = struct.pack(">iB", len(body) + 1, scheme) + body
        needed = (len(block) + SECTOR - 1) // SECTOR
        padded = block + bytes(needed * SECTOR - len(block))

        if at_sector is None:
            start = len(self.sectors)
            for offset in range(needed):
                self.sectors.append(bytearray(padded[offset * SECTOR:(offset + 1) * SECTOR]))
        else:
            start = at_sector
            # 指定位置まで空セクタで埋める
            while len(self.sectors) < start + needed:
                self.sectors.append(bytearray(SECTOR))
            for offset in range(needed):
                self.sectors[start + offset] = bytearray(
                    padded[offset * SECTOR:(offset + 1) * SECTOR])

        index = self._index(local_x, local_z)
        self.locations[index] = (start, needed)
        self.timestamps[index] = timestamp

    def set_location(self, local_x, local_z, offset, count):
        """ロケーションテーブルを直接書き換える。異常系ベクタ用。"""
        self.locations[self._index(local_x, local_z)] = (offset, count)

    def build(self):
        header = bytearray()
        for offset, count in self.locations:
            header += struct.pack(">I", (offset << 8) | count)
        for value in self.timestamps:
            header += struct.pack(">i", value)

        self.sectors[0] = bytearray(header[:SECTOR])
        self.sectors[1] = bytearray(header[SECTOR:SECTOR * 2])

        out = bytearray()
        for sector in self.sectors:
            out += sector
        return bytes(out)

    def data_start(self, local_x, local_z):
        """置いたチャンクのデータが始まるバイト位置。"""
        offset, _ = self.locations[self._index(local_x, local_z)]
        return offset * SECTOR

    def data_end(self, local_x, local_z):
        """置いたチャンクのデータ（長さの4バイトを含む）が終わるバイト位置。"""
        start = self.data_start(local_x, local_z)
        length = struct.unpack_from(">i", self.sectors[start // SECTOR], 0)[0]
        return start + 4 + length


# ---------------------------------------------------------------------------
# LZ4（圧縮方式ID 4）の符号化
#
# 展開側はライブラリが実装するので、ここには符号化だけを置く。
# ---------------------------------------------------------------------------

#: LZ4ブロックのマッチは、この長さ以上でなければならない。
LZ4_MIN_MATCH = 4

#: ブロックの末尾5バイトは必ずリテラルにする。
LZ4_LAST_LITERALS = 5

#: 最後のマッチは末尾から12バイト以内で始めない。
LZ4_MATCH_LIMIT = 12


def lz4_write_length(out, value):
    """長さの追加ぶんを、255が続く形式で書く。"""
    # 255を書けるだけ書き、最後に255未満のバイトで終える
    while value >= 255:
        out.append(255)
        value -= 255

    out.append(value)


def lz4_emit(out, literals, offset, match_length):
    """シーケンスを1つ書く。offsetがNoneなら最後のシーケンス。"""
    token = (min(len(literals), 15) << 4) | min(match_length - LZ4_MIN_MATCH, 15)
    out.append(token)

    # リテラル長が15以上なら追加バイトが続く
    if len(literals) >= 15:
        lz4_write_length(out, len(literals) - 15)

    out += literals

    # 最後のシーケンスにはマッチが付かない
    if offset is None:
        return

    out += struct.pack("<H", offset)

    # マッチ長が19以上なら追加バイトが続く
    if match_length - LZ4_MIN_MATCH >= 15:
        lz4_write_length(out, match_length - LZ4_MIN_MATCH - 15)


def lz4_compress_block(data):
    """LZ4ブロック形式へ符号化する。

    圧縮率は求めない。展開側の検証に必要な形（リテラル・マッチ・
    重なりのあるマッチ・長さの追加バイト）が出れば十分。
    """
    out = bytearray()
    table = {}
    anchor = 0
    position = 0
    limit = len(data) - LZ4_MATCH_LIMIT

    # 4バイト一致する直前の位置を探しながら進む
    while position < limit:
        key = bytes(data[position:position + LZ4_MIN_MATCH])
        candidate = table.get(key)
        table[key] = position

        # 参照できる範囲に候補が無ければ1バイト進む
        if candidate is None or position - candidate > 65535:
            position += 1
            continue

        # 一致が続く限りマッチを伸ばす
        length = LZ4_MIN_MATCH

        while (position + length < len(data) - LZ4_LAST_LITERALS
               and data[candidate + length] == data[position + length]):
            length += 1

        lz4_emit(out, data[anchor:position], position - candidate, length)
        position += length
        anchor = position

    # 残りはリテラルとして出す
    lz4_emit(out, data[anchor:], None, LZ4_MIN_MATCH)
    return bytes(out)


def lz4_block(payload, compressed=True):
    """LZ4Block形式のブロックを1つ作る。"""
    if compressed:
        body = lz4_compress_block(payload)
        token = 0x26
    else:
        body = payload
        token = 0x16

    # チェックサムは検証対象外なので0を入れる
    header = (b"LZ4Block" + bytes([token])
              + struct.pack("<i", len(body))
              + struct.pack("<i", len(payload))
              + struct.pack("<i", 0))
    return header + body


def lz4_chunk(payload, split=None, compressed=True):
    """チャンクのペイロードをLZ4Blockの連結へ包む。"""
    # splitを指定すると、その位置で2ブロックに分ける
    if split is None:
        return lz4_block(payload, compressed)

    return lz4_block(payload[:split], compressed) + lz4_block(payload[split:], compressed)


def sample_chunk(x, z, extra=None):
    """チャンクらしい形のNBTを作る。実データの構造を最小限まねる。"""
    entries = [
        ("DataVersion", t_int(DATA_VERSION)),
        ("xPos", t_int(x)),
        ("zPos", t_int(z)),
        ("yPos", t_int(-4)),
        ("Status", t_string("minecraft:full")),
        ("sections", t_list(TAG_COMPOUND, [
            t_compound([
                ("Y", t_byte(-4)),
                ("block_states", t_compound([
                    ("palette", t_list(TAG_STRING, [t_string("minecraft:air")])),
                ])),
            ]),
        ])),
    ]

    if extra is not None:
        entries.append(extra)

    return to_java_file("", t_compound(entries))


def build_concat():
    """連なったNBTのテストベクタを組み立てる。"""
    hello = to_java_file("hello world", hello_world_tag())

    # 同じNBTが3つ並んでいるだけのもの
    add_concat_vector(
        "concat/three_tags", "concat/three_tags.nbt", hello * 3,
        "同じ NBT が 3 つ連なっている")

    # 大きさの違うNBTが混ざっているもの
    mixed = hello + to_java_file("all", all_tags_tag()) + hello
    add_concat_vector(
        "concat/mixed", "concat/mixed.nbt", mixed,
        "大きさの違う NBT が 3 つ連なっている")

    # 1つだけでも同じ方法で読める
    add_concat_vector(
        "concat/single", "concat/single.nbt", hello,
        "NBT が 1 つだけ")


def build_anvil():
    """Anvilのテストベクタを組み立てる。"""
    # 空のリージョン（ヘッダだけ）
    add_vector(
        "anvil/empty", "anvil/empty/r.0.0.mca", RegionBuilder().build(),
        "全エントリ 0 のリージョン。ヘッダ 2 セクタのみ")

    # チャンク1つ
    builder = RegionBuilder()
    builder.add_chunk(0, 0, zlib.compress(sample_chunk(0, 0), 6))
    add_vector(
        "anvil/single_chunk", "anvil/single_chunk/r.0.0.mca", builder.build(),
        "チャンクが 1 つだけ")

    # 隙間のある配置。読み書きしても他のチャンクがおかしくならないこと
    builder = RegionBuilder()
    builder.add_chunk(0, 0, zlib.compress(sample_chunk(0, 0), 6), at_sector=2)
    builder.add_chunk(5, 3, zlib.compress(sample_chunk(5, 3), 6), at_sector=6)
    builder.add_chunk(31, 31, zlib.compress(sample_chunk(31, 31), 6), at_sector=9)
    add_vector(
        "anvil/fragmented", "anvil/fragmented/r.0.0.mca", builder.build(),
        "セクタ 3〜5 と 7〜8 が空いた断片化した配置")

    # 圧縮方式1 / 2 / 3の混在
    builder = RegionBuilder()
    builder.add_chunk(0, 0, gzip.compress(sample_chunk(0, 0), mtime=0), compression=1)
    builder.add_chunk(1, 0, zlib.compress(sample_chunk(1, 0), 6), compression=2)
    builder.add_chunk(2, 0, sample_chunk(2, 0), compression=3)
    add_vector(
        "anvil/mixed_compression", "anvil/mixed_compression/r.0.0.mca", builder.build(),
        "圧縮方式ID 1 (GZip) / 2 (Zlib) / 3 (無圧縮) が混在")

    # 圧縮方式4 (LZ4)
    #
    # 1ブロック / 2ブロック連結 / 無圧縮ブロックの3通りを並べる。
    # 繰り返しの多いNBTなので、重なりのあるマッチも含まれる
    builder = RegionBuilder()
    builder.add_chunk(0, 0, lz4_chunk(sample_chunk(0, 0)), compression=4)
    builder.add_chunk(1, 0, lz4_chunk(sample_chunk(1, 0), split=40), compression=4)
    builder.add_chunk(2, 0, lz4_chunk(sample_chunk(2, 0), compressed=False), compression=4)

    # 同じバイトが延々と続くチャンク
    # 重なりのあるマッチ（オフセット1）と、長さの追加バイトを必ず含ませる
    repetitive = sample_chunk(3, 0, extra=("filler", t_string("A" * 4000)))
    builder.add_chunk(3, 0, lz4_chunk(repetitive), compression=4)
    add_vector(
        "anvil/lz4", "anvil/lz4/r.0.0.mca", builder.build(),
        "圧縮方式ID 4 (LZ4)。1 ブロック / 2 ブロック連結 / 無圧縮ブロック / 重なりのあるマッチ")

    # 異常系: LZ4Blockのマジックが違う
    builder = RegionBuilder()
    broken = bytearray(lz4_chunk(sample_chunk(0, 0)))
    broken[0] = ord("X")
    builder.add_chunk(0, 0, bytes(broken), compression=4)
    add_vector(
        "anvil/lz4_bad_magic", "anvil/lz4_bad_magic/r.0.0.mca", builder.build(),
        "LZ4Block のマジックが壊れている",
        expect_error="MALFORMED_DATA")

    # 外部ファイル (.mcc) へ退避されたチャンク
    external_payload = zlib.compress(sample_chunk(0, 0), 6)
    builder = RegionBuilder()
    builder.add_chunk(0, 0, external_payload, compression=2, external=True)
    add_vector(
        "anvil/external_mcc", "anvil/external_mcc/r.0.0.mca", builder.build(),
        "チャンクが c.0.0.mcc へ退避されている（圧縮方式IDに 0x80 が立つ）")

    # .mcc本体も同じディレクトリへ置く
    mcc_path = os.path.join(TESTDATA, "anvil", "external_mcc", "c.0.0.mcc")
    with open(mcc_path, "wb") as handle:
        handle.write(external_payload)

    # 異常系: ヘッダ領域を指すオフセット
    builder = RegionBuilder()
    builder.add_chunk(0, 0, zlib.compress(sample_chunk(0, 0), 6))
    builder.set_location(1, 0, 1, 1)
    add_vector(
        "anvil/bad_offset", "anvil/bad_offset/r.0.0.mca", builder.build(),
        "オフセットがヘッダ領域 (セクタ 1) を指している",
        expect_error="MALFORMED_DATA")

    # 異常系: 2チャンクが同じセクタを指す
    builder = RegionBuilder()
    builder.add_chunk(0, 0, zlib.compress(sample_chunk(0, 0), 6), at_sector=2)
    builder.set_location(1, 0, 2, 1)
    add_vector(
        "anvil/overlapping_sectors", "anvil/overlapping_sectors/r.0.0.mca", builder.build(),
        "2 つのチャンクが同じセクタを指している",
        expect_error="MALFORMED_DATA")

    # 最後のチャンクのデータの直後でファイルが終わり、長さが4096の倍数になっていない
    # 実ワールドで見つかった形。足りない分をゼロで埋めて読む
    builder = RegionBuilder()
    builder.add_chunk(0, 0, zlib.compress(sample_chunk(0, 0), 6))
    builder.add_chunk(1, 0, zlib.compress(sample_chunk(1, 0), 6))
    add_vector(
        "anvil/unaligned_tail", "anvil/unaligned_tail/r.0.0.mca",
        builder.build()[:builder.data_end(1, 0)],
        "最後のチャンクのデータの直後でファイルが終わり、長さが4096の倍数になっていない")

    # 4096の倍数の長さのあとに、どのチャンクにも属さない1バイトが付いている
    builder = RegionBuilder()
    builder.add_chunk(0, 0, zlib.compress(sample_chunk(0, 0), 6))
    add_vector(
        "anvil/unaligned_extra_byte", "anvil/unaligned_extra_byte/r.0.0.mca",
        builder.build() + b"\x00",
        "4096の倍数の長さのあとに、どのチャンクにも属さない1バイトが付いている")

    # 異常系: 最後のチャンクのデータが1バイト欠けたところでファイルが終わっている
    # 無圧縮なので、欠けたのはNBTの最後のTAG_End（0x00）になる
    # ゼロで埋めると元に戻ってしまうため、開くときに確かめていなければ読めてしまう
    builder = RegionBuilder()
    builder.add_chunk(0, 0, sample_chunk(0, 0), compression=3)
    add_vector(
        "anvil/truncated_chunk", "anvil/truncated_chunk/r.0.0.mca",
        builder.build()[:builder.data_end(0, 0) - 1],
        "最後のチャンクのデータが1バイト欠けたところでファイルが終わっている",
        expect_error="MALFORMED_DATA")

    # 異常系: 最後のチャンクの長さの4バイトの途中でファイルが終わっている
    builder = RegionBuilder()
    builder.add_chunk(0, 0, zlib.compress(sample_chunk(0, 0), 6))
    builder.add_chunk(1, 0, zlib.compress(sample_chunk(1, 0), 6))
    add_vector(
        "anvil/truncated_length", "anvil/truncated_length/r.0.0.mca",
        builder.build()[:builder.data_start(1, 0) + 2],
        "最後のチャンクの長さの4バイトの途中でファイルが終わっている",
        expect_error="MALFORMED_DATA")

    # 異常系: 割り当てがファイル外へはみ出す
    builder = RegionBuilder()
    builder.add_chunk(0, 0, zlib.compress(sample_chunk(0, 0), 6))
    builder.set_location(1, 0, 900, 1)
    add_vector(
        "anvil/offset_out_of_file", "anvil/offset_out_of_file/r.0.0.mca", builder.build(),
        "オフセットがファイル末尾より後ろを指している",
        expect_error="MALFORMED_DATA")


# ---------------------------------------------------------------------------
# World / Block
# ---------------------------------------------------------------------------


def ceil_log2(count):
    """count個の値を表すのに必要な最小ビット数。count == 1なら0。"""
    bits = 0

    # 1を超える分だけシフトして数える
    while (1 << bits) < count:
        bits += 1

    return bits


def to_signed64(value):
    """0以上2^64未満の値を、符号付き64bit整数として読んだ値に直す。"""
    # 最上位ビットが立っていれば負の数になる
    if value >= (1 << 63):
        return value - (1 << 64)

    return value


def pack_indices(indices, bits):
    """添字の並びを、跨ぎなしで64bit整数の配列へ詰める。

    ライブラリの実装を検証する側なので、ここでも仕様書の記述だけを根拠に組む。
    """
    values_per_long = 64 // bits
    long_count = (len(indices) + values_per_long - 1) // values_per_long
    longs = [0] * long_count

    # 1つのi64に入りきらない分は捨てて、次のi64の最下位ビットから始める
    for position, value in enumerate(indices):
        long_index = position // values_per_long
        bit_offset = (position % values_per_long) * bits
        longs[long_index] |= (value & ((1 << bits) - 1)) << bit_offset

    # 符号付き64bitとして書き出す
    return [to_signed64(value) for value in longs]


def pack_indices_spanning(indices, bits):
    """添字の並びを、64bitの境目をまたぐ詰め方で64bit整数の配列へ詰める（1.13〜1.15）。

    値を隙間なく並べ、64bitの境目に掛かった値は下位の側を前のi64へ、残りを次のi64へ入れる。
    長さは ceil(要素数 * ビット幅 / 64)。
    """
    long_count = (len(indices) * bits + 63) // 64
    longs = [0] * long_count

    # 全体を1本のビット列とみなし、値をbit_offsetから順に置く
    for position, value in enumerate(indices):
        bit_offset = position * bits
        long_index = bit_offset // 64
        shift = bit_offset % 64
        longs[long_index] |= (value << shift) & ((1 << 64) - 1)

        # 境目をまたいだ分は、次のi64の最下位ビットから続ける
        if shift + bits > 64:
            longs[long_index + 1] |= value >> (64 - shift)

    # 符号付き64bitとして書き出す
    return [to_signed64(value) for value in longs]


def block_palette_entry(name, properties=None):
    """ブロックのパレット要素。26.3の形式で作る。

    プロパティが無ければブロックIDだけの文字列、あればidとpropertiesを持つCompoundにする。
    キーは実データと同じく`id` -> `properties`の順に置く。
    """
    if properties is None:
        return t_string(name)

    return t_compound([
        ("id", t_string(name)),
        ("properties", t_compound([(key, t_string(value)) for key, value in properties])),
    ])


def name_properties_entry(name, properties=None):
    """ブロックのパレット要素。26.2までの形式で作る。

    `Name`を持つCompoundにして、プロパティがあれば`Properties`を足す。
    キーは実データと同じく`Name` -> `Properties`の順に置く。
    """
    entries = [("Name", t_string(name))]

    # プロパティが無ければ、Propertiesキー自体を書かない
    if properties is not None:
        entries.append(
            ("Properties", t_compound([(key, t_string(value)) for key, value in properties])))

    return t_compound(entries)


def palette_list(palette_entries):
    """パレットの要素をリストへ詰める。MinecraftのListTagと同じ規則に従う。

    要素の型がすべて同じならその型のリストにする。
    混ざっていればCompoundのリストにして、Compoundでない要素を`{"": <値>}`で包む。
    """
    element_id = palette_entries[0].tag_id

    # 型が1つでも違えば、異種リストとしてCompoundのリストにする
    for entry in palette_entries:
        if entry.tag_id != element_id:
            element_id = TAG_COMPOUND
            break

    elements = []

    # Compoundのリストでは、Compoundでない要素を包む
    for entry in palette_entries:
        if element_id == TAG_COMPOUND and entry.tag_id != TAG_COMPOUND:
            elements.append(t_compound([("", entry)]))
        else:
            elements.append(entry)

    return t_list(element_id, elements)


def paletted_container(palette_entries, indices, min_bits):
    """パレット付きコンテナを組み立てる。パレットが1要素ならdataを書かない。

    キーは実データと同じく`data` -> `palette`の順に置く。
    """
    entries = []

    if len(palette_entries) > 1:
        bits = max(min_bits, ceil_log2(len(palette_entries)))
        entries.append(("data", t_long_array(pack_indices(indices, bits))))

    entries.append(("palette", palette_list(palette_entries)))
    return t_compound(entries)


def container_parts(palette_entries, indices, min_bits):
    """パレット付きコンテナの値を、キーの名前で引ける形で返す。

    キーの並びを実データと変えたコンテナを組み立てるときに使う。
    パレットが1要素なら`data`を含めない。
    """
    parts = {"palette": palette_list(palette_entries)}

    # パレットが2要素以上のときだけdataを持つ
    if len(palette_entries) > 1:
        bits = max(min_bits, ceil_log2(len(palette_entries)))
        parts["data"] = t_long_array(pack_indices(indices, bits))

    return parts


def make_section(y, block_palette, block_indices, biome_palette, biome_indices):
    """セクションを1つ組み立てる。"""
    return t_compound([
        ("Y", t_byte(y)),
        ("block_states", paletted_container(block_palette, block_indices, 4)),
        ("biomes", paletted_container(biome_palette, biome_indices, 1)),
    ])


def make_block_biomes_section(y, block_palette, block_indices, biome_palette, biome_indices,
                              noise_biomes=None):
    """26.4からの形式のセクションを1つ組み立てる。

    `biomes`は1ブロックごとに4096個の添字を持つ。
    noise_biomesを渡すと、生成途中のチャンクと同じく4×4×4ブロックごとの`noise_biomes`を足す。
    キーは実データと同じく`noise_biomes` -> `block_states` -> `biomes` -> `Y`の順に置く。
    """
    entries = []

    # noise_biomesは生成途中のチャンクだけが持つ
    if noise_biomes is not None:
        entries.append(("noise_biomes", noise_biomes))

    entries.append(("block_states", paletted_container(block_palette, block_indices, 4)))
    entries.append(("biomes", paletted_container(biome_palette, biome_indices, 1)))
    entries.append(("Y", t_byte(y)))
    return t_compound(entries)


def block_entity(entity_id, x, y, z):
    """ブロックエンティティ1件。座標は絶対座標で持つ（実データと同じ）。"""
    return t_compound([
        ("id", t_string(entity_id)),
        ("x", t_int(x)),
        ("y", t_int(y)),
        ("z", t_int(z)),
    ])


def block_tick(block_id, x, y, z):
    """ブロックのティック予約1件。実データのキー名をなぞる。"""
    return t_compound([
        ("i", t_string(block_id)),
        ("p", t_int(0)),
        ("t", t_int(0)),
        ("x", t_int(x)),
        ("y", t_int(y)),
        ("z", t_int(z)),
    ])


def make_chunk(x, z, sections, status="minecraft:full",
               block_entities=None, block_ticks=None, fluid_ticks=None,
               data_version=DATA_VERSION, status_key="Status", extra=None):
    """チャンクのNBTを組み立てる。実データの構造をなぞる。

    status_keyは生成段階のキー。26.4からの形式では`status`になる。
    extraを渡すと、ルートの末尾にそのキーと値の組を足す。
    """
    entries = [
        ("DataVersion", t_int(data_version)),
        ("xPos", t_int(x)),
        ("zPos", t_int(z)),
        ("yPos", t_int(-4)),
        (status_key, t_string(status)),
        ("LastUpdate", t_long(449)),
        ("InhabitedTime", t_long(0)),
        ("isLightOn", t_byte(1)),
        ("Heightmaps", t_compound([
            ("WORLD_SURFACE", t_long_array([0] * 37)),
        ])),
    ]

    # block_entitiesは、空なら要素型Endの空リストになる（実データと同じ）
    # block_ticksとfluid_ticksは、空ならキーごと書かない
    for key, values in (("block_entities", block_entities),
                        ("block_ticks", block_ticks),
                        ("fluid_ticks", fluid_ticks)):
        if values is None or len(values) == 0:
            if key == "block_entities":
                entries.append((key, t_list(TAG_END, [])))
        else:
            entries.append((key, t_list(TAG_COMPOUND, values)))

    entries.append(("sections", t_list(TAG_COMPOUND, sections)))

    # 足すキーがあるときだけ、末尾に続ける
    if extra is not None:
        entries.extend(extra)

    return to_java_file("", t_compound(entries))


def properties_name_entry(name, properties=None):
    """ブロックのパレット要素。1.17までの実データの並びで作る。

    プロパティがあれば`Properties` -> `Name`の順に置く（1.16 / 1.17の実データと同じ）。
    """
    entries = []

    # プロパティがあるときだけ、Nameより前にPropertiesを置く
    if properties is not None:
        entries.append(
            ("Properties", t_compound([(key, t_string(value)) for key, value in properties])))

    entries.append(("Name", t_string(name)))
    return t_compound(entries)


def make_level_section(y, block_palette, block_indices, spanning=False):
    """1.17までの形式のセクションを1つ組み立てる。

    `Palette`と`BlockStates`をセクションの直下に置く。`BlockStates`はパレットが1要素でも書く。
    キーは実データと同じく`BlockStates` -> `Palette` -> `Y`の順に置く。
    spanningなら、1.13〜1.15と同じく値が64bitの境目をまたぐ詰め方にする。
    """
    bits = max(4, ceil_log2(len(block_palette)))

    # 1.15までは境目をまたいで詰める
    if spanning:
        block_states = pack_indices_spanning(block_indices, bits)
    else:
        block_states = pack_indices(block_indices, bits)

    return t_compound([
        ("BlockStates", t_long_array(block_states)),
        ("Palette", t_list(TAG_COMPOUND, block_palette)),
        ("Y", t_byte(y)),
    ])


def make_level_chunk(x, z, sections, biomes, tile_entities=None, tile_ticks=None,
                     liquid_ticks=None, status="full", data_version=LEVEL_DATA_VERSION):
    """1.17までの形式のチャンクを組み立てる。本体はLevelの中に置き、キーの並びは実データをなぞる。"""

    def block_data_list(values):
        # 空なら要素型Endの空リストになる（実データと同じ）
        if values is None or len(values) == 0:
            return t_list(TAG_END, [])

        return t_list(TAG_COMPOUND, values)

    level = t_compound([
        ("Status", t_string(status)),
        ("zPos", t_int(z)),
        ("LastUpdate", t_long(449)),
        ("Biomes", t_int_array(biomes)),
        ("InhabitedTime", t_long(0)),
        ("xPos", t_int(x)),
        ("Heightmaps", t_compound([
            ("WORLD_SURFACE", t_long_array([0] * 37)),
        ])),
        ("TileEntities", block_data_list(tile_entities)),
        ("Entities", t_list(TAG_END, [])),
        ("isLightOn", t_byte(1)),
        ("TileTicks", block_data_list(tile_ticks)),
        ("Sections", t_list(TAG_COMPOUND, sections)),
        ("LiquidTicks", block_data_list(liquid_ticks)),
    ])

    return to_java_file("", t_compound([
        ("Level", level),
        ("DataVersion", t_int(data_version)),
    ]))


AIR = block_palette_entry("minecraft:air")
STONE = block_palette_entry("minecraft:stone")
PLAINS = t_string("minecraft:plains")


def build_world():
    """World / Blockのテストベクタを組み立てる。"""
    # パレット1要素。dataを持たない
    add_vector(
        "world/palette_1", "world/palette_1.nbt",
        make_chunk(0, 0, [make_section(-4, [AIR], [0] * 4096, [PLAINS], [0] * 64)]),
        "パレット 1 要素のセクション（data 無し）")

    # パレット5要素 -> bits=4、端数なし（256 long）
    palette5 = [
        AIR, STONE,
        block_palette_entry("minecraft:dirt"),
        block_palette_entry("minecraft:gravel"),
        block_palette_entry("minecraft:bedrock"),
    ]
    indices5 = [(position * 7) % 5 for position in range(4096)]
    add_vector(
        "world/palette_5", "world/palette_5.nbt",
        make_chunk(0, 0, [make_section(-4, palette5, indices5, [PLAINS], [0] * 64)]),
        "パレット 5 要素 -> bits=4、data は 256 long（端数なし）")

    # パレット17要素 -> bits=5、最後のlongに端数（342 long）
    palette17 = [AIR, STONE] + [
        block_palette_entry("minecraft:stone", [("variant", "v%d" % index)])
        for index in range(15)
    ]
    indices17 = [(position * 11) % 17 for position in range(4096)]
    add_vector(
        "world/palette_17", "world/palette_17.nbt",
        make_chunk(0, 0, [make_section(-4, palette17, indices17, [PLAINS], [0] * 64)]),
        "パレット 17 要素 -> bits=5、data は 342 long（最後に端数）")

    # 複数セクション + バイオーム2種（bits=1）
    biome_palette = [PLAINS, t_string("minecraft:desert")]
    biome_indices = [(position // 8) % 2 for position in range(64)]
    add_vector(
        "world/multi_section", "world/multi_section.nbt",
        make_chunk(1, 2, [
            make_section(-4, palette5, indices5, biome_palette, biome_indices),
            make_section(-3, [AIR], [0] * 4096, [PLAINS], [0] * 64),
            make_section(-2, palette17, indices17, biome_palette, biome_indices),
        ]),
        "セクション 3 個。バイオームも 2 種（bits=1）")

    # 未使用パレット要素を含む。compact()で減るはず
    palette_unused = [AIR, STONE,
                      block_palette_entry("minecraft:dirt"),
                      block_palette_entry("minecraft:sand")]
    indices_unused = [position % 2 for position in range(4096)]
    add_vector(
        "world/palette_unused", "world/palette_unused.nbt",
        make_chunk(0, 0, [make_section(-4, palette_unused, indices_unused,
                                       [PLAINS], [0] * 64)]),
        "参照されていないパレット要素が 2 つある。compact() で減る")

    # ブロックに紐づく付随データを持つチャンク。
    # ブロックを置き換えたとき、同じ座標の要素が取り除かれるかを見る。
    # チャンク (0,0) なので、絶対座標はx,zがそのまま。yはmin_section_y*16 = -64から
    add_vector(
        "world/block_entities", "world/block_entities.nbt",
        make_chunk(
            0, 0,
            [make_section(-4, palette5, indices5, [PLAINS], [0] * 64)],
            block_entities=[
                # chunk_editが置き換える座標にあるもの（消えるはず）
                block_entity("minecraft:chest", 0, -64, 0),
                block_entity("minecraft:furnace", 1, -64, 1),
                # 触らない座標にあるもの（残るはず）
                block_entity("minecraft:barrel", 15, -50, 15),
            ],
            block_ticks=[
                block_tick("minecraft:water", 0, -64, 0),
                block_tick("minecraft:lava", 15, -50, 15),
            ],
            fluid_ticks=[
                block_tick("minecraft:water", 1, -64, 1),
            ]),
        "block_entities / block_ticks / fluid_ticks を持つチャンク")

    # 生成途中のチャンク
    add_vector(
        "world/proto_chunk", "world/proto_chunk.nbt",
        make_chunk(0, 0, [make_section(-4, [AIR], [0] * 4096, [PLAINS], [0] * 64)],
                   status="minecraft:structure_starts"),
        "生成途中のチャンク（Status が full でない）")

    # プロパティを持つブロックだけのパレット -> 包みの無いCompoundのリスト
    stairs = [
        block_palette_entry("minecraft:oak_stairs", [("facing", facing), ("half", "bottom")])
        for facing in ("east", "north", "south", "west")
    ]
    indices_stairs = [position % 4 for position in range(4096)]
    add_vector(
        "world/palette_compound_only", "world/palette_compound_only.nbt",
        make_chunk(0, 0, [make_section(-4, stairs, indices_stairs, [PLAINS], [0] * 64)]),
        "パレットがプロパティ付きのブロックだけ -> 包みの無い Compound のリスト")

    # 未使用のCompoundが消えると、文字列だけのパレットに戻る。
    # 編集の手順が触るのは最下段だけなので、2段目はcompact()だけを受ける
    add_vector(
        "world/palette_mixed_compact", "world/palette_mixed_compact.nbt",
        make_chunk(0, 0, [
            make_section(-4, palette5, indices5, [PLAINS], [0] * 64),
            make_section(-3, [STONE, stairs[0]], [0] * 4096, [PLAINS], [0] * 64),
        ]),
        "2 段目は文字列と未使用の Compound が混ざる。compact() で文字列だけのリストに戻る")

    # 26.2までの形式（Name / Properties）のパレット。1要素なのでdataを持たない
    old_palette = t_list(TAG_COMPOUND, [name_properties_entry("minecraft:air")])
    add_vector(
        "world/palette_old_format", "world/palette_old_format.nbt",
        to_java_file("", t_compound([
            ("DataVersion", t_int(OLD_PALETTE_DATA_VERSION)),
            ("xPos", t_int(0)),
            ("zPos", t_int(0)),
            ("yPos", t_int(-4)),
            ("Status", t_string("minecraft:full")),
            ("sections", t_list(TAG_COMPOUND, [t_compound([
                ("Y", t_byte(-4)),
                ("block_states", t_compound([("palette", old_palette)])),
                ("biomes", paletted_container([PLAINS], [0] * 64, 1)),
            ])])),
        ])),
        "26.2の形式（Name / Properties）のパレット1要素。26.2の形式のまま読み書きできる")

    # 26.2の形式のチャンク。chunk-editで置いたブロックもName / Propertiesで書き出される
    old_palette5 = [
        name_properties_entry("minecraft:air"),
        name_properties_entry("minecraft:stone"),
        name_properties_entry("minecraft:dirt"),
        name_properties_entry("minecraft:oak_stairs", [("facing", "east"), ("half", "bottom")]),
        name_properties_entry("minecraft:oak_stairs", [("facing", "west"), ("half", "top")]),
    ]
    add_vector(
        "world/v4903_edit", "world/v4903_edit.nbt",
        make_chunk(
            0, 0,
            [
                make_section(-4, old_palette5, indices5, biome_palette, biome_indices),
                make_section(-3, [name_properties_entry("minecraft:air")], [0] * 4096,
                             [PLAINS], [0] * 64),
            ],
            block_entities=[
                block_entity("minecraft:chest", 0, -64, 0),
                block_entity("minecraft:barrel", 15, -50, 15),
            ],
            block_ticks=[
                block_tick("minecraft:water", 1, -64, 1),
            ],
            data_version=OLD_PALETTE_DATA_VERSION),
        "26.2の形式のチャンク（DataVersion 4903）。chunk-editで置いたブロックもName / Propertiesで書き出される")

    # 26.4.1の形式のチャンク。バイオームは1ブロックごとで、生成段階のキーはstatus。
    # x、y、zを取り違えると値が変わるよう、軸ごとに違う重みで5種類を割り当てる。
    # 5種類でビット幅3になり、4096 / 21の端数で196 longになる
    block_biome_palette = [
        PLAINS,
        t_string("minecraft:desert"),
        t_string("minecraft:forest"),
        t_string("minecraft:river"),
        t_string("minecraft:beach"),
    ]
    block_biome_indices = [
        ((position & 15) + ((position >> 4) & 15) * 2 + (position >> 8) * 3) % 5
        for position in range(4096)
    ]
    mixed_palette5 = [AIR, STONE, block_palette_entry("minecraft:dirt"), stairs[0], stairs[3]]
    add_vector(
        "world/v5141_edit", "world/v5141_edit.nbt",
        make_chunk(
            0, 0,
            [
                make_block_biomes_section(
                    -4, mixed_palette5, indices5, block_biome_palette, block_biome_indices),
                # バイオームが1種類なのでdataを持たない
                make_block_biomes_section(-3, [AIR], [0] * 4096, [PLAINS], [0] * 4096),
            ],
            block_entities=[
                block_entity("minecraft:chest", 0, -64, 0),
                block_entity("minecraft:barrel", 15, -50, 15),
            ],
            block_ticks=[
                block_tick("minecraft:water", 1, -64, 1),
            ],
            data_version=BLOCK_BIOMES_DATA_VERSION, status_key="status"),
        "26.4.1の形式のチャンク（DataVersion 5141）。バイオームは1ブロックごとに4096個で、生成段階のキーはstatus")

    # バイオームが1種類のセクションは、26.3までの形式と見分けがつかない。
    # chunk-editでバイオームを書き換えると、4096個ぶんのdataが要るようになる
    add_vector(
        "world/v5141_single_biome", "world/v5141_single_biome.nbt",
        make_chunk(
            0, 0,
            [make_block_biomes_section(-4, palette5, indices5, [PLAINS], [0] * 4096)],
            data_version=BLOCK_BIOMES_DATA_VERSION, status_key="status"),
        "26.4.1の形式で、バイオームが1種類のセクション。chunk-editで4096個ぶんのdataを書く")

    # 26.3から変換され、バイオームの計算だけを待つチャンク。
    # noise_biomesとretrogenが、編集のあとも残ることを確かめる
    add_vector(
        "world/v5141_noise_biomes", "world/v5141_noise_biomes.nbt",
        make_chunk(
            0, 0,
            [make_block_biomes_section(
                -4, [AIR], [0] * 4096, [PLAINS], [0] * 4096,
                noise_biomes=paletted_container(biome_palette, biome_indices, 1))],
            status="minecraft:noise_biomes",
            data_version=BLOCK_BIOMES_DATA_VERSION, status_key="status",
            extra=[("retrogen", t_compound([
                ("target_status", t_string("minecraft:full")),
                ("statuses_to_rerun", t_list(TAG_STRING, [t_string("minecraft:biomes")])),
            ]))]),
        "26.3から26.4.1へ変換され、バイオームの計算を待つチャンク。4×4×4ブロックごとのnoise_biomesと、retrogenを持つ")

    # 異常系: 生成段階のキーが、DataVersionで選んだ世代と合わない
    add_vector(
        "world/v5141_upper_status", "world/v5141_upper_status.nbt",
        make_chunk(0, 0, [make_section(-4, [AIR], [0] * 4096, [PLAINS], [0] * 64)],
                   data_version=BLOCK_BIOMES_DATA_VERSION),
        "DataVersionは26.4.1なのに、生成段階のキーが26.3までのStatus",
        expect_error="MALFORMED_DATA")
    add_vector(
        "world/v5023_lower_status", "world/v5023_lower_status.nbt",
        make_chunk(
            0, 0, [make_block_biomes_section(-4, [AIR], [0] * 4096, [PLAINS], [0] * 4096)],
            status_key="status"),
        "DataVersionは26.3なのに、生成段階のキーが26.4からのstatus",
        expect_error="MALFORMED_DATA")

    # 1.16.5の形式のチャンク。本体はLevelの中で、バイオームは数値のIDの配列。
    # チャンク(2,-1)なので、絶対座標はx = 32 + 相対x、z = -16 + 相対z
    level_palette5 = [
        properties_name_entry("minecraft:air"),
        properties_name_entry("minecraft:stone"),
        properties_name_entry("minecraft:dirt"),
        properties_name_entry("minecraft:oak_stairs", [("facing", "east"), ("half", "bottom")]),
        properties_name_entry("minecraft:oak_stairs", [("facing", "west"), ("half", "top")]),
    ]
    add_vector(
        "world/v2586_level", "world/v2586_level.nbt",
        make_level_chunk(
            2, -1,
            [
                # 光源だけを持つセクション
                t_compound([("SkyLight", t_byte_array([0] * 2048)), ("Y", t_byte(-1))]),
                make_level_section(0, level_palette5, indices5),
                # パレット1要素でもBlockStatesを持つ
                make_level_section(1, [properties_name_entry("minecraft:air")], [0] * 4096),
            ],
            [(index * 3) % 11 + 1 for index in range(1024)],
            tile_entities=[
                # chunk_editが置き換える座標にあるもの（消えるはず）
                block_entity("minecraft:chest", 32, 0, -16),
                # 触らない座標にあるもの（残るはず）
                block_entity("minecraft:barrel", 47, 20, -1),
            ],
            tile_ticks=[
                block_tick("minecraft:water", 33, 0, -15),
            ],
            liquid_ticks=[
                block_tick("minecraft:lava", 34, 2, -14),
                block_tick("minecraft:water", 40, 5, -10),
            ]),
        "1.16.5の形式のチャンク（DataVersion 2586）。本体はLevelの中で、バイオームは数値のID")

    # 1.15.2の形式のチャンク。ビット詰めは値が64bitの境目をまたぐ。
    # パレット17種類でビット幅5になり、添字12、25、38などの値が境目をまたぐ。
    # チャンク(-3,5)なので、絶対座標はx = -48 + 相対x、z = 80 + 相対z
    spanning_palette17 = [
        properties_name_entry("minecraft:air"),
        properties_name_entry("minecraft:stone"),
    ] + [
        properties_name_entry("minecraft:oak_stairs", [("facing", facing), ("half", half)])
        for half in ("bottom", "top")
        for facing in ("east", "north", "south", "west")
    ] + [
        properties_name_entry("minecraft:" + name)
        for name in ("dirt", "gravel", "sand", "bedrock", "cobblestone", "oak_planks", "glass")
    ]
    add_vector(
        "world/v2230_spanning", "world/v2230_spanning.nbt",
        make_level_chunk(
            -3, 5,
            [
                # 光源だけを持つセクション
                t_compound([("SkyLight", t_byte_array([0] * 2048)), ("Y", t_byte(-1))]),
                make_level_section(
                    0, spanning_palette17, [(position * 7) % 17 for position in range(4096)],
                    spanning=True),
                # パレット1要素でもBlockStatesを持つ
                make_level_section(1, [properties_name_entry("minecraft:air")], [0] * 4096,
                                   spanning=True),
            ],
            [(index * 5) % 13 + 1 for index in range(1024)],
            tile_entities=[
                # chunk_editが置き換える座標にあるもの（消えるはず）
                block_entity("minecraft:chest", -48, 0, 80),
                # 触らない座標にあるもの（残るはず）
                block_entity("minecraft:barrel", -33, 20, 95),
            ],
            tile_ticks=[
                block_tick("minecraft:water", -47, 0, 81),
            ],
            liquid_ticks=[
                block_tick("minecraft:lava", -46, 2, 82),
                block_tick("minecraft:water", -40, 5, 90),
            ],
            data_version=SPANNING_DATA_VERSION),
        "1.15.2の形式のチャンク（DataVersion 2230）。ビット詰めが64bitの境目をまたぎ、パレット17種類でビット幅5")

    # 1.14.4の形式のチャンク。バイオームは列ごとのint[256]で、添字はz * 16 + x。
    # xとzを取り違えると値が変わるよう、添字ごとに違う値を入れる。
    # チャンク(4,-2)なので、絶対座標はx = 64 + 相対x、z = -32 + 相対z
    add_vector(
        "world/v1976_biomes_2d", "world/v1976_biomes_2d.nbt",
        make_level_chunk(
            4, -2,
            [
                make_level_section(0, level_palette5, indices5, spanning=True),
                make_level_section(1, [properties_name_entry("minecraft:air")], [0] * 4096,
                                   spanning=True),
            ],
            [(index * 7) % 61 + 1 for index in range(256)],
            tile_entities=[
                # chunk_editが置き換える座標にあるもの（消えるはず）
                block_entity("minecraft:chest", 65, 0, -31),
                # 触らない座標にあるもの（残るはず）
                block_entity("minecraft:barrel", 79, 20, -17),
            ],
            data_version=BIOMES_2D_DATA_VERSION),
        "1.14.4の形式のチャンク（DataVersion 1976）。バイオームは列ごとのint[256]")

    # 1.12.2の形式のチャンク。ブロックは数値のIDで、どの世代でも解釈しない。
    # キーの並びは実データをなぞる
    add_vector(
        "world/v1343_numeric_ids", "world/v1343_numeric_ids.nbt",
        to_java_file("", t_compound([
            ("Level", t_compound([
                ("LightPopulated", t_byte(1)),
                ("zPos", t_int(0)),
                ("HeightMap", t_int_array([64] * 256)),
                ("Sections", t_list(TAG_COMPOUND, [t_compound([
                    ("Blocks", t_byte_array([1] * 4096)),
                    ("SkyLight", t_byte_array([0] * 2048)),
                    ("Y", t_byte(0)),
                    ("BlockLight", t_byte_array([0] * 2048)),
                    ("Data", t_byte_array([0] * 2048)),
                ])])),
                ("LastUpdate", t_long(449)),
                ("Biomes", t_byte_array([1] * 256)),
                ("InhabitedTime", t_long(0)),
                ("xPos", t_int(0)),
                ("TileEntities", t_list(TAG_END, [])),
                ("TerrainPopulated", t_byte(1)),
                ("Entities", t_list(TAG_END, [])),
            ])),
            ("DataVersion", t_int(NUMERIC_IDS_DATA_VERSION)),
        ])),
        "1.12.2の形式のチャンク（DataVersion 1343）。ブロックが数値のIDなので解釈せず、chunk-reportはUNSUPPORTED_DATA_VERSION",
        expect_error="UNSUPPORTED_DATA_VERSION")

    # セクションとコンテナのキーの並びを、読んだときのまま書き戻すことの確認用。
    # セクションはYの昇順でなく、Y=-3が2回現れる。後に読んだ方の中身（石）が、先に現れた位置へ1つにまとまる。
    # chunk-editが書き換えるY=-4は先頭に置かず、コンテナはpaletteが先で、余分なキーを持つ
    edited_blocks = container_parts(palette5, indices5, 4)
    untouched_blocks = container_parts(palette17, indices17, 4)
    add_vector(
        "world/order_preserved", "world/order_preserved.nbt",
        make_chunk(0, 0, [
            # 書き換えないセクション。余分なキーがpaletteとdataの間にある
            t_compound([
                ("Y", t_byte(-2)),
                ("block_states", t_compound([
                    ("palette", untouched_blocks["palette"]),
                    ("extra", t_int(1)),
                    ("data", untouched_blocks["data"]),
                ])),
                ("biomes", paletted_container([PLAINS], [0] * 64, 1)),
            ]),
            # chunk-editが書き換えるセクション
            t_compound([
                ("Y", t_byte(-4)),
                ("block_states", t_compound([
                    ("palette", edited_blocks["palette"]),
                    ("data", edited_blocks["data"]),
                    ("extra", t_int(7)),
                ])),
                # dataを持たないバイオーム。chunk-editでdataが要るようになる
                ("biomes", t_compound([
                    ("palette", palette_list([PLAINS])),
                    ("extra", t_string("kept")),
                ])),
            ]),
            make_section(-3, [AIR], [0] * 4096, [PLAINS], [0] * 64),
            make_section(-3, [STONE], [0] * 4096, [PLAINS], [0] * 64),
        ]),
        "セクションがYの昇順でなく、Y=-3が2回現れる。chunk-editで書き換えるY=-4のコンテナはpaletteが先で、余分なキーを持つ。"
        "書き戻しは読んだときの並びを保ち、Y=-3は先に現れた位置へ後の中身で1つにまとまる")

    # 1.16.5の形式でも、セクションとキーの並びを読んだときのまま書き戻すことの確認用。
    # セクションはYの昇順でなく、Y=1が2回現れる。chunk-editが書き換えるY=0は、キーの並びが実データと違い余分なキーを持つ
    add_vector(
        "world/v2586_order_preserved", "world/v2586_order_preserved.nbt",
        make_level_chunk(
            0, 0,
            [
                make_level_section(1, [properties_name_entry("minecraft:air")], [0] * 4096),
                # 光源だけを持つセクション
                t_compound([("SkyLight", t_byte_array([0] * 2048)), ("Y", t_byte(-1))]),
                # chunk-editが書き換えるセクション
                t_compound([
                    ("Y", t_byte(0)),
                    ("Palette", t_list(TAG_COMPOUND, level_palette5)),
                    ("extra", t_int(7)),
                    ("BlockStates", t_long_array(pack_indices(indices5, 4))),
                ]),
                make_level_section(1, [properties_name_entry("minecraft:stone")], [0] * 4096),
            ],
            [(index * 3) % 11 + 1 for index in range(1024)]),
        "1.16.5の形式（DataVersion 2586）。セクションがYの昇順でなく、Y=1が2回現れる。chunk-editで書き換えるY=0はキーの並びが実データと違い、余分なキーを持つ")

    # 異常系: 添字がパレットの範囲外
    broken = t_compound([
        ("data", t_long_array(pack_indices([5] * 4096, 4))),
        ("palette", palette_list([AIR, STONE])),
    ])
    add_vector(
        "world/palette_index_out_of_range", "world/palette_index_out_of_range.nbt",
        to_java_file("", t_compound([
            ("DataVersion", t_int(DATA_VERSION)),
            ("xPos", t_int(0)),
            ("zPos", t_int(0)),
            ("yPos", t_int(-4)),
            ("Status", t_string("minecraft:full")),
            ("sections", t_list(TAG_COMPOUND, [t_compound([
                ("Y", t_byte(-4)),
                ("block_states", broken),
                ("biomes", paletted_container([PLAINS], [0] * 64, 1)),
            ])])),
        ])),
        "添字がパレットの範囲外を指している",
        expect_error="MALFORMED_DATA")

    # 異常系: dataの長さがビット幅と合わない
    wrong_length = t_compound([
        ("data", t_long_array([0] * 100)),
        ("palette", palette_list([AIR, STONE, block_palette_entry("minecraft:dirt")])),
    ])
    add_vector(
        "world/bitstorage_wrong_length", "world/bitstorage_wrong_length.nbt",
        to_java_file("", t_compound([
            ("DataVersion", t_int(DATA_VERSION)),
            ("xPos", t_int(0)),
            ("zPos", t_int(0)),
            ("yPos", t_int(-4)),
            ("Status", t_string("minecraft:full")),
            ("sections", t_list(TAG_COMPOUND, [t_compound([
                ("Y", t_byte(-4)),
                ("block_states", wrong_length),
                ("biomes", paletted_container([PLAINS], [0] * 64, 1)),
            ])])),
        ])),
        "data の長さがパレット長から求めたビット幅と合わない",
        expect_error="MALFORMED_DATA")

def write_manifest():
    """ベクタ一覧をmanifest.jsonへ書き出す。"""
    manifest = {
        "comment": "spec/tools/build_testdata.py が生成する。手で編集しないこと",
        "vectors": VECTORS,
    }
    path = os.path.join(TESTDATA, "manifest.json")
    with open(path, "w", encoding="utf-8") as handle:
        json.dump(manifest, handle, ensure_ascii=False, indent=2)
        handle.write("\n")


def write_handwritten_expectations():
    """手書きの期待値。生成器そのものを検証するための起点になる。

    ここだけは00-conventions.mdの記述を見ながら手で書く。
    他の期待値は検証済みの実装から生成するため、この1件が信頼の基点になる。
    """
    expected = (
        '{"format":"java","root_name":"hello world","root":'
        '{"type":"compound","value":[["name",'
        '{"type":"string","value":"Bananrama","mutf8":"42616e616e72616d61"}]]}}\n'
    )
    path = os.path.join(TESTDATA, "expect", "nbt", "hello_world.json")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(expected)


def main():
    build_all()
    build_text()
    build_concat()
    build_anvil()
    build_world()
    write_manifest()
    write_handwritten_expectations()
    print("ベクタ %d 件を %s へ書き出した" % (len(VECTORS), TESTDATA))


if __name__ == "__main__":
    main()
