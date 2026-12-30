//! 添字を64bit整数の配列へ詰めた表現
//! 公開の入口は1.16以降の**跨ぎなし**パッキング
//!
//! 1つの`i64`に入りきらない分は、その`i64`の残りビットを未使用のまま捨て、
//! 次の`i64`の最下位ビットから始める
//!
//! DataVersionが2529より前（1.13から1.15）の形式は、値が64bitの境目をまたぐ詰め方で、
//! 内部の入口からだけ使う

use crate::error::{Error, ErrorCode, Result};

/// 扱えるビット幅の上限
/// 32ビット幅の値は、C#やJavaのintに収まらない
const MAX_BITS: usize = 31;

/// 扱える要素数の上限
/// C#やJavaのintに収まる範囲にそろえる
const MAX_ENTRY_COUNT: usize = i32::MAX as usize;

/// ビット幅が扱える範囲にあるか確かめる
pub(crate) fn check_bits(bits_per_entry: usize) -> Result<()> {
    // 範囲外の幅では添字を詰められない
    if !(1..=MAX_BITS).contains(&bits_per_entry) {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            format!("ビット幅が範囲外: {bits_per_entry}"),
        ));
    }

    Ok(())
}

/// 要素数が扱える範囲にあるか確かめる
pub(crate) fn check_entry_count(entry_count: usize) -> Result<()> {
    // 上限を超える個数は、確保する前に断る
    if entry_count > MAX_ENTRY_COUNT {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            format!("要素数が範囲外: {entry_count} (0..{MAX_ENTRY_COUNT})"),
        ));
    }

    Ok(())
}

/// ゼロで埋めた配列を作る
/// 確保できない大きさは、異常終了する代わりに引数の誤りとして返す
fn zeroed(length: usize) -> Result<Vec<i64>> {
    // テストで確保の失敗を指示されていれば、確保できない長さに差し替える
    #[cfg(test)]
    let length = allocation::requested(length);
    let mut data = Vec::new();

    data.try_reserve_exact(length).map_err(|error| {
        Error::with_source(
            ErrorCode::InvalidArgument,
            format!("long {length}個の配列を確保できない"),
            error,
        )
    })?;
    data.resize(length, 0);
    Ok(data)
}

/// 大きなメモリを実際には使わずに、配列の確保の失敗を確かめるための差し替え口
#[cfg(test)]
pub(crate) mod allocation {
    use std::cell::Cell;

    thread_local! {
        /// このスレッドの確保を失敗させるか
        pub(crate) static FAILS: Cell<bool> = const { Cell::new(false) };
    }

    /// 失敗を指示されていれば、確保できない長さを返す
    pub(super) fn requested(length: usize) -> usize {
        // 指示があれば、確保できない長さを要求させる
        if FAILS.with(Cell::get) {
            return usize::MAX;
        }

        length
    }
}

/// packedな添字の並び
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitStorage {
    data: Vec<i64>,
    bits_per_entry: usize,
    entry_count: usize,
    spanning: bool,
}

impl BitStorage {
    /// 1エントリあたりのビット数
    pub fn bits_per_entry(&self) -> usize {
        self.bits_per_entry
    }

    /// エントリ数
    /// ブロックと26.4以降のバイオームなら4096、26.3までのバイオームなら64
    pub fn entry_count(&self) -> usize {
        self.entry_count
    }

    /// 1つの`i64`に入るエントリ数
    pub fn values_per_long(&self) -> usize {
        64 / self.bits_per_entry
    }

    /// すべてゼロで初期化した記憶域を作る
    ///
    /// ビット幅が1〜31の外、要素数が2147483647を超える、必要なメモリを確保できない場合は
    /// [`ErrorCode::InvalidArgument`]
    pub fn create(bits_per_entry: usize, entry_count: usize) -> Result<BitStorage> {
        Self::create_with(bits_per_entry, entry_count, false)
    }

    /// 詰め方を指定して、すべてゼロで初期化した記憶域を作る
    pub(crate) fn create_with(
        bits_per_entry: usize,
        entry_count: usize,
        spanning: bool,
    ) -> Result<BitStorage> {
        check_bits(bits_per_entry)?;
        check_entry_count(entry_count)?;
        let data = zeroed(Self::long_count_with(bits_per_entry, entry_count, spanning))?;

        Ok(BitStorage { data, bits_per_entry, entry_count, spanning })
    }

    /// 既存の`i64`配列から作る
    ///
    /// `lenient`が`true`なら、配列長が期待値と違う場合に配列長からビット幅を逆算して読む
    /// 第三者ツールが書いたデータの救済用
    /// 長さに合う幅が2つ以上あっても、どれで読んでも中身が同じなら、小さいほうの幅で読む
    ///
    /// ビット幅が1〜31の外か、要素数が2147483647を超えるなら[`ErrorCode::InvalidArgument`]、
    /// 配列長が期待値と一致しない場合と、`lenient`でも長さに合う幅が無いか幅によって中身が変わる場合は
    /// [`ErrorCode::MalformedData`]
    pub fn from_longs(
        data: Vec<i64>,
        bits_per_entry: usize,
        entry_count: usize,
        lenient: bool,
    ) -> Result<BitStorage> {
        Self::from_longs_with(data, bits_per_entry, entry_count, lenient, false)
    }

    /// 詰め方を指定して、既存の`i64`配列から作る
    pub(crate) fn from_longs_with(
        data: Vec<i64>,
        bits_per_entry: usize,
        entry_count: usize,
        lenient: bool,
        spanning: bool,
    ) -> Result<BitStorage> {
        check_bits(bits_per_entry)?;
        check_entry_count(entry_count)?;
        let expected = Self::long_count_with(bits_per_entry, entry_count, spanning);

        if data.len() == expected {
            return Ok(BitStorage { data, bits_per_entry, entry_count, spanning });
        }

        if !lenient {
            return Err(Error::new(
                ErrorCode::MalformedData,
                format!(
                    "bits={bits_per_entry} なら data は {expected} long のはずだが {} long",
                    data.len()
                ),
            ));
        }

        // 配列長からビット幅を逆算する
        let mut found: Vec<BitStorage> = Self::widths_for_length(data.len(), entry_count, spanning)
            .into_iter()
            .map(|width| BitStorage {
                data: data.clone(),
                bits_per_entry: width,
                entry_count,
                spanning,
            })
            .collect();

        // 幅によって中身が変わると値を取り違えうるので、読まない
        if !same_content(&found) {
            return Err(Error::new(
                ErrorCode::MalformedData,
                format!(
                    "dataの長さ{}に合うビット幅が無いか、幅によって中身が変わる（候補{}個、エントリ数{entry_count}）",
                    data.len(),
                    found.len()
                ),
            ));
        }

        Ok(found.swap_remove(0))
    }

    /// `i64`の個数が`length`になるビット幅を小さい順に返す
    pub(crate) fn widths_for_length(length: usize, entry_count: usize, spanning: bool) -> Vec<usize> {
        (1..=MAX_BITS)
            .filter(|&bits| Self::long_count_with(bits, entry_count, spanning) == length)
            .collect()
    }

    /// 必要な`i64`の個数を求める
    ///
    /// ビット幅が1〜31の外か、要素数が2147483647を超えるなら[`ErrorCode::InvalidArgument`]
    pub fn long_count(bits_per_entry: usize, entry_count: usize) -> Result<usize> {
        check_bits(bits_per_entry)?;
        check_entry_count(entry_count)?;
        Ok(Self::long_count_with(bits_per_entry, entry_count, false))
    }

    /// 詰め方を指定して、必要な`i64`の個数を求める
    pub(crate) fn long_count_with(bits_per_entry: usize, entry_count: usize, spanning: bool) -> usize {
        // またぐ詰め方なら、全ビットを隙間なく並べた長さになる
        if spanning {
            return (entry_count * bits_per_entry).div_ceil(64);
        }

        let values_per_long = 64 / bits_per_entry;
        entry_count.div_ceil(values_per_long)
    }

    /// 添字の値を取り出す
    pub fn get(&self, index: usize) -> Result<u32> {
        self.check_index(index)?;

        let mask = (1u64 << self.bits_per_entry) - 1;

        // またぐ詰め方なら、隣の64bit値へ続く分を上位ビットとして足す
        if self.spanning {
            let bit_index = index * self.bits_per_entry;
            let span_long_index = bit_index >> 6;
            let span_offset = bit_index & 63;
            let mut span_value = (self.data[span_long_index] as u64) >> span_offset;

            // 次の64bit値へ続く場合は、続き分を左へずらして重ねる
            if span_offset + self.bits_per_entry > 64 {
                span_value |= (self.data[span_long_index + 1] as u64) << (64 - span_offset);
            }

            return Ok((span_value & mask) as u32);
        }

        let per_long = self.values_per_long();
        let long_index = index / per_long;
        let bit_offset = (index % per_long) * self.bits_per_entry;

        // 符号付きのままシフトすると上位ビットが伸びるので、符号なしへ直してから動かす
        let unsigned = self.data[long_index] as u64;
        Ok(((unsigned >> bit_offset) & mask) as u32)
    }

    /// 添字の値を書き換える
    pub fn set(&mut self, index: usize, value: u32) -> Result<()> {
        self.check_index(index)?;
        let limit = 1u64 << self.bits_per_entry;

        if value as u64 >= limit {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!("値がビット幅に収まらない: {value} (0..{})", limit - 1),
            ));
        }

        // またぐ詰め方なら、隣の64bit値へ続く分も書き込む
        if self.spanning {
            let bit_index = index * self.bits_per_entry;
            let span_long_index = bit_index >> 6;
            let span_offset = bit_index & 63;
            let span_mask = limit - 1;

            let low = self.data[span_long_index] as u64;
            let low_updated = (low & !(span_mask << span_offset)) | ((value as u64) << span_offset);
            self.data[span_long_index] = low_updated as i64;

            // 次の64bit値へ続く場合は、続き分の下位ビットを書き換える
            if span_offset + self.bits_per_entry > 64 {
                let shift = 64 - span_offset;
                let high = self.data[span_long_index + 1] as u64;
                let high_updated = (high & !(span_mask >> shift)) | ((value as u64) >> shift);
                self.data[span_long_index + 1] = high_updated as i64;
            }

            return Ok(());
        }

        let per_long = self.values_per_long();
        let long_index = index / per_long;
        let bit_offset = (index % per_long) * self.bits_per_entry;
        let mask = ((1u64 << self.bits_per_entry) - 1) << bit_offset;

        let current = self.data[long_index] as u64;
        let updated = (current & !mask) | (((value as u64) << bit_offset) & mask);
        self.data[long_index] = updated as i64;
        Ok(())
    }

    /// packedな配列を返す
    pub fn as_longs(&self) -> &[i64] {
        &self.data
    }

    /// packedな配列を複製して返す
    pub fn to_longs(&self) -> Vec<i64> {
        self.data.clone()
    }

    /// packedな配列を取り出す
    pub fn into_longs(self) -> Vec<i64> {
        self.data
    }

    /// 別のビット幅へ詰め直した新しい記憶域を返す
    pub fn resize(&self, new_bits_per_entry: usize) -> Result<BitStorage> {
        let mut result = BitStorage::create_with(new_bits_per_entry, self.entry_count, self.spanning)?;

        // 全エントリを読み直して新しい幅で詰める
        for index in 0..self.entry_count {
            result.set(index, self.get(index)?)?;
        }

        Ok(result)
    }

    fn check_index(&self, index: usize) -> Result<()> {
        if index >= self.entry_count {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!("添字が範囲外: {index} (エントリ数{})", self.entry_count),
            ));
        }

        Ok(())
    }
}

/// 記憶域が1つ以上あり、どれを読んでもすべての添字が同じ値になるか
pub(crate) fn same_content(storages: &[BitStorage]) -> bool {
    // 記憶域が1つも無ければ偽にする
    let Some((first, others)) = storages.split_first() else {
        return false;
    };

    // 2つ目からを、1つ目と比べる
    others.iter().all(|other| {
        (0..first.entry_count).all(|index| other.get(index).ok() == first.get(index).ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 確保できない長さの配列はinvalid_argument() {
        // 容量の上限を超える長さは、メモリを確保する前に失敗する
        let code = zeroed(usize::MAX).err().map(|error| error.code());
        assert_eq!(Some(ErrorCode::InvalidArgument), code);
    }

    #[test]
    fn またぐ詰め方で_long数が合う() {
        assert_eq!(320, BitStorage::long_count_with(5, 4096, true));
        assert_eq!(256, BitStorage::long_count_with(4, 4096, true));
    }

    #[test]
    fn またぐ詰め方では値が64bitの境目をまたいで並ぶ() {
        let mut storage = BitStorage::create_with(5, 4096, true).unwrap();

        // 添字12はビット60から64までなので、data[0]の上位4bitとdata[1]の最下位bitに分かれる
        storage.set(12, 0b10111).unwrap();
        let longs = storage.as_longs();

        assert_eq!(0b0111u64, ((longs[0] as u64) >> 60) & 0b1111);
        assert_eq!(1i64, longs[1] & 1);
        assert_eq!(0b10111, storage.get(12).unwrap());
    }

    #[test]
    fn またぐ詰め方で境目の値を上書きしても隣が壊れない() {
        let mut storage = BitStorage::create_with(5, 4096, true).unwrap();
        storage.set(11, 0b11111).unwrap();
        storage.set(13, 0b11111).unwrap();

        // 添字12は境目をまたぐので、書き込みのたびに両隣が保たれるか確かめる
        for value in [0b11111, 0b00000, 0b10101] {
            storage.set(12, value).unwrap();
            assert_eq!(value, storage.get(12).unwrap());
            assert_eq!(0b11111, storage.get(11).unwrap());
            assert_eq!(0b11111, storage.get(13).unwrap());
        }
    }

    #[test]
    fn またぐ詰め方で最後のlongの末尾まで読み書きできる() {
        let mut storage = BitStorage::create_with(5, 4096, true).unwrap();
        storage.set(4094, 0b10101).unwrap();
        storage.set(4095, 0b11011).unwrap();

        // 添字4095はビット20475から20479で、最後のlongのビット59から63に収まる
        assert_eq!(0b10101, storage.get(4094).unwrap());
        assert_eq!(0b11011, storage.get(4095).unwrap());
        assert_eq!(0b11011u64, (storage.as_longs()[319] as u64) >> 59);
    }
}
