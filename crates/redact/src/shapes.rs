//! 비밀값의 모양을 찾아 `***`로 바꾼다. 데몬이 값을 모르는 비밀값을 위한 두 번째 층이다.
//!
//! 찾는 모양은 `wiki::rules::secret_hits`와 같다. `tests/shared.rs`가 가린 글에 남는 것이 없는지 견준다.

use std::ops::Range;
use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::{re, REDACTED};

// 파이썬 \s는 \x1c~\x1f도 공백으로 본다(`wiki::rules`와 같다)
const WS: &str = r"\s\x1c-\x1f";

/// 개인 키의 머리부터 꼬리까지. 꼬리가 없으면(잘린 글) 글 끝까지다.
static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----.*?(?:-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----|\z)",
    )
});

/// 한 줄 안의 모양. `keep`과 `tail`로 이름 붙인 앞뒤 글은 남긴다.
static LINE_SHAPES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        // GitHub 토큰
        re(r"(?<keep>^|[^A-Za-z0-9_])gh[pousr]_[A-Za-z0-9]{36,}"),
        // GitHub 세분화 토큰
        re(r"(?<keep>^|[^A-Za-z0-9_])github_pat_[A-Za-z0-9_]{22,}"),
        // sk- 키
        re(r"(?<keep>^|[^A-Za-z0-9_-])sk-[A-Za-z0-9_-]{20,}"),
        // Slack 토큰
        re(r"(?<keep>^|[^A-Za-z0-9_])xox[abposr]-[A-Za-z0-9-]{10,}"),
        // AWS 액세스 키
        re(r"(?<keep>^|[^A-Z0-9])(?:AKIA|ASIA)[0-9A-Z]{16}(?<tail>[^A-Z0-9]|$)"),
        // 비밀번호 대입
        re(&format!(
            r#"(?i)(?<keep>(?:password|passwd|pwd)['"]?[{WS}]*[=:][{WS}]*['"`]?)[A-Za-z0-9][^{WS}'"`]{{7,}}"#
        )),
    ]
});

/// 주소 안 자격 증명의 `@`까지.
static URL_CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r#"(?i)(?<keep>[a-z][a-z0-9+.-]*://[^{WS}/:@]*:)[A-Za-z0-9][^{WS}/@'"`]{{7,}}(?<tail>@)"#
    ))
});

/// 자격 증명 뒤에 와도 넘기는 문서용 예시 도메인과 로컬 주소(`wiki::rules`와 같다).
static EXAMPLE_HOST: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:example\.(?:com|net|org)|(?:[a-z0-9-]+\.)+example|localhost|127\.0\.0\.1)(?:[^a-z0-9.-]|$)",
    )
});

pub fn mask(text: &str) -> String {
    mask_lines(&PRIVATE_KEY.replace_all(text, REDACTED))
}

/// 개인 키의 자리. 모양 가운데 이것만 여러 줄에 걸친다.
pub fn private_keys(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    PRIVATE_KEY.find_iter(text).map(|m| m.range())
}

/// 한 줄 안의 모양을 가린다. 줄 수는 바뀌지 않는다.
pub fn mask_lines(text: &str) -> String {
    text.split('\n')
        .map(mask_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// 바뀌는 것이 없을 때까지 되풀이한다. 하나를 바꾸면 바로 뒤의 글자가 새 모양의 시작이 될 수 있고(`AKIA…ghp_…`),
/// 한 글자를 사이에 둔 두 AWS 키는 한 번에 하나씩만 찾는다. 바꿀 때마다 글이 짧아져서 끝난다.
fn mask_line(line: &str) -> String {
    let mut line = line.to_string();
    loop {
        let mut next = line.clone();
        for shape in LINE_SHAPES.iter() {
            next = shape.replace_all(&next, hide).into_owned();
        }
        next = URL_CREDENTIAL
            .replace_all(&next, |c: &Captures| {
                let end = c.get_match().end();
                if EXAMPLE_HOST.is_match(&next[end..]) {
                    c[0].to_string()
                } else {
                    hide(c)
                }
            })
            .into_owned();
        if next == line {
            return line;
        }
        line = next;
    }
}

fn hide(c: &Captures) -> String {
    let part = |name| c.name(name).map_or("", |m| m.as_str());
    format!("{}{REDACTED}{}", part("keep"), part("tail"))
}
