//! ontology 실행 파일. 인자를 받아 `cli`를 돌리고 결과를 표준 출력, 표준 오류에 쓴다.

use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let env = match ontology::cli::system_env() {
        Ok(env) => env,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "오류: {e}");
            return ExitCode::from(1);
        }
    };
    let (out, err, code) = ontology::cli::cli(&args, &env);
    let wrote = std::io::stdout()
        .write_all(out.as_bytes())
        .and_then(|()| std::io::stdout().flush());
    let _ = std::io::stderr().write_all(err.as_bytes());
    if let Err(e) = wrote {
        // 표준 출력에 쓰지 못하면 오류로 끝낸다
        let _ = writeln!(std::io::stderr(), "오류: {e}");
        return ExitCode::from(1);
    }
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
