//! 실행 파일을 띄워 시작 거절, 거르기, 잠금, 끝내기, 표본을 본다.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::Connection;

const GO_SCHEMA: &str = include_str!("../../../testdata/journal/go-schema.sql");
const TOKEN: &str = "test-token_0123456789-abcdefghijklmnop";
/// 다른 빌드가 도는 컴퓨터에서도 넘기지 않게 넉넉히 둔다.
const PATIENCE: Duration = Duration::from_secs(60);

/// 테스트 하나의 `projects_dir`, 스키마, 위키. 끝나면 지운다.
struct Site {
    dir: PathBuf,
}

impl Site {
    fn new(name: &str) -> Site {
        let dir =
            std::env::temp_dir().join(format!("factoryd-serve-{}-{name}", std::process::id()));
        fs::create_dir_all(dir.join("projects/app/.factory")).unwrap();
        fs::create_dir_all(dir.join("projects/other")).unwrap();
        fs::create_dir_all(dir.join("wiki")).unwrap();
        fs::write(dir.join("schema.yaml"), "").unwrap();
        Site { dir }
    }

    /// Go의 표만 든 저널을 만든다.
    fn journal(&self) -> PathBuf {
        let path = self.dir.join("projects/app/.factory/journal.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "wal").unwrap();
        conn.execute_batch(GO_SCHEMA).unwrap();
        path
    }

    fn config(&self, listen: &str, more: &str) -> String {
        format!(
            "listen = '{listen}'\nprojects_dir = '{0}/projects'\nhome = 'app'\nschema = '{0}/schema.yaml'\nwiki = '{0}/wiki'\n{more}",
            self.dir.display()
        )
    }

    fn command(&self, verb: &str, config: &str) -> Command {
        let path = self.dir.join("factoryd.toml");
        fs::write(&path, config).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_factoryd"));
        cmd.arg(verb).arg("-c").arg(path);
        for name in redact::base_env_names() {
            cmd.env_remove(name);
        }
        cmd.env("FACTORYD_TOKEN", TOKEN);
        cmd
    }

    fn start(&self) -> Daemon {
        Daemon::start(self.command("serve", &self.config("127.0.0.1:0", "")))
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Daemon {
    child: Child,
    addr: String,
    stderr: Receiver<String>,
}

impl Daemon {
    /// 듣는 주소를 적을 때까지 기다린다.
    fn start(mut cmd: Command) -> Daemon {
        let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
        let stderr = lines(child.stderr.take().unwrap());
        let mut daemon = Daemon {
            child,
            addr: String::new(),
            stderr,
        };
        let line = daemon.wait_line("에서 들음");
        let addr = line.split("http://").nth(1).unwrap();
        daemon.addr = addr.split(' ').next().unwrap().to_string();
        daemon
    }

    fn wait_line(&self, want: &str) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self
                .stderr
                .recv_timeout(left)
                .unwrap_or_else(|e| panic!("표준 오류에 {want:?}가 없음: {e}"));
            if line.contains(want) {
                return line;
            }
        }
    }

    fn signal(&self, name: &str) {
        let pid = self.child.id().to_string();
        let sent = Command::new("kill").args([name, &pid]).status().unwrap();
        assert!(sent.success());
    }

    fn wait(&mut self) -> ExitStatus {
        wait(&mut self.child)
    }

    fn stop(&mut self) -> ExitStatus {
        self.signal("-TERM");
        self.wait()
    }

    fn send(&self, head: &str) -> TcpStream {
        let mut conn = TcpStream::connect(&self.addr).unwrap();
        conn.set_read_timeout(Some(PATIENCE)).unwrap();
        conn.write_all(head.as_bytes()).unwrap();
        conn
    }

    /// 요청 하나의 상태와 본문. `headers`는 줄마다 `\r\n`으로 끝난다.
    fn call(&self, line: &str, headers: &str) -> (u16, String) {
        answer(self.send(&format!(
            "{line} HTTP/1.1\r\n{headers}Connection: close\r\n\r\n"
        )))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 줄을 읽는 대로 보낸다.
fn lines(from: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = channel();
    thread::spawn(move || {
        for line in BufReader::new(from).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    rx
}

/// 가득 차서 읽는 쪽이 비울 때까지 쓰기가 멈추는 소켓과 그 읽는 쪽.
fn full_socket() -> (OwnedFd, UnixStream) {
    let (mut write, read) = UnixStream::pair().unwrap();
    write.set_nonblocking(true).unwrap();
    // 한 바이트씩 넣어야 남는 자리가 없다
    let full = loop {
        if let Err(e) = write.write_all(b"\n") {
            break e;
        }
    };
    assert_eq!(full.kind(), ErrorKind::WouldBlock, "{full}");
    write.set_nonblocking(false).unwrap();
    (write.into(), read)
}

fn wait(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() > deadline {
            child.kill().unwrap();
            panic!("프로세스가 끝나지 않음");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn answer(mut conn: TcpStream) -> (u16, String) {
    let mut raw = Vec::new();
    // 본문을 다 읽지 않고 거절한 서버가 연결을 끊으면 답 뒤에 오류가 올 수 있다
    let _ = conn.read_to_end(&mut raw);
    let raw = String::from_utf8(raw).unwrap();
    let status = raw.split(' ').nth(1).and_then(|s| s.parse().ok());
    let body = raw.split_once("\r\n\r\n").map(|(_, b)| b.to_string());
    (
        status.unwrap_or_else(|| panic!("답이 아님: {raw:?}")),
        body.unwrap(),
    )
}

/// 스스로 끝나야 하는 명령. 끝나지 않으면 멈추고 실패한다.
fn output(mut cmd: Command) -> Output {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait(&mut child);
    child.wait_with_output().unwrap()
}

/// 표준 오류를 돌려준다.
fn refused(cmd: Command, code: i32) -> String {
    let out = output(cmd);
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(code), "{err}");
    assert!(!err.contains("에서 들음"), "{err}");
    err
}

fn samples(journal: &Path) -> Vec<(u32, i64)> {
    let conn = Connection::open(journal).unwrap();
    let mut stmt = conn
        .prepare("SELECT pid, rss_bytes FROM daemon_samples ORDER BY id")
        .unwrap();
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    rows.map(Result::unwrap).collect()
}

const HOST: &str = "Host: 127.0.0.1\r\n";

fn auth() -> String {
    format!("Authorization: Bearer {TOKEN}\r\n")
}

#[test]
fn refuses_non_loopback_listen() {
    let site = Site::new("listen");
    for listen in ["0.0.0.0:0", "[::]:0", "10.0.0.1:0", "localhost:0"] {
        let err = refused(site.command("serve", &site.config(listen, "")), 2);
        assert!(err.contains("listen"), "{listen}: {err}");
    }
}

#[test]
fn refuses_bad_settings_before_listening() {
    let site = Site::new("settings");
    let good = site.config("127.0.0.1:0", "");
    let cases = [
        (good.clone() + "tokn = 'x'\n", "tokn"),
        (good.replace("home = 'app'", "home = 'nope'"), "home"),
        (good.replace("/wiki'", "/nope'"), "wiki"),
        (good.replace("schema.yaml", "nope.yaml"), "schema"),
        (good.replace("/projects'", "/nope'"), "projects_dir"),
        (
            good.clone() + "secret_env = ['FACTORYD_TEST_UNSET']\n",
            "FACTORYD_TEST_UNSET",
        ),
        (good.clone() + "[checkouts]\nnope = ['/src']\n", "checkouts"),
    ];
    for (config, want) in cases {
        for verb in ["serve", "check"] {
            let err = refused(site.command(verb, &config), 2);
            assert!(err.contains(want), "{want}: {err}");
        }
    }
    for token in ["", "short", &format!("{TOKEN} ")] {
        let mut cmd = site.command("serve", &good);
        cmd.env("FACTORYD_TOKEN", token);
        let err = refused(cmd, 2);
        assert!(err.contains("FACTORYD_TOKEN"), "{err}");
        assert!(token.is_empty() || !err.contains(token), "{err}");
    }
    let mut cmd = site.command("serve", &good);
    cmd.env_remove("FACTORYD_TOKEN");
    refused(cmd, 2);

    let mut missing = Command::new(env!("CARGO_BIN_EXE_factoryd"));
    missing
        .args(["serve", "-c"])
        .arg(site.dir.join("nope.toml"));
    refused(missing, 2);
    let mut no_config = Command::new(env!("CARGO_BIN_EXE_factoryd"));
    no_config.arg("serve");
    refused(no_config, 2);
}

#[test]
fn second_daemon_is_refused() {
    let site = Site::new("lock");
    let mut first = site.start();
    // 포트는 저마다 다르므로 막는 것은 잠금뿐이다
    let config = site.config("127.0.0.1:0", "");
    let err = refused(site.command("serve", &config), 1);
    assert!(err.contains("다른 factoryd가 돌고 있음"), "{err}");

    // 강제로 죽어 잠금 파일이 남아도 다음 데몬은 뜬다
    first.signal("-KILL");
    first.wait();
    assert!(site.dir.join("projects/.factoryd.lock").exists());
    assert_eq!(site.start().stop().code(), Some(0));
}

#[test]
fn taken_port_is_a_run_error() {
    let site = Site::new("port-a");
    let other = Site::new("port-b");
    let first = site.start();
    let err = refused(other.command("serve", &other.config(&first.addr, "")), 1);
    assert!(err.contains(&first.addr), "{err}");
}

#[test]
fn every_route_needs_the_token() {
    let site = Site::new("token");
    let daemon = site.start();
    let routes = [
        "POST /mcp",
        "POST /hooks",
        "GET /",
        "GET /nope",
        "POST /healthz",
        "GET /healthz/",
        "GET //healthz",
    ];
    let wrong = [
        String::new(),
        "Authorization: Bearer wrong\r\n".to_string(),
        format!("Authorization: Bearer {}\r\n", &TOKEN[1..]),
        format!("Authorization: Basic {TOKEN}\r\n"),
        auth() + "Authorization: Bearer wrong\r\n",
    ];
    for route in routes {
        for headers in &wrong {
            let (status, body) = daemon.call(route, &format!("{HOST}{headers}"));
            assert_eq!((status, body.as_str()), (401, ""), "{route} {headers:?}");
        }
        let (status, _) = daemon.call(route, &format!("{HOST}{}", auth()));
        let want = match route {
            // 거르기를 지나 MCP 서버가 Accept 헤더가 없다고 답한다
            "POST /mcp" => 406,
            // 훅 처리까지 가서 빈 본문이 JSON이 아니라고 답한다
            "POST /hooks" => 400,
            "POST /healthz" => 405,
            _ => 404,
        };
        assert_eq!(status, want, "{route}");
    }
    let (status, body) = daemon.call("GET /healthz", HOST);
    assert_eq!((status, body.as_str()), (200, "ok"));
}

#[test]
fn foreign_host_and_origin_are_refused() {
    let site = Site::new("origin");
    let daemon = site.start();
    let refused = [
        "Host: example.com\r\n",
        "Host: 192.168.0.2:7410\r\n",
        "Host: 127.0.0.1\r\nHost: example.com\r\n",
        "Host: 127.0.0.1\r\nOrigin: http://example.com\r\n",
        "Host: 127.0.0.1\r\nOrigin: http://127.0.0.1:7410\r\n",
        "Host: 127.0.0.1\r\nOrigin: null\r\n",
    ];
    for route in ["POST /mcp", "POST /hooks", "GET /healthz", "GET /nope"] {
        for headers in refused {
            // 토큰이 맞아도 거절하고, 토큰이 없으면 401보다 먼저 거절한다
            for token in [auth(), String::new()] {
                let (status, _) = daemon.call(route, &format!("{headers}{token}"));
                assert_eq!(status, 403, "{route} {headers:?}");
            }
        }
    }
    for host in ["127.0.0.1", "localhost", "[::1]"] {
        for host in [host.to_string(), format!("{host}:7410")] {
            let (status, _) = daemon.call("GET /healthz", &format!("Host: {host}\r\n"));
            assert_eq!(status, 200, "{host}");
        }
    }
}

#[test]
fn oversized_bodies_are_refused_after_the_token() {
    const MIB: usize = 1024 * 1024;
    let site = Site::new("body");
    let daemon = site.start();
    let post = |path: &str, auth: &str, len: usize| {
        let mut conn = daemon.send(&format!(
            "POST {path} HTTP/1.1\r\n{HOST}{auth}Connection: close\r\nContent-Length: {len}\r\n\r\n"
        ));
        // 서버가 먼저 거절하고 끊으면 쓰기가 실패한다. 판정은 답으로 한다
        let _ = conn.write_all(&vec![b'x'; len]);
        answer(conn).0
    };
    for (path, limit, want) in [
        ("/mcp", MIB, 406),
        ("/hooks", 8 * MIB, 400),
        ("/nope", MIB, 404),
    ] {
        assert_eq!(post(path, &auth(), limit), want, "{path}");
    }

    // 길이를 적지 않고 나눠 보내도 센다. 상한을 1바이트 넘기고 끝을 보내지 않아 다 읽기를 기다리면 답이 없다
    for (path, limit) in [("/mcp", MIB), ("/hooks", 8 * MIB), ("/nope", MIB)] {
        let mut conn = daemon.send(&format!(
            "POST {path} HTTP/1.1\r\n{HOST}{}Transfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            auth(),
            limit + 1
        ));
        conn.write_all(&vec![b'x'; limit + 1]).unwrap();
        let mut status = [0; 12];
        conn.read_exact(&mut status).unwrap();
        assert_eq!(&status, b"HTTP/1.1 413", "{path}");
    }
    // 토큰이 틀리면 본문을 기다리지 않는다
    let headers = format!("{HOST}Content-Length: {}\r\n", 9 * MIB);
    assert_eq!(daemon.call("POST /mcp", &headers).0, 401);
}

fn wait_first_sample(journal: &Path) {
    let deadline = Instant::now() + PATIENCE;
    // 표가 생기기 전에는 읽을 것이 없다
    let has_table = || {
        let conn = Connection::open(journal).unwrap();
        conn.busy_timeout(PATIENCE).unwrap();
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'daemon_samples'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 1
    };
    while !has_table() {
        assert!(Instant::now() < deadline, "시작 표본이 없음");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn samples_at_start_and_end() {
    let site = Site::new("samples");
    let journal = site.journal();
    let mut daemon = site.start();
    let pid = daemon.child.id();
    wait_first_sample(&journal);
    let first = samples(&journal);
    assert_eq!(first.len(), 1);

    assert_eq!(daemon.stop().code(), Some(0));
    let all = samples(&journal);
    assert_eq!(all.len(), 2, "{all:?}");
    for (p, rss) in all {
        assert_eq!(p, pid);
        assert!((1 << 20..1 << 28).contains(&rss), "{rss}바이트");
    }
}

/// `들음` 로그에서 멈춘 동안 신호가 와도 시작 표본은 이미 있고 끝낼 때 하나만 는다.
#[test]
fn signal_before_the_first_tick_keeps_the_start_sample() {
    let site = Site::new("early");
    let journal = site.journal();
    let mut cmd = site.command("serve", &site.config("127.0.0.1:0", ""));
    // 값이 모자란다는 로그가 나오면 거기서 먼저 멈춘다
    for name in redact::base_env_names().filter(|name| *name != "FACTORYD_TOKEN") {
        cmd.env(name, "fake-value-for-test");
    }
    let (stderr, unread) = full_socket();
    let mut daemon = Daemon {
        child: cmd.stderr(stderr).spawn().unwrap(),
        addr: String::new(),
        stderr: channel().1,
    };
    wait_first_sample(&journal);
    daemon.signal("-TERM");
    daemon.stderr = lines(unread);
    daemon.wait_line("에서 들음");
    assert_eq!(daemon.wait().code(), Some(0));
    let all = samples(&journal);
    assert_eq!(all.len(), 2, "{all:?}");
}

/// 지난 기록은 데몬이 적는 프로젝트에서만 지우고 다른 저널에는 표도 만들지 않는다.
#[test]
fn prunes_old_rows_of_its_own_projects() {
    let site = Site::new("prune");
    let journal = site.journal();
    let other = site.dir.join("projects/other/.factory/journal.db");
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    let conn = Connection::open(&other).unwrap();
    conn.pragma_update(None, "journal_mode", "wal").unwrap();
    conn.execute_batch(GO_SCHEMA).unwrap();

    let day = 24 * 60 * 60 * 1000;
    let now = factoryd::rss::now_millis();
    let sample = |at| {
        journal::Record::Sample(journal::DaemonSample {
            created_at: at,
            started_at: 0,
            pid: 1,
            rss_bytes: 1,
            version: String::new(),
        })
    };
    // 한 트랜잭션(1,000줄)보다 많이 지운다
    let mut rows: Vec<_> = (0..1500).map(|_| sample(now - 31 * day)).collect();
    rows.push(sample(now - 29 * day));
    journal::Writer::new(&journal).append(&rows).unwrap();

    let mut daemon = site.start();
    let deadline = Instant::now() + PATIENCE;
    while samples(&journal)
        .iter()
        .filter(|(pid, _)| *pid == 1)
        .count()
        != 1
    {
        assert!(Instant::now() < deadline, "지난 표본이 남음");
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(daemon.stop().code(), Some(0));
    let tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'daemon_samples'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0);
}

#[test]
fn starts_without_a_journal_and_says_so() {
    let site = Site::new("nojournal");
    let mut daemon = site.start();
    daemon.wait_line("저널에 적지 못함: app: 저널");
    assert_eq!(daemon.call("GET /healthz", HOST).0, 200);
    assert_eq!(daemon.stop().code(), Some(0));
    assert!(!site.dir.join("projects/app/.factory/journal.db").exists());
}

/// 신호를 받은 뒤에도 받던 요청은 답하고, 새 연결은 받지 않는다.
#[test]
fn finishes_running_requests_on_sigterm() {
    let site = Site::new("grace");
    let mut daemon = site.start();
    let mut conn = daemon.send(&format!(
        "POST /mcp HTTP/1.1\r\n{HOST}{}Expect: 100-continue\r\nContent-Length: 2\r\n\r\n",
        auth()
    ));
    // 100은 서버가 본문을 읽기 시작할 때 온다. 요청이 도는 중이라는 표시다
    let want = b"HTTP/1.1 100 Continue\r\n\r\n";
    let mut got = vec![0; want.len()];
    conn.read_exact(&mut got).unwrap();
    assert_eq!(got, want);

    daemon.signal("-TERM");
    let deadline = Instant::now() + PATIENCE;
    while TcpStream::connect(&daemon.addr).is_ok() {
        assert!(Instant::now() < deadline, "새 연결을 계속 받음");
        thread::sleep(Duration::from_millis(5));
    }
    // 기다리지 않는 데몬이면 이 사이에 끝난다
    thread::sleep(Duration::from_millis(500));
    conn.write_all(b"{}").unwrap();
    assert_eq!(answer(conn).0, 406);
    assert_eq!(daemon.wait().code(), Some(0));
}

/// 끝나지 않는 요청이 있어도 5초 뒤에 끊고 마지막 표본을 적는다.
#[test]
fn stuck_requests_do_not_block_the_end() {
    let site = Site::new("stuck");
    let journal = site.journal();
    let mut daemon = site.start();
    let mut conn = daemon.send(&format!(
        "POST /mcp HTTP/1.1\r\n{HOST}{}Expect: 100-continue\r\nContent-Length: 2\r\n\r\n",
        auth()
    ));
    conn.read_exact(&mut [0; 12]).unwrap();
    daemon.signal("-INT");
    daemon.wait_line("요청을 끊음");
    assert_eq!(daemon.wait().code(), Some(0));
    assert_eq!(samples(&journal).len(), 2);
}

#[test]
fn check_prints_settings_without_the_token() {
    let site = Site::new("check");
    site.journal();
    let more = "secret_env = ['FACTORYD_TEST_HOOK']\n[checkouts]\nother = ['/src/other']\n";
    let config = site.config("127.0.0.1:7410", more);
    // 데몬이 도는 중에도 볼 수 있다
    let _daemon = site.start();
    let mut cmd = site.command("check", &config);
    cmd.env("FACTORYD_TEST_HOOK", "hook-fake-value");
    let out = output(cmd);
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{:?}", out.stderr);
    for want in [
        "127.0.0.1:7410",
        "FACTORYD_TEST_HOOK",
        "other /src/other",
        "저널          app",
    ] {
        assert!(text.contains(want), "{want}: {text}");
    }
    let all = text + &String::from_utf8(out.stderr).unwrap();
    assert!(
        !all.contains(TOKEN) && !all.contains("hook-fake-value"),
        "{all}"
    );
}

/// 표준 오류로 나가는 글도 가린다. 설정 오류에 비밀값이 든 줄이 실려도 마찬가지다.
#[test]
fn logs_are_masked() {
    let site = Site::new("log");
    let config = site.config("127.0.0.1:0", &format!("note = '{TOKEN}'\n"));
    let err = refused(site.command("serve", &config), 2);
    assert!(err.contains("***") && !err.contains(TOKEN), "{err}");
}

#[test]
fn names_missing_secrets_at_start() {
    let site = Site::new("names");
    let mut cmd = site.command("serve", &site.config("127.0.0.1:0", ""));
    cmd.env("GH_TOKEN", "gh-fake-token-value");
    let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(
        line.contains("GITHUB_TOKEN") && !line.contains("GH_TOKEN"),
        "{line}"
    );
}

#[test]
fn version_is_one_line() {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_factoryd"));
    cmd.arg("version");
    let out = output(cmd);
    assert_eq!(out.status.code(), Some(0));
    let want = format!("factoryd {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(String::from_utf8(out.stdout).unwrap(), want);
}

/// 예시 설정은 자리만 바꾸면 그대로 읽힌다.
#[test]
fn example_config_parses() {
    let text = include_str!("../../../examples/personal/factoryd/factoryd.toml");
    let cfg = factoryd::config::parse(text).unwrap();
    assert_eq!(cfg.listen.to_string(), "127.0.0.1:7410");
    assert!(cfg.checkouts.contains_key(&cfg.home));
}
