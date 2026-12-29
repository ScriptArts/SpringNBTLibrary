//! 圧縮方式ID 4（LZ4）のチャンクを展開する
//!
//! 素のLZ4ブロックでもLZ4フレーム形式でもなく、独自ヘッダを持つブロックの連結である
//!
//! 書き込みには対応しない
//! NBTとして書き戻すときは既定でZlibになり、生バイトのまま書き戻すとLZ4のまま残る

use crate::error::{Error, Result};

/// ブロックの先頭に必ず置かれる8バイト
const MAGIC: &[u8; 8] = b"LZ4Block";

/// ブロックヘッダの長さ
const HEADER_LENGTH: usize = 21;

/// トークン上位4ビット: 本体が無圧縮
const METHOD_STORED: u8 = 0x10;

/// トークン上位4ビット: 本体がLZ4圧縮
const METHOD_COMPRESSED: u8 = 0x20;

/// マッチの最小長
const MIN_MATCH: u64 = 4;

/// 圧縮後の1バイトから作れるバイト数の上限
const MAX_EXPANSION: i64 = 255;

/// 展開後の長さの上限を計算するときに足す余裕
const EXPANSION_SLACK: i64 = 16;

/// 展開先を最初に確保する大きさの目安
/// 圧縮後の長さに対する倍率で、足りなければ伸ばす
const INITIAL_EXPANSION: usize = 8;

/// LZ4Blockの連結を展開する
/// 展開した合計が`max_size`バイトを超えるなら`LIMIT_EXCEEDED`
pub fn decompress(payload: &[u8], max_size: usize) -> Result<Vec<u8>> {
    let mut output: Vec<u8> = Vec::new();
    let mut position = 0usize;

    // 入力を使い切るまでブロックを読み続ける
    while position < payload.len() {
        position = decompress_block(payload, position, &mut output, max_size)?;
    }

    Ok(output)
}

/// ブロックを1つ展開し、次のブロックの開始位置を返す
fn decompress_block(
    payload: &[u8],
    position: usize,
    output: &mut Vec<u8>,
    max_size: usize,
) -> Result<usize> {
    if position + HEADER_LENGTH > payload.len() {
        return Err(Error::malformed(format!(
            "LZ4: ブロックヘッダが足りない（{} バイト）",
            payload.len() - position
        )));
    }

    // マジックが違えばそもそもLZ4Blockではない
    if &payload[position..position + MAGIC.len()] != MAGIC.as_slice() {
        return Err(Error::malformed("LZ4: ブロックが LZ4Block で始まっていない"));
    }

    let method = payload[position + 8] & 0xF0;
    let compressed_length = read_i32_le(payload, position + 9);
    let original_length = read_i32_le(payload, position + 13);

    validate_lengths(compressed_length, original_length)?;

    let body = position + HEADER_LENGTH;
    let compressed_length = compressed_length as usize;
    let original_length = original_length as usize;

    // 足すと桁あふれする値があるので、右辺から引いて比べる
    if compressed_length > payload.len() - body {
        return Err(Error::malformed("LZ4: ブロック本体が入力からはみ出している"));
    }

    // 宣言された長さが上限の残りを超えるブロックは、展開する前に打ち切る
    if original_length > max_size - output.len() {
        return Err(Error::limit_exceeded(format!(
            "LZ4: 展開後のサイズが上限 {max_size} バイトを超えた"
        )));
    }

    if method == METHOD_STORED {
        // 無圧縮なら2つの長さは一致していなければならない
        if compressed_length != original_length {
            return Err(Error::malformed(format!(
                "LZ4: 無圧縮ブロックの長さが食い違う（{compressed_length} と {original_length}）"
            )));
        }

        output.extend_from_slice(&payload[body..body + compressed_length]);
    } else if method == METHOD_COMPRESSED {
        let block =
            decompress_raw_block(&payload[body..body + compressed_length], original_length)?;
        output.extend_from_slice(&block);
    } else {
        return Err(Error::malformed(format!("LZ4: 未知の圧縮方式 0x{method:02X}")));
    }

    Ok(body + compressed_length)
}

/// ヘッダに書かれた2つの長さが妥当か調べる
fn validate_lengths(compressed_length: i32, original_length: i32) -> Result<()> {
    if compressed_length < 0 || original_length < 0 {
        return Err(Error::malformed("LZ4: ブロックの長さが負値"));
    }

    // 片方だけが0になることはない
    if (compressed_length == 0) != (original_length == 0) {
        return Err(Error::malformed("LZ4: ブロックの長さが片方だけ 0"));
    }

    // 圧縮後の長さから作れる量を超える宣言は、展開する前に弾く
    if original_length as i64 > (compressed_length as i64 * MAX_EXPANSION) + EXPANSION_SLACK {
        return Err(Error::malformed(format!(
            "LZ4: 展開後の長さが大きすぎる: {original_length}"
        )));
    }

    Ok(())
}

/// 素のLZ4ブロックを展開する
fn decompress_raw_block(source: &[u8], original_length: usize) -> Result<Vec<u8>> {
    // 宣言された長さではなく実際にある入力の長さから見積もり、展開しながら伸ばす
    let capacity = original_length.min(source.len().saturating_mul(INITIAL_EXPANSION));
    let mut output: Vec<u8> = Vec::with_capacity(capacity);
    let mut input = 0usize;

    // シーケンスを順に読む
    while input < source.len() {
        let token = source[input];
        input += 1;

        let mut literal_length = (token >> 4) as u64;

        // 15なら追加バイトで長さが続く
        if literal_length == 15 {
            literal_length += read_length(source, &mut input)?;
        }

        copy_literals(source, &mut input, &mut output, original_length, literal_length)?;

        // リテラルを出し切って入力が尽きたら、そこで終わり
        if input >= source.len() {
            break;
        }

        if input + 2 > source.len() {
            return Err(Error::malformed("LZ4: オフセットが入力からはみ出している"));
        }

        let offset = (source[input] as usize) | ((source[input + 1] as usize) << 8);
        input += 2;

        if offset == 0 || offset > output.len() {
            return Err(Error::malformed(format!("LZ4: マッチのオフセットが不正: {offset}")));
        }

        let mut match_length = (token & 0x0F) as u64 + MIN_MATCH;

        // 下位4ビットが15なら追加バイトで長さが続く
        if (token & 0x0F) == 15 {
            match_length += read_length(source, &mut input)?;
        }

        copy_match(&mut output, original_length, offset, match_length)?;
    }

    if output.len() != original_length {
        return Err(Error::malformed(format!(
            "LZ4: 展開後の長さが合わない（{} と {original_length}）",
            output.len()
        )));
    }

    Ok(output)
}

/// 255が続く形式の追加長さを読む
fn read_length(source: &[u8], input: &mut usize) -> Result<u64> {
    // 合計はi32を超えることがあるので、64ビットで数える
    let mut total = 0u64;

    // 255未満のバイトが出るまで足し続ける
    loop {
        if *input >= source.len() {
            return Err(Error::malformed("LZ4: 長さの追加バイトが途中で切れた"));
        }

        let value = source[*input];
        *input += 1;
        total += value as u64;

        if value != 255 {
            return Ok(total);
        }
    }
}

/// リテラルをそのまま出力へ写す
fn copy_literals(
    source: &[u8],
    input: &mut usize,
    output: &mut Vec<u8>,
    limit: usize,
    length: u64,
) -> Result<()> {
    if length > (source.len() - *input) as u64 {
        return Err(Error::malformed("LZ4: リテラルが入力からはみ出している"));
    }

    if length > (limit - output.len()) as u64 {
        return Err(Error::malformed("LZ4: 展開後の長さを超えた"));
    }

    let length = length as usize;
    output.extend_from_slice(&source[*input..*input + length]);
    *input += length;
    Ok(())
}

/// 出力済みのバイト列からマッチを写す
fn copy_match(output: &mut Vec<u8>, limit: usize, offset: usize, length: u64) -> Result<()> {
    if length > (limit - output.len()) as u64 {
        return Err(Error::malformed("LZ4: 展開後の長さを超えた"));
    }

    let from = output.len() - offset;
    let length = length as usize;

    // コピー元と先が重ならなければ、まとめて写せる
    if offset >= length {
        output.extend_from_within(from..from + length);
        return Ok(());
    }

    // コピー元と先が重なるので1バイトずつ写す
    for index in 0..length {
        output.push(output[from + index]);
    }

    Ok(())
}

/// リトルエンディアンのi32を読む
/// この形式だけ他と逆になる
fn read_i32_le(source: &[u8], position: usize) -> i32 {
    i32::from_le_bytes([
        source[position],
        source[position + 1],
        source[position + 2],
        source[position + 3],
    ])
}
