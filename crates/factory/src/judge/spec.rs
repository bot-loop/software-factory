//! 일감 글을 읽는 판정: 완료 조건 관문, 고쳐도 되는 경로, 사람이 본 글.

use std::sync::LazyLock;

use gocompat::gofmt::to_lower;
use redact::hidden::strip_hidden;
use regex::Regex;

use super::blocks::{after_note_head, note_lines, prose_lines};
use super::comments::{keep_scope, LOST_SCOPE_ITEM, LOST_SCOPE_SECTION};
use super::hidden::sanitize;
use super::re;
use crate::core::Task;

static HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"^#{1,6}[\t\n\f\r ]+(.*)$"));
static LIST_ITEM: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^[\t\n\f\r ]*(?:[-*+]|[0-9]+[.)])[\t\n\f\r ]+",
        r"(?:\[[ xX]\][\t\n\f\r ]+)?([^\t\n\f\r ].*)$"
    ))
});
static UNDECIDED: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)미정|(?-u:\b)TBD(?-u:\b)|(?-u:\b)TODO(?-u:\b)"));
static ALLOWED_ITEM: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(고쳐도 되는 경로|allowed paths)"));
static BACKTICKED: LazyLock<Regex> = LazyLock::new(|| re("`([^`]+)`"));

/// 일감 본문에서 테스트 삭제와 건너뛰기 추가를 허용하는 줄의 첫머리다.
pub const ALLOW_TEST_DELETION: &str = "테스트 삭제 허용";

/// 경로 패턴 하나의 글자 수 상한이다.
const MAX_PATH_PATTERN: usize = 256;

/// 제목 줄이면 `#`을 뗀 제목을 소문자로 준다.
fn heading(line: &str) -> Option<String> {
    let title = HEADING.captures(line.trim())?.get(1)?;
    Some(to_lower(title.as_str()))
}

/// 목록 항목이면 기호와 체크박스를 뗀 글이다.
pub(super) fn list_item(line: &str) -> Option<&str> {
    Some(LIST_ITEM.captures(line)?.get(1)?.as_str())
}

/// 코드 블록 밖에서 제목, 목록 항목, 「테스트 삭제 허용」으로 읽히는 줄인지다.
pub(super) fn grants(line: &str) -> bool {
    heading(line).is_some()
        || list_item(line).is_some()
        || line.trim().starts_with(ALLOW_TEST_DELETION)
}

/// 완료 조건 절의 목록 항목, 모든 제목 줄(소문자), 완료 조건 절이 있었는지.
struct Criteria<'a> {
    items: Vec<&'a str>,
    titles: Vec<String>,
    found: bool,
}

/// 코드 블록과 각주 안의 줄은 세지 않는다(`prose_lines`). 아래의 허용 경로와 테스트 삭제 허용도 같다.
fn read_criteria(body: &str) -> Criteria<'_> {
    let mut out = Criteria {
        items: Vec::new(),
        titles: Vec::new(),
        found: false,
    };
    let mut in_section = false;
    for line in prose_lines(body) {
        if let Some(title) = heading(line) {
            // llm-wiki의 tools/lint.py가 같은 절 제목을 쓴다(TASK_HEADINGS). 바꾸면 그쪽도 고친다.
            in_section = title.contains("완료 조건") || title.contains("acceptance criteria");
            out.found |= in_section;
            out.titles.push(title);
        } else if in_section {
            out.items.extend(list_item(line));
        }
    }
    out
}

/// 일감 설명이 맡길 만한지 본다. 문제가 없으면 `None`이다.
/// 완료 조건 절이 있고, 항목이 하나 이상이며, 미정 표시가 남아 있지 않아야 한다. 고쳐도 되는 경로를 적었으면 모두 경로 패턴이어야 한다.
/// `required`는 대상 레포가 정한 절 제목이다. 제목 줄에 그 낱말이 들어 있으면 있는 것으로 본다(대소문자 무시, 부분 일치).
/// 절 안의 항목 수는 보지 않는다.
pub fn spec_problem(body: &str, required: &[String]) -> Option<String> {
    if body.starts_with(LOST_SCOPE_SECTION) {
        return allowed_path_problem(body);
    }
    let criteria = read_criteria(body);
    if !criteria.found {
        return Some("설명에 `## 완료 조건` 절이 없습니다.".to_string());
    }
    if criteria.items.is_empty() {
        return Some("`## 완료 조건` 절에 항목이 없습니다.".to_string());
    }
    if let Some(item) = criteria.items.iter().find(|c| UNDECIDED.is_match(c)) {
        return Some(format!("완료 조건에 미정 표시가 남아 있습니다: {item}"));
    }
    if let Some(problem) = allowed_path_problem(body) {
        return Some(problem);
    }
    let missing = required.iter().find(|r| {
        let want = to_lower(r);
        !criteria.titles.iter().any(|t| t.contains(&want))
    })?;
    Some(format!("설명에 `## {missing}` 절이 없습니다."))
}

/// 일감 설명의 완료 조건 항목이다. `spec_problem`이 보는 항목과 같다. 절이 없으면 비어 있다.
pub fn criteria(body: &str) -> Vec<String> {
    let items = read_criteria(body).items;
    items.into_iter().map(str::to_string).collect()
}

/// 일감 글의 범위 절(제목에 「범위」나 scope, 대소문자 무시)에서 「고쳐도 되는 경로」나 allowed paths로 시작하는
/// 목록 항목을 찾아 그 줄의 백틱 안 값을 경로 패턴으로 돌려준다. 규칙은 보호 경로와 같다. 비어 있으면 범위를 검사하지 않는다.
/// 패턴으로 볼 수 없는 값도 빼지 않는다. 그런 값이 있는 일감은 `allowed_path_problem`이 구현 전에 멈춘다.
pub fn allowed_paths(body: &str) -> Vec<String> {
    read_allowed_paths(body).0
}

/// 고쳐도 되는 경로에 패턴으로 볼 수 없는 값이 있으면 그 사유다. 값은 옮겨 적지 않고 몇 번째인지만 적는다.
pub fn allowed_path_problem(body: &str) -> Option<String> {
    read_allowed_paths(body).1
}

pub(super) fn read_allowed_paths(body: &str) -> (Vec<String>, Option<String>) {
    let (paths, mut problem) = scope_of(prose_lines(body));
    if scope_in_note(note_lines(body)) {
        problem = Some(NOTE_SCOPE_PROBLEM.to_string());
    }
    (paths, problem)
}

/// 각주에 범위를 적은 일감을 멈추는 사유다.
const NOTE_SCOPE_PROBLEM: &str =
    "각주에 적은 `고쳐도 되는 경로`는 읽지 않습니다. 범위는 각주 밖의 본문에 적어 주세요.";

/// 각주의 줄에 고쳐도 되는 경로 항목이 있는지다. 어느 절인지와 부르는 각주인지는 보지 않는다.
/// 각주의 범위를 말없이 버리면 사람이 화면에서 본 제한이 풀린 채로 구현이 돈다.
pub(super) fn scope_in_note<S: AsRef<str>>(mut lines: impl Iterator<Item = S>) -> bool {
    lines.any(|line| {
        // 인용, 각주 머리, 목록 기호를 바깥부터 뗀다
        let (mut rest, mut item) = (line.as_ref(), false);
        loop {
            rest = rest.trim_start_matches([' ', '\t']);
            if let Some(inner) = rest.strip_prefix('>').or_else(|| after_note_head(rest)) {
                rest = inner;
            } else if let Some(inner) = list_item(rest) {
                (rest, item) = (inner, true);
            } else {
                return item && ALLOWED_ITEM.is_match(rest);
            }
        }
    })
}

/// 코드 블록 밖의 줄에서 고쳐도 되는 경로와 그 문제를 읽는다.
pub(super) fn scope_of<S: AsRef<str>>(
    lines: impl Iterator<Item = S>,
) -> (Vec<String>, Option<String>) {
    let (mut paths, mut problem) = (Vec::new(), None);
    let mut n = 0;
    let mut in_section = false;
    for line in lines {
        let line = line.as_ref();
        if let Some(title) = heading(line) {
            in_section = title.contains("범위") || title.contains("scope");
            continue;
        }
        let Some(item) = list_item(line).filter(|i| in_section && ALLOWED_ITEM.is_match(i)) else {
            continue;
        };
        if item == LOST_SCOPE_ITEM {
            problem.get_or_insert_with(|| {
                "화면에 보이는 `고쳐도 되는 경로`가 숨은 글을 지우면 달라집니다. 본문의 `<!--`와 `-->`를 지우거나 코드 블록 안에 적고, 범위 절은 HTML 태그와 링크 정의 밖에 적어 주세요.".to_string()
            });
            continue;
        }
        let mut values = BACKTICKED
            .captures_iter(item)
            .filter_map(|c| c.get(1))
            .peekable();
        if values.peek().is_none() && item.contains('`') {
            problem.get_or_insert_with(|| {
                "`고쳐도 되는 경로` 항목의 백틱 안에서 값을 읽지 못했습니다.".to_string()
            });
        }
        for value in values {
            n += 1;
            let value = value.as_str().trim();
            if let Some(why) = pattern_problem(value) {
                problem.get_or_insert_with(|| {
                    format!("`고쳐도 되는 경로`의 {n}번째 값은 경로 패턴으로 볼 수 없습니다({why}). 백틱 하나에 공백 없는 경로 하나만 적어 주세요.")
                });
            }
            if !value.is_empty() {
                paths.push(value.to_string());
            }
        }
    }
    (paths, problem)
}

/// 값이 경로 패턴일 수 없는 까닭이다. 패턴의 문법은 보지 않는다. 문법이 틀린 패턴은 아무것도 허용하지 않는다.
fn pattern_problem(value: &str) -> Option<String> {
    if value.is_empty() {
        Some("빈 값".to_string())
    } else if value.contains(char::is_control) {
        Some("제어 문자가 있음".to_string())
    } else if value.contains(char::is_whitespace) {
        Some("공백이 있음".to_string())
    } else if value.chars().count() > MAX_PATH_PATTERN {
        Some(format!("{MAX_PATH_PATTERN}자를 넘음"))
    } else {
        None
    }
}

/// 일감 본문에 「테스트 삭제 허용」으로 시작하는 줄이 있는지다. 목록 항목이어도 되고 어느 절에 있어도 된다.
/// 문장 가운데나 백틱 안에 나온 것은 세지 않는다. 그 말을 설명하는 글이 허용으로 읽히지 않게 한다.
pub fn allows_test_deletion(body: &str) -> bool {
    prose_lines(body).any(|line| {
        list_item(line)
            .unwrap_or(line)
            .trim()
            .starts_with(ALLOW_TEST_DELETION)
    })
}

/// 일감에서 사람 눈에 안 보이는 글을 지운다. 관문과 지시가 사람이 본 것과 같은 글을 보게 한다.
/// 제목은 Markdown으로 그리지 않아 링크 정의 꼴의 글도 화면에 나오므로 남긴다.
/// 화면에 보이는 범위 절을 지키지 못한 일감은 `allowed_path_problem`이 멈추게 표시를 남긴다(`keep_scope`).
pub fn visible(task: &Task) -> Task {
    Task {
        title: strip_hidden(&task.title),
        body: keep_scope(&task.body, sanitize(&task.body)),
        ..task.clone()
    }
}
