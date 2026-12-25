//! 일감 글을 읽는 판정: 완료 조건 관문, 숨은 글 지우기, 고쳐도 되는 경로.

use std::sync::LazyLock;

use gocompat::gofmt::to_lower;
use regex::Regex;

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
static HTML_COMMENT: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<!--.*?(-->|\z)"));
static HIDDEN: LazyLock<Regex> = LazyLock::new(|| re(r"[\p{Cf}\p{Cc}--\n\t]"));

/// 일감 본문에서 테스트 삭제와 건너뛰기 추가를 허용하는 줄의 첫머리다.
pub const ALLOW_TEST_DELETION: &str = "테스트 삭제 허용";

/// 제목 줄이면 `#`을 뗀 제목을 소문자로 준다.
fn heading(line: &str) -> Option<String> {
    let title = HEADING.captures(line.trim())?.get(1)?;
    Some(to_lower(title.as_str()))
}

/// 목록 항목이면 기호와 체크박스를 뗀 글이다.
pub(super) fn list_item(line: &str) -> Option<&str> {
    Some(LIST_ITEM.captures(line)?.get(1)?.as_str())
}

/// 완료 조건 절의 목록 항목, 모든 제목 줄(소문자), 완료 조건 절이 있었는지.
struct Criteria<'a> {
    items: Vec<&'a str>,
    titles: Vec<String>,
    found: bool,
}

fn read_criteria(body: &str) -> Criteria<'_> {
    let mut out = Criteria {
        items: Vec::new(),
        titles: Vec::new(),
        found: false,
    };
    let mut in_section = false;
    for line in body.split('\n') {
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
/// 완료 조건 절이 있고, 항목이 하나 이상이며, 미정 표시가 남아 있지 않아야 한다.
/// `required`는 대상 레포가 정한 절 제목이다. 제목 줄에 그 낱말이 들어 있으면 있는 것으로 본다(대소문자 무시, 부분 일치).
/// 절 안의 항목 수는 보지 않는다.
pub fn spec_problem(body: &str, required: &[String]) -> Option<String> {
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
pub fn allowed_paths(body: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut in_section = false;
    for line in body.split('\n') {
        if let Some(title) = heading(line) {
            in_section = title.contains("범위") || title.contains("scope");
            continue;
        }
        let Some(item) = list_item(line).filter(|i| in_section && ALLOWED_ITEM.is_match(i)) else {
            continue;
        };
        let quoted = BACKTICKED.captures_iter(item).filter_map(|c| c.get(1));
        paths.extend(
            quoted
                .map(|m| m.as_str().trim())
                .filter(|p| !p.is_empty())
                .map(str::to_string),
        );
    }
    paths
}

/// 일감 본문에 「테스트 삭제 허용」으로 시작하는 줄이 있는지다. 목록 항목이어도 되고 어느 절에 있어도 된다.
/// 문장 가운데나 백틱 안에 나온 것은 세지 않는다. 그 말을 설명하는 글이 허용으로 읽히지 않게 한다.
pub fn allows_test_deletion(body: &str) -> bool {
    body.split('\n').any(|line| {
        list_item(line)
            .unwrap_or(line)
            .trim()
            .starts_with(ALLOW_TEST_DELETION)
    })
}

/// 사람 눈에 보이지 않는 글을 지운다: HTML 주석, 폭 없는 문자·방향 제어 같은 서식 문자, 제어 문자.
/// 일감 화면에서 안 보이는 글이 에이전트에게만 읽히는 일을 막는다.
pub fn sanitize(s: &str) -> String {
    HIDDEN
        .replace_all(&HTML_COMMENT.replace_all(s, ""), "")
        .into_owned()
}

/// 일감에서 사람 눈에 안 보이는 글을 지운다. 관문과 지시가 사람이 본 것과 같은 글을 보게 한다.
pub fn visible(task: &Task) -> Task {
    Task {
        title: sanitize(&task.title),
        body: sanitize(&task.body),
        ..task.clone()
    }
}
