//! `-json`으로 내는 객체의 모양이다. 글로 쓰는 규칙은 `gocompat::json`에 있다.

use std::collections::BTreeMap;

use serde::Serialize;

pub use gocompat::json::{compact, pretty};

use crate::store::Related;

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
