//! 나가는 글의 가림과 정리.
//!
//! 저널, 일감 코멘트, 검토 요청, 알림, 실행 기록에 쓰는 글은 `Masked`다. `Masker`와 소스에 적힌 글로만 만들 수 있어
//! 가림을 빠뜨린 호출은 컴파일되지 않는다.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use redact::hidden::strip_hidden;
use redact::Redactor;
use regex::Regex;

use super::re;

/// 팩토리가 아는 비밀값의 이름과 값. 값을 들고 있으므로 `Debug`를 구현하지 않는다.
#[derive(Clone, Default)]
pub struct Secrets(BTreeMap<String, String>);

impl Secrets {
    /// 이름순이다.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }
}

impl FromIterator<(String, String)> for Secrets {
    fn from_iter<I: IntoIterator<Item = (String, String)>>(pairs: I) -> Secrets {
        Secrets(pairs.into_iter().collect())
    }
}

/// 가림을 거친 글. 필드가 비공개라 이 모듈 밖에서는 `Masker`와 아래 함수로만 만든다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Masked(String);

impl Masked {
    /// 소스에 적힌 고정 글. 돌면서 만든 글은 받지 않는다.
    ///
    /// ```compile_fail,E0597
    /// let made = String::from("에이전트의 답");
    /// factory::judge::outgoing::Masked::literal(&made);
    /// ```
    pub fn literal(s: &'static str) -> Masked {
        Masked(s.to_string())
    }

    /// 가린 글을 고정 글로 잇는다.
    pub fn join(parts: &[Masked], sep: &'static str) -> Masked {
        let parts: Vec<&str> = parts.iter().map(Masked::as_str).collect();
        Masked(parts.join(sep))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// GitHub이 이슈나 PR 참조로 읽는 꼴이다: `#1`, `owner/repo#1`, `GH-1`, 이슈 주소.
static ISSUE_REF: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(#|(?-u:\b)GH-|/(?:issues|pull)/)([0-9])"));

/// 비밀값을 가려 `Masked`를 만든다. 값만 본다. 모양으로 찾으면 Go와 다른 글이 남는다.
pub struct Masker {
    redactor: Redactor,
}

impl Masker {
    pub fn new(secrets: &Secrets) -> Masker {
        Masker {
            redactor: Redactor::values_only(secrets.iter().map(|(_, value)| value)),
        }
    }

    /// 비밀값을 `***`로 바꾼다. Go `Redact`.
    pub fn text(&self, s: &str) -> Masked {
        Masked(self.redactor.text(s))
    }

    /// 모델이 쓴 글을 검토 요청 본문에 넣을 한 줄로 만든다. Go `bodyLine`.
    /// 숨은 글이 비밀값을 갈라놓을 수 있어 먼저 지운 뒤에 가린다.
    pub fn body_line(&self, s: &str) -> Masked {
        let cut = self.cut_refs(&self.text(&strip_hidden(s)));
        let words: Vec<&str> = cut.0.split_whitespace().collect();
        Masked(words.join(" "))
    }

    /// 언급과 이슈 참조를 빈칸으로 끊는다. 줄바꿈과 공백은 그대로 둔다. Go `cutRefs`.
    /// 끊는 빈칸이 비밀값을 갈라놓을 수 있어 가린 글만 받는다.
    /// 본문은 스쿼시 병합의 커밋 메시지가 될 수 있어서 코드 블록에 넣더라도 끊는다.
    pub fn cut_refs(&self, s: &Masked) -> Masked {
        let cut = s.0.replace('@', "@ ");
        Masked(ISSUE_REF.replace_all(&cut, "${1} ${2}").into_owned())
    }

    /// 가린 뒤 앞의 `max`글자까지 남기고, 잘랐으면 끝에 `…`를 붙인다. Go `clipNote`.
    /// 먼저 자르면 자르는 자리에 걸린 비밀값의 남은 조각을 찾을 수 없다.
    pub fn clip(&self, s: &str, max: usize) -> Masked {
        let mut s = self.text(s).0;
        if let Some((end, _)) = s.char_indices().nth(max) {
            s.truncate(end);
            s.push('…');
        }
        Masked(s)
    }

    /// 가린 뒤 끝의 `max`바이트를 남기고, 잘랐으면 앞에 `…`를 붙인다. Go `tail`.
    /// 글자 중간이면 다음 글자부터라 `max`보다 짧을 수 있다.
    pub fn tail(&self, s: &str, max: usize) -> Masked {
        let s = self.text(s).0;
        if s.len() <= max {
            return Masked(s);
        }
        let from = s.len() - max;
        let from = (from..s.len())
            .find(|i| s.is_char_boundary(*i))
            .unwrap_or(s.len());
        Masked(format!("…{}", &s[from..]))
    }
}

/// 검토 요청 본문에 붙일 문맥 페이지 줄이다. 지시에 넣은 페이지와 문맥 상한 때문에 뺀 페이지를 한 줄씩 적는다. 둘 다 없으면 빈 글이다.
pub fn context_note(used: &[String], dropped: &[String]) -> String {
    let lines: String = [
        ("지시에 넣은 문맥 페이지", used),
        (
            "문맥 상한(memory.max_bytes) 때문에 넣지 못한 페이지",
            dropped,
        ),
    ]
    .iter()
    .filter(|(_, pages)| !pages.is_empty())
    .map(|(what, pages)| format!("\n{what}: `{}`", pages.join("`, `")))
    .collect();
    if lines.is_empty() {
        return lines;
    }
    format!("\n{lines}")
}

/// 글을 `limit`자 이하의 조각으로 나눠 `most`개까지 돌려준다. Go `notify.split`.
/// 조각의 뒤쪽 절반에 빈 줄이 있으면 거기서 나누고(요약의 프로젝트 묶음이 한 조각에 남는다), 없으면 줄에서, 한 줄이 `limit`보다 길면 그 줄을 끊는다.
/// 앞쪽 절반의 빈 줄에서는 나누지 않는다. 묶음 하나가 `limit`보다 길 때 머리말만 든 짧은 조각이 먼저 나가기 때문이다.
/// 나눈 자리의 줄바꿈은 조각에 넣지 않는다. `most`개에 다 담지 못하면 마지막 조각의 끝을 `…`로 바꾼다.
pub fn split(msg: &Masked, limit: usize, most: usize) -> Vec<String> {
    let all: Vec<char> = msg.0.chars().collect();
    let mut rest = &all[..];
    let mut out = Vec::new();
    while rest.len() > limit {
        if out.len() + 1 == most {
            let mut last: String = rest[..limit - 1].iter().collect();
            last.push('…');
            out.push(last);
            return out;
        }
        let blank = (limit / 2 + 1..=limit)
            .rev()
            .find(|&i| rest[i] == '\n' && rest[i - 1] == '\n');
        let line = || (1..=limit).rev().find(|&i| rest[i] == '\n');
        let (cut, skip) = match blank {
            Some(i) => (i - 1, 2),
            None => line().map_or((limit, 0), |i| (i, 1)),
        };
        out.push(rest[..cut].iter().collect());
        rest = &rest[cut + skip..];
    }
    out.push(rest.iter().collect());
    out
}
