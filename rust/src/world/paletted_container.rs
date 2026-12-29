//! パレットとビットストレージの組
//! セクション内のブロック状態やバイオームを格納する
//!
//! パレットの要素は**生の[`NbtTag`]のまま**持つ
//! こうすると、触っていないブロックについてはMinecraftが書き出したときの
//! プロパティの並び順まで含めてそのまま書き戻せる
//!
//! 26.3からは、ブロックのパレットに文字列とCompoundが混ざる
//! Minecraftはこうした異種リストをCompoundのリストとして保存し、Compoundでない要素を`{"": <値>}`で包む
//! 読むときにこの包みを外して持ち、書くときに要素の型を見て包み直す

use crate::error::{Error, ErrorCode, Result};
use crate::nbt::tag::{NbtCompound, NbtList, NbtTag, TagType};

use super::bit_storage::{check_bits, check_entry_count, same_content, BitStorage};

/// `count`個の値を表すのに必要な最小ビット数
/// 1なら0
pub fn ceil_log2(count: usize) -> usize {
    // 1以下はビットが要らない
    if count <= 1 {
        return 0;
    }

    // count - 1を表すのに必要なビット数が、切り上げた対数になる
    // シフトで数えると、大きい値で桁があふれる
    (usize::BITS - (count - 1).leading_zeros()) as usize
}

/// 異種リストの要素を包むCompoundか
/// 空のキー1つだけを持つものがそれに当たる（MinecraftのListTagと同じ判定）
fn is_list_wrapper(tag: &NbtTag) -> bool {
    match tag {
        NbtTag::Compound(compound) => compound.len() == 1 && compound.contains_key(""),
        _ => false,
    }
}

/// 異種リストの包みを外す
/// 包みでなければそのまま返す
pub(crate) fn unwrap_list_element(tag: &NbtTag) -> &NbtTag {
    // 包みなら中身を取り出す
    if let NbtTag::Compound(compound) = tag {
        // 空のキー1つだけなら包みとみなす
        if compound.len() == 1 {
            if let Ok(inner) = compound.get("") {
                return inner;
            }
        }
    }

    tag
}

/// 長さの合わないdataを読み、本来の幅へ詰め直した記憶域を返す
///
/// 長さに合う幅のうち、パレットの長さを表せて、すべての添字がパレットに収まるものを探す
/// そのような幅が2つ以上あっても、どれで読んでも中身が同じなら読む
///
/// そのような幅が無いか、幅によって中身が変わる場合は[`ErrorCode::MalformedData`]を返す
fn recover_storage(
    data: Vec<i64>,
    bits: usize,
    entry_count: usize,
    spanning: bool,
    palette_length: usize,
) -> Result<BitStorage> {
    let mut found: Vec<BitStorage> = Vec::new();

    // 長さに合う幅を順に試す
    for candidate in BitStorage::widths_for_length(data.len(), entry_count, spanning) {
        // パレットの添字を表しきれない幅は対象外
        if (1u64 << candidate) < palette_length as u64 {
            continue;
        }

        let storage =
            BitStorage::from_longs_with(data.clone(), candidate, entry_count, false, spanning)?;
        let mut fits = true;

        // すべての添字がパレットに収まる幅だけを残す
        for index in 0..entry_count {
            // パレットの外を指す添字があれば、この幅ではない
            if storage.get(index)? as usize >= palette_length {
                fits = false;
                break;
            }
        }

        // 条件を満たす幅を候補に残す
        if fits {
            found.push(storage);
        }
    }

    // 幅によって中身が変わると値を取り違えうるので、読まない
    if !same_content(&found) {
        return Err(Error::new(
            ErrorCode::MalformedData,
            format!(
                "dataの長さ{}に合うビット幅が無いか、幅によって中身が変わる（候補{}個、パレット{palette_length}要素）",
                data.len(),
                found.len()
            ),
        ));
    }

    found[0].resize(bits)
}

/// パレットの要素をリストへ詰める
///
/// 要素の型がすべて同じならその型のリストにする
/// 1つでも違えば、Minecraftと同じくCompoundのリストにして、Compoundでない要素と包みに見える要素を包む
fn palette_to_list(entries: &[NbtTag]) -> Result<NbtList> {
    let mut element_type = entries[0].tag_type();

    // 先頭と型の違う要素があるか調べる
    for entry in entries {
        // 1つでも違えば、異種リストとしてCompoundのリストにする
        if entry.tag_type() != element_type {
            element_type = TagType::Compound;
            break;
        }
    }

    let mut result = NbtList::with_element_type(element_type);

    // 要素を順にリストへ入れる
    for entry in entries {
        let is_plain_compound = matches!(entry, NbtTag::Compound(_)) && !is_list_wrapper(entry);

        // Compoundのリストでは、Compoundでない要素と包みに見える要素を包む
        if element_type == TagType::Compound && !is_plain_compound {
            let mut wrapper = NbtCompound::new();
            wrapper.set("", entry.clone());
            result.push(NbtTag::Compound(wrapper))?;
        } else {
            result.push(entry.clone())?;
        }
    }

    Ok(result)
}

/// パレット付きのコンテナ
#[derive(Debug, Clone)]
pub struct PalettedContainer {
    palette: Vec<NbtTag>,
    entry_count: usize,
    min_bits: usize,
    storage: Option<BitStorage>,
    spanning: bool,
    always_has_data: bool,
    /// `set` / `fill` / `compact`で中身が変わったか
    modified: bool,
}

impl PalettedContainer {
    /// エントリ数
    /// ブロックと26.4以降のバイオームなら4096、26.3までのバイオームなら64
    pub fn entry_count(&self) -> usize {
        self.entry_count
    }

    /// ビット幅の下限
    /// ブロックなら4、バイオームなら1
    pub fn min_bits(&self) -> usize {
        self.min_bits
    }

    /// パレット
    pub fn palette(&self) -> &[NbtTag] {
        &self.palette
    }

    /// 現在のビット幅
    /// パレットが1要素なら0（記憶域を持たない）
    pub fn bits_per_entry(&self) -> usize {
        match &self.storage {
            Some(storage) => storage.bits_per_entry(),
            None => 0,
        }
    }

    /// 単一の値で埋めたコンテナを作る
    ///
    /// エラーを返せないので、要素数が2147483647を超えるコンテナは
    /// [`PalettedContainer::get`]と[`PalettedContainer::set`]で[`ErrorCode::InvalidArgument`]になる
    pub fn filled(value: NbtTag, entry_count: usize, min_bits: usize) -> PalettedContainer {
        PalettedContainer {
            palette: vec![value],
            entry_count,
            min_bits,
            storage: None,
            spanning: false,
            always_has_data: false,
            modified: false,
        }
    }

    /// `set` / `fill` / `compact`で中身が変わったか
    pub(crate) fn is_modified(&self) -> bool {
        self.modified
    }

    /// 変更の印を下ろす
    pub(crate) fn clear_modified(&mut self) {
        self.modified = false;
    }

    /// NBTから読み込む
    ///
    /// `min_bits`が1〜31の外か、`entry_count`が2147483647を超えるなら[`ErrorCode::InvalidArgument`]、
    /// パレットが空、dataの長さが合わない、添字がパレット範囲外のいずれかなら[`ErrorCode::MalformedData`]を返す
    pub fn from_nbt(
        nbt: &NbtCompound,
        entry_count: usize,
        min_bits: usize,
        lenient_bit_storage: bool,
    ) -> Result<PalettedContainer> {
        check_bits(min_bits)?;
        check_entry_count(entry_count)?;
        let palette_tag = match nbt.opt_list("palette")? {
            Some(list) if !list.is_empty() => list,
            _ => {
                return Err(Error::new(ErrorCode::MalformedData, "palette が無いか空"));
            }
        };

        // パレットの要素は生のNbtTagのまま持つ
        // 並び順まで元どおりに書き戻すため
        // 異種リストの包みだけは外しておき、書くときに包み直す
        let palette: Vec<NbtTag> = palette_tag.iter().map(|entry| unwrap_list_element(entry).clone()).collect();

        let data = nbt.opt_long_array("data")?.map(|values| values.to_vec());

        Self::from_parts(palette, data, entry_count, min_bits, false, false, lenient_bit_storage)
    }

    /// パレットとdataから作る
    /// 1.13から1.15までの詰め方や、dataが必ず書かれる形式を読むための入口
    ///
    /// `palette`は異種リストの包みを外したものを渡す
    pub(crate) fn from_parts(
        palette: Vec<NbtTag>,
        data: Option<Vec<i64>>,
        entry_count: usize,
        min_bits: usize,
        spanning: bool,
        always_has_data: bool,
        lenient_bit_storage: bool,
    ) -> Result<PalettedContainer> {
        if palette.is_empty() {
            return Err(Error::new(ErrorCode::MalformedData, "palette が無いか空"));
        }

        let data = match data {
            Some(values) => values,
            None => {
                // dataが必ず書かれる形式で無いなら、壊れたデータとして扱う
                // 書き戻しで元に無いdataを作ってしまわないため
                if always_has_data {
                    return Err(Error::new(
                        ErrorCode::MalformedData,
                        "dataが必ず書かれる形式なのにdataが無い",
                    ));
                }

                // パレットが1要素ならdataは無くてよい
                if palette.len() != 1 {
                    return Err(Error::new(
                        ErrorCode::MalformedData,
                        format!("palette が {} 要素なのに data が無い", palette.len()),
                    ));
                }

                return Ok(PalettedContainer {
                    palette,
                    entry_count,
                    min_bits,
                    storage: None,
                    spanning,
                    always_has_data,
                    modified: false,
                });
            }
        };

        let bits = min_bits.max(ceil_log2(palette.len()));

        // 寛容モードで長さが合わなければ、幅を逆算して本来の幅へ詰め直す
        if lenient_bit_storage
            && data.len() != BitStorage::long_count_with(bits, entry_count, spanning)
        {
            let storage = recover_storage(data, bits, entry_count, spanning, palette.len())?;
            return Ok(PalettedContainer {
                palette,
                entry_count,
                min_bits,
                storage: Some(storage),
                spanning,
                always_has_data,
                modified: false,
            });
        }

        let storage = BitStorage::from_longs_with(data, bits, entry_count, false, spanning)?;

        // 取り出した添字がパレットの範囲に収まっているか確かめる
        // エラーを出さずに0番目で代替すると、おかしくなったデータをそうと分からない形で書き戻してしまう
        for index in 0..entry_count {
            let value = storage.get(index)? as usize;

            if value >= palette.len() {
                return Err(Error::new(
                    ErrorCode::MalformedData,
                    format!(
                        "添字 {index} の値 {value} がパレット（{} 要素）の範囲外",
                        palette.len()
                    ),
                ));
            }
        }

        Ok(PalettedContainer {
            palette,
            entry_count,
            min_bits,
            storage: Some(storage),
            spanning,
            always_has_data,
            modified: false,
        })
    }

    /// パレットとdataに分けて返す
    /// パレットの要素は異種リストの包みを掛けないまま返す
    /// dataは、パレットが1要素なら（`always_has_data`でない限り）`None`
    pub(crate) fn to_parts(&self) -> Result<(Vec<NbtTag>, Option<Vec<i64>>)> {
        let entries = self.palette.clone();

        // パレットが2要素以上なら、記憶域をそのまま返す
        if let Some(storage) = &self.storage {
            if self.palette.len() > 1 {
                return Ok((entries, Some(storage.to_longs())));
            }
        }

        // 1要素でもdataを書く形式なら、記憶域が無くてもゼロで埋めた配列を作る
        if self.always_has_data {
            let bits = self.min_bits.max(ceil_log2(self.palette.len()));
            let zeroed = BitStorage::create_with(bits, self.entry_count, self.spanning)?;
            return Ok((entries, Some(zeroed.into_longs())));
        }

        Ok((entries, None))
    }

    /// NBTへ変換する
    pub fn to_nbt(&self) -> Result<NbtCompound> {
        let mut result = NbtCompound::new();

        // パレットの要素は読んだときのまま書き出す
        // 型が混ざっていれば、Minecraftと同じく包んでCompoundのリストにする
        let palette_tag = palette_to_list(&self.palette)?;

        // パレットが1要素ならdataは書かない
        // Minecraftと同じ振る舞い
        if let Some(storage) = &self.storage {
            // パレットが1要素ならdataは書かない
            if self.palette.len() > 1 {
                result.set("data", NbtTag::LongArray(storage.as_longs().to_vec()));
            }
        }

        result.set("palette", NbtTag::List(palette_tag));
        Ok(result)
    }

    /// 添字の値を取り出す
    pub fn get(&self, index: usize) -> Result<&NbtTag> {
        self.check_index(index)?;

        // 記憶域が無いということは、全エントリがパレットの0番目
        match &self.storage {
            None => Ok(&self.palette[0]),
            Some(storage) => Ok(&self.palette[storage.get(index)? as usize]),
        }
    }

    /// 添字の値を書き換える
    /// パレットに無ければ追加する
    ///
    /// ビット幅の下限が1〜31の外のコンテナと、記憶域のメモリを確保できない場合は
    /// [`ErrorCode::InvalidArgument`]を返し、何も変えない
    pub fn set(&mut self, index: usize, value: NbtTag) -> Result<()> {
        // filledはResultを返せないので、下限の誤りは書き込むときに知らせる
        check_bits(self.min_bits)?;
        self.check_index(index)?;
        let previous_length = self.palette.len();
        let palette_index = self.index_of_or_add(value);

        // 記憶域が無く、書き込む値も0番目なら何もしなくてよい
        if self.storage.is_none() && palette_index == 0 {
            return Ok(());
        }

        // 記憶域を用意できなければ、足したパレットの要素を取り除いて呼ぶ前の状態に戻す
        if let Err(error) = self.ensure_storage() {
            self.palette.truncate(previous_length);
            return Err(error);
        }

        // 指す添字が変わらなければ、中身は変わらない
        if let Some(storage) = &mut self.storage {
            // 同じ添字なら書き換えない
            if storage.get(index)? != palette_index as u32 {
                storage.set(index, palette_index as u32)?;
                self.modified = true;
            }
        }

        Ok(())
    }

    /// 全エントリを1つの値で埋める
    /// パレットもその1要素だけにする
    pub fn fill(&mut self, value: NbtTag) {
        // パレットがその値1つだけなら、中身は変わらない
        if self.palette.len() != 1 || self.palette[0] != value {
            self.modified = true;
        }

        self.palette.clear();
        self.palette.push(value);
        self.storage = None;
    }

    /// どのエントリからも参照されていないパレット要素を取り除き、添字を振り直す
    ///
    /// 大量の`set`を行う用途で遅くならないよう、明示的に呼んだときだけ実行する
    pub fn compact(&mut self) -> Result<()> {
        let storage = match &self.storage {
            Some(storage) => storage.clone(),
            None => return Ok(()),
        };

        let mut used_entries = vec![false; self.palette.len()];

        // どのパレット要素が実際に使われているかを数える
        for index in 0..self.entry_count {
            used_entries[storage.get(index)? as usize] = true;
        }

        let mut compacted: Vec<NbtTag> = Vec::new();
        let mut remap = vec![0usize; self.palette.len()];

        // 使われている要素だけを詰め直し、新しい添字を割り当てる
        for old in 0..self.palette.len() {
            if !used_entries[old] {
                continue;
            }

            remap[old] = compacted.len();
            compacted.push(self.palette[old].clone());
        }

        if compacted.len() == self.palette.len() {
            return Ok(());
        }

        let new_bits = self.min_bits.max(ceil_log2(compacted.len()));
        let mut rebuilt = BitStorage::create_with(new_bits, self.entry_count, self.spanning)?;

        // 新しい添字へ置き換えながら詰め直す
        for index in 0..self.entry_count {
            rebuilt.set(index, remap[storage.get(index)? as usize] as u32)?;
        }

        let single = compacted.len() == 1;
        self.palette = compacted;
        self.modified = true;

        if single {
            // 1要素になったら記憶域を捨てる
            self.storage = None;
        } else {
            self.storage = Some(rebuilt);
        }

        Ok(())
    }

    /// パレット内の位置を返す
    /// 無ければ末尾へ追加する
    fn index_of_or_add(&mut self, value: NbtTag) -> usize {
        // パレットは高々4096要素なので線形探索で足りる
        for index in 0..self.palette.len() {
            if self.palette[index] == value {
                return index;
            }
        }

        self.palette.push(value);
        self.palette.len() - 1
    }

    /// 現在のパレット長に合うビット幅の記憶域を用意する
    fn ensure_storage(&mut self) -> Result<()> {
        let required = self.min_bits.max(ceil_log2(self.palette.len()));

        match &self.storage {
            None => {
                // これまで単一値だったので、全エントリが0番目のまま始まる
                self.storage = Some(BitStorage::create_with(required, self.entry_count, self.spanning)?);
                Ok(())
            }
            Some(storage) => {
                if storage.bits_per_entry() >= required {
                    return Ok(());
                }

                // パレットが増えてビット幅が足りなくなったら、全体を詰め直す
                self.storage = Some(storage.resize(required)?);
                Ok(())
            }
        }
    }

    fn check_index(&self, index: usize) -> Result<()> {
        // filledで作ったコンテナは、要素数をここで確かめる
        check_entry_count(self.entry_count)?;

        if index >= self.entry_count {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!("添字が範囲外: {index} (エントリ数{})", self.entry_count),
            ));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nbt::tag::NbtString;
    use crate::world::bit_storage::allocation;

    fn block_entry(name: &str) -> NbtTag {
        NbtTag::String(NbtString::new(name))
    }

    #[test]
    fn またぐ詰め方のコンテナは17種類目でビット幅が5になる() {
        let palette: Vec<NbtTag> =
            (0..16).map(|index| block_entry(&format!("minecraft:block_{index}"))).collect();
        let mut container =
            PalettedContainer::from_parts(palette, Some(vec![0; 256]), 4096, 4, true, false, false)
                .unwrap();
        assert_eq!(4, container.bits_per_entry());

        // 全エントリに位置由来の値を書いてから、17種類目を1つ足す
        for index in 0..4096 {
            container.set(index, block_entry(&format!("minecraft:block_{}", index % 16))).unwrap();
        }

        container.set(7, block_entry("minecraft:block_16")).unwrap();
        assert_eq!(5, container.bits_per_entry());
        assert_eq!(320, container.to_parts().unwrap().1.unwrap().len());

        // 位置7以外は元の値のまま読めることを確かめる
        for index in 0..4096 {
            let mut expected = format!("minecraft:block_{}", index % 16);
            // 7番だけが17種類目に置き換わっている
            if index == 7 {
                expected = "minecraft:block_16".to_string();
            }

            assert_eq!(&block_entry(&expected), container.get(index).unwrap());
        }
    }

    #[test]
    fn dataが必ず書かれる形式なら_1要素のパレットでもビット幅4のdataを返す() {
        // またがない詰め方とまたぐ詰め方の両方で、長さは256になる
        for spanning in [false, true] {
            let container = PalettedContainer::from_parts(
                vec![block_entry("minecraft:air")],
                Some(vec![0; 256]),
                4096,
                4,
                spanning,
                true,
                false,
            )
            .unwrap();

            let (palette, data) = container.to_parts().unwrap();
            assert_eq!(1, palette.len());
            assert_eq!(Some(vec![0; 256]), data);
        }
    }

    #[test]
    fn dataが必ず書かれる形式でdataが無ければmalformed_data() {
        // またがない詰め方とまたぐ詰め方の両方で弾く
        for spanning in [false, true] {
            let result = PalettedContainer::from_parts(
                vec![block_entry("minecraft:air")],
                None,
                4096,
                4,
                spanning,
                true,
                false,
            );

            match result {
                Err(error) => assert_eq!(ErrorCode::MalformedData, error.code()),
                Ok(_) => panic!("dataが無いのに読めてしまった"),
            }
        }
    }

    #[test]
    fn 記憶域を確保できないsetはパレットを変えない() {
        // 記憶域を新しく作る場合と、ビット幅を広げて詰め直す場合
        let filled = PalettedContainer::filled(block_entry("minecraft:block_0"), 4096, 4);
        let palette: Vec<NbtTag> =
            (0..16).map(|index| block_entry(&format!("minecraft:block_{index}"))).collect();
        let grown =
            PalettedContainer::from_parts(palette, Some(vec![0; 256]), 4096, 4, false, false, false)
                .unwrap();

        // それぞれのコンテナで、確保に失敗した書き込みが何も変えないことを確かめる
        for mut container in [filled, grown] {
            let before = container.palette().to_vec();
            let bits = container.bits_per_entry();

            allocation::FAILS.with(|fails| fails.set(true));
            let result = container.set(0, block_entry("minecraft:stone"));
            allocation::FAILS.with(|fails| fails.set(false));

            assert_eq!(ErrorCode::InvalidArgument, result.unwrap_err().code());
            assert_eq!(before, container.palette());
            assert_eq!(bits, container.bits_per_entry());
            assert!(!container.is_modified());
            assert_eq!(&block_entry("minecraft:block_0"), container.get(0).unwrap());

            // 確保できるようになれば、同じ書き込みは成功する
            container.set(0, block_entry("minecraft:stone")).unwrap();
            assert_eq!(before.len() + 1, container.palette().len());
            assert_eq!(&block_entry("minecraft:stone"), container.get(0).unwrap());
        }
    }
}
