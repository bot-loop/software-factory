//! Markdown에서 HTML 주석 찾기와 화면의 범위 절 지키기. Go `internal/pipeline/comments.go`와 같다.

use std::ops::Range;

use redact::hidden::strip_spans;

use super::blocks::{note_lines, prose_lines, read_lines, LineKind, TextLine};
use super::hidden::normalize_newlines;
use super::spec::{grants, scope_in_note, scope_of};

const OPEN: &str = "<!--";
const CLOSE: &str = "-->";
/// 그대로 끝나는 빈 주석
const EMPTY: [&str; 2] = ["<!-->", "<!--->"];

/// 주석으로 보고 지우는 구간이다.
pub(super) struct Comment {
    pub span: Range<usize>,
    /// 그 가운데 GitHub 화면에서도 지워지는 것이 확실한 끝이다. 확실하지 않으면 `span.start`와 같다
    shown: usize,
}

/// `text[from..to]`에서 주석을 닫는 자리의 다음이다.
fn close(text: &str, from: usize, to: usize) -> Option<usize> {
    let found = text.get(from..to)?.find(CLOSE)?;
    Some(from + found + CLOSE.len())
}

/// Markdown으로 그리는 글에서 HTML 주석의 구간을 찾는다. 코드 블록과 인라인 코드 안의 `<!--`는 화면에 나오는 글자라 주석이 아니다.
/// 문장 안에서 짝이 없는 `<!--`도 화면에는 나오지만 주석으로 보고 지운다. 그래서 범위 절이 달라지면 `keep_scope`가 일감을 멈춘다.
pub(super) fn markdown_comments(text: &str, lines: &[TextLine]) -> Vec<Comment> {
    let (code, sure) = inline_code(text, lines);
    let mut out = Vec::new();
    let (mut at, mut n) = (0, 0);
    while let Some(i) = text[at..].find(OPEN) {
        let start = at + i;
        while lines[n].span.end < start {
            n += 1;
        }
        let line = &lines[n];
        let inner = start + OPEN.len();
        let (end, shown) = if line.raw {
            let end = raw_comment_end(text, &lines[n..], start);
            (end, end.min(block_end(&lines[n..])))
        } else if line.kind == LineKind::Code {
            at = inner;
            continue;
        } else if line.kind == LineKind::Opens {
            // 여는 울타리 뒤의 글은 화면에 나오지 않는다
            let end = close(text, inner, line.span.end).unwrap_or(line.span.end);
            (end, end)
        } else if let Some(code) = code.iter().find(|c| c.contains(&start)) {
            at = code.end;
            continue;
        } else {
            let end = close(text, inner, text.len()).unwrap_or(text.len());
            if sure.contains(&(start..end)) {
                (end, end)
            } else {
                // 사이에 HTML 블록의 주석이 있으면 거기까지다. 그 주석은 여기서 찾은 `-->`로 닫히지 않을 수 있다
                (raw_comment_start(text, &lines[n..], end), start)
            }
        };
        out.push(Comment {
            span: start..end,
            shown,
        });
        at = end;
    }
    out
}

/// HTML 블록에서 연 주석의 끝이다. 문장이나 코드에 적은 `-->`는 화면의 HTML에서 `--&gt;`가 되어 주석을 닫지 못한다.
/// GitHub은 각주를 글의 끝으로 옮기거나 내지 않으므로 각주의 `-->`는 본문의 주석을, 본문의 `-->`는 각주의 주석을 닫지 못한다.
/// 다른 각주와의 순서는 부르는 차례라서 각주의 주석은 같은 블록 안에서만 닫힌 것으로 본다.
/// `lines`의 첫 줄에 `start`가 있다.
fn raw_comment_end(text: &str, lines: &[TextLine], start: usize) -> usize {
    if let Some(whole) = EMPTY.iter().find(|e| text[start..].starts_with(**e)) {
        return start + whole.len();
    }
    let at = start + OPEN.len();
    let note = lines[0].note;
    let reach = if note { block_len(lines) } else { lines.len() };
    let mut raw = lines[..reach].iter().filter(|l| l.raw && l.note == note);
    raw.find_map(|l| close(text, l.span.start.max(at), l.span.end))
        .unwrap_or(text.len())
}

/// `end` 앞의 HTML 블록에서 처음 여는 주석의 자리다. 없으면 `end`다.
fn raw_comment_start(text: &str, lines: &[TextLine], end: usize) -> usize {
    let before = lines.iter().take_while(|l| l.span.start < end);
    let mut raw = before.filter(|l| l.raw);
    raw.find_map(|l| Some(l.span.start + text[l.span.clone()].find(OPEN)?))
        .unwrap_or(end)
}

/// 첫 줄이 든 문단이나 HTML 블록의 줄 수다.
fn block_len(lines: &[TextLine]) -> usize {
    1 + lines[1..].iter().take_while(|l| l.join).count()
}

fn block_end(lines: &[TextLine]) -> usize {
    lines[block_len(lines) - 1].span.end
}

/// 인라인 코드가 확실한 구간과, 한 문단 안에서 닫혀 주석이 확실한 구간을 찾는다.
fn inline_code(text: &str, lines: &[TextLine]) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let (mut code, mut sure) = (Vec::new(), Vec::new());
    let mut n = 0;
    while n < lines.len() {
        let line = &lines[n];
        if line.kind == LineKind::Prose && !line.raw {
            let end = block_end(&lines[n..]);
            scan_inline(text, line.span.start..end, &mut code, &mut sure);
        }
        n += block_len(&lines[n..]);
    }
    (code, sure)
}

/// 이보다 긴 백틱 묶음은 GitHub이 코드로 읽지 않는다.
const MAX_BACKTICKS: usize = 80;

/// 문단 하나를 앞에서부터 읽는다. 태그, 링크 주소, 표의 칸처럼 백틱보다 먼저 읽히는 것이 나오면
/// 그 뒤로는 어느 백틱이 짝인지 확실하지 않아 멈춘다. 코드로 잘못 보면 숨은 글이 남기 때문이다.
fn scan_inline(
    text: &str,
    paragraph: Range<usize>,
    code: &mut Vec<Range<usize>>,
    sure: &mut Vec<Range<usize>>,
) {
    let mut at = paragraph.start;
    while at < paragraph.end {
        let rest = &text[at..paragraph.end];
        let bytes = rest.as_bytes();
        let next = bytes.get(1).copied().unwrap_or_default();
        let size = if bytes[0] == b'\\' && next.is_ascii_punctuation() {
            2
        } else if bytes[0] == b'`' {
            let n = backticks(rest);
            let size = code_size(rest, n);
            // 짝이 없는 백틱 뒤에서는 GitHub이 같은 길이의 둘째 코드부터 글자로 읽는다
            if size == n || n > MAX_BACKTICKS || rest[..size].contains(['\n', '|']) {
                return;
            }
            code.push(at..at + size);
            size
        } else if rest.starts_with(OPEN) {
            let Some(size) = close(rest, OPEN.len(), rest.len()) else {
                return;
            };
            // `--->`에서는 GitHub이 주석을 닫지 않고 뒤의 `-->`까지 HTML로 읽는다
            let inner = &rest[OPEN.len()..size - CLOSE.len()];
            if inner.ends_with('-')
                || EMPTY.iter().any(|e| rest.starts_with(e))
                || rest[..size].contains('|')
            {
                return;
            }
            sure.push(at..at + size);
            size
        } else if bytes[0] == b'<' || bytes[0] == b']' && b"([:".contains(&next) {
            // `]` 뒤에는 링크의 주소나 이름이 온다
            return;
        } else if rest.starts_with("://") || rest.starts_with("www.") {
            // 주소는 빈칸이나 `<`까지다
            let size = rest.find([' ', '\t', '\n', '<']).unwrap_or(rest.len());
            if rest[..size].contains(['`', ']', '\\']) {
                return;
            }
            size
        } else {
            rest.chars().next().map_or(1, char::len_utf8)
        };
        at += size;
    }
}

fn backticks(s: &str) -> usize {
    s.len() - s.trim_start_matches('`').len()
}

/// 백틱 `n`개로 연 인라인 코드의 길이다. 같은 길이의 백틱이 뒤에 없으면 코드가 아니고 `n`이다.
fn code_size(s: &str, n: usize) -> usize {
    let mut at = n;
    while let Some(i) = s[at..].find('`') {
        let m = backticks(&s[at + i..]);
        at += i + m;
        if m == n {
            return at;
        }
    }
    n
}

/// 화면에 보이는 범위 절을 숨은 글을 지운 글에 그대로 남기지 못했다는 항목이다. 이 항목이 있는 일감은 `allowed_path_problem`이 멈춘다.
pub(super) const LOST_SCOPE_ITEM: &str = "고쳐도 되는 경로: (화면과 다름)";
pub(super) const LOST_SCOPE_SECTION: &str = "## 범위\n\n- 고쳐도 되는 경로: (화면과 다름)\n\n";
/// 지운 글에 각주의 범위가 남지 않았을 때 앞에 붙여 `scope_in_note`가 알아보게 한다.
const NOTE_SCOPE_SECTION: &str = "[^범위]:\n    - 고쳐도 되는 경로: (각주에 있음)\n\n";

/// `clean`의 범위가 화면에 보이는 것과 다르면 `LOST_SCOPE_SECTION`을 앞에 붙인다.
/// 허용 경로가 사라지면 범위를 검사하지 않으므로, 사람이 본 제한이 풀린 채로 구현이 돌게 된다.
pub(super) fn keep_scope(raw: &str, clean: String) -> String {
    let text = normalize_newlines(raw);
    // 화면의 각주에 있던 범위가 지운 뒤에는 각주 밖의 `| ` 줄이 되어도 멈춘다
    if scope_in_note(shown_lines(&text, true).into_iter()) && !scope_in_note(note_lines(&clean)) {
        return NOTE_SCOPE_SECTION.to_string() + &clean;
    }
    let shown = scope_of(shown_lines(&text, false).into_iter());
    if shown == (Vec::new(), None) || shown == scope_of(prose_lines(&clean)) {
        return clean;
    }
    LOST_SCOPE_SECTION.to_string() + &clean
}

/// 화면에서 코드 블록 밖에 있는 줄이다. `in_note`면 각주 안의 줄만, 아니면 각주 밖의 줄만이다. 화면에서 지워지는 것이 확실한 주석만 뺀다.
/// 제목과 목록 항목은 문장 안의 주석을 끊으므로 짝이 없는 `<!--` 뒤에서도 화면에 나온다.
fn shown_lines(text: &str, in_note: bool) -> Vec<String> {
    let lines = read_lines(text);
    let comments = markdown_comments(text, &lines).into_iter();
    let cuts: Vec<Range<usize>> = comments.map(|c| c.span.start..c.shown).collect();
    let mut out = Vec::new();
    let mut n = 0;
    while n < lines.len() {
        let first = &lines[n];
        let mut end = first.span.end;
        // 주석이 삼킨 줄바꿈은 앞뒤 줄을 잇는다
        for cut in &cuts {
            while cut.start <= end && end < cut.end {
                n += 1;
                end = lines[n].span.end;
            }
        }
        n += 1;
        if first.kind != LineKind::Prose || first.note != in_note {
            continue;
        }
        let start = first.span.start;
        let here = cuts.iter().filter(|c| start <= c.start && c.end <= end);
        let here = here.map(|c| c.start - start..c.end - start).collect();
        let line = strip_spans(&text[start..end], here);
        // 숨은 글을 지운 뒤에야 제목이나 항목이 되는 줄은 화면에서는 문장이다
        if !grants(&line) || grants(&text[first.span.clone()]) {
            out.push(line);
        }
    }
    out
}
