//! gzipとzlibの展開
//!
//! NBTの読み込みとリージョンのチャンクの展開で、同じ決まりを使う
//!
//! - 途中で尽きた入力、チェックサムの不一致、壊れたヘッダー、辞書を使うzlibは`MALFORMED_DATA`
//! - ブロックの終わりの符号が無い符号表も、上限を超える前に見つかれば`MALFORMED_DATA`
//! - gzipのメンバーの直後が`1f 8b 08`で始まり、残りが10バイト以上なら、次のメンバーとして続けてつなぐ
//! - それ以外の余分なバイトはgzipでもzlibでも無視する
//!
//! 余分なバイトを無視するのは、Minecraftが使うJavaの標準の挙動に合わせるためである
//!
//! flate2のストリーム展開は、出力より前を指す距離を受け付けるので、本体の展開にはminiz_oxideを直接使う

use flate2::Crc;
use miniz_oxide::inflate::core::{decompress, inflate_flags, DecompressorOxide};
use miniz_oxide::inflate::TINFLStatus;

use crate::error::{Error, Result};

/// 最初に確保する出力の最小バイト数
const FIRST_OUTPUT_LENGTH: usize = 1 << 12;

/// gzipのヘッダーの固定部分の長さ
const GZIP_HEADER_LENGTH: usize = 10;

/// gzipの末尾にある、CRC32と展開後の長さのバイト数
const GZIP_TRAILER_LENGTH: usize = 8;

// ヘッダーのフラグのうち、CRC、追加フィールド、ファイル名、コメント、予約の位置
const FLAG_HEADER_CRC: u8 = 0x02;
const FLAG_EXTRA: u8 = 0x04;
const FLAG_NAME: u8 = 0x08;
const FLAG_COMMENT: u8 = 0x10;
const FLAG_RESERVED: u8 = 0xE0;

/// ブロックの終わりを表す符号の番号
const END_OF_BLOCK: u32 = 256;

/// ブロックの先頭に、符号の長さの符号が並ぶ順
const CODE_LENGTH_ORDER: [usize; 19] =
    [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// gzipを展開する
/// `max_size`が0以上なら、展開した合計がそれを超えた時点で`LIMIT_EXCEEDED`
pub(crate) fn gunzip(data: &[u8], max_size: i64) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut position = 0;

    // 後ろに次のメンバーが続くあいだは、同じ決まりで展開してつなぐ
    loop {
        let body_start = skip_gzip_header(data, position)?;
        let body = &data[body_start..];
        let member_start = output.len();
        let mut expected_length = FIRST_OUTPUT_LENGTH;

        // 残りの入力から出力の大きさを見積もるのは、最初のメンバーだけにする
        // メンバーのたびに見積もると、メンバーの数の2乗に比例する時間がかかる
        if position == 0 {
            expected_length = estimated_length(body);
        }

        position = body_start + inflate(body, false, &mut output, max_size, expected_length)?;
        check_gzip_trailer(data, position, &output[member_start..])?;
        position += GZIP_TRAILER_LENGTH;

        if !starts_next_member(data, position) {
            return Ok(output);
        }
    }
}

/// zlibを展開する
/// `max_size`が0以上なら、展開した合計がそれを超えた時点で`LIMIT_EXCEEDED`
pub(crate) fn unzlib(data: &[u8], max_size: i64) -> Result<Vec<u8>> {
    let mut output = Vec::new();

    // ストリームの後ろに余ったバイトは読まない
    inflate(data, true, &mut output, max_size, estimated_length(data))?;
    Ok(output)
}

/// 入力の長さから、最初に確保する出力の長さを見積もる
fn estimated_length(input: &[u8]) -> usize {
    input.len().saturating_mul(4).max(FIRST_OUTPUT_LENGTH)
}

/// 圧縮ストリームを1つ展開して`output`へ足し、読んだ入力のバイト数を返す
/// `expected_length`は最初に確保する出力の長さで、足りなければ広げる
fn inflate(
    input: &[u8],
    zlib_header: bool,
    output: &mut Vec<u8>,
    max_size: i64,
    expected_length: usize,
) -> Result<usize> {
    // 出力を1つの配列に続けて書くと、出力より前を指す距離がエラーになる
    let mut flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;

    // zlibは、ヘッダーと末尾のAdler-32も検査させる
    if zlib_header {
        flags |= inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER;
    }

    let mut decoder = Box::<DecompressorOxide>::default();
    let start = output.len();
    let largest = largest_length(max_size, start);
    let mut consumed = 0;
    let mut produced = 0;
    output.resize(start + expected_length.min(largest), 0);

    // 出力が足りなくなるたびに広げて、ストリームの終わりまで展開する
    loop {
        let (status, used, written) =
            decompress(&mut decoder, &input[consumed..], &mut output[start..], produced, flags);
        consumed += used;
        produced += written;

        if max_size >= 0 && (start + produced) as u64 > max_size as u64 {
            // 超える前に壊れたブロックがあれば、そちらを先に知らせる
            let remaining = max_size as u64 - start as u64;
            check_block_headers(input, zlib_header, &mut output[start..], remaining)?;
            return Err(Error::limit_exceeded(format!(
                "展開後のサイズが上限 {max_size} バイトを超えた"
            )));
        }

        match status {
            TINFLStatus::Done => {
                output.truncate(start + produced);
                return Ok(consumed);
            }
            TINFLStatus::HasMoreOutput => {
                let length = (output.len() - start).saturating_mul(2).min(largest);
                output.resize(start + length, 0);
            }
            TINFLStatus::FailedCannotMakeProgress | TINFLStatus::NeedsMoreInput => {
                return Err(truncated());
            }
            _ => return Err(Error::malformed("圧縮データを展開できない")),
        }
    }
}

/// 上限を超えるまでに通るブロックの符号表に、終わりの符号があるかを調べる
///
/// ほかの言語が使うzlibは、終わりの符号が無い符号表を、展開する前に壊れたデータとする
/// miniz_oxideはこれを調べず入力が尽きるまで展開を続けるので、上限があると先に超えてしまう
/// ブロックの切れ目で止めながら同じ出力先へ展開し直し、ブロックの先頭を1つずつ調べる
/// 手前のブロックまでの出力が`limit`を超えた場合は、上限のほうが先なので調べるのをやめる
fn check_block_headers(
    input: &[u8],
    zlib_header: bool,
    output: &mut [u8],
    limit: u64,
) -> Result<()> {
    let mut flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
        | inflate_flags::TINFL_FLAG_STOP_ON_BLOCK_BOUNDARY;
    // 次に調べるブロックの先頭の、ビット単位の位置
    let mut header_bit = 0;

    // zlibの最初のブロックは、2バイトのヘッダーのあとから始まる
    if zlib_header {
        flags |= inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER;
        header_bit = 16;
    }

    let mut decoder = Box::<DecompressorOxide>::default();
    let mut consumed = 0;
    let mut produced = 0;

    // ブロックを1つ展開するたびに、次のブロックの先頭を調べる
    loop {
        // このブロックより前で上限を超えていれば、壊れていてもLIMIT_EXCEEDEDにする
        if produced as u64 > limit {
            return Ok(());
        }

        // 終わりの符号の長さが0なら、その符号は無い
        if end_of_block_code_length(input, header_bit) == Some(0) {
            return Err(Error::malformed("圧縮データの符号表に、ブロックの終わりの符号が無い"));
        }

        let (status, used, written) =
            decompress(&mut decoder, &input[consumed..], output, produced, flags);
        consumed += used;
        produced += written;

        // 次の切れ目に着かなければ、調べるブロックはもう無い
        let boundary = match decoder.block_boundary_state() {
            Some(boundary) if status == TINFLStatus::BlockBoundary => boundary,
            _ => return Ok(()),
        };
        // 最後に読んだバイトの残りのビットは、次のブロックのもの
        header_bit = (consumed * 8) - usize::from(boundary.num_bits);
    }
}

/// `position`のビットから始まるブロックが持つ、終わりの符号の長さを返す
///
/// 符号表をブロックごとに持つのは、動的ハフマンのブロックだけである
/// ほかの種類のブロックと、途中で尽きるなどで読めない場合は`None`を返し、展開の結果に任せる
fn end_of_block_code_length(input: &[u8], position: usize) -> Option<u32> {
    let mut bits = BitReader { data: input, position };
    // 最後のブロックかどうかは使わない
    bits.read(1)?;

    // 2が動的ハフマン
    if bits.read(2)? != 2 {
        return None;
    }

    let literal_count = bits.read(5)? + 257;
    // 距離の符号の数は使わない
    bits.read(5)?;
    let length_code_count = bits.read(4)? + 4;
    let mut length_code_lengths = [0u32; 19];

    // 符号の長さを読むための符号は、決まった順に3ビットずつ並ぶ
    for &symbol in CODE_LENGTH_ORDER.iter().take(length_code_count as usize) {
        length_code_lengths[symbol] = bits.read(3)?;
    }

    let mut counts = [0u32; 8];
    let mut symbols = Vec::with_capacity(19);

    // 符号は短い順に、同じ長さなら番号の順に割り当てる
    for length in 1..8u32 {
        for (symbol, &value) in length_code_lengths.iter().enumerate() {
            // この長さの符号だけを集める
            if value == length {
                symbols.push(symbol as u32);
                counts[length as usize] += 1;
            }
        }
    }

    let mut index = 0;
    let mut previous = 0;

    // 終わりの符号を含む並びまで、リテラルと長さの符号の長さを読む
    while index <= END_OF_BLOCK {
        // 終わりの符号に届く前に並びが尽きたら、判定しない
        if index >= literal_count {
            return None;
        }

        let symbol = read_symbol(&mut bits, &counts, &symbols)?;
        // 16以上は同じ長さの繰り返しを表す
        let (length, repeat) = match symbol {
            16 => (previous, 3 + bits.read(2)?),
            17 => (0, 3 + bits.read(3)?),
            18 => (0, 11 + bits.read(7)?),
            _ => (symbol, 1),
        };
        index += repeat;
        previous = length;
    }

    Some(previous)
}

/// 正準ハフマン符号を1つ読む
fn read_symbol(bits: &mut BitReader<'_>, counts: &[u32; 8], symbols: &[u32]) -> Option<u32> {
    let mut code = 0;
    let mut first = 0;
    let mut index = 0;

    // 1ビットずつ足して、その長さの符号の範囲に入ったら決まる
    for &count in counts.iter().skip(1) {
        code |= bits.read(1)?;

        // この長さの符号の範囲に入っていれば、番号が決まる
        if let Some(offset) = code.checked_sub(first) {
            // 符号がこの長さの範囲に入れば、番号が決まる
            if offset < count {
                return symbols.get((index + offset) as usize).copied();
            }
        }

        index += count;
        first = (first + count) << 1;
        code <<= 1;
    }

    None
}

/// deflateのビット列を、下位のビットから読む
struct BitReader<'a> {
    data: &'a [u8],
    position: usize,
}

impl BitReader<'_> {
    /// `count`ビットを読む
    /// 入力が尽きたら`None`
    fn read(&mut self, count: u32) -> Option<u32> {
        let mut value = 0;

        // 先に読んだビットが下位になる
        for offset in 0..count {
            let byte = self.data.get(self.position / 8)?;
            value |= u32::from((byte >> (self.position % 8)) & 1) << offset;
            self.position += 1;
        }

        Some(value)
    }
}

/// このストリームの出力に使う配列の最大の長さを返す
fn largest_length(max_size: i64, start: usize) -> usize {
    if max_size < 0 {
        return usize::MAX;
    }

    // 上限を大きく超える出力を作らないよう、超えると分かる1バイト先までにする
    usize::try_from(max_size as u64 - start as u64).unwrap_or(usize::MAX).saturating_add(1)
}

/// `start`から始まるgzipのヘッダーを検査し、本体の始まりを返す
fn skip_gzip_header(data: &[u8], start: usize) -> Result<usize> {
    let mut position = start + GZIP_HEADER_LENGTH;
    require_length(data, position)?;

    // 先頭の2バイトと、圧縮法がdeflate（8）であることを確かめる
    if data[start..start + 3] != [0x1F, 0x8B, 0x08] {
        return Err(Error::malformed("gzipのヘッダーではない"));
    }

    let flags = data[start + 3];

    if flags & FLAG_RESERVED != 0 {
        return Err(Error::malformed("gzipのヘッダーに予約されたフラグがある"));
    }

    // 追加フィールドは、2バイトの長さのぶんだけ読み飛ばす
    if flags & FLAG_EXTRA != 0 {
        require_length(data, position + 2)?;
        position += 2 + u16::from_le_bytes([data[position], data[position + 1]]) as usize;
        require_length(data, position)?;
    }

    // ファイル名は0で終わる文字列なので読み飛ばす
    if flags & FLAG_NAME != 0 {
        position = skip_zero_terminated(data, position)?;
    }

    // コメントも同じ
    if flags & FLAG_COMMENT != 0 {
        position = skip_zero_terminated(data, position)?;
    }

    // ヘッダーのCRCは、ここまでのCRC32の下位2バイト
    if flags & FLAG_HEADER_CRC != 0 {
        require_length(data, position + 2)?;
        let mut crc = Crc::new();
        crc.update(&data[start..position]);

        if crc.sum() as u16 != u16::from_le_bytes([data[position], data[position + 1]]) {
            return Err(Error::malformed("gzipのヘッダーのCRCが合わない"));
        }

        position += 2;
    }

    Ok(position)
}

/// 0で終わる文字列を読み飛ばし、直後の位置を返す
fn skip_zero_terminated(data: &[u8], position: usize) -> Result<usize> {
    match data[position..].iter().position(|&byte| byte == 0) {
        Some(offset) => Ok(position + offset + 1),
        None => Err(Error::malformed("gzipのヘッダーが途中で終わっている")),
    }
}

/// 入力が`length`バイトに届くことを確かめる
fn require_length(data: &[u8], length: usize) -> Result<()> {
    if length > data.len() {
        return Err(truncated());
    }

    Ok(())
}

fn truncated() -> Error {
    Error::malformed("圧縮データが途中で終わっている")
}

/// 本体の直後のCRC32と展開後の長さが、出力と一致するか調べる
fn check_gzip_trailer(data: &[u8], position: usize, output: &[u8]) -> Result<()> {
    require_length(data, position + GZIP_TRAILER_LENGTH)?;
    let mut crc = Crc::new();
    crc.update(output);

    // 展開後の長さは、2の32乗で割った余りで記録される
    let trailer = &data[position..position + GZIP_TRAILER_LENGTH];

    if trailer[..4] != crc.sum().to_le_bytes() || trailer[4..] != (output.len() as u32).to_le_bytes()
    {
        return Err(Error::malformed("gzipのチェックサムか長さが合わない"));
    }

    Ok(())
}

/// `position`から次のメンバーが始まるか
fn starts_next_member(data: &[u8], position: usize) -> bool {
    data.len() - position >= GZIP_HEADER_LENGTH && data[position..position + 3] == [0x1F, 0x8B, 0x08]
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::write::DeflateEncoder;
    use flate2::Compression;

    use super::*;

    /// 偏りや繰り返しの違うデータを作る
    fn sample(length: usize, kinds: u32) -> Vec<u8> {
        let mut state = kinds;

        (0..length)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                ((state >> 16) % kinds) as u8
            })
            .collect()
    }

    #[test]
    fn 正しいストリームのブロックは壊れていると判定しない() {
        let mut dynamic_blocks = 0;

        // 文字の種類と長さと圧縮の強さを変えて、固定、動的、無圧縮のブロックを通す
        for kinds in [1, 2, 7, 40, 256] {
            // 短いものから、複数のブロックになる長さまで
            for length in [0, 1, 100, 5000, 300_000] {
                // 圧縮の強さ0では、無圧縮のブロックだけになる
                for level in [0, 1, 6, 9] {
                    let data = sample(length, kinds);
                    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::new(level));
                    // 途中で閉じて、ブロックを複数にする
                    encoder.write_all(&data[..length / 3]).unwrap();
                    encoder.flush().unwrap();
                    encoder.write_all(&data[length / 3..]).unwrap();
                    let compressed = encoder.finish().unwrap();
                    let mut output = vec![0; length];
                    check_block_headers(&compressed, false, &mut output, u64::MAX).unwrap();
                    // 最後のブロックまで同じ内容に展開できている
                    assert_eq!(data, output, "kinds={kinds} length={length} level={level}");

                    // 先頭が動的ハフマンなら、終わりの符号の長さが読める
                    if let Some(code_length) = end_of_block_code_length(&compressed, 0) {
                        assert!(code_length >= 1, "kinds={kinds} length={length} level={level}");
                        dynamic_blocks += 1;
                    }
                }
            }
        }

        assert!(dynamic_blocks > 0);
    }
}
