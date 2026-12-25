//! Go가 만든 저널을 함께 쓰는 규칙. 표 모양과 자료는 `testdata/journal/`에서 읽고 그 파일은 Go 테스트만 쓴다.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use journal::{Board, BoardRow, DaemonSample, HookEvent, JournalError, Reader, Record, Writer};
use rusqlite::types::Value;
use rusqlite::Connection;

const GO_SCHEMA: &str = include_str!("../../../testdata/journal/go-schema.sql");
const FIXTURE: &str = include_str!("../../../testdata/journal/fixture.sql");
const BOARD: &str = include_str!("../../../testdata/journal/board.json");

const GO_TABLES: [&str; 6] = [
    "runs",
    "steps",
    "context_pages",
    "findings",
    "checks",
    "shadow_merges",
];
const RUST_TABLES: [&str; 3] = ["daemon_samples", "hook_events", "journal_parts"];

/// 테스트 하나의 임시 폴더. 끝나면 지운다.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir =
            std::env::temp_dir().join(format!("journal-coexist-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    /// Go의 표와 자료가 든 저널을 만든다.
    fn journal(&self, mode: &str) -> PathBuf {
        let path = self.0.join("journal.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", mode).unwrap();
        conn.execute_batch(GO_SCHEMA).unwrap();
        conn.execute_batch(FIXTURE).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sample(at: i64) -> DaemonSample {
    DaemonSample {
        created_at: at,
        started_at: 1,
        pid: 42,
        rss_bytes: 5_242_880,
        version: "0.1.0".into(),
    }
}

fn hook(at: i64) -> Record {
    Record::Hook(HookEvent {
        created_at: at,
        session_id: "s-1".into(),
        event: "PreToolUse".into(),
        tool: "Edit".into(),
        decision: "none".into(),
        duration_ms: 3,
    })
}

fn count(path: &Path, table: &str) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

fn table_names(path: &Path) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap();
    let names = stmt.query_map([], |r| r.get(0)).unwrap();
    names.collect::<Result<_, _>>().unwrap()
}

fn rows(conn: &Connection, sql: &str) -> Vec<Vec<Value>> {
    let mut stmt = conn.prepare(sql).unwrap();
    let n = stmt.column_count();
    let found = stmt
        .query_map([], |r| (0..n).map(|i| r.get(i)).collect())
        .unwrap();
    found.collect::<Result<_, _>>().unwrap()
}

/// Go의 표와 색인의 정의, 모든 행.
fn go_state(path: &Path) -> Vec<(String, Vec<Vec<Value>>)> {
    let conn = Connection::open(path).unwrap();
    let mut state = Vec::new();
    for t in GO_TABLES {
        let ddl = format!(
            "SELECT type, name, sql FROM sqlite_master WHERE tbl_name = '{t}' ORDER BY name"
        );
        state.push((format!("{t} 정의"), rows(&conn, &ddl)));
        let all = rows(&conn, &format!("SELECT rowid, * FROM {t} ORDER BY rowid"));
        assert!(
            !all.is_empty(),
            "fixture.sql에 {t} 행이 없어 견줄 것이 없음"
        );
        state.push((format!("{t} 행"), all));
    }
    state
}

#[test]
fn append_leaves_go_tables_unchanged() {
    let dir = TempDir::new("unchanged");
    let path = dir.journal("wal");
    let before = go_state(&path);

    let writer = Writer::new(&path);
    let n = writer.append(&[Record::Sample(sample(10)), hook(10), hook(20)]);
    assert_eq!(n.unwrap(), 3);
    assert_eq!(go_state(&path), before, "append 뒤");
    assert_eq!(writer.prune(i64::MAX, 1000).unwrap(), 3);
    assert_eq!(go_state(&path), before, "prune 뒤");

    let mut want: Vec<&str> = GO_TABLES.iter().chain(&RUST_TABLES).copied().collect();
    want.sort_unstable();
    assert_eq!(table_names(&path), want);
    // 버전은 journal_parts에 두고 파일에 하나뿐인 user_version은 건드리지 않는다
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        rows(&conn, "PRAGMA user_version"),
        [vec![Value::Integer(0)]]
    );
    assert_eq!(
        rows(&conn, "SELECT name, version FROM journal_parts"),
        [vec![Value::Text("daemon".into()), Value::Integer(1)]]
    );
}

#[test]
fn appended_rows_are_read_back() {
    let dir = TempDir::new("readback");
    let path = dir.journal("wal");
    let reader = Reader::open(&path).unwrap();
    assert_eq!(reader.samples(0).unwrap(), [], "표가 아직 없음");

    let writer = Writer::new(&path);
    writer
        .append(&[
            Record::Sample(sample(30)),
            hook(15),
            Record::Sample(sample(10)),
            Record::Sample(sample(20)),
        ])
        .unwrap();
    assert_eq!(reader.samples(20).unwrap(), [sample(20), sample(30)]);
    let conn = Connection::open(&path).unwrap();
    let text = |s: &str| Value::Text(s.into());
    assert_eq!(
        rows(&conn, "SELECT * FROM hook_events"),
        [vec![
            Value::Integer(1),
            Value::Integer(15),
            text("s-1"),
            text("PreToolUse"),
            text("Edit"),
            text("none"),
            Value::Integer(3)
        ]]
    );
}

#[test]
fn prune_deletes_oldest_rows_up_to_the_limit() {
    let dir = TempDir::new("prune");
    let path = dir.journal("wal");
    let writer = Writer::new(&path);
    let mut records = vec![
        Record::Sample(sample(3)),
        Record::Sample(sample(1)),
        Record::Sample(sample(2)),
    ];
    records.extend((0..1100).map(hook));
    assert_eq!(writer.append(&records).unwrap(), 1103);

    assert_eq!(writer.prune(100, 2).unwrap(), 2);
    let reader = Reader::open(&path).unwrap();
    assert_eq!(reader.samples(0).unwrap(), [sample(3)]);
    assert_eq!(count(&path, "hook_events"), 1100);
    // before와 같은 때는 남는다
    assert_eq!(writer.prune(3, 1000).unwrap(), 3);
    assert_eq!(reader.samples(0).unwrap(), [sample(3)]);
    // 한 번에 1,000줄까지
    assert_eq!(writer.prune(i64::MAX, usize::MAX).unwrap(), 1000);
    assert_eq!(count(&path, "hook_events"), 98);
}

#[test]
fn writer_does_not_create_a_missing_journal() {
    let dir = TempDir::new("missing");
    let path = dir.0.join("journal.db");
    let e = Writer::new(&path).append(&[hook(1)]).unwrap_err();
    assert!(!path.exists(), "저널 파일을 만듦");
    assert!(matches!(&e, JournalError::Missing(p) if *p == path), "{e}");
    let e = Reader::open(&path).unwrap_err();
    assert!(!path.exists(), "저널 파일을 만듦");
    assert!(matches!(&e, JournalError::Missing(p) if *p == path), "{e}");
}

#[test]
fn files_that_are_not_journals_are_refused() {
    let dir = TempDir::new("foreign");
    let garbage = dir.0.join("garbage.db");
    fs::write(&garbage, "SQLite 파일이 아닌 글".repeat(100)).unwrap();
    let empty = dir.0.join("empty.db");
    fs::write(&empty, "").unwrap();
    let other = dir.0.join("other.db");
    let conn = Connection::open(&other).unwrap();
    conn.pragma_update(None, "journal_mode", "wal").unwrap();
    conn.execute_batch("CREATE TABLE notes (id INTEGER)")
        .unwrap();
    drop(conn);

    for path in [garbage, empty, other] {
        let before = fs::read(&path).unwrap();
        let e = Writer::new(&path).append(&[hook(1)]).unwrap_err();
        assert!(
            matches!(&e, JournalError::NotAJournal(p) if *p == path),
            "{e}"
        );
        let e = Reader::open(&path).unwrap_err();
        assert!(
            matches!(&e, JournalError::NotAJournal(p) if *p == path),
            "{e}"
        );
        assert_eq!(fs::read(&path).unwrap(), before, "{}", path.display());
    }
}

#[test]
fn writer_refuses_non_wal_journal() {
    let dir = TempDir::new("nonwal");
    let path = dir.journal("delete");
    let before = fs::read(&path).unwrap();
    let writer = Writer::new(&path);
    for e in [
        writer.append(&[hook(1)]).unwrap_err(),
        writer.prune(i64::MAX, 1).unwrap_err(),
    ] {
        assert!(
            matches!(&e, JournalError::NotWal(m) if m == "delete"),
            "{e}"
        );
    }
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn writer_refuses_newer_part_version() {
    let dir = TempDir::new("newer");
    let path = dir.journal("wal");
    let writer = Writer::new(&path);
    writer.append(&[Record::Sample(sample(1))]).unwrap();
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "UPDATE journal_parts SET version = 2;
         ALTER TABLE daemon_samples ADD COLUMN extra TEXT NOT NULL DEFAULT '';",
    )
    .unwrap();

    for e in [
        writer.append(&[hook(1)]).unwrap_err(),
        writer.prune(i64::MAX, 1).unwrap_err(),
    ] {
        assert!(
            matches!(&e, JournalError::TooNew { part, found: 2, known: 1 } if part == "daemon"),
            "{e}"
        );
    }
    assert_eq!(count(&path, "hook_events"), 0);
    assert_eq!(
        rows(&conn, "SELECT version FROM journal_parts"),
        [vec![Value::Integer(2)]]
    );
    // 읽기는 한다
    let reader = Reader::open(&path).unwrap();
    assert_eq!(reader.samples(0).unwrap(), [sample(1)]);
}

#[test]
fn writer_raises_an_older_part_version() {
    let dir = TempDir::new("older");
    let path = dir.journal("wal");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE journal_parts (name TEXT PRIMARY KEY, version INTEGER NOT NULL);
         INSERT INTO journal_parts VALUES ('daemon', 0), ('core', 7);",
    )
    .unwrap();
    Writer::new(&path).append(&[hook(1)]).unwrap();
    assert_eq!(count(&path, "hook_events"), 1);
    let part = |name: &str, v| vec![Value::Text(name.into()), Value::Integer(v)];
    assert_eq!(
        rows(
            &conn,
            "SELECT name, version FROM journal_parts ORDER BY name"
        ),
        [part("core", 7), part("daemon", 1)]
    );
}

#[test]
fn writer_waits_for_the_lock_then_gives_up() {
    let dir = TempDir::new("busy");
    let path = dir.journal("wal");
    let writer = Writer::new(&path);
    let holder = Connection::open(&path).unwrap();

    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let waiting = {
        let writer = writer.clone();
        thread::spawn(move || writer.append(&[hook(1)]))
    };
    thread::sleep(Duration::from_secs(1));
    holder.execute_batch("COMMIT").unwrap();
    assert_eq!(waiting.join().unwrap().unwrap(), 1);

    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let start = Instant::now();
    let e = writer.append(&[hook(2)]).unwrap_err();
    assert!(matches!(e, JournalError::Busy), "{e}");
    assert!(
        start.elapsed() >= Duration::from_millis(4500),
        "{:?}",
        start.elapsed()
    );
    holder.execute_batch("ROLLBACK").unwrap();
    assert_eq!(count(&path, "hook_events"), 1);
}

#[test]
fn board_matches_go() {
    let dir = TempDir::new("board");
    let board = Reader::open(&dir.journal("wal")).unwrap().board().unwrap();

    let golden: serde_json::Value = serde_json::from_str(BOARD).unwrap();
    let group = |name: &str| -> Vec<BoardRow> {
        let text = |r: &serde_json::Value, k: &str| r[k].as_str().unwrap().to_string();
        let rows = golden[name].as_array().unwrap();
        assert!(!rows.is_empty(), "board.json의 {name}이 비어 있음");
        rows.iter()
            .map(|r| BoardRow {
                task_id: text(r, "task_id"),
                title: text(r, "title"),
                outcome: text(r, "outcome"),
                cause: text(r, "cause"),
                url: text(r, "url"),
                since: r["since"].as_i64().unwrap(),
            })
            .collect()
    };
    let want = Board {
        running: group("running"),
        blocked: group("blocked"),
        waiting: group("waiting"),
    };
    assert_eq!(board, want);
}

/// Go 프로세스 둘과 Rust 쓰기 둘이 저널을 되풀이해 열고 닫으며 함께 쓴다.
/// `JOURNAL_GO_BIN`은 `go build ./internal/journal/testdata/writer`로 만든 실행 파일이다. CI에서는 없으면 실패한다.
#[test]
fn go_and_rust_write_side_by_side() {
    const GO_OPENS: i64 = 100;
    const GO_ROWS: i64 = 20;
    const RUST_OPENS: i64 = 200;
    const RUST_ROWS: i64 = 50;

    let Some(go) = std::env::var_os("JOURNAL_GO_BIN") else {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI에서는 JOURNAL_GO_BIN이 있어야 함"
        );
        eprintln!("JOURNAL_GO_BIN이 없어 Go와 함께 쓰는 대조는 건너뜁니다");
        return;
    };
    let dir = TempDir::new("sidebyside");
    let path = dir.journal("wal");
    let before = count(&path, "runs");

    let go: Vec<_> = (0..2)
        .map(|_| {
            Command::new(&go)
                .arg(&path)
                .args([GO_OPENS.to_string(), GO_ROWS.to_string()])
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let rust: Vec<_> = (0..2)
        .map(|_| {
            let writer = Writer::new(&path);
            thread::spawn(move || {
                let mut errors = Vec::new();
                for i in 0..RUST_OPENS {
                    let batch: Vec<_> = (0..RUST_ROWS).map(|_| hook(i)).collect();
                    if let Err(e) = writer.append(&batch) {
                        errors.push(e.to_string());
                    }
                }
                errors
            })
        })
        .collect();

    // 한쪽이 실패해도 다른 쪽을 끝까지 기다린 뒤에 견준다
    let mut errors = Vec::new();
    for t in rust {
        errors.extend(t.join().unwrap());
    }
    for child in go {
        let out = child.wait_with_output().unwrap();
        if !out.status.success() {
            errors.push(String::from_utf8_lossy(&out.stderr).into_owned());
        }
    }
    assert!(errors.is_empty(), "{errors:#?}");

    let runs = count(&path, "runs") - before;
    let hooks = count(&path, "hook_events");
    assert_eq!(runs, 2 * GO_OPENS * GO_ROWS);
    assert_eq!(hooks, 2 * RUST_OPENS * RUST_ROWS);
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        rows(&conn, "PRAGMA integrity_check"),
        [vec![Value::Text("ok".into())]]
    );
    // eprintln!은 통과한 테스트에서 가려지므로 CI 로그에 남게 직접 쓴다
    writeln!(
        std::io::stderr(),
        "go_and_rust_write_side_by_side: runs {runs}줄, hook_events {hooks}줄, 오류 0, integrity_check ok"
    )
    .unwrap();
}
