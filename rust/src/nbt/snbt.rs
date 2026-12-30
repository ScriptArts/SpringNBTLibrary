//! SNBT (Stringified NBT)のパースと出力
//!
//! 対応範囲は「バイナリNBTへ損失なく写せる部分集合」
//! 1.21.5以降の異種リスト（`[1, "a"]`）は受理しない

use crate::error::{Error, ErrorCode, Result};
use crate::nbt::canonical;
use crate::nbt::mutf8;
use crate::nbt::tag::{NbtCompound, NbtList, NbtString, NbtTag, TagType};

const INDENT_UNIT: &str = "    ";

/// ネストの深さの上限
/// バイナリの読み込みの既定値と同じ
const MAX_DEPTH: u32 = 512;

/// 標準の小数の解析へそのまま渡す指数の絶対値の上限
/// 指数が大きすぎると、標準の解析は指数の下の桁を読み捨てる
const MAX_NATIVE_EXPONENT: i64 = 1000;

/// SNBTと`BlockState::parse`で空白とみなす文字か
///
/// `char::is_whitespace`は他の言語と集合が違うため、表を持つ
pub(crate) fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{D}'
            | '\u{1C}'..='\u{20}'
            | '\u{1680}'
            | '\u{2000}'..='\u{2006}'
            | '\u{2008}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{205F}'
            | '\u{3000}'
    )
}

/// SNBT文字列をタグへ変換する
///
/// 構文が不正なら`MalformedData`、ネストが512段を超えると`LimitExceeded`、
/// MUTF-8で65535バイトを超える文字列があると`InvalidArgument`
pub fn parse(text: &str) -> Result<NbtTag> {
    Parser::new(text).parse_whole()
}

/// SNBT文字列をCompoundへ変換する
pub fn parse_compound(text: &str) -> Result<NbtCompound> {
    match parse(text)? {
        NbtTag::Compound(compound) => Ok(compound),
        other => Err(Error::new(
            ErrorCode::UnexpectedTagType,
            format!("ルートが compound でない: {}", other.tag_type().as_str()),
        )),
    }
}

/// タグを1行のSNBTへ変換する
///
/// ネストが512段を超えると`LimitExceeded`
pub fn write(tag: &NbtTag) -> Result<String> {
    write_from_root(tag, -1)
}

/// タグを整形したSNBTへ変換する
/// インデントは空白4個
///
/// ネストが512段を超えると`LimitExceeded`
pub fn write_pretty(tag: &NbtTag) -> Result<String> {
    write_from_root(tag, 0)
}

// ---------------------------------------------------------------------------
// パーサ
// ---------------------------------------------------------------------------

struct Parser {
    chars: Vec<char>,
    position: usize,
    /// 入れ子になっているbool() / uuid()の数
    function_depth: u32,
}

/// 読んでいる途中の入れ子
///
/// Rustはdebugビルドやスタックの小さいスレッドで再帰するとスタックが尽きるため、入れ子は再帰せず、この積み重ねで読む
enum Open {
    /// Compoundと、値を待っているキー
    Compound(NbtCompound, String),
    List(NbtList),
    /// bool()かuuid()の名前
    Function(String),
}

/// 入れ子を1段進めた結果
enum Step {
    /// 値が出来上がった
    Done(NbtTag),
    /// 子の値を待っている
    Wait(Open),
}

impl Parser {
    fn new(text: &str) -> Parser {
        Parser { chars: text.chars().collect(), position: 0, function_depth: 0 }
    }

    fn parse_whole(&mut self) -> Result<NbtTag> {
        let value = self.parse_value(1, 32)?;
        self.skip_whitespace();

        // 値の後に余分な文字が残っていたら、書き手の意図と違う解釈をしている
        if self.position < self.chars.len() {
            return Err(self.malformed(format!(
                "値の後に余分な文字がある: '{}'",
                self.chars[self.position]
            )));
        }

        Ok(value)
    }

    /// 値を1つ読む
    /// 深さはバイナリの読み込みと同じく、ルートを1段目として数える
    ///
    /// 接尾辞の無い整数は、この値そのものなら`integer_bits`の幅で、入れ子の中ならIntで読む
    fn parse_value(&mut self, depth: u32, integer_bits: u32) -> Result<NbtTag> {
        let mut stack: Vec<Open> = Vec::new();
        // stackの中のCompoundとListの数
        // 関数は値の深さに数えない
        let mut containers = 0;

        // 値を1つ読むたびに、親の入れ子へ入れる
        loop {
            let mut bits = 32;

            if stack.is_empty() {
                bits = integer_bits;
            }

            let mut value = match self.start_value(depth + containers, bits)? {
                Step::Done(value) => value,
                Step::Wait(open) => {
                    // 関数は値の深さに数えない
                    if !matches!(open, Open::Function(_)) {
                        containers += 1;
                    }

                    stack.push(open);
                    continue;
                }
            };

            // 読み終えた値を親へ入れ、親が閉じたらさらにその親へ入れる
            loop {
                let Some(open) = stack.pop() else {
                    return Ok(value);
                };
                let is_container = !matches!(open, Open::Function(_));

                match self.add_child(open, value)? {
                    Step::Wait(open) => {
                        stack.push(open);
                        break;
                    }
                    Step::Done(closed) => {
                        value = closed;

                        // 閉じたのがCompoundかListなら、深さを1段戻す
                        if is_container {
                            containers -= 1;
                        }
                    }
                }
            }
        }
    }

    /// 値の先頭を読む
    /// 入れ子が始まる場合は、子を待つ状態を返す
    fn start_value(&mut self, depth: u32, integer_bits: u32) -> Result<Step> {
        self.skip_whitespace();
        check_depth(depth)?;

        if self.position >= self.chars.len() {
            return Err(self.malformed("値が来るべき位置で入力が尽きた".to_string()));
        }

        let c = self.chars[self.position];

        // Compoundは最初のキーまで読み進める
        if c == '{' {
            self.expect('{')?;
            return self.next_compound_entry(NbtCompound::new());
        }

        if c == '[' {
            return self.start_list_or_array(depth);
        }

        // 引用符で始まるなら文字列
        if c == '"' || c == '\'' {
            let text = self.parse_quoted_string()?;
            check_string_length(&text)?;
            return Ok(Step::Done(NbtTag::String(NbtString::from_utf16(text))));
        }

        self.start_unquoted(integer_bits)
    }

    /// Compoundの次の要素のキーまで読む
    /// 閉じ括弧ならCompoundを返す
    fn next_compound_entry(&mut self, compound: NbtCompound) -> Result<Step> {
        self.skip_whitespace();

        // 空のCompoundと、末尾カンマの直後の閉じ括弧
        if self.peek()? == '}' {
            self.position += 1;
            return Ok(Step::Done(NbtTag::Compound(compound)));
        }

        let key = self.parse_key()?;
        self.skip_whitespace();
        self.expect(':')?;
        Ok(Step::Wait(Open::Compound(compound, key)))
    }

    /// Listの次の要素の手前まで読む
    /// 閉じ括弧ならListを返す
    fn next_list_entry(&mut self, list: NbtList) -> Result<Step> {
        self.skip_whitespace();

        // 空のリストと、末尾カンマの直後の閉じ括弧
        if self.peek()? == ']' {
            self.position += 1;
            return Ok(Step::Done(NbtTag::List(list)));
        }

        Ok(Step::Wait(Open::List(list)))
    }

    /// 読み終えた子の値を親へ入れ、区切りを読む
    fn add_child(&mut self, open: Open, value: NbtTag) -> Result<Step> {
        match open {
            Open::Compound(mut compound, key) => {
                compound.set(key, value);
                self.skip_whitespace();
                let next = self.peek()?;

                // カンマがあれば次の要素へ進む
                // 無ければ閉じ括弧のはず
                if next == ',' {
                    self.position += 1;
                    return self.next_compound_entry(compound);
                }

                if next != '}' {
                    return Err(self.malformed(format!("Compound の区切りが不正: '{next}'")));
                }

                self.position += 1;
                Ok(Step::Done(NbtTag::Compound(compound)))
            }
            Open::List(mut list) => {
                // 異種リストはバイナリNBTへ写せないため受理しない
                if list.element_type() != TagType::End && list.element_type() != value.tag_type() {
                    return Err(self.malformed(format!(
                        "リストに異なる型が混在している: {} と {}",
                        list.element_type().as_str(),
                        value.tag_type().as_str()
                    )));
                }

                list.push(value)?;
                self.skip_whitespace();
                let next = self.peek()?;

                // カンマがあれば次の要素へ進む
                // 無ければ閉じ括弧のはず
                if next == ',' {
                    self.position += 1;
                    return self.next_list_entry(list);
                }

                if next != ']' {
                    return Err(self.malformed(format!("リストの区切りが不正: '{next}'")));
                }

                self.position += 1;
                Ok(Step::Done(NbtTag::List(list)))
            }
            Open::Function(name) => {
                self.skip_whitespace();

                // 引数の後ろのカンマは許す
                if self.peek_or_nul() == ',' {
                    self.position += 1;
                }

                self.expect(')')?;
                self.function_depth -= 1;

                if name == "bool" {
                    return Ok(Step::Done(self.to_boolean(&value)?));
                }

                Ok(Step::Done(self.uuid_to_int_array(&value)?))
            }
        }
    }

    fn start_list_or_array(&mut self, depth: u32) -> Result<Step> {
        self.expect('[')?;
        let after_bracket = self.position;

        // "[B;"のような型付き配列かどうかを先に判定する
        // 型の文字の前後には空白を置ける
        self.skip_whitespace();
        let marker = self.peek_or_nul();

        // 型の文字で始まる場合は、型付き配列かを調べる
        if marker == 'B' || marker == 'I' || marker == 'L' {
            self.position += 1;
            self.skip_whitespace();

            // 後ろに;があれば型付き配列
            if self.peek_or_nul() == ';' {
                self.position += 1;
                return Ok(Step::Done(self.parse_typed_array(marker, depth)?));
            }
        }

        // 型付き配列でなければ、角括弧の直後に戻ってListとして読む
        self.position = after_bracket;
        self.next_list_entry(NbtList::new())
    }

    fn parse_typed_array(&mut self, marker: char, depth: u32) -> Result<NbtTag> {
        let mut element_bits = 32;

        // 接尾辞の無い整数は、配列の要素の型で読む
        if marker == 'B' {
            element_bits = 8;
        } else if marker == 'L' {
            element_bits = 64;
        }

        let mut values: Vec<i64> = Vec::new();
        self.skip_whitespace();

        // 空でなければ要素を読む
        if self.peek()? == ']' {
            self.position += 1;
        } else {
            // 閉じ括弧が来るまで要素を読み続ける
            loop {
                self.skip_whitespace();

                // 末尾カンマの直後に閉じ括弧が来る形を許す
                if self.peek()? == ']' {
                    self.position += 1;
                    break;
                }

                let element = self.parse_array_element(element_bits, depth)?;
                values.push(self.to_integral(&element)?);

                self.skip_whitespace();
                let next = self.peek()?;

                // カンマがあれば次の要素へ進む
                // 無ければ閉じ括弧のはず
                if next == ',' {
                    self.position += 1;
                } else if next == ']' {
                    self.position += 1;
                    break;
                } else {
                    return Err(self.malformed(format!("配列の区切りが不正: '{next}'")));
                }
            }
        }

        // [B;はTAG_Byte_Array
        if marker == 'B' {
            let mut result: Vec<i8> = Vec::with_capacity(values.len());

            // 各要素がByteの範囲に収まるか確認しながら詰める
            for value in &values {
                if *value < i8::MIN as i64 || *value > i8::MAX as i64 {
                    return Err(self.malformed(format!("ByteArray の要素が範囲外: {value}")));
                }

                result.push(*value as i8);
            }

            return Ok(NbtTag::ByteArray(result));
        }

        // [I;はTAG_Int_Array
        // 残りはTAG_Long_Array
        if marker == 'I' {
            let mut result: Vec<i32> = Vec::with_capacity(values.len());

            // 各要素がIntの範囲に収まるか確認しながら詰める
            for value in &values {
                if *value < i32::MIN as i64 || *value > i32::MAX as i64 {
                    return Err(self.malformed(format!("IntArray の要素が範囲外: {value}")));
                }

                result.push(*value as i32);
            }

            return Ok(NbtTag::IntArray(result));
        }

        Ok(NbtTag::LongArray(values))
    }

    /// 型付き配列の要素を1つ読む
    /// 要素は配列の中に直接並ぶので、深さには数えない
    fn parse_array_element(&mut self, element_bits: u32, depth: u32) -> Result<NbtTag> {
        self.skip_whitespace();
        let first = self.peek()?;

        // 入れ子や文字列は整数にならないので、読み進める前に弾く
        // ここで読み進めると、深さを数えないまま再帰が続いてしまう
        if first == '{' || first == '[' || first == '"' || first == '\'' {
            return Err(self.malformed(format!("型付き配列の要素が整数でない: '{first}'")));
        }

        self.parse_value(depth, element_bits)
    }

    /// 整数タグから値を取り出す
    /// 整数以外ならエラー
    fn to_integral(&self, tag: &NbtTag) -> Result<i64> {
        match tag {
            NbtTag::Byte(value) => Ok(*value as i64),
            NbtTag::Short(value) => Ok(*value as i64),
            NbtTag::Int(value) => Ok(*value as i64),
            NbtTag::Long(value) => Ok(*value),
            other => Err(self.malformed(format!(
                "型付き配列の要素が整数でない: {}",
                other.tag_type().as_str()
            ))),
        }
    }

    fn parse_key(&mut self) -> Result<String> {
        let c = self.peek()?;

        // 引用符で始まるキーは、エスケープを解いて読む
        if c == '"' || c == '\'' {
            let units = self.parse_quoted_string()?;

            let text = match String::from_utf16(&units) {
                Ok(text) => text,
                Err(_) => {
                    return Err(self.malformed(
                        "Compound のキーが UTF-8 に写せない（孤立サロゲートを含む）".to_string(),
                    ))
                }
            };

            // バイナリNBTに書けない長さのキーは、解析の時点で弾く
            check_string_length(&units)?;
            return Ok(text);
        }

        let bare = self.read_bare_token();

        if bare.is_empty() {
            return Err(self.malformed("Compound のキーが空".to_string()));
        }

        check_token_length(&bare)?;
        Ok(bare)
    }

    /// 引用符つき文字列をUTF-16コード単位の列として読む
    ///
    /// `\uXXXX`で孤立サロゲートを書けるため、`String`ではなくコード単位で受ける
    fn parse_quoted_string(&mut self) -> Result<Vec<u16>> {
        let quote = self.chars[self.position];
        self.position += 1;
        let mut units: Vec<u16> = Vec::new();

        // 閉じ引用符が来るまで読む
        loop {
            if self.position >= self.chars.len() {
                return Err(self.malformed("文字列が閉じられていない".to_string()));
            }

            let c = self.chars[self.position];

            // 開いたときと同じ引用符に出会ったら文字列の終わり
            if c == quote {
                self.position += 1;
                return Ok(units);
            }

            // 逆スラッシュの次はエスケープとして読む
            if c == '\\' {
                self.position += 1;
                self.read_escape(&mut units)?;
            } else {
                let mut buffer = [0u16; 2];
                units.extend_from_slice(c.encode_utf16(&mut buffer));
                self.position += 1;
            }
        }
    }

    fn read_escape(&mut self, units: &mut Vec<u16>) -> Result<()> {
        if self.position >= self.chars.len() {
            return Err(self.malformed("エスケープが途中で切れている".to_string()));
        }

        let c = self.chars[self.position];
        self.position += 1;

        let simple = match c {
            '\\' => Some('\\'),
            '"' => Some('"'),
            '\'' => Some('\''),
            'b' => Some('\u{0008}'),
            's' => Some(' '),
            't' => Some('\t'),
            'n' => Some('\n'),
            'f' => Some('\u{000C}'),
            'r' => Some('\r'),
            _ => None,
        };

        // 1文字で置き換えられるエスケープはここで片付く
        if let Some(value) = simple {
            let mut buffer = [0u16; 2];
            units.extend_from_slice(value.encode_utf16(&mut buffer));
            return Ok(());
        }

        // \xは2桁の16進表記
        if c == 'x' {
            units.push(self.read_hex_digits(2)? as u16);
            return Ok(());
        }

        if c == 'u' {
            // \uXXXXはUTF-16コード単位を直接指定する
            // 孤立サロゲートもここで書ける
            units.push(self.read_hex_digits(4)? as u16);
            return Ok(());
        }

        // \Uは8桁のコードポイント表記
        if c == 'U' {
            let code_point = self.read_hex_digits(8)?;

            // サロゲートの範囲は、\uXXXXと同じくそのコード単位を1つ置く
            if (0xD800..=0xDFFF).contains(&code_point) {
                units.push(code_point as u16);
                return Ok(());
            }

            // Unicodeのコードポイント範囲外を弾く
            let value = match char::from_u32(code_point as u32) {
                Some(value) => value,
                None => {
                    return Err(
                        self.malformed(format!("コードポイントが範囲外: U+{code_point:X}"))
                    )
                }
            };

            let mut buffer = [0u16; 2];
            units.extend_from_slice(value.encode_utf16(&mut buffer));
            return Ok(());
        }

        if c == 'N' {
            return Err(self.read_named_character());
        }

        Err(self.malformed(format!("未知のエスケープ: '\\{c}'")))
    }

    fn read_hex_digits(&mut self, count: usize) -> Result<u64> {
        if self.position + count > self.chars.len() {
            return Err(self.malformed("エスケープの16進数字が足りない".to_string()));
        }

        let mut value: u64 = 0;

        // 指定桁数ぶん16進数字を読む
        for offset in 0..count {
            let c = self.chars[self.position + offset];
            let digit = hex_digit_value(c);

            if digit < 0 {
                return Err(
                    self.malformed(format!("エスケープに16進数字でない文字がある: '{c}'"))
                );
            }

            value = (value * 16) + digit as u64;
        }

        self.position += count;
        Ok(value)
    }

    /// Unicode文字名によるエスケープ`\N{...}`を読む
    fn read_named_character(&mut self) -> Error {
        // \N{名前}の形になっていなければ、壊れた入力とする
        if self.peek_or_nul() != '{' {
            return self.malformed("文字名エスケープに '{' が無い".to_string());
        }

        self.position += 1;
        let start = self.position;

        // 名前に使える文字を読み進める
        while self.position < self.chars.len() && is_name_char(self.chars[self.position]) {
            self.position += 1;
        }

        if self.position == start || self.peek_or_nul() != '}' {
            return self.malformed("文字名エスケープの名前が不正".to_string());
        }

        let name: String = self.chars[start..self.position].iter().collect();
        self.position += 1;

        // 実装間でUnicode文字名の表が揃わないため対応しない（C# / TypeScript / Rustには表が無い）
        Error::new(
            ErrorCode::UnsupportedFeature,
            format!("文字名によるエスケープには対応していない: \\N{{{name}}}"),
        )
    }

    /// 引用符なしの値を読む
    /// `bool(`か`uuid(`なら、引数を待つ状態を返す
    fn start_unquoted(&mut self, integer_bits: u32) -> Result<Step> {
        let token = self.read_bare_token();

        if token.is_empty() {
            return Err(self.malformed(format!(
                "値が来るべき位置に解釈できない文字がある: '{}'",
                self.peek_or_nul()
            )));
        }

        // bool(...) / uuid(...)の関数呼び出し
        self.skip_whitespace();
        if self.peek_or_nul() != '(' || (token != "bool" && token != "uuid") {
            return Ok(Step::Done(self.parse_token(token, integer_bits)?));
        }

        self.expect('(')?;

        // 引数の入れ子は値の深さに含めず、関数だけで数える
        self.function_depth += 1;
        check_depth(self.function_depth)?;
        self.skip_whitespace();
        let first = self.peek_or_nul();

        // 引数は数値か文字列だけなので、入れ子は読み進める前に弾く
        if first == '{' || first == '[' {
            return Err(self.malformed(format!("{token}()の引数に入れ子は渡せない")));
        }

        Ok(Step::Wait(Open::Function(token)))
    }

    /// 引用符なしの並びが、どの型の値かを決める
    fn parse_token(&self, token: String, integer_bits: u32) -> Result<NbtTag> {
        // trueとfalseは、ASCIIの大文字と小文字を区別しない
        if token.eq_ignore_ascii_case("true") {
            return Ok(NbtTag::Byte(1));
        }

        if token.eq_ignore_ascii_case("false") {
            return Ok(NbtTag::Byte(0));
        }

        if let Some(special) = parse_special(&token) {
            return Ok(special);
        }

        // 数字や符号で始まる値は数値として読む
        // 文法に合わなければ文字列にせずエラーにする
        if token.starts_with(|c: char| c == '+' || c == '-' || c == '.' || c.is_ascii_digit()) {
            return self.parse_number(&token, integer_bits);
        }

        check_token_length(&token)?;
        Ok(NbtTag::String(NbtString::new(token)))
    }

    /// `bool()`の結果を作る
    /// 0以外の数値は1、NaNも1になる
    fn to_boolean(&self, argument: &NbtTag) -> Result<NbtTag> {
        let number = match argument {
            NbtTag::Byte(value) => *value as f64,
            NbtTag::Short(value) => *value as f64,
            NbtTag::Int(value) => *value as f64,
            NbtTag::Long(value) => *value as f64,
            NbtTag::Float(value) => *value as f64,
            NbtTag::Double(value) => *value,
            other => {
                return Err(self.malformed(format!(
                    "bool()の引数が数値でない: {}",
                    other.tag_type().as_str()
                )))
            }
        };

        if number != 0.0 {
            return Ok(NbtTag::Byte(1));
        }

        Ok(NbtTag::Byte(0))
    }

    /// `uuid()`の引数をIntArrayへ変換する
    /// Minecraftと同じく、5つの16進数字の並びを`-`でつないだ36文字以下の文字列を受け取る
    fn uuid_to_int_array(&self, argument: &NbtTag) -> Result<NbtTag> {
        let text = match argument {
            NbtTag::String(value) => match value.as_str() {
                Some(text) => text,
                None => {
                    return Err(self.malformed("uuid() の引数が UTF-8 に写せない".to_string()))
                }
            },
            _ => {
                return Err(
                    self.malformed("uuid() の引数は文字列でなければならない".to_string())
                )
            }
        };

        let parts: Vec<&str> = text.split('-').collect();

        if text.chars().count() > 36 || parts.len() != 5 {
            return Err(self.malformed(format!("UUID として解釈できない: {text}")));
        }

        let mut groups = [0u64; 5];

        // 各部分は短くても長くてもよく、下位の桁だけを使う
        for (index, part) in parts.iter().enumerate() {
            match parse_uuid_group(part) {
                Some(value) => groups[index] = value,
                None => return Err(self.malformed(format!("UUID として解釈できない: {text}"))),
            }
        }

        let most = ((groups[0] & 0xFFFF_FFFF) << 32) | ((groups[1] & 0xFFFF) << 16) | (groups[2] & 0xFFFF);
        let least = ((groups[3] & 0xFFFF) << 48) | (groups[4] & 0xFFFF_FFFF_FFFF);

        // UUIDを上位から32bitずつ4要素のIntArrayへ写す
        Ok(NbtTag::IntArray(vec![
            (most >> 32) as i32,
            most as i32,
            (least >> 32) as i32,
            least as i32,
        ]))
    }

    /// 数値の文法に全体が一致すれば値を返し、一致しなければエラーにする
    fn parse_number(&self, token: &str, integer_bits: u32) -> Result<NbtTag> {
        // 引用符なしの並びはASCIIだけなので、バイト単位で読める
        let bytes = token.as_bytes();
        let negative = bytes[0] == b'-';
        let mut start = 0;

        // 先頭の符号を飛ばし、数字の並びから読む
        if bytes[0] == b'+' || bytes[0] == b'-' {
            start = 1;
        }

        if let Some(integer) = self.parse_integer(token, start, negative, integer_bits)? {
            return Ok(integer);
        }

        self.parse_decimal(token, start, negative)
    }

    /// 整数の文法で読む
    /// 文法に合わなければ`None`を返し、合っていて範囲に収まらなければエラーにする
    fn parse_integer(
        &self,
        token: &str,
        start: usize,
        negative: bool,
        integer_bits: u32,
    ) -> Result<Option<NbtTag>> {
        let bytes = token.as_bytes();
        let mut radix = 10;
        let mut digits_start = start;

        // 0xは16進、後ろに2進の数字がある0bは2進
        // それ以外の0bは「0にByte接尾辞」
        if has_prefix(bytes, start, b'x') {
            radix = 16;
            digits_start = start + 2;
        } else if has_prefix(bytes, start, b'b') && matches!(bytes.get(start + 2), Some(b'0' | b'1')) {
            radix = 2;
            digits_start = start + 2;
        }

        let digits_end = scan_digits(bytes, digits_start, radix);

        if !is_digit_run(bytes, digits_start, digits_end) {
            return Ok(None);
        }

        // 10進の整数は、0そのもの以外を0で始められない
        if radix == 10 && bytes[digits_start] == b'0' && digits_end - digits_start > 1 {
            return Ok(None);
        }

        let mut sign = None;
        let mut width = None;

        // 接尾辞は型の1文字か、符号の印と型の2文字
        match &bytes[digits_end..] {
            [] => {}
            [last] => width = Some(last.to_ascii_lowercase()),
            [first, last] if matches!(first.to_ascii_lowercase(), b'u' | b's') => {
                sign = Some(first.to_ascii_lowercase());
                width = Some(last.to_ascii_lowercase());
            }
            _ => return Ok(None),
        }

        let mut bits = integer_bits;

        // 接尾辞があれば、その型で読む
        match width {
            None => {}
            Some(b'b') => bits = 8,
            Some(b's') => bits = 16,
            Some(b'i') => bits = 32,
            Some(b'l') => bits = 64,
            Some(_) => return Ok(None),
        }

        // 符号の印が無いとき、10進は符号付き、16進と2進は符号なし
        let mut unsigned = radix != 10;

        // 符号の印があれば、基数の既定より優先する
        if let Some(sign) = sign {
            unsigned = sign == b'u';
        }

        let magnitude = match read_magnitude(&bytes[digits_start..digits_end], radix) {
            Some(value) => value,
            None => return Err(self.malformed(format!("整数が大きすぎる: {token}"))),
        };

        Ok(Some(self.make_integral(magnitude, negative, unsigned, bits)?))
    }

    /// 絶対値と符号から、指定した幅の整数タグを作る
    fn make_integral(&self, magnitude: u64, negative: bool, unsigned: bool, bits: u32) -> Result<NbtTag> {
        let value;

        if unsigned {
            // 符号なしの値に-は付けられない
            if negative {
                return Err(self.malformed(format!("符号なしの整数にマイナスは付けられない: {magnitude}")));
            }

            if magnitude > u64::MAX >> (64 - bits) {
                return Err(self.malformed(format!("符号なし整数が範囲外: {magnitude}")));
            }

            // 同じビット列の符号付きの値へ読み替える
            value = ((magnitude << (64 - bits)) as i64) >> (64 - bits);
        } else {
            let limit = 1u64 << (bits - 1);

            // 負の側は1つ多く表せる
            if magnitude > limit || (!negative && magnitude == limit) {
                return Err(self.malformed(format!("整数が範囲外: {magnitude}")));
            }

            // 負の値は、絶対値の符号を反転して作る
            if negative {
                value = 0u64.wrapping_sub(magnitude) as i64;
            } else {
                value = magnitude as i64;
            }
        }

        match bits {
            8 => Ok(NbtTag::Byte(value as i8)),
            16 => Ok(NbtTag::Short(value as i16)),
            32 => Ok(NbtTag::Int(value as i32)),
            _ => Ok(NbtTag::Long(value)),
        }
    }

    /// 小数の文法で読む
    /// `D.D? | .D | D指数 | D幅`（指数と幅は後ろに続けられる）
    fn parse_decimal(&self, token: &str, start: usize, negative: bool) -> Result<NbtTag> {
        let bytes = token.as_bytes();
        let mut index = scan_digits(bytes, start, 10);
        let has_whole = index > start;
        let mut valid = !has_whole || is_digit_run(bytes, start, index);
        let mut has_point = false;
        let mut has_fraction = false;
        let mut has_exponent = false;
        let mut width = None;

        // 小数点と小数部
        if bytes.get(index) == Some(&b'.') {
            has_point = true;
            let fraction_start = index + 1;
            index = scan_digits(bytes, fraction_start, 10);
            has_fraction = index > fraction_start;
            valid = valid && (!has_fraction || is_digit_run(bytes, fraction_start, index));
        }

        // 指数部
        if matches!(bytes.get(index), Some(b'e' | b'E')) {
            has_exponent = true;
            let mut exponent_start = index + 1;

            // 指数の符号は数字の前に置ける
            if matches!(bytes.get(exponent_start), Some(b'+' | b'-')) {
                exponent_start += 1;
            }

            index = scan_digits(bytes, exponent_start, 10);
            valid = valid && is_digit_run(bytes, exponent_start, index);
        }

        let end = index;

        // 型の接尾辞
        if let Some(&last @ (b'f' | b'F' | b'd' | b'D')) = bytes.get(index) {
            width = Some(last.to_ascii_lowercase());
            index += 1;
        }

        let has_digits = has_whole || has_fraction;
        let is_decimal = has_point || has_exponent || width.is_some();

        if !valid || !has_digits || !is_decimal || index != bytes.len() {
            return Err(self.malformed(format!("数値として解釈できない: {token}")));
        }

        let body = normalize_exponent(token[start..end].replace('_', ""));

        // Floatは10進の値から直接binary32へ丸める
        if width == Some(b'f') {
            return match body.parse::<f32>() {
                Ok(mut single) if single.is_finite() => {
                    // 符号は丸めた後で付ける
                    if negative {
                        single = -single;
                    }

                    Ok(NbtTag::Float(single))
                }
                _ => Err(self.malformed(format!("小数が大きすぎる: {token}"))),
            };
        }

        match body.parse::<f64>() {
            Ok(mut number) if number.is_finite() => {
                // 符号は丸めた後で付ける
                if negative {
                    number = -number;
                }

                Ok(NbtTag::Double(number))
            }
            _ => Err(self.malformed(format!("小数が大きすぎる: {token}"))),
        }
    }

    fn read_bare_token(&mut self) -> String {
        let start = self.position;

        // 引用符なしトークンに使える文字を読み進める
        while self.position < self.chars.len() && is_bare_char(self.chars[self.position]) {
            self.position += 1;
        }

        self.chars[start..self.position].iter().collect()
    }

    fn skip_whitespace(&mut self) {
        // 空白・改行・タブを読み飛ばす
        while self.position < self.chars.len() && is_whitespace(self.chars[self.position]) {
            self.position += 1;
        }
    }

    fn peek(&self) -> Result<char> {
        if self.position >= self.chars.len() {
            return Err(self.malformed("入力が途中で尽きた".to_string()));
        }

        Ok(self.chars[self.position])
    }

    /// 末尾でもエラーにしない先読み
    /// 入力が尽きていればNULを返す
    fn peek_or_nul(&self) -> char {
        if self.position >= self.chars.len() {
            return '\0';
        }

        self.chars[self.position]
    }

    fn expect(&mut self, expected: char) -> Result<()> {
        self.skip_whitespace();

        if self.position >= self.chars.len() {
            return Err(self.malformed(format!("'{expected}' が来るべき位置で入力が尽きた")));
        }

        if self.chars[self.position] != expected {
            return Err(self.malformed(format!(
                "'{expected}' を期待したが '{}' だった",
                self.chars[self.position]
            )));
        }

        self.position += 1;
        Ok(())
    }

    fn malformed(&self, message: String) -> Error {
        Error::new(
            ErrorCode::MalformedData,
            format!("SNBT ({} 文字目): {message}", self.position),
        )
    }
}

/// 深さが上限を超えていたらエラー
/// 再帰でスタックが尽きる前に止める
fn check_depth(depth: u32) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(too_deep());
    }

    Ok(())
}

fn too_deep() -> Error {
    Error::new(ErrorCode::LimitExceeded, format!("SNBTのネストが深すぎる (上限 {MAX_DEPTH})"))
}

/// バイナリNBTに書けない長さの文字列は、解析の時点で弾く
fn check_string_length(units: &[u16]) -> Result<()> {
    // 1コード単位は最大3バイトなので、短い文字列は数えなくてよい
    if units.len() <= mutf8::MAX_BYTE_LENGTH / 3 {
        return Ok(());
    }

    check_byte_length(mutf8::encode_from_utf16(units).len())
}

/// 引用符なしの文字列とキーの長さを調べる
fn check_token_length(token: &str) -> Result<()> {
    // 引用符なしの並びはASCIIだけなので、バイト数がそのままMUTF-8の長さになる
    check_byte_length(token.len())
}

fn check_byte_length(length: usize) -> Result<()> {
    if length > mutf8::MAX_BYTE_LENGTH {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            format!("文字列が長すぎる: MUTF-8 で {length} バイト (上限 {})", mutf8::MAX_BYTE_LENGTH),
        ));
    }

    Ok(())
}

/// `Infinity`と`NaN`を読む
/// 特殊値の綴りでなければ`None`を返す
fn parse_special(token: &str) -> Option<NbtTag> {
    let mut body = token;
    let mut negative = false;
    let mut single = false;

    // 先頭の符号を外す
    if let Some(rest) = body.strip_prefix('-') {
        body = rest;
        negative = true;
    } else if let Some(rest) = body.strip_prefix('+') {
        body = rest;
    }

    // 末尾のfとdは型の接尾辞
    if let Some(rest) = body.strip_suffix(|c| c == 'f' || c == 'F') {
        body = rest;
        single = true;
    } else if let Some(rest) = body.strip_suffix(|c| c == 'd' || c == 'D') {
        body = rest;
    }

    // NaNは符号に関わらず、決まったビット列にする
    if body == "NaN" {
        if single {
            return Some(NbtTag::Float(f32::from_bits(0x7fc0_0000)));
        }

        return Some(NbtTag::Double(f64::from_bits(0x7ff8_0000_0000_0000)));
    }

    if body != "Infinity" {
        return None;
    }

    let mut infinity = f64::INFINITY;

    // -Infinityは負の無限大
    if negative {
        infinity = f64::NEG_INFINITY;
    }

    if single {
        return Some(NbtTag::Float(infinity as f32));
    }

    Some(NbtTag::Double(infinity))
}

/// UUIDの1つの部分を16進数として読む
/// 空、16進でない文字、2の63乗以上の場合は`None`
fn parse_uuid_group(part: &str) -> Option<u64> {
    // from_str_radixは先頭の+を受け付けるため、先に16進数字だけかを調べる
    if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }

    match u64::from_str_radix(part, 16) {
        Ok(value) if value <= i64::MAX as u64 => Some(value),
        _ => None,
    }
}

fn has_prefix(bytes: &[u8], start: usize, marker: u8) -> bool {
    bytes.get(start) == Some(&b'0')
        && matches!(bytes.get(start + 1), Some(next) if next.to_ascii_lowercase() == marker)
}

/// 数字と桁区切りが続く範囲の終わりを返す
fn scan_digits(bytes: &[u8], start: usize, radix: u32) -> usize {
    let mut index = start;

    // 基数の数字と_を読み進める
    while index < bytes.len() && (bytes[index] == b'_' || (bytes[index] as char).is_digit(radix)) {
        index += 1;
    }

    index
}

/// 空でなく、先頭と末尾が桁区切りでない数字の並びか
fn is_digit_run(bytes: &[u8], start: usize, end: usize) -> bool {
    end > start && bytes[start] != b'_' && bytes[end - 1] != b'_'
}

/// 指数の絶対値が大きい小数を、`0.数字の並びe指数`の形に書き直す
/// 長い数字の並びと大きい指数が打ち消し合う値を、0や無限大にしないため
fn normalize_exponent(body: String) -> String {
    let Some((mantissa, exponent_text)) = body.split_once(['e', 'E']) else {
        return body;
    };

    let mut exponent: i64 = 0;

    // 桁あふれしないように、十分に大きい値で頭打ちにする
    for byte in exponent_text.bytes().filter(u8::is_ascii_digit) {
        exponent = (exponent * 10 + i64::from(byte - b'0')).min(1_000_000_000_000);
    }

    // 指数が小さければ、そのまま解析できる
    if exponent <= MAX_NATIVE_EXPONENT {
        return body;
    }

    // 指数の符号を値に戻す
    if exponent_text.starts_with('-') {
        exponent = -exponent;
    }

    // 小数点が無ければ、数字の並びの直後にあるとみなす
    let point = match mantissa.find('.') {
        Some(point) => point,
        None => mantissa.len(),
    };
    let digits = mantissa.replace('.', "");
    let significant = digits.trim_start_matches('0');

    // すべて0なら、指数に関わらず0
    if significant.is_empty() {
        return "0".to_string();
    }

    // 値は0.significant × 10^scale
    // 範囲の外まで離れたscaleは、頭打ちにしても0か無限大のまま
    let scale = point as i64 - (digits.len() - significant.len()) as i64 + exponent;
    let scale = scale.clamp(-MAX_NATIVE_EXPONENT, MAX_NATIVE_EXPONENT);
    format!("0.{significant}e{scale}")
}

/// 数字の並びを読む
/// 64bitを超える場合は`None`
fn read_magnitude(digits: &[u8], radix: u32) -> Option<u64> {
    let mut magnitude: u64 = 0;

    // 桁を1つずつ積み上げ、64bitを超える前に打ち切る
    for &byte in digits {
        if byte == b'_' {
            continue;
        }

        let digit = (byte as char).to_digit(radix)?;
        magnitude = magnitude.checked_mul(radix as u64)?.checked_add(digit as u64)?;
    }

    Some(magnitude)
}

/// Unicodeの文字名に使える文字か
fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == ' '
}

fn hex_digit_value(c: char) -> i32 {
    if c.is_ascii_digit() {
        return c as i32 - '0' as i32;
    }

    if ('a'..='f').contains(&c) {
        return c as i32 - 'a' as i32 + 10;
    }

    if ('A'..='F').contains(&c) {
        return c as i32 - 'A' as i32 + 10;
    }

    -1
}

/// 引用符なしで書ける文字か
fn is_bare_char(c: char) -> bool {
    if c.is_ascii_alphanumeric() {
        return true;
    }

    c == '_' || c == '-' || c == '.' || c == '+'
}

// ---------------------------------------------------------------------------
// ライタ
// ---------------------------------------------------------------------------

/// ルートから書き出す
fn write_from_root(tag: &NbtTag, depth: i32) -> Result<String> {
    let mut out = String::new();

    // 上限を超えた場合は、途中までの出力を捨ててエラーにする
    if !write_tag(&mut out, tag, depth, 1) {
        return Err(too_deep());
    }

    Ok(out)
}

/// タグを書き出す
/// `depth`が負なら1行、0以上なら整形して出力する
/// `level`はルートを1とする入れ子の段数で、解析と同じ上限を当てる
///
/// 上限を超えたら`false`を返して打ち切る
/// 再帰の各段で`Result`を返すと、debugビルドで使うスタックが2倍以上に増える
fn write_tag(out: &mut String, tag: &NbtTag, depth: i32, level: u32) -> bool {
    if level > MAX_DEPTH {
        return false;
    }

    match tag {
        NbtTag::Byte(value) => {
            out.push_str(&value.to_string());
            out.push('b');
        }
        NbtTag::Short(value) => {
            out.push_str(&value.to_string());
            out.push('s');
        }
        NbtTag::Int(value) => out.push_str(&value.to_string()),
        NbtTag::Long(value) => {
            out.push_str(&value.to_string());
            out.push('L');
        }
        NbtTag::Float(value) => {
            out.push_str(&canonical::from_f32(*value));
            out.push('f');
        }
        NbtTag::Double(value) => {
            out.push_str(&canonical::from_f64(*value));
            out.push('d');
        }
        NbtTag::String(value) => out.push_str(&quote_string(&value.to_utf16())),
        NbtTag::ByteArray(values) => write_typed_array(out, 'B', values, "B"),
        NbtTag::IntArray(values) => write_typed_array(out, 'I', values, ""),
        NbtTag::LongArray(values) => write_typed_array(out, 'L', values, "L"),
        NbtTag::List(value) => return write_list(out, value, depth, level),
        NbtTag::Compound(value) => return write_compound(out, value, depth, level),
    }

    true
}

fn write_compound(out: &mut String, compound: &NbtCompound, depth: i32, level: u32) -> bool {
    // 空のcompoundは改行もインデントも入れず{}と書く
    if compound.is_empty() {
        out.push_str("{}");
        return true;
    }

    out.push('{');
    let mut first = true;

    // 挿入順のまま「キー: 値」を並べる
    for (key, value) in compound.iter() {
        // 2つ目以降の前に区切りのカンマを置く
        if !first {
            out.push(',');
        }

        first = false;
        append_separator(out, next_depth(depth));
        out.push_str(&quote_key(key));
        out.push(':');

        // 整形時はコロンの後に空白を入れて読みやすくする
        if depth >= 0 {
            out.push(' ');
        }

        // 深すぎる値があれば打ち切る
        if !write_tag(out, value, next_depth(depth), level + 1) {
            return false;
        }
    }

    append_separator(out, depth);
    out.push('}');
    true
}

fn write_list(out: &mut String, list: &NbtList, depth: i32, level: u32) -> bool {
    // 空のリストは改行もインデントも入れず[]と書く
    if list.is_empty() {
        out.push_str("[]");
        return true;
    }

    out.push('[');
    let mut first = true;

    // 要素型は共通なので値だけを並べる
    for item in list.iter() {
        // 2つ目以降の前に区切りのカンマを置く
        if !first {
            out.push(',');
        }

        first = false;
        append_separator(out, next_depth(depth));
        // 深すぎる値があれば打ち切る
        if !write_tag(out, item, next_depth(depth), level + 1) {
            return false;
        }
    }

    append_separator(out, depth);
    out.push(']');
    true
}

fn write_typed_array<T: std::fmt::Display>(
    out: &mut String,
    marker: char,
    values: &[T],
    element_suffix: &str,
) {
    out.push('[');
    out.push(marker);
    out.push(';');

    // 型付き配列は1行に収める
    for (index, value) in values.iter().enumerate() {
        // 2つ目以降の前に区切りのカンマを置く
        if index > 0 {
            out.push(',');
        }

        out.push_str(&value.to_string());
        out.push_str(element_suffix);
    }

    out.push(']');
}

/// 整形出力なら改行とインデントを、1行出力なら何も入れない
fn append_separator(out: &mut String, depth: i32) {
    if depth < 0 {
        return;
    }

    out.push('\n');

    // 深さぶんインデントを積む
    for _ in 0..depth {
        out.push_str(INDENT_UNIT);
    }
}

/// 整形出力のときだけ深さを1段進める
fn next_depth(depth: i32) -> i32 {
    if depth < 0 {
        return -1;
    }

    depth + 1
}

/// キーを出力する
/// 引用符なしで書ける場合はそのまま出す
fn quote_key(key: &str) -> String {
    if is_bare_writable(key) {
        return key.to_string();
    }

    quote_string(&key.encode_utf16().collect::<Vec<u16>>())
}

fn is_bare_writable(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }

    // 引用符なしで書ける文字だけで構成されているか調べる
    for c in text.chars() {
        if !is_bare_char(c) {
            return false;
        }
    }

    true
}

/// 文字列を二重引用符で囲み、必要な文字だけエスケープする
///
/// UTF-16コード単位で処理するのは、正しいサロゲートペアと孤立サロゲートを区別するため
/// C# / Javaと同じ判定にしないと出力が食い違う
fn quote_string(units: &[u16]) -> String {
    let mut out = String::from("\"");
    let mut index = 0usize;

    // 1コード単位ずつ見てエスケープが要るものだけ置き換える
    while index < units.len() {
        let unit = units[index];

        match unit {
            0x22 => out.push_str("\\\""),
            0x5C => out.push_str("\\\\"),
            0x08 => out.push_str("\\b"),
            0x09 => out.push_str("\\t"),
            0x0A => out.push_str("\\n"),
            0x0C => out.push_str("\\f"),
            0x0D => out.push_str("\\r"),
            _ => {
                // 正しいサロゲートペアはそのまま出す
                if (0xD800..=0xDBFF).contains(&unit)
                    && index + 1 < units.len()
                    && (0xDC00..=0xDFFF).contains(&units[index + 1])
                {
                    let code = 0x10000
                        + (((unit as u32) - 0xD800) << 10)
                        + ((units[index + 1] as u32) - 0xDC00);

                    // 有効なコードポイントに戻せたものだけを文字として積む
                    if let Some(value) = char::from_u32(code) {
                        out.push(value);
                    }

                    index += 1;
                } else if unit < 0x20 || unit == 0x7F || (0xD800..=0xDFFF).contains(&unit) {
                    // 制御文字と孤立サロゲートは\uXXXXで表す
                    out.push_str(&format!("\\u{unit:04x}"));
                } else if let Some(value) = char::from_u32(unit as u32) {
                    out.push(value);
                }
            }
        }

        index += 1;
    }

    out.push('"');
    out
}
