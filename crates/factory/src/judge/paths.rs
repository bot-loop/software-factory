//! 경로 규칙: 보호 경로, 고쳐도 되는 경로, 바뀌면 할 일이 생기는 경로.
//!
//! 규칙은 gitignore의 모양을 따른다.
//! - 끝 말고도 `/`가 있거나 `/`로 끝나면 저장소 맨 위에서부터 맞춘다. 없으면 어느 폴더 아래에서든 맞춘다
//! - `**` 한 단계는 폴더 0개 이상이다(`app/**`, `app/**/*.go`, `**/x`). 나머지 단계는 Go `path.Match`의 glob이다

use std::fmt;

/// 대상 레포의 설정 파일. 저장소 맨 위에 둔다.
pub const CONFIG_PATH: &str = ".factory.yaml";

/// 에이전트가 바꾸면 자동 진행을 멈추는 경로다: CI, 에이전트 설정과 규칙, 검증 설정.
/// `.gitattributes`는 diff에서 파일 내용을 감출 수 있어서 넣는다.
/// `.codex/`는 Codex CLI가 저장소 안 `.codex/config.toml`의 설정을 그대로 실행해서 넣는다(CVE-2025-61260).
pub const DEFAULT_PROTECTED: &[&str] = &[
    ".github/",
    ".claude/",
    ".codex/",
    CONFIG_PATH,
    "AGENTS.md",
    "CLAUDE.md",
    ".mcp.json",
    ".gitattributes",
];

/// 규칙을 읽지 못한 까닭. 글은 대상 레포 설정의 오류에 그대로 들어간다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleError {
    /// 빈 단계, `.`, `..`
    Step,
    /// 단계의 일부로 쓴 `**`
    DoubleStar,
    /// 닫지 않은 `[` 같은 틀린 glob
    Glob,
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            RuleError::Step => "빈 단계나 . .. 단계가 있습니다 (맨 앞의 / 포함)",
            RuleError::DoubleStar => "**는 단계 하나 전체로만 씁니다 (app/**/*.go)",
            RuleError::Glob => "syntax error in pattern",
        })
    }
}

impl std::error::Error for RuleError {}

struct Rule {
    steps: Vec<String>,
    /// `/`로 끝나는 규칙
    folder: bool,
}

impl Rule {
    fn parse(rule: &str) -> Result<Rule, RuleError> {
        let mut steps = Vec::new();
        if !rule.contains('/') {
            steps.push("**".to_string());
        }
        for step in rule.strip_suffix('/').unwrap_or(rule).split('/') {
            if matches!(step, "" | "." | "..") {
                return Err(RuleError::Step);
            }
            if step != "**" && step.contains("**") {
                return Err(RuleError::DoubleStar);
            }
            glob::matches(step, "")?;
            steps.push(step.to_string());
        }
        Ok(Rule {
            steps,
            folder: rule.ends_with('/'),
        })
    }

    /// 규칙이 `file`에 맞는지다. `under`면 `file`을 담은 폴더에 맞아도 맞는다.
    fn matches(&self, file: &str, under: bool) -> bool {
        let parts: Vec<&str> = file.split('/').collect();
        let first = if under { 1 } else { parts.len() };
        (first..=parts.len()).any(|n| match_steps(&self.steps, &parts[..n]))
    }
}

/// 규칙 단계가 경로 단계 전체에 맞는지다.
fn match_steps(steps: &[String], parts: &[&str]) -> bool {
    let Some((step, steps)) = steps.split_first() else {
        return parts.is_empty();
    };
    if step == "**" {
        return (0..=parts.len()).any(|i| match_steps(steps, &parts[i..]));
    }
    let Some((part, parts)) = parts.split_first() else {
        return false;
    };
    glob::matches(step, part) == Ok(true) && match_steps(steps, parts)
}

/// 읽어 둔 경로 규칙들.
pub struct Rules(Vec<Rule>);

impl Rules {
    /// 읽을 수 없는 규칙은 아무것도 맞히지 않는다. 대상 레포 설정의 규칙은 설정을 읽을 때 `check_rule`로 미리 거른다.
    pub fn new<S: AsRef<str>>(rules: impl IntoIterator<Item = S>) -> Rules {
        let parsed = rules.into_iter().map(|r| Rule::parse(r.as_ref()));
        Rules(parsed.filter_map(Result::ok).collect())
    }
}

/// 규칙이 읽을 수 있는 모양인지 본다.
pub fn check_rule(rule: &str) -> Result<(), RuleError> {
    Rule::parse(rule).map(|_| ())
}

/// `files` 가운데 어느 규칙에든 맞는 것. 보호 경로, 테스트를 요구하는 경로, 점검의 경로가 이 판정을 쓴다.
/// 규칙이 파일을 담은 폴더에 맞으면 그 아래 파일도 맞는다(`app`은 `app/z.go`에도 맞는다).
/// `/`로 끝나는 규칙은 그 이름 자체(폴더 자리에 놓은 심볼릭 링크나 파일)에도 맞는다.
pub fn inside<'a>(rules: &Rules, files: &'a [String]) -> Vec<&'a str> {
    pick(files, |f| rules.0.iter().any(|r| r.matches(f, true)))
}

/// `files` 가운데 어느 규칙도 허용하지 않는 것. 일감이 정한 고쳐도 되는 경로를 검사한다.
/// 허용하는 쪽이라 `inside`처럼 넓히지 않는다. `/`로 끝나는 규칙만 그 아래 전부를 허용하고 나머지는 경로 전체와 맞아야 한다.
pub fn outside<'a>(rules: &Rules, files: &'a [String]) -> Vec<&'a str> {
    pick(files, |f| !rules.0.iter().any(|r| r.matches(f, r.folder)))
}

fn pick(files: &[String], keep: impl Fn(&str) -> bool) -> Vec<&str> {
    let files = files.iter().map(String::as_str);
    files.filter(|f| keep(f)).collect()
}

/// 경로의 마지막 이름. Go `path.Base`처럼 끝의 `/`는 떼고 본다.
pub(super) fn base(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.rsplit('/').next().unwrap_or(path)
}

/// Go `path.Match`. `*`가 바이트 단위로 건너뛰는 것까지 같아야 해서 바이트로 옮겼다.
/// 이름은 경로의 한 단계라 `/`가 없다. 그래서 `*`와 `?`가 `/`를 넘지 않게 하는 검사는 옮기지 않았다.
mod glob {
    use super::RuleError;

    pub fn matches(pattern: &str, name: &str) -> Result<bool, RuleError> {
        let (mut pattern, mut name) = (pattern.as_bytes(), name.as_bytes());
        'pattern: while !pattern.is_empty() {
            let (star, chunk, rest) = next_chunk(pattern);
            pattern = rest;
            if star && chunk.is_empty() {
                return Ok(true);
            }
            // 마지막 덩어리는 이름을 끝까지 써야 맞은 것이다
            let fits = |left: &[u8]| left.is_empty() || !rest.is_empty();
            if let Some(left) = match_chunk(chunk, name)?.filter(|l| fits(l)) {
                name = left;
                continue;
            }
            if star {
                for skip in 1..=name.len() {
                    if let Some(left) = match_chunk(chunk, &name[skip..])?.filter(|l| fits(l)) {
                        name = left;
                        continue 'pattern;
                    }
                }
            }
            // 맞지 않아도 남은 패턴의 모양은 본다
            while !pattern.is_empty() {
                let (_, chunk, rest) = next_chunk(pattern);
                match_chunk(chunk, b"")?;
                pattern = rest;
            }
            return Ok(false);
        }
        Ok(name.is_empty())
    }

    /// 앞의 `*`가 있었는지, 다음 `*` 앞까지의 덩어리, 나머지.
    fn next_chunk(pattern: &[u8]) -> (bool, &[u8], &[u8]) {
        let stars = pattern.iter().take_while(|b| **b == b'*').count();
        let pattern = &pattern[stars..];
        let (mut in_class, mut i) = (false, 0);
        while i < pattern.len() {
            match pattern[i] {
                b'\\' => i += 1,
                b'[' => in_class = true,
                b']' => in_class = false,
                b'*' if !in_class => break,
                _ => {}
            }
            i += 1;
        }
        let (chunk, rest) = pattern.split_at(i.min(pattern.len()));
        (stars > 0, chunk, rest)
    }

    /// `chunk`가 `s`의 앞과 맞으면 `s`의 나머지다. 맞지 않은 뒤에도 끝까지 읽어 틀린 패턴을 찾는다.
    fn match_chunk<'a>(mut chunk: &[u8], mut s: &'a [u8]) -> Result<Option<&'a [u8]>, RuleError> {
        let mut failed = false;
        while let Some(&op) = chunk.first() {
            failed = failed || s.is_empty();
            match op {
                b'[' => {
                    let c = if failed { 0 } else { take(&mut s) };
                    let (hit, rest) = match_class(&chunk[1..], c)?;
                    failed = failed || !hit;
                    chunk = rest;
                    continue;
                }
                b'?' => {
                    if !failed {
                        take(&mut s);
                    }
                }
                _ => {
                    if op == b'\\' {
                        chunk = &chunk[1..];
                    }
                    let literal = *chunk.first().ok_or(RuleError::Glob)?;
                    if !failed {
                        failed = literal != s[0];
                        s = &s[1..];
                    }
                }
            }
            chunk = &chunk[1..];
        }
        Ok((!failed).then_some(s))
    }

    /// `[` 뒤를 읽는다. `c`가 그 글자 묶음에 맞는지와 `]` 뒤의 나머지다.
    fn match_class(mut chunk: &[u8], c: u32) -> Result<(bool, &[u8]), RuleError> {
        let negated = chunk.first() == Some(&b'^');
        if negated {
            chunk = &chunk[1..];
        }
        let (mut hit, mut first) = (false, true);
        while first || chunk.first() != Some(&b']') {
            first = false;
            let low = class_char(&mut chunk)?;
            let mut high = low;
            if chunk.first() == Some(&b'-') {
                chunk = &chunk[1..];
                high = class_char(&mut chunk)?;
            }
            hit = hit || (low..=high).contains(&c);
        }
        Ok((hit != negated, &chunk[1..]))
    }

    /// 묶음 안의 글자 하나. 뒤에 닫는 `]`가 와야 하므로 남은 글이 없으면 틀린 패턴이다.
    fn class_char(chunk: &mut &[u8]) -> Result<u32, RuleError> {
        match chunk.first() {
            None | Some(b'-' | b']') => return Err(RuleError::Glob),
            Some(b'\\') => *chunk = &chunk[1..],
            Some(_) => {}
        }
        if chunk.is_empty() {
            return Err(RuleError::Glob);
        }
        let c = take(chunk);
        if chunk.is_empty() {
            return Err(RuleError::Glob);
        }
        Ok(c)
    }

    /// 앞의 글자 하나를 떼어 낸다. 글자 중간에서 시작한 바이트는 Go처럼 U+FFFD 한 바이트로 읽는다.
    fn take(s: &mut &[u8]) -> u32 {
        let read = |n: usize| std::str::from_utf8(s.get(..n)?).ok()?.chars().next();
        let (c, n) = (1..=4)
            .find_map(|n| Some((read(n)?, n)))
            .unwrap_or((char::REPLACEMENT_CHARACTER, 1));
        *s = &s[n..];
        u32::from(c)
    }
}
