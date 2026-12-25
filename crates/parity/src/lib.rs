//! 옛 구현과 새 구현의 대조 하네스.
//!
//! 사례 파일은 한 줄에 사례 하나다. `이름<TAB>인자들` 모양이고, 인자는 작은따옴표만 다루는 셸 낱말 나누기로 나눈다.
//! 빈 줄과 `#`로 시작하는 줄은 건너뛴다. 인자 안의 `{root}`는 사례 파일이 있는 폴더로 바꾼다.
//!
//! 골든 출력은 옛 구현이 낸 것이다. `PARITY_UPDATE=<옛 바이너리 경로>`로 테스트를 돌리면 그 바이너리로 골든을 다시 쓴다.
//! 새 구현으로 골든을 쓰지 않는다. 그러면 대조가 아니라 자기 자신과 견주게 된다.
//!
//! 옛 구현의 출력이 틀려서 새 구현이 다르게 내는 사례는 골든을 손으로 고치지 않고 `expected-diff.txt`에 이름과 이유를 적는다.

pub mod journal;
pub mod pair;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 사례 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    pub name: String,
    pub args: Vec<String>,
}

/// 프로그램 한 번 실행의 결과. 골든 파일에 이 모양 그대로 적는다.
/// `stdout`·`stderr`는 보여 주기 위한 글이다. 깨진 UTF-8은 글로 바꾸면 차이가 가려지므로
/// 견주기(`==`, 골든)는 원래 바이트(`raw_stdout`·`raw_stderr`)로 한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub raw_stdout: Vec<u8>,
    pub raw_stderr: Vec<u8>,
}

impl Outcome {
    /// 골든 파일의 글. 머리 줄 셋 뒤에 표준 출력과 표준 오류를 그대로 둔다.
    pub fn to_golden(&self) -> String {
        format!(
            "exit: {}\n--- stdout\n{}--- stderr\n{}",
            self.code, self.stdout, self.stderr
        )
    }

    /// 골든 파일에 쓰고 견주는 바이트. `to_golden`과 같은 모양이고 출력은 바이트 그대로다.
    pub fn to_golden_bytes(&self) -> Vec<u8> {
        let mut b = format!("exit: {}\n--- stdout\n", self.code).into_bytes();
        b.extend_from_slice(&self.raw_stdout);
        b.extend_from_slice(b"--- stderr\n");
        b.extend_from_slice(&self.raw_stderr);
        b
    }
}

/// 셸이 나누듯 s를 낱말로 나눈다. 작은따옴표만 다룬다.
pub fn shell_words(s: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut in_word, mut quoted) = (false, false);
    for c in s.chars() {
        match c {
            '\'' => {
                quoted = !quoted;
                in_word = true;
            }
            c if c.is_whitespace() && !quoted => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            c => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if quoted {
        return Err(format!("작은따옴표가 닫히지 않았습니다: {s}"));
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// 사례 파일을 읽는다. 이름이 겹치면 오류다.
pub fn read_cases(path: &Path) -> Result<Vec<Case>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let root = path
        .parent()
        .unwrap_or(Path::new("."))
        .to_string_lossy()
        .into_owned();
    let mut seen = BTreeMap::new();
    let mut cases = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let (name, rest) = line.split_once('\t').ok_or_else(|| {
            format!(
                "{}:{}: 이름과 인자 사이에 탭이 없습니다",
                path.display(),
                n + 1
            )
        })?;
        if let Some(first) = seen.insert(name.to_string(), n + 1) {
            return Err(format!(
                "{}:{}: 이름 {name}이 {first}줄과 겹칩니다",
                path.display(),
                n + 1
            ));
        }
        let args = shell_words(&rest.replace("{root}", &root))
            .map_err(|e| format!("{}:{}: {e}", path.display(), n + 1))?;
        cases.push(Case {
            name: name.to_string(),
            args,
        });
    }
    Ok(cases)
}

/// bin을 args로 돌린다. 작업 폴더는 dir, 환경은 env를 더한다.
pub fn run(
    bin: &Path,
    args: &[String],
    dir: &Path,
    env: &[(&str, &str)],
) -> Result<Outcome, String> {
    let out = Command::new(bin)
        .args(args)
        .current_dir(dir)
        .envs(env.iter().copied())
        .output()
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    Ok(Outcome {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        raw_stdout: out.stdout,
        raw_stderr: out.stderr,
    })
}

/// 대조 설정.
pub struct Suite<'a> {
    /// 사례 파일.
    pub cases: PathBuf,
    /// 골든 출력 폴더. 사례마다 `이름.out`.
    pub golden: PathBuf,
    /// 새 구현 바이너리.
    pub new_bin: PathBuf,
    /// 프로그램을 돌릴 폴더.
    pub dir: PathBuf,
    /// 더할 환경 변수.
    pub env: Vec<(&'a str, &'a str)>,
}

/// 사례를 모두 돌려 골든과 다른 사례를 돌려준다. `expected-diff.txt`에 적힌 사례는 건너뛴다.
/// `PARITY_UPDATE`가 있으면 그 바이너리(옛 구현)로 골든을 다시 쓰고 빈 목록을 돌려준다.
pub fn check(s: &Suite) -> Result<Vec<String>, String> {
    let cases = read_cases(&s.cases)?;
    let allowed = expected_diffs(&s.golden.join("expected-diff.txt"))?;
    if let Ok(old) = std::env::var("PARITY_UPDATE") {
        fs::create_dir_all(&s.golden).map_err(|e| e.to_string())?;
        for c in &cases {
            let o = run(Path::new(&old), &c.args, &s.dir, &s.env)?;
            fs::write(
                s.golden.join(format!("{}.out", c.name)),
                o.to_golden_bytes(),
            )
            .map_err(|e| e.to_string())?;
        }
        return Ok(Vec::new());
    }
    let mut diffs = Vec::new();
    for c in &cases {
        if allowed.contains_key(&c.name) {
            continue;
        }
        let path = s.golden.join(format!("{}.out", c.name));
        let want = fs::read(&path).map_err(|e| {
            format!(
                "{}: {e} (PARITY_UPDATE로 옛 구현의 출력을 먼저 쓰세요)",
                path.display()
            )
        })?;
        let got = run(&s.new_bin, &c.args, &s.dir, &s.env)?.to_golden_bytes();
        if got != want {
            // 보여 줄 때만 글로 바꾼다
            let (want, got) = (
                String::from_utf8_lossy(&want),
                String::from_utf8_lossy(&got),
            );
            diffs.push(format!(
                "== {} ({})\n-- 옛 구현\n{want}\n-- 새 구현\n{got}",
                c.name,
                c.args.join(" ")
            ));
        }
    }
    Ok(diffs)
}

/// `이름<TAB>이유` 목록. 이유가 없으면 오류다.
fn expected_diffs(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(BTreeMap::new());
    };
    let mut m = BTreeMap::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        match line.split_once('\t') {
            Some((name, why)) if !why.trim().is_empty() => {
                m.insert(name.to_string(), why.to_string());
            }
            _ => {
                return Err(format!(
                    "{}:{}: 이름<TAB>이유 모양이어야 합니다",
                    path.display(),
                    n + 1
                ))
            }
        }
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_words_splits_like_sh() {
        assert_eq!(
            shell_words("a 'b c'  d''e").unwrap(),
            vec!["a", "b c", "de"]
        );
        assert_eq!(shell_words("''").unwrap(), vec![""]);
        assert!(shell_words("'open").is_err());
    }

    #[test]
    fn golden_text_keeps_streams_verbatim() {
        let o = Outcome {
            code: 3,
            stdout: "a\n".into(),
            stderr: String::new(),
            raw_stdout: b"a\n".to_vec(),
            raw_stderr: vec![0xEC, 0x95],
        };
        assert_eq!(o.to_golden(), "exit: 3\n--- stdout\na\n--- stderr\n");
        // 잘린 한글 바이트가 골든 바이트에 그대로 남는다
        assert_eq!(
            o.to_golden_bytes(),
            b"exit: 3\n--- stdout\na\n--- stderr\n\xEC\x95".to_vec()
        );
    }

    #[test]
    fn cases_reject_duplicates_and_missing_tab() {
        let dir = std::env::temp_dir().join(format!("parity-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("cases.txt");
        fs::write(&f, "# 주석\n\none\tlist '{root}/x'\n").unwrap();
        let cases = read_cases(&f).unwrap();
        assert_eq!(
            cases[0].args,
            vec!["list".to_string(), format!("{}/x", dir.display())]
        );
        fs::write(&f, "one\ta\none\tb\n").unwrap();
        assert!(read_cases(&f).unwrap_err().contains("겹칩니다"));
        fs::write(&f, "one a\n").unwrap();
        assert!(read_cases(&f).unwrap_err().contains("탭"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
