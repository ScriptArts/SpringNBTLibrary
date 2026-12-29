"""NBTのファイル・バイト列・ストリームからの読み書き
"""

from __future__ import annotations

import enum
import gzip
import struct
import zlib
from typing import Optional, List

from .._integers import describe
from ..errors import ErrorCode, SpringNbtError
from . import _inflate, _recursion, mutf8
from .tag import (
    NbtByte,
    NbtByteArray,
    NbtCompound,
    NbtDouble,
    NbtFloat,
    NbtInt,
    NbtIntArray,
    NbtList,
    NbtLong,
    NbtLongArray,
    NbtShort,
    NbtString,
    NbtTag,
    TagType,
)

__all__ = [
    "NbtFormat",
    "Compression",
    "NamedTag",
    "NbtReadOptions",
    "NbtReadResult",
    "NbtWriteOptions",
    "read_file",
    "read_bytes",
    "read_bytes_at",
    "read_bytes_all",
    "read_stream",
    "write_file",
    "write_bytes",
    "write_stream",
    "detect_compression",
]


class NbtFormat(enum.Enum):
    """NBTのルートタグの並び方"""

    #: ファイル形式
    #: ルートは「タグID + 名前長 + 名前 + ペイロード」の順
    JAVA = "java"

    #: ネットワーク形式 (1.20.2以降)
    #: ルートに名前が付かない
    NETWORK = "network"


class NbtReadResult:
    """位置を指定した読み込みの結果

    読んだタグと、その直後の位置を持つ
    続けて読むときはendを次の開始位置として渡す
    """

    __slots__ = ("tag", "end")

    def __init__(self, tag: "NamedTag", end: int) -> None:
        #: 読んだタグ
        self.tag = tag
        #: 読み終わった直後の位置
        self.end = end

    def __repr__(self) -> str:
        return "NbtReadResult(%r, %d)" % (self.tag, self.end)


class Compression(enum.Enum):
    """圧縮方式"""

    NONE = "none"
    GZIP = "gzip"
    ZLIB = "zlib"

    #: 先頭バイトから自動判定する
    #: 読み込み時のみ指定できる
    AUTO = "auto"


class NamedTag:
    """ルート名とルートタグの組"""

    __slots__ = ("name", "tag")

    def __init__(self, name: str, tag: NbtCompound) -> None:
        self.name = name
        self.tag = tag

    def __repr__(self) -> str:
        return "NamedTag(%r, %r)" % (self.name, self.tag)


class NbtReadOptions:
    """NBT読み込みのオプション"""

    def __init__(self, fmt: NbtFormat = NbtFormat.JAVA,
                 compression: Compression = Compression.AUTO,
                 max_depth: int = _recursion.DEFAULT_MAX_DEPTH,
                 max_decompressed_size: int = -1) -> None:
        #: ルートタグの並び方
        self.format = fmt
        #: 圧縮方式
        #: 既定は自動判定
        self.compression = compression
        #: ネストの深さ上限
        self.max_depth = max_depth
        #: 展開後の総バイト数の上限
        #: 圧縮されたデータを展開するときだけ調べる
        #: 負値なら無制限
        self.max_decompressed_size = max_decompressed_size


class NbtWriteOptions:
    """NBT書き込みのオプション"""

    def __init__(self, fmt: NbtFormat = NbtFormat.JAVA,
                 compression: Compression = Compression.GZIP,
                 max_depth: int = _recursion.DEFAULT_MAX_DEPTH) -> None:
        #: ルートタグの並び方
        self.format = fmt
        #: 圧縮方式
        #: 既定はGZip
        self.compression = compression
        #: ネストの深さ上限
        #: これより深いデータは書き出さない
        self.max_depth = max_depth

    @staticmethod
    def uncompressed() -> "NbtWriteOptions":
        """無圧縮で書き出すオプションを作る"""
        return NbtWriteOptions(compression=Compression.NONE)


_DEFAULT_READ = NbtReadOptions()
_DEFAULT_WRITE = NbtWriteOptions()



# ---------------------------------------------------------------------------
# 読み込み
# ---------------------------------------------------------------------------


class _Reader:
    """展開済みのバイト列からNBTを読み出す

    入力全体をあらかじめメモリに持つ設計にしている
    「宣言された長さが残り入力長を超えていないか」を確保前に検査できるようにするため
    """

    def __init__(self, data: bytes, max_depth: int, start: int = 0) -> None:
        self._data = data
        self._max_depth = max_depth
        self._position = start

    @property
    def _remaining(self) -> int:
        return len(self._data) - self._position

    @property
    def position(self) -> int:
        """次に読む位置"""
        return self._position

    @property
    def has_more(self) -> bool:
        """まだ読んでいないバイトが残っているか"""
        return self._remaining > 0

    def read_root(self, fmt: NbtFormat) -> NamedTag:
        """ルートタグを読み、末尾に余りが無いことを確かめる"""
        tag = self.read_root_tag(fmt)

        # 末尾に余分なバイトが残っていたら、読み違えている可能性が高い
        if self._remaining != 0:
            raise SpringNbtError.malformed(
                "ルートタグの後に %d バイトの余分な入力がある" % self._remaining)

        return tag

    def read_root_tag(self, fmt: NbtFormat) -> NamedTag:
        """ルートタグを1つ読む
        形式によって名前の有無が変わる
        末尾の余りは見ない
        """
        tag_type = TagType.from_id(self._read_byte())

        # Java版のファイル形式でもネットワーク形式でも、ルートは必ずTAG_Compound
        if tag_type != TagType.COMPOUND:
            raise SpringNbtError.malformed(
                "ルートタグは compound でなければならないが %s だった" % tag_type.as_string())

        if fmt == NbtFormat.JAVA:
            # ファイル形式のルートには名前が付く（通常は空文字列）
            name = _require_utf8_representable(self._read_string(), "ルート名")
        else:
            # ネットワーク形式 (1.20.2+) のルートに名前は無い
            name = ""

        root = self._read_compound_payload(1)
        return NamedTag(name, root)

    def _read_payload(self, tag_type: TagType, depth: int) -> NbtTag:
        # 深さ上限は型を問わず、ペイロードを読む前に検査する
        if depth > self._max_depth:
            raise SpringNbtError.limit_exceeded("ネストが深すぎる (上限 %s)" % describe(self._max_depth))

        if tag_type == TagType.BYTE:
            return NbtByte(struct.unpack(">b", self._take(1))[0])

        if tag_type == TagType.SHORT:
            return NbtShort(struct.unpack(">h", self._take(2))[0])

        if tag_type == TagType.INT:
            return NbtInt(struct.unpack(">i", self._take(4))[0])

        if tag_type == TagType.LONG:
            return NbtLong(struct.unpack(">q", self._take(8))[0])

        if tag_type == TagType.FLOAT:
            # NaNのビットパターンを保つため、読んだビットをそのまま渡す
            return NbtFloat._from_bits(self._take(4))

        if tag_type == TagType.DOUBLE:
            return NbtDouble(struct.unpack(">d", self._take(8))[0])

        if tag_type == TagType.BYTE_ARRAY:
            return NbtByteArray(self._read_number_array(1, ">b"))

        if tag_type == TagType.STRING:
            return NbtString(self._read_string())

        if tag_type == TagType.LIST:
            return self._read_list_payload(depth)

        if tag_type == TagType.COMPOUND:
            return self._read_compound_payload(depth)

        if tag_type == TagType.INT_ARRAY:
            return NbtIntArray(self._read_number_array(4, ">i"))

        if tag_type == TagType.LONG_ARRAY:
            return NbtLongArray(self._read_number_array(8, ">q"))

        raise SpringNbtError.malformed("TAG_End のペイロードを読もうとした")

    def _read_compound_payload(self, depth: int) -> NbtCompound:
        compound = NbtCompound()

        # TAG_Endが現れるまで名前付きタグを読み続ける
        while True:
            tag_type = TagType.from_id(self._read_byte())

            if tag_type == TagType.END:
                return compound

            name = _require_utf8_representable(self._read_string(), "Compound のキー")
            compound.set(name, self._read_payload(tag_type, depth + 1))

    def _read_list_payload(self, depth: int) -> NbtList:
        element_type = TagType.from_id(self._read_byte())
        count = self._read_length()

        if element_type == TagType.END:
            # 要素型Endのリストは空でなければならない
            if count != 0:
                raise SpringNbtError.malformed("要素型 End のリストに %d 個の要素が宣言されている" % count)

            return NbtList(TagType.END)

        # 1要素の最小バイト数から、宣言された個数が入力に収まるかを先に検査する
        self._ensure_available(count * _minimum_payload_size(element_type))

        elements = []

        # 宣言された個数だけペイロードを読む
        for _ in range(count):
            elements.append(self._read_payload(element_type, depth + 1))

        return NbtList(element_type, elements)

    def _read_number_array(self, element_size: int, fmt: str):
        count = self._read_length()
        self._ensure_available(count * element_size)

        values = []

        # 要素サイズごとに切り出して読む
        for index in range(count):
            offset = self._position + (index * element_size)
            values.append(struct.unpack(fmt, self._data[offset:offset + element_size])[0])

        self._position += count * element_size
        return values

    def _read_string(self) -> str:
        length = struct.unpack(">H", self._take(2))[0]
        self._ensure_available(length)
        text = mutf8.decode(self._data[self._position:self._position + length])
        self._position += length
        return text

    def _read_length(self) -> int:
        length = struct.unpack(">i", self._take(4))[0]

        # 長さはi32だが、負値は仕様上ありえない
        if length < 0:
            raise SpringNbtError.malformed("長さが負値: %d" % length)

        return length

    def _read_byte(self) -> int:
        self._ensure_available(1)
        value = self._data[self._position]
        self._position += 1
        return value

    def _take(self, count: int) -> bytes:
        self._ensure_available(count)
        chunk = self._data[self._position:self._position + count]
        self._position += count
        return chunk

    def _ensure_available(self, required: int) -> None:
        """残り入力が必要バイト数を満たすか検査する
        メモリを確保する前に呼ぶ
        """
        if required > self._remaining:
            raise SpringNbtError.malformed(
                "入力が足りない: %d バイト必要だが残り %d バイト" % (required, self._remaining))


def _require_utf8_representable(text: str, role: str) -> str:
    """キーやルート名として使える文字列か検査する

    値と違い、キーには孤立サロゲートを許さない
    Minecraftが書き出すキーはASCIIの識別子のみで、
    孤立サロゲートが現れるのはデータ破損を意味する
    """
    # 対にならないサロゲートが含まれていないか調べる
    index = 0
    # コード単位を1つずつ見て、サロゲート対をまとめる
    while index < len(text):
        code = ord(text[index])

        # 上位サロゲートは、対になる下位サロゲートとまとめて1文字を成す
        if 0xD800 <= code <= 0xDBFF:
            # 対が揃っていれば2コード単位を消費する
            # 揃わなければ孤立サロゲート
            if index + 1 < len(text) and 0xDC00 <= ord(text[index + 1]) <= 0xDFFF:
                index += 2
                continue

            raise SpringNbtError.malformed("%sが UTF-8 に写せない（孤立サロゲートを含む）" % role)

        if 0xDC00 <= code <= 0xDFFF:
            raise SpringNbtError.malformed("%sが UTF-8 に写せない（孤立サロゲートを含む）" % role)

        index += 1

    return text


def _minimum_payload_size(tag_type: TagType) -> int:
    """その型のペイロードが最低何バイトになるかを返す
    長さの先行検証に使う
    """
    return _MINIMUM_PAYLOAD_SIZE.get(tag_type, 1)


_MINIMUM_PAYLOAD_SIZE = {
    TagType.BYTE: 1,
    TagType.SHORT: 2,
    TagType.INT: 4,
    TagType.FLOAT: 4,
    TagType.LONG: 8,
    TagType.DOUBLE: 8,
    # 長さフィールドの4バイトは必ずある
    TagType.BYTE_ARRAY: 4,
    TagType.INT_ARRAY: 4,
    TagType.LONG_ARRAY: 4,
    # 長さフィールドの2バイトは必ずある
    TagType.STRING: 2,
    # 要素型1バイト + 個数4バイト
    TagType.LIST: 5,
    # 終端のTAG_End 1バイトは必ずある
    TagType.COMPOUND: 1,
}


# ---------------------------------------------------------------------------
# 書き込み
# ---------------------------------------------------------------------------


class _Writer:
    """NBTを展開済みのバイト列へ書き出す

    出力は一意でなければならない（ラウンドトリップ検証が成立するため）
    Compoundは挿入順のまま、浮動小数点はビットパターンのまま書き出す
    """

    def __init__(self, max_depth: int) -> None:
        self._buffer = bytearray()
        self._max_depth = max_depth

    def write_root(self, named: NamedTag, fmt: NbtFormat) -> bytes:
        """ルートタグを1つ書き出す
        形式によって名前の有無が変わる
        """
        self._buffer.append(TagType.COMPOUND.value)

        if fmt == NbtFormat.JAVA:
            # ファイル形式のルートには名前が付く
            self._write_string(named.name)

        self._write_compound_payload(named.tag, 1)
        return bytes(self._buffer)

    def _write_payload(self, tag: NbtTag, depth: int) -> None:
        # 読み込みと同じ数え方で、深さの上限を超えるタグは書き出さない
        if depth > self._max_depth:
            raise SpringNbtError.limit_exceeded("ネストが深すぎる (上限 %s)" % describe(self._max_depth))

        # タグの型ごとに、決まったバイト表現で書き出す
        if isinstance(tag, NbtByte):
            self._buffer += struct.pack(">b", tag.value)
        elif isinstance(tag, NbtShort):
            self._buffer += struct.pack(">h", tag.value)
        elif isinstance(tag, NbtInt):
            self._buffer += struct.pack(">i", tag.value)
        elif isinstance(tag, NbtLong):
            self._buffer += struct.pack(">q", tag.value)
        elif isinstance(tag, NbtFloat):
            # NaNや-0.0を保つため、値ではなくビットパターンを書く
            self._buffer += tag._to_bits()
        elif isinstance(tag, NbtDouble):
            self._buffer += struct.pack(">d", tag.value)
        elif isinstance(tag, NbtByteArray):
            self._write_number_array(tag._checked_values(), "b")
        elif isinstance(tag, NbtString):
            self._write_string(tag.value)
        elif isinstance(tag, NbtList):
            self._write_list_payload(tag, depth)
        elif isinstance(tag, NbtCompound):
            self._write_compound_payload(tag, depth)
        elif isinstance(tag, NbtIntArray):
            self._write_number_array(tag._checked_values(), "i")
        elif isinstance(tag, NbtLongArray):
            self._write_number_array(tag._checked_values(), "q")
        else:
            raise SpringNbtError.malformed("書き出せないタグ: %s" % tag.type.as_string())

    def _write_compound_payload(self, compound: NbtCompound, depth: int) -> None:
        # 挿入順のまま「タグID + 名前 + ペイロード」を並べる
        for key, value in compound.items():
            self._buffer.append(value.type.value)
            self._write_string(key)
            self._write_payload(value, depth + 1)

        self._buffer.append(TagType.END.value)

    def _write_list_payload(self, tag: NbtList, depth: int) -> None:
        self._buffer.append(tag.element_type.value)
        self._buffer += struct.pack(">i", len(tag))

        # 要素型は共通なので、ペイロードだけを並べる
        for item in tag:
            self._write_payload(item, depth + 1)

    def _write_number_array(self, values, code: str) -> None:
        self._buffer += struct.pack(">i", len(values))

        # 要素をまとめて同じ書式で並べる
        self._buffer += struct.pack(">%d%s" % (len(values), code), *values)

    def _write_string(self, text: str) -> None:
        encoded = mutf8.encode(text)

        # 長さフィールドはu16
        # キー名は素のstrなのでここでも検査する
        if len(encoded) > mutf8.MAX_BYTE_LENGTH:
            raise SpringNbtError.invalid_argument(
                "文字列が長すぎる: MUTF-8 で %d バイト (上限 %d)"
                % (len(encoded), mutf8.MAX_BYTE_LENGTH))

        self._buffer += struct.pack(">H", len(encoded))
        self._buffer += encoded


# ---------------------------------------------------------------------------
# 圧縮
# ---------------------------------------------------------------------------


def detect_compression(data: bytes) -> Compression:
    """先頭バイトから圧縮方式を判定する

    :raises SpringNbtError: どの方式とも判定できない場合
    """
    if len(data) == 0:
        raise SpringNbtError.malformed("入力が空で圧縮方式を判定できない")

    # GZipは必ず1F 8Bで始まる
    if len(data) >= 2 and data[0] == 0x1F and data[1] == 0x8B:
        return Compression.GZIP

    if len(data) >= 2:
        # zlibヘッダは「圧縮法が8 (deflate)」かつ「先頭2バイトが31の倍数」
        is_deflate = (data[0] & 0x0F) == 0x08
        header = (data[0] << 8) | data[1]

        if is_deflate and header % 31 == 0:
            return Compression.ZLIB

    # 無圧縮なら先頭はTAG_CompoundのタグID
    if data[0] == TagType.COMPOUND.value:
        return Compression.NONE

    raise SpringNbtError.malformed("圧縮方式を判定できない (先頭バイト 0x%02X)" % data[0])


def _decompress(data: bytes, options: NbtReadOptions) -> bytes:
    # AUTOなら先頭バイトから圧縮方式を見分ける
    if options.compression == Compression.AUTO:
        method = detect_compression(data)
    else:
        method = options.compression

    # 無圧縮の入力はそのまま使う
    # 展開後のサイズ上限は圧縮されたデータにだけ当てる
    if method == Compression.NONE:
        return data

    # 方式ごとに、上限を調べながら展開する
    if method == Compression.GZIP:
        return _inflate.gunzip(data, options.max_decompressed_size)

    if method == Compression.ZLIB:
        return _inflate.unzlib(data, options.max_decompressed_size)

    raise SpringNbtError.invalid_argument("展開できない圧縮方式: %s" % method)


def _compress(plain: bytes, method: Compression) -> bytes:
    if method == Compression.NONE:
        return plain

    if method == Compression.GZIP:
        # mtimeを0に固定して、同じ入力から同じバイト列が出るようにする
        return gzip.compress(plain, mtime=0)

    if method == Compression.ZLIB:
        return zlib.compress(plain, 6)

    raise SpringNbtError.invalid_argument("圧縮できない方式: %s" % method)


# ---------------------------------------------------------------------------
# 公開API
# ---------------------------------------------------------------------------


def read_bytes(data: bytes, options: Optional[NbtReadOptions] = None) -> NamedTag:
    """バイト列からNBTを読む"""
    if options is None:
        effective = _DEFAULT_READ
    else:
        effective = options

    reader = _Reader(_decompress(data, effective), effective.max_depth)

    # Pythonは既定の再帰上限が仕様の深さ上限に届かないため、ここで引き上げる
    with _recursion.guard(effective.max_depth, "ネストが深すぎて読み込めない"):
        return reader.read_root(effective.format)


def read_bytes_at(data: bytes, offset: int,
                  options: Optional[NbtReadOptions] = None) -> "NbtReadResult":
    """バイト列の指定した位置からNBTを1つ読む

    複数のNBTが連なっているデータを、先頭から順に読み進めるために使う
    戻り値のendが次の開始位置になる

    位置は渡したバイト列そのものを指すので、圧縮されたデータは扱えない

    :raises SpringNbtError: 読み込みに失敗した場合
    """
    effective = _effective_read_options(options)
    _require_plain_input(effective)

    if offset < 0 or offset > len(data):
        raise SpringNbtError.invalid_argument(
            "読み始める位置が範囲外: %s (長さ %d)" % (describe(offset), len(data)))

    reader = _Reader(data, effective.max_depth, offset)

    # Pythonは既定の再帰上限が仕様の深さ上限に届かないため、ここで引き上げる
    with _recursion.guard(effective.max_depth, "ネストが深すぎて読み込めない"):
        tag = reader.read_root_tag(effective.format)

    return NbtReadResult(tag, reader.position)


def read_bytes_all(data: bytes,
                   options: Optional[NbtReadOptions] = None) -> List[NamedTag]:
    """バイト列に連なっているNBTをすべて読む

    入力を使い切るまで読み続ける
    空のバイト列なら空の一覧を返す

    圧縮は入力全体に1回かかっているものとして扱う

    :raises SpringNbtError: 読み込みに失敗した場合
    """
    effective = _effective_read_options(options)
    tags: List[NamedTag] = []

    # 空の入力は「0個」であってエラーではない
    if len(data) == 0:
        return tags

    reader = _Reader(_decompress(data, effective), effective.max_depth)

    # Pythonは既定の再帰上限が仕様の深さ上限に届かないため、ここで引き上げる
    with _recursion.guard(effective.max_depth, "ネストが深すぎて読み込めない"):
        # 入力を使い切るまでルートタグを読み続ける
        while reader.has_more:
            tags.append(reader.read_root_tag(effective.format))

    return tags


def _effective_read_options(options: Optional[NbtReadOptions]) -> NbtReadOptions:
    """省略されたオプションを既定で埋める"""
    if options is None:
        return _DEFAULT_READ

    return options


def _require_plain_input(options: NbtReadOptions) -> None:
    """位置を指定する読み込みは、展開済みのバイト列だけを扱う"""
    if options.compression in (Compression.GZIP, Compression.ZLIB):
        raise SpringNbtError.invalid_argument(
            "位置を指定した読み込みでは圧縮を扱えない。展開してから渡すこと")


def read_file(path: str, options: Optional[NbtReadOptions] = None) -> NamedTag:
    """ファイルからNBTを読む"""
    try:
        with open(path, "rb") as handle:
            data = handle.read()
    except (OSError, ValueError) as error:
        # NULや孤立サロゲートを含むなど、ファイル名にできないパスはValueErrorになる
        raise SpringNbtError(ErrorCode.IO, "ファイルを読めない: %r" % (path,)) from error

    return read_bytes(data, options)


def read_stream(stream, options: Optional[NbtReadOptions] = None) -> NamedTag:
    """ストリームからNBTを読む
    ストリームは最後まで読み切る
    """
    try:
        data = stream.read()
    except OSError as error:
        raise SpringNbtError(ErrorCode.IO, "ストリームを読めない") from error

    return read_bytes(data, options)


def write_bytes(named: NamedTag, options: Optional[NbtWriteOptions] = None) -> bytes:
    """NBTをバイト列へ書き出す"""
    if options is None:
        effective = _DEFAULT_WRITE
    else:
        effective = options

    # 書き込み時にAutoは決められない
    if effective.compression == Compression.AUTO:
        raise SpringNbtError.invalid_argument("書き込みで Compression.AUTO は指定できない")

    writer = _Writer(effective.max_depth)

    # 書き出しも同じ深さだけ再帰するため、読み込みと同じ余白を確保する
    with _recursion.guard(effective.max_depth, "ネストが深すぎて書き出せない"):
        plain = writer.write_root(named, effective.format)

    return _compress(plain, effective.compression)


def write_file(path: str, named: NamedTag, options: Optional[NbtWriteOptions] = None) -> None:
    """NBTをファイルへ書き出す"""
    data = write_bytes(named, options)

    try:
        with open(path, "wb") as handle:
            handle.write(data)
    except (OSError, ValueError) as error:
        # NULや孤立サロゲートを含むなど、ファイル名にできないパスはValueErrorになる
        raise SpringNbtError(ErrorCode.IO, "ファイルへ書けない: %r" % (path,)) from error


def write_stream(stream, named: NamedTag, options: Optional[NbtWriteOptions] = None) -> None:
    """NBTをストリームへ書き出す"""
    data = write_bytes(named, options)

    try:
        stream.write(data)
    except OSError as error:
        raise SpringNbtError(ErrorCode.IO, "ストリームへ書けない") from error
