//! `-json` 출력의 모양. Go `encoding/json`(HTML 이스케이프 끔, 들여쓰기 두 칸)과 바이트 단위로 같게 쓴다.
//!
//! `serde_json`의 기본 출력과 다른 점은 둘이다. U+2028과 U+2029를 ` `, ` `로 쓰고,
//! 실수를 Go처럼(지수가 -6 미만이거나 21 이상일 때만 `e` 꼴로) 쓴다.

use std::collections::BTreeMap;
use std::io;

use serde::Serialize;
use serde_json::ser::{CompactFormatter, Formatter, PrettyFormatter};

use crate::gofmt::json_float;
use crate::store::Related;

/// 안쪽 포맷터에 맡기되 글자와 실수 쓰는 방법만 바꾼다.
struct GoFormatter<F> {
    inner: F,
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
        if !fragment.contains(['\u{2028}', '\u{2029}']) {
            return w.write_all(fragment.as_bytes());
        }
        let mut out = String::with_capacity(fragment.len() + 8);
        for c in fragment.chars() {
            match c {
                '\u{2028}' => out.push_str("\\u2028"),
                '\u{2029}' => out.push_str("\\u2029"),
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

fn encode<T: Serialize, F: Formatter>(value: &T, formatter: F) -> String {
    let mut buf = Vec::new();
    let mut ser =
        serde_json::Serializer::with_formatter(&mut buf, GoFormatter { inner: formatter });
    if value.serialize(&mut ser).is_err() {
        return "null\n".to_string();
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    text.push('\n');
    text
}

/// 들여쓰기 두 칸의 JSON과 줄바꿈 하나. Go의 `enc.SetIndent("", "  ")`.
pub fn pretty<T: Serialize>(value: &T) -> String {
    encode(value, PrettyFormatter::with_indent(b"  "))
}

/// 한 줄 JSON과 줄바꿈 하나. 오류와 `version`이 쓴다.
pub fn compact<T: Serialize>(value: &T) -> String {
    encode(value, CompactFormatter)
}

fn is_empty(s: &str) -> bool {
    s.is_empty()
}

/// `-json`으로 내는 객체 하나다. `links`는 show만 채운다.
#[derive(Serialize)]
pub struct ObjectJson {
    #[serde(skip_serializing_if = "is_empty")]
    pub project: String,
    pub key: String,
    pub properties: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<Related>>,
}

/// `-json`으로 내는 count의 한 줄이다. 열 하나일 때.
#[derive(Serialize)]
pub struct TallyJson {
    #[serde(skip_serializing_if = "is_empty")]
    pub project: String,
    pub value: String,
    pub count: i64,
    #[serde(flatten)]
    pub stat: Option<StatJson>,
}

/// 열을 둘 이상 준 count의 한 줄이다. `values`는 명령에 적은 열의 순서다.
#[derive(Serialize)]
pub struct TalliesJson {
    #[serde(skip_serializing_if = "is_empty")]
    pub project: String,
    pub values: Vec<String>,
    pub count: i64,
    #[serde(flatten)]
    pub stat: Option<StatJson>,
}

/// `-stat`을 준 count의 줄에 붙는 요약이다. 값이 없는 묶음은 넷 모두 null이다.
#[derive(Serialize, Default)]
pub struct StatJson {
    pub min: Option<f64>,
    pub median: Option<f64>,
    pub max: Option<f64>,
    pub total: Option<f64>,
}

#[derive(Serialize)]
pub struct DerivedJson {
    pub name: String,
    pub of: String,
    pub agg: String,
    pub property: String,
    #[serde(rename = "where")]
    pub where_: Vec<String>,
}

#[derive(Serialize)]
pub struct LinkJson {
    pub name: String,
    pub column: String,
    pub to: String,
}

/// `-json types`의 원소, 곧 객체 종류 하나다. 키는 늘 있고 빈 값은 `[]`, `{}`, `""`이다.
#[derive(Serialize)]
pub struct TypeJson {
    #[serde(rename = "type")]
    pub kind: String,
    pub table: String,
    pub key: String,
    pub properties: Vec<String>,
    pub times: Vec<String>,
    pub numbers: Vec<String>,
    pub descriptions: BTreeMap<String, String>,
    pub segments: BTreeMap<String, Vec<String>>,
    pub derived: Vec<DerivedJson>,
    pub durations: BTreeMap<String, String>,
    pub links: Vec<LinkJson>,
}

#[derive(Serialize)]
pub struct QueryJson {
    pub name: String,
    pub description: String,
    pub params: BTreeMap<String, String>,
    pub args: Vec<String>,
}

#[derive(Serialize)]
pub struct ActionJson {
    pub name: String,
    pub description: String,
    pub on: String,
    pub when: Vec<String>,
    pub command: String,
    #[serde(skip_serializing_if = "is_empty")]
    pub latest_per: String,
}

/// `version -json`.
#[derive(Serialize)]
pub struct VersionJson {
    pub version: String,
    pub json_contract: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_matches_go_indent_and_escapes() {
        let mut props = BTreeMap::new();
        props.insert("b".to_string(), "a<b>&\"\u{2028}\u{1}\t".to_string());
        props.insert("a".to_string(), String::new());
        let o = ObjectJson {
            project: String::new(),
            key: "1".into(),
            properties: props,
            links: None,
        };
        assert_eq!(
            pretty(&vec![o]),
            "[\n  {\n    \"key\": \"1\",\n    \"properties\": {\n      \"a\": \"\",\n      \"b\": \"a<b>&\\\"\\u2028\\u0001\\t\"\n    }\n  }\n]\n"
        );
    }

    #[test]
    fn empty_collections_stay_compact() {
        assert_eq!(pretty(&Vec::<ObjectJson>::new()), "[]\n");
        let q = QueryJson {
            name: "n".into(),
            description: "d".into(),
            params: BTreeMap::new(),
            args: vec![],
        };
        assert_eq!(
            pretty(&vec![q]),
            "[\n  {\n    \"name\": \"n\",\n    \"description\": \"d\",\n    \"params\": {},\n    \"args\": []\n  }\n]\n"
        );
    }

    #[test]
    fn stat_fields_follow_count_and_null_when_empty() {
        let t = TallyJson {
            project: "p".into(),
            value: "v".into(),
            count: 2,
            stat: Some(StatJson {
                min: Some(1.0),
                median: Some(1.5),
                max: None,
                total: Some(1e21),
            }),
        };
        assert_eq!(
            compact(&t),
            "{\"project\":\"p\",\"value\":\"v\",\"count\":2,\"min\":1,\"median\":1.5,\"max\":null,\"total\":1e+21}\n"
        );
    }

    #[test]
    fn version_and_error_are_one_line() {
        let v = VersionJson {
            version: "v1".into(),
            json_contract: 1,
        };
        assert_eq!(compact(&v), "{\"version\":\"v1\",\"json_contract\":1}\n");
        let e: BTreeMap<&str, &str> = BTreeMap::from([("error", "a<b>\n")]);
        assert_eq!(compact(&e), "{\"error\":\"a<b>\\n\"}\n");
    }
}
