//! 사람 눈에 보이지 않는 글 지우기. Go `StripHidden`과 같다.
//!
//! 이것을 거친 글이 저널에 남으므로 비밀값도 같은 꼴로 찾는다. 일감 글을 읽는 `factory`도 이 함수를 쓴다.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::re;

const TEXT_SELECTOR: char = '\u{FE0E}';
const EMOJI_SELECTOR: char = '\u{FE0F}';
const KEYCAP: char = '\u{20E3}';

/// 어디에 적든 보이지 않는 글을 지운다: HTML 주석, 폭 없는 문자·방향 제어 같은 서식 문자,
/// 유니코드가 화면에 그리지 말라고 정한 문자(기본 무시 문자), 줄바꿈과 탭을 뺀 제어 문자.
pub fn strip_hidden(s: &str) -> String {
    strip_spans(s, comments(s))
}

/// 구간들을 빼고 보이지 않는 문자를 지운다. 구간은 겹쳐도 되고 차례가 없어도 된다.
pub fn strip_spans(s: &str, spans: Vec<Range<usize>>) -> String {
    strip_invisible(&cut(s, spans))
}

/// HTML 주석의 구간. 닫지 않은 주석은 끝까지다.
pub fn comments(s: &str) -> Vec<Range<usize>> {
    static COMMENT: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<!--.*?(?:-->|\z)"));
    COMMENT.find_iter(s).map(|m| m.range()).collect()
}

/// 구간들을 뺀 글이다.
pub fn cut(s: &str, mut spans: Vec<Range<usize>>) -> String {
    spans.sort_by_key(|r| r.start);
    let (mut out, mut at) = (String::with_capacity(s.len()), 0);
    for r in spans {
        if r.start > at {
            out.push_str(&s[at..r.start]);
        }
        at = at.max(r.end);
    }
    out.push_str(&s[at..]);
    out
}

/// 이모지의 모양을 고르는 문자는 이모지 바로 뒤의 하나만 남긴다.
/// 아무 데나 남기면 두 선택 문자를 늘어놓아 숨은 글을 적을 수 있다.
fn strip_invisible(s: &str) -> String {
    static INVISIBLE: LazyLock<Regex> =
        LazyLock::new(|| re(r"[\p{Cf}\p{Default_Ignorable_Code_Point}\p{Cc}--\n\t]"));
    let (mut out, mut at) = (String::with_capacity(s.len()), 0);
    for m in INVISIBLE.find_iter(s) {
        out.push_str(&s[at..m.start()]);
        if selects(&s[..m.start()], m.as_str(), &s[m.end()..]) {
            out.push_str(m.as_str());
        }
        at = m.end();
    }
    out.push_str(&s[at..]);
    out
}

/// 바로 앞 글자의 이모지 모양을 고르는 문자인지다.
fn selects(before: &str, c: &str, after: &str) -> bool {
    let emoji = c.starts_with(EMOJI_SELECTOR);
    if !emoji && !c.starts_with(TEXT_SELECTOR) {
        return false;
    }
    match before.chars().next_back() {
        Some('0'..='9' | '#' | '*') => emoji && after.starts_with(KEYCAP),
        Some(c) => emoji_base(c),
        None => false,
    }
}

/// 이모지 모양을 고를 수 있는 글자가 든 구간이다(유니코드 emoji-variation-sequences.txt).
/// 화살표와 기호 구간은 통째로 넣는다. 표의 판이 달라도 Go와 Rust가 같게 읽는다.
fn emoji_base(c: char) -> bool {
    matches!(
        u32::from(c),
        0xA9 | 0xAE
            | 0x203C
            | 0x2049
            | 0x2122
            | 0x2139
            | 0x24C2
            | 0x3030
            | 0x303D
            | 0x3297
            | 0x3299
            | 0x2190..=0x23FF
            | 0x25A0..=0x27BF
            | 0x2900..=0x297F
            | 0x2B00..=0x2BFF
            | 0x1F000..=0x1FAFF
    )
}
