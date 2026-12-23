//! Go와 같은 표(`testdata/shellnames/cases.json`, `cases-more.json`)를 읽어 이름과 글의 갈래가 같은지 본다.

use serde_json::Value;
use shellnames::{command_names, dialect};

fn load(name: &str) -> Vec<Value> {
    let path = format!(
        "{}/../../testdata/shellnames/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    match serde_json::from_str(&text) {
        Ok(Value::Array(rows)) => rows,
        other => panic!("{path}: 배열이 아님: {other:?}"),
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap_or_else(|| panic!("배열이 아님: {v}"))
        .iter()
        .map(|s| s.as_str().unwrap_or_default().to_string())
        .collect()
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key]
        .as_str()
        .unwrap_or_else(|| panic!("{key} 없음: {row}"))
}

/// 두 언어가 같아야 하는 사례다.
#[test]
fn cases_match_go() {
    let mut rows = load("cases.json");
    rows.extend(load("cases-more.json"));
    assert!(rows.len() >= 180, "사례가 너무 적음: {}", rows.len());
    let mut bad = Vec::new();
    for row in &rows {
        let script = text(row, "script");
        let (names, note) = (command_names(script), dialect(script).note());
        if names != strings(&row["names"]) || note != text(row, "note") {
            bad.push(format!(
                "{script:?}: 이름 {names:?}, 갈래 {note:?}, 기대 {row}"
            ));
        }
    }
    assert!(bad.is_empty(), "{}개 다름:\n{}", bad.len(), bad.join("\n"));
}

/// Go와 결과가 다른 사례다. Go 쪽 값은 Go 테스트가, Rust 쪽 값은 여기서 굳힌다.
#[test]
fn differences_are_pinned() {
    for row in load("differences.json") {
        let script = text(&row, "script");
        let rust = &row["rust"];
        assert_eq!(command_names(script), strings(&rust["names"]), "{script:?}");
        assert_eq!(dialect(script).note(), text(rust, "note"), "{script:?}");
        assert!(!text(&row, "reason").is_empty(), "{script:?}: 이유가 없음");
    }
}
