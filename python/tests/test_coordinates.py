"""座標を受け取る公開APIの、値の検査

他言語版は座標の型で範囲が決まるので、Pythonは実行時に確かめる
"""

from __future__ import annotations

import pytest

from spring_nbt_library import ErrorCode, SpringNbtError
from spring_nbt_library.anvil import (ChunkCompression, ChunkPos, RawChunk, RegionFile,
                                      RegionFileMode, RegionFolder, RegionPos)
from spring_nbt_library.world import BlockPos, Cuboid

from test_world_behavior import block, chunk_nbt, make_world, open_writable

#: i32に収まる整数でない値
BAD_VALUES = [1.0, 1.5, float("nan"), float("inf"), "1", None, True, 2 ** 31, -(2 ** 31) - 1, 10 ** 5000]

BAD_IDS = ["1.0", "1.5", "nan", "inf", "str", "none", "bool", "too-large", "too-small", "5001-digits"]


class Index:
    """``__index__``だけを持つ整数型（numpyの整数などの代わり）"""

    def __init__(self, value: int) -> None:
        self.value = value

    def __index__(self) -> int:
        return self.value


def one_of(count: int, position: int, value) -> list:
    """count個の0のうち、positionだけをvalueにした引数の並び"""
    result = [0] * count
    result[position] = value
    return result


def assert_invalid(action) -> None:
    """actionがINVALID_ARGUMENTになることを確かめる"""
    with pytest.raises(SpringNbtError) as info:
        action()

    assert info.value.code == ErrorCode.INVALID_ARGUMENT


#: 値の位置を差し替えて呼ぶ、座標だけで作る型
CONSTRUCTORS = [
    ("ChunkPos", 2, lambda args: ChunkPos(*args)),
    ("RegionPos", 2, lambda args: RegionPos(*args)),
    ("BlockPos", 3, lambda args: BlockPos(*args)),
    ("BlockPos.offset", 3, lambda args: BlockPos(0, 0, 0).offset(*args)),
    ("Cuboid.of", 6, lambda args: Cuboid.of(*args)),
    ("Cuboid.contains", 3, lambda args: Cuboid.of(0, 0, 0, 1, 1, 1).contains(*args)),
]

#: RegionFileとRegionFolderの、チャンク座標を取る操作
REGION_OPERATIONS = [
    ("has_chunk", lambda target, x, z: target.has_chunk(x, z)),
    ("read_chunk", lambda target, x, z: target.read_chunk(x, z)),
    ("write_chunk", lambda target, x, z: target.write_chunk(x, z, chunk_nbt(0, 0))),
    ("delete_chunk", lambda target, x, z: target.delete_chunk(x, z)),
]

#: RegionFileだけの操作
FILE_OPERATIONS = [
    ("timestamp", lambda target, x, z: target.timestamp(x, z)),
    ("set_timestamp", lambda target, x, z: target.set_timestamp(x, z, 0)),
    ("read_chunk_raw", lambda target, x, z: target.read_chunk_raw(x, z)),
    ("write_chunk_raw",
     lambda target, x, z: target.write_chunk_raw(x, z, RawChunk(ChunkCompression.NONE, b""))),
]

#: DimensionとChunkの、ブロックの座標を取る操作
BLOCK_OPERATIONS = [
    ("get_block", lambda target, x, y, z: target.get_block(x, y, z)),
    ("set_block", lambda target, x, y, z: target.set_block(x, y, z, "minecraft:dirt")),
    ("get_biome", lambda target, x, y, z: target.get_biome(x, y, z)),
    ("set_biome", lambda target, x, y, z: target.set_biome(x, y, z, "minecraft:desert")),
]

#: Chunkだけの操作
BIOME_ID_OPERATIONS = [
    ("get_biome_id", lambda target, x, y, z: target.get_biome_id(x, y, z)),
    ("set_biome_id", lambda target, x, y, z: target.set_biome_id(x, y, z, 1)),
]


@pytest.mark.parametrize("value", BAD_VALUES, ids=BAD_IDS)
@pytest.mark.parametrize("name, count, call", CONSTRUCTORS, ids=[c[0] for c in CONSTRUCTORS])
def test_constructors_reject_values_that_are_not_i32(name, count, call, value):
    # どの位置の引数も確かめる
    for position in range(count):
        assert_invalid(lambda: call(one_of(count, position, value)))


@pytest.mark.parametrize("value", BAD_VALUES, ids=BAD_IDS)
def test_region_file_rejects_values_that_are_not_i32(tmp_path, value):
    with RegionFile.open(str(tmp_path / "r.0.0.mca"), RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, chunk_nbt(0, 0))

        # XとZのそれぞれを確かめる
        for _, operation in REGION_OPERATIONS + FILE_OPERATIONS:
            assert_invalid(lambda: operation(region, value, 0))
            assert_invalid(lambda: operation(region, 0, value))


@pytest.mark.parametrize("value", BAD_VALUES, ids=BAD_IDS)
def test_region_folder_rejects_values_that_are_not_i32(tmp_path, value):
    with RegionFolder.open(str(tmp_path), RegionFileMode.READ_WRITE) as folder:
        folder.write_chunk(0, 0, chunk_nbt(0, 0))

        # XとZのそれぞれを確かめる
        for _, operation in REGION_OPERATIONS + [("region", lambda target, x, z: target.region(x, z))]:
            assert_invalid(lambda: operation(folder, value, 0))
            assert_invalid(lambda: operation(folder, 0, value))


@pytest.mark.parametrize("value", BAD_VALUES, ids=BAD_IDS)
def test_dimension_and_chunk_reject_values_that_are_not_i32(tmp_path, value):
    make_world(tmp_path, [(0, 0)])

    with open_writable(tmp_path) as world:
        dimension = world.dimension("minecraft:overworld")
        chunk = dimension.chunk(0, 0)
        assert_invalid(lambda: dimension.chunk(value, 0))
        assert_invalid(lambda: dimension.chunk(0, value))

        # X、Y、Zのそれぞれを確かめる
        for position in range(3):
            args = one_of(3, position, value)

            # Chunkのブロックとバイオームの操作を確かめる
            for _, operation in BLOCK_OPERATIONS:
                assert_invalid(lambda: operation(dimension, *args))

            # Dimensionの操作は数値のIDのものも確かめる
            for _, operation in BLOCK_OPERATIONS + BIOME_ID_OPERATIONS:
                assert_invalid(lambda: operation(chunk, *args))

        # 不正な呼び出しでは何も変わらない
        assert not chunk.is_modified


def test_integer_types_with_index_are_converted_to_int(tmp_path):
    chunk_pos = ChunkPos(Index(-1), Index(2 ** 31 - 1))
    region_pos = RegionPos(Index(-(2 ** 31)), Index(3))
    block_pos = BlockPos(Index(1), Index(2), Index(3)).offset(Index(1), 0, Index(-1))
    cuboid = Cuboid.of(Index(2), 0, 0, 0, 0, 0)

    assert [type(v) for v in (chunk_pos.x, chunk_pos.z, region_pos.x, region_pos.z)] == [int] * 4
    assert block_pos == BlockPos(2, 2, 2)
    assert [type(v) for v in (block_pos.x, block_pos.y, block_pos.z)] == [int] * 3
    assert cuboid.contains(Index(1), Index(0), Index(0))
    assert [type(v) for v in (cuboid.min_x, cuboid.max_x)] == [int] * 2

    with RegionFile.open(str(tmp_path / "r.0.0.mca"), RegionFileMode.READ_WRITE) as region:
        region.write_chunk(Index(1), Index(2), chunk_nbt(1, 2))
        assert region.has_chunk(Index(1), Index(2))
        assert region.read_chunk(1, 2) == chunk_nbt(1, 2)

    with RegionFolder.open(str(tmp_path)) as folder:
        assert folder.read_chunk(Index(1), Index(2)) == chunk_nbt(1, 2)
        assert folder.region(Index(0), Index(0)) is not None


def test_dimension_and_chunk_accept_integer_types_with_index(tmp_path):
    make_world(tmp_path, [(0, 0)])

    with open_writable(tmp_path) as world:
        dimension = world.dimension("minecraft:overworld")
        chunk = dimension.chunk(Index(0), Index(0))

        # 同じ位置は、型が違っても同じインスタンスになる
        assert dimension.chunk(0, 0) is chunk

        dimension.set_block(Index(1), Index(2), Index(3), "minecraft:dirt")
        assert dimension.get_block(Index(1), Index(2), Index(3)) == block("minecraft:dirt")
        assert chunk.get_block(Index(1), Index(2), Index(3)) == block("minecraft:dirt")
        assert dimension.get_biome(Index(0), Index(0), Index(0)) == "minecraft:plains"
        chunk.set_block(Index(2), Index(2), Index(2), "minecraft:glass")

    with open_writable(tmp_path) as world:
        dimension = world.dimension("minecraft:overworld")
        assert dimension.get_block(1, 2, 3) == block("minecraft:dirt")
        assert dimension.get_block(2, 2, 2) == block("minecraft:glass")


def test_i32_limits_are_accepted():
    lowest, highest = -(2 ** 31), 2 ** 31 - 1

    assert BlockPos(lowest, highest, lowest).chunk_pos == ChunkPos(lowest >> 4, lowest >> 4)
    assert Cuboid.of(lowest, 0, 0, highest, 0, 0).size_x == 2 ** 32
    assert list(Cuboid.of(highest - 1, highest, lowest, highest, highest, lowest).positions()) == [
        BlockPos(highest - 1, highest, lowest), BlockPos(highest, highest, lowest)]
    # 足した結果がi32の外になる移動は、座標にできない
    assert_invalid(lambda: BlockPos(highest, 0, 0).offset(1, 0, 0))
    assert_invalid(lambda: BlockPos(0, lowest, 0).offset(0, -1, 0))
