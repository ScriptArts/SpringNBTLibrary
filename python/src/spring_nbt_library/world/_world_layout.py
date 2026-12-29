"""ワールドの構成の世代
ライブラリの内部だけで使う
公開APIには出さない

世代ごとの違いはこの表に集める
ワールドと``level.dat``の読み書きは表の値に従い、DataVersionによる分岐をほかの場所に書かない
"""

from __future__ import annotations

import os
from typing import FrozenSet, Hashable, List, Optional, Sequence

from .._integers import describe
from ..anvil._files import is_directory
from ..errors import ErrorCode, SpringNbtError
from ..nbt import NbtCompound
from ._chunk_format import OLDEST_FORMAT_DATA_VERSION

#: L2（26.1以降）が始まるDataVersion
L2_MIN_DATA_VERSION = 4786

#: 標準の次元のIDと、L1でのワールド直下からの相対ディレクトリ
#: 並びがL1の``dimension_ids``の並びになる
_L1_STANDARD_DIMENSIONS = (
    ("minecraft:overworld", ""),
    ("minecraft:the_nether", "DIM-1"),
    ("minecraft:the_end", "DIM1"),
)

#: 次元のフォルダの中身にあたるフォルダ
#: どれかを直接持つフォルダを次元とする
_DIMENSION_CONTENTS = ("region", "entities", "poi", "data")

#: L1の``Difficulty``の数値と名前
_L1_DIFFICULTIES = ("peaceful", "easy", "normal", "hard")


def _is_l1_standard(dimension_id: str) -> bool:
    """L1の標準の次元のIDか"""
    for standard_id, _ in _L1_STANDARD_DIMENSIONS:
        # 標準の次元のIDと一致すれば真
        if dimension_id == standard_id:
            return True

    return False


def _identity(path: str) -> Hashable:
    """フォルダを綴りによらず見分けるための値

    大文字と小文字を区別しないファイルシステムでは同じフォルダを違う綴りで指せるので、
    パスの文字列ではなく、デバイスとinodeで見分ける
    """
    try:
        info = os.stat(path)
    except OSError:
        return os.path.normcase(path)

    # inodeを返さないファイルシステムでは、パスで見分ける
    if info.st_ino == 0:
        return os.path.normcase(path)

    return (info.st_dev, info.st_ino)


def _lineage(path: str) -> FrozenSet[Hashable]:
    """実体のパスpathのフォルダと、その上の階層すべてを見分ける値

    リンクの先がこの中にあれば、そのリンクは上の階層を指している
    """
    found = []
    current = path

    # ルートまで、親を順にたどる
    while True:
        found.append(_identity(current))
        parent = os.path.dirname(current)

        # ルートの親はルート自身
        if parent == current:
            return frozenset(found)

        current = parent


def _holds_dimension(directory: str) -> bool:
    """次元の中身にあたるフォルダを直接持つか"""
    for name in _DIMENSION_CONTENTS:
        # 1つでもあれば次元
        if is_directory(os.path.join(directory, name)):
            return True

    return False


def _names(directory: str) -> List[str]:
    """直下にあるものの名前を返す"""
    try:
        return os.listdir(directory)
    except OSError as error:
        raise SpringNbtError(ErrorCode.IO, "dimensionsを走査できない: %s" % directory) from error


def _child_directories(directory: str) -> List[str]:
    """直下のフォルダの名前を返す"""
    return [name for name in _names(directory) if is_directory(os.path.join(directory, name))]


def _walk_dimension(world_directory: str, names: Sequence[str]) -> Optional[str]:
    """dimensions/の下をnamesの順にたどり、着いたフォルダのパスを返す

    列挙でたどらないフォルダを通る場合はNoneを返す
    """
    current = os.path.join(world_directory, "dimensions")

    # dimensionsが無ければ、たどる次元も無い
    if not is_directory(current):
        return None

    passed = _lineage(os.path.realpath(world_directory)) | _lineage(os.path.realpath(current))

    # 名前を1つずつ下る
    for name in names:
        # 大文字小文字を区別しないファイルシステムでも、一覧にある書き方だけを認める
        if name not in _names(current):
            return None

        current = os.path.join(current, name)

        # ファイルは次元の途中にならない
        if not is_directory(current):
            return None

        real = os.path.realpath(current)

        # 列挙と同じく、上の階層を指すリンクは通らない
        if _identity(real) in passed:
            return None

        passed |= _lineage(real)

    return current


def _collect_dimensions(directory: str, prefix: str, passed: FrozenSet[Hashable],
                        found: List[str]) -> None:
    """directoryの下をたどり、次元のパスをfoundへ足す

    ``passed``は、ワールドのフォルダと、ここまでに通ってきたフォルダと、それらの上の階層を見分ける値
    """
    for name in _child_directories(directory):
        # 次元の中身のフォルダへは降りない
        if name in _DIMENSION_CONTENTS:
            continue

        child = os.path.join(directory, name)
        real = os.path.realpath(child)

        # 上の階層を指すリンクをたどると、終わらなくなるか、ワールドの外まで調べることになる
        if _identity(real) in passed:
            continue

        relative = prefix + name

        # 次元の中にさらに次元があることもあるので、下もたどる
        if _holds_dimension(child):
            found.append(relative)

        _collect_dimensions(child, relative + "/", passed | _lineage(real), found)


class WorldLayout:
    """ワールドの構成の世代1つ分"""

    __slots__ = ("legacy", "player_folder", "data_folder")

    def __init__(self, legacy: bool,
                 player_folder: List[str], data_folder: List[str]) -> None:
        #: 標準の次元が直下と``DIM-1/`` ``DIM1/``に置かれ、``level.dat``にスポーンなどが直に入る構成か
        self.legacy = legacy
        #: ワールド直下からプレイヤーデータのフォルダまでの道
        self.player_folder = player_folder
        #: 次元のフォルダから付随データのフォルダまでの道
        self.data_folder = data_folder

    @staticmethod
    def for_data_version(data_version: int) -> "WorldLayout":
        """DataVersionから世代を引く
        L1より古い値もL1として扱う
        """
        # 境界以上ならL2、それ未満はL1
        if data_version >= L2_MIN_DATA_VERSION:
            return _L2

        return _L1

    @staticmethod
    def detect(data: NbtCompound, override: Optional[int]) -> "WorldLayout":
        """``level.dat``の``Data``と、利用者の指定から世代を決める

        指定があればそれを使い、無ければ``Data.DataVersion``で決める
        ``DataVersion``が無い古いワールドはL1として扱う

        :raises SpringNbtError: 指定が扱える下限より小さい場合
        """
        # 指定は下限より小さいと解釈のしようがない
        if override is not None:
            if override < OLDEST_FORMAT_DATA_VERSION:
                raise SpringNbtError.invalid_argument(
                    "世代を選ぶDataVersionは%d以上でなければならない: %s"
                    % (OLDEST_FORMAT_DATA_VERSION, describe(override)))

            return WorldLayout.for_data_version(override)

        found = data.opt_int("DataVersion")

        # DataVersionが無いのは1.9より前のワールドなのでL1
        if found is None:
            return _L1

        return WorldLayout.for_data_version(found)

    def dimension_directory(self, world_directory: str, dimension_id: str) -> str:
        """次元のフォルダのパス
        次元のIDは名前空間つきで渡す
        """
        colon = dimension_id.index(":")
        namespace = dimension_id[:colon]
        path = dimension_id[colon + 1:]

        # L1の標準の次元は、ワールド直下か``DIM-1/`` ``DIM1/``に置かれる
        if self.legacy:
            for standard_id, relative in _L1_STANDARD_DIMENSIONS:
                # 標準の次元ならその専用の場所を返す
                if dimension_id == standard_id:
                    # オーバーワールドはワールドのフォルダそのもの
                    if relative == "":
                        return world_directory

                    return os.path.join(world_directory, relative)

        # IDの区切りは"/"なので、OSの区切りに直してつなげる
        return os.path.join(world_directory, "dimensions", namespace, *path.split("/"))

    def has_dimension(self, world_directory: str, dimension_id: str) -> bool:
        """次元が存在するか
        :meth:`dimension_ids`が返すIDだけを、存在するものとする
        """
        # L1の標準の次元は、専用の場所で判断する
        if self.legacy and _is_l1_standard(dimension_id):
            directory = self.dimension_directory(world_directory, dimension_id)

            # オーバーワールドはワールド直下なので、``region/``の有無で判断する
            if dimension_id == _L1_STANDARD_DIMENSIONS[0][0]:
                return is_directory(os.path.join(directory, "region"))

            return is_directory(directory)

        colon = dimension_id.index(":")
        namespace = dimension_id[:colon]
        parts = dimension_id[colon + 1:].split("/")

        # 名前空間に区切りがあるIDと、空の部分や"." ".."を含むIDは列挙で返らないので、フォルダを調べない
        if "/" in namespace or any(part in ("", ".", "..") for part in [namespace, *parts]):
            return False

        # 次元の中身のフォルダは、次元のパスにならない
        if any(part in _DIMENSION_CONTENTS for part in parts):
            return False

        directory = _walk_dimension(world_directory, [namespace, *parts])
        return directory is not None and _holds_dimension(directory)

    def dimension_ids(self, world_directory: str) -> List[str]:
        """存在する次元のIDを返す
        L1では標準の3つを固定の順に並べ、そのあとにデータパックの次元をIDの順に並べる
        """
        found = []

        # L1の標準の次元は固定の順で先に並べる
        if self.legacy:
            for standard_id, _ in _L1_STANDARD_DIMENSIONS:
                # 存在する標準の次元だけを数える
                if self.has_dimension(world_directory, standard_id):
                    found.append(standard_id)

        extra = []
        root = os.path.join(world_directory, "dimensions")

        # dimensionsが無いワールドには、追加の次元が無い
        if is_directory(root):
            # ワールドのフォルダやその上を指すリンクもたどらないよう、ワールドの実体から比べる
            above = _lineage(os.path.realpath(world_directory)) | _lineage(os.path.realpath(root))

            # dimensions/<名前空間>/の下を、次元のパスの深さまでたどる
            for namespace_name in _child_directories(root):
                # 名前にコロンを含むと、次元のIDが別の名前空間として読まれるので数えない
                if ":" in namespace_name:
                    continue

                namespace_dir = os.path.join(root, namespace_name)
                real = os.path.realpath(namespace_dir)

                # 名前空間のフォルダが上の階層を指すリンクなら、たどらない
                if _identity(real) in above:
                    continue

                paths: List[str] = []
                _collect_dimensions(namespace_dir, "", above | _lineage(real), paths)

                # 見つけたパスに名前空間を付ける
                for path_name in paths:
                    dimension_id = "%s:%s" % (namespace_name, path_name)

                    # L1では標準の次元をdimensions/の下からは探さない
                    if self.legacy and _is_l1_standard(dimension_id):
                        continue

                    extra.append(dimension_id)

        # 走査順がファイルシステム依存にならないよう並べる
        extra.sort()
        return found + extra

    def player_directory(self, world_directory: str) -> str:
        """プレイヤーデータのフォルダのパス"""
        return os.path.join(world_directory, *self.player_folder)

    def data_file_path(self, dimension_directory: str, name: str) -> str:
        """次元のフォルダの下の付随データのファイルのパス"""
        return os.path.join(dimension_directory, *self.data_folder, name + ".dat")

    def spawn_pos(self, data: NbtCompound) -> List[int]:
        """スポーン地点の``[x, y, z]``"""
        # 1.21.8までは3つの整数に分かれて入っている
        # 1.21.9からは``spawn``にまとまっているので、あればそちらを読む
        if self.legacy and "spawn" not in data:
            return [data.get_int("SpawnX"), data.get_int("SpawnY"), data.get_int("SpawnZ")]

        return data.get_compound("spawn").get_int_array("pos")

    def spawn_dimension(self, data: NbtCompound) -> str:
        """スポーン地点の次元ID

        :raises SpringNbtError: この世代の``level.dat``に無い場合（``UNSUPPORTED_FEATURE``）
        """
        # 1.21.8までのlevel.datには、スポーン地点の次元を持つキーが無い
        if self.legacy and "spawn" not in data:
            raise SpringNbtError.unsupported_feature(
                "Data.spawnの無いlevel.dat（1.21.8まで）には、スポーン地点の次元が無い")

        return data.get_compound("spawn").get_string("dimension")

    def difficulty(self, data: NbtCompound) -> str:
        """難易度（``normal``など）

        :raises SpringNbtError: 数値が0〜3の外の場合（``MALFORMED_DATA``）
        """
        # L1は0〜3の数値で入っている
        if self.legacy:
            number = data.get_byte("Difficulty")

            if number < 0 or number >= len(_L1_DIFFICULTIES):
                raise SpringNbtError.malformed("Difficultyが0〜3の外: %d" % number)

            return _L1_DIFFICULTIES[number]

        return data.get_compound("difficulty_settings").get_string("difficulty")

    def is_hardcore(self, data: NbtCompound) -> bool:
        """ハードコアか"""
        # L1は``Data``の直下に入っている
        if self.legacy:
            return data.get_bool("hardcore")

        return data.get_compound("difficulty_settings").get_bool("hardcore")


#: L1: 1.13〜1.21.x
_L1 = WorldLayout(
    legacy=True,
    player_folder=["playerdata"],
    data_folder=["data"])

#: L2: 26.1以降
_L2 = WorldLayout(
    legacy=False,
    player_folder=["players", "data"],
    data_folder=["data", "minecraft"])
