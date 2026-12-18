//! Go 표준 라이브러리가 찍는 모양을 그대로 내는 순수 함수들.
//! 출력이 바이트 단위로 같아야 하므로 `%q`, `fmt.Sprint(float64)`, `strconv.FormatFloat`, `encoding/csv`를 따로 옮겼다.

/// Go의 `strconv.Quote`와 같은 글자 이스케이프다. `%q`가 쓴다.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{b}' => out.push_str("\\v"),
            c if is_print(c) => out.push(c),
            c if (c as u32) < 0x80 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) < 0x10000 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push('"');
    out
}

/// Go의 `unicode.IsPrint`에 가깝게 만든 판정이다. 제어 문자, 공백류(일반 공백 제외), 서식 문자, 사설 영역은 찍지 않는 글자로 본다.
fn is_print(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    let u = c as u32;
    !matches!(u,
        0xad | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x180e
        | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x206f
        | 0xfeff | 0xfff9..=0xfffb | 0xe000..=0xf8ff | 0xf0000..=0x10ffff)
}

/// 백분율 등에 쓰는 `math.Round`다. 0에서 먼 쪽으로 반올림한다.
pub fn round_half_away(v: f64) -> f64 {
    v.round()
}

/// `strconv.FormatFloat(v, 'f', -1, 64)`. 지수 없이 가장 짧은 십진 표기다.
pub fn format_float_f(v: f64) -> String {
    format!("{v}")
}

/// `fmt.Sprint(float64)`. `%g`의 가장 짧은 표기이고 지수가 -4보다 작거나 6 이상일 때 `e` 꼴이다.
pub fn sprint_float(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.to_string();
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0" } else { "0" }.to_string();
    }
    let (digits, exp) = shortest_digits(v.abs());
    let sign = if v < 0.0 { "-" } else { "" };
    // 가장 짧은 표기의 %g는 지수가 -4 미만이거나 6 이상이면 e 꼴이다
    if !(-4..6).contains(&exp) {
        let mut mant = digits[..1].to_string();
        if digits.len() > 1 {
            mant.push('.');
            mant.push_str(&digits[1..]);
        }
        let esign = if exp < 0 { '-' } else { '+' };
        return format!("{sign}{mant}e{esign}{:02}", exp.abs());
    }
    format!("{sign}{}", plain_from_digits(&digits, exp))
}

/// 가장 짧은 십진 숫자열과 10진 지수(첫 자리 기준)를 돌려준다. 0.5는 ("5", -1).
fn shortest_digits(v: f64) -> (String, i32) {
    let s = format!("{v:e}");
    let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    (digits, exp.parse().unwrap_or(0))
}

fn plain_from_digits(digits: &str, exp: i32) -> String {
    if exp < 0 {
        format!("0.{}{}", "0".repeat((-exp - 1) as usize), digits)
    } else if digits.len() as i32 > exp + 1 {
        let (a, b) = digits.split_at((exp + 1) as usize);
        format!("{a}.{b}")
    } else {
        format!(
            "{digits}{}",
            "0".repeat((exp + 1 - digits.len() as i32) as usize)
        )
    }
}

/// `encoding/json`이 실수를 찍는 모양이다. 지수가 -6 미만이거나 21 이상이면 `e` 꼴이고 `e-09`는 `e-9`로 줄인다.
pub fn json_float(v: f64) -> String {
    let abs = v.abs();
    if abs != 0.0 && !(1e-6..1e21).contains(&abs) {
        let (digits, exp) = shortest_digits(abs);
        let mut mant = digits[..1].to_string();
        if digits.len() > 1 {
            mant.push('.');
            mant.push_str(&digits[1..]);
        }
        let sign = if v < 0.0 { "-" } else { "" };
        let esign = if exp < 0 { "-" } else { "+" };
        return format!("{sign}{mant}e{esign}{}", exp.abs());
    }
    if v == 0.0 && v.is_sign_negative() {
        return "-0".to_string();
    }
    format_float_f(v)
}

/// `strings.Join(strings.Fields(v), " ")`. 줄바꿈과 탭을 포함한 공백 덩어리를 공백 하나로 줄인다.
pub fn one_line(v: &str) -> String {
    v.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `encoding/csv.Writer`가 한 줄을 쓰는 모양이다. 쉼표는 `,`, 줄 끝은 `\n`이다.
pub fn csv_record(fields: &[String]) -> String {
    let mut out = String::new();
    for (n, f) in fields.iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        if !field_needs_quotes(f) {
            out.push_str(f);
            continue;
        }
        out.push('"');
        for c in f.chars() {
            if c == '"' {
                out.push_str("\"\"");
            } else {
                out.push(c);
            }
        }
        out.push('"');
    }
    out.push('\n');
    out
}

fn field_needs_quotes(f: &str) -> bool {
    if f.is_empty() {
        return false;
    }
    if f == "\\." {
        return true;
    }
    if f.contains([',', '"', '\r', '\n']) {
        return true;
    }
    f.chars().next().is_some_and(char::is_whitespace)
}

/// `=`, `+`, `-`, `@`, 탭, CR로 시작하는 글자 값 앞에 `'`를 붙인다. 스프레드시트가 수식으로 읽지 않게 한다.
pub fn csv_text(values: &[String], is_text: impl Fn(usize) -> bool) -> Vec<String> {
    values
        .iter()
        .enumerate()
        .map(|(i, v)| match v.as_bytes().first() {
            Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r') if is_text(i) => format!("'{v}"),
            _ => v.clone(),
        })
        .collect()
}

/// Go `syscall.Errno`의 글자다. 파일을 못 여는 오류 문구에 쓴다.
pub fn errno_text(code: i32) -> Option<&'static str> {
    Some(match code {
        1 => "operation not permitted",
        2 => "no such file or directory",
        5 => "input/output error",
        13 => "permission denied",
        17 => "file exists",
        20 => "not a directory",
        21 => "is a directory",
        22 => "invalid argument",
        24 => "too many open files",
        26 => "text file busy",
        28 => "no space left on device",
        30 => "read-only file system",
        62 => "too many levels of symbolic links",
        63 => "file name too long",
        _ => return None,
    })
}

/// `os.Open` 같은 호출이 돌려주는 `PathError`의 글자: `<동작> <경로>: <까닭>`.
pub fn path_error(op: &str, path: &str, e: &std::io::Error) -> String {
    let why = e
        .raw_os_error()
        .and_then(errno_text)
        .map(str::to_string)
        .unwrap_or_else(|| e.to_string().to_lowercase());
    format!("{op} {path}: {why}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprint_float_matches_go() {
        let cases = [
            (1.0, "1"),
            (2.5, "2.5"),
            (100000.0, "100000"),
            (123456789.0, "1.23456789e+08"),
            (1e6, "1e+06"),
            (1e20, "1e+20"),
            (1e21, "1e+21"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (-0.0, "-0"),
            (1.2345678901234, "1.2345678901234"),
        ];
        for (v, want) in cases {
            assert_eq!(sprint_float(v), want, "{v}");
        }
    }

    #[test]
    fn json_float_matches_go() {
        assert_eq!(json_float(1.0), "1");
        assert_eq!(json_float(0.5), "0.5");
        assert_eq!(json_float(100.0), "100");
        assert_eq!(json_float(1e21), "1e+21");
        assert_eq!(json_float(1e-7), "1e-7");
        assert_eq!(json_float(1e-6), "0.000001");
    }

    #[test]
    fn quote_escapes_like_go() {
        assert_eq!(quote("a\"b\\c\n\t"), "\"a\\\"b\\\\c\\n\\t\"");
        assert_eq!(quote("한글 ok"), "\"한글 ok\"");
        assert_eq!(quote("\u{1}\u{7f}"), "\"\\x01\\x7f\"");
        assert_eq!(quote("\u{2028}"), "\"\\u2028\"");
    }

    #[test]
    fn csv_quotes_like_go() {
        let rec = |f: &[&str]| csv_record(&f.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(rec(&["a", "b,c", "d\"e", ""]), "a,\"b,c\",\"d\"\"e\",\n");
        assert_eq!(
            rec(&[" lead", "x\ny", "\\."]),
            "\" lead\",\"x\ny\",\"\\.\"\n"
        );
        assert_eq!(rec(&["", ""]), ",\n");
    }

    #[test]
    fn csv_text_guards_formulas() {
        let v: Vec<String> = ["=1+1", "+x", "-y", "@z", "\tq", "\rr", "ok", "", "1-2"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let got = csv_text(&v, |_| true);
        assert_eq!(got[0], "'=1+1");
        assert_eq!(got[4], "'\tq");
        assert_eq!(got[6], "ok");
        assert_eq!(got[8], "1-2");
        assert_eq!(csv_text(&v, |i| i != 0)[0], "=1+1");
    }

    #[test]
    fn one_line_collapses_whitespace() {
        assert_eq!(one_line("a\tb\n c  d "), "a b c d");
        assert_eq!(one_line(""), "");
    }
}
