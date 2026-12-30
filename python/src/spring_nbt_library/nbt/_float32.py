"""10進の文字列をbinary32へ直接丸める

``float()``でbinary64にしてから丸めると、2回の丸めで1ULPずれる値がある
ずれるのはbinary64の値がbinary32の2つの値のちょうど中間になる場合だけなので、そのときは元の10進の値と比べ直す
"""

from __future__ import annotations

import struct
from decimal import Decimal

__all__ = ["parse_float32", "to_float64"]

_INFINITY = float("inf")

#: binary32の最大値
_MAX = 2.0 ** 128 - 2.0 ** 104

#: 最大値と、その次の段との中間
#: ここから先は無限大へ丸まる
_OVERFLOW_MIDPOINT = 2.0 ** 128 - 2.0 ** 103


def to_float64(value) -> float:
    """数値をfloatへ直す
    floatに収まらない大きさの整数は、符号付きの無限大にする
    """
    try:
        return float(value)
    except OverflowError:
        # 収まらない大きさの整数は、符号に合わせた無限大にする
        if value > 0:
            return _INFINITY

        return -_INFINITY


def _from_bits(bits: int) -> float:
    return struct.unpack(">f", struct.pack(">I", bits))[0]


def parse_float32(text: str) -> float:
    """10進の文字列（符号なし）を、最も近いbinary32へ偶数丸めする
    範囲を超える値は無限大になる
    """
    wide = float(text)

    if wide > _OVERFLOW_MIDPOINT:
        return _INFINITY

    # ちょうど中間は偶数の側、つまり無限大へ丸まる
    # 元の値が中間より小さい場合だけ最大値になる
    if wide == _OVERFLOW_MIDPOINT:
        if Decimal(text) < Decimal(wide):
            return _MAX

        return _INFINITY

    packed = struct.pack(">f", wide)
    narrow = struct.unpack(">f", packed)[0]

    if narrow == wide:
        return narrow

    # wideを挟むbinary32の2つの値を求める
    lower_bits = struct.unpack(">I", packed)[0]

    # 切り上がっていたら、1つ下の値から挟む
    if narrow > wide:
        lower_bits -= 1

    lower = _from_bits(lower_bits)
    upper = _from_bits(lower_bits + 1)

    # binary64の値がちょうど中間でなければ、2回丸めても結果は変わらない
    if wide != (lower + upper) / 2:
        return narrow

    # ちょうど中間のときは、元の10進の値がどちら側にあるかで決める
    exact = Decimal(text)
    middle = Decimal(wide)

    if exact > middle:
        return upper

    if exact < middle:
        return lower

    return narrow
