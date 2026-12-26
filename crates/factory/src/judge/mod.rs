//! 판정. 글과 값을 인자로 받아 글과 값을 돌려주기만 한다.
//!
//! Go와 같은 답을 내야 하므로 정규식의 `\b`, `\d`, `\s`, `\w`를 그대로 쓰지 않는다.
//! Go는 ASCII만 보고 `regex`는 유니코드를 본다. `(?-u:\b)`, `[0-9]`, `[\t\n\f\r ]`로 적는다.
//! 기대값은 Go가 쓴 `testdata/factory/judge/*.json`이고 `tests/shared.rs`가 견준다.

pub mod address;
pub mod answer;
mod blocks;
mod comments;
pub mod diff;
pub mod hidden;
pub mod markup;
pub mod outgoing;
pub mod paths;
pub mod plan;
pub mod prompt;
pub mod replay;
pub mod spec;

use regex::Regex;

/// 소스에 적힌 정규식을 읽는다. 틀린 정규식은 그것을 처음 쓰는 테스트에서 드러난다.
fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("정규식 {pattern}: {e}"))
}

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}
