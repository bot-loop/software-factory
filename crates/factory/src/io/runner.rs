//! 준비, 에이전트, 검증 명령을 이 컴퓨터에서 그대로 또는 컨테이너 안에서 돌린다. Go `internal/runner`.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use super::proc::{self, CallError, EnvPlan, ProcError, Program, Spawn, Streams, KILL_WAIT};
use super::Log;
use crate::roles::{Cancel, Phase, Ran, Runner, RunnerError};

/// 검증 단계에 넣는 환경변수다. 언어 도구가 빠진 의존성이나 툴체인을 네트워크로 받으려 하지 않고 바로 실패하게 한다.
/// 의존성은 준비 단계에서만 받는다. Docker는 검증 단계의 네트워크가 이미 닫혀 있어 실패 문구가 분명해지는 효과다.
pub const OFFLINE_ENV: &[(&str, &str)] = &[
    ("GOTOOLCHAIN", "local"),
    ("GOPROXY", "off"),
    ("CARGO_NET_OFFLINE", "true"),
    ("npm_config_offline", "true"),
    ("PIP_NO_INDEX", "1"),
];

const CONTAINER_WORK: &str = "/work";
const CONTAINER_HOME: &str = "/home/agent";
const PROXY_PORT: &str = "8888";
const OWNER_LABEL: &str = "factory.owner";

/// 격리 없이 이 컴퓨터에서 돌린다. 이 프로세스의 환경변수에서 `drop`에 적은 이름만 빼고 넘긴다.
/// 명령은 이 컴퓨터 사용자 권한으로 돌아서 같은 사용자의 비밀값을 막지 못한다: 이 프로세스가 시작할 때 받은 환경,
/// 파일 시스템, 로그인 정보(키체인, gh 로그인)를 읽을 수 있다.
/// 이름 지우기는 테스트가 환경변수를 찍거나 로그에 남기는 식으로 실수로 새는 경우를 줄이는 장치다.
#[derive(Clone, Debug, Default)]
pub struct Host {
    /// 자식 프로세스에 넘기지 않을 환경변수 이름
    pub drop: Vec<String>,
    /// `drop`에 있어도 에이전트 단계에는 넘길 이름
    pub agent_keep: Vec<String>,
    /// 검증 단계에 `OFFLINE_ENV`를 넣는다. 네트워크를 막지 못해, 검증 명령이 의존성을 받아 통과하는 일을 이것으로 줄인다
    pub offline: bool,
}

/// 호스트에서 도는 명령의 환경변수다. 사용자가 `GOPROXY` 등을 따로 적어 두었어도 `offline`이면 검증 단계에서는 끈다.
pub fn host_env(h: &Host, phase: Phase) -> EnvPlan {
    let kept = |name: &String| phase == Phase::Agent && h.agent_keep.contains(name);
    let offline = h.offline && phase == Phase::Verify;
    let set = if offline { OFFLINE_ENV } else { &[] };
    EnvPlan {
        without: h.drop.iter().filter(|n| !kept(n)).cloned().collect(),
        set: set.iter().map(|(n, v)| ((*n).into(), v.into())).collect(),
    }
}

impl Runner for Host {
    fn run(
        &self,
        cx: &Cancel,
        dir: &Path,
        phase: Phase,
        argv: &[String],
        stdin: &str,
    ) -> Result<Ran, RunnerError> {
        refuse_empty(argv)?;
        let argv: Vec<_> = argv.iter().map(Into::into).collect();
        let ended = proc::run(
            cx,
            Spawn {
                argv: &argv,
                dir: Some(dir),
                env: host_env(self, phase),
                stdin: stdin.as_bytes(),
                streams: Streams::Merged,
            },
        );
        settle(cx, ended)
    }
}

fn failed(message: impl Into<String>) -> RunnerError {
    RunnerError::Failed {
        message: message.into(),
        output: String::new(),
    }
}

fn refuse_empty(argv: &[String]) -> Result<(), RunnerError> {
    if argv.is_empty() {
        return Err(failed("실행할 명령이 비어 있습니다"));
    }
    Ok(())
}

/// 끝난 프로세스를 결과로 바꾼다. 멈춰야 하는 때에 끝난 명령은 스스로 끝났어도 멈춤으로 본다.
/// 멈춤을 명령의 실패로 읽으면 이어 갈 실행이 검증 실패로 닫힌다.
fn settle(cx: &Cancel, ended: Result<proc::Exit, ProcError>) -> Result<Ran, RunnerError> {
    let stopped = |why, output| RunnerError::Stopped {
        why,
        output,
        leftover: String::new(),
    };
    match (ended, cx.reason()) {
        (Err(ProcError::Stopped { why, output }), _) => Err(stopped(why, output)),
        (Ok(exit), Some(why)) => Err(stopped(why, exit.output)),
        (Err(ProcError::Io { output, .. }), Some(why)) => Err(stopped(why, output)),
        (Ok(exit), None) => Ok(Ran {
            code: exit.code(),
            output: exit.output,
        }),
        (Err(ProcError::Io { message, output }), None) => {
            Err(RunnerError::Failed { message, output })
        }
        (Err(ProcError::Spawn(message)), _) => Err(failed(message)),
    }
}

/// 명령마다 새 컨테이너에서 돌린다. 작업 폴더만 `/work`로 보이고, 이 컴퓨터의 다른 파일과 환경변수는 보이지 않는다.
#[derive(Clone)]
pub struct Docker {
    pub image: String,
    /// 예: 4g
    pub memory: String,
    /// 예: 2
    pub cpus: String,
    /// 에이전트 단계에 네트워크를 전부 열지
    pub agent_network: bool,
    /// 에이전트 단계에만 넘길 환경변수 이름. 값은 docker가 이 프로세스의 환경에서 읽는다
    pub agent_env: Vec<String>,
    /// 있으면 에이전트 단계는 바깥과 끊긴 네트워크에서 돌고, 프록시를 거쳐 이 호스트들의 443 포트로만 나간다
    pub agent_allow: Vec<String>,
    /// `images/proxy`로 만든 이미지
    pub proxy_image: String,
    /// 있으면 만드는 컨테이너와 네트워크에 표를 붙인다. `sweep`이 이 표로 죽은 실행이 남긴 것을 찾는다
    pub owner: String,
    /// 컨테이너 안에서 쓸 `사용자:그룹` 번호. `new`가 이 프로세스의 것으로 채운다
    pub user: String,
    /// 치우지 못한 프록시와 네트워크를 알린다
    pub log: Option<Log>,
}

/// 에이전트 컨테이너 하나를 위해 잠깐 만드는 네트워크와 프록시다.
#[derive(Clone, Debug)]
pub struct Egress {
    pub network: String,
    pub proxy: String,
}

/// docker 명령의 인자다. 환경변수는 이름만 넘겨 값이 명령줄에 남지 않게 한다.
/// `via`가 있으면 그 네트워크에 붙이고 프록시 주소를 환경변수로 준다.
pub fn docker_args(
    d: &Docker,
    name: &str,
    dir: &Path,
    phase: Phase,
    argv: &[String],
    via: Option<&Egress>,
) -> Vec<String> {
    let open = phase == Phase::Setup || (phase == Phase::Agent && d.agent_network);
    let network = match via {
        Some(via) => via.network.as_str(),
        None if open => "bridge",
        None => "none",
    };
    let work = format!("{}:{CONTAINER_WORK}", dir.display());
    let home = format!("{}:{CONTAINER_HOME}", home_dir(dir).display());
    let home_env = format!("HOME={CONTAINER_HOME}");
    let mut args = strings(&["run", "--rm", "-i", "--name", name]);
    args.extend(strings(&["--network", network]));
    args.extend(strings(&["--cap-drop", "ALL"]));
    args.extend(strings(&["--security-opt", "no-new-privileges"]));
    args.extend(strings(&["--pids-limit", "1024"]));
    args.extend(strings(&["--user", &d.user]));
    args.extend(strings(&["-v", &work, "-v", &home]));
    args.extend(strings(&["-w", CONTAINER_WORK, "-e", &home_env]));
    args.extend(d.label());
    for (option, value) in [("--memory", &d.memory), ("--cpus", &d.cpus)] {
        if !value.is_empty() {
            args.extend(strings(&[option, value]));
        }
    }
    let mut env = Vec::new();
    if phase == Phase::Agent {
        env.extend(d.agent_env.iter().cloned());
    }
    if phase == Phase::Verify {
        env.extend(OFFLINE_ENV.iter().map(|(n, v)| format!("{n}={v}")));
    }
    if let Some(via) = via {
        let names = ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"];
        env.extend(names.map(|n| format!("{n}=http://{}:{PROXY_PORT}", via.proxy)));
    }
    args.extend(env.into_iter().flat_map(|e| ["-e".to_string(), e]));
    args.push(d.image.clone());
    args.extend_from_slice(argv);
    args
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

/// `dir`에서 도는 컨테이너의 HOME으로 쓸 폴더다. 준비 단계에서 받은 의존성 캐시가 여기 남는다.
pub fn home_dir(dir: &Path) -> PathBuf {
    let mut home = clean(dir);
    home.as_mut_os_string().push(".home");
    home
}

/// Go `filepath.Clean`이다. 링크를 보지 않고 글로만 줄인다.
pub(super) fn clean(dir: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in dir.components() {
        match part {
            Component::ParentDir if clean.file_name().is_some() => {
                clean.pop();
            }
            Component::ParentDir if clean.has_root() => {}
            Component::CurDir => {}
            part => clean.push(part),
        }
    }
    if clean.as_os_str().is_empty() {
        clean.push(".");
    }
    clean
}

/// 다른 실행의 것과 겹치지 않을 이름 조각이다. 짐작하기 어려워야 하는 값은 아니다.
pub(super) fn unique() -> String {
    let part = || RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", part(), part())
}

/// docker를 부르고 출력을 돌려준다.
fn docker(cx: &Cancel, args: &[&str], streams: Streams) -> Result<String, CallError> {
    let env = EnvPlan::default();
    proc::call(cx, Program::Docker, args, None, env, streams)
}

/// 멈춘 뒤에도 끝까지 돌아야 하는 치우기다. 모두 부르고 실패한 것의 글을 모은다.
fn clean_up(calls: &[&[&str]]) -> Vec<String> {
    let cx = Cancel::new();
    let ended = calls.iter().map(|args| docker(&cx, args, Streams::Merged));
    ended
        .filter_map(|r| r.err())
        .map(|e| e.to_string())
        .collect()
}

impl Egress {
    fn close(&self) -> Vec<String> {
        clean_up(&[
            &["rm", "-f", &self.proxy],
            &["network", "rm", &self.network],
        ])
    }
}

/// 멈추면서 컨테이너를 없앤다. docker 명령만 죽이면 컨테이너는 계속 돈다.
/// `--rm`이 먼저 지웠거나 지우는 중이면 두 명령이 실패하는데 그것은 남은 것이 아니다.
fn remove_container(name: &str) -> Vec<String> {
    let killed = clean_up(&[&["kill", name]]);
    let removed = clean_up(&[&["rm", "-f", name]]);
    let gone = |e: &String| e.contains("No such container") || e.contains("already in progress");
    if removed.iter().all(gone) {
        return Vec::new();
    }
    killed.into_iter().chain(removed).collect()
}

impl Docker {
    /// 이미지만 정한 것. 네트워크는 닫혀 있고 상한과 표는 없다.
    pub fn new(image: impl Into<String>) -> Docker {
        let user = rustix::process::getuid().as_raw();
        let group = rustix::process::getgid().as_raw();
        Docker {
            image: image.into(),
            memory: String::new(),
            cpus: String::new(),
            agent_network: false,
            agent_env: Vec::new(),
            agent_allow: Vec::new(),
            proxy_image: String::new(),
            owner: String::new(),
            user: format!("{user}:{group}"),
            log: None,
        }
    }

    fn label(&self) -> Vec<String> {
        if self.owner.is_empty() {
            return Vec::new();
        }
        strings(&["--label", &format!("{OWNER_LABEL}={}", self.owner)])
    }

    /// 같은 `owner`로 만든 컨테이너와 네트워크를 지운다. 받을 수 없는 신호로 죽은 실행이 남긴 것을 치운다.
    /// 같은 `owner`의 실행이 돌고 있지 않을 때만 부른다.
    pub fn sweep(&self, cx: &Cancel) -> Result<(), CallError> {
        if self.owner.is_empty() {
            return Ok(());
        }
        let filter = format!("label={OWNER_LABEL}={}", self.owner);
        let kinds: [(&[&str], &[&str]); 2] = [
            (&["ps", "-aq", "--filter", &filter], &["rm", "-f"]),
            (
                &["network", "ls", "-q", "--filter", &filter],
                &["network", "rm"],
            ),
        ];
        for (list, remove) in kinds {
            let ids = docker(cx, list, Streams::StdoutOnly)?;
            if !ids.is_empty() {
                let ids = ids.split_whitespace();
                let args: Vec<&str> = remove.iter().copied().chain(ids).collect();
                docker(cx, &args, Streams::Merged)?;
            }
        }
        Ok(())
    }

    /// 바깥과 끊긴 네트워크를 만들고, 바깥과 그 네트워크에 모두 붙은 프록시를 띄운다. 실패하면 만들다 만 것을 치운다.
    fn open_egress(&self, cx: &Cancel) -> Result<Egress, RunnerError> {
        let id = unique();
        let e = Egress {
            network: format!("factory-net-{id}"),
            proxy: format!("factory-proxy-{id}"),
        };
        self.start_proxy(cx, &e).map_err(|err| {
            let leftover = e.close().join("; ");
            match err {
                CallError::Stopped(why) => RunnerError::Stopped {
                    why,
                    output: String::new(),
                    leftover,
                },
                CallError::Failed { message, .. } => {
                    let parts = [message, leftover].into_iter().filter(|p| !p.is_empty());
                    let why = parts.collect::<Vec<_>>().join("; ");
                    RunnerError::Docker {
                        message: format!("에이전트 네트워크 준비: {why}"),
                        output: String::new(),
                    }
                }
            }
        })?;
        Ok(e)
    }

    fn start_proxy(&self, cx: &Cancel, e: &Egress) -> Result<(), CallError> {
        let label = self.label();
        let label: Vec<&str> = label.iter().map(String::as_str).collect();
        let allow = format!("ALLOW={}", self.agent_allow.join(","));
        let mut network = vec!["network", "create", "--internal"];
        network.extend(&label);
        network.push(&e.network);
        let mut proxy = vec!["run", "-d", "--name", &e.proxy, "--cap-drop", "ALL"];
        proxy.extend(["--security-opt", "no-new-privileges"]);
        proxy.extend(&label);
        proxy.extend(["-e", &allow, &self.proxy_image]);
        docker(cx, &network, Streams::Merged)?;
        docker(cx, &proxy, Streams::Merged)?;
        let connect = ["network", "connect", &e.network, &e.proxy];
        docker(cx, &connect, Streams::Merged)?;

        let until = Instant::now() + KILL_WAIT;
        let probe = ["exec", &e.proxy, "nc", "-z", "127.0.0.1", PROXY_PORT];
        loop {
            match docker(cx, &probe, Streams::Merged) {
                Ok(_) => return Ok(()),
                Err(CallError::Failed { output, .. }) if Instant::now() > until => {
                    return Err(CallError::Failed {
                        message: "프록시가 뜨지 않았습니다".into(),
                        output,
                    });
                }
                Err(CallError::Failed { .. }) => {
                    let paused = cx.sleep(Duration::from_millis(200));
                    paused.map_err(CallError::Stopped)?;
                }
                Err(stopped) => return Err(stopped),
            }
        }
    }

    /// 컨테이너 하나를 띄우고 끝날 때까지 기다린다. 멈추면 컨테이너를 없앤다.
    fn run_container(
        &self,
        cx: &Cancel,
        dir: &Path,
        phase: Phase,
        argv: &[String],
        stdin: &str,
        via: Option<&Egress>,
    ) -> Result<Ran, RunnerError> {
        let name = format!("factory-{}", unique());
        let args = docker_args(self, &name, dir, phase, argv, via);
        let ended = proc::run(
            cx,
            Spawn {
                argv: &proc::program(Program::Docker, &args),
                dir: None,
                env: EnvPlan::default(),
                stdin: stdin.as_bytes(),
                streams: Streams::Merged,
            },
        );
        match settle(cx, ended) {
            Err(RunnerError::Stopped { why, output, .. }) => Err(RunnerError::Stopped {
                why,
                output,
                leftover: remove_container(&name).join("; "),
            }),
            // docker 자신의 실패 (이미지 없음, 데몬 꺼짐 등)
            Ok(ran) if ran.code == 125 => Err(RunnerError::Docker {
                message: format!("docker run 실패: {}", ran.output.trim()),
                output: ran.output,
            }),
            ended => ended,
        }
    }
}

impl Runner for Docker {
    fn run(
        &self,
        cx: &Cancel,
        dir: &Path,
        phase: Phase,
        argv: &[String],
        stdin: &str,
    ) -> Result<Ran, RunnerError> {
        refuse_empty(argv)?;
        if self.image.is_empty() {
            return Err(failed("컨테이너 이미지가 정해지지 않았습니다"));
        }
        let home = home_dir(dir);
        if dir.to_str().is_none() {
            // docker에 넘기는 인자는 글이라 다른 폴더가 붙는다
            let dir = dir.display();
            return Err(failed(format!("작업 폴더 이름이 UTF-8이 아닙니다: {dir}")));
        }
        std::fs::create_dir_all(&home).map_err(|e| {
            let home = home.to_string_lossy();
            failed(gocompat::gofmt::path_error("mkdir", &home, &e))
        })?;
        if phase != Phase::Agent || self.agent_allow.is_empty() {
            return self.run_container(cx, dir, phase, argv, stdin, None);
        }
        let via = self.open_egress(cx)?;
        let mut ended = self.run_container(cx, dir, phase, argv, stdin, Some(&via));
        let left = via.close().join("\n");
        if left.is_empty() {
            return ended;
        }
        match &mut ended {
            Err(RunnerError::Stopped { leftover, .. }) => add_note(leftover, &left),
            Err(RunnerError::Docker { message, .. } | RunnerError::Failed { message, .. }) => {
                add_note(message, &left);
            }
            // 명령은 끝까지 돌았으므로 결과를 그대로 두고 알리기만 한다
            Ok(_) => {
                if let Some(log) = &self.log {
                    log(&format!("에이전트 네트워크를 치우지 못함: {left}"));
                }
            }
        }
        ended
    }
}

fn add_note(to: &mut String, note: &str) {
    if !to.is_empty() {
        to.push_str("; ");
    }
    to.push_str(note);
}
