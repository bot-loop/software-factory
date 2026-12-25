//! 글에서 비밀값을 `***`로 바꾸는 판정. 파일, 환경변수, 소켓을 모른다.
//!
//! 두 층이다. 아는 값은 값으로 찾고(Go `pipeline.Redact`와 같다), 모르는 값은 모양으로 찾는다(`shapes`).
//! `Redactor::values_only`는 앞 층만 쓴다. `factory`가 Go와 같은 글을 남겨야 하는 동안 쓴다.

mod shapes;

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// 비밀값 자리에 넣는 글.
const REDACTED: &str = "***";

/// 비밀값으로 치는 가장 짧은 길이(SPEC §4). 여러 줄 값의 줄도 이보다 짧으면 혼자서는 찾지 않는다.
const MIN_BYTES: usize = 8;

/// 아는 비밀값과 모양 규칙으로 글을 가린다.
/// 비밀값을 들고 있으므로 `Debug`를 구현하지 않는다.
pub struct Redactor {
    /// 값의 변형들. 한 값이 다른 값을 품을 수 있어 긴 것부터 둔다.
    forms: Vec<String>,
    /// 모르는 값을 모양으로도 찾는지
    shapes: bool,
}

impl Redactor {
    /// 8바이트보다 짧은 값은 넣지 않는다.
    pub fn new<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Redactor {
        let mut forms = BTreeSet::new();
        for value in values {
            let value = value.as_ref();
            if value.len() >= MIN_BYTES {
                add_forms(value, &mut forms);
            }
        }
        Redactor::with_forms(forms, true)
    }

    /// Go `pipeline.Redact`와 글자까지 같게 가린다. 찾는 꼴은 Go `secretForms`뿐이고 모양 규칙과 줄 단위 찾기는 없다.
    /// Go처럼 짧은 값도 넣는다. 8바이트보다 짧은 값을 거르는 것은 비밀값을 모으는 쪽의 일이다(SPEC §4).
    pub fn values_only<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Redactor {
        let forms = values.into_iter().flat_map(|v| go_forms(v.as_ref()));
        Redactor::with_forms(forms.collect(), false)
    }

    fn with_forms(mut forms: BTreeSet<String>, shapes: bool) -> Redactor {
        // 빈 글자를 바꾸면 모든 글자 사이에 ***가 들어간다
        forms.remove("");
        let mut forms: Vec<String> = forms.into_iter().collect();
        forms.sort_by_key(|f| Reverse(f.len()));
        Redactor { forms, shapes }
    }

    /// 아는 값을 먼저 바꾸고 모양을 찾는다. 모양을 먼저 바꾸면 값의 일부만 가려져 나머지를 찾지 못한다.
    pub fn text(&self, s: &str) -> String {
        let mut out = s.to_string();
        for form in &self.forms {
            out = out.replace(form.as_str(), REDACTED);
        }
        if self.shapes {
            shapes::mask(&out)
        } else {
            out
        }
    }

    /// [`Redactor::text`]와 같게 가리고, 여러 줄이 `***` 하나로 바뀐 줄 뒤에 빈 줄을 넣어 뒤의 줄 번호를 지킨다.
    /// 꼴마다 글을 한 번씩만 훑어 글 크기에 비례하는 시간이 든다.
    pub fn text_keeping_lines(&self, s: &str) -> String {
        let mut out = Counted::new(s);
        for form in &self.forms {
            let found = out.text.match_indices(form.as_str());
            let found = found.map(|(at, form)| at..at + form.len()).collect();
            out.hide(found);
        }
        if self.shapes {
            let found = shapes::private_keys(&out.text).collect();
            out.hide(found);
            out.text = shapes::mask_lines(&out.text);
        }
        out.filled()
    }
}

/// 가리는 중인 글과 줄마다 사라진 줄바꿈의 수.
struct Counted {
    text: String,
    gone: Vec<usize>,
}

impl Counted {
    fn new(s: &str) -> Counted {
        Counted {
            text: s.to_string(),
            gone: vec![0; s.matches('\n').count() + 1],
        }
    }

    /// 앞에서부터 겹치지 않는 자리들을 `***`로 바꾼다.
    fn hide(&mut self, found: Vec<Range<usize>>) {
        if found.is_empty() {
            return;
        }
        let mut text = String::with_capacity(self.text.len());
        let mut gone = Vec::with_capacity(self.gone.len());
        let mut old = std::mem::take(&mut self.gone).into_iter();
        let mut here = old.next().unwrap_or(0);
        let mut at = 0;
        let end = self.text.len();
        for hidden in found.into_iter().map(Some).chain([None]) {
            let kept = &self.text[at..hidden.as_ref().map_or(end, |h| h.start)];
            text.push_str(kept);
            for _ in kept.matches('\n') {
                gone.push(here);
                here = old.next().unwrap_or(0);
            }
            if let Some(hidden) = hidden {
                text.push_str(REDACTED);
                at = hidden.end;
                for _ in self.text[hidden].matches('\n') {
                    here += 1 + old.next().unwrap_or(0);
                }
            }
        }
        gone.push(here);
        *self = Counted { text, gone };
    }

    fn filled(&self) -> String {
        let mut out = String::with_capacity(self.text.len());
        for (i, (line, gone)) in self.text.split('\n').zip(&self.gone).enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(line);
            out.push_str(&"\n".repeat(*gone));
        }
        out
    }
}

/// 늘 가리는 환경변수의 이름. Go `secretNames`의 고정 이름과 같은 목록이다.
pub fn base_env_names() -> impl Iterator<Item = &'static str> {
    include_str!("env-names.txt").lines()
}

/// 비밀값 하나가 글에 나타날 수 있는 꼴을 모두 더한다.
fn add_forms(value: &str, out: &mut BTreeSet<String>) {
    let mut forms = go_forms(value);
    // 표 출력은 값을 한 줄로 줄인다(ontology의 `one_line`)
    forms.push(value.split_whitespace().collect::<Vec<_>>().join(" "));
    for v in [value, &sanitize(value)] {
        let lines = to_lf(v);
        let lines = lines.split('\n').map(str::trim);
        forms.extend(
            lines
                .filter(|l| l.len() >= MIN_BYTES && !is_pem_boundary(l))
                .map(str::to_string),
        );
    }
    let escaped: Vec<String> = forms.iter().map(|f| json_escape(f)).collect();
    out.extend(forms);
    out.extend(escaped);
}

/// Go `secretForms`와 같은 꼴: 원래 값과 숨은 글을 지운 값, 그 둘의 줄바꿈을 LF나 CRLF로 통일한 값,
/// 앞의 모든 값에서 끝 공백을 뗀 값.
fn go_forms(value: &str) -> Vec<String> {
    let mut forms = Vec::new();
    for v in [value.to_string(), sanitize(value)] {
        let lf = to_lf(&v);
        let crlf = lf.replace('\n', "\r\n");
        for form in [v, lf, crlf] {
            forms.push(form.trim_end().to_string());
            forms.push(form);
        }
    }
    forms
}

fn to_lf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// Go `Sanitize`와 같다: HTML 주석, 서식 문자, 줄바꿈과 탭을 뺀 제어 문자를 지운다.
/// 이것을 거친 글이 저널에 남으므로 비밀값도 같은 꼴로 남는다.
fn sanitize(s: &str) -> String {
    static COMMENT: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<!--.*?(?:-->|\z)"));
    static HIDDEN: LazyLock<Regex> = LazyLock::new(|| re(r"[\p{Cf}\p{Cc}--\n\t]"));
    HIDDEN
        .replace_all(&COMMENT.replace_all(s, ""), "")
        .into_owned()
}

/// `-----BEGIN …-----`, `-----END …-----` 줄. 키마다 같은 글이라 비밀이 아니다.
/// 이 줄만 가리면 글에 든 다른 개인 키의 머리도 사라져 모양 규칙이 그 키를 찾지 못한다.
fn is_pem_boundary(line: &str) -> bool {
    (line.starts_with("-----BEGIN ") || line.starts_with("-----END ")) && line.ends_with("-----")
}

/// JSON 문자열로 적은 꼴에서 바깥 따옴표를 뺀 것.
fn json_escape(s: &str) -> String {
    let quoted = serde_json::Value::from(s).to_string();
    quoted[1..quoted.len() - 1].to_string()
}

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap_or_else(|e| panic!("정규식 {p}: {e}"))
}
