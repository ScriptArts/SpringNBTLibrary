"""圧縮データの展開、書き出しの深さ、タグの扱いの単体テスト

他言語版と同じ検証項目を持つ
共通テストベクタによる言語間比較はspec/run-conformance.shが担当し、
ここではAPIの振る舞いを直接確かめる
"""

from __future__ import annotations

import gzip
import struct
import sys
import threading
import tracemalloc
import zlib

import pytest

from spring_nbt_library import ErrorCode, SpringNbtError
from spring_nbt_library.anvil import ChunkCompression, RawChunk, RegionFile, RegionFileMode
from spring_nbt_library.nbt import (
    Compression,
    NamedTag,
    NbtByteArray,
    NbtCompound,
    NbtInt,
    NbtIntArray,
    NbtList,
    NbtLongArray,
    NbtReadOptions,
    NbtString,
    NbtWriteOptions,
    TagType,
    read_bytes,
    read_bytes_all,
    snbt,
    write_bytes,
)
from spring_nbt_library.nbt import _recursion


def document() -> bytes:
    """名前hello worldのCompoundに、name=Bananramaだけを持つ無圧縮のNBT"""
    return (b"\x0a\x00\x0bhello world"
            + b"\x08\x00\x04name\x00\x09Bananrama"
            + b"\x00")


def gz(data: bytes) -> bytes:
    return gzip.compress(data, mtime=0)


def zl(data: bytes) -> bytes:
    return zlib.compress(data)


def flipped(data: bytes, position: int) -> bytes:
    """指定した位置の1ビットを反転する"""
    result = bytearray(data)
    result[position] ^= 0x01
    return bytes(result)


def expect(code: ErrorCode, function) -> None:
    with pytest.raises(SpringNbtError) as info:
        function()

    assert info.value.code == code


def uncompressed_write() -> NbtWriteOptions:
    return NbtWriteOptions(compression=Compression.NONE)


def name_of(named: NamedTag) -> str:
    return named.tag.get_string("name")


# ---------------------------------------------------------------------------
# 圧縮データの展開
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("compress", [gz, zl])
def test_truncated_compressed_data_is_malformed(compress):
    data = compress(document())

    # どこで切れても、壊れたデータとして扱う
    for length in range(1, len(data)):
        expect(ErrorCode.MALFORMED_DATA, lambda: read_bytes(data[:length]))
        expect(ErrorCode.MALFORMED_DATA, lambda: read_bytes_all(data[:length]))


def test_checksum_mismatch_is_malformed():
    gzipped = gz(document())
    zlibbed = zl(document())

    # CRC32、展開後の長さ、Adler-32のどれが合わなくても弾く
    broken = [
        flipped(gzipped, len(gzipped) - 8),
        flipped(gzipped, len(gzipped) - 1),
        flipped(zlibbed, len(zlibbed) - 1),
    ]

    for data in broken:
        expect(ErrorCode.MALFORMED_DATA, lambda: read_bytes(data))
        expect(ErrorCode.MALFORMED_DATA, lambda: read_bytes_all(data))


def test_broken_header_and_preset_dictionary_are_malformed():
    gzipped = gz(document())
    zlibbed = zl(document())
    compressor = zlib.compressobj(zdict=b"Bananrama")
    broken = [
        # 予約されたフラグ
        gzipped[:3] + bytes([0x20]) + gzipped[4:],
        # deflate以外の圧縮法
        gzipped[:2] + bytes([0x07]) + gzipped[3:],
        # ヘッダーのCRCが合わない
        bytes.fromhex("1f8b0802000000000000ffff") + gzipped[10:],
        # 辞書を使うzlib
        compressor.compress(document()) + compressor.flush(),
        bytes.fromhex("782000000001") + zlibbed[2:],
        bytes.fromhex("78bb00000001") + zlibbed[2:],
    ]

    for data in broken:
        expect(ErrorCode.MALFORMED_DATA, lambda: read_bytes(data))
        expect(ErrorCode.MALFORMED_DATA, lambda: read_bytes_all(data))


def test_distance_before_the_output_is_malformed():
    # 出力は空のCompoundになるが、2バイト目より後を出力より前の位置から写している
    expect(ErrorCode.MALFORMED_DATA,
           lambda: read_bytes(bytes.fromhex("789ce3026200002c000b")))
    expect(ErrorCode.MALFORMED_DATA,
           lambda: read_bytes(bytes.fromhex("1f8b08000000000000ffe3026200783ff94e04000000")))


def test_stream_without_the_final_block_is_malformed():
    # 末尾はチェックサムと一致するが、最後の印が付いたブロックが無い
    block = bytes.fromhex("002b00d4ff0a0000070001620000001f0000000000000000000000000000000000000000000000000000000000000000")
    expect(ErrorCode.MALFORMED_DATA,
           lambda: read_bytes(b"\x78\x01" + block + bytes.fromhex("15400094")))
    expect(ErrorCode.MALFORMED_DATA, lambda: read_bytes(
        bytes.fromhex("1f8b08000000000000ff") + block + bytes.fromhex("6b608d2c2b000000")))


def gzip_with_optional_fields(data: bytes) -> bytes:
    """追加フィールド、ファイル名、コメント、ヘッダーのCRCをすべて持つgzipを作る"""
    header = bytearray(bytes.fromhex("1f8b081e0000000000ff"))
    header += struct.pack("<H", 4) + b"AB\x00\x00"
    header += b"name\x00comment\x00"
    header += struct.pack("<H", zlib.crc32(bytes(header)) & 0xFFFF)
    compressor = zlib.compressobj(wbits=-15)
    body = compressor.compress(data) + compressor.flush()

    return bytes(header) + body + struct.pack("<II", zlib.crc32(data), len(data))


def test_gzip_header_with_optional_fields_is_read():
    data = gzip_with_optional_fields(document())

    assert name_of(read_bytes(data)) == "Bananrama"


def test_gzip_members_are_concatenated():
    doc = document()

    # 1つの文書を分けて圧縮してつないでも読める
    assert name_of(read_bytes(gz(doc[:7]) + gz(doc[7:]))) == "Bananrama"
    assert name_of(read_bytes(gz(doc[:3]) + gz(b"") + gz(doc[3:]))) == "Bananrama"

    # 文書2つをつないだものは、2つの文書として読む
    twice = gz(doc) + gz(doc)
    expect(ErrorCode.MALFORMED_DATA, lambda: read_bytes(twice))
    assert len(read_bytes_all(twice)) == 2


def test_broken_following_gzip_member_is_malformed():
    first = gz(document())
    second = gz(document())
    tails = [
        second[:10],
        second[:-1],
        bytes.fromhex("1f8b0858585858585858"),
        flipped(second, len(second) - 8),
    ]

    # 次のメンバーに見えるバイト列が読めなければ弾く
    for tail in tails:
        expect(ErrorCode.MALFORMED_DATA, lambda: read_bytes(first + tail))
        expect(ErrorCode.MALFORMED_DATA, lambda: read_bytes_all(first + tail))


def test_extra_bytes_after_compressed_data_are_ignored():
    gzipped = gz(document())
    zlibbed = zl(document())
    gzip_tails = [
        b"junk",
        bytes.fromhex("1f8b58585858"),
        # 次のメンバーに見えても、10バイトに満たなければ読まない
        bytes.fromhex("1f8b08000000000000"),
        bytes.fromhex("1f8b07") + bytes(20),
        bytes(32),
        document(),
    ]

    for tail in gzip_tails:
        assert name_of(read_bytes(gzipped + tail)) == "Bananrama"
        assert len(read_bytes_all(gzipped + tail)) == 1

    # zlibの後ろは、何が続いても読まない
    for tail in [b"junk", bytes(32), gzipped, zlibbed, document()]:
        assert name_of(read_bytes(zlibbed + tail)) == "Bananrama"
        assert len(read_bytes_all(zlibbed + tail)) == 1


@pytest.mark.parametrize("compress", [gz, zl])
def test_max_decompressed_size_is_checked_while_decompressing(compress):
    doc = document()
    data = compress(doc)

    read_bytes(data, NbtReadOptions(max_decompressed_size=len(doc)))
    expect(ErrorCode.LIMIT_EXCEEDED,
           lambda: read_bytes(data, NbtReadOptions(max_decompressed_size=len(doc) - 1)))

    # 上限を超えたところで打ち切るので、その後ろが欠けていてもLIMIT_EXCEEDEDになる
    zeros = compress(bytes(1 << 20))
    expect(ErrorCode.LIMIT_EXCEEDED,
           lambda: read_bytes(zeros[:len(zeros) // 2], NbtReadOptions(max_decompressed_size=1000)))


def test_max_decompressed_size_counts_every_gzip_member():
    doc = document()
    data = gz(doc[:7]) + gz(doc[7:])

    read_bytes(data, NbtReadOptions(max_decompressed_size=len(doc)))
    expect(ErrorCode.LIMIT_EXCEEDED,
           lambda: read_bytes(data, NbtReadOptions(max_decompressed_size=len(doc) - 1)))


def broken_after_the_output(data: bytes):
    """文書を出力し切ったところより後ろが壊れている圧縮データを作る"""
    # 無圧縮ブロックで文書を出力し、その後に種類が不正なブロックを置く
    body = b"\x00" + struct.pack("<HH", len(data), len(data) ^ 0xFFFF) + data + b"\x07"
    gzipped = gz(data)
    zlibbed = zl(data)

    return [
        b"\x78\x01" + body,
        bytes.fromhex("1f8b08000000000000ff") + body,
        flipped(gzipped, len(gzipped) - 8),
        flipped(zlibbed, len(zlibbed) - 1),
    ]


def test_corruption_after_the_limit_is_limit_exceeded():
    doc = document()

    # 上限を超えた時点で打ち切るので、その後ろの壊れは調べない
    for data in broken_after_the_output(doc):
        for size in (0, 10, len(doc) - 1):
            expect(ErrorCode.LIMIT_EXCEEDED,
                   lambda: read_bytes(data, NbtReadOptions(max_decompressed_size=size)))

        for size in (-1, len(doc), len(doc) + 1):
            expect(ErrorCode.MALFORMED_DATA,
                   lambda: read_bytes(data, NbtReadOptions(max_decompressed_size=size)))


@pytest.mark.parametrize("compress", [gz, zl])
def test_max_decompressed_size_that_is_not_an_integer_is_accepted(compress):
    doc = document()
    data = compress(doc)

    read_bytes(data, NbtReadOptions(max_decompressed_size=len(doc) + 0.5))
    read_bytes(data, NbtReadOptions(max_decompressed_size=float("inf")))
    expect(ErrorCode.LIMIT_EXCEEDED,
           lambda: read_bytes(data, NbtReadOptions(max_decompressed_size=len(doc) - 0.5)))


@pytest.mark.parametrize("compress", [gz, zl])
def test_max_decompressed_size_does_not_expand_the_whole_input(compress):
    data = compress(bytes(64 << 20))

    tracemalloc.start()

    try:
        expect(ErrorCode.LIMIT_EXCEEDED,
               lambda: read_bytes(data, NbtReadOptions(max_decompressed_size=1 << 20)))
        _, peak = tracemalloc.get_traced_memory()
    finally:
        tracemalloc.stop()

    # 64MiBを全部展開していれば、この値を大きく超える
    assert peak < 8 << 20


def test_largest_max_decompressed_size_is_accepted():
    doc = document()
    options = NbtReadOptions(max_decompressed_size=2 ** 63 - 1)

    for data in (gz(doc), zl(doc), gz(doc[:7]) + gz(doc[7:])):
        assert name_of(read_bytes(data, options)) == "Bananrama"


def test_gzip_with_many_members_is_read():
    # 空のメンバーが多数続いても、前の文書はそのまま読める
    data = gz(document()) + gz(b"") * 20000

    assert name_of(read_bytes(data)) == "Bananrama"


def test_max_decompressed_size_is_not_applied_to_uncompressed_input():
    doc = document()

    for size in (0, 10):
        read_bytes(doc, NbtReadOptions(max_decompressed_size=size))
        read_bytes(doc, NbtReadOptions(compression=Compression.NONE, max_decompressed_size=size))
        assert len(read_bytes_all(doc + doc, NbtReadOptions(max_decompressed_size=size))) == 2


def test_repeated_zlib_writes_give_the_same_bytes():
    named = read_bytes(document())
    options = NbtWriteOptions(compression=Compression.ZLIB)
    first = write_bytes(named, options)

    for _ in range(200):
        assert write_bytes(named, options) == first


@pytest.mark.parametrize("compression,compress,trailer", [
    (ChunkCompression.GZIP, gz, 8),
    (ChunkCompression.ZLIB, zl, 4),
])
def test_chunk_with_missing_trailer_is_malformed(tmp_path, compression, compress, trailer):
    data = compress(document())

    with RegionFile.open(str(tmp_path / "r.0.0.mca"), RegionFileMode.READ_WRITE) as region:
        for cut in (1, trailer, len(data) // 2):
            region.write_chunk_raw(0, 0, RawChunk(compression, data[:-cut]))
            expect(ErrorCode.MALFORMED_DATA, lambda: region.read_chunk(0, 0))


def test_chunk_decompression_follows_the_same_rules_as_nbt(tmp_path):
    doc = document()
    compressor = zlib.compressobj(zdict=b"Bananrama")
    dictionary = compressor.compress(doc) + compressor.flush()
    readable = [
        RawChunk(ChunkCompression.GZIP, gz(doc[:7]) + gz(doc[7:])),
        RawChunk(ChunkCompression.GZIP, gz(doc) + b"junk"),
        RawChunk(ChunkCompression.ZLIB, zl(doc) + b"junk"),
    ]
    broken = [
        RawChunk(ChunkCompression.GZIP, gz(doc) + gz(doc)[:10]),
        RawChunk(ChunkCompression.ZLIB, dictionary),
    ]

    with RegionFile.open(str(tmp_path / "r.0.0.mca"), RegionFileMode.READ_WRITE) as region:
        for raw in readable:
            region.write_chunk_raw(0, 0, raw)
            assert region.read_chunk(0, 0).get_string("name") == "Bananrama"

        for raw in broken:
            region.write_chunk_raw(0, 0, raw)
            expect(ErrorCode.MALFORMED_DATA, lambda: region.read_chunk(0, 0))


# ---------------------------------------------------------------------------
# 深さの上限
# ---------------------------------------------------------------------------


def nested(depth: int) -> NbtCompound:
    """ルートを含めてdepth段のCompoundを作る"""
    root = NbtCompound()

    for _ in range(depth - 1):
        outer = NbtCompound()
        outer.set("a", root)
        root = outer

    return root


def nested_lists(depth: int) -> NbtCompound:
    """ルートのCompoundの下に、リストを入れ子にして合わせてdepth段にする"""
    inner = NbtList()

    for _ in range(depth - 2):
        inner = NbtList(TagType.LIST, [inner])

    root = NbtCompound()
    root.set("a", inner)
    return root


def test_writing_deeper_than_max_depth_is_limit_exceeded():
    write_bytes(NamedTag("", nested(512)), uncompressed_write())
    write_bytes(NamedTag("", nested_lists(512)), uncompressed_write())

    for root in (nested(513), nested_lists(513)):
        expect(ErrorCode.LIMIT_EXCEEDED,
               lambda: write_bytes(NamedTag("", root), uncompressed_write()))
        expect(ErrorCode.LIMIT_EXCEEDED, lambda: write_bytes(NamedTag("", root)))

    # 値も1段に数える
    leaf = nested(512)
    deepest = leaf

    while deepest.contains_key("a"):
        deepest = deepest.get_compound("a")

    deepest.set("v", NbtInt(1))
    expect(ErrorCode.LIMIT_EXCEEDED,
           lambda: write_bytes(NamedTag("", leaf), uncompressed_write()))


def test_max_depth_for_writing_can_be_raised():
    relaxed = NbtWriteOptions(compression=Compression.NONE, max_depth=600)
    data = write_bytes(NamedTag("", nested(600)), relaxed)

    read_bytes(data, NbtReadOptions(compression=Compression.NONE, max_depth=600))
    expect(ErrorCode.LIMIT_EXCEEDED,
           lambda: read_bytes(data, NbtReadOptions(compression=Compression.NONE)))


def test_self_containing_compound_is_limit_exceeded_when_written():
    root = NbtCompound()
    root.set("self", root)

    expect(ErrorCode.LIMIT_EXCEEDED,
           lambda: write_bytes(NamedTag("", root), uncompressed_write()))


def test_concurrent_deep_reads_succeed():
    deep = write_bytes(NamedTag("", nested(511)), uncompressed_write())
    shallow = document()
    failures = []

    def work(data: bytes) -> None:
        for _ in range(100):
            try:
                read_bytes(data)
            except Exception as error:  # noqa: BLE001 どの例外も失敗として集める
                failures.append(error)

    previous_limit = sys.getrecursionlimit()
    previous_interval = sys.getswitchinterval()
    sys.setrecursionlimit(1000)
    sys.setswitchinterval(1e-6)

    try:
        threads = [threading.Thread(target=work, args=(data,)) for data in (deep, shallow, shallow)]

        for thread in threads:
            thread.start()

        for thread in threads:
            thread.join()

        limit_after = sys.getrecursionlimit()
    finally:
        sys.setswitchinterval(previous_interval)
        sys.setrecursionlimit(previous_limit)

    assert failures == []
    assert limit_after == 1000


def test_recursion_limit_is_restored_only_after_the_last_use():
    previous = sys.getrecursionlimit()
    first = _recursion.headroom(2000)
    second = _recursion.headroom(2000)

    first.__enter__()
    second.__enter__()
    first.__exit__(None, None, None)

    # もう一方が使っている間は、引き上げたままにする
    assert sys.getrecursionlimit() >= 2000 * 6

    second.__exit__(None, None, None)
    assert sys.getrecursionlimit() == previous


# ---------------------------------------------------------------------------
# タグの扱い
# ---------------------------------------------------------------------------


def test_array_boundary_values_are_written_and_read_back():
    root = NbtCompound()
    root.set_byte_array("b", [-128, 0, 127])
    root.set_int_array("i", [-2147483648, 0, 2147483647])
    root.set_long_array("l", [-9223372036854775808, 0, 9223372036854775807])

    data = write_bytes(NamedTag("", root), uncompressed_write())

    assert read_bytes(data).tag == root
    assert snbt.parse(snbt.write(root)) == root


@pytest.mark.parametrize("tag,bad", [
    (NbtByteArray([1]), 128),
    (NbtByteArray([1]), -129),
    (NbtByteArray([1]), 1.5),
    (NbtByteArray([1]), True),
    (NbtIntArray([1]), 1 << 31),
    (NbtIntArray([1]), "1"),
    (NbtLongArray([1]), 1 << 63),
    (NbtLongArray([1]), None),
])
def test_array_elements_are_checked_when_writing(tag, bad):
    # 取り出した配列は後から書き換えられる
    tag.value.append(bad)
    root = NbtCompound()
    root.set("a", tag)

    expect(ErrorCode.INVALID_ARGUMENT,
           lambda: write_bytes(NamedTag("", root), uncompressed_write()))
    expect(ErrorCode.INVALID_ARGUMENT, lambda: snbt.write(root))
    expect(ErrorCode.INVALID_ARGUMENT, lambda: snbt.write_pretty(root))


def test_typed_getters_find_keys_written_as_surrogate_pairs():
    pair = "\ud83d\ude00"
    root = NbtCompound()
    root.set_string(pair, "x")

    assert root.opt_string(pair) == "x"
    assert root.get_string(pair) == "x"
    assert root.get_string("\U0001F600") == "x"

    root.set_int(pair, 3)
    assert root.opt_int(pair) == 3
    assert root.get_int(pair) == 3


def test_list_positions_out_of_range_are_rejected():
    empty = NbtList()

    for index in (1, -1, 100):
        with pytest.raises(IndexError):
            empty.insert(index, NbtInt(1))

    with pytest.raises(IndexError):
        empty[0] = NbtInt(1)

    # 失敗した操作で要素型が確定していない
    assert empty.element_type == TagType.END

    values = NbtList(TagType.INT, [NbtInt(1), NbtInt(2)])

    for index in (3, -3, 100, -100):
        with pytest.raises(IndexError):
            values.insert(index, NbtInt(9))

    values.insert(2, NbtInt(3))
    values.insert(-3, NbtInt(0))
    assert [value.value for value in values] == [0, 1, 2, 3]


def test_list_element_can_be_replaced():
    values = NbtList(TagType.INT, [NbtInt(1), NbtInt(2)])

    values[1] = NbtInt(5)

    assert [value.value for value in values] == [1, 5]
    expect(ErrorCode.UNEXPECTED_TAG_TYPE, lambda: values.__setitem__(0, NbtString("x")))
    assert values[0] == NbtInt(1)
