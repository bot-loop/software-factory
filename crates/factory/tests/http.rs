//! HTTP 출구, 웹훅, 살아 있음 신호. 바깥 대신 이 컴퓨터에 띄운 가짜 서버와 주고받는다.
//!
//! 기대값(`testdata/factory/http/{webhook,github,jira}.json`)은 Go 테스트(`internal/{notify,github,jira}/sharedcases_test.go`)가
//! `UPDATE_FACTORY_CASES=1`일 때만 쓴다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use factory::core::{Feedback, Status, Task};
use factory::io::heartbeat::{self, ping, Heartbeats};
use factory::io::host::stop_on_signals;
use factory::io::http::{self, Auth, Client, Method, Request, Url};
use factory::io::notify::{self, Format, Webhook};
use factory::io::{github, jira};
use factory::judge::hidden::sanitize;
use factory::judge::markup::to_markdown;
use factory::judge::outgoing::{Masked, Masker, Secrets};
use factory::judge::spec;
use factory::roles::{
    Cancel, ChangeRequest, CheckReader, Notifier, Publisher, ReviewEnd, RoleError, Stop, Tracker,
};
use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};

// --- 가짜 서버 ---

/// 받은 요청 하나. 헤더의 이름은 소문자다.
#[derive(Clone, Debug)]
struct Got {
    method: String,
    uri: String,
    headers: BTreeMap<String, String>,
    body: String,
}

impl Got {
    fn read(stream: &TcpStream) -> Option<Got> {
        let mut input = BufReader::new(stream);
        let mut line = String::new();
        input.read_line(&mut line).ok()?;
        let mut words = line.split_whitespace();
        let (method, uri) = (words.next()?.to_string(), words.next()?.to_string());
        let mut headers = BTreeMap::new();
        loop {
            let mut line = String::new();
            input.read_line(&mut line).ok()?;
            let Some((name, value)) = line.trim_end().split_once(": ") else {
                break;
            };
            headers.insert(name.to_lowercase(), value.to_string());
        }
        let size = headers.get("content-length").map_or("0", String::as_str);
        let mut body = vec![0; size.parse().unwrap()];
        input.read_exact(&mut body).ok()?;
        Some(Got {
            method,
            uri,
            headers,
            body: String::from_utf8(body).unwrap(),
        })
    }

    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }
}

/// 답 하나의 글. 답마다 연결을 끊는다.
fn answer(status: u16, headers: &[(&str, &str)], body: &str) -> String {
    let mut out = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out + &format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

/// 요청을 하나씩 받아 `reply`에 맡긴다. 버리면 멈춘다.
struct Server {
    addr: SocketAddr,
    got: Arc<Mutex<Vec<Got>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// `reply`는 앞서 받은 요청의 수와 요청을 받아 스트림에 답을 쓴다.
    fn new(reply: impl Fn(usize, &Got, &mut TcpStream) + Send + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (got, stop) = (Arc::new(Mutex::new(Vec::new())), Arc::default());
        let (seen, done): (Arc<Mutex<Vec<Got>>>, Arc<AtomicBool>) =
            (Arc::clone(&got), Arc::clone(&stop));
        let thread = thread::spawn(move || {
            for stream in listener.incoming() {
                if done.load(Ordering::SeqCst) {
                    return;
                }
                let mut stream = stream.unwrap();
                let Some(request) = Got::read(&stream) else {
                    continue;
                };
                let nth = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(request.clone());
                    seen.len() - 1
                };
                reply(nth, &request, &mut stream);
            }
        });
        Server {
            addr,
            got,
            stop,
            thread: Some(thread),
        }
    }

    /// 요청마다 `answers`의 다음 것을 보낸다. 다 쓰면 마지막 것을 되풀이한다.
    fn answers(answers: Vec<String>) -> Server {
        Server::new(move |nth, _, stream| {
            put(stream, &answers[nth.min(answers.len() - 1)]);
        })
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn got(&self) -> Vec<Got> {
        self.got.lock().unwrap().clone()
    }

    fn lines(&self) -> Vec<String> {
        let line = |r: &Got| format!("{} {}", r.method, r.uri);
        self.got().iter().map(line).collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // 받기를 기다리는 스레드를 깨운다. 이미 끝났으면 연결되지 않는다
        let _ = TcpStream::connect(self.addr);
        // 실패한 테스트에서는 답하는 쪽이 테스트의 신호를 기다리고 있을 수 있어 끝나기를 기다리지 않는다
        if !thread::panicking() {
            self.thread.take().unwrap().join().unwrap();
        }
    }
}

/// 받는 쪽이 먼저 끊었으면 쓰지 못할 수 있다. 그것을 보는 테스트는 받는 쪽에서 본다.
fn put(stream: &mut TcpStream, text: &str) {
    let _ = stream.write_all(text.as_bytes());
}

/// 아무도 듣지 않는 주소다.
fn closed(path: &str) -> String {
    Server::answers(vec![String::new()]).url(path)
}

fn masked(s: &str) -> Masked {
    Masker::new(&Secrets::default()).text(s)
}

fn get(url: &str) -> Request<'static> {
    Request::new(Method::GET, Url::parse(url).unwrap())
}

fn client() -> Client {
    Client::new(Duration::from_secs(20)).unwrap()
}

fn error<T>(r: Result<T, RoleError>) -> RoleError {
    r.err().expect("오류가 없음")
}

// --- Go와 견주기 ---

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
    text: String,
    #[serde(default)]
    times: usize,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    status: u16,
    #[serde(default)]
    header: BTreeMap<String, String>,
    #[serde(default)]
    body: String,
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Sent {
    method: String,
    uri: String,
    content_type: String,
    body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebhookCase {
    name: String,
    format: String,
    path: String,
    message: Vec<Part>,
    answers: Vec<Reply>,
    requests: Vec<Sent>,
    waits: Vec<String>,
    error: String,
}

/// 기다리지 않고 기다릴 시간을 적는 웹훅이다.
fn recording(url: &str, format: Format) -> (Webhook, Arc<Mutex<Vec<Duration>>>) {
    let waits = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&waits);
    let mut hook = Webhook::new(url, format).unwrap();
    hook.sleep = Arc::new(move |_, d| {
        seen.lock().unwrap().push(d);
        Ok(())
    });
    (hook, waits)
}

/// `testdata/factory/http`의 사례다.
fn cases<T: DeserializeOwned>(name: &str) -> Vec<T> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/factory/http");
    serde_json::from_str(&std::fs::read_to_string(dir.join(name)).unwrap()).unwrap()
}

fn whole(parts: &[Part]) -> String {
    let parts = parts.iter().map(|p| p.text.repeat(p.times.max(1)));
    parts.collect()
}

/// 보낸 요청(메서드, 주소, 본문), 기다린 시간, 오류 글이 Go와 같다.
#[test]
fn webhook_requests_match_go() {
    let cases: Vec<WebhookCase> = cases("webhook.json");
    assert!(cases.len() >= 30);
    for c in cases {
        let reply = |a: &Reply| {
            let headers = a.header.iter().map(|(k, v)| (k.as_str(), v.as_str()));
            answer(a.status, &headers.collect::<Vec<_>>(), &a.body)
        };
        let server = Server::answers(c.answers.iter().map(reply).collect());
        let format = Format::from_name(&c.format).unwrap();
        let (hook, waits) = recording(&server.url(&c.path), format);
        let result = hook.notify(&Cancel::new(), &masked(&whole(&c.message)));
        let error = result.map_or_else(|e| e.to_string(), |()| String::new());
        assert_eq!(error, c.error, "{}", c.name);
        let waits = waits.lock().unwrap();
        let waits = waits.iter().map(|d| d.as_nanos().try_into().unwrap());
        let waits: Vec<String> = waits.map(gocompat::gofmt::duration).collect();
        assert_eq!(waits, c.waits, "{}", c.name);
        let sent: Vec<Sent> = server
            .got()
            .into_iter()
            .map(|r| Sent {
                content_type: r.header("content-type").to_string(),
                method: r.method,
                uri: r.uri,
                body: r.body,
            })
            .collect();
        assert_eq!(sent, c.requests, "{}", c.name);
    }
    assert_eq!(Format::from_name("teams"), None);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PartsReply {
    status: u16,
    #[serde(default)]
    body: Vec<Part>,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiSent {
    method: String,
    uri: String,
    authorization: String,
    accept: String,
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    body: String,
}

/// 창구를 한 번 부르는 사례다. `S`는 창구의 설정이다.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiCase<S> {
    name: String,
    setup: S,
    call: String,
    args: Args,
    answers: Vec<PartsReply>,
    requests: Vec<ApiSent>,
    result: Json,
    error: String,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Args {
    id: String,
    title: String,
    body: String,
    status: String,
    branch: String,
    base: String,
    milestone: String,
    sha: String,
    since: Option<Timestamp>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct GitHubSetup {
    token: String,
    ready_label: String,
    milestone: String,
    reviewers: Vec<String>,
    closes_issue: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct JiraSetup {
    project: String,
    ready: String,
    in_progress: String,
    review: String,
    issue_type: String,
}

fn task_json(t: Task) -> Json {
    json!({
        "id": t.id, "title": t.title, "body": t.body, "status": t.status.as_str(), "priority": t.priority,
        "milestone": t.milestone, "blocked_by": t.blocked_by, "url": t.url, "author": t.author, "bug": t.bug,
    })
}

fn tasks_json(tasks: Vec<Task>) -> Json {
    tasks.into_iter().map(task_json).collect()
}

fn feedback_json(list: Vec<Feedback>) -> Json {
    let one =
        |f: Feedback| json!({"author": f.author, "body": f.body, "path": f.path, "line": f.line});
    list.into_iter().map(one).collect()
}

fn call_tracker(t: &dyn Tracker, call: &str, a: &Args) -> Result<Json, RoleError> {
    let cx = &Cancel::new();
    Ok(match call {
        "list_ready" => tasks_json(t.list_ready(cx)?),
        "list_review" => tasks_json(t.list_review(cx)?),
        "get" => task_json(t.get(cx, &a.id)?),
        "create" => {
            let made = t.create(cx, &masked(&a.title), &masked(&a.body))?;
            json!({"id": made.id, "created": made.created})
        }
        "set_status" => {
            let status = Status::ALL.iter().find(|s| s.as_str() == a.status);
            t.set_status(cx, &a.id, *status.unwrap())?;
            Json::Null
        }
        "comment" => {
            t.comment(cx, &a.id, &masked(&a.body))?;
            Json::Null
        }
        _ => panic!("모르는 call {call:?}"),
    })
}

fn call_publisher(p: &dyn Publisher, call: &str, a: &Args) -> Result<Json, RoleError> {
    let cx = &Cancel::new();
    let end = |e: ReviewEnd| e.as_str();
    Ok(match call {
        "open" => {
            let cr = ChangeRequest {
                task_id: a.id.clone(),
                branch: a.branch.clone(),
                base: a.base.clone(),
                title: masked(&a.title),
                body: masked(&a.body),
                milestone: a.milestone.clone(),
            };
            p.open(cx, &cr)?.into()
        }
        "changes_requested" => {
            feedback_json(p.changes_requested(cx, &a.id, &a.branch, a.since.unwrap())?)
        }
        "settled" => {
            let settled = p.settler().unwrap().settled(cx, &a.branch)?;
            settled.map_or(Json::Null, |s| json!({"end": end(s.end), "head": s.head}))
        }
        "failed_checks" => {
            let checks = p.checks().unwrap().failed_checks(cx, &a.branch)?;
            checks.map_or(
                Json::Null,
                |c| json!({"head": c.head, "failed": feedback_json(c.failed)}),
            )
        }
        "conflicted" => p.conflicts().unwrap().conflicted(cx, &a.branch)?.into(),
        "merge_commit" => {
            let commit = p.reverts().unwrap().merge_commit(cx, &a.branch)?;
            commit.map_or(
                Json::Null,
                |c| json!({"sha": c.sha, "merged_at": c.merged_at.to_string()}),
            )
        }
        "reverted" => {
            let reverts = p.reverts().unwrap();
            reverts
                .reverted(cx, &a.base, &a.sha, a.since.unwrap())?
                .into()
        }
        "reviewed" => {
            let change = p.reviews().unwrap().reviewed(cx, &a.branch)?;
            change.map_or(Json::Null, |c| {
                json!({
                    "number": c.number, "url": c.url, "end": c.end.map_or("", end), "feedback": feedback_json(c.feedback),
                })
            })
        }
        _ => return Err(RoleError::Local(format!("모르는 call {call:?}"))),
    })
}

/// 사례마다 정해 둔 답을 주는 서버에 `run`을 물려 요청, 결과, 오류 글을 Go와 견준다. 다른 것을 모두 모아 한꺼번에 보인다.
fn check_api<S: DeserializeOwned>(
    name: &str,
    least: usize,
    run: impl Fn(&str, &ApiCase<S>) -> Result<Json, RoleError>,
) {
    let cases: Vec<ApiCase<S>> = cases(name);
    assert!(cases.len() >= least, "{name}: 사례가 {}개뿐임", cases.len());
    let mut diffs = Vec::new();
    for c in cases {
        let answers = c.answers.iter();
        let server = Server::answers(
            answers
                .map(|a| answer(a.status, &[], &whole(&a.body)))
                .collect(),
        );
        let (result, error) = match run(&server.url(""), &c) {
            Ok(result) => (result, String::new()),
            // JSON을 읽지 못한 까닭의 글은 두 언어의 라이브러리가 다르게 적는다. 실패한 것과 어느 요청인지만 본다
            Err(RoleError::Transport(why)) if unreadable(&c.error) => {
                assert!(why.contains(": 답의 JSON을 읽지 못함"), "{}: {why}", c.name);
                (Json::Null, c.error.clone())
            }
            Err(e) => (Json::Null, e.to_string()),
        };
        let result = result.to_string().replace(&server.url(""), "http://server");
        let sent = server.got().into_iter().map(|r| ApiSent {
            authorization: r.header("authorization").to_string(),
            accept: r.header("accept").to_string(),
            content_type: r.header("content-type").to_string(),
            method: r.method,
            uri: r.uri,
            body: r.body,
        });
        let sent: Vec<ApiSent> = sent.collect();
        let want = c.result.to_string();
        if result != want {
            diffs.push(format!("{}: 결과\n  Rust {result}\n  Go   {want}", c.name));
        }
        if error != c.error {
            diffs.push(format!(
                "{}: 오류\n  Rust {error}\n  Go   {}",
                c.name, c.error
            ));
        }
        if sent != c.requests {
            diffs.push(format!(
                "{}: 요청\n  Rust {sent:#?}\n  Go   {:#?}",
                c.name, c.requests
            ));
        }
    }
    let n = diffs.len();
    assert!(diffs.is_empty(), "{name}: {n}개 다름\n{}", diffs.join("\n"));
}

/// Go의 오류가 답을 읽지 못한 것인지다.
fn unreadable(go: &str) -> bool {
    let heads = [
        "invalid character ",
        "unexpected end of JSON",
        "json: ",
        "parsing time ",
    ];
    heads.iter().any(|head| go.starts_with(head))
}

fn github(token: &str, base: &str) -> github::Client {
    github::Client::new(token, "o", "r").unwrap().at(base)
}

/// 부르기마다 요청(메서드, 주소, 인증, 본문)과 결과, 오류 글이 Go와 같다.
#[test]
fn github_requests_match_go() {
    check_api("github.json", 60, |url, c: &ApiCase<GitHubSetup>| {
        let (s, client) = (&c.setup, github(&c.setup.token, &format!("{url}/")));
        let publisher = github::Publisher {
            client: client.clone(),
            reviewers: s.reviewers.clone(),
            closes_issue: s.closes_issue,
            masker: Arc::new(Masker::new(&Secrets::default())),
        };
        let tracker = github::Tracker {
            client,
            ready_label: s.ready_label.clone(),
            milestone: s.milestone.clone(),
        };
        match c.call.as_str() {
            "list_ready" | "list_review" | "get" | "create" | "set_status" | "comment" => {
                call_tracker(&tracker, &c.call, &c.args)
            }
            call => call_publisher(&publisher, call, &c.args),
        }
    });
}

#[test]
fn jira_requests_match_go() {
    check_api("jira.json", 90, |url, c: &ApiCase<JiraSetup>| {
        call_tracker(
            &jira_tracker(&format!("{url}/"), &c.setup),
            &c.call,
            &c.args,
        )
    });
}

/// 범위가 `docs/`, 완료 조건이 `a`인 Jira 이슈는 코드 블록 앞에 무엇을 적어도 그대로 읽힌다.
#[test]
fn jira_code_blocks_grant_nothing() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/factory/http/jira.json");
    let cases: Vec<Json> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut seen = 0;
    for case in &cases {
        let name = case["name"].as_str().unwrap();
        if !name.starts_with("코드 블록의 권한: ") && !name.starts_with("중첩 목록의 권한: ")
        {
            continue;
        }
        seen += 1;
        let answer = case["answers"][0]["body"][0]["text"].as_str().unwrap();
        let answer: Json = serde_json::from_str(answer).unwrap();
        let wiki = answer["fields"]["description"].as_str().unwrap();
        let body = sanitize(&to_markdown(wiki));
        assert_eq!(spec::allowed_paths(&body), ["docs/"], "{name}");
        // 앞 항목의 가로줄도 줄 단위로는 항목이다
        let criteria: &[&str] = if name.starts_with("중첩 목록의 권한: ") {
            &["---", "a"]
        } else {
            &["a"]
        };
        assert_eq!(spec::criteria(&body), criteria, "{name}");
        assert!(!spec::allows_test_deletion(&body), "{name}");
    }
    assert!(seen >= 45, "{seen}");
}

fn jira_tracker(site: &str, s: &JiraSetup) -> jira::Tracker {
    jira::Tracker {
        client: jira::Client::new(site, "me@example.com", "tok").unwrap(),
        project: s.project.clone(),
        statuses: jira::Statuses {
            ready: s.ready.clone(),
            in_progress: s.in_progress.clone(),
            review: s.review.clone(),
        },
        issue_type: s.issue_type.clone(),
    }
}

// --- 병합 ---

/// 병합은 사람만 한다. 병합 경로로 가는 GET 아닌 요청은 보내지 않는다. Go `TestClient_RefusesMergeEndpoints`.
#[test]
fn merge_endpoints_are_refused() {
    let server = Server::answers(vec![answer(200, &[], "{}")]);
    let client = github("tok", &server.url(""));
    let send = |method: Method, path: &str| client.call(&Cancel::new(), method, path, None);
    for (method, path) in [
        (Method::PUT, "/pulls/7/merge"),
        (Method::POST, "/merges"),
        (Method::POST, "/merges/"),
        (Method::POST, "/pulls/7/merge/"),
        (Method::PATCH, "/pulls/7/merge?x=1"),
        (Method::DELETE, "/pulls/7/merge"),
    ] {
        let what = format!("GitHub {method} {path}");
        assert_eq!(error(send(method, path)), RoleError::MergeRefused(what));
    }
    assert_eq!(server.lines(), [""; 0]);
    // 병합됐는지 읽는 것과 병합이 아닌 쓰기는 보낸다
    for (method, path) in [
        (Method::GET, "/pulls/7/merge"),
        (Method::POST, "/pulls"),
        (Method::POST, "/issues/1/comments"),
    ] {
        send(method, path).unwrap();
    }
    assert_eq!(server.got().len(), 3);
}

// --- Go와 다르게 정한 것 ---

/// 경로를 벗어나게 하는 일감 ID로는 요청을 보내지 않는다. `reqwest`가 `..`을 접어 레포의 다른 자원을 가리키게 된다.
#[test]
fn ids_that_leave_the_path_are_refused() {
    let server = Server::answers(vec![answer(200, &[], "{}")]);
    let github = github::Tracker {
        client: github("tok", &server.url("")),
        ready_label: "ready".into(),
        milestone: String::new(),
    };
    let jira = jira_tracker(&server.url(""), &JiraSetup::default());
    let cx = &Cancel::new();
    for tracker in [&github as &dyn Tracker, &jira] {
        for id in ["", ".", ".."] {
            for failed in [
                tracker.get(cx, id).map(|_| ()),
                tracker.set_status(cx, id, Status::Review),
                tracker.comment(cx, id, &masked("x")),
            ] {
                let e = error(failed);
                assert!(
                    matches!(&e, RoleError::Local(why) if why.contains("경로")),
                    "{e}"
                );
            }
        }
    }
    assert_eq!(server.lines(), [""; 0]);
}

/// 답을 받지 못한 실패는 어느 요청인지 알리고 주소와 토큰은 넣지 않는다.
#[test]
fn adapter_failures_name_the_request_only() {
    const TOKEN: &str = "token-0123456789";
    let site = closed("");
    let jira = jira::Tracker {
        client: jira::Client::new(&site, "me@example.com", TOKEN).unwrap(),
        ..jira_tracker(&site, &JiraSetup::default())
    };
    let github = github::Tracker {
        client: github(TOKEN, &site),
        ready_label: "ready".into(),
        milestone: String::new(),
    };
    let heads = [
        "GitHub GET /issues/7: 연결 실패",
        "Jira GET /issue/7?fields=",
    ];
    for (tracker, head) in [&github as &dyn Tracker, &jira].into_iter().zip(heads) {
        let e = error(tracker.get(&Cancel::new(), "7"));
        assert!(
            matches!(&e, RoleError::Transport(why) if why.starts_with(head)),
            "{e}"
        );
        let text = format!("{e} {e:?}");
        assert!(
            !text.contains("127.0.0.1") && !text.contains(TOKEN),
            "{text}"
        );
    }
}

/// UTF-8이 아닌 바이트가 있어도 나머지를 읽고, `pull_request`가 `null`이면 이슈로 본다(Go는 PR로 본다).
#[test]
fn answers_with_odd_bytes_are_still_read() {
    let server = Server::new(|_, _, stream| {
        let mut body = br#"[{"number":1,"title":"a"#.to_vec();
        body.push(0xff);
        body.extend(br#"b","labels":[{"name":"ready"}],"pull_request":null}]"#);
        let head = format!(
            "HTTP/1.1 200 X\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        put(stream, &head);
        let _ = stream.write_all(&body); // 받는 쪽이 먼저 끊으면 아래에서 드러난다
    });
    let tracker = github::Tracker {
        client: github("tok", &server.url("")),
        ready_label: "ready".into(),
        milestone: String::new(),
    };
    let tasks = tracker.list_ready(&Cancel::new()).unwrap();
    let titles: Vec<&str> = tasks.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(titles, ["a\u{fffd}b"]);
}

// --- 주소와 토큰 ---

/// 오류 글에 주소와 토큰이 없다. 받는 쪽이 요청을 그대로 되돌려 적어도 지운다.
#[test]
fn http_errors_hide_urls_and_tokens() {
    const TOKEN: &str = "token-0123456789";
    const PASSWORD: &str = "password-in-url";
    let clean = |what: &str, text: String, secrets: &[&str]| {
        for secret in secrets {
            assert!(!text.contains(secret), "{what}: {secret:?}이 남음: {text}");
        }
        assert!(!text.contains("127.0.0.1"), "{what}: 주소가 남음: {text}");
    };

    // 답의 본문에 요청의 주소, 경로, 인증 값이 그대로 든다. 앞을 채워 오류에 넣는 길이에 토큰이 걸치게도 한다
    for pad in [0, http::SNIPPET - 8, http::SNIPPET - 50] {
        let echo = Server::new(move |_, r, stream| {
            let url = format!("http://{}{}", r.header("host"), r.uri);
            let auth = r.header("authorization");
            let pad = "p".repeat(pad);
            let body = format!("{pad}{TOKEN} {url} {} {auth} {PASSWORD}", r.uri);
            put(stream, &answer(403, &[], &body));
        });
        let auths = [
            Auth::Bearer(TOKEN),
            Auth::Basic {
                user: "me",
                token: TOKEN,
            },
        ];
        for auth in auths {
            let url = echo.url("/issues?page=1");
            let mut request = get(&url.replace("//", &format!("//u:{PASSWORD}@")));
            request.auth = auth;
            let answer = client().send(&Cancel::new(), request).unwrap();
            let (error, _) = answer.refuse("창구 GET /issues");
            let text = error.to_string();
            assert!(text.starts_with("창구 GET /issues HTTP 403: "), "{text}");
            if pad == 0 {
                assert!(text.contains("*** "), "본문을 버림: {text}");
            }
            // 지우기 전에 자르면 토큰의 앞부분이 남는다
            // `bWU6`은 `me:`의 base64다
            let secrets = ["token-0", "password-", "bWU6"];
            clean("인증", format!("{error} {error:?}"), &secrets);
        }

        // 주소가 비밀값이면 경로의 조각과 질의의 값도 지운다
        let path = "/services/T0000000/secret-hook?key=secret-query";
        for format in [Format::Slack, Format::Discord] {
            let (hook, _) = recording(&echo.url(path), format);
            let error = error(hook.notify(&Cancel::new(), &masked("x")));
            clean(
                "웹훅",
                format!("{error} {error:?}"),
                &["secret-", "T0000000", "/services"],
            );
        }
    }

    // 답을 받지 못한 실패. 연결 거부, 시간 초과, 끝나지 않는 리다이렉트, HTTP가 아닌 답, 없는 호스트
    let slow = Server::new(|_, _, _| thread::sleep(Duration::from_millis(300)));
    let around = Server::new(|_, r, stream| {
        let to = format!("http://{}{}", r.header("host"), r.uri);
        put(stream, &answer(302, &[("Location", &to)], ""));
    });
    let noise = Server::answers(vec!["소음\r\n\r\n".into()]);
    let path = "/secret-hook?key=secret-query";
    let urls = [
        ("연결 실패", closed(path)),
        ("시간 초과", slow.url(path)),
        ("리다이렉트가 너무 많음", around.url(path)),
        ("요청 실패", noise.url(path)),
        ("요청 실패", format!("ftp://secret-host.invalid{path}")),
    ];
    for (want, url) in urls {
        let mut request = get(&url);
        request.auth = Auth::Bearer(TOKEN);
        let limit = Duration::from_millis(if want == "시간 초과" { 100 } else { 20_000 });
        let sent = Client::new(limit).unwrap().send(&Cancel::new(), request);
        let e = error(sent.map(|_| ()));
        assert!(
            matches!(&e, RoleError::Transport(why) if why.starts_with(want)),
            "{url}: {e}"
        );
        clean(want, format!("{e} {e:?}"), &["secret-", TOKEN]);

        for failed in [false, true] {
            let why = ping(&url, failed, Duration::from_millis(100)).unwrap_err();
            clean(want, why, &["secret-"]);
        }
    }
    let (hook, waits) = recording(&closed(path), Format::Slack);
    let e = error(hook.notify(&Cancel::new(), &masked("x")));
    assert_eq!(e, RoleError::Transport("웹훅 호출 실패".into()));
    // 서버가 받았는지 모르는 POST는 다시 보내지 않는다
    assert!(waits.lock().unwrap().is_empty());

    for bad in ["secret-hook", "http://[secret-hook", ""] {
        let e = error(Webhook::new(bad, Format::Slack).map(|_| ()));
        assert_eq!(e, RoleError::Local("웹훅 주소를 읽지 못함".into()));
        let why = ping(bad, true, heartbeat::TIMEOUT).unwrap_err();
        assert!(
            why.contains("heartbeat.url_env") && !why.contains("secret"),
            "{why}"
        );
    }
}

/// 다른 곳으로 리다이렉트하면 인증 헤더를 빼고, 앞 주소를 알리지 않는다.
#[test]
fn redirects_drop_credentials_and_never_tell_the_address() {
    let end = Server::answers(vec![answer(200, &[], "끝")]);
    let port = end.addr.port();
    // 호스트가 같고 포트만 다른 곳, 이름이 다른 곳, 같은 곳
    let to = [
        format!("http://127.0.0.1:{port}/a"),
        format!("http://localhost:{port}/b"),
        "/same".to_string(),
    ];
    let targets = to.clone();
    let start = Server::new(move |nth, r, stream| match r.uri.as_str() {
        "/same" => put(stream, &answer(200, &[], "")),
        _ => put(stream, &answer(307, &[("Location", &targets[nth])], "")),
    });
    for _ in &to {
        let mut request = get(&start.url("/hook/secret-hook"));
        request.auth = Auth::Bearer("token-0123456789");
        assert!(client().send(&Cancel::new(), request).unwrap().ok());
    }
    let (first, last) = (start.got(), end.got());
    assert_eq!((first.len(), last.len()), (4, 2));
    for r in &first {
        assert_eq!(
            r.header("authorization"),
            "Bearer token-0123456789",
            "{r:?}"
        );
    }
    for r in &last {
        assert_eq!(r.header("authorization"), "", "{r:?}");
    }
    for r in first.iter().chain(&last) {
        assert_eq!(r.header("referer"), "", "{r:?}");
        assert_eq!(r.header("user-agent"), "software-factory");
    }
}

#[test]
fn requests_carry_the_given_headers_and_body() {
    let server = Server::answers(vec![answer(201, &[("X-Next", "2")], "가나다라")]);
    let mut request = Request::new(Method::PATCH, Url::parse(&server.url("/i/1?x=1")).unwrap());
    request.auth = Auth::Basic {
        user: "me",
        token: "secret",
    };
    request.accept = "application/json";
    request.json = Some("{}".into());
    let mut got = client().send(&Cancel::new(), request).unwrap();
    assert_eq!((got.status(), got.ok()), (201, true));
    assert_eq!((got.header("x-next"), got.header("없음")), ("2", ""));
    assert_eq!(got.body(6).unwrap(), "가나".as_bytes());

    let sent = &server.got()[0];
    assert_eq!(
        (sent.method.as_str(), sent.uri.as_str()),
        ("PATCH", "/i/1?x=1")
    );
    assert_eq!(sent.header("authorization"), "Basic bWU6c2VjcmV0");
    assert_eq!(sent.header("accept"), "application/json");
    assert_eq!(sent.header("content-type"), "application/json");
    assert_eq!(sent.body, "{}");
}

// --- 멈춤과 상한 ---

/// 신호를 받아도 도는 요청은 끝까지 받고, 그 뒤의 요청은 보내지 않는다.
#[test]
fn signal_waits_for_the_running_request() {
    let (arrived, wait_arrival) = mpsc::channel();
    let (go_on, wait_go) = mpsc::channel::<()>();
    let server = Server::new(move |_, _, stream| {
        arrived.send(()).unwrap();
        wait_go.recv().unwrap();
        // 답의 머리와 본문 사이에서도 기다린다
        let reply = answer(200, &[], "끝까지 받은 본문");
        let (head, body) = reply.split_at(reply.len() - "본문".len());
        put(stream, head);
        stream.flush().unwrap();
        thread::sleep(Duration::from_millis(200));
        put(stream, body);
    });
    let cx = Cancel::new();
    stop_on_signals(&cx).unwrap();
    let (running, url) = (cx.clone(), server.url("/a"));
    let request = thread::spawn(move || {
        let mut answer = client().send(&running, get(&url))?;
        answer.body(1 << 10)
    });
    wait_arrival.recv().unwrap();
    assert_eq!(cx.reason(), None);
    let me = rustix::process::getpid();
    rustix::process::kill_process(me, rustix::process::Signal::TERM).unwrap();
    // 신호를 알아챌 때까지 자고 있던 것도 깬다
    assert_eq!(cx.sleep(Duration::from_secs(20)), Err(Stop::Signal));
    thread::sleep(Duration::from_millis(200));
    assert!(!request.is_finished(), "도는 요청을 기다리지 않음");
    go_on.send(()).unwrap();
    let body = request.join().unwrap().unwrap();
    assert_eq!(String::from_utf8(body).unwrap(), "끝까지 받은 본문");

    let next = client().send(&cx, get(&server.url("/b")));
    assert_eq!(error(next.map(|_| ())), RoleError::Stopped(Stop::Signal));
    assert_eq!(server.lines(), ["GET /a"]);
}

/// 상한은 리다이렉트와 본문까지 합친 것이다. 조금씩 보내는 서버도 넘지 못한다.
#[test]
fn a_request_ends_at_its_limit() {
    let silent = Server::new(|_, _, _| thread::sleep(Duration::from_millis(600)));
    let dripping = Server::new(|_, _, stream| {
        put(stream, "HTTP/1.1 200 X\r\nContent-Length: 1000\r\n\r\n");
        for _ in 0..40 {
            put(stream, "x");
            thread::sleep(Duration::from_millis(50));
        }
    });
    let run = |server: &Server, limit: Duration, cx: &Cancel| {
        let started = Instant::now();
        let sent = Client::new(limit).unwrap().send(cx, get(&server.url("/")));
        let e = error(sent.and_then(|mut a| a.body(1000)));
        assert!(started.elapsed() < Duration::from_millis(1500), "{e}");
        e
    };
    let (short, long) = (Duration::from_millis(200), Duration::from_secs(20));
    for server in [&silent, &dripping] {
        let e = run(server, short, &Cancel::new().within(long));
        assert_eq!(e, RoleError::Transport("시간 초과".into()));
        // 남은 실행 시간이 더 짧으면 그때 멈춘다
        let e = run(server, long, &Cancel::new().within(short));
        assert_eq!(e, RoleError::Stopped(Stop::Deadline));
    }
    let limits = [
        http::TIMEOUT,
        http::CONNECT_TIMEOUT,
        notify::TIMEOUT,
        heartbeat::TIMEOUT,
    ];
    assert_eq!(limits.map(|d| d.as_secs()), [60, 10, 30, 10]);
}

/// 본문이 중간에 끊기면 짧은 본문을 온전한 것으로 주지 않는다.
#[test]
fn a_cut_body_is_an_error() {
    let cut = "HTTP/1.1 200 X\r\nContent-Length: 100\r\n\r\n짧음".to_string();
    let server = Server::answers(vec![cut]);
    let mut answer = client()
        .send(&Cancel::new(), get(&server.url("/")))
        .unwrap();
    assert!(matches!(answer.body(1000), Err(RoleError::Transport(_))));
}

/// 다시 보내려고 기다리거나 다음 메시지를 기다리다 멈추면 더 보내지 않는다.
#[test]
fn waiting_webhooks_stop_with_the_run() {
    let busy = answer(429, &[("Retry-After", "30")], "");
    let fine = answer(200, &[], "");
    for (reply, format, text) in [
        (busy, Format::Slack, "x".to_string()),
        (fine, Format::Discord, "x".repeat(4000)),
    ] {
        let cx = Cancel::new();
        let stopping = cx.clone();
        let server = Server::new(move |_, _, stream| {
            put(stream, &reply);
            stopping.stop();
        });
        let started = Instant::now();
        let hook = Webhook::new(&server.url("/"), format).unwrap();
        let e = error(hook.notify(&cx, &masked(&text)));
        assert_eq!(e, RoleError::Stopped(Stop::Signal));
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(server.got().len(), 1);
    }
}

// --- 살아 있음 신호 ---

/// 주소마다 한 번 보내고, 같은 주소를 쓰는 프로젝트 중 하나라도 실패면 `/fail`이다.
#[test]
fn heartbeats_go_once_per_address() {
    let server = Server::answers(vec![answer(200, &[], "OK")]);
    let beats = Heartbeats::default();
    for (path, failed) in [
        ("/ping/a", false),
        ("/ping/a", true),
        ("/ping/a", false),
        ("/ping/b", false),
        ("/ping/b", false),
        ("/ping/c/", true),
        ("/ping/d?rid=1", true),
    ] {
        beats.add(&server.url(path), failed);
    }
    beats.send(|why| panic!("보내지 못함: {why}"));
    assert_eq!(
        server.lines(),
        [
            "GET /ping/a/fail",
            "GET /ping/b",
            "GET /ping/c/fail",
            "GET /ping/d/fail?rid=1"
        ]
    );
}

/// 보내지 못한 것은 로그로 알리고 나머지 주소에는 보낸다.
#[test]
fn a_failed_heartbeat_does_not_stop_the_others() {
    let bad = Server::answers(vec![answer(500, &[], "")]);
    let multiple = Server::answers(vec![answer(300, &[], "")]);
    let beats = Heartbeats::default();
    beats.add(&closed("/ping/secret"), false);
    beats.add(&bad.url("/ping/secret"), false);
    beats.add(&multiple.url("/ping/secret"), false);
    let said = Mutex::new(Vec::new());
    beats.send(|why| said.lock().unwrap().push(why.to_string()));
    let mut said = said.into_inner().unwrap();
    said.sort();
    assert_eq!(
        said,
        [
            "살아 있음 신호를 보내지 못했습니다 (연결 오류나 시간 초과)",
            "살아 있음 신호에 HTTP 300가 돌아왔습니다",
            "살아 있음 신호에 HTTP 500가 돌아왔습니다",
        ]
    );
    assert_eq!((bad.got().len(), multiple.got().len()), (1, 1));
}

/// check의 글은 가린 뒤에 자른다. 먼저 자르면 자르는 자리에 걸린 비밀값의 앞 조각이 남는다.
/// Go `TestPublisher_FailedChecksRedactsBeforeCut`.
#[test]
fn check_body_is_masked_before_cut() {
    const SECRET: &str = "Zq7!Xv9#Kp2$Lm4&Rt6*"; // 채우는 글자와 겹치지 않는 가짜 값
    const MAX: usize = 2000;
    let secrets: Secrets = [("KEY".to_string(), SECRET.to_string())]
        .into_iter()
        .collect();
    let masker = Arc::new(Masker::new(&secrets));
    // 먼저 자르면 비밀값의 앞 `keep`글자가 남는 글
    let straddling =
        |keep: usize| format!("{}{SECRET}{}", "가".repeat(MAX - keep), "나".repeat(100));
    let cut = |s: String| s.chars().take(MAX).collect::<String>();
    let mut rows = vec![
        (format!("실패 {SECRET} 끝"), "실패 *** 끝".to_string()),
        ("가".repeat(MAX + 100), "가".repeat(MAX)),
    ];
    // 경계가 값의 앞, 가운데, 뒤
    for keep in [1, SECRET.len() / 2, SECRET.len() - 1] {
        let summary = straddling(keep);
        let want = cut(summary.replace(SECRET, "***"));
        rows.push((summary, want));
    }
    for (summary, want) in rows {
        let run = serde_json::json!({
            "name": "test", "status": "completed", "conclusion": "failure",
            "output": {"title": "", "summary": summary},
        });
        let server = Server::answers(vec![
            answer(200, &[], r#"[{"number":5,"head":{"sha":"abc"}}]"#),
            answer(
                200,
                &[],
                &serde_json::json!({"check_runs": [run]}).to_string(),
            ),
        ]);
        let publisher = github::Publisher {
            client: github("", &server.url("")),
            reviewers: Vec::new(),
            closes_issue: false,
            masker: Arc::clone(&masker),
        };
        let found = CheckReader::failed_checks(&publisher, &Cancel::new(), "factory/7");
        let failed = found.unwrap().expect("열린 PR").failed;
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].body, want);
        let body = &failed[0].body;
        assert!(!body.contains(|c| "ZqXvKpLmRt!#$&".contains(c)));
    }
}
