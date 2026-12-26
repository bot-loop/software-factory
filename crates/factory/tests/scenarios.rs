//! 명령 대조. `testdata/factory/scenarios/`의 차례를 Go와 Rust의 `factory`로 같은 경로에서 돌려
//! 표준 출력, 진행 로그, 종료 코드, 저널, 일감과 그 밖의 파일을 견준다.
//!
//! Go 바이너리는 `FACTORY_GO_BIN`(같은 커밋의 `go build ./cmd/factory`)으로 받는다. CI에서는 없으면 실패한다.
//! `factory` 명령은 GitHub의 주소를 바꿀 수 없어, GitHub 창구의 차례는 양쪽의 `poll` 함수를 가짜 서버에 붙여 견준다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use factory::io::agent::AgentCommand;
use factory::io::runner::Host;
use factory::io::state::StateFile;
use factory::io::workspace::RepoRef;
use factory::io::{github, host, localmd, notify};
use factory::judge::outgoing::{Masker, Secrets};
use factory::pipeline::{poll, Cycle, Deps, Log, Recorder, TIMEOUT_VERIFY};
use factory::roles::Cancel;
use parity::journal::{compare, Dump, Side};
use parity::pair::{compare_text, read_allowed, settle, Difference};
use regex::Regex;
use serde_json::{json, Value as Json};

const RUST: &str = env!("CARGO_BIN_EXE_factory");
/// 사용자 설정(서명, 훅 등)을 읽지 않고 커밋할 수 있게 한다.
const GIT_ENV: &[(&str, &str)] = &[
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_SYSTEM", "/dev/null"),
    ("GIT_AUTHOR_NAME", "t"),
    ("GIT_AUTHOR_EMAIL", "t@example.com"),
    ("GIT_COMMITTER_NAME", "t"),
    ("GIT_COMMITTER_EMAIL", "t@example.com"),
];

// --- 틀 ---

/// 끝나면 지우는 빈 폴더.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("factory-scenarios-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Dir(dir.canonicalize().unwrap())
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.canonicalize().unwrap()
}

fn testdata(name: &str) -> PathBuf {
    root().join("testdata/factory").join(name)
}

fn read(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn text(raw: &[u8]) -> String {
    String::from_utf8(raw.to_vec()).unwrap()
}

/// 비밀값과 사용자의 git 설정을 물려받지 않는 명령이다. `dir`에서 돈다.
fn command(program: &OsStr, dir: &Path) -> Command {
    let mut command = Command::new(program);
    command.current_dir(dir).env_clear();
    command.env("PATH", std::env::var_os("PATH").unwrap());
    command
        .env("HOME", dir.join("home"))
        .env("TZ", "Asia/Seoul");
    command.envs(GIT_ENV.iter().copied());
    command
}

fn sh(dir: &Path, args: &[&OsStr]) -> String {
    let out = command(OsStr::new("sh"), dir).args(args).output().unwrap();
    let shown = said(&out);
    assert!(out.status.success(), "{args:?}: {shown}");
    text(&out.stdout)
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut git = command(OsStr::new("git"), dir);
    let out = git.args(args).output().unwrap();
    if out.status.success() {
        Ok(text(&out.stdout).trim().into())
    } else {
        Err(format!("git {args:?}: {}", text(&out.stderr)))
    }
}

fn said(out: &Output) -> String {
    format!(
        "{}\n{}\n{}",
        out.status,
        text(&out.stdout),
        text(&out.stderr)
    )
}

/// 양쪽을 견줄 Go 바이너리다. 없으면 견주지 않는다고 적고 넘어가되, CI에서는 실패한다.
fn go_factory() -> Option<OsString> {
    let bin = std::env::var_os("FACTORY_GO_BIN");
    if bin.is_none() {
        let ci = std::env::var_os("CI").is_some();
        assert!(!ci, "CI에서는 FACTORY_GO_BIN이 있어야 함");
        eprintln!("FACTORY_GO_BIN이 없어 Go와 명령을 견주지 않습니다");
    }
    bin
}

/// 돌릴 때마다 다른 시각, 걸린 시간, 남은 디스크를 정해진 글로 바꾼다.
fn settled(raw: &[u8]) -> String {
    static VARIES: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
        let time = r"[0-9]{4}-[0-9]{2}-[0-9]{2}[T ][0-9]{2}:[0-9]{2}(:[0-9]{2}(\.[0-9]+)?)?";
        [
            (format!(r"{time}(Z|[+-][0-9]{{2}}:[0-9]{{2}})?"), "<시각>"),
            // stats의 평균 시간. 1분이 넘는 것은 차례가 저널에 적어 둔 값이라 그대로 견준다
            (
                r"(?m)^([a-z_]+\t[0-9]+\t[0-9.]+)\t[0-9]+s$".into(),
                "$1\t<초>",
            ),
            // 지시 글의 구역 이름은 내용의 해시다. 내용에 시각이 들었다
            (r"<(/?[a-z]+)-[0-9a-f]{16}>".into(), "<$1-<해시>>"),
            (r"남은 디스크가 [0-9]+MB".into(), "남은 디스크가 <수>MB"),
            // 실패한 git clone의 오류에 나오는 임시 폴더
            (r"/(base-config|doctor)-[0-9a-f]+/".into(), "/$1-<임시>/"),
        ]
        .map(|(pattern, to)| (Regex::new(&pattern).unwrap(), to))
        .into()
    });
    let mut out = String::from_utf8_lossy(raw).into_owned();
    for (pattern, to) in VARIES.iter() {
        out = pattern.replace_all(&out, *to).into_owned();
    }
    out
}

/// `dir` 아래의 파일마다 상대 경로와 내용이다. git의 폴더와 저널은 따로 견준다.
fn files(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut left = vec![dir.to_path_buf()];
    while let Some(at) = left.pop() {
        for entry in fs::read_dir(&at).unwrap() {
            let entry = entry.unwrap();
            let (path, name) = (entry.path(), entry.file_name().into_string().unwrap());
            if [".git", "remote.git"].contains(&name.as_str()) || name.starts_with("journal.db") {
                continue;
            }
            let shown = path.strip_prefix(dir).unwrap().to_str().unwrap();
            if entry.file_type().unwrap().is_dir() {
                out.insert(format!("{shown}/"), String::new());
                left.push(path);
            } else {
                out.insert(shown.into(), settled(&fs::read(&path).unwrap()));
            }
        }
    }
    out
}

/// 원격의 브랜치마다 커밋을 끝에서부터 트리 해시와 글로 적은 것이다.
fn branches(remote: &Path) -> String {
    let names = git(remote, &["for-each-ref", "--format=%(refname)"]).unwrap();
    let log = |name: &str| git(remote, &["log", "--format=%T%n%an %cn%n%B", name]).unwrap();
    names
        .lines()
        .map(|n| format!("{n}\n{}\n", log(n)))
        .collect()
}

/// 두 구현이 같은 경로에 남긴 프로젝트들을 견준다. 견준 저널의 줄 수도 돌려준다.
fn compare_folders(case: &str, go: &Path, rust: &Path) -> (Vec<Difference>, usize) {
    let (mut found, mut rows) = (Vec::new(), 0);
    let mut left = [go, rust].map(files);
    for name in ["a", "b"] {
        let at = |dir: &Path| dir.join("p").join(name);
        let remotes = [go, rust].map(|dir| branches(&at(dir).join("remote.git")));
        for (files, remote) in left.iter_mut().zip(remotes) {
            files.insert(format!("p/{name}/remote.git"), remote);
        }
        let open = |dir: &Path, side| {
            let journal = at(dir).join(".factory/journal.db");
            let remote = at(dir).join("remote.git");
            // 부모의 해시에도 커밋 시각이 들어 있어 그 앞의 커밋을 모두 트리와 글로 늘어놓는다
            let commit = |sha: &str| git(&remote, &["log", "--format=%T%n%B", sha]);
            journal.exists().then(|| {
                Dump::read(&journal, side, commit)
                    .unwrap_or_else(|e| panic!("{side:?} {case}: {e}"))
            })
        };
        match (open(go, Side::Go), open(rust, Side::Rust)) {
            (Some(a), Some(b)) => {
                rows += a.rows();
                // 재작업의 지시에는 일감 파일의 코멘트 시각이 들어 해시가 달라진다. 지시의 글은 prompts.log로 견준다
                let differs = compare(case, &a, &b).into_iter();
                found.extend(differs.filter(|d| !d.place.starts_with("steps.prompt_sha[")));
            }
            (None, None) => {}
            // Rust의 읽기 명령은 저널을 만들지 않는다. 비어 있지 않으면 다른 것이다
            (a, b) => {
                let rows = [a, b].map(|dump| dump.map_or(0, |d| d.rows()));
                assert_eq!(rows, [0, 0], "{case} {name}: 한쪽에만 저널이 있음");
            }
        }
    }
    let [a, b] = &left;
    for file in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        let body = |of: &BTreeMap<String, String>| of.get(file).cloned().unwrap_or("<없음>".into());
        found.extend(compare_text(case, file, &body(a), &body(b), false));
    }
    (found, rows)
}

fn assert_same(found: &[Difference], prefix: &str) {
    let allowed = read_allowed(&read(testdata("expected-diff.json"))).unwrap();
    // 재생의 허용 차이는 replay_parity가 쓴다
    let (ours, _): (Vec<_>, Vec<_>) = allowed
        .into_iter()
        .partition(|a| a.case.starts_with(prefix));
    let problems = settle(found, &ours).problems;
    let n = problems.len();
    assert_eq!(n, 0, "{n}곳\n{}", problems.join("\n"));
}

// --- 명령 ---

/// 차례의 한 줄이다. 줄의 첫 낱말이 종류다.
enum Step {
    /// `factory <종료 코드|KILL> <인자>`
    Factory(Option<i32>, Vec<String>),
    /// 바로 앞 `factory`의 출력에 이 글이 있어야 한다. 차례가 뜻한 자리에 닿는지 지킨다
    Sees(String),
    /// 그 뒤의 어느 `factory` 출력에도 이 글이 없어야 한다
    Hides(String),
    /// 셸 명령. 실패하면 차례가 실패한다
    Shell(String),
    /// `이름=값`. 그 뒤의 `factory`가 받을 환경변수다. 값의 `<폴더>`는 차례를 돌리는 폴더, `<PATH>`는 이 프로세스의 `PATH`다
    Env(String, String),
    /// `p/a`의 저널에 돌리는 SQL. SELECT면 참을 답해야 한다
    Sql(String),
}

fn steps(path: &Path) -> Vec<Step> {
    let mut out = Vec::new();
    for line in read(path).lines() {
        let (kind, rest) = line.split_once(' ').unwrap_or((line, ""));
        out.push(match kind {
            "#" => continue,
            "factory" => {
                let mut words = rest.split_whitespace();
                let code = match words.next().unwrap() {
                    "KILL" => None,
                    code => Some(code.parse().unwrap()),
                };
                Step::Factory(code, words.map(String::from).collect())
            }
            "sees" => Step::Sees(rest.into()),
            "hides" => Step::Hides(rest.into()),
            "sh" => Step::Shell(rest.into()),
            "env" => {
                let (name, value) = rest.split_once('=').unwrap();
                Step::Env(name.into(), value.into())
            }
            "sql" => Step::Sql(rest.into()),
            _ => panic!("{}: 모르는 줄 {line}", path.display()),
        });
    }
    out
}

fn sql(dir: &Path, sql: &str) {
    let db = rusqlite::Connection::open(dir.join("p/a/.factory/journal.db")).unwrap();
    if sql.starts_with("SELECT") {
        let yes: bool = db.query_row(sql, [], |row| row.get(0)).unwrap();
        assert!(yes, "{sql}");
    } else {
        assert!(db.execute(sql, []).unwrap() > 0, "바뀐 줄이 없음: {sql}");
    }
}

/// 차례를 돌리고 `factory`를 부른 것마다 인자, 끝난 꼴, 표준 출력, 표준 오류를 돌려준다.
fn play(bin: &OsStr, name: &str, steps: &[Step], dir: &Path) -> Vec<[String; 4]> {
    fs::create_dir(dir).unwrap();
    let setup = testdata("scenarios/setup.sh");
    sh(dir, &[setup.as_os_str(), dir.as_os_str()]);
    let mut outs = Vec::new();
    let mut last = String::new();
    let mut env: Vec<(&str, String)> = Vec::new();
    let mut hidden: Vec<&str> = Vec::new();
    for step in steps {
        match step {
            Step::Factory(code, args) => {
                let out = {
                    let mut factory = command(bin, dir);
                    factory.args(args).envs(env.iter().map(|(k, v)| (k, v)));
                    factory.output().unwrap()
                };
                last = said(&out);
                let who = format!("{} {name} {args:?}", bin.display());
                assert_eq!(out.status.code(), *code, "{who}: {last}");
                let killed = out.status.signal() == Some(9);
                assert_eq!(killed, code.is_none(), "{who}: {last}");
                for secret in &hidden {
                    assert!(!last.contains(secret), "{who}: {secret:?}가 있음\n{last}");
                }
                let mut err = settled(&out.stderr);
                if args.iter().any(|a| a == "-j") {
                    // 함께 도는 프로젝트의 진행 로그는 끼어드는 차례가 정해져 있지 않다
                    let mut lines: Vec<&str> = err.lines().collect();
                    lines.sort_unstable();
                    err = lines.join("\n");
                }
                // 차례를 돌리는 폴더의 이름은 돌릴 때마다 다르다. 허용 차이의 글에 적을 수 있게 정해진 글로 바꾼다
                let at = dir.to_str().unwrap();
                let shown = [settled(&out.stdout), err].map(|text| text.replace(at, "<폴더>"));
                let [stdout, err] = shown;
                outs.push([args.join(" "), out.status.to_string(), stdout, err]);
            }
            Step::Sees(want) => assert!(
                last.contains(want.as_str()),
                "{} {name}: {want:?}가 없음\n{last}",
                bin.display()
            ),
            Step::Hides(secret) => hidden.push(secret),
            Step::Shell(script) => {
                sh(dir, &[OsStr::new("-c"), OsStr::new(script)]);
            }
            Step::Env(name, value) => {
                let value = value.replace("<폴더>", dir.to_str().unwrap());
                let value = value.replace("<PATH>", &std::env::var("PATH").unwrap());
                env.push((name, value));
            }
            Step::Sql(text) => sql(dir, text),
        }
    }
    outs
}

#[test]
fn commands_match_go() {
    let go_bin = go_factory();
    let mut names: Vec<PathBuf> = fs::read_dir(testdata("scenarios/steps"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    names.sort();
    assert!(!names.is_empty());
    let (mut found, mut total) = (Vec::new(), 0);
    for path in &names {
        let name = path.file_stem().unwrap().to_str().unwrap();
        let (case, steps) = (format!("명령 {name}"), steps(path));
        let dir = Dir::new();
        let (at, kept) = (dir.0.join("at"), dir.0.join("go"));
        let Some(go_bin) = &go_bin else {
            // 견줄 것이 없어도 차례가 뜻한 자리에 닿는지는 본다
            play(OsStr::new(RUST), name, &steps, &at);
            continue;
        };
        // 경로가 같아야 지시 글의 해시와 저널의 주소가 글자 그대로 같다
        let go = play(go_bin, name, &steps, &at);
        fs::rename(&at, &kept).unwrap();
        let rust = play(OsStr::new(RUST), name, &steps, &at);
        for (n, (a, b)) in (1..).zip(go.iter().zip(&rust)) {
            for (place, (a, b)) in ["args", "status", "stdout", "stderr"]
                .iter()
                .zip(a.iter().zip(b))
            {
                found.extend(compare_text(&case, &format!("{n} {place}"), a, b, false));
            }
        }
        let (differs, rows) = compare_folders(&case, &kept, &at);
        found.extend(differs);
        total += rows;
        println!("{case}: 명령 {}개, 저널 {rows}줄", go.len());
    }
    assert_same(&found, "명령 ");
    assert!(go_bin.is_none() || total > 0);
}

// --- GitHub 창구 ---

/// 검토 요청 하나의 GitHub 쪽 모습이다.
#[derive(Clone, Default)]
struct Pull {
    head: &'static str,
    /// check가 실패로 끝났는지
    red: bool,
    /// 사람이 수정을 요청했는지
    asked: bool,
    conflicted: bool,
    /// `closed`, `merged`. 비면 열려 있다
    end: &'static str,
}

/// 가짜 GitHub이 지금 답할 것이다. 검토 요청의 번호는 일감 번호와 같다.
#[derive(Clone, Default)]
struct Hub {
    pulls: BTreeMap<u32, Pull>,
    reverted: bool,
    /// 모든 요청에 500을 답한다
    broken: bool,
}

const MERGED: &str = "3333333333333333333333333333333333333333";

impl Hub {
    fn pull(&self, n: u32) -> Json {
        let p = &self.pulls[&n];
        let merged = (p.end == "merged").then_some("2026-01-05T00:00:00Z");
        json!({
            "number": n, "html_url": format!("https://github.example/o/r/pull/{n}"),
            "state": if p.end.is_empty() { "open" } else { "closed" },
            "mergeable": !p.conflicted, "merged_at": merged,
            "merge_commit_sha": MERGED, "head": {"sha": p.head},
        })
    }

    fn answer(&self, method: &str, uri: &str, body: &str) -> (u16, Json) {
        if self.broken {
            return (500, json!({"message": "고장"}));
        }
        let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
        let parts: Vec<&str> = path.trim_start_matches("/repos/o/r/").split('/').collect();
        let number = |text: &str| text.parse::<u32>().unwrap();
        match (method, parts.as_slice()) {
            ("POST", ["pulls"]) => {
                let sent: Json = serde_json::from_str(body).unwrap();
                let branch = sent["head"].as_str().unwrap();
                (201, self.pull(number(branch.rsplit('-').next().unwrap())))
            }
            ("GET", ["pulls"]) => {
                let head = query.split('&').find(|q| q.starts_with("head=")).unwrap();
                let n = number(head.rsplit('-').next().unwrap());
                let open = query.contains("state=open");
                let seen = self.pulls.get(&n);
                let seen = seen.is_some_and(|p| !open || p.end.is_empty());
                let list = seen.then(|| self.pull(n)).into_iter().collect();
                (200, Json::Array(list))
            }
            ("GET", ["pulls", n]) => (200, self.pull(number(n))),
            ("GET", ["pulls", n, "reviews"]) => {
                let asked = self.pulls[&number(n)].asked;
                let review = json!({
                    "id": 7, "state": "CHANGES_REQUESTED", "body": "이름을 바꿔 주세요",
                    "submitted_at": "2099-01-01T00:00:00Z", "user": {"login": "kim"},
                });
                (200, asked.then_some(review).into_iter().collect())
            }
            ("GET", ["pulls", _, "comments"]) => {
                let comment = json!({
                    "pull_request_review_id": 7, "body": "여기", "path": "hello.txt", "line": 1,
                    "user": {"login": "kim"},
                });
                (200, json!([comment]))
            }
            ("GET", ["commits", head, "check-runs"]) => {
                let red = self.pulls.values().any(|p| p.head == *head && p.red);
                let end = if red { "failure" } else { "success" };
                let run = json!({
                    "name": "test", "status": "completed", "conclusion": end,
                    "output": {"title": "1 failed", "summary": "hello_test"},
                });
                (200, json!({"check_runs": [run]}))
            }
            ("GET", ["commits"]) => {
                let text = format!("Revert\n\nThis reverts commit {MERGED}.");
                let commit = json!({"commit": {"message": text}});
                (200, self.reverted.then_some(commit).into_iter().collect())
            }
            _ => (404, json!({"message": "Not Found"})),
        }
    }
}

/// `Hub`가 답하는 이 컴퓨터의 서버다. 받은 요청을 모은다.
struct Server {
    addr: SocketAddr,
    hub: Arc<Mutex<Hub>>,
    got: Arc<Mutex<Vec<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn new() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hub = Arc::new(Mutex::new(Hub::default()));
        let got = Arc::new(Mutex::new(Vec::new()));
        let (answers, seen) = (Arc::clone(&hub), Arc::clone(&got));
        let thread = thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut input = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                input.read_line(&mut first).unwrap();
                if first.is_empty() {
                    // 요청 없이 끊는 것은 멈추라는 뜻이다
                    return;
                }
                let mut size = 0;
                loop {
                    let mut line = String::new();
                    input.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    let lower = line.to_lowercase();
                    if let Some(n) = lower.strip_prefix("content-length:") {
                        size = n.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; size];
                input.read_exact(&mut body).unwrap();
                let body = text(&body);
                let mut words = first.split(' ');
                let (method, uri) = (words.next().unwrap(), words.next().unwrap());
                seen.lock().unwrap().push(format!("{method} {uri} {body}"));
                let (status, answer) = answers.lock().unwrap().answer(method, uri, &body);
                let answer = answer.to_string();
                let size = answer.len();
                let head = "Connection: close\r\nContent-Type: application/json";
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\n{head}\r\nContent-Length: {size}\r\n\r\n{answer}"
                )
                .unwrap();
            }
        });
        Server {
            addr,
            hub,
            got,
            thread: Some(thread),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = TcpStream::connect(self.addr);
        if !thread::panicking() {
            self.thread.take().unwrap().join().unwrap();
        }
    }
}

/// `testdata/factory/scenarios/github/main.go`와 같은 역할과 상한이다.
fn github_deps(at: &Path, base: &str, log: Arc<Mutex<Vec<String>>>) -> Deps {
    let state = at.join(".factory");
    fs::create_dir_all(&state).unwrap();
    let masker = Arc::new(Masker::new(&Secrets::default()));
    let runner = Arc::new(Host {
        drop: Vec::new(),
        agent_keep: Vec::new(),
        offline: false,
    });
    Deps {
        tracker: Box::new(localmd::Tracker {
            dir: at.join("tasks"),
            now: host::now,
        }),
        publisher: Box::new(github::Publisher {
            client: github::Client::new("", "o", "r").unwrap().at(base),
            reviewers: vec!["kim".into()],
            closes_issue: false,
            masker: Arc::clone(&masker),
        }),
        notifier: Box::new(notify::LogFile {
            path: state.join("notify.log"),
            now: host::now,
        }),
        memory: None,
        agent: Arc::new(AgentCommand {
            argv: vec![at.join("agent.sh").to_str().unwrap().into()],
            runner: Arc::clone(&runner) as _,
            limit_patterns: Vec::new(),
            retries: 0,
            retry_delay: Duration::ZERO,
            transient_patterns: Vec::new(),
            log: None,
            masker: Arc::clone(&masker),
        }),
        reviewer: None,
        second_reviewer: None,
        observe_until: None,
        spec_checker: None,
        keyer: None,
        runner,
        recorder: Recorder::open_or_create(&state.join("journal.db"), host::now).unwrap(),
        log: Log::new(
            Arc::clone(&masker),
            Arc::new(move |line: &str| log.lock().unwrap().push(line.into())),
        ),
        reported: StateFile {
            path: state.join("state.json"),
        },
        prompts: None,
        now: host::now,
        secrets: Secrets::default(),
        masker,
        repo: RepoRef {
            url: at.join("remote.git").to_str().unwrap().into(),
            base: "main".into(),
        },
        work_root: state.join("work"),
        allowed_authors: Vec::new(),
        max_attempts: 3,
        max_duration: Duration::from_secs(3600),
        timeout_verify: TIMEOUT_VERIFY,
        max_cost_micros: 0,
        shadow_merge: false,
        ask_questions: false,
        review_criteria: false,
        rejected: Vec::new(),
        control: false,
        factory_version: "rs-scenario".into(),
        agent_program: None,
        cycle: Cycle {
            max_ci_reworks: 1,
            notify_conflicts: true,
            revert_watch_days: 30,
            ..Cycle::off(state)
        },
    }
}

/// `poll` 한 번이 남긴 것이다: 결과, 진행 로그, GitHub에 보낸 요청.
type Polled = [String; 3];

fn poll_once(go: Option<&Path>, at: &Path, server: &Server) -> Polled {
    server.got.lock().unwrap().clear();
    let base = format!("http://{}", server.addr);
    let (out, log) = match go {
        Some(bin) => {
            let mut go = command(bin.as_os_str(), at);
            let out = go.arg(at).arg(&base).output().unwrap();
            assert!(out.status.success(), "{}", said(&out));
            (text(&out.stdout), settled(&out.stderr))
        }
        None => {
            let log = Arc::new(Mutex::new(Vec::new()));
            let d = github_deps(at, &base, Arc::clone(&log));
            let (results, ended) = poll(&Cancel::new(), &d, 0);
            ended.unwrap();
            let line = |(id, r): (&String, &factory::pipeline::RunResult)| {
                let outcome = r.outcome.map_or("", |o| o.as_str());
                let (n, url, detail) = (r.attempts, r.url.as_str(), r.detail.as_str());
                format!("{id}\t{outcome}\t{n}\t{url}\t{detail}\n")
            };
            let out = results.iter().map(line).collect();
            let lines = log.lock().unwrap().join("\n");
            (out, settled(format!("{lines}\n").as_bytes()))
        }
    };
    let got = server.got.lock().unwrap().join("\n");
    [out, log.trim_end().into(), got]
}

/// 회차마다 가짜 GitHub의 모습을 바꾸고 `poll`을 한 번 돌린다. `sees`는 로그와 알림 파일에서 본다.
fn github_rounds() -> Vec<(&'static str, Hub, &'static [&'static str])> {
    let pull = |head| Pull {
        head,
        ..Pull::default()
    };
    let hub = |one: Pull, two: Pull| Hub {
        pulls: BTreeMap::from([(1, one), (2, two)]),
        ..Hub::default()
    };
    let closed = |end, head| Pull { end, ..pull(head) };
    let red = |head| Pull {
        red: true,
        ..pull(head)
    };
    let stuck = || Pull {
        conflicted: true,
        ..red("h2")
    };
    let over = || hub(closed("merged", "h2"), closed("closed", "h0"));
    vec![
        ("올림", hub(pull("h1"), pull("h0")), &["T-2 구현"]),
        (
            "CI 재작업",
            hub(red("h1"), pull("h0")),
            &["T-1 실패한 check 1개 반영 (h1)"],
        ),
        (
            "CI 재작업 상한",
            hub(red("h2"), pull("h0")),
            &["[CI 재작업 상한] T-1"],
        ),
        (
            "사람의 요청",
            hub(
                Pull {
                    asked: true,
                    ..red("h2")
                },
                pull("h0"),
            ),
            &["T-1 수정 요청 2건 반영"],
        ),
        ("충돌", hub(stuck(), pull("h0")), &["[base와 충돌] T-1"]),
        ("같은 충돌", hub(stuck(), pull("h0")), &[]),
        (
            "GitHub 고장",
            Hub {
                broken: true,
                ..hub(pull("h2"), pull("h0"))
            },
            &[
                "T-1 검토 요청의 결말을 확인하지 못했습니다",
                "T-1 수정 요청 조회 실패",
                "T-1 충돌 확인 실패",
            ],
        ),
        (
            "결말",
            over(),
            &["T-1 검토 요청: merged", "T-2 검토 요청: closed"],
        ),
        (
            "되돌림",
            Hub {
                reverted: true,
                ..over()
            },
            &["[되돌림] T-1", "병합 커밋 333333333333이 base에서"],
        ),
        (
            "되돌린 뒤",
            Hub {
                reverted: true,
                ..over()
            },
            &[],
        ),
    ]
}

fn play_github(go: Option<&Path>, dir: &Path) -> Vec<Polled> {
    fs::create_dir(dir).unwrap();
    let setup = testdata("scenarios/setup.sh");
    sh(dir, &[setup.as_os_str(), dir.as_os_str()]);
    for id in ["1", "2"] {
        let task = format!("sh task.sh a T-{id} '일감 {id}' high");
        sh(dir, &[OsStr::new("-c"), OsStr::new(&task)]);
    }
    let act = "echo 'echo ok >> hello.txt; echo 완료' > p/a/act.sh";
    sh(dir, &[OsStr::new("-c"), OsStr::new(act)]);
    let (server, at) = (Server::new(), dir.join("p/a"));
    let notices = at.join(".factory/notify.log");
    let mut before = 0;
    let mut outs = Vec::new();
    for (name, hub, sees) in github_rounds() {
        *server.hub.lock().unwrap() = hub;
        let out = poll_once(go, &at, &server);
        let told = fs::read_to_string(&notices).unwrap_or_default();
        let new = &told[before..];
        for want in sees {
            let there = out[1].contains(want) || new.contains(want);
            assert!(there, "{go:?} {name}: {want:?}가 없음\n{out:?}\n{new}");
        }
        if sees.is_empty() {
            assert_eq!(new, "", "{go:?} {name}: 한 번만 알려야 함");
        }
        before = told.len();
        outs.push(out);
    }
    outs
}

/// 결말, CI 재작업, 충돌, 되돌림은 창구가 GitHub일 때만 있다.
#[test]
fn github_polls_match_go() {
    for (name, value) in GIT_ENV {
        // 이 프로세스에서 도는 Rust 쪽의 git도 사용자 설정을 읽지 않는다. 두 테스트가 같은 값을 쓴다
        std::env::set_var(name, value);
    }
    let dir = Dir::new();
    let at = dir.0.join("at");
    if go_factory().is_none() {
        play_github(None, &at);
        return;
    }
    let bin = dir.0.join("github-go");
    let built = Command::new("go")
        .args(["build", "-o"])
        .arg(&bin)
        .arg("./testdata/factory/scenarios/github")
        .current_dir(root())
        .output()
        .unwrap();
    assert!(built.status.success(), "{}", said(&built));

    let go = play_github(Some(&bin), &at);
    let kept = dir.0.join("go");
    fs::rename(&at, &kept).unwrap();
    let rust = play_github(None, &at);
    let mut found = Vec::new();
    for ((name, ..), (a, b)) in github_rounds().iter().zip(go.iter().zip(&rust)) {
        for (place, (a, b)) in ["결과", "로그", "요청"].iter().zip(a.iter().zip(b)) {
            let place = format!("{name} {place}");
            found.extend(compare_text("GitHub", &place, a, b, false));
        }
    }
    let (differs, rows) = compare_folders("GitHub", &kept, &at);
    found.extend(differs);
    println!("GitHub: poll {}번, 저널 {rows}줄", go.len());
    assert!(rows > 0);
    assert_same(&found, "GitHub");
}

/// `run`이 만든 에이전트 명령은 프로젝트의 비밀값으로 가린 뒤에 자른다. 저널과 상태 폴더에도 조각이 남지 않는다.
#[test]
fn run_masks_agent_output_before_cut() {
    const SECRET: &str = "Zq7!Xv9#Kp2$Lm4&Rt6*";
    let dir = Dir::new();
    let at = &dir.0;
    let source = at.join("source");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(at.join("home")).unwrap();
    fs::create_dir_all(at.join("tasks")).unwrap();
    let checks = "verify:\n  - \"true\"\n";
    fs::write(source.join(".factory.yaml"), checks).unwrap();
    for args in [
        &["init", "--quiet", "-b", "main"][..],
        &["add", "-A"],
        &["commit", "--quiet", "-m", "init"],
    ] {
        git(&source, args).unwrap();
    }
    fs::write(
        at.join("tasks/T-1.md"),
        "---\ntitle: 헬로\nstatus: ready\n---\n설명\n\n## 완료 조건\n\n- 파일이 있다\n",
    )
    .unwrap();
    // 먼저 자르면 비밀값의 뒤 10바이트가 남는다
    let output = format!("{}{SECRET}{}", "x".repeat(100), "y".repeat(2000 - 10));
    fs::write(at.join("out.txt"), output).unwrap();
    let config = format!(
        "repo: {{url: {}, base: main}}\ntracker: {{kind: localmd}}\npublisher: {{kind: local}}\n\
         notifier: {{kind: log}}\nsandbox: {{kind: host}}\nagent: {{command: [sh, -c, 'cat >/dev/null; cat {}; exit 1']}}\n",
        source.display(),
        at.join("out.txt").display(),
    );
    fs::write(at.join("factory.yaml"), config).unwrap();
    let out = command(OsStr::new(RUST), at)
        .env("GITHUB_TOKEN", SECRET)
        .args(["-c", "factory.yaml", "run", "T-1"])
        .output()
        .unwrap();
    let mut all = said(&out);
    let mut folders = vec![at.join(".factory")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                all.push_str(&String::from_utf8_lossy(&fs::read(path).unwrap()));
            }
        }
    }
    assert!(all.contains("끝났습니다: "), "{}", said(&out));
    assert!(
        !all.contains(&SECRET[SECRET.len() - 10..]),
        "{}",
        said(&out)
    );
}
