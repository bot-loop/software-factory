//! 명령줄과 역할 채우기. Go `cmd/factory`.
//!
//! 환경변수와 표준 출력을 읽고 쓰는 곳은 여기이고, 파일은 `io`로만 만진다.
//! 표준 출력과 표준 오류로 나가는 글은 모두 가림을 거친다.

mod digest;
mod doctor;
mod extract;
mod findings;
mod init;
mod replay;
mod status;

use std::fmt;
use std::io::{self, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use gocompat::flags::{self, Def, Diag};
use gocompat::gofmt::quote;
use jiff::tz::TimeZone;
use jiff::Zoned;
use journal::JournalError;
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::config::{
    self, Checked, Env, ProjectConfig, AGENT_AUTH_ENVS, JIRA_EMAIL_ENV, JIRA_TOKEN_ENV,
    OAUTH_TOKEN_ENV, ROUTE_ENVS, TOKEN_ENV,
};
use crate::core::Outcome;
use crate::io::agent::AgentCommand;
use crate::io::heartbeat::Heartbeats;
use crate::io::host::{self, LockError, StateLock};
use crate::io::runner::{Docker, Host};
use crate::io::state::{BaselineFile, PromptDir, StateFile};
use crate::io::workspace::RepoRef;
use crate::io::{github, jira, localmd, notify};
use crate::judge::outgoing::{Masked, Masker, Secrets};
use crate::judge::plan::parse_since;
use crate::judge::prompt::RejectedKey;
use crate::pipeline::{self, Cycle, Deps, Log, Recorder, RunResult, TIMEOUT_VERIFY};
use crate::roles::{Agent, Cancel, Notifier, Phase, Publisher, Runner, Stop, Tracker};

/// 빌드한 커밋. `rs-<커밋>`이고 작업 트리가 더러웠으면 `-dirty`가 붙는다.
const VERSION: &str = env!("FACTORY_VERSION");

const USAGE: &str =
    "사용법: factory [-c factory.yaml | -C 프로젝트들의 폴더 [-j 함께 돌릴 수]] <명령>
  init <레포 주소> [폴더]   레포를 살펴보고 프로젝트 설정과 대상 레포 설정의 초안을 만든다 (-c, -C와 무관)
  list        준비된 일감 목록 (읽기만)
  run [-json] [-exit-code] <ID>   일감 하나 처리. -json이면 결과를 JSON 한 줄로, -exit-code면 결과마다 다른 종료 코드로
  poll        멈춘 실행을 이어 가고, 검토에서 나온 수정 요청을 반영하고, 검토를 오래 기다린 일감을 알리고, 준비된 일감을 우선순위 순으로 처리
  scout       대상 레포가 정한 점검을 돌리고 실패한 점검을 draft 일감으로 만든다
  clean       결말이 난(검토 요청이 병합되거나 닫힌) 일감의 작업 폴더를 지운다
  status      지금 사람 차례인 일감(멈춘 것), 검토를 기다리는 것, 도는 중인 것. 일감마다 가장 나중 실행만 본다 (읽기만)
  stats [-since 7d|4w|2026-12-01]   실행 집계. -since를 주면 그 뒤에 시작한 실행만 (읽기만)
  digest -since 7d|4w|2026-12-01    -C와 함께. 프로젝트마다 그 뒤에 올라간 것, 사람에게 넘어간 것, 검토 대기, 병합, 병합 없이 닫힌 것을 메시지 하나로 모아 -C 폴더의 digest.yaml에 적힌 곳으로 보낸다
  journal adopt    Go factory가 쓰던 저널을 넘겨받는다. 그 뒤로 Go는 그 프로젝트를 건너뛴다 (-c로만)
  journal release  넘겨받은 저널을 Go factory에 돌려준다 (-c로만)
  findings [-key 지문]   리뷰 지적의 지문마다 나온 실행과 일감의 수, 사람의 판정. -key면 그 지문의 지적과 판정을 모두 (읽기만)
  findings judge -verdict confirmed|needs_check|rejected [-reason 글] <지문>   지문에 판정을 적는다. rejected는 사유가 있어야 한다 (-c로만)
  findings rate [-base 기준 폴더] <재생 작업 폴더>   재생 한 벌(<작업>/<이름표>)에서 기각한 지문이 다시 나온 비율과 확인한 지문이 다시 나온 비율 (-c로만, 읽기만)
  replay run -label <이름> [-cases 폴더] [-n 횟수] [-split dev|test] [-only 이름,이름] [-control] [-out CSV] [-work 폴더]   고정해 둔 일감(사례)을 -c의 설정으로 다시 돌려 결과를 CSV에 덧붙인다. 끝난 칸은 건너뛴다 (실제 일감 창구에는 닿지 않는다)
  replay compare -a <기준> -b <후보> [-split dev|test] [-alpha 유의 수준] <결과 CSV>      두 설정(이름표나 정체의 앞부분)의 성공 수, 거짓 성공, 시도 수, 비용, Fisher 정확 검정. 후보가 유의하게 나쁘면 3으로 끝난다
  replay extract [-out 폴더] [-since 7d|4w|2026-12-01]   사람이 수정을 요청했거나 병합 없이 닫은 팩토리 PR을 사례 초안으로 꺼낸다 (저널, PR, 일감은 읽기만)
  doctor      일감을 돌리기 전에 갖춰야 할 것(docker, 이미지, 환경변수, 대상 레포, 일감 창구, 에이전트 명령, 작업 폴더 쓰기, 대상 레포의 준비·검증·점검 명령이 부르는 도구)을 확인 (읽기만)
  version          빌드한 커밋 (-c, -C와 무관)

-since의 7d는 지금에서 7일 전의 이 시각, 4w는 28일 전이 든 주의 월요일 0시(온 주 넷과 이번 주), 0w는 이번 주 월요일 0시다.

-C를 주면 그 폴더 바로 아래의 폴더 중 factory.yaml이 있는 것마다 같은 명령을 돌린다.
-j를 주면 그만큼의 프로젝트를 함께 돌린다. 결과는 모두 끝난 뒤 폴더 이름 순으로 찍고, 진행 로그에는 프로젝트 이름이 붙는다.";

const GLOBAL: &[Def] = &[value("c"), value("C"), value("j")];
const RUN: &[Def] = &[switch("json"), switch("exit-code")];
const SINCE: &[Def] = &[value("since")];

/// 값을 받는 옵션이다.
const fn value(name: &'static str) -> Def {
    Def {
        name,
        is_bool: false,
    }
}

/// 켜고 끄는 옵션이다.
const fn switch(name: &'static str) -> Def {
    Def {
        name,
        is_bool: true,
    }
}

/// `claude auth status`와 `codex login status` 하나의 상한이다.
const AUTH_TIMEOUT: Duration = Duration::from_secs(30);
/// `claude auth status`의 `authMethod` 가운데 구독인 값이다: `/login` 로그인, `claude setup-token` 토큰.
const SUBSCRIPTION_METHODS: &[&str] = &["claude.ai", "oauth_token"];
/// ChatGPT로 로그인했을 때 `codex login status`가 내는 줄이다.
const CODEX_CHATGPT: &str = "Logged in using ChatGPT";

/// 구독 로그인을 물을 수 있는 명령 한 종류다.
struct Login {
    /// 프로그램 이름
    program: &'static str,
    /// `doctor`에 보일 이름
    title: &'static str,
    check: fn(&Cancel, &dyn Runner, &Path, &str) -> Result<(), String>,
}

const LOGINS: [Login; 2] = [
    Login {
        program: "claude",
        title: "Claude 구독 로그인",
        check: claude_login,
    },
    Login {
        program: "codex",
        title: "ChatGPT 로그인",
        check: codex_login,
    },
];

/// 명령을 끝낸 까닭이다. 글은 가린 것이다.
#[derive(Debug)]
enum Failure {
    Error(Masked),
    /// `run -exit-code`에서 올라가지 않은 결과, `replay compare`의 나쁜 후보. 결과는 이미 찍었다
    Outcome {
        code: u8,
        outcome: &'static str,
    },
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Failure::Error(why) => f.write_str(why.as_str()),
            Failure::Outcome { code, outcome } => {
                write!(f, "결과 {} (종료 코드 {code})", quote(outcome))
            }
        }
    }
}

/// 프로세스의 처음과 끝. 종료 코드는 0, 1, `replay compare`의 3, `run -exit-code`의 10~17이다.
pub fn main() -> ExitCode {
    // 패닉 글에는 다루던 값이 섞일 수 있어 자리만 적는다
    panic::set_hook(Box::new(|info| {
        let at = info
            .location()
            .map_or("모르는 자리".into(), |l| l.to_string());
        say_err(&format!("패닉: {at}"));
    }));
    let ended = panic::catch_unwind(run_command);
    match ended.unwrap_or_else(|_| Err(panicked())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Outcome { code, .. }) => ExitCode::from(code),
        Err(why) => {
            say_err(&format!("오류: {why}"));
            ExitCode::FAILURE
        }
    }
}

fn panicked() -> Failure {
    Failure::Error(Masked::literal(
        "프로그램 안의 결함으로 멈췄습니다 (자리는 위의 패닉 줄)",
    ))
}

/// 표준 오류에 한 줄 쓴다. 표준 오류에 쓰지 못한 것은 알릴 곳이 없어 버린다.
fn say_err(line: &str) {
    let _ = writeln!(io::stderr(), "{line}"); // 위의 까닭으로 버린다
}

fn run_command() -> Result<(), Failure> {
    // 프로젝트를 읽기 전의 글도 가린다. 값을 읽지 못하는 환경변수가 있으면 가리지 못하므로 시작하지 않는다
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|a| a == "version") {
        return print(
            &mut io::stdout(),
            VERSION,
            &Masker::new(&Secrets::default()),
        );
    }
    let masker = base_masker()?;
    let fail = |why: &str| Failure::Error(masker.text(why));
    let args = args.into_iter().map(|a| a.into_string());
    let args: Vec<String> = args
        .collect::<Result<_, _>>()
        .map_err(|_| fail("인자가 UTF-8이 아닙니다"))?;

    let mut diag = Stderr(&masker);
    let parsed = flags::parse(&args, GLOBAL, USAGE, &mut diag).map_err(|e| fail(&e.text()))?;
    let jobs = match parsed.string("j") {
        "" if !parsed.is_set("j") => 1,
        text => text.parse::<i64>().map_err(|_| {
            let why = format!("invalid value {} for flag -j: parse error", quote(text));
            diag.write_line(&why);
            diag.write_line(USAGE);
            fail(&why)
        })?,
    };
    if parsed.args.is_empty() {
        diag.write_line(USAGE);
        return Err(fail("명령이 없습니다"));
    }
    if parsed.arg(0) == "version" {
        return print(&mut io::stdout(), VERSION, &masker);
    }
    let folder = parsed.string("C");
    let config = Path::new(match parsed.string("c") {
        "" if !parsed.is_set("c") => "factory.yaml",
        path => path,
    });
    let cx = Cancel::new();
    let listen = || {
        let heard = host::stop_on_signals(&cx);
        heard.map_err(|e| fail(&format!("신호를 받지 못함: {e}")))
    };
    if parsed.arg(0) == "init" {
        listen()?;
        return init::command(&cx, &parsed.args[1..], &mut io::stdout(), &masker);
    }
    if parsed.arg(0) == "replay" {
        if !folder.is_empty() {
            return Err(fail(
                "replay는 -C와 함께 쓰지 않습니다 (-c로 견줄 설정 하나를 줍니다)",
            ));
        }
        listen()?;
        return replay::command(&cx, config, &parsed.args[1..], &mut io::stdout(), &masker);
    }
    let folder_configs = || {
        let found = host::project_configs(Path::new(folder)).map_err(|e| fail(&e.to_string()))?;
        if found.is_empty() {
            let why = format!("{folder} 아래에 factory.yaml이 든 폴더가 없습니다");
            return Err(fail(&why));
        }
        Ok(found)
    };
    if parsed.arg(0) == "digest" {
        if folder.is_empty() {
            return Err(fail("digest는 -C로 프로젝트들의 폴더를 주어야 합니다 (보낼 곳을 그 폴더의 digest.yaml에서 읽습니다)"));
        }
        let configs = folder_configs()?;
        listen()?;
        let (folder, args) = (Path::new(folder), &parsed.args[1..]);
        return digest::command(&cx, folder, &configs, args, &mut io::stdout(), &masker);
    }
    let command = Command::read(&parsed.args).map_err(|e| {
        if e.usage {
            diag.write_line(USAGE);
        }
        fail(&e.why)
    })?;
    listen()?;
    if folder.is_empty() {
        let how = Opening::default();
        return with_heartbeats(|beats| {
            let mut out = io::stdout();
            run_project(&cx, config, &command, &mut out, &how, &masker, beats)
        });
    }
    if matches!(command, Command::Adopt | Command::Release) {
        return Err(fail(
            "journal은 -C와 함께 쓰지 않습니다 (-c로 프로젝트 하나를 줍니다)",
        ));
    }
    if matches!(command, Command::Judge(_) | Command::Rate(_)) {
        return Err(fail(
            "findings judge와 findings rate는 -C와 함께 쓰지 않습니다 (-c로 프로젝트 하나를 줍니다)",
        ));
    }
    let configs = folder_configs()?;
    with_heartbeats(|beats| run_projects(&cx, &configs, &command, jobs, &masker, beats))
}

/// `f`가 모은 살아 있음 신호를 끝난 뒤 한 번 보낸다. 패닉으로 끝나도 보낸다. 보내지 못한 것은 결과를 바꾸지 않는다.
fn with_heartbeats(f: impl FnOnce(&Heartbeats) -> Result<(), Failure>) -> Result<(), Failure> {
    let beats = Heartbeats::default();
    let ended = panic::catch_unwind(AssertUnwindSafe(|| f(&beats)));
    beats.send(say_err);
    ended.unwrap_or_else(|_| Err(panicked()))
}

fn base_masker() -> Result<Masker, Failure> {
    Ok(Masker::new(&base_env()?.into_iter().collect()))
}

/// 설정과 상관없이 늘 비밀값인 환경변수의 이름과 값이다.
fn base_env() -> Result<Vec<(String, String)>, Failure> {
    let mut secrets = Vec::new();
    for name in redact::base_env_names() {
        // 오류 글에는 이름만 있다
        let value = host::env(name).map_err(|e| Failure::Error(no_secrets().text(&e)))?;
        if !value.is_empty() {
            secrets.push((name.to_string(), value));
        }
    }
    Ok(secrets)
}

fn no_secrets() -> Masker {
    Masker::new(&Secrets::default())
}

/// 옵션 해석기의 글을 가려서 표준 오류에 낸다.
struct Stderr<'a>(&'a Masker);

impl Diag for Stderr<'_> {
    fn write_line(&mut self, text: &str) {
        say_err(self.0.text(text).as_str());
    }

    fn set_json(&mut self, _: bool) {}
}

/// 옵션 오류를 버린다. 그 자리의 오류 글은 부르는 쪽이 따로 정한다.
struct Quiet;

impl Diag for Quiet {
    fn write_line(&mut self, _: &str) {}
    fn set_json(&mut self, _: bool) {}
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Run {
        json: bool,
        exit_code: bool,
        id: String,
    },
    List,
    Poll,
    Scout,
    Clean,
    Status,
    Stats {
        /// 적지 않았으면 빈 글
        since: String,
    },
    Doctor,
    Adopt,
    Release,
    Findings {
        /// 적지 않았으면 빈 글
        key: String,
    },
    Judge(findings::Judgement),
    Rate(findings::RateOptions),
}

/// 명령을 읽지 못한 까닭이다.
struct BadCommand {
    why: String,
    /// 사용법도 보일지
    usage: bool,
}

impl Command {
    fn read(args: &[String]) -> Result<Command, BadCommand> {
        let bad = |why: &str, usage| BadCommand {
            why: why.to_string(),
            usage,
        };
        let rest = &args[1..];
        match args[0].as_str() {
            "run" => match flags::parse(rest, RUN, "", &mut Quiet) {
                Ok(f) if f.narg() == 1 => Ok(Command::Run {
                    json: f.boolean("json"),
                    exit_code: f.boolean("exit-code"),
                    id: f.arg(0).to_string(),
                }),
                _ => Err(bad(
                    "run에는 일감 ID 하나가 필요합니다 (run [-json] [-exit-code] <ID>)",
                    false,
                )),
            },
            // Go처럼 뒤의 인자를 보지 않는다
            "list" => Ok(Command::List),
            "poll" => Ok(Command::Poll),
            "scout" => Ok(Command::Scout),
            "clean" => Ok(Command::Clean),
            "status" => Ok(Command::Status),
            "doctor" => Ok(Command::Doctor),
            "stats" => {
                let since = since_arg("stats", rest).map_err(|e| bad(&e, false))?;
                read_since(&since, &host::now()).map_err(|e| bad(&e, false))?;
                Ok(Command::Stats { since })
            }
            "journal" => match rest {
                [what] if what == "adopt" => Ok(Command::Adopt),
                [what] if what == "release" => Ok(Command::Release),
                _ => Err(bad(
                    "journal 뒤에는 adopt나 release 하나가 필요합니다",
                    false,
                )),
            },
            "findings" => findings::read(rest).map_err(|e| bad(&e, false)),
            name => Err(bad(&format!("명령 {}를 모릅니다", quote(name)), true)),
        }
    }
}

/// `-since`만 받는 명령의 인자에서 그 값을 꺼낸다. 적지 않았으면 빈 글이다.
fn since_arg(command: &str, args: &[String]) -> Result<String, String> {
    match flags::parse(args, SINCE, "", &mut Quiet) {
        Ok(f) if f.narg() == 0 => Ok(f.string("since").to_string()),
        Ok(f) => {
            let arg = quote(f.arg(0));
            Err(format!("{command}에 모르는 인자 {arg}가 있습니다"))
        }
        Err(e) => Err(format!("{command}: {}", e.text())),
    }
}

/// `-since`의 값을 읽는다. 빈 글이면 없음이다.
fn read_since(text: &str, now: &Zoned) -> Result<Option<Zoned>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    let since = parse_since(text, now);
    since.map(Some).ok_or_else(|| {
        let text = quote(text);
        format!("-since {text}를 읽을 수 없습니다 (7d 같은 날수, 4w 같은 주의 수, 2026-12-01 같은 날짜)")
    })
}

/// 폴더의 프로젝트마다 같은 명령을 돌린다. 프로젝트마다 상태 폴더와 잠금이 따로라 함께 돌려도 서로 닿지 않는다.
/// 하나씩 돌릴 때는 결과를 바로 찍고, 함께 돌릴 때는 모았다가 이름순으로 찍는다.
fn run_projects(
    cx: &Cancel,
    configs: &[PathBuf],
    command: &Command,
    jobs: i64,
    masker: &Masker,
    beats: &Heartbeats,
) -> Result<(), Failure> {
    let one = |path: &Path, out: &mut dyn Write| {
        if cx.reason().is_some() {
            return Err(Failure::Error(masker.text(&Stop::Signal.to_string())));
        }
        let name = project_name(path);
        let how = Opening {
            head: format!("{name}: "),
            folder: Some(name),
            ..Opening::default()
        };
        let run = || run_project(cx, path, command, out, &how, masker, beats);
        // 한 프로젝트의 결함이 다른 프로젝트를 멈추지 않게 한다
        panic::catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| Err(panicked()))
    };
    let mut failed = Vec::new();
    let mut ended = |path: &Path, result: Result<(), Failure>| {
        if let Err(why) = result {
            let name = project_name(path);
            say_err(masker.text(&format!("{name} 오류: {why}")).as_str());
            failed.push(masker.text(&format!("{name}: {why}")));
        }
    };
    if jobs <= 1 {
        let mut out = io::stdout();
        for path in configs {
            let head = print(&mut out, &format!("== {}", project_name(path)), masker);
            ended(path, head.and_then(|()| one(path, &mut out)));
        }
    } else {
        let next = Mutex::new(configs.iter().enumerate());
        let done = Mutex::new(Vec::new());
        let worker = || loop {
            // 꺼내기만 하는 동안 쥐므로 패닉한 쪽이 남긴 값도 온전하다
            let taken = next.lock().unwrap_or_else(PoisonError::into_inner).next();
            let Some((i, path)) = taken else { return };
            let mut out = Vec::new();
            let result = one(path, &mut out);
            let mut done = done.lock().unwrap_or_else(PoisonError::into_inner);
            done.push((i, out, result));
        };
        let workers = usize::try_from(jobs).unwrap_or(usize::MAX);
        thread::scope(|s| {
            for _ in 0..workers.min(configs.len()) {
                s.spawn(worker);
            }
        });
        let mut done = done.into_inner().unwrap_or_else(PoisonError::into_inner);
        done.sort_by_key(|(i, ..)| *i);
        let mut stdout = io::stdout();
        for (i, out, result) in done {
            let path = &configs[i];
            let head = print(&mut stdout, &format!("== {}", project_name(path)), masker);
            // 모아 둔 결과는 찍을 때 이미 가렸다
            let shown = head.and_then(|()| written(stdout.write_all(&out)));
            ended(path, shown.and(result));
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    Err(Failure::Error(Masked::join(&failed, "\n")))
}

/// 설정 파일이 든 폴더의 이름이다.
fn project_name(config: &Path) -> String {
    let name = config.parent().and_then(Path::file_name);
    name.map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// 결과 한 줄을 가려서 쓴다.
fn print(out: &mut dyn Write, line: &str, masker: &Masker) -> Result<(), Failure> {
    written(writeln!(out, "{}", masker.text(line).as_str()))
}

fn written(wrote: io::Result<()>) -> Result<(), Failure> {
    wrote.map_err(|e| {
        let why = format!("표준 출력에 쓰지 못함: {e}");
        Failure::Error(no_secrets().text(&why))
    })
}

/// 설정 파일에 적을 수 없는 여는 방법이다.
#[derive(Clone, Debug, Default)]
struct Opening {
    /// 진행 로그 줄마다 붙일 머리
    head: String,
    /// `-C`로 돌 때 이 프로젝트의 이름. 넘겨받지 않은 저널을 오류 없이 건너뛴다
    folder: Option<String>,
    /// 대조 지시로 구현한다(`replay run -control`)
    control: bool,
    /// 진행 로그를 버린다. 재생의 test 묶음에서 쓴다
    quiet: bool,
    /// 재생이 견줄 설정의 저널에서 읽어 온 기각한 지문. 없으면 이 프로젝트의 저널에서 읽는다
    rejected: Option<Vec<RejectedKey>>,
}

/// 설정 하나로 명령 하나를 돌린다. 결과는 `out`에, 진행 로그는 표준 오류에 쓴다.
fn run_project(
    cx: &Cancel,
    path: &Path,
    command: &Command,
    out: &mut dyn Write,
    how: &Opening,
    base: &Masker,
    beats: &Heartbeats,
) -> Result<(), Failure> {
    let project = Project::read(path, how).map_err(|e| Failure::Error(base.text(&e)))?;
    let done = match command {
        Command::Run {
            json,
            exit_code,
            id,
        } => project.run(cx, id, *json, *exit_code, out),
        Command::List => project.list(cx, out),
        Command::Poll => project.poll(cx, out, beats),
        Command::Scout => project.scout(cx, out),
        Command::Clean => project.clean(cx, out),
        Command::Status => project.status(out),
        Command::Stats { since } => project.stats(since, out),
        Command::Doctor => project.doctor(cx, out),
        Command::Adopt => project.hand_over(Recorder::adopt, "넘겨받음", out),
        Command::Release => project.hand_over(Recorder::release, "돌려줌", out),
        Command::Findings { key } => project.findings(key, out),
        Command::Judge(judgement) => project.judge(judgement, out),
        Command::Rate(options) => project.rate(options, out),
    };
    done.map_err(|e| e.masked(&project.masker))
}

/// 프로젝트 안에서 난 오류. 글은 아직 가리지 않았다.
enum Ended {
    Failure(Failure),
    Error(String),
    /// 이 상태 폴더는 다른 factory의 것이거나 다른 factory가 돌고 있다
    Elsewhere(String),
}

impl Ended {
    fn masked(self, masker: &Masker) -> Failure {
        match self {
            Ended::Failure(failure) => failure,
            Ended::Error(why) | Ended::Elsewhere(why) => Failure::Error(masker.text(&why)),
        }
    }
}

impl From<String> for Ended {
    fn from(why: String) -> Ended {
        Ended::Error(why)
    }
}

impl From<Failure> for Ended {
    fn from(why: Failure) -> Ended {
        Ended::Failure(why)
    }
}

/// 명령이 에이전트를 부르는지다. 부르는 명령만 에이전트의 환경변수와 로그인을 본다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Agents {
    Used,
    Unused,
}

/// 읽은 설정과 그 자리의 환경이다.
struct Project {
    config: ProjectConfig,
    /// 설정 파일이 든 폴더. 상대 경로의 기준이다
    root: PathBuf,
    env: Env,
    secrets: Secrets,
    masker: Arc<Masker>,
    log: Log,
    how: Opening,
}

impl Project {
    fn read(path: &Path, how: &Opening) -> Result<Project, String> {
        let text = host::read_config(path).map_err(|e| e.to_string())?;
        let config = ProjectConfig::parse(&path.to_string_lossy(), &text);
        let config = config.map_err(|e| e.to_string())?;
        let root = path.parent().unwrap_or(Path::new(""));
        let root = host::absolute(root).map_err(|e| e.to_string())?;
        let mut env = Env::new();
        for name in config.env_names() {
            let value = host::env(&name)?;
            env.insert(name, value);
        }
        let secrets: Secrets = config.secrets(&env).collect();
        let masker = Arc::new(Masker::new(&secrets));
        // 머리는 `Log`가 가린 줄에 붙으므로 따로 가린다
        let (head, quiet) = (masker.text(&how.head), how.quiet);
        let log = Log::new(
            Arc::clone(&masker),
            Arc::new(move |line| {
                if !quiet {
                    say_err(&format!("{}{line}", head.as_str()));
                }
            }),
        );
        Ok(Project {
            config,
            root,
            env,
            secrets,
            masker,
            log,
            how: how.clone(),
        })
    }

    /// 상대 경로면 설정 파일이 있는 폴더 기준이다. 비었으면 `default`다.
    fn path(&self, path: &str, default: &str) -> PathBuf {
        self.root.join(if path.is_empty() { default } else { path })
    }

    /// 저널, 잠금, 작업 폴더를 두는 곳이다.
    fn state_dir(&self) -> PathBuf {
        self.path(&self.config.work_dir, ".factory")
    }

    fn journal(&self) -> PathBuf {
        self.state_dir().join("journal.db")
    }

    fn var(&self, name: &str) -> &str {
        self.env.get(name).map_or("", String::as_str)
    }

    /// 저널의 주인을 바꾼다. 도는 실행이 없을 때만 되게 상태 폴더의 잠금을 쥔다.
    fn hand_over(
        &self,
        change: fn(&Path) -> Result<(), JournalError>,
        said: &str,
        out: &mut dyn Write,
    ) -> Result<(), Ended> {
        let _held = host::lock(&self.state_dir()).map_err(|e| e.to_string())?;
        let journal = self.journal();
        change(&journal).map_err(|e| e.to_string())?;
        print(out, &format!("{said}\t{}", journal.display()), &self.masker)?;
        Ok(())
    }

    fn run(
        &self,
        cx: &Cancel,
        id: &str,
        json: bool,
        exit_code: bool,
        out: &mut dyn Write,
    ) -> Result<(), Ended> {
        let checked = self.checked()?;
        let Some((_held, deps)) = self.open(cx, checked, Agents::Used)? else {
            return Ok(());
        };
        let result = pipeline::run(cx, &deps, id).map_err(|e| Failure::Error(e.message))?;
        self.print_result(out, id, &result, json)?;
        let (code, outcome) = outcome_code(result.outcome);
        if exit_code && code != 0 {
            return Err(Failure::Outcome { code, outcome }.into());
        }
        Ok(())
    }

    fn checked(&self) -> Result<Checked, String> {
        self.config.checked(&self.env).map_err(|e| e.to_string())
    }

    /// 상태 폴더를 잠그고 흐름이 쓸 것을 모두 채운다. `-C`로 돌 때 Go가 쓰는 저널이면 건너뛴다고 알리고 없음을 돌려준다.
    fn open(
        &self,
        cx: &Cancel,
        checked: Checked,
        agents: Agents,
    ) -> Result<Option<(StateLock, Deps)>, Ended> {
        let state = self.state_dir();
        host::make_state_dir(&state).map_err(|e| e.to_string())?;
        let Some((held, recorder)) = self.open_journal(&state, agents)? else {
            let name = self.how.folder.as_deref().unwrap_or_default();
            // 줄의 머리에 프로젝트 이름을 붙이지 않는다. Go가 내는 줄과 같은 모양이다
            let line = format!("건너뜀\t{name}\tGo factory가 쓰는 저널");
            say_err(self.masker.text(&line).as_str());
            return Ok(None);
        };
        let runner = self.runner(cx, &state)?;
        if agents == Agents::Used {
            self.check_login(cx, runner.as_ref(), &state)?;
        }
        let deps = self.deps(checked, &state, runner, recorder)?;
        Ok(Some((held, deps)))
    }

    /// 주기 실행 한 번이다. 끝나면 살아 있음 신호를 모은다. 보내는 일은 모든 프로젝트가 끝난 뒤에 한다.
    /// 건너뛴 프로젝트와 다른 factory가 도는 프로젝트는 모으지 않는다. 맡은 쪽이 멈춘 것을 이 신호가 가리게 된다.
    fn poll(&self, cx: &Cancel, out: &mut dyn Write, beats: &Heartbeats) -> Result<(), Ended> {
        let checked = self.checked()?;
        let beat = |failed| {
            let name = &self.config.heartbeat.url_env;
            if !name.is_empty() {
                beats.add(self.var(name), failed);
            }
        };
        let ended = panic::catch_unwind(AssertUnwindSafe(|| self.poll_once(cx, checked, out)));
        match ended {
            Err(why) => {
                beat(true);
                panic::resume_unwind(why)
            }
            Ok(Ok(false)) => Ok(()),
            Ok(Ok(true)) => {
                beat(false);
                Ok(())
            }
            Ok(Err(why)) => {
                if !matches!(why, Ended::Elsewhere(_)) {
                    beat(true);
                }
                Err(why)
            }
        }
    }

    /// 건너뛰었으면 거짓이다.
    fn poll_once(&self, cx: &Cancel, checked: Checked, out: &mut dyn Write) -> Result<bool, Ended> {
        let Some((_held, deps)) = self.open(cx, checked, Agents::Used)? else {
            return Ok(false);
        };
        let limit = self.config.limits.max_tasks_per_poll;
        let (results, ended) = pipeline::poll(cx, &deps, limit);
        for (id, result) in &results {
            self.print_result(out, id, result, false)?;
        }
        ended.map_err(Failure::Error)?;
        Ok(true)
    }

    fn scout(&self, cx: &Cancel, out: &mut dyn Write) -> Result<(), Ended> {
        let checked = self.checked()?;
        let Some((_held, deps)) = self.open(cx, checked, Agents::Unused)? else {
            return Ok(());
        };
        let (results, ended) = pipeline::scout(cx, &deps);
        let lines: Vec<String> = results.iter().flat_map(status::check_lines).collect();
        self.print_lines(out, &lines)?;
        ended.map_err(Failure::Error)?;
        if results.is_empty() {
            let none = "대상 레포의 .factory.yaml에 checks가 없습니다";
            print(out, none, &self.masker)?;
        }
        Ok(())
    }

    fn clean(&self, cx: &Cancel, out: &mut dyn Write) -> Result<(), Ended> {
        let checked = self.checked()?;
        let Some((_held, deps)) = self.open(cx, checked, Agents::Unused)? else {
            return Ok(());
        };
        let (removed, ended) = pipeline::clean(cx, &deps);
        for name in &removed {
            print(out, &format!("지움\t{name}"), &self.masker)?;
        }
        ended.map_err(Failure::Error)?;
        if removed.is_empty() {
            print(out, "지울 작업 폴더가 없습니다", &self.masker)?;
        }
        Ok(())
    }

    /// 일감 창구만 읽는다. 잠금과 저널을 열지 않아 누가 쓰는 저널이든 돈다.
    fn list(&self, cx: &Cancel, out: &mut dyn Write) -> Result<(), Ended> {
        self.checked()?;
        let tasks = self.tracker()?.list_ready(cx);
        let tasks = tasks.map_err(|e| e.to_string())?;
        self.print_lines(out, &status::ready_lines(&tasks))
    }

    fn status(&self, out: &mut dyn Write) -> Result<(), Ended> {
        self.config
            .checked_to_read(&self.env)
            .map_err(|e| e.to_string())?;
        let board = status::read_journal(&self.journal(), |r| r.board())?;
        let now = host::now().timestamp();
        self.print_lines(out, &status::board_lines(&board, now))
    }

    fn stats(&self, since: &str, out: &mut dyn Write) -> Result<(), Ended> {
        self.config
            .checked_to_read(&self.env)
            .map_err(|e| e.to_string())?;
        // 읽을 수 있는 값인지는 명령을 읽을 때 봤다
        let since = parse_since(since, &host::now());
        let from = since.as_ref();
        let from = from.map_or(i64::MIN, |at| at.timestamp().as_millisecond());
        let stats = status::read_journal(&self.journal(), |r| r.stats(from))?;
        let lines = status::stats_lines(&stats, since.as_ref(), self.settles());
        self.print_lines(out, &lines)
    }

    /// 결과물 창구가 검토 요청의 결말을 아는지다.
    fn settles(&self) -> bool {
        self.config.publisher.kind == "github"
    }

    /// 이 프로젝트에서 가릴 비밀값의 이름과 값이다.
    fn secret_pairs(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.config.secrets(&self.env)
    }

    /// 에이전트가 읽는 메모리 폴더다.
    fn memory_dir(&self) -> Option<PathBuf> {
        let dir = self.config.memory.dir.as_str();
        (!dir.is_empty()).then(|| self.path(dir, ""))
    }

    fn print_lines(&self, out: &mut dyn Write, lines: &[String]) -> Result<(), Ended> {
        for line in lines {
            print(out, line, &self.masker)?;
        }
        Ok(())
    }

    /// 상태 폴더를 잠그고 저널을 연다. `-C`로 돌 때 Go가 쓰는 저널이면 없음이다.
    ///
    /// 넘기기는 같은 잠금을 쥐고 하므로 잠근 뒤에 주인을 본다. 잠그지 못했어도 Go의 저널이면 잠금 오류를 내지 않는다.
    /// Go의 긴 실행이 도는 동안 Rust 타이머가 같은 오류를 되풀이하지 않게 한다.
    fn open_journal(
        &self,
        state: &Path,
        agents: Agents,
    ) -> Result<Option<(StateLock, Recorder)>, Ended> {
        let journal = self.journal();
        let lock = host::lock(state);
        let opened = match &lock {
            Ok(_) => Recorder::open_or_create(&journal, host::now),
            Err(_) => Recorder::open(&journal, host::now),
        };
        if let (Err(JournalError::NotHandedOver(_)), Some(_)) = (&opened, &self.how.folder) {
            return Ok(None);
        }
        if let Err(e @ JournalError::NotHandedOver(_)) = &opened {
            return Err(Ended::Elsewhere(e.to_string()));
        }
        let given = self.config.sandbox.agent_env.iter();
        for name in given.filter(|_| agents == Agents::Used) {
            // `docker run -e 이름`은 값이 없어도 오류 없이 컨테이너를 띄운다
            if self.var(name).is_empty() {
                let why = format!("sandbox.agent_env에 적은 환경변수 {name}가 비어 있습니다 (에이전트 컨테이너에 값이 들어가지 않습니다)");
                return Err(why.into());
            }
        }
        match (lock, opened) {
            (Ok(lock), Ok(recorder)) => Ok(Some((lock, recorder))),
            (Ok(_), Err(e)) => Err(e.to_string().into()),
            (Err(e @ LockError::Held(_)), Ok(_) | Err(JournalError::Missing(_))) => {
                Err(Ended::Elsewhere(e.to_string()))
            }
            // 잠근 쪽이 저널을 막 만드는 중일 수 있어 없는 것은 덧붙이지 않는다
            (Err(e), Ok(_) | Err(JournalError::Missing(_))) => Err(e.to_string().into()),
            (Err(lock), Err(e)) => Err(format!("{lock}\n{e}").into()),
        }
    }

    /// 명령을 돌릴 곳이다. 컨테이너면 이 상태 폴더의 죽은 실행이 남긴 것을 먼저 치운다. 잠금을 쥔 뒤에만 부른다.
    fn runner(&self, cx: &Cancel, state: &Path) -> Result<Arc<dyn Runner>, String> {
        let Some(docker) = self.docker(state) else {
            return Ok(self.host());
        };
        docker.sweep(cx).map_err(|e| e.to_string())?;
        Ok(Arc::new(docker))
    }

    /// 치우지 않고 명령만 돌릴 곳이다.
    fn plain_runner(&self, state: &Path) -> Arc<dyn Runner> {
        match self.docker(state) {
            Some(docker) => Arc::new(docker),
            None => self.host(),
        }
    }

    fn docker(&self, state: &Path) -> Option<Docker> {
        let sandbox = &self.config.sandbox;
        if sandbox.kind != "docker" {
            return None;
        }
        let owner = Sha256::digest(state.to_string_lossy().as_bytes());
        Some(Docker {
            memory: sandbox.memory_limit().into(),
            cpus: sandbox.cpu_limit().into(),
            agent_network: sandbox.agent_network,
            agent_env: sandbox.agent_env.clone(),
            agent_allow: sandbox.agent_allow.clone(),
            proxy_image: sandbox.proxy_image.clone(),
            owner: format!("{owner:x}")[..16].to_string(),
            log: Some(self.log.as_io()),
            ..Docker::new(sandbox.image.as_str())
        })
    }

    fn host(&self) -> Arc<dyn Runner> {
        // 비밀값의 이름을 자식 프로세스에서 지운다. 같은 사용자 권한이라 막는 장치는 아니다
        let mut drop = self.config.secret_names();
        let mut keep = AGENT_AUTH_ENVS;
        if self.config.subscription() {
            // 구독으로 가지 않게 하는 이름은 비밀값이 아니어도 모든 단계에서 지운다
            drop.extend(ROUTE_ENVS.iter().map(|name| name.to_string()));
            keep = &[OAUTH_TOKEN_ENV];
        }
        Arc::new(Host {
            drop,
            agent_keep: keep.iter().map(|name| name.to_string()).collect(),
            offline: self.config.sandbox.verify_offline,
        })
    }

    /// host 방식에서 `agent.auth: subscription`이면 명령마다 구독으로 인증하는지 본다.
    /// 환경변수를 지워도 설정 파일의 `apiKeyHelper`나 저장된 API 키 로그인은 남으므로 명령이 실제로 고르는 방식을 묻는다.
    /// 컨테이너는 정한 환경변수와 새 홈 폴더만 받아서 `checked`의 이름 검사로 충분하다.
    fn check_login(&self, cx: &Cancel, runner: &dyn Runner, state: &Path) -> Result<(), String> {
        if !self.asks_login() {
            return Ok(());
        }
        let checked = LOGINS.iter();
        let checked = checked.filter_map(|login| self.login(cx, runner, state, login)?.err());
        let failed: Vec<String> = checked.collect();
        if failed.is_empty() {
            return Ok(());
        }
        Err(format!("agent.auth subscription: {}", failed.join("\n")))
    }

    /// 구독 로그인을 명령에 물어야 하는지다.
    fn asks_login(&self) -> bool {
        self.config.sandbox.kind == "host" && self.config.subscription()
    }

    /// 한 종류의 명령이 모두 구독으로 인증하는지 본다. 그 종류를 쓰지 않으면 없음이다.
    fn login(
        &self,
        cx: &Cancel,
        runner: &dyn Runner,
        state: &Path,
        login: &Login,
    ) -> Option<Result<(), String>> {
        let programs = self.config.commands_named(login.program);
        if programs.is_empty() {
            return None;
        }
        Some(host::in_fresh_dir(state, "auth-", |dir| {
            programs.iter().try_for_each(|program| {
                (login.check)(cx, runner, dir, program).map_err(|e| format!("{program}: {e}"))
            })
        }))
    }

    /// 설정에 적힌 종류대로 역할을 채운다. `checked`를 지난 설정에만 부른다.
    fn deps(
        &self,
        checked: Checked,
        state: &Path,
        runner: Arc<dyn Runner>,
        recorder: Recorder,
    ) -> Result<Deps, String> {
        let c = &self.config;
        let agent = |argv: &[String]| -> Option<Arc<dyn Agent>> {
            if argv.is_empty() {
                return None;
            }
            Some(Arc::new(AgentCommand {
                argv: argv.to_vec(),
                runner: Arc::clone(&runner),
                limit_patterns: checked.limit_patterns.clone(),
                retries: checked.retries,
                retry_delay: checked.retry_delay,
                transient_patterns: checked.transient_patterns.clone(),
                log: Some(self.log.as_io()),
                masker: Arc::clone(&self.masker),
            }))
        };
        let reviewer = agent(&c.reviewer.command);
        let observe_until = checked
            .observe_until
            .map(|day| day.to_zoned(TimeZone::system()));
        let observe_until = observe_until.transpose().map_err(|e| e.to_string())?;
        let prompts = usize::try_from(c.record.prompt_max_bytes).ok();
        let prompts = prompts.filter(|max| *max > 0).map(|max_bytes| PromptDir {
            dir: state.join("prompts"),
            max_bytes,
        });
        Ok(Deps {
            tracker: self.tracker()?,
            publisher: self.publisher(&checked.reviewers)?,
            notifier: self.notifier()?,
            memory: match c.memory.dir.as_str() {
                "" => None,
                dir => Some(Box::new(localmd::Memory {
                    dir: self.path(dir, ""),
                    // 음수는 Go에서도 상한이 없는 것과 같다
                    max_bytes: usize::try_from(c.memory.max_bytes).unwrap_or(0),
                    project: base_name(&self.root),
                    zone: TimeZone::system(),
                })),
            },
            agent: agent(&c.agent.command).ok_or("agent.command가 필요합니다")?,
            // 지문 짓기는 판정이 아니라 이름 붙이기라 첫 리뷰어 명령을 그대로 쓴다
            keyer: reviewer.clone(),
            reviewer,
            second_reviewer: agent(&c.second_reviewer.command),
            observe_until,
            spec_checker: agent(&c.spec_check.command),
            runner,
            recorder,
            log: self.log.clone(),
            reported: StateFile {
                path: state.join("state.json"),
            },
            prompts,
            now: host::now,
            secrets: self.secrets.clone(),
            masker: Arc::clone(&self.masker),
            repo: RepoRef {
                url: c.repo.url.clone(),
                base: c.repo.base.clone(),
            },
            work_root: state.join("work"),
            allowed_authors: c.tracker.allowed_authors.clone(),
            max_attempts: checked.max_attempts,
            max_duration: checked.max_duration,
            timeout_verify: TIMEOUT_VERIFY,
            max_cost_micros: checked.max_cost_micros,
            shadow_merge: c.shadow_merge,
            ask_questions: c.agent.ask_questions,
            review_criteria: c.reviewer.criteria,
            rejected: self.rejected()?,
            control: self.how.control,
            factory_version: VERSION.into(),
            agent_program: c.agent.command.first().cloned(),
            cycle: self.cycle(state),
        })
    }

    /// `checked`를 지난 설정이라 수는 모두 0 이상이다.
    fn cycle(&self, state: &Path) -> Cycle {
        let l = &self.config.limits;
        Cycle {
            max_in_review: l.max_in_review,
            max_runs_per_day: l.max_runs_per_day,
            max_ci_reworks: l.max_ci_reworks,
            review_reminder_days: l.review_reminder_days,
            notify_conflicts: self.config.publisher.notify_conflicts,
            revert_watch_days: l.revert_watch_days,
            scout_merged_days: l.scout_merged_days,
            min_free_bytes: l.min_free_mb.unsigned_abs() << 20,
            free_bytes: host::free_bytes,
            state_dir: state.to_path_buf(),
            baseline: BaselineFile {
                path: state.join("checks-baseline.json"),
            },
        }
    }

    fn github(&self) -> Result<github::Client, String> {
        let t = &self.config.tracker;
        let client = github::Client::new(self.var(TOKEN_ENV), &t.owner, &t.repo);
        client.map_err(|e| e.to_string())
    }

    fn tracker(&self) -> Result<Box<dyn Tracker>, String> {
        let t = &self.config.tracker;
        Ok(match t.kind.as_str() {
            "github" => Box::new(github::Tracker {
                client: self.github()?,
                ready_label: match t.ready_label.as_str() {
                    "" => "ready".into(),
                    label => label.into(),
                },
                milestone: t.milestone.clone(),
            }),
            "jira" => {
                let (email, token) = (self.var(JIRA_EMAIL_ENV), self.var(JIRA_TOKEN_ENV));
                let client = jira::Client::new(&t.site, email, token);
                Box::new(jira::Tracker {
                    client: client.map_err(|e| e.to_string())?,
                    project: t.project.clone(),
                    statuses: jira::Statuses {
                        ready: t.statuses.ready.clone(),
                        in_progress: t.statuses.in_progress.clone(),
                        review: t.statuses.review.clone(),
                    },
                    issue_type: t.issue_type.clone(),
                })
            }
            _ => Box::new(localmd::Tracker {
                dir: self.path(&t.dir, "tasks"),
                now: host::now,
            }),
        })
    }

    fn publisher(&self, reviewers: &[String]) -> Result<Box<dyn Publisher>, String> {
        let p = &self.config.publisher;
        Ok(match p.kind.as_str() {
            "github" => Box::new(github::Publisher {
                client: self.github()?,
                reviewers: reviewers.to_vec(),
                closes_issue: self.config.tracker.kind == "github",
                masker: Arc::clone(&self.masker),
            }),
            _ => Box::new(localmd::Publisher {
                dir: self.path(&p.dir, "changes"),
            }),
        })
    }

    fn notifier(&self) -> Result<Box<dyn Notifier>, String> {
        let n = &self.config.notifier;
        let log = self.path(&n.path, ".factory/notify.log");
        notifier(n, self.var(&n.url_env), log)
    }

    fn print_result(
        &self,
        out: &mut dyn Write,
        id: &str,
        r: &RunResult,
        json: bool,
    ) -> Result<(), Ended> {
        #[derive(Serialize)]
        struct Line<'a> {
            task: &'a str,
            outcome: &'a str,
            attempts: i64,
            url: &'a str,
            detail: &'a str,
        }
        let outcome = r.outcome.map_or("", Outcome::as_str);
        let (url, detail) = (r.url.as_str(), r.detail.as_str());
        if json {
            // JSON 글로 바꾸면 이스케이프가 비밀값을 갈라놓으므로 값마다 먼저 가린다
            let id = self.masker.text(id);
            let line = Line {
                task: id.as_str(),
                outcome,
                attempts: r.attempts,
                url,
                detail,
            };
            let line = gocompat::json::marshal(&line).map_err(|e| e.to_string())?;
            return Ok(print(out, &line, &self.masker)?);
        }
        let outcome = match outcome {
            "" => "끝나지 않음 (다음 poll에서 이어 감)",
            outcome => outcome,
        };
        let mut line = format!("{id}: {outcome} (시도 {}회)", r.attempts);
        if !url.is_empty() {
            line += &format!(" {url}");
        }
        if !detail.is_empty() {
            line += &format!("\n  {detail}");
        }
        Ok(print(out, &line, &self.masker)?)
    }
}

/// 알림을 보낼 곳이다. 웹훅이 아니면 `log` 파일에 쌓는다. `checked`를 지난 설정에만 부른다.
fn notifier(n: &config::Notifier, url: &str, log: PathBuf) -> Result<Box<dyn Notifier>, String> {
    Ok(match notify::Format::from_name(&n.format) {
        Some(format) if n.kind == "webhook" => {
            Box::new(notify::Webhook::new(url, format).map_err(|e| e.to_string())?)
        }
        _ => Box::new(notify::LogFile {
            path: log,
            now: host::now,
        }),
    })
}

fn base_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// `run -exit-code`의 종료 코드와 그 결과의 이름이다. `SPEC.md` §2-4와 같아야 한다.
/// 끝나지 않아 다음에 이어 가는 실행은 결과가 없다. 올라간 것으로 읽지 않게 따로 둔다.
fn outcome_code(outcome: Option<Outcome>) -> (u8, &'static str) {
    let Some(outcome) = outcome else {
        return (17, "");
    };
    let code = match outcome {
        Outcome::Published => 0,
        Outcome::NoChange => 10,
        Outcome::Skipped => 11,
        Outcome::Waiting => 12,
        Outcome::Escalated => 13,
        Outcome::Blocked => 14,
        Outcome::Failed => 15,
        Outcome::Interrupted => 16,
    };
    (code, outcome.as_str())
}

/// `claude auth status`의 `authMethod`만 본다. 계정 같은 다른 내용은 오류에 넣지 않는다.
fn claude_login(cx: &Cancel, runner: &dyn Runner, dir: &Path, program: &str) -> Result<(), String> {
    let (output, code) = ask(cx, runner, dir, [program, "auth", "status"])?;
    let read = serde_json::from_str::<Option<Map<String, Value>>>(output.trim());
    let method = match read.map(|m| m.unwrap_or_default().remove("authMethod")) {
        Ok(Some(Value::String(method))) => method,
        Ok(None | Some(Value::Null)) => String::new(),
        Ok(Some(_)) | Err(_) => return Err(format!("auth status의 출력을 JSON으로 읽지 못했습니다 (종료 코드 {code}. auth status가 없는 판이면 claude를 올립니다)")),
    };
    if matches!(method.as_str(), "" | "none") {
        return Err("로그인돼 있지 않습니다 (claude에서 /login 하거나 claude setup-token 토큰을 CLAUDE_CODE_OAUTH_TOKEN으로 줍니다)".into());
    }
    if !SUBSCRIPTION_METHODS.contains(&method.as_str()) {
        let ours = SUBSCRIPTION_METHODS.join(", ");
        return Err(format!(
            "인증 방식이 {method}입니다. 구독({ours})이 아니라서 돌리지 않습니다"
        ));
    }
    if code != 0 {
        return Err(format!("auth status가 {code}로 끝났습니다"));
    }
    Ok(())
}

/// `codex login status`가 ChatGPT 로그인이라고 답하는지 본다. API 키 로그인은 출력에 키의 일부가 있어 오류에 넣지 않는다.
fn codex_login(cx: &Cancel, runner: &dyn Runner, dir: &Path, program: &str) -> Result<(), String> {
    let (output, code) = ask(cx, runner, dir, [program, "login", "status"])?;
    if !output.trim().split('\n').any(|line| line == CODEX_CHATGPT) {
        return Err(format!("ChatGPT 로그인이 아닙니다 (codex login으로 ChatGPT에 로그인합니다. login status 종료 코드 {code})"));
    }
    if code != 0 {
        return Err(format!("login status가 {code}로 끝났습니다"));
    }
    Ok(())
}

/// 에이전트 단계의 환경에서 명령 하나를 돌린 출력과 종료 코드다.
fn ask(
    cx: &Cancel,
    runner: &dyn Runner,
    dir: &Path,
    argv: [&str; 3],
) -> Result<(String, i32), String> {
    let cx = cx.within(AUTH_TIMEOUT);
    let ran = runner.run(&cx, dir, Phase::Agent, &argv.map(String::from), "");
    let ran = ran.map_err(|e| e.to_string())?;
    Ok((ran.output, ran.code))
}
