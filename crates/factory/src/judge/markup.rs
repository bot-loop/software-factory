//! Jira 위키 마크업과 마크다운 바꾸기. Go `internal/jira/markup.go`.
//!
//! Jira REST v2는 이슈 설명과 댓글을 위키 마크업 글로 주고받는다.
//! 관문과 지시에 필요한 것만 바꾼다: 제목, 코드 블록, 인라인 코드, 굵게, 번호 목록.

use std::sync::LazyLock;

use regex::Regex;

use super::re;

static WIKI_HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"^h([1-6])\.[\t\n\f\r ]+(.*)$"));
static WIKI_CODE: LazyLock<Regex> = LazyLock::new(|| re(r"^\{(code|noformat)(:[^}]*)?\}$"));
static WIKI_INLINE: LazyLock<Regex> = LazyLock::new(|| re(r"\{\{([^}]+)\}\}"));
static WIKI_LIST: LazyLock<Regex> = LazyLock::new(|| re(r"^([*#-]+)[\t\n\f\r ]+(.*)$"));
static MD_INLINE: LazyLock<Regex> = LazyLock::new(|| re(r"`([^`\n]+)`"));
static MD_BOLD: LazyLock<Regex> = LazyLock::new(|| re(r"\*\*([^*\n]+)\*\*"));
static MD_HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"^(#{1,6})[\t\n\f\r ]+(.*)$"));

/// 코드 블록의 울타리는 `fence`로, 그 밖의 줄은 `line`(다듬은 줄, 원래 줄)으로 바꾼다. 코드 블록 안은 건드리지 않는다.
fn convert(
    text: &str,
    is_fence: impl Fn(&str) -> bool,
    fence: &str,
    line: impl Fn(&str, &str) -> String,
) -> String {
    let mut in_code = false;
    let lines = text.split('\n').map(|raw| {
        let trimmed = raw.trim();
        if is_fence(trimmed) {
            in_code = !in_code;
            fence.to_string()
        } else if in_code {
            raw.to_string()
        } else {
            line(trimmed, raw)
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Jira 위키 마크업을 마크다운으로 바꾼다.
pub fn to_markdown(wiki: &str) -> String {
    let wiki = wiki.replace("\r\n", "\n");
    let is_fence = |line: &str| WIKI_CODE.is_match(line);
    convert(&wiki, is_fence, "```", |trimmed, raw| {
        let line = if let Some(m) = WIKI_HEADING.captures(trimmed) {
            let level = m[1].parse().unwrap_or(1);
            format!("{} {}", "#".repeat(level), &m[2])
        } else if let Some(m) = WIKI_LIST.captures(trimmed) {
            // 표시를 겹쳐 쓴 것이 중첩이다(`**`, `##`, `*#`). 그대로 두면 `##`가 마크다운 제목으로 읽힌다
            let marker = if m[1].ends_with('#') { "1." } else { "-" };
            format!("{}{marker} {}", "  ".repeat(m[1].len() - 1), &m[2])
        } else {
            raw.to_string()
        };
        WIKI_INLINE.replace_all(&line, "`${1}`").into_owned()
    })
}

/// 팩토리가 쓰는 마크다운(코멘트, 점검 일감 본문)을 Jira 위키 마크업으로 바꾼다.
pub fn to_wiki(markdown: &str) -> String {
    let is_fence = |line: &str| line.starts_with("```") || line.starts_with("~~~");
    convert(markdown, is_fence, "{noformat}", |trimmed, raw| {
        let line = match MD_HEADING.captures(trimmed) {
            Some(m) => format!("h{}. {}", m[1].len(), &m[2]),
            None => raw.to_string(),
        };
        let line = MD_BOLD.replace_all(&line, "*${1}*");
        MD_INLINE.replace_all(&line, "{{${1}}}").into_owned()
    })
}
