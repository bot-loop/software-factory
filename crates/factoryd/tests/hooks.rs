//! `/hooks`의 판정, 기록, 가림. 계약은 `docs/design/rust-stage3.md` 「훅」에 있다.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use factoryd::hooks::{Hooks, HOOKS};
use factoryd::recorder::{Recorder, Worker};
use factoryd::Log;
use redact::Redactor;
use rusqlite::Connection;
use serde_json::{json, Value};

const GO_SCHEMA: &str = include_str!("../../../testdata/journal/go-schema.sql");
const TOKEN: &str = "test-token_0123456789-abcdefghijklmnop";
/// 데몬이 값을 아는 비밀값. JSON에서 꼴이 바뀌는 글자를 넣는다.
const SECRET: &str = "planted-\"secret\"-value";
/// 데몬이 값을 모르고 모양으로 찾는 비밀값.
const SHAPED: &str = "ghp_0123456789abcdefghijABCDEFGHIJ012345";
/// 다른 빌드가 도는 컴퓨터에서도 넘기지 않게 넉넉히 둔다.
const PATIENCE: Duration = Duration::from_secs(60);

/// 프로젝트 `app`과 그 체크아웃 `src`. 끝나면 지운다.
struct Site {
    dir: PathBuf,
}

impl Site {
    fn new(name: &str) -> Site {
        let dir =
            std::env::temp_dir().join(format!("factoryd-hooks-{}-{name}", std::process::id()));
        for sub in [
            "projects/app/.factory/work/T-1",
            "projects/new",
            "src/pkg",
            "wiki",
        ] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        fs::write(dir.join("schema.yaml"), "").unwrap();
        fs::write(dir.join("src/README.md"), "글\n").unwrap();
        let site = Site { dir };
        let conn = Connection::open(site.journal()).unwrap();
        conn.pragma_update(None, "journal_mode", "wal").unwrap();
        conn.execute_batch(GO_SCHEMA).unwrap();
        site
    }

    fn path(&self, rel: &str) -> String {
        self.dir.join(rel).to_str().unwrap().to_string()
    }

    fn journal(&self) -> PathBuf {
        self.dir.join("projects/app/.factory/journal.db")
    }

    /// 체크아웃에서 온 훅의 본문. `more`의 값이 앞선다.
    fn body(&self, event: &str, more: Value) -> String {
        let mut body =
            json!({"hook_event_name": event, "session_id": "s", "cwd": self.path("src")});
        for (key, v) in more.as_object().unwrap() {
            body[key] = v.clone();
        }
        body.to_string()
    }

    fn edit(&self, path: &str) -> String {
        let input =
            json!({"tool_name": "Write", "tool_input": {"file_path": path, "content": "x"}});
        self.body("PreToolUse", input)
    }

    fn start(&self) -> Daemon {
        let config = self.dir.join("factoryd.toml");
        let text = format!(
            "listen = '127.0.0.1:0'\nprojects_dir = '{0}/projects'\nhome = 'app'\nschema = '{0}/schema.yaml'\nwiki = '{0}/wiki'\n[checkouts]\napp = ['{0}/src']\n",
            self.dir.display()
        );
        fs::write(&config, text).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_factoryd"));
        cmd.arg("serve").arg("-c").arg(config);
        for name in redact::base_env_names() {
            cmd.env_remove(name);
        }
        cmd.env("FACTORYD_TOKEN", TOKEN).env("GH_TOKEN", SECRET);
        Daemon::start(cmd)
    }

    /// 소켓 없이 훅만 처리한다. 큐의 상태를 테스트가 정할 때 쓴다.
    fn hooks(&self) -> (Hooks, Worker) {
        let redactor = Redactor::new([SECRET]);
        let projects_dir = self.dir.join("projects");
        let (recorder, worker) = Recorder::start(
            projects_dir.clone(),
            vec!["app".to_string()],
            Log::new(Redactor::new([SECRET])),
        )
        .unwrap();
        let hooks = Hooks {
            projects_dir,
            checkouts: BTreeMap::from([("app".to_string(), vec![self.dir.join("src")])]),
            redactor: Arc::new(redactor),
            recorder,
        };
        (hooks, worker)
    }

    /// 적힌 `(이벤트, 도구, 판정, 세션)`이 `n`줄이 될 때까지 기다린다.
    fn rows(&self, n: usize) -> Vec<[String; 4]> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let rows = self.rows_now();
            if rows.len() >= n {
                return rows;
            }
            assert!(Instant::now() < deadline, "{n}줄이 오지 않음: {rows:?}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn rows_now(&self) -> Vec<[String; 4]> {
        let conn = Connection::open(self.journal()).unwrap();
        conn.busy_timeout(PATIENCE).unwrap();
        let has_table = "SELECT count(*) FROM sqlite_master WHERE name = 'hook_events'";
        if conn
            .query_row(has_table, [], |r| r.get::<_, i64>(0))
            .unwrap()
            == 0
        {
            return Vec::new();
        }
        let mut stmt = conn
            .prepare("SELECT event, tool, decision, session_id FROM hook_events ORDER BY id")
            .unwrap();
        let rows = stmt
            .query_map([], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?]))
            .unwrap();
        rows.map(Result::unwrap).collect()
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
}

impl Daemon {
    fn start(mut cmd: Command) -> Daemon {
        let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let addr = loop {
            let line = lines.next().expect("듣기 전에 끝남").unwrap();
            if let Some((_, rest)) = line.split_once("http://") {
                break rest.split(' ').next().unwrap().to_string();
            }
        };
        // 파이프가 차면 데몬이 멈춘다
        thread::spawn(move || lines.for_each(drop));
        Daemon { child, addr }
    }

    fn hook(&self, body: &str) -> (u16, String) {
        self.send(
            &format!("Host: {}\r\nAuthorization: Bearer {TOKEN}\r\n", self.addr),
            body,
        )
    }

    /// `Content-Type` 없이 보낸다. `headers`는 줄마다 `\r\n`으로 끝난다.
    fn send(&self, headers: &str, body: &str) -> (u16, String) {
        let mut conn = TcpStream::connect(&self.addr).unwrap();
        conn.set_read_timeout(Some(PATIENCE)).unwrap();
        write!(
            conn,
            "POST /hooks HTTP/1.1\r\n{headers}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut raw = String::new();
        conn.read_to_string(&mut raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, body.to_string())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 거절한 답이면 이유를 돌려준다. 본문이 비었으면 `None`이다.
fn denied(body: &str) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    let answer: Value = serde_json::from_str(body).unwrap();
    let out = &answer["hookSpecificOutput"];
    assert_eq!(out["hookEventName"], "PreToolUse", "{body}");
    assert_eq!(out["permissionDecision"], "deny", "{body}");
    Some(
        out["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .to_string(),
    )
}

/// 한쪽에만 있는 이벤트도 실패한다.
#[test]
fn settings_example_matches_the_hook_table() {
    let settings: Value = serde_json::from_str(include_str!(
        "../../../examples/personal/factoryd/claude-settings.json"
    ))
    .unwrap();
    let config = include_str!("../../../examples/personal/factoryd/factoryd.toml");
    let listen = factoryd::config::parse(config).unwrap().listen;
    let token = factoryd::config::TOKEN_ENV;

    let want: serde_json::Map<String, Value> = HOOKS
        .iter()
        .map(|h| {
            let mut group = json!({"hooks": [{
                "type": "http",
                "url": format!("http://{listen}/hooks"),
                "timeout": h.timeout,
                "onFailure": h.on_failure,
                "headers": {"Authorization": format!("Bearer ${token}")},
                "allowedEnvVars": [token],
            }]});
            if let Some(matcher) = h.matcher {
                group["matcher"] = json!(matcher);
            }
            (h.event.to_string(), json!([group]))
        })
        .collect();
    assert_eq!(settings, json!({ "hooks": want }));

    // 표가 함께 바뀌어도 저널을 지키는 훅은 막는 쪽이어야 한다
    let blocking: Vec<_> = HOOKS.iter().filter(|h| h.on_failure == "block").collect();
    assert_eq!(blocking.len(), 1);
    assert_eq!(blocking[0].event, "PreToolUse");
}

#[test]
fn unjudged_edit_is_not_a_success() {
    let site = Site::new("unjudged");
    let edit = site.edit(&site.path("src/README.md"));
    let mut daemon = site.start();
    let write = |more: Value| site.body("PreToolUse", more);
    let unreadable = [
        String::new(),
        edit[..edit.len() - 1].to_string(),
        "[]".to_string(),
        json!({"tool_name": "Write", "tool_input": {"file_path": "/x"}}).to_string(),
        write(json!({"tool_name": "Write"})),
        write(json!({"tool_name": "Write", "tool_input": null})),
        write(json!({"tool_name": "Write", "tool_input": {}})),
        write(json!({"tool_name": "Edit", "tool_input": {"path": "/x"}})),
        write(json!({"tool_name": "NotebookEdit", "tool_input": {"file_path": null}})),
        write(json!({"tool_name": "Write", "tool_input": {"file_path": 7}})),
        write(json!({"tool_input": {"file_path": "/x"}})),
        // 같은 필드가 두 번이면 Claude Code가 어느 것을 쓸지 모른다
        r#"{"hook_event_name":"PreToolUse","tool_name":"Write","tool_input":{"file_path":"/x","file_path":"/y"}}"#.to_string(),
        site.body("PreToolUs", json!({})),
    ];
    for body in &unreadable {
        let (status, answer) = daemon.hook(body);
        assert_eq!(status, 400, "{body}: {answer}");
        let error: Value = serde_json::from_str(&answer).unwrap();
        assert!(error["error"]["code"].is_string(), "{answer}");
    }
    let host = format!("Host: {}\r\n", daemon.addr);
    assert_eq!(daemon.send(&host, &edit).0, 401);
    assert_eq!(daemon.hook(&edit), (200, String::new()));

    // 신호를 받은 데몬은 연결을 받지 않는다. Claude Code에는 연결 실패다
    let pid = daemon.child.id().to_string();
    assert!(Command::new("kill").arg(pid).status().unwrap().success());
    assert!(daemon.child.wait().unwrap().success());
    assert!(TcpStream::connect(&daemon.addr).is_err());

    // 끝내기가 큐를 닫은 뒤에 처리한 요청
    let (hooks, worker) = site.hooks();
    hooks.recorder.finish(worker, None);
    for event in HOOKS.map(|h| h.event) {
        let input = json!({"tool_name": "Write", "tool_input": {"file_path": "/x"}});
        let answer = hooks.answer(site.body(event, input).as_bytes());
        assert_eq!(answer.status.as_u16(), 503, "{event}: {answer:?}");
    }
}

#[test]
fn edits_under_a_state_dir_are_denied() {
    let site = Site::new("state");
    symlink(site.path("projects/app/.factory"), site.path("src/state")).unwrap();
    symlink(
        site.path("projects/app/.factory/journal.db"),
        site.path("src/db"),
    )
    .unwrap();
    symlink(
        site.path("projects/app/.factory/later"),
        site.path("src/dangling"),
    )
    .unwrap();
    symlink(
        site.path("projects/app/.factory"),
        site.path("projects/app/.factory/work/up"),
    )
    .unwrap();
    // 상태 폴더가 링크인 프로젝트
    fs::create_dir_all(site.path("elsewhere")).unwrap();
    fs::create_dir_all(site.path("projects/linked")).unwrap();
    symlink(
        site.path("elsewhere"),
        site.path("projects/linked/.factory"),
    )
    .unwrap();
    // `projects` 밖의 폴더로 가는 링크. 뒤에 `..`이 오면 글자로는 `.factory`이고 링크를 따라가면 `other/.factory`다
    fs::create_dir_all(site.path("other/deep")).unwrap();
    symlink(site.path("other/deep"), site.path("projects/app/link")).unwrap();
    // 끊어진 링크가 하나 있어도 나머지 판정은 그대로다
    symlink(site.path("nowhere"), site.path("projects/gone")).unwrap();
    let daemon = site.start();

    let kept = [
        "projects/app/.factory/journal.db",
        "projects/app/.factory/journal.db-wal",
        "projects/app/.factory",
        "projects/app/.factory/new/dir/file",
        "projects/app/.factory/work",
        "projects/app/.factory/work/up/journal.db",
        "src/state/journal.db",
        "src/state/new",
        "src/db",
        "elsewhere/journal.db",
        // 아직 없는 상태 폴더
        "projects/new/.factory/journal.db",
    ];
    for path in kept {
        let (status, body) = daemon.hook(&site.edit(&site.path(path)));
        assert_eq!(status, 200, "{path}: {body}");
        let reason = denied(&body).unwrap_or_else(|| panic!("{path}: 막지 않음"));
        assert!(reason.contains(".factory"), "{path}: {reason}");
        assert!(!body.contains(path), "{path}: {body}");
    }
    // `..`은 어디로 가든 막고 `..` 없이 다시 부르게 한다
    let parents = [
        "projects/app/link/../.factory/journal.db",
        "projects/app/.factory/work/../journal.db",
        "src/../projects/app/.factory/journal.db",
        "src/missing/../../projects/app/.factory/journal.db",
        "src/missing/../README.md",
        "src/pkg/../README.md",
        "src/pkg/..",
    ];
    for path in parents {
        let (status, body) = daemon.hook(&site.edit(&site.path(path)));
        assert_eq!(status, 200, "{path}: {body}");
        let reason = denied(&body).unwrap_or_else(|| panic!("{path}: 막지 않음"));
        assert!(
            reason.contains(".. 없는 절대 경로로 다시"),
            "{path}: {reason}"
        );
        assert!(!body.contains(path), "{path}: {body}");
    }
    let unresolved = [
        site.path("src/dangling"),
        "README.md".to_string(),
        "~/README.md".to_string(),
        String::new(),
        "/nul\0".to_string(),
    ];
    for path in &unresolved {
        let (status, body) = daemon.hook(&site.edit(path));
        assert_eq!(status, 200, "{path:?}: {body}");
        let reason = denied(&body).unwrap_or_else(|| panic!("{path:?}: 막지 않음"));
        assert!(reason.contains("실제 위치"), "{path:?}: {reason}");
    }
    let free = [
        "src/README.md",
        "src/new/dir/file",
        "src/README.md/x",
        // 이름에 점이 이어진 것은 `..`이 아니다
        "src/..notes/a..b",
        "projects/app/link/x",
        "projects/app/factory.yaml",
        "projects/app/.factory/work/T-1/main.go",
        "projects/app/.factory/work/T-2/new.go",
        "src/state/work/T-1/main.go",
    ];
    for path in free {
        let answer = daemon.hook(&site.edit(&site.path(path)));
        assert_eq!(answer, (200, String::new()), "{path}");
    }

    // 도구와 경로 필드마다 같다. 경로가 둘이면 둘 다 본다
    let journal = site.path("projects/app/.factory/journal.db");
    let readme = site.path("src/README.md");
    for (tool, input) in [
        ("Edit", json!({"file_path": journal})),
        ("NotebookEdit", json!({"notebook_path": journal})),
        (
            "NotebookEdit",
            json!({"file_path": readme, "notebook_path": journal}),
        ),
        (
            "NotebookEdit",
            json!({"file_path": journal, "notebook_path": readme}),
        ),
        (
            "NotebookEdit",
            json!({"file_path": readme, "notebook_path": site.path("src/pkg/../README.md")}),
        ),
    ] {
        let body = site.body(
            "PreToolUse",
            json!({"tool_name": tool, "tool_input": input}),
        );
        assert!(denied(&daemon.hook(&body).1).is_some(), "{body}");
    }
    // 체크아웃 밖에서 온 편집은 적지 않아도 판정한다
    let outside = json!({"cwd": "/", "tool_name": "Write", "tool_input": {"file_path": journal}});
    let (_, body) = daemon.hook(&site.body("PreToolUse", outside));
    assert!(denied(&body).is_some(), "{body}");
}

/// `..`을 막는 것은 편집할 경로뿐이다. 설정의 `..`은 풀어서 상태 폴더를 찾는다.
#[test]
fn projects_dir_with_a_parent_step_is_still_kept() {
    let site = Site::new("parent");
    let (mut hooks, worker) = site.hooks();
    hooks.projects_dir = site.dir.join("src/../projects");
    let judge = |path: &str| {
        let answer = hooks.answer(site.edit(&site.path(path)).as_bytes());
        answer.body.map(|b| b.into_value().to_string())
    };
    let body = judge("projects/app/.factory/journal.db").unwrap();
    assert!(denied(&body).unwrap().contains(".factory"), "{body}");
    assert_eq!(judge("src/README.md"), None);
    hooks.recorder.finish(worker, None);
}

/// 지킬 폴더를 읽지 못하면 모든 편집을 막는다.
#[test]
fn unreadable_projects_dir_denies_edits() {
    let site = Site::new("unreadable");
    let (mut hooks, worker) = site.hooks();
    hooks.projects_dir = site.dir.join("nope");
    let answer = hooks.answer(site.edit(&site.path("src/README.md")).as_bytes());
    let body = answer.body.unwrap().into_value().to_string();
    assert!(denied(&body).unwrap().contains("실제 위치"), "{body}");
    hooks.recorder.finish(worker, None);
}

#[test]
fn hook_never_answers_allow() {
    let site = Site::new("allow");
    let daemon = site.start();
    let paths = [
        site.path("src/README.md"),
        site.path("projects/app/.factory/work/T-1/x"),
        site.path("projects/app/.factory/journal.db"),
        "relative".to_string(),
    ];
    let mut seen = BTreeSet::new();
    for event in HOOKS.map(|h| h.event) {
        for tool in ["Edit", "Write", "NotebookEdit", "Read", "Bash"] {
            for path in &paths {
                for mode in ["default", "acceptEdits", "bypassPermissions"] {
                    let more = json!({"tool_name": tool, "permission_mode": mode, "tool_input": {"file_path": path}});
                    let (status, body) = daemon.hook(&site.body(event, more));
                    assert_eq!(status, 200, "{body}");
                    // 의견이 없으면 본문이 비어 사용자의 권한 확인이 그대로 남는다
                    let deny = denied(&body).is_some();
                    assert!(!deny || event == "PreToolUse", "{event}: {body}");
                    seen.insert(deny);
                }
            }
        }
    }
    assert_eq!(seen, BTreeSet::from([false, true]));
}

#[test]
fn records_each_event_with_its_decision() {
    let site = Site::new("rows");
    // 링크로 들어온 체크아웃도 같은 폴더다
    symlink(site.path("src"), site.path("link")).unwrap();
    let daemon = site.start();
    let journal = site.path("projects/app/.factory/journal.db");
    let send = |body: String| {
        let (status, answer) = daemon.hook(&body);
        assert_eq!(status, 200, "{body}: {answer}");
    };
    send(site.edit(&site.path("src/README.md")));
    send(site.edit(&journal));
    send(site.body(
        "PostToolUse",
        json!({"tool_name": "Bash", "duration_ms": 12, "cwd": site.path("src/pkg")}),
    ));
    send(site.body(
        "PostToolUseFailure",
        json!({"tool_name": "Bash", "error": "글", "cwd": site.path("link")}),
    ));
    // 적을 저널이 없는 자리는 버린다
    for cwd in [
        json!("/"),
        json!(site.path("nope")),
        json!("src"),
        Value::Null,
    ] {
        send(site.body("PostToolUse", json!({"tool_name": "버림", "cwd": cwd})));
    }
    // axum의 기본 상한(2MiB)보다 큰 도구 결과도 받는다
    let big = "x".repeat(5 << 20);
    send(site.body(
        "PostToolUse",
        json!({"tool_name": "Read", "tool_response": big}),
    ));
    send(site.body("SessionEnd", json!({"reason": "other"})));

    let row =
        |event: &str, tool: &str, decision: &str| [event, tool, decision, "s"].map(str::to_string);
    assert_eq!(
        site.rows(6),
        [
            row("PreToolUse", "Write", "none"),
            row("PreToolUse", "Write", "deny"),
            row("PostToolUse", "Bash", "ok"),
            row("PostToolUseFailure", "Bash", "failed"),
            row("PostToolUse", "Read", "ok"),
            row("SessionEnd", "", ""),
        ]
    );
    let conn = Connection::open(site.journal()).unwrap();
    let (at, ms): (i64, i64) = conn
        .query_row(
            "SELECT created_at, duration_ms FROM hook_events WHERE id = 3",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(ms, 12);
    assert!((factoryd::rss::now_millis() - at).abs() < 10 * 60 * 1000);
}

/// 큐가 차면 기록만 하는 훅은 503이고 편집의 판정은 그대로 나간다.
#[test]
fn full_queue_refuses_records_but_still_judges() {
    let site = Site::new("full");
    let conn = Connection::open(site.journal()).unwrap();
    // 쓰기 스레드가 잠금을 기다리는 동안 큐가 찬다
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let (hooks, worker) = site.hooks();
    let post = site.body("PostToolUse", json!({"tool_name": "Bash"}));
    let edit = site.edit(&site.path("projects/app/.factory/journal.db"));
    let deadline = Instant::now() + PATIENCE;
    let (mut refused, mut judged) = (false, false);
    while !(refused && judged) {
        assert!(Instant::now() < deadline, "큐가 차지 않음");
        let answer = hooks.answer(post.as_bytes());
        if answer.status.as_u16() != 503 {
            assert_eq!(answer.status.as_u16(), 200);
            continue;
        }
        refused = true;
        let before = hooks.recorder.status().dropped();
        let answer = hooks.answer(edit.as_bytes());
        assert_eq!(answer.status.as_u16(), 200);
        assert!(denied(&answer.body.unwrap().into_value().to_string()).is_some());
        judged = hooks.recorder.status().dropped() > before;
    }
    conn.execute_batch("COMMIT").unwrap();
    hooks.recorder.finish(worker, None);
}

fn assert_masked(what: &str, text: &str) {
    // 자른 조각도 남으면 안 된다
    for part in ["planted", "ghp_"] {
        assert!(!text.contains(part), "{what}: {text}");
    }
}

#[test]
fn hooks_mask_planted_secrets() {
    let site = Site::new("mask");
    let daemon = site.start();
    let both = format!("{SECRET} {SHAPED}");

    // 응답. 이벤트 이름은 오류 글에 옮겨 적는다
    let (status, body) = daemon.hook(&site.body(&both, json!({})));
    assert_eq!(status, 400);
    let message = serde_json::from_str::<Value>(&body).unwrap()["error"]["message"].take();
    assert!(message.as_str().unwrap().contains("*** ***"), "{body}");
    assert_masked("unknown_event", &body);
    // 자르는 자리에 걸친 비밀값
    for pad in 150..200 {
        let event = format!("{}{SECRET}", "x".repeat(pad));
        assert_masked("자른 오류", &daemon.hook(&site.body(&event, json!({}))).1);
    }
    // 받은 값을 오류 글에 옮겨 적지 않는다
    let wrong = site.body(
        "PostToolUse",
        json!({"duration_ms": format!("받은 값 {both}")}),
    );
    let (status, body) = daemon.hook(&wrong);
    assert_eq!(status, 400);
    assert!(!body.contains("받은 값"), "{body}");

    // 기록
    let path = site.path(&format!("projects/app/.factory/{both}"));
    let edit = json!({"tool_name": "Write", "session_id": both, "tool_input": {"file_path": path, "content": both}});
    let (_, body) = daemon.hook(&site.body("PreToolUse", edit));
    assert!(denied(&body).is_some(), "{body}");
    assert_masked("거절", &body);
    let mut sent = 1;
    for (event, pad) in [
        ("PostToolUse", 0),
        ("PostToolUseFailure", 0),
        ("SessionEnd", 0),
        ("PostToolUse", 1),
    ] {
        for secret in [SECRET, SHAPED] {
            // pad가 1이면 값이 자르는 자리(64자, 200자)에 걸친다
            let session = format!("{}{secret}", "s ".repeat(pad * 28));
            let tool = format!("{}{secret}", "t ".repeat(pad * 95));
            let more = json!({"session_id": session, "tool_name": tool, "tool_response": both, "error": both});
            let (status, body) = daemon.hook(&site.body(event, more));
            assert_eq!((status, body.as_str()), (200, ""));
            sent += 1;
        }
    }
    for row in site.rows(sent) {
        let [_, tool, _, session] = &row;
        assert_masked("기록", &format!("{row:?}"));
        assert!(session.contains("***"), "{row:?}");
        assert!(tool == "Write" || tool.contains("***"), "{row:?}");
        assert!(
            session.chars().count() <= 64 && tool.chars().count() <= 200,
            "{row:?}"
        );
    }
    // 저널 파일 어디에도 없다
    for name in ["journal.db", "journal.db-wal"] {
        if let Ok(bytes) = fs::read(site.journal().with_file_name(name)) {
            assert_masked(name, &String::from_utf8_lossy(&bytes));
        }
    }
}

#[test]
fn long_names_are_cut() {
    let site = Site::new("cut");
    let daemon = site.start();
    let more = json!({"session_id": "가".repeat(65), "tool_name": "나".repeat(201)});
    assert_eq!(daemon.hook(&site.body("PostToolUse", more)).0, 200);
    let [_, tool, _, session] = &site.rows(1)[0];
    assert_eq!((session, tool), (&"가".repeat(64), &"나".repeat(200)));
}

/// 읽히는 훅이라도 바깥에서 온 것은 처리하지 않는다. 경로마다의 사례는 `serve.rs`에 있다.
#[test]
fn foreign_host_and_origin_are_refused() {
    let site = Site::new("origin");
    let daemon = site.start();
    let hook = |tool: &str| site.body("PostToolUse", json!({"tool_name": tool}));
    let auth = format!("Authorization: Bearer {TOKEN}\r\n");
    for headers in [
        "Host: example.com\r\n",
        "Host: 127.0.0.1\r\nOrigin: http://example.com\r\n",
        "Host: 127.0.0.1\r\nOrigin: null\r\n",
    ] {
        let answer = daemon.send(&format!("{headers}{auth}"), &hook("바깥"));
        assert_eq!(answer, (403, String::new()), "{headers:?}");
    }
    assert_eq!(daemon.hook(&hook("안")), (200, String::new()));
    let tools: Vec<_> = site.rows(1).into_iter().map(|[_, tool, ..]| tool).collect();
    assert_eq!(tools, ["안"]);
}
