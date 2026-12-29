"""パレットとビットストレージの組
セクション内のブロック状態やバイオームを格納する

パレットの要素は**生のNbtTagのまま**持つ
こうすると、触っていないブロックについてはMinecraftが書き出したときの
プロパティの並び順まで含めてそのまま書き戻せる

26.3からは、ブロックのパレットに文字列とCompoundが混ざる
Minecraftはこうした異種リストをCompoundのリストとして保存し、Compoundでない要素を``{"": <値>}``で包む
読むときにこの包みを外して持ち、書くときに要素の型を見て包み直す
"""

from __future__ import annotations

from typing import List, Optional, Sequence, Tuple

from .._integers import describe
from ..errors import SpringNbtError
from ..nbt import NbtCompound, NbtList, NbtLongArray, NbtTag, TagType
from .bit_storage import BitStorage, _check_bits, _check_entry_count, _same_content

__all__ = ["PalettedContainer", "ceil_log2"]


def ceil_log2(count: int) -> int:
    """``count``個の値を表すのに必要な最小ビット数
    1なら0
    """
    bits = 0

    # 1を超える分だけシフトして数える
    while (1 << bits) < count:
        bits += 1

    return bits


def _is_list_wrapper(tag: NbtTag) -> bool:
    """異種リストの要素を包むCompoundか
    空のキー1つだけを持つものがそれに当たる（MinecraftのListTagと同じ判定）
    """
    if not isinstance(tag, NbtCompound):
        return False

    return len(tag) == 1 and "" in tag


def _unwrap_list_element(tag: NbtTag) -> NbtTag:
    """異種リストの包みを外す
    包みでなければそのまま返す
    """
    if _is_list_wrapper(tag):
        return tag.get("")

    return tag


def _recover_storage(data: List[int], bits: int, entry_count: int, spanning: bool,
                     palette_length: int) -> BitStorage:
    """長さの合わないdataを読み、本来の幅へ詰め直した記憶域を返す

    長さに合う幅のうち、パレットの長さを表せて、すべての添字がパレットに収まるものを探す
    そのような幅が2つ以上あっても、どれで読んでも中身が同じなら読む

    :raises SpringNbtError: そのような幅が無いか、幅によって中身が変わる場合（MALFORMED_DATA）
    """
    found = []

    # 長さに合う幅を順に試す
    for candidate in BitStorage._widths_for_length(len(data), entry_count, spanning):
        # パレットの添字を表しきれない幅は対象外
        if (1 << candidate) < palette_length:
            continue

        storage = BitStorage._from_longs_with(data, candidate, entry_count, False, spanning)

        # すべての添字がパレットに収まる幅だけを残す
        if all(storage.get(index) < palette_length for index in range(entry_count)):
            found.append(storage)

    # 幅によって中身が変わると値を取り違えうるので、読まない
    if len(found) == 0 or not _same_content(found):
        raise SpringNbtError.malformed(
            "dataの長さ%dに合うビット幅が無いか、幅によって中身が変わる（候補%d個、パレット%d要素）"
            % (len(data), len(found), palette_length))

    return found[0].resize(bits)


def _palette_to_list(entries: Sequence[NbtTag]) -> NbtList:
    """パレットの要素をリストへ詰める

    要素の型がすべて同じならその型のリストにする
    1つでも違えば、Minecraftと同じくCompoundのリストにして、Compoundでない要素と包みに見える要素を包む
    """
    element_type = entries[0].type

    # 先頭と型の違う要素があるか調べる
    for entry in entries:
        # 1つでも違えば、異種リストとしてCompoundのリストにする
        if entry.type != element_type:
            element_type = TagType.COMPOUND
            break

    result = NbtList(element_type)

    # 要素を順にリストへ入れる
    for entry in entries:
        # Compoundのリストでは、Compoundでない要素と包みに見える要素を包む
        if element_type == TagType.COMPOUND and (
                not isinstance(entry, NbtCompound) or _is_list_wrapper(entry)):
            wrapper = NbtCompound()
            wrapper.set("", entry)
            result.append(wrapper)
        else:
            result.append(entry)

    return result


class PalettedContainer:
    """パレット付きのコンテナ"""

    __slots__ = ("_palette", "entry_count", "min_bits", "_storage", "_spanning", "_always_has_data",
                 "_modified")

    def __init__(self, entry_count: int, min_bits: int) -> None:
        """
        :raises SpringNbtError: ``min_bits``が1〜31の整数でない場合と、
            ``entry_count``が0〜2147483647の整数でない場合（INVALID_ARGUMENT）
        """
        min_bits = _check_bits(min_bits)
        # set / fill / compactで中身が変わったか
        self._modified = False
        self._palette: List[NbtTag] = []
        self.entry_count = _check_entry_count(entry_count)
        self.min_bits = min_bits
        self._storage: Optional[BitStorage] = None
        self._spanning = False
        self._always_has_data = False

    @property
    def palette(self) -> Sequence[NbtTag]:
        """パレット
        読み取り専用として扱うこと
        """
        return self._palette

    @property
    def bits_per_entry(self) -> int:
        """現在のビット幅
        パレットが1要素なら0（記憶域を持たない）
        """
        if self._storage is None:
            return 0

        return self._storage.bits_per_entry

    @staticmethod
    def filled(value: NbtTag, entry_count: int, min_bits: int) -> "PalettedContainer":
        """単一の値で埋めたコンテナを作る
        渡したタグは複製して持つので、あとで書き換えても中身は変わらない

        :raises SpringNbtError: ``min_bits``が1〜31の整数でない場合と、
            ``entry_count``が0〜2147483647の整数でない場合（INVALID_ARGUMENT）
        """
        result = PalettedContainer(entry_count, min_bits)
        result._palette.append(value.copy())
        return result

    @staticmethod
    def from_nbt(nbt: NbtCompound, entry_count: int, min_bits: int,
                 lenient_bit_storage: bool = False) -> "PalettedContainer":
        """NBTから読み込む
        パレットの要素は複製して持つので、渡したNBTとは何も共有しない

        :raises SpringNbtError: ``min_bits``が1〜31の整数でない場合と、
            ``entry_count``が0〜2147483647の整数でない場合（INVALID_ARGUMENT）、
            パレットが空、dataの長さが合わない、添字がパレット範囲外のいずれか（MALFORMED_DATA）
        """
        result = PalettedContainer._from_nbt_shared(
            nbt, entry_count, min_bits, lenient_bit_storage)
        result._palette = [entry.copy() for entry in result._palette]
        return result

    @staticmethod
    def _from_nbt_shared(nbt: NbtCompound, entry_count: int, min_bits: int,
                         lenient_bit_storage: bool) -> "PalettedContainer":
        """パレットの要素を複製せずにNBTから読み込む（内部用）
        チャンクは元のNBTを持ち続け、返すときにまとめて複製するので、ここでは複製しない
        """
        min_bits = _check_bits(min_bits)
        # 引数の誤りは、NBTの中身より先に知らせる
        entry_count = _check_entry_count(entry_count)
        palette_tag = nbt.opt_list("palette")

        if palette_tag is None or len(palette_tag) == 0:
            raise SpringNbtError.malformed("palette が無いか空")

        # パレットの要素は生のNbtTagのまま持つ
        # 並び順まで元どおりに書き戻すため
        # 異種リストの包みだけは外しておき、書くときに包み直す
        entries = [_unwrap_list_element(entry) for entry in palette_tag]

        return PalettedContainer._from_parts(
            entries, nbt.opt_long_array("data"), entry_count, min_bits,
            False, False, lenient_bit_storage)

    @staticmethod
    def _from_parts(palette: Sequence[NbtTag], data: Optional[List[int]], entry_count: int,
                    min_bits: int, spanning: bool, always_has_data: bool,
                    lenient_bit_storage: bool) -> "PalettedContainer":
        """パレットとdataから作る（内部用）
        1.13から1.15までの詰め方や、dataが必ず書かれる形式を読むための入口

        :raises SpringNbtError: パレットが空、dataの長さが合わない、添字がパレット範囲外、
            dataが必ず書かれる形式なのにdataが無い、のいずれか
        """
        if len(palette) == 0:
            raise SpringNbtError.malformed("palette が無いか空")

        result = PalettedContainer(entry_count, min_bits)
        result._spanning = spanning
        result._always_has_data = always_has_data
        result._palette.extend(palette)

        if data is None:
            # dataが必ず書かれる形式で無いなら、壊れたデータとして扱う
            # 書き戻しで元に無いdataを作ってしまわないため
            if always_has_data:
                raise SpringNbtError.malformed("dataが必ず書かれる形式なのにdataが無い")

            # パレットが1要素ならdataは無くてよい
            if len(result._palette) != 1:
                raise SpringNbtError.malformed(
                    "palette が %d 要素なのに data が無い" % len(result._palette))

            return result

        bits = max(min_bits, ceil_log2(len(result._palette)))

        # 寛容モードで長さが合わなければ、幅を逆算して本来の幅へ詰め直す
        if lenient_bit_storage \
                and len(data) != BitStorage._long_count_with(bits, entry_count, spanning):
            result._storage = _recover_storage(
                data, bits, entry_count, spanning, len(result._palette))
            return result

        result._storage = BitStorage._from_longs_with(data, bits, entry_count, False, spanning)

        # 取り出した添字がパレットの範囲に収まっているか確かめる
        # エラーを出さずに0番目で代替すると、おかしくなったデータをそうと分からない形で書き戻してしまう
        for index in range(entry_count):
            value = result._storage.get(index)

            if value >= len(result._palette):
                raise SpringNbtError.malformed(
                    "添字 %d の値 %d がパレット（%d 要素）の範囲外"
                    % (index, value, len(result._palette)))

        return result

    def _to_parts(self) -> Tuple[List[NbtTag], Optional[List[int]]]:
        """パレットとdataに分けて返す（内部用）
        パレットの要素は異種リストの包みを掛けないまま返す
        dataは、パレットが1要素なら（``always_has_data``でない限り）None
        """
        entries = list(self._palette)

        # パレットが2要素以上なら、記憶域をそのまま返す
        if self._storage is not None and len(self._palette) > 1:
            return entries, self._storage.to_longs()

        # 1要素でもdataを書く形式なら、記憶域が無くてもゼロで埋めた配列を作る
        if self._always_has_data:
            bits = max(self.min_bits, ceil_log2(len(self._palette)))
            zeroed = BitStorage._create_with(bits, self.entry_count, self._spanning)
            return entries, zeroed.to_longs()

        return entries, None

    def to_nbt(self) -> NbtCompound:
        """NBTへ変換する
        返すNBTは、このコンテナと何も共有しない
        """
        result = self._to_nbt_shared()
        result.set("palette", result.get("palette").copy())
        return result

    def _to_nbt_shared(self) -> NbtCompound:
        """パレットの要素を複製せずにNBTへ変換する（内部用）"""
        result = NbtCompound()

        # パレットの要素は読んだときのまま書き出す
        # 型が混ざっていれば、Minecraftと同じく包んでCompoundのリストにする
        palette_tag = _palette_to_list(self._palette)

        # パレットが1要素ならdataは書かない
        # Minecraftと同じ振る舞い
        if self._storage is not None and len(self._palette) > 1:
            result.set("data", NbtLongArray(self._storage.to_longs()))

        result.set("palette", palette_tag)
        return result

    def get(self, index: int) -> NbtTag:
        """添字の値を取り出す"""
        self._check_index(index)

        # 記憶域が無いということは、全エントリがパレットの0番目
        if self._storage is None:
            return self._palette[0]

        return self._palette[self._storage.get(index)]

    def set(self, index: int, value: NbtTag) -> None:
        """添字の値を書き換える
        パレットに無ければ、渡したタグを複製して追加する
        """
        self._check_index(index)
        palette_length = len(self._palette)
        palette_index = self._index_of(value)

        # 新しい値は、あとで書き換えられても中身が変わらないように複製して持つ
        if palette_index is None:
            palette_index = self._add(value.copy())

        self._put(index, palette_index, palette_length)

    def _set_owned(self, index: int, value: NbtTag) -> None:
        """呼び出し側がこのあと使わないタグを、複製せずに書き込む（内部用）"""
        self._check_index(index)
        palette_length = len(self._palette)
        palette_index = self._index_of(value)

        # 新しい値はそのまま持つ
        if palette_index is None:
            palette_index = self._add(value)

        self._put(index, palette_index, palette_length)

    def _put(self, index: int, palette_index: int, palette_length: int) -> None:
        """確かめ済みの添字に、パレット内の位置を書き込む（内部用）
        ``palette_length``は、値を足す前のパレットの長さ
        """
        # 記憶域が無く、書き込む値も0番目なら何もしなくてよい
        if self._storage is None and palette_index == 0:
            return

        try:
            self._ensure_storage()
        except SpringNbtError:
            # 記憶域を用意できなければ、足した要素を取り除いて元のまま残す
            del self._palette[palette_length:]
            raise

        # 指す添字が変わらなければ、中身は変わらない
        if self._storage.get(index) == palette_index:
            return

        self._storage.set(index, palette_index)
        self._modified = True

    def fill(self, value: NbtTag) -> None:
        """全エントリを1つの値で埋める
        パレットもその1要素だけにする
        パレットに無い値は、渡したタグを複製して持つ
        """
        # パレットがその値1つだけなら、中身は変わらない
        if len(self._palette) != 1 or self._palette[0] != value:
            self._modified = True

        position = self._index_of(value)

        # 持っている値ならその要素を使い続け、新しい値は複製して持つ
        if position is None:
            self._palette = [value.copy()]
        else:
            self._palette = [self._palette[position]]

        self._storage = None

    def compact(self) -> None:
        """どのエントリからも参照されていないパレット要素を取り除き、添字を振り直す

        大量の``set``を行う用途で遅くならないよう、明示的に呼んだときだけ実行する
        """
        if self._storage is None:
            return

        used_entries = [False] * len(self._palette)

        # どのパレット要素が実際に使われているかを数える
        for index in range(self.entry_count):
            used_entries[self._storage.get(index)] = True

        compacted = []
        remap = [-1] * len(self._palette)

        # 使われている要素だけを詰め直し、新しい添字を割り当てる
        for old in range(len(self._palette)):
            if not used_entries[old]:
                continue

            remap[old] = len(compacted)
            compacted.append(self._palette[old])

        if len(compacted) == len(self._palette):
            return

        new_bits = max(self.min_bits, ceil_log2(len(compacted)))
        rebuilt = BitStorage._create_with(new_bits, self.entry_count, self._spanning)

        # 新しい添字へ置き換えながら詰め直す
        for index in range(self.entry_count):
            rebuilt.set(index, remap[self._storage.get(index)])

        self._palette = compacted
        self._modified = True

        if len(compacted) == 1:
            # 1要素になったら記憶域を捨てる
            self._storage = None
        else:
            self._storage = rebuilt

    def _index_of(self, value: NbtTag) -> Optional[int]:
        """パレット内の位置を返す
        無ければNone
        """
        # パレットは高々4096要素なので線形探索で足りる
        for index in range(len(self._palette)):
            # 同じ値の要素があれば、その位置を使う
            if self._palette[index] == value:
                return index

        return None

    def _add(self, value: NbtTag) -> int:
        """パレットの末尾へ足して、その位置を返す"""
        self._palette.append(value)
        return len(self._palette) - 1

    def _ensure_storage(self) -> None:
        """現在のパレット長に合うビット幅の記憶域を用意する"""
        required = max(self.min_bits, ceil_log2(len(self._palette)))

        if self._storage is None:
            # これまで単一値だったので、全エントリが0番目のまま始まる
            self._storage = BitStorage._create_with(required, self.entry_count, self._spanning)
            return

        if self._storage.bits_per_entry >= required:
            return

        # パレットが増えてビット幅が足りなくなったら、全体を詰め直す
        self._storage = self._storage.resize(required)

    def _check_index(self, index: int) -> None:
        if index < 0 or index >= self.entry_count:
            raise SpringNbtError.invalid_argument(
                "添字が範囲外: %s (0..%s)" % (describe(index), describe(self.entry_count - 1)))
