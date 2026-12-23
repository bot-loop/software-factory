//! 앞에 붙는 감싸개(env, timeout 등)를 건너뛰고 실제로 실행되는 이름을 고른다.

/// 낱말이 글자 그대로면 그 글, 변수나 따옴표가 섞이면 `None`이다. Go `Word.Lit()`에 해당한다.
pub(crate) type Arg = Option<String>;

fn lit(a: &Arg) -> &str {
    a.as_deref().unwrap_or("")
}

/// 값을 받는 옵션은 값까지 건너뛴다.
fn skip_flags<'a>(mut a: &'a [Arg], valued: &[&str]) -> &'a [Arg] {
    while let Some(first) = a.first() {
        if !lit(first).starts_with('-') {
            break;
        }
        let takes = valued.contains(&lit(first));
        a = &a[1..];
        if takes && !a.is_empty() {
            a = &a[1..];
        }
    }
    a
}

/// 명령 앞의 환경변수 지정(`CGO_ENABLED=0`)인지다.
fn is_assignment(w: &str) -> bool {
    let Some(eq) = w.find('=') else { return false };
    if eq == 0 {
        return false;
    }
    w[..eq].chars().enumerate().all(|(i, r)| {
        let letter = r == '_' || r.is_ascii_alphabetic();
        let digit = i > 0 && r.is_ascii_digit();
        letter || digit
    })
}

/// 한 명령의 낱말들에서 실제로 실행되는 이름을 고른다.
/// 이름이 변수나 따옴표처럼 글자 그대로가 아니면 빈 글이다. `command -v` 같은 찾기는 실행이 아니라서 빈 글이다.
pub(crate) fn command_word(mut args: &[Arg]) -> String {
    while let Some(first) = args.first() {
        let w = lit(first);
        match w {
            "command" => {
                if args.len() > 1 && matches!(lit(&args[1]), "-v" | "-V") {
                    return String::new();
                }
                args = skip_flags(&args[1..], &[]);
            }
            "exec" => args = skip_flags(&args[1..], &["-a"]),
            "nohup" | "time" => args = skip_flags(&args[1..], &[]),
            "env" => {
                args = &args[1..];
                while let Some(a) = args.first() {
                    let s = lit(a);
                    if !(s.starts_with('-') || is_assignment(s)) {
                        break;
                    }
                    if ["-u", "-C", "-S", "--unset", "--chdir", "--split-string"].contains(&s)
                        && args.len() > 1
                    {
                        args = &args[1..];
                    }
                    args = &args[1..];
                }
            }
            "nice" => args = skip_flags(&args[1..], &["-n"]),
            "timeout" => {
                args = skip_flags(&args[1..], &["-k", "-s"]);
                if !args.is_empty() {
                    args = &args[1..]; // 시간
                }
            }
            _ => return w.to_string(),
        }
    }
    String::new()
}
