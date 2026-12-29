"""ファイルを調べ、安全に書き換えるための内部の関数

新しい内容は同じフォルダの一時ファイルに書いてディスクへ同期し、名前を本来の名前に変えて元のファイルを置き換える
元のファイルを直接は書き換えないので、途中で失敗しても元の内容が残る
名前を変えたあとはフォルダも同期し、電源が切れても置き換えが失われないようにする
"""

from __future__ import annotations

import os
import stat
from typing import Dict, List, Optional, Tuple

from ..errors import ErrorCode, SpringNbtError

#: シンボリックリンクをたどる回数の上限
_MAX_LINKS = 40


def file_exists(path: str) -> bool:
    """ファイルやディレクトリがあるかを調べる

    :raises SpringNbtError: 権限が無いなどの理由で調べられない場合（IO）
    """
    try:
        os.stat(path)
    except FileNotFoundError:
        return False
    except (OSError, ValueError) as error:
        # 調べられないのと無いのとは区別する
        raise SpringNbtError(ErrorCode.IO, "ファイルを調べられない: %s" % path) from error

    return True


def is_directory(path: str) -> bool:
    """リンクをたどった先がフォルダか

    :raises SpringNbtError: 権限が無くて調べられない場合（IO）
    """
    return stat.S_ISDIR(_file_mode(path))


def is_regular_file(path: str) -> bool:
    """リンクをたどった先が通常のファイルか

    :raises SpringNbtError: 権限が無くて調べられない場合（IO）
    """
    return stat.S_ISREG(_file_mode(path))


def _file_mode(path: str) -> int:
    """リンクをたどった先のst_modeを返す
    そのパスに何も無いとみなせる場合は0
    """
    try:
        return os.stat(path).st_mode
    except PermissionError as error:
        # 権限が無くて調べられない場合は、何も無い場合と区別する
        raise SpringNbtError(ErrorCode.IO, "ファイルを調べられない: %s" % path) from error
    except (OSError, ValueError):
        # 途中がファイルの場合や、ファイル名にできない文字列の場合は、何も無いとみなす
        return 0


def resolve_link(path: str) -> str:
    """シンボリックリンクをたどり、実際に置き換えるファイルのパスを返す"""
    # リンクが循環していても止まるよう、たどる回数に上限を設ける
    for _ in range(_MAX_LINKS):
        if not os.path.islink(path):
            return path

        # 相対パスのリンクは、リンクのある実際のディレクトリからたどる
        # Windowsはパスの".."を文字列の上で縮めるので、先にディレクトリのリンクをたどっておく
        directory = os.path.realpath(os.path.dirname(path))
        path = os.path.join(directory, os.readlink(path))

    raise SpringNbtError(ErrorCode.IO, "シンボリックリンクをたどれない: %s" % path)


def ensure_replaceable(path: str) -> None:
    """既にあるファイルを置き換えてよいかを確かめる"""
    if not file_exists(path):
        return

    if os.path.isdir(path):
        raise SpringNbtError(ErrorCode.IO, "ディレクトリは置き換えられない: %s" % path)

    # 書き込み禁止のファイルは置き換えないので、書き込み用に開けることを確かめる
    os.close(os.open(path, os.O_WRONLY))


def ensure_removable(path: str) -> None:
    """消すファイルの場所にディレクトリが無いことを確かめる"""
    try:
        info = os.lstat(path)
    except FileNotFoundError:
        return

    if stat.S_ISDIR(info.st_mode):
        raise SpringNbtError(ErrorCode.IO, "ディレクトリは削除できない: %s" % path)


def remove_if_exists(path: str) -> None:
    """ファイルがあれば消す"""
    try:
        os.remove(path)
    except FileNotFoundError:
        return


def create_directories(path: str) -> None:
    """フォルダを親ごと作り、新しく作ったフォルダがあれば、その親をディスクへ同期する"""
    missing = []
    current = path

    # まだ無い階層を、下から順に調べる
    while current != "" and not os.path.exists(current):
        missing.append(current)
        current = os.path.dirname(current)

    os.makedirs(path, exist_ok=True)

    # 上の階層から順に、作ったフォルダの名前を確定させる
    for created in reversed(missing):
        sync_directory(os.path.dirname(created) or ".")


def sync_directory(path: str) -> None:
    """フォルダをディスクへ同期し、中の名前の変更や追加が電源断で失われないようにする

    フォルダの同期に対応しない環境（Windowsなど）やファイルシステムでは、何もせずに続ける
    """
    try:
        descriptor = os.open(path, os.O_RDONLY)
    except OSError:
        return

    try:
        os.fsync(descriptor)
    except OSError:
        return
    finally:
        os.close(descriptor)


def replace_files(writes: List[Tuple[str, bytes]],
                  attributes_from: Optional[Dict[str, str]] = None) -> None:
    """すべての内容を一時ファイルに書いてから、並びの順に置き換え、置いたフォルダを同期する

    置き換え先がまだ無いファイルは、``attributes_from``にそのパスがあれば、対応するファイルから所有者と権限を引き継ぐ
    失敗した場合は、残った一時ファイルを消す
    """
    temporaries: List[Tuple[str, str]] = []

    try:
        # すべて書き終えるまで、どのファイルも置き換えない
        for path, data in writes:
            source = path

            # 置き換え先がまだ無ければ、指定されたファイルから引き継ぐ
            if attributes_from is not None and path in attributes_from and not file_exists(path):
                source = attributes_from[path]

            temporaries.append((_write_temporary(path, data, source), path))

        # 書き終えた順に名前を本来の名前に変えて置き換える
        while temporaries:
            temporary, path = temporaries[0]
            os.replace(temporary, path)
            temporaries.pop(0)

        # 名前の変更をすべて終えてから、置いたフォルダを1回ずつ同期する
        for directory in dict.fromkeys(os.path.dirname(path) or "." for path, _ in writes):
            sync_directory(directory)
    finally:
        # 置き換えに至らなかった一時ファイルを残さない
        for temporary, _ in temporaries:
            _discard(temporary)


def _write_temporary(path: str, data: bytes, source: str) -> str:
    """置き換え先と同じフォルダの一時ファイルへ書き、ディスクへ同期する
    sourceのファイルがあれば、その所有者と権限を引き継ぐ
    """
    original = None

    # 引き継ぎ元のファイルがあれば、その所有者と権限を調べる
    if file_exists(source):
        original = os.stat(source)

    temporary = "%s.%s.tmp" % (path, os.urandom(4).hex())
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    descriptor = os.open(temporary, flags, 0o666)

    try:
        with os.fdopen(descriptor, "wb") as handle:
            # 置き換える前のファイルがあれば、所有者と権限を引き継ぐ
            if original is not None:
                # 所有者を変えると権限の一部が消えることがあるので、権限はあとで設定する
                _inherit_owner(handle.fileno(), original)

                # 権限はumaskの影響を受けないよう、作ったあとに設定する
                if hasattr(os, "fchmod"):
                    os.fchmod(handle.fileno(), stat.S_IMODE(original.st_mode))

            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
    except BaseException:
        _discard(temporary)
        raise

    return temporary


def _inherit_owner(descriptor: int, original: os.stat_result) -> None:
    """一時ファイルの所有者とグループを、置き換える前のファイルに合わせる
    変えられないものはそのままにして、書き出しを続ける
    """
    # 所有者はPOSIXにしか無い
    if not hasattr(os, "fchown"):
        return

    try:
        os.fchown(descriptor, original.st_uid, original.st_gid)
        return
    except OSError:
        # 所有者は管理者でなければ変えられないので、グループだけを試し直す
        pass

    try:
        os.fchown(descriptor, -1, original.st_gid)
    except OSError:
        # 変えられなくても書き出しは続ける
        return


def _discard(path: str) -> None:
    """失敗の後始末として一時ファイルを消す"""
    try:
        os.remove(path)
    except OSError:
        # 後始末の失敗で、元のエラーを隠さない
        return
