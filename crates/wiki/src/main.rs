//! wiki 실행 파일. 인자를 받아 `cli`를 돌리고 결과를 표준 출력, 표준 오류에 쓴다.

use std::io::{Read, Write};
use std::process::ExitCode;

use wiki::cli::{cli, Env};
use wiki::date::{self, Date};
use wiki::fsio::Disk;

/// 오늘. `WIKI_TODAY`(YYYY-MM-DD)를 주면 그날로 고정한다. 대조 시험이 날짜에 흔들리지 않게 한다.
fn today() -> Result<Date, String> {
    match std::env::var("WIKI_TODAY") {
        Ok(text) => Date::from_iso(&text).ok_or(format!("WIKI_TODAY가 날짜가 아닙니다: {text:?}")),
        Err(_) => Ok(date::today()),
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let today = match today() {
        Ok(today) => today,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "오류: {e}");
            return ExitCode::from(1);
        }
    };
    let mut stdin = || {
        let mut bytes = Vec::new();
        std::io::stdin()
            .read_to_end(&mut bytes)
            .map_err(|e| format!("표준 입력: {e}"))?;
        Ok(bytes)
    };
    let mut env = Env {
        today,
        stdin: &mut stdin,
    };
    let (out, err, code) = cli(&argv, &mut Disk, &mut env);
    let wrote = std::io::stdout()
        .write_all(out.as_bytes())
        .and_then(|()| std::io::stdout().flush());
    let _ = std::io::stderr().write_all(err.as_bytes());
    if let Err(e) = wrote {
        // 표준 출력에 쓰지 못하면 오류로 끝낸다
        let _ = writeln!(std::io::stderr(), "오류: {e}");
        return ExitCode::from(1);
    }
    ExitCode::from(code)
}
