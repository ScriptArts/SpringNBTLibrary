//! SpringNBTLibraryは、Minecraft Java版のNBT / Anvilワールドデータを読み書きするライブラリ
//!
//! 対象は1.13以降のワールド形式 (DataVersion 1519以降)

#![forbid(unsafe_code)]
#![warn(missing_docs)]

/// このライブラリが扱えるワールド形式の下限となるDataVersion (1.13)
///
/// 1.13でブロックの持ち方が数値のIDからパレットへ変わった
/// 1519は1.13の正式版のDataVersion
/// これ以降のチャンクは、読んだときの形式のまま読み書きできる
/// 1.16（DataVersion 2529）でビット詰めが値を64bitの境目でまたがない形に変わり、
/// 1.18（DataVersion 2844）でチャンクの本体が`Level`の外へ出て、
/// 26.3（DataVersion 5006）でパレットの要素の形が変わり、
/// 26.4（DataVersion 5116）でバイオームが1ブロックごとになったが、どの形式も扱う
///
/// これより古いチャンクと、DataVersionの無いチャンク（1.9より前）は形式が違う
/// そうしたチャンクは、読み込み時は既定で警告を出し、書き戻しは既定で`UNSUPPORTED_DATA_VERSION`にする
pub const MIN_SUPPORTED_DATA_VERSION: i32 = 1519;

/// 動作を確かめたMinecraft Java版のDataVersion (26.4.1)
pub const TARGET_DATA_VERSION: i32 = 5141;

pub mod anvil;
pub mod error;
pub mod nbt;
pub mod world;
