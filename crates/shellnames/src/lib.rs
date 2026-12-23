//! 셸 명령 글에서 명령 자리에 오는 이름을 뽑는 판정 크레이트.
//! Go `cmd/factory/doctor.go`의 `commandNames`, `parseShell`, `shellNote`를 옮겼다.
//! 파일, 프로세스, 환경변수를 모른다. 글을 받아 이름과 글의 갈래를 돌려줄 뿐이다.

mod walk;
mod wrapper;

use brush_parser::{Parser, ParserOptions};
use walk::{Event, Walker};

/// 글을 어느 셸 문법으로 읽었는지다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// POSIX 셸(dash)로 읽혔다.
    Posix,
    /// POSIX로는 안 읽히고 bash로만 읽혔다.
    Bash,
    /// 둘 다 읽지 못했다.
    Unreadable,
}

impl Dialect {
    /// 표에 적는 이름이다. POSIX는 빈 글이다.
    pub fn note(self) -> &'static str {
        match self {
            Dialect::Posix => "",
            Dialect::Bash => "bash",
            Dialect::Unreadable => "unreadable",
        }
    }
}

/// 명령 자리에 와도 PATH에서 찾지 않는 셸 내장이다.
const NOT_COMMANDS: &[&str] = &[
    "test", "[", "cd", "echo", "printf", "true", "false", "exit", "export", "set", "unset", ":",
    ".", "source", "read", "shift", "return", "wait", "trap", "local", "eval", "break", "continue",
    "type", "hash", "umask", "ulimit", "let", "declare", "typeset", "readonly", "alias", "getopts",
    "shopt", "builtin", "pwd",
];

/// 셸이 바꿔 읽는 글자가 든 낱말은 그대로 찾을 수 없다.
const SHELL_CHARS: &[char] = &['/', '\\', '{', '}', '*', '?', '[', ']', '~'];

fn options(dialect: Dialect) -> ParserOptions {
    ParserOptions {
        posix_mode: dialect == Dialect::Posix,
        sh_mode: dialect == Dialect::Posix,
        ..ParserOptions::default()
    }
}

/// 글을 한 문법으로 읽고 사건 목록을 돌려준다. 읽지 못하면 `None`이다.
fn read_as(script: &str, dialect: Dialect) -> Option<Vec<Event>> {
    let opts = options(dialect);
    let program = Parser::new(script.as_bytes(), &opts).parse_program().ok()?;
    let mut walker = Walker::new(opts, script);
    walker.program(&program).then_some(walker.events)
}

/// 글을 POSIX 셸로 먼저 읽고, 안 되면 bash로 읽는다. 명령은 `sh -c`로 돌고 리눅스와 Docker 이미지의 sh는 dash다.
fn read(script: &str) -> (Dialect, Vec<Event>) {
    if let Some(events) = read_as(script, Dialect::Posix) {
        return (Dialect::Posix, events);
    }
    if let Some(events) = read_as(script, Dialect::Bash) {
        return (Dialect::Bash, events);
    }
    (Dialect::Unreadable, Vec::new())
}

/// 글을 어느 문법으로 읽었는지 돌려준다. Go `parseShell`의 note에 해당한다.
pub fn dialect(script: &str) -> Dialect {
    read(script).0
}

/// 셸 명령 글에서 명령 자리에 오는 이름을 순서대로 한 번씩 뽑는다.
/// 레포 안 파일(`./gradlew` 같은 `/` 든 이름), 변수나 따옴표로 된 이름, 셸 내장, 글 안에서 정의한 함수는 뺀다.
/// 파서가 읽지 못하는 글은 판단하지 않고 빈 목록을 돌려준다. 없는 도구를 놓치는 쪽이 doctor를 잘못 실패시키는 쪽보다 낫다.
pub fn command_names(script: &str) -> Vec<String> {
    let (_, events) = read(script);
    let funcs: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Event::Func(name) => Some(name.as_str()),
            Event::Call(_) => None,
        })
        .collect();
    let mut names: Vec<String> = Vec::new();
    for event in &events {
        let Event::Call(args) = event else { continue };
        let w = wrapper::command_word(args);
        if !w.is_empty()
            && !NOT_COMMANDS.contains(&w.as_str())
            && !funcs.contains(&w.as_str())
            && !names.contains(&w)
            && !w.contains(SHELL_CHARS)
        {
            names.push(w);
        }
    }
    names
}
