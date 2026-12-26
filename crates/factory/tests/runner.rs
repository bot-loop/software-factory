//! 프로세스, 실행기, 에이전트 명령. 진짜 docker 대신 PATH 앞에 둔 대역이 받은 인자를 적는다.
//!
//! 인자, 환경변수, 다시 부르기의 기대값은 Go가 쓴 `testdata/factory/judge/{docker-args,host-env,agent-run}.json`이다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use factory::io::agent::AgentCommand;
use factory::io::proc::{self, CallError, EnvPlan, ProcError, Spawn, Streams};
use factory::io::runner::{docker_args, home_dir, host_env, Docker, Egress, Host, OFFLINE_ENV};
use factory::io::{git, Log};
use factory::judge::answer::{DEFAULT_LIMIT_PATTERNS, DEFAULT_TRANSIENT_PATTERNS};
use factory::judge::outgoing::{Masker, Secrets};
use factory::roles::{Agent, AgentError, Cancel, Phase, Ran, Runner, RunnerError, Stop};
use regex::Regex;
use serde::Deserialize;

/// 대역을 두려고 PATH를 바꾸는 테스트와 자식을 띄우는 테스트가 서로 섞이지 않게 하나씩 돌린다.
/// 다른 스레드가 자식을 띄우는 사이에 스크립트를 쓰면 리눅스가 그 스크립트를 띄우지 못하기도 한다(ETXTBSY).
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 끝나면 지우는 빈 폴더.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("factory-runner-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).unwrap();
        Dir(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn load<T: for<'de> Deserialize<'de>>(name: &str) -> Vec<T> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/factory/judge")
        .join(name);
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn phase(name: &str) -> Phase {
    match name {
        "setup" => Phase::Setup,
        "agent" => Phase::Agent,
        "verify" => Phase::Verify,
        _ => panic!("모르는 단계 {name:?}"),
    }
}

fn words<S: ToString>(args: &[S]) -> Vec<String> {
    args.iter().map(S::to_string).collect()
}

fn has_run(args: &[String], run: &[&str]) -> bool {
    args.windows(run.len()).any(|w| w == run)
}

// --- Go와 견주기 ---

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DockerCase {
    name: String,
    image: String,
    #[serde(default)]
    memory: String,
    #[serde(default)]
    cpus: String,
    #[serde(default)]
    agent_network: bool,
    #[serde(default)]
    agent_env: Vec<String>,
    #[serde(default)]
    owner: String,
    container: String,
    dir: String,
    phase: String,
    argv: Vec<String>,
    #[serde(default)]
    via_network: String,
    #[serde(default)]
    via_proxy: String,
    args: Vec<String>,
}

#[test]
fn docker_args_match_go() {
    let cases: Vec<DockerCase> = load("docker-args.json");
    let mut verified = 0;
    for c in &cases {
        let via = (!c.via_network.is_empty()).then(|| Egress {
            network: c.via_network.clone(),
            proxy: c.via_proxy.clone(),
        });
        let d = Docker {
            memory: c.memory.clone(),
            cpus: c.cpus.clone(),
            agent_network: c.agent_network,
            agent_env: c.agent_env.clone(),
            owner: c.owner.clone(),
            user: "UID:GID".into(),
            ..Docker::new(c.image.as_str())
        };
        let (dir, phase) = (Path::new(&c.dir), phase(&c.phase));
        let got = docker_args(&d, &c.container, dir, phase, &c.argv, via.as_ref());
        assert_eq!(got, c.args, "{}", c.name);
        // 사례가 잘못 쓰였어도 검증 단계의 약속은 지킨다
        if phase == Phase::Verify {
            verified += usize::from(!d.agent_env.is_empty());
            assert!(has_run(&got, &["--network", "none"]), "{}", c.name);
            assert!(!got.iter().any(|a| d.agent_env.contains(a)), "{}", c.name);
        }
    }
    // 단계 셋마다 네트워크 방식 셋
    for phase in ["setup", "agent", "verify"] {
        for network in ["닫힘", "허용 호스트", "전부 열림"] {
            let name = format!("{phase}, 네트워크 {network}");
            assert!(cases.iter().any(|c| c.name == name), "{name} 없음");
        }
    }
    assert!(verified >= 3);
}

/// 컨테이너가 만든 파일의 주인이 이 사용자여야 한다.
#[test]
fn containers_run_as_this_user() {
    let _one = alone();
    let id = |option: &str| {
        let argv = words(&["id", option]);
        let ran = Host::default().run(&Cancel::new(), Path::new("/"), Phase::Verify, &argv, "");
        ran.unwrap().output.trim().to_string()
    };
    assert_eq!(
        Docker::new("img").user,
        format!("{}:{}", id("-u"), id("-g"))
    );
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvCase {
    name: String,
    drop: Vec<String>,
    agent_keep: Vec<String>,
    offline: bool,
    phase: String,
    environ: Vec<String>,
    env: Vec<String>,
}

#[test]
fn host_env_matches_go() {
    let _one = alone();
    let cases: Vec<EnvCase> = load("host-env.json");
    assert!(cases.len() >= 9);
    for c in cases {
        let host = Host {
            drop: c.drop,
            agent_keep: c.agent_keep,
            offline: c.offline,
        };
        let pair = |kv: &String| {
            let (name, value) = kv.split_once('=').expect("이름=값이 아님");
            (OsString::from(name), OsString::from(value))
        };
        let env = host_env(&host, phase(&c.phase)).apply(c.environ.iter().map(pair));
        let mut got: Vec<String> = env
            .into_iter()
            .map(|(n, v)| format!("{}={}", n.display(), v.display()))
            .collect();
        got.sort();
        assert_eq!(got, c.env, "{}", c.name);
    }

    // 정한 환경변수가 진짜 자식에게 간다. cargo가 테스트에 늘 주는 이름 둘을 비밀값 자리에 쓴다
    let secret = ["CARGO_PKG_NAME", "CARGO_PKG_VERSION"];
    let host = Host {
        drop: words(&secret),
        agent_keep: words(&secret[1..]),
        offline: true,
    };
    for (phase, kept) in [
        (Phase::Setup, [false, false]),
        (Phase::Agent, [false, true]),
        (Phase::Verify, [false, false]),
    ] {
        let ran = host.run(&Cancel::new(), Path::new("/"), phase, &words(&["env"]), "");
        let output = ran.unwrap().output;
        let has = |line: &str| output.lines().any(|l| l == line);
        for (name, kept) in secret.iter().zip(kept) {
            let value = std::env::var(name).unwrap();
            assert_eq!(has(&format!("{name}={value}")), kept, "{phase:?} {name}");
        }
        assert!(has(&format!("PATH={}", std::env::var("PATH").unwrap())));
        for (name, value) in OFFLINE_ENV {
            let on = phase == Phase::Verify;
            assert_eq!(has(&format!("{name}={value}")), on, "{phase:?} {name}");
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunCase {
    name: String,
    retries: u32,
    runs: Vec<ScriptedRun>,
    calls: usize,
    kind: String,
    error: String,
    logs: Vec<String>,
    text: String,
    cost_micros: i64,
    turns: i64,
    model: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptedRun {
    output: String,
    exit: i32,
    #[serde(default)]
    fail: String,
}

/// 부를 때마다 정해 둔 다음 결과를 낸다.
struct Scripted {
    runs: Vec<ScriptedRun>,
    calls: AtomicUsize,
}

impl Runner for Scripted {
    fn run(
        &self,
        _: &Cancel,
        _: &Path,
        phase: Phase,
        argv: &[String],
        stdin: &str,
    ) -> Result<Ran, RunnerError> {
        assert_eq!((phase, stdin), (Phase::Agent, "지시"));
        assert_eq!(argv, ["claude", "-p"]);
        let r = self.runs[self.calls.fetch_add(1, Ordering::Relaxed)].clone();
        if !r.fail.is_empty() {
            return Err(RunnerError::Failed {
                message: r.fail,
                output: r.output,
            });
        }
        Ok(Ran {
            output: r.output,
            code: r.exit,
        })
    }
}

fn logger() -> (Log, Arc<Mutex<Vec<String>>>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let to = Arc::clone(&lines);
    let log = move |line: &str| to.lock().unwrap().push(line.to_string());
    (Arc::new(log), lines)
}

fn agent(runner: Arc<dyn Runner>, retries: u32, delay: Duration) -> AgentCommand {
    let compile = |p: &[&str]| p.iter().map(|p| Regex::new(p).unwrap()).collect();
    AgentCommand {
        argv: words(&["claude", "-p"]),
        runner,
        limit_patterns: compile(DEFAULT_LIMIT_PATTERNS),
        retries,
        retry_delay: delay,
        transient_patterns: compile(DEFAULT_TRANSIENT_PATTERNS),
        log: None,
        masker: Arc::new(Masker::new(&Secrets::default())),
    }
}

#[test]
fn agent_retries_match_go() {
    let cases: Vec<RunCase> = load("agent-run.json");
    assert!(cases.len() >= 20);
    for c in cases {
        let runner = Arc::new(Scripted {
            runs: c.runs,
            calls: AtomicUsize::new(0),
        });
        let (log, lines) = logger();
        let mut command = agent(runner.clone(), c.retries, Duration::from_millis(2));
        command.log = Some(log);
        let ended = command.run(&Cancel::new(), Path::new("/"), "지시");
        let (kind, error) = match &ended {
            Ok(_) => ("ok", String::new()),
            Err(e @ AgentError::UsageLimit { .. }) => ("limit", e.to_string()),
            Err(e @ AgentError::Budget { .. }) => ("budget", e.to_string()),
            Err(e @ AgentError::Failed { .. }) => ("failed", e.to_string()),
            Err(e @ AgentError::Stopped { .. }) => ("stopped", e.to_string()),
        };
        let answer = ended.as_ref().unwrap_or_else(|e| e.answer());
        assert_eq!((kind, error), (c.kind.as_str(), c.error), "{}", c.name);
        assert_eq!(runner.calls.load(Ordering::Relaxed), c.calls, "{}", c.name);
        assert_eq!(*lines.lock().unwrap(), c.logs, "{}", c.name);
        assert_eq!(answer.text, c.text, "{}", c.name);
        let usage = (answer.cost_micros, answer.turns, answer.model.as_str());
        let want = (c.cost_micros, c.turns, c.model.as_str());
        assert_eq!(usage, want, "{}", c.name);
    }
}

// --- 멈춤 ---

#[test]
fn cancel_takes_the_earliest_deadline_and_wakes_sleepers() {
    let hour = Duration::from_secs(3600);
    let cx = Cancel::new();
    assert_eq!(cx.reason(), None);
    assert_eq!(cx.sleep(Duration::from_millis(1)), Ok(()));

    // 부모의 상한을 넘지 않는다
    let over = cx.within(Duration::ZERO);
    assert_eq!(over.within(hour).reason(), Some(Stop::Deadline));
    assert_eq!(over.within(Duration::MAX).reason(), Some(Stop::Deadline));
    assert_eq!(over.sleep(Duration::ZERO), Err(Stop::Deadline));
    let soon = cx.within(Duration::from_millis(20));
    assert_eq!(soon.sleep(hour), Err(Stop::Deadline));
    assert_eq!(cx.reason(), None, "줄인 상한이 부모로 새지 않는다");

    // 신호는 사본과 자식이 함께 보고, 자고 있던 것도 바로 깬다
    let began = Instant::now();
    let child = cx.within(hour);
    let sleeper = thread::spawn(move || child.sleep(hour));
    thread::sleep(Duration::from_millis(20));
    cx.clone().stop();
    assert_eq!(sleeper.join().unwrap(), Err(Stop::Signal));
    assert!(began.elapsed() < Duration::from_secs(10));
    assert_eq!(over.reason(), Some(Stop::Signal), "둘 다면 신호다");
}

#[test]
fn agent_stops_while_waiting_to_retry() {
    let failed = ScriptedRun {
        output: "API Error: 529 overloaded".into(),
        exit: 1,
        fail: String::new(),
    };
    let runner = Arc::new(Scripted {
        runs: vec![failed],
        calls: AtomicUsize::new(0),
    });
    let command = agent(runner, 2, Duration::from_secs(3600));
    let cx = Cancel::new().within(Duration::from_millis(50));
    match command.run(&cx, Path::new("/"), "지시") {
        Err(AgentError::Stopped { why, answer }) => {
            assert_eq!(why, Stop::Deadline);
            assert_eq!(answer.text, "API Error: 529 overloaded");
        }
        other => panic!("{other:?}"),
    }
}

// --- 프로세스 ---

/// 셸이나 git이 뜻을 두는 글자가 든 값이다.
const TRICKY: &[&str] = &[
    "a b",
    "; echo x",
    "$(echo x)",
    "`echo x`",
    "$HOME",
    "\"'",
    "*",
    "줄\n바꿈",
    "\\n",
    "",
    "--help",
];

#[test]
fn arguments_reach_the_child_untouched() {
    let _one = alone();
    let cx = Cancel::new();
    let dir = Dir::new();

    // 셸이 아닌 printf가 받은 인자를 구분 글자를 붙여 그대로 낸다
    let mut argv = words(&["/usr/bin/printf", "%s\u{1f}"]);
    argv.extend(words(TRICKY));
    let ran = Host::default().run(&cx, dir.path(), Phase::Verify, &argv, "");
    let output = ran.unwrap().output;
    let got: Vec<&str> = output.split_terminator('\u{1f}').collect();
    assert_eq!(got, TRICKY);

    // 작업 폴더 이름과 이미지 이름이 docker까지 그대로 간다
    let fake = FakeDocker::new();
    for name in TRICKY.iter().filter(|n| !n.is_empty()) {
        let d = Docker::new(*name);
        let work = dir.path().join(name);
        let ran = d.run(&cx, &work, Phase::Verify, &words(TRICKY), "");
        assert_eq!(ran.unwrap().code, 0);
        let call = fake.calls().pop().unwrap();
        let mount = format!("{}:/work", work.display());
        assert!(has_run(&call, &["-v", &mount]), "{call:?}");
        let tail = &call[call.len() - TRICKY.len() - 1..];
        assert_eq!((tail[0].as_str(), &tail[1..]), (*name, &words(TRICKY)[..]));
    }
    drop(fake);

    // git에 넘긴 값도 그대로 돌아온다
    git::run(&cx, dir.path(), &["init", "-q", "repo"]).unwrap();
    let repo = dir.path().join("repo");
    for value in TRICKY {
        let set = format!("x.y={value}");
        let read = ["-c", &set, "config", "--null", "--get", "x.y"];
        let got = git::run(&cx, &repo, &read).unwrap();
        assert_eq!(got.trim_end_matches('\0'), *value);
    }
}

#[test]
fn host_reports_output_in_order_and_exit_code() {
    let _one = alone();
    let cx = Cancel::new();
    let dir = Dir::new();
    let sh = |script: &str, stdin: &str| {
        let argv = words(&["sh", "-c", script]);
        Host::default().run(&cx, dir.path(), Phase::Verify, &argv, stdin)
    };
    let ran = |output: &str, code| {
        Ok(Ran {
            output: output.into(),
            code,
        })
    };
    // 두 흐름을 번갈아 써도 나온 순서대로다
    let script = "for i in 1 2 3; do echo o$i; echo e$i >&2; done; cat; exit 3";
    assert_eq!(sh(script, "입력"), ran("o1\ne1\no2\ne2\no3\ne3\n입력", 3));
    assert_eq!(sh("pwd -P >/dev/null; kill -9 $$", ""), ran("", -1));
    // UTF-8이 아닌 바이트는 U+FFFD가 된다
    assert_eq!(sh(r"printf 'a\377b'", ""), ran("a\u{fffd}b", 0));
    // 파이프보다 큰 입력을 읽지 않고 끝나도, 다 되돌려 줘도 막히지 않는다
    let big = "가".repeat(1 << 20);
    assert_eq!(sh("exit 0", &big), ran("", 0));
    assert_eq!(sh("cat", &big), ran(&big, 0));

    let failed = |argv: &[&str], dir: &Path| {
        let ended = Host::default().run(&cx, dir, Phase::Verify, &words(argv), "");
        match ended {
            Err(RunnerError::Failed { message, .. }) => message,
            other => panic!("{argv:?}: {other:?}"),
        }
    };
    assert_eq!(failed(&[], dir.path()), "실행할 명령이 비어 있습니다");
    assert_eq!(
        failed(&["없는-명령-factory"], dir.path()),
        r#"exec: "없는-명령-factory": executable file not found in $PATH"#
    );
    assert_eq!(
        failed(&["/없는/명령"], dir.path()),
        "fork/exec /없는/명령: no such file or directory"
    );
    assert_eq!(
        failed(&["true"], Path::new("/없는-폴더")),
        "chdir /없는-폴더: no such file or directory"
    );
}

#[test]
fn stopped_command_is_not_a_failed_command() {
    let _one = alone();
    let dir = Dir::new();
    let run = |cx: &Cancel, script: &str| {
        let argv = words(&["sh", "-c", script]);
        Host::default().run(cx, dir.path(), Phase::Verify, &argv, "")
    };
    let stopped = |why, output: &str| {
        Err(RunnerError::Stopped {
            why,
            output: output.into(),
            leftover: String::new(),
        })
    };
    // 이미 멈췄으면 띄우지 않는다
    let cx = Cancel::new();
    cx.stop();
    assert_eq!(run(&cx, "touch started"), stopped(Stop::Signal, ""));
    assert!(!dir.path().join("started").exists());
    let ended = Host::default().run(&cx, dir.path(), Phase::Verify, &words(&["/없는/명령"]), "");
    assert_eq!(ended, stopped(Stop::Signal, ""), "띄우려고 했다");

    let began = Instant::now();
    let soon = Cancel::new().within(Duration::from_millis(500));
    let ended = run(&soon, "echo 앞; exec sleep 60");
    assert_eq!(ended, stopped(Stop::Deadline, "앞\n"));
    assert!(began.elapsed() < Duration::from_secs(8));

    // 스스로 실패로 끝났어도 그 사이에 멈춰야 했으면 멈춤이다. 출력을 쥔 자식이 상한을 넘기게 한다
    let soon = Cancel::new().within(Duration::from_millis(500));
    let ended = run(&soon, "sleep 2 & echo 앞; exit 1");
    assert_eq!(ended, stopped(Stop::Deadline, "앞\n"));
}

/// 끝낸 명령의 자식이 출력을 쥐고 있어도 10초까지만 기다린다. 두 갈래를 함께 돌려 한 번만 기다린다.
#[test]
fn grandchildren_holding_the_output_do_not_hang_the_run() {
    let _one = alone();
    let began = Instant::now();
    let run = |cx: Cancel, script: &'static str| {
        thread::spawn(move || {
            let argv = ["sh", "-c", script].map(OsString::from);
            proc::run(
                &cx,
                Spawn {
                    argv: &argv,
                    dir: None,
                    env: EnvPlan::default(),
                    stdin: b"",
                    streams: Streams::Merged,
                },
            )
        })
    };
    let soon = Cancel::new().within(Duration::from_millis(500));
    let killed = run(soon, "sleep 25 & echo 앞; wait");
    let succeeded = run(Cancel::new(), "sleep 25 & echo 앞");
    let failed = run(Cancel::new(), "sleep 25 & echo 앞; exit 4");
    let output = "앞\n".to_string();
    assert_eq!(
        killed.join().unwrap(),
        Err(ProcError::Stopped {
            why: Stop::Deadline,
            output: output.clone(),
        })
    );
    // 출력을 다 받지 못한 성공은 성공으로 치지 않는다. 실패로 끝난 명령은 종료 코드가 먼저다. 둘 다 Go와 같다
    assert_eq!(
        succeeded.join().unwrap(),
        Err(ProcError::Io {
            message: "exec: WaitDelay expired before I/O complete".into(),
            output: output.clone(),
        })
    );
    let failed = failed.join().unwrap().unwrap();
    assert_eq!((failed.code(), failed.output), (4, output));
    let took = began.elapsed();
    assert!((10..20).contains(&took.as_secs()), "{took:?}");
}

#[test]
fn git_errors_carry_the_command_and_its_output() {
    let _one = alone();
    let cx = Cancel::new();
    let dir = Dir::new();
    let at = dir.path();
    git::run(&cx, at, &["init", "-q", "."]).unwrap();
    let top = git::run(&cx, at, &["rev-parse", "--show-toplevel"]).unwrap();
    assert_eq!(Path::new(&top), at.canonicalize().unwrap());

    match git::run(&cx, at, &["rev-parse", "--verify", "없는-가지"]) {
        Err(CallError::Failed { message, output }) => {
            let want = format!("git rev-parse --verify 없는-가지: exit status 128: {output}");
            assert_eq!(message, want);
            assert!(!output.is_empty() && output.trim() == output, "{output:?}");
        }
        other => panic!("{other:?}"),
    }
    cx.stop();
    let ended = git::run(&cx, at, &["status"]);
    assert_eq!(ended, Err(CallError::Stopped(Stop::Signal)));

    // 다른 인덱스를 쓰면 저장소의 인덱스는 그대로다
    let cx = Cancel::new();
    std::fs::write(at.join("f"), "x").unwrap();
    let index = at.join(".git/other-index");
    git::run_index(&cx, at, &index, &["add", "f"]).unwrap();
    assert_eq!(git::run_index(&cx, at, &index, &["ls-files"]).unwrap(), "f");
    assert_eq!(git::run(&cx, at, &["ls-files"]).unwrap(), "");
}

// --- docker 대역 ---

/// PATH 맨 앞의 docker 대역이다. 받은 인자를 적고, 폴더에 둔 파일대로 움직인다.
/// - `fail`: 첫 인자가 이 글이면 1로 끝남. `fail-with`가 그때의 글
/// - `exit`: `run --rm`의 종료 코드
/// - `hang`: 있으면 `run --rm`이 끝나지 않음
struct FakeDocker {
    dir: Dir,
    path: OsString,
}

const FAKE: &str = r#"#!/bin/sh
d=$(dirname "$0")
{ printf '%s\037' "$@"; printf '\036'; } >> "$d/log"
if [ -f "$d/fail" ] && [ "$1" = "$(cat "$d/fail")" ]; then cat "$d/fail-with"; exit 1; fi
case "$1 $2" in
"run --rm")
  if [ -f "$d/hang" ]; then echo 도는 중; touch "$d/started"; exec sleep 60; fi
  cat; exit "$(cat "$d/exit" 2>/dev/null || echo 0)" ;;
"ps -aq") echo "버릴 글" >&2; echo "c1 c2" ;;
"network ls") echo n1 ;;
esac
exit 0
"#;

impl FakeDocker {
    /// `alone`을 쥔 채로 부른다.
    fn new() -> FakeDocker {
        use std::os::unix::fs::PermissionsExt;
        let dir = Dir::new();
        let file = dir.path().join("docker");
        std::fs::write(&file, FAKE).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var_os("PATH").unwrap();
        let mut front = dir.path().as_os_str().to_os_string();
        front.push(":");
        front.push(&path);
        std::env::set_var("PATH", front);
        FakeDocker { dir, path }
    }

    fn set(&self, name: &str, text: &str) {
        std::fs::write(self.dir.path().join(name), text).unwrap();
    }

    /// 부를 때마다의 인자 목록이다.
    fn calls(&self) -> Vec<Vec<String>> {
        let log = std::fs::read_to_string(self.dir.path().join("log")).unwrap_or_default();
        let calls = log.split_terminator('\u{1e}');
        calls
            .map(|c| c.split_terminator('\u{1f}').map(str::to_string).collect())
            .collect()
    }

    /// 컨테이너가 돌기 시작하면 멈춘다.
    fn stop_when_started(&self, cx: &Cancel) -> thread::JoinHandle<()> {
        let (started, cx) = (self.dir.path().join("started"), cx.clone());
        thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(20);
            while !started.exists() && Instant::now() < until {
                thread::sleep(Duration::from_millis(10));
            }
            cx.stop();
        })
    }
}

impl Drop for FakeDocker {
    fn drop(&mut self) {
        std::env::set_var("PATH", &self.path);
    }
}

fn allowlisted() -> Docker {
    Docker {
        agent_allow: words(&["api.example.com", "b.example.com"]),
        proxy_image: "proxy-img".into(),
        owner: "o1".into(),
        ..Docker::new("img")
    }
}

#[test]
fn docker_passes_stdin_and_exit_code() {
    let _one = alone();
    let fake = FakeDocker::new();
    let dir = Dir::new();
    let tree = dir.path().join("tree");
    let cx = Cancel::new();
    let argv = words(&["sh", "-c", "go test"]);
    // 허용 호스트가 있어도 검증 단계는 프록시 없이 닫힌 네트워크다
    let d = allowlisted();
    fake.set("exit", "3");
    let ran = d.run(&cx, &tree, Phase::Verify, &argv, "입력").unwrap();
    assert_eq!((ran.output.as_str(), ran.code), ("입력", 3));
    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let name = &calls[0][4];
    assert!(name.starts_with("factory-"), "{name}");
    assert_eq!(
        calls[0],
        docker_args(&d, name, &tree, Phase::Verify, &argv, None)
    );
    assert!(home_dir(&tree).is_dir());

    // 이름은 부를 때마다 다르다
    d.run(&cx, &tree, Phase::Verify, &argv, "").unwrap();
    assert_ne!(fake.calls()[1][4], *name);

    // 125는 컨테이너 안 명령이 아니라 docker 자신의 실패다
    fake.set("exit", "125");
    let ended = d.run(&cx, &tree, Phase::Verify, &argv, "Unable to find image\n");
    assert_eq!(
        ended,
        Err(RunnerError::Docker {
            message: "docker run 실패: Unable to find image".into(),
            output: "Unable to find image\n".into(),
        })
    );
}

#[test]
fn docker_refuses_before_calling_docker() {
    let _one = alone();
    let fake = FakeDocker::new();
    let dir = Dir::new();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    let mut odd = dir.path().as_os_str().to_os_string();
    odd.push(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"/\xff"));
    let img = Docker::new("img");
    let x = words(&["x"]);
    for (d, at, argv, want) in [
        (&img, dir.path(), &[][..], "실행할 명령이"),
        (&Docker::new(""), dir.path(), &x[..], "이미지가 정해지지"),
        (&img, &file.join("tree"), &x[..], "mkdir "),
        (&img, Path::new(&odd), &x[..], "UTF-8이 아닙니다"),
    ] {
        match d.run(&Cancel::new(), at, Phase::Verify, argv, "") {
            Err(RunnerError::Failed { message, .. }) => {
                assert!(message.contains(want), "{message}")
            }
            other => panic!("{want}: {other:?}"),
        }
    }
    assert!(fake.calls().is_empty());
}

/// 허용 목록이 있으면 에이전트는 바깥과 끊긴 네트워크에서 프록시를 거쳐 나가고, 끝나면 둘을 치운다.
#[test]
fn allowlist_opens_and_closes_the_proxy() {
    let _one = alone();
    let fake = FakeDocker::new();
    let dir = Dir::new();
    let d = allowlisted();
    let argv = words(&["agent"]);
    let ran = d.run(&Cancel::new(), dir.path(), Phase::Agent, &argv, "");
    assert_eq!(ran.unwrap().code, 0);
    let calls = fake.calls();
    assert_eq!(calls.len(), 7, "{calls:?}");
    let network = calls[0].last().unwrap().as_str();
    let id = network.strip_prefix("factory-net-").unwrap();
    let proxy = &*format!("factory-proxy-{id}");
    let label = "factory.owner=o1";
    let want: [&[&str]; 4] = [
        &["network", "create", "--internal", "--label", label, network],
        &[
            "run",
            "-d",
            "--name",
            proxy,
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--label",
            label,
            "-e",
            "ALLOW=api.example.com,b.example.com",
            "proxy-img",
        ],
        &["network", "connect", network, proxy],
        &["exec", proxy, "nc", "-z", "127.0.0.1", "8888"],
    ];
    assert_eq!(calls[..4], want);
    let via = Egress {
        network: network.into(),
        proxy: proxy.into(),
    };
    let name = &calls[4][4];
    assert_eq!(
        calls[4],
        docker_args(&d, name, dir.path(), Phase::Agent, &argv, Some(&via))
    );
    assert_eq!(calls[5..], cleanup(proxy, network));
    std::fs::remove_dir_all(home_dir(dir.path())).unwrap();
}

fn cleanup(proxy: &str, network: &str) -> [Vec<String>; 2] {
    [
        words(&["rm", "-f", proxy]),
        words(&["network", "rm", network]),
    ]
}

/// 네트워크를 만들지 못하면 컨테이너를 띄우지 않고 만들다 만 것을 치운다.
#[test]
fn failed_proxy_setup_cleans_up() {
    let _one = alone();
    let fake = FakeDocker::new();
    fake.set("fail", "network");
    fake.set("fail-with", "대역 실패\n");
    let dir = Dir::new();
    let tree = dir.path().join("tree");
    let argv = words(&["agent"]);
    let ended = allowlisted().run(&Cancel::new(), &tree, Phase::Agent, &argv, "");
    let calls = fake.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    let network = calls[0].last().unwrap();
    let id = network.strip_prefix("factory-net-").unwrap();
    assert_eq!(calls[1..], cleanup(&format!("factory-proxy-{id}"), network));
    // 치우지 못한 네트워크도 같은 오류에 붙는다
    let message = format!(
        "에이전트 네트워크 준비: docker network create --internal --label factory.owner=o1 {network}: \
         exit status 1: 대역 실패; docker network rm {network}: exit status 1: 대역 실패"
    );
    let output = String::new();
    assert_eq!(ended, Err(RunnerError::Docker { message, output }));
}

/// 다 쓴 네트워크를 치우지 못하면 실행 결과는 그대로 두고 알린다.
#[test]
fn cleanup_failure_is_reported_without_changing_the_result() {
    let _one = alone();
    let fake = FakeDocker::new();
    fake.set("fail", "rm");
    fake.set("fail-with", "대역 실패");
    let dir = Dir::new();
    let (log, lines) = logger();
    let d = Docker {
        log: Some(log),
        ..allowlisted()
    };
    let tree = dir.path().join("tree");
    let ran = d.run(&Cancel::new(), &tree, Phase::Agent, &words(&["a"]), "ok");
    assert_eq!(ran.unwrap().output, "ok");
    let lines = lines.lock().unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("에이전트 네트워크를 치우지 못함: docker rm -f factory-proxy-"));
}

#[test]
fn cancel_removes_container_and_network() {
    let _one = alone();
    let dir = Dir::new();
    let tree = dir.path().join("tree");
    let argv = words(&["agent"]);
    let fake = FakeDocker::new();
    fake.set("hang", "");

    let cx = Cancel::new();
    let began = Instant::now();
    let stopper = fake.stop_when_started(&cx);
    let ended = allowlisted().run(&cx, &tree, Phase::Agent, &argv, "");
    stopper.join().unwrap();
    assert!(began.elapsed() < Duration::from_secs(20));
    assert_eq!(
        ended,
        Err(RunnerError::Stopped {
            why: Stop::Signal,
            output: "도는 중\n".into(),
            leftover: String::new(),
        })
    );
    let calls = fake.calls();
    let network = calls[0].last().unwrap();
    let id = network.strip_prefix("factory-net-").unwrap();
    let name = calls[4][4].as_str();
    // 컨테이너가 붙어 있으면 네트워크를 지우지 못하므로 컨테이너가 먼저다
    let mut want = vec![words(&["kill", name]), words(&["rm", "-f", name])];
    want.extend(cleanup(&format!("factory-proxy-{id}"), network));
    assert_eq!(calls[5..], want);
}

/// 멈추면서 치우지 못한 것은 멈춘 까닭에 붙고, 이미 없는 컨테이너는 남은 것으로 치지 않는다.
#[test]
fn leftovers_are_attached_to_the_stop() {
    let _one = alone();
    let dir = Dir::new();
    let tree = dir.path().join("tree");
    for (text, left) in [
        ("데몬이 답하지 않음", true),
        ("Error response from daemon: No such container: x", false),
        ("removal of container x is already in progress", false),
    ] {
        let fake = FakeDocker::new();
        fake.set("hang", "");
        fake.set("fail", "rm");
        fake.set("fail-with", text);
        let cx = Cancel::new();
        let stopper = fake.stop_when_started(&cx);
        let ended = Docker::new("img").run(&cx, &tree, Phase::Verify, &words(&["x"]), "");
        stopper.join().unwrap();
        let name = fake.calls()[0][4].clone();
        let want = match left {
            true => format!("docker rm -f {name}: exit status 1: {text}"),
            false => String::new(),
        };
        match ended {
            Err(RunnerError::Stopped { why, leftover, .. }) => {
                assert_eq!((why, leftover), (Stop::Signal, want));
            }
            other => panic!("{other:?}"),
        }
    }
}

/// 멈춘 에이전트가 남긴 것은 진행 로그로 알린다.
#[test]
fn agent_logs_what_a_stop_left_behind() {
    struct Stuck;
    impl Runner for Stuck {
        fn run(
            &self,
            _: &Cancel,
            _: &Path,
            _: Phase,
            _: &[String],
            _: &str,
        ) -> Result<Ran, RunnerError> {
            Err(RunnerError::Stopped {
                why: Stop::Signal,
                output: r#"{"result":"끝","total_cost_usd":0.5}"#.into(),
                leftover: "네트워크 n1".into(),
            })
        }
    }
    let (log, lines) = logger();
    let mut command = agent(Arc::new(Stuck), 0, Duration::ZERO);
    command.log = Some(log);
    let ended = command.run(&Cancel::new(), Path::new("/"), "");
    let Err(AgentError::Stopped { why, answer }) = ended else {
        panic!("{ended:?}");
    };
    assert_eq!((why, answer.cost_micros), (Stop::Signal, 500_000));
    let lines = lines.lock().unwrap();
    assert_eq!(*lines, ["멈춘 에이전트를 다 치우지 못함: 네트워크 n1"]);
}

#[test]
fn sweep_removes_only_its_own() {
    let _one = alone();
    let fake = FakeDocker::new();
    let cx = Cancel::new();
    Docker::new("img").sweep(&cx).unwrap();
    assert!(
        fake.calls().is_empty(),
        "표가 없으면 아무것도 지우지 않는다"
    );

    let d = allowlisted();
    d.sweep(&cx).unwrap();
    let filter = "label=factory.owner=o1";
    // ps가 한 줄에 낸 "c1 c2"는 ID 두 개로 나뉘고, 표준 오류의 글은 ID로 읽지 않는다
    let want: [&[&str]; 4] = [
        &["ps", "-aq", "--filter", filter],
        &["rm", "-f", "c1", "c2"],
        &["network", "ls", "-q", "--filter", filter],
        &["network", "rm", "n1"],
    ];
    assert_eq!(fake.calls(), want);

    fake.set("fail-with", "");
    for first in ["ps", "rm", "network"] {
        fake.set("fail", first);
        let e = d.sweep(&cx).unwrap_err().to_string();
        assert!(e.starts_with(&format!("docker {first} ")), "{e}");
    }
}

/// 진짜 docker로 검증 컨테이너에 바깥으로 나가는 길이 없는지 본다. 바깥에 요청을 보내지 않고 네트워크 장치만 센다.
/// `FACTORY_DOCKER_IMAGE`(셸과 `ls`가 있는 이미지)를 줄 때만 돈다.
/// docker가 가상 머신에서 돌면 `TMPDIR`을 그 가상 머신과 함께 쓰는 폴더로 준다. 아니면 작업 폴더가 빈 폴더로 붙는다.
#[test]
fn verify_container_cannot_reach_the_network() {
    let Ok(image) = std::env::var("FACTORY_DOCKER_IMAGE") else {
        eprintln!("FACTORY_DOCKER_IMAGE가 없어 진짜 docker로 보지 않음");
        return;
    };
    let _one = alone();
    let dir = Dir::new();
    let tree = dir.path().join("tree");
    std::fs::create_dir(&tree).unwrap();
    let d = Docker::new(image);
    let devices = |phase| {
        let argv = words(&["sh", "-c", "ls /sys/class/net; echo x > made"]);
        let ran = d.run(&Cancel::new(), &tree, phase, &argv, "").unwrap();
        assert_eq!(ran.code, 0, "{}", ran.output);
        ran.output.contains("eth0")
    };
    // 준비 단계에는 있어야 검증 단계에 없다는 답을 믿을 수 있다
    assert!(devices(Phase::Setup));
    assert!(!devices(Phase::Verify));
    assert_eq!(std::fs::read_to_string(tree.join("made")).unwrap(), "x\n");

    // 멈추면 컨테이너가 남지 않는다
    let d = Docker {
        owner: format!("test-{}", std::process::id()),
        ..d
    };
    let cx = Cancel::new().within(Duration::from_secs(3));
    let argv = words(&["sh", "-c", "sleep 60"]);
    match d.run(&cx, &tree, Phase::Verify, &argv, "") {
        Err(RunnerError::Stopped { why, leftover, .. }) => {
            assert_eq!((why, leftover.as_str()), (Stop::Deadline, ""));
        }
        other => panic!("{other:?}"),
    }
    let filter = format!("label=factory.owner={}", d.owner);
    let argv = words(&["docker", "ps", "-aq", "--filter", &filter]);
    let left = Host::default().run(&Cancel::new(), &tree, Phase::Verify, &argv, "");
    assert_eq!(left.unwrap().output, "");
}

/// 오류에 싣는 출력은 가린 뒤에 자른다. 먼저 자르면 자르는 자리에 걸린 비밀값의 뒤 조각이 남는다. Go `TestRun_ErrorTailIsRedactedBeforeCut`.
#[test]
fn agent_error_tail_is_masked_before_cut() {
    const SECRET: &str = "Zq7!Xv9#Kp2$Lm4&Rt6*"; // 채우는 글자와 겹치지 않는 가짜 값
    const TAIL: usize = 2000;
    let secrets: Secrets = [("KEY".to_string(), SECRET.to_string())]
        .into_iter()
        .collect();
    let masker = Arc::new(Masker::new(&secrets));
    // 먼저 자르면 비밀값의 뒤 `keep`바이트가 남는 출력
    let straddling =
        |keep: usize| format!("{}{SECRET}{}", "x".repeat(100), "y".repeat(TAIL - keep));
    let cut = |s: String| s[s.len().saturating_sub(TAIL)..].to_string();
    let masked = |s: &str| s.replace(SECRET, "***");
    let mut rows = vec![
        (format!("실패 {SECRET} 끝"), "실패 *** 끝".to_string()),
        (
            format!(" {}{}\n", "x".repeat(100), "y".repeat(TAIL)),
            "y".repeat(TAIL),
        ),
    ];
    // 경계가 값의 앞, 가운데, 뒤
    for keep in [SECRET.len() - 1, SECRET.len() / 2, 1] {
        let out = straddling(keep);
        let want = cut(masked(&out));
        rows.push((out, want));
    }
    for (output, want) in rows {
        let runs = vec![ScriptedRun {
            output,
            exit: 1,
            fail: String::new(),
        }];
        let mut command = agent(
            Arc::new(Scripted {
                runs,
                calls: AtomicUsize::new(0),
            }),
            0,
            Duration::ZERO,
        );
        command.masker = Arc::clone(&masker);
        let ended = command.run(&Cancel::new(), Path::new("/"), "지시");
        let Err(error) = ended else {
            panic!("실패한 명령이 성공으로 끝남");
        };
        let error = error.to_string();
        let got = error.split_once("끝났습니다: ").expect(&error).1;
        assert_eq!(got, want);
        assert!(!got.contains(|c| "ZqXvKpLmRt!#$&".contains(c)), "{got}");
    }
}
