"""圧縮方式ID 4（LZ4）のチャンクを展開する

素のLZ4ブロックでもLZ4フレーム形式でもなく、独自ヘッダを持つブロックの連結である

書き込みには対応しない
NBTとして書き戻すときは既定でZlibになり、生バイトのまま書き戻すとLZ4のまま残る
"""

from __future__ import annotations

import struct

from ..errors import SpringNbtError

__all__ = ["decompress_lz4"]

#: ブロックの先頭に必ず置かれる8バイト
MAGIC = b"LZ4Block"

#: ブロックヘッダの長さ
HEADER_LENGTH = 21

#: トークン上位4ビット: 本体が無圧縮
METHOD_STORED = 0x10

#: トークン上位4ビット: 本体がLZ4圧縮
METHOD_COMPRESSED = 0x20

#: マッチの最小長
MIN_MATCH = 4

#: 圧縮後の1バイトから作れるバイト数の上限
_MAX_EXPANSION = 255

#: 展開後の長さの上限を計算するときに足す余裕
_EXPANSION_SLACK = 16


def decompress_lz4(payload: bytes, max_size: int = -1) -> bytes:
    """LZ4Blockの連結を展開する
    max_sizeが0以上なら、展開した合計がそれを超える時点でLIMIT_EXCEEDED

    :raises SpringNbtError: 形式に反する入力の場合（MALFORMED_DATA）、上限を超える場合（LIMIT_EXCEEDED）
    """
    blocks = []
    position = 0
    total = 0

    # 入力を使い切るまでブロックを読み続ける
    while position < len(payload):
        data, position = _decompress_block(payload, position, max_size, total)
        total += len(data)
        blocks.append(data)

    return b"".join(blocks)


def _decompress_block(payload: bytes, position: int, max_size: int, total: int):
    """ブロックを1つ展開し、中身と次のブロックの開始位置を返す
    totalは、これより前のブロックを展開した合計
    """
    if position + HEADER_LENGTH > len(payload):
        raise SpringNbtError.malformed(
            "LZ4: ブロックヘッダが足りない（%d バイト）" % (len(payload) - position))

    # マジックが違えばそもそもLZ4Blockではない
    if payload[position:position + len(MAGIC)] != MAGIC:
        raise SpringNbtError.malformed("LZ4: ブロックが LZ4Block で始まっていない")

    method = payload[position + 8] & 0xF0
    compressed_length = struct.unpack_from("<i", payload, position + 9)[0]
    original_length = struct.unpack_from("<i", payload, position + 13)[0]
    body = position + HEADER_LENGTH

    _validate_lengths(compressed_length, original_length)

    if body + compressed_length > len(payload):
        raise SpringNbtError.malformed("LZ4: ブロック本体が入力からはみ出している")

    # ブロックは宣言どおりの長さになるので、展開する前に上限と比べられる
    # 圧縮方式と長さの食い違いより先に調べる
    if max_size >= 0 and total + original_length > max_size:
        raise SpringNbtError.limit_exceeded("展開後のサイズが上限 %d バイトを超えた" % max_size)

    # 知らない圧縮方式は展開できない
    if method not in (METHOD_STORED, METHOD_COMPRESSED):
        raise SpringNbtError.malformed("LZ4: 未知の圧縮方式 0x%02X" % method)

    # 無圧縮なら2つの長さは一致していなければならない
    if method == METHOD_STORED and compressed_length != original_length:
        raise SpringNbtError.malformed(
            "LZ4: 無圧縮ブロックの長さが食い違う（%d と %d）"
            % (compressed_length, original_length))

    # 無圧縮のブロックは本体をそのまま返す
    if method == METHOD_STORED:
        return payload[body:body + compressed_length], body + compressed_length

    # 圧縮されているなら素のLZ4ブロックとして展開する
    data = _decompress_raw_block(payload[body:body + compressed_length], original_length)
    return data, body + compressed_length


def _validate_lengths(compressed_length: int, original_length: int) -> None:
    """ヘッダに書かれた2つの長さが妥当か調べる"""
    if compressed_length < 0 or original_length < 0:
        raise SpringNbtError.malformed("LZ4: ブロックの長さが負値")

    # 片方だけが0になることはない
    if (compressed_length == 0) != (original_length == 0):
        raise SpringNbtError.malformed("LZ4: ブロックの長さが片方だけ 0")

    # 圧縮後の長さから作れる量を超える宣言は、展開する前に弾く
    if original_length > (compressed_length * _MAX_EXPANSION) + _EXPANSION_SLACK:
        raise SpringNbtError.malformed("LZ4: 展開後の長さが大きすぎる: %d" % original_length)


def _decompress_raw_block(source: bytes, original_length: int) -> bytes:
    """素のLZ4ブロックを展開する"""
    # 宣言された長さを先に確保せず、展開しながら伸ばす
    output = bytearray()
    position = 0

    # シーケンスを順に読む
    while position < len(source):
        token = source[position]
        position += 1

        literal_length = token >> 4

        # 15なら追加バイトで長さが続く
        if literal_length == 15:
            extra, position = _read_length(source, position)
            literal_length += extra

        position = _copy_literals(
            source, position, output, original_length, literal_length)

        # リテラルを出し切って入力が尽きたら、そこで終わり
        if position >= len(source):
            break

        if position + 2 > len(source):
            raise SpringNbtError.malformed("LZ4: オフセットが入力からはみ出している")

        offset = source[position] | (source[position + 1] << 8)
        position += 2

        if offset == 0 or offset > len(output):
            raise SpringNbtError.malformed("LZ4: マッチのオフセットが不正: %d" % offset)

        match_length = (token & 0x0F) + MIN_MATCH

        # 下位4ビットが15なら追加バイトで長さが続く
        if (token & 0x0F) == 15:
            extra, position = _read_length(source, position)
            match_length += extra

        _copy_match(output, original_length, offset, match_length)

    if len(output) != original_length:
        raise SpringNbtError.malformed(
            "LZ4: 展開後の長さが合わない（%d と %d）" % (len(output), original_length))

    return bytes(output)


def _read_length(source: bytes, position: int):
    """255が続く形式の追加長さを読む"""
    total = 0

    # 255未満のバイトが出るまで足し続ける
    while True:
        if position >= len(source):
            raise SpringNbtError.malformed("LZ4: 長さの追加バイトが途中で切れた")

        value = source[position]
        position += 1
        total += value

        if value != 255:
            return total, position


def _copy_literals(source: bytes, position: int, output: bytearray,
                   original_length: int, length: int) -> int:
    """リテラルをそのまま出力へ写し、次の読み取り位置を返す"""
    if position + length > len(source):
        raise SpringNbtError.malformed("LZ4: リテラルが入力からはみ出している")

    if len(output) + length > original_length:
        raise SpringNbtError.malformed("LZ4: 展開後の長さを超えた")

    output += source[position:position + length]
    return position + length


def _copy_match(output: bytearray, original_length: int, offset: int, length: int) -> None:
    """出力済みのバイト列からマッチを写す"""
    if len(output) + length > original_length:
        raise SpringNbtError.malformed("LZ4: 展開後の長さを超えた")

    start = len(output) - offset

    # コピー元と先が重ならなければ、まとめて写せる
    if offset >= length:
        output += output[start:start + length]
        return

    # コピー元と先が重なるので1バイトずつ写す
    for index in range(length):
        output.append(output[start + index])
