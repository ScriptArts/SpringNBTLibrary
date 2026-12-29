/**
 * SNBTと`BlockState.parse`で空白とみなす文字
 *
 * JavaScriptの`\s`や`trim()`は他の言語と集合が違うため、表を持つ
 */

/**
 * 空白とみなすコード単位か
 *
 * @internal
 */
export function isWhitespace(code: number): boolean {
  // U+0009〜U+000DとU+001C〜U+0020
  if (code <= 0x20) {
    return (code >= 0x09 && code <= 0x0d) || code >= 0x1c;
  }

  // 大半の文字はここで空白でないと分かる
  if (code < 0x1680) {
    return false;
  }

  return (
    code === 0x1680 ||
    (code >= 0x2000 && code <= 0x2006) ||
    (code >= 0x2008 && code <= 0x200a) ||
    code === 0x2028 ||
    code === 0x2029 ||
    code === 0x205f ||
    code === 0x3000
  );
}

/**
 * 前後の空白を取り除く
 *
 * @internal
 */
export function trimWhitespace(text: string): string {
  let start = 0;
  let end = text.length;

  // 先頭の空白を飛ばす
  while (start < end && isWhitespace(text.charCodeAt(start))) {
    start += 1;
  }

  // 末尾の空白を削る
  while (end > start && isWhitespace(text.charCodeAt(end - 1))) {
    end -= 1;
  }

  return text.slice(start, end);
}
