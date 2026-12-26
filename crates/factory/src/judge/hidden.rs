//! Markdown으로 그리는 글에서 화면에 나오지 않는 글 지우기. Go `internal/pipeline/hidden.go`와 같다.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

use gocompat::gofmt::to_lower;
use redact::hidden::{cut, strip_spans};
use regex::Regex;

use super::blocks::{keep_in_code, read_lines};
use super::comments::markdown_comments;
use super::{blank, re};

/// 줄 앞의 들여쓰기, 인용 표시, 목록 기호, 각주 머리. 링크 정의는 이 안쪽에서도 화면에 나오지 않는다.
static BLOCK_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:[ \t]*(?:>|(?:[-*+]|[0-9]{1,9}[.)])(?:[ \t]|$)|\[\^[^\] \t]+\]:))*[ \t]*")
});
pub(super) static FENCE_LINE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:(`{3,})[^`]*|(~{3,}).*)$"));
/// 링크 정의 하나: 이름, 주소, 있으면 제목. 이름과 제목은 여러 줄이어도 되고, 뒤에 다른 글이 있으면 정의가 아니다.
static DEFINITION: LazyLock<Regex> = LazyLock::new(|| {
    re(&[
        r"^\[((?:\\(?s:.)|[^\[\]\\])+)\]:[ \t]*(?:\n[ \t>]*)?",
        r"(<(?:\\[^\n]|[^<>\\\n])*>|[^ \t\n<][^ \t\n]*)",
        r"(?:(?:[ \t]+(?:\n[ \t>]*)?|\n[ \t>]*)(?:",
        &quoted("\"", "\"", "\""),
        "|",
        &quoted("'", "'", "'"),
        "|",
        &quoted(r"\(", "()", r"\)"),
        r"))?[ \t]*(?:\n|\z)",
    ]
    .concat())
});
static BLANK_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"\n[ \t>]*\n"));
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| re(r"\[((?:\\(?s:.)|[^\[\]\\])+)\]"));

/// 링크 정의의 제목 하나를 읽는 정규식이다. `marks`는 안에서 역슬래시를 붙여야 하는 글자다. 빈 줄은 담지 못한다.
fn quoted(open: &str, marks: &str, end: &str) -> String {
    let escaped = format!(r"\\[{marks}]");
    format!(
        r"{open}(?:{escaped}|[^\n{marks}]|\n[ \t>]*(?:{escaped}|[^ \t\n{marks}]))*(?:\n[ \t>]*)?{end}"
    )
}

/// 사람 눈에 보이지 않는 글을 지운다. `strip_hidden`이 지우는 것에 더해 화면에 나오지 않는 링크 정의를 지운다.
/// 일감 화면에서 안 보이는 글이 에이전트에게만 읽히는 일을 막는다.
///
/// 코드 블록과 인라인 코드 안의 `<!--`는 화면에 나오므로 주석으로 보지 않는다(`markdown_comments`).
/// 화면에서 코드 블록 안이던 줄은 지운 뒤에도 코드 블록 밖의 글로 읽히지 않는다(`keep_in_code`).
/// 주석과 링크 정의는 둘 다 원래 글에서 찾아 함께 지운다. 하나를 먼저 지우면 겹친 자리에서 나머지의 모양이 깨져 숨은 글이 남는다.
pub fn sanitize(s: &str) -> String {
    let text = normalize_newlines(s);
    let comments = markdown_comments(&text, &read_lines(&text));
    let mut spans: Vec<Range<usize>> = comments.into_iter().map(|c| c.span).collect();
    spans.extend(hidden_definitions(&text, &spans));
    let clean = strip_spans(s, spans.clone());
    keep_in_code(s, &spans, clean)
}

/// 글에서 찾은 링크 정의다.
struct Definition {
    span: Range<usize>,
    label: String,
    /// 주소가 끝나는 자리
    address: usize,
}

/// 링크 정의에서 화면에 나오지 않는 구간이다.
/// 다른 곳에서 쓰는 이름의 첫 정의는 주소까지 남기고 제목만 지운다. 나머지 정의는 통째로 지운다.
/// `text`는 줄바꿈을 LF로 맞춘 글이다.
fn hidden_definitions(text: &str, comments: &[Range<usize>]) -> Vec<Range<usize>> {
    let defs = definitions(text, comments);
    if defs.is_empty() {
        return Vec::new();
    }
    let whole = comments.iter().chain(defs.iter().map(|d| &d.span));
    let rest = cut(text, whole.cloned().collect());
    let labels = REFERENCE.captures_iter(&rest).filter_map(|c| c.get(1));
    let mut used: HashSet<String> = labels.map(|l| fold_label(l.as_str())).collect();
    let spans = defs.into_iter().map(|d| {
        // 같은 이름은 첫 정의만 쓰인다
        if used.remove(&fold_label(&d.label)) {
            d.address..d.span.end
        } else {
            d.span
        }
    });
    spans.collect()
}

fn fold_label(label: &str) -> String {
    to_lower(&label.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// 줄바꿈을 길이를 바꾸지 않고 LF로 맞춘다. CRLF의 CR은 줄 끝의 빈칸이 된다.
pub(super) fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", " \n").replace('\r', "\n")
}

/// GitHub이 링크 정의로 읽어 화면에 내지 않는 자리를 찾는다. 코드 블록 안과 문단 가운데의 같은 글은 화면에 나오므로 뺀다.
/// Markdown 전체를 읽지는 않는다. 코드 블록이나 문단인지 확실하지 않으면 정의로 본다(보이는 글이 지워질 수는 있어도 숨은 글은 남지 않는다).
fn definitions(text: &str, comments: &[Range<usize>]) -> Vec<Definition> {
    let mut out = Vec::new();
    // 열린 코드 블록의 울타리
    let mut fence = "";
    // 앞줄이 문단이다. 정의는 문단을 끊지 못한다
    let mut paragraph = false;
    // 목록이나 인용이 나왔다. 그 뒤의 들여쓰기는 코드 블록이 아닐 수 있다
    let mut nested = false;
    // 울타리의 짝을 믿을 수 없다. 이 뒤로는 코드 블록으로 보지 않는다
    let mut unsure = false;
    // 마지막으로 찾은 정의의 다음 줄. 정의 바로 뒤의 들여쓴 줄은 코드 블록을 열지 못한다
    let mut until = 0;
    let mut at = 0;
    while at < text.len() {
        let line = text[at..].split('\n').next().unwrap_or_default();
        let prefix = BLOCK_PREFIX.find(line).map_or("", |m| m.as_str());
        let body = &line[prefix.len()..];
        let start = at + prefix.len();
        let in_paragraph = std::mem::take(&mut paragraph);
        let after_definition = 0 < until && at <= until;
        at += line.len() + 1;

        if !fence.is_empty() {
            if closes_fence(line, fence) {
                fence = "";
            }
            continue;
        }
        // 여러 줄인 정의도 다음 줄부터 다시 본다. 울타리나 목록이 정의를 끊었으면 그 줄이 새 블록을 연다
        let mut read = || {
            if let Some((found, next)) = read_definition(text, start) {
                out.push(found);
                until = next.max(until);
            }
        };
        let opens = body.starts_with('[');
        let marked = !prefix.trim_matches([' ', '\t']).is_empty();
        nested = nested || marked;
        let fenced = FENCE_LINE.captures(body);
        if let Some(comment) = comments.iter().find(|c| c.contains(&start)) {
            // 주석으로 보인 것이 GitHub에서는 주석이 아닐 수 있다(`<!-->`, 문장 뒤의 `<!--`).
            // 그러면 정의가 주석 밖까지 이어지고, 여기서 열린 울타리나 HTML 블록이 뒤쪽 울타리의 짝을 바꾼다
            if opens {
                read();
            }
            unsure = unsure || fenced.is_some() || body.starts_with('<') && comment.start < start;
            continue;
        }
        let in_paragraph = in_paragraph && !marked;
        if blank(body) {
            continue;
        }
        if !nested && !after_definition && (prefix.len() >= 4 || prefix.contains('\t')) {
            paragraph = in_paragraph && !body.contains('>');
            continue;
        }
        if let Some(open) = fenced {
            // 들여쓴 울타리는 목록이나 HTML 안의 것일 수 있어 어디서 닫히는지 알 수 없다
            unsure = unsure || !prefix.is_empty();
            if !unsure {
                fence = open.get(1).or(open.get(2)).map_or("", |m| m.as_str());
            }
            continue;
        }
        if body.starts_with('<') {
            // HTML 블록 안의 울타리는 코드 블록을 열지 않는다
            unsure = true;
            continue;
        }
        if opens && !in_paragraph {
            read();
        }
        // 들여쓴 줄과 기호 뒤의 글은 목록이나 인용 안의 코드일 수 있고, `>`가 든 줄은 HTML 블록을 닫는 줄일 수 있다. 그 뒤는 새 블록이다
        paragraph = at > until
            && !body.contains('>')
            && (prefix.is_empty() && starts_with_letter(body) || in_paragraph && opens);
    }
    out
}

/// Go `unicode.IsLetter`와 같게 유니코드 범주 L만 본다. `char::is_alphabetic`은 더 넓다.
fn starts_with_letter(s: &str) -> bool {
    static LETTER: LazyLock<Regex> = LazyLock::new(|| re(r"^\p{L}"));
    LETTER.is_match(s)
}

/// `start`에서 시작하는 링크 정의와 다음 줄의 자리다.
fn read_definition(text: &str, start: usize) -> Option<(Definition, usize)> {
    let found = DEFINITION.captures(&text[start..])?;
    let (whole, label, address) = (found.get(0)?, found.get(1)?, found.get(2)?);
    if blank(label.as_str()) || BLANK_LINE.is_match(label.as_str()) {
        return None;
    }
    let end = whole.as_str().strip_suffix('\n').unwrap_or(whole.as_str());
    let read = Definition {
        span: start..start + end.len(),
        label: label.as_str().to_string(),
        address: start + address.end(),
    };
    Some((read, start + whole.end()))
}

pub(super) fn closes_fence(line: &str, fence: &str) -> bool {
    let inner = line.trim_start_matches(' ');
    let rest = inner.trim_start_matches(|c| fence.starts_with(c));
    line.len() - inner.len() < 4
        && inner.len() - rest.len() >= fence.len()
        && rest.trim_matches([' ', '\t']).is_empty()
}
