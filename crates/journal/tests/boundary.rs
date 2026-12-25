//! 크레이트 경계. Rust에서 저널에 쓰는 길이 `journal`의 `writer.rs`와 `core.rs`뿐인지 소스와 의존성으로 본다.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// 이름을 바꾼 의존성(`package = "journal"`)과 대상별 의존성까지 잡도록 `Cargo.toml`은 cargo가 읽게 한다.
fn workspace_packages() -> Vec<Value> {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--offline", "--format-version=1"])
        .current_dir(crates_dir())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: Value = serde_json::from_slice(&out.stdout).unwrap();
    meta["packages"].as_array().unwrap().clone()
}

fn dependents(packages: &[Value], on: &str) -> Vec<String> {
    packages
        .iter()
        .filter(|p| {
            let deps = p["dependencies"].as_array().unwrap();
            deps.iter().any(|d| d["name"] == on)
        })
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect()
}

/// 소스에 이름이 나오는 파일이다. 줄 전체가 주석인 줄은 뺀다.
fn files_naming(krate: &str, name: &str) -> Vec<String> {
    let src = crates_dir().join(krate).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(!files.is_empty(), "{}", src.display());
    let named = |path: &PathBuf| {
        let text = fs::read_to_string(path).unwrap();
        let mut code = text.lines().filter(|l| !l.trim_start().starts_with("//"));
        code.any(|line| line.contains(name))
    };
    let mut found: Vec<String> = files
        .iter()
        .filter(|path| named(path))
        .map(|path| path.strip_prefix(&src).unwrap().display().to_string())
        .collect();
    found.sort();
    found
}

/// 실행 표는 팩토리만 쓴다. 데몬은 저널을 읽고 자기 표(`daemon_samples`, `hook_events`)에만 쓴다.
#[test]
fn factoryd_does_not_use_the_core_journal() {
    let none: [&str; 0] = [];
    assert_eq!(files_naming("factoryd", "CoreJournal"), none);
    assert_eq!(files_naming("factoryd", "journal::*"), none);
    // 찾는 방법이 듣는지: 데몬이 쓰는 이름과 팩토리의 `CoreJournal`은 나와야 한다
    assert!(!files_naming("factoryd", "journal::").is_empty());
    assert_eq!(
        files_naming("factory", "CoreJournal"),
        ["pipeline/recorder.rs"]
    );
}

#[test]
fn only_factory_and_factoryd_depend_on_journal() {
    let packages = workspace_packages();
    let manifests = fs::read_dir(crates_dir())
        .unwrap()
        .filter(|e| e.as_ref().unwrap().path().join("Cargo.toml").exists())
        .count();
    assert_eq!(packages.len(), manifests, "읽지 않은 crates/*/Cargo.toml");
    assert!(packages.iter().any(|p| p["name"] == "journal"));
    // 찾는 방법이 듣는지: SQLite를 쓰는 크레이트는 나와야 한다
    let sqlite = dependents(&packages, "rusqlite");
    assert!(sqlite.contains(&"ontology".to_string()), "{sqlite:?}");

    let mut found = dependents(&packages, "journal");
    // 테스트에서만 쓰는 크레이트다. 두 구현의 저널을 읽어 견준다
    found.retain(|name| name != "parity");
    found.sort();
    assert_eq!(found, ["factory", "factoryd"]);
}

/// 쓰기 연결을 여는 글. `OpenFlags`의 기본값은 읽기·쓰기·만들기다.
const WRITABLE: &[&str] = &[
    "SQLITE_OPEN_READ_WRITE",
    "SQLITE_OPEN_CREATE",
    "Connection::open(",
    "OpenFlags::default(",
    "OpenFlags::from_bits",
    "OpenFlags::all(",
];

/// 쓰기 연결을 여는 줄. 주석과 `#[cfg(test)] mod … { … }`은 뺀다. 모듈의 끝은 rustfmt대로 첫 칸의 `}`다.
fn writable_opens(src: &str) -> Vec<String> {
    let mut hits = Vec::new();
    let mut lines = src.lines().peekable();
    while let Some(line) = lines.next() {
        if line == "#[cfg(test)]"
            && lines
                .peek()
                .is_some_and(|l| l.starts_with("mod ") && l.ends_with('{'))
        {
            for l in lines.by_ref() {
                if l == "}" {
                    break;
                }
            }
            continue;
        }
        let code = line.trim_start();
        if !code.starts_with("//") && WRITABLE.iter().any(|w| code.contains(w)) {
            hits.push(code.to_string());
        }
    }
    hits
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn only_journal_opens_writable_connections() {
    let mut writers = Vec::new();
    let mut offenders = Vec::new();
    for krate in fs::read_dir(crates_dir()).unwrap() {
        let src = krate.unwrap().path().join("src");
        if !src.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        assert!(!files.is_empty(), "{}", src.display());
        for file in files {
            let hits = writable_opens(&fs::read_to_string(&file).unwrap());
            if hits.is_empty() {
                continue;
            }
            let allowed = ["core.rs", "writer.rs"]
                .into_iter()
                .find(|name| file.ends_with(Path::new("journal/src").join(name)));
            match allowed {
                Some(name) => writers.push(name),
                None => offenders.push((file, hits)),
            }
        }
    }
    assert!(offenders.is_empty(), "{offenders:#?}");
    // 찾는 글이 낡아 아무것도 못 잡게 되면 여기서 드러난다
    writers.sort_unstable();
    assert_eq!(writers, ["core.rs", "writer.rs"]);
}

#[test]
fn writable_open_search_skips_only_test_modules_and_comments() {
    let src = "\
// Connection::open(주석)
let a = Connection::open(path);
#[cfg(test)]
mod tests {
    fn f() { Connection::open(테스트); }
}
let b = OpenFlags::default();
#[cfg(test)]
use rusqlite::Connection;
let c = SQLITE_OPEN_READ_WRITE;
let d = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY);
";
    assert_eq!(
        writable_opens(src),
        [
            "let a = Connection::open(path);",
            "let b = OpenFlags::default();",
            "let c = SQLITE_OPEN_READ_WRITE;"
        ]
    );
}
