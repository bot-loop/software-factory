//! 글만 보고 내리는 판정. 파일도 프로세스도 모른다. 원본은 `tools/lint.py`이고 함수 이름과 순서를 그대로 따른다.

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use crate::date::Date;
use crate::pystr::{self, nfc, repr, strip};

pub const PAGE_DIRS: [&str; 2] = ["wiki", "norms"];
pub const INDEX: &str = "wiki/index.md";
pub const MANIFEST: &str = "raw/MANIFEST";
pub const RETIRED: &str = "retired-terms.txt";
pub const READING: &str = "raw-reading.txt";
pub const READ_WAYS: [&str; 5] = ["직독", "요약 경유", "초록만", "검색 발췌", "2차"];
pub const WEAK_WAYS: [&str; 3] = ["초록만", "검색 발췌", "2차"];
pub const RULE_DOCS: [&str; 2] = ["README.md", "AGENTS.md"];
pub const RUNS: &str = "norms/runs/";
pub const RAW_EXEMPT: [&str; 2] = ["MANIFEST", "README.md"];
pub const MAX_SUMMARY_RATIO: f64 = 1.0;
pub const MAX_NORM_BYTES: u64 = 4000;
pub const OPTIONAL: [&str; 3] = ["superseded_by", "old_terms", "review_after"];
pub const LIST_KEYS: [&str; 2] = ["sources", "old_terms"];
pub const DATE_KEYS: [&str; 3] = ["updated", "approved_on", "review_after"];
pub const TASK_HEADINGS: [&str; 2] = ["완료 조건", "acceptance criteria"];
pub const MIN_NORM_TITLE: usize = 2;
pub const EFFECT_COLUMNS: [&str; 4] = ["page", "dropped", "outcome", "attempts"];
pub const OUTCOMES: [&str; 8] = [
    "published",
    "skipped",
    "waiting",
    "no_change",
    "escalated",
    "blocked",
    "failed",
    "interrupted",
];
pub const MIN_EFFECT_RUNS: usize = 5;
pub const RUN_RAW: &str = "-실행-";
pub const CONFLICTS: &str = "어긋나는 것";
pub const SHORT_ITEM: usize = 80;
pub const CANDIDATES: &str = "규범 후보";
pub const CANDIDATE_SIMILARITY: f64 = 0.25;
pub const SIMILAR_BODY: f64 = 0.3;
pub const SIMILAR_TITLE: f64 = 0.8;
pub const DECOMPOSED: &str = "파일 이름의 자모가 풀려 있습니다(NFD). 화면에는 같아 보여도 git과 다른 도구는 다른 이름으로 봅니다. README의 명령으로 조합형(NFC)으로 바꾸세요.";
const YAML_START: &str = "@%`*&!|>'\"[]{},#";
const YAML_NULL: [&str; 4] = ["~", "null", "Null", "NULL"];

pub fn max_lines(kind: &str) -> usize {
    if kind == "wiki" {
        200
    } else {
        80
    }
}

/// 꼭 있어야 하는 머리말 키. 빠진 키를 이 순서(이름순)로 알린다.
pub fn required(kind: &str) -> &'static [&'static str] {
    if kind == "wiki" {
        &["sources", "title", "updated"]
    } else {
        &["approved_by", "approved_on", "sources", "title", "updated"]
    }
}

pub fn source_prefix(kind: &str) -> &'static [&'static str] {
    if kind == "wiki" {
        &["raw/"]
    } else {
        &["raw/", "wiki/"]
    }
}

// 파이썬 \s는 \x1c~\x1f도 공백으로 본다
const WS: &str = r"\s\x1c-\x1f";

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap_or_else(|e| panic!("정규식 {p}: {e}"))
}

/// 바로 앞 글자가 `bad`가 아닌 일치를 앞에서부터 찾는다. 파이썬 `(?<![...])패턴`의 `finditer`와 같다.
/// 되짚는 정규식 엔진은 긴 줄에서 한도에 걸려 일치를 놓칠 수 있어 쓰지 않는다.
fn find_unless_after<'t>(
    pattern: &Regex,
    text: &'t str,
    bad: fn(char) -> bool,
) -> Vec<(usize, &'t str)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(m) = pattern.find_at(text, from) {
        if text[..m.start()].chars().next_back().is_some_and(bad) {
            from = m.start() + text[m.start()..].chars().next().map_or(1, char::len_utf8);
        } else {
            found.push((m.start(), m.as_str()));
            from = m.end();
        }
    }
    found
}

pub static LINK: LazyLock<Regex> = LazyLock::new(|| re(r"\[\[([^\]|#]+)"));
static RAW_CITE: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r#"raw/\d{{4}}-\d{{2}}-\d{{2}}-[^{WS}`'"()\[\],]*?\.md"#
    ))
});
static URL_BEFORE: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"://[^{WS}]*\z")));
static DATE: LazyLock<Regex> = LazyLock::new(|| re(r"^\d{4}-\d{2}-\d{2}\z"));
static RAW_NAME: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?s)^raw/(\d{4}-\d{2}-\d{2})-[^/]+\.md\z"));
static META_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"^([a-z_]+):(?: (.*))?\z"));
static WS_RUN: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"[{WS}]+")));

/// (종류, 패턴). 값은 출력하지 않고 종류만 적는다.
/// 줄에 일치가 있는지만 보므로 파이썬의 `(?<![...])`는 `(?:^|[^...])`로 적어도 뜻이 같다.
static SECRET_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        (
            "GitHub 토큰",
            re(r"(?:^|[^A-Za-z0-9_])gh[pousr]_[A-Za-z0-9]{36,}"),
        ),
        (
            "GitHub 세분화 토큰",
            re(r"(?:^|[^A-Za-z0-9_])github_pat_[A-Za-z0-9_]{22,}"),
        ),
        ("sk- 키", re(r"(?:^|[^A-Za-z0-9_-])sk-[A-Za-z0-9_-]{20,}")),
        (
            "Slack 토큰",
            re(r"(?:^|[^A-Za-z0-9_])xox[abposr]-[A-Za-z0-9-]{10,}"),
        ),
        (
            "AWS 액세스 키",
            re(r"(?:^|[^A-Z0-9])(?:AKIA|ASIA)[0-9A-Z]{16}(?:[^A-Z0-9]|$)"),
        ),
        (
            "개인 키",
            re(r"-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----"),
        ),
        (
            "비밀번호 대입",
            re(&format!(
                r#"(?i)(?:password|passwd|pwd)['"]?[{WS}]*[=:][{WS}]*['"`]?[A-Za-z0-9][^{WS}'"`]{{7,}}"#
            )),
        ),
    ]
});
/// 주소 안 자격 증명의 `@`까지. `@`가 들어갈 수 있는 자리가 없어서 겹치지 않는 일치만 훑어도 모든 `@`를 본다.
static URL_CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r#"(?i)[a-z][a-z0-9+.-]*://[^{WS}/:@]*:[A-Za-z0-9][^{WS}/@'"`]{{7,}}@"#
    ))
});
/// 자격 증명 뒤에 와도 넘기는 문서용 예시 도메인과 로컬 주소.
static EXAMPLE_HOST: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:example\.(?:com|net|org)|(?:[a-z0-9-]+\.)+example|localhost|127\.0\.0\.1)(?:[^a-z0-9.-]|$)",
    )
});

fn has_url_credential(line: &str) -> bool {
    URL_CREDENTIAL
        .find_iter(line)
        .any(|m| !EXAMPLE_HOST.is_match(&line[m.end()..]))
}

/// 파이썬 정규식의 `\w` 한 글자(`[\p{L}\p{N}_]`).
fn is_word(c: char) -> bool {
    static WORD: LazyLock<Regex> = LazyLock::new(|| re(r"^[\p{L}\p{N}_]"));
    WORD.is_match(c.encode_utf8(&mut [0; 4]))
}

fn is_ascii_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

// ---------------------------------------------------------------- 머리말

/// 머리말 값. 목록 키는 목록이고 나머지는 한 줄 글이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Text(String),
    List(Vec<String>),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta(pub BTreeMap<String, Value>);

impl Meta {
    pub fn has(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }
    /// `meta.get(key, "")`.
    pub fn text(&self, key: &str) -> &str {
        match self.0.get(key) {
            Some(Value::Text(t)) => t,
            _ => "",
        }
    }
    /// `meta.get(key, [])`.
    pub fn list(&self, key: &str) -> &[String] {
        match self.0.get(key) {
            Some(Value::List(l)) => l,
            _ => &[],
        }
    }
    pub fn superseded(&self) -> bool {
        self.has("superseded_by")
    }
}

/// 머리말을 읽지 못한 까닭(`FrontmatterError`).
pub type FrontmatterError = String;

/// 따옴표 없이 적은 값을 YAML이 다른 뜻으로 읽는 까닭. 같은 글로 읽으면 None이다.
pub fn yaml_differs(value: &str, in_list: bool) -> Option<String> {
    let first = value.chars().next();
    if let Some(c) = first {
        if YAML_START.contains(c) {
            return Some(format!("첫 글자가 YAML 기호({c})입니다"));
        }
    }
    let head2: String = value.chars().take(2).collect();
    if value == "-" || value == "?" || head2 == "- " || head2 == "? " {
        return Some("`- `나 `? `로 시작하면 YAML이 목록이나 키로 읽습니다".to_string());
    }
    if value.contains(": ") || value.ends_with(':') {
        return Some("콜론 뒤에 공백이 오거나 콜론으로 끝나면 YAML이 키로 읽습니다".to_string());
    }
    if value.contains(" #") {
        return Some("공백 뒤의 #부터는 YAML이 주석으로 읽습니다".to_string());
    }
    if YAML_NULL.contains(&value) {
        return Some("YAML이 빈 값으로 읽습니다".to_string());
    }
    if in_list && (value.starts_with(':') || value.chars().any(|c| "[]{}?".contains(c))) {
        return Some(
            "목록 항목 안의 괄호와 ?, 항목 앞의 콜론은 YAML이 목록의 구조로 읽습니다".to_string(),
        );
    }
    None
}

/// 맨 위 `---` 사이의 `키: 값`을 읽는다. 값은 한 줄 글이거나 `[a, b]` 목록이다.
pub fn parse_page(text: &str) -> Result<(Meta, String), FrontmatterError> {
    let lines: Vec<&str> = text.split('\n').collect();
    if lines[0] == "---\r" {
        return Err("줄바꿈이 CRLF입니다. LF로 바꾸세요".to_string());
    }
    if lines[0] != "---" {
        return Err(
            "맨 위에 frontmatter(---)가 없습니다. 첫 줄은 `---`뿐이어야 합니다".to_string(),
        );
    }
    // 닫는 줄 뒤에 줄바꿈이 있어야 software-factory가 머리말의 끝을 찾는다
    let Some(end) = (1..lines.len().saturating_sub(1)).find(|&i| lines[i] == "---") else {
        return Err(
            "frontmatter를 닫는 ---가 없습니다. `---`뿐인 줄로 닫고 줄을 바꾸세요".to_string(),
        );
    };
    let mut meta = Meta::default();
    for line in &lines[1..end] {
        if line.is_empty() {
            continue;
        }
        if !pystr::is_printable(line) {
            return Err(format!(
                "frontmatter 줄에 탭이나 보이지 않는 글자가 있습니다: {}",
                repr(line)
            ));
        }
        let Some(m) = META_LINE.captures(line) else {
            return Err(format!(
                "frontmatter 줄을 읽지 못했습니다. 줄 앞 공백 없이 `키: 값`으로 적으세요: {}",
                repr(line)
            ));
        };
        let key = m[1].to_string();
        let value = strip(m.get(2).map_or("", |g| g.as_str())).to_string();
        if meta.has(&key) {
            return Err(format!("frontmatter에 {key}가 두 번 나옵니다"));
        }
        let is_list = LIST_KEYS.contains(&key.as_str());
        let items: Vec<String> = if is_list {
            if !(value.starts_with('[') && value.ends_with(']')) {
                return Err(format!("{key}는 [a, b] 모양의 목록이어야 합니다"));
            }
            // 파이썬은 value[1:-1]. `[`로 시작하고 `]`로 끝나는 글이라 한 글자만 있으면 겹친다
            let chars: Vec<char> = value.chars().collect();
            let inner: String = if chars.len() >= 2 {
                chars[1..chars.len() - 1].iter().collect()
            } else {
                String::new()
            };
            let inner = strip(&inner);
            let items: Vec<String> = if inner.is_empty() {
                Vec::new()
            } else {
                inner.split(',').map(|i| strip(i).to_string()).collect()
            };
            meta.0.insert(key.clone(), Value::List(items.clone()));
            if items.iter().any(String::is_empty) {
                return Err(format!(
                    "{key}의 목록에 빈 항목이 있습니다. 쉼표를 지우세요"
                ));
            }
            items
        } else {
            meta.0.insert(key.clone(), Value::Text(value.clone()));
            vec![value]
        };
        for item in &items {
            if let Some(reason) = yaml_differs(item, is_list) {
                return Err(format!(
                    "frontmatter의 {key}에 적은 {}: {reason}. 따옴표는 쓰지 않으니 글자를 바꾸세요",
                    repr(item)
                ));
            }
        }
    }
    Ok((meta, lines[end + 1..].join("\n")))
}

// ---------------------------------------------------------------- 본문

/// 코드 블록 밖의 줄. 펜스 줄은 빼고, 줄 앞뒤 공백은 보지 않는다.
pub fn prose_lines(body: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut fence = String::new();
    for line in body.split('\n') {
        let stripped = strip(line);
        if !fence.is_empty() {
            let c = fence.chars().next().unwrap_or('`');
            if pystr::len(stripped) >= pystr::len(&fence)
                && !stripped.is_empty()
                && stripped.chars().all(|x| x == c)
            {
                fence.clear();
            }
            continue;
        }
        match fence_open(stripped) {
            Some(run) => fence = run,
            None => found.push(line),
        }
    }
    found
}

/// 줄이 코드 블록을 여는 펜스이면 그 펜스 글(같은 글자의 연속)을 돌려준다.
fn fence_open(stripped: &str) -> Option<String> {
    let c = stripped.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let run: String = stripped.chars().take_while(|&x| x == c).collect();
    if pystr::len(&run) < 3 {
        return None;
    }
    // 백틱 펜스의 여는 줄 뒤에 백틱이 더 있으면 펜스가 아니라 인라인 코드다
    if c == '`' && stripped[run.len()..].contains('`') {
        return None;
    }
    Some(run)
}

/// 코드 블록 밖의 [[이름]] 링크.
pub fn links(body: &str) -> Vec<String> {
    prose_lines(body)
        .into_iter()
        .flat_map(|line| {
            LINK.captures_iter(line)
                .map(|c| strip(&c[1]).to_string())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// `urllib.parse.unquote`. 퍼센트 인코딩을 풀고, 잘못된 UTF-8은 U+FFFD로 바꾼다.
pub fn unquote(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if !run.is_empty() {
            out.push_str(&unquote_ascii(run));
            run.clear();
        }
    };
    for c in s.chars() {
        if c.is_ascii() {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

fn unquote_ascii(s: &str) -> String {
    let b = s.as_bytes();
    let mut bytes = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b.get(i + 1)), hex(b.get(i + 2))) {
                bytes.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        bytes.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn hex(b: Option<&u8>) -> Option<u8> {
    match *b? {
        c @ b'0'..=b'9' => Some(c - b'0'),
        c @ b'a'..=b'f' => Some(c - b'a' + 10),
        c @ b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// 코드 블록 밖에서 본문이 적은 원본 경로. 처음 나온 순서이고 겹친 것은 한 번만 적는다.
pub fn raw_mentions(body: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in prose_lines(body) {
        for (start, cite) in find_unless_after(&RAW_CITE, line, is_ascii_word) {
            if URL_BEFORE.is_match(&line[..start]) {
                continue;
            }
            let name = nfc(&unquote(cite));
            if !found.contains(&name) {
                found.push(name);
            }
        }
    }
    found
}

// ---------------------------------------------------------------- 날짜와 이름

pub fn is_date_shape(text: &str) -> bool {
    DATE.is_match(text)
}

/// YYYY-MM-DD 모양의 글이 달력에 있는 날짜인지.
pub fn on_calendar(text: &str) -> bool {
    Date::from_iso(text).is_some()
}

/// 원본 이름 규칙(`raw/YYYY-MM-DD-무엇.md`)에 맞으면 날짜 글.
pub fn raw_name_date(name: &str) -> Option<String> {
    RAW_NAME.captures(name).map(|c| c[1].to_string())
}

pub fn registrable(name: &str) -> bool {
    match raw_name_date(name) {
        Some(d) => on_calendar(&d) && name == nfc(name),
        None => false,
    }
}

pub fn misnamed(name: &str) -> String {
    if name != nfc(name) {
        return format!(
            "{}: {DECOMPOSED} 등록한 원본은 이름을 바꿀 수 없어 등록하지 않습니다",
            nfc(name)
        );
    }
    if let Some(d) = raw_name_date(name) {
        return format!(
            "{name}: 이름의 날짜({d})가 달력에 없어 등록하지 않습니다. 이름을 고치세요"
        );
    }
    format!("{name}: 이름이 raw/YYYY-MM-DD-무엇.md 모양이 아니라 등록하지 않습니다. 이름을 고치거나 raw/ 밖으로 옮기세요")
}

// ---------------------------------------------------------------- 비밀값

/// 비밀값으로 보이는 글자가 든 줄의 번호(1부터)와 패턴 종류.
pub fn secret_hits(text: &str) -> Vec<(usize, &'static str)> {
    let mut hits = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        for (kind, pattern) in SECRET_PATTERNS.iter() {
            if pattern.is_match(line) {
                hits.push((i + 1, *kind));
            }
        }
        if has_url_credential(line) {
            hits.push((i + 1, "주소 안 자격 증명"));
        }
    }
    hits
}

pub fn leak_lines(where_: &str, hits: &[(usize, &str)], first_line: usize) -> Vec<String> {
    hits.iter()
        .map(|(n, kind)| {
            format!(
                "{where_}:{}: 비밀값으로 보이는 글자({kind})가 있어 등록하지 않습니다. 고친 뒤 다시 실행하세요",
                first_line + n - 1
            )
        })
        .collect()
}

// ---------------------------------------------------------------- 퇴역 용어

/// 퇴역 용어 목록. (옛 용어, 지금 용어)이고 나온 순서다.
pub type Terms = Vec<(String, String)>;

/// 퇴역 용어 목록과 읽지 못한 줄.
pub fn parse_retired(text: &str) -> (Terms, Vec<String>) {
    let mut terms: Terms = Vec::new();
    let mut first: BTreeMap<String, usize> = BTreeMap::new();
    let mut problems = Vec::new();
    for (i, line) in pystr::splitlines(text).into_iter().enumerate() {
        let n = i + 1;
        if strip(line).is_empty() || line.starts_with('#') {
            continue;
        }
        let (old, new) = match line.split_once("->") {
            Some((a, b)) => (strip(a), strip(b)),
            None => (strip(line), ""),
        };
        if let Some(f) = first.get(old) {
            problems.push(format!(
                "{RETIRED}: {n}번째 줄의 옛 용어 {}은 {f}번째 줄에 이미 있습니다. 한 줄만 남기세요",
                repr(old)
            ));
        } else if !old.is_empty() && !new.is_empty() {
            terms.push((old.to_string(), new.to_string()));
            first.insert(old.to_string(), n);
        } else {
            problems.push(format!(
                "{RETIRED}: {n}번째 줄이 `옛 용어 -> 지금 용어` 모양이 아닙니다: {}",
                repr(line)
            ));
        }
    }
    (terms, problems)
}

/// 글이 용어를 쓰는지. 영문자·숫자에 이어 붙은 것은 다른 낱말로 본다.
pub fn uses(text: &str, term: &str) -> bool {
    let first = term.chars().next();
    let last = term.chars().next_back();
    let guard_before = first.is_some_and(is_ascii_word);
    let guard_after = last.is_some_and(is_ascii_word);
    if term.is_empty() {
        return true;
    }
    let mut from = 0;
    while let Some(off) = text[from..].find(term) {
        let at = from + off;
        let before_ok = !guard_before || !text[..at].chars().next_back().is_some_and(is_ascii_word);
        let after_ok = !guard_after
            || !text[at + term.len()..]
                .chars()
                .next()
                .is_some_and(is_ascii_word);
        if before_ok && after_ok {
            return true;
        }
        from = at + text[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// frontmatter가 없어 old_terms를 적을 수 없는 글에 남은 퇴역 용어.
pub fn retired_in(rel: &str, text: &str, retired: &[(String, String)]) -> Vec<String> {
    let text = LINK.replace_all(text, "");
    retired
        .iter()
        .filter(|(term, _)| uses(&text, term))
        .map(|(term, now)| {
            format!(
                "{rel}: 퇴역한 용어 {}을 씁니다. 지금 용어는 {}입니다",
                repr(term),
                repr(now)
            )
        })
        .collect()
}

// ---------------------------------------------------------------- 실행 기록

static RECORD_HEAD: &str = "### ";

/// `re.split(r"^(?=### )", text, flags=re.M)`.
pub fn split_records(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        if line.starts_with(RECORD_HEAD) {
            pieces.push(&text[start..pos]);
            start = pos;
        }
        pos += line.len();
    }
    pieces.push(&text[start..]);
    pieces
}

static REVIEW_NOTE: LazyLock<Regex> = LazyLock::new(|| re(r"^시도 [0-9]+ 리뷰 지적:\z"));
static KEYED_ISSUE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^  - \[([a-z0-9]+(?:-[a-z0-9]+)*)\] (.*)\z"));
static ISSUE_PATH: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:[\p{L}\p{N}_.-]+/)*[\p{L}\p{N}_.-]+\.[A-Za-z]{1,5}"));
static RUN_HEAD_DATE: LazyLock<Regex> = LazyLock::new(|| re(r"^### (\d{4}-\d{2}-\d{2})\b"));

/// 실행 기록 원본 이름이면 (기록 파일 이름) 부분. `raw/YYYY-MM-DD-실행-<기록 파일>(-N)?.md`.
pub fn run_raw_stem(name: &str) -> Option<String> {
    static RUN_RAW_RE: LazyLock<Regex> = LazyLock::new(|| {
        re(&format!(
            r"(?s)^raw/\d{{4}}-\d{{2}}-\d{{2}}{}(.+?)(-\d+)?\.md\z",
            regex::escape(RUN_RAW)
        ))
    });
    RUN_RAW_RE.captures(name).map(|c| c[1].to_string())
}

/// 지문 -> (기록 파일, 실행 머리 줄) -> (원본 이름, 실행 날짜)
pub type FindingRuns = BTreeMap<String, BTreeMap<(String, String), (String, String)>>;

/// 한 원본의 리뷰 지적을 모은다. 이미 있는 (기록 파일, 머리 줄)은 처음 것을 둔다.
pub fn collect_findings(
    name: &str,
    stem: &str,
    text: &str,
    runs: &mut FindingRuns,
    issues: &mut BTreeMap<String, Vec<String>>,
) {
    for record in split_records(text) {
        let head = strip(record.split('\n').next().unwrap_or("")).to_string();
        let date = RUN_HEAD_DATE
            .captures(&head)
            .map(|c| c[1].to_string())
            .unwrap_or_default();
        let mut in_review = false;
        for line in pystr::splitlines(record) {
            if REVIEW_NOTE.is_match(line) {
                in_review = true;
                continue;
            }
            if !line.starts_with("  ") {
                in_review = false;
                continue;
            }
            let k = if in_review {
                KEYED_ISSUE.captures(line)
            } else {
                None
            };
            if let Some(k) = k {
                runs.entry(k[1].to_string())
                    .or_default()
                    .entry((stem.to_string(), head.clone()))
                    .or_insert_with(|| (name.to_string(), date.clone()));
                issues
                    .entry(k[1].to_string())
                    .or_default()
                    .push(k[2].to_string());
            }
        }
    }
}

/// 지적 글에서 고친 곳으로 보이는 경로들(나온 순서).
pub fn issue_paths(text: &str) -> Vec<String> {
    find_unless_after(&ISSUE_PATH, text, |c| is_word(c) || "/.-".contains(c))
        .into_iter()
        .map(|(_, path)| path.to_string())
        .collect()
}

/// 규범 본문이 지문을 낱말로 쓰는지(`(?<![a-z0-9-])key(?![a-z0-9-])`).
pub fn mentions_key(body: &str, key: &str) -> bool {
    let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    let mut from = 0;
    while let Some(off) = body[from..].find(key) {
        let at = from + off;
        if !body[..at].chars().next_back().is_some_and(ok)
            && !body[at + key.len()..].chars().next().is_some_and(ok)
        {
            return true;
        }
        from = at + body[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

// ---------------------------------------------------------------- 절과 조각

/// `## heading` 절에서 줄 맨 앞이 `- `인 항목의 글.
pub fn section_items(body: &str, heading: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut inside = false;
    for line in prose_lines(body) {
        if let Some(rest) = line.strip_prefix("## ") {
            inside = strip(rest) == heading;
        } else if inside {
            if let Some(rest) = line.strip_prefix("- ") {
                items.push(strip(rest).to_string());
            }
        }
    }
    items
}

/// 한 줄 출력에 넣으려고 SHORT_ITEM글자에서 자른다.
pub fn short(text: &str) -> String {
    if pystr::len(text) <= SHORT_ITEM {
        text.to_string()
    } else {
        format!("{}…", pystr::head(text, SHORT_ITEM))
    }
}

/// 공백을 뺀 n글자 조각.
pub fn grams(text: &str, n: usize) -> HashSet<String> {
    let lowered = nfc(text).to_lowercase();
    let squeezed = WS_RUN.replace_all(&lowered, "");
    let chars: Vec<char> = squeezed.chars().collect();
    let mut set = HashSet::new();
    if chars.len() >= n {
        for i in 0..=(chars.len() - n) {
            set.insert(chars[i..i + n].iter().collect());
        }
    }
    set
}

pub fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    let union = a.len() + b.len() - inter;
    inter as f64 / union as f64
}

// ---------------------------------------------------------------- --norm-effect

/// 규범 파일 이름 -> dropped(0, 1) -> (published인지, 시도 수)
pub type EffectRuns = BTreeMap<String, [Vec<(bool, u128)>; 2]>;

/// TSV 입력을 읽는다. 읽지 못한 행이 있으면 그 행들을 돌려준다.
pub fn read_effect(text: &str, name: &str) -> Result<EffectRuns, Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines = pystr::splitlines(text);
    let header: Vec<&str> = match lines.first() {
        Some(l) => l.split('\t').map(strip).collect(),
        None => Vec::new(),
    };
    let missing: Vec<&str> = EFFECT_COLUMNS
        .iter()
        .copied()
        .filter(|c| !header.contains(c))
        .collect();
    if !missing.is_empty() {
        return Err(vec![format!(
            "{name}:1: 머리줄에 {} 열이 없습니다",
            missing.join(", ")
        )]);
    }
    let at: Vec<usize> = EFFECT_COLUMNS
        .iter()
        .map(|c| header.iter().position(|h| h == c).unwrap_or(0))
        .collect();
    let mut runs = EffectRuns::new();
    let mut problems = Vec::new();
    for (i, line) in lines.iter().enumerate().skip(1) {
        let n = i + 1;
        if strip(line).is_empty() {
            continue;
        }
        let cells: Vec<&str> = line.split('\t').collect();
        if cells.len() < header.len() {
            problems.push(format!(
                "{name}:{n}: 열이 {}개입니다. 머리줄은 {}개입니다",
                cells.len(),
                header.len()
            ));
            continue;
        }
        let (page, dropped, outcome, attempts) = (
            strip(cells[at[0]]),
            strip(cells[at[1]]),
            strip(cells[at[2]]),
            strip(cells[at[3]]),
        );
        let tries = if attempts.is_ascii()
            && !attempts.is_empty()
            && attempts.bytes().all(|b| b.is_ascii_digit())
        {
            attempts.parse::<u128>().ok().or(Some(u128::MAX))
        } else {
            None
        };
        if dropped != "0" && dropped != "1" {
            problems.push(format!(
                "{name}:{n}: dropped는 0이나 1이어야 합니다: {}",
                repr(dropped)
            ));
        } else if !tries.is_some_and(|t| t >= 1) {
            problems.push(format!(
                "{name}:{n}: attempts는 1 이상의 정수여야 합니다: {}",
                repr(attempts)
            ));
        } else if !OUTCOMES.contains(&outcome) {
            problems.push(format!(
                "{name}:{n}: outcome은 {} 가운데 하나여야 합니다: {}",
                OUTCOMES.join(", "),
                repr(outcome)
            ));
        } else {
            let slot = usize::from(dropped == "1");
            runs.entry(nfc(page)).or_default()[slot]
                .push((outcome == "published", tries.unwrap_or(1)));
        }
    }
    if problems.is_empty() {
        Ok(runs)
    } else {
        Err(problems)
    }
}

/// `N건 published P% 평균 시도 X.Y`.
pub fn effect_summary(results: &[(bool, u128)]) -> String {
    let n = results.len() as u128;
    let ok = results.iter().filter(|(ok, _)| *ok).count() as u128;
    // 사사오입. 정수로 셈해 부동소수 오차를 피한다
    let published = (200 * ok + n) / (2 * n);
    let total = results
        .iter()
        .fold(0u128, |sum, (_, t)| sum.saturating_add(*t));
    format!(
        "{}건 published {published}% 평균 시도 {:.1}",
        results.len(),
        total as f64 / n as f64
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_reads_lists_and_rejects_yaml_surprises() {
        let (m, body) =
            parse_page("---\ntitle: 가\nsources: [raw/a.md, raw/b.md]\n---\n본문\n").unwrap();
        assert_eq!(m.text("title"), "가");
        assert_eq!(m.list("sources"), ["raw/a.md", "raw/b.md"]);
        assert_eq!(body, "본문\n");
        assert!(parse_page("---\ntitle: a: b\n---\n")
            .unwrap_err()
            .contains("콜론"));
        assert!(parse_page("---\r\n").unwrap_err().contains("CRLF"));
        assert!(parse_page("---\ntitle: 가\n---")
            .unwrap_err()
            .contains("닫는"));
    }

    #[test]
    fn records_split_at_headings() {
        assert_eq!(
            split_records("### a\n### b\nx"),
            vec!["", "### a\n", "### b\nx"]
        );
        assert_eq!(split_records("pre\n### a\n"), vec!["pre\n", "### a\n"]);
        assert_eq!(split_records(""), vec![""]);
    }

    #[test]
    fn fences_and_links() {
        let body = "[[가]]\n```\n[[나]]\n```\n`[[다]]` ``` x\n[[라]]";
        assert_eq!(links(body), vec!["가", "다", "라"]);
    }

    #[test]
    fn raw_mentions_skip_urls_and_decode() {
        let m = raw_mentions("본문 raw/2026-12-08-a.md 와 https://x/raw/2026-12-08-b.md 와 raw/2026-12-08-%EA%B0%80.md");
        assert_eq!(m, vec!["raw/2026-12-08-a.md", "raw/2026-12-08-가.md"]);
    }

    #[test]
    fn secrets_need_shape() {
        assert!(secret_hits("password=abcdefgh1").len() == 1);
        assert!(secret_hits("password=$VAR").is_empty());
        assert!(secret_hits("postgres://u:abcdefgh1@example.com/db").is_empty());
        assert_eq!(
            secret_hits("postgres://u:abcdefgh1@db.internal/db").len(),
            1
        );
    }

    #[test]
    fn secrets_are_found_in_very_long_lines() {
        // 되짚는 엔진이면 한도에 걸려 놓칠 수 있는 줄이다
        let line = format!(
            "{}a.b://{} password=abcdefgh1",
            "a.b-".repeat(50_000),
            "x".repeat(200_000)
        );
        assert_eq!(secret_hits(&line), vec![(1, "비밀번호 대입")]);
    }

    #[test]
    fn term_boundaries() {
        assert!(uses("loop/ 폴더", "loop/"));
        assert!(!uses("devloop/ 폴더", "loop/"));
        assert!(uses("a 옛용어b", "옛용어"));
    }

    #[test]
    fn issue_paths_found() {
        assert_eq!(
            issue_paths("internal/a_test.go:22에서 cmd/b.go와 x"),
            vec!["internal/a_test.go", "cmd/b.go"]
        );
    }
}
