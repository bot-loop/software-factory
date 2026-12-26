//! 자식 프로세스를 띄우는 유일한 곳(`tests/boundary.rs`의 `only_proc_spawns`). 인자는 셸을 거치지 않는다.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use gocompat::gofmt::{path_error, quote};

use crate::judge::address::strip_userinfo;
use crate::roles::{Cancel, Stop};

/// 끝난 프로세스의 자식이 출력을 쥐고 있을 때 기다리는 상한이다. Go의 `WaitDelay`와 같은 값이다.
pub const KILL_WAIT: Duration = Duration::from_secs(10);

/// 끝났는지 보는 가장 긴 간격이다.
const POLL: Duration = Duration::from_millis(20);

/// 이름이 정해진 프로그램은 여기 있는 것뿐이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    Git,
    Docker,
}

impl Program {
    fn name(self) -> &'static str {
        match self {
            Program::Git => "git",
            Program::Docker => "docker",
        }
    }
}

pub fn program<S: AsRef<OsStr>>(p: Program, args: &[S]) -> Vec<OsString> {
    let args = args.iter().map(|a| a.as_ref().to_os_string());
    std::iter::once(p.name().into()).chain(args).collect()
}

/// 자식에게 넘길 환경변수. 기본값은 이 프로세스의 것을 그대로 넘긴다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvPlan {
    /// 넘기지 않을 이름
    pub without: Vec<String>,
    /// 덮어쓰거나 더할 값
    pub set: Vec<(String, OsString)>,
}

impl EnvPlan {
    /// `environ`에서 넘기지 않을 이름을 빼고 값을 더한 것이다.
    pub fn apply(
        &self,
        environ: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Vec<(OsString, OsString)> {
        let set = self.set.iter();
        let replaced = |name: &OsStr| set.clone().any(|(n, _)| name == n.as_str());
        let dropped = |name: &OsStr| self.without.iter().any(|n| name == n.as_str());
        let kept = environ
            .into_iter()
            .filter(|(name, _)| !dropped(name) && !replaced(name));
        kept.chain(set.clone().map(|(n, v)| (n.into(), v.clone())))
            .collect()
    }
}

/// 표준 출력과 표준 오류를 받는 방법이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Streams {
    /// 한 파이프로 받아 나온 순서대로 합친다
    Merged,
    /// 표준 오류는 버린다
    StdoutOnly,
}

pub struct Spawn<'a> {
    /// `argv[0]`이 프로그램이다
    pub argv: &'a [OsString],
    pub dir: Option<&'a Path>,
    pub env: EnvPlan,
    pub stdin: &'a [u8],
    pub streams: Streams,
}

/// 끝까지 돈 프로세스. UTF-8이 아닌 출력은 U+FFFD로 바꾼 것이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    pub output: String,
    status: ExitStatus,
}

impl Exit {
    /// 종료 코드. 신호로 죽었으면 -1이다.
    pub fn code(&self) -> i32 {
        self.status.code().unwrap_or(-1)
    }

    /// Go `ProcessState.String`과 같은 글이다.
    pub fn ended(&self) -> String {
        let Some(signal) = self.status.signal() else {
            return format!("exit status {}", self.code());
        };
        let name = match signal {
            1 => "hangup",
            2 => "interrupt",
            6 => "aborted",
            9 => "killed",
            11 => "segmentation fault",
            13 => "broken pipe",
            15 => "terminated",
            n => return format!("signal: signal {n}"),
        };
        format!("signal: {name}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcError {
    /// 프로그램이 없거나 띄우지 못함
    Spawn(String),
    /// 신호나 상한으로 끝냄. 그때까지의 출력을 함께 준다
    Stopped { why: Stop, output: String },
    /// 돌던 프로세스와 주고받지 못함
    Io { message: String, output: String },
}

impl fmt::Display for ProcError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ProcError::Spawn(message) | ProcError::Io { message, .. } => f.write_str(message),
            ProcError::Stopped { why, .. } => why.fmt(f),
        }
    }
}

impl std::error::Error for ProcError {}

/// 띄우고 끝날 때까지 기다린다. 멈춰야 하면 직접 띄운 프로세스에 `SIGKILL`을 보낸다.
/// 손자 프로세스가 출력을 쥐고 있으면 `KILL_WAIT`까지만 기다리고 손자는 끝내지 않는다.
pub fn run(cx: &Cancel, s: Spawn) -> Result<Exit, ProcError> {
    if let Some(why) = cx.reason() {
        let output = String::new();
        return Err(ProcError::Stopped { why, output });
    }
    let (mut child, pipes) = spawn(&s)?;
    let waited = wait(cx, &mut child);
    let (output, drained) = pipes.finish();
    let failed = |message: String, output: String| ProcError::Io { message, output };
    match waited {
        Ok(Ended::Stopped(why)) => Err(ProcError::Stopped { why, output }),
        // 명령이 실패로 끝났으면 그 종료 코드가 먼저다
        Ok(Ended::Exited(status)) => match drained {
            Err(why) if status.success() => Err(failed(why, output)),
            _ => Ok(Exit { output, status }),
        },
        Err(e) => Err(failed(
            format!("자식 프로세스를 기다리지 못함: {e}"),
            output,
        )),
    }
}

enum Ended {
    Exited(ExitStatus),
    Stopped(Stop),
}

fn wait(cx: &Cancel, child: &mut Child) -> io::Result<Ended> {
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Ended::Exited(status));
        }
        if let Err(why) = cx.sleep(pause) {
            child.kill()?;
            child.wait()?;
            return Ok(Ended::Stopped(why));
        }
        pause = (pause * 2).min(POLL);
    }
}

/// 파이프를 만들고 띄우는 동안 쥔다. macOS는 파이프를 만든 뒤에 close-on-exec를 걸어서,
/// 그 사이에 다른 스레드가 띄운 자식이 파이프를 물려받으면 출력이 끝나지 않는다.
static SPAWNING: Mutex<()> = Mutex::new(());

fn spawn(s: &Spawn) -> Result<(Child, Pipes), ProcError> {
    let Some((name, args)) = s.argv.split_first() else {
        return Err(ProcError::Spawn("실행할 명령이 비어 있습니다".into()));
    };
    let mut cmd = Command::new(name);
    cmd.args(args).stdin(Stdio::piped());
    if let Some(dir) = s.dir {
        cmd.current_dir(dir);
    }
    if s.env != EnvPlan::default() {
        cmd.env_clear().envs(s.env.apply(std::env::vars_os()));
    }
    let _one = SPAWNING.lock().unwrap_or_else(PoisonError::into_inner);
    let (reader, writer) = io::pipe().map_err(|e| ProcError::Spawn(format!("pipe: {e}")))?;
    match s.streams {
        Streams::StdoutOnly => cmd.stderr(Stdio::null()),
        Streams::Merged => {
            let both = writer.try_clone();
            cmd.stderr(both.map_err(|e| ProcError::Spawn(format!("pipe: {e}")))?)
        }
    };
    let mut child = cmd
        .stdout(writer)
        .spawn()
        .map_err(|e| ProcError::Spawn(spawn_text(name, s.dir, &e)))?;
    // cmd가 쥔 쓰는 쪽을 닫아야 읽는 쪽이 끝난다
    drop(cmd);
    let pipes = Pipes::start(reader, child.stdin.take(), s.stdin.to_vec());
    Ok((child, pipes))
}

/// Go `os/exec`의 오류 글과 같다. 없는 폴더와 없는 프로그램은 같은 오류로 와서 여기서 가른다.
fn spawn_text(name: &OsStr, dir: Option<&Path>, e: &io::Error) -> String {
    let shown = name.to_string_lossy();
    if let Some(dir) = dir.filter(|d| !d.is_dir()) {
        return path_error("chdir", &dir.to_string_lossy(), e);
    }
    if e.kind() == ErrorKind::NotFound && !shown.contains('/') {
        return format!(
            "exec: {}: executable file not found in $PATH",
            quote(&shown)
        );
    }
    path_error("fork/exec", &shown, e)
}

/// 표준 입력을 넣고 출력을 받는 스레드 둘. 손자가 파이프를 쥐면 끝나지 않을 수 있어 `join`하지 않는다.
struct Pipes {
    /// 받는 중인 출력. 다 받기를 그만두면 `None`이고, 그때 읽는 스레드도 끝난다
    output: Arc<Mutex<Option<Vec<u8>>>>,
    done: Receiver<io::Result<()>>,
}

impl Pipes {
    fn start(
        reader: impl Read + Send + 'static,
        stdin: Option<impl Write + Send + 'static>,
        input: Vec<u8>,
    ) -> Pipes {
        let output = Arc::new(Mutex::new(Some(Vec::new())));
        let (tell, done) = mpsc::channel();
        let (kept, told) = (Arc::clone(&output), tell.clone());
        thread::spawn(move || report(&told, copy(reader, &kept)));
        thread::spawn(move || {
            let wrote = stdin.map_or(Ok(()), |mut to| to.write_all(&input));
            // 표준 입력을 다 읽지 않고 끝나는 명령은 잘못이 아니다
            let unread = |e: &io::Error| e.kind() == ErrorKind::BrokenPipe;
            report(
                &tell,
                wrote.or_else(|e| if unread(&e) { Ok(()) } else { Err(e) }),
            );
        });
        Pipes { output, done }
    }

    /// 끝난 프로세스의 출력과, 다 주고받지 못했으면 그 까닭이다.
    fn finish(self) -> (String, Result<(), String>) {
        let until = Instant::now() + KILL_WAIT;
        let mut drained = Ok(());
        for _ in 0..2 {
            let left = until.saturating_duration_since(Instant::now());
            drained = match self.done.recv_timeout(left) {
                Ok(Ok(())) => continue,
                Ok(Err(e)) => Err(format!("자식 프로세스와 주고받지 못함: {e}")),
                Err(_) => Err("exec: WaitDelay expired before I/O complete".to_string()),
            };
            break;
        }
        let mut output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = output.take().unwrap_or_default();
        (String::from_utf8_lossy(&bytes).into_owned(), drained)
    }
}

/// 기다리기를 그만둔 뒤면 받을 곳이 없다. 그때는 알릴 것도 없다.
fn report(to: &Sender<io::Result<()>>, result: io::Result<()>) {
    drop(to.send(result));
}

fn copy(mut from: impl Read, to: &Mutex<Option<Vec<u8>>>) -> io::Result<()> {
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let n = match from.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        match to.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
            Some(kept) => kept.extend_from_slice(&chunk[..n]),
            None => return Ok(()),
        }
    }
}

/// 이름이 정해진 프로그램을 부르지 못했거나 0이 아닌 코드로 끝났다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallError {
    Stopped(Stop),
    /// `message`는 `git <인자>: exit status 1: <출력>` 꼴이다
    Failed {
        message: String,
        output: String,
    },
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            CallError::Stopped(why) => why.fmt(f),
            CallError::Failed { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for CallError {}

/// 이름이 정해진 프로그램이 0으로 끝나는지 본다. 오류는 끝난 까닭과 출력이고 부른 명령은 적지 않는다.
/// 출력에 든 주소의 사용자 정보는 지운다.
/// 상대 경로는 이 프로세스의 폴더에서 센다.
pub fn check(cx: &Cancel, p: Program, args: &[&str]) -> Result<(), String> {
    let argv = program(p, args);
    let ended = run(
        cx,
        Spawn {
            argv: &argv,
            dir: None,
            env: EnvPlan::default(),
            stdin: b"",
            streams: Streams::Merged,
        },
    );
    let (why, output) = match ended {
        Ok(exit) if exit.status.success() => return Ok(()),
        Ok(exit) => (exit.ended(), exit.output),
        Err(ProcError::Io { message, output }) => (message, output),
        Err(e) => (e.to_string(), String::new()),
    };
    Err(match output.trim() {
        "" => why,
        output => format!("{why}: {}", strip_userinfo(output)),
    })
}

/// 이름이 정해진 프로그램을 부르고 앞뒤 공백을 뺀 출력을 돌려준다. 실패하면 인자와 출력이 오류에 들어간다.
/// 실패한 출력과 오류에서는 주소에 든 사용자 이름과 비밀번호를 지운다.
pub fn call<S: AsRef<OsStr>>(
    cx: &Cancel,
    p: Program,
    args: &[S],
    dir: Option<&Path>,
    env: EnvPlan,
    streams: Streams,
) -> Result<String, CallError> {
    let argv = program(p, args);
    let ended = run(
        cx,
        Spawn {
            argv: &argv,
            dir,
            env,
            stdin: b"",
            streams,
        },
    );
    let (why, output) = match ended {
        Ok(exit) if exit.status.success() => return Ok(exit.output.trim().to_string()),
        Ok(exit) => (exit.ended(), exit.output),
        Err(ProcError::Stopped { why, .. }) => return Err(CallError::Stopped(why)),
        Err(ProcError::Spawn(message)) => (message, String::new()),
        Err(ProcError::Io { message, output }) => (message, output),
    };
    let output = strip_userinfo(output.trim());
    let args = argv.iter().map(|a| a.to_string_lossy());
    let shown: Vec<_> = args.map(|a| strip_userinfo(&a)).collect();
    let message = format!("{}: {why}: {output}", shown.join(" "));
    Err(CallError::Failed { message, output })
}
