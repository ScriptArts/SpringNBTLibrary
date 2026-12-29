"""ワールドとチャンクの、データを失わないための振る舞い

他言語版と同じ検証項目を持つ
"""

from __future__ import annotations

import os
import subprocess
import sys

import pytest

from spring_nbt_library import ErrorCode, SpringNbtError
from spring_nbt_library.anvil import RegionFile, RegionFileMode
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


def overworld_region(directory) -> str:
    """オーバーワールドのregion/のパス"""
    return os.path.join(str(directory), "dimensions", "minecraft", "overworld", "region")


def write_chunk(directory, slot_x: int, slot_z: int, nbt: NbtCompound) -> None:
    """オーバーワールドの指定の位置へチャンクを書く"""
    folder = overworld_region(directory)
    os.makedirs(folder, exist_ok=True)
    path = os.path.join(folder, "r.%d.%d.mca" % (slot_x >> 5, slot_z >> 5))

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as file:
        file.write_chunk(slot_x, slot_z, nbt)


def read_slot(directory, slot_x: int, slot_z: int) -> NbtCompound:
    """オーバーワールドの指定の位置のチャンクを読む"""
    path = os.path.join(overworld_region(directory), "r.%d.%d.mca" % (slot_x >> 5, slot_z >> 5))

    with RegionFile.open(path, RegionFileMode.READ_ONLY) as file:
        return file.read_chunk(slot_x, slot_z)


def make_world(directory, chunks) -> None:
    """指定の位置にチャンクを持つ26.3のワールドを作る"""
    write_level(directory)

    for chunk_x, chunk_z in chunks:
        write_chunk(directory, chunk_x, chunk_z, chunk_nbt(chunk_x, chunk_z))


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

    def test_save_chunkは書いたチャンクをキャッシュに置く(self, tmp_path):
        make_world(tmp_path, [(0, 0)])

        with open_writable(tmp_path) as world:
            dimension = world.dimension("overworld")
            assert dimension.get_block(1, 0, 1) == block("minecraft:stone")
            other = Chunk.from_nbt(dimension.region_folder().read_chunk(0, 0))
            other.set_block(1, 0, 1, "minecraft:dirt")

            dimension.save_chunk(other)

            assert not other.is_modified
            assert dimension.chunk(0, 0) is other
            assert dimension.get_block(1, 0, 1) == block("minecraft:dirt")
            dimension.set_block(2, 0, 2, "minecraft:glass")

        with MinecraftWorld.open(str(tmp_path)) as world:
            dimension = world.dimension("overworld")
            assert dimension.get_block(1, 0, 1) == block("minecraft:dirt")
            assert dimension.get_block(2, 0, 2) == block("minecraft:glass")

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

            assert dimension.chunk(5, 0) is chunk
            # 元の位置はディスクから読み直す
            assert dimension.chunk(0, 0) is not chunk
            chunk.set_block(1, 0, 1, "minecraft:dirt")

        assert read_slot(tmp_path, 0, 0) == untouched
        saved = Chunk.from_nbt(read_slot(tmp_path, 5, 0))
        assert saved.x == 5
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

    def test_閉じた次元は取り直すと使える(self, tmp_path):
        make_world(tmp_path, [(0, 0)])

        with MinecraftWorld.open(str(tmp_path)) as world:
            with world.dimension("overworld") as dimension:
                assert dimension.get_block(0, 0, 0) == block("minecraft:stone")

            again = world.dimension("overworld")
            assert again is not dimension
            assert again.get_block(0, 0, 0) == block("minecraft:stone")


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

    def test_寛容モードで幅が1つに決まらなければMALFORMED_DATA(self):
        nbt = NbtCompound()
        nbt.set_long_array("data", [0] * 4)
        nbt.set("palette", string_list(
            "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"))

        code = error_code(lambda: PalettedContainer.from_nbt(nbt, 64, 1, True))
        assert code == ErrorCode.MALFORMED_DATA

        # BitStorageだけで読むときは、長さに合う幅が3と4の2つあるので決まらない
        code = error_code(lambda: BitStorage.from_longs([0] * 4, 2, 64, True))
        assert code == ErrorCode.MALFORMED_DATA

        # 長さが指定の幅と合っていれば、その幅で読む
        assert BitStorage.from_longs([0] * 4, 4, 64, True).bits_per_entry == 4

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
