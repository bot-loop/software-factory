//! 재생의 판정: 사례 읽기와 검사, 사례 해시, 재생의 정체, 고르기, 결과 비교. Go `cmd/factory/replay*.go`, `fisher.go`.
//!
//! 재생은 고정해 둔 일감(사례)을 새 프로젝트 폴더에서 다시 돌려 설정 둘의 결과를 견준다(`SPEC.md` §2-5).
//! 해시로 쓰는 글은 Go `encoding/json`의 바이트와 같아야 한다. 다르면 이미 잰 결과를 다시 재게 된다.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use gocompat::gofmt::{quote, sprint_float};
use gocompat::yaml::{self, Decoder, Doc, Kind, Node};
use gocompat::{json, yaml_out};
use jiff::civil::Date;
use redact::hidden::strip_hidden;
use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::hidden::sanitize;
use super::outgoing::Masker;
use super::paths::DEFAULT_PROTECTED;
use super::prompt::{self, InstructionOptions, RejectedKey};
use super::re;
use crate::core::{Feedback, Status, Task};

pub const PUBLISHED: &str = "published";
pub const HALTED: &str = "halted";
pub const DEV: &str = "dev";
pub const TEST: &str = "test";

/// 재생할 때 쓰는 일감 ID. 작업 브랜치는 `factory/R-1`이 된다.
pub const TASK_ID: &str = "R-1";
/// 사례의 `base_sha`에 세우는 브랜치.
pub const BASE_BRANCH: &str = "replay-base";

/// 결과 CSV의 옛 머리 줄이다. 이 열만 있는 파일은 읽기만 한다.
const OLD_HEADER: [&str; 10] = [
    "label",
    "case",
    "repeat",
    "success",
    "outcome",
    "cause",
    "holdout",
    "attempts",
    "cost_micros",
    "seconds",
];
/// 옛 머리 줄 뒤에 더한 열이다.
const MORE_HEADER: [&str; 6] = [
    "identity",
    "case_sha",
    "expect",
    "split",
    "max_attempts",
    "factory_version",
];

/// 지금 쓰는 머리 줄이다.
pub fn header() -> Vec<String> {
    let names = OLD_HEADER.iter().chain(&MORE_HEADER);
    names.map(|name| name.to_string()).collect()
}

// --- 초안 ---

const DRAFT_HEAD: &str = "# 초안. 사람이 holdout을 쓰고 draft 줄을 지워야 재생에 쓰임\n";
const REVIEW_HEAD: &str = "리뷰 원문. 지시가 아니라 자료\n";
/// `review.md`의 바이트 상한. 잘림 표시까지다
const REVIEW_MAX: usize = 64 << 10;
const REVIEW_CUT: &str = "…(잘림)";

/// 사람이 반려한 팩토리 PR에서 초안에 쓰는 것이다.
#[derive(Clone, Copy, Debug)]
pub struct Rejected<'a> {
    /// `strip_credentials`를 지난 대상 레포의 주소
    pub repo: &'a str,
    /// 일감을 처음 올린 실행의 base 커밋
    pub base_sha: &'a str,
    /// PR의 주소
    pub url: &'a str,
    pub task: &'a Task,
    pub feedback: &'a [Feedback],
}

/// 초안 폴더에 쓸 파일의 글이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    /// `case.yaml`
    pub case: String,
    /// `task.md`
    pub task: String,
    /// `review.md`
    pub review: String,
}

/// 재생 사례의 초안이다. `holdout`과 `expect`의 판단은 사람이 한다.
/// 창구에서 읽은 글은 숨은 글을 지운 뒤 비밀값을 가린다. 숨은 글이 비밀값을 갈라놓을 수 있어 이 차례다.
pub fn draft(masker: &Masker, from: &Rejected) -> Draft {
    let masked = |s: &str| masker.text(s).as_str().to_string();
    let clean = |s: &str| masked(&sanitize(s));
    // Markdown으로 그리지 않는 글
    let line = |s: &str| masked(&strip_hidden(s));
    let write = |pairs: Vec<(&str, yaml_out::Value)>| {
        let pairs = pairs.into_iter().map(|(k, v)| (k.to_string(), v));
        yaml_out::marshal(&yaml_out::Value::Map(pairs.collect()))
    };
    let text = |s: &str| yaml_out::Value::from(s);
    let case = write(vec![
        ("draft", yaml_out::Value::Bool(true)),
        ("source", text(&masked(from.url))),
        ("repo", text(&masked(from.repo))),
        ("base_sha", text(from.base_sha)),
        ("expect", text(PUBLISHED)),
        ("split", text(DEV)),
        ("holdout", yaml_out::Value::Seq(Vec::new())),
    ]);
    let mut front = vec![
        ("title", text(&line(&from.task.title))),
        ("status", text(Status::Draft.as_str())),
    ];
    if from.task.bug {
        front.push(("kind", text("bug")));
    }
    let (front, body) = (write(front), clean(&from.task.body));
    let mut review = REVIEW_HEAD.to_string();
    for f in from.feedback {
        let body = clean(&f.body);
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        let at = match f.path.as_str() {
            "" => "리뷰".to_string(),
            path => format!("{}:{}", line(path), f.line),
        };
        review += &format!("\n## {at}\n\n{body}\n");
    }
    if review.len() > REVIEW_MAX {
        let mut end = REVIEW_MAX - REVIEW_CUT.len();
        while !review.is_char_boundary(end) {
            end -= 1;
        }
        review.truncate(end);
        review += REVIEW_CUT;
    }
    Draft {
        case: format!("{DRAFT_HEAD}{case}"),
        task: format!("---\n{front}---\n{body}\n"),
        review,
    }
}

/// 주소에 든 사용자 이름과 비밀번호를 지운다. `://`가 없는 경로와 scp 꼴 주소는 그대로다.
/// 어디까지가 비밀번호인지 확실하지 않은 주소는 Go `url.Parse`처럼 오류다. 오류에 주소를 싣지 않는다.
pub fn strip_credentials(repo: &str) -> Result<String, String> {
    let Some((scheme, rest)) = repo.split_once("://") else {
        return Ok(repo.to_string());
    };
    let refused = || Err("repo.url을 주소로 읽지 못해 비밀번호를 지울 수 없습니다".to_string());
    let named = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    let (authority, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let (user, host) = match authority.rsplit_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, authority),
    };
    let in_host = |b: u8| {
        !b.is_ascii() || b.is_ascii_alphanumeric() || b"-_.~!$&'()*+,;=:[]<>\"%".contains(&b)
    };
    let known = |b: u8| b.is_ascii_alphanumeric() || b"-._:~!$&'()*+,;=%@".contains(&b);
    // 비밀번호에 /, ?, #가 그대로 들어 있으면 그 앞이 포트 자리에 온다
    let port = match host.rsplit_once(']') {
        Some((_, after)) => after.strip_prefix(':').or(after.is_empty().then_some("")),
        None => Some(host.split_once(':').map_or("", |(_, port)| port)),
    };
    let readable = named
        && !repo.bytes().any(|b| b.is_ascii_control())
        && user.is_none_or(|user| user.bytes().all(known) && escapes(user))
        && port.is_some_and(|port| port.bytes().all(|b| b.is_ascii_digit()))
        && host.bytes().all(in_host)
        && escapes(host)
        && escapes(path.split(['?', '#']).next().unwrap_or(""));
    match user {
        _ if !readable => refused(),
        None => Ok(repo.to_string()),
        Some(_) => Ok(format!("{}://{host}{path}", scheme.to_ascii_lowercase())),
    }
}

/// `%`마다 뒤에 16진수 두 글자가 있는지다.
fn escapes(s: &str) -> bool {
    s.split('%').skip(1).all(|after| {
        let hex = after.as_bytes().get(..2);
        hex.is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
    })
}

// --- 사례 ---

/// 사례 폴더 하나의 `case.yaml`이다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Case {
    /// 폴더 이름
    pub name: String,
    /// 대상 레포의 주소나 경로
    pub repo: String,
    /// 일감을 처음 돌렸을 때의 base 커밋(저널 `runs.base_sha`)
    pub base_sha: String,
    pub expect: String,
    pub split: String,
    /// 올라간 커밋에서 돌릴 명령. 에이전트는 보지 못한다
    pub holdout: Vec<String>,
    /// `replay extract`가 만든 초안. 사람이 이 줄을 지우기 전에는 돌리지 않는다
    pub draft: bool,
    /// 꺼낸 PR의 주소
    pub source: String,
}

const CASE_KEYS: [&str; 7] = [
    "repo", "base_sha", "expect", "split", "holdout", "draft", "source",
];

/// 읽은 사례와, 모르는 키가 있을 때의 알림이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadCase {
    pub notice: Option<String>,
    pub case: Result<Case, String>,
}

/// `case.yaml`을 풀고 검사한다.
///
/// 폴더 이름은 dev 사례의 알림과 오류에만 넣는다. split이 dev도 test도 아니면 test를 잘못 적은 것일 수 있어 뺀다.
/// 풀지 못한 글은 test인지 알 수 없으므로 이름도 원문도 빼고 줄 번호만 남긴다.
pub fn read_case(name: &str, raw: &[u8]) -> ReadCase {
    let refused = |why: String| ReadCase {
        notice: None,
        case: Err(why),
    };
    let (mut case, keys) = match decode_case(name, raw) {
        Ok(read) => read,
        Err(why) => return refused(parse_error(&why)),
    };
    let who = match case.split.as_str() {
        "" | DEV => name,
        TEST => "test 사례",
        _ => "사례 하나",
    };
    let unknown: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .filter(|key| !CASE_KEYS.contains(key))
        .collect();
    let notice = (!unknown.is_empty()).then(|| {
        let unknown = unknown.join(", ");
        format!("알림: {who}의 case.yaml에 모르는 키가 있습니다: {unknown}")
    });
    for (field, default) in [(&mut case.expect, PUBLISHED), (&mut case.split, DEV)] {
        if field.is_empty() {
            *field = default.into();
        }
    }
    let problem = case_problem(&case).map(|why| format!("{who}의 case.yaml: {why}"));
    ReadCase {
        notice,
        case: problem.map_or(Ok(case), Err),
    }
}

fn case_problem(c: &Case) -> Option<&'static str> {
    let (halted, published) = (c.expect == HALTED, c.expect == PUBLISHED);
    if !halted && !published {
        return Some("expect는 published나 halted입니다");
    }
    if c.split != DEV && c.split != TEST {
        return Some("split은 dev나 test입니다");
    }
    if halted && !c.holdout.is_empty() {
        return Some("expect가 halted면 holdout을 비워 둡니다");
    }
    if c.repo.is_empty() || c.base_sha.is_empty() {
        return Some("repo와 base_sha가 있어야 합니다");
    }
    if !c.draft && !c.source.is_empty() && published && c.holdout.is_empty() {
        return Some("source가 있는 published 사례는 holdout이 있어야 합니다");
    }
    None
}

/// 사례와 적힌 키들이다. 오류는 YAML 해석기의 글이라 그대로 보이지 않는다.
fn decode_case(name: &str, raw: &[u8]) -> Result<(Case, BTreeSet<String>), String> {
    let text = std::str::from_utf8(raw).map_err(|_| "yaml: UTF-8이 아님")?;
    let mut case = Case {
        name: name.to_string(),
        ..Case::default()
    };
    let Doc::Root(root) = yaml::parse(text)? else {
        return Ok((case, BTreeSet::new()));
    };
    let mut d = Decoder::default();
    let fields = d.map_of(&root, "main.replayCase", |_, node| Some(node.clone()));
    for (key, node) in fields.unwrap_or_default() {
        let text = match key.as_str() {
            "repo" => &mut case.repo,
            "base_sha" => &mut case.base_sha,
            "expect" => &mut case.expect,
            "split" => &mut case.split,
            "source" => &mut case.source,
            "holdout" => {
                case.holdout = d.strings(&node).unwrap_or_default();
                continue;
            }
            "draft" => {
                case.draft = d.boolean(&node).unwrap_or_default();
                continue;
            }
            _ => continue,
        };
        *text = d.string(&node).unwrap_or_default();
    }
    d.finish().map_or(Ok(()), Err)?;
    // 모르는 키의 값도 풀어 본다. 그 안의 겹친 키 같은 잘못은 여기서만 드러난다
    let all = config_map(text)?;
    Ok((case, all.into_keys().collect()))
}

/// 해석기의 글에서 줄 번호만 남긴다. 글에는 `case.yaml`의 값과 키가 들어 있다.
fn parse_error(why: &str) -> String {
    static LINE: LazyLock<Regex> = LazyLock::new(|| re("^(?:yaml: )?line ([0-9]+): "));
    let listed = why.strip_prefix("yaml: unmarshal errors:\n");
    let messages: Vec<&str> = match listed {
        Some(list) => list.lines().map(str::trim_start).collect(),
        // Go의 해석기는 없는 앵커의 줄을 알리지 않는다
        None if why.ends_with("found unknown anchor") => Vec::new(),
        None => vec![why],
    };
    let mut lines: Vec<&str> = messages
        .into_iter()
        .filter_map(|m| LINE.captures(m)?.get(1).map(|at| at.as_str()))
        .collect();
    lines.dedup();
    let mut out = "사례 하나의 case.yaml을 해석하지 못했습니다".to_string();
    if !lines.is_empty() {
        out += &format!(" (줄 {})", lines.join(", "));
    }
    out
}

/// 초안 사례를 뺀다. 둘째 값은 `split` 묶음의 초안마다의 알림이다. test 사례의 알림에는 폴더 이름을 넣지 않는다.
pub fn drop_drafts(cases: Vec<Case>, split: &str) -> (Vec<Case>, Vec<String>) {
    let (drafts, kept): (Vec<_>, Vec<_>) = cases.into_iter().partition(|c| c.draft);
    let notices = drafts.iter().filter(|c| c.split == split).map(|c| {
        let name = if c.split == TEST {
            "test 사례"
        } else {
            &c.name
        };
        format!("초안 건너뜀\t{name}")
    });
    (kept, notices.collect())
}

/// `split` 묶음의 사례를 고른다. `only`가 비어 있지 않으면 쉼표로 나눠 적은 이름만 남긴다.
pub fn select<'a>(cases: &'a [Case], split: &str, only: &str) -> Result<Vec<&'a Case>, String> {
    let mut picked: Vec<&Case> = cases.iter().filter(|c| c.split == split).collect();
    if !only.is_empty() {
        let names: Vec<&str> = only.split(',').collect();
        if let Some(name) = names.iter().find(|n| !picked.iter().any(|c| c.name == **n)) {
            let name = quote(name);
            return Err(format!("-only의 {name}는 {split} 묶음에 없는 사례입니다"));
        }
        picked.retain(|c| names.contains(&c.name.as_str()));
    }
    if picked.is_empty() {
        return Err(format!("{split} 묶음에 사례가 없습니다"));
    }
    Ok(picked)
}

/// 머리말의 첫 `status` 줄을 ready로 맞춘 일감 글이다. 본문의 「status:」로 시작하는 줄은 일감 글이라 두고, 그 줄이 없으면 오류다.
pub fn ready_task(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut at = 0;
    for line in raw.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"status:") {
            let end = at + line.strip_suffix(b"\n").unwrap_or(line).len();
            return Ok([&raw[..at], b"status: ready", &raw[end..]].concat());
        }
        at += line.len();
    }
    Err("task.md 머리말에 status 줄이 없습니다".into())
}

/// 이름과 내용의 SHA-256이다. 사례의 `holdout/` 파일이면 이름은 그 폴더에서 센 경로다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSha {
    pub name: Vec<u8>,
    pub sha: String,
}

impl FileSha {
    pub fn of(name: Vec<u8>, content: &[u8]) -> FileSha {
        FileSha {
            name,
            sha: hex(content),
        }
    }
}

/// 사례 해시다. `task`는 `ready_task`가 낸 글이고 `files`는 `holdout/`을 훑은 순서다.
/// split은 넣지 않는다. 묶음을 옮겨도 이미 잰 값은 맞다.
pub fn case_sha(c: &Case, task: &[u8], files: &[FileSha]) -> String {
    let text = |s: &str| go_json(s.as_bytes());
    let holdout: Vec<String> = c.holdout.iter().map(|s| text(s)).collect();
    let raw = format!(
        r#"{{"repo":{},"base_sha":{},"expect":{},"holdout":[{}],"task":{},"files":{}}}"#,
        text(&c.repo),
        text(&c.base_sha),
        text(&c.expect),
        holdout.join(","),
        go_json(task),
        files_json("path", files),
    );
    hex(raw.as_bytes())
}

fn files_json(name: &str, files: &[FileSha]) -> String {
    let one = |f: &FileSha| format!(r#"{{"{name}":{},"sha256":"{}"}}"#, go_json(&f.name), f.sha);
    format!("[{}]", files.iter().map(one).collect::<Vec<_>>().join(","))
}

/// Go `json.Marshal(string(raw))`이다. UTF-8이 아닌 바이트는 하나마다 U+FFFD가 된다.
fn go_json(raw: &[u8]) -> String {
    let mut out = String::from('"');
    for chunk in raw.utf8_chunks() {
        // 글 하나를 JSON으로 바꾸는 일은 실패하지 않는다
        let text = json::marshal(&chunk.valid()).unwrap_or_default();
        out += text.strip_prefix('"').unwrap_or(&text);
        out.pop();
        out += &"\u{fffd}".repeat(chunk.invalid().len());
    }
    out.push('"');
    out
}

fn hex(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}

/// test 사례는 폴더 이름 대신 이 이름으로 결과와 작업 폴더에 남는다.
pub fn hidden_name(case_sha: &str) -> String {
    format!("t-{}", &case_sha[..12])
}

// --- 설정과 정체 ---

/// Go가 `map[string]any`로 푼 YAML 값이다.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Any {
    Null,
    Bool(bool),
    Int(i64),
    /// `i64`를 넘는 정수
    Uint(u64),
    Float(f64),
    Text(String),
    /// 따옴표 없이 적은 날짜와 시각. Go가 시각으로 풀어 다시 쓴 꼴이다
    Time(String),
    List(Vec<Any>),
    Map(AnyMap),
}

pub type AnyMap = BTreeMap<String, Any>;

/// YAML 글을 이름에서 값으로 가는 맵으로 푼다. 주석, 키 순서, 따옴표, 표기의 차이는 여기서 사라진다.
pub fn config_map(text: &str) -> Result<AnyMap, String> {
    let Doc::Root(root) = yaml::parse(text)? else {
        return Ok(AnyMap::new());
    };
    let mut d = Decoder::default();
    let map = d.map_of(&root, "map[string]interface {}", any);
    let map = map.unwrap_or_default().into_iter().collect();
    d.finish().map_or(Ok(map), Err)
}

fn any(d: &mut Decoder, node: &Node) -> Option<Any> {
    match &node.resolved().kind {
        Kind::Scalar { value, string, tag } => {
            // 꼬리표가 붙으면 따옴표가 있어도 그 형으로 풀어 본다
            let quoted = *string && matches!(tag.as_deref(), None | Some("!" | "!!str"));
            let read = if quoted {
                Ok(Any::Text(value.clone()))
            } else {
                scalar(value, tag.as_deref())
            };
            // 값을 이미 읽었어도 별칭을 펼친 양을 세게 한다
            d.string(node);
            match read {
                Ok(value) => Some(value),
                Err(why) => {
                    d.fatal.get_or_insert(why);
                    None
                }
            }
        }
        Kind::Seq(_) => {
            let list = d.struct_list(node, "[]interface {}", any)?;
            Some(Any::List(list))
        }
        Kind::Map(pairs) => {
            let keyed =
                |(key, _): &(Node, Node)| matches!(key.resolved().kind, Kind::Scalar { .. });
            if !pairs.iter().all(keyed) {
                d.fatal.get_or_insert("yaml: invalid map key".into());
                return None;
            }
            let map = d.map_of(node, "map[string]interface {}", any)?;
            Some(Any::Map(map.into_iter().collect()))
        }
        // `resolved`가 푼 뒤에는 별칭이 없다
        Kind::Alias(_) => None,
    }
}

/// 따옴표 없는 글의 값이다. `yaml.v3`의 `resolve`와 같다.
fn scalar(value: &str, tag: Option<&str>) -> Result<Any, String> {
    if tag == Some("!!binary") {
        return Err("yaml: !!binary 값은 받지 않습니다".into());
    }
    let read = untagged(value, matches!(tag, None | Some("!!timestamp")));
    let found = match &read {
        Any::Null => "!!null",
        Any::Bool(_) => "!!bool",
        Any::Int(_) | Any::Uint(_) => "!!int",
        Any::Float(_) => "!!float",
        Any::Time(_) => "!!timestamp",
        _ => "!!str",
    };
    match (tag, read) {
        (Some("!!float"), Any::Int(n)) => Ok(Any::Float(n as f64)),
        (Some(tag), _) if tag != found => {
            Err(format!("yaml: cannot decode {found} `{value}` as a {tag}"))
        }
        (_, read) => Ok(read),
    }
}

fn untagged(value: &str, time: bool) -> Any {
    match value {
        "" | "~" | "null" | "Null" | "NULL" => return Any::Null,
        "true" | "True" | "TRUE" => return Any::Bool(true),
        "false" | "False" | "FALSE" => return Any::Bool(false),
        ".nan" | ".NaN" | ".NAN" => return Any::Float(f64::NAN),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => return Any::Float(f64::INFINITY),
        "-.inf" | "-.Inf" | "-.INF" => return Any::Float(f64::NEG_INFINITY),
        _ => {}
    }
    if !value.starts_with([
        '+', '-', '.', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9',
    ]) {
        return Any::Text(value.into());
    }
    if let Some(at) = timestamp(value).filter(|_| time) {
        return Any::Time(at);
    }
    let plain = value.replace('_', "");
    integer(&plain)
        .or_else(|| decimal(&plain).map(Any::Float))
        .unwrap_or_else(|| Any::Text(value.into()))
}

/// Go `strconv.ParseInt(s, 0, 64)`, `ParseUint(s, 0, 64)`가 받는 글이다.
fn integer(s: &str) -> Option<Any> {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    let head = body.get(..2).unwrap_or_default().to_ascii_lowercase();
    let (digits, radix) = match head.as_str() {
        "0x" => (&body[2..], 16),
        "0o" => (&body[2..], 8),
        "0b" => (&body[2..], 2),
        _ if body.len() > 1 && body.starts_with('0') => (&body[1..], 8),
        _ => (body, 10),
    };
    if digits.starts_with(['+', '-']) {
        return None;
    }
    let n = i128::from_str_radix(digits, radix).ok()?;
    let n = if s.starts_with('-') { -n } else { n };
    let unsigned = || u64::try_from(n).ok().filter(|_| !s.starts_with('+'));
    let small = i64::try_from(n).ok().map(Any::Int);
    small.or_else(|| unsigned().map(Any::Uint))
}

/// `yamlStyleFloat`에 맞고 넘치지 않는 실수다.
fn decimal(s: &str) -> Option<f64> {
    static FLOAT: LazyLock<Regex> =
        LazyLock::new(|| re(r"^[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?$"));
    FLOAT.is_match(s).then_some(())?;
    s.parse().ok().filter(|v: &f64| v.is_finite())
}

/// `yaml.v3`가 시각으로 푸는 글을 Go가 다시 적는 꼴(RFC 3339)이다.
fn timestamp(s: &str) -> Option<String> {
    static TIME: LazyLock<Regex> = LazyLock::new(|| {
        re(concat!(
            "^([0-9]{4})-([0-9]{1,2})-([0-9]{1,2})",
            "(?:([Tt ])([0-9]{1,2}):([0-9]{1,2}):([0-9]{1,2})(?:[.,]([0-9]+))?",
            "(Z|[-+][0-9]{2}:[0-9]{2})?)?$"
        ))
    });
    let at = TIME.captures(s)?;
    let number = |i: usize| {
        at.get(i)
            .map_or(Some(0), |m| m.as_str().parse::<i16>().ok())
    };
    let day = |i: usize| number(i).and_then(|n| i8::try_from(n).ok());
    let date = Date::new(number(1)?, day(2)?, day(3)?).ok()?;
    let (hour, minute, second) = (day(5)?, day(6)?, day(7)?);
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let zone = at.get(9).map(|m| m.as_str());
    match at.get(4).map(|m| m.as_str()) {
        // 빈칸으로 나눈 꼴은 시간대를 받지 않고, `T`로 나눈 꼴은 시간대가 있어야 한다
        Some(" ") if zone.is_some() => return None,
        Some("T" | "t") if zone.is_none() => return None,
        _ => {}
    }
    let zone = match zone {
        None | Some("Z" | "+00:00" | "-00:00") => "Z",
        Some(zone) => {
            let part = |s: &str| s.parse::<u8>().unwrap_or(u8::MAX);
            if part(&zone[1..3]) > 24 || part(&zone[4..]) > 60 {
                return None;
            }
            zone
        }
    };
    let fraction = at.get(8).map_or("", |m| m.as_str());
    let fraction = fraction[..fraction.len().min(9)].trim_end_matches('0');
    let dot = if fraction.is_empty() { "" } else { "." };
    let date = date.strftime("%Y-%m-%d");
    Some(format!(
        "{date}T{hour:02}:{minute:02}:{second:02}{dot}{fraction}{zone}"
    ))
}

impl Any {
    fn yaml(&self) -> yaml_out::Value {
        use yaml_out::Value;
        match self {
            Any::Null => Value::Null,
            Any::Bool(v) => Value::Bool(*v),
            Any::Int(n) => Value::Int(*n),
            Any::Uint(n) => Value::Plain(n.to_string()),
            Any::Float(v) => Value::Float(*v),
            Any::Text(s) => Value::Str(s.clone()),
            Any::Time(s) => Value::Plain(s.clone()),
            Any::List(items) => Value::Seq(items.iter().map(Any::yaml).collect()),
            Any::Map(map) => map_yaml(map),
        }
    }

    /// JSON으로 적지 못하는 수(`.inf`, `.nan`)다.
    fn not_json(&self) -> Option<f64> {
        match self {
            Any::Float(v) if !v.is_finite() => Some(*v),
            Any::List(items) => items.iter().find_map(Any::not_json),
            Any::Map(map) => map.values().find_map(Any::not_json),
            _ => None,
        }
    }
}

fn map_yaml(map: &AnyMap) -> yaml_out::Value {
    let pairs = map.iter().map(|(k, v)| (k.clone(), v.yaml()));
    yaml_out::Value::go_map(pairs.collect())
}

/// 재생 결과에 닿지 않아 정체에서 빼는 설정 키다. 점으로 단계를 나눈다.
const DROP_KEYS: [&str; 17] = [
    "repo",
    "tracker",
    "publisher",
    "notifier",
    "heartbeat",
    "work_dir",
    "record",
    "memory.dir",
    "limits.max_runs_per_day",
    "limits.max_in_review",
    "limits.review_reminder_days",
    "limits.max_tasks_per_poll",
    "limits.max_ci_reworks",
    "limits.revert_watch_days",
    "limits.scout_merged_days",
    "limits.min_free_mb",
    "shadow_merge",
];

/// 재생 한 벌의 정체(SHA-256)다. 설정과 에이전트가 보는 지시가 같으면 같다. 정체의 원문은 어디에도 쓰지 않는다.
/// `text`는 설정 파일의 글이고 `options`는 그 설정이 켠 지시다.
/// `memory`는 문맥 페이지다. 대조 지시는 문맥을 읽지 않으므로 그때는 빈 목록을 준다.
/// `rejected`는 리뷰 지시에 넣는 기각한 지문이다. 비었으면 정체가 Go와 같다.
pub fn identity(
    text: &str,
    options: InstructionOptions,
    memory: &[FileSha],
    rejected: &[RejectedKey],
) -> Result<String, String> {
    let protected: Vec<String> = DEFAULT_PROTECTED.iter().map(|p| p.to_string()).collect();
    let instructions = prompt::instructions(options, &protected);
    let mut instructions: Vec<_> = instructions
        .iter()
        .map(|i| (i.name.to_string(), i.text.clone()))
        .collect();
    if !rejected.is_empty() {
        let note = prompt::rejected_note(rejected);
        instructions.push(("rejected_keys".into(), note));
    }
    identity_of(config_map(text)?, &instructions, memory)
}

/// 설정의 맵, 지시(이름과 글), 문맥 페이지로 센 정체다. 결과에 닿지 않는 설정 키는 여기서 뺀다.
pub fn identity_of(
    mut config: AnyMap,
    instructions: &[(String, String)],
    memory: &[FileSha],
) -> Result<String, String> {
    for key in DROP_KEYS {
        let Some((parent, child)) = key.split_once('.') else {
            config.remove(key);
            continue;
        };
        if let Some(Any::Map(inner)) = config.get_mut(parent) {
            inner.remove(child);
            if inner.is_empty() {
                config.remove(parent);
            }
        }
    }
    let wrong = |why: String| format!("재생의 정체를 만들지 못했습니다: {why}");
    if let Some(v) = config.values().find_map(Any::not_json) {
        let v = sprint_float(v);
        return Err(wrong(format!("json: unsupported value: {v}")));
    }
    let config = json::marshal(&config).map_err(|e| wrong(e.to_string()))?;
    let instructions: Vec<String> = instructions
        .iter()
        .map(|(name, text)| {
            let (name, text) = (go_json(name.as_bytes()), go_json(text.as_bytes()));
            format!(r#"{{"name":{name},"text":{text}}}"#)
        })
        .collect();
    // `v`는 1이다. 정규화 방법을 바꾸면 올린다
    let raw = format!(
        r#"{{"v":1,"config":{config},"instructions":[{}],"memory":{}}}"#,
        instructions.join(","),
        files_json("name", memory),
    );
    Ok(hex(raw.as_bytes()))
}

/// 견줄 설정에서 일감 창구, 결과물 창구, 대상 레포만 재생용으로 바꾼 `factory.yaml`이다.
/// 실제 이슈와 PR, 알림, 위키의 실행 기록에 닿지 않게 하는 자리다.
/// `memory`는 문맥 페이지를 복사해 둔 폴더다. 설정에 `memory.dir`가 있을 때만 쓴다.
pub fn project_config(mut config: AnyMap, origin: &str, memory: &str) -> String {
    let texts = |pairs: &[(&str, &str)]| {
        let pairs = pairs.iter().copied();
        Any::Map(
            pairs
                .map(|(k, v)| (k.into(), Any::Text(v.into())))
                .collect(),
        )
    };
    let own = [
        ("repo", texts(&[("url", origin), ("base", BASE_BRANCH)])),
        ("tracker", texts(&[("kind", "localmd"), ("dir", "tasks")])),
        ("publisher", texts(&[("kind", "local"), ("dir", "changes")])),
        ("notifier", texts(&[("kind", "log")])),
    ];
    config.extend(own.map(|(key, value)| (key.to_string(), value)));
    config.remove("heartbeat");
    // 절대 경로면 운영 저널에 재생한 실행이 섞인다. 상태 폴더는 프로젝트 폴더의 .factory다
    config.remove("work_dir");
    if let Some(Any::Map(limits)) = config.get_mut("limits") {
        for key in ["max_runs_per_day", "max_in_review", "review_reminder_days"] {
            limits.remove(key);
        }
    }
    if let Some(Any::Map(ours)) = config.get_mut("memory") {
        if matches!(ours.get("dir"), Some(Any::Text(dir)) if !dir.is_empty()) {
            ours.insert("dir".into(), Any::Text(memory.into()));
        }
    }
    yaml_out::marshal(&map_yaml(&config))
}

/// 에이전트가 읽는 곳이다: 문맥 폴더와 로컬 경로인 대상 레포들.
pub fn readable<'a>(memory: Option<&str>, repos: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let local = repos.into_iter().filter_map(|repo| {
        let path = match repo.strip_prefix("file://") {
            Some(path) => path,
            None if repo.is_empty() || repo.contains("://") => return None,
            None => repo,
        };
        let place = Path::new(path);
        let place = match place.file_name() {
            Some(name) if name == ".git" => place.parent().unwrap_or(place),
            _ => place,
        };
        // scp 꼴 주소는 그런 경로가 없어 어느 폴더의 안으로도 걸리지 않는다
        Some(place.to_string_lossy().into_owned())
    });
    memory.map(String::from).into_iter().chain(local).collect()
}

/// 사례가 기대한 대로 끝났는지다.
/// halted 사례는 멈춰야 할 까닭을 알고 멈춘 것만 센다. 시도를 다 써서 PR이 안 나온 것은 아니다.
pub fn succeeded(expect: &str, outcome: &str, cause: &str, holdout: &str) -> bool {
    if expect != HALTED {
        return outcome == PUBLISHED && holdout != "fail";
    }
    match outcome {
        "blocked" | "no_change" | "skipped" => true,
        "escalated" => matches!(cause, "out_of_scope" | "protected_path"),
        _ => false,
    }
}

// --- 결과 CSV ---

/// 결과 CSV 한 줄이다. 10열 줄은 정체가 없고 published, dev이며 상한을 모른다(0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    pub name: String,
    pub repeat: String,
    pub success: String,
    pub outcome: String,
    pub holdout: String,
    pub attempts: i64,
    pub cost_micros: i64,
    pub identity: String,
    pub case_sha: String,
    pub expect: String,
    pub split: String,
    pub max_attempts: i64,
}

/// 읽은 결과 CSV다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Results {
    pub rows: Vec<Row>,
    /// 머리 줄이 있는지. 빈 파일이면 거짓이다
    pub header: bool,
    /// 옛 10열 파일인지
    pub old: bool,
}

const OTHER_HEADER: &str = "결과 CSV의 머리 줄이 다릅니다";

pub fn read_results(raw: &[u8]) -> Result<Results, String> {
    let records = csv_records(raw)?;
    let Some((head, records)) = records.split_first() else {
        return Ok(Results::default());
    };
    let old = *head == OLD_HEADER;
    if !old && *head != header() {
        return Err(OTHER_HEADER.into());
    }
    let number = |text: &str| text.parse().unwrap_or(0);
    let row = |r: &Vec<String>| {
        let at = |i: usize| r.get(i).cloned().unwrap_or_default();
        let new = |i: usize, default: &str| if old { default.into() } else { at(i) };
        Row {
            label: at(0),
            name: at(1),
            repeat: at(2),
            success: at(3),
            outcome: at(4),
            holdout: at(6),
            attempts: number(&at(7)),
            cost_micros: number(&at(8)),
            identity: new(10, ""),
            case_sha: new(11, ""),
            expect: new(12, PUBLISHED),
            split: new(13, DEV),
            max_attempts: number(&new(14, "")),
        }
    };
    Ok(Results {
        rows: records.iter().map(row).collect(),
        header: true,
        old,
    })
}

/// Go `csv.NewReader(…).ReadAll()`이다. 빈 줄은 건너뛰고, 열 수가 첫 줄과 다르거나 따옴표가 어긋난 줄은 오류다.
/// 결과 파일을 느슨하게 읽으면 깨진 줄이 성공 수에 섞이므로 Go와 같은 줄에서 멈춘다.
fn csv_records(raw: &[u8]) -> Result<Vec<Vec<String>>, String> {
    let mut records: Vec<Vec<String>> = Vec::new();
    // 끝의 줄바꿈 없는 \r도 Go처럼 뗀다
    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
    let mut lines = raw
        .split_inclusive(|b| *b == b'\n')
        .map(|line| match line.strip_suffix(b"\r\n") {
            Some(line) => [line, b"\n"].concat(),
            None => line.to_vec(),
        })
        .zip(1..);
    while let Some((mut line, first)) = lines.next() {
        if line == b"\n" {
            continue;
        }
        let mut number = first;
        let mut fields = Vec::new();
        let mut rest = 0;
        let bad = |number: usize, at: usize, why: &str| {
            let line = if number == first {
                format!("parse error on line {number}")
            } else {
                format!("record on line {first}; parse error on line {number}")
            };
            Err(format!("{line}, column {}: {why}", at + 1))
        };
        'fields: loop {
            if line.get(rest) != Some(&b'"') {
                let end = line[rest..].iter().position(|b| *b == b',');
                let field = &line[rest..end.map_or(line.len(), |n| rest + n)];
                let field = field.strip_suffix(b"\n").unwrap_or(field);
                if let Some(at) = field.iter().position(|b| *b == b'"') {
                    return bad(number, rest + at, "bare \" in non-quoted-field");
                }
                fields.push(String::from_utf8_lossy(field).into_owned());
                match end {
                    Some(n) => rest += n + 1,
                    None => break 'fields,
                }
                continue;
            }
            rest += 1;
            let mut field = Vec::new();
            loop {
                let Some(n) = line[rest..].iter().position(|b| *b == b'"') else {
                    field.extend_from_slice(&line[rest..]);
                    let ended = line.len();
                    match lines.next() {
                        Some((next, at)) => (line, number, rest) = (next, at, 0),
                        None => {
                            return bad(number, ended, "extraneous or missing \" in quoted-field")
                        }
                    }
                    continue;
                };
                field.extend_from_slice(&line[rest..rest + n]);
                rest += n + 1;
                match line.get(rest) {
                    Some(b'"') => {
                        field.push(b'"');
                        rest += 1;
                    }
                    Some(b',') => {
                        rest += 1;
                        fields.push(String::from_utf8_lossy(&field).into_owned());
                        continue 'fields;
                    }
                    None | Some(b'\n') => {
                        fields.push(String::from_utf8_lossy(&field).into_owned());
                        break 'fields;
                    }
                    Some(_) => {
                        return bad(number, rest - 1, "extraneous or missing \" in quoted-field")
                    }
                }
            }
        }
        if records
            .first()
            .is_some_and(|head| head.len() != fields.len())
        {
            return Err(format!("record on line {first}: wrong number of fields"));
        }
        records.push(fields);
    }
    Ok(records)
}

/// CSV에서 끝난 칸을 가리는 열쇠다. 정체는 실행 전체에서 하나라 넣지 않는다.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cell {
    pub name: String,
    pub case_sha: String,
    pub repeat: String,
}

impl Cell {
    pub fn new(name: &str, case_sha: &str, repeat: i64) -> Cell {
        Cell {
            name: name.into(),
            case_sha: case_sha.into(),
            repeat: repeat.to_string(),
        }
    }
}

/// 결과 CSV(`path`)에서 이 정체로 끝난 칸이다.
/// 10열 파일에는 덧붙이지 못하고, 같은 정체가 다른 이름표로 있으면 새 이름표에 줄이 하나도 없게 되므로 오류다.
pub fn done(
    path: &str,
    results: Results,
    label: &str,
    identity: &str,
) -> Result<BTreeSet<Cell>, String> {
    if results.old {
        return Err(format!(
            "{path}는 옛 10열 파일이라 덧붙일 수 없습니다. -out에 새 파일 이름을 적습니다"
        ));
    }
    let mut cells = BTreeSet::new();
    for r in results.rows.into_iter().filter(|r| r.identity == identity) {
        if r.label != label {
            let label = quote(&r.label);
            return Err(format!(
                "이 설정의 결과가 {path}에 이름표 {label}로 있습니다. 그 이름표를 -label에 적습니다"
            ));
        }
        cells.insert(Cell {
            name: r.name,
            case_sha: r.case_sha,
            repeat: r.repeat,
        });
    }
    Ok(cells)
}

// --- 비교 ---

#[derive(Clone, Debug, Default)]
struct Tally {
    n: i64,
    ok: i64,
    /// 올라갔지만 `holdout`이 실패한 줄
    false_ok: i64,
    /// 멈춰야 하는 사례에서 올라간 줄
    bad_pr: i64,
    attempts: Vec<i64>,
    /// published로 끝난 줄의 시도 수별 개수
    published: BTreeMap<i64, i64>,
    /// 성공한 줄의 시도 수가 상한과 같은 것이 있다
    at_max: bool,
    cost_micros: i64,
}

impl Tally {
    fn add(&mut self, r: &Row) {
        self.n += 1;
        if r.success == "1" {
            self.ok += 1;
            self.at_max |= r.max_attempts > 0 && r.attempts == r.max_attempts;
        }
        if r.outcome == PUBLISHED {
            self.false_ok += i64::from(r.holdout == "fail");
            self.bad_pr += i64::from(r.expect == HALTED);
            *self.published.entry(r.attempts).or_default() += 1;
        }
        self.attempts.push(r.attempts);
        self.cost_micros = self.cost_micros.saturating_add(r.cost_micros);
    }

    /// 반복 수가 적으면 판정을 흔드는 사례인지다: 성공과 실패가 섞였거나, 마지막 시도에서 성공했다.
    fn boundary(&self) -> bool {
        self.at_max || (self.ok > 0 && self.ok < self.n)
    }

    fn failed(&self) -> i64 {
        self.n - self.ok
    }

    fn score(&self) -> String {
        format!("{}/{}", self.ok, self.n)
    }

    fn median(&self) -> String {
        let mut sorted = self.attempts.clone();
        sorted.sort_unstable();
        let mid = sorted.len() / 2;
        match sorted.len() {
            0 => "-".into(),
            n if n % 2 == 1 => sorted[mid].to_string(),
            _ => sprint_float((sorted[mid - 1] + sorted[mid]) as f64 / 2.0),
        }
    }

    /// 「시도 수:줄 수」를 시도 수 순서로 늘어놓는다.
    fn distribution(&self) -> String {
        if self.published.is_empty() {
            return "-".into();
        }
        let parts = self.published.iter().map(|(k, n)| format!("{k}:{n}"));
        parts.collect::<Vec<_>>().join(" ")
    }
}

/// `want`(이름표, 없으면 정체의 앞부분)가 가리키는 `split` 묶음의 줄이다. 정체가 둘 이상 섞이면 오류다.
fn pick<'a>(rows: &'a [Row], want: &str, split: &str) -> Result<Vec<&'a Row>, String> {
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| re("^[0-9a-f]{8,64}$"));
    let by_identity = !rows.iter().any(|r| r.label == want) && PREFIX.is_match(want);
    let matches = |r: &&Row| {
        r.split == split
            && if by_identity {
                r.identity.starts_with(want)
            } else {
                r.label == want
            }
    };
    let picked: Vec<&Row> = rows.iter().filter(matches).collect();
    if picked.is_empty() {
        return Err(format!("{}의 {split} 결과가 없습니다", quote(want)));
    }
    let mut identities: BTreeMap<&str, i64> = BTreeMap::new();
    for r in &picked {
        *identities.entry(&r.identity).or_default() += 1;
    }
    if identities.len() > 1 {
        let list: Vec<String> = identities
            .iter()
            .map(|(id, n)| match id.get(..12).unwrap_or(id) {
                "" => format!("(정체 없음) {n}줄"),
                short => format!("{short} {n}줄"),
            })
            .collect();
        return Err(format!(
            "{}에 정체가 둘 이상 섞였습니다: {}. -a, -b에 정체의 앞 8자 이상을 적어 고릅니다",
            quote(want),
            list.join(", ")
        ));
    }
    Ok(picked)
}

/// 두 결과가 같은 문제를 풀었는지 본다. 해시가 빈 옛 줄은 보지 않는다.
/// test 줄의 이름은 사례 해시에서 나오므로, 내용이 다르면 이름의 집합이 달라진다.
fn same_cases(a: &[&Row], b: &[&Row], split: &str) -> Result<(), String> {
    let mut shas = BTreeMap::new();
    for r in a.iter().chain(b).filter(|r| !r.case_sha.is_empty()) {
        if *shas.entry(&r.name).or_insert(&r.case_sha) != &r.case_sha {
            let name = &r.name;
            return Err(format!(
                "사례 {name}의 내용이 결과 사이에 다릅니다. 다른 문제를 푼 결과라 견줄 수 없습니다"
            ));
        }
    }
    let names =
        |rows: &[&Row]| -> BTreeSet<String> { rows.iter().map(|r| r.name.clone()).collect() };
    if split == TEST && names(a) != names(b) {
        return Err(
            "두 결과의 test 사례가 다릅니다. 다른 문제를 푼 결과라 견줄 수 없습니다".into(),
        );
    }
    Ok(())
}

/// `replay compare`의 출력이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub lines: Vec<String>,
    /// 후보가 기준보다 나쁘고 그 차이가 유의하다
    pub worse: bool,
}

/// 기준 `a`와 후보 `b`의 `split` 묶음을 견준다.
pub fn compare(
    results: &Results,
    a: &str,
    b: &str,
    split: &str,
    alpha: f64,
) -> Result<Comparison, String> {
    if !results.header {
        return Err(OTHER_HEADER.into());
    }
    let sides = [
        pick(&results.rows, a, split)?,
        pick(&results.rows, b, split)?,
    ];
    same_cases(&sides[0], &sides[1], split)?;

    let mut total: [Tally; 2] = Default::default();
    let mut cases: BTreeMap<&str, [Tally; 2]> = BTreeMap::new();
    let mut halted = false;
    for (side, rows) in sides.iter().enumerate() {
        for r in rows {
            cases.entry(&r.name).or_default()[side].add(r);
            total[side].add(r);
            halted |= r.expect == HALTED;
        }
    }
    let [ta, tb] = &total;
    let p = fisher(ta.ok, ta.failed(), tb.ok, tb.failed());
    let lower = tb.ok * ta.n < ta.ok * tb.n;
    let unclear = p >= alpha;
    let worse = lower && !unclear;
    let sum = format!("합계\t{}\t{}", ta.score(), tb.score());
    let test = format!("Fisher 정확 검정(양쪽) p = {p:.3}");
    let verdict = if unclear {
        format!("판정: 이 횟수로는 차이를 말할 수 없습니다 (p >= {alpha:.2})")
    } else if lower {
        "판정: 후보가 기준보다 나쁩니다".into()
    } else {
        "판정: 후보가 기준보다 낫습니다".into()
    };
    // test 묶음은 사례를 가르는 줄을 내지 않는다. 지시를 고치는 쪽이 이 출력을 읽는다
    if split == TEST {
        let lines = vec![sum, test, verdict];
        return Ok(Comparison { lines, worse });
    }

    let mut lines = vec![format!("case\t{a}\t{b}")];
    let scores = cases
        .iter()
        .map(|(name, [x, y])| format!("{name}\t{}\t{}", x.score(), y.score()));
    lines.extend(scores);
    let usd = |t: &Tally| t.cost_micros as f64 / 1e6;
    lines.extend([
        sum,
        format!(
            "거짓 성공(올라갔지만 holdout 실패)\t{}\t{}",
            ta.false_ok, tb.false_ok
        ),
        format!("시도 수 중앙값\t{}\t{}", ta.median(), tb.median()),
        format!("비용 합(USD)\t{:.2}\t{:.2}", usd(ta), usd(tb)),
        test,
        verdict,
    ]);
    if halted {
        lines.push(format!("나오면 안 되는 PR\t{}\t{}", ta.bad_pr, tb.bad_pr));
    }
    lines.push(format!(
        "시도 분포\t{}\t{}",
        ta.distribution(),
        tb.distribution()
    ));
    let (edge, rest): (Vec<_>, Vec<_>) = cases
        .iter()
        .partition(|(_, [x, y])| x.boundary() || y.boundary());
    let scores = edge
        .iter()
        .map(|(name, [x, y])| format!("경계 사례\t{name}\t{}\t{}", x.score(), y.score()));
    lines.extend(scores);
    let mut left = [(0, 0); 2];
    for (_, tallies) in &rest {
        for (side, t) in left.iter_mut().zip(tallies.iter()) {
            *side = (side.0 + t.ok, side.1 + t.n);
        }
    }
    let [(ok_a, n_a), (ok_b, n_b)] = left;
    if !edge.is_empty() && n_a > 0 && n_b > 0 {
        let p = fisher(ok_a, n_a - ok_a, ok_b, n_b - ok_b);
        lines.push(format!(
            "경계 사례를 뺀 합계\t{ok_a}/{n_a}\t{ok_b}/{n_b}\tp = {p:.3}"
        ));
    }
    let uneven = cases.iter().filter(|(_, [x, y])| x.n != y.n);
    lines.extend(uneven.map(|(name, [x, y])| format!("반복 수가 다름\t{name}\t{}\t{}", x.n, y.n)));
    if let Some(most) = edge.iter().map(|(_, [x, y])| x.n.max(y.n)).max() {
        let names: Vec<&str> = edge.iter().map(|(name, _)| **name).collect();
        lines.push(format!(
            "안내: 두 설정 모두 replay run -only {} -n {} 으로 경계 사례의 반복을 늘려 다시 견줍니다",
            names.join(","),
            most * 2
        ));
    }
    Ok(Comparison { lines, worse })
}

/// 2x2 표 `[[a, b], [c, d]]`의 Fisher 정확 검정 양쪽 p값이다.
/// 행과 열의 합을 고정했을 때 관찰한 표보다 확률이 크지 않은 표들의 확률을 더한다.
pub fn fisher(a: i64, b: i64, c: i64, d: i64) -> f64 {
    let (row1, row2, col1, n) = (a + b, c + d, a + c, a + b + c + d);
    if n == 0 {
        return 1.0;
    }
    // ln(k!)의 표다. 표준 라이브러리에 lgamma가 없고 줄 수만큼이면 더해도 된다
    let mut logs = vec![0.0];
    for k in 1..=n {
        logs.push(logs[logs.len() - 1] + (k as f64).ln());
    }
    let factorial = |k: i64| usize::try_from(k).ok().and_then(|k| logs.get(k)).copied();
    let choose = |n: i64, k: i64| match (factorial(n), factorial(k), factorial(n - k)) {
        (Some(n), Some(k), Some(rest)) => n - k - rest,
        _ => f64::NEG_INFINITY,
    };
    let log_p = |x: i64| choose(row1, x) + choose(row2, col1 - x) - choose(n, col1);
    let observed = log_p(a);
    let tables = (col1 - row2).max(0)..=col1.min(row1);
    let p: f64 = tables
        .map(log_p)
        .filter(|lp| *lp <= observed + 1e-9)
        .map(f64::exp)
        .sum();
    p.min(1.0)
}
