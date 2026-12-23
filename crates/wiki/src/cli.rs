//! 인자를 읽어 점검 하나를 돌리고 (표준 출력, 표준 오류, 종료 코드)를 돌려준다.

use std::collections::HashSet;
use std::path::Path;

use crate::args::{self, Args, Stop, Task, HELP};
use crate::date::Date;
use crate::lint::{self, Fatal, R};
use crate::pystr;
use crate::rules::misnamed;
use crate::store::Store;

/// 점검 밖에서 오는 것.
pub struct Env<'a> {
    pub today: Date,
    /// 표준 입력을 끝까지 읽는다. 파일 자리에 `-`를 줄 때만 부른다.
    pub stdin: &'a mut dyn FnMut() -> Result<Vec<u8>, String>,
}

/// 문제나 알릴 것이 있으면 1로 끝난다.
struct Report {
    lines: Vec<String>,
    failed: bool,
}

/// 줄이 하나라도 있으면 실패인 점검.
fn all(lines: Vec<String>) -> Report {
    let failed = !lines.is_empty();
    Report { lines, failed }
}

/// 두 묶음을 이어 적는 점검. 어느 묶음이 있어야 실패인지는 부르는 쪽이 정한다.
fn join(mut before: Vec<String>, after: Vec<String>, failed: bool) -> Report {
    before.extend(after);
    Report {
        lines: before,
        failed,
    }
}

fn input(st: &dyn Store, env: &mut Env, name: &str) -> R<String> {
    if name != "-" {
        return lint::read_text(st, Path::new(name));
    }
    let bytes = (env.stdin)().map_err(Fatal)?;
    let text = String::from_utf8(bytes)
        .map_err(|e| Fatal(format!("표준 입력: UTF-8로 읽지 못합니다 ({e})")))?;
    Ok(pystr::universal_newlines(&text))
}

fn names(text: &str) -> HashSet<String> {
    pystr::splitlines(text)
        .into_iter()
        .map(str::to_string)
        .collect()
}

fn run(st: &mut dyn Store, env: &mut Env, args: &Args) -> R<Report> {
    let root = Path::new(args.root.as_deref().unwrap_or("."));
    let (today, days) = (env.today, args.since_days);
    Ok(match &args.task {
        Task::Check => all(lint::check(st, root)?),
        Task::StaleNorms => all(lint::stale_norms(st, root)?),
        Task::UnusedNorms(file) => {
            let used = names(&input(st, env, file)?);
            all(lint::unused_norms(st, root, &used, today, days)?)
        }
        Task::RetireCandidates(file) => {
            let used = if file.is_empty() {
                None
            } else {
                Some(names(&input(st, env, file)?))
            };
            all(lint::retire_candidates(
                st,
                root,
                used.as_ref(),
                today,
                days,
            )?)
        }
        Task::RepeatedFindings => all(lint::repeated_findings(st, root, 2)?),
        Task::Conflicts => {
            let (pages, norms) = lint::conflicts(st, root)?;
            let failed = !norms.is_empty();
            join(pages, norms, failed)
        }
        Task::Candidates => {
            let (ready, rest) = lint::candidates(st, root)?;
            let failed = !ready.is_empty();
            join(ready, rest, failed)
        }
        Task::Compression => {
            let (over, total) = lint::compression(st, root)?;
            let failed = !over.is_empty();
            join(over, vec![total], failed)
        }
        Task::Similar => all(lint::similar_pages(st, root)?),
        Task::Orphans => all(lint::orphans(st, root)?),
        Task::Cold(days) => all(lint::cold(st, root, today, *days)?),
        Task::NewerSources => all(lint::newer_sources(st, root)?),
        Task::Superseded => {
            let (history, missing) = lint::superseded(st, root)?;
            let failed = !missing.is_empty();
            join(history, missing, failed)
        }
        Task::WeakNorms => all(lint::weak_norms(st, root)?),
        Task::Overdue => all(lint::overdue(st, root, today)?),
        Task::NormEffect(file) => {
            let text = input(st, env, file)?;
            let (report, problems) = lint::norm_effect(st, root, &text, file)?;
            let failed = !problems.is_empty();
            Report {
                lines: if failed { problems } else { report },
                failed,
            }
        }
        Task::CoTrigger => all(lint::co_trigger(st, root, args.max_bytes.unwrap_or(8000))?),
        Task::AddRaw => register(st, root, None, today)?,
        Task::CollectRuns(runs) => register(st, root, Some(runs), today)?,
        Task::Uncited => all(lint::uncited(st, root)?
            .into_iter()
            .map(|name| format!("{name}: 이 원본을 근거로 삼은 페이지가 없습니다"))
            .collect()),
    })
}

/// 새 원본을 등록하고, 등록하지 않은 것을 이유와 함께 알린다.
fn register(st: &mut dyn Store, root: &Path, runs: Option<&str>, today: Date) -> R<Report> {
    let mut new = lint::add_raw(st, root)?;
    if let Some(runs) = runs {
        new.extend(lint::collect_runs(st, root, runs, &today.to_string())?);
    }
    let mut lines: Vec<String> = new.iter().map(|name| format!("등록: {name}")).collect();
    let mut refused: Vec<String> = lint::unregistered(st, root)?
        .1
        .iter()
        .map(|n| misnamed(n))
        .collect();
    refused.extend(lint::raw_leaks(st, root)?);
    if let Some(runs) = runs {
        refused.extend(lint::run_leaks(st, root, runs)?);
    }
    let failed = !refused.is_empty();
    lines.extend(refused);
    Ok(Report { lines, failed })
}

pub fn cli(argv: &[String], st: &mut dyn Store, env: &mut Env) -> (String, String, u8) {
    let args = match args::parse(argv) {
        Ok(args) => args,
        Err(Stop::Help) => return (HELP.to_string(), String::new(), 0),
        Err(Stop::Error(message)) => {
            let usage = HELP.split("\n\n").next().unwrap_or_default();
            return (
                String::new(),
                format!("{usage}\nlint.py: error: {message}\n"),
                2,
            );
        }
    };
    match run(st, env, &args) {
        Ok(report) => {
            let out = report
                .lines
                .iter()
                .map(|line| format!("{line}\n"))
                .collect();
            (out, String::new(), u8::from(report.failed))
        }
        // 파이썬은 트레이스백을 적고 1로 끝난다
        Err(Fatal(message)) => (String::new(), format!("오류: {message}\n"), 1),
    }
}
