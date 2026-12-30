"""Anvilリージョンファイルの読み書き

他言語版と同じ検証項目を持つ
共通テストベクタによる言語間比較はspec/run-conformance.shが担当し、
ここではAPIの振る舞いを直接確かめる
"""

from __future__ import annotations

import errno
import gzip
import os
import re
import shutil
import stat
import struct
import sys
import threading
import zlib

import pytest

from special_files import SPECIAL_KINDS, finishes_within, make_special_file
from spring_nbt_library import TARGET_DATA_VERSION, ErrorCode, SpringNbtError
from spring_nbt_library.anvil import (
    SECTOR_SIZE,
    ChunkCompression,
    ChunkPos,
    RegionFile,
    RegionFileMode,
    RegionFolder,
    RawChunk,
    RegionPos,
)
from spring_nbt_library.anvil import _files
from spring_nbt_library.anvil import region as region_module
from spring_nbt_library.anvil.lz4 import decompress_lz4
from spring_nbt_library.nbt import (NamedTag, NbtByteArray, NbtCompound, NbtInt, NbtString,
                                    NbtWriteOptions, write_bytes)

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
VECTORS = os.path.join(REPO_ROOT, "spec", "testdata", "anvil")


def vector_dir(name: str) -> str:
    """共通テストベクタのディレクトリ"""
    path = os.path.join(VECTORS, name)

    if not os.path.isdir(path):
        raise AssertionError("テストベクタが見つからない: anvil/%s" % name)

    return path


@pytest.fixture
def work(tmp_path):
    """テストごとの一時ディレクトリ"""
    return str(tmp_path)


def copy_vector(name: str, work: str) -> str:
    """ベクタを一時ディレクトリへ複製し、書き込みテストで原本を汚さないようにする"""
    destination = os.path.join(work, name)
    shutil.copytree(vector_dir(name), destination)
    return destination


def sample_chunk(x: int, z: int) -> NbtCompound:
    chunk = NbtCompound()
    chunk.set("DataVersion", NbtInt(TARGET_DATA_VERSION))
    chunk.set("xPos", NbtInt(x))
    chunk.set("zPos", NbtInt(z))
    chunk.set("yPos", NbtInt(-4))
    chunk.set("Status", NbtString("minecraft:full"))
    return chunk


def incompressible(length: int):
    """圧縮しても縮まないバイト列を作る

    サイズを狙いどおりに制御できるようにするため
    """
    result = []
    state = 0x12345678

    # 線形合同法で疑似乱数を作る
    # テストの再現性を保つため、固定の種を使う
    for _ in range(length):
        state = ((state * 1664525) + 1013904223) & 0xFFFFFFFF
        value = state >> 24

        if value >= 128:
            value -= 256

        result.append(value)

    return result


# ---------------------------------------------------------------------------
# 座標計算
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("chunk_x,chunk_z,region_x,region_z,local_x,local_z", [
    (0, 0, 0, 0, 0, 0),
    (31, 31, 0, 0, 31, 31),
    (32, 32, 1, 1, 0, 0),
    (-1, -1, -1, -1, 31, 31),
    (-32, -32, -1, -1, 0, 0),
    (-33, -33, -2, -2, 31, 31),
])
def test_chunk_position_math_handles_negative_coordinates(
        chunk_x, chunk_z, region_x, region_z, local_x, local_z):
    position = ChunkPos(chunk_x, chunk_z)

    # 算術右シフトなので負の座標でも正しく求まる
    assert position.region() == RegionPos(region_x, region_z)
    assert position.local_x() == local_x
    assert position.local_z() == local_z
    assert position.index() == local_x + local_z * 32


def test_region_file_name_roundtrips():
    assert RegionPos(-1, 2).file_name() == "r.-1.2.mca"
    assert RegionPos.from_file_name("r.-1.2.mca") == RegionPos(-1, 2)

    # 形式が違うものは受け付けない
    assert RegionPos.from_file_name("r.0.0.mcr") is None
    assert RegionPos.from_file_name("region.mca") is None
    assert RegionPos.from_file_name("r.a.0.mca") is None


# ---------------------------------------------------------------------------
# 読み込み
# ---------------------------------------------------------------------------


def test_empty_region_has_no_chunks():
    with RegionFile.open(os.path.join(vector_dir("empty"), "r.0.0.mca")) as region:
        assert region.chunk_positions() == []
        assert not region.has_chunk(0, 0)
        assert region.read_chunk(0, 0) is None


def test_reads_single_chunk():
    with RegionFile.open(os.path.join(vector_dir("single_chunk"), "r.0.0.mca")) as region:
        assert region.chunk_positions() == [ChunkPos(0, 0)]
        assert region.has_chunk(0, 0)

        chunk = region.read_chunk(0, 0)
        assert chunk.get_int("DataVersion") == 5023
        assert chunk.get_string("Status") == "minecraft:full"
        assert region.timestamp(0, 0) == 1700000000


def test_reads_every_compression_scheme():
    with RegionFile.open(os.path.join(vector_dir("mixed_compression"), "r.0.0.mca")) as region:
        assert region.read_chunk_raw(0, 0).compression == ChunkCompression.GZIP
        assert region.read_chunk_raw(1, 0).compression == ChunkCompression.ZLIB
        assert region.read_chunk_raw(2, 0).compression == ChunkCompression.NONE

        # 方式が違っても中身は同じように読める
        for x in range(3):
            assert region.read_chunk(x, 0).get_int("xPos") == x


def test_reads_lz4_chunks():
    with RegionFile.open(os.path.join(vector_dir("lz4"), "r.0.0.mca")) as region:
        # 1ブロック / 2ブロック連結 / 無圧縮ブロック / 重なりのあるマッチ
        for x in range(4):
            assert region.read_chunk_raw(x, 0).compression == ChunkCompression.LZ4
            assert region.read_chunk(x, 0).get_int("xPos") == x

        # 同じバイトの繰り返しは、重なりのあるマッチとして詰められている
        assert region.read_chunk(3, 0).get_string("filler") == "A" * 4000


def test_rejects_lz4_block_with_broken_magic():
    with RegionFile.open(os.path.join(vector_dir("lz4_bad_magic"), "r.0.0.mca")) as region:
        with pytest.raises(SpringNbtError) as error:
            region.read_chunk(0, 0)

        assert error.value.code == ErrorCode.MALFORMED_DATA


def test_truncated_gzip_chunk_is_malformed_data(tmp_path):
    path = os.path.join(copy_vector("lz4", tmp_path), "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        # GZipのヘッダだけで本体が無い、途中で切れたチャンク
        truncated = bytes.fromhex("1f8b08000000000000ff")
        region.write_chunk_raw(0, 0, RawChunk(ChunkCompression.GZIP, truncated))

        with pytest.raises(SpringNbtError) as error:
            region.read_chunk(0, 0)

        assert error.value.code == ErrorCode.MALFORMED_DATA


def test_writing_lz4_is_rejected(tmp_path):
    path = os.path.join(copy_vector("lz4", tmp_path), "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        # LZ4は読み込みのみ対応なので、圧縮して書き出すことはできない
        chunk = region.read_chunk(0, 0)

        with pytest.raises(SpringNbtError) as error:
            region.write_chunk(0, 0, chunk, ChunkCompression.LZ4)

        assert error.value.code == ErrorCode.UNSUPPORTED_FEATURE


def test_untouched_lz4_chunks_keep_their_compression(tmp_path):
    path = os.path.join(copy_vector("lz4", tmp_path), "r.0.0.mca")

    with open(path, "rb") as handle:
        before = handle.read()

    # 触らずに閉じるだけ
    # 生バイトに手を加えないので、LZ4のまま残る
    with RegionFile.open(path, RegionFileMode.READ_WRITE):
        pass

    with open(path, "rb") as handle:
        assert handle.read() == before


def test_reads_chunk_stored_in_external_file():
    with RegionFile.open(os.path.join(vector_dir("external_mcc"), "r.0.0.mca")) as region:
        raw = region.read_chunk_raw(0, 0)
        assert raw.external
        assert raw.compression == ChunkCompression.ZLIB
        assert region.read_chunk(0, 0).get_string("Status") == "minecraft:full"


@pytest.mark.parametrize("vector", [
    "bad_offset",
    "overlapping_sectors",
    "offset_out_of_file",
    "truncated_chunk",
    "truncated_length",
])
def test_broken_headers_are_rejected(vector):
    with pytest.raises(SpringNbtError) as info:
        RegionFile.open(os.path.join(vector_dir(vector), "r.0.0.mca"))

    assert info.value.code == ErrorCode.MALFORMED_DATA


@pytest.mark.parametrize("vector, chunk_count", [
    ("unaligned_tail", 2),
    ("unaligned_extra_byte", 1),
])
def test_unaligned_file_is_read_as_if_padded_with_zeros(vector, chunk_count):
    path = os.path.join(vector_dir(vector), "r.0.0.mca")

    with open(path, "rb") as handle:
        original = handle.read()

    # 長さが4096の倍数でないことを前提にしたベクタ
    assert len(original) % SECTOR_SIZE != 0

    with RegionFile.open(path) as region:
        positions = region.chunk_positions()
        assert len(positions) == chunk_count

        # すべてのチャンクを最後まで読めること
        for position in positions:
            assert region.read_chunk(position.x, position.z).get_int("xPos") == position.x

        # 組み立て直すと、元のバイト列の後ろに次のセクタ境界までゼロが続く
        padding = SECTOR_SIZE - (len(original) % SECTOR_SIZE)
        assert region.to_bytes() == original + bytes(padding)


def test_unaligned_file_is_not_rewritten_without_changes(work):
    directory = copy_vector("unaligned_tail", work)
    path = os.path.join(directory, "r.0.0.mca")

    with open(path, "rb") as handle:
        original = handle.read()

    # 読み書きで開いても、変えなければ書き出しても閉じてもファイルは元のまま
    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.read_chunk(1, 0)
        region.flush()

    # ワールドが使うフォルダの書き出しでも同じ
    with RegionFolder.open(directory, RegionFileMode.READ_WRITE) as folder:
        folder.read_chunk(1, 0)
        folder.flush()

    with open(path, "rb") as handle:
        assert handle.read() == original


def test_writing_to_unaligned_file_pads_it_to_sector_boundary(work):
    path = os.path.join(copy_vector("unaligned_tail", work), "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(2, 0, sample_chunk(2, 0))

    # 書き出したファイルは4096の倍数になり、元からあったチャンクも読める
    assert os.path.getsize(path) % SECTOR_SIZE == 0

    with RegionFile.open(path) as reopened:
        assert len(reopened.chunk_positions()) == 3
        assert reopened.read_chunk(0, 0).get_int("xPos") == 0
        assert reopened.read_chunk(1, 0).get_int("xPos") == 1
        assert reopened.read_chunk(2, 0).get_int("xPos") == 2


def test_chunk_outside_the_region_is_rejected():
    with RegionFile.open(os.path.join(vector_dir("empty"), "r.0.0.mca")) as region:
        # r.0.0が担当するのは0..31の範囲だけ
        with pytest.raises(SpringNbtError) as info:
            region.has_chunk(32, 0)

        assert info.value.code == ErrorCode.INVALID_ARGUMENT


def test_read_only_region_rejects_writes():
    with RegionFile.open(os.path.join(vector_dir("empty"), "r.0.0.mca")) as region:
        with pytest.raises(SpringNbtError) as info:
            region.write_chunk(0, 0, sample_chunk(0, 0))

        assert info.value.code == ErrorCode.INVALID_ARGUMENT


# ---------------------------------------------------------------------------
# 書き込み
# ---------------------------------------------------------------------------


def test_opening_and_flushing_without_changes_keeps_bytes_identical(work):
    # 触っていないチャンクの配置を保つことが、既存ワールドをおかしくしないための前提になる
    directory = copy_vector("fragmented", work)
    path = os.path.join(directory, "r.0.0.mca")

    with open(path, "rb") as handle:
        original = handle.read()

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.flush()

    with open(path, "rb") as handle:
        assert handle.read() == original


def test_writes_and_reads_back_a_chunk(work):
    path = os.path.join(work, "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(3, 4, sample_chunk(3, 4))
        region.flush()

    with RegionFile.open(path) as reopened:
        assert reopened.has_chunk(3, 4)
        assert reopened.read_chunk(3, 4).get_int("xPos") == 3

    # 書き出したファイルは必ずセクタ境界に揃う
    assert os.path.getsize(path) % SECTOR_SIZE == 0


def test_rewriting_the_same_size_keeps_the_chunk_in_place(work):
    directory = copy_vector("fragmented", work)
    path = os.path.join(directory, "r.0.0.mca")
    original_length = os.path.getsize(path)

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        # 同じ内容を書き直すので、必要セクタ数は変わらない
        region.write_chunk(0, 0, region.read_chunk(0, 0))
        region.flush()

    # その場で上書きされるので、ファイルは伸びない
    assert os.path.getsize(path) == original_length

    with RegionFile.open(path) as reopened:
        assert len(reopened.chunk_positions()) == 3


def test_growing_chunk_is_relocated_without_breaking_others(work):
    directory = copy_vector("fragmented", work)
    path = os.path.join(directory, "r.0.0.mca")

    # 5セクタぶんになる大きなチャンクを作る
    big = sample_chunk(0, 0)
    big.set("filler", NbtByteArray(incompressible(5 * SECTOR_SIZE)))

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, big)
        region.flush()

    with RegionFile.open(path) as reopened:
        # 動かした結果、他の2チャンクがおかしくなっていないこと
        assert len(reopened.chunk_positions()) == 3
        assert reopened.read_chunk(5, 3).get_int("xPos") == 5
        assert reopened.read_chunk(31, 31).get_int("xPos") == 31
        assert len(reopened.read_chunk(0, 0).get_byte_array("filler")) == 5 * SECTOR_SIZE


def test_deleted_chunk_disappears_and_others_survive(work):
    directory = copy_vector("fragmented", work)
    path = os.path.join(directory, "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        assert region.delete_chunk(5, 3)
        assert not region.delete_chunk(5, 3)
        region.flush()

    with RegionFile.open(path) as reopened:
        assert not reopened.has_chunk(5, 3)
        assert reopened.timestamp(5, 3) == 0
        assert len(reopened.chunk_positions()) == 2


def test_freed_sectors_are_reused(work):
    directory = copy_vector("fragmented", work)
    path = os.path.join(directory, "r.0.0.mca")
    original_length = os.path.getsize(path)

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.delete_chunk(5, 3)
        region.write_chunk(7, 7, sample_chunk(7, 7))
        region.flush()

    # 空いたセクタへ収まるので、ファイルは伸びない
    assert os.path.getsize(path) == original_length

    with RegionFile.open(path) as reopened:
        assert reopened.read_chunk(7, 7).get_int("xPos") == 7


def test_optimize_compacts_the_file(work):
    directory = copy_vector("fragmented", work)
    path = os.path.join(directory, "r.0.0.mca")
    original_length = os.path.getsize(path)

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.optimize()
        region.flush()

    optimized_length = os.path.getsize(path)

    # 隙間が詰まるぶん小さくなる
    assert optimized_length < original_length
    assert optimized_length % SECTOR_SIZE == 0

    with RegionFile.open(path) as reopened:
        assert len(reopened.chunk_positions()) == 3
        assert reopened.timestamp(0, 0) == 1700000000
        assert reopened.read_chunk(31, 31).get_int("xPos") == 31


def test_huge_chunk_goes_to_external_file_and_comes_back(work):
    path = os.path.join(work, "r.0.0.mca")

    # 1MiBを超えるよう、圧縮しても縮まないデータを詰める
    huge = sample_chunk(1, 2)
    huge.set("filler", NbtByteArray(incompressible(1200 * 1024)))

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(1, 2, huge, ChunkCompression.NONE)
        region.flush()

    external = os.path.join(work, "c.1.2.mcc")
    assert os.path.exists(external), "外部ファイルへ退避されていない"

    with RegionFile.open(path) as reopened:
        assert reopened.read_chunk_raw(1, 2).external
        assert len(reopened.read_chunk(1, 2).get_byte_array("filler")) == 1200 * 1024

    # 小さく書き直すと内部へ戻り、外部ファイルは消える
    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(1, 2, sample_chunk(1, 2))
        region.flush()

    assert not os.path.exists(external), "内部へ戻ったのに外部ファイルが残っている"

    with RegionFile.open(path) as final:
        assert not final.read_chunk_raw(1, 2).external


def test_timestamp_can_be_set_explicitly(work):
    path = os.path.join(work, "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, sample_chunk(0, 0))
        region.set_timestamp(0, 0, 1234567890)
        region.flush()

    with RegionFile.open(path) as reopened:
        assert reopened.timestamp(0, 0) == 1234567890


# ---------------------------------------------------------------------------
# RegionFolder
# ---------------------------------------------------------------------------


def test_folder_resolves_chunks_across_regions(work):
    with RegionFolder.open(work, RegionFileMode.READ_WRITE) as folder:
        folder.write_chunk(0, 0, sample_chunk(0, 0))
        folder.write_chunk(-1, -1, sample_chunk(-1, -1))
        folder.write_chunk(40, 40, sample_chunk(40, 40))
        folder.flush()

    # 3つの異なるリージョンへ振り分けられる
    for name in ["r.0.0.mca", "r.-1.-1.mca", "r.1.1.mca"]:
        assert os.path.exists(os.path.join(work, name))

    with RegionFolder.open(work) as reopened:
        assert len(reopened.region_positions()) == 3
        assert len(reopened.chunk_positions()) == 3
        assert reopened.read_chunk(-1, -1).get_int("xPos") == -1
        assert reopened.read_chunk(100, 100) is None
        assert not reopened.has_chunk(100, 100)


def test_read_write_folder_creates_missing_directory_only_when_writing(work):
    missing = os.path.join(work, "missing", "region")

    # 読むだけなら、無いディレクトリは作らない
    with RegionFolder.open(missing, RegionFileMode.READ_WRITE) as folder:
        assert folder.read_chunk(0, 0) is None

    assert not os.path.exists(missing)

    # 書き出すときに作る
    with RegionFolder.open(missing, RegionFileMode.READ_WRITE) as folder:
        folder.write_chunk(0, 0, sample_chunk(0, 0))

    with RegionFolder.open(missing) as reopened:
        assert reopened.read_chunk(0, 0).get_int("xPos") == 0


def test_キャッシュ上限を超えると古いリージョンから閉じる(work):
    """RegionFileはファイル全体をメモリへ載せるので、上限が要る"""
    # 上限2で4リージョンへ書く
    # 古いものは閉じられるが、内容は失われない
    with RegionFolder.open(work, RegionFileMode.READ_WRITE, max_cached_regions=2) as folder:
        for region in range(4):
            folder.write_chunk(region * 32, 0, sample_chunk(region * 32, 0))
            assert folder.cached_region_count <= 2

        folder.flush()

    # 追い出されたリージョンも、書き出されてから閉じられている
    with RegionFolder.open(work) as reopened:
        assert len(reopened.region_positions()) == 4

        for region in range(4):
            assert reopened.read_chunk(region * 32, 0).get_int("xPos") == region * 32


def test_キャッシュ上限が0以下ならINVALID_ARGUMENT(work):
    with pytest.raises(SpringNbtError) as error:
        RegionFolder.open(work, RegionFileMode.READ_ONLY, max_cached_regions=0)

    assert error.value.code == ErrorCode.INVALID_ARGUMENT


@pytest.mark.parametrize("value", [-1, 1.5, 2.0, float("nan"), float("inf"), "2", None, True],
                         ids=["negative", "fraction", "float", "nan", "inf", "str", "none", "bool"])
def test_キャッシュ上限が1以上の整数でなければINVALID_ARGUMENT(work, value):
    with pytest.raises(SpringNbtError) as error:
        RegionFolder.open(work, RegionFileMode.READ_ONLY, max_cached_regions=value)

    assert error.value.code == ErrorCode.INVALID_ARGUMENT


def test_キャッシュ上限は__index__を持つ整数型も受け付ける(work):
    class Index:
        def __index__(self) -> int:
            return 2

    folder = RegionFolder.open(work, RegionFileMode.READ_ONLY, max_cached_regions=Index())

    assert type(folder.max_cached_regions) is int
    assert folder.max_cached_regions == 2


# ---------------------------------------------------------------------------
# 書き出しの安全性
# ---------------------------------------------------------------------------

#: リージョンの中に収まる本体の上限
#: 超えると.mccへ退避する
_MAX_INLINE = 255 * SECTOR_SIZE - 5


def external_bytes(fill: int, length: int = 1100000) -> bytes:
    """.mccへ退避される大きさのデータを作る"""
    return bytes([fill]) * length


def raw_chunk(data: bytes) -> RawChunk:
    return RawChunk(ChunkCompression.NONE, data)


def snapshot(directory: str) -> dict:
    """ディレクトリの中身を、名前と内容の組にする"""
    result = {}

    # 直下の要素をすべて調べる
    for name in sorted(os.listdir(directory)):
        path = os.path.join(directory, name)

        # ディレクトリは内容を持たない
        if os.path.isdir(path):
            result[name] = None
            continue

        with open(path, "rb") as handle:
            result[name] = handle.read()

    return result


def read_file_bytes(path: str) -> bytes:
    with open(path, "rb") as handle:
        return handle.read()


def assert_io_error(action) -> None:
    """操作がIOエラーになることを確かめる"""
    with pytest.raises(SpringNbtError) as info:
        action()

    assert info.value.code == ErrorCode.IO


def can_write(path: str) -> bool:
    """書き込み用に開けるかを調べる"""
    try:
        with open(path, "r+b"):
            return True
    except OSError:
        return False


def can_read(path: str) -> bool:
    """読み込み用に開けるかを調べる"""
    try:
        with open(path, "rb"):
            return True
    except OSError:
        return False


def can_create_in(directory: str) -> bool:
    """ディレクトリにファイルを作れるかを調べる"""
    probe = os.path.join(directory, "probe")

    try:
        with open(probe, "xb"):
            pass
    except OSError:
        return False

    os.remove(probe)
    return True


def chmod_or_skip(path: str, mode: int, enforced) -> None:
    """権限を変え、制限が効かない環境（rootなど）ではテストを飛ばす"""
    original = stat.S_IMODE(os.stat(path).st_mode)
    os.chmod(path, mode)

    if enforced():
        return

    os.chmod(path, original)
    pytest.skip("この環境では権限による制限が効かない")


def make_region(directory: str) -> str:
    """小さいチャンクと外部のチャンクを1つずつ持つリージョンを作る"""
    path = os.path.join(directory, "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk_raw(0, 0, raw_chunk(external_bytes(1)))
        region.write_chunk(1, 0, sample_chunk(1, 0))

    return path


def test_external_file_is_not_touched_before_flush(work):
    path = make_region(work)
    before = snapshot(work)

    # 削除しても、書き出すまでは.mccが残る
    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    assert region.delete_chunk(0, 0)
    assert region.read_chunk_raw(0, 0) is None
    assert snapshot(work) == before

    # 小さく書き直しても、書き出すまでは.mccが残る
    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    region.write_chunk(0, 0, sample_chunk(0, 0))
    assert not region.read_chunk_raw(0, 0).external
    assert snapshot(work) == before

    # 大きいまま書き直すと、書き出す前でも新しい内容が読める
    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    region.write_chunk_raw(0, 0, raw_chunk(external_bytes(2)))
    assert region.read_chunk_raw(0, 0).data == external_bytes(2)
    assert region.read_chunk_raw(0, 0).external
    assert snapshot(work) == before

    # 書き出さずに捨てたので、ディスクには元の内容が残る
    with RegionFile.open(path) as reopened:
        assert reopened.read_chunk_raw(0, 0).data == external_bytes(1)


def test_new_external_file_appears_at_flush(work):
    path = os.path.join(work, "r.0.0.mca")
    external = os.path.join(work, "c.0.0.mcc")

    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    region.write_chunk_raw(0, 0, raw_chunk(external_bytes(3)))
    assert os.listdir(work) == []
    assert region.read_chunk_raw(0, 0).data == external_bytes(3)

    # 詰め直しても、メモリに置いた内容は失われない
    region.optimize()
    assert region.read_chunk_raw(0, 0).data == external_bytes(3)
    region.flush()
    assert read_file_bytes(external) == external_bytes(3)

    # 書き出す前に消した外部のチャンクは、ファイルを作らない
    region.write_chunk_raw(1, 0, raw_chunk(external_bytes(4)))
    assert region.delete_chunk(1, 0)
    region.close()
    assert sorted(os.listdir(work)) == ["c.0.0.mcc", "r.0.0.mca"]


@pytest.mark.skipif(sys.platform == "win32", reason="開いたままのファイルを置き換えられない")
def test_flush_replaces_files_instead_of_rewriting_them(work):
    path = make_region(work)
    external = os.path.join(work, "c.0.0.mcc")
    old_region = read_file_bytes(path)

    # 置き換え前のファイルを開いたままにすると、上書きされていないことが分かる
    with open(path, "rb") as held_region, open(external, "rb") as held_external:
        with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
            region.write_chunk_raw(0, 0, raw_chunk(external_bytes(5)))
            region.write_chunk(2, 0, sample_chunk(2, 0))

        assert held_region.read() == old_region
        assert held_external.read() == external_bytes(1)

    assert read_file_bytes(external) == external_bytes(5)
    assert sorted(os.listdir(work)) == ["c.0.0.mcc", "r.0.0.mca"]


def test_read_only_region_file_fails_and_can_be_retried(work):
    path = make_region(work)
    before = snapshot(work)

    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    region.write_chunk_raw(0, 0, raw_chunk(external_bytes(6)))
    region.write_chunk(1, 0, sample_chunk(1, 0))
    chmod_or_skip(path, 0o444, lambda: not can_write(path))

    # 書き込み禁止のファイルは置き換えず、何も変えない
    assert_io_error(region.flush)
    assert snapshot(work) == before
    assert_io_error(region.close)

    # 原因を取り除けば、もう一度書き出せる
    os.chmod(path, 0o644)
    region.close()

    with RegionFile.open(path) as reopened:
        assert reopened.read_chunk_raw(0, 0).data == external_bytes(6)
        assert reopened.read_chunk(1, 0).get_int("xPos") == 1


def test_directory_in_place_of_a_file_is_an_io_error(work):
    path = os.path.join(work, "r.0.0.mca")
    external = os.path.join(work, "c.0.0.mcc")

    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    region.write_chunk_raw(0, 0, raw_chunk(external_bytes(7)))

    # .mcaの場所にディレクトリがある
    os.mkdir(path)
    assert_io_error(region.flush)
    assert snapshot(work) == {"r.0.0.mca": None}
    os.rmdir(path)

    # .mccの場所にディレクトリがある
    os.mkdir(external)
    assert_io_error(region.flush)
    assert snapshot(work) == {"c.0.0.mcc": None}
    os.rmdir(external)

    region.flush()
    assert sorted(os.listdir(work)) == ["c.0.0.mcc", "r.0.0.mca"]

    # 消すはずの.mccの場所がディレクトリなら、何も変えない
    before = read_file_bytes(path)
    assert region.delete_chunk(0, 0)
    os.remove(external)
    os.mkdir(external)
    assert_io_error(region.flush)
    assert snapshot(work) == {"c.0.0.mcc": None, "r.0.0.mca": before}
    os.rmdir(external)
    region.close()

    # ディレクトリはリージョンファイルとして開けない
    directory = os.path.join(work, "r.5.0.mca")
    os.mkdir(directory)
    assert_io_error(lambda: RegionFile.open(directory, RegionFileMode.READ_WRITE))
    assert_io_error(lambda: RegionFile.open(directory, RegionFileMode.READ_ONLY))


def test_failure_after_writing_temporary_files_leaves_nothing_behind(work):
    region_directory = os.path.join(work, "region")
    store = os.path.join(work, "store")
    os.mkdir(region_directory)
    os.mkdir(store)
    path = os.path.join(region_directory, "r.0.0.mca")
    target = os.path.join(store, "data.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(1, 0, sample_chunk(1, 0))

    # .mcaを別のディレクトリへ移し、シンボリックリンクにする
    os.rename(path, target)

    try:
        os.symlink(os.path.join("..", "store", "data.mca"), path)
    except OSError:
        pytest.skip("シンボリックリンクを作れない")

    original = read_file_bytes(target)
    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    region.write_chunk_raw(0, 0, raw_chunk(external_bytes(8)))

    # .mccの一時ファイルを書いたあと、.mcaの一時ファイルを作れない
    chmod_or_skip(store, 0o555, lambda: not can_create_in(store))
    assert_io_error(region.flush)
    assert os.listdir(region_directory) == ["r.0.0.mca"]
    assert snapshot(store) == {"data.mca": original}

    os.chmod(store, 0o755)
    region.close()
    assert os.path.islink(path)
    assert sorted(os.listdir(region_directory)) == ["c.0.0.mcc", "r.0.0.mca"]
    assert os.listdir(store) == ["data.mca"]

    with RegionFile.open(path) as reopened:
        assert reopened.read_chunk_raw(0, 0).data == external_bytes(8)


def test_flush_keeps_permissions_and_symlinks(work):
    path = make_region(work)
    external = os.path.join(work, "c.0.0.mcc")
    os.chmod(path, 0o600)
    os.chmod(external, 0o640)

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk_raw(0, 0, raw_chunk(external_bytes(9)))

    # POSIXでは、置き換えたファイルが元の権限を引き継ぐ
    if sys.platform != "win32":
        assert stat.S_IMODE(os.stat(path).st_mode) == 0o600
        assert stat.S_IMODE(os.stat(external).st_mode) == 0o640

    # .mccもシンボリックリンクならリンク先を置き換える
    target = os.path.join(work, "data.bin")
    os.rename(external, target)

    try:
        os.symlink("data.bin", external)
    except OSError:
        pytest.skip("シンボリックリンクを作れない")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk_raw(0, 0, raw_chunk(external_bytes(10)))

    assert os.path.islink(external)
    assert read_file_bytes(target) == external_bytes(10)


def other_owner(work: str):
    """新しく作るファイルとは違う所有者とグループを返す
    用意できない環境ではNone
    """
    # 所有者はPOSIXにしか無い
    if not hasattr(os, "chown"):
        return None

    probe = os.path.join(work, "owner-probe")

    with open(probe, "wb"):
        pass

    created = os.stat(probe)

    # rootなら所有者も変えられる
    if created.st_uid == 0:
        return 1234, 1234

    # 一般の利用者は、所属している別のグループへだけ変えられる
    for gid in os.getgroups():
        # 新しいファイルと同じグループでは確かめられない
        if gid == created.st_gid:
            continue

        try:
            os.chown(probe, -1, gid)
        except OSError:
            continue

        return created.st_uid, gid

    return None


def test_flush_keeps_owner_and_group(work):
    path = make_region(work)
    external = os.path.join(work, "c.0.0.mcc")
    owner = other_owner(work)

    # 違う所有者やグループを用意できない環境では確かめられない
    if owner is None:
        pytest.skip("違う所有者やグループを用意できない")

    os.chown(path, *owner)
    os.chown(external, *owner)
    os.chmod(path, 0o660)

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk_raw(0, 0, raw_chunk(external_bytes(9)))

    # 置き換えたファイルが元の所有者とグループを引き継ぐ
    for target in (path, external):
        info = os.stat(target)
        assert (info.st_uid, info.st_gid) == owner

    # 所有者を変えたあとも、権限は元のまま
    assert stat.S_IMODE(os.stat(path).st_mode) == 0o660


def test_relative_link_inside_a_linked_directory_is_followed(work):
    region_directory = os.path.join(work, "real", "region")
    store = os.path.join(work, "real", "store")
    os.makedirs(region_directory)
    os.mkdir(store)
    target = os.path.join(store, "data.mca")

    with open(target, "wb"):
        pass

    # ディレクトリのリンクの中に、相対パスで".."を含むリンクを置く
    try:
        os.symlink(os.path.join("..", "store", "data.mca"), os.path.join(region_directory, "r.0.0.mca"))
        os.symlink(os.path.join("real", "region"), os.path.join(work, "link"))
    except OSError:
        pytest.skip("シンボリックリンクを作れない")

    path = os.path.join(work, "link", "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(1, 0, sample_chunk(1, 0))

    # OSがたどるのと同じファイルを置き換える
    assert os.path.getsize(target) == 3 * SECTOR_SIZE
    assert os.path.islink(path)
    assert os.listdir(store) == ["data.mca"]
    assert sorted(os.listdir(work)) == ["link", "real"]


def test_set_timestamp_accepts_only_i32(work):
    path = os.path.join(work, "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.set_timestamp(0, 0, 2147483647)
        region.set_timestamp(1, 0, -2147483648)

        # 範囲外の値や整数でない値は、呼んだ時点で弾く
        for value in (2147483648, -2147483649, 1.0, 1700000000.5, True, None):
            with pytest.raises(SpringNbtError) as info:
                region.set_timestamp(0, 0, value)

            assert info.value.code == ErrorCode.INVALID_ARGUMENT

    with RegionFile.open(path) as reopened:
        assert reopened.timestamp(0, 0) == 2147483647
        assert reopened.timestamp(1, 0) == -2147483648


@pytest.mark.parametrize("length", [0x7FFFFFFF, 0x7FFFFFFC, 0x7FFFFFFB])
def test_huge_chunk_length_is_malformed(work, length):
    path = os.path.join(work, "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, sample_chunk(0, 0))

    # 最初のチャンクはセクタ2から始まる
    data = bytearray(read_file_bytes(path))
    struct.pack_into(">I", data, 2 * SECTOR_SIZE, length)

    with open(path, "wb") as handle:
        handle.write(data)

    with RegionFile.open(path) as region:
        # 生バイトとNBTのどちらで読んでも同じになる
        for action in (lambda: region.read_chunk_raw(0, 0), lambda: region.read_chunk(0, 0)):
            with pytest.raises(SpringNbtError) as info:
                action()

            assert info.value.code == ErrorCode.MALFORMED_DATA


def lz4_block(method: int, compressed: int, original: int, body: bytes) -> bytes:
    """LZ4Blockのブロックを1つ組み立てる"""
    header = b"LZ4Block" + bytes([method]) + struct.pack("<iii", compressed, original, 0)
    return header + body


def read_lz4(work: str, payload: bytes):
    """LZ4の本体を書き込んで、チャンクとして読む"""
    path = os.path.join(work, "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk_raw(0, 0, RawChunk(ChunkCompression.LZ4, payload))
        return region.read_chunk(0, 0)


@pytest.mark.parametrize("payload", [
    lz4_block(0x20, 1, 0x7FFFFFFF, b"\x00"),
    lz4_block(0x10, 0x7FFFFFFF, 0x7FFFFFFF, b"\x00"),
    lz4_block(0x20, 0x7FFFFFFF, 1, b"\x00"),
    lz4_block(0x20, 2, 527, b"\x10A"),
    # 長さの追加バイトの合計がi32を超える
    lz4_block(0x20, 8421507, 16, b"\xf0" + b"\xff" * 8421505 + b"\x00"),
], ids=["original", "stored", "compressed", "ratio", "length-overflow"])
def test_lz4_huge_declared_lengths_are_malformed(work, payload):
    with pytest.raises(SpringNbtError) as info:
        read_lz4(work, payload)

    assert info.value.code == ErrorCode.MALFORMED_DATA


def test_lz4_reads_highly_compressible_blocks(work):
    # 100000バイトの0を持つByteArrayを、1つの長いマッチに詰める
    head = b"\x0a\x00\x00\x07\x00\x01a" + struct.pack(">i", 100000) + b"\x00"
    match_length = 100000 - 1
    extra = match_length - 4 - 15
    sequence = bytes([(len(head) << 4) | 0x0F]) + head + b"\x01\x00"
    sequence += b"\xff" * (extra // 255) + bytes([extra % 255])
    sequence += b"\x10\x00"
    original = len(head) + match_length + 1
    chunk = read_lz4(work, lz4_block(0x20, len(sequence), original, sequence))

    assert chunk.get_byte_array("a") == [0] * 100000


def test_folder_eviction_failure_keeps_the_region(work):
    path = os.path.join(work, "r.0.0.mca")

    with RegionFolder.open(work, RegionFileMode.READ_WRITE) as folder:
        folder.write_chunk(0, 0, sample_chunk(0, 0))

    folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, max_cached_regions=1)
    changed = sample_chunk(0, 0)
    changed.set("Status", NbtString("minecraft:noise"))
    folder.write_chunk(0, 0, changed)
    chmod_or_skip(path, 0o444, lambda: not can_write(path))

    # 追い出せない間は、何度試してもIOになり、変更はキャッシュに残る
    assert_io_error(lambda: folder.write_chunk(32, 0, sample_chunk(32, 0)))
    assert folder.cached_region_count == 1
    assert_io_error(lambda: folder.region(1, 0))
    assert folder.cached_region_count == 1

    os.chmod(path, 0o644)
    folder.write_chunk(32, 0, sample_chunk(32, 0))
    assert folder.cached_region_count == 1

    with RegionFile.open(path) as reopened:
        assert reopened.read_chunk(0, 0).get_string("Status") == "minecraft:noise"

    folder.close()


def test_folder_eviction_skips_a_region_that_cannot_be_closed(work):
    blocked = os.path.join(work, "r.0.0.mca")
    folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, max_cached_regions=3)
    folder.write_chunk(0, 0, sample_chunk(0, 0))
    # ファイルの場所をディレクトリにして、いちばん古いr.0を書き出せなくする
    os.mkdir(blocked)
    folder.write_chunk(32, 0, sample_chunk(32, 0))
    folder.write_chunk(64, 0, sample_chunk(64, 0))

    # r.0は開いたまま残し、次に古いr.1を閉じる
    folder.write_chunk(96, 0, sample_chunk(96, 0))
    assert folder.cached_region_count == 3
    assert os.path.isfile(os.path.join(work, "r.1.0.mca"))

    # 書き出しに失敗したr.0は後回しにするので、次の追い出しではr.2を閉じる
    os.rmdir(blocked)
    folder.write_chunk(128, 0, sample_chunk(128, 0))
    assert os.path.isfile(os.path.join(work, "r.2.0.mca"))
    assert not os.path.exists(blocked)
    folder.close()
    assert os.path.isfile(blocked)

    with RegionFile.open(blocked) as reopened:
        assert reopened.has_chunk(0, 0)


def test_folder_eviction_reports_the_first_error_when_nothing_can_be_closed(work):
    folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, max_cached_regions=2)

    # 上限まで開いて、どちらも書き出せなくする
    for region_x in (0, 1):
        folder.write_chunk(region_x * 32, 0, sample_chunk(region_x * 32, 0))
        os.mkdir(os.path.join(work, "r.%d.0.mca" % region_x))

    with pytest.raises(SpringNbtError) as info:
        folder.write_chunk(64, 0, sample_chunk(64, 0))

    assert info.value.code == ErrorCode.IO
    assert "r.0.0.mca" in info.value.message
    assert folder.cached_region_count == 2

    # 書けるようにすれば、残っていた変更を書き出せる
    for region_x in (0, 1):
        os.rmdir(os.path.join(work, "r.%d.0.mca" % region_x))

    folder.close()

    with RegionFolder.open(work) as reopened:
        assert reopened.chunk_positions() == [ChunkPos(0, 0), ChunkPos(32, 0)]


@pytest.mark.parametrize("name,expected", [
    ("r.67108863.67108863.mca",
     [ChunkPos(2147483616, 2147483616), ChunkPos(2147483647, 2147483647)]),
    ("r.-67108864.-67108864.mca",
     [ChunkPos(-2147483648, -2147483648), ChunkPos(-2147483617, -2147483617)]),
    ("r.67108864.0.mca", []),
    ("r.0.67108864.mca", []),
    ("r.-67108865.0.mca", []),
    ("r.0.-67108865.mca", []),
])
def test_chunk_positions_skips_chunks_outside_i32(work, name, expected):
    directory = os.path.join(work, "region")
    source = os.path.join(work, "r.0.0.mca")

    with RegionFile.open(source, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, sample_chunk(0, 0))
        region.write_chunk(31, 31, sample_chunk(31, 31))

    # 同じ中身を、座標の大きいリージョンの名前で置く
    os.mkdir(directory)
    path = os.path.join(directory, name)
    shutil.copyfile(source, path)

    with RegionFile.open(path) as region:
        assert region.chunk_positions() == expected

    with RegionFolder.open(directory) as folder:
        assert folder.chunk_positions() == expected


def test_folder_flush_and_close_try_every_region(work):
    blocked = os.path.join(work, "r.0.0.mca")

    folder = RegionFolder.open(work, RegionFileMode.READ_WRITE)

    # 3つのリージョンに1つずつ書く
    for chunk_x in (0, 32, 64):
        folder.write_chunk(chunk_x, 0, sample_chunk(chunk_x, 0))

    # 最初のリージョンだけ書けなくする
    os.mkdir(blocked)
    assert_io_error(folder.flush)
    assert os.path.isfile(os.path.join(work, "r.1.0.mca"))
    assert os.path.isfile(os.path.join(work, "r.2.0.mca"))

    folder.write_chunk(33, 0, sample_chunk(33, 0))
    assert_io_error(folder.close)
    assert folder.cached_region_count == 1
    assert folder.read_chunk(0, 0).get_int("xPos") == 0

    with RegionFile.open(os.path.join(work, "r.1.0.mca")) as reopened:
        assert reopened.has_chunk(33, 0)

    os.rmdir(blocked)
    folder.close()
    folder.close()

    with RegionFile.open(blocked) as reopened:
        assert reopened.read_chunk(0, 0).get_int("xPos") == 0


def test_folder_lists_cached_regions_without_files(work):
    missing = os.path.join(work, "region")

    with RegionFolder.open(missing, RegionFileMode.READ_WRITE) as folder:
        folder.write_chunk(40, 40, sample_chunk(40, 40))
        folder.write_chunk(0, 0, sample_chunk(0, 0))
        # チャンクの無いリージョンは含めない
        folder.region(5, 5)
        folder.write_chunk(-1, -1, sample_chunk(-1, -1))
        folder.delete_chunk(-1, -1)

        assert folder.region_positions() == [RegionPos(0, 0), RegionPos(1, 1)]
        assert folder.chunk_positions() == [ChunkPos(0, 0), ChunkPos(40, 40)]
        assert not os.path.exists(missing)


def test_folder_reading_never_creates_files(work):
    missing = os.path.join(work, "missing", "region")

    # ディレクトリがある場合と無い場合の両方で確かめる
    for directory in (missing, work):
        with RegionFolder.open(directory, RegionFileMode.READ_WRITE) as folder:
            assert not folder.has_chunk(0, 0)
            assert folder.read_chunk(0, 0) is None
            assert not folder.delete_chunk(0, 0)
            assert folder.cached_region_count == 0
            assert folder.chunk_positions() == []
            folder.flush()

    assert os.listdir(work) == []


def test_folder_requires_a_directory(work):
    path = os.path.join(work, "region")

    with open(path, "wb"):
        pass

    # ディレクトリでないパスは開く時点でIOになる
    for mode in (RegionFileMode.READ_ONLY, RegionFileMode.READ_WRITE):
        assert_io_error(lambda: RegionFolder.open(path, mode))


def test_unreadable_external_file_is_an_io_error(work):
    path = make_region(work)
    external = os.path.join(work, "c.0.0.mcc")
    # Windowsでは権限を外しても読めるので、読めなくなったことを確かめる
    chmod_or_skip(external, 0o000, lambda: not can_read(external))

    with RegionFile.open(path) as region:
        assert_io_error(lambda: region.read_chunk_raw(0, 0))


def test_read_only_external_file_is_not_replaced(work):
    path = make_region(work)
    external = os.path.join(work, "c.0.0.mcc")
    before = snapshot(work)

    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    region.write_chunk_raw(0, 0, raw_chunk(external_bytes(11)))
    chmod_or_skip(external, 0o444, lambda: not can_write(external))

    assert_io_error(region.flush)
    assert snapshot(work) == before

    os.chmod(external, 0o644)
    region.close()
    assert read_file_bytes(external) == external_bytes(11)


def test_read_only_directory_is_an_io_error(work):
    directory = os.path.join(work, "region")
    os.mkdir(directory)
    path = make_region(directory)
    before = snapshot(directory)

    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    assert region.delete_chunk(0, 0)
    chmod_or_skip(directory, 0o555, lambda: not can_create_in(directory))

    assert_io_error(region.flush)
    assert snapshot(directory) == before

    os.chmod(directory, 0o755)
    region.close()
    assert os.listdir(directory) == ["r.0.0.mca"]


def test_folder_without_permission_is_an_io_error(work):
    directory = os.path.join(work, "region")
    os.mkdir(directory)
    make_region(directory)
    folder = RegionFolder.open(directory)
    chmod_or_skip(directory, 0o000, lambda: not can_create_in(directory))

    # 読めないフォルダを「チャンクが無い」とみなさない
    try:
        assert_io_error(folder.region_positions)
        assert_io_error(folder.chunk_positions)
        assert_io_error(lambda: folder.has_chunk(0, 0))
        assert_io_error(lambda: folder.read_chunk(0, 0))
        assert_io_error(lambda: RegionFile.open(os.path.join(directory, "r.0.0.mca")))
    finally:
        os.chmod(directory, 0o755)
        folder.close()


@pytest.mark.parametrize("name", [
    "r.+1.0.mca",
    "r.007.0.mca",
    "r.0.-0.mca",
    "r.1.2.mca\n",
    "r.1.2.mca.",
    "r.1.2.mca.tmp",
    "r.\u0661.2.mca",
    "r. 1.2.mca",
    "r.2147483648.0.mca",
    "r.0.-2147483649.mca",
    "r.0.99999999999999999999.mca",
    "r." + "1" * 5000 + ".0.mca",
    "R.1.2.mca",
])
def test_region_file_name_must_match_exactly(name):
    assert RegionPos.from_file_name(name) is None


def test_region_file_name_accepts_the_i32_range():
    position = RegionPos(2147483647, -2147483648)
    assert RegionPos.from_file_name("r.2147483647.-2147483648.mca") == position


# ---------------------------------------------------------------------------
# 乱数で操作を選ぶテスト
# ---------------------------------------------------------------------------


class SequenceRandom:
    """5言語で同じ操作の列になる疑似乱数"""

    def __init__(self, seed: int) -> None:
        self.state = seed

    def below(self, bound: int) -> int:
        self.state = ((self.state * 1664525) + 1013904223) & 0xFFFFFFFF
        return (self.state >> 8) % bound


#: 内部と外部の境目の前後を含む大きさ
_SIZES = [1, 100, 4090, 4091, 4092, _MAX_INLINE - 1, _MAX_INLINE, _MAX_INLINE + 1, _MAX_INLINE + 2]


def check_model(region: RegionFile, expected: dict) -> None:
    """読める内容がモデルと一致するかを確かめる"""
    # 使う座標はすべて調べる
    for index in range(6):
        raw = region.read_chunk_raw(index, 0)

        # モデルに無い座標が読めないことを確かめる
        if index not in expected:
            assert raw is None
            continue

        fill, size = expected[index]
        assert raw.data == bytes([fill]) * size
        assert raw.external == (size > _MAX_INLINE)


def check_files(directory: str, saved: dict) -> None:
    """ディスク上のファイルが最後に書き出した状態と一致するかを確かめる"""
    names = ["r.0.0.mca"]

    # 大きいチャンクだけが.mccを持つ
    for index, (_, size) in saved.items():
        # 内部に収まらないチャンクの分を足す
        if size > _MAX_INLINE:
            names.append("c.%d.0.mcc" % index)

    assert sorted(os.listdir(directory)) == sorted(names)

    with RegionFile.open(os.path.join(directory, "r.0.0.mca")) as reopened:
        check_model(reopened, saved)


def test_random_operations_match_a_model(work):
    path = os.path.join(work, "r.0.0.mca")
    random = SequenceRandom(20261229)
    current: dict = {}
    saved: dict = {}

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as first:
        first.flush()

    region = RegionFile.open(path, RegionFileMode.READ_WRITE)

    # 書き込み、削除、詰め直し、書き出し、開き直しを混ぜて繰り返す
    for step in range(120):
        operation = random.below(10)
        index = random.below(6)

        # 10通りのうち4つは書き込み、2つは削除にする
        if operation < 4:
            size = _SIZES[random.below(len(_SIZES))]
            fill = step % 251
            region.write_chunk_raw(index, 0, raw_chunk(bytes([fill]) * size))
            current[index] = (fill, size)
        elif operation < 6:
            assert region.delete_chunk(index, 0) == (index in current)
            current.pop(index, None)
        elif operation == 6:
            region.optimize()
        elif operation == 7:
            region.flush()
            saved = dict(current)
            check_files(work, saved)
        elif operation == 8:
            region.close()
            saved = dict(current)
            check_files(work, saved)
            region = RegionFile.open(path, RegionFileMode.READ_WRITE)
        else:
            # 書き出さずに捨てると、最後に書き出した状態に戻る
            check_files(work, saved)
            region = RegionFile.open(path, RegionFileMode.READ_WRITE)
            current = dict(saved)

        check_model(region, current)

    region.close()
    check_files(work, current)


# ---------------------------------------------------------------------------
# RegionFolderが書けないリージョンを扱うとき
# ---------------------------------------------------------------------------


def status_of(tag: NbtCompound) -> str:
    """チャンクのStatusの値"""
    return tag.get_string("Status")


def noise_chunk(x: int, z: int) -> NbtCompound:
    """sample_chunkと見分けられるチャンク"""
    chunk = sample_chunk(x, z)
    chunk.set("Status", NbtString("minecraft:noise"))
    return chunk


def save_one_chunk(directory: str) -> str:
    """r.0.0.mcaにチャンクを1つ持つリージョンを書き出し、そのパスを返す"""
    with RegionFolder.open(directory, RegionFileMode.READ_WRITE) as folder:
        folder.write_chunk(0, 0, sample_chunk(0, 0))

    return os.path.join(directory, "r.0.0.mca")


@pytest.mark.parametrize("change", [
    pytest.param(lambda folder: folder.write_chunk(0, 0, noise_chunk(0, 0)), id="write"),
    pytest.param(lambda folder: folder.write_chunk(1, 0, noise_chunk(1, 0)), id="add"),
    pytest.param(lambda folder: folder.delete_chunk(0, 0), id="delete"),
])
def test_folder_does_not_change_a_region_that_cannot_be_replaced(work, change):
    path = save_one_chunk(work)
    chmod_or_skip(path, 0o444, lambda: not can_write(path))
    folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, max_cached_regions=1)

    assert_io_error(lambda: change(folder))

    # メモリの内容は変わらないので、読み出しも書き出しもそのまま成功する
    assert status_of(folder.read_chunk(0, 0)) == "minecraft:full"
    assert not folder.has_chunk(1, 0)
    folder.flush()

    # 変更を持たないので、ほかのリージョンを開ける
    folder.write_chunk(32, 0, sample_chunk(32, 0))
    folder.close()
    os.chmod(path, 0o644)

    with RegionFile.open(path) as reopened:
        assert status_of(reopened.read_chunk(0, 0)) == "minecraft:full"


def test_folder_does_not_change_a_region_replaced_by_a_directory(work):
    path = save_one_chunk(work)
    folder = RegionFolder.open(work, RegionFileMode.READ_WRITE)
    assert folder.has_chunk(0, 0)

    # 開いたあとで、ファイルの場所がフォルダに変わった
    os.remove(path)
    os.mkdir(path)

    assert_io_error(lambda: folder.write_chunk(0, 0, noise_chunk(0, 0)))
    assert_io_error(lambda: folder.delete_chunk(0, 0))
    assert status_of(folder.read_chunk(0, 0)) == "minecraft:full"
    folder.close()


def test_folder_deleting_a_missing_chunk_does_not_check_the_file(work):
    path = save_one_chunk(work)
    chmod_or_skip(path, 0o444, lambda: not can_write(path))

    with RegionFolder.open(work, RegionFileMode.READ_WRITE) as folder:
        assert not folder.delete_chunk(1, 0)


def test_folder_checks_the_file_again_after_it_was_written(work):
    path = save_one_chunk(work)
    folder = RegionFolder.open(work, RegionFileMode.READ_WRITE)
    folder.write_chunk(0, 0, noise_chunk(0, 0))
    folder.flush()

    # 書き出して変更が無くなったあとは、次の変更の前にもう一度確かめる
    chmod_or_skip(path, 0o444, lambda: not can_write(path))
    assert_io_error(lambda: folder.write_chunk(0, 0, sample_chunk(0, 0)))
    assert status_of(folder.read_chunk(0, 0)) == "minecraft:noise"
    folder.close()


def test_folder_keeps_changing_a_region_that_already_has_changes(work):
    path = save_one_chunk(work)
    folder = RegionFolder.open(work, RegionFileMode.READ_WRITE)
    folder.write_chunk(0, 0, noise_chunk(0, 0))

    # 変更を持つリージョンは確かめ直さず、書き出すときに失敗を知らせる
    chmod_or_skip(path, 0o444, lambda: not can_write(path))
    folder.write_chunk(1, 0, noise_chunk(1, 0))
    assert folder.delete_chunk(0, 0)
    assert_io_error(folder.flush)

    os.chmod(path, 0o644)
    folder.close()

    with RegionFile.open(path) as reopened:
        assert reopened.chunk_positions() == [ChunkPos(1, 0)]


def test_read_only_folder_rejects_changes_as_invalid_argument(work):
    path = save_one_chunk(work)
    chmod_or_skip(path, 0o444, lambda: not can_write(path))

    # 読み取り専用で開いた場合は、ファイルの権限より先に引数の誤りにする
    with RegionFolder.open(work) as folder:
        # 書き込みと削除のどちらも確かめる
        for action in (lambda: folder.write_chunk(0, 0, sample_chunk(0, 0)),
                       lambda: folder.delete_chunk(0, 0)):
            with pytest.raises(SpringNbtError) as info:
                action()

            assert info.value.code == ErrorCode.INVALID_ARGUMENT


def record_flushes(monkeypatch) -> list:
    """RegionFile.flushを呼んだファイルの名前を、呼んだ順に集める"""
    names = []
    original = RegionFile.flush

    def recording(region) -> None:
        names.append(os.path.basename(region._path))
        original(region)

    monkeypatch.setattr(RegionFile, "flush", recording)
    return names


def blocked_folder(work: str):
    """上限3のフォルダでr.0を書き出せなくし、1回追い出しに失敗させる"""
    blocked = os.path.join(work, "r.0.0.mca")
    folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, max_cached_regions=3)

    # 3つのリージョンに1チャンクずつ書く
    for chunk_x in (0, 32, 64):
        folder.write_chunk(chunk_x, 0, sample_chunk(chunk_x, 0))

    os.mkdir(blocked)
    folder.write_chunk(96, 0, sample_chunk(96, 0))
    return folder, blocked


def test_folder_does_not_retry_a_failed_region_while_others_can_be_closed(work, monkeypatch):
    folder, blocked = blocked_folder(work)
    names = record_flushes(monkeypatch)

    # 別のリージョンを開くたびに、r.0を飛ばして古い順に閉じる
    for chunk_x in (128, 160, 192):
        folder.write_chunk(chunk_x, 0, sample_chunk(chunk_x, 0))

    assert names == ["r.2.0.mca", "r.3.0.mca", "r.4.0.mca"]
    os.rmdir(blocked)
    folder.close()


def test_folder_stops_postponing_a_region_after_it_is_written(work):
    folder, blocked = blocked_folder(work)
    os.rmdir(blocked)
    folder.flush()

    # 後回しをやめたので、いちばん長く使っていないr.0から閉じる
    folder.write_chunk(128, 0, sample_chunk(128, 0))
    folder.write_chunk(160, 0, sample_chunk(160, 0))
    assert [position.x for position in folder._cache] == [3, 4, 5]
    folder.close()


def test_folder_eviction_retries_failed_regions_when_nothing_else_can_be_closed(work):
    folder = RegionFolder.open(work, RegionFileMode.READ_WRITE, max_cached_regions=2)
    paths = [os.path.join(work, "r.%d.0.mca" % region_x) for region_x in (0, 1)]

    # 2つのリージョンのファイルを作る
    for region_x in (0, 1):
        folder.write_chunk(region_x * 32, 0, sample_chunk(region_x * 32, 0))
        os.mkdir(paths[region_x])

    assert_io_error(lambda: folder.write_chunk(64, 0, sample_chunk(64, 0)))

    # 両方とも後回しでも、空きを作るために試し直す
    os.rmdir(paths[1])
    folder.write_chunk(64, 0, sample_chunk(64, 0))
    assert os.path.isfile(paths[1])
    os.rmdir(paths[0])
    folder.close()


def test_folder_never_creates_a_file_for_an_unchanged_new_region(work):
    directory = os.path.join(work, "region")
    folder = RegionFolder.open(directory, RegionFileMode.READ_WRITE, max_cached_regions=1)

    # 開いただけのリージョンは、flushでも追い出しでもcloseでも書き出さない
    folder.region(0, 0)
    folder.flush()
    assert not os.path.exists(directory)
    folder.region(1, 0)
    folder.flush()
    folder.region(2, 0)
    folder.close()
    assert not os.path.exists(directory)


def test_folder_does_not_create_a_file_after_a_rejected_write(work):
    directory = os.path.join(work, "region")
    deep = sample_chunk(0, 0)
    inner = deep

    # 書き出せる深さの上限を超えるチャンク
    for _ in range(600):
        child = NbtCompound()
        inner.set("a", child)
        inner = child

    with RegionFolder.open(directory, RegionFileMode.READ_WRITE) as folder:
        with pytest.raises(SpringNbtError) as info:
            folder.write_chunk(0, 0, deep)

        assert info.value.code == ErrorCode.LIMIT_EXCEEDED
        folder.flush()

    assert not os.path.exists(directory)


def test_folder_writes_a_new_region_that_was_emptied(work):
    with RegionFolder.open(work, RegionFileMode.READ_WRITE) as folder:
        folder.write_chunk(0, 0, sample_chunk(0, 0))
        folder.delete_chunk(0, 0)
        folder.flush()

    # 変更があったリージョンは、チャンクが残らなくても書き出す
    with RegionFile.open(os.path.join(work, "r.0.0.mca")) as region:
        assert region.chunk_positions() == []


def test_region_file_opened_directly_still_creates_the_file(work):
    path = os.path.join(work, "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.flush()

    assert os.path.getsize(path) == SECTOR_SIZE * 2


# ---------------------------------------------------------------------------
# 置き換えたあとのフォルダの同期
# ---------------------------------------------------------------------------


def record_file_operations(monkeypatch, root: str) -> list:
    """名前の変更、フォルダの同期、削除を、呼んだ順にrootからの相対パスで集める"""
    # Windowsはフォルダを開けないので、同期そのものができない
    if os.name == "nt":
        pytest.skip("フォルダを同期できない環境")

    events = []
    directories = {}
    real_open, real_sync, real_replace, real_remove = os.open, _files._sync, os.replace, os.remove

    def relative(path: str) -> str:
        return os.path.relpath(path, root).replace(os.sep, "/")

    def recording_open(path, flags, *args, **kwargs):
        descriptor = real_open(path, flags, *args, **kwargs)

        # フォルダを開いたファイル記述子は、同期のときに名前が分かるよう覚える
        if os.path.isdir(path):
            directories[descriptor] = relative(path)
        else:
            directories.pop(descriptor, None)

        return descriptor

    def recording_sync(descriptor):
        # フォルダの同期だけを記録する
        if stat.S_ISDIR(os.fstat(descriptor).st_mode):
            events.append("sync " + directories[descriptor])

        real_sync(descriptor)

    def recording_replace(source, destination):
        events.append("replace " + relative(destination))
        real_replace(source, destination)

    def recording_remove(path):
        events.append("remove " + relative(path))
        real_remove(path)

    monkeypatch.setattr(os, "open", recording_open)
    monkeypatch.setattr(_files, "_sync", recording_sync)
    monkeypatch.setattr(os, "replace", recording_replace)
    monkeypatch.setattr(os, "remove", recording_remove)
    return events


def test_flush_syncs_the_folder_after_renaming_and_before_removing(work, monkeypatch):
    root = os.path.realpath(work)
    path = os.path.join(root, "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk_raw(0, 0, raw_chunk(external_bytes(1)))

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk_raw(0, 0, raw_chunk(b"small"))
        region.write_chunk_raw(1, 0, raw_chunk(external_bytes(2)))
        events = record_file_operations(monkeypatch, root)
        region.flush()
        monkeypatch.undo()

    assert events == ["replace c.1.0.mcc", "replace r.0.0.mca", "sync .", "remove c.0.0.mcc"]


def test_flush_syncs_the_parents_of_new_folders(work, monkeypatch):
    root = os.path.realpath(work)
    directory = os.path.join(root, "a", "b", "region")

    with RegionFolder.open(directory, RegionFileMode.READ_WRITE) as folder:
        folder.write_chunk(0, 0, sample_chunk(0, 0))
        events = record_file_operations(monkeypatch, root)
        folder.flush()
        monkeypatch.undo()

    # 作ったフォルダの親を上から順に同期し、置き換えのあとに置いたフォルダを同期する
    assert events == ["sync .", "sync a", "sync a/b",
                      "replace a/b/region/r.0.0.mca", "sync a/b/region",
                      "remove a/b/region/c.0.0.mcc"]


def test_flush_syncs_the_folder_of_a_link_target(work, monkeypatch):
    root = os.path.realpath(work)
    os.mkdir(os.path.join(root, "real"))
    target = os.path.join(root, "real", "r.0.0.mca")
    link = os.path.join(root, "r.0.0.mca")

    with RegionFile.open(target, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, sample_chunk(0, 0))

    # リンクを作れない環境では確かめない
    try:
        os.symlink(target, link)
    except (OSError, NotImplementedError):
        pytest.skip("シンボリックリンクを作れない環境")

    with RegionFile.open(link, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, noise_chunk(0, 0))
        events = record_file_operations(monkeypatch, root)
        region.flush()
        monkeypatch.undo()

    assert events == ["replace real/r.0.0.mca", "sync real", "remove c.0.0.mcc"]


@pytest.mark.parametrize("failing", ["open", "sync"])
def test_flush_ignores_a_folder_that_cannot_be_synced(work, monkeypatch, failing):
    path = os.path.join(work, "region", "r.0.0.mca")
    real_open, real_sync = os.open, _files._sync

    def failing_open(target, flags, *args, **kwargs):
        # フォルダを開くときだけ失敗させる
        if os.path.isdir(target):
            raise OSError("フォルダを開けない")

        return real_open(target, flags, *args, **kwargs)

    def failing_sync(descriptor):
        # フォルダの同期だけを失敗させる
        if stat.S_ISDIR(os.fstat(descriptor).st_mode):
            raise OSError("フォルダを同期できない")

        real_sync(descriptor)

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, sample_chunk(0, 0))

        # 片方ずつ失敗させる
        if failing == "open":
            monkeypatch.setattr(os, "open", failing_open)
        else:
            monkeypatch.setattr(_files, "_sync", failing_sync)

        region.flush()
        monkeypatch.undo()

    with RegionFile.open(path) as reopened:
        assert reopened.has_chunk(0, 0)


@pytest.mark.parametrize("region_x, region_z", [
    (67108864, 0),
    (0, -67108865),
    (2147483647, -2147483648),
])
def test_region_with_chunk_coordinates_outside_i32_can_be_optimized(work, region_x, region_z):
    source = os.path.join(work, "r.0.0.mca")
    external = external_bytes(7)

    with RegionFile.open(source, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, sample_chunk(0, 0))
        region.write_chunk(5, 0, sample_chunk(5, 0))
        region.write_chunk_raw(31, 31, raw_chunk(external))
        region.delete_chunk(0, 0)

    # 同じ中身を、チャンク座標がi32に収まらないリージョンの名前で置く
    directory = os.path.join(work, "far")
    os.mkdir(directory)
    path = os.path.join(directory, "r.%d.%d.mca" % (region_x, region_z))
    shutil.copyfile(source, path)
    moved = os.path.join(directory, "c.%d.%d.mcc" % (region_x * 32 + 31, region_z * 32 + 31))
    shutil.copyfile(os.path.join(work, "c.31.31.mcc"), moved)
    before = os.path.getsize(path)

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.optimize()
        assert region.chunk_positions() == []
        assert len(region.to_bytes()) < before

        # このリージョンのチャンクは座標で指せないので、ライブラリのエラーになる
        for action in (lambda: region.has_chunk(0, 0), lambda: region.timestamp(0, 0),
                       lambda: region.read_chunk(0, 0), lambda: region.delete_chunk(0, 0),
                       lambda: region.set_timestamp(0, 0, 1),
                       lambda: region.write_chunk(0, 0, sample_chunk(0, 0))):
            with pytest.raises(SpringNbtError) as info:
                action()

            assert info.value.code == ErrorCode.INVALID_ARGUMENT

        region.flush()

    # 名前を戻して、詰め直した中身が変わっていないことを確かめる
    shutil.copyfile(path, source)

    with RegionFile.open(source) as region:
        assert region.chunk_positions() == [ChunkPos(5, 0), ChunkPos(31, 31)]
        assert region.read_chunk(5, 0) == sample_chunk(5, 0)
        assert region.read_chunk_raw(31, 31).data == external


# ---------------------------------------------------------------------------
# チャンクを展開した大きさの上限
# ---------------------------------------------------------------------------


def stored_lz4(body: bytes) -> bytes:
    """本体を圧縮せずに持つLZ4Blockを1つ作る"""
    return lz4_block(0x10, len(body), len(body), body)


@pytest.mark.parametrize("compression, payload", [
    pytest.param(ChunkCompression.ZLIB, zlib.compress(b"a" * 600000), id="zlib"),
    pytest.param(ChunkCompression.GZIP, gzip.compress(b"a" * 600000), id="gzip"),
    pytest.param(ChunkCompression.GZIP, gzip.compress(b"a" * 300000) * 2, id="gzip-members"),
    pytest.param(ChunkCompression.LZ4, stored_lz4(b"a" * 600000), id="lz4"),
    pytest.param(ChunkCompression.LZ4, stored_lz4(b"a" * 300000) * 2, id="lz4-blocks"),
])
def test_chunk_larger_than_the_limit_is_rejected(compression, payload):
    raw = RawChunk(compression, payload)

    # 上限ちょうどは読める
    assert region_module._decompress_chunk(raw, 600000) == b"a" * 600000

    with pytest.raises(SpringNbtError) as info:
        region_module._decompress_chunk(raw, 599999)

    assert info.value.code == ErrorCode.LIMIT_EXCEEDED


def test_lz4_block_over_the_limit_is_rejected_before_it_is_expanded():
    # 本体は壊れているが、宣言された長さだけで上限を超えるので展開しない
    payload = lz4_block(0x20, 10, 170, b"\xff" * 10)

    with pytest.raises(SpringNbtError) as info:
        region_module._decompress_chunk(RawChunk(ChunkCompression.LZ4, payload), 100)

    assert info.value.code == ErrorCode.LIMIT_EXCEEDED


def test_chunk_limit_is_one_gibibyte():
    assert region_module._MAX_CHUNK_SIZE == 1024 * 1024 * 1024


@pytest.mark.parametrize("compression", [ChunkCompression.ZLIB, ChunkCompression.GZIP,
                                         ChunkCompression.LZ4])
def test_reading_a_chunk_applies_the_limit(work, monkeypatch, compression):
    path = os.path.join(work, "r.0.0.mca")
    plain = write_bytes(NamedTag("", sample_chunk(0, 0)), NbtWriteOptions.uncompressed())
    payloads = {
        ChunkCompression.ZLIB: zlib.compress(plain),
        ChunkCompression.GZIP: gzip.compress(plain),
        ChunkCompression.LZ4: stored_lz4(plain),
    }

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk_raw(0, 0, RawChunk(compression, payloads[compression]))
        assert region.read_chunk(0, 0) == sample_chunk(0, 0)
        monkeypatch.setattr(region_module, "_MAX_CHUNK_SIZE", len(plain) - 1)

        with pytest.raises(SpringNbtError) as info:
            region.read_chunk(0, 0)

        assert info.value.code == ErrorCode.LIMIT_EXCEEDED


# ---------------------------------------------------------------------------
# .mcaと.mccの場所にある、通常のファイルでないもの
# ---------------------------------------------------------------------------


def assert_quick_io_error(action) -> None:
    """操作が止まらずにIOエラーになることを確かめる"""
    finishes_within(lambda: assert_io_error(action))


@pytest.mark.parametrize("mode", [RegionFileMode.READ_ONLY, RegionFileMode.READ_WRITE],
                         ids=["read-only", "read-write"])
@pytest.mark.parametrize("kind", SPECIAL_KINDS)
def test_region_file_that_is_not_a_regular_file_is_an_io_error(work, kind, mode):
    path = os.path.join(work, "r.0.0.mca")
    make_special_file(path, kind)

    assert_quick_io_error(lambda: RegionFile.open(path, mode))


@pytest.mark.parametrize("mode", [RegionFileMode.READ_ONLY, RegionFileMode.READ_WRITE],
                         ids=["read-only", "read-write"])
@pytest.mark.parametrize("kind", SPECIAL_KINDS)
def test_folder_with_a_region_that_is_not_a_regular_file(work, kind, mode):
    make_special_file(os.path.join(work, "r.0.0.mca"), kind)

    with RegionFolder.open(work, mode) as folder:
        # フォルダと同じく、一覧には名前が出る
        assert folder.region_positions() == [RegionPos(0, 0)]
        assert_quick_io_error(folder.chunk_positions)
        assert_quick_io_error(lambda: folder.has_chunk(0, 0))
        assert_quick_io_error(lambda: folder.read_chunk(0, 0))
        assert_quick_io_error(lambda: folder.delete_chunk(0, 0))

        # 読み書きモードでは、書き込みも確かめる
        if mode == RegionFileMode.READ_WRITE:
            assert_quick_io_error(lambda: folder.write_chunk(0, 0, sample_chunk(0, 0)))


@pytest.mark.parametrize("kind", SPECIAL_KINDS)
def test_region_file_replaced_by_a_special_file_is_not_written(work, kind):
    path = os.path.join(work, "r.0.0.mca")
    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    region.write_chunk(0, 0, sample_chunk(0, 0))
    make_special_file(path, kind)
    before = sorted(os.listdir(work))

    assert_quick_io_error(region.flush)
    assert sorted(os.listdir(work)) == before


@pytest.mark.parametrize("kind", SPECIAL_KINDS)
def test_external_file_that_is_not_a_regular_file_cannot_be_read(work, kind):
    path = make_region(work)
    external = os.path.join(work, "c.0.0.mcc")
    os.remove(external)
    make_special_file(external, kind)

    with RegionFile.open(path) as region:
        assert_quick_io_error(lambda: region.read_chunk_raw(0, 0))
        assert_quick_io_error(lambda: region.read_chunk(0, 0))


@pytest.mark.parametrize("action", ["write", "shrink", "delete"])
@pytest.mark.parametrize("kind", SPECIAL_KINDS)
def test_external_file_that_is_not_a_regular_file_is_not_replaced_or_removed(work, kind, action):
    path = make_region(work)
    external = os.path.join(work, "c.0.0.mcc")
    os.remove(external)
    make_special_file(external, kind)
    before_names = sorted(os.listdir(work))
    before_region = read_file_bytes(path)
    region = RegionFile.open(path, RegionFileMode.READ_WRITE)

    # 書き換える、リージョンの中に収める、消す、のどれでも.mccの場所を調べる
    if action == "write":
        region.write_chunk_raw(0, 0, raw_chunk(external_bytes(2)))
    # リージョンに収まる大きさへ書き直す
    elif action == "shrink":
        region.write_chunk(0, 0, sample_chunk(0, 0))
    else:
        assert region.delete_chunk(0, 0)

    assert_quick_io_error(region.flush)
    assert sorted(os.listdir(work)) == before_names
    assert read_file_bytes(path) == before_region


def test_link_to_a_regular_file_is_followed(work):
    path = make_region(work)
    target = os.path.join(work, "data.bin")
    os.rename(path, target)

    try:
        os.symlink("data.bin", path)
    except (OSError, NotImplementedError):
        pytest.skip("シンボリックリンクを作れない環境")

    with RegionFile.open(path) as region:
        assert region.has_chunk(0, 0)
        assert region.read_chunk_raw(0, 0).data == external_bytes(1)


# ---------------------------------------------------------------------------
# 変更の無いリージョンを初めて変えるときの、置き換え先のフォルダの確認
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("linked", [False, True], ids=["direct", "linked"])
def test_folder_refuses_to_change_a_region_in_a_directory_without_write_access(work, linked):
    directory = os.path.join(work, "region")
    store = directory
    os.mkdir(directory)

    with RegionFile.open(os.path.join(directory, "r.0.0.mca"), RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, sample_chunk(0, 0))

    # リンクの場合は、置き換えるファイルのあるフォルダを調べる
    if linked:
        store = os.path.join(work, "store")
        os.mkdir(store)
        os.rename(os.path.join(directory, "r.0.0.mca"), os.path.join(store, "data.mca"))

        try:
            os.symlink(os.path.join("..", "store", "data.mca"), os.path.join(directory, "r.0.0.mca"))
        except (OSError, NotImplementedError):
            pytest.skip("シンボリックリンクを作れない環境")

    before = snapshot(store)
    folder = RegionFolder.open(directory, RegionFileMode.READ_WRITE)
    chmod_or_skip(store, 0o555, lambda: not can_create_in(store))

    try:
        assert_io_error(lambda: folder.write_chunk(0, 0, sample_chunk(9, 9)))
        assert_io_error(lambda: folder.write_chunk(1, 0, sample_chunk(1, 0)))
        assert_io_error(lambda: folder.delete_chunk(0, 0))
        # メモリの内容は変えない
        assert folder.read_chunk(0, 0) == sample_chunk(0, 0)
        assert not folder.has_chunk(1, 0)
        # 消すチャンクが無ければ、フォルダを調べない
        assert not folder.delete_chunk(2, 0)
        folder.flush()
        assert snapshot(store) == before
    finally:
        os.chmod(store, 0o755)

    # 原因を取り除けば書ける
    folder.write_chunk(1, 0, sample_chunk(1, 0))
    folder.close()
    assert sorted(os.listdir(store)) == sorted(before)

    with RegionFile.open(os.path.join(directory, "r.0.0.mca")) as reopened:
        assert reopened.has_chunk(1, 0)


def test_folder_probes_the_directory_with_a_temporary_file_only_before_the_first_change(work, monkeypatch):
    with RegionFile.open(os.path.join(work, "r.0.0.mca"), RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, sample_chunk(0, 0))

    created = []
    real_open = os.open

    def recording_open(path, flags, *args, **kwargs):
        # 新しく作るファイルだけを覚える
        if flags & os.O_CREAT:
            created.append(os.path.basename(path))

        return real_open(path, flags, *args, **kwargs)

    with RegionFolder.open(work, RegionFileMode.READ_WRITE) as folder:
        monkeypatch.setattr(os, "open", recording_open)
        folder.write_chunk(1, 0, sample_chunk(1, 0))
        folder.write_chunk(2, 0, sample_chunk(2, 0))
        monkeypatch.undo()

        # 置き換えに使うものと同じ形の名前で1回だけ作り、すぐに消す
        assert len(created) == 1
        assert re.fullmatch(r"r\.0\.0\.mca\.[0-9a-f]{8}\.tmp", created[0])
        assert os.listdir(work) == ["r.0.0.mca"]


def test_folder_writes_to_a_directory_that_does_not_exist_yet(work):
    directory = os.path.join(work, "region")

    with RegionFolder.open(directory, RegionFileMode.READ_WRITE) as folder:
        folder.write_chunk(0, 0, sample_chunk(0, 0))
        # 書き出すまでは、確かめるためにフォルダを作らない
        assert not os.path.exists(directory)

    assert os.listdir(directory) == ["r.0.0.mca"]


# ---------------------------------------------------------------------------
# Windowsでの名前の変更のやり直し
# ---------------------------------------------------------------------------


def fail_renames(monkeypatch, winerror, failures: int, windows: bool = True) -> tuple:
    """名前の変更を、最初のfailures回だけwinerrorの番号で失敗させる
    試した回数と、待った秒数のリストを返す
    """
    attempts = []
    delays = []
    real_replace = os.replace

    def failing_replace(source, destination):
        attempts.append(os.path.basename(destination))

        # 指定した回数を超えたら、本当に名前を変える
        if len(attempts) > failures:
            real_replace(source, destination)
            return

        error = PermissionError(13, "アクセスが拒否されました")

        # winerrorの無い失敗は、番号を付けない
        if winerror is not None:
            error.winerror = winerror

        raise error

    monkeypatch.setattr(os, "replace", failing_replace)
    monkeypatch.setattr(_files, "_is_windows", lambda: windows)
    monkeypatch.setattr(_files, "_sleep", delays.append)
    return attempts, delays


def changed_region(work: str) -> RegionFile:
    """書き出していない変更を持つリージョンを作る"""
    region = RegionFile.open(os.path.join(work, "r.0.0.mca"), RegionFileMode.READ_WRITE)
    region.write_chunk(0, 0, sample_chunk(0, 0))
    return region


@pytest.mark.parametrize("winerror", [5, 32, 33])
@pytest.mark.parametrize("failures", [1, 6])
def test_windows_retries_a_rename_that_hits_a_file_in_use(work, monkeypatch, winerror, failures):
    region = changed_region(work)
    attempts, delays = fail_renames(monkeypatch, winerror, failures)

    region.flush()
    monkeypatch.undo()

    assert len(attempts) == failures + 1
    assert delays == [0.01, 0.02, 0.04, 0.08, 0.16, 0.32][:failures]
    assert os.listdir(work) == ["r.0.0.mca"]


def test_windows_gives_up_after_seven_attempts(work, monkeypatch):
    region = changed_region(work)
    attempts, delays = fail_renames(monkeypatch, 32, 100)

    assert_io_error(region.flush)
    monkeypatch.undo()

    assert len(attempts) == 7
    assert delays == [0.01, 0.02, 0.04, 0.08, 0.16, 0.32]
    assert os.listdir(work) == []

    # 変更はメモリに残る
    region.flush()
    assert os.listdir(work) == ["r.0.0.mca"]


@pytest.mark.parametrize("winerror, windows", [(2, True), (None, True), (32, False)],
                         ids=["other-error", "no-winerror", "not-windows"])
def test_other_rename_failures_are_not_retried(work, monkeypatch, winerror, windows):
    region = changed_region(work)
    attempts, delays = fail_renames(monkeypatch, winerror, 100, windows)

    assert_io_error(region.flush)

    assert len(attempts) == 1
    assert delays == []


def test_windows_detection_follows_the_running_system():
    assert _files._is_windows() == (sys.platform == "win32")


@pytest.mark.skipif(sys.platform != "win32", reason="開いたままのファイルを置き換えられないのはWindowsだけ")
def test_flush_succeeds_when_the_target_is_closed_shortly_after(work):
    path = make_region(work)
    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    region.write_chunk(2, 0, sample_chunk(2, 0))
    # 名前の変更を妨げる形で開き、少しあとで閉じる
    holder = open(path, "rb")
    timer = threading.Timer(0.1, holder.close)
    timer.start()

    try:
        region.flush()
    finally:
        timer.join()
        holder.close()

    with RegionFile.open(path) as reopened:
        assert reopened.has_chunk(2, 0)


# ---------------------------------------------------------------------------
# Windowsでの、書き込み用に開く確認と.mccの削除のやり直し
# ---------------------------------------------------------------------------


def changed_existing_region(work: str) -> tuple:
    """ファイルのあるリージョンを開き、書き出していない変更を持たせる
    リージョンとパスを返す
    """
    path = os.path.join(work, "r.0.0.mca")

    with RegionFile.open(path, RegionFileMode.READ_WRITE) as region:
        region.write_chunk(0, 0, sample_chunk(0, 0))

    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    region.write_chunk(1, 0, sample_chunk(1, 0))
    return region, path


def fail_write_checks(monkeypatch, path: str, failures: int, code: int = errno.EACCES,
                      windows: bool = True) -> tuple:
    """pathを書き込み用に開く確認を、最初のfailures回だけcodeのエラーで失敗させる
    試した回数と、待った秒数のリストを返す
    """
    attempts = []
    delays = []
    real_open = os.open

    def failing_open(target, flags, *args, **kwargs):
        # O_WRONLYだけを指定して開くのは、置き換える前の確認だけ
        if target == path and flags == os.O_WRONLY:
            attempts.append(target)

            # 指定した回数までは、開けないことにする
            if len(attempts) <= failures:
                raise OSError(code, "開けない")

        return real_open(target, flags, *args, **kwargs)

    monkeypatch.setattr(os, "open", failing_open)
    monkeypatch.setattr(_files, "_is_windows", lambda: windows)
    monkeypatch.setattr(_files, "_sleep", delays.append)
    return attempts, delays


@pytest.mark.parametrize("failures", [2, 6])
def test_windows_retries_the_write_check_of_a_shared_file(work, monkeypatch, failures):
    region, path = changed_existing_region(work)
    attempts, delays = fail_write_checks(monkeypatch, path, failures)

    region.flush()
    monkeypatch.undo()

    assert len(attempts) == failures + 1
    assert delays == [0.01, 0.02, 0.04, 0.08, 0.16, 0.32][:failures]

    with RegionFile.open(path) as reopened:
        assert reopened.has_chunk(1, 0)


def test_windows_gives_up_the_write_check_after_seven_attempts(work, monkeypatch):
    region, path = changed_existing_region(work)
    before = snapshot(work)
    attempts, delays = fail_write_checks(monkeypatch, path, 100)

    assert_io_error(region.flush)
    monkeypatch.undo()

    assert len(attempts) == 7
    assert delays == [0.01, 0.02, 0.04, 0.08, 0.16, 0.32]
    assert snapshot(work) == before

    # 変更はメモリに残る
    region.flush()

    with RegionFile.open(path) as reopened:
        assert reopened.has_chunk(1, 0)


def test_write_check_of_a_read_only_file_does_not_wait(work, monkeypatch):
    region, path = changed_existing_region(work)
    before = snapshot(work)
    chmod_or_skip(path, 0o444, lambda: not can_write(path))
    attempts, delays = fail_write_checks(monkeypatch, path, 0)

    assert_io_error(region.flush)
    monkeypatch.undo()
    os.chmod(path, 0o644)

    assert len(attempts) == 1
    assert delays == []
    assert snapshot(work) == before


@pytest.mark.parametrize("code, windows", [(errno.EPERM, True), (errno.EMFILE, True),
                                           (errno.EACCES, False)],
                         ids=["not-permitted", "too-many-files", "not-windows"])
def test_other_write_check_failures_are_not_retried(work, monkeypatch, code, windows):
    region, path = changed_existing_region(work)
    attempts, delays = fail_write_checks(monkeypatch, path, 100, code, windows)

    assert_io_error(region.flush)

    assert len(attempts) == 1
    assert delays == []


def region_dropping_an_external_file(work: str) -> tuple:
    """次のflushで.mccを消すリージョンを作る
    リージョンと.mccのパスを返す
    """
    path = make_region(work)
    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    # .mccに置いていたチャンクを、内部に収まる大きさに書き直す
    region.write_chunk(0, 0, sample_chunk(0, 0))
    return region, os.path.join(work, "c.0.0.mcc")


def fail_removals(monkeypatch, path: str, winerror, failures: int, windows: bool = True) -> tuple:
    """pathの削除を、最初のfailures回だけwinerrorの番号で失敗させる
    試した回数と、待った秒数のリストを返す
    """
    attempts = []
    delays = []
    real_remove = os.remove

    def failing_remove(target):
        # ほかのファイルの削除は、そのまま通す
        if target == path:
            attempts.append(target)

            # 指定した回数までは、消せないことにする
            if len(attempts) <= failures:
                error = PermissionError(13, "使用中")
                error.winerror = winerror
                raise error

        real_remove(target)

    monkeypatch.setattr(os, "remove", failing_remove)
    monkeypatch.setattr(_files, "_is_windows", lambda: windows)
    monkeypatch.setattr(_files, "_sleep", delays.append)
    return attempts, delays


@pytest.mark.parametrize("winerror", [5, 32, 33])
def test_windows_retries_removing_an_external_file_in_use(work, monkeypatch, winerror):
    region, external = region_dropping_an_external_file(work)
    attempts, delays = fail_removals(monkeypatch, external, winerror, 2)

    region.flush()
    monkeypatch.undo()

    assert len(attempts) == 3
    assert delays == [0.01, 0.02]
    assert sorted(os.listdir(work)) == ["r.0.0.mca"]


def test_windows_gives_up_removing_an_external_file_after_seven_attempts(work, monkeypatch):
    region, external = region_dropping_an_external_file(work)
    attempts, delays = fail_removals(monkeypatch, external, 32, 100)

    assert_io_error(region.flush)
    monkeypatch.undo()

    assert len(attempts) == 7
    assert delays == [0.01, 0.02, 0.04, 0.08, 0.16, 0.32]
    assert os.path.exists(external)

    # もう一度呼べば消せる
    region.flush()
    assert sorted(os.listdir(work)) == ["r.0.0.mca"]


def test_external_file_that_disappears_while_retrying_counts_as_removed(work, monkeypatch):
    region, external = region_dropping_an_external_file(work)
    delays = []
    real_remove = os.remove

    def removed_by_another_program(target):
        # 1回目は、ほかのプログラムが消したことにしたうえで、使用中の失敗を返す
        if target == external and os.path.exists(target):
            real_remove(target)
            error = PermissionError(13, "使用中")
            error.winerror = 5
            raise error

        real_remove(target)

    monkeypatch.setattr(os, "remove", removed_by_another_program)
    monkeypatch.setattr(_files, "_is_windows", lambda: True)
    monkeypatch.setattr(_files, "_sleep", delays.append)

    region.flush()
    monkeypatch.undo()

    assert delays == [0.01]
    assert sorted(os.listdir(work)) == ["r.0.0.mca"]


@pytest.mark.parametrize("winerror, windows", [(19, True), (None, True), (32, False)],
                         ids=["other-error", "no-winerror", "not-windows"])
def test_other_removal_failures_are_not_retried(work, monkeypatch, winerror, windows):
    region, external = region_dropping_an_external_file(work)
    attempts, delays = fail_removals(monkeypatch, external, winerror, 100, windows)

    assert_io_error(region.flush)

    assert len(attempts) == 1
    assert delays == []


@pytest.mark.skipif(sys.platform != "win32", reason="共有の指定でファイルを開けるのはWindowsだけ")
def test_flush_succeeds_when_a_holder_that_denies_writing_closes_shortly_after(work):
    import _winapi

    path = make_region(work)
    region = RegionFile.open(path, RegionFileMode.READ_WRITE)
    region.write_chunk(2, 0, sample_chunk(2, 0))
    # 読み取りだけを共有して開くと、閉じるまでほかから書き込み用に開けない
    share_read = 1
    handle = _winapi.CreateFile(path, _winapi.GENERIC_READ, share_read, _winapi.NULL,
                                _winapi.OPEN_EXISTING, 0, _winapi.NULL)
    timer = threading.Timer(0.1, _winapi.CloseHandle, [handle])
    # 共有の指定で、今は書き込み用に開けなくなっていることも確かめる
    blocked = not can_write(path)
    timer.start()

    try:
        region.flush()
    finally:
        timer.join()

    assert blocked

    with RegionFile.open(path) as reopened:
        assert reopened.has_chunk(2, 0)


# ---------------------------------------------------------------------------
# ディスクへの同期
# ---------------------------------------------------------------------------


class FakeFcntl:
    """fcntlの代わりに、呼ばれた操作を記録する"""

    def __init__(self, supported: bool) -> None:
        self.supported = supported
        self.calls = []

    def fcntl(self, descriptor, operation) -> int:
        self.calls.append((stat.S_ISDIR(os.fstat(descriptor).st_mode), operation))

        # 対応しないファイルシステムは失敗を返す
        if not self.supported:
            raise OSError(45, "対応していない")

        return 0


def flush_with_sync(work: str, monkeypatch, full_sync, supported: bool = True) -> tuple:
    """同期の呼び出しを記録しながらflushする
    fcntlの呼び出しと、os.fsyncの対象がフォルダだったかの記録を返す
    """
    fake = FakeFcntl(supported)
    synced = []
    real_fsync = os.fsync

    def recording_fsync(descriptor):
        synced.append(stat.S_ISDIR(os.fstat(descriptor).st_mode))
        real_fsync(descriptor)

    region = changed_region(work)
    monkeypatch.setattr(_files, "fcntl", fake)
    monkeypatch.setattr(_files, "_FULL_SYNC", full_sync)
    monkeypatch.setattr(os, "fsync", recording_fsync)
    region.flush()
    monkeypatch.undo()
    return fake.calls, synced


def expected_syncs() -> list:
    """flushで同期するもの
    一時ファイルと、フォルダを開ける環境ではそのフォルダ
    """
    # Windowsはフォルダを開けないので、ファイルだけになる
    if os.name == "nt":
        return [False]

    return [False, True]


def test_sync_uses_the_full_sync_when_the_system_has_it(work, monkeypatch):
    calls, synced = flush_with_sync(work, monkeypatch, 51)

    assert calls == [(folder, 51) for folder in expected_syncs()]
    assert synced == []


def test_sync_falls_back_to_fsync_on_a_file_system_without_full_sync(work, monkeypatch):
    calls, synced = flush_with_sync(work, monkeypatch, 51, supported=False)

    assert len(calls) == len(expected_syncs())
    assert synced == expected_syncs()


def test_sync_uses_fsync_where_there_is_no_full_sync(work, monkeypatch):
    calls, synced = flush_with_sync(work, monkeypatch, None)

    assert calls == []
    assert synced == expected_syncs()


@pytest.mark.skipif(sys.platform != "darwin", reason="F_FULLFSYNCはmacOSだけにある")
def test_full_sync_is_selected_on_macos():
    import fcntl

    assert _files._FULL_SYNC == fcntl.F_FULLFSYNC


@pytest.mark.parametrize("payload", [
    lz4_block(0x30, 4, 100, b"abcd"),
    lz4_block(0x10, 4, 100, b"abcd"),
    lz4_block(0x20, 4, 100, b"abcd"),
], ids=["unknown-method", "stored-length-mismatch", "compressed"])
def test_lz4_checks_the_limit_before_the_method(payload):
    with pytest.raises(SpringNbtError) as info:
        decompress_lz4(payload, 10)

    assert info.value.code == ErrorCode.LIMIT_EXCEEDED
