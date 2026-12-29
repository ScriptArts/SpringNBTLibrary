"""Minecraft Java版のセーブデータ1つ分と、その中の次元

26.1以降は構成が大きく変わっており、標準の3次元も``dimensions/<名前空間>/<パス>/``の下に並ぶ
それより前の構成も、``level.dat``のDataVersionで見分けて読み書きできる
"""

from __future__ import annotations

import contextlib
import os
import stat
from typing import Dict, List, Optional, Tuple, Union

try:
    import fcntl
except ImportError:
    # Windowsにはfcntlが無い
    # その場合session.lockの確認は行わない
    fcntl = None

from .._integers import I32_MAX, I32_MIN, to_block_coordinates, to_i32
from ..anvil import ChunkPos, RegionFileMode, RegionFolder
from ..anvil._files import (file_exists, is_directory, is_regular_file, replace_files,
                             resolve_link)
from ..errors import ErrorCode, SpringNbtError
from ..nbt import NamedTag, NbtCompound, read_file, write_bytes
from .block_state import BlockState
from ._world_layout import WorldLayout
from .chunk import Chunk, ChunkReadOptions, ChunkWriteOptions

__all__ = ["Dimension", "LevelData", "MinecraftWorld", "WorldOpenOptions"]


class WorldOpenOptions:
    """ワールドを開くときの動作"""

    def __init__(self, writable: bool = False, ignore_session_lock: bool = False,
                 chunk_read: Optional[ChunkReadOptions] = None,
                 chunk_write: Optional[ChunkWriteOptions] = None,
                 format_data_version: Optional[int] = None) -> None:
        #: 読み書きで開くか
        #: 既定は読み取り専用
        self.writable = writable

        #: ``session.lock``の確認を飛ばすか
        #:
        #: Minecraftが起動中のワールドへ書き込むとデータがおかしくなる
        #: 既定では書き込みモードで開くときに必ず確認する
        #: これを立てるのは自己責任
        self.ignore_session_lock = ignore_session_lock

        #: チャンク読み込みのオプション
        if chunk_read is None:
            self.chunk_read = ChunkReadOptions()
        else:
            self.chunk_read = chunk_read

        #: チャンク書き込みのオプション
        if chunk_write is None:
            self.chunk_write = ChunkWriteOptions()
        else:
            self.chunk_write = chunk_write

        #: ワールドの構成の世代を選ぶDataVersion
        #:
        #: Noneなら、``level.dat``のDataVersionで選ぶ
        #: 1519以上でなければならない
        #: そのワールドから読むすべてのチャンクの世代にも効き、``chunk_read.format_data_version``より優先する
        self.format_data_version = format_data_version


class LevelData:
    """``level.dat``の内容

    26.1以降は大幅に軽量化されており、ゲームルールやワールド生成設定は``data/minecraft/``配下の個別ファイルへ分離されている
    それより前は、``level.dat``の中に入っている

    スポーン地点・難易度・ハードコアの取得子は、構成の世代ごとのキーを読む
    """

    __slots__ = ("_root_name", "raw", "data", "_layout")

    def __init__(self, named: NamedTag, format_data_version: Optional[int] = None) -> None:
        self._root_name = named.name
        self.raw = named.tag
        self.data = named.tag.get_compound("Data")
        self._layout = WorldLayout.detect(self.data, format_data_version)

    @property
    def data_version(self) -> int:
        """チャンク構造のバージョン"""
        return self.data.get_int("DataVersion")

    @property
    def level_name(self) -> str:
        """ワールド名"""
        return self.data.get_string("LevelName")

    @property
    def time(self) -> int:
        """ワールドの経過時間（tick）"""
        return self.data.get_long("Time")

    @property
    def game_type(self) -> int:
        """ゲームモード
        0=サバイバル 1=クリエイティブ 2=アドベンチャー 3=スペクテイター
        """
        return self.data.get_int("GameType")

    @property
    def spawn_pos(self) -> List[int]:
        """スポーン地点の``[x, y, z]``"""
        return self._layout.spawn_pos(self.data)

    @property
    def spawn_dimension(self) -> str:
        """スポーン地点の次元ID

        ``Data.spawn``が無い``level.dat``（1.21.8まで）でだけ、``UNSUPPORTED_FEATURE``になる
        """
        return self._layout.spawn_dimension(self.data)

    @property
    def difficulty(self) -> str:
        """難易度（``normal``など）

        26.1より前の数値は、0 ``peaceful`` 1 ``easy`` 2 ``normal`` 3 ``hard``に直す
        """
        return self._layout.difficulty(self.data)

    @property
    def is_hardcore(self) -> bool:
        """ハードコアか"""
        return self._layout.is_hardcore(self.data)

    @property
    def version_name(self) -> str:
        """バージョン名（``26.3``など）"""
        return self.data.get_compound("Version").get_string("Name")

    def to_named_tag(self) -> NamedTag:
        """書き出し用の:class:`NamedTag`を作る"""
        return NamedTag(self._root_name, self.raw)


class Dimension:
    """ワールド内の次元1つ分
    ``region/`` ``entities/`` ``poi/``をまとめて扱う

    ブロックの取得・設定は**絶対ワールド座標**で行い、リージョン・チャンク・セクションの解決は内部で済ませる
    """

    #: オーバーワールドの次元ID
    OVERWORLD = "minecraft:overworld"

    #: ネザーの次元ID
    THE_NETHER = "minecraft:the_nether"

    #: エンドの次元ID
    THE_END = "minecraft:the_end"

    def __init__(self, dimension_id: str, directory: str, options: WorldOpenOptions,
                 layout: WorldLayout) -> None:
        """ワールドが内部で作る
        利用者は直接作らず、``MinecraftWorld.dimension()``で得る
        """
        self.id = dimension_id
        self.directory = directory
        self._options = options
        self._layout = layout
        # キーは読んだ位置
        # xPosやzPosが食い違うチャンクも、読んだ位置へ書き戻す
        self._chunk_cache: Dict[Tuple[int, int], Chunk] = {}
        self._regions: Optional[RegionFolder] = None
        self._entities: Optional[RegionFolder] = None
        self._poi: Optional[RegionFolder] = None
        self._closed = False

    def __enter__(self) -> "Dimension":
        return self

    def __exit__(self, exc_type, exc_value, traceback) -> None:
        self.close()

    def region_folder(self) -> Optional[RegionFolder]:
        """地形のリージョンフォルダ
        無ければNone
        """
        self._regions = self._folder(self._regions, "region")
        return self._regions

    def entity_folder(self) -> Optional[RegionFolder]:
        """エンティティのリージョンフォルダ
        無ければNone
        """
        self._entities = self._folder(self._entities, "entities")
        return self._entities

    def poi_folder(self) -> Optional[RegionFolder]:
        """POIのリージョンフォルダ
        無ければNone
        """
        self._poi = self._folder(self._poi, "poi")
        return self._poi

    def data_file(self, name: str) -> Optional[NbtCompound]:
        """``data/minecraft/<name>.dat``を読む
        存在しなければNone

        次元ごとの``world_border`` / ``raids`` / ``chunk_tickets``などが入る
        26.1より前は``data/<name>.dat``を読む
        """
        self._ensure_open()
        path = self._layout.data_file_path(self.directory, name)

        # 通常のファイルでなければ、無いものとする
        if not is_regular_file(path):
            return None

        return read_file(path).tag

    def chunk_positions(self) -> List[ChunkPos]:
        """この次元に存在する全チャンクの座標を返す"""
        self._ensure_open()
        folder = self.region_folder()

        if folder is None:
            return []

        return folder.chunk_positions()

    def chunk(self, chunk_x: int, chunk_z: int) -> Optional[Chunk]:
        """チャンクを読む
        読み込んだチャンクはキャッシュされ、次回は同じインスタンスが返る

        :raises SpringNbtError: 座標がi32に収まる整数でない場合（INVALID_ARGUMENT）
        """
        return self._chunk_at(to_i32(chunk_x, "chunk_x"), to_i32(chunk_z, "chunk_z"))

    def _chunk_at(self, chunk_x: int, chunk_z: int) -> Optional[Chunk]:
        """確かめ済みの座標のチャンクを読む（内部用）"""
        self._ensure_open()
        key = (chunk_x, chunk_z)
        cached = self._chunk_cache.get(key)

        if cached is not None:
            return cached

        folder = self.region_folder()

        if folder is None:
            return None

        nbt = folder.read_chunk(chunk_x, chunk_z)

        if nbt is None:
            return None

        chunk = Chunk.from_nbt(nbt, self._options.chunk_read)
        chunk._mark_read(key)
        self._chunk_cache[key] = chunk
        return chunk

    def save_chunk(self, chunk: Chunk) -> None:
        """チャンクを書き戻す

        :meth:`chunk`が返したチャンクは読んだ位置へ書く
        読んだあとにxPosかzPosを書き換えたチャンクと、ほかのチャンクは、xPosとzPosの位置へ書く

        書く位置にこの次元がキャッシュしているチャンク自身を渡した場合は、キャッシュに残して変更の印を下ろす
        ほかのチャンクはキャッシュに置かず、書いた位置の別のチャンクもキャッシュから外すので、次の:meth:`chunk`は読み直す
        キャッシュに無いチャンクをそのあと書き換えても、この次元の:meth:`flush`では書かれない

        別の次元やワールドで読んだチャンクと、この次元のキャッシュから外れたチャンクは、変更の印も読んだ位置も変えない
        読んだ次元の:meth:`flush`が、残っている変更を書き戻せるようにするため

        :raises SpringNbtError: 同じ位置のキャッシュに別のチャンクがあり、
            未保存の変更を持つ場合（INVALID_ARGUMENT）
        """
        self._ensure_open()
        self._ensure_writable()
        folder = self.region_folder()

        if folder is None:
            raise SpringNbtError.invalid_argument(
                "region/ が無い次元には書き込めない: %s" % self.id)

        key = chunk._save_target()
        cached = self._chunk_cache.get(key)

        # 別のチャンクに未保存の変更があれば、上書きで失わないようエラーにする
        if cached is not None and cached is not chunk and cached.is_modified:
            raise SpringNbtError.invalid_argument(
                "チャンク (%d, %d) には未保存の変更がある。先にflushすること" % key)

        folder.write_chunk(key[0], key[1], chunk._build_nbt(self._options.chunk_write))

        # 書いた位置のキャッシュにあるチャンク自身は、そのまま使い続ける
        if cached is chunk:
            chunk.is_modified = False
            # 次に書く位置が今回と同じになるよう、今のxPosとzPosを覚え直す
            chunk._mark_read(key)
            return

        # 別のチャンクが残ると書いた内容が読めないので外し、次はリージョンから読み直す
        if cached is not None:
            del self._chunk_cache[key]

        previous = chunk._read_position

        # どの次元のchunkも返していないチャンクは、変更の印だけを下ろす
        if previous is None:
            chunk.is_modified = False
            return

        # 別の位置へ移したチャンクを元の位置のキャッシュに残すと、次のflushが元の位置へ書き戻す
        # 別の次元やワールドが読んだチャンクなどは、読んだ側のflushで書けるよう何も変えない
        if self._chunk_cache.get(previous) is chunk:
            del self._chunk_cache[previous]
            chunk.is_modified = False
            chunk._mark_read(key)

    def get_block(self, x: int, y: int, z: int) -> Optional[BlockState]:
        """絶対座標でブロックを取得する
        チャンクが無ければNone

        :raises SpringNbtError: 座標がi32に収まる整数でない場合（INVALID_ARGUMENT）
        """
        # 何度も呼ばれるので、ふつうのintは関数を呼ばずにここで確かめる
        if not (type(x) is int and type(y) is int and type(z) is int
                and I32_MIN <= x <= I32_MAX and I32_MIN <= y <= I32_MAX and I32_MIN <= z <= I32_MAX):
            x, y, z = to_block_coordinates(x, y, z)

        chunk = self._chunk_at(x >> 4, z >> 4)

        if chunk is None:
            return None

        return chunk._get_block(x & 15, y, z & 15)

    def set_block(self, x: int, y: int, z: int, state: Union[BlockState, str]) -> None:
        """絶対座標でブロックを設定する

        ``minecraft:oak_stairs[facing=north]``の形の文字列でも指定できる

        変更したチャンクには印が付き、:meth:`flush`でまとめて書き戻される
        本ライブラリはチャンクを新規生成しないので、チャンクが存在しない座標はエラーになる

        :raises SpringNbtError: チャンクが無い場合と、
            ブロックやプロパティの名前、値がMUTF-8で65535バイトを超える場合（INVALID_ARGUMENT）
        """
        self._ensure_writable()
        x, y, z = to_block_coordinates(x, y, z)
        chunk_x = x >> 4
        chunk_z = z >> 4
        chunk = self._chunk_at(chunk_x, chunk_z)

        if chunk is None:
            raise SpringNbtError.invalid_argument(
                "チャンク (%d, %d) が存在しない。本ライブラリはチャンクを生成しない"
                % (chunk_x, chunk_z))

        chunk.set_block(x & 15, y, z & 15, state)

    def get_biome(self, x: int, y: int, z: int) -> Optional[str]:
        """絶対座標でバイオームを取得する
        26.4以降の形式は1ブロックごと、26.3までの形式は4×4×4の単位
        """
        x, y, z = to_block_coordinates(x, y, z)
        chunk = self._chunk_at(x >> 4, z >> 4)

        if chunk is None:
            return None

        return chunk.get_biome(x & 15, y, z & 15)

    def set_biome(self, x: int, y: int, z: int, biome: str) -> None:
        """絶対座標でバイオームを設定する
        26.4以降の形式は1ブロックごと、26.3までの形式は4×4×4の単位

        :raises SpringNbtError: チャンクが無い場合と、
            バイオーム名がMUTF-8で65535バイトを超える場合（INVALID_ARGUMENT）
        """
        self._ensure_writable()
        x, y, z = to_block_coordinates(x, y, z)
        chunk_x = x >> 4
        chunk_z = z >> 4
        chunk = self._chunk_at(chunk_x, chunk_z)

        if chunk is None:
            raise SpringNbtError.invalid_argument(
                "チャンク (%d, %d) が存在しない。本ライブラリはチャンクを生成しない"
                % (chunk_x, chunk_z))

        chunk.set_biome(x & 15, y, z & 15, biome)

    def flush(self) -> None:
        """変更したチャンクをすべて書き戻し、リージョンをディスクへ反映する

        1つのチャンクかフォルダで失敗しても残りをすべて試し、最初のエラーを返す
        開けないか書き込めないリージョンがあれば、そのリージョンの残りのチャンクを飛ばす
        書き戻せなかったチャンクの変更の印は残る
        """
        self._ensure_open()

        if not self._options.writable:
            return

        first_error = None
        # 開けないか書き込めないと分かったリージョン
        unwritable = set()

        # 印の立っているチャンクだけを、読んだ位置へ書き戻す
        # 開いておけるリージョンの数を超えても同じリージョンを何度も書き出さないよう、リージョンごとにまとめる
        for (chunk_x, chunk_z), chunk in sorted(self._chunk_cache.items(), key=_write_order):
            region = (chunk_x >> 5, chunk_z >> 5)

            # 触っていないチャンクと、書けないと分かったリージョンのチャンクは書き戻さない
            if not chunk.is_modified or region in unwritable:
                continue

            try:
                nbt = chunk._build_nbt(self._options.chunk_write)

                try:
                    folder = self.region_folder()
                    folder._writable_region_for(chunk_x, chunk_z)
                except SpringNbtError:
                    # 書き込み先を用意できないなら、同じリージョンの残りも書けない
                    unwritable.add(region)
                    raise

                folder.write_chunk(chunk_x, chunk_z, nbt)
            except SpringNbtError as error:
                # 残りを書き戻してから、最初のエラーを知らせる
                if first_error is None:
                    first_error = error

                continue

            chunk.is_modified = False

        # 開いているフォルダだけを書き出す
        for folder in (self._regions, self._entities, self._poi):
            # 開いていないフォルダは触らない
            if folder is None:
                continue

            try:
                folder.flush()
            except SpringNbtError as error:
                # 残りを書き出してから、最初のエラーを知らせる
                if first_error is None:
                    first_error = error

        # 失敗があれば、すべて試したあとで最初のエラーを知らせる
        if first_error is not None:
            raise first_error

    def close(self) -> None:
        """変更を書き戻してから閉じる

        1つ失敗しても残りをすべて試し、最初のエラーを返す
        失敗した場合は次元を閉じないので、もう一度呼べばやり直せる
        """
        if self._closed:
            return

        first_error = None

        # 書き込みモードなら、閉じる前に変更を反映する
        if self._options.writable:
            try:
                self.flush()
            except SpringNbtError as error:
                # フォルダを閉じてから知らせる
                first_error = error

        # 開いているフォルダだけを閉じる
        for attribute in ("_regions", "_entities", "_poi"):
            folder = getattr(self, attribute)

            # 開いていないフォルダは触らない
            if folder is None:
                continue

            try:
                folder.close()
            except SpringNbtError as error:
                # 残りを閉じてから、最初のエラーを知らせる
                if first_error is None:
                    first_error = error

                continue

            # 閉じたフォルダは手放し、次元を使い続ける場合は開き直す
            setattr(self, attribute, None)

        # 失敗があれば、次元を閉じた扱いにせず最初のエラーを知らせる
        if first_error is not None:
            raise first_error

        self._chunk_cache.clear()
        self._closed = True

    def _folder(self, slot: Optional[RegionFolder], name: str) -> Optional[RegionFolder]:
        """フォルダを遅延して開く
        存在しなければNoneのまま
        """
        self._ensure_open()

        if slot is not None:
            return slot

        path = os.path.join(self.directory, name)

        # 生成されていない次元にはディレクトリ自体が無い
        if not is_directory(path) and not self._options.writable:
            return None

        # ワールドを開いたモードに合わせる
        if self._options.writable:
            mode = RegionFileMode.READ_WRITE
        else:
            mode = RegionFileMode.READ_ONLY

        return RegionFolder.open(path, mode)

    def _ensure_writable(self) -> None:
        if not self._options.writable:
            raise SpringNbtError.invalid_argument("読み取り専用で開いたワールドには書き込めない")

    def _ensure_open(self) -> None:
        if self._closed:
            raise SpringNbtError.invalid_argument("既に閉じられた次元")


class MinecraftWorld:
    """Minecraft Java版のセーブデータ1つ分"""

    def __init__(self, directory: str, options: WorldOpenOptions, level: NamedTag) -> None:
        self.directory = directory
        self.level = LevelData(level, options.format_data_version)
        self._layout = self.level._layout
        self._options = _with_format_data_version(options)
        self._dimensions: Dict[str, Dimension] = {}
        self._closed = False

    @staticmethod
    def open(directory: str,
             options: Optional[WorldOpenOptions] = None) -> "MinecraftWorld":
        """ワールドを開く

        :raises SpringNbtError: ディレクトリや``level.dat``が無い場合、``level.dat``が通常のファイルでない場合、
            または書き込みモードで``session.lock``を取得できない場合（``fcntl``が使える環境のみ確かめる）（IO）、
            ``format_data_version``が1519未満の場合（INVALID_ARGUMENT）
        """
        if options is None:
            effective = WorldOpenOptions()
        else:
            effective = options

        if not os.path.isdir(directory):
            raise SpringNbtError(ErrorCode.IO, "ワールドディレクトリが無い: %s" % directory)

        level_path = os.path.join(directory, "level.dat")

        # FIFOなどは開くと止まるので、リンクをたどった先が通常のファイルのときだけ読む
        if not is_regular_file(level_path):
            raise SpringNbtError(ErrorCode.IO, "level.dat が無いか、通常のファイルでない: %s" % level_path)

        # 書き込むなら、Minecraftが起動中でないことを先に確かめる
        if effective.writable and not effective.ignore_session_lock:
            _check_session_lock(directory)

        return MinecraftWorld(directory, effective, read_file(level_path))

    def __enter__(self) -> "MinecraftWorld":
        return self

    def __exit__(self, exc_type, exc_value, traceback) -> None:
        self.close()

    def data_file(self, name: str) -> Optional[NbtCompound]:
        """``data/minecraft/<name>.dat``を読む
        存在しなければNone

        26.1以降は``game_rules`` / ``weather`` / ``world_gen_settings``などがこの形で``level.dat``から分離されている
        26.1より前は``data/<name>.dat``を読む
        """
        self._ensure_open()
        path = self._layout.data_file_path(self.directory, name)

        # 通常のファイルでなければ、無いものとする
        if not is_regular_file(path):
            return None

        return read_file(path).tag

    def dimension_ids(self) -> List[str]:
        """存在する次元のIDを返す
        26.1より前は標準の3次元を固定の順で先に並べ、データパックの次元を``dimensions/``から探す
        """
        self._ensure_open()
        return self._layout.dimension_ids(self.directory)

    def dimension(self, dimension_id: str) -> Optional[Dimension]:
        """次元を得る
        ディレクトリが無ければNone
        """
        self._ensure_open()
        normalized = _normalize_dimension_id(dimension_id)
        cached = self._dimensions.get(normalized)

        # 閉じられた次元は使えないので、開き直す
        if cached is not None and not cached._closed:
            return cached

        # 存在しない次元はNoneのまま
        if not self._layout.has_dimension(self.directory, normalized):
            return None

        path = self._layout.dimension_directory(self.directory, normalized)
        opened = Dimension(normalized, path, self._options, self._layout)
        self._dimensions[normalized] = opened
        return opened

    def player_ids(self) -> List[str]:
        """プレイヤーのUUID一覧"""
        self._ensure_open()
        path = self._layout.player_directory(self.directory)

        # フォルダが無ければ、プレイヤーもいない
        if not is_directory(path):
            return []

        try:
            names = os.listdir(path)
        except OSError as error:
            raise SpringNbtError(ErrorCode.IO, "プレイヤーのフォルダを走査できない: %s" % path) from error

        # <uuid>.datの名前部分がUUIDにあたる
        # 同じ名前のフォルダなどは対象外
        found = []

        # ファイル名から拡張子を外して集める
        for name in names:
            # 拡張子は小文字の.datだけを対象にし、同じ名前のフォルダなどは除く
            if name.endswith(".dat") and is_regular_file(os.path.join(path, name)):
                found.append(name[:-4])

        found.sort()
        return found

    def player(self, uuid: str) -> Optional[NbtCompound]:
        """プレイヤーデータを読む
        存在しなければNone
        """
        self._ensure_open()
        path = os.path.join(self._layout.player_directory(self.directory), uuid + ".dat")

        # 通常のファイルでなければ、無いものとする
        if not is_regular_file(path):
            return None

        return read_file(path).tag

    def save_level(self) -> None:
        """``level.dat``を書き戻す

        ``level.dat``がおかしくなるとワールド全体が開けなくなるため、リージョンファイルと同じ手順で置き換える
        今の``level.dat``の内容と新しい内容を一時ファイルに書いてから、``level.dat_old``、``level.dat``の順に名前を変える
        書き込み禁止のファイルでも、2つとも置き換える
        シンボリックリンクはリンクを残し、リンク先を置き換える

        :raises SpringNbtError: 書き出せない場合と、``level.dat``か``level.dat_old``がフォルダの場合（IO）
        """
        self._ensure_open()

        if not self._options.writable:
            raise SpringNbtError.invalid_argument("読み取り専用で開いたワールドには書き込めない")

        path = os.path.join(self.directory, "level.dat")
        encoded = write_bytes(self.level.to_named_tag())

        try:
            # 何かを変える前に、2つとも置き換えられる場所かを確かめる
            target = _level_file_target(path)
            backup = _level_file_target(path + "_old")
            writes = [(target, encoded)]

            # 今のlevel.datがあれば、その内容を先にlevel.dat_oldへ置く
            # FIFOなどは開くと止まるので読まず、そのまま置き換える
            if is_regular_file(target):
                with open(target, "rb") as handle:
                    writes.insert(0, (backup, handle.read()))

            # 新しく作るlevel.dat_oldは、写し元のlevel.datより緩い権限にしない
            with _replaceable([written for written, _ in writes]):
                replace_files(writes, {backup: target})
        except OSError as error:
            raise SpringNbtError(ErrorCode.IO, "level.dat を書けない: %s" % path) from error

    def close(self) -> None:
        """開いている次元をすべて閉じる

        1つ失敗しても残りをすべて閉じてから、最初のエラーを返す
        失敗した場合はワールドを閉じないので、もう一度呼べば残りを閉じられる
        """
        if self._closed:
            return

        first_error = None

        # 開いている次元をすべて閉じる
        # 閉じ終わった次元のcloseは何もしない
        for dimension in self._dimensions.values():
            try:
                dimension.close()
            except SpringNbtError as error:
                # 残りの次元を閉じてから、最初のエラーを知らせる
                if first_error is None:
                    first_error = error

        # 失敗があれば、ワールドを閉じた扱いにせず最初のエラーを知らせる
        if first_error is not None:
            raise first_error

        self._dimensions.clear()
        self._closed = True

    def _ensure_open(self) -> None:
        if self._closed:
            raise SpringNbtError.invalid_argument("既に閉じられたワールド")


def _level_file_target(path: str) -> str:
    """``level.dat``と``level.dat_old``で、実際に置き換えるファイルのパスを返す

    :raises SpringNbtError: フォルダの場合（IO）
    """
    target = resolve_link(path)

    # フォルダは中身が空でも置き換えない
    if is_directory(target):
        raise SpringNbtError(ErrorCode.IO, "ディレクトリは置き換えられない: %s" % target)

    return target


@contextlib.contextmanager
def _replaceable(paths: List[str]):
    """書き込み禁止のファイルも置き換えられる状態にする

    Windowsは読み取り専用の属性があるファイルを置き換えられないので、属性を外し、終わったら付け直す
    ほかの環境では、ファイルの権限に関係なく名前の変更で置き換えられる
    """
    read_only = []

    try:
        # 読み取り専用の属性はWindowsだけにあり、書き込みの権限が無いものとして現れる
        if os.name == "nt":
            # 置き換えるファイルを順に調べる
            for path in paths:
                # 属性のあるファイルだけを覚えて外す
                if file_exists(path) and not os.stat(path).st_mode & stat.S_IWRITE:
                    os.chmod(path, stat.S_IREAD | stat.S_IWRITE)
                    read_only.append(path)

        yield
    finally:
        # 置き換えた新しいファイルにも、置き換えられなかった元のファイルにも、属性を付け直す
        for path in read_only:
            try:
                os.chmod(path, stat.S_IREAD)
            except OSError:
                # 付け直せなくても、保存の結果は変えない
                pass


def _check_session_lock(directory: str) -> None:
    """``session.lock``を排他で開けるか確かめる

    Minecraftは起動中このファイルのロックを保持し続ける
    ファイルの存在自体は起動していなくても残るので、
    ロックが取れるかどうかで判定する
    """
    lock_path = os.path.join(directory, "session.lock")

    if not os.path.exists(lock_path):
        return

    # ロックの手段が無い環境では確認できないので、確認せずに進める
    if fcntl is None:
        return

    try:
        handle = open(lock_path, "r+b")
    except OSError as error:
        raise SpringNbtError(ErrorCode.IO, "session.lockを確認できない: %s" % lock_path) from error

    try:
        try:
            # MinecraftはPOSIXのレコードロックで持つ
            # Linuxではflockと別物なので、両方を順に確かめる
            fcntl.lockf(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            fcntl.lockf(handle.fileno(), fcntl.LOCK_UN)
            fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            fcntl.flock(handle.fileno(), fcntl.LOCK_UN)
        except OSError as error:
            raise SpringNbtError(
                ErrorCode.IO,
                "session.lock を排他で開けない。Minecraft が起動中の可能性がある。"
                "無視するなら WorldOpenOptions(ignore_session_lock=True)") from error
    finally:
        handle.close()


def _with_format_data_version(options: WorldOpenOptions) -> WorldOpenOptions:
    """ワールドで世代を指定されていれば、チャンクの読み込みにも同じ指定を入れた複製を返す
    渡されたオプションは書き換えない
    """
    # 指定が無ければ、チャンクごとの指定やチャンク自身のDataVersionに任せる
    if options.format_data_version is None:
        return options

    source = options.chunk_read
    chunk_read = ChunkReadOptions(
        on_version_mismatch=source.on_version_mismatch,
        on_warning=source.on_warning,
        lenient_bit_storage=source.lenient_bit_storage,
        format_data_version=options.format_data_version)

    return WorldOpenOptions(
        writable=options.writable,
        ignore_session_lock=options.ignore_session_lock,
        chunk_read=chunk_read,
        chunk_write=options.chunk_write,
        format_data_version=options.format_data_version)


def _write_order(item: Tuple[Tuple[int, int], Chunk]) -> Tuple[int, int, int, int]:
    """キャッシュのチャンクを書き戻す順の鍵
    リージョンのz、x、チャンクのz、xの順に比べる
    """
    chunk_x, chunk_z = item[0]
    return (chunk_z >> 5, chunk_x >> 5, chunk_z, chunk_x)


def _normalize_dimension_id(dimension_id: str) -> str:
    """名前空間が省略されていたら``minecraft:``を補う"""
    if ":" in dimension_id:
        return dimension_id

    return "minecraft:" + dimension_id
