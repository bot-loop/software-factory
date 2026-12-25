//! 실행 파일을 띄워 `/mcp`의 도구를 부른다. 계약은 `docs/design/rust-stage3.md` 「MCP 읽기 도구」에 있다.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use factoryd::tools::MAX_CHARS;
use ontology::flags;
use rusqlite::{params, Connection};
use serde_json::{json, Value};

const GO_SCHEMA: &str = include_str!("../../../testdata/journal/go-schema.sql");
const FIXTURE: &str = include_str!("../../../testdata/journal/fixture.sql");
const TOKEN: &str = "test-token_0123456789-abcdefghijklmnop";
/// 데몬이 값을 아는 비밀값. JSON과 표 출력에서 꼴이 바뀌는 글자를 넣는다.
const SECRET: &str = "planted-\"secret\"  value";
/// 데몬이 값을 모르고 모양으로 찾는 비밀값.
const SHAPED: &str = "ghp_0123456789abcdefghijABCDEFGHIJ012345";
/// 여러 줄이고 두 따옴표가 모두 든 비밀값. 짧은 줄은 혼자서는 찾지 못하고, `repr` 꼴은 어느 쪽도 모른다.
const LINES: &str = "planted-'multi'-\"one\"\nzq7\nplanted-'multi'-\"two\"";
/// 다른 빌드가 도는 컴퓨터에서도 넘기지 않게 넉넉히 둔다.
const PATIENCE: Duration = Duration::from_secs(60);

fn testdata(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name)
}

fn make_journal(path: &Path, sql: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.pragma_update(None, "journal_mode", "wal").unwrap();
    conn.execute_batch(sql).unwrap();
}

/// 테스트 하나의 폴더. 데몬이 표본을 적는 `home`에는 저널이 없어 파일이 바뀌지 않는다. 끝나면 지운다.
struct Site {
    dir: PathBuf,
}

impl Site {
    fn new(name: &str) -> Site {
        let dir = std::env::temp_dir().join(format!("factoryd-mcp-{}-{name}", std::process::id()));
        fs::create_dir_all(dir.join("projects/home")).unwrap();
        fs::create_dir_all(dir.join("wiki")).unwrap();
        fs::write(dir.join("wiki/page.md"), "# 글\n").unwrap();
        fs::copy(testdata("ontology/schema.yaml"), dir.join("schema.yaml")).unwrap();
        Site { dir }
    }

    fn journal(&self, project: &str) -> PathBuf {
        self.dir
            .join("projects")
            .join(project)
            .join(".factory/journal.db")
    }

    /// Go의 표가 든 저널에 `sql`을 넣는다.
    fn with_journal(self, project: &str, sql: &str) -> Site {
        make_journal(&self.journal(project), &format!("{GO_SCHEMA}\n{sql}"));
        self
    }

    /// 저널이 아닌 파일을 저널 자리에 둔다.
    fn with_broken_journal(self, project: &str) -> Site {
        let path = self.journal(project);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "SQLite 파일이 아님. ".repeat(50)).unwrap();
        self
    }

    fn wiki_file(&self, rel: &str, text: &str) {
        let path = self.dir.join("wiki").join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn start(&self) -> Daemon {
        let config = self.dir.join("factoryd.toml");
        let text = format!(
            "listen = '127.0.0.1:0'\nprojects_dir = '{0}/projects'\nhome = 'home'\nschema = '{0}/schema.yaml'\nwiki = '{0}/wiki'\n",
            self.dir.display()
        );
        fs::write(&config, text).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_factoryd"));
        cmd.arg("serve").arg("-c").arg(config);
        for name in redact::base_env_names() {
            cmd.env_remove(name);
        }
        cmd.env("FACTORYD_TOKEN", TOKEN)
            .env("GH_TOKEN", SECRET)
            .env("JIRA_API_TOKEN", LINES);
        // 골든을 쓴 때와 시간대(crates/ontology/tests/parity.rs)
        cmd.env("TZ", "Asia/Seoul")
            .env("ONTOLOGY_NOW", "2026-12-18T12:00:00+09:00");
        Daemon::start(cmd)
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

    /// `/mcp`에 본문 하나를 보내고 상태, 머리, 본문을 받는다.
    fn post(&self, body: &str) -> (u16, String, String) {
        let mut conn = TcpStream::connect(&self.addr).unwrap();
        conn.set_read_timeout(Some(PATIENCE)).unwrap();
        write!(
            conn,
            "POST /mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            self.addr,
            body.len()
        )
        .unwrap();
        let mut raw = String::new();
        conn.read_to_string(&mut raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head.to_lowercase(), body.to_string())
    }

    fn rpc(&self, method: &str, params: Value) -> Value {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let (status, _, body) = self.post(&body.to_string());
        assert_eq!(status, 200, "{method}: {body}");
        serde_json::from_str(&body).unwrap()
    }

    fn tools(&self) -> Vec<Value> {
        let list = self.rpc("tools/list", json!({}));
        list["result"]["tools"].as_array().unwrap().clone()
    }

    /// 도구의 `result`를 통째로 돌려준다.
    fn call(&self, tool: &str, args: Value) -> Value {
        let mut answer = self.rpc("tools/call", json!({"name": tool, "arguments": args}));
        let result = answer["result"].take();
        assert!(result.is_object(), "{tool}: {answer}");
        // 글과 구조가 같은 값이다
        let text = result["content"][0]["text"].as_str().unwrap();
        if let Ok(v) = serde_json::from_str::<Value>(text) {
            assert_eq!(v, result["structuredContent"]);
        }
        result
    }

    fn ok(&self, tool: &str, args: Value) -> Value {
        let mut result = self.call(tool, args);
        assert_eq!(result["isError"], false, "{result}");
        result["structuredContent"].take()
    }

    /// 도구 오류의 코드와 글.
    fn err(&self, tool: &str, args: Value) -> (String, String) {
        let result = self.call(tool, args);
        assert_eq!(result["isError"], true, "{result}");
        let error = &result["structuredContent"]["error"];
        let text = |key: &str| error[key].as_str().unwrap().to_string();
        (text("code"), text("message"))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn names(tools: &[Value]) -> BTreeSet<&str> {
    tools.iter().map(|t| t["name"].as_str().unwrap()).collect()
}

#[test]
fn every_tool_is_marked_read_only() {
    let site = Site::new("hints");
    let tools = site.start().tools();
    assert_eq!(
        names(&tools),
        BTreeSet::from([
            "journal_status",
            "ontology_query",
            "wiki_check",
            "wiki_search"
        ])
    );
    for t in tools {
        assert_eq!(t["annotations"]["readOnlyHint"], true, "{t}");
        assert_eq!(t["annotations"]["openWorldHint"], false, "{t}");
        // 모르는 인자를 거절한다는 것을 부르는 쪽이 미리 안다
        assert_eq!(t["inputSchema"]["additionalProperties"], false, "{t}");
    }
}

#[test]
fn introduces_itself_without_a_session() {
    let site = Site::new("init");
    let daemon = site.start();
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": {"name": "test", "version": "1"}}});
    let (status, head, body) = daemon.post(&init.to_string());
    assert_eq!(status, 200, "{body}");
    assert!(head.contains("content-type: application/json"), "{head}");
    assert!(!head.contains("mcp-session-id"), "{head}");
    let answer: Value = serde_json::from_str(&body).unwrap();
    let info = &answer["result"]["serverInfo"];
    assert_eq!(info["name"], "factoryd");
    assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
}

/// 도구마다 성공과 실패를 하나 이상 부른다. `tools/list`의 도구에 사례가 없으면 실패한다.
struct ToolCase {
    tool: &'static str,
    args: Value,
    fails: bool,
}

/// 심은 비밀값이 결과나 오류 글에 실리는 호출들. 저널과 위키는 [`planted`]의 것이다.
fn cases(daemon: &Daemon) -> Vec<ToolCase> {
    let case = |tool, args, fails| ToolCase { tool, args, fails };
    let cases = vec![
        case("ontology_query", json!({"args": ["list", "run"]}), false),
        case(
            "ontology_query",
            json!({"args": ["show", "run", "1"], "project": "app", "format": "json"}),
            false,
        ),
        case("ontology_query", json!({"args": ["q", SECRET]}), true),
        case("ontology_query", json!({"args": ["q", SHAPED]}), true),
        case("ontology_query", json!({"args": [SECRET]}), true),
        case("journal_status", json!({}), false),
        case("journal_status", json!({"project": SECRET}), true),
        case("journal_status", json!({"project": SHAPED}), true),
        case("wiki_check", json!({"check": "conflicts"}), false),
        // 읽지 못한 원본의 이름에 비밀값이 있다
        case("wiki_check", json!({"check": "repeated_findings"}), true),
        case("wiki_check", json!({"check": "retire_candidates"}), true),
        // 머리말과 읽은 방식의 줄을 따옴표로 싸서 옮겨 적는다
        case("wiki_check", json!({"check": "structure"}), false),
        case("wiki_check", json!({"check": "weak_norms"}), false),
        case("wiki_search", json!({"query": "심은 앞"}), false),
        // 비밀값이 파일 이름에만 있다
        case("wiki_search", json!({"query": "열쇠"}), false),
        case("wiki_search", json!({"query": "여러줄"}), false),
        case(
            "wiki_search",
            json!({"query": format!("1 2 3 4 5 6 7 8 {SECRET} {SHAPED}")}),
            true,
        ),
    ];
    let tools = daemon.tools();
    for fails in [false, true] {
        let covered: BTreeSet<&str> = cases
            .iter()
            .filter(|c| c.fails == fails)
            .map(|c| c.tool)
            .collect();
        assert_eq!(
            covered,
            names(&tools),
            "사례가 없는 도구가 있음(실패 사례: {fails})"
        );
    }
    cases
}

/// 제목과 주소에 비밀값이 든 저널과 본문과 파일 이름에 비밀값이 든 위키. 일감 하나는 사람 차례, 하나는 도는 중이다.
fn planted(name: &str) -> Site {
    let site = Site::new(name).with_journal("app", "");
    let conn = Connection::open(site.journal("app")).unwrap();
    for (task, outcome, ended) in [("T-1", "escalated", Some(2)), ("T-2", "", None)] {
        conn.execute(
            "INSERT INTO runs (task_id, title, started_at, ended_at, outcome, attempts, url) VALUES (?1, ?2, 1, ?3, ?4, 1, ?5)",
            params![
                task,
                format!("앞 {SECRET} 가운데 {SHAPED} 뒤"),
                ended,
                outcome,
                format!("https://example.org/{SECRET}/{SHAPED}")
            ],
        )
        .unwrap();
    }
    site.wiki_file(
        "wiki/심은 글.md",
        &format!("---\ntitle: 심은 글\n---\n## 어긋나는 것\n- 앞 {SECRET} 가운데 {SHAPED} 뒤\n"),
    );
    for secret in [SECRET, SHAPED, LINES] {
        site.wiki_file(&format!("wiki/열쇠 {secret}.md"), "글\n");
    }
    site.wiki_file(
        "wiki/머리말.md",
        &format!("---\ntitle: 머리말\n앞 {LINES} 뒤\n---\n본문\n"),
    );
    site.wiki_file("wiki/여러 줄.md", &format!("여러줄 {LINES} 뒤\n"));
    site.wiki_file("raw-reading.txt", &format!("앞 {LINES} 뒤\n"));
    // 등록하지 않은 원본이라 --add-raw가 돌면 목록이 생긴다
    site.wiki_file("raw/2026-12-01-원본.md", "원본\n");
    let broken = format!("raw/2026-12-01-실행-{SECRET}-{SHAPED}.md");
    site.wiki_file(&broken, "");
    fs::write(site.dir.join("wiki").join(broken), b"\xff").unwrap();
    site
}

/// 비밀값의 조각. 공백과 따옴표가 바뀐 꼴도 잡는다.
fn assert_masked(what: &str, answer: &Value) {
    let text = answer.to_string();
    assert!(text.contains("***"), "{what}: 비밀값이 실리지 않음: {text}");
    for piece in ["planted", "secret", "ghp_", "ABCDEFGHIJ", "multi", "zq7"] {
        assert!(!text.contains(piece), "{what}: {piece}가 남음: {text}");
    }
}

#[test]
fn every_tool_masks_planted_secrets() {
    let site = planted("mask");
    let daemon = site.start();
    for c in cases(&daemon) {
        let result = daemon.call(c.tool, c.args.clone());
        assert_eq!(result["isError"], c.fails, "{result}");
        assert_masked(&format!("{} {}", c.tool, c.args), &result);
    }

    // 스키마는 요청마다 읽으므로 데몬을 다시 켜지 않아도 오류가 바뀐다
    fs::write(site.dir.join("schema.yaml"), format!("'{SECRET}': 1\n")).unwrap();
    let result = daemon.call("ontology_query", json!({"args": ["types"]}));
    assert_eq!(
        result["structuredContent"]["error"]["code"], "query_failed",
        "{result}"
    );
    assert_masked("스키마 오류", &result);
}

/// 파일마다 내용. 읽기 연결이 남길 수 있는 `-wal`, `-shm`은 뺀다.
fn files(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for e in fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        let name = path.to_string_lossy();
        if path.is_dir() {
            files(&path, out);
        } else if !name.ends_with("-wal") && !name.ends_with("-shm") {
            let content = fs::read(&path).unwrap();
            out.insert(path, content);
        }
    }
}

#[test]
fn tools_leave_projects_and_wiki_unchanged() {
    let site = planted("unchanged");
    let snapshot = || {
        let mut out = BTreeMap::new();
        files(&site.dir, &mut out);
        out
    };
    let daemon = site.start();
    let before = snapshot();
    assert!(before.contains_key(&site.journal("app")));
    for c in cases(&daemon) {
        let result = daemon.call(c.tool, c.args.clone());
        assert_eq!(result["isError"], c.fails, "{result}");
        let after = snapshot();
        let changed: Vec<_> = before
            .keys()
            .chain(after.keys())
            .filter(|p| before.get(*p) != after.get(*p))
            .collect();
        assert!(changed.is_empty(), "{} {}: {changed:?}", c.tool, c.args);
    }
    // -wal에만 적힌 것도 본다
    let conn = Connection::open(site.journal("app")).unwrap();
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM runs"), 2);
    let tables = "SELECT count(*) FROM sqlite_master WHERE name IN ('journal_parts', 'daemon_samples', 'hook_events')";
    assert_eq!(count(tables), 0);
}

/// 저널에 쓰는 타입의 이름이 읽기 도구의 소스에 없다.
#[test]
fn read_state_has_no_writer() {
    const WRITERS: [&str; 3] = ["Writer", "Recorder", "CoreJournal"];
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sources = BTreeMap::new();
    files(&src.join("tools"), &mut sources);
    sources.insert(src.join("mcp.rs"), fs::read(src.join("mcp.rs")).unwrap());
    assert!(sources.len() >= 4, "{:?}", sources.keys());
    for (path, text) in sources {
        let text = String::from_utf8(text).unwrap();
        for name in WRITERS {
            assert!(!text.contains(name), "{}: {name}", path.display());
        }
    }
    // 이름이 바뀌어 아무것도 못 잡게 되면 여기서 드러난다
    let writers = [
        "../journal/src/writer.rs",
        "src/recorder.rs",
        "../journal/src/core.rs",
    ];
    for (name, path) in WRITERS.into_iter().zip(writers) {
        let text = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
        assert!(text.contains(&format!("pub struct {name}")), "{path}");
    }
}

/// 비밀값이 자르는 자리에 걸치게 심는다. 자른 뒤에 가리면 앞부분이 남는다.
#[test]
fn secrets_are_masked_before_cutting() {
    let site = Site::new("cut").with_journal("app", "");
    let daemon = site.start();
    let conn = Connection::open(site.journal("app")).unwrap();
    let put = |pad: usize| {
        conn.execute("DELETE FROM runs", []).unwrap();
        conn.execute(
            "INSERT INTO runs (task_id, title, url, started_at) VALUES ('T-1', '', ?1, 1)",
            [format!("{}{SHAPED}", "가".repeat(pad))],
        )
        .unwrap();
    };
    // 가리지 않은 출력에서 비밀값이 시작하는 자리
    let args: Vec<String> = [
        "-s",
        site.dir.join("schema.yaml").to_str().unwrap(),
        "-d",
        site.journal("app").to_str().unwrap(),
        "count",
        "run",
        "url",
    ]
    .map(String::from)
    .to_vec();
    let start = |pad| {
        put(pad);
        let (out, err, code) = ontology::cli::cli(&args, &ontology::cli::system_env().unwrap());
        assert_eq!(code, 0, "{err}");
        let at = out.find(SHAPED).unwrap();
        out[..at].chars().count()
    };
    let before_url = start(0);
    let pad = MAX_CHARS - before_url - 20;
    assert_eq!(start(pad), MAX_CHARS - 20);

    let query = json!({"args": ["count", "run", "url"], "project": "app"});
    let out = daemon.ok("ontology_query", query);
    let text = out["output"].as_str().unwrap();
    assert!(!text.contains("ghp_"), "비밀값의 앞부분이 남음");
    assert!(text.contains("가***"), "비밀값이 자르는 자리에 없음");
    assert!(text.chars().count() <= MAX_CHARS);
}

/// 점검과 검색은 글을 옮겨 적으며 자른다. 비밀값이 그 자리에 걸치면 읽을 때 가려야 앞부분이 남지 않는다.
#[test]
fn wiki_text_is_masked_before_cutting() {
    let site = Site::new("wiki-cut");
    let daemon = site.start();
    for (check, limit) in [
        ("conflicts", 80),
        ("candidates", 80),
        ("repeated_findings", 300),
        ("search", 200),
    ] {
        let line = format!("{} {SHAPED}", "가".repeat(limit - 10));
        for n in [1, 2] {
            site.wiki_file(
                &format!("wiki/글 {n}.md"),
                &format!("---\nsources: [raw/{n}.md]\n---\n## 어긋나는 것\n- {line}\n## 규범 후보\n- {line}\n\n{line}\n"),
            );
            site.wiki_file(
                &format!("raw/2026-12-0{n}-실행-T-{n}.md"),
                &format!("### 2026-12-0{n} 실행\n시도 1 리뷰 지적:\n  - [some-key] {line}\n"),
            );
        }
        let out = if check == "search" {
            daemon.ok("wiki_search", json!({"query": "가가"}))
        } else {
            daemon.ok("wiki_check", json!({ "check": check }))
        };
        assert_masked(check, &out);
    }
    // 비밀값의 조각으로 찾아서 있는지 알아낼 수 없다
    let found = daemon.ok("wiki_search", json!({"query": &SHAPED[..8]}));
    assert_eq!(found["total"], 0, "{found}");
}

/// 파일 이름에 든 비밀값은 조각으로도 전체로도 찾아지지 않는다. `total`이 갈리면 한 글자씩 알아낼 수 있다.
#[test]
fn names_do_not_reveal_secrets_to_search() {
    let site = Site::new("wiki-names");
    for secret in [SHAPED, SECRET, LINES] {
        site.wiki_file(&format!("wiki/이름 {secret}.md"), "글\n");
        site.wiki_file(&format!("norms/{secret}.md"), "글\n");
    }
    let daemon = site.start();
    for query in [
        "ghp_0123",
        "HIJ012345",
        "ghp_9",
        SHAPED,
        "planted-",
        "value",
        "zq7",
        "multi",
        SECRET,
    ] {
        let found = daemon.ok("wiki_search", json!({ "query": query }));
        assert_eq!(found["total"], 0, "{query}: {found}");
    }
    let found = daemon.ok("wiki_search", json!({"query": "이름"}));
    assert_eq!(found["total"], 3, "{found}");
    for page in found["matches"].as_array().unwrap() {
        assert_eq!(page["title"], "이름 ***", "{page}");
        assert_eq!(page["path"], "wiki/이름 ***.md", "{page}");
    }
}

/// 저장소 밖의 글, 크기, 있는지 여부가 어느 점검과 검색에서도 나오지 않는다.
#[cfg(unix)]
#[test]
fn wiki_tools_stay_inside_the_repository() {
    use std::os::unix::fs::symlink;
    const LEAK: &str = "OUTSIDE-TEXT-LEAK";
    let site = Site::new("wiki-outside");
    let root = site.dir.join("wiki");
    let outside = site.dir.join("밖.md");
    let page = format!(
        "---\ntitle: x\nsources: [raw/{LEAK}.md]\nupdated: 2020-01-01\n---\n## 어긋나는 것\n- {LEAK}\n## 규범 후보\n- {LEAK}\n"
    );
    fs::write(&outside, &page).unwrap();
    let daemon = site.start();
    let every_answer = || {
        let checks = CHECKS.iter().map(|(name, _)| {
            let answer = daemon.call("wiki_check", json!({ "check": name }));
            (name.to_string(), answer)
        });
        let found = daemon.call("wiki_search", json!({"query": "x"}));
        let search = ("검색".to_string(), found);
        let answers: BTreeMap<String, Value> = checks.chain([search]).collect();
        for (name, answer) in &answers {
            assert!(!answer.to_string().contains(LEAK), "{name}: {answer}");
        }
        answers
    };

    // 페이지가 밖으로 나가는 링크면 점검은 까닭을 적은 오류, 검색은 skipped다
    fs::create_dir_all(root.join("wiki")).unwrap();
    symlink(&outside, root.join("wiki/x.md")).unwrap();
    let linked = every_answer();
    let conflicts = &linked["conflicts"];
    assert_eq!(conflicts["isError"], true, "{conflicts}");
    let error = &conflicts["structuredContent"]["error"];
    assert_eq!(error["code"], "wiki_unavailable");
    assert!(error["message"].as_str().unwrap().contains("wiki/x.md"));
    let search = &linked["검색"]["structuredContent"];
    assert_eq!(
        (&search["total"], &search["skipped"]),
        (&json!(0), &json!(["wiki/x.md"]))
    );
    // 가리키는 파일이 없을 때와 답이 같아 밖에 무엇이 있는지 알 수 없다
    fs::remove_file(&outside).unwrap();
    assert_eq!(every_answer(), linked);
    fs::remove_file(root.join("wiki/x.md")).unwrap();

    // 근거의 `..`, 원본과 목록의 링크
    site.wiki_file(
        "wiki/안.md",
        "---\ntitle: 안\nsources: [raw/../../밖.md, raw/2026-12-01-실행-T-1.md]\nupdated: 2026-12-01\n---\n글\n",
    );
    fs::create_dir_all(root.join("raw")).unwrap();
    for name in ["raw/2026-12-01-실행-T-1.md", "raw/MANIFEST", "README.md"] {
        symlink(&outside, root.join(name)).unwrap();
    }
    let missing = every_answer();
    let run = format!("### 2026-12-01 실행\n시도 1 리뷰 지적:\n  - [some-key] {LEAK} 안\n");
    fs::write(&outside, run).unwrap();
    assert_eq!(every_answer(), missing);

    // 폴더째 밖으로 나가면 빈 폴더로 보지 않고 오류다
    let elsewhere = site.dir.join("밖 폴더");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("x.md"), &page).unwrap();
    fs::remove_dir_all(root.join("wiki")).unwrap();
    symlink(&elsewhere, root.join("wiki")).unwrap();
    for (name, answer) in every_answer() {
        assert_eq!(answer["isError"], true, "{name}: {answer}");
    }
}

/// 상한을 넘는 파일은 읽지 않고 알린다.
#[test]
fn huge_wiki_files_are_reported_not_read() {
    const LIMIT: usize = 1024 * 1024;
    let site = Site::new("wiki-huge");
    let daemon = site.start();
    let text = |len: usize| format!("---\n---\n낱말{}", "x".repeat(len - 14));
    site.wiki_file("wiki/큰 글.md", &text(LIMIT));
    let found = daemon.ok("wiki_search", json!({"query": "낱말"}));
    assert_eq!(
        (&found["total"], &found["skipped"]),
        (&json!(1), &json!([]))
    );
    site.wiki_file("wiki/큰 글.md", &text(LIMIT + 1));
    let found = daemon.ok("wiki_search", json!({"query": "낱말"}));
    assert_eq!(
        (&found["total"], &found["skipped"]),
        (&json!(0), &json!(["wiki/큰 글.md"]))
    );
    let (code, message) = daemon.err("wiki_check", json!({"check": "conflicts"}));
    assert_eq!(code, "wiki_unavailable");
    assert!(
        message.contains("큰 글.md") && message.contains("상한"),
        "{message}"
    );
}

/// 이름 있는 파이프를 읽으면 쓰는 쪽을 기다리느라 자리가 영영 돌아오지 않는다.
#[cfg(unix)]
#[test]
fn wiki_pipes_are_reported_not_read() {
    let site = Site::new("wiki-pipe");
    site.wiki_file("wiki/글.md", "낱말\n");
    let pipe = site.dir.join("wiki/wiki/파이프.md");
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    let daemon = site.start();
    let found = daemon.ok("wiki_search", json!({"query": "낱말"}));
    assert_eq!(
        (&found["total"], &found["skipped"]),
        (&json!(1), &json!(["wiki/파이프.md"]))
    );
    let (code, message) = daemon.err("wiki_check", json!({"check": "conflicts"}));
    assert_eq!(code, "wiki_unavailable");
    assert!(message.contains("파이프.md"), "{message}");
}

/// 글은 가려서 읽어도 해시와 바이트 수는 파일의 것이다.
#[test]
fn hashes_and_sizes_come_from_the_file() {
    let site = Site::new("wiki-bytes");
    let raw = format!("{SHAPED}\n");
    site.wiki_file("raw/2026-12-01-가.md", &raw);
    // sha256sum으로 구한 `raw`의 해시
    site.wiki_file(
        "raw/MANIFEST",
        "4bad3331acfd87b11dc1df6103137cc29edf7e1cd4580f7b11ef04ee703d6a96  raw/2026-12-01-가.md\n",
    );
    let page = format!(
        "---\ntitle: 가\nsources: [raw/2026-12-01-가.md]\nupdated: 2026-12-02\n---\n{SHAPED}\n"
    );
    site.wiki_file("wiki/가.md", &page);
    let norm = |title: &str| {
        let text = format!("---\ntitle: {title}\n---\n{SHAPED}");
        site.wiki_file(&format!("norms/{title}.md"), &format!("{text}\n"));
        format!("## {title}.md\n\n{text}\n\n").len()
    };
    let together = norm("배포 규범") + norm("새 배포 규범");
    let daemon = site.start();
    let lines = |args: Value| daemon.ok("wiki_check", args)["lines"].to_string();
    let structure = lines(json!({"check": "structure"}));
    assert!(!structure.contains("내용이 바뀌었습니다"), "{structure}");
    let compression = lines(json!({"check": "compression"}));
    for want in [
        format!("페이지가 {}바이트", page.len()),
        format!("합({}바이트)", raw.len()),
    ] {
        assert!(compression.contains(&want), "{want}: {compression}");
    }
    let co_trigger = lines(json!({"check": "co_trigger", "max_bytes": 10}));
    let want = format!("합이 {together}바이트");
    assert!(co_trigger.contains(&want), "{want}: {co_trigger}");
}

#[test]
fn long_answers_are_cut_and_say_so() {
    let sql = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000)
        INSERT INTO runs (task_id, title, started_at, ended_at, outcome)
        SELECT 'T-' || i, printf('%.*c', 300, 'x'), i, i, 'escalated' FROM n;
        INSERT INTO runs (task_id, title, started_at) VALUES ('LAST', 'y', 1)";
    let site = Site::new("long").with_journal("app", sql);
    let daemon = site.start();

    let text = daemon.ok("ontology_query", json!({"args": ["list", "run"]}));
    assert_eq!(text["truncated"], true);
    let lines = text["output"].as_str().unwrap();
    assert!(lines.ends_with('\n') && lines.chars().count() <= MAX_CHARS);
    let list = daemon.ok(
        "ontology_query",
        json!({"args": ["list", "run"], "format": "json"}),
    );
    assert_eq!(list["truncated"], true);
    assert!(!list["output"].as_array().unwrap().is_empty());
    let short = daemon.ok(
        "ontology_query",
        json!({"args": ["count", "run", "outcome"]}),
    );
    assert_eq!(short["truncated"], false);

    // 줄은 새것부터 50개이고 수는 전체다
    let status = daemon.ok("journal_status", json!({}));
    let app = &status["projects"][0];
    assert_eq!(app["blocked"]["total"], 1000);
    let rows = app["blocked"]["rows"].as_array().unwrap();
    assert_eq!((rows.len(), &rows[0]["task_id"]), (50, &json!("T-1000")));
    assert_eq!(app["blocked"]["truncated"], false);
    assert_eq!(app["running"]["rows"][0]["task_id"], "LAST");

    // 제목이 길면 줄이 준다. 앞 묶음이 다 써도 뒤 묶음의 수는 남는다
    let conn = Connection::open(site.journal("app")).unwrap();
    conn.execute(
        "UPDATE runs SET title = printf('%.*c', 3000, 'z') WHERE ended_at IS NOT NULL",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE runs SET title = printf('%.*c', 5000, 'z') WHERE task_id = 'LAST'",
        [],
    )
    .unwrap();
    let status = daemon.ok("journal_status", json!({}));
    let app = &status["projects"][0];
    assert_eq!(app["blocked"]["total"], 1000);
    assert_eq!(app["blocked"]["truncated"], true);
    assert_eq!(app["blocked"]["rows"].as_array().unwrap().len(), 12);
    let last = json!({"total": 1, "rows": [], "truncated": true});
    assert_eq!(app["running"], last);
    assert!(status["projects"].to_string().chars().count() < MAX_CHARS + 500);
}

/// 쓰는 형식이 달라 견주기 전에 맞춘다: 새것부터이고, 때는 UTC 글이고, 없는 때는 null이다.
fn from_board(rows: &Value) -> Value {
    let mut rows = rows.as_array().unwrap().clone();
    rows.reverse();
    for r in &mut rows {
        let since = match r["since"].as_i64().unwrap() {
            0 => Value::Null,
            ms => {
                let at = Connection::open_in_memory().unwrap().query_row(
                    "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', ?1 / 1000, 'unixepoch')",
                    [ms],
                    |r| r.get::<_, String>(0),
                );
                at.unwrap().into()
            }
        };
        r["since"] = since;
    }
    json!({"total": rows.len(), "rows": rows, "truncated": false})
}

/// `board.json`은 Go의 `Journal.Board`가 같은 저널에서 읽은 것이다.
#[test]
fn status_matches_the_go_board() {
    let site = Site::new("board")
        .with_journal("app", FIXTURE)
        .with_journal("empty", "")
        .with_broken_journal("junk");
    let daemon = site.start();
    let go: Value =
        serde_json::from_str(&fs::read_to_string(testdata("journal/board.json")).unwrap()).unwrap();

    let status = daemon.ok("journal_status", json!({}));
    let projects = status["projects"].as_array().unwrap();
    let order: Vec<_> = projects.iter().map(|p| &p["project"]).collect();
    assert_eq!(order, ["app", "empty", "junk"]);
    for group in ["blocked", "waiting", "running"] {
        assert_eq!(projects[0][group], from_board(&go[group]), "{group}");
        assert_eq!(projects[1][group]["total"], 0);
    }
    // 저널 하나가 깨져도 나머지는 그대로 나온다
    assert_eq!(projects[2]["error"]["code"], "journal_unavailable");
    assert!(projects[2].get("blocked").is_none());

    let one = daemon.ok("journal_status", json!({"project": "app"}));
    assert_eq!(one["projects"], json!([projects[0]]));
    let (code, message) = daemon.err("journal_status", json!({"project": "junk"}));
    assert_eq!(code, "journal_unavailable");
    assert!(message.starts_with("junk: "), "{message}");
    // 저널이 없는 폴더와 폴더가 아닌 이름은 모르는 프로젝트다
    for name in ["home", "nope", "../projects/app", ""] {
        for (tool, args) in [
            ("journal_status", json!({"project": name})),
            (
                "ontology_query",
                json!({"project": name, "args": ["list", "run"]}),
            ),
        ] {
            let (code, message) = daemon.err(tool, args);
            assert_eq!(code, "unknown_project", "{tool} {name:?}");
            assert!(message.ends_with("app, empty, junk"), "{message}");
        }
    }
}

/// 기다리는 동안 `ready`가 참이 되는 상태를 돌려준다.
fn wait_status(daemon: &Daemon, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let status = daemon.ok("journal_status", json!({}))["daemon"].take();
        if ready(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "{status}");
        thread::sleep(Duration::from_millis(50));
    }
}

/// 시작 표본을 적을 저널이 없으므로 쓰기가 한 번 실패한다.
#[test]
fn write_errors_show_up_in_status() {
    let site = Site::new("errors");
    let daemon = site.start();
    let status = wait_status(&daemon, |s| s["write_errors"] != 0);
    assert_eq!(status["write_errors"], 1);
    let last = status["last_write_error"].as_str().unwrap();
    assert!(last.starts_with("home: 저널 "), "{last}");
    // 표본을 읽지 못한 까닭도 숨기지 않는다
    let samples = status["samples_error"].as_str().unwrap();
    assert!(samples.contains("없음"), "{samples}");
}

#[test]
fn status_reports_the_daemon_memory() {
    let site = Site::new("memory").with_journal("home", "");
    let daemon = site.start();
    let journal = site.journal("home");
    // 시작 표본을 적은 뒤의 상태다
    let status = wait_status(&daemon, |s| s["queued"] == 0);
    assert_eq!(status["pid"], daemon.child.id());
    assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));
    assert!(status["rss_bytes"].as_i64().unwrap() > 1 << 20, "{status}");
    assert_eq!(status["rss_after_hour_bytes"], Value::Null);
    for (key, want) in [
        ("dropped", json!(0)),
        ("write_errors", json!(0)),
        ("last_write_error", json!("")),
        ("samples_error", json!("")),
    ] {
        assert_eq!(status[key], want, "{status}");
    }

    let first = {
        let mut found = Vec::new();
        let deadline = Instant::now() + PATIENCE;
        while found.is_empty() {
            assert!(Instant::now() < deadline, "시작 표본이 없음");
            found = journal::Reader::open(&journal).unwrap().samples(0).unwrap();
        }
        found.remove(0)
    };
    let hour = 60 * 60 * 1000;
    let own = journal::DaemonSample {
        created_at: first.started_at + hour,
        rss_bytes: 1 << 40,
        ..first.clone()
    };
    // 앞서 돌던 데몬의 표본은 견주지 않는다
    let other = journal::DaemonSample {
        pid: first.pid + 1,
        rss_bytes: 1 << 41,
        ..own.clone()
    };
    let rows = [other, own].map(journal::Record::Sample);
    journal::Writer::new(&journal).append(&rows).unwrap();
    let status = wait_status(&daemon, |_| true);
    assert_eq!(status["rss_after_hour_bytes"], 1i64 << 40);
    assert_eq!(status["rss_max_day_bytes"], 1i64 << 40);
}

#[test]
fn wrong_calls_are_tool_errors() {
    let site = Site::new("wrong").with_journal("app", FIXTURE);
    let daemon = site.start();
    for (args, want) in [
        (json!({"args": []}), "bad_input"),
        (
            json!({"args": ["-C", "/", "list", "run"]}),
            "arg_not_allowed",
        ),
        (json!({"args": ["act"]}), "arg_not_allowed"),
        (json!({"args": ["q", "nope"]}), "query_failed"),
        // -json을 받지 않는 명령은 ontology가 거절한다
        (json!({"args": ["check"], "format": "json"}), "query_failed"),
        // 사용법은 싣지 않는다
        (json!({"args": ["show", "run", "1"]}), "query_failed"),
        (json!({"args": ["list"]}), "query_failed"),
    ] {
        let (code, message) = daemon.err("ontology_query", args.clone());
        assert_eq!(code, want, "{args}: {message}");
        assert!(
            !message.is_empty() && !message.contains("사용법:"),
            "{args}: {message}"
        );
    }
    // 모르는 필드와 틀린 타입은 rmcp가 도구 오류로 낸다
    for (tool, args) in [
        (
            "ontology_query",
            json!({"args": ["types"], "schema": "/etc/passwd"}),
        ),
        ("ontology_query", json!({"args": "types"})),
        (
            "ontology_query",
            json!({"args": ["types"], "format": "csv"}),
        ),
        ("journal_status", json!({"projects": "app"})),
        ("wiki_check", json!({})),
        ("wiki_check", json!({"check": "add_raw"})),
        ("wiki_check", json!({"check": "orphans", "root": "/etc"})),
        ("wiki_search", json!({"query": "글", "in": "raw"})),
    ] {
        assert_eq!(daemon.call(tool, args.clone())["isError"], true, "{args}");
    }
    let unknown = daemon.rpc("tools/call", json!({"name": "nope", "arguments": {}}));
    assert!(unknown["error"]["code"].is_i64(), "{unknown}");
}

#[test]
fn wrong_wiki_calls_are_tool_errors() {
    let site = Site::new("wiki-wrong");
    let daemon = site.start();
    for (tool, args) in [
        ("wiki_check", json!({"check": "orphans", "days": 3})),
        ("wiki_check", json!({"check": "cold", "days": 0})),
        ("wiki_search", json!({"query": ""})),
        ("wiki_search", json!({"query": "가".repeat(201)})),
        ("wiki_search", json!({"query": "글", "limit": 0})),
        ("wiki_search", json!({"query": "글", "limit": 51})),
    ] {
        assert_eq!(daemon.err(tool, args.clone()).0, "bad_input", "{args}");
    }
    // 폴더가 없어지면 찾은 것이 없다고 답하지 않는다
    fs::remove_dir_all(site.dir.join("wiki")).unwrap();
    for (tool, args) in [
        ("wiki_check", json!({"check": "orphans"})),
        ("wiki_search", json!({"query": "글"})),
    ] {
        assert_eq!(daemon.err(tool, args).0, "wiki_unavailable", "{tool}");
    }
}

/// 점검마다 `lint.py`의 옵션. 도구가 바꾼 인자와 따로 적는다.
const CHECKS: [(&str, &[&str]); 16] = [
    ("structure", &[]),
    ("uncited", &["--uncited"]),
    ("stale_norms", &["--stale-norms"]),
    ("repeated_findings", &["--repeated-findings"]),
    ("retire_candidates", &["--retire-candidates"]),
    ("conflicts", &["--conflicts"]),
    ("candidates", &["--candidates"]),
    ("compression", &["--compression"]),
    ("similar", &["--similar"]),
    ("orphans", &["--orphans"]),
    ("cold", &["--cold"]),
    ("newer_sources", &["--newer-sources"]),
    ("superseded", &["--superseded"]),
    ("weak_norms", &["--weak-norms"]),
    ("overdue", &["--overdue"]),
    ("co_trigger", &["--co-trigger"]),
];

/// `lint.py`와 대조한 `wiki::cli::cli`와 점검마다 결과를 견준다. 폴더는 그 대조의 사례다.
#[test]
fn wiki_check_matches_the_wiki_cli() {
    use wiki::cli::{cli, Env};
    let golden: Value =
        serde_json::from_str(&fs::read_to_string(testdata("wiki/golden.json")).unwrap()).unwrap();
    let site = Site::new("wiki-cli");
    let daemon = site.start();
    let root = site.dir.join("wiki");
    let redactor = redact::Redactor::new([SECRET]);
    let mut found: BTreeMap<&str, usize> = BTreeMap::new();
    let (mut ran, mut failed) = (0, 0);
    for case in golden["cases"].as_array().unwrap() {
        let planted = case["files"].as_object().unwrap();
        // 글로 적힌 사례만 고른다
        if !planted.values().all(Value::is_string) {
            continue;
        }
        fs::remove_dir_all(&root).unwrap();
        fs::create_dir_all(&root).unwrap();
        for (rel, text) in planted {
            match rel.strip_suffix('/') {
                Some(dir) => fs::create_dir_all(root.join(dir)).unwrap(),
                None => site.wiki_file(rel, text.as_str().unwrap()),
            }
        }
        let mut before = BTreeMap::new();
        files(&root, &mut before);
        let extra: [(&str, Value, &[&str]); 2] = [
            (
                "cold",
                json!({"check": "cold", "days": 1}),
                &["--cold", "1"],
            ),
            (
                "co_trigger",
                json!({"check": "co_trigger", "max_bytes": 10}),
                &["--co-trigger", "--max-bytes", "10"],
            ),
        ];
        let runs = CHECKS
            .iter()
            .map(|(name, args)| (*name, json!({ "check": name }), *args))
            .chain(extra);
        for (name, input, args) in runs {
            let mut argv = vec!["--root".to_string(), root.display().to_string()];
            argv.extend(args.iter().map(|a| a.to_string()));
            let mut env = Env {
                today: wiki::date::today(),
                stdin: &mut || Ok(Vec::new()),
            };
            let (out, err, code) = cli(&argv, &mut wiki::fsio::Disk, &mut env);
            let what = format!("{} {input}", case["name"]);
            ran += 1;
            if !err.is_empty() {
                failed += 1;
                let (code, message) = daemon.err("wiki_check", input);
                assert_eq!(
                    (code.as_str(), message.as_str()),
                    ("wiki_unavailable", err.trim()),
                    "{what}"
                );
                continue;
            }
            let lines: Vec<String> = out
                .split_terminator('\n')
                .map(|l| redactor.text(l))
                .collect();
            *found.entry(name).or_default() += usize::from(!lines.is_empty());
            let got = daemon.ok("wiki_check", input);
            let want = json!({"found": code == 1, "lines": lines, "truncated": false});
            assert_eq!(got, want, "{what}");
        }
        let mut after = BTreeMap::new();
        files(&root, &mut after);
        assert!(after == before, "{}: 위키가 바뀜", case["name"]);
    }
    println!("{ran}번 견줌. 읽지 못한 것 {failed}번. 줄이 있던 것 {found:?}");
    assert!(ran > 1000, "{ran}");
    for (name, _) in CHECKS {
        assert!(
            found.get(name).is_some_and(|n| *n > 0),
            "{name}: 줄이 나온 사례가 없음"
        );
    }
}

#[test]
fn wiki_search_answers_with_pages() {
    let site = Site::new("search");
    site.wiki_file(
        "wiki/셸 스크립트.md",
        &format!(
            "---\ntitle: 셸 스크립트\nsuperseded_by: 새 셸\n---\n{}\n",
            "셸".repeat(300)
        ),
    );
    site.wiki_file("wiki/index.md", "[[셸 스크립트]]\n");
    site.wiki_file("norms/dash.md", "셸은 dash로 씀\n");
    site.wiki_file("raw/2026-12-01-셸.md", "셸\n");
    fs::write(site.dir.join("wiki/norms/깨짐.md"), b"\xff").unwrap();
    let daemon = site.start();
    let shell = json!({
        "path": "wiki/셸 스크립트.md", "title": "셸 스크립트", "superseded": true, "hits": 302,
        "lines": [
            {"line": 2, "text": "title: 셸 스크립트"},
            {"line": 3, "text": "superseded_by: 새 셸"},
            {"line": 5, "text": "셸".repeat(200)},
        ],
    });
    let dash = json!({
        "path": "norms/dash.md", "title": "dash", "superseded": false, "hits": 1,
        "lines": [{"line": 1, "text": "셸은 dash로 씀"}],
    });
    for (args, matches, skipped) in [
        (
            json!({"query": "셸"}),
            json!([shell, dash]),
            json!(["norms/깨짐.md"]),
        ),
        (
            json!({"query": "셸", "in": "wiki"}),
            json!([shell]),
            json!([]),
        ),
        (
            json!({"query": "셸", "in": "norms"}),
            json!([dash]),
            json!(["norms/깨짐.md"]),
        ),
    ] {
        let out = daemon.ok("wiki_search", args.clone());
        let total = matches.as_array().unwrap().len();
        let want =
            json!({"total": total, "matches": matches, "skipped": skipped, "truncated": false});
        assert_eq!(out, want, "{args}");
    }
    // 수는 전체이고 페이지는 limit까지, 안 적으면 10개다
    for n in 0..12 {
        site.wiki_file(&format!("wiki/적음 {n}.md"), "글\n");
    }
    let default = daemon.ok("wiki_search", json!({"query": "적음"}));
    assert_eq!(
        (
            &default["total"],
            default["matches"].as_array().unwrap().len()
        ),
        (&json!(12), 10)
    );
    for n in 0..60 {
        let line = "\u{1}".repeat(300);
        site.wiki_file(
            &format!("wiki/많음 {n:02}.md"),
            &format!("많음 {line}\n많음 {line}\n많음 {line}\n"),
        );
        fs::write(
            site.dir
                .join(format!("wiki/wiki/{}{n:02}.md", "깨".repeat(70))),
            b"\xff",
        )
        .unwrap();
    }
    let few = daemon.ok("wiki_search", json!({"query": "많음", "limit": 2}));
    assert_eq!(
        (&few["total"], few["matches"].as_array().unwrap().len()),
        (&json!(60), 2)
    );
    let short = daemon.ok("wiki_search", json!({"query": "셸"}));
    assert_eq!(short["matches"].as_array().unwrap().len(), 2);
    assert_eq!(short["truncated"], true, "읽지 못한 목록이 잘림");
    let many = daemon.ok("wiki_search", json!({"query": "많음", "limit": 50}));
    assert_eq!(
        (&many["total"], &many["truncated"]),
        (&json!(60), &json!(true))
    );
    let shown = many["matches"].as_array().unwrap().len();
    assert!(shown > 0 && shown < 50, "{shown}");
    assert!(many.to_string().chars().count() <= MAX_CHARS + 100);
}

/// 도구로 적을 수 있게 바꾼 골든 사례.
struct Golden {
    name: String,
    input: Value,
    code: i32,
    stdout: String,
    stderr: String,
}

/// 허용한 옵션과 명령, 기본 스키마, 저널 `alpha.db`·`beta.db`나 `projects`(또는 저널 없이 되는 명령)인 사례를 고른다.
fn golden_cases() -> Vec<Golden> {
    struct Quiet;
    impl flags::Diag for Quiet {
        fn write_line(&mut self, _: &str) {}
        fn set_json(&mut self, _: bool) {}
    }
    const OPTIONS: [&str; 10] = [
        "s", "d", "C", "json", "sum", "wide", "share", "delta", "stat", "ratio",
    ];
    const COMMANDS: [&str; 7] = ["types", "list", "count", "show", "q", "check", "report"];

    let golden = testdata("ontology/golden");
    let allowed = fs::read_to_string(golden.join("expected-diff.txt")).unwrap();
    let allowed: BTreeSet<&str> = allowed
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(name, _)| name)
        .collect();
    let mut out = Vec::new();
    for case in parity::read_cases(&testdata("ontology/cases.txt")).unwrap() {
        let Ok(f) = flags::parse(&case.args, flags::DEFS, "", &mut Quiet) else {
            continue;
        };
        let journal = match (f.string("d"), f.string("C")) {
            ("alpha.db", "") => Some("alpha"),
            ("beta.db", "") => Some("beta"),
            ("", "projects") => None,
            // 저널을 읽지 않는 명령
            ("", "") if f.narg() == 1 && ["types", "q"].contains(&f.arg(0)) => None,
            _ => continue,
        };
        if allowed.contains(case.name.as_str())
            || f.visited().any(|n| !OPTIONS.contains(&n))
            || (f.is_set("s") && f.string("s") != "schema.yaml")
            || !COMMANDS.contains(&f.arg(0))
        {
            continue;
        }
        let mut args: Vec<String> = f
            .visited()
            .filter(|n| !["s", "d", "C", "json"].contains(n))
            .map(|n| format!("-{n}={}", f.string(n)))
            .collect();
        args.extend(f.args.iter().cloned());
        let mut input = json!({"args": args});
        if let Some(project) = journal {
            input["project"] = project.into();
        }
        if f.boolean("json") {
            input["format"] = "json".into();
        }

        let text = fs::read_to_string(golden.join(format!("{}.out", case.name))).unwrap();
        let rest = text.strip_prefix("exit: ").unwrap();
        let (code, rest) = rest.split_once("\n--- stdout\n").unwrap();
        let (stdout, stderr) = rest.split_once("--- stderr\n").unwrap();
        out.push(Golden {
            name: case.name,
            input,
            code: code.parse().unwrap(),
            stdout: stdout.to_string(),
            stderr: stderr.replace(ontology::cli::USAGE, "").trim().to_string(),
        });
    }
    out
}

/// Go `ontology`가 쓴 골든과 종료 코드, 표준 출력, 오류 글을 견준다.
#[test]
fn ontology_query_matches_go_golden() {
    let site = Site::new("golden");
    let read = |name: &str| fs::read_to_string(testdata("ontology").join(name)).unwrap();
    let journal = read("journal.sql");
    let (ddl, alpha) = journal.split_once("-- ==== 데이터 ====").unwrap();
    let data = [
        ("alpha", alpha.to_string()),
        ("beta", read("journal-beta.sql")),
        ("gamma", read("journal-gamma.sql")),
    ];
    for (name, sql) in data {
        make_journal(&site.journal(name), &format!("{ddl}\n{sql}"));
    }
    let daemon = site.start();

    let cases = golden_cases();
    assert!(cases.len() >= 500, "견줄 사례가 {}개뿐임", cases.len());
    let root = format!("{}/", site.dir.display());
    let mut diffs = Vec::new();
    let mut cut = 0;
    for c in &cases {
        // 골든은 상대 경로로 돌렸다
        let relative = |text: &str| {
            let mut text = text.to_string();
            for name in ["alpha", "beta"] {
                if c.input["project"] == name {
                    let path = site.journal(name).display().to_string();
                    text = text.replace(&path, &format!("{name}.db"));
                }
            }
            text.replace(&root, "")
        };
        let result = daemon.call("ontology_query", c.input.clone());
        let got = &result["structuredContent"];
        let same = if c.code != 0 {
            let error = &got["error"];
            let message = error["message"].as_str().unwrap_or_default();
            error["code"] == "query_failed" && relative(message) == c.stderr
        } else if c.input["format"] == "json" {
            got["exit_code"] == 0
                && got["output"] == serde_json::from_str::<Value>(&c.stdout).unwrap()
        } else {
            let text = got["output"].as_str().unwrap_or_default();
            let want = if got["truncated"] == true {
                cut += 1;
                c.stdout.get(..text.len()).unwrap_or_default()
            } else {
                c.stdout.as_str()
            };
            got["exit_code"] == 0 && relative(text) == want
        };
        if !same {
            diffs.push(format!(
                "== {} {}\n-- Go({})\n{}{}\n-- 도구\n{got}",
                c.name, c.input, c.code, c.stdout, c.stderr
            ));
        }
    }
    println!("골든 {}개를 견줌. 잘린 것 {cut}개", cases.len());
    assert!(
        diffs.is_empty(),
        "Go와 다른 사례 {}개:\n{}",
        diffs.len(),
        diffs[..diffs.len().min(20)].join("\n")
    );
}

/// 등록 예시가 설정 예시의 주소와 데몬이 읽는 환경변수를 가리킨다.
#[test]
fn example_registration_points_at_the_example_config() {
    let mcp: Value =
        serde_json::from_str(include_str!("../../../examples/personal/factoryd/mcp.json")).unwrap();
    let config = include_str!("../../../examples/personal/factoryd/factoryd.toml");
    let listen = factoryd::config::parse(config).unwrap().listen;
    let auth = format!("Bearer ${{{}}}", factoryd::config::TOKEN_ENV);
    assert_eq!(
        mcp,
        json!({"type": "http", "url": format!("http://{listen}/mcp"), "headers": {"Authorization": auth}})
    );
}
