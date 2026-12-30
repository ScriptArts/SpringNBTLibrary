"""Pythonの再帰上限を仕様の深さ上限に合わせるための補助

Pythonの既定の再帰上限1000のままでは、仕様が定めるネスト深さ上限512まで届かない
引き上げておかないと、ライブラリが``LIMIT_EXCEEDED``を返すより先に
``RecursionError``が出てしまい、他の4言語と挙動が変わる

他の4言語（C# / Java / TypeScript / Rust）は既定のスタックで深さ512を扱えるため、
この調整が要るのはPythonだけである
ただしRustのdebugビルドは1段あたりのスタック消費が大きく、注意が要る
"""

from __future__ import annotations

import contextlib
import sys
import threading

from ..errors import SpringNbtError

__all__ = ["DEFAULT_MAX_DEPTH", "headroom", "guard"]

#: ネスト深さの既定上限
#: 仕様が定める値
DEFAULT_MAX_DEPTH = 512

#: NBTのネスト1段あたりに消費するPythonのスタックフレーム数（余裕を見た値）
_FRAMES_PER_LEVEL = 6

#: 再帰上限に上乗せする余白
_RECURSION_MARGIN = 400

#: setrecursionlimitに渡せる最大の値
_LARGEST_LIMIT = 2 ** 31 - 1

# 再帰上限はプロセス全体で1つなので、ライブラリ全体で利用数を数え、鍵をかけて変える
_lock = threading.Lock()
_users = 0
_original_limit = 0
_raised_limit = 0


@contextlib.contextmanager
def headroom(max_depth: int):
    """仕様上の深さ上限まで再帰できるよう、一時的にPythonの再帰上限を引き上げる

    引き上げた上限は、ほかのスレッドも含めた最後の利用が終わったときに元へ戻す
    """
    global _users, _original_limit, _raised_limit

    required = min((max_depth * _FRAMES_PER_LEVEL) + _RECURSION_MARGIN, _LARGEST_LIMIT)

    with _lock:
        # 最初の利用で、元の上限を覚えておく
        if _users == 0:
            _original_limit = sys.getrecursionlimit()
            _raised_limit = 0

        # 既に十分大きい場合は触らない
        if required > sys.getrecursionlimit():
            sys.setrecursionlimit(required)
            _raised_limit = required

        _users += 1

    try:
        yield
    finally:
        with _lock:
            _users -= 1

            # 最後の利用が終わり、上限がライブラリの引き上げた値のままなら元へ戻す
            if _users == 0 and sys.getrecursionlimit() == _raised_limit:
                _restore_limit(_original_limit)


def _restore_limit(limit: int) -> None:
    """再帰上限を元の値へ戻す"""
    try:
        sys.setrecursionlimit(limit)
    except RecursionError:
        # 呼び出しの深さが元の上限を超えていると戻せないので、引き上げたままにする
        pass


@contextlib.contextmanager
def guard(max_depth: int, message: str):
    """:func:`headroom`に加えて、なお底を突いた場合をLIMIT_EXCEEDEDへ写す"""
    with headroom(max_depth):
        try:
            yield
        except RecursionError as error:
            raise SpringNbtError.limit_exceeded(message) from error
