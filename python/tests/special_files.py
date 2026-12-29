"""通常のファイルでないものを作り、止まらないことを確かめるテストの補助"""

from __future__ import annotations

import os
import socket
import threading

import pytest

#: 通常のファイルでないものの種類
#: 名前が-linkで終わるものは、指す先へのシンボリックリンク
SPECIAL_KINDS = ["folder", "fifo", "fifo-link", "socket", "device-link"]


def make_special_file(path, kind: str) -> None:
    """kindの種類のものをpathに作る
    作れない環境ではテストを飛ばす
    """
    path = str(path)

    # フォルダはそのまま作る
    if kind == "folder":
        os.mkdir(path)
        return

    # FIFOを直接置く
    if kind == "fifo":
        _make_fifo(path)
        return

    # FIFOを別の名前で作り、そこへのリンクを置く
    if kind == "fifo-link":
        target = path + ".fifo"
        _make_fifo(target)
        _link_or_skip(target, path)
        return

    # デバイスは作るのに特権が要るので、リンクで指す
    if kind == "device-link":
        # Windowsには/dev/nullが無い
        if not os.path.exists("/dev/null"):
            pytest.skip("デバイスのファイルが無い環境")

        _link_or_skip("/dev/null", path)
        return

    _make_socket(path)


def finishes_within(action, seconds: float = 10.0):
    """actionを別のスレッドで実行し、時間内に終わることを確かめて、結果を返すか例外を送出する
    FIFOを開いて止まる不具合があっても、テスト全体は止めない
    """
    outcome = {}

    def run():
        try:
            outcome["result"] = action()
        except BaseException as error:
            outcome["error"] = error

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    thread.join(seconds)
    assert not thread.is_alive(), "時間内に終わらない"

    # 別のスレッドの例外は、呼んだ側で送出し直す
    if "error" in outcome:
        raise outcome["error"]

    return outcome.get("result")


def _make_fifo(path: str) -> None:
    """FIFOを作る"""
    # WindowsにはFIFOが無い
    if not hasattr(os, "mkfifo"):
        pytest.skip("FIFOを作れない環境")

    try:
        os.mkfifo(path)
    except OSError:
        pytest.skip("FIFOを作れない環境")


def _link_or_skip(target: str, link: str) -> None:
    """ファイルへのシンボリックリンクを作る"""
    try:
        os.symlink(target, link)
    except (OSError, NotImplementedError):
        pytest.skip("シンボリックリンクを作れない環境")


def _make_socket(path: str) -> None:
    """UNIXドメインソケットのファイルを作る"""
    # Windowsなど、UNIXドメインソケットの無い環境がある
    if not hasattr(socket, "AF_UNIX"):
        pytest.skip("UNIXドメインソケットを作れない環境")

    previous = os.getcwd()
    # ソケットのパスには長さの上限があるので、そのフォルダへ移って名前だけで作る
    os.chdir(os.path.dirname(path))

    try:
        with socket.socket(socket.AF_UNIX) as server:
            server.bind(os.path.basename(path))
    except OSError:
        pytest.skip("UNIXドメインソケットを作れない環境")
    finally:
        os.chdir(previous)
