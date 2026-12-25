//! `yaml.v3`의 `Marshal`과 바이트 단위로 같은 YAML 쓰기.
//!
//! 로컬 일감의 머리말과 재생의 `factory.yaml`에 쓰는 값(글, 목록, 맵, 수, 논리값, null)만 받는다.
//! 따옴표를 붙일지는 `encode.go`의 `stringv`와 `resolve.go`의 `resolve`가, 모양은 `emitterc.go`가 정한 것을 옮겼다.
//! 줄 너비로 접는 일은 없다(`Marshal`은 너비를 제한하지 않는다).

use std::cmp::Ordering;

use unicode_general_category::{get_general_category, GeneralCategory};

use crate::gofmt::sprint_float;

/// 쓸 수 있는 값이다.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// 따옴표 없이 그대로 쓰는 글. `i64`를 넘는 정수와 시각의 자리다
    Plain(String),
    Seq(Vec<Value>),
    /// 적은 순서대로 쓴다. Go 구조체의 자리다. Go 맵이면 `Value::go_map`으로 만든다.
    Map(Vec<(String, Value)>),
}

impl Value {
    /// Go 맵(`map[string]any`)의 순서로 열쇠를 정렬한 맵이다. 글자 속의 수는 수로 견준다(`a2`가 `a10`보다 앞).
    pub fn go_map(mut pairs: Vec<(String, Value)>) -> Value {
        // 스무 자리쯤 되는 수가 든 열쇠는 Go처럼 넘친 값으로 견주어 순서가 돌 수 있다.
        // `sort_by`는 그때 패닉할 수 있어 Go가 짧은 목록에 쓰는 삽입 정렬을 쓴다
        for end in 1..pairs.len() {
            let mut i = end;
            while i > 0 && compare_keys(&pairs[i].0, &pairs[i - 1].0).is_lt() {
                pairs.swap(i, i - 1);
                i -= 1;
            }
        }
        Value::Map(pairs)
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::Str(s.to_string())
    }
}

/// `yaml.Marshal`. 늘 줄바꿈으로 끝난다.
pub fn marshal(value: &Value) -> String {
    let mut e = Emitter {
        out: String::new(),
        column: 0,
        indent: None,
        whitespace: true,
        indention: true,
    };
    e.node(value, Place::Other);
    e.write_indent();
    e.out
}

const BEST_INDENT: usize = 4;

/// 노드가 놓인 자리. 목록 안이면 들여쓰기가 `- `의 두 칸만 늘고, 짧은 열쇠면 여러 줄 꼴을 못 쓴다.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    SeqItem,
    SimpleKey,
    Other,
}

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Plain,
    Single,
    Double,
    Literal,
}

struct Emitter {
    out: String,
    column: usize,
    /// 맨 바깥은 아직 들여쓰기가 없다(Go의 -1).
    indent: Option<usize>,
    /// 바로 앞이 공백이라 띄어 쓰지 않아도 되는지.
    whitespace: bool,
    /// 이 줄에 아직 들여쓰기와 `-`, `?`, `:`밖에 없는지.
    indention: bool,
}

impl Emitter {
    fn node(&mut self, value: &Value, place: Place) {
        match value {
            Value::Null => self.scalar("null", Style::Plain, place),
            Value::Bool(b) => self.scalar(if *b { "true" } else { "false" }, Style::Plain, place),
            Value::Int(n) => self.scalar(&n.to_string(), Style::Plain, place),
            Value::Float(v) => self.scalar(&float_text(*v), Style::Plain, place),
            Value::Str(s) => self.scalar(s, wanted_style(s), place),
            Value::Plain(s) => self.scalar(s, Style::Plain, place),
            Value::Seq(items) if items.is_empty() => self.empty("[", "]"),
            Value::Map(pairs) if pairs.is_empty() => self.empty("{", "}"),
            Value::Seq(items) => {
                let outer = self.indent;
                self.indent = Some(self.block_indent(place));
                for item in items {
                    self.write_indent();
                    self.indicator("-", true, true);
                    self.node(item, Place::SeqItem);
                }
                self.indent = outer;
            }
            Value::Map(pairs) => {
                let outer = self.indent;
                self.indent = Some(self.block_indent(place));
                for (key, value) in pairs {
                    self.write_indent();
                    if key.len() <= 128 && !key.chars().any(is_break) {
                        self.scalar(key, wanted_style(key), Place::SimpleKey);
                        self.indicator(":", false, false);
                    } else {
                        self.indicator("?", true, true);
                        self.scalar(key, wanted_style(key), Place::Other);
                        self.write_indent();
                        self.indicator(":", true, true);
                    }
                    self.node(value, Place::Other);
                }
                self.indent = outer;
            }
        }
    }

    fn empty(&mut self, open: &str, close: &str) {
        self.indicator(open, true, false);
        self.indicator(close, false, false);
    }

    /// 새 목록이나 맵의 들여쓰기. 맨 바깥이면 0이다.
    fn block_indent(&self, place: Place) -> usize {
        self.indent.map_or(0, |i| deeper(i, place))
    }

    fn scalar(&mut self, text: &str, wanted: Style, place: Place) {
        let outer = self.indent;
        self.indent = Some(outer.map_or(BEST_INDENT, |i| deeper(i, place)));
        match allowed_style(text, wanted, place) {
            Style::Plain => self.plain(text),
            Style::Single => self.single_quoted(text),
            Style::Double => self.double_quoted(text),
            Style::Literal => self.literal(text),
        }
        self.indent = outer;
    }

    fn put(&mut self, c: char) {
        self.out.push(c);
        self.column += 1;
    }

    /// 줄바꿈 글자를 쓴다. U+2028과 U+2029도 줄바꿈으로 친다.
    fn put_break(&mut self, c: char) {
        self.out.push(c);
        self.column = 0;
        self.indention = true;
    }

    fn write_indent(&mut self) {
        let indent = self.indent.unwrap_or(0);
        if !self.indention || self.column > indent || (self.column == indent && !self.whitespace) {
            self.put_break('\n');
        }
        while self.column < indent {
            self.put(' ');
        }
        self.whitespace = true;
    }

    fn indicator(&mut self, text: &str, need_whitespace: bool, is_indention: bool) {
        if need_whitespace && !self.whitespace {
            self.put(' ');
        }
        for c in text.chars() {
            self.put(c);
        }
        // `[`와 `{`는 공백 자리로 치지만 바로 닫는 괄호가 오므로 가를 일이 없다
        self.whitespace = false;
        self.indention = self.indention && is_indention;
    }

    fn plain(&mut self, text: &str) {
        if !text.is_empty() && !self.whitespace {
            self.put(' ');
        }
        // 줄바꿈이 든 글은 여기 오지 않는다(`allowed_style`)
        for c in text.chars() {
            self.put(c);
        }
        self.whitespace = false;
        self.indention = false;
    }

    /// `\n`이 든 글은 리터럴이나 큰따옴표가 되므로 여기 오는 줄바꿈은 U+2028과 U+2029뿐이다.
    fn single_quoted(&mut self, text: &str) {
        self.indicator("'", true, false);
        let mut breaks = false;
        for c in text.chars() {
            if is_break(c) {
                self.put_break(c);
                breaks = true;
                continue;
            }
            if c != ' ' {
                if breaks {
                    self.write_indent();
                }
                self.indention = false;
                breaks = false;
            }
            if c == '\'' {
                self.put('\'');
            }
            self.put(c);
        }
        self.indicator("'", false, false);
    }

    fn double_quoted(&mut self, text: &str) {
        self.indicator("\"", true, false);
        // BOM으로 시작하는 글은 모든 글자를 이스케이프한다. `is_bom`이 늘 글의 처음을 보기 때문이다
        let bom = text.starts_with('\u{feff}');
        for c in text.chars() {
            if bom || !is_printable(c) || is_break(c) || c == '"' || c == '\\' {
                for e in escape(c).chars() {
                    self.put(e);
                }
            } else {
                self.put(c);
            }
        }
        self.indicator("\"", false, false);
    }

    fn literal(&mut self, text: &str) {
        self.indicator("|", true, false);
        if text.starts_with(|c| c == ' ' || is_break(c)) {
            self.indicator(&BEST_INDENT.to_string(), false, false);
        }
        let mut tail = text.chars().rev();
        match (
            tail.next().is_some_and(is_break),
            tail.next().is_none_or(is_break),
        ) {
            (false, _) => self.indicator("-", false, false),
            (true, true) => self.indicator("+", false, false),
            (true, false) => {}
        }
        self.whitespace = true;
        let mut breaks = true;
        // 표시 뒤의 첫 줄바꿈은 첫 글줄의 들여쓰기가 낸다
        for c in text.chars() {
            if is_break(c) {
                self.put_break(c);
                breaks = true;
            } else {
                if breaks {
                    self.write_indent();
                }
                self.put(c);
                self.indention = false;
                breaks = false;
            }
        }
    }
}

fn deeper(indent: usize, place: Place) -> usize {
    if place == Place::SeqItem {
        indent + 2
    } else {
        (indent / BEST_INDENT + 1) * BEST_INDENT
    }
}

fn float_text(v: f64) -> String {
    if v.is_nan() {
        ".nan".to_string()
    } else if v.is_infinite() {
        if v > 0.0 { ".inf" } else { "-.inf" }.to_string()
    } else {
        sprint_float(v)
    }
}

/// `stringv`가 고르는 꼴. 따옴표 없이 쓰면 다른 형이 되는 글은 큰따옴표로 쓴다.
fn wanted_style(s: &str) -> Style {
    if s.contains('\n') {
        Style::Literal
    } else if reads_as_string(s) && !is_base60(s) && !is_old_bool(s) {
        Style::Plain
    } else {
        Style::Double
    }
}

/// 글에 든 글자를 보고 쓸 수 없는 꼴이면 다른 꼴로 바꾼다. `yaml_emitter_analyze_scalar`와 `yaml_emitter_select_scalar_style`.
fn allowed_style(text: &str, wanted: Style, place: Place) -> Style {
    let a = analyze(text);
    match wanted {
        Style::Plain if a.plain => Style::Plain,
        Style::Plain | Style::Single if a.single => Style::Single,
        Style::Literal if a.literal && place != Place::SimpleKey => Style::Literal,
        _ => Style::Double,
    }
}

struct Allowed {
    plain: bool,
    single: bool,
    literal: bool,
}

fn analyze(text: &str) -> Allowed {
    let chars: Vec<char> = text.chars().collect();
    let (Some(&first), Some(&last)) = (chars.first(), chars.last()) else {
        return Allowed {
            plain: true,
            single: true,
            literal: false,
        };
    };
    // 문법으로 읽힐 글자가 문법으로 읽힐 자리에 있는지
    let mut indicators = text.starts_with("---") || text.starts_with("...");
    let (mut special, mut tab, mut line_break) = (false, false, false);
    // 줄바꿈 바로 뒤의 공백, 공백 바로 뒤의 줄바꿈
    let (mut break_space, mut space_break) = (false, false);
    let mut previous = None;
    for (i, &c) in chars.iter().enumerate() {
        let blank_follows = chars.get(i + 1).is_none_or(|n| matches!(n, ' ' | '\t'));
        indicators |= match c {
            ':' => blank_follows,
            '?' | '-' => i == 0 && blank_follows,
            '#' => previous.is_none_or(|p| matches!(p, ' ' | '\t' | '\0') || is_break(p)),
            ',' | '[' | ']' | '{' | '}' | '&' | '*' | '!' | '|' | '>' | '\'' | '"' | '%' | '@'
            | '`' => i == 0,
            _ => false,
        };
        if c == '\t' {
            tab = true;
        } else if !is_printable(c) {
            special = true;
        }
        if c == ' ' {
            break_space |= previous.is_some_and(is_break);
        } else if is_break(c) {
            line_break = true;
            space_break |= previous == Some(' ');
        }
        previous = Some(c);
    }
    let edge = |c: char| c == ' ' || is_break(c);
    let single = !(break_space || space_break || tab || special);
    Allowed {
        plain: single && !line_break && !indicators && !edge(first) && !edge(last),
        single,
        literal: last != ' ' && !space_break && !special,
    }
}

/// `is_printable`. 네 바이트 글자(이모지 등)도 찍지 않는 글자로 본다.
fn is_printable(c: char) -> bool {
    matches!(c, '\n' | ' '..='~' | '\u{a0}'..='\u{fffd}') && c != '\u{feff}'
}

fn is_break(c: char) -> bool {
    matches!(c, '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

fn escape(c: char) -> String {
    let short = match c {
        '\0' => '0',
        '\u{7}' => 'a',
        '\u{8}' => 'b',
        '\t' => 't',
        '\n' => 'n',
        '\u{b}' => 'v',
        '\u{c}' => 'f',
        '\r' => 'r',
        '\u{1b}' => 'e',
        '"' => '"',
        '\\' => '\\',
        '\u{85}' => 'N',
        '\u{a0}' => '_',
        '\u{2028}' => 'L',
        '\u{2029}' => 'P',
        c => {
            return match c as u32 {
                u @ 0..=0xff => format!("\\x{u:02X}"),
                u @ 0x100..=0xffff => format!("\\u{u:04X}"),
                u => format!("\\U{u:08X}"),
            }
        }
    };
    format!("\\{short}")
}

/// 따옴표 없이 썼을 때 `yaml.v3`가 글로 읽는지. `resolve("", s)`의 꼬리표가 `!!str`인지와 같다.
///
/// `yaml::resolve_tag`는 오류 문구에만 쓰여 시각이 붙은 날짜나 넘치는 수를 가르지 않으므로 여기서 따로 본다.
fn reads_as_string(s: &str) -> bool {
    let Some(first) = s.chars().next() else {
        return false;
    };
    match first {
        '~' | 'n' | 'N' | 't' | 'T' | 'f' | 'F' => !matches!(
            s,
            "~" | "null" | "Null" | "NULL" | "true" | "True" | "TRUE" | "false" | "False" | "FALSE"
        ),
        '.' => {
            !matches!(s, ".nan" | ".NaN" | ".NAN" | ".inf" | ".Inf" | ".INF")
                && !(bars_between_digits(s) && is_yaml_float(&s.replace('_', "")))
        }
        '+' | '-' | '0'..='9' => {
            let plain = s.replace('_', "");
            !(matches!(s, "+.inf" | "+.Inf" | "+.INF" | "-.inf" | "-.Inf" | "-.INF")
                || is_timestamp(s)
                || is_go_int(&plain)
                || is_yaml_float(&plain))
        }
        _ => true,
    }
}

/// 64비트에 드는 정수인지. `strconv.ParseInt(s, 0, 64)`, `ParseUint(s, 0, 64)`와 `resolve`가 더 보는 `0b`, `0o` 꼴이다.
fn is_go_int(s: &str) -> bool {
    let (negative, body) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    // `0b-1`처럼 밑수 뒤에 부호가 든 것도 resolve는 정수로 읽는다
    for (prefix, radix) in [("0b", 2), ("0o", 8)] {
        if let Some(digits) = body.strip_prefix(prefix) {
            let signed = if negative {
                format!("-{digits}")
            } else {
                digits.to_string()
            };
            return fits_i64(&signed, radix) || (!negative && fits_u64(digits, radix));
        }
    }
    let (signed, body) = match body.strip_prefix('+') {
        Some(rest) if !negative => (true, rest),
        _ => (negative, body),
    };
    let lower = body.get(..2).unwrap_or("").to_ascii_lowercase();
    let (digits, radix) = match lower.as_str() {
        "0x" => (&body[2..], 16),
        "0b" => (&body[2..], 2),
        "0o" => (&body[2..], 8),
        _ if body.len() > 1 && body.starts_with('0') => (&body[1..], 8),
        _ => (body, 10),
    };
    if digits.starts_with(['+', '-']) {
        return false;
    }
    let sign = if negative { "-" } else { "" };
    fits_i64(&format!("{sign}{digits}"), radix) || (!signed && fits_u64(digits, radix))
}

fn fits_i64(s: &str, radix: u32) -> bool {
    i64::from_str_radix(s, radix).is_ok()
}

/// 부호를 받지 않는다. Go `ParseUint`와 같다.
fn fits_u64(s: &str, radix: u32) -> bool {
    !s.starts_with('+') && u64::from_str_radix(s, radix).is_ok()
}

/// 밑줄이 모두 숫자 사이에 하나씩 있는지. `strconv.ParseFloat`가 받는 꼴이다.
fn bars_between_digits(s: &str) -> bool {
    let b = s.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    (0..b.len()).all(|i| b[i] != b'_' || (i > 0 && digit(i - 1) && digit(i + 1)))
}

/// `yamlStyleFloat`에 맞고 넘치지 않는 실수인지.
fn is_yaml_float(s: &str) -> bool {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    // Rust의 parse가 더 받는 `inf`, `nan` 꼴을 막는다. 나머지 문법은 같다
    body.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && s.parse::<f64>().is_ok_and(f64::is_finite)
}

/// YAML 1.1의 60진수(`12:30`). 풀 때는 글이지만 옛 해석기를 위해 따옴표를 붙인다.
/// `^[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+(?:\.[0-9_]*)?$`
fn is_base60(s: &str) -> bool {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    let mut parts = body.split(':');
    let head = parts.next().unwrap_or("");
    let digits_or_bar = |t: &str| t.bytes().all(|b| b.is_ascii_digit() || b == b'_');
    if !head.starts_with(|c: char| c.is_ascii_digit()) || !digits_or_bar(head) {
        return false;
    }
    let mut rest: Vec<&str> = parts.collect();
    let Some(last) = rest.last_mut() else {
        return false;
    };
    if let Some((whole, fraction)) = last.split_once('.') {
        if !digits_or_bar(fraction) {
            return false;
        }
        *last = whole;
    }
    rest.iter().all(|p| match p.as_bytes() {
        [d] => d.is_ascii_digit(),
        [t, d] => (b'0'..=b'5').contains(t) && d.is_ascii_digit(),
        _ => false,
    })
}

/// YAML 1.1의 논리값. 풀 때는 글이지만 옛 해석기를 위해 따옴표를 붙인다.
fn is_old_bool(s: &str) -> bool {
    matches!(
        s,
        "y" | "Y"
            | "yes"
            | "Yes"
            | "YES"
            | "on"
            | "On"
            | "ON"
            | "n"
            | "N"
            | "no"
            | "No"
            | "NO"
            | "off"
            | "Off"
            | "OFF"
    )
}

/// `parseTimestamp`가 받는 글인지. `2006-1-2`, `2006-1-2T15:4:5Z07:00`(`t`도), `2006-1-2 15:4:5`이고 초에는 소수부가 붙을 수 있다.
fn is_timestamp(s: &str) -> bool {
    timestamp(s).is_some()
}

fn timestamp(s: &str) -> Option<()> {
    let year: u32 = s.get(..4)?.parse().ok()?;
    let rest = s[4..].strip_prefix('-')?;
    let (month, rest) = number(rest)?;
    let (day, rest) = number(rest.strip_prefix('-')?)?;
    if !s.as_bytes()[0].is_ascii_digit() || day < 1 || day > days_in(month, year)? {
        return None;
    }
    if rest.is_empty() {
        return Some(());
    }
    let zoned = rest.starts_with(['T', 't']);
    // time.Parse는 형식의 공백 하나를 공백 여럿과도 맞춘다
    let rest = if zoned {
        &rest[1..]
    } else {
        rest.strip_prefix(' ')?.trim_start_matches(' ')
    };
    let (hour, rest) = number(rest)?;
    let (minute, rest) = number(rest.strip_prefix(':')?)?;
    let (second, mut rest) = number(rest.strip_prefix(':')?)?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    if let Some(fraction) = rest.strip_prefix(['.', ',']) {
        let after = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
        if after.len() < fraction.len() {
            rest = after;
        }
    }
    let ends = if zoned {
        rest == "Z" || is_offset(rest)
    } else {
        rest.is_empty()
    };
    ends.then_some(())
}

/// `+09:00` 꼴. `time.Parse`는 24시와 60분까지 받는다.
fn is_offset(s: &str) -> bool {
    let b = s.as_bytes();
    let two = |i: usize| match (b[i], b[i + 1]) {
        (t @ b'0'..=b'9', d @ b'0'..=b'9') => Some((t - b'0') * 10 + (d - b'0')),
        _ => None,
    };
    b.len() == 6
        && matches!(b[0], b'+' | b'-')
        && b[3] == b':'
        && two(1).is_some_and(|h| h <= 24)
        && two(4).is_some_and(|m| m <= 60)
}

/// 앞의 숫자 한두 자리를 읽는다. `getnum`.
fn number(s: &str) -> Option<(u32, &str)> {
    let n = s.bytes().take(2).take_while(u8::is_ascii_digit).count();
    Some((s[..n].parse().ok()?, &s[n..]))
}

fn days_in(month: u32, year: u32) -> Option<u32> {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    match month {
        2 => Some(if leap { 29 } else { 28 }),
        4 | 6 | 9 | 11 => Some(30),
        1..=12 => Some(31),
        _ => None,
    }
}

/// 맵의 열쇠 순서. `sorter.go`의 `keyList.Less`.
fn compare_keys(a: &str, b: &str) -> Ordering {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let Some(i) = a.iter().zip(&b).position(|(x, y)| x != y) else {
        return a.len().cmp(&b.len());
    };
    let (x, y) = (a[i], b[i]);
    match (is_letter(x), is_letter(y)) {
        (true, true) => return x.cmp(&y),
        (false, false) => {}
        (x_is_letter, _) => {
            // 앞이 숫자면 글자가 먼저, 아니면 글자가 나중이다
            let letter_first = i > 0 && is_digit(a[i - 1]);
            return if x_is_letter == letter_first {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
    }
    // 앞에 0이 아닌 숫자가 있으면 여기의 0은 자릿수로 친다
    let inside_number = (x == '0' || y == '0')
        && a[..i]
            .iter()
            .rev()
            .take_while(|c| is_digit(**c))
            .any(|c| *c != '0');
    let run = |s: &[char]| {
        let digits: Vec<char> = s[i..]
            .iter()
            .copied()
            .take_while(|c| is_digit(*c))
            .collect();
        let value = digits.iter().fold(i64::from(inside_number), |n, c| {
            n.wrapping_mul(10)
                .wrapping_add(i64::from(*c as u32) - i64::from('0' as u32))
        });
        (value, digits.len())
    };
    run(&a).cmp(&run(&b)).then(x.cmp(&y))
}

/// `unicode.IsLetter`.
fn is_letter(c: char) -> bool {
    use GeneralCategory::*;
    matches!(
        get_general_category(c),
        UppercaseLetter | LowercaseLetter | TitlecaseLetter | ModifierLetter | OtherLetter
    )
}

/// `unicode.IsDigit`.
fn is_digit(c: char) -> bool {
    get_general_category(c) == GeneralCategory::DecimalNumber
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_floats_match_go() {
        for (v, want) in [
            (f64::INFINITY, ".inf\n"),
            (f64::NEG_INFINITY, "-.inf\n"),
            (f64::NAN, ".nan\n"),
            (-0.0, "-0\n"),
        ] {
            assert_eq!(marshal(&Value::Float(v)), want);
        }
    }

    #[test]
    fn struct_map_keeps_the_given_order() {
        let pairs = vec![("b".to_string(), Value::Int(1)), ("a".into(), Value::Null)];
        assert_eq!(marshal(&Value::Map(pairs.clone())), "b: 1\na: null\n");
        assert_eq!(marshal(&Value::go_map(pairs)), "a: null\nb: 1\n");
    }

    /// 넘친 수 때문에 `9` < `9223…080B` < `1가` < `9`로 순서가 도는 열쇠가 많아도 끝난다.
    #[test]
    fn cyclic_key_order_does_not_panic() {
        let keys = ["9", "92233720368547758080B", "1가"];
        for w in [[0, 1], [1, 2], [2, 0]] {
            assert!(compare_keys(keys[w[0]], keys[w[1]]).is_lt());
        }
        let pairs: Vec<_> = (0..120)
            .map(|i| (keys[i * 7 % 3].to_string(), Value::Null))
            .collect();
        let Value::Map(sorted) = Value::go_map(pairs) else {
            panic!("맵이 아님");
        };
        assert_eq!(sorted.len(), 120);
    }
}
