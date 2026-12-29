"""ワールドとチャンクの、データを失わないための振る舞い

他言語版と同じ検証項目を持つ
"""

from __future__ import annotations

import os
import stat
import subprocess
import sys

import pytest

from special_files import SPECIAL_KINDS, finishes_within, make_special_file
from spring_nbt_library import ErrorCode, SpringNbtError
from spring_nbt_library.anvil import RegionFile, RegionFileMode, RegionFolder, _files
from spring_nbt_library.nbt import (
    NamedTag,
    NbtCompound,
    NbtFloat,
    NbtInt,
    NbtIntArray,
    NbtList,
    NbtShort,
    NbtString,
    TagType,
    read_file,
    write_file,
)
from spring_nbt_library.world import (
    BitStorage,
    BlockState,
    Chunk,
    ChunkReadOptions,
    Cuboid,
    MinecraftWorld,
    PalettedContainer,
    VersionMismatchAction,
    WorldOpenOptions,
)

INT_MAX = 2147483647
INT_MIN = -2147483648

#: 次元を取得する順
DIMENSION_ORDERS = [("overworld", "the_nether"), ("the_nether", "overworld")]


def block(text: str) -> BlockState:
    """文字列をBlockStateへ直す"""
    return BlockState.parse(text)


def string_list(*values) -> NbtList:
    """文字列のリストを作る"""
    result = NbtList(TagType.STRING)

    # 渡された順に積む
    for value in values:
        result.append(NbtString(value))

    return result


def position_entry(entry_id: str, x: int, y: int, z: int) -> NbtCompound:
    """付随データの要素を作る"""
    entry = NbtCompound()
    entry.set_string("id", entry_id)
    entry.set_int("x", x)
    entry.set_int("y", y)
    entry.set_int("z", z)
    return entry


def id_entry(name: str, key: str, value: str) -> NbtCompound:
    """プロパティを1つ持つパレット要素を作る"""
    properties = NbtCompound()
    properties.set_string(key, value)
    entry = NbtCompound()
    entry.set_string("id", name)
    entry.set("properties", properties)
    return entry


def compound_list(*entries) -> NbtList:
    """Compoundのリストを作る"""
    result = NbtList(TagType.COMPOUND)

    # 渡された順に積む
    for entry in entries:
        result.append(entry)

    return result


def chunk_nbt(chunk_x: int, chunk_z: int, data_version: int = 5023) -> NbtCompound:
    """Y=0のセクション1つを持つ26.3のチャンクを作る
    ブロックはすべて既定の状態の石、バイオームは平原
    """
    block_states = NbtCompound()
    block_states.set("palette", string_list("minecraft:stone"))
    biomes = NbtCompound()
    biomes.set("palette", string_list("minecraft:plains"))

    section = NbtCompound()
    section.set_byte("Y", 0)
    section.set("block_states", block_states)
    section.set("biomes", biomes)

    root = NbtCompound()
    root.set_int("DataVersion", data_version)
    root.set_int("xPos", chunk_x)
    root.set_int("zPos", chunk_z)
    root.set_int("yPos", 0)
    root.set_string("Status", "minecraft:full")
    root.set("sections", compound_list(section))
    return root


def stone_chunk_nbt(data_version: int) -> NbtCompound:
    """(0, 0)の石のチャンクを、世代に合うパレット要素の形で作る"""
    nbt = chunk_nbt(0, 0, data_version)

    # 26.2まではNameを持つCompoundで入る
    if data_version < 5006:
        stone = NbtCompound()
        stone.set_string("Name", "minecraft:stone")
        block_states = nbt.get_list("sections")[0].get_compound("block_states")
        block_states.set("palette", compound_list(stone))

    return nbt


def write_level(directory, data_version: int = 5023, extra=None) -> None:
    """``Data``にDataVersionと指定の項目を持つlevel.datを書く"""
    data = NbtCompound()
    data.set_int("DataVersion", data_version)

    # 追加の項目があれば足す
    if extra is not None:
        for key, value in extra.items():
            data.set(key, value)

    root = NbtCompound()
    root.set("Data", data)
    os.makedirs(str(directory), exist_ok=True)
    write_file(os.path.join(str(directory), "level.dat"), NamedTag("", root))


def region_directory(directory, dimension: str = "overworld") -> str:
    """次元のregion/のパス"""
    return os.path.join(str(directory), "dimensions", "minecraft", dimension, "region")


def write_chunk(directory, slot_x: int, slot_z: int, nbt: NbtCompound,
                dimension: str = "overworld") -> None:
    """次元の指定の位置へチャンクを書く"""
    folder = region_directory(directory, dimension)
    os.makedirs(folder, exist_ok=True)
    path = os.path.join(folder, "r.%d.%d.mca" % (slot_x >> 5, slot_z >> 5))

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as file:
        file.write_chunk(slot_x, slot_z, nbt)


def read_slot(directory, slot_x: int, slot_z: int,
              dimension: str = "overworld") -> NbtCompound:
    """次元の指定の位置のチャンクを読む"""
    path = os.path.join(region_directory(directory, dimension),
                        "r.%d.%d.mca" % (slot_x >> 5, slot_z >> 5))

    with RegionFile.open(path, RegionFileMode.READ_ONLY) as file:
        return file.read_chunk(slot_x, slot_z)


def make_world(directory, chunks) -> None:
    """指定の位置にチャンクを持つ26.3のワールドを作る"""
    write_level(directory)

    for chunk_x, chunk_z in chunks:
        write_chunk(directory, chunk_x, chunk_z, chunk_nbt(chunk_x, chunk_z))


def dirt_chunk_nbt() -> NbtCompound:
    """(0, 0)の、ブロックがすべて土のチャンクを作る"""
    nbt = chunk_nbt(0, 0)
    block_states = nbt.get_list("sections")[0].get_compound("block_states")
    block_states.set("palette", string_list("minecraft:dirt"))
    return nbt


def make_two_dimensions(directory) -> None:
    """(0, 0)のチャンクが、オーバーワールドは石、ネザーは土のワールドを作る"""
    make_world(directory, [(0, 0)])
    write_chunk(directory, 0, 0, dirt_chunk_nbt(), "the_nether")


def stored_block(directory, x: int, z: int, dimension: str = "overworld") -> BlockState:
    """ディスクの(0, 0)のチャンクから、Y=0のブロックを読む"""
    return Chunk.from_nbt(read_slot(directory, 0, 0, dimension)).get_block(x, 0, z)


def open_writable(directory) -> MinecraftWorld:
    """書き込みモードで開く"""
    options = WorldOpenOptions(
        writable=True,
        chunk_read=ChunkReadOptions(on_version_mismatch=VersionMismatchAction.IGNORE))
    return MinecraftWorld.open(str(directory), options)


def error_code(action) -> ErrorCode:
    """actionが送出したエラーのコードを返す"""
    with pytest.raises(SpringNbtError) as error:
        action()

    return error.value.code


class TestBlockData:
    """ブロックを置き換えたときの付随データ
    """

    def test_同じ種類のブロックの状態を変えても付随データは残る(self):
        nbt = chunk_nbt(0, 0)
        chest = position_entry("minecraft:chest", 1, 2, 3)
        nbt.set("block_entities", compound_list(chest))
        nbt.set("block_ticks", compound_list(position_entry("minecraft:chest", 1, 2, 3)))
        nbt.set("fluid_ticks", compound_list(position_entry("minecraft:water", 1, 2, 3)))
        chunk = Chunk.from_nbt(nbt)
        chunk.set_block(1, 2, 3, "minecraft:chest[facing=north]")
        chunk.set_block(1, 2, 3, "minecraft:chest[facing=south,waterlogged=true]")

        # 石からチェストに置き換えた時点で消えるので、置き直した後に足して確かめる
        chunk.raw.set("block_entities", compound_list(chest))
        chunk.raw.set("block_ticks", compound_list(position_entry("minecraft:chest", 1, 2, 3)))
        chunk.raw.set("fluid_ticks", compound_list(position_entry("minecraft:water", 1, 2, 3)))
        chunk.is_modified = False
        chunk.set_block(1, 2, 3, "minecraft:chest[facing=east]")

        assert chunk.is_modified
        assert chunk.get_block(1, 2, 3) == block("minecraft:chest[facing=east]")
        assert len(chunk.raw.get_list("block_entities")) == 1
        assert len(chunk.raw.get_list("block_ticks")) == 1
        assert len(chunk.raw.get_list("fluid_ticks")) == 1

        # 別の種類へ置き換えれば取り除く
        chunk.set_block(1, 2, 3, "minecraft:dirt")
        assert len(chunk.raw.get_list("block_entities")) == 0
        assert len(chunk.raw.get_list("block_ticks")) == 0
        assert len(chunk.raw.get_list("fluid_ticks")) == 0

    def test_座標がIntでない付随データは触らずに残す(self):
        nbt = chunk_nbt(0, 0)
        short_y = position_entry("minecraft:sign", 1, 2, 3)
        short_y.set("y", NbtShort(2))
        no_z = NbtCompound()
        no_z.set_string("id", "minecraft:barrel")
        no_z.set_int("x", 1)
        no_z.set_int("y", 2)
        nbt.set("block_entities", compound_list(
            short_y, position_entry("minecraft:chest", 1, 2, 3), no_z))
        chunk = Chunk.from_nbt(nbt)

        chunk.set_block(1, 2, 3, "minecraft:dirt")

        assert chunk.is_modified
        remaining = chunk.raw.get_list("block_entities")
        assert [entry.get_string("id") for entry in remaining] == [
            "minecraft:sign", "minecraft:barrel"]

    def test_付随データがリストでなければチャンクを変えない(self):
        nbt = chunk_nbt(0, 0)
        nbt.set_int("block_entities", 1)
        chunk = Chunk.from_nbt(nbt)

        code = error_code(lambda: chunk.set_block(1, 2, 3, "minecraft:dirt"))

        assert code == ErrorCode.UNEXPECTED_TAG_TYPE
        assert chunk.get_block(1, 2, 3) == block("minecraft:stone")
        assert not chunk.is_modified


class TestLongNames:
    """65535バイトを超える名前は書き出せないので、置く時点で断り、チャンクを変えない
    """

    @pytest.mark.parametrize("data_version", [4440, 5023], ids=["name-properties", "palette-id"])
    @pytest.mark.parametrize("state", [
        BlockState("a" * 70000),
        BlockState("minecraft:stone", {"a" * 65536: "x"}),
        BlockState("minecraft:stone", {"x": "a" * 65536}),
        # 2バイトの文字が32768個で65536バイトになる
        BlockState("minecraft:stone", {"\u00e9" * 32768: "x"}),
        BlockState("minecraft:dirt", {"a" * 65536: "x"}),
    ], ids=["name", "property-name", "property-value", "two-byte-name", "other-block"])
    def test_長い名前はset_blockがINVALID_ARGUMENTにしてチャンクを変えない(self, data_version, state):
        nbt = stone_chunk_nbt(data_version)
        nbt.set("block_entities", compound_list(position_entry("minecraft:chest", 1, 2, 3)))
        chunk = Chunk.from_nbt(nbt)
        before = chunk.to_nbt()

        assert error_code(lambda: chunk.set_block(1, 2, 3, state)) == ErrorCode.INVALID_ARGUMENT

        assert not chunk.is_modified
        assert chunk.to_nbt() == before

    @pytest.mark.parametrize("data_version", [4440, 5023], ids=["name-properties", "palette-id"])
    @pytest.mark.parametrize("state", [
        BlockState("a" * 65536),
        BlockState("a" * 65536, {"x": "y"}),
        BlockState("minecraft:stone", {"a" * 65536: "x"}),
        BlockState("minecraft:stone", {"x": "a" * 65536}),
    ], ids=["name", "name-with-properties", "property-name", "property-value"])
    def test_長い名前はto_nbtがINVALID_ARGUMENTにする(self, data_version, state):
        code = error_code(lambda: state.to_nbt_for_data_version(data_version))

        assert code == ErrorCode.INVALID_ARGUMENT
        assert error_code(state.to_nbt) == ErrorCode.INVALID_ARGUMENT

    @pytest.mark.parametrize("data_version", [4440, 5023], ids=["name-properties", "palette-id"])
    def test_65535バイトの名前は置ける(self, data_version):
        chunk = Chunk.from_nbt(stone_chunk_nbt(data_version))
        state = BlockState("minecraft:stone", {"a" * 65535: "b" * 65535})

        chunk.set_block(1, 2, 3, state)

        assert chunk.get_block(1, 2, 3) == state

    def test_長いバイオームはset_biomeがINVALID_ARGUMENTにしてチャンクを変えない(self):
        chunk = Chunk.from_nbt(chunk_nbt(0, 0))

        code = error_code(lambda: chunk.set_biome(1, 2, 3, "a" * 65536))

        assert code == ErrorCode.INVALID_ARGUMENT
        assert not chunk.is_modified
        assert chunk.get_biome(1, 2, 3) == "minecraft:plains"


class TestModified:
    """変更の検出
    """

    def test_コンテナを直接書き換えると変更とみなす(self):
        chunk = Chunk.from_nbt(chunk_nbt(0, 0))
        blocks = chunk.section(0).block_states
        assert not chunk.is_modified

        # 同じ値を書くだけなら中身は変わらない
        blocks.fill(NbtString("minecraft:stone"))
        blocks.set(5, NbtString("minecraft:stone"))
        assert not chunk.is_modified

        blocks.set(5, NbtString("minecraft:dirt"))
        assert chunk.is_modified

        chunk.is_modified = False
        assert not chunk.is_modified

        blocks.set(5, NbtString("minecraft:dirt"))
        assert not chunk.is_modified

        blocks.fill(NbtString("minecraft:glass"))
        assert chunk.is_modified

        chunk.is_modified = False
        chunk.section(0).biomes.fill(NbtString("minecraft:desert"))
        assert chunk.is_modified

    def test_compactで要素が減ると変更とみなす(self):
        chunk = Chunk.from_nbt(chunk_nbt(0, 0))
        blocks = chunk.section(0).block_states
        blocks.set(0, NbtString("minecraft:dirt"))
        blocks.set(0, NbtString("minecraft:stone"))
        chunk.is_modified = False

        chunk.compact()
        assert chunk.is_modified
        assert len(blocks.palette) == 1

        # 捨てる要素が無ければ変わらない
        chunk.is_modified = False
        chunk.compact()
        assert not chunk.is_modified

    def test_コンテナを直接書き換えた内容はflushで保存される(self, tmp_path):
        make_world(tmp_path, [(0, 0)])

        with open_writable(tmp_path) as world:
            chunk = world.dimension("overworld").chunk(0, 0)
            chunk.section(0).block_states.fill(NbtString("minecraft:glass"))

        with MinecraftWorld.open(str(tmp_path)) as world:
            assert world.dimension("overworld").get_block(0, 0, 0) == block("minecraft:glass")


class TestSaveAndCache:
    """書き戻しとチャンクのキャッシュ
    """

    def test_from_nbtのチャンクはsave_chunkしてもキャッシュに置かない(self, tmp_path):
        make_world(tmp_path, [(0, 0)])

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            assert dimension.get_block(1, 0, 1) == block("minecraft:stone")
            other = Chunk.from_nbt(dimension.region_folder().read_chunk(0, 0))
            other.set_block(1, 0, 1, "minecraft:dirt")

            dimension.save_chunk(other)

            assert not other.is_modified
            assert dimension.chunk(0, 0) is not other
            assert dimension.get_block(1, 0, 1) == block("minecraft:dirt")
            # 渡したインスタンスをそのあと書き換えても、flushでは書かれない
            other.set_block(2, 0, 2, "minecraft:glass")
            dimension.flush()
            assert other.is_modified

        assert stored_block(tmp_path, 1, 1) == block("minecraft:dirt")
        assert stored_block(tmp_path, 2, 2) == block("minecraft:stone")

    def test_chunkが返したチャンクはsave_chunkのあとも同じインスタンスで編集を続けられる(self, tmp_path):
        make_world(tmp_path, [(0, 0)])

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            chunk = dimension.chunk(0, 0)
            chunk.set_block(1, 0, 1, "minecraft:dirt")

            dimension.save_chunk(chunk)

            assert not chunk.is_modified
            assert dimension.chunk(0, 0) is chunk
            chunk.set_block(2, 0, 2, "minecraft:glass")

        assert stored_block(tmp_path, 1, 1) == block("minecraft:dirt")
        assert stored_block(tmp_path, 2, 2) == block("minecraft:glass")

    def test_キャッシュから外れたチャンクのsave_chunkは変更の印を変えない(self, tmp_path):
        make_world(tmp_path, [(0, 0)])

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            old = dimension.chunk(0, 0)
            # 同じ位置へ別のチャンクを書くと、読んでいたチャンクはキャッシュから外れる
            dimension.save_chunk(Chunk.from_nbt(chunk_nbt(0, 0)))
            old.set_block(1, 0, 1, "minecraft:dirt")

            dimension.save_chunk(old)

            assert old.is_modified
            assert dimension.chunk(0, 0) is not old
            assert dimension.get_block(1, 0, 1) == block("minecraft:dirt")

    def test_save_chunkに失敗するとキャッシュも渡したチャンクも変えない(self, tmp_path, monkeypatch):
        make_world(tmp_path, [(0, 0)])

        def fail(folder, chunk_x, chunk_z, tag):
            raise SpringNbtError(ErrorCode.IO, "書けない")

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            cached = dimension.chunk(0, 0)
            other = Chunk.from_nbt(chunk_nbt(0, 0))
            other.set_block(1, 0, 1, "minecraft:dirt")
            monkeypatch.setattr(RegionFolder, "write_chunk", fail)

            assert error_code(lambda: dimension.save_chunk(other)) == ErrorCode.IO

            assert other.is_modified
            assert dimension.chunk(0, 0) is cached

    def test_未保存の変更がある位置へ別のチャンクをsave_chunkするとINVALID_ARGUMENT(self, tmp_path):
        make_world(tmp_path, [(0, 0)])

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            dimension.set_block(1, 0, 1, "minecraft:dirt")
            other = Chunk.from_nbt(dimension.region_folder().read_chunk(0, 0))
            other.set_block(2, 0, 2, "minecraft:glass")

            assert error_code(lambda: dimension.save_chunk(other)) == ErrorCode.INVALID_ARGUMENT
            assert dimension.get_block(2, 0, 2) == block("minecraft:stone")

            # キャッシュにあるチャンク自身は書ける
            dimension.save_chunk(dimension.chunk(0, 0))
            dimension.save_chunk(other)

        with MinecraftWorld.open(str(tmp_path)) as world:
            assert world.dimension("overworld").get_block(2, 0, 2) == block("minecraft:glass")

    def test_flushはxPosとzPosでなく読んだ位置へ書き戻す(self, tmp_path):
        make_world(tmp_path, [(1, 0)])
        write_chunk(tmp_path, 0, 0, chunk_nbt(1, 0))
        untouched = read_slot(tmp_path, 1, 0)

        with open_writable(tmp_path) as world:
            world.dimension("overworld").set_block(1, 0, 1, "minecraft:dirt")

        assert read_slot(tmp_path, 1, 0) == untouched
        saved = Chunk.from_nbt(read_slot(tmp_path, 0, 0))
        assert saved.get_block(1, 0, 1) == block("minecraft:dirt")

    def test_読んだチャンクのsave_chunkも読んだ位置へ書く(self, tmp_path):
        make_world(tmp_path, [(1, 0)])
        write_chunk(tmp_path, 0, 0, chunk_nbt(1, 0))
        untouched = read_slot(tmp_path, 1, 0)

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            chunk = dimension.chunk(0, 0)
            chunk.set_block(1, 0, 1, "minecraft:dirt")
            dimension.save_chunk(chunk)

        assert read_slot(tmp_path, 1, 0) == untouched
        saved = Chunk.from_nbt(read_slot(tmp_path, 0, 0))
        assert saved.get_block(1, 0, 1) == block("minecraft:dirt")

    def test_読んだあとにxPosを書き換えたチャンクのsave_chunkは書き換えた位置へ書く(self, tmp_path):
        make_world(tmp_path, [(0, 0)])
        untouched = read_slot(tmp_path, 0, 0)

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            chunk = dimension.chunk(0, 0)
            chunk.raw.set_int("xPos", 5)
            dimension.save_chunk(chunk)

            assert not chunk.is_modified
            # 書いた位置にも元の位置にも置かないので、どちらもディスクから読み直す
            assert dimension.chunk(5, 0) is not chunk
            assert dimension.chunk(0, 0) is not chunk
            chunk.set_block(1, 0, 1, "minecraft:dirt")
            dimension.set_block((5 * 16) + 2, 0, 2, "minecraft:glass")

        assert read_slot(tmp_path, 0, 0) == untouched
        saved = Chunk.from_nbt(read_slot(tmp_path, 5, 0))
        assert saved.x == 5
        assert saved.get_block(1, 0, 1) == block("minecraft:stone")
        assert saved.get_block(2, 0, 2) == block("minecraft:glass")

    def test_save_chunkのあとは書いた位置を読んだ位置として覚え直す(self, tmp_path):
        make_world(tmp_path, [])
        write_chunk(tmp_path, 0, 0, chunk_nbt(7, 0))

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            chunk = dimension.chunk(0, 0)
            chunk.raw.set_int("xPos", 0)
            dimension.save_chunk(chunk)
            chunk.raw.set_int("xPos", 7)
            chunk.set_block(1, 0, 1, "minecraft:dirt")

            dimension.save_chunk(chunk)

        saved = Chunk.from_nbt(read_slot(tmp_path, 7, 0))
        assert saved.get_block(1, 0, 1) == block("minecraft:dirt")
        # 読んだ位置には、1回目に書いた内容が残る
        first = Chunk.from_nbt(read_slot(tmp_path, 0, 0))
        assert first.x == 0
        assert first.get_block(1, 0, 1) == block("minecraft:stone")

    def test_別の位置へ移したチャンクも書いた位置を読んだ位置として覚え直す(self, tmp_path):
        make_world(tmp_path, [])
        write_chunk(tmp_path, 0, 0, chunk_nbt(7, 0))
        untouched = read_slot(tmp_path, 0, 0)

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            chunk = dimension.chunk(0, 0)
            chunk.raw.set_int("xPos", 3)
            dimension.save_chunk(chunk)
            chunk.raw.set_int("xPos", 7)
            chunk.set_block(1, 0, 1, "minecraft:dirt")

            dimension.save_chunk(chunk)

        assert read_slot(tmp_path, 0, 0) == untouched
        saved = Chunk.from_nbt(read_slot(tmp_path, 7, 0))
        assert saved.get_block(1, 0, 1) == block("minecraft:dirt")

    def test_flushに失敗しても変更は残りやり直せば書ける(self, tmp_path):
        slots = [(x, 0) for x in range(32)]
        make_world(tmp_path, slots)
        # 1.13より前のチャンクは、書き戻そうとすると必ず失敗する
        write_chunk(tmp_path, 40, 0, chunk_nbt(40, 0, 1400))

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")

            for x, _ in slots:
                dimension.set_block(x * 16, 0, 0, "minecraft:dirt")

            old = dimension.chunk(40, 0)
            old.is_modified = True
            assert error_code(dimension.flush) == ErrorCode.UNSUPPORTED_DATA_VERSION

            old.is_modified = False
            dimension.flush()

        with MinecraftWorld.open(str(tmp_path)) as world:
            dimension = world.dimension("overworld")

            for x, _ in slots:
                assert dimension.get_block(x * 16, 0, 0) == block("minecraft:dirt"), x

    def test_flushはリージョンごとにまとまる順で書き戻す(self, tmp_path, monkeypatch):
        slots = [(33, 0), (0, 33), (0, 1), (32, 0), (1, 0), (-1, 0), (0, 0)]
        make_world(tmp_path, slots)
        written = []
        original = RegionFolder.write_chunk

        def record(folder, chunk_x, chunk_z, tag):
            written.append((chunk_x, chunk_z))
            original(folder, chunk_x, chunk_z, tag)

        monkeypatch.setattr(RegionFolder, "write_chunk", record)

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")

            # 順番がばらばらになるように読んで書き換える
            for x, z in slots:
                dimension.set_block(x * 16, 0, z * 16, "minecraft:dirt")

            dimension.flush()

        # リージョンのz、x、チャンクのz、xの昇順
        assert written == [(-1, 0), (0, 0), (1, 0), (0, 1), (32, 0), (33, 0), (0, 33)]

    def test_flushは書けないチャンクがあっても残りを書き戻す(self, tmp_path):
        make_world(tmp_path, [(1, 0)])
        # 1.13より前のチャンクは、書き戻そうとすると必ず失敗する
        write_chunk(tmp_path, 0, 0, chunk_nbt(0, 0, 1400))

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            old = dimension.chunk(0, 0)
            old.is_modified = True
            dimension.set_block(16, 0, 0, "minecraft:dirt")

            assert error_code(dimension.flush) == ErrorCode.UNSUPPORTED_DATA_VERSION

            assert old.is_modified
            assert not dimension.chunk(1, 0).is_modified
            saved = Chunk.from_nbt(read_slot(tmp_path, 1, 0))
            assert saved.get_block(0, 0, 0) == block("minecraft:dirt")
            old.is_modified = False

    def test_flushは1つのフォルダで失敗しても残りのフォルダを書き出す(self, tmp_path):
        make_world(tmp_path, [(0, 0)])
        region = os.path.join(region_directory(tmp_path), "r.0.0.mca")

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            dimension.set_block(1, 0, 1, "minecraft:dirt")
            dimension.entity_folder().write_chunk(0, 0, chunk_nbt(0, 0))
            dimension.poi_folder().write_chunk(0, 0, chunk_nbt(0, 0))
            # 読み込んだあとでファイルの場所をディレクトリにして、書き出せなくする
            os.remove(region)
            os.mkdir(region)

            assert error_code(dimension.flush) == ErrorCode.IO

            assert os.path.isfile(os.path.join(dimension.directory, "entities", "r.0.0.mca"))
            assert os.path.isfile(os.path.join(dimension.directory, "poi", "r.0.0.mca"))
            os.rmdir(region)

        assert stored_block(tmp_path, 1, 1) == block("minecraft:dirt")

    def test_closeに失敗した次元は閉じた扱いにせず呼び直せる(self, tmp_path):
        make_world(tmp_path, [(0, 0)])

        with open_writable(tmp_path) as world:

            with pytest.raises(SpringNbtError) as error:
                with world.dimension("overworld") as dimension:
                    dimension.set_block(1, 0, 1, "minecraft:dirt")
                    regions = dimension.region_folder()
                    dimension.entity_folder().write_chunk(0, 0, chunk_nbt(0, 0))
                    # 書き出し先をディレクトリにして、entitiesだけを書き出せなくする
                    blocked = os.path.join(dimension.directory, "entities", "r.0.0.mca")
                    os.makedirs(blocked)

            assert error.value.code == ErrorCode.IO
            # 書き出せたフォルダは閉じている
            assert regions.cached_region_count == 0

            # 次元は閉じていないので使え、閉じたフォルダは開き直す
            dimension.set_block(2, 0, 2, "minecraft:glass")
            assert error_code(dimension.close) == ErrorCode.IO
            os.rmdir(blocked)
            dimension.close()

            assert os.path.isfile(blocked)
            assert error_code(lambda: dimension.chunk(0, 0)) == ErrorCode.INVALID_ARGUMENT

        assert stored_block(tmp_path, 1, 1) == block("minecraft:dirt")
        assert stored_block(tmp_path, 2, 2) == block("minecraft:glass")

    def test_regionを閉じられなくてもentitiesとpoiは閉じて呼び直せる(self, tmp_path):
        make_world(tmp_path, [(0, 0)])
        region = os.path.join(region_directory(tmp_path), "r.0.0.mca")

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            dimension.set_block(1, 0, 1, "minecraft:dirt")
            others = [dimension.entity_folder(), dimension.poi_folder()]

            # entities/とpoi/にも変更を持たせる
            for folder in others:
                folder.write_chunk(0, 0, chunk_nbt(0, 0))

            # 読み込んだあとでファイルの場所をディレクトリにして、書き出せなくする
            os.remove(region)
            os.mkdir(region)

            assert error_code(dimension.close) == ErrorCode.IO

            # entities/とpoi/は閉じている
            for folder in others:
                assert folder.cached_region_count == 0
                assert error_code(folder.flush) == ErrorCode.INVALID_ARGUMENT

            # 閉じ終わったフォルダは手放しているので、呼び直しが成功する
            os.rmdir(region)
            dimension.close()

        assert stored_block(tmp_path, 1, 1) == block("minecraft:dirt")

    def test_flushはいちばん古いリージョンが書けなくてもほかをすべて書き出す(self, tmp_path):
        # 開いておける数より多い10個のリージョンに、チャンクを1つずつ置く
        slots = [region_x * 32 for region_x in range(10)]
        make_world(tmp_path, [(x, 0) for x in slots])
        blocked = os.path.join(region_directory(tmp_path), "r.0.0.mca")

        def stored(x):
            return Chunk.from_nbt(read_slot(tmp_path, x, 0)).get_block(0, 0, 0)

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")

            # すべてのリージョンのチャンクを書き換える
            for x in slots:
                dimension.set_block(x * 16, 0, 0, "minecraft:dirt")

            # r.0を開いてから書き出せなくする
            # 書き戻しはr.0から順に進むので、r.0がいちばん古くなる
            dimension.region_folder().region(0, 0)
            os.remove(blocked)
            os.mkdir(blocked)

            assert error_code(dimension.flush) == ErrorCode.IO

            assert dimension.region_folder().cached_region_count <= 8

            # r.0のほかは書かれている
            for x in slots[1:]:
                assert stored(x) == block("minecraft:dirt"), x

            os.rmdir(blocked)
            dimension.flush()

            assert stored(0) == block("minecraft:dirt")

    @pytest.mark.parametrize("broken", ["read_only", "malformed"])
    def test_flushは開けないか書けないリージョンの残りのチャンクを飛ばす(self, tmp_path, monkeypatch, broken):
        slots = [(0, 0), (1, 0), (2, 0), (32, 0), (33, 0)]
        make_world(tmp_path, slots)
        blocked = os.path.join(region_directory(tmp_path), "r.0.0.mca")
        opened = []
        original = RegionFolder.region

        def recording(folder, region_x, region_z):
            opened.append((region_x, region_z))
            return original(folder, region_x, region_z)

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            # 1件しか開かないようにして、r.0を先に閉じさせる
            dimension.region_folder().max_cached_regions = 1

            # すべてのリージョンに変更を作る
            for x, z in slots:
                dimension.set_block(x * 16, 0, z * 16, "minecraft:dirt")

            # ファイルを書き込み禁止にするか、壊れた内容にする
            with open(blocked, "rb") as handle:
                content = handle.read()

            # 指定の方法で1つのリージョンを書けなくする
            if broken == "read_only":
                deny_write_or_skip(blocked)
                expected = ErrorCode.IO
            else:
                with open(blocked, "wb") as handle:
                    handle.write(b"x" * 100)

                expected = ErrorCode.MALFORMED_DATA

            monkeypatch.setattr(RegionFolder, "region", recording)

            assert error_code(dimension.flush) == expected

            monkeypatch.undo()

            # r.0は1回だけ試し、残りのチャンクは印を残して飛ばす
            assert opened.count((0, 0)) == 1
            assert [dimension.chunk(x, z).is_modified for x, z in slots] == [
                True, True, True, False, False]

            # 書けるリージョンは書き戻されている
            for x, z in slots[3:]:
                saved = Chunk.from_nbt(read_slot(tmp_path, x, z))
                assert saved.get_block(0, 0, 0) == block("minecraft:dirt")

            # 直せば、飛ばしたチャンクも書ける
            os.chmod(blocked, 0o644)

            with open(blocked, "wb") as handle:
                handle.write(content)

        # 直したあとは残りも書き戻される
        for x, z in slots[:3]:
            saved = Chunk.from_nbt(read_slot(tmp_path, x, z))
            assert saved.get_block(0, 0, 0) == block("minecraft:dirt")

    def test_flushは1つのチャンクだけの失敗では同じリージョンの残りを書く(self, tmp_path):
        make_world(tmp_path, [(0, 0), (1, 0), (2, 0)])

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")

            # 3つのチャンクに変更を作る
            for x in range(3):
                dimension.set_block(x * 16, 0, 0, "minecraft:dirt")

            # 1つ目のチャンクは、深すぎてNBTにできない
            inner = dimension.chunk(0, 0).raw

            # 書き出せない深さの入れ子を作る
            for _ in range(600):
                child = NbtCompound()
                inner.set("a", child)
                inner = child

            assert error_code(dimension.flush) == ErrorCode.LIMIT_EXCEEDED

            assert [dimension.chunk(x, 0).is_modified for x in range(3)] == [True, False, False]

            # ほかのチャンクは書き戻されている
            for x in (1, 2):
                saved = Chunk.from_nbt(read_slot(tmp_path, x, 0))
                assert saved.get_block(0, 0, 0) == block("minecraft:dirt")

            dimension.chunk(0, 0).raw.remove("a")

    @pytest.mark.parametrize("order", DIMENSION_ORDERS)
    def test_1つの次元に書けなくてもほかの次元は書き呼び直せば残りも書く(self, tmp_path, order):
        make_two_dimensions(tmp_path)
        region = os.path.join(region_directory(tmp_path), "r.0.0.mca")

        with pytest.raises(SpringNbtError) as error:
            with open_writable(tmp_path) as world:

                # 指定の順に次元を取得して書き換える
                for name in order:
                    world.dimension(name).set_block(1, 0, 1, "minecraft:diamond_block")

                # 読み込んだあとでファイルの場所をディレクトリにして、書き出せなくする
                os.remove(region)
                os.mkdir(region)

        assert error.value.code == ErrorCode.IO
        assert stored_block(tmp_path, 1, 1, "the_nether") == block("minecraft:diamond_block")
        # ワールドは閉じていないので使える
        assert world.dimension_ids()
        assert error_code(world.close) == ErrorCode.IO

        os.rmdir(region)
        world.close()

        assert stored_block(tmp_path, 1, 1) == block("minecraft:diamond_block")
        assert error_code(world.dimension_ids) == ErrorCode.INVALID_ARGUMENT

    def test_閉じた次元は取り直すと使える(self, tmp_path):
        make_world(tmp_path, [(0, 0)])

        with MinecraftWorld.open(str(tmp_path)) as world:
            with world.dimension("overworld") as dimension:
                assert dimension.get_block(0, 0, 0) == block("minecraft:stone")

            again = world.dimension("overworld")
            assert again is not dimension
            assert again.get_block(0, 0, 0) == block("minecraft:stone")


class TestCopyChunk:
    """chunkが返したチャンクを、別の次元や別のワールドのsave_chunkへ渡す
    """

    @pytest.mark.parametrize("order", DIMENSION_ORDERS)
    def test_別の次元へ写したあと写し先を編集すると写し先だけが変わる(self, tmp_path, order):
        make_two_dimensions(tmp_path)

        with open_writable(tmp_path) as world:
            # 指定の順に次元を取得する
            dimensions = {name: world.dimension(name) for name in order}
            target = dimensions["the_nether"]
            target.save_chunk(dimensions["overworld"].chunk(0, 0))
            target.set_block(1, 0, 1, "minecraft:diamond_block")

        assert stored_block(tmp_path, 1, 1) == block("minecraft:stone")
        assert stored_block(tmp_path, 1, 1, "the_nether") == block("minecraft:diamond_block")
        assert stored_block(tmp_path, 0, 0, "the_nether") == block("minecraft:stone")

    @pytest.mark.parametrize("order", DIMENSION_ORDERS)
    def test_別の次元へ写したあと写し元を編集しても写し先は写した時点のまま(self, tmp_path, order):
        make_two_dimensions(tmp_path)

        with open_writable(tmp_path) as world:
            # 指定の順に次元を取得する
            dimensions = {name: world.dimension(name) for name in order}
            source = dimensions["overworld"]
            dimensions["the_nether"].save_chunk(source.chunk(0, 0))
            source.set_block(1, 0, 1, "minecraft:diamond_block")

        assert stored_block(tmp_path, 1, 1) == block("minecraft:diamond_block")
        assert stored_block(tmp_path, 1, 1, "the_nether") == block("minecraft:stone")

    @pytest.mark.parametrize("first_closed", ["source", "target"])
    @pytest.mark.parametrize("edited", ["source", "target"])
    def test_別のワールドへ写したあとの編集は編集した側だけに保存される(
            self, tmp_path, edited, first_closed):
        make_world(tmp_path / "source", [(0, 0)])
        make_world(tmp_path / "target", [])
        write_chunk(tmp_path / "target", 0, 0, dirt_chunk_nbt())
        # 写し元と写し先のワールドを開き、それぞれのオーバーワールドを取得する
        worlds = {name: open_writable(tmp_path / name) for name in ("source", "target")}
        dimensions = {name: world.dimension("overworld") for name, world in worlds.items()}
        dimensions["target"].save_chunk(dimensions["source"].chunk(0, 0))
        dimensions[edited].set_block(1, 0, 1, "minecraft:diamond_block")

        # 指定の側を先に閉じる
        for name in sorted(worlds, key=lambda name: name != first_closed):
            worlds[name].close()

        expected = {"source": block("minecraft:stone"), "target": block("minecraft:stone")}
        expected[edited] = block("minecraft:diamond_block")

        # 編集した側だけが変わっている
        for name, state in expected.items():
            assert stored_block(tmp_path / name, 1, 1) == state, name

    @pytest.mark.parametrize("order", DIMENSION_ORDERS)
    def test_写し元の未保存の変更は写し元と写し先の両方に保存される(self, tmp_path, order):
        make_two_dimensions(tmp_path)

        with open_writable(tmp_path) as world:
            # 指定の順に次元を取得する
            dimensions = {name: world.dimension(name) for name in order}
            source = dimensions["overworld"]
            source.set_block(1, 0, 1, "minecraft:diamond_block")
            chunk = source.chunk(0, 0)

            dimensions["the_nether"].save_chunk(chunk)

            # 写し元の変更の印は残り、写し元のflushで書ける
            assert chunk.is_modified

        assert stored_block(tmp_path, 1, 1) == block("minecraft:diamond_block")
        assert stored_block(tmp_path, 1, 1, "the_nether") == block("minecraft:diamond_block")

    def test_別の次元へ位置を変えて写しても写し元は読んだ位置を覚えている(self, tmp_path):
        make_two_dimensions(tmp_path)

        with open_writable(tmp_path) as world:
            source = world.dimension("overworld")
            chunk = source.chunk(0, 0)
            chunk.raw.set_int("xPos", 5)

            world.dimension("the_nether").save_chunk(chunk)

            # 写し元で同じチャンクを書くと、元の位置のキャッシュから外れる
            source.save_chunk(chunk)
            assert source.chunk(0, 0) is not chunk


class TestIndependentCopy:
    """書き出したNBTは元と独立している
    """

    def test_to_nbtから作ったコンテナは元と独立している(self):
        original = PalettedContainer.filled(NbtString("minecraft:air"), 4096, 4)
        original.set(0, NbtString("minecraft:stone"))
        copy = PalettedContainer.from_nbt(original.to_nbt(), 4096, 4)

        copy.set(7, NbtString("minecraft:stone"))
        copy.set(5, NbtString("minecraft:dirt"))

        assert original.get(7) == NbtString("minecraft:air")
        assert original.get(5) == NbtString("minecraft:air")

    def test_from_nbtに渡した配列を書き換えてもコンテナは変わらない(self):
        source = PalettedContainer.filled(NbtString("minecraft:air"), 4096, 4)
        source.set(0, NbtString("minecraft:stone"))
        nbt = source.to_nbt()
        container = PalettedContainer.from_nbt(nbt, 4096, 4)

        nbt.get_long_array("data")[0] = 0

        assert container.get(0) == NbtString("minecraft:stone")

    def test_チャンクを書き換えても読み込みに使った配列は変わらない(self):
        nbt = chunk_nbt(0, 0)
        block_states = nbt.get_list("sections")[0].get_compound("block_states")
        block_states.set_long_array("data", [0] * 256)
        block_states.set("palette", string_list("minecraft:stone", "minecraft:dirt"))
        source = block_states.get_long_array("data")
        chunk = Chunk.from_nbt(nbt)

        chunk.set_block(0, 0, 0, "minecraft:dirt")

        assert chunk.get_block(0, 0, 0) == block("minecraft:dirt")
        assert source[0] == 0

    def test_チャンクとセクションのto_nbtは元と何も共有しない(self):
        nbt = chunk_nbt(0, 0)
        nbt.set("block_entities", compound_list(position_entry("minecraft:chest", 1, 2, 3)))
        chunk = Chunk.from_nbt(nbt)
        chunk.set_block(0, 0, 0, "minecraft:glass")

        written = chunk.to_nbt()
        written.set_int("xPos", 99)
        written.get_list("block_entities")[0].set_int("x", 99)
        written.get_list("sections")[0].get_compound("block_states").get_long_array("data")[0] = 0

        section = chunk.section(0).to_nbt()
        section.set_byte("Y", 9)
        section.get_compound("block_states").get_long_array("data")[0] = 0

        assert chunk.x == 0
        assert chunk.raw.get_list("block_entities")[0].get_int("x") == 1
        assert chunk.section(0).raw.get_byte("Y") == 0
        assert chunk.get_block(0, 0, 0) == block("minecraft:glass")

        duplicate = Chunk.from_nbt(chunk.to_nbt())
        duplicate.set_block(1, 2, 3, "minecraft:dirt")
        assert chunk.get_block(1, 2, 3) == block("minecraft:stone")
        assert len(chunk.raw.get_list("block_entities")) == 1


class TestPaletteCopy:
    """PalettedContainerは、渡したNBTや返したNBTと何も共有しない
    """

    def test_from_nbtは渡したパレットの要素を複製する(self):
        stairs = id_entry("minecraft:oak_stairs", "facing", "north")
        wrapper = NbtCompound()
        wrapper.set("", NbtString("minecraft:stone"))
        nbt = NbtCompound()
        nbt.set("palette", compound_list(wrapper, stairs))
        nbt.set_long_array("data", [0])

        container = PalettedContainer.from_nbt(nbt, 16, 4)

        # 渡したNBTを書き換えても、コンテナの中身は変わらない
        wrapper.get("").value = "minecraft:dirt"
        stairs.get_compound("properties").set_string("facing", "south")

        assert container.palette[0] == NbtString("minecraft:stone")
        assert container.palette[1] == id_entry("minecraft:oak_stairs", "facing", "north")

    @pytest.mark.parametrize("mixed", [False, True], ids=["compound", "mixed"])
    def test_to_nbtは返すパレットの要素を複製する(self, mixed):
        first = id_entry("minecraft:oak_stairs", "facing", "north")

        # 型の混ざったパレットは、包んだ中の要素も複製する
        if mixed:
            second = NbtString("minecraft:stone")
        else:
            second = id_entry("minecraft:chest", "facing", "west")

        container = PalettedContainer.filled(first, 16, 4)
        container.set(0, second)
        written = container.to_nbt()

        # 返したNBTを書き換えても、コンテナの中身は変わらない
        for entry in written.get_list("palette"):
            # 包みの中の文字列と、Compoundの中のプロパティを書き換える
            if "" in entry:
                entry.get("").value = "minecraft:dirt"
            else:
                entry.get_compound("properties").set_string("facing", "south")

        written.get_long_array("data")[0] = 0

        assert container.get(0) == second
        assert container.get(1) == id_entry("minecraft:oak_stairs", "facing", "north")

        # 渡したタグも書き換わらない
        if not mixed:
            assert second == id_entry("minecraft:chest", "facing", "west")

    def test_Chunkの読み書きはパレットを2回複製しない(self, monkeypatch):
        nbt = chunk_nbt(0, 0)
        copied = []
        original = NbtString.copy

        def counting(tag):
            copied.append(tag.value)
            return original(tag)

        monkeypatch.setattr(NbtString, "copy", counting)

        chunk = Chunk.from_nbt(nbt)
        assert copied == []

        chunk.to_nbt()
        # 生成段階と、2つのパレットの要素を1回ずつ
        assert sorted(copied) == ["minecraft:full", "minecraft:plains", "minecraft:stone"]


class TestPaletteOwnsNewEntries:
    """filled、fill、setは、パレットに足すタグだけを複製して持つ
    """

    @pytest.mark.parametrize("write", ["filled", "set", "fill"])
    def test_渡したタグをあとで書き換えても中身は変わらない(self, write):
        tag = id_entry("minecraft:oak_stairs", "facing", "north")

        # 指定の方法でタグを渡す
        if write == "filled":
            container = PalettedContainer.filled(tag, 16, 4)
        else:
            container = PalettedContainer.filled(NbtString("minecraft:air"), 16, 4)

            # setは1か所、fillは全体を書き換える
            if write == "set":
                container.set(3, tag)
            else:
                container.fill(tag)

        tag.get_compound("properties").set_string("facing", "south")

        assert container.get(3) == id_entry("minecraft:oak_stairs", "facing", "north")

    def test_パレットにある値は複製しない(self, monkeypatch):
        container = PalettedContainer.filled(id_entry("minecraft:chest", "facing", "west"), 16, 4)
        container.set(1, id_entry("minecraft:oak_stairs", "facing", "north"))
        first, second = container.palette[0], container.palette[1]
        copied = []
        original = NbtCompound.copy

        def counting(tag):
            copied.append(tag)
            return original(tag)

        monkeypatch.setattr(NbtCompound, "copy", counting)

        # 同じ値を渡しても、持っている要素を使い続ける
        container.set(0, id_entry("minecraft:oak_stairs", "facing", "north"))
        assert copied == []
        assert container.get(0) is second

        container.fill(id_entry("minecraft:oak_stairs", "facing", "north"))
        assert copied == []
        assert container.palette[0] is second
        assert container.get(5) is second
        assert first is not second

    def test_getとpaletteは持っているタグを返す(self):
        container = PalettedContainer.filled(id_entry("minecraft:chest", "facing", "west"), 16, 4)

        assert container.get(0) is container.palette[0]

    @pytest.mark.parametrize("data_version", [4440, 5023], ids=["name-properties", "palette-id"])
    def test_set_blockとset_biomeは作ったタグを複製しない(self, monkeypatch, data_version):
        chunk = Chunk.from_nbt(stone_chunk_nbt(data_version))
        copied = []

        # パレットに入る型の複製を数える
        for tag_type in (NbtString, NbtCompound):
            original = tag_type.copy

            def counting(tag, original=original):
                copied.append(tag)
                return original(tag)

            monkeypatch.setattr(tag_type, "copy", counting)

        chunk.set_block(1, 2, 3, "minecraft:oak_stairs[facing=north]")
        chunk.set_biome(1, 2, 3, "minecraft:desert")

        assert copied == []
        assert chunk.get_block(1, 2, 3) == block("minecraft:oak_stairs[facing=north]")
        assert chunk.get_biome(1, 2, 3) == "minecraft:desert"


def temporary_files(directory) -> list:
    """フォルダに残った一時ファイルの名前"""
    return sorted(name for name in os.listdir(str(directory)) if name.endswith(".tmp"))


def level_name_of(path) -> str:
    """level.datの形のファイルに書かれたワールド名"""
    return read_file(str(path)).tag.get_compound("Data").get_string("LevelName")


def make_named_world(directory) -> None:
    """ワールド名がbeforeのワールドを作る"""
    write_level(directory, 5023, {"LevelName": NbtString("before")})


def rename_and_save(world, name: str) -> None:
    """ワールド名を変えてsave_levelする"""
    world.level.data.set_string("LevelName", name)
    world.save_level()


class TestSaveLevel:
    """save_levelの置き換え
    """

    def test_level_datを置き換えて前の内容をlevel_dat_oldに残す(self, tmp_path):
        make_named_world(tmp_path)

        with open_writable(tmp_path) as world:
            rename_and_save(world, "first")
            assert level_name_of(tmp_path / "level.dat") == "first"
            assert level_name_of(tmp_path / "level.dat_old") == "before"
            rename_and_save(world, "second")

        assert level_name_of(tmp_path / "level.dat") == "second"
        assert level_name_of(tmp_path / "level.dat_old") == "first"
        assert temporary_files(tmp_path) == []

    def test_level_dat_oldを作ってからlevel_datを置き換えてフォルダを同期する(self, tmp_path, monkeypatch):
        # Windowsはフォルダを開いて同期できない
        if os.name == "nt":
            pytest.skip("フォルダを同期できない環境")

        make_named_world(tmp_path)
        events = []
        real_replace, real_sync = os.replace, _files._sync

        def recording_replace(source, destination):
            # 一時ファイルの名前は、置き換え先の名前に重ならない文字列を足したもの
            assert source != str(destination) + ".tmp" and source.endswith(".tmp")
            events.append(os.path.basename(destination))
            real_replace(source, destination)

        def recording_sync(descriptor):
            # フォルダの同期だけを記録する
            if stat.S_ISDIR(os.fstat(descriptor).st_mode):
                events.append("sync")

            real_sync(descriptor)

        with open_writable(tmp_path) as world:
            monkeypatch.setattr(os, "replace", recording_replace)
            monkeypatch.setattr(_files, "_sync", recording_sync)
            rename_and_save(world, "after")
            monkeypatch.undo()

        assert events == ["level.dat_old", "level.dat", "sync"]

    def test_書き込み禁止でも何度でも保存できる(self, tmp_path):
        make_named_world(tmp_path)

        with open_writable(tmp_path) as world:
            rename_and_save(world, "first")
            os.chmod(str(tmp_path / "level.dat"), 0o444)
            os.chmod(str(tmp_path / "level.dat_old"), 0o444)
            rename_and_save(world, "second")
            rename_and_save(world, "third")

        assert level_name_of(tmp_path / "level.dat") == "third"
        assert level_name_of(tmp_path / "level.dat_old") == "second"
        assert temporary_files(tmp_path) == []

    def test_新しく作るlevel_dat_oldはlevel_datの権限を引き継ぐ(self, tmp_path):
        # Windowsの権限は読み取り専用の属性だけ
        if os.name == "nt":
            pytest.skip("POSIXの権限が無い環境")

        make_named_world(tmp_path)
        os.chmod(str(tmp_path / "level.dat"), 0o600)

        with open_writable(tmp_path) as world:
            rename_and_save(world, "after")

        assert stat.S_IMODE(os.stat(str(tmp_path / "level.dat_old")).st_mode) == 0o600

    @pytest.mark.parametrize("fails", [False, True], ids=["saved", "failed"])
    def test_Windowsでは読み取り専用の属性を外して置き換えたあと付け直す(self, tmp_path, monkeypatch, fails):
        make_named_world(tmp_path)
        changed = []
        real_replace, real_chmod = os.replace, os.chmod

        def chmod(path, mode):
            changed.append((os.path.basename(path), mode))
            real_chmod(path, mode)

        def replace(source, destination):
            # 失敗する場合は、置き換える直前にエラーを出す
            if fails:
                raise OSError("置き換えられない")

            real_replace(source, destination)

        with open_writable(tmp_path) as world:
            rename_and_save(world, "first")
            os.chmod(str(tmp_path / "level.dat"), 0o444)
            os.chmod(str(tmp_path / "level.dat_old"), 0o444)
            # Windowsとして動かし、属性の変更を記録する
            monkeypatch.setattr(os, "name", "nt")
            monkeypatch.setattr(os, "chmod", chmod)
            monkeypatch.setattr(os, "replace", replace)

            # 置き換えに失敗しても、属性は付け直す
            if fails:
                assert error_code(world.save_level) == ErrorCode.IO
            else:
                rename_and_save(world, "second")

            monkeypatch.undo()

        writable = stat.S_IREAD | stat.S_IWRITE
        assert changed == [("level.dat_old", writable), ("level.dat", writable),
                           ("level.dat_old", stat.S_IREAD), ("level.dat", stat.S_IREAD)]

    @pytest.mark.parametrize("name", ["level.dat", "level.dat_old"])
    def test_空のフォルダがあればIOになり何も変えない(self, tmp_path, name):
        make_named_world(tmp_path)

        with open_writable(tmp_path) as world:
            rename_and_save(world, "first")
            os.remove(str(tmp_path / name))
            os.mkdir(str(tmp_path / name))
            # フォルダでないほうの内容を覚えておく
            before = {other: (tmp_path / other).read_bytes()
                      for other in ("level.dat", "level.dat_old") if other != name}

            assert error_code(lambda: rename_and_save(world, "second")) == ErrorCode.IO

        assert (tmp_path / name).is_dir()
        assert os.listdir(str(tmp_path / name)) == []

        # もう一方のファイルは変わらない
        for other, content in before.items():
            assert (tmp_path / other).read_bytes() == content

        assert temporary_files(tmp_path) == []

    @pytest.mark.parametrize("kind", ["file", "read_only_file", "folder", "link"])
    def test_level_dat_tmpという名前のものには触らない(self, tmp_path, kind):
        make_named_world(tmp_path)
        leftover = tmp_path / "level.dat.tmp"
        target = tmp_path / "linked"

        # 種類ごとに、level.dat.tmpを置く
        if kind == "folder":
            leftover.mkdir()
        # 別のファイルを指すリンクを置く
        elif kind == "link":
            target.write_bytes(b"keep")

            try:
                os.symlink(str(target), str(leftover))
            except (OSError, NotImplementedError):
                pytest.skip("シンボリックリンクを作れない環境")
        else:
            leftover.write_bytes(b"keep")

            # 書き込み禁止にする種類では権限を外す
            if kind == "read_only_file":
                leftover.chmod(0o444)

        with open_writable(tmp_path) as world:
            rename_and_save(world, "after")

        assert level_name_of(tmp_path / "level.dat") == "after"

        # 前からあったものは種類ごとにそのまま残る
        if kind == "folder":
            assert leftover.is_dir()
        else:
            assert leftover.read_bytes() == b"keep"

        assert leftover.is_symlink() == (kind == "link")

    def test_リンクはリンクを残してリンク先を置き換える(self, tmp_path):
        world_path = tmp_path / "world"
        real = tmp_path / "real"
        make_named_world(world_path)
        real.mkdir()
        os.rename(str(world_path / "level.dat"), str(real / "level.dat"))
        (real / "backup").write_bytes(b"old")

        try:
            os.symlink(str(real / "level.dat"), str(world_path / "level.dat"))
            os.symlink(os.path.join("..", "real", "backup"), str(world_path / "level.dat_old"))
        except (OSError, NotImplementedError):
            pytest.skip("シンボリックリンクを作れない環境")

        with open_writable(world_path) as world:
            rename_and_save(world, "after")

        assert (world_path / "level.dat").is_symlink()
        assert (world_path / "level.dat_old").is_symlink()
        assert level_name_of(real / "level.dat") == "after"
        assert level_name_of(real / "backup") == "before"
        assert temporary_files(world_path) == [] and temporary_files(real) == []

    def test_権限を引き継ぐ(self, tmp_path):
        # POSIXの権限が無い環境では確かめない
        if os.name == "nt":
            pytest.skip("POSIXの権限が無い環境")

        make_named_world(tmp_path)
        os.chmod(str(tmp_path / "level.dat"), 0o640)
        (tmp_path / "level.dat_old").write_bytes(b"old")
        os.chmod(str(tmp_path / "level.dat_old"), 0o604)

        with open_writable(tmp_path) as world:
            rename_and_save(world, "after")

        assert stat.S_IMODE(os.stat(str(tmp_path / "level.dat")).st_mode) == 0o640
        assert stat.S_IMODE(os.stat(str(tmp_path / "level.dat_old")).st_mode) == 0o604

    def test_level_datが消えていれば新しく作る(self, tmp_path):
        make_named_world(tmp_path)

        with open_writable(tmp_path) as world:
            os.remove(str(tmp_path / "level.dat"))
            rename_and_save(world, "after")

        assert level_name_of(tmp_path / "level.dat") == "after"
        assert not (tmp_path / "level.dat_old").exists()

    def test_Windowsではlevel_datの名前の変更をやり直す(self, tmp_path, monkeypatch):
        make_named_world(tmp_path)
        real_replace = os.replace
        attempts = []

        def busy_once(source, destination):
            attempts.append(os.path.basename(destination))

            # 名前ごとの最初の1回は、ほかのプログラムが開いているものとして失敗させる
            if attempts.count(attempts[-1]) == 1:
                error = PermissionError(13, "使用中")
                error.winerror = 32
                raise error

            real_replace(source, destination)

        with open_writable(tmp_path) as world:
            monkeypatch.setattr(os, "replace", busy_once)
            monkeypatch.setattr(_files, "_is_windows", lambda: True)
            monkeypatch.setattr(_files, "_sleep", lambda seconds: None)
            rename_and_save(world, "after")
            monkeypatch.undo()

        assert attempts == ["level.dat_old", "level.dat_old", "level.dat", "level.dat"]
        assert level_name_of(tmp_path / "level.dat") == "after"

    def test_level_datが無くてもlevel_dat_oldがフォルダならIOになる(self, tmp_path):
        make_named_world(tmp_path)

        with open_writable(tmp_path) as world:
            os.remove(str(tmp_path / "level.dat"))
            os.mkdir(str(tmp_path / "level.dat_old"))

            assert error_code(lambda: rename_and_save(world, "after")) == ErrorCode.IO

        # 何も変えない
        assert not (tmp_path / "level.dat").exists()
        assert (tmp_path / "level.dat_old").is_dir()
        assert temporary_files(tmp_path) == []

    @pytest.mark.parametrize("failing", ["level.dat", "level.dat_old"])
    def test_置き換えに失敗しても一時ファイルを残さない(self, tmp_path, monkeypatch, failing):
        make_named_world(tmp_path)
        before = (tmp_path / "level.dat").read_bytes()
        real_replace = os.replace

        def fail_replace(source, destination):
            # 指定のファイルへの名前の変更だけを失敗させる
            if os.path.basename(destination) == failing:
                raise OSError("置き換えられない")

            real_replace(source, destination)

        with open_writable(tmp_path) as world:
            monkeypatch.setattr(os, "replace", fail_replace)

            assert error_code(lambda: rename_and_save(world, "after")) == ErrorCode.IO

            monkeypatch.undo()

        assert (tmp_path / "level.dat").read_bytes() == before
        assert temporary_files(tmp_path) == []

    def test_内容を書き出せなければ一時ファイルを残さない(self, tmp_path, monkeypatch):
        make_named_world(tmp_path)

        def fail(descriptor):
            raise OSError("同期できない")

        with open_writable(tmp_path) as world:
            monkeypatch.setattr(_files, "_sync", fail)

            assert error_code(world.save_level) == ErrorCode.IO

            monkeypatch.undo()

        assert temporary_files(tmp_path) == []

    def test_後始末に失敗しても元のエラーを知らせる(self, tmp_path, monkeypatch):
        make_named_world(tmp_path)

        def fail_replace(source, destination):
            raise OSError("置き換えられない")

        def fail_remove(path):
            raise OSError("消せない")

        with open_writable(tmp_path) as world:
            monkeypatch.setattr(os, "replace", fail_replace)
            monkeypatch.setattr(os, "remove", fail_remove)

            with pytest.raises(SpringNbtError) as error:
                world.save_level()

            monkeypatch.undo()

        assert error.value.code == ErrorCode.IO
        assert str(error.value.__cause__) == "置き換えられない"


class TestSpecialLevelFile:
    """level.datが通常のファイルでないワールド
    FIFOを開いて止まらない
    """

    @pytest.mark.parametrize("writable", [False, True], ids=["read-only", "writable"])
    @pytest.mark.parametrize("kind", SPECIAL_KINDS)
    def test_level_datが通常のファイルでなければ開くとIOになる(self, tmp_path, kind, writable):
        make_special_file(tmp_path / "level.dat", kind)
        options = WorldOpenOptions(writable=writable)

        code = finishes_within(lambda: error_code(lambda: MinecraftWorld.open(str(tmp_path), options)))

        assert code == ErrorCode.IO

    def test_開いたあとでlevel_datがFIFOになっても保存は止まらない(self, tmp_path):
        make_named_world(tmp_path)

        with open_writable(tmp_path) as world:
            os.remove(str(tmp_path / "level.dat"))
            make_special_file(tmp_path / "level.dat", "fifo")
            finishes_within(lambda: rename_and_save(world, "after"))

        # 読めない中身はlevel.dat_oldへ写さず、通常のファイルに置き換える
        assert level_name_of(tmp_path / "level.dat") == "after"
        assert not (tmp_path / "level.dat_old").exists()


class TestSessionLock:
    """session.lock
    """

    def test_レコードロックで持たれていると書き込みで開けない(self, tmp_path):
        pytest.importorskip("fcntl")
        make_world(tmp_path, [(0, 0)])
        lock_path = tmp_path / "session.lock"
        lock_path.write_bytes(b"x")

        # Minecraftと同じPOSIXのレコードロックを、別のプロセスで持つ
        holder = subprocess.Popen(
            [sys.executable, "-c",
             "import fcntl, sys\n"
             "handle = open(sys.argv[1], 'r+b')\n"
             "fcntl.lockf(handle.fileno(), fcntl.LOCK_EX)\n"
             "print('locked', flush=True)\n"
             "sys.stdin.read()\n",
             str(lock_path)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE)

        try:
            assert holder.stdout.readline().strip() == b"locked"
            options = WorldOpenOptions(writable=True)
            code = error_code(lambda: MinecraftWorld.open(str(tmp_path), options))
            assert code == ErrorCode.IO
        finally:
            holder.stdin.close()
            holder.wait()

        # 解放されれば開ける
        MinecraftWorld.open(str(tmp_path), WorldOpenOptions(writable=True)).close()


class TestLayout:
    """level.datと次元
    """

    def test_26_1より前でもData_spawnがあればそこから読む(self, tmp_path):
        spawn = NbtCompound()
        spawn.set("pos", NbtIntArray([467, 4, -120]))
        spawn.set_string("dimension", "minecraft:the_end")
        write_level(tmp_path, 4671, {"spawn": spawn})

        with MinecraftWorld.open(str(tmp_path)) as world:
            assert world.level.spawn_pos == [467, 4, -120]
            assert world.level.spawn_dimension == "minecraft:the_end"

    def test_次元はregionなどを持つフォルダを下までたどって探す(self, tmp_path):
        write_level(tmp_path)
        root = tmp_path / "dimensions"

        for folder in ("minecraft/overworld/region", "mypack/sub/dim/region", "mypack/a/region",
                       "mypack/a/b/entities", "mypack/c/poi", "mypack/d/data",
                       "mypack/a/region/nested/region", "mypack/empty"):
            (root / folder).mkdir(parents=True)

        with MinecraftWorld.open(str(tmp_path)) as world:
            assert world.dimension_ids() == [
                "minecraft:overworld", "mypack:a", "mypack:a/b", "mypack:c", "mypack:d",
                "mypack:sub/dim"]
            assert world.dimension("mypack:sub/dim").directory == str(
                root / "mypack" / "sub" / "dim")
            assert world.dimension("mypack:sub") is None
            assert world.dimension("mypack:empty") is None
            assert world.dimension("mypack:a/region/nested") is None
            assert world.dimension("minecraft:the_nether") is None

    def test_上の階層を指すリンクはたどらない(self, tmp_path):
        body = tmp_path / "world"
        write_level(body)
        space = body / "dimensions" / "mypack"
        (space / "a" / "region").mkdir(parents=True)

        # シンボリックリンクを作れない環境では確かめない
        try:
            os.symlink(str(space), str(space / "a" / "back"), target_is_directory=True)
            # ワールドを開くパスとリンク先の綴りが違っても、同じフォルダとみなす
            os.symlink(str(body), str(tmp_path / "alias"), target_is_directory=True)
            # dimensions/より上を指すリンクもたどらない
            os.symlink(str(body), str(space / "world-link"), target_is_directory=True)
            os.symlink(str(tmp_path), str(space / "parent-link"), target_is_directory=True)
            os.symlink(str(body / "dimensions"), str(body / "dimensions" / "self"),
                       target_is_directory=True)
        except OSError:
            pytest.skip("シンボリックリンクを作れない")

        # たどると次元に見えるフォルダを、上の階層に置く
        (body / "backup" / "region").mkdir(parents=True)
        (tmp_path / "neighbour" / "region").mkdir(parents=True)

        with MinecraftWorld.open(str(tmp_path / "alias")) as world:
            assert world.dimension_ids() == ["mypack:a"]

    def test_player_idsは小文字のdatで終わる通常のファイルだけを返す(self, tmp_path):
        write_level(tmp_path)
        players = tmp_path / "players" / "data"
        players.mkdir(parents=True)
        root = NbtCompound()
        root.set_int("Health", 20)
        write_file(str(players / "a.dat"), NamedTag("", root))
        write_file(str(players / "x.DAT"), NamedTag("", root))
        (players / "dir.dat").mkdir()

        with MinecraftWorld.open(str(tmp_path)) as world:
            assert world.player_ids() == ["a"]
            assert world.player("dir") is None

    def test_リンク先の無いリンクは通常のファイルとみなさない(self, tmp_path):
        write_level(tmp_path)
        players = tmp_path / "players" / "data"
        players.mkdir(parents=True)
        data = tmp_path / "data" / "minecraft"
        data.mkdir(parents=True)
        root = NbtCompound()
        root.set_int("Health", 20)
        write_file(str(players / "a.dat"), NamedTag("", root))

        # シンボリックリンクを作れない環境では確かめない
        try:
            os.symlink(str(players / "a.dat"), str(players / "link.dat"))
            os.symlink(str(players / "nowhere"), str(players / "gone.dat"))
            os.symlink(str(players), str(players / "folder.dat"), target_is_directory=True)
            os.symlink(str(data / "nowhere"), str(data / "gone.dat"))
        except OSError:
            pytest.skip("シンボリックリンクを作れない")

        with MinecraftWorld.open(str(tmp_path)) as world:
            assert world.player_ids() == ["a", "link"]
            assert world.player("link").get_int("Health") == 20
            assert world.player("gone") is None
            assert world.player("folder") is None
            assert world.data_file("gone") is None

    def test_閉じたワールドの呼び出しはINVALID_ARGUMENT(self, tmp_path):
        make_world(tmp_path, [(0, 0)])
        world = open_writable(tmp_path)
        dimension = world.dimension("overworld")
        world.close()

        actions = [
            world.player_ids,
            lambda: world.player("a"),
            world.dimension_ids,
            lambda: world.data_file("weather"),
            lambda: world.dimension("overworld"),
            world.save_level,
            lambda: dimension.data_file("raids"),
            lambda: dimension.chunk(0, 0),
        ]

        for action in actions:
            assert error_code(action) == ErrorCode.INVALID_ARGUMENT


def link_or_skip(target, link) -> None:
    """フォルダへのリンクを作る
    作れない環境ではテストを飛ばす
    """
    try:
        os.symlink(str(target), str(link), target_is_directory=True)
    except (OSError, NotImplementedError):
        pytest.skip("シンボリックリンクを作れない環境")


def make_linked_dimensions(directory) -> str:
    """上の階層を指すリンクと、ほかの場所を指すリンクを持つワールドを作り、ワールドのパスを返す"""
    world = directory / "world"
    write_level(world)
    mod = world / "dimensions" / "mod"
    os.makedirs(str(world / "dimensions" / "minecraft" / "overworld" / "region"))
    os.makedirs(str(mod / "real" / "region"))
    os.makedirs(str(directory / "outside" / "region"))
    link_or_skip(world, world / "dimensions" / "up")
    link_or_skip(directory, world / "dimensions" / "above")
    link_or_skip(mod, mod / "real" / "back")
    link_or_skip(mod, mod / "self")
    link_or_skip(mod / "real", mod / "alias")
    link_or_skip(directory / "outside", mod / "outside")
    return str(world)


class TestDimensionLinks:
    """dimension_idsとdimensionが、同じ次元を同じように扱う
    """

    def test_dimension_idsが返すIDはすべて開ける(self, tmp_path):
        with MinecraftWorld.open(make_linked_dimensions(tmp_path)) as world:
            ids = world.dimension_ids()

            assert ids == ["minecraft:overworld", "mod:alias", "mod:outside", "mod:real"]

            # 返したIDは1つずつ開ける
            for dimension_id in ids:
                assert world.dimension(dimension_id) is not None

    @pytest.mark.parametrize("dimension_id", [
        "up:dimensions/minecraft/overworld",
        "above:world/dimensions/minecraft/overworld",
        "mod:self/real",
        "mod:real/back/real",
        "mod:alias/back/real",
    ])
    def test_上の階層を指すリンクを通るIDは無いものとする(self, tmp_path, dimension_id):
        with MinecraftWorld.open(make_linked_dimensions(tmp_path)) as world:
            assert world.dimension(dimension_id) is None

    @pytest.mark.parametrize("dimension_id", [
        "Minecraft:overworld", "minecraft:Overworld", "mod:REAL", "mod:real/", "mod:/real",
    ])
    def test_dimension_idsに無い書き方のIDは開けない(self, tmp_path, dimension_id):
        with MinecraftWorld.open(make_linked_dimensions(tmp_path)) as world:
            assert world.dimension(dimension_id) is None

    def test_名前にコロンを含む名前空間のフォルダは数えない(self, tmp_path):
        write_level(tmp_path)

        # Windowsなど、コロンを含む名前を作れない環境では確かめない
        try:
            os.makedirs(str(tmp_path / "dimensions" / "a:b" / "c" / "region"))
        except OSError:
            pytest.skip("コロンを含む名前のフォルダを作れない環境")

        with MinecraftWorld.open(str(tmp_path)) as world:
            assert world.dimension_ids() == []


    @pytest.mark.parametrize("target", [("..", "NS"), ("..", "..", "DIMENSIONS"), ("..", "..", "..", "WORLD")],
                             ids=["namespace", "dimensions", "world"])
    def test_大文字小文字を変えて上の階層を指すリンクはたどらない(self, tmp_path, target):
        world_path = tmp_path / "world"
        write_level(world_path)
        namespace = world_path / "dimensions" / "ns"
        os.makedirs(str(namespace / "real" / "region"))
        os.makedirs(str(namespace / "a" / "b" / "region"))
        # 大文字と小文字を区別するファイルシステムでは、リンク先の無いリンクになる
        # Windowsのリンク先はOSの区切りで書く
        link_or_skip(os.path.join(*target), namespace / "loop")

        with MinecraftWorld.open(str(world_path)) as world:
            assert world.dimension_ids() == ["ns:a/b", "ns:real"]
            assert world.dimension("ns:loop/real") is None

    @pytest.mark.parametrize("dimension_id", [
        "ns:..", "ns:.", "ns:real/", "ns:/real", "ns:a//b", "my:", ":real", "..:real", ".:real",
        "ns:real/../real", "a/b:real",
    ])
    def test_空の部分や点を含むIDはフォルダを調べる前に無いものとする(self, tmp_path, dimension_id):
        write_level(tmp_path)
        os.makedirs(str(tmp_path / "dimensions" / "ns" / "real" / "region"))

        with MinecraftWorld.open(str(tmp_path)) as world:
            deny_or_skip(tmp_path / "dimensions", 0o000)

            try:
                assert world.dimension(dimension_id) is None
            finally:
                os.chmod(str(tmp_path / "dimensions"), 0o755)


def deny_or_skip(path, mode: int) -> None:
    """フォルダの権限を変える
    権限による制限が効かない環境（rootやWindowsなど）ではテストを飛ばす
    呼び出し側で権限を戻すこと
    """
    os.chmod(str(path), mode)

    try:
        os.stat(os.path.join(str(path), "missing"))
    except PermissionError:
        return
    except FileNotFoundError:
        pass

    os.chmod(str(path), 0o755)
    pytest.skip("この環境では権限による制限が効かない")


def deny_write_or_skip(path: str) -> None:
    """ファイルを書き込み禁止にする
    権限による制限が効かない環境（rootなど）ではテストを飛ばす
    """
    os.chmod(path, 0o444)

    # rootなどは書き込み禁止が効かない
    if os.access(path, os.W_OK):
        os.chmod(path, 0o644)
        pytest.skip("この環境では権限による制限が効かない")


def make_data_world(directory) -> None:
    """次元、データファイル、プレイヤーを持つ26.3のワールドを作る"""
    make_world(directory, [(0, 0)])
    named = NamedTag("", chunk_nbt(0, 0))

    # 付随データとプレイヤーのファイルを置く
    for parts in (("data", "minecraft", "a.dat"), ("players", "data", "u.dat"),
                  ("dimensions", "minecraft", "overworld", "data", "minecraft", "b.dat")):
        os.makedirs(os.path.join(str(directory), *parts[:-1]), exist_ok=True)
        write_file(os.path.join(str(directory), *parts), named)


class TestWithoutPermission:
    """権限が無くて調べられないフォルダは、無いものとしない
    """

    @pytest.mark.parametrize("folder, action", [
        ("dimensions/minecraft", lambda world: world.dimension("minecraft:overworld")),
        ("dimensions/minecraft", lambda world: world.dimension_ids()),
        ("dimensions/minecraft/overworld", lambda world: world.dimension("minecraft:overworld")),
        ("dimensions/minecraft/overworld", lambda world: world.dimension_ids()),
        ("dimensions", lambda world: world.dimension("minecraft:overworld")),
        ("data", lambda world: world.data_file("a")),
        ("data/minecraft", lambda world: world.data_file("a")),
        ("players", lambda world: world.player_ids()),
        ("players", lambda world: world.player("u")),
        ("players/data", lambda world: world.player_ids()),
        ("players/data", lambda world: world.player("u")),
    ])
    def test_調べられないフォルダはIOになる(self, tmp_path, folder, action):
        make_data_world(tmp_path)

        with MinecraftWorld.open(str(tmp_path)) as world:
            deny_or_skip(tmp_path / folder, 0o000)

            try:
                assert error_code(lambda: action(world)) == ErrorCode.IO
            finally:
                os.chmod(str(tmp_path / folder), 0o755)

    def test_一覧は読めても調べられないプレイヤーのフォルダはIOになる(self, tmp_path):
        make_data_world(tmp_path)
        folder = tmp_path / "players" / "data"

        with MinecraftWorld.open(str(tmp_path)) as world:
            deny_or_skip(folder, 0o444)

            try:
                assert error_code(world.player_ids) == ErrorCode.IO
            finally:
                os.chmod(str(folder), 0o755)

    @pytest.mark.parametrize("action", [
        lambda dimension: dimension.region_folder(),
        lambda dimension: dimension.entity_folder(),
        lambda dimension: dimension.poi_folder(),
        lambda dimension: dimension.chunk(0, 0),
        lambda dimension: dimension.chunk_positions(),
        lambda dimension: dimension.data_file("b"),
    ], ids=["region", "entities", "poi", "chunk", "chunk_positions", "data_file"])
    def test_調べられない次元の中のフォルダはIOになる(self, tmp_path, action):
        make_data_world(tmp_path)
        folder = tmp_path / "dimensions" / "minecraft" / "overworld"

        with MinecraftWorld.open(str(tmp_path)) as world:
            dimension = world.dimension("minecraft:overworld")
            deny_or_skip(folder, 0o000)

            try:
                assert error_code(lambda: action(dimension)) == ErrorCode.IO
            finally:
                os.chmod(str(folder), 0o755)

    def test_無いファイルや途中がファイルのパスは今までどおり無いものとする(self, tmp_path):
        make_data_world(tmp_path)
        (tmp_path / "dimensions" / "plain").write_bytes(b"x")

        with MinecraftWorld.open(str(tmp_path)) as world:
            assert world.data_file("missing") is None
            assert world.data_file("a.dat/b") is None
            assert world.data_file("x" * 1000) is None
            assert world.data_file("a\0b") is None
            assert world.player("\ud800") is None
            assert world.dimension("plain:x") is None


def single_palette_nbt() -> NbtCompound:
    """パレットが1要素で、dataの無いコンテナのNBTを作る"""
    nbt = NbtCompound()
    nbt.set("palette", string_list("minecraft:air"))
    return nbt


class TestBitWidth:
    """ビット幅と寛容な読み方
    """

    def test_ビット幅が1から31の外ならINVALID_ARGUMENT(self):
        container = NbtCompound()
        container.set("palette", string_list("minecraft:air"))
        actions = [
            lambda: BitStorage.create(0, 16),
            lambda: BitStorage.create(32, 16),
            lambda: BitStorage.from_longs([], 0, 16),
            lambda: BitStorage.from_longs([], 65, 16),
            lambda: BitStorage.from_longs([0] * 16, 32, 16),
            lambda: PalettedContainer.from_nbt(container, 64, 0),
            lambda: PalettedContainer.from_nbt(container, 64, 32),
            lambda: PalettedContainer.filled(NbtString("minecraft:air"), 64, 0),
            lambda: PalettedContainer.filled(NbtString("minecraft:air"), 64, 32),
        ]

        for action in actions:
            assert error_code(action) == ErrorCode.INVALID_ARGUMENT

    @pytest.mark.parametrize("bits, entry_count", [
        (0, 16),
        (-1, 16),
        (32, 16),
        (64, 16),
        (4, -1),
        (4, 2147483648),
        (31, 10 ** 30),
        (4, 10 ** 5000),
    ], ids=["zero", "negative", "32", "64", "negative-count", "just-too-large", "huge", "5001-digits"])
    def test_long_countは求められない引数をINVALID_ARGUMENTにする(self, bits, entry_count):
        assert error_code(lambda: BitStorage.long_count(bits, entry_count)) == ErrorCode.INVALID_ARGUMENT

    def test_long_countは収まる最大の要素数まで返す(self):
        assert BitStorage.long_count(1, INT_MAX) == 33554432
        assert BitStorage.long_count(31, INT_MAX) == 1073741824
        assert BitStorage.long_count(4, 0) == 0
        assert BitStorage.long_count(31, 3) == 2

    @pytest.mark.parametrize("action", [
        lambda: BitStorage.create(4, -1),
        lambda: BitStorage.create(4, -100),
        lambda: BitStorage.from_longs([], 4, -1),
        lambda: BitStorage.from_longs([], 4, -1, True),
        lambda: BitStorage.create(1, 10 ** 30),
        lambda: BitStorage.from_longs([0], 1, 10 ** 30),
    ], ids=["create", "create-100", "from_longs", "lenient", "create-huge", "from_longs-huge"])
    def test_要素数が扱えなければINVALID_ARGUMENT(self, action):
        assert error_code(action) == ErrorCode.INVALID_ARGUMENT

    # 外れた要素数は確保する前に断る
    # 確保してしまう不具合があっても大きなメモリを使わないよう、createは幅1で確かめる
    @pytest.mark.parametrize("entry_count", [-1, 2147483648, 2 ** 63, 10 ** 5000, 1.5, True, None],
                             ids=["negative", "just-too-large", "huge", "5001-digits", "float",
                                  "bool", "none"])
    @pytest.mark.parametrize("action", [
        lambda count: BitStorage.create(1, count),
        lambda count: BitStorage.from_longs([], 4, count),
        lambda count: BitStorage.from_longs([], 4, count, True),
        lambda count: BitStorage.long_count(4, count),
        lambda count: PalettedContainer.filled(NbtString("minecraft:air"), count, 4),
        lambda count: PalettedContainer.from_nbt(single_palette_nbt(), count, 4),
    ], ids=["create", "from_longs", "lenient", "long_count", "filled", "from_nbt-without-data"])
    def test_要素数が0から2147483647の外ならINVALID_ARGUMENT(self, action, entry_count):
        assert error_code(lambda: action(entry_count)) == ErrorCode.INVALID_ARGUMENT

    def test_要素数の上限は受け付ける(self):
        filled = PalettedContainer.filled(NbtString("minecraft:air"), INT_MAX, 4)
        read = PalettedContainer.from_nbt(single_palette_nbt(), INT_MAX, 4)

        assert filled.entry_count == INT_MAX
        assert read.get(INT_MAX - 1) == NbtString("minecraft:air")

    def test_確保できない大きさはINVALID_ARGUMENT(self, monkeypatch):
        container = PalettedContainer.filled(NbtString("minecraft:air"), 16, 4)
        # 実際に大きなメモリを使わないよう、作れないことが分かる長さを要求させる
        monkeypatch.setattr(BitStorage, "_long_count_with", staticmethod(lambda *_: sys.maxsize))

        assert error_code(lambda: BitStorage.create(4, 16)) == ErrorCode.INVALID_ARGUMENT
        # パレットを2要素にすると、記憶域を確保することになる
        assert error_code(lambda: container.set(0, NbtString("minecraft:stone"))) == ErrorCode.INVALID_ARGUMENT

    def test_記憶域を確保できないsetはパレットを変えない(self, monkeypatch):
        container = PalettedContainer.filled(NbtString("minecraft:air"), 16, 4)
        monkeypatch.setattr(BitStorage, "_long_count_with", staticmethod(lambda *_: sys.maxsize))

        code = error_code(lambda: container.set(0, NbtString("minecraft:stone")))

        assert code == ErrorCode.INVALID_ARGUMENT
        assert list(container.palette) == [NbtString("minecraft:air")]

    def test_dataを写せない場合もINVALID_ARGUMENT(self):
        class Unallocatable(list):
            """写そうとするとメモリが足りなくなる並び"""

            def __iter__(self):
                raise MemoryError

        code = error_code(lambda: BitStorage.from_longs(Unallocatable([0]), 4, 16))

        assert code == ErrorCode.INVALID_ARGUMENT

    def test_幅31を読み書きできる(self):
        storage = BitStorage.create(31, 4)
        storage.set(0, INT_MAX)
        storage.set(1, 1)
        storage.set(3, INT_MAX - 1)

        reread = BitStorage.from_longs(storage.to_longs(), 31, 4)

        assert [reread.get(index) for index in range(4)] == [INT_MAX, 1, 0, INT_MAX - 1]

    def test_寛容モードは長さの合わないdataを本来の幅へ詰め直す(self):
        storage = BitStorage.create(5, 4096)
        storage.set(7, 1)
        nbt = NbtCompound()
        nbt.set_long_array("data", storage.to_longs())
        nbt.set("palette", string_list("minecraft:air", "minecraft:stone"))

        container = PalettedContainer.from_nbt(nbt, 4096, 4, True)
        assert container.bits_per_entry == 4
        assert container.get(7) == NbtString("minecraft:stone")
        container.set(0, NbtString("minecraft:stone"))
        written = container.to_nbt()

        assert len(written.get_long_array("data")) == 256
        reread = PalettedContainer.from_nbt(written, 4096, 4)
        assert reread.get(0) == NbtString("minecraft:stone")
        assert reread.get(7) == NbtString("minecraft:stone")
        assert reread.get(8) == NbtString("minecraft:air")

    @pytest.mark.parametrize("bits,index_one,expected", [
        (4, 2, "minecraft:forest"),
        (3, 1, "minecraft:desert"),
    ])
    def test_寛容モードは添字がパレットに収まる幅を選ぶ(self, bits, index_one, expected):
        storage = BitStorage.create(bits, 64)
        storage.set(1, index_one)
        nbt = NbtCompound()
        nbt.set_long_array("data", storage.to_longs())
        nbt.set("palette", string_list(
            "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"))

        container = PalettedContainer.from_nbt(nbt, 64, 1, True)

        assert container.bits_per_entry == 2
        assert container.get(0) == NbtString("minecraft:plains")
        assert container.get(1) == NbtString(expected)

    def test_寛容モードで幅によって中身が変わればMALFORMED_DATA(self):
        # ビット4だけが立つと、添字1の値が3bitでは2、4bitでは1になる
        longs = [0x10, 0, 0, 0]
        nbt = NbtCompound()
        nbt.set_long_array("data", longs)
        nbt.set("palette", string_list(
            "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"))

        code = error_code(lambda: PalettedContainer.from_nbt(nbt, 64, 1, True))
        assert code == ErrorCode.MALFORMED_DATA

        # BitStorageだけで読むときも、長さに合う3と4で中身が違うので読まない
        code = error_code(lambda: BitStorage.from_longs(longs, 2, 64, True))
        assert code == ErrorCode.MALFORMED_DATA

        # 長さが指定の幅と合っていれば、その幅で読む
        assert BitStorage.from_longs(longs, 4, 64, True).get(1) == 1

    @pytest.mark.parametrize("first", [0, 3])
    def test_寛容モードはどの幅でも中身が同じなら読む(self, first):
        # 添字0の下3bitだけなら、3bitでも4bitでも同じ中身になる
        longs = [first, 0, 0, 0]

        storage = BitStorage.from_longs(longs, 2, 64, True)

        # 合う幅のうち小さいほうで持つ
        assert storage.bits_per_entry == 3
        assert [storage.get(index) for index in range(64)] == [first] + [0] * 63

        # 4要素のパレットは本来2bitで2 longなので、4 longのdataは寛容な読み方になる
        nbt = NbtCompound()
        nbt.set_long_array("data", longs)
        nbt.set("palette", string_list(*["minecraft:biome_%d" % index for index in range(4)]))

        container = PalettedContainer.from_nbt(nbt, 64, 1, True)

        assert container.get(0) == NbtString("minecraft:biome_%d" % first)
        assert container.get(1) == NbtString("minecraft:biome_0")
        assert container.get(63) == NbtString("minecraft:biome_0")
        # 本来の幅へ詰め直して持つ
        assert container.bits_per_entry == 2
        assert len(container.to_nbt().get_long_array("data")) == 2

    def test_寛容モードは合う幅が多くても中身が同じなら読む(self):
        # 4096エントリが2048 longになる幅は、22から31まである
        storage = BitStorage.from_longs([0] * 2048, 4, 4096, True)

        assert storage.bits_per_entry == 22
        assert storage.get(4095) == 0

    def test_パレットの要素はタグの等値で比べる(self):
        first = NbtList(TagType.INT)
        first.append(NbtInt(1))
        second = NbtList(TagType.INT)
        second.append(NbtInt(2))
        left = NbtCompound()
        left.set_int_array("k", [1])
        right = NbtCompound()
        right.set_int_array("k", [2])

        for before, after in ((first, second), (NbtFloat(0.0), NbtFloat(-0.0)), (left, right)):
            container = PalettedContainer.filled(before, 64, 1)
            container.set(0, after)

            assert len(container.palette) == 2
            assert container.get(0) == after
            assert container.get(1) == before


class TestCuboidLimits:
    """座標の限界
    """

    def test_長さと体積は32bitを超える(self):
        box = Cuboid.of(INT_MIN, 0, 0, INT_MAX, 0, 0)

        assert box.size_x == 4294967296
        assert box.volume == 4294967296

    def test_体積が64bitに収まらなければINVALID_ARGUMENT(self):
        square = Cuboid.of(0, 0, 0, INT_MAX, INT_MAX, 0)
        too_large = Cuboid.of(0, INT_MIN, 0, INT_MAX, INT_MAX, 0)
        whole = Cuboid.of(INT_MIN, INT_MIN, INT_MIN, INT_MAX, INT_MAX, INT_MAX)

        assert square.volume == 4611686018427387904
        assert error_code(lambda: too_large.volume) == ErrorCode.INVALID_ARGUMENT
        assert error_code(lambda: whole.volume) == ErrorCode.INVALID_ARGUMENT

    def test_positionsは座標の上限で終わる(self):
        box = Cuboid.of(INT_MAX - 1, INT_MAX, INT_MAX, INT_MAX, INT_MAX, INT_MAX)
        found = []

        for position in box.positions():
            found.append(position.x)

            # 終わらない場合に備えて打ち切る
            if len(found) > 4:
                break

        assert found == [INT_MAX - 1, INT_MAX]
