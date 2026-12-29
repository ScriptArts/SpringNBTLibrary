"""SNBT (Stringified NBT)のパースと出力

対応範囲は「バイナリNBTへ損失なく写せる部分集合」
1.21.5以降の異種リスト（``[1, "a"]``）は受理しない
"""

from __future__ import annotations

import math
import re
from typing import Optional

from ..errors import ErrorCode, SpringNbtError
from . import _recursion, canonical, mutf8
from ._float32 import parse_float32
from ._whitespace import WHITESPACE
from .tag import (
    NbtByte,
    NbtByteArray,
    NbtCompound,
    NbtDouble,
    NbtFloat,
    NbtInt,
    NbtIntArray,
    NbtList,
    NbtLong,
    NbtLongArray,
    NbtShort,
    NbtString,
    NbtTag,
    TagType,
    _has_lone_surrogate,
    _join_surrogate_pairs,
)

__all__ = ["parse", "parse_compound", "write", "write_pretty"]

_INDENT_UNIT = "    "

_BARE_EXTRA = "_-.+"

#: ネストの深さの上限
#: バイナリの読み込みの既定値と同じ
_MAX_DEPTH = _recursion.DEFAULT_MAX_DEPTH

#: 特殊な浮動小数点値の綴り
_SPECIAL_PATTERN = re.compile(r"([+-]?)(Infinity|NaN)([fFdD]?)")

#: 整数の文法
#: 16進、2進、10進の数字の並びと、型の接尾辞
#: 数字の並びは、先頭と末尾に``_``を置けない
_INTEGER_PATTERN = re.compile(
    r"(?:0[xX]([0-9a-fA-F](?:[0-9a-fA-F_]*[0-9a-fA-F])?)"
    r"|0[bB]([01](?:[01_]*[01])?)"
    r"|(0|[1-9](?:[0-9_]*[0-9])?))"
    r"([uUsS]?[bBsSiIlL])?"
)

#: 小数の文法で使う数字の並び
_DIGITS = "[0-9](?:[0-9_]*[0-9])?"

#: 小数の指数部
_EXPONENT = "[eE][+-]?" + _DIGITS

#: 小数の文法
#: ``D.D? | .D | D指数 | D幅``で、指数と幅は後ろに続けられる
_DECIMAL_PATTERN = re.compile(
    r"{d}\.(?:{d})?(?:{e})?[fFdD]?"
    r"|\.{d}(?:{e})?[fFdD]?"
    r"|{d}{e}[fFdD]?"
    r"|{d}[fFdD]".replace("{d}", _DIGITS).replace("{e}", _EXPONENT)
)

#: UUIDの1つの部分
_HEX_PATTERN = re.compile(r"[0-9a-fA-F]+")

#: Unicodeの文字名に使える文字の並び
_NAME_PATTERN = re.compile(r"[-a-zA-Z0-9 ]+")

#: 接尾辞の文字と、型の幅（ビット数）
_SUFFIX_BITS = {"b": 8, "s": 16, "i": 32, "l": 64}

#: 型の幅と、整数タグのクラス
_INTEGER_TAGS = {8: NbtByte, 16: NbtShort, 32: NbtInt, 64: NbtLong}

_ESCAPES = {
    "\\": "\\",
    '"': '"',
    "'": "'",
    "b": "\b",
    "s": " ",
    "t": "\t",
    "n": "\n",
    "f": "\f",
    "r": "\r",
}


def is_bare_char(character: str) -> bool:
    """引用符なしで書ける文字か"""
    if "a" <= character <= "z":
        return True

    if "A" <= character <= "Z":
        return True

    if "0" <= character <= "9":
        return True

    return character in _BARE_EXTRA


# ---------------------------------------------------------------------------
# パーサ
# ---------------------------------------------------------------------------


class _Parser:
    def __init__(self, text: str) -> None:
        self._text = text
        self._position = 0
        #: 入れ子になっているbool() / uuid()の数
        self._function_depth = 0

    def parse_whole(self) -> NbtTag:
        """入力全体を1つのタグとして読む
        末尾に余りがあればエラーにする
        """
        value = self._parse_value(1)
        self._skip_whitespace()

        # 値の後に余分な文字が残っていたら、書き手の意図と違う解釈をしている
        if self._position < len(self._text):
            raise self._malformed("値の後に余分な文字がある: '%s'" % self._text[self._position])

        return value

    def _parse_value(self, depth: int) -> NbtTag:
        """値を1つ読む
        深さはバイナリの読み込みと同じく、ルートを1段目として数える
        """
        self._skip_whitespace()
        _check_depth(depth)

        if self._position >= len(self._text):
            raise self._malformed("値が来るべき位置で入力が尽きた")

        character = self._text[self._position]

        if character == "{":
            return self._parse_compound(depth)

        if character == "[":
            return self._parse_list_or_array(depth)

        if character in "\"'":
            return NbtString(self._parse_quoted_string())

        return self._parse_unquoted(depth, 32)

    def _parse_compound(self, depth: int) -> NbtCompound:
        self._expect("{")
        compound = NbtCompound()
        self._skip_whitespace()

        # 空のCompound
        if self._peek() == "}":
            self._position += 1
            return compound

        # 要素を1つずつ読む
        while True:
            self._skip_whitespace()

            # 末尾カンマの直後に閉じ括弧が来る形を許す
            if self._peek() == "}":
                self._position += 1
                return compound

            key = self._parse_key()
            self._skip_whitespace()
            self._expect(":")
            compound.set(key, self._parse_value(depth + 1))

            self._skip_whitespace()
            following = self._peek()

            # カンマがあれば次の要素へ進む
            # 無ければ閉じ括弧のはず
            if following == ",":
                self._position += 1
            elif following == "}":
                self._position += 1
                return compound
            else:
                raise self._malformed("Compound の区切りが不正: '%s'" % following)

    def _parse_list_or_array(self, depth: int) -> NbtTag:
        self._expect("[")
        after_bracket = self._position

        # "[B;"のような型付き配列かどうかを先に判定する
        # 型の文字の前後には空白を置ける
        self._skip_whitespace()
        marker = self._peek_or_empty()

        # 型の文字で始まる場合は、型付き配列かを調べる
        if marker in ("B", "I", "L"):
            self._position += 1
            self._skip_whitespace()

            # 後ろに;があれば型付き配列
            if self._peek_or_empty() == ";":
                self._position += 1
                return self._parse_typed_array(marker, depth)

        # 型付き配列でなければ、角括弧の直後に戻ってListとして読む
        self._position = after_bracket
        return self._parse_list(depth)

    def _parse_list(self, depth: int) -> NbtList:
        result = NbtList()
        self._skip_whitespace()

        # 空のリスト
        if self._peek() == "]":
            self._position += 1
            return result

        # 要素を1つずつ読む
        while True:
            self._skip_whitespace()

            # 末尾カンマの直後に閉じ括弧が来る形を許す
            if self._peek() == "]":
                self._position += 1
                return result

            value = self._parse_value(depth + 1)

            # 異種リストはバイナリNBTへ写せないため受理しない
            if result.element_type != TagType.END and result.element_type != value.type:
                raise self._malformed(
                    "リストに異なる型が混在している: %s と %s"
                    % (result.element_type.as_string(), value.type.as_string()))

            result.append(value)

            self._skip_whitespace()
            following = self._peek()

            # カンマがあれば次の要素へ進む
            # 無ければ閉じ括弧のはず
            if following == ",":
                self._position += 1
            elif following == "]":
                self._position += 1
                return result
            else:
                raise self._malformed("リストの区切りが不正: '%s'" % following)

    def _parse_typed_array(self, marker: str, depth: int) -> NbtTag:
        # 接尾辞の無い整数は、配列の要素の型で読む
        element_bits = {"B": 8, "I": 32, "L": 64}[marker]
        values = []
        self._skip_whitespace()

        # 空でなければ要素を読む
        if self._peek() == "]":
            self._position += 1
        else:
            # 閉じ括弧が来るまで要素を読み続ける
            while True:
                self._skip_whitespace()

                # 末尾カンマの直後に閉じ括弧が来る形を許す
                if self._peek() == "]":
                    self._position += 1
                    break

                values.append(self._to_integral(self._parse_array_element(element_bits, depth)))

                self._skip_whitespace()
                following = self._peek()

                # カンマがあれば次の要素へ進む
                # 無ければ閉じ括弧のはず
                if following == ",":
                    self._position += 1
                elif following == "]":
                    self._position += 1
                    break
                else:
                    raise self._malformed("配列の区切りが不正: '%s'" % following)

        # 各要素が対象の幅に収まるか確認してから詰める
        if marker == "B":
            self._check_elements(values, -128, 127, "ByteArray")
            return NbtByteArray(values)

        # [I;はTAG_Int_Array
        # 残りはTAG_Long_Array
        if marker == "I":
            self._check_elements(values, -2147483648, 2147483647, "IntArray")
            return NbtIntArray(values)

        self._check_elements(values, -9223372036854775808, 9223372036854775807, "LongArray")
        return NbtLongArray(values)

    def _check_elements(self, values, minimum: int, maximum: int, name: str) -> None:
        # 各要素が範囲に収まるか確かめる
        for value in values:
            if value < minimum or value > maximum:
                raise self._malformed("%s の要素が範囲外: %d" % (name, value))

    def _parse_array_element(self, element_bits: int, depth: int) -> NbtTag:
        """型付き配列の要素を1つ読む
        要素は配列の中に直接並ぶので、深さには数えない
        """
        self._skip_whitespace()
        first = self._peek()

        # 入れ子や文字列は整数にならないので、読み進める前に弾く
        # ここで読み進めると、深さを数えないまま再帰が続いてしまう
        if first in ("{", "[", "\"", "'"):
            raise self._malformed("型付き配列の要素が整数でない: '%s'" % first)

        return self._parse_unquoted(depth, element_bits)

    def _to_integral(self, tag: NbtTag) -> int:
        """整数タグから値を取り出す
        整数以外なら例外
        """
        if isinstance(tag, (NbtByte, NbtShort, NbtInt, NbtLong)):
            return tag.value

        raise self._malformed("型付き配列の要素が整数でない: %s" % tag.type.as_string())

    def _parse_key(self) -> str:
        character = self._peek()

        # 引用符で始まるキーは、エスケープを解いて読む
        if character in "\"'":
            quoted = _join_surrogate_pairs(self._parse_quoted_string())

            # バイナリの読み込みと同じく、キーには孤立サロゲートを許さない
            if _has_lone_surrogate(quoted):
                raise self._malformed("Compound のキーが UTF-8 に写せない（孤立サロゲートを含む）")

            _check_key_length(quoted)
            return quoted

        bare = self._read_bare_token()

        if len(bare) == 0:
            raise self._malformed("Compound のキーが空")

        _check_key_length(bare)
        return bare

    def _parse_quoted_string(self) -> str:
        quote = self._text[self._position]
        self._position += 1
        parts = []

        # 閉じ引用符が来るまで読む
        while True:
            if self._position >= len(self._text):
                raise self._malformed("文字列が閉じられていない")

            character = self._text[self._position]

            # 開いたときと同じ引用符に出会ったら文字列の終わり
            if character == quote:
                self._position += 1
                return "".join(parts)

            # 逆スラッシュの次はエスケープとして読む
            if character == "\\":
                self._position += 1
                parts.append(self._read_escape())
            else:
                parts.append(character)
                self._position += 1

    def _read_escape(self) -> str:
        if self._position >= len(self._text):
            raise self._malformed("エスケープが途中で切れている")

        character = self._text[self._position]
        self._position += 1

        if character in _ESCAPES:
            return _ESCAPES[character]

        if character == "x":
            return chr(self._read_hex_digits(2))

        if character == "u":
            return chr(self._read_hex_digits(4))

        # \Uは8桁のコードポイント表記
        if character == "U":
            code_point = self._read_hex_digits(8)

            # Unicodeのコードポイント範囲を外れていないか確認する
            if code_point > 0x10FFFF:
                raise self._malformed("コードポイントが範囲外: U+%X" % code_point)

            return chr(code_point)

        if character == "N":
            return self._read_named_character()

        raise self._malformed("未知のエスケープ: '\\%s'" % character)

    def _read_hex_digits(self, count: int) -> int:
        if self._position + count > len(self._text):
            raise self._malformed("エスケープの16進数字が足りない")

        chunk = self._text[self._position:self._position + count]

        # 16進数字以外が混じっていないか確認する
        for character in chunk:
            if _hex_digit_value(character) < 0:
                raise self._malformed("エスケープに16進数字でない文字がある: '%s'" % character)

        self._position += count
        return int(chunk, 16)

    def _read_named_character(self) -> str:
        """Unicode文字名によるエスケープ``\\N{...}``を読む"""
        # \\N{名前}の形になっていなければ、壊れた入力とする
        if self._peek_or_empty() != "{":
            raise self._malformed("文字名エスケープに '{' が無い")

        self._position += 1
        match = _NAME_PATTERN.match(self._text, self._position)

        if match is None:
            raise self._malformed("文字名エスケープの名前が不正")

        self._position = match.end()

        if self._peek_or_empty() != "}":
            raise self._malformed("文字名エスケープの名前が不正")

        self._position += 1

        # 実装間でUnicode文字名の表が揃わないため対応しない（C# / TypeScript / Rustには表が無い）
        raise SpringNbtError(
            ErrorCode.UNSUPPORTED_FEATURE,
            "文字名によるエスケープには対応していない: \\N{%s}" % match.group())

    def _parse_unquoted(self, depth: int, integer_bits: int) -> NbtTag:
        """引用符なしの値を読む
        接尾辞の無い整数は``integer_bits``の幅の型で読む
        """
        token = self._read_bare_token()

        if len(token) == 0:
            raise self._malformed("値が来るべき位置に解釈できない文字がある: '%s'" % self._peek_or_empty())

        # bool(...) / uuid(...)の関数呼び出し
        self._skip_whitespace()
        if self._peek_or_empty() == "(" and token in ("bool", "uuid"):
            return self._parse_function(token, depth)

        # trueとfalseは、ASCIIの大文字と小文字を区別しない
        lower = token.lower()

        if lower == "true":
            return NbtByte(1)

        if lower == "false":
            return NbtByte(0)

        special = _parse_special(token)

        if special is not None:
            return special

        # 数字や符号で始まる値は数値として読む
        # 文法に合わなければ文字列にせずエラーにする
        if token[0] in "+-.0123456789":
            return self._parse_number(token, integer_bits)

        return NbtString(token)

    def _parse_function(self, name: str, depth: int) -> NbtTag:
        self._expect("(")

        # 引数の入れ子は値の深さに含めず、関数だけで数える
        self._function_depth += 1
        _check_depth(self._function_depth)
        self._skip_whitespace()
        first = self._peek_or_empty()

        # 引数は数値か文字列だけなので、入れ子は読み進める前に弾く
        if first in ("{", "["):
            raise self._malformed("%s()の引数に入れ子は渡せない" % name)

        argument = self._parse_value(depth)
        self._skip_whitespace()

        # 引数の後ろのカンマは許す
        if self._peek_or_empty() == ",":
            self._position += 1

        self._expect(")")
        self._function_depth -= 1

        if name == "bool":
            return self._to_boolean(argument)

        return self._uuid_to_int_array(argument)

    def _to_boolean(self, argument: NbtTag) -> NbtByte:
        """``bool()``の結果を作る
        0以外の数値は1、NaNも1になる
        """
        if not isinstance(argument, (NbtByte, NbtShort, NbtInt, NbtLong, NbtFloat, NbtDouble)):
            raise self._malformed("bool()の引数が数値でない: %s" % argument.type.as_string())

        if argument.value != 0:
            return NbtByte(1)

        return NbtByte(0)

    def _uuid_to_int_array(self, argument: NbtTag) -> NbtIntArray:
        """``uuid()``の引数をIntArrayへ変換する
        Minecraftと同じく、5つの16進数字の並びを``-``でつないだ36文字以下の文字列を受け取る
        """
        if not isinstance(argument, NbtString):
            raise self._malformed("uuid() の引数は文字列でなければならない")

        source = argument.value
        parts = source.split("-")

        if len(source) > 36 or len(parts) != 5:
            raise self._malformed("UUID として解釈できない: %s" % source)

        # 各部分は短くても長くてもよく、下位の桁だけを使う
        groups = [self._parse_uuid_group(part, source) for part in parts]
        most = ((groups[0] & 0xFFFFFFFF) << 32) | ((groups[1] & 0xFFFF) << 16) | (groups[2] & 0xFFFF)
        least = ((groups[3] & 0xFFFF) << 48) | (groups[4] & 0xFFFFFFFFFFFF)

        # UUIDを上位から32bitずつ4要素のIntArrayへ写す
        values = [most >> 32, most & 0xFFFFFFFF, least >> 32, least & 0xFFFFFFFF]
        return NbtIntArray([_wrap_unsigned(value, 32) for value in values])

    def _parse_uuid_group(self, part: str, source: str) -> int:
        """UUIDの1つの部分を16進数として読む
        2の63乗以上は受け取らない
        """
        if _HEX_PATTERN.fullmatch(part) is None or int(part, 16) > 9223372036854775807:
            raise self._malformed("UUID として解釈できない: %s" % source)

        return int(part, 16)

    def _parse_number(self, token: str, integer_bits: int) -> NbtTag:
        """数値の文法に全体が一致すれば値を返し、一致しなければエラーにする"""
        negative = token[0] == "-"
        body = token

        # 先頭の符号を外し、数字の並びから読む
        if token[0] in "+-":
            body = token[1:]

        integer = _INTEGER_PATTERN.fullmatch(body)

        if integer is not None:
            return self._parse_integer(integer, negative, integer_bits, token)

        if _DECIMAL_PATTERN.fullmatch(body) is None:
            raise self._malformed("数値として解釈できない: %s" % token)

        return self._parse_decimal(body, negative, token)

    def _parse_integer(self, match, negative: bool, bits: int, token: str) -> NbtTag:
        """整数の文法に一致した結果を、型の範囲を調べて読む"""
        hex_digits, binary_digits, decimal_digits, suffix = match.groups()
        radix = 10
        digits = decimal_digits

        # 一致した数字の並びで基数が決まる
        if hex_digits is not None:
            radix = 16
            digits = hex_digits
        elif binary_digits is not None:
            radix = 2
            digits = binary_digits

        # 符号の印が無いとき、10進は符号付き、16進と2進は符号なし
        unsigned = radix != 10

        # 接尾辞は型の1文字か、符号の印と型の2文字
        if suffix is not None:
            bits = _SUFFIX_BITS[suffix[-1].lower()]

            # 2文字の接尾辞は、1文字目が符号の印
            if len(suffix) == 2:
                unsigned = suffix[0].lower() == "u"

        magnitude = self._read_magnitude(digits, radix, token)

        if unsigned:
            # 符号なしの値に-は付けられない
            if negative:
                raise self._malformed("符号なしの整数にマイナスは付けられない: %s" % token)

            if magnitude >= 1 << bits:
                raise self._malformed("符号なし整数が範囲外: %s" % token)

            # 同じビット列の符号付きの値へ読み替える
            return _INTEGER_TAGS[bits](_wrap_unsigned(magnitude, bits))

        value = magnitude

        # 負の値は、絶対値の符号を反転して作る
        if negative:
            value = -magnitude

        limit = 1 << (bits - 1)

        if value < -limit or value >= limit:
            raise self._malformed("整数が範囲外: %s" % token)

        return _INTEGER_TAGS[bits](value)

    def _read_magnitude(self, digits: str, radix: int, token: str) -> int:
        """数字の並びを読み、64bitを超えたらエラーにする"""
        # 短い並びは、まとめて変換してから範囲を調べる
        if len(digits) <= 64:
            magnitude = int(digits.replace("_", ""), radix)

            if magnitude > 0xFFFFFFFFFFFFFFFF:
                raise self._malformed("整数が大きすぎる: %s" % token)

            return magnitude

        magnitude = 0

        # 桁を1つずつ積み上げ、64bitを超えたところで打ち切る
        for character in digits:
            if character == "_":
                continue

            magnitude = (magnitude * radix) + _hex_digit_value(character)

            if magnitude > 0xFFFFFFFFFFFFFFFF:
                raise self._malformed("整数が大きすぎる: %s" % token)

        return magnitude

    def _parse_decimal(self, body: str, negative: bool, token: str) -> NbtTag:
        """小数の文法に一致した並びを読む"""
        digits = body
        width = ""

        # 末尾のfとdは型の接尾辞
        if body[-1] in "fFdD":
            width = body[-1].lower()
            digits = body[:-1]

        digits = digits.replace("_", "")

        # Floatは10進の値から直接binary32へ丸める
        if width == "f":
            value = parse_float32(digits)
        else:
            value = float(digits)

        if not math.isfinite(value):
            raise self._malformed("小数が大きすぎる: %s" % token)

        # 符号は丸めた後で付ける
        if negative:
            value = -value

        if width == "f":
            return NbtFloat(value)

        return NbtDouble(value)

    def _read_bare_token(self) -> str:
        start = self._position

        # 引用符なしトークンに使える文字を読み進める
        while self._position < len(self._text) and is_bare_char(self._text[self._position]):
            self._position += 1

        return self._text[start:self._position]

    def _skip_whitespace(self) -> None:
        # 空白・改行・タブを読み飛ばす
        while self._position < len(self._text) and self._text[self._position] in WHITESPACE:
            self._position += 1

    def _peek(self) -> str:
        if self._position >= len(self._text):
            raise self._malformed("入力が途中で尽きた")

        return self._text[self._position]

    def _peek_or_empty(self) -> str:
        """末尾でも例外にしない先読み
        入力が尽きていれば空文字列を返す
        """
        if self._position >= len(self._text):
            return ""

        return self._text[self._position]

    def _expect(self, expected: str) -> None:
        self._skip_whitespace()

        if self._position >= len(self._text):
            raise self._malformed("'%s' が来るべき位置で入力が尽きた" % expected)

        if self._text[self._position] != expected:
            raise self._malformed(
                "'%s' を期待したが '%s' だった" % (expected, self._text[self._position]))

        self._position += 1

    def _malformed(self, message: str) -> SpringNbtError:
        return SpringNbtError.malformed("SNBT (%d 文字目): %s" % (self._position, message))


def _check_depth(depth: int) -> None:
    """深さが上限を超えていたらエラー
    再帰上限に達する前に止める
    """
    if depth > _MAX_DEPTH:
        raise SpringNbtError.limit_exceeded("SNBTのネストが深すぎる (上限 %d)" % _MAX_DEPTH)


def _check_key_length(key: str) -> None:
    """バイナリNBTに書けない長さのキーは、解析の時点で弾く
    文字列の値は:class:`NbtString`が同じ検査をする
    """
    # 1文字は最大6バイトなので、短いキーは数えなくてよい
    if len(key) <= mutf8.MAX_BYTE_LENGTH // 6:
        return

    if mutf8.byte_length(key) > mutf8.MAX_BYTE_LENGTH:
        raise SpringNbtError.invalid_argument("キーが長すぎる: MUTF-8で%dバイトを超える" % mutf8.MAX_BYTE_LENGTH)


def _parse_special(token: str) -> Optional[NbtTag]:
    """``Infinity``と``NaN``を読む
    特殊値の綴りでなければNoneを返す
    """
    # ほとんどの値は、正規表現にかけるまでもなく特殊値でないと分かる
    if "NaN" not in token and "Infinity" not in token:
        return None

    match = _SPECIAL_PATTERN.fullmatch(token)

    if match is None:
        return None

    sign, body, width = match.groups()
    value = float("nan")

    # NaNは符号を付けず、決まったビット列のまま使う
    if body == "Infinity":
        value = float("inf")

        # -Infinityは負の無限大
        if sign == "-":
            value = float("-inf")

    if width in ("f", "F"):
        return NbtFloat(value)

    return NbtDouble(value)


def _hex_digit_value(character: str) -> int:
    if "0" <= character <= "9":
        return ord(character) - ord("0")

    if "a" <= character <= "f":
        return ord(character) - ord("a") + 10

    if "A" <= character <= "F":
        return ord(character) - ord("A") + 10

    return -1


def _wrap_unsigned(magnitude: int, bits: int) -> int:
    """符号なしの値を、同じビットパターンの符号付きの値へ読み替える"""
    limit = 1 << (bits - 1)

    if magnitude >= limit:
        return magnitude - (1 << bits)

    return magnitude


def parse(text: str) -> NbtTag:
    """SNBT文字列をタグへ変換する"""
    # Pythonは既定の再帰上限が仕様の深さ上限に届かないため、ここで引き上げる
    with _recursion.guard(_recursion.DEFAULT_MAX_DEPTH, "SNBTのネストが深すぎる"):
        return _Parser(text).parse_whole()


def parse_compound(text: str) -> NbtCompound:
    """SNBT文字列をCompoundへ変換する"""
    tag = parse(text)

    if isinstance(tag, NbtCompound):
        return tag

    raise SpringNbtError.unexpected_tag_type("ルートが compound でない: %s" % tag.type.as_string())


# ---------------------------------------------------------------------------
# ライタ
# ---------------------------------------------------------------------------


def write(tag: NbtTag) -> str:
    """タグを1行のSNBTへ変換する

    :raises SpringNbtError: ネストが512段を超える場合（LIMIT_EXCEEDED）
    """
    parts = []

    with _recursion.guard(_recursion.DEFAULT_MAX_DEPTH, "SNBTのネストが深すぎる"):
        _write_tag(parts, tag, -1, 1)

    return "".join(parts)


def write_pretty(tag: NbtTag) -> str:
    """タグを整形したSNBTへ変換する
    インデントは空白4個

    :raises SpringNbtError: ネストが512段を超える場合（LIMIT_EXCEEDED）
    """
    parts = []

    with _recursion.guard(_recursion.DEFAULT_MAX_DEPTH, "SNBTのネストが深すぎる"):
        _write_tag(parts, tag, 0, 1)

    return "".join(parts)


def _write_tag(parts, tag: NbtTag, depth: int, level: int) -> None:
    """タグを書き出す
    ``depth``が負なら1行、0以上なら整形して出力する
    ``level``はルートを1とする入れ子の段数で、解析と同じ上限を当てる
    """
    # 全部のタグで呼ぶと遅くなるため、超えた場合だけ関数を呼ぶ
    if level > _MAX_DEPTH:
        _check_depth(level)

    # タグの型ごとに書き方を変える
    if isinstance(tag, NbtByte):
        parts.append("%db" % tag.value)
    elif isinstance(tag, NbtShort):
        parts.append("%ds" % tag.value)
    elif isinstance(tag, NbtInt):
        parts.append("%d" % tag.value)
    elif isinstance(tag, NbtLong):
        parts.append("%dL" % tag.value)
    elif isinstance(tag, NbtFloat):
        parts.append(canonical.from_float(tag.value) + "f")
    elif isinstance(tag, NbtDouble):
        parts.append(canonical.from_double(tag.value) + "d")
    elif isinstance(tag, NbtString):
        parts.append(_quote_string(tag.value))
    elif isinstance(tag, NbtByteArray):
        _write_typed_array(parts, "B", tag._checked_values(), "B")
    elif isinstance(tag, NbtIntArray):
        _write_typed_array(parts, "I", tag._checked_values(), "")
    elif isinstance(tag, NbtLongArray):
        _write_typed_array(parts, "L", tag._checked_values(), "L")
    elif isinstance(tag, NbtList):
        _write_list(parts, tag, depth, level)
    elif isinstance(tag, NbtCompound):
        _write_compound(parts, tag, depth, level)
    else:
        raise SpringNbtError.unexpected_tag_type("SNBT へ書けないタグ: %s" % tag.type.as_string())


def _write_compound(parts, compound: NbtCompound, depth: int, level: int) -> None:
    # 空のcompoundは改行もインデントも入れず{}と書く
    if len(compound) == 0:
        parts.append("{}")
        return

    parts.append("{")
    first = True

    # 挿入順のまま「キー: 値」を並べる
    for key, value in compound.items():
        # 2つ目以降の前に区切りのカンマを置く
        if not first:
            parts.append(",")

        first = False
        _append_separator(parts, _next_depth(depth))
        parts.append(_quote_key(key))
        parts.append(":")

        # 整形時はコロンの後に空白を入れて読みやすくする
        if depth >= 0:
            parts.append(" ")

        _write_tag(parts, value, _next_depth(depth), level + 1)

    _append_separator(parts, depth)
    parts.append("}")


def _write_list(parts, value: NbtList, depth: int, level: int) -> None:
    # 空のリストは改行もインデントも入れず[]と書く
    if len(value) == 0:
        parts.append("[]")
        return

    parts.append("[")
    first = True

    # 要素型は共通なので値だけを並べる
    for item in value:
        # 2つ目以降の前に区切りのカンマを置く
        if not first:
            parts.append(",")

        first = False
        _append_separator(parts, _next_depth(depth))
        _write_tag(parts, item, _next_depth(depth), level + 1)

    _append_separator(parts, depth)
    parts.append("]")


def _write_typed_array(parts, marker: str, values, element_suffix: str) -> None:
    parts.append("[%s;" % marker)

    # 型付き配列は1行に収める
    for index, value in enumerate(values):
        # 2つ目以降の前に区切りのカンマを置く
        if index > 0:
            parts.append(",")

        parts.append("%d%s" % (value, element_suffix))

    parts.append("]")


def _append_separator(parts, depth: int) -> None:
    """整形出力なら改行とインデントを、1行出力なら何も入れない"""
    if depth < 0:
        return

    parts.append("\n")
    parts.append(_INDENT_UNIT * depth)


def _next_depth(depth: int) -> int:
    """整形出力のときだけ深さを1段進める"""
    if depth < 0:
        return -1

    return depth + 1


def _quote_key(key: str) -> str:
    """キーを出力する
    引用符なしで書ける場合はそのまま出す
    """
    if _is_bare_writable(key):
        return key

    return _quote_string(key)


def _is_bare_writable(text: str) -> bool:
    if len(text) == 0:
        return False

    # 引用符なしで書ける文字だけで構成されているか調べる
    for character in text:
        if not is_bare_char(character):
            return False

    return True


_QUOTE_ESCAPES = {
    '"': '\\"',
    "\\": "\\\\",
    "\b": "\\b",
    "\t": "\\t",
    "\n": "\\n",
    "\f": "\\f",
    "\r": "\\r",
}


def _quote_string(text: str) -> str:
    """文字列を二重引用符で囲み、必要な文字だけエスケープする"""
    parts = ['"']

    # 1文字ずつ見てエスケープが要るものだけ置き換える
    for character in text:
        # 引用符、逆スラッシュ、\b \t \n \f \rは対応するエスケープ表記に置き換える
        if character in _QUOTE_ESCAPES:
            parts.append(_QUOTE_ESCAPES[character])
            continue

        code = ord(character)

        # 制御文字とサロゲートは\uXXXXで表す
        if code < 0x20 or code == 0x7F or 0xD800 <= code <= 0xDFFF:
            parts.append("\\u%04x" % code)
        else:
            parts.append(character)

    parts.append('"')
    return "".join(parts)
