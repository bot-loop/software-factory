//! 상시 데몬 `factoryd`. 계약은 `SPEC.md` §9, 설계는 `docs/design/rust-stage3.md`에 있다.

pub mod config;
pub mod guard;
pub mod hooks;
pub mod http;
pub mod lock;
pub mod mcp;
pub mod outgoing;
pub mod projects;
pub mod recorder;
pub mod rss;
pub mod tools;

use std::fmt;
use std::future::IntoFuture;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use clap::{Parser, Subcommand};
use journal::Record;
use redact::Redactor;
use tokio::net::TcpListener;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::oneshot;
use tokio::time::{interval_at, timeout, Instant, MissedTickBehavior};

use config::{Config, ConfigError};
use hooks::Hooks;
use recorder::{Recorder, Worker};
use tools::{DaemonView, ReadState};

/// 신호를 받은 뒤 도는 요청을 기다리는 시간.
const GRACE: Duration = Duration::from_secs(5);

/// Claude Code의 MCP와 훅을 받는 상시 데몬
#[derive(Parser)]
#[command(name = "factoryd")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 데몬을 앞에서 돌린다
    Serve {
        /// 설정 파일(TOML)
        #[arg(short = 'c', value_name = "설정 파일")]
        config: PathBuf,
    },
    /// 설정, 토큰, 폴더를 확인하고 읽은 값을 찍는다
    Check {
        /// 설정 파일(TOML)
        #[arg(short = 'c', value_name = "설정 파일")]
        config: PathBuf,
    },
    /// 버전을 찍는다
    Version,
}

/// 시작하지 못했거나 도는 중에 멈춘 까닭.
#[derive(Debug)]
enum Failure {
    /// 인자나 설정이 틀림. 종료 코드 2
    Config(String),
    /// 잠금, 포트, 도는 중의 오류. 종료 코드 1
    Run(String),
}

impl From<ConfigError> for Failure {
    fn from(e: ConfigError) -> Failure {
        Failure::Config(e.to_string())
    }
}

impl Failure {
    fn run(what: &str, e: impl fmt::Display) -> Failure {
        Failure::Run(format!("{what}: {e}"))
    }
}

/// 표준 오류의 로그. 모든 줄이 가림을 거친다.
#[derive(Clone)]
pub struct Log(Arc<Redactor>);

impl Log {
    pub fn new(redactor: Redactor) -> Log {
        Log(Arc::new(redactor))
    }

    /// 표준 오류가 닫혔으면 알릴 곳이 없으므로 쓰기 오류를 버린다. `eprintln!`은 그때 패닉한다.
    pub fn line(&self, text: &str) {
        let _ = writeln!(io::stderr(), "factoryd: {}", self.0.text(text));
    }
}

/// 명령줄을 읽어 돌리고 종료 코드를 돌려준다. 인자가 틀리면 clap이 2로 끝낸다.
pub fn run() -> ExitCode {
    let base = config::base_secrets(env);
    let mut log = Log::new(Redactor::new(&base.values));
    let done = match Cli::parse().command {
        Command::Version => print(&format!("factoryd {}\n", env!("CARGO_PKG_VERSION"))),
        Command::Check { config } => {
            load(&config, &base.values, &mut log).and_then(|(cfg, _)| check(&cfg, &log))
        }
        Command::Serve { config } => {
            load(&config, &base.values, &mut log).and_then(|(cfg, token)| {
                if !base.unknown.is_empty() {
                    log.line(&format!(
                        "값이 없거나 짧아 가리지 못하는 환경변수: {}",
                        base.unknown.join(", ")
                    ));
                }
                serve(&cfg, &token, &log)
            })
        }
    };
    let (text, code) = match done {
        Ok(()) => return ExitCode::SUCCESS,
        Err(Failure::Config(text)) => (text, 2),
        Err(Failure::Run(text)) => (text, 1),
    };
    log.line(&text);
    ExitCode::from(code)
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// 설정과 토큰을 읽고 `log`가 설정의 비밀값까지 가리게 한다.
fn load(path: &Path, base: &[String], log: &mut Log) -> Result<(Config, String), Failure> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| Failure::Config(format!("설정 파일 {}: {e}", path.display())))?;
    let cfg = config::parse(&text)?;
    let extra = config::extra_secrets(&cfg.secret_env, env)?;
    *log = Log::new(Redactor::new(base.iter().chain(&extra)));
    let token = config::token(env(config::TOKEN_ENV))?;
    projects::require_paths(&cfg)?;
    Ok((cfg, token))
}

fn check(cfg: &Config, log: &Log) -> Result<(), Failure> {
    let found =
        projects::find(&cfg.projects_dir).map_err(|e| Failure::run("projects_dir 읽기", e))?;
    let journals: Vec<&str> = found.iter().map(|p| p.name.as_str()).collect();
    let mut out = format!(
        "listen        {}\nprojects_dir  {}\nhome          {}\nschema        {}\nwiki          {}\nsecret_env    {}\n",
        cfg.listen,
        cfg.projects_dir.display(),
        cfg.home,
        cfg.schema.display(),
        cfg.wiki.display(),
        cfg.secret_env.join(", "),
    );
    for (name, paths) in &cfg.checkouts {
        for path in paths {
            out += &format!("checkouts     {name} {}\n", path.display());
        }
    }
    out += &format!("저널          {}\n", journals.join(", "));
    print(&log.0.text(&out))
}

fn print(text: &str) -> Result<(), Failure> {
    io::stdout()
        .write_all(text.as_bytes())
        .map_err(|e| Failure::run("표준 출력", e))
}

fn serve(cfg: &Config, token: &str, log: &Log) -> Result<(), Failure> {
    let started_at = rss::now_millis();
    // 끝날 때까지 쥔다
    let _lock = lock::acquire(&cfg.projects_dir).map_err(|e| Failure::Run(e.to_string()))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::run("tokio 시작", e))?;

    let listener = runtime.block_on(listen(cfg))?;
    let mut owned: Vec<String> = cfg.checkouts.keys().cloned().collect();
    owned.push(cfg.home.clone());
    let (recorder, worker) = Recorder::start(cfg.projects_dir.clone(), owned, log.clone())
        .map_err(|e| Failure::run("쓰기 스레드 시작", e))?;

    let daemon = Daemon {
        home: cfg.home.clone(),
        started_at,
        recorder,
    };
    let router = http::router(
        token,
        ReadState {
            projects_dir: cfg.projects_dir.clone(),
            schema: cfg.schema.clone(),
            wiki: cfg.wiki.clone(),
            redactor: log.0.clone(),
            daemon: DaemonView {
                home: cfg.home.clone(),
                started_at,
                status: daemon.recorder.status(),
            },
        },
        Hooks {
            projects_dir: cfg.projects_dir.clone(),
            checkouts: cfg.checkouts.clone(),
            redactor: log.0.clone(),
            recorder: daemon.recorder.clone(),
        },
    );
    let served = runtime.block_on(daemon.serve(listener, router, log));
    // 시간을 넘긴 요청은 기다리지 않고 끊는다
    runtime.shutdown_background();
    daemon.finish(worker);
    served
}

async fn listen(cfg: &Config) -> Result<TcpListener, Failure> {
    let at = |e| Failure::run(&format!("{} 열기", cfg.listen), e);
    let listener = TcpListener::bind(cfg.listen).await.map_err(at)?;
    config::require_loopback(listener.local_addr().map_err(at)?)?;
    Ok(listener)
}

struct Daemon {
    home: String,
    started_at: i64,
    recorder: Arc<Recorder>,
}

impl Daemon {
    /// `SIGTERM`이나 `SIGINT`를 받을 때까지 돈다. 새 연결을 받지 않고 도는 요청을 5초까지 기다린 뒤 돌아온다.
    async fn serve(&self, listener: TcpListener, router: Router, log: &Log) -> Result<(), Failure> {
        let caught = |e| Failure::run("신호 받기", e);
        let mut term = signal(SignalKind::terminate()).map_err(caught)?;
        let mut int = signal(SignalKind::interrupt()).map_err(caught)?;
        let addr = listener
            .local_addr()
            .map_err(|e| Failure::run("듣는 주소", e))?;

        let (stop, stopped) = oneshot::channel::<()>();
        let server = axum::serve(listener, router).with_graceful_shutdown(async {
            // 보내는 쪽이 사라져도 끝낸다
            let _ = stopped.await;
        });
        let mut server = tokio::spawn(server.into_future());
        // 아래 루프에 맡기면 신호가 먼저 왔을 때 시작 표본이 빠진다
        self.sample();
        log.line(&format!("http://{addr} 에서 들음"));

        let mut tick = interval_at(Instant::now() + rss::INTERVAL, rss::INTERVAL);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = term.recv() => break,
                _ = int.recv() => break,
                _ = tick.tick() => self.sample(),
                ended = &mut server => {
                    return Err(Failure::Run(format!("HTTP 서버가 멈춤: {ended:?}")));
                }
            }
        }
        drop(stop);
        match timeout(GRACE, server).await {
            Err(_) => log.line("5초 안에 끝나지 않은 요청을 끊음"),
            Ok(Ok(Ok(()))) => {}
            Ok(ended) => return Err(Failure::Run(format!("HTTP 서버 끝내기: {ended:?}"))),
        }
        Ok(())
    }

    /// 큐가 가득 차 버린 표본은 `Recorder`가 센다.
    fn sample(&self) {
        if let Some(sample) = self.take_sample() {
            let _ = self.recorder.record(&self.home, sample);
        }
    }

    fn finish(&self, worker: Worker) {
        let last = self.take_sample();
        self.recorder
            .finish(worker, last.map(|s| (self.home.as_str(), s)));
    }

    fn take_sample(&self) -> Option<Record> {
        let sample = rss::sample(self.started_at).map(Record::Sample);
        if sample.is_none() {
            self.recorder.fail("데몬의 메모리를 읽지 못함");
        }
        sample
    }
}
