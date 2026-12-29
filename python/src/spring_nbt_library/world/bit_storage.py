"""添字を64bit整数の配列へ詰めた表現
公開の入口は1.16以降の**跨ぎなし**パッキング

1つの値に入りきらない分は、その値の残りビットを未使用のまま捨て、
次の値の最下位ビットから始める

DataVersionが2529より前（1.13から1.15）の形式は、値が64bitの境目をまたぐ詰め方で、
内部の入口からだけ使う

Pythonの整数は無限精度なので、i64として扱う箇所では
値を取り出すときは符号なしへ、書き込むときは符号付きへ明示的に変換する
"""

from __future__ import annotations

from typing import List

from .._integers import describe, to_i32
from ..errors import SpringNbtError

__all__ = ["BitStorage"]

_MASK64 = 0xFFFFFFFFFFFFFFFF

#: 扱えるビット幅の上限
#: 32ビット幅の値は、C#やJavaのintに収まらない
_MAX_BITS = 31


class BitStorage:
    """packedな添字の並び"""

    __slots__ = ("_data", "bits_per_entry", "entry_count", "_spanning")

    def __init__(self, data: List[int], bits_per_entry: int, entry_count: int) -> None:
        self._data = data
        self.bits_per_entry = bits_per_entry
        self.entry_count = entry_count
        self._spanning = False

    @staticmethod
    def _build(data: List[int], bits_per_entry: int, entry_count: int,
               spanning: bool) -> "BitStorage":
        """詰め方を指定して組み立てる（内部用）"""
        result = BitStorage(data, bits_per_entry, entry_count)
        result._spanning = spanning
        return result

    @property
    def values_per_long(self) -> int:
        """1つの64bit値に入るエントリ数"""
        return 64 // self.bits_per_entry

    @staticmethod
    def create(bits_per_entry: int, entry_count: int) -> "BitStorage":
        """すべてゼロで初期化した記憶域を作る

        :raises SpringNbtError: ビット幅が1〜31の整数でない場合、要素数が0〜2147483647の整数でない場合、
            確保できない場合（INVALID_ARGUMENT）
        """
        return BitStorage._create_with(bits_per_entry, entry_count, False)

    @staticmethod
    def _create_with(bits_per_entry: int, entry_count: int, spanning: bool) -> "BitStorage":
        """詰め方を指定して、すべてゼロで初期化した記憶域を作る（内部用）"""
        bits_per_entry = _check_bits(bits_per_entry)
        entry_count = _check_entry_count(entry_count)
        length = BitStorage._long_count_with(bits_per_entry, entry_count, spanning)

        try:
            data = [0] * length
        except MemoryError as error:
            raise _cannot_allocate(entry_count) from error

        return BitStorage._build(data, bits_per_entry, entry_count, spanning)

    @staticmethod
    def from_longs(data: List[int], bits_per_entry: int, entry_count: int,
                   lenient: bool = False) -> "BitStorage":
        """既存の64bit配列から作る

        :param lenient: Trueなら、配列長が期待値と違う場合に配列長からビット幅を逆算して読む
            第三者ツールが書いたデータの救済用
            長さに合う幅が2つ以上あっても、どれで読んでも中身が同じなら、小さいほうの幅で読む
        :raises SpringNbtError: ビット幅が1〜31の整数でない場合、要素数が0〜2147483647の整数でない場合、
            確保できない場合（INVALID_ARGUMENT）、
            配列長が期待値と一致しない場合と、``lenient``でも長さに合う幅が無いか幅によって中身が変わる場合
            （MALFORMED_DATA）
        """
        return BitStorage._from_longs_with(data, bits_per_entry, entry_count, lenient, False)

    @staticmethod
    def _from_longs_with(data: List[int], bits_per_entry: int, entry_count: int,
                         lenient: bool, spanning: bool) -> "BitStorage":
        """詰め方を指定して、既存の64bit配列から作る（内部用）"""
        bits_per_entry = _check_bits(bits_per_entry)
        entry_count = _check_entry_count(entry_count)
        expected = BitStorage._long_count_with(bits_per_entry, entry_count, spanning)

        if len(data) == expected:
            return BitStorage._build(_copy_longs(data, entry_count), bits_per_entry, entry_count, spanning)

        if not lenient:
            raise SpringNbtError.malformed(
                "bits=%d なら data は %d long のはずだが %d long"
                % (bits_per_entry, expected, len(data)))

        # 配列長からビット幅を逆算する
        found = [BitStorage._build(_copy_longs(data, entry_count), width, entry_count, spanning)
                 for width in BitStorage._widths_for_length(len(data), entry_count, spanning)]

        # 幅によって中身が変わると値を取り違えうるので、読まない
        if len(found) == 0 or not _same_content(found):
            raise SpringNbtError.malformed(
                "dataの長さ%dに合うビット幅が無いか、幅によって中身が変わる（候補%d個、エントリ数%d）"
                % (len(data), len(found), entry_count))

        return found[0]

    @staticmethod
    def _widths_for_length(length: int, entry_count: int, spanning: bool) -> List[int]:
        """64bit値の個数がlengthになるビット幅を小さい順に返す（内部用）"""
        widths = []

        # 扱える幅をすべて調べる
        for bits in range(1, _MAX_BITS + 1):
            # 長さが合う幅だけを集める
            if BitStorage._packed_length(bits, entry_count, spanning) == length:
                widths.append(bits)

        return widths

    @staticmethod
    def long_count(bits_per_entry: int, entry_count: int) -> int:
        """必要な64bit値の個数を求める

        :raises SpringNbtError: ビット幅が1〜31の整数でない場合、要素数が0〜2147483647の整数でない場合
            （INVALID_ARGUMENT）
        """
        return BitStorage._long_count_with(bits_per_entry, entry_count, False)

    @staticmethod
    def _long_count_with(bits_per_entry: int, entry_count: int, spanning: bool) -> int:
        """詰め方を指定して、引数を確かめたうえで必要な64bit値の個数を求める（内部用）"""
        bits_per_entry = _check_bits(bits_per_entry)
        return BitStorage._packed_length(bits_per_entry, _check_entry_count(entry_count), spanning)

    @staticmethod
    def _packed_length(bits_per_entry: int, entry_count: int, spanning: bool) -> int:
        """詰めたときの64bit値の個数（内部用）"""
        # またぐ詰め方なら、全ビットを隙間なく並べた長さになる
        if spanning:
            return (entry_count * bits_per_entry + 63) // 64

        values_per_long = 64 // bits_per_entry
        return (entry_count + values_per_long - 1) // values_per_long

    def get(self, index: int) -> int:
        """添字の値を取り出す"""
        self._check_index(index)

        mask = (1 << self.bits_per_entry) - 1

        # またぐ詰め方なら、隣の64bit値へ続く分を上位ビットとして足す
        if self._spanning:
            bit_index = index * self.bits_per_entry
            span_long_index = bit_index >> 6
            span_offset = bit_index & 63
            span_value = (self._data[span_long_index] & _MASK64) >> span_offset

            # 次の64bit値へ続く場合は、続き分を左へずらして重ねる
            if span_offset + self.bits_per_entry > 64:
                span_value |= (self._data[span_long_index + 1] & _MASK64) << (64 - span_offset)

            return span_value & mask

        per_long = self.values_per_long
        long_index = index // per_long
        bit_offset = (index % per_long) * self.bits_per_entry

        # 符号付きのままシフトすると上位ビットが伸びるので、符号なしへ直してから動かす
        return ((self._data[long_index] & _MASK64) >> bit_offset) & mask

    def set(self, index: int, value: int) -> None:
        """添字の値を書き換える"""
        self._check_index(index)
        limit = 1 << self.bits_per_entry

        if value < 0 or value >= limit:
            raise SpringNbtError.invalid_argument(
                "値がビット幅に収まらない: %s (0..%d)" % (describe(value), limit - 1))

        # またぐ詰め方なら、隣の64bit値へ続く分も書き込む
        if self._spanning:
            bit_index = index * self.bits_per_entry
            span_long_index = bit_index >> 6
            span_offset = bit_index & 63
            span_mask = limit - 1

            low = self._data[span_long_index] & _MASK64
            low_updated = (low & ~(span_mask << span_offset) & _MASK64) | ((value << span_offset) & _MASK64)
            self._data[span_long_index] = _to_signed(low_updated)

            # 次の64bit値へ続く場合は、続き分の下位ビットを書き換える
            if span_offset + self.bits_per_entry > 64:
                shift = 64 - span_offset
                high = self._data[span_long_index + 1] & _MASK64
                high_updated = (high & ~(span_mask >> shift) & _MASK64) | (value >> shift)
                self._data[span_long_index + 1] = _to_signed(high_updated)

            return

        per_long = self.values_per_long
        long_index = index // per_long
        bit_offset = (index % per_long) * self.bits_per_entry
        mask = ((1 << self.bits_per_entry) - 1) << bit_offset

        current = self._data[long_index] & _MASK64
        updated = (current & ~mask & _MASK64) | ((value << bit_offset) & mask)
        self._data[long_index] = _to_signed(updated)

    def to_longs(self) -> List[int]:
        """packedな配列を返す
        内部の配列をそのまま返す（コピーしない）
        """
        return self._data

    def resize(self, new_bits_per_entry: int) -> "BitStorage":
        """別のビット幅へ詰め直した新しい記憶域を返す

        :raises SpringNbtError: ビット幅が1〜31の整数でない場合と、確保できない場合（INVALID_ARGUMENT）
        """
        result = BitStorage._create_with(new_bits_per_entry, self.entry_count, self._spanning)

        # 全エントリを読み直して新しい幅で詰める
        for index in range(self.entry_count):
            result.set(index, self.get(index))

        return result

    def _check_index(self, index: int) -> None:
        if index < 0 or index >= self.entry_count:
            raise SpringNbtError.invalid_argument(
                "添字が範囲外: %s (0..%s)" % (describe(index), describe(self.entry_count - 1)))


def _same_content(storages: List[BitStorage]) -> bool:
    """どの記憶域を読んでも、すべての添字が同じ値になるか"""
    first = storages[0]

    # 2つ目以降を1つ目と比べる
    for other in storages[1:]:
        # 違う値が1つでもあれば、中身が違う
        if any(other.get(index) != first.get(index) for index in range(first.entry_count)):
            return False

    return True


def _check_entry_count(entry_count) -> int:
    """要素数が0〜2147483647の整数か確かめて、intにして返す
    ほかの言語の32bit整数に合わせる

    :raises SpringNbtError: 整数でない場合と、範囲の外の場合（INVALID_ARGUMENT）
    """
    number = to_i32(entry_count, "entry_count")

    # 範囲の上限はto_i32が調べたので、下限だけを確かめる
    if number < 0:
        raise SpringNbtError.invalid_argument("要素数が負: %d" % number)

    return number


def _cannot_allocate(entry_count: int) -> SpringNbtError:
    """記憶域を確保できない場合のエラーを作る"""
    return SpringNbtError.invalid_argument("要素数が大きすぎて確保できない: %d" % entry_count)


def _copy_longs(data: List[int], entry_count: int) -> List[int]:
    """64bit値の並びを写す"""
    try:
        return list(data)
    except MemoryError as error:
        raise _cannot_allocate(entry_count) from error


def _check_bits(bits_per_entry) -> int:
    """ビット幅が1〜31の整数か確かめて、intにして返す

    :raises SpringNbtError: 整数でない場合と、範囲の外の場合（INVALID_ARGUMENT）
    """
    number = to_i32(bits_per_entry, "ビット幅")

    # 範囲の外の幅では添字を詰められない
    if number < 1 or number > _MAX_BITS:
        raise SpringNbtError.invalid_argument("ビット幅が範囲外: %d" % number)

    return number


def _to_signed(value: int) -> int:
    """符号なし64bitを符号付きへ読み替える"""
    if value >= (1 << 63):
        return value - (1 << 64)

    return value
