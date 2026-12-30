"""公開APIに渡した値だけで、ライブラリの外の例外にならないことを確かめる"""

from __future__ import annotations

import math
import os

import pytest

from spring_nbt_library import ErrorCode, SpringNbtError
from spring_nbt_library.anvil import ChunkCompression, RegionFile, RegionFileMode, RegionFolder
from spring_nbt_library.nbt import (NamedTag, NbtByte, NbtByteArray, NbtCompound, NbtDouble,
                                    NbtInt, NbtIntArray, NbtList, NbtLong, NbtLongArray,
                                    NbtReadOptions, NbtShort, NbtString, NbtWriteOptions, TagType,
                                    canonical, read_bytes, read_bytes_at, read_file, write_bytes,
                                    write_file)
from spring_nbt_library.world import (BitStorage, BlockState, Chunk, ChunkReadOptions,
                                      MinecraftWorld, PalettedContainer, WorldOpenOptions)

from test_coordinates import Index
from test_world_behavior import chunk_nbt, id_entry, write_level

#: 10進の文字列にするだけで言語の例外になる、桁数の多い整数
HUGE = 10 ** 5000

SMALL_NBT = b"\x0a\x00\x00\x0a\x00\x01a\x00\x00"


def code_of(action) -> ErrorCode:
    with pytest.raises(SpringNbtError) as info:
        action()

    # エラーの文を作るところでも、例外にならない
    assert str(info.value)
    return info.value.code


@pytest.mark.parametrize("action, expected", [
    (lambda: NbtByte(HUGE), ErrorCode.INVALID_ARGUMENT),
    (lambda: NbtShort(-HUGE), ErrorCode.INVALID_ARGUMENT),
    (lambda: NbtInt(HUGE), ErrorCode.INVALID_ARGUMENT),
    (lambda: NbtLong(HUGE), ErrorCode.INVALID_ARGUMENT),
    (lambda: NbtByteArray([HUGE]), ErrorCode.INVALID_ARGUMENT),
    (lambda: NbtIntArray([HUGE]), ErrorCode.INVALID_ARGUMENT),
    (lambda: NbtLongArray([-HUGE]), ErrorCode.INVALID_ARGUMENT),
    (lambda: TagType.from_id(HUGE), ErrorCode.MALFORMED_DATA),
    (lambda: ChunkCompression.from_id(HUGE), ErrorCode.MALFORMED_DATA),
    (lambda: read_bytes_at(SMALL_NBT, HUGE), ErrorCode.INVALID_ARGUMENT),
    (lambda: read_bytes(SMALL_NBT, NbtReadOptions(max_depth=-HUGE)), ErrorCode.LIMIT_EXCEEDED),
    (lambda: write_bytes(NamedTag("", read_bytes(SMALL_NBT).tag),
                         NbtWriteOptions(max_depth=-HUGE)), ErrorCode.LIMIT_EXCEEDED),
    (lambda: BlockState.from_nbt_for_data_version(NbtString("a"), -HUGE), ErrorCode.INVALID_ARGUMENT),
    (lambda: BlockState("a").to_nbt_for_data_version(-HUGE), ErrorCode.INVALID_ARGUMENT),
    (lambda: Chunk.from_nbt(NbtCompound(), ChunkReadOptions(format_data_version=-HUGE)),
     ErrorCode.INVALID_ARGUMENT),
], ids=["byte", "short", "int", "long", "byte-array", "int-array", "long-array", "tag-id",
        "compression-id", "offset", "read-depth", "write-depth", "from-nbt-version",
        "to-nbt-version", "chunk-format-version"])
def test_huge_integers_end_in_a_library_error(action, expected):
    assert code_of(action) == expected


def test_huge_integers_in_the_world_and_region_apis(tmp_path):
    write_level(tmp_path)
    options = WorldOpenOptions(format_data_version=-HUGE)
    assert code_of(lambda: MinecraftWorld.open(str(tmp_path), options)) == ErrorCode.INVALID_ARGUMENT
    assert code_of(lambda: RegionFolder.open(str(tmp_path), RegionFileMode.READ_WRITE, -HUGE)) \
        == ErrorCode.INVALID_ARGUMENT

    with RegionFile.open(str(tmp_path / "r.0.0.mca"), RegionFileMode.READ_WRITE) as region:
        assert code_of(lambda: region.set_timestamp(0, 0, HUGE)) == ErrorCode.INVALID_ARGUMENT


def test_huge_format_data_version_in_later_chunk_operations():
    # 世代を選ぶ指定が大きければ最新の形式になり、生成段階のキーはstatus
    newest = chunk_nbt(0, 0)
    newest.remove("Status")
    newest.set_string("status", "minecraft:full")
    options = ChunkReadOptions(format_data_version=HUGE)
    chunk = Chunk.from_nbt(newest, options)
    assert code_of(lambda: chunk.get_biome_id(0, 0, 0)) == ErrorCode.UNSUPPORTED_FEATURE

    wrapped = chunk_nbt(0, 0)
    wrapped.set("Level", NbtCompound())
    assert code_of(lambda: Chunk.from_nbt(wrapped, options)) == ErrorCode.MALFORMED_DATA

    assert code_of(lambda: Chunk.from_nbt(chunk_nbt(0, 0), options)) == ErrorCode.MALFORMED_DATA


def test_huge_position_in_a_list_is_an_index_error():
    values = NbtList(TagType.INT)

    # 添字の範囲外はPythonの習慣どおりIndexError
    for action in (lambda: values.insert(HUGE, NbtInt(1)), lambda: values.__setitem__(HUGE, NbtInt(1))):
        with pytest.raises(IndexError):
            action()


@pytest.mark.parametrize("path", ["a\0b", "\ud800"], ids=["nul", "lone-surrogate"])
def test_paths_that_cannot_be_file_names_are_io_errors(path):
    # Windowsは孤立サロゲートをファイル名にできるので、書き込みが成功してしまう
    if os.name == "nt" and path == "\ud800":
        pytest.skip("孤立サロゲートをファイル名にできる環境")

    assert code_of(lambda: read_file(path)) == ErrorCode.IO
    assert code_of(lambda: write_file(path, NamedTag("", NbtCompound()))) == ErrorCode.IO


@pytest.mark.parametrize("value, expected", [
    (HUGE, math.inf),
    (-HUGE, -math.inf),
], ids=["positive", "negative"])
def test_numbers_too_large_for_a_double_become_infinity(value, expected):
    assert NbtDouble(value).value == expected
    assert canonical.from_double(value) == canonical.from_double(expected)
    assert canonical.from_float(value) == canonical.from_float(expected)


@pytest.mark.parametrize("value, expected", [
    (1e308, "Infinity"),
    (-1e39, "-Infinity"),
    (3.4028235e38, "3.4028235E38"),
])
def test_from_float_rounds_values_outside_binary32(value, expected):
    assert canonical.from_float(value) == expected


def test_paletted_container_index_errors_are_library_errors():
    container = PalettedContainer.filled(id_entry("minecraft:chest", "facing", "west"), 16, 4)
    assert code_of(lambda: container.get(HUGE)) == ErrorCode.INVALID_ARGUMENT
    assert code_of(lambda: container.set(-HUGE, NbtString("a"))) == ErrorCode.INVALID_ARGUMENT


def two_entry_container_nbt() -> NbtCompound:
    """パレットが2要素で、すべて0番目を指すコンテナのNBT"""
    palette = NbtList(TagType.STRING)
    palette.append(NbtString("a"))
    palette.append(NbtString("b"))

    result = NbtCompound()
    result.set("palette", palette)
    result.set("data", NbtLongArray([0]))
    return result


@pytest.mark.parametrize("action", [
    lambda bits: BitStorage.create(bits, 16),
    lambda bits: BitStorage.long_count(bits, 16),
    lambda bits: BitStorage.from_longs([0], bits, 16),
    lambda bits: BitStorage.from_longs([0], bits, 16, lenient=True),
    lambda bits: BitStorage.create(4, 16).resize(bits),
    lambda bits: PalettedContainer(16, bits),
    lambda bits: PalettedContainer.filled(NbtString("a"), 16, bits),
    lambda bits: PalettedContainer.from_nbt(two_entry_container_nbt(), 16, bits),
], ids=["create", "long-count", "from-longs", "from-longs-lenient", "resize", "constructor",
        "filled", "from-nbt"])
@pytest.mark.parametrize("bits", [True, False, 4.0, 4.5, math.nan, "4", None, HUGE],
                         ids=["true", "false", "4.0", "4.5", "nan", "str", "none",
                              "5001-digits"])
def test_bit_widths_that_are_not_integers_are_invalid_arguments(action, bits):
    assert code_of(lambda: action(bits)) == ErrorCode.INVALID_ARGUMENT


def test_bit_widths_of_integer_like_types_are_kept_as_int():
    created = BitStorage.create(Index(4), 16)
    assert type(created.bits_per_entry) is int and created.bits_per_entry == 4
    assert BitStorage.long_count(Index(4), 16) == 1
    assert type(BitStorage.from_longs([0], Index(4), 16).bits_per_entry) is int
    # 長さから幅を逆算する読み方でも受け付ける
    assert type(BitStorage.from_longs([0], Index(5), 16, lenient=True).bits_per_entry) is int
    assert type(created.resize(Index(5)).bits_per_entry) is int

    containers = [PalettedContainer(16, Index(4)),
                  PalettedContainer.filled(NbtString("a"), 16, Index(4)),
                  PalettedContainer.from_nbt(two_entry_container_nbt(), 16, Index(4))]

    # どの作り方でも、最小ビット幅はintで持つ
    for container in containers:
        assert type(container.min_bits) is int and container.min_bits == 4

    containers[1].set(0, NbtString("b"))
    assert type(containers[1].bits_per_entry) is int and containers[1].bits_per_entry == 4
