//! `replay run`과 `replay compare`. Go `cmd/factory/replay.go`, `replaycompare.go`.
//!
//! 사례를 새 프로젝트 폴더에서 다시 돌려 결과를 CSV에 덧붙인다. 실제 일감 창구, 결과물 창구, 알림, 문맥 폴더의
//! 실행 기록에는 닿지 않는다. 운영 저널의 경로를 받는 인자도 없다.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use gocompat::flags::{self, Def};
use gocompat::gofmt::quote;
use journal::Reader;
use serde::Deserialize;

use super::{
    extract, print, run_project, switch, value, Command, Ended, Failure, Opening, Project, Quiet,
    VERSION,
};
use crate::io::heartbeat::Heartbeats;
use crate::io::host;
use crate::io::replay::{self as files, Place, ResultsFile};
use crate::io::workspace;
use crate::judge::outgoing::Masker;
use crate::judge::prompt::{InstructionOptions, RejectedKey};
use crate::judge::replay::{self, Case, Cell, FileSha, Results, BASE_BRANCH, DEV, TASK_ID, TEST};
use crate::roles::{Cancel, Phase};

/// `replay compare`에서 후보가 기준보다 나쁘고 그 차이가 유의할 때의 종료 코드다.
const EXIT_WORSE: u8 = 3;

const RUN: &[Def] = &[
    value("cases"),
    value("label"),
    value("out"),
    value("work"),
    value("split"),
    value("only"),
    switch("control"),
    value("n"),
];
const RUN_USAGE: &str = "쓰는 법: factory -c <견줄 설정> replay run -label <이름> [-cases 폴더] [-n 횟수] [-split dev|test] [-only 이름,이름] [-control] [-out 결과 CSV] [-work 작업 폴더]";

const COMPARE: &[Def] = &[value("a"), value("b"), value("split"), value("alpha")];
const COMPARE_USAGE: &str = "쓰는 법: factory replay compare -a <기준> -b <후보> [-split dev|test] [-alpha 0.05] <결과 CSV>";

/// test 사례를 끝내지 못했을 때의 오류다. 사례 이름과 원래 오류를 담지 않는다.
const TEST_FAILED: &str = "test 사례를 끝내지 못했습니다. dev로 옮겨 확인합니다";
const TEST_LIMIT: &str =
    "test 사례를 끝내지 못했습니다(사용량 한도). 같은 명령을 다시 부르면 이어 갑니다";
const LIMIT: &str =
    "사용량 한도 등으로 실행이 끝나지 않았습니다. 같은 명령을 다시 부르면 이 칸부터 이어 갑니다";

/// `replay` 뒤의 인자로 명령을 가른다. `config`는 견줄 설정(`-c`)이다.
pub(super) fn command(
    cx: &Cancel,
    config: &Path,
    args: &[String],
    out: &mut dyn Write,
    masker: &Masker,
) -> Result<(), Failure> {
    let fail = |why: &str| Failure::Error(masker.text(why));
    match args.first().map(String::as_str) {
        None => Err(fail(
            "replay에는 run, compare, extract 중 하나가 필요합니다",
        )),
        Some("run") => {
            let options = RunOptions::read(config, &args[1..]).map_err(|e| fail(&e))?;
            run(cx, &options, out, masker)
        }
        Some("compare") => compare(&args[1..], out, masker),
        Some("extract") => extract::command(cx, config, &args[1..], out, masker),
        Some(name) => {
            let name = quote(name);
            Err(fail(&format!(
                "replay {name}를 모릅니다 (run, compare, extract)"
            )))
        }
    }
}

// --- compare ---

fn compare(args: &[String], out: &mut dyn Write, masker: &Masker) -> Result<(), Failure> {
    let fail = |why: &str| Failure::Error(masker.text(why));
    let given = flags::parse(args, COMPARE, "", &mut Quiet).map_err(|e| fail(&e.text()))?;
    let alpha = match given.string("alpha") {
        "" if !given.is_set("alpha") => 0.05,
        text => text.parse::<f64>().map_err(|_| {
            let text = quote(text);
            fail(&format!(
                "invalid value {text} for flag -alpha: parse error"
            ))
        })?,
    };
    let split = or(&given, "split", DEV);
    let (a, b) = (given.string("a"), given.string("b"));
    if a.is_empty() || b.is_empty() || given.narg() != 1 || ![DEV, TEST].contains(&split) {
        return Err(fail(COMPARE_USAGE));
    }
    let path = Path::new(given.arg(0));
    let read = || {
        let raw = files::read_named_results(path).map_err(|e| e.to_string())?;
        replay::compare(&replay::read_results(&raw)?, a, b, split, alpha)
    };
    let compared = read().map_err(|e| fail(&e))?;
    for line in &compared.lines {
        print(out, line, masker)?;
    }
    if compared.worse {
        return Err(Failure::Outcome {
            code: EXIT_WORSE,
            outcome: "후보가 기준보다 나쁨",
        });
    }
    Ok(())
}

fn or<'a>(given: &'a flags::Flags, name: &str, default: &'a str) -> &'a str {
    if given.is_set(name) {
        given.string(name)
    } else {
        default
    }
}

// --- run ---

struct RunOptions {
    cases: PathBuf,
    config: PathBuf,
    label: String,
    out: PathBuf,
    work: PathBuf,
    split: String,
    only: String,
    n: i64,
    control: bool,
}

impl RunOptions {
    fn read(config: &Path, args: &[String]) -> Result<RunOptions, String> {
        let given = flags::parse(args, RUN, "", &mut Quiet).map_err(|_| RUN_USAGE)?;
        let n = or(&given, "n", "3").parse::<i64>();
        let n = n.map_err(|_| RUN_USAGE)?;
        if given.narg() != 0 {
            return Err(RUN_USAGE.into());
        }
        let label = given.string("label");
        if label.is_empty() || label.contains('/') || label.starts_with('.') || n < 1 {
            return Err(
                "-label은 폴더 이름으로 쓸 수 있는 글자여야 하고 -n은 1 이상이어야 합니다".into(),
            );
        }
        let split = or(&given, "split", DEV);
        if ![DEV, TEST].contains(&split) {
            return Err(format!("-split은 {DEV}나 {TEST}입니다"));
        }
        let only = given.string("only");
        if split == TEST && !only.is_empty() {
            return Err("-only는 -split test와 함께 쓰지 않습니다".into());
        }
        let absolute = |path: &str| host::absolute(Path::new(path)).map_err(|e| e.to_string());
        Ok(RunOptions {
            cases: absolute(or(&given, "cases", "cases"))?,
            config: host::absolute(config).map_err(|e| e.to_string())?,
            label: label.into(),
            out: absolute(or(&given, "out", "results.csv"))?,
            work: absolute(or(&given, "work", ".replay"))?,
            split: split.into(),
            only: only.into(),
            n,
            control: given.boolean("control"),
        })
    }

    fn test(&self) -> bool {
        self.split == TEST
    }
}

/// 돌릴 사례 하나다.
struct Plan<'a> {
    case: &'a Case,
    /// 결과와 작업 폴더에 쓰는 이름. test 사례면 폴더 이름이 아니다
    name: String,
    sha: String,
    task: Vec<u8>,
}

fn run(cx: &Cancel, o: &RunOptions, out: &mut dyn Write, masker: &Masker) -> Result<(), Failure> {
    let fail = |why: &str| Failure::Error(masker.text(why));
    let cases = load_cases(&o.cases, out, masker)?;
    let (cases, notices) = replay::drop_drafts(cases, &o.split);
    for line in &notices {
        print(out, line, masker)?;
    }
    let picked = replay::select(&cases, &o.split, &o.only).map_err(|e| fail(&e))?;
    let project = Project::read(&o.config, &Opening::default()).map_err(|e| fail(&e))?;
    // 여기부터의 글은 설정에 적힌 비밀값까지 가린다
    let rejected = project.rejected();
    let rejected = rejected.map_err(|e| Failure::Error(project.masker.text(&e)))?;
    if project.config.reviewer.rejected_keys && rejected.is_empty() {
        let notice = "알림: reviewer.rejected_keys를 켰지만 이 프로젝트의 저널에 기각한 지문이 없어 리뷰 지시가 끈 때와 같습니다";
        print(out, notice, &project.masker)?;
    }
    let replayed = Replay {
        cx,
        o,
        project,
        rejected,
    };
    let ended = replayed.run(&cases, &picked, out);
    ended.map_err(|e| e.masked(&replayed.project.masker))
}

/// `dir` 아래 모든 사례의 `case.yaml`을 읽고 검사한다. `task.md`와 `holdout/`은 열지 않는다.
fn load_cases(dir: &Path, out: &mut dyn Write, masker: &Masker) -> Result<Vec<Case>, Failure> {
    let fail = |why: &str| Failure::Error(masker.text(why));
    let mut cases = Vec::new();
    for name in files::case_dirs(dir).map_err(|e| fail(&e.to_string()))? {
        let raw = files::read_case(&dir.join(&name)).map_err(|e| fail(&e.to_string()))?;
        let read = match name.to_str() {
            Some(name) => replay::read_case(name, &raw),
            // 바꾼 이름으로는 그 폴더를 다시 열지 못한다
            None => return Err(fail("사례 하나의 폴더 이름이 UTF-8이 아닙니다")),
        };
        if let Some(notice) = &read.notice {
            print(out, notice, masker)?;
        }
        cases.push(read.case.map_err(|e| fail(&e))?);
    }
    if cases.is_empty() {
        let dir = dir.display();
        return Err(fail(&format!("{dir} 아래에 사례 폴더가 없습니다")));
    }
    Ok(cases)
}

/// 재생 한 벌이다. `project`는 견줄 설정이고 이것으로 일감을 돌리지는 않는다.
struct Replay<'a> {
    cx: &'a Cancel,
    o: &'a RunOptions,
    project: Project,
    /// 견줄 설정의 저널에서 한 번 읽은 기각한 지문. 재생 저널은 비어 있어 칸마다 이것을 준다
    rejected: Vec<RejectedKey>,
}

/// 끝난 칸 하나의 결과다.
struct Finished {
    success: bool,
    outcome: String,
    cause: String,
    holdout: &'static str,
    attempts: i64,
    cost_micros: i64,
    seconds: u64,
}

/// 칸을 끝내지 못한 까닭이다.
enum Unfinished {
    /// 사용량 한도 등으로 실행이 열린 채 남았다. 다시 부르면 이 칸부터 이어 간다
    Limit(String),
    Error(String),
}

impl From<String> for Unfinished {
    fn from(why: String) -> Unfinished {
        Unfinished::Error(why)
    }
}

impl Replay<'_> {
    fn run(&self, cases: &[Case], picked: &[&Case], out: &mut dyn Write) -> Result<(), Ended> {
        let (o, test) = (self.o, self.o.test());
        let identity = self.identity()?;
        if test {
            self.refuse_readable_cases(cases)?;
        }
        let mut done = self.done(&identity)?;
        let mut plans = Vec::new();
        for &case in picked {
            let (task, sha) = self.open(case).map_err(|e| match test {
                true => TEST_FAILED.into(),
                false => format!("{}: {e}", case.name),
            })?;
            let name = if test {
                replay::hidden_name(&sha)
            } else {
                case.name.clone()
            };
            plans.push(Plan {
                case,
                name,
                sha,
                task,
            });
        }
        if test {
            self.require_dev(cases, &done)?;
        }
        let file = ResultsFile::open(&o.out, &replay::header());
        let mut file = file.map_err(|e| e.to_string())?;
        let max_attempts = match self.project.config.limits.max_attempts {
            0 => 3,
            max => max,
        };
        let total = plans.len() as i64 * o.n;
        let mut finished = 0;
        for p in &plans {
            for i in 1..=o.n {
                self.go_on()?;
                let cell = Cell::new(&p.name, &p.sha, i);
                finished += 1;
                let at = if test {
                    format!("test {finished}/{total}")
                } else {
                    format!("{} {} {i}/{}:", o.label, p.name, o.n)
                };
                if done.contains(&cell) {
                    self.say(out, &format!("{at} 건너뜀"))?;
                    continue;
                }
                let result = self.once(p, i);
                self.go_on()?;
                let r = result.map_err(|e| match e {
                    Unfinished::Limit(_) if test => TEST_LIMIT.to_string(),
                    Unfinished::Error(_) if test => TEST_FAILED.to_string(),
                    Unfinished::Limit(e) | Unfinished::Error(e) => {
                        format!("{} {i}회: {e}", p.name)
                    }
                })?;
                let success = if r.success { "1" } else { "0" };
                let row = [
                    &o.label,
                    &p.name,
                    &cell.repeat,
                    success,
                    &r.outcome,
                    &r.cause,
                    r.holdout,
                    &r.attempts.to_string(),
                    &r.cost_micros.to_string(),
                    &r.seconds.to_string(),
                    &identity,
                    &p.sha,
                    &p.case.expect,
                    &p.case.split,
                    &max_attempts.to_string(),
                    VERSION,
                ];
                let row = row.map(String::from);
                file.append(&row).map_err(|e| e.to_string())?;
                done.insert(cell);
                let line = if test {
                    format!("{at} 끝남")
                } else {
                    format!("{at} {}", row[3..10].join(" "))
                };
                self.say(out, &line)?;
            }
        }
        Ok(())
    }

    fn say(&self, out: &mut dyn Write, line: &str) -> Result<(), Failure> {
        print(out, line, &self.project.masker)
    }

    fn go_on(&self) -> Result<(), String> {
        self.cx.reason().map_or(Ok(()), |why| Err(why.to_string()))
    }

    /// 견줄 설정의 문맥 폴더다.
    fn memory(&self) -> Option<PathBuf> {
        let dir = self.project.config.memory.dir.as_str();
        (!dir.is_empty()).then(|| self.project.path(dir, ""))
    }

    fn identity(&self) -> Result<String, String> {
        let c = &self.project.config;
        let text = host::read_config(&self.o.config).map_err(|e| e.to_string())?;
        let options = InstructionOptions {
            spec_check: !c.spec_check.command.is_empty(),
            control: self.o.control,
            ask_questions: c.agent.ask_questions,
            review: !c.reviewer.command.is_empty(),
            review_criteria: c.reviewer.criteria,
            second_review: !c.second_reviewer.command.is_empty(),
        };
        let memory = match self.memory() {
            Some(dir) if !self.o.control => files::pages(&dir).map_err(|e| e.to_string())?,
            _ => Vec::new(),
        };
        let memory: Vec<FileSha> = memory
            .into_iter()
            .map(|(name, raw)| FileSha::of(name.into_encoded_bytes(), &raw))
            .collect();
        replay::identity(&text, options, &memory, &self.rejected)
    }

    /// 사례의 일감 글과 해시다.
    fn open(&self, case: &Case) -> Result<(Vec<u8>, String), String> {
        let dir = self.o.cases.join(&case.name);
        let raw = files::read_task(&dir).map_err(|e| e.to_string())?;
        let task = replay::ready_task(&raw)?;
        let holdout = files::holdout_files(&dir).map_err(|e| e.to_string())?;
        let holdout: Vec<FileSha> = holdout
            .into_iter()
            .map(|(path, raw)| FileSha::of(path.into_os_string().into_encoded_bytes(), &raw))
            .collect();
        let sha = replay::case_sha(case, &task, &holdout);
        Ok((task, sha))
    }

    /// 사례 폴더가 에이전트가 읽는 곳(문맥 폴더, 로컬 경로인 대상 레포) 안이면 오류다.
    fn refuse_readable_cases(&self, cases: &[Case]) -> Result<(), String> {
        let memory = self.memory().map(|dir| dir.to_string_lossy().into_owned());
        let url = self.project.config.repo.url.as_str();
        let repos = std::iter::once(url).chain(cases.iter().map(|c| c.repo.as_str()));
        let places = replay::readable(memory.as_deref(), repos);
        let dir = &self.o.cases;
        match files::inside(dir, &places).map_err(|e| e.to_string())? {
            None => Ok(()),
            Some(place) => Err(format!(
                "test 사례가 있는 {}가 에이전트가 읽는 {place} 안에 있어 돌리지 않습니다",
                dir.display()
            )),
        }
    }

    /// 결과 파일에서 이 정체로 끝난 칸이다.
    fn done(&self, identity: &str) -> Result<BTreeSet<Cell>, String> {
        let path = &self.o.out;
        let raw = files::read_results(path).map_err(|e| e.to_string())?;
        let results = raw.map_or(Ok(Results::default()), |raw| replay::read_results(&raw))?;
        replay::done(&path.to_string_lossy(), results, &self.o.label, identity)
    }

    /// 모든 dev 사례의 1..n회가 끝났는지 본다. 끝나기 전에는 test를 돌리지 않는다.
    fn require_dev(&self, cases: &[Case], done: &BTreeSet<Cell>) -> Result<(), String> {
        let n = self.o.n;
        let mut missing = 0;
        for case in cases.iter().filter(|c| c.split == DEV) {
            let opened = self.open(case);
            let (_, sha) = opened.map_err(|e| format!("{}: {e}", case.name))?;
            let cells = (1..=n).map(|i| Cell::new(&case.name, &sha, i));
            missing += cells.filter(|cell| !done.contains(cell)).count();
        }
        if missing == 0 {
            return Ok(());
        }
        Err(format!("dev 사례의 칸 {missing}개가 비어 있습니다. 같은 설정과 -out으로 -split dev -n {n}를 먼저 끝냅니다"))
    }

    /// 사례 하나를 한 번 돌린다.
    /// test 사례의 작업 폴더에는 일감 글, holdout, 로그가 있으므로 칸이 어떻게 끝나든 남기지 않는다.
    fn once(&self, p: &Plan, i: i64) -> Result<Finished, Unfinished> {
        let folder = self.o.work.join(&self.o.label).join(&p.name);
        let result = self.once_in(p, &folder.join(i.to_string()));
        if !self.o.test() {
            return result;
        }
        let removed = files::remove(&folder).map_err(|e| e.to_string().into());
        result.and_then(|r| removed.map(|()| r))
    }

    fn once_in(&self, p: &Plan, dir: &Path) -> Result<Finished, Unfinished> {
        let text = |e: crate::roles::RoleError| e.to_string();
        let (o, case) = (self.o, p.case);
        let place = Place::prepare(self.cx, dir, &case.repo, BASE_BRANCH, &case.base_sha);
        let place = place.map_err(text)?;
        place.write_task(TASK_ID, &p.task).map_err(text)?;
        self.write_config(&place)?;

        let mut printed = Tee {
            kept: Vec::new(),
            log: place.log("factory.log").map_err(text)?,
        };
        let how = Opening {
            head: format!("{} {}: ", o.label, p.name),
            control: o.control,
            quiet: o.test(),
            rejected: Some(self.rejected.clone()),
            ..Opening::default()
        };
        let command = Command::Run {
            json: true,
            exit_code: false,
            id: TASK_ID.into(),
        };
        let started = Instant::now();
        // 일감이 올라가지 않아도 저널에 결과가 남으므로 오류는 저널을 읽은 뒤에 판단한다
        let masker = &self.project.masker;
        let ran = run_project(
            self.cx,
            &place.config(),
            &command,
            &mut printed,
            &how,
            masker,
            &Heartbeats::default(),
        );
        let seconds = started.elapsed().as_secs();
        self.go_on()?;
        let ran = ran.map_or_else(|e| e.to_string(), |()| "<nil>".into());

        let last = Reader::open(&place.journal()).and_then(|journal| journal.last_run());
        let last = last.map_err(|e| format!("저널을 읽지 못했습니다 (run: {ran}): {e}"))?;
        let mut r = Finished {
            success: false,
            outcome: String::new(),
            cause: String::new(),
            holdout: "none",
            attempts: 0,
            cost_micros: 0,
            seconds,
        };
        let mut pushed = String::new();
        match last {
            Some(last) => {
                (r.outcome, r.cause, pushed) = (last.outcome, last.cause, last.pushed_sha);
                (r.attempts, r.cost_micros) = (last.attempts, last.cost_micros);
            }
            // 관문에서 걸러진 일감(skipped)은 저널에 실행이 열리지 않는다
            None => {
                let printed = String::from_utf8_lossy(&printed.kept);
                if !said_skipped(&printed) {
                    let why = format!("저널에 실행이 없습니다 (run: {ran}, 출력: {printed})");
                    return Err(why.into());
                }
                r.outcome = "skipped".into();
            }
        }
        if matches!(r.outcome.as_str(), "" | "interrupted") {
            return Err(Unfinished::Limit(format!("{LIMIT} (run: {ran})")));
        }
        if r.outcome == replay::PUBLISHED && !case.holdout.is_empty() {
            r.holdout = self.holdout(p, &place, &pushed)?;
        }
        r.success = replay::succeeded(&case.expect, &r.outcome, &r.cause, r.holdout);
        Ok(r)
    }

    /// 견줄 설정에서 일감 창구, 결과물 창구, 대상 레포, 알림을 재생용으로 바꿔 프로젝트 폴더에 쓴다.
    fn write_config(&self, place: &Place) -> Result<(), String> {
        let text = host::read_config(&self.o.config).map_err(|e| e.to_string())?;
        if let Some(dir) = self.memory() {
            let pages = files::pages(&dir).map_err(|e| e.to_string())?;
            place.copy_pages(&pages).map_err(|e| e.to_string())?;
        }
        let (origin, memory) = (place.origin(), place.memory());
        let config = replay::project_config(
            replay::config_map(&text)?,
            &origin.to_string_lossy(),
            &memory.to_string_lossy(),
        );
        place.write_config(&config).map_err(|e| e.to_string())
    }

    /// 올라간 커밋에 사례의 `holdout/` 파일을 얹고 명령을 돌린다.
    /// 팩토리의 검증을 통과했지만 여기서 실패한 실행이 거짓 성공이다. 명령을 실행조차 못 한 것(이미지 없음 등)은 실패가 아니라 오류다.
    fn holdout(&self, p: &Plan, place: &Place, sha: &str) -> Result<&'static str, String> {
        if sha.is_empty() {
            return Err("저널에 pushed_sha가 없어 올라간 커밋을 꺼낼 수 없습니다".into());
        }
        let project = Project::read(&place.config(), &Opening::default())?;
        let runner = project.plain_runner(&project.state_dir());
        let tree = place.holdout_tree(self.cx, sha, &self.o.cases.join(&p.case.name));
        let tree = tree.map_err(|e| e.to_string())?;
        let mut log = place.log("holdout.log").map_err(|e| e.to_string())?;
        let mut say = |line: &str| {
            let line = project.masker.text(line);
            writeln!(log, "{}", line.as_str()).map_err(|e| format!("holdout.log에 쓰지 못함: {e}"))
        };
        // 올라간 커밋은 에이전트가 쓴 코드다. 검증 명령과 같은 실행기, 같은 단계로 돌린다
        for command in &p.case.holdout {
            let phase = Phase::Verify;
            let ran = workspace::run_command(runner.as_ref(), self.cx, &tree, phase, command);
            self.go_on()?;
            let output = ran.as_ref().map_or_else(|e| e.output(), |ran| &ran.output);
            say(&format!("$ {command}\n{output}"))?;
            let ran =
                ran.map_err(|e| format!("holdout 명령을 실행하지 못했습니다: {command}: {e}"))?;
            if ran.code != 0 {
                say(&format!("실패: {command}: 종료 코드 {}", ran.code))?;
                return Ok("fail");
            }
        }
        Ok("pass")
    }
}

/// `run -json`이 찍은 결과가 skipped인지다.
fn said_skipped(printed: &str) -> bool {
    #[derive(Deserialize)]
    struct Said {
        outcome: String,
    }
    serde_json::from_str::<Said>(printed).is_ok_and(|said| said.outcome == "skipped")
}

/// 받은 글을 들고 있으면서 로그 파일에도 쓴다.
struct Tee<W> {
    kept: Vec<u8>,
    log: W,
}

impl<W: Write> Write for Tee<W> {
    fn write(&mut self, raw: &[u8]) -> io::Result<usize> {
        self.log.write_all(raw)?;
        self.kept.extend_from_slice(raw);
        Ok(raw.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.log.flush()
    }
}
