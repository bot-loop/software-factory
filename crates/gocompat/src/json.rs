//! Go `encoding/json`과 바이트 단위로 같은 JSON 쓰기.
//!
//! `serde_json`의 기본 출력과 다른 점은 셋이다. U+2028과 U+2029를 `\u2028`, `\u2029`로 쓰고,
//! 실수를 Go처럼(지수가 -6 미만이거나 21 이상일 때만 `e` 꼴로) 쓰고,
//! `marshal`과 `marshal_indent`는 `<`, `>`, `&`도 이스케이프한다.
//! 구조체의 키는 적은 순서, 맵의 키는 글자순이다. 맵은 `BTreeMap`이나 `serde_json::Value`로 준다.
//! 무한대와 NaN은 `null`로 쓴다. Go는 오류를 내므로 부르는 쪽이 넣지 않아야 한다.

use std::io;

use serde::Serialize;
use serde_json::ser::{CompactFormatter, Formatter, PrettyFormatter};

use crate::gofmt::json_float;

/// 안쪽 포맷터에 맡기되 글자와 실수 쓰는 방법만 바꾼다.
struct GoFormatter<F> {
    inner: F,
    /// `<`, `>`, `&`도 이스케이프하는지. Go `SetEscapeHTML`.
    html: bool,
}

impl<F: Formatter> Formatter for GoFormatter<F> {
    fn write_f64<W: ?Sized + io::Write>(&mut self, w: &mut W, value: f64) -> io::Result<()> {
        w.write_all(json_float(value).as_bytes())
    }

    fn write_string_fragment<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        let mut out = String::with_capacity(fragment.len() + 8);
        for c in fragment.chars() {
            match c {
                '\u{2028}' => out.push_str("\\u2028"),
                '\u{2029}' => out.push_str("\\u2029"),
                '<' if self.html => out.push_str("\\u003c"),
                '>' if self.html => out.push_str("\\u003e"),
                '&' if self.html => out.push_str("\\u0026"),
                c => out.push(c),
            }
        }
        w.write_all(out.as_bytes())
    }

    fn begin_array<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.inner.begin_array(w)
    }

    fn end_array<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.inner.end_array(w)
    }

    fn begin_array_value<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.inner.begin_array_value(w, first)
    }

    fn end_array_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.inner.end_array_value(w)
    }

    fn begin_object<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.inner.begin_object(w)
    }

    fn end_object<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.inner.end_object(w)
    }

    fn begin_object_key<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.inner.begin_object_key(w, first)
    }

    fn end_object_key<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.inner.end_object_key(w)
    }

    fn begin_object_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.inner.begin_object_value(w)
    }

    fn end_object_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.inner.end_object_value(w)
    }
}

fn encode<T: Serialize, F: Formatter>(
    value: &T,
    inner: F,
    html: bool,
) -> serde_json::Result<String> {
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, GoFormatter { inner, html });
    value.serialize(&mut ser)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn line<T: Serialize, F: Formatter>(value: &T, inner: F) -> String {
    let mut text = encode(value, inner, false).unwrap_or_else(|_| "null".to_string());
    text.push('\n');
    text
}

/// 들여쓰기 두 칸의 JSON과 줄바꿈 하나. Go의 `enc.SetEscapeHTML(false)`와 `enc.SetIndent("", "  ")`.
pub fn pretty<T: Serialize>(value: &T) -> String {
    line(value, PrettyFormatter::with_indent(b"  "))
}

/// 한 줄 JSON과 줄바꿈 하나. Go의 `enc.SetEscapeHTML(false)`.
pub fn compact<T: Serialize>(value: &T) -> String {
    line(value, CompactFormatter)
}

/// `json.Marshal`. HTML 이스케이프를 켠 한 줄이고 끝에 줄바꿈이 없다. 해시를 셀 때 쓴다.
pub fn marshal<T: Serialize>(value: &T) -> serde_json::Result<String> {
    encode(value, CompactFormatter, true)
}

/// `json.MarshalIndent(v, "", "  ")`. HTML 이스케이프를 켜고 끝에 줄바꿈이 없다.
pub fn marshal_indent<T: Serialize>(value: &T) -> serde_json::Result<String> {
    encode(value, PrettyFormatter::with_indent(b"  "), true)
}
