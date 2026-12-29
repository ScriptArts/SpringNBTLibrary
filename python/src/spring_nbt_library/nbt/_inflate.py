"""gzipとzlibの展開

NBTの読み込みとリージョンのチャンクの展開で、同じ決まりを使う

- 途中で尽きた入力、チェックサムの不一致、壊れたヘッダー、辞書を使うzlibはMALFORMED_DATA
- gzipのメンバーの直後が1f 8b 08で始まり、残りが10バイト以上なら、次のメンバーとして続けてつなぐ
- それ以外の余分なバイトはgzipでもzlibでも無視する

余分なバイトを無視するのは、Minecraftが使うJavaの標準の挙動に合わせるためである
"""

from __future__ import annotations

import zlib
from typing import List, Tuple

from ..errors import ErrorCode, SpringNbtError

#: zlibに渡すwindowBits
#: 31ならgzip、15ならzlibのヘッダーと末尾を検査する
_GZIP_BITS = 31
_ZLIB_BITS = 15

#: 上限を調べるときに、1回で取り出す出力の最大バイト数
#: 小さくすると、残りの入力の写しが増えて遅くなる
_OUTPUT_STEP = 1 << 18

#: 入力は小さく区切って渡し始め、長いデータではこの大きさまで広げる
#: 区切るのは、メンバーの後ろに残る入力の写しを小さく保つためである
_FIRST_INPUT_STEP = 1 << 12
_LARGEST_INPUT_STEP = 1 << 20

#: gzipのメンバーの先頭3バイト
_GZIP_MAGIC = b"\x1f\x8b\x08"

#: 次のメンバーとみなすのに必要な残りのバイト数
_GZIP_HEADER_LENGTH = 10


def gunzip(data: bytes, max_size: int = -1) -> bytes:
    """gzipを展開する
    max_sizeが0以上なら、展開した合計がそれを超えた時点でLIMIT_EXCEEDED
    """
    view = memoryview(data)
    parts: List[bytes] = []
    position, total = _inflate_member(view, 0, _GZIP_BITS, parts, 0, max_size)

    # 後ろに次のメンバーが続くあいだは、同じ決まりで展開してつなぐ
    while (len(view) - position >= _GZIP_HEADER_LENGTH
           and view[position:position + len(_GZIP_MAGIC)] == _GZIP_MAGIC):
        position, total = _inflate_member(view, position, _GZIP_BITS, parts, total, max_size)

    return b"".join(parts)


def unzlib(data: bytes, max_size: int = -1) -> bytes:
    """zlibを展開する
    max_sizeが0以上なら、展開した合計がそれを超えた時点でLIMIT_EXCEEDED
    """
    parts: List[bytes] = []
    _inflate_member(memoryview(data), 0, _ZLIB_BITS, parts, 0, max_size)
    return b"".join(parts)


def _inflate_member(view: memoryview, position: int, window_bits: int, parts: List[bytes],
                    total: int, max_size: int) -> Tuple[int, int]:
    """positionから圧縮ストリームを1つ展開してpartsへ足し、直後の位置と展開した合計を返す"""
    decoder = zlib.decompressobj(window_bits)
    step = _FIRST_INPUT_STEP
    start = position
    total_before = total

    try:
        # ストリームの終わりに達するまで、入力を区切って渡す
        while not decoder.eof:
            piece = view[position:position + step]

            if len(piece) == 0:
                raise SpringNbtError.malformed("圧縮データが途中で終わっている")

            position += len(piece)
            step = min(step * 2, _LARGEST_INPUT_STEP)
            output_step = _output_step(max_size, total)
            output = decoder.decompress(piece, output_step)

            # 取り出した量が区切りに達したときは、まだ出力が残っているかもしれない
            while True:
                total += len(output)

                if max_size >= 0 and total > max_size:
                    raise _limit_exceeded(max_size)

                parts.append(output)

                if decoder.eof or output_step == 0 or len(output) < output_step:
                    break

                output_step = _output_step(max_size, total)
                output = decoder.decompress(decoder.unconsumed_tail, output_step)
    except zlib.error as error:
        # zlibは出力がいっぱいになった後も先を調べるので、上限を超えた位置より後ろの壊れも同じ呼び出しで見つかることがある
        if max_size >= 0 and _exceeds_before_error(view[start:], window_bits, max_size - total_before):
            raise _limit_exceeded(max_size) from error

        raise SpringNbtError(ErrorCode.MALFORMED_DATA, "圧縮データを展開できない") from error

    return position - len(decoder.unused_data), total


def _output_step(max_size: int, total: int) -> int:
    """次に取り出す出力の最大バイト数を返す
    0は無制限
    """
    # 上限が無ければ、渡した入力のぶんをまとめて取り出す
    if max_size < 0:
        return 0

    # 上限を大きく超える出力を作らないよう、超えると分かる1バイト先までにする
    # 上限に整数でない値を渡されても、zlibへは整数を渡す
    return int(min(_OUTPUT_STEP, max_size - total + 1))


def _exceeds_before_error(view: memoryview, window_bits: int, remaining: int) -> bool:
    """壊れた位置より手前で、出力がremainingバイトを超えるかを返す
    先頭から一部だけを渡し直し、失敗しない長さと失敗する長さの間を二分探索する
    """
    readable = 0
    broken = len(view)

    # 間が1バイトになるまで狭める
    while broken - readable > 1:
        middle = (readable + broken) // 2

        try:
            produced = _produced_length(view[:middle], window_bits, remaining)
        except zlib.error:
            broken = middle
            continue

        # 壊れた位置より手前で上限を超えていた
        if produced > remaining:
            return True

        readable = middle

    return False


def _produced_length(view: memoryview, window_bits: int, remaining: int) -> int:
    """viewを展開して、出力の長さを返す
    出力は持ち続けず、remainingを超えた時点で打ち切る
    """
    decoder = zlib.decompressobj(window_bits)
    total = 0
    position = 0

    # 入力を区切って渡し、出力も区切って取り出す
    while position < len(view) and total <= remaining and not decoder.eof:
        piece = view[position:position + _LARGEST_INPUT_STEP]
        position += len(piece)
        output = decoder.decompress(piece, _OUTPUT_STEP)
        total += len(output)

        # 区切りに達したときは、まだ出力が残っているかもしれない
        while len(output) == _OUTPUT_STEP and total <= remaining:
            output = decoder.decompress(decoder.unconsumed_tail, _OUTPUT_STEP)
            total += len(output)

    return total


def _limit_exceeded(max_size: int) -> SpringNbtError:
    return SpringNbtError.limit_exceeded("展開後のサイズが上限 %d バイトを超えた" % max_size)
