//! 에이전트의 답을 읽는 판정: 멈춤·질문·삭제·문서 불일치 표시, 리뷰와 명세 검사의 판정, 지적의 지문,
//! 에이전트 명령의 출력(claude의 JSON, codex의 이벤트 줄).

use std::collections::BTreeSet;
use std::fmt;
use std::sync::LazyLock;

use gocompat::gofmt::{format_float_f, to_lower};
use gocompat::json::compact;
use redact::hidden::strip_hidden;
use regex::Regex;
use serde_json::value::RawValue;

use super::spec::list_item;
use super::{blank, re};
use json::{whole_members, whole_object};

/// 에이전트가 요구사항이 모순이거나 불가능하다고 알리고 멈출 때 쓰는 표시다.
pub const BLOCKED_MARKER: &str = "FACTORY_BLOCKED:";

/// 에이전트가 완료 조건만으로 정할 수 없는 선택을 사람에게 묻고 멈출 때 쓰는 표시다 (agent.ask_questions).
pub const QUESTION_MARKER: &str = "FACTORY_QUESTION:";

/// 에이전트가 지울 파일을 알리는 표시다. 에이전트에게는 셸 삭제 권한이 없어서 파이프라인이 경로를 검사한 뒤 지운다.
pub const DELETE_MARKER: &str = "FACTORY_DELETE:";

/// 에이전트가 문서와 코드가 다른 것을 알릴 때 쓰는 표시다. 대상 레포의 지시 파일이 이 줄을 요구한다.
pub const MISMATCH_MARKER: &str = "문서 불일치:";

/// 줄 맨 앞(공백 제외)의 표시 뒤에 적힌 글이다.
fn marked<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    Some(line.trim().strip_prefix(marker)?.trim())
}

/// 에이전트 답에서 마지막 멈춤 표시의 사유를 찾는다. 표시만 있고 사유가 없으면 빈 글이다.
pub fn blocked_reason(answer: &str) -> Option<String> {
    let found = answer.rsplit('\n').find_map(|l| marked(l, BLOCKED_MARKER));
    found.map(str::to_string)
}

/// 에이전트 답에서 질문 표시를 모두 읽는다. 표시 뒤가 빈 줄은 뺀다.
pub fn questions(answer: &str) -> Vec<String> {
    let found = answer
        .split('\n')
        .filter_map(|l| marked(l, QUESTION_MARKER));
    found
        .filter(|q| !q.is_empty())
        .map(str::to_string)
        .collect()
}

/// 에이전트 답에서 삭제 표시를 모두 읽는다. 줄마다 경로 하나이고 표시 뒤의 앞뒤 공백만 뺀다.
/// 경로가 빈 줄도 그대로 돌려준다. 지울지는 작업 폴더 쪽이 정한다.
pub fn deletes(answer: &str) -> Vec<String> {
    let found = answer.split('\n').filter_map(|l| marked(l, DELETE_MARKER));
    found.map(str::to_string).collect()
}

/// 에이전트 답에서 `MISMATCH_MARKER`로 시작하는 줄을 모두 읽는다. 앞의 공백, 인용 표시, 목록 기호는 빼고
/// 표시를 감싼 굵은 글씨 기호도 뺀다. 돌려주는 줄은 모두 `MISMATCH_MARKER`로 시작한다.
/// 보이지 않는 글은 지우고, 표시 뒤가 빈 줄은 뺀다.
pub fn doc_mismatches(answer: &str) -> Vec<String> {
    static QUOTE: LazyLock<Regex> = LazyLock::new(|| re(r"^[\t\n\f\r ]*(?:>[\t\n\f\r ]*)+"));
    let lines = answer.split('\n').map(|line| {
        let line = strip_hidden(line);
        let line = QUOTE.replace(&line, "");
        unbold_marker(list_item(&line).unwrap_or(&line).trim())
    });
    lines
        .filter(|l| l.strip_prefix(MISMATCH_MARKER).is_some_and(|r| !blank(r)))
        .collect()
}

/// 굵은 글씨로 시작하는 불일치 줄에서 그 기호 한 쌍을 뺀다. `**표시:** 글`, `**표시**: 글`, `**표시: 글**`을 읽는다.
/// 줄 전체가 굵으면 글에 든 `**`(경로 패턴)는 남긴다. 그 밖의 줄은 그대로 돌려준다.
fn unbold_marker(line: &str) -> String {
    let name = MISMATCH_MARKER.trim_end_matches(':');
    for bold in ["**", "__"] {
        let Some(inner) = line.strip_prefix(bold) else {
            continue;
        };
        if let Some(rest) = inner.strip_prefix(&format!("{name}{bold}:")) {
            return format!("{MISMATCH_MARKER}{rest}");
        }
        if let Some(rest) = inner.strip_prefix(MISMATCH_MARKER) {
            if let Some(after) = rest.strip_prefix(bold) {
                return format!("{MISMATCH_MARKER}{after}");
            }
            // 줄 전체가 굵으면 줄 끝의 기호가 닫는 기호다. 앞에 나온 `**`는 경로 패턴일 수 있어 남긴다.
            // `/` 바로 뒤에서 끝나는 기호는 줄 끝에 온 경로 패턴(`src/**`)으로 보고 아래로 넘긴다.
            if let Some(before) = rest.strip_suffix(bold).filter(|b| !b.ends_with('/')) {
                return format!("{MISMATCH_MARKER}{before}");
            }
            return format!("{MISMATCH_MARKER}{}", rest.replacen(bold, "", 1));
        }
    }
    line.to_string()
}

/// 답에서 판정을 읽지 못한 까닭이다. 어느 것도 통과로 보지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnswerError {
    /// 리뷰 판정이 든 JSON이 없음
    NoVerdict,
    /// `request_changes`인데 고칠 점의 목록이 비었음
    NoIssues,
    /// 항목별 판정의 수가 완료 조건 항목의 수와 다름
    CriteriaCount { got: usize, want: usize },
    /// 명세 검사의 결과가 든 JSON이 없음
    NoSpecCheck,
    /// 명세 검사가 `ready: false`인데 질문이 없음
    NoQuestions,
}

impl fmt::Display for AnswerError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            AnswerError::NoVerdict => f.write_str("리뷰 답에서 판정(JSON)을 읽지 못했습니다"),
            AnswerError::NoIssues => f.write_str("리뷰가 request_changes인데 고칠 점이 없습니다"),
            AnswerError::CriteriaCount { got, want } => write!(
                f,
                "리뷰 답의 항목별 판정이 {got}개입니다 (완료 조건 항목 {want}개)"
            ),
            AnswerError::NoSpecCheck => {
                f.write_str("명세 검사 답에서 결과(JSON)를 읽지 못했습니다")
            }
            AnswerError::NoQuestions => f.write_str("명세 검사가 ready false인데 질문이 없습니다"),
        }
    }
}

impl std::error::Error for AnswerError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Approve,
    RequestChanges,
}

impl Verdict {
    /// 리뷰어가 JSON에 적는 글자다.
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Approve => "approve",
            Verdict::RequestChanges => "request_changes",
        }
    }
}

/// 리뷰어의 답이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub verdict: Verdict,
    pub issues: Vec<String>,
    /// 항목별 판정을 켰을 때 완료 조건 항목마다 충족 여부
    pub criteria: Vec<bool>,
}

/// 리뷰어가 request_changes로 답했는데 비지 않은 지적이 없을 때 대신 쓰는 지적이다.
pub const NO_ISSUE_GIVEN: &str = "리뷰어가 지적 없이 수정을 요청했습니다";

/// 답을 끝맺는 가장 바깥의 JSON 객체다.
/// 앞에서부터 읽으며 객체를 통째로 넘겨서 안쪽 객체와 문자열 속의 `{`를 시작으로 세지 않는다.
/// 마지막 객체가 잘렸거나 해석되지 않거나 뒤에 다른 글이 있으면 앞이나 안쪽의 객체를 대신 쓰지 않는다.
/// 뒤에는 공백과 코드 블록을 닫는 기호만 올 수 있다. Go `lastObject`와 같다.
fn last_object(answer: &str) -> Option<&str> {
    // 이름과 쌍점이 이어져 객체의 시작으로 보는 `{`다. 이름의 따옴표가 틀린 것도 객체로 본다.
    // `{중괄호}`나 `if x {`처럼 설명 글에 든 중괄호는 맞지 않는다.
    static KEYED: LazyLock<Regex> = LazyLock::new(|| {
        re(r#"^\{[ \t\r\n]*(?:"(?:[^"\\]|\\[^\n])*"|["']?[A-Za-z_][A-Za-z0-9_]*["']?)[ \t\r\n]*:"#)
    });
    let (mut last, mut rest) = (None, answer);
    while let Some(start) = rest.find('{') {
        rest = &rest[start..];
        if let Some(object) = json::first_object(rest) {
            last = Some(object);
            rest = &rest[object.len()..];
        } else if KEYED.is_match(rest) {
            // 닫히지 않으면 잘린 객체다. 뒤에 읽히는 객체가 있어도 그 안쪽이다
            last = None;
            rest = &rest[closing_brace(rest)?..];
        } else {
            // `{` 바로 뒤에서 잘린 객체일 수 있어 앞에서 읽은 것을 버린다
            last = None;
            rest = &rest[1..];
        }
    }
    let closed = rest.trim_matches([' ', '\t', '\r', '\n', '`', '~']);
    last.filter(|_| closed.is_empty())
}

/// `text` 맨 앞의 `{`를 닫는 `}`의 바로 뒤 자리다. 큰따옴표 안의 중괄호는 세지 않는다.
fn closing_brace(text: &str) -> Option<usize> {
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    for (i, c) in text.bytes().enumerate() {
        match c {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            _ if quoted => {}
            b'{' => depth += 1,
            b'}' if depth == 1 => return Some(i + 1),
            b'}' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// 답을 끝맺는 JSON 객체 하나(`last_object`)에서 판정을 읽는다. 판정을 읽지 못하면 오류다 (통과로 보지 않는다).
pub fn parse_review(answer: &str) -> Result<Review, AnswerError> {
    let read = |text: &str| {
        let (mut verdict, mut issues, mut criteria) = (String::new(), None, None);
        for (key, value) in whole_members(text)? {
            match key.as_str() {
                "verdict" => json::set_string(value, &mut verdict)?,
                "issues" => issues = json::strings(value)?,
                "criteria" => criteria = json::list(value, json::set_bool)?,
                _ => {}
            }
        }
        let verdict = [Verdict::Approve, Verdict::RequestChanges]
            .into_iter()
            .find(|v| v.as_str() == verdict)?;
        Some(Review {
            verdict,
            issues: issues.unwrap_or_default(),
            criteria: criteria.unwrap_or_default(),
        })
    };
    let mut review = last_object(answer)
        .and_then(read)
        .ok_or(AnswerError::NoVerdict)?;
    let changes = review.verdict == Verdict::RequestChanges;
    if changes && review.issues.is_empty() {
        return Err(AnswerError::NoIssues);
    }
    review.issues.retain(|i| !blank(i));
    // 판정이 수정 요청이면 지적이 모두 빈 글이어도 수정 요청이다. 빈 지적은 다음 지시에 넣을 것이 없어 대신 쓴다.
    if changes && review.issues.is_empty() {
        review.issues.push(NO_ISSUE_GIVEN.to_string());
    }
    Ok(review)
}

/// `parse_review`로 판정을 읽고, `criteria`가 있으면 항목마다의 충족 여부를 맞춰 본다.
/// 길이가 다르면 읽지 못한 것이다. 충족하지 못한 항목이 있으면 그 항목을 고칠 점 앞에 넣고 수정 요청으로 본다.
pub fn parse_review_criteria(answer: &str, criteria: &[String]) -> Result<Review, AnswerError> {
    let mut review = parse_review(answer)?;
    if criteria.is_empty() {
        return Ok(review);
    }
    if review.criteria.len() != criteria.len() {
        return Err(AnswerError::CriteriaCount {
            got: review.criteria.len(),
            want: criteria.len(),
        });
    }
    let unmet: Vec<String> = (1..)
        .zip(criteria.iter().zip(&review.criteria))
        .filter(|(_, (_, met))| !**met)
        .map(|(n, (item, _))| format!("완료 조건 {n}번을 충족하지 못했습니다: {item}"))
        .collect();
    if !unmet.is_empty() {
        review.verdict = Verdict::RequestChanges;
        review.issues.splice(0..0, unmet);
    }
    Ok(review)
}

/// 명세 검사의 답에서 쓰는 질문의 상한이다. 지시에도 같은 수를 적는다.
const MAX_SPEC_QUESTIONS: usize = 5;

/// 명세 검사의 답이다. 질문이 있으면 `ready` 값과 상관없이 질문이 있는 것이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecAnswer {
    pub ready: bool,
    pub questions: Vec<String>,
}

/// 답을 끝맺는 JSON 객체 하나(`last_object`)에서 `ready`와 질문을 읽는다. 읽지 못하면 오류다 (검사를 통과한 것으로 보지 않는다).
pub fn parse_spec_check(answer: &str) -> Result<SpecAnswer, AnswerError> {
    let read = |text: &str| {
        let (mut ready, mut questions) = (None, None);
        for (key, value) in whole_members(text)? {
            match key.as_str() {
                "ready" if value.get() == "null" => ready = None,
                "ready" => json::set_bool(value, ready.insert(false))?,
                "questions" => questions = json::strings(value)?,
                _ => {}
            }
        }
        Some(SpecAnswer {
            ready: ready?,
            questions: questions.unwrap_or_default(),
        })
    };
    let mut spec = last_object(answer)
        .and_then(read)
        .ok_or(AnswerError::NoSpecCheck)?;
    spec.questions.retain(|q| !blank(q));
    if !spec.ready && spec.questions.is_empty() {
        return Err(AnswerError::NoQuestions);
    }
    spec.questions.truncate(MAX_SPEC_QUESTIONS);
    Ok(spec)
}

/// 지문의 최대 길이다. 이보다 길면 원인을 줄인 것이 아니라 문장을 옮긴 것으로 보고 버린다.
const KEY_MAX_LEN: usize = 60;

/// 지어 온 지문을 소문자, 숫자, 하이픈만 남긴 꼴로 만든다. 꼴에 맞지 않으면 빈 값이다.
pub fn normalize_key(key: &str) -> String {
    let key = to_lower(key.trim()).replace(['_', ' '], "-");
    let key = key.trim_matches('-');
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if key.len() > KEY_MAX_LEN || key.contains("--") || !key.chars().all(allowed) {
        return String::new();
    }
    key.to_string()
}

/// 답을 끝맺는 JSON 객체 하나(`last_object`)에서 지문을 읽어 지적 `n`개에 맞춘다. 읽지 못하면 모두 빈 값이다.
/// 지문 수가 `n`과 다르면 어느 지적의 지문인지 알 수 없어 모두 빈 값이다. 꼴이 틀린 지문도 그 자리만 빈 값이다.
pub fn parse_keys(answer: &str, n: usize) -> Vec<String> {
    let read = |text: &str| {
        let mut keys = None;
        for (key, value) in whole_members(text)? {
            if key == "keys" {
                keys = json::strings(value)?;
            }
        }
        keys
    };
    match last_object(answer).and_then(read) {
        Some(keys) if keys.len() == n => keys.iter().map(|k| normalize_key(k)).collect(),
        _ => vec![String::new(); n],
    }
}

/// 실행 기록에 남길 지적 목록이다. 지문이 있는 지적은 앞에 `[지문]`을 붙인다.
/// 위키가 실행 기록 원본에서 이 꼴을 읽어 다른 실행에서 되풀이된 지적을 센다(llm-wiki의 --repeated-findings). 바꾸면 그쪽도 고친다.
pub fn keyed_issues(issues: &[String], keys: &[String]) -> String {
    let lines =
        issues
            .iter()
            .enumerate()
            .map(|(i, issue)| match keys.get(i).filter(|k| !k.is_empty()) {
                Some(key) => format!("- [{key}] {issue}"),
                None => format!("- {issue}"),
            });
    lines.collect::<Vec<_>>().join("\n")
}

/// `agent.transient_patterns`를 적지 않았을 때 쓰는 일시 오류 패턴이다: 과부하, API 5xx, 연결 끊김.
/// Go의 `\d`를 `[0-9]`로 적은 것만 다르다.
pub const DEFAULT_TRANSIENT_PATTERNS: &[&str] = &[
    r"(?i)overloaded",
    r"(?i)api error: 5[0-9][0-9]",
    r"(?i)(econnreset|etimedout|socket hang up)",
];

/// `agent.limit_patterns`를 적지 않았을 때 쓰는 사용량 한도 패턴이다.
/// `usage_limit_reached`는 5시간 한도에 걸린 `claude -p --output-format json`의 `api_error` 값이다(Go `DefaultLimitPatterns`의 주석).
pub const DEFAULT_LIMIT_PATTERNS: &[&str] =
    &[r"(?i)hit your (session|weekly|usage) limit|usage_limit_reached"];

/// 에이전트가 자기 비용 상한에 닿아 끝났을 때 JSON 출력의 `subtype`. Claude Code의 `--max-budget-usd`다.
pub const SUBTYPE_MAX_BUDGET: &str = "error_max_budget_usd";
/// 에이전트가 자기 턴 상한에 닿아 끝났을 때 JSON 출력의 `subtype`. Claude Code의 `--max-turns`다.
pub const SUBTYPE_MAX_TURNS: &str = "error_max_turns";

/// 에이전트 명령의 출력을 읽은 것이다. 모르는 값은 0이나 빈 값이다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentOutput {
    pub text: String,
    /// 미국 달러 × 1,000,000
    pub cost_micros: i64,
    pub turns: i64,
    /// JSON 출력의 subtype(success, error_max_budget_usd 등)
    pub subtype: String,
    /// JSON 출력의 modelUsage에 든 모델 이름을 이름순으로 쉼표로 이은 것
    pub model: String,
}

/// 에이전트 출력을 읽는다. codex exec --json의 이벤트 줄이 있으면 그것으로 읽는다.
/// 그 밖에는 claude -p --output-format json처럼 출력 전체가 JSON 객체 하나이고 `result`가 글자이면
/// `result`가 답이고 비용, 턴 수, subtype, 모델을 함께 읽는다. 형이 맞지 않는 값은 0이나 빈 값으로 둔다.
/// `result`가 없어도 `"is_error": true`인 오류 결과면 그 값들을 읽고 답은 출력 그대로 둔다. 상한에 닿아 끝난 실행에도 든 비용이 있기 때문이다.
/// 그 밖의 출력은 그대로 답이고 비용과 턴 수는 0이다. JSON으로 읽지 못하는 것을 오류로 보지 않는다.
pub fn parse_agent_output(out: &str) -> AgentOutput {
    if let Some(r) = parse_codex(out) {
        return r;
    }
    let mut r = AgentOutput {
        text: out.to_string(),
        ..AgentOutput::default()
    };
    let Some(fields) = whole_object(out) else {
        return r;
    };
    match fields.get("result").and_then(json::string) {
        Some(text) => r.text = text,
        None if fields.is_error() => {}
        None => return r,
    }
    r.subtype = fields.text("subtype");
    if let Some(cost) = fields.number::<f64>("total_cost_usd") {
        // 유한하지 않은 값은 Go에서 형이 맞지 않는 값이다
        if cost.is_finite() && cost > 0.0 {
            r.cost_micros = (cost * 1e6).round() as i64;
        }
    }
    r.turns = fields.number::<i64>("num_turns").unwrap_or(0).max(0);
    if let Some(usage) = fields.get("modelUsage").and_then(|v| whole_object(v.get())) {
        let models: BTreeSet<&str> = usage.names().collect();
        r.model = models.into_iter().collect::<Vec<_>>().join(",");
    }
    r
}

/// codex exec --json의 출력을 읽는다. `thread.`·`turn.`·`item.`으로 시작하는 type의 JSON 줄이 하나라도 있어야 Codex 출력으로 본다.
/// 답은 마지막 `item.completed` 가운데 `item.type`이 `agent_message`인 것의 `text`다. 없으면 출력 그대로가 답이다.
/// 턴 수는 `turn.completed`의 개수다. Codex는 비용을 내지 않아 비용은 0이다. JSON이 아닌 줄(표준 오류)은 건너뛴다.
/// 이벤트 이름과 필드는 https://learn.chatgpt.com/docs/non-interactive-mode 의 예시를 따랐다.
fn parse_codex(out: &str) -> Option<AgentOutput> {
    let mut r = AgentOutput {
        text: out.to_string(),
        ..AgentOutput::default()
    };
    let mut seen = false;
    for event in out.split('\n').filter_map(CodexEvent::read) {
        let known = |(prefix, _): (&str, &str)| matches!(prefix, "thread" | "turn" | "item");
        if !event.kind.split_once('.').is_some_and(known) {
            continue;
        }
        seen = true;
        if event.kind == "turn.completed" {
            r.turns += 1;
        } else if event.kind == "item.completed" && event.item_kind == "agent_message" {
            let mut text = String::new();
            if event
                .text
                .is_some_and(|v| json::set_string(v, &mut text).is_some())
            {
                r.text = text;
            }
        }
    }
    seen.then_some(r)
}

/// codex의 이벤트 줄에서 읽는 필드다.
#[derive(Default)]
struct CodexEvent<'a> {
    kind: String,
    item_kind: String,
    text: Option<&'a RawValue>,
}

impl<'a> CodexEvent<'a> {
    fn read(line: &'a str) -> Option<CodexEvent<'a>> {
        let mut event = CodexEvent::default();
        for (key, value) in whole_members(line.trim())? {
            match key.as_str() {
                "type" => json::set_string(value, &mut event.kind)?,
                "item" if value.get() != "null" => {
                    for (key, value) in whole_members(value.get())? {
                        match key.as_str() {
                            "type" => json::set_string(value, &mut event.item_kind)?,
                            "text" => event.text = Some(value),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        Some(event)
    }
}

/// 출력이 JSON 객체이면 `total_cost_usd`와 `num_turns`에 앞 호출들의 비용과 턴 수를 더한 출력이다.
/// 더할 것이 없거나 출력이 JSON 객체가 아니면 그대로 돌려준다. 그때 앞 호출의 몫은 저널에 남지 않는다.
pub fn with_earlier(out: &str, cost_micros: i64, turns: i64) -> String {
    if cost_micros == 0 && turns == 0 {
        return out.to_string();
    }
    let Some(fields) = whole_object(out) else {
        return out.to_string();
    };
    let now = parse_agent_output(out);
    let cost = format_float_f(now.cost_micros.saturating_add(cost_micros) as f64 / 1e6);
    let turns = now.turns.saturating_add(turns).to_string();
    let mut names: BTreeSet<&str> = fields.names().collect();
    names.extend(["total_cost_usd", "num_turns"]);
    let members = names.into_iter().map(|name| {
        let value = match name {
            "total_cost_usd" => cost.clone(),
            "num_turns" => turns.clone(),
            _ => fields.get(name).map(json::squeeze).unwrap_or_default(),
        };
        format!("{}:{value}", compact(&name).trim_end())
    });
    format!("{{{}}}", members.collect::<Vec<_>>().join(","))
}

/// 실패한 명령의 출력에서 일시 오류 패턴에 맞는 첫 글이다.
/// JSON 객체(출력 전체나 한 줄)는 `"is_error": true`일 때 subtype과 errors의 글에만 맞춘다. 답 글(result)은 에이전트가 쓴 글이라 보지 않는다.
/// JSON이 아닌 줄(표준 오류 등)은 줄 전체에 맞춘다.
pub fn transient_line(out: &str, patterns: &[Regex]) -> Option<String> {
    match_line(out, patterns, error_text)
}

/// 실패한 명령의 출력에서 한도 패턴에 맞는 첫 글이다.
/// `transient_line`과 같되 JSON 오류 결과에서는 CLI가 채우는 api_error와 api_error_type도 본다.
/// 5시간 한도에 걸린 claude -p의 출력은 subtype이 success이고 errors가 없어 한도 신호가 이 두 필드에만 있다.
pub fn limit_line(out: &str, patterns: &[Regex]) -> Option<String> {
    match_line(out, patterns, |fields| {
        let mut text = error_text(fields);
        if !text.is_empty() {
            for key in ["api_error", "api_error_type"] {
                let v = fields.text(key);
                if !v.is_empty() {
                    text = format!("{text}\n{v}");
                }
            }
        }
        text
    })
}

/// 출력에서 패턴에 맞는 첫 글이다. JSON 객체(출력 전체나 한 줄)는 `text`가 고른 글에만, 그 밖의 줄은 줄 전체에 맞춘다.
fn match_line(
    out: &str,
    patterns: &[Regex],
    text: impl Fn(&json::Fields) -> String,
) -> Option<String> {
    let first = |s: &str| {
        s.split('\n')
            .find(|line| patterns.iter().any(|p| p.is_match(line)))
            .map(|line| line.trim().to_string())
            // 빈 글에 맞는 패턴은 맞지 않은 것과 같다
            .filter(|line| !line.is_empty())
    };
    if let Some(fields) = whole_object(out) {
        return first(&text(&fields));
    }
    out.split('\n').find_map(|line| match whole_object(line) {
        Some(fields) => first(&text(&fields)),
        None => first(line),
    })
}

/// 오류 결과(`"is_error": true`)의 subtype과 errors 글을 줄로 이은 것이다. 오류 결과가 아니면 빈 값이다.
fn error_text(fields: &json::Fields) -> String {
    if !fields.is_error() {
        return String::new();
    }
    let mut lines = vec![fields.text("subtype")];
    if let Some(errors) = fields.get("errors") {
        match json::string(errors) {
            Some(one) => lines.push(one),
            None => lines.extend(json::strings_lossy(errors)),
        }
    }
    lines.join("\n")
}

/// Go `encoding/json`의 규칙으로 JSON을 읽는다.
///
/// `serde_json`으로 바로 풀면 갈리는 것이 있어 값을 글(`RawValue`)로 받아 여기서 푼다.
/// - 짝이 없는 서로게이트(`\ud83d`)를 Go는 U+FFFD로 바꾸고 `serde_json`은 오류로 침. 이모지 가운데서 잘린 글에 나옴
/// - Go 구조체의 열쇠는 대소문자를 가리지 않음. 같은 열쇠가 또 나오면 뒤의 것을 씀
/// - `null`은 그 자리의 값을 바꾸지 않음
/// - 읽지 않는 자리의 아주 큰 수(`1e999`)는 오류가 아님
///
/// 만 겹이 넘게 겹친 값은 Go가 오류로 치지만 여기서는 읽는다.
mod json {
    use std::collections::BTreeMap;
    use std::fmt;
    use std::str::FromStr;

    use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
    use serde_json::value::RawValue;

    /// 객체의 열쇠와 값을 적힌 순서대로 둔 것. 열쇠도 따옴표가 있는 글 그대로다.
    struct Members<'a>(Vec<(&'a RawValue, &'a RawValue)>);

    impl<'de> Deserialize<'de> for Members<'de> {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct Read;
            impl<'de> Visitor<'de> for Read {
                type Value = Members<'de>;

                fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                    f.write_str("JSON 객체")
                }

                fn visit_map<A: MapAccess<'de>>(
                    self,
                    mut map: A,
                ) -> Result<Members<'de>, A::Error> {
                    let mut out = Vec::new();
                    while let Some(member) = map.next_entry()? {
                        out.push(member);
                    }
                    Ok(Members(out))
                }
            }
            d.deserialize_map(Read)
        }
    }

    /// `{`로 시작하는 글의 앞에 있는 JSON 객체 하나. 뒤에 남은 글은 보지 않는다.
    pub fn first_object(text: &str) -> Option<&str> {
        let mut de = serde_json::Deserializer::from_str(text);
        Some(<&RawValue>::deserialize(&mut de).ok()?.get())
    }

    /// 글 전체가 객체 하나이면 그 열쇠와 값이다. 열쇠는 `fold`를 거친 것이다.
    pub fn whole_members(text: &str) -> Option<Vec<(String, &RawValue)>> {
        serde_json::from_str(text).ok().map(folded)
    }

    fn folded(members: Members<'_>) -> Vec<(String, &RawValue)> {
        let members = members.0.into_iter();
        members.map(|(k, v)| (fold(&unquote(k)), v)).collect()
    }

    /// Go 구조체 필드의 이름 맞추기. 단순 접기에서 ASCII 글자와 만나는 것은 `ſ`와 켈빈 기호뿐이다.
    fn fold(key: &str) -> String {
        key.chars()
            .map(|c| match c {
                'ſ' => 's',
                '\u{212a}' => 'k',
                c => c.to_ascii_lowercase(),
            })
            .collect()
    }

    /// Go `map[string]json.RawMessage`. 열쇠의 대소문자를 가리고, 같은 열쇠는 뒤의 것을 쓴다.
    pub struct Fields<'a>(BTreeMap<String, &'a RawValue>);

    /// 글 전체가 JSON 객체 하나이면 그 필드다.
    pub fn whole_object(text: &str) -> Option<Fields<'_>> {
        let members: Members = serde_json::from_str(text).ok()?;
        let members = members.0.into_iter();
        Some(Fields(members.map(|(k, v)| (unquote(k), v)).collect()))
    }

    impl<'a> Fields<'a> {
        pub fn get(&self, name: &str) -> Option<&'a RawValue> {
            self.0.get(name).copied()
        }

        pub fn names(&self) -> impl Iterator<Item = &str> {
            self.0.keys().map(String::as_str)
        }

        /// 글자가 아니면 빈 값이다.
        pub fn text(&self, name: &str) -> String {
            self.get(name).and_then(string).unwrap_or_default()
        }

        /// 수가 아니거나 `T`로 읽지 못하면 `None`이다. `1.0`은 정수로 읽지 않는다.
        pub fn number<T: FromStr>(&self, name: &str) -> Option<T> {
            self.get(name)?.get().parse().ok()
        }

        pub fn is_error(&self) -> bool {
            self.get("is_error").is_some_and(|v| v.get() == "true")
        }
    }

    /// 글자이면 푼 값이다.
    pub fn string(v: &RawValue) -> Option<String> {
        v.get().starts_with('"').then(|| unquote(v))
    }

    /// 글자이면 `to`에 넣고 `null`이면 그대로 둔다. 형이 다르면 `None`이다.
    pub fn set_string(v: &RawValue, to: &mut String) -> Option<()> {
        if v.get() != "null" {
            *to = string(v)?;
        }
        Some(())
    }

    /// 논리값이면 `to`에 넣고 `null`이면 그대로 둔다. 형이 다르면 `None`이다.
    pub fn set_bool(v: &RawValue, to: &mut bool) -> Option<()> {
        if v.get() != "null" {
            *to = v.get().parse().ok()?;
        }
        Some(())
    }

    /// 목록을 읽는다. `null`이면 안쪽이 `None`(Go의 nil)이고, 목록이 아니거나 형이 다른 값이 있으면 바깥이 `None`이다.
    /// 목록 안의 `null`은 `T`의 기본값이다.
    pub fn list<T: Default>(
        v: &RawValue,
        set: impl Fn(&RawValue, &mut T) -> Option<()>,
    ) -> Option<Option<Vec<T>>> {
        if v.get() == "null" {
            return Some(None);
        }
        let items: Vec<&RawValue> = serde_json::from_str(v.get()).ok()?;
        let read = |item: &&RawValue| {
            let mut value = T::default();
            set(item, &mut value).map(|()| value)
        };
        items.iter().map(read).collect::<Option<Vec<T>>>().map(Some)
    }

    pub fn strings(v: &RawValue) -> Option<Option<Vec<String>>> {
        list(v, set_string)
    }

    /// 글자의 목록. 글자가 아닌 값의 자리는 빈 글이고, 목록이 아니면 비어 있다.
    pub fn strings_lossy(v: &RawValue) -> Vec<String> {
        let items: Vec<&RawValue> = serde_json::from_str(v.get()).unwrap_or_default();
        items
            .into_iter()
            .map(|i| string(i).unwrap_or_default())
            .collect()
    }

    /// Go가 `json.RawMessage`를 다시 쓰는 꼴: 글자 밖의 공백을 빼고 U+2028, U+2029를 이스케이프한다.
    pub fn squeeze(v: &RawValue) -> String {
        let (mut quoted, mut escaped) = (false, false);
        let mut out = String::with_capacity(v.get().len());
        for c in v.get().chars() {
            match c {
                ' ' | '\t' | '\n' | '\r' if !quoted => continue,
                '\u{2028}' => out.push_str("\\u2028"),
                '\u{2029}' => out.push_str("\\u2029"),
                c => out.push(c),
            }
            if c == '"' && !escaped {
                quoted = !quoted;
            }
            escaped = c == '\\' && !escaped;
        }
        out
    }

    /// 따옴표로 감싼 JSON 글자를 푼다. 문법은 `serde_json`이 이미 봤다. 짝이 없는 서로게이트는 U+FFFD가 된다.
    fn unquote(v: &RawValue) -> String {
        let text = v.get();
        let mut rest = text.get(1..text.len() - 1).unwrap_or_default();
        let mut out = String::with_capacity(rest.len());
        while let Some((plain, after)) = rest.split_once('\\') {
            out.push_str(plain);
            let mut chars = after.chars();
            let c = chars.next().unwrap_or_default();
            rest = chars.as_str();
            out.push(match c {
                'b' => '\u{8}',
                'f' => '\u{c}',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'u' => {
                    let high = hex(rest);
                    rest = rest.get(4..).unwrap_or_default();
                    let low = rest.strip_prefix("\\u").map(hex);
                    match low.and_then(|low| char::decode_utf16([high, low]).next()) {
                        // 뒤의 것까지 써서 한 글자가 될 때만 뒤의 것을 넘긴다
                        Some(Ok(c)) if c.len_utf16() == 2 => {
                            rest = rest.get(6..).unwrap_or_default();
                            c
                        }
                        _ => char::from_u32(high.into()).unwrap_or(char::REPLACEMENT_CHARACTER),
                    }
                }
                c => c,
            });
        }
        out.push_str(rest);
        out
    }

    /// 앞의 네 글자를 16진수로 읽는다.
    fn hex(s: &str) -> u16 {
        let digits = s.get(..4).unwrap_or_default();
        u16::from_str_radix(digits, 16).unwrap_or(0xFFFD)
    }
}
