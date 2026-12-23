//! 명령줄 인자. 파이썬 `argparse`가 `tools/lint.py`에서 하는 일을 따른다: 긴 옵션의 줄임, `--옵션=값`,
//! 점검은 하나만, 오류 글과 종료 코드 2.

use crate::pystr::{parse_int, repr};

/// 도움말. `COLUMNS=80`일 때 `tools/lint.py --help`의 출력이다. 첫 빈 줄까지가 쓰는 법이다.
/// 파이썬은 터미널 너비에 맞춰 줄을 나누지만 여기서는 늘 80칸이다.
pub const HELP: &str = include_str!("help.txt");

/// 돌릴 점검. 파일과 폴더는 준 글 그대로다.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Task {
    /// 아무 점검도 고르지 않으면 구조 검사다.
    #[default]
    Check,
    AddRaw,
    Uncited,
    StaleNorms,
    CollectRuns(String),
    RepeatedFindings,
    /// 빈 글이면 쓰인 규범 목록 없이 돌린다.
    RetireCandidates(String),
    UnusedNorms(String),
    Conflicts,
    Candidates,
    Compression,
    Similar,
    Orphans,
    Cold(i128),
    NewerSources,
    Superseded,
    WeakNorms,
    Overdue,
    NormEffect(String),
    CoTrigger,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub root: Option<String>,
    pub task: Task,
    pub since_days: i128,
    pub max_bytes: Option<i128>,
}

/// 점검을 돌리지 않고 끝나는 까닭.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    Help,
    /// 쓰는 법과 함께 표준 오류에 적고 2로 끝난다.
    Error(String),
}

/// 옵션이 값을 받는 방식.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Takes {
    None,
    One,
    Maybe,
}

/// 옵션 이름과 값. 순서는 `lint.py`가 더한 순서이고 줄임이 겹칠 때의 오류 글에 드러난다.
const OPTIONS: [(&str, Takes); 24] = [
    ("--help", Takes::None),
    ("--root", Takes::One),
    ("--add-raw", Takes::None),
    ("--uncited", Takes::None),
    ("--stale-norms", Takes::None),
    ("--collect-runs", Takes::One),
    ("--repeated-findings", Takes::None),
    ("--retire-candidates", Takes::Maybe),
    ("--unused-norms", Takes::One),
    ("--since-days", Takes::One),
    ("--conflicts", Takes::None),
    ("--candidates", Takes::None),
    ("--compression", Takes::None),
    ("--similar", Takes::None),
    ("--orphans", Takes::None),
    ("--cold", Takes::Maybe),
    ("--newer-sources", Takes::None),
    ("--superseded", Takes::None),
    ("--weak-norms", Takes::None),
    ("--overdue", Takes::None),
    ("--norm-effect", Takes::One),
    ("--co-trigger", Takes::None),
    ("--max-bytes", Takes::One),
    ("-h", Takes::None),
];

fn error<T>(message: String) -> Result<T, Stop> {
    Err(Stop::Error(message))
}

/// 인자 하나를 옵션으로 보면 (이름, 받는 방식, `=` 뒤의 값). 이름이 비면 모르는 옵션이고, None이면 값이다.
type Seen<'a> = Option<(&'static str, Takes, Option<&'a str>)>;

fn classify(arg: &str) -> Result<Seen<'_>, Stop> {
    if !arg.starts_with('-') || arg == "-" {
        return Ok(None);
    }
    if let Some((name, takes)) = OPTIONS.iter().find(|(name, _)| *name == arg) {
        return Ok(Some((name, *takes, None)));
    }
    if arg.starts_with("--") {
        let (head, value) = match arg.split_once('=') {
            Some((h, v)) => (h, Some(v)),
            None => (arg, None),
        };
        let exact = OPTIONS.iter().filter(|(name, _)| *name == head);
        let mut found: Vec<_> = exact.collect();
        if found.is_empty() {
            found = OPTIONS
                .iter()
                .filter(|(name, _)| name.starts_with(head))
                .collect();
        }
        match found[..] {
            [] => {}
            [(name, takes)] => return Ok(Some((name, *takes, value))),
            _ => {
                let names: Vec<&str> = found.iter().map(|(name, _)| *name).collect();
                return error(format!(
                    "ambiguous option: {arg} could match {}",
                    names.join(", ")
                ));
            }
        }
    } else if let Some(rest) = arg.strip_prefix("-h") {
        // 짧은 옵션에 붙여 쓴 글. `-h`는 값을 받지 않아 도움말이 먼저 나온다
        return match rest.strip_prefix('=') {
            Some(v) => Ok(Some(("-h", Takes::None, Some(v)))),
            None => Ok(Some(("-h", Takes::None, None))),
        };
    }
    // 음수와 공백이 든 글은 옵션이 아니라 값이다
    if is_negative_number(arg) || arg.contains(' ') {
        return Ok(None);
    }
    Ok(Some(("", Takes::None, None)))
}

/// `argparse`의 음수 모양(`-5`, `-1_000`, `-.5`).
fn is_negative_number(arg: &str) -> bool {
    let Some(rest) = arg.strip_prefix('-') else {
        return false;
    };
    let digits = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_digit())
            && s.chars().all(|c| c.is_ascii_digit() || c == '_')
    };
    match rest.split_once('.') {
        None => digits(rest),
        Some((whole, part)) => (whole.is_empty() || digits(whole)) && digits(part),
    }
}

fn int(name: &str, kind: &str, text: &str) -> Result<i128, Stop> {
    match parse_int(text) {
        Some(n) => Ok(n),
        None => error(format!(
            "argument {name}: invalid {kind} value: {}",
            repr(text)
        )),
    }
}

/// 인자를 읽는다. 앞에서부터 읽다가 처음 만난 문제로 끝난다.
pub fn parse(argv: &[String]) -> Result<Args, Stop> {
    // `--` 뒤는 모두 값이다. 자리 인자가 없어 모두 모르는 인자가 된다
    let end = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
    let mut args = Args {
        root: None,
        task: Task::Check,
        since_days: 90,
        max_bytes: None,
    };
    let mut chosen: Option<&'static str> = None;
    let mut unknown: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < end {
        let arg = argv[i].as_str();
        i += 1;
        let Some((name, takes, attached)) = classify(arg)? else {
            unknown.push(arg);
            continue;
        };
        if name.is_empty() {
            unknown.push(arg);
            continue;
        }
        let shown = if matches!(name, "-h" | "--help") {
            "-h/--help"
        } else {
            name
        };
        let value: Option<&str> = match (takes, attached) {
            (Takes::None, Some(v)) => {
                return error(format!(
                    "argument {shown}: ignored explicit argument {}",
                    repr(v)
                ))
            }
            (Takes::None, None) => None,
            (_, Some(v)) => Some(v),
            (_, None) => {
                let next = if i < end && classify_is_value(&argv[i]) {
                    i += 1;
                    Some(argv[i - 1].as_str())
                } else {
                    None
                };
                if next.is_none() && takes == Takes::One {
                    return error(format!("argument {shown}: expected one argument"));
                }
                next
            }
        };
        let text = || value.unwrap_or_default().to_string();
        let task = match name {
            "-h" | "--help" => return Err(Stop::Help),
            "--root" => {
                args.root = Some(text());
                continue;
            }
            "--since-days" => {
                args.since_days = int(name, "int", &text())?;
                continue;
            }
            "--max-bytes" => {
                args.max_bytes = Some(int(name, "int", &text())?);
                continue;
            }
            "--cold" => match value {
                None => Task::Cold(180),
                Some(v) => {
                    let days = int(name, "positive_days", v)?;
                    if days < 1 {
                        return error(format!("argument --cold: 날수는 1 이상이어야 합니다: {v}"));
                    }
                    Task::Cold(days)
                }
            },
            "--add-raw" => Task::AddRaw,
            "--uncited" => Task::Uncited,
            "--stale-norms" => Task::StaleNorms,
            "--collect-runs" => Task::CollectRuns(text()),
            "--repeated-findings" => Task::RepeatedFindings,
            "--retire-candidates" => Task::RetireCandidates(text()),
            "--unused-norms" => Task::UnusedNorms(text()),
            "--conflicts" => Task::Conflicts,
            "--candidates" => Task::Candidates,
            "--compression" => Task::Compression,
            "--similar" => Task::Similar,
            "--orphans" => Task::Orphans,
            "--newer-sources" => Task::NewerSources,
            "--superseded" => Task::Superseded,
            "--weak-norms" => Task::WeakNorms,
            "--overdue" => Task::Overdue,
            "--norm-effect" => Task::NormEffect(text()),
            _ => Task::CoTrigger,
        };
        // 점검은 하나만 돌린다. 같은 점검을 두 번 주는 것은 받는다
        if let Some(before) = chosen.filter(|before| *before != name) {
            return error(format!(
                "argument {name}: not allowed with argument {before}"
            ));
        }
        chosen = Some(name);
        args.task = task;
    }
    unknown.extend(argv[end..].iter().map(String::as_str));
    if !unknown.is_empty() {
        return error(format!("unrecognized arguments: {}", unknown.join(" ")));
    }
    if args.max_bytes.is_some() && args.task != Task::CoTrigger {
        return error("--max-bytes는 --co-trigger와 함께 줍니다".to_string());
    }
    Ok(args)
}

/// 옵션 뒤에 온 인자가 그 옵션의 값인지.
fn classify_is_value(arg: &str) -> bool {
    matches!(classify(arg), Ok(None))
}
