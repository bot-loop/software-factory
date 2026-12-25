//! Go가 기대값을 쓴 사례(`testdata/gocompat/*.json`)와 바이트 단위로 같은지 보고, 크레이트가 순수한지 본다.
//!
//! 기대값은 Go 테스트(`internal/localmd/sharedcases_test.go`)가 `UPDATE_FACTORY_CASES=1`일 때만 쓴다.

use std::path::{Path, PathBuf};

use gocompat::yaml_out::{marshal, Value};
use gocompat::{gofmt, json};
use serde_json::Value as Json;

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn load(name: &str) -> Vec<Json> {
    let path = crates_dir().join("../testdata/gocompat").join(name);
    match serde_json::from_str(&read(&path)) {
        Ok(Json::Array(rows)) if !rows.is_empty() => rows,
        other => panic!("{name}: 사례의 배열이 아님: {other:?}"),
    }
}

fn text<'a>(row: &'a Json, key: &str) -> &'a str {
    row[key]
        .as_str()
        .unwrap_or_else(|| panic!("{key} 없음: {row}"))
}

/// 다른 사례를 모두 모아 한꺼번에 보인다.
fn check(diffs: Vec<String>) {
    assert!(
        diffs.is_empty(),
        "{}개 다름:\n{}",
        diffs.len(),
        diffs.join("\n")
    );
}

fn diff(what: &str, got: &str, want: &str) -> Option<String> {
    (got != want).then(|| format!("{what}\n  Rust {got:?}\n  Go   {want:?}"))
}

/// Go 구조체 `frontmatter`의 머리말. 제목과 상태는 늘 쓰고 나머지는 비면 뺀다(`omitempty`).
fn frontmatter(row: &Json) -> Value {
    let mut pairs = Vec::new();
    for key in [
        "title",
        "status",
        "priority",
        "milestone",
        "blocked_by",
        "kind",
    ] {
        match &row[key] {
            Json::Null => {}
            value => pairs.push((key.to_string(), go_value(value))),
        }
    }
    Value::Map(pairs)
}

/// JSON 값을 Go가 `any`로 푼 값으로 바꾼다. 맵은 Go 맵이라 열쇠를 정렬한다.
fn go_value(v: &Json) -> Value {
    match v {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => Value::Int(i),
            (None, Some(f)) => Value::Float(f),
            _ => panic!("수가 아님: {n}"),
        },
        Json::String(s) => Value::Str(s.clone()),
        Json::Array(items) => Value::Seq(items.iter().map(go_value).collect()),
        Json::Object(map) => {
            Value::go_map(map.iter().map(|(k, v)| (k.clone(), go_value(v))).collect())
        }
    }
}

#[test]
fn yaml_out_matches_go() {
    let mut diffs = Vec::new();
    for row in load("frontmatter.json") {
        diffs.extend(diff(
            text(&row, "title"),
            &marshal(&frontmatter(&row)),
            text(&row, "yaml"),
        ));
    }
    for row in load("yaml.json") {
        diffs.extend(diff(
            text(&row, "name"),
            &marshal(&go_value(&row["value"])),
            text(&row, "yaml"),
        ));
    }
    check(diffs);
}

/// 안전장치가 보는 제목이 사례에서 빠지지 않게 한다.
#[test]
fn yaml_cases_cover_quoting() {
    let rows = load("frontmatter.json");
    let titles: Vec<&str> = rows.iter().map(|r| text(r, "title")).collect();
    for must in ["a: b", "it's", "yes", "12", "1.5", "", "첫 줄\n둘째 줄"] {
        assert!(titles.contains(&must), "제목 {must:?}의 사례가 없음");
    }
    assert!(titles.iter().any(|t| t.starts_with('"')));
}

#[test]
fn duration_text_matches_go() {
    check(
        load("duration.json")
            .iter()
            .filter_map(|row| {
                let nanos = row["nanos"].as_i64().expect("nanos가 정수가 아님");
                diff(
                    &nanos.to_string(),
                    &gofmt::duration(nanos),
                    text(row, "text"),
                )
            })
            .collect(),
    );
}

#[test]
fn to_lower_matches_go() {
    check(
        load("lower.json")
            .iter()
            .filter_map(|row| {
                let input = text(row, "text");
                diff(input, &gofmt::to_lower(input), text(row, "lower"))
            })
            .collect(),
    );
}

#[test]
fn json_matches_go() {
    let mut diffs = Vec::new();
    for row in load("json.json") {
        let value = &row["value"];
        for (key, got) in [
            ("compact", json::compact(value)),
            ("marshal", json::marshal(value).expect("쓰지 못함")),
            ("indented", json::marshal_indent(value).expect("쓰지 못함")),
        ] {
            diffs.extend(diff(
                &format!("{} {key}", text(&row, "name")),
                &got,
                text(&row, key),
            ));
        }
    }
    check(diffs);
}

/// 순수한 크레이트의 소스에 나오면 안 되는 이름이다. 공백을 지운 소스에서 찾는다.
/// 묶은 `use`와 별명은 경로를 숨기므로 표준 라이브러리에서는 아예 쓰지 않는다.
const FORBIDDEN: &[&str] = &[
    "std::fs",
    "std::process",
    "std::net",
    "std::env",
    "std::thread",
    "std::os",
    "std::path",
    "std::time",
    "std::{",
    "std::*",
    "usestdas",
    "use::stdas",
    "externcrate",
    "stdin(",
    "stdout(",
    "stderr(",
    "io::copy",
    "io::{",
    "io::*",
    "println!",
    "print!",
    "dbg!",
    "SystemTime",
    "Instant::now",
    "Zoned::now",
    "Timestamp::now",
    "reqwest",
    "rustix",
    "rusqlite",
    "libc::",
];

fn forbidden_names(source: &str) -> Vec<&'static str> {
    let code: String = source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    FORBIDDEN
        .iter()
        .copied()
        .filter(|name| code.contains(name))
        .collect()
}

fn sources(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    let mut out = Vec::new();
    for entry in entries {
        let path = entry.expect("폴더를 읽지 못함").path();
        if path.is_dir() {
            out.extend(sources(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    out
}

/// `[dependencies]`에 적은 크레이트 이름이다.
fn dependencies(manifest: &str) -> Vec<String> {
    manifest
        .lines()
        .skip_while(|line| *line != "[dependencies]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| Some(line.split_once('=')?.0.trim().to_string()))
        .collect()
}

/// `gocompat`과 `shellnames`는 파일, 프로세스, 네트워크, 환경변수, 시계를 모른다.
#[test]
fn gocompat_has_no_io() {
    for (name, at_least, allowed) in [
        (
            "gocompat",
            6,
            &[
                "serde",
                "serde_json",
                "saphyr-parser",
                "unicode-general-category",
            ][..],
        ),
        ("shellnames", 3, &["brush-parser"][..]),
    ] {
        let root = crates_dir().join(name);
        let files = sources(&root.join("src"));
        assert!(files.len() >= at_least, "{name}: 소스 {files:?}만 찾음");
        for file in files {
            let found = forbidden_names(&read(&file));
            assert!(found.is_empty(), "{}: {found:?}", file.display());
        }
        // 새 의존성은 입출력을 하는지 확인한 뒤 여기에 더한다
        let manifest = read(&root.join("Cargo.toml"));
        for dep in dependencies(&manifest) {
            assert!(
                allowed.contains(&dep.as_str()),
                "{name}: 새 의존성 {dep}. 입출력을 하지 않는 크레이트인지 확인해야 함"
            );
        }
        assert!(
            !manifest.contains("dependencies."),
            "{name}: 의존성은 [dependencies] 표 하나에 적음"
        );
        assert!(!root.join("build.rs").exists(), "{name}: build.rs가 있음");
    }
}

/// 찾기가 헛돌지 않는지 입출력을 하는 글과 크레이트로 본다.
#[test]
fn forbidden_names_are_found() {
    for source in [
        "use std::fs;",
        "let t = std :: fs::read(p)?;",
        "use std::{\n    fs, io,\n};",
        "let now = SystemTime::now();",
        "eprintln!(\"x\");",
        "Command::new(\"git\"); use std::process::Command;",
    ] {
        assert!(!forbidden_names(source).is_empty(), "{source}");
    }
    assert!(forbidden_names("// std::fs를 쓰지 않는다\nuse std::io;").is_empty());
    let store = read(&crates_dir().join("ontology/src/store.rs"));
    assert!(!forbidden_names(&store).is_empty());
}
