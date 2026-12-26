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
/// 줄 머리, 인용, 목록 기호 뒤에서 마크다운의 울타리, HTML 블록, 각주를 여는 글. 둘째 묶음 앞에 역슬래시를 붙이면 글자가 된다.
static MD_OPENER: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^((?:[ \t]*(?:>|(?:[-*+]|[0-9]{1,9}[.)])(?:[ \t]|$)))*[ \t]*)",
        r"(```|~~~|\[\^[^\] \t]+\]:|<(?:/?[A-Za-z][A-Za-z0-9-]*(?:[ \t/>]|$)|[?]|![A-Za-z\[]))"
    ))
});

/// 마크다운에서 코드 블록이 되지 않는 가장 깊은 들여쓰기다.
const MAX_INDENT: usize = 3;

/// Jira 위키 마크업을 마크다운으로 바꾼다. 코드 블록 안은 건드리지 않는다.
/// 블록은 연 것과 이름이 같은 표시에서만 닫고, 마크다운의 울타리는 안에 든 백틱보다 길게 쓴다.
/// 안의 글이 블록을 먼저 닫으면 화면의 코드가 일감의 범위나 완료 조건으로 읽힌다.
/// 코드 블록 밖의 글은 Jira에서 글자일 뿐이라 마크다운의 울타리, HTML 블록, 주석, 각주를 열지 못하게 한다(`plain_text`).
pub fn to_markdown(wiki: &str) -> String {
    /// 열린 코드 블록이다.
    struct Block {
        close: String,
        /// 연 줄의 자리
        at: usize,
        fence: String,
    }
    let mut out: Vec<String> = Vec::new();
    let mut block: Option<Block> = None;
    // 앞줄이 목록 항목이다
    let mut in_list = false;
    // 마크다운이 줄바꿈으로 읽는 것을 모두 LF로 맞춘다
    for raw in wiki.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        let trimmed = raw.trim();
        if let Some(open) = &mut block {
            if trimmed == open.close {
                out.push(std::mem::take(&mut open.fence));
                block = None;
                continue;
            }
            while raw.contains(&open.fence) {
                open.fence.push('`');
            }
            out[open.at].clone_from(&open.fence);
            out.push(raw.to_string());
            continue;
        }
        let after_item = std::mem::take(&mut in_list);
        if let Some(m) = WIKI_CODE.captures(trimmed) {
            let (close, fence) = (format!("{{{}}}", &m[1]), "```".to_string());
            out.push(fence.clone());
            let at = out.len() - 1;
            block = Some(Block { close, at, fence });
            continue;
        }
        let line = if let Some(m) = WIKI_HEADING.captures(trimmed) {
            let level = m[1].parse().unwrap_or(1);
            format!("{} {}", "#".repeat(level), &m[2])
        } else if let Some(m) = WIKI_LIST.captures(trimmed) {
            in_list = true;
            // 표시를 겹쳐 쓴 것이 중첩이다(`**`, `##`, `*#`). 그대로 두면 `##`가 마크다운 제목으로 읽힌다
            let marker = if m[1].ends_with('#') { "1." } else { "-" };
            // 네 칸부터는 마크다운의 코드 블록이라 세 칸까지만 들여 쓴다. 앞 항목의 글이 제목이나 가로줄이면 문단이 이어지지 않는다.
            // 감쌀 항목이 앞에 없으면 들여 쓰지 않는다
            let indent = if after_item {
                (2 * (m[1].len() - 1)).min(MAX_INDENT)
            } else {
                0
            };
            format!("{}{marker} {}", " ".repeat(indent), &m[2])
        } else {
            raw.to_string()
        };
        out.push(plain_text(&WIKI_INLINE.replace_all(&line, "`${1}`")));
    }
    out.join("\n")
}

/// 코드 블록 밖의 한 줄이 마크다운의 블록이나 주석을 열지 못하게 한다.
/// 숨은 글 지우기는 역슬래시를 붙인 주석도 지우므로 `<!--`는 점검 출력처럼 빈칸으로 끊는다.
fn plain_text(line: &str) -> String {
    let line = line.replace("<!--", "<! --");
    MD_OPENER.replace_all(&line, r"${1}\${2}").into_owned()
}

/// 팩토리가 쓰는 마크다운(코멘트, 점검 일감 본문)을 Jira 위키 마크업으로 바꾼다.
/// 코드 블록 안의 `{noformat}`은 블록을 닫지 못하게 끊는다.
pub fn to_wiki(markdown: &str) -> String {
    let mut in_code = false;
    let lines = markdown.split('\n').map(|raw| {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code = !in_code;
            return "{noformat}".to_string();
        }
        if in_code {
            return raw.replace("{noformat", "{ noformat");
        }
        let line = match MD_HEADING.captures(trimmed) {
            Some(m) => format!("h{}. {}", m[1].len(), &m[2]),
            None => raw.to_string(),
        };
        let line = MD_BOLD.replace_all(&line, "*${1}*");
        MD_INLINE.replace_all(&line, "{{${1}}}").into_owned()
    });
    lines.collect::<Vec<_>>().join("\n")
}
