//! `wiki_check`와 `wiki_search`: 위키 저장소를 읽기만 한다. 원본을 등록하는 점검과 파일을 받는 점검은 열지 않는다.

use std::path::Path;

use ::wiki::cli::{cli, Env};
use ::wiki::date;
use ::wiki::fsio::Disk;
use ::wiki::pystr;
use ::wiki::search::{self as pages, Page, Query};
use ::wiki::store::{Entry, ReadOnly, Store};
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
    require_wiki(state)?;
    let mut args = vec!["--root".to_string(), state.wiki.display().to_string()];
    args.extend(options);

    let mut plain = ReadOnly(Disk);
    let mut masked = Masked::new(&state.redactor);
    let st: &mut dyn Store = if quotes(input.check) {
        &mut masked
    } else {
        &mut plain
    };
    let mut env = Env {
        today: date::today(),
        stdin: &mut || Err("표준 입력을 받지 않음".to_string()),
    };
    let (out, err, code) = cli(&args, st, &mut env);
    if !err.is_empty() {
        return Err(unavailable(err.trim()));
    }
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

/// 본문을 옮겨 적으며 자르는 점검. 잘린 비밀값은 찾을 수 없어 읽을 때 가린다.
/// 나머지는 바이트 수와 해시를 보는 것이 있어 파일 그대로 읽는다.
fn quotes(check: Check) -> bool {
    matches!(
        check,
        Check::RepeatedFindings | Check::Conflicts | Check::Candidates
    )
}

pub fn search(state: &ReadState, input: &SearchInput) -> Result<Outgoing, ToolError> {
    let bad = |message| ToolError::new(Code::BadInput, message);
    if !(1..=MAX_LIMIT).contains(&input.limit) {
        return Err(bad(format!("limit은 1~{MAX_LIMIT}임: {}", input.limit)));
    }
    let query = Query::parse(&input.query).map_err(bad)?;
    require_wiki(state)?;
    let scope = match input.scope {
        Scope::All => pages::Scope::All,
        Scope::Wiki => pages::Scope::Wiki,
        Scope::Norms => pages::Scope::Norms,
    };
    let redactor = &state.redactor;
    // 가린 글에서 찾는다. 그대로 찾으면 비밀값의 조각을 넣어 보며 값을 알아낼 수 있다
    let found = pages::search(&Masked::new(redactor), &state.wiki, &query, scope);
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

/// 폴더가 없으면 점검과 검색이 빈 저장소로 보고 찾은 것이 없다고 답한다.
fn require_wiki(state: &ReadState) -> Result<(), ToolError> {
    std::fs::read_dir(&state.wiki)
        .map(drop)
        .map_err(|e| unavailable(&format!("{}: {e}", state.wiki.display())))
}

/// 글을 가려서 읽는 저장소. 줄 번호는 파일과 같다.
struct Masked<'a> {
    inner: ReadOnly<Disk>,
    redactor: &'a Redactor,
}

impl Masked<'_> {
    fn new(redactor: &Redactor) -> Masked<'_> {
        Masked {
            inner: ReadOnly(Disk),
            redactor,
        }
    }
}

impl Store for Masked<'_> {
    /// UTF-8이 아닌 글은 그대로 넘긴다. 점검과 검색이 읽지 못한 글로 다룬다.
    fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        let bytes = self.inner.read(path)?;
        Ok(match std::str::from_utf8(&bytes) {
            Ok(text) => mask_keeping_lines(self.redactor, text).into_bytes(),
            Err(_) => bytes,
        })
    }
    fn is_file(&self, path: &Path) -> bool {
        self.inner.is_file(path)
    }
    fn is_dir(&self, path: &Path) -> bool {
        self.inner.is_dir(path)
    }
    fn exists(&self, path: &Path) -> bool {
        self.inner.exists(path)
    }
    fn is_link(&self, path: &Path) -> bool {
        self.inner.is_link(path)
    }
    fn escapes(&self, root: &Path, path: &Path) -> bool {
        self.inner.escapes(root, path)
    }
    fn size(&self, path: &Path) -> Result<u64, String> {
        self.inner.size(path)
    }
    fn list(&self, dir: &Path) -> Vec<Entry> {
        self.inner.list(dir)
    }
    fn write(&mut self, path: &Path, data: &[u8]) -> Result<(), String> {
        self.inner.write(path, data)
    }
    fn append(&mut self, path: &Path, data: &[u8]) -> Result<(), String> {
        self.inner.append(path, data)
    }
}

/// 가린 글. 여러 줄이 `***` 하나로 바뀐 자리에는 빈 줄을 넣어 뒤의 줄 번호를 지킨다.
fn mask_keeping_lines(redactor: &Redactor, text: &str) -> String {
    let masked = redactor.text(text);
    let before: Vec<&str> = text.split('\n').collect();
    let after: Vec<&str> = masked.split('\n').collect();
    if before.len() == after.len() {
        return masked;
    }
    let mut out = String::new();
    // before[at..]를 가린 것이 늘 아직 옮기지 않은 줄들이다
    let mut at = 0;
    for (i, line) in after.iter().enumerate() {
        let rest = &after[i + 1..];
        let mut next = at + 1;
        if rest.is_empty() {
            next = before.len();
        } else if before[at] != *line {
            while before.len() - next > rest.len()
                && redactor.text(&before[next..].join("\n")) != rest.join("\n")
            {
                next += 1;
            }
        }
        out.push_str(line);
        out.push_str(&"\n".repeat(next - at));
        at = next;
    }
    // 마지막 줄 뒤에는 줄바꿈이 없다
    out.pop();
    out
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
            let got = mask_keeping_lines(&redactor, text);
            assert_eq!(got, want);
            assert_eq!(got.matches('\n').count(), text.matches('\n').count());
        }
    }
}
