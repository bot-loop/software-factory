//! 코드 블록 안의 줄 가리기. Go `internal/pipeline/blocks.go`와 같다.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::LazyLock;

use redact::hidden::strip_hidden;
use regex::Regex;

use super::hidden::{closes_fence, normalize_newlines, FENCE_LINE};
use super::re;
use super::spec::grants;

/// GitHub 화면에서 그 줄이 코드 블록과 어떤 사이인지다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LineKind {
    /// 코드 블록 밖
    Prose,
    /// 코드 블록 안
    Code,
    /// 울타리를 여는 줄
    Opens,
    /// 울타리를 닫는 줄
    Closes,
}

/// 열린 인용, 각주, 목록 항목이다.
#[derive(Clone, Copy)]
enum Nest {
    Quote,
    /// 안쪽 글을 네 칸 들여 쓴다
    Note,
    /// 안쪽 글의 들여쓰기
    Item(usize),
}

/// GitHub이 목록 항목과 각주를 더 열지 않는, 한 줄에서 연 블록 수다. 인용도 이 수에 들지만 인용은 계속 열린다.
const MAX_OPENS: usize = 99;

/// 열린 HTML 블록이다.
#[derive(Clone, Copy)]
struct Html {
    /// 이 블록이 끝나는 줄
    end: &'static Regex,
    /// `<pre>`처럼 안의 글을 그대로 둔다
    pre: bool,
}

/// Markdown을 한 줄씩 읽어 코드 블록 안의 줄을 가린다. 빈 값이 글의 시작이다.
/// 블록의 규칙은 CommonMark(<https://spec.commonmark.org/0.31.2/#blocks-and-inlines>)와 GitHub의 각주를 따른다.
/// 인용이나 목록 항목이 끝나면 그 안의 코드 블록도 끝나므로 감싼 블록을 함께 센다.
#[derive(Clone, Default)]
struct BlockReader {
    /// 바깥 것이 앞이다
    nest: Vec<Nest>,
    /// 마지막 목록 항목이 아직 기호뿐이다. 다음 줄이 비면 항목이 끝난다
    empty: bool,
    /// 열린 코드 블록의 울타리
    fence: Option<String>,
    html: Option<Html>,
    /// 앞줄이 문단이면 그 줄을 표의 머리로 볼 때의 칸 수다
    paragraph: Option<usize>,
    /// 앞줄이 표다. 문단과 달리 들여쓴 줄이 이어지지 않는다
    table: bool,
    /// 방금 읽은 줄이 HTML 블록의 줄이다
    raw: bool,
    /// 방금 읽은 줄이 앞줄의 문단이나 HTML 블록에 이어진다
    join: bool,
}

/// 원래 글의 한 줄이다. 줄바꿈은 넣지 않는다.
pub(super) struct TextLine {
    pub span: Range<usize>,
    pub kind: LineKind,
    /// HTML 블록의 줄이다. 적은 HTML이 그대로 화면의 HTML이 된다
    pub raw: bool,
    /// 앞줄과 같은 문단이나 HTML 블록에 든다
    pub join: bool,
    /// 각주 안이다
    pub note: bool,
}

/// 줄바꿈을 LF로 맞춘 글의 줄마다 블록을 읽는다.
pub(super) fn read_lines(text: &str) -> Vec<TextLine> {
    let mut reader = BlockReader::default();
    let mut at = 0;
    let lines = text.split('\n').map(|line| {
        let kind = reader.next(line);
        let span = at..at + line.len();
        at = span.end + 1;
        TextLine {
            span,
            kind,
            raw: reader.raw,
            join: reader.join,
            note: reader.in_note(),
        }
    });
    lines.collect()
}

static ATX_HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"^#{1,6}(?: |$)"));
static SETEXT_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:=+|-+) *$"));
static THEMATIC_BREAK: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:(?:\* *){3,}|(?:- *){3,}|(?:_ *){3,})$"));
static LIST_MARKER: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:[-+*]|([0-9]{1,9})[.)])( +|$)"));
static TABLE_RULE: LazyLock<Regex> = LazyLock::new(|| re(r"^\|? *:?-+:? *(?:\| *:?-+:? *)*\|? *$"));
static FOOTNOTE_HEAD: LazyLock<Regex> = LazyLock::new(|| re(r"^\[\^[^\] ]+\]: *"));
static BLANK_END: LazyLock<Regex> = LazyLock::new(|| re(r"^ *$"));
/// 여는 꼴, 그 블록이 끝나는 줄, 안의 글을 그대로 두는지. 앞의 것부터 본다
static HTML_BLOCKS: LazyLock<[(Regex, Regex, bool); 6]> = LazyLock::new(|| {
    [
        (
            re(r"(?i)^<(?:script|pre|style|textarea)(?:[ >]|$)"),
            re(r"(?i)</(?:script|pre|style|textarea)>"),
            true,
        ),
        (re("^<!--"), re("-->"), false),
        (re(r"^<\?"), re(r"\?>"), false),
        (re(r"^<!\[CDATA\["), re(r"\]\]>"), false),
        (re("^<![A-Za-z]"), re(">"), false),
        (
            re(concat!(
                r"(?i)^</?(?:address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|",
                r"fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|",
                r"nav|noframes|ol|optgroup|option|p|param|search|section|source|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: |/?>|$)"
            )),
            BLANK_END.clone(),
            false,
        ),
    ]
});
/// 태그 하나뿐인 줄도 HTML 블록을 열지만 문단을 끊지는 못한다
static HTML_TAG_LINE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r#"^(?:<[A-Za-z][A-Za-z0-9-]*(?: +[A-Za-z_:][A-Za-z0-9_.:-]*(?: *= *(?:[^ "'=<>`]+|'[^']*'|"[^"]*"))?)* */?>"#,
        r"|</[A-Za-z][A-Za-z0-9-]* *>) *$"
    ))
});

fn blank(line: &str) -> bool {
    line.trim_start_matches(' ').is_empty()
}

impl BlockReader {
    /// 다음 줄을 읽는다.
    fn next(&mut self, line: &str) -> LineKind {
        let expanded = expand_tabs(line.strip_suffix('\r').unwrap_or(line));
        let mut rest = Cow::Borrowed(expanded.as_ref());
        (self.raw, self.join) = (false, false);
        let mut depth = 0;
        while let Some(&nest) = self.nest.get(depth) {
            let empty = self.empty && depth + 1 == self.nest.len();
            let Some(inner) = inside(&rest, nest, empty) else {
                break;
            };
            rest = Cow::Owned(inner.to_string());
            depth += 1;
        }
        let whole = depth == self.nest.len();
        self.empty = self.empty && whole && blank(&rest);
        if !whole {
            // 감싼 블록과 함께 끝난다
            self.fence = None;
            self.html = None;
        }
        if let Some(fence) = &self.fence {
            if closes_fence(&rest, fence) {
                self.fence = None;
                return LineKind::Closes;
            }
            return LineKind::Code;
        }
        if let Some(html) = self.html {
            (self.raw, self.join) = (true, true);
            if html.end.is_match(&rest) {
                self.html = None;
            }
            return if html.pre {
                LineKind::Code
            } else {
                LineKind::Prose
            };
        }

        // 이 줄이 이어 쓸 수 있는 문단이나 표가 있다
        let mut paragraph = self.paragraph.take();
        let mut table = std::mem::take(&mut self.table) && whole;
        // 이 줄에서 연 블록 수
        let mut opened = 0;
        loop {
            let body = rest.trim_start_matches(' ');
            let indent = rest.len() - body.len();
            let interrupts = paragraph.filter(|_| depth == self.nest.len());
            if body.is_empty() {
                self.nest.truncate(depth);
                return LineKind::Prose;
            }
            if indent >= 4 {
                if paragraph.is_some() {
                    break;
                }
                self.nest.truncate(depth);
                return LineKind::Code;
            }
            let (nest, inner) = if let Some(inner) = body.strip_prefix('>') {
                let inner = inner.strip_prefix(' ').unwrap_or(inner);
                (Nest::Quote, inner.to_string())
            } else if let Some(open) = FENCE_LINE.captures(body) {
                let fence = open.get(1).or(open.get(2)).map(|m| m.as_str().to_string());
                self.nest.truncate(depth);
                self.fence = fence;
                return LineKind::Opens;
            } else if self.opens_html(body, interrupts.is_some()) {
                self.nest.truncate(depth);
                self.raw = true;
                return LineKind::Prose;
            } else if interrupts.is_some() && SETEXT_LINE.is_match(body) {
                return LineKind::Prose;
            } else if ATX_HEADING.is_match(body) || THEMATIC_BREAK.is_match(body) {
                self.nest.truncate(depth);
                return LineKind::Prose;
            } else if let Some(head) = FOOTNOTE_HEAD.find(body).filter(|_| opened < MAX_OPENS) {
                (Nest::Note, body[head.end()..].to_string())
            } else if let Some((width, inner)) =
                list_item(body, interrupts.is_some()).filter(|_| opened < MAX_OPENS)
            {
                self.empty = blank(&inner);
                (Nest::Item(indent + width), inner)
            } else {
                let rule = |cells| cells == columns(body) && TABLE_RULE.is_match(body);
                table = table || interrupts.is_some_and(rule);
                break;
            };
            self.nest.truncate(depth);
            self.nest.push(nest);
            depth += 1;
            opened += 1;
            (paragraph, table) = (None, false);
            rest = Cow::Owned(inner);
        }
        if table {
            self.table = true;
            return LineKind::Prose;
        }
        // 문단이다. 감싼 블록의 표시가 없어도 문단은 이어진다
        if paragraph.is_none() {
            self.nest.truncate(depth);
        }
        self.join = paragraph.is_some();
        self.paragraph = Some(columns(&rest));
        LineKind::Prose
    }

    /// 줄이 HTML 블록을 여는지다. 같은 줄에서 끝나지 않으면 끝나는 꼴을 적어 둔다.
    fn opens_html(&mut self, body: &str, interrupts: bool) -> bool {
        if !body.starts_with('<') {
            return false;
        }
        for (start, end, pre) in HTML_BLOCKS.iter() {
            if start.is_match(body) {
                if !end.is_match(body) {
                    self.html = Some(Html { end, pre: *pre });
                }
                return true;
            }
        }
        if interrupts || !HTML_TAG_LINE.is_match(body) {
            return false;
        }
        let end = &*BLANK_END;
        self.html = Some(Html { end, pre: false });
        true
    }

    /// 방금 읽은 줄이 각주 안인지다. 각주를 여는 줄도 안이다.
    fn in_note(&self) -> bool {
        self.nest.iter().any(|n| matches!(n, Nest::Note))
    }

    fn in_pre(&self) -> bool {
        self.html.is_some_and(|h| h.pre)
    }
}

/// 감싼 블록 하나의 표시를 떼어 낸 글이다. 줄이 그 블록 밖이면 `None`이다.
fn inside(line: &str, nest: Nest, empty: bool) -> Option<&str> {
    let body = line.trim_start_matches(' ');
    let indent = line.len() - body.len();
    let width = match nest {
        Nest::Quote => {
            let rest = body.strip_prefix('>').filter(|_| indent < 4)?;
            return Some(rest.strip_prefix(' ').unwrap_or(rest));
        }
        Nest::Note => 4,
        Nest::Item(width) => width,
    };
    if indent >= width {
        return Some(&line[width..]);
    }
    (body.is_empty() && !empty).then_some("")
}

/// 목록 항목을 여는 줄이면 안쪽 글의 들여쓰기와 안쪽 글이다.
fn list_item(body: &str, interrupts: bool) -> Option<(usize, String)> {
    let marker = LIST_MARKER.captures(body)?;
    let (whole, spaces) = (marker[0].len(), marker[2].len());
    let inner = &body[whole..];
    let first = |n: regex::Match| n.as_str().trim_start_matches('0') == "1";
    if interrupts && (inner.is_empty() || !marker.get(1).is_none_or(first)) {
        return None;
    }
    if !inner.is_empty() && spaces <= 4 {
        return Some((whole, inner.to_string()));
    }
    // 기호 뒤의 빈칸 하나까지가 항목의 것이고 나머지는 안쪽 글이다
    let left = " ".repeat(spaces.saturating_sub(1));
    Some((whole - spaces + 1, left + inner))
}

/// 표의 한 줄로 볼 때의 칸 수다. `|` 하나뿐인 줄은 표의 머리가 되지 못한다.
fn columns(line: &str) -> usize {
    if line.trim() == "|" {
        return 0;
    }
    let line = line.trim().replace(r"\|", "");
    let line = line.strip_prefix('|').unwrap_or(&line);
    line.strip_suffix('|').unwrap_or(line).matches('|').count() + 1
}

/// 탭을 네 칸 자리까지의 빈칸으로 바꾼다.
fn expand_tabs(line: &str) -> Cow<'_, str> {
    if !line.contains('\t') {
        return Cow::Borrowed(line);
    }
    let (mut out, mut column) = (String::with_capacity(line.len()), 0);
    for c in line.chars() {
        if c == '\t' {
            let n = 4 - column % 4;
            out.push_str(&"    "[..n]);
            column += n;
        } else {
            out.push(c);
            column += 1;
        }
    }
    Cow::Owned(out)
}

/// 코드 블록과 각주 밖의 줄이다. 일감 글에서 권한과 조건을 읽는 자리는 모두 이것을 거친다.
/// GitHub은 부르지 않는 각주와 이름이 같은 둘째 각주를 화면에 내지 않는다. 부르는 각주도 읽지 않는다.
/// 닫히지 않은 블록은 그것을 감싼 블록의 끝까지, 감싼 것이 없으면 글의 끝까지다.
pub(super) fn prose_lines(body: &str) -> impl Iterator<Item = &str> {
    let mut reader = BlockReader::default();
    body.split('\n')
        .filter(move |line| reader.next(line) == LineKind::Prose && !reader.in_note())
}

/// 각주 안의 줄에서 코드 블록을 뺀 것이다. 권한은 읽지 않고, 범위를 적었는지만 본다(`scope_in_note`).
pub(super) fn note_lines(body: &str) -> impl Iterator<Item = &str> {
    let mut reader = BlockReader::default();
    body.split('\n')
        .filter(move |line| reader.next(line) == LineKind::Prose && reader.in_note())
}

/// 각주 머리를 뗀 뒤의 글이다. 각주 머리가 아니면 `None`이다.
pub(super) fn after_note_head(line: &str) -> Option<&str> {
    FOOTNOTE_HEAD.find(line).map(|head| &line[head.end()..])
}

/// 숨은 글을 지워 코드 블록이나 각주 밖으로 나온 줄의 머리다. 제목, 목록 항목, 울타리, 「테스트 삭제 허용」 줄로 읽히지 않게 한다.
const CODE_MARK: &str = "| ";

/// 지운 뒤의 한 줄이 원래 글의 어떤 줄에서 왔는지다.
#[derive(Clone, Copy, Default)]
struct Origin {
    code: bool,
    opens: bool,
    raw: bool,
    note: bool,
}

/// 숨은 글을 지우기 전에 코드 블록이나 각주 안이던 줄이 지운 뒤 밖으로 나왔으면 앞에 `CODE_MARK`를 붙인다.
/// 지운 글이 울타리나 각주 머리를 삼키거나 울타리 앞의 글이 지워지면 화면의 코드 블록이 지운 글에서는 다른 자리에서 닫힌다.
/// 읽는 데 상관없는 줄은 그대로 둔다. `spans`는 `raw`에서 지운 구간, `clean`은 지운 뒤의 글이다.
pub(super) fn keep_in_code(raw: &str, spans: &[Range<usize>], clean: String) -> String {
    if raw == clean {
        return clean;
    }
    let mut removed = vec![false; raw.len()];
    for span in spans {
        removed[span.clone()].fill(true);
    }
    let text = normalize_newlines(raw);
    let shown = read_lines(&text);
    let (mut from, mut last, mut line) = (Vec::new(), Origin::default(), 0);
    for (i, c) in raw.char_indices() {
        if removed[i] {
        } else if c == '\n' {
            from.push(std::mem::take(&mut last));
        } else if c != ' ' && c != '\t' && !strip_hidden(c.encode_utf8(&mut [0; 4])).is_empty() {
            last.code |= shown[line].kind == LineKind::Code;
            last.opens |= shown[line].kind == LineKind::Opens;
            last.raw |= shown[line].raw;
            last.note |= shown[line].note;
        }
        if text.as_bytes()[i] == b'\n' {
            line += 1;
        }
    }
    from.push(last);

    let mut reader = BlockReader::default();
    let lines = clean.split('\n').zip(from).map(|(line, from)| {
        let before = reader.clone();
        let kind = reader.next(line);
        // 이 줄이 `<pre>`를 열었다
        let pre = reader.raw && !reader.join && reader.in_pre();
        // 권한으로 읽히는 줄이다
        let read = !reader.in_note() && grants(line);
        let escapes = match kind {
            LineKind::Closes => from.code,
            LineKind::Opens => !from.opens,
            LineKind::Prose => pre && !from.raw || from.code && (pre || read) || from.note && read,
            LineKind::Code => false,
        };
        if !escapes {
            return Cow::Borrowed(line);
        }
        let marked = format!("{CODE_MARK}{line}");
        reader = before;
        reader.next(&marked);
        Cow::Owned(marked)
    });
    lines.collect::<Vec<_>>().join("\n")
}
