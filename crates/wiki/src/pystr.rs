//! 파이썬 문자열 동작 가운데 점검 출력에 드러나는 것들. 글자 범주는 파이썬 3.14의 유니코드 16과 맞춘다.

use unicode_general_category::{get_general_category, GeneralCategory as G};
use unicode_normalization::UnicodeNormalization;

/// 한글을 조합형으로 맞춘다(`unicodedata.normalize("NFC")`).
pub fn nfc(text: &str) -> String {
    text.nfc().collect()
}

/// 파이썬 `str.isspace`가 참인 글자. 러스트의 공백에 `\x1c`~`\x1f`가 더 든다.
pub fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// 파이썬 `str.strip()`.
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// 파이썬 `str.isprintable`이 참인 글자. 기타(C*)와 구분(Z*) 범주는 빼고 ASCII 공백만 둔다.
pub fn is_printable_char(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    !matches!(
        get_general_category(c),
        G::Control
            | G::Format
            | G::Surrogate
            | G::PrivateUse
            | G::Unassigned
            | G::LineSeparator
            | G::ParagraphSeparator
            | G::SpaceSeparator
    )
}

/// 파이썬 `str.isprintable()`.
pub fn is_printable(s: &str) -> bool {
    s.chars().all(is_printable_char)
}

/// 파이썬 `repr(str)`.
pub fn repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            c if c == quote || c == '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c < ' ' || c == '\x7f' => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if c.is_ascii() => out.push(c),
            c if is_printable_char(c) => out.push(c),
            c if (c as u32) <= 0xff => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) <= 0xffff => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(quote);
    out
}

/// 파이썬 `str.splitlines()`. `\n` `\r` `\r\n` `\v` `\f` `\x1c`~`\x1e` `\x85` ` ` ` `에서 자른다.
pub fn splitlines(s: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut iter = s.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        let is_break = matches!(
            c,
            '\n' | '\r'
                | '\x0b'
                | '\x0c'
                | '\x1c'
                | '\x1d'
                | '\x1e'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !is_break {
            continue;
        }
        lines.push(&s[start..i]);
        let mut end = i + c.len_utf8();
        if c == '\r' {
            if let Some(&(j, '\n')) = iter.peek() {
                iter.next();
                end = j + 1;
            }
        }
        start = end;
    }
    if start < s.len() {
        lines.push(&s[start..]);
    }
    lines
}

/// 파이썬 텍스트 모드가 읽을 때 하는 줄바꿈 바꿈(`\r\n`과 `\r`을 `\n`으로).
pub fn universal_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// 글자(코드 포인트) 수.
pub fn len(s: &str) -> usize {
    s.chars().count()
}

/// 앞에서 n글자.
pub fn head(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Go `strings.ToLower`와 같은 소문자. 글자마다 한 글자로 바꾼다. 파이썬 `lower()`는 İ를 두 글자로 바꾼다.
pub fn go_lower(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c == 'İ' {
                'i'
            } else {
                let mut it = c.to_lowercase();
                match (it.next(), it.next()) {
                    (Some(l), None) => l,
                    // 여러 글자로 바뀌는 글자는 파이썬 lower()가 그대로 이어 붙인다
                    _ => c,
                }
            }
        })
        .collect()
}

/// `int(text)`. 앞뒤 공백, 부호, 숫자 사이의 밑줄, 다른 문자 체계의 숫자를 받는다. 너무 큰 값은 부호를 지켜 한도로 자른다.
pub fn parse_int(text: &str) -> Option<i128> {
    let t = strip(text);
    let (neg, digits) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    let mut value: i128 = 0;
    for c in digits.chars() {
        if c == '_' {
            continue;
        }
        let d = c.to_digit(10).or_else(|| decimal_digit(c))?;
        value = value.saturating_mul(10).saturating_add(i128::from(d));
    }
    Some(if neg { -value } else { value })
}

/// 아스키가 아닌 십진 숫자(Nd 범주)의 값. 숫자 0이 놓인 곳에서 센다.
fn decimal_digit(c: char) -> Option<u32> {
    if get_general_category(c) != G::DecimalNumber {
        return None;
    }
    // 십진 숫자는 0부터 9까지 이어 붙은 열 칸이다. 앞 글자를 거슬러 0을 찾는다
    let mut zero = c as u32;
    let mut n = 0;
    while n < 10 {
        let prev = char::from_u32(zero - 1)?;
        if get_general_category(prev) != G::DecimalNumber {
            break;
        }
        zero -= 1;
        n += 1;
    }
    Some((c as u32 - zero) % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repr_follows_python() {
        assert_eq!(repr("a'b"), "\"a'b\"");
        assert_eq!(repr("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(repr("탭\t줄\n\u{7f}\u{200b}"), "'탭\\t줄\\n\\x7f\\u200b'");
        assert_eq!(repr("\u{10ffff}"), "'\\U0010ffff'");
    }

    #[test]
    fn splitlines_matches_python() {
        assert_eq!(splitlines("a\r\nb\rc\u{2028}d\n"), vec!["a", "b", "c", "d"]);
        assert_eq!(splitlines("a\n\nb"), vec!["a", "", "b"]);
        assert!(splitlines("").is_empty());
    }

    #[test]
    fn int_parses_like_python() {
        assert_eq!(parse_int(" +1_0 "), Some(10));
        assert_eq!(parse_int("١٢"), Some(12));
        assert_eq!(parse_int("1__0"), None);
        assert_eq!(parse_int("x"), None);
        assert_eq!(parse_int("-5"), Some(-5));
    }

    #[test]
    fn go_lower_keeps_one_char() {
        assert_eq!(go_lower("İA"), "ia");
    }
}
