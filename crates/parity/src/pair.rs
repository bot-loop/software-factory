//! 두 구현의 차이와, 받아들이기로 적어 둔 차이의 목록(`expected-diff.json`).
//!
//! 적힌 두 값이 실제와 글자 그대로 같을 때만 넘어간다. 쓰이지 않은 줄이 있으면 실패라, Go가 고쳐지면 목록에서 지우게 된다.
//! 결과와 원인, 보호 경로와 비밀값으로 멈춘 실행의 기록이 다른 것은 적어도 넘어가지 않는다. Go가 가린 값이 Rust에 남는 것도 그렇다.

use std::fmt;

use serde::Deserialize;

/// 가린 자리의 글이다. `redact`와 Go `Redact`가 같은 글을 쓴다.
const MASK: &str = "***";

/// 다른 자리 하나다. 정해 둔 정규화를 거친 값이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    /// 재생 사례의 이름
    pub case: String,
    /// `runs.detail[1]` 같은 표의 자리(줄은 1부터)나 `factory.log:3` 같은 파일의 줄
    pub place: String,
    pub go: String,
    pub rust: String,
    /// 결과, 원인, 보호 경로와 비밀값의 기록이라 목록에 적을 수 없는 자리인지
    pub fixed: bool,
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Difference { case, place, .. } = self;
        write!(f, "{case} {place}")?;
        write!(f, "\n  Go   {:?}\n  Rust {:?}", self.go, self.rust)
    }
}

/// 글로 된 기록 하나의 다른 줄이다. 줄 수가 다르면 글 전체를 알린다.
pub fn compare_text(case: &str, place: &str, go: &str, rust: &str, fixed: bool) -> Vec<Difference> {
    let one = |place: String, go: &str, rust: &str| Difference {
        case: case.into(),
        place,
        go: go.into(),
        rust: rust.into(),
        fixed,
    };
    let (a, b): (Vec<&str>, Vec<&str>) = (go.split('\n').collect(), rust.split('\n').collect());
    if a.len() != b.len() {
        return vec![one(place.into(), go, rust)];
    }
    let lines = a.iter().zip(&b).zip(1..).filter(|((a, b), _)| a != b);
    lines
        .map(|((a, b), n)| one(format!("{place}:{n}"), a, b))
        .collect()
}

/// 차이를 받아들이는 까닭이다. 이 넷 말고는 없다.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Go의 결함이다. 이슈가 있어야 한다
    GoDefect,
    /// 파서나 라이브러리가 달라 문구만 다르다
    LibraryText,
    /// `testdata/shellnames/differences.json`의 정해진 차이다
    Shellnames,
    /// 설계 문서의 「처음부터 아는 차이」다
    Known,
}

/// 목록의 한 줄이다.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allowed {
    pub case: String,
    pub place: String,
    pub go: String,
    pub rust: String,
    pub reason: Reason,
    /// 사람이 읽을 설명
    pub why: String,
    /// `go_defect`면 있어야 하는 이슈의 주소
    #[serde(default)]
    pub issue: String,
}

/// 목록을 읽는다. 설명이 없거나, 이슈 없는 Go의 결함이거나, 같은 자리가 두 번이면 오류다.
pub fn read_allowed(text: &str) -> Result<Vec<Allowed>, String> {
    let list: Vec<Allowed> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    for (i, a) in list.iter().enumerate() {
        let at = format!("{} {}", a.case, a.place);
        if a.why.trim().is_empty() {
            return Err(format!("{at}: 설명(why)이 없습니다"));
        }
        if a.reason == Reason::GoDefect && a.issue.trim().is_empty() {
            return Err(format!("{at}: Go의 결함이면 이슈(issue)가 있어야 합니다"));
        }
        let same = |b: &Allowed| b.case == a.case && b.place == a.place;
        if list[..i].iter().any(same) {
            return Err(format!("{at}: 같은 자리를 두 번 적었습니다"));
        }
    }
    Ok(list)
}

/// 차이를 목록과 맞춘 것이다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settled {
    /// 넘어간 줄. 목록에서의 번호(1부터)와 그 사례다
    pub used: Vec<(usize, String)>,
    /// 받아들일 수 없는 차이와 쓰이지 않은 줄의 글
    pub problems: Vec<String>,
}

impl Settled {
    /// 사례에서 넘어간 줄의 번호다.
    pub fn used_by(&self, case: &str) -> Vec<usize> {
        let used = self.used.iter().filter(|(_, name)| name == case);
        used.map(|(n, _)| *n).collect()
    }
}

/// 모든 사례의 차이를 목록과 맞춘다.
pub fn settle(found: &[Difference], allowed: &[Allowed]) -> Settled {
    let mut out = Settled::default();
    for d in found {
        let line = allowed.iter().zip(1..).find(|(a, _)| {
            (&a.case, &a.place, &a.go, &a.rust) == (&d.case, &d.place, &d.go, &d.rust)
        });
        let Some((_, n)) = line else {
            out.problems.push(d.to_string());
            continue;
        };
        out.used.push((n, d.case.clone()));
        if d.fixed {
            out.problems.push(format!(
                "허용 목록 {n}번: 결과, 원인, 보호 경로와 비밀값의 기록은 달라도 되는 자리가 아님\n{d}"
            ));
        }
        if unmasks(&d.go, &d.rust) {
            out.problems
                .push(format!("허용 목록 {n}번: Go가 가린 값이 Rust에 남음\n{d}"));
        }
    }
    for (a, n) in allowed.iter().zip(1..) {
        if !out.used.iter().any(|(used, _)| *used == n) {
            let (case, place) = (&a.case, &a.place);
            out.problems.push(format!(
                "허용 목록 {n}번이 쓰이지 않음: {case} {place}. 차이가 없어졌으면 지우고, 값이 바뀌었으면 까닭부터 봄"
            ));
        }
    }
    out
}

/// Go가 가린 자리가 Rust에 덜 있는지다. 파일이 통째로 없거나 줄 수만 적힌 자리에는 가린 글이 없다.
fn unmasks(go: &str, rust: &str) -> bool {
    rust.matches(MASK).count() < go.matches(MASK).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn difference(place: &str, go: &str, rust: &str) -> Difference {
        Difference {
            case: "가".into(),
            place: place.into(),
            go: go.into(),
            rust: rust.into(),
            fixed: false,
        }
    }

    fn allowed(d: &Difference) -> Allowed {
        Allowed {
            case: d.case.clone(),
            place: d.place.clone(),
            go: d.go.clone(),
            rust: d.rust.clone(),
            reason: Reason::Known,
            why: "까닭".into(),
            issue: String::new(),
        }
    }

    #[test]
    fn a_listed_difference_passes_only_with_both_values() {
        let d = difference("steps.detail[2]", "a", "b");
        assert_eq!(settle(std::slice::from_ref(&d), &[]).problems.len(), 1);
        let line = allowed(&d);
        let settled = settle(std::slice::from_ref(&d), std::slice::from_ref(&line));
        assert_eq!(settled.problems, [""; 0]);
        assert_eq!(
            (settled.used_by("가"), settled.used_by("나")),
            (vec![1], vec![])
        );
        for changed in [
            Allowed {
                go: "a ".into(),
                ..line.clone()
            },
            Allowed {
                rust: "c".into(),
                ..line.clone()
            },
            Allowed {
                case: "나".into(),
                ..line.clone()
            },
            Allowed {
                place: "steps.detail[3]".into(),
                ..line
            },
        ] {
            // 차이가 그대로 남고, 적은 줄도 쓰이지 않은 것이 된다
            assert_eq!(
                settle(std::slice::from_ref(&d), &[changed]).problems.len(),
                2
            );
        }
    }

    #[test]
    fn text_differences_name_the_line() {
        let places = |go, rust| -> Vec<String> {
            let found = compare_text("가", "f.log", go, rust, true);
            assert!(found.iter().all(|d| d.fixed));
            found.into_iter().map(|d| d.place).collect()
        };
        assert_eq!(places("a\nb\n", "a\nb\n"), [""; 0]);
        assert_eq!(places("a\nb\nc", "a\nx\ny"), ["f.log:2", "f.log:3"]);
        assert_eq!(places("a\nb\n", "a\nb"), ["f.log"]);
    }

    #[test]
    fn stale_allowed_difference_fails() {
        let d = difference("runs.detail[1]", "a", "b");
        let problems = settle(&[], &[allowed(&d)]).problems;
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("1번이 쓰이지 않음"), "{problems:?}");
    }

    #[test]
    fn allowed_difference_never_changes_outcome() {
        let mut d = difference("runs.outcome[1]", "published", "blocked");
        d.fixed = true;
        let settled = settle(std::slice::from_ref(&d), &[allowed(&d)]);
        assert_eq!(settled.problems.len(), 1);
        assert!(settled.problems[0].contains("달라도 되는 자리가 아님"));
    }

    #[test]
    fn allowed_difference_never_unmasks() {
        for (go, rust, passes) in [
            ("값 ***", "값 secret-value", false),
            ("*** ***", "*** secret-value", false),
            ("값 secret-value", "값 ***", true),
            ("앞 *** 뒤", "앞 ***", true),
        ] {
            let d = difference("steps.detail[1]", go, rust);
            let problems = settle(std::slice::from_ref(&d), &[allowed(&d)]).problems;
            assert_eq!(problems.is_empty(), passes, "{go} / {rust}: {problems:?}");
        }
    }

    #[test]
    fn the_list_explains_every_line() {
        let line = |more: &str| {
            format!(r#"{{"case": "가", "place": "a", "go": "1", "rust": "2", {more}}}"#)
        };
        let good = line(r#""reason": "known", "why": "까닭""#);
        assert_eq!(read_allowed(&format!("[{good}]")).unwrap().len(), 1);
        for (bad, want) in [
            (line(r#""reason": "known", "why": " ""#), "why"),
            (line(r#""reason": "go_defect", "why": "까닭""#), "issue"),
            (line(r#""reason": "그냥", "why": "까닭""#), "variant"),
            (line(r#""reason": "known""#), "why"),
            (format!("{good}, {good}"), "두 번"),
        ] {
            let why = read_allowed(&format!("[{bad}]")).unwrap_err();
            assert!(why.contains(want), "{bad}: {why}");
        }
    }
}
