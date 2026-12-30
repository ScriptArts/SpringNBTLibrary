"""リージョンファイルが並ぶディレクトリ1つ分

``region/``、``entities/``、``poi/``のいずれかを表す
開いたリージョンファイルはキャッシュし、:meth:`RegionFolder.close`でまとめて閉じる
チャンク座標からリージョンを解決するので、利用側はリージョンの存在を意識しなくてよい
ファイルの無いリージョンは読むだけでは開かず、ファイルもフォルダも作らない
開いたリージョンも、変更が無ければファイルを作らない

:class:`RegionFile`はファイル全体をメモリへ載せるため、キャッシュには``max_cached_regions``件の上限がある
上限を超えると、最も長く使われていないものから書き出して閉じる
書き出せなかったリージョンは閉じずに残し、次に古いものを閉じる
そのリージョンは、書き出せるようになるまで後回しにする
1つも閉じられないときは、最初のエラーになる
大きなワールドを端から走査してもメモリを使い切らない

このため:meth:`RegionFolder.region`が返した参照は、**別のリージョンへアクセスすると閉じられている場合がある**
参照を保持せず、必要なたびに取得すること
"""

from __future__ import annotations

import operator
import os
from collections import OrderedDict
from typing import List, Optional

from .._integers import describe
from ..errors import ErrorCode, SpringNbtError
from ..nbt import NbtCompound
from ._files import file_exists
from .region import ChunkPos, RegionFile, RegionFileMode, RegionPos

__all__ = ["DEFAULT_MAX_CACHED_REGIONS", "RegionFolder"]

#: 同時に開いておくリージョンファイル数の既定の上限
#:
#: 1リージョンは最大255セクタ × 1024チャンク＝理論上1GiBになりうる
#: 実データでは数MBから数十MB程度
#: 8件なら通常のワールドで数百MBに収まる
DEFAULT_MAX_CACHED_REGIONS = 8


class RegionFolder:
    """リージョンフォルダ1つ分"""

    def __init__(self, directory: str, mode: RegionFileMode,
                 max_cached_regions: int = DEFAULT_MAX_CACHED_REGIONS) -> None:
        self.directory = directory
        #: 同時に開いておくリージョンファイル数の上限
        self.max_cached_regions = max_cached_regions
        self._mode = mode
        # 最近使った順を保つので、先頭がいちばん長く使っていないもの
        self._cache: "OrderedDict[RegionPos, RegionFile]" = OrderedDict()
        self._closed = False

    @property
    def cached_region_count(self) -> int:
        """いま開いているリージョンファイル数"""
        return len(self._cache)

    @staticmethod
    def open(directory: str,
             mode: RegionFileMode = RegionFileMode.READ_ONLY,
             max_cached_regions: int = DEFAULT_MAX_CACHED_REGIONS) -> "RegionFolder":
        """リージョンフォルダを開く

        :raises SpringNbtError: 読み取り専用でディレクトリが存在しない場合と、
            ディレクトリでないパスを渡した場合（IO）、
            上限が1以上の整数でない場合（INVALID_ARGUMENT）
        """
        max_cached_regions = _to_cache_limit(max_cached_regions)
        exists = file_exists(directory)

        if exists and not os.path.isdir(directory):
            raise SpringNbtError(ErrorCode.IO, "ディレクトリではない: %s" % directory)

        if not exists and mode == RegionFileMode.READ_ONLY:
            raise SpringNbtError(
                ErrorCode.IO, "リージョンフォルダが存在しない: %s" % directory)

        return RegionFolder(directory, mode, max_cached_regions)

    def __enter__(self) -> "RegionFolder":
        return self

    def __exit__(self, exc_type, exc_value, traceback) -> None:
        self.close()

    def region_positions(self) -> List[RegionPos]:
        """このフォルダに存在するリージョンの座標を返す
        まだファイルの無いリージョンも、チャンクがあれば含める
        """
        self._ensure_open()
        found = set()

        # フォルダがまだ無いなら、ファイルは1つも無い
        if file_exists(self.directory):
            try:
                names = os.listdir(self.directory)
            except OSError as error:
                raise SpringNbtError(
                    ErrorCode.IO, "リージョンフォルダを走査できない: %s" % self.directory) from error

            # r.X.Z.mcaとして解釈できるファイルだけを拾う
            for name in names:
                position = RegionPos.from_file_name(name)

                # リージョンの名前でないファイルは無視する
                if position is not None:
                    found.add(position)

        # まだ書き出していない新しいリージョンは、キャッシュから拾う
        for position, file in self._cache.items():
            # チャンクの無いリージョンは、ファイルが無ければ含めない
            if file._has_any_chunk():
                found.add(position)

        # 走査順がファイルシステム依存にならないよう、座標で並べる
        return sorted(found, key=lambda position: (position.z, position.x))

    def region(self, region_x: int, region_z: int) -> Optional[RegionFile]:
        """リージョンファイルを取得する
        読み取り専用で存在しなければNone
        """
        self._ensure_open()
        position = RegionPos(region_x, region_z)
        cached = self._cache.get(position)

        if cached is not None:
            # 使ったものを末尾へ移して、最近使った順を保つ
            self._cache.move_to_end(position)
            return cached

        path = os.path.join(self.directory, position.file_name())

        # 読み取り専用では、存在しないリージョンは「チャンクが無い」としてNoneを返す
        if self._mode == RegionFileMode.READ_ONLY and not file_exists(path):
            return None

        # 開く前に空きを作る
        # 開いてからだと一瞬だけ上限を超える
        self._evict_until_below_limit()

        opened = RegionFile.open(path, self._mode)
        self._cache[position] = opened
        return opened

    def _evict_until_below_limit(self) -> None:
        """新しく1件開けるよう、上限を下回るまで古いものを閉じる

        書き出せないリージョンは開いたまま変更を持たせ、次に古いものを閉じる
        前に書き出しに失敗したリージョンは、ほかを閉じても上限を下回れないときだけ試す
        容量が足りないときなどに、別のリージョンを開くたびに同じ書き出しを試し直さないようにする
        最近使った順の並びは変えない

        :raises SpringNbtError: 閉じられないリージョンがあって上限を下回れない場合（最初のエラー）
        """
        first_error = None

        # 長く使っていないものから順に並べ、前に失敗したものを後ろへ回す
        # 安定な並べ替えなので、失敗の有無で分けた中の順は変わらない
        candidates = sorted(self._cache.items(), key=lambda item: item[1]._write_failed)

        # 閉じたものはキャッシュから外すので、写した並びをたどる
        for position, file in candidates:
            # 空きができたら終わる
            if len(self._cache) < self.max_cached_regions:
                return

            try:
                # 閉じる前に必ず書き出す
                file.close()
            except SpringNbtError as error:
                # 次に古いものを試し、空きができなければ最初のエラーを知らせる
                if first_error is None:
                    first_error = error

                continue

            del self._cache[position]

        # 閉じられないリージョンで上限が埋まっていれば、新しく開けない
        if first_error is not None and len(self._cache) >= self.max_cached_regions:
            raise first_error

    def has_chunk(self, chunk_x: int, chunk_z: int) -> bool:
        """チャンクが存在するか"""
        file = self._existing_region_for(chunk_x, chunk_z)

        if file is None:
            return False

        return file.has_chunk(chunk_x, chunk_z)

    def read_chunk(self, chunk_x: int, chunk_z: int) -> Optional[NbtCompound]:
        """チャンクをNBTとして読む
        存在しなければNone
        """
        file = self._existing_region_for(chunk_x, chunk_z)

        if file is None:
            return None

        return file.read_chunk(chunk_x, chunk_z)

    def write_chunk(self, chunk_x: int, chunk_z: int, tag: NbtCompound) -> None:
        """チャンクをNBTとして書き込む

        :raises SpringNbtError: 変更の無いリージョンのファイルが書き込み禁止か通常のファイルでない場合と、
            そのフォルダに一時ファイルを作れない場合（IO）
            メモリの内容は変えない
        """
        self._writable_region_for(chunk_x, chunk_z).write_chunk(chunk_x, chunk_z, tag)

    def delete_chunk(self, chunk_x: int, chunk_z: int) -> bool:
        """チャンクを削除する
        削除できたらTrue

        :raises SpringNbtError: 消すチャンクがあり、変更の無いリージョンのファイルを置き換えられない場合（IO）
            条件は:meth:`write_chunk`と同じ
        """
        file = self._existing_region_for(chunk_x, chunk_z)

        if file is None:
            return False

        # 消すチャンクがあるときだけ、ファイルを置き換えられるかを先に確かめる
        if self._mode == RegionFileMode.READ_WRITE and file.has_chunk(chunk_x, chunk_z):
            _ensure_first_change_allowed(file)

        return file.delete_chunk(chunk_x, chunk_z)

    def chunk_positions(self) -> List[ChunkPos]:
        """このフォルダに存在する全チャンクの座標を返す"""
        result = []

        # リージョンごとに、その中のチャンクを順に集める
        for position in self.region_positions():
            file = self.region(position.x, position.z)

            if file is None:
                continue

            result.extend(file.chunk_positions())

        return result

    def flush(self) -> None:
        """開いている全リージョンの変更を書き出す
        ファイルが無く変更も無いリージョンは書き出さない

        1つ失敗しても残りをすべて試し、最初のエラーを返す
        """
        self._ensure_open()
        first_error = None

        # 開いているリージョンをすべて書き出す
        for file in self._cache.values():
            # ファイルが無く変更も無いリージョンは、空のファイルを作らないよう書き出さない
            if file._missing_on_disk and not file._dirty:
                continue

            try:
                file.flush()
            except SpringNbtError as error:
                # 残りを書き出してから、最初のエラーを知らせる
                if first_error is None:
                    first_error = error

        if first_error is not None:
            raise first_error

    def close(self) -> None:
        """開いている全リージョンを閉じる

        1つ失敗しても残りをすべて試し、最初のエラーを返す
        失敗したリージョンは残り、フォルダは閉じないので、もう一度呼べば続きを行える
        """
        if self._closed:
            return

        first_error = None

        # 閉じられたものから順にキャッシュから外すので、並びを写してからたどる
        for position, file in list(self._cache.items()):
            try:
                file.close()
            except SpringNbtError as error:
                # 残りを閉じてから、最初のエラーを知らせる
                if first_error is None:
                    first_error = error

                continue

            del self._cache[position]

        if first_error is not None:
            raise first_error

        self._closed = True

    def _existing_region_for(self, chunk_x: int, chunk_z: int) -> Optional[RegionFile]:
        """読み取りや削除の対象になるリージョンを返す
        ファイルもキャッシュも無ければ、開かずにNone
        """
        self._ensure_open()
        position = ChunkPos(chunk_x, chunk_z).region()

        # キャッシュに無いリージョンは、ファイルがあるかを調べる
        if position not in self._cache:
            path = os.path.join(self.directory, position.file_name())

            if not file_exists(path):
                return None

        return self.region(position.x, position.z)

    def _writable_region_for(self, chunk_x: int, chunk_z: int) -> RegionFile:
        """書き込み先のリージョンを開いて返す（内部用）
        ここで失敗した場合は、同じリージョンのほかのチャンクも書けない

        :raises SpringNbtError: 開けない場合と、ファイルを置き換えられない場合
        """
        position = ChunkPos(chunk_x, chunk_z).region()
        file = self.region(position.x, position.z)

        # 読み取り専用のフォルダでは、ファイルの権限を調べる前に引数の誤りにする
        if self._mode == RegionFileMode.READ_ONLY:
            raise SpringNbtError.invalid_argument(
                "読み取り専用のフォルダには書き込めない: %s" % self.directory)

        _ensure_first_change_allowed(file)
        return file

    def _ensure_open(self) -> None:
        if self._closed:
            raise SpringNbtError.invalid_argument("既に閉じられたリージョンフォルダ")


def _to_cache_limit(value) -> int:
    """開いておくリージョンの数の引数を、1以上のintへ直す
    ``__index__``を持つ整数型（numpyの整数など）は受け付ける

    :raises SpringNbtError: 整数でない場合と、1未満の場合（INVALID_ARGUMENT）
    """
    message = "max_cached_regions は 1 以上の整数でなければならない: %s" % describe(value)

    # boolはintの一種だが、ほかの引数と同じく整数とはみなさない
    if isinstance(value, bool):
        raise SpringNbtError.invalid_argument(message)

    try:
        number = operator.index(value)
    except TypeError as error:
        raise SpringNbtError.invalid_argument(message) from error

    # 1つも開いておけない数は使えない
    if number < 1:
        raise SpringNbtError.invalid_argument(message)

    return number


def _ensure_first_change_allowed(file: RegionFile) -> None:
    """変更の無いリージョンを初めて変える前に、ファイルとフォルダの両方を調べ、置き換えられるかを確かめる

    書けないリージョンが変更を持ったまま溜まると、ほかのリージョンを開けなくなる
    """
    # 変更を持つリージョンは、初めて変えたときに確かめてある
    if not file._dirty:
        file._ensure_target_replaceable()
