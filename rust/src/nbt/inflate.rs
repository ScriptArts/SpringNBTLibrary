//! gzipとzlibの展開
//!
//! NBTの読み込みとリージョンのチャンクの展開で、同じ決まりを使う
//!
//! - 途中で尽きた入力、チェックサムの不一致、壊れたヘッダー、辞書を使うzlibは`MALFORMED_DATA`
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
