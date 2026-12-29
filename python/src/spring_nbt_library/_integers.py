"""整数の引数を扱う内部の関数
ライブラリの内部だけで使う

Pythonのintには幅が無いので、他の言語が型で限っている範囲を実行時に確かめる
"""

from __future__ import annotations

import operator
from typing import Tuple

from .errors import SpringNbtError

__all__ = ["I32_MAX", "I32_MIN", "describe", "to_block_coordinates", "to_i32"]

#: i32の下限と上限
I32_MIN = -2147483648
I32_MAX = 2147483647


def describe(value) -> str:
    """エラーの文に入れる値の表記を返す

    桁数の非常に多い整数は、10進の文字列にする時点で言語の例外になるので、ビット数で言い表す
    """
    # 64bitを超える整数はビット数で表す
    if isinstance(value, int) and value.bit_length() > 64:
        return "%dビットの整数" % value.bit_length()

    return repr(value)


def to_i32(value, name: str) -> int:
    """座標の引数を、i32に収まるintへ直す
    ``__index__``を持つ整数型（numpyの整数など）は受け付ける

    :raises SpringNbtError: 整数でない場合と、i32に収まらない場合（INVALID_ARGUMENT）
    """
    # boolはintの一種だが、ほかの言語と同じく整数とはみなさない
    if isinstance(value, bool):
        raise SpringNbtError.invalid_argument("%sが整数でない: %r" % (name, value))

    try:
        number = operator.index(value)
    except TypeError as error:
        raise SpringNbtError.invalid_argument("%sが整数でない: %s" % (name, describe(value))) from error

    # ほかの言語のintに収まらない値は受け付けない
    if not I32_MIN <= number <= I32_MAX:
        raise SpringNbtError.invalid_argument("%sがi32の範囲外: %s" % (name, describe(number)))

    return number


def to_block_coordinates(x, y, z) -> Tuple[int, int, int]:
    """ブロックの座標の3つの引数を、i32に収まるintへ直す"""
    # ほとんどの呼び出しはintなので、その場合は直さずに返す
    if (type(x) is int and type(y) is int and type(z) is int
            and I32_MIN <= x <= I32_MAX and I32_MIN <= y <= I32_MAX and I32_MIN <= z <= I32_MAX):
        return x, y, z

    return to_i32(x, "x"), to_i32(y, "y"), to_i32(z, "z")
