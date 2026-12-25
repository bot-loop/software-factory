//! `wiki_check`와 `wiki_search`: 위키 저장소를 읽기만 한다. 원본을 등록하는 점검과 파일을 받는 점검은 열지 않는다.

use std::fs;
use std::path::{Path, PathBuf};

use ::wiki::cli::{cli, Env};
use ::wiki::date;
use ::wiki::fsio::Disk;
use ::wiki::pystr;
use ::wiki::search::{self as pages, Page, Query};
use ::wiki::store::{Entry, Kind, ReadOnly, Store};
use redact::Redactor;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{Code, ReadState, ToolError, MAX_CHARS};
use crate::outgoing::Outgoing;

/// 검색 결과의 한 줄.
const LINE_CHARS: usize = 200;
const MAX_LIMIT: i64 = 50;
/// 검색에서 읽지 않은 파일의 목록이 쓰는 글자 수. 나머지는 찾은 페이지가 쓴다.
const SKIPPED_CHARS: usize = 4_000;
/// 읽는 파일의 크기 상한. 넘으면 점검은 오류를, 검색은 `skipped`를 낸다.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// 점검의 종류. 쓰는 점검과 파일을 받는 점검은 넣지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    /// 구조 검사: 머리말, 링크, 목차, 원본 목록
    Structure,
    /// 근거로 쓰이지 않은 원본
    Uncited,
    /// 근거 페이지가 승인 뒤에 고쳐진 규범
    StaleNorms,
    /// 여러 실행에서 되풀이됐는데 페이지가 없는 리뷰 지적
    RepeatedFindings,
    /// 폐기 후보 규범
    RetireCandidates,
    /// 페이지에 적힌 어긋나는 것
    Conflicts,
    /// 여러 페이지에 나온 비슷한 규범 후보
    Candidates,
    /// 원본보다 긴 요약
    Compression,
    /// 본문이나 제목이 거의 같은 페이지
    Similar,
    /// 목차 말고 가리키는 페이지가 없는 관찰 페이지
    Orphans,
    /// 오래 고치지 않았고 쓰이지 않는 관찰 페이지
    Cold,
    /// 페이지보다 나중에 들어와 그 제목을 언급하는 원본
    NewerSources,
    /// 대체된 페이지와 대신하는 페이지
    Superseded,
    /// 근거를 모두 약한 방식으로 읽은 규범
    WeakNorms,
    /// 다시 볼 날이 지난 페이지
    Overdue,
    /// 한 일감에 함께 들어가는 규범
    CoTrigger,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckInput {
    /// 돌릴 점검
    pub check: Check,
    /// cold에만. 이 날수 이상 고치지 않은 페이지를 찾는다. 안 적으면 180
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub days: Option<i64>,
    /// retire_candidates에만. lint.py의 --since-days다. 쓰인 규범의 목록과 함께 볼 때만 쓰는 값이라 이 도구의 결과는 바뀌지 않는다
    #[serde(default)]
    pub since_days: Option<i64>,
    /// co_trigger에만. 함께 들어가는 규범의 바이트 예산. 안 적으면 8000이고 0 이하면 예산을 보지 않는다
    #[serde(default)]
    pub max_bytes: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    All,
    Wiki,
    Norms,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchInput {
    /// 찾을 낱말. 공백으로 나눠 8개까지이고 모두 든 페이지만 나온다
    #[schemars(length(min = 1, max = 200))]
    pub query: String,
    /// 찾을 곳
    #[serde(default, rename = "in")]
    pub scope: Scope,
    /// 페이지 수. total은 이 값과 상관없이 전체 수다
    #[serde(default = "default_limit")]
    #[schemars(range(min = 1, max = 50))]
    pub limit: i64,
}

fn default_limit() -> i64 {
    10
}

pub fn check(state: &ReadState, input: &CheckInput) -> Result<Outgoing, ToolError> {
    let options = options(input)?;
    let mut st = Confined::open(state)?;
    let mut args = vec!["--root".to_string(), state.wiki.display().to_string()];
    args.extend(options);

    let mut env = Env {
        today: date::today(),
        stdin: &mut || Err("표준 입력을 받지 않음".to_string()),
    };
    let (out, err, code) = cli(&args, &mut st, &mut env);
    if !err.is_empty() {
        return Err(unavailable(err.trim()));
    }
    // 파일 이름에 줄바꿈이 있으면 여러 줄 비밀값이 줄로 나뉜다. 나누기 전에 가린다
    let out = state.redactor.text(&out);
    let lines: Vec<&str> = out.split_terminator('\n').collect();
    let answer = json!({"found": code == 1, "lines": lines});
    Ok(Outgoing::new(&state.redactor, answer).cut("lines", MAX_CHARS))
}

/// `lint.py`의 옵션. 값은 `=`로 붙여 음수도 값으로 읽히게 한다.
fn options(input: &CheckInput) -> Result<Vec<String>, ToolError> {
    let CheckInput {
        check,
        days,
        since_days,
        max_bytes,
    } = *input;
    let refuse = |message: String| Err(ToolError::new(Code::BadInput, message));
    for (name, value, owner, owner_name) in [
        ("days", days, Check::Cold, "cold"),
        (
            "since_days",
            since_days,
            Check::RetireCandidates,
            "retire_candidates",
        ),
        ("max_bytes", max_bytes, Check::CoTrigger, "co_trigger"),
    ] {
        if value.is_some() && check != owner {
            return refuse(format!("{name}는 {owner_name} 점검에만 적음"));
        }
    }
    if let Some(days) = days.filter(|d| *d < 1) {
        return refuse(format!("days는 1 이상임: {days}"));
    }

    let option = match check {
        Check::Structure => return Ok(Vec::new()),
        Check::Uncited => "--uncited",
        Check::StaleNorms => "--stale-norms",
        Check::RepeatedFindings => "--repeated-findings",
        Check::RetireCandidates => "--retire-candidates",
        Check::Conflicts => "--conflicts",
        Check::Candidates => "--candidates",
        Check::Compression => "--compression",
        Check::Similar => "--similar",
        Check::Orphans => "--orphans",
        Check::Cold => "--cold",
        Check::NewerSources => "--newer-sources",
        Check::Superseded => "--superseded",
        Check::WeakNorms => "--weak-norms",
        Check::Overdue => "--overdue",
        Check::CoTrigger => "--co-trigger",
    };
    let mut out = vec![match days {
        Some(days) => format!("{option}={days}"),
        None => option.to_string(),
    }];
    out.extend(since_days.map(|n| format!("--since-days={n}")));
    out.extend(max_bytes.map(|n| format!("--max-bytes={n}")));
    Ok(out)
}

pub fn search(state: &ReadState, input: &SearchInput) -> Result<Outgoing, ToolError> {
    let bad = |message| ToolError::new(Code::BadInput, message);
    if !(1..=MAX_LIMIT).contains(&input.limit) {
        return Err(bad(format!("limit은 1~{MAX_LIMIT}임: {}", input.limit)));
    }
    let query = Query::parse(&input.query).map_err(bad)?;
    let st = Confined::open(state)?;
    let scope = match input.scope {
        Scope::All => pages::Scope::All,
        Scope::Wiki => pages::Scope::Wiki,
        Scope::Norms => pages::Scope::Norms,
    };
    let redactor = &state.redactor;
    let found = pages::search(&st, &state.wiki, &query, scope);
    let shown = found.pages.iter().take(input.limit as usize);
    let matches: Vec<Value> = shown.map(page).collect();

    let cut = |key: &str, items: Value, max| {
        let out = Outgoing::new(redactor, json!({ key: items })).cut(key, max);
        let mut out = out.into_value();
        (out[key].take(), out["truncated"] == true)
    };
    let (matches, matches_cut) = cut("matches", matches.into(), MAX_CHARS - SKIPPED_CHARS);
    let (skipped, skipped_cut) = cut("skipped", json!(found.skipped), SKIPPED_CHARS);
    Ok(Outgoing::new(
        redactor,
        json!({
            "total": found.pages.len(),
            "matches": matches,
            "skipped": skipped,
            "truncated": matches_cut || skipped_cut,
        }),
    ))
}

/// 줄의 글은 읽을 때 이미 가렸으므로 여기서 잘라도 된다.
fn page(p: &Page) -> Value {
    let line =
        |l: &pages::Line| json!({"line": l.number, "text": pystr::head(&l.text, LINE_CHARS)});
    json!({
        "path": p.path,
        "title": p.title,
        "superseded": p.superseded,
        "hits": p.hits,
        "lines": p.lines.iter().map(line).collect::<Vec<_>>(),
    })
}

fn unavailable(message: &str) -> ToolError {
    ToolError::new(Code::WikiUnavailable, message)
}

/// 데몬이 위키를 읽는 유일한 길. 저장소 안의 파일만 읽고 글과 이름을 가려서 준다. 줄 번호는 파일과 같다.
///
/// 점검이 본문을 자르거나 이스케이프한 뒤에는 비밀값을 찾을 수 없고, 가리지 않은 글에서 검색하면 조각을 넣어 보며
/// 값을 알아낼 수 있다. 그래서 읽을 때 가린다.
struct Confined<'a> {
    inner: ReadOnly<Disk>,
    /// 링크를 모두 따라간 저장소의 위치
    root: PathBuf,
    redactor: &'a Redactor,
}

impl Confined<'_> {
    /// 저장소나 그 아래 폴더를 읽을 수 없으면 오류다. 점검과 검색은 없는 폴더를 빈 폴더로 보고 찾은 것이 없다고 답한다.
    fn open(state: &ReadState) -> Result<Confined<'_>, ToolError> {
        let wiki = &state.wiki;
        let root = fs::read_dir(wiki)
            .and_then(|_| fs::canonicalize(wiki))
            .map_err(|e| unavailable(&format!("{}: {e}", wiki.display())))?;
        let st = Confined {
            inner: ReadOnly(Disk),
            root,
            redactor: &state.redactor,
        };
        for dir in ["wiki", "norms", "raw"] {
            let dir = wiki.join(dir);
            if dir.is_symlink() && st.real(&dir).is_none() {
                return Err(unavailable(&outside(&dir)));
            }
        }
        Ok(st)
    }

    /// 링크와 `..`를 모두 따라간 위치. 저장소 밖이거나 없으면 None이고, 부르는 쪽은 둘을 구분하지 못한다.
    fn real(&self, path: &Path) -> Option<PathBuf> {
        let real = fs::canonicalize(path).ok()?;
        real.starts_with(&self.root).then_some(real)
    }
}

fn outside(path: &Path) -> String {
    format!(
        "{}: 없거나 저장소 밖으로 나가는 경로라 읽지 않음",
        path.display()
    )
}

impl Store for Confined<'_> {
    /// UTF-8이 아닌 글은 그대로 넘긴다. 점검과 검색이 읽지 못한 글로 다룬다.
    fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        let bytes = self.original(path)?;
        Ok(match std::str::from_utf8(&bytes) {
            Ok(text) => self.redactor.text_keeping_lines(text).into_bytes(),
            Err(_) => bytes,
        })
    }
    fn original(&self, path: &Path) -> Result<Vec<u8>, String> {
        let real = self.real(path).ok_or_else(|| outside(path))?;
        if self.inner.is_file(&real) {
            let size = self.inner.size(&real)?;
            if size > MAX_FILE_BYTES {
                return Err(format!(
                    "{}: {size}바이트라 읽지 않음 (상한 {MAX_FILE_BYTES}바이트)",
                    path.display()
                ));
            }
        } else if !self.inner.is_dir(&real) {
            // 이름 있는 파이프는 읽으면 멈춘다
            return Err(format!("{}: 파일이 아니라 읽지 않음", path.display()));
        }
        // 확인한 위치를 읽는다. 적힌 경로를 다시 따라가면 그 사이에 바뀐 링크를 탈 수 있다
        self.inner.read(&real).map_err(|e| {
            let from = format!("{}: ", real.display());
            format!(
                "{}: {}",
                path.display(),
                e.strip_prefix(&from).unwrap_or(&e)
            )
        })
    }
    fn shown(&self, text: &str) -> String {
        self.redactor.text(text)
    }
    fn is_file(&self, path: &Path) -> bool {
        self.real(path).is_some_and(|p| self.inner.is_file(&p))
    }
    fn is_dir(&self, path: &Path) -> bool {
        self.real(path).is_some_and(|p| self.inner.is_dir(&p))
    }
    fn exists(&self, path: &Path) -> bool {
        self.real(path).is_some()
    }
    fn is_link(&self, path: &Path) -> bool {
        self.inner.is_link(path)
    }
    /// 없는 경로도 참이다.
    fn escapes(&self, _: &Path, path: &Path) -> bool {
        self.real(path).is_none()
    }
    fn size(&self, path: &Path) -> Result<u64, String> {
        self.inner
            .size(&self.real(path).ok_or_else(|| outside(path))?)
    }
    /// 밖으로 나가는 링크는 끊긴 링크처럼 파일이 아닌 것으로 적는다. 이름을 빼면 그 페이지를 점검한 것처럼 보인다.
    fn list(&self, dir: &Path) -> Vec<Entry> {
        let Some(real) = self.real(dir) else {
            return Vec::new();
        };
        let mut entries = self.inner.list(&real);
        for e in &mut entries {
            if e.kind == Kind::File && self.real(&real.join(&e.name)).is_none() {
                e.kind = Kind::Other;
            }
        }
        entries
    }
    fn write(&mut self, path: &Path, data: &[u8]) -> Result<(), String> {
        self.inner.write(path, data)
    }
    fn append(&mut self, path: &Path, data: &[u8]) -> Result<(), String> {
        self.inner.append(path, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::wiki::args::{self, Task};

    fn input(args: Value) -> CheckInput {
        serde_json::from_value(args).unwrap()
    }

    /// 스키마에 적힌 점검의 이름. 부르는 쪽이 고를 수 있는 것 전부다.
    fn checks() -> Vec<String> {
        let schema = serde_json::to_value(schemars::schema_for!(Check)).unwrap();
        let options = schema["oneOf"].as_array().unwrap();
        let name = |o: &Value| o["const"].as_str().unwrap().to_string();
        options.iter().map(name).collect()
    }

    #[test]
    fn wiki_check_has_no_writing_or_file_check() {
        let checks = checks();
        assert_eq!(
            checks,
            [
                "structure",
                "uncited",
                "stale_norms",
                "repeated_findings",
                "retire_candidates",
                "conflicts",
                "candidates",
                "compression",
                "similar",
                "orphans",
                "cold",
                "newer_sources",
                "superseded",
                "weak_norms",
                "overdue",
                "co_trigger"
            ]
        );
        for name in checks {
            let options = options(&input(json!({ "check": name }))).unwrap();
            let task = args::parse(&options).unwrap().task;
            let file = match &task {
                Task::RetireCandidates(file) => !file.is_empty(),
                Task::AddRaw
                | Task::CollectRuns(_)
                | Task::UnusedNorms(_)
                | Task::NormEffect(_) => true,
                _ => false,
            };
            assert!(!file, "{name}: 쓰거나 파일을 받는 점검임: {task:?}");
        }
        for name in ["add_raw", "collect_runs", "unused_norms", "norm_effect"] {
            let refused = serde_json::from_value::<CheckInput>(json!({ "check": name }));
            assert!(refused.is_err(), "{name}");
        }
    }

    #[test]
    fn numbers_go_only_to_their_check() {
        let numbers = [
            ("days", "cold"),
            ("since_days", "retire_candidates"),
            ("max_bytes", "co_trigger"),
        ];
        for (field, owner) in numbers {
            for name in checks() {
                let got = options(&input(json!({"check": name, field: 7})));
                if name == owner {
                    assert!(got.unwrap().join(" ").ends_with("=7"), "{field}");
                } else {
                    let code = got.unwrap_err().code;
                    assert_eq!(code, Code::BadInput, "{field} {name}");
                }
            }
        }
        for days in [0, -1] {
            let e = options(&input(json!({"check": "cold", "days": days}))).unwrap_err();
            assert_eq!(e.code, Code::BadInput);
        }
        let options = options(&input(json!({"check": "co_trigger", "max_bytes": -5}))).unwrap();
        assert_eq!(args::parse(&options).unwrap().max_bytes, Some(-5));
    }

    #[test]
    fn masking_keeps_line_numbers() {
        const KEY: &str = "-----BEGIN PRIVATE KEY-----\n\nabcdefgh\n-----END PRIVATE KEY-----";
        let known = "first-secret-line\nsecond-secret-line";
        let redactor = Redactor::new([known]);
        for (text, want) in [
            ("가\nfirst-secret-line\n나", "가\n***\n나".to_string()),
            (
                &format!("가\n{KEY} 뒤\n\n나\n{known}\n다\n{KEY}\n{KEY}\n라\n") as &str,
                "가\n*** 뒤\n\n\n\n\n나\n***\n\n다\n***\n\n\n\n***\n\n\n\n라\n".to_string(),
            ),
            // 끝 줄이 없는 키는 글 끝까지다
            (
                "가\n-----BEGIN PRIVATE KEY-----\nabc\n\n",
                "가\n***\n\n\n".to_string(),
            ),
            (KEY, "***\n\n\n".to_string()),
        ] {
            let got = redactor.text_keeping_lines(text);
            assert_eq!(got, want);
            assert_eq!(got.matches('\n').count(), text.matches('\n').count());
        }
    }
}
