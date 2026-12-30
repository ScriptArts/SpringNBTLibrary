"""ファイルを調べ、安全に書き換えるための内部の関数

新しい内容は同じフォルダの一時ファイルに書いてディスクへ同期し、名前を本来の名前に変えて元のファイルを置き換える
元のファイルを直接は書き換えないので、途中で失敗しても元の内容が残る
名前を変えたあとはフォルダも同期し、電源が切れても置き換えが失われないようにする
"""

from __future__ import annotations

import errno
import os
import stat
import time
from typing import Callable, Dict, List, Optional, Tuple

from ..errors import ErrorCode, SpringNbtError

try:
    import fcntl
except ImportError:
    # Windowsにはfcntlが無い
    fcntl = None

#: macOSで、ドライブのキャッシュまで書き出して同期する操作の番号
#: ほかの環境ではNone
_FULL_SYNC = getattr(fcntl, "F_FULLFSYNC", None)

#: シンボリックリンクをたどる回数の上限
_MAX_LINKS = 40

#: 一時ファイルを作るときのフラグ
#: 既にある名前は使わない
_TEMPORARY_FLAGS = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)

#: ほかのプログラムがファイルを開いているときに、Windowsの名前の変更と削除が返すエラーの番号
#: アクセス拒否、共有違反、ロック違反
_BUSY_WINDOWS_ERRORS = (5, 32, 33)

#: ほかのプログラムが使っていて失敗した操作を、やり直す前に待つ秒数
_BUSY_RETRY_DELAYS = (0.01, 0.02, 0.04, 0.08, 0.16, 0.32)

#: 待つ関数
#: テストで差し替える
_sleep = time.sleep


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


def regular_file_exists(path: str) -> bool:
    """リンクをたどった先に通常のファイルがあるかを調べる
    FIFOなどは開くと止まるので、開く前にこれで確かめる

    :raises SpringNbtError: フォルダやFIFOなど、通常のファイルでないものがある場合と、調べられない場合（IO）
    """
    try:
        mode = os.stat(path).st_mode
    except FileNotFoundError:
        return False
    except (OSError, ValueError) as error:
        # 調べられないのと無いのとは区別する
        raise SpringNbtError(ErrorCode.IO, "ファイルを調べられない: %s" % path) from error

    # フォルダ、FIFO、ソケット、デバイスは、ファイルとして扱わない
    if not stat.S_ISREG(mode):
        raise SpringNbtError(ErrorCode.IO, "通常のファイルでない: %s" % path)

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
    """既にあるファイルを置き換えてよいかを確かめる
    Windowsでほかのプログラムが書き込みを共有せずに開いている間は、間隔を空けて試し直す

    :raises OSError: 書き込み用に開けない場合（最後のエラー）
    """
    # まだ無ければ、新しく作るだけになる
    if not regular_file_exists(path):
        return

    # 書き込み禁止のファイルは置き換えないので、書き込み用に開けることを確かめる
    _retry_while_busy(lambda: os.close(os.open(path, os.O_WRONLY)),
                      lambda error: _may_be_shared(path, error))


def _may_be_shared(path: str, error: OSError) -> bool:
    """書き込み用に開けなかった原因として、ほかのプログラムが開いていることが考えられるか

    os.openの失敗にはwinerrorが付かず、共有違反もアクセス拒否もEACCESになる
    読み取り専用の属性があるファイルは待っても開けないので、除く
    """
    return error.errno == errno.EACCES and os.access(path, os.W_OK)


def ensure_removable(path: str) -> None:
    """消すファイルの場所に、通常のファイルでないものが無いことを確かめる"""
    regular_file_exists(path)


def ensure_temporary_creatable(path: str) -> None:
    """pathを置き換えるときに使う一時ファイルを、同じフォルダに作れるかを確かめる
    空のファイルを作ってすぐに消す
    フォルダがまだ無ければ、確かめない
    """
    directory = os.path.dirname(path)
    # 名前だけのパスは、今のフォルダに置かれる
    if directory == "":
        directory = "."

    # 無いフォルダは書き出すときに作るので、ここでは作らない
    if not is_directory(directory):
        return

    temporary = _temporary_path(path)
    os.close(os.open(temporary, _TEMPORARY_FLAGS, 0o666))
    _discard(temporary)


def remove_if_exists(path: str) -> None:
    """ファイルがあれば消す
    Windowsでほかのプログラムが開いている間は、名前の変更と同じように試し直す

    :raises OSError: 消せない場合（最後のエラー）
    """
    try:
        _retry_while_busy(lambda: os.remove(path), _is_busy_error)
    except FileNotFoundError:
        # 最初から無い場合も、試し直す間に無くなった場合も、消せたものとする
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
        _sync(descriptor)
    except OSError:
        return
    finally:
        os.close(descriptor)


def _sync(descriptor: int) -> None:
    """開いているファイルかフォルダの内容をディスクへ同期する

    macOSのfsyncはドライブのキャッシュまで書き出さないので、F_FULLFSYNCを使う
    対応しないファイルシステムではfsyncにする
    """
    # F_FULLFSYNCのある環境だけで試す
    if _FULL_SYNC is not None:
        try:
            fcntl.fcntl(descriptor, _FULL_SYNC)
            return
        except OSError:
            # 対応していないので、下のfsyncで同期する
            pass

    os.fsync(descriptor)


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
            _rename(temporary, path)
            temporaries.pop(0)

        # 名前の変更をすべて終えてから、置いたフォルダを1回ずつ同期する
        for directory in dict.fromkeys(os.path.dirname(path) or "." for path, _ in writes):
            sync_directory(directory)
    finally:
        # 置き換えに至らなかった一時ファイルを残さない
        for temporary, _ in temporaries:
            _discard(temporary)


def _is_windows() -> bool:
    """Windowsで動いているか
    テストで差し替える
    """
    return os.name == "nt"


def _retry_while_busy(operation: Callable[[], None], is_busy: Callable[[OSError], bool]) -> None:
    """operationを呼び、Windowsでほかのプログラムが使っていて失敗したときは、
    間隔を空けながら合わせて7回まで試す
    is_busyは、失敗がその原因によるものかを返す

    :raises OSError: operationが成功しない場合（最後のエラー）
    """
    # 最後の1回より前は、失敗したら待ってやり直す
    for delay in _BUSY_RETRY_DELAYS:
        try:
            operation()
            return
        except OSError as error:
            # ほかのプログラムが使っているときの失敗でなければ、すぐに知らせる
            if not _is_windows() or not is_busy(error):
                raise

        _sleep(delay)

    operation()


def _is_busy_error(error: OSError) -> bool:
    """名前の変更や削除の失敗が、ほかのプログラムが開いているときのものか"""
    return getattr(error, "winerror", None) in _BUSY_WINDOWS_ERRORS


def _rename(source: str, destination: str) -> None:
    """sourceの名前をdestinationに変えて置き換える

    Windowsは、ウイルス対策ソフトなどが置き換え先を開いている間は名前を変えられないので、閉じるのを待って試し直す

    :raises OSError: 名前を変えられない場合（最後のエラー）
    """
    _retry_while_busy(lambda: os.replace(source, destination), _is_busy_error)


def _write_temporary(path: str, data: bytes, source: str) -> str:
    """置き換え先と同じフォルダの一時ファイルへ書き、ディスクへ同期する
    sourceのファイルがあれば、その所有者と権限を引き継ぐ
    """
    original = None

    # 引き継ぎ元のファイルがあれば、その所有者と権限を調べる
    if file_exists(source):
        original = os.stat(source)

    temporary = _temporary_path(path)
    descriptor = os.open(temporary, _TEMPORARY_FLAGS, 0o666)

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
            _sync(handle.fileno())
    except BaseException:
        _discard(temporary)
        raise

    return temporary


def _temporary_path(path: str) -> str:
    """pathと同じフォルダの、重ならない名前の一時ファイルのパスを返す"""
    return "%s.%s.tmp" % (path, os.urandom(4).hex())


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
