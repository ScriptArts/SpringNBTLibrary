"""SNBTと``BlockState.parse``で空白とみなす文字

``str.isspace()``や引数の無い``str.strip()``は他の言語と集合が違うため、表を持つ
"""

__all__ = ["WHITESPACE"]

#: 空白とみなす文字をすべて並べた文字列
#: ``in``での判定と``str.strip``の引数に使う
WHITESPACE = (
    "\u0009\u000A\u000B\u000C\u000D\u001C\u001D\u001E\u001F\u0020\u1680"
    "\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2008\u2009\u200A"
    "\u2028\u2029\u205F\u3000"
)
