//! 실행 표의 정의와 쓰기, 넘기기. 표 모양은 `testdata/journal/go-schema.sql`에서 읽는다.
//! Go 바이너리와 번갈아 쓰는 테스트는 `FACTORY_GO_BIN`(`go build ./cmd/factory`)이 있을 때 돈다. CI에서는 없으면 실패한다.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use journal::{
    step, CauseStat, CheckTask, CiReworks, CoreJournal, DaemonSample, DoneStep, Entry, ExtractRow,
    Finding, Finish, JournalError, KindStat, LastRun, OpenRun, OutcomeStat, Pending, Reader,
    Record, ShadowStat, StepRecord, Usage, Watch, Writer,
};
use rusqlite::types::Value;
use rusqlite::Connection;

const GO_SCHEMA: &str = include_str!("../../../testdata/journal/go-schema.sql");
const GO_JOURNAL: &str = include_str!("../../../internal/journal/journal.go");

/// 열을 하나도 더하기 전의 Go가 만든 저널. 나중에 생긴 표도 없다.
const OLD_SCHEMA: &str = "
CREATE TABLE runs (
	id          INTEGER PRIMARY KEY,
	task_id     TEXT    NOT NULL,
	title       TEXT    NOT NULL,
	started_at  INTEGER NOT NULL,
	ended_at    INTEGER,
	outcome     TEXT    NOT NULL DEFAULT '',
	attempts    INTEGER NOT NULL DEFAULT 0,
	url         TEXT    NOT NULL DEFAULT '',
	detail      TEXT    NOT NULL DEFAULT ''
);
CREATE TABLE steps (
	id         INTEGER PRIMARY KEY,
	run_id     INTEGER NOT NULL REFERENCES runs(id),
	attempt    INTEGER NOT NULL,
	name       TEXT    NOT NULL,
	ok         INTEGER NOT NULL,
	detail     TEXT    NOT NULL,
	started_at INTEGER NOT NULL,
	ended_at   INTEGER NOT NULL
);
CREATE INDEX steps_run ON steps(run_id, name);
CREATE TABLE context_pages (
	id         INTEGER PRIMARY KEY,
	run_id     INTEGER NOT NULL REFERENCES runs(id),
	page       TEXT    NOT NULL,
	dropped    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX context_pages_run ON context_pages(run_id);
INSERT INTO runs VALUES (1, 'T-1', '옛 실행', 1000, 2000, 'published', 1, 'https://example.com/pr/1', '');
INSERT INTO steps VALUES (1, 1, 1, 'verify', 1, '', 1000, 2000);
INSERT INTO context_pages VALUES (1, 1, 'norms/a.md', 0);";

/// 테스트 하나의 임시 폴더. 끝나면 지운다.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("journal-core-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir.canonicalize().unwrap())
    }

    fn path(&self) -> PathBuf {
        self.0.join("journal.db")
    }

    fn created(&self) -> CoreJournal {
        CoreJournal::create(&self.path()).unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn go_journal(path: &Path, schema: &str, mode: &str) {
    let conn = Connection::open(path).unwrap();
    conn.pragma_update(None, "journal_mode", mode).unwrap();
    conn.execute_batch(schema).unwrap();
}

fn exec(path: &Path, sql: &str) {
    Connection::open(path).unwrap().execute_batch(sql).unwrap();
}

fn rows(path: &Path, sql: &str) -> Vec<Vec<Value>> {
    let conn = Connection::open(path).unwrap();
    let mut stmt = conn.prepare(sql).unwrap();
    let n = stmt.column_count();
    let found = stmt
        .query_map([], |r| (0..n).map(|i| r.get(i)).collect())
        .unwrap();
    found.collect::<Result<_, _>>().unwrap()
}

/// 글 한 열을 내는 질의의 결과.
fn strings(path: &Path, sql: &str) -> Vec<String> {
    rows(path, sql)
        .into_iter()
        .map(|mut row| match row.pop() {
            Some(Value::Text(s)) => s,
            other => panic!("{sql}: 글이 아님: {other:?}"),
        })
        .collect()
}

const DDL_OF_GO_TABLES: &str = "SELECT sql FROM sqlite_master
    WHERE sql IS NOT NULL AND name != 'journal_parts' ORDER BY rowid";

/// 표마다 열의 차례, 이름, 형, NOT NULL, 기본값, 기본 키.
fn columns(path: &Path) -> Vec<Vec<Value>> {
    rows(
        path,
        "SELECT m.name, c.* FROM sqlite_master m, pragma_table_info(m.name) c
         WHERE m.type = 'table' AND m.name != 'journal_parts' ORDER BY m.name, c.cid",
    )
}

/// 표의 정의와 넘기기가 바꿀 수 있는 줄 전부.
fn state(path: &Path) -> Vec<Vec<Vec<Value>>> {
    let mut all = vec![
        rows(path, "SELECT name, sql FROM sqlite_master ORDER BY name"),
        rows(path, "SELECT * FROM runs ORDER BY id"),
    ];
    if !rows(
        path,
        "SELECT 1 FROM sqlite_master WHERE name = 'journal_parts'",
    )
    .is_empty()
    {
        all.push(rows(path, "SELECT * FROM journal_parts ORDER BY name"));
    }
    all
}

fn parts(path: &Path) -> Vec<String> {
    strings(
        path,
        "SELECT name || ' ' || version FROM journal_parts ORDER BY name",
    )
}

fn sample() -> Record {
    Record::Sample(DaemonSample {
        created_at: 1,
        started_at: 1,
        pid: 42,
        rss_bytes: 5,
        version: "0.1.0".into(),
    })
}

fn finish<'a>(outcome: &'a str, ended_at: i64) -> Finish<'a> {
    Finish {
        outcome,
        attempts: 1,
        ended_at,
        ..Finish::default()
    }
}

/// 실행 하나를 열고 닫는다.
fn closed(j: &CoreJournal, task: &str, at: i64, f: &Finish<'_>) -> i64 {
    let run = j.start(task, &format!("{task} 제목"), false, at).unwrap();
    j.finish(run, f).unwrap();
    run
}

#[test]
fn core_schema_matches_go() {
    let dir = TempDir::new("schema");
    drop(dir.created());
    let ddl = strings(&dir.path(), DDL_OF_GO_TABLES);
    assert_eq!(ddl.join(";\n") + ";\n", GO_SCHEMA);
    assert_eq!(parts(&dir.path()), ["core 1"]);
    assert_eq!(
        strings(&dir.path(), "PRAGMA journal_mode"),
        ["wal"],
        "Go Open과 같은 방식이어야 함"
    );

    // journal_parts의 정의가 데몬이 만든 것과 같다. 데몬은 넘긴 저널에도 그대로 적는다
    let daemon = dir.0.join("daemon.db");
    go_journal(&daemon, GO_SCHEMA, "wal");
    Writer::new(&daemon).append(&[sample()]).unwrap();
    let parts_ddl = "SELECT sql FROM sqlite_master WHERE name = 'journal_parts'";
    assert_eq!(strings(&dir.path(), parts_ddl), strings(&daemon, parts_ddl));
    Writer::new(dir.path()).append(&[sample()]).unwrap();
    assert_eq!(parts(&dir.path()), ["core 1", "daemon 1"]);
}

#[test]
fn step_names_match_go() {
    let go: Vec<&str> = GO_JOURNAL
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("Step")?.split_once("= \""))
        .map(|(_, rest)| rest.split('"').next().unwrap())
        .collect();
    let rust = [
        step::ACCEPT,
        step::SETUP,
        step::BASELINE,
        step::AGENT,
        step::VERIFY,
        step::VERIFY_RERUN,
        step::REVIEW,
        step::REVIEW2,
        step::KEYS,
        step::REPRO,
        step::REQUIRE_TESTS,
        step::PUSH,
        step::OPEN_CR,
        step::COMMENT,
        step::SET_REVIEW,
        step::SPEC_CHECK,
        step::TIMEOUT_VERIFY,
    ];
    assert_eq!(rust.as_slice(), go);
}

#[test]
fn adopt_upgrades_old_journals_like_go() {
    let dir = TempDir::new("upgrade");
    let path = dir.path();
    go_journal(&path, OLD_SCHEMA, "wal");
    let fresh = dir.0.join("fresh.db");
    go_journal(&fresh, GO_SCHEMA, "wal");
    assert_ne!(columns(&path), columns(&fresh));

    // Go가 같은 옛 저널을 열어 채운 것과 정의의 글까지 같다
    let project = dir.0.join("app");
    let by_go = project.join(".factory/journal.db");
    fs::create_dir_all(by_go.parent().unwrap()).unwrap();
    go_journal(&by_go, OLD_SCHEMA, "wal");
    let upgraded_by_go = go_factory().map(|go| {
        let config = write_config(&project, "https://example.com/repo.git", "true");
        ok(&go, &["-c", &config, "status"]);
        strings(&by_go, DDL_OF_GO_TABLES)
    });

    let j = CoreJournal::adopt(&path).unwrap();
    assert_eq!(columns(&path), columns(&fresh));
    if let Some(ddl) = upgraded_by_go {
        assert_eq!(strings(&path, DDL_OF_GO_TABLES), ddl);
    }

    // 옛 줄이 남고 새 열에 적을 수 있다
    j.pushed(1, "sha").unwrap();
    j.context_pages(1, &["norms/b.md"], &[]).unwrap();
    assert_eq!(
        strings(
            &path,
            "SELECT task_id || title || pushed_sha || cause FROM runs"
        ),
        ["T-1옛 실행sha"]
    );
    assert_eq!(
        strings(
            &path,
            "SELECT page || ' ' || started_at FROM context_pages ORDER BY id"
        ),
        ["norms/a.md 0", "norms/b.md 1000"]
    );
}

/// 표를 채우다 실패하면 더한 열도 `core` 줄도 남지 않는다.
#[test]
fn failed_adopt_changes_nothing() {
    let dir = TempDir::new("atomic");
    let path = dir.path();
    // 뷰에는 색인을 만들 수 없어 findings_key에서 실패한다. 그 앞의 표는 이미 만들어진 뒤다
    let schema = format!("{OLD_SCHEMA} CREATE VIEW findings AS SELECT 1 AS key, 2 AS run_id;");
    go_journal(&path, &schema, "wal");
    let before = state(&path);
    let e = CoreJournal::adopt(&path).unwrap_err();
    assert!(matches!(e, JournalError::Sqlite(_)), "{e}");
    assert_eq!(state(&path), before);

    // 표와 열을 다 채운 뒤 core 줄을 적다 실패한다
    let path = dir.0.join("late.db");
    let schema = format!(
        "{OLD_SCHEMA} CREATE TABLE journal_parts (name TEXT PRIMARY KEY, version INTEGER NOT NULL, extra TEXT NOT NULL);"
    );
    go_journal(&path, &schema, "wal");
    let before = state(&path);
    let e = CoreJournal::adopt(&path).unwrap_err();
    assert!(matches!(e, JournalError::Sqlite(_)), "{e}");
    assert_eq!(state(&path), before);
}

#[test]
fn adopt_refuses_unfinished_runs() {
    let dir = TempDir::new("unfinished");
    let path = dir.path();
    go_journal(&path, OLD_SCHEMA, "wal");
    exec(
        &path,
        "INSERT INTO runs (id, task_id, title, started_at) VALUES (7, 'T-7', '도는 일감', 3000), (9, 'T-9', '멈춘 일감', 4000)",
    );
    let before = state(&path);
    let e = CoreJournal::adopt(&path).unwrap_err();
    assert!(
        matches!(&e, JournalError::UnfinishedRuns(runs) if *runs == ["T-7(실행 7)", "T-9(실행 9)"]),
        "{e}"
    );
    assert_eq!(state(&path), before, "거절했는데 저널이 바뀜");

    exec(
        &path,
        "UPDATE runs SET ended_at = 5000, outcome = 'failed' WHERE ended_at IS NULL",
    );
    CoreJournal::adopt(&path).unwrap();
    assert_eq!(parts(&path), ["core 1"]);
}

#[test]
fn release_refuses_unfinished_runs() {
    let dir = TempDir::new("release");
    let j = dir.created();
    let run = j.start("T-1", "도는 일감", false, 1000).unwrap();
    let e = CoreJournal::release(&dir.path()).unwrap_err();
    assert!(
        matches!(&e, JournalError::UnfinishedRuns(runs) if *runs == ["T-1(실행 1)"]),
        "{e}"
    );
    assert_eq!(parts(&dir.path()), ["core 1"]);

    j.finish(run, &finish("failed", 2000)).unwrap();
    drop(j);
    Writer::new(dir.path()).append(&[sample()]).unwrap();
    CoreJournal::release(&dir.path()).unwrap();
    assert_eq!(parts(&dir.path()), ["daemon 1"], "데몬의 줄은 남아야 함");
    assert_eq!(strings(&dir.path(), "SELECT outcome FROM runs"), ["failed"]);
}

#[test]
fn core_refuses_a_journal_go_still_owns() {
    let dir = TempDir::new("owner");
    let path = dir.path();
    go_journal(&path, OLD_SCHEMA, "wal");
    let refused = |when: &str| {
        let before = state(&path);
        for e in [
            CoreJournal::open(&path).unwrap_err(),
            CoreJournal::release(&path).unwrap_err(),
        ] {
            assert!(
                matches!(&e, JournalError::NotHandedOver(p) if *p == path),
                "{when}: {e}"
            );
        }
        assert_eq!(state(&path), before, "{when}: 거절했는데 저널이 바뀜");
    };
    refused("Go만 쓰던 저널");
    Writer::new(&path).append(&[sample()]).unwrap();
    refused("데몬의 줄만 있는 저널");

    CoreJournal::adopt(&path).unwrap();
    let j = CoreJournal::open(&path).unwrap();
    closed(&j, "T-2", 1000, &finish("published", 2000));
    drop(j);
    // 이미 넘겨받은 저널을 또 넘겨받아도 같다
    let before = state(&path);
    CoreJournal::adopt(&path).unwrap();
    assert_eq!(state(&path), before);

    CoreJournal::release(&path).unwrap();
    refused("돌려준 저널");
}

#[test]
fn core_refuses_newer_versions() {
    let dir = TempDir::new("newer");
    drop(dir.created());
    let path = dir.path();
    exec(&path, "UPDATE journal_parts SET version = 2");
    let before = state(&path);
    for e in [
        CoreJournal::open(&path).unwrap_err(),
        CoreJournal::adopt(&path).unwrap_err(),
        CoreJournal::release(&path).unwrap_err(),
    ] {
        assert!(
            matches!(&e, JournalError::TooNew { part, found: 2, known: 1 } if part == "core"),
            "{e}"
        );
    }
    assert_eq!(state(&path), before);
}

#[test]
fn create_refuses_an_existing_file() {
    let dir = TempDir::new("exists");
    let path = dir.path();
    go_journal(&path, GO_SCHEMA, "wal");
    let before = state(&path);
    let e = CoreJournal::create(&path).unwrap_err();
    assert!(matches!(&e, JournalError::Exists(p) if *p == path), "{e}");
    assert_eq!(state(&path), before);
}

#[test]
fn only_create_makes_a_file() {
    let dir = TempDir::new("missing");
    let path = dir.path();
    for e in [
        CoreJournal::open(&path).unwrap_err(),
        CoreJournal::adopt(&path).unwrap_err(),
        CoreJournal::release(&path).unwrap_err(),
    ] {
        assert!(matches!(&e, JournalError::Missing(p) if *p == path), "{e}");
    }
    assert!(!path.exists(), "저널 파일을 만듦");

    let other = dir.0.join("other.db");
    go_journal(&other, "CREATE TABLE notes (id INTEGER)", "wal");
    let rollback = dir.0.join("rollback.db");
    go_journal(&rollback, GO_SCHEMA, "delete");
    for open in [
        |p: &Path| CoreJournal::open(p).map(drop),
        |p: &Path| CoreJournal::adopt(p).map(drop),
        |p: &Path| CoreJournal::release(p),
    ] {
        let e = open(&other).unwrap_err();
        assert!(
            matches!(&e, JournalError::NotAJournal(p) if *p == other),
            "{e}"
        );
        let e = open(&rollback).unwrap_err();
        assert!(
            matches!(&e, JournalError::NotWal(m) if m == "delete"),
            "{e}"
        );
    }
    assert_eq!(strings(&rollback, "PRAGMA journal_mode"), ["delete"]);
}

#[test]
fn run_records_are_written_like_go() {
    let dir = TempDir::new("records");
    let path = dir.path();
    let j = dir.created();
    let run = j.start("T-1", "결함 고치기", true, 1000).unwrap();
    let other = j.start("T-2", "다른 일감", false, 1500).unwrap();
    assert_eq!(
        j.unfinished().unwrap(),
        [
            OpenRun {
                id: run,
                task_id: "T-1".into(),
                title: "결함 고치기".into()
            },
            OpenRun {
                id: other,
                task_id: "T-2".into(),
                title: "다른 일감".into()
            },
        ]
    );

    let agent = StepRecord {
        attempt: 1,
        name: step::AGENT,
        ok: true,
        detail: "한 일",
        started_at: 1000,
        ended_at: 1100,
        usage: Usage {
            cost_micros: 250_000,
            turns: 7,
            model: "model-a",
            prompt_sha: "abc",
        },
    };
    j.step(run, &agent).unwrap();
    for (attempt, ok, detail) in [
        (1, false, "실패"),
        (2, true, "통과"),
        (3, false, "다시 실패"),
    ] {
        j.step(
            run,
            &StepRecord {
                attempt,
                name: step::VERIFY,
                ok,
                detail,
                started_at: 1100,
                ended_at: 1200,
                usage: Usage {
                    cost_micros: 10,
                    ..Usage::default()
                },
            },
        )
        .unwrap();
    }
    assert_eq!(
        strings(
            &path,
            "SELECT run_id || '|' || attempt || '|' || name || '|' || ok || '|' || detail || '|' || started_at || '|' || ended_at
             || '|' || cost_micros || '|' || turns || '|' || model || '|' || prompt_sha FROM steps WHERE name = 'agent'"
        ),
        ["1|1|agent|1|한 일|1000|1100|250000|7|model-a|abc"]
    );
    assert_eq!(j.run_cost(run).unwrap(), 250_030);
    assert_eq!(j.run_cost(other).unwrap(), 0);
    assert_eq!(
        j.done(run, step::VERIFY).unwrap(),
        Some(DoneStep {
            attempt: 2,
            detail: "통과".into()
        })
    );
    assert_eq!(j.done(run, step::PUSH).unwrap(), None);
    assert_eq!(j.done(other, step::VERIFY).unwrap(), None);

    j.versions(run, "rs-abc", "agent 1.0").unwrap();
    j.base_sha(run, "base1").unwrap();
    j.pushed(run, "push1").unwrap();
    j.context_pages(run, &["norms/a.md", "wiki/b.md"], &["wiki/c.md"])
        .unwrap();
    j.context_pages::<&str>(run, &[], &[]).unwrap();
    j.finish(
        run,
        &Finish {
            outcome: "escalated",
            cause: "verify_exhausted",
            attempts: 3,
            url: "https://example.com/pr/1",
            detail: "사유",
            ended_at: 2000,
        },
    )
    .unwrap();
    assert_eq!(
        strings(
            &path,
            "SELECT id || '|' || task_id || '|' || title || '|' || started_at || '|' || COALESCE(ended_at, '-') || '|' || outcome
             || '|' || attempts || '|' || url || '|' || detail || '|' || bug || '|' || cost_micros || '|' || pushed_sha
             || '|' || cause || '|' || base_sha || '|' || factory_version || '|' || agent_version FROM runs ORDER BY id"
        ),
        [
            "1|T-1|결함 고치기|1000|2000|escalated|3|https://example.com/pr/1|사유|1|250030|push1|verify_exhausted|base1|rs-abc|agent 1.0",
            "2|T-2|다른 일감|1500|-||0|||0|0|||||",
        ]
    );
    assert_eq!(
        strings(
            &path,
            "SELECT run_id || '|' || page || '|' || dropped || '|' || started_at FROM context_pages ORDER BY id"
        ),
        ["1|norms/a.md|0|1000", "1|wiki/b.md|0|1000", "1|wiki/c.md|1|1000"]
    );
    assert_eq!(j.unfinished().unwrap().len(), 1);
    assert_eq!(j.started_since(1000).unwrap(), 2);
    assert_eq!(j.started_since(1001).unwrap(), 1);
}

/// 실행이 있는지 읽고 나서 쓰므로, 그 사이 데몬이 써도 기다렸다가 적어야 한다.
#[test]
fn core_and_daemon_write_side_by_side() {
    const WRITES: usize = 1000;
    let dir = TempDir::new("daemon");
    let path = dir.path();
    let j = dir.created();
    let run = j.start("T-1", "일감", false, 1000).unwrap();
    let daemon = {
        let writer = Writer::new(&path);
        thread::spawn(move || (0..WRITES).try_for_each(|_| writer.append(&[sample()]).map(drop)))
    };
    let step = StepRecord {
        name: step::AGENT,
        ..StepRecord::default()
    };
    let core = (0..WRITES).try_for_each(|_| j.step(run, &step));
    daemon.join().unwrap().unwrap();
    core.unwrap();
    assert_eq!(rows(&path, "SELECT id FROM steps").len(), WRITES);
    assert_eq!(rows(&path, "SELECT id FROM daemon_samples").len(), WRITES);
}

#[test]
fn findings_checks_and_shadow_merges_are_written_like_go() {
    let dir = TempDir::new("tables");
    let path = dir.path();
    let j = dir.created();
    let run = j.start("T-1", "일감", false, 1000).unwrap();
    let found = [
        Finding {
            key: "missing-test",
            text: "테스트가 없음",
        },
        Finding {
            key: "",
            text: "지문 없음",
        },
        Finding {
            key: "unclear-name",
            text: "이름",
        },
    ];
    j.findings(run, 1, step::REVIEW, &found, 1100).unwrap();
    j.findings(run, 2, step::REVIEW2, &found[..1], 1200)
        .unwrap();
    j.findings(run, 3, step::REVIEW, &[], 1300).unwrap();
    assert_eq!(
        strings(
            &path,
            "SELECT run_id || '|' || attempt || '|' || step || '|' || key || '|' || text || '|' || created_at FROM findings ORDER BY id"
        ),
        [
            "1|1|review|missing-test|테스트가 없음|1100",
            "1|1|review||지문 없음|1100",
            "1|1|review|unclear-name|이름|1100",
            "1|2|review2|missing-test|테스트가 없음|1200",
        ]
    );
    // 마지막으로 쓴 때가 새것부터
    assert_eq!(
        j.finding_keys(30).unwrap(),
        ["missing-test", "unclear-name"]
    );
    assert_eq!(j.finding_keys(1).unwrap(), ["missing-test"]);

    assert_eq!(j.check_task("deadcode").unwrap(), None);
    j.record_check("deadcode", "T-5", 1000).unwrap();
    j.record_check("deadcode", "T-6", 2000).unwrap();
    assert_eq!(
        j.check_task("deadcode").unwrap(),
        Some(CheckTask {
            task_id: "T-6".into(),
            created_at: 2000
        })
    );

    j.shadow_merge(run, "low", true, "", 1000).unwrap();
    j.shadow_merge(run, "high", false, "high_risk", 2000)
        .unwrap();
    assert_eq!(
        strings(
            &path,
            "SELECT run_id || '|' || risk || '|' || would_merge || '|' || reason || '|' || created_at FROM shadow_merges"
        ),
        ["1|high|0|high_risk|2000"]
    );
}

#[test]
fn records_of_a_missing_run_are_refused() {
    let dir = TempDir::new("norun");
    let path = dir.path();
    let j = dir.created();
    let found = [Finding { key: "", text: "x" }];
    let step = StepRecord {
        name: step::AGENT,
        ..StepRecord::default()
    };
    for (what, result) in [
        ("step", j.step(9, &step)),
        ("finish", j.finish(9, &finish("failed", 1))),
        ("context_pages", j.context_pages(9, &["a.md"], &[])),
        ("findings", j.findings(9, 1, "review", &found, 1)),
        ("shadow_merge", j.shadow_merge(9, "low", true, "", 1)),
        ("versions", j.versions(9, "a", "b")),
        ("base_sha", j.base_sha(9, "a")),
        ("ci_rework", j.ci_rework(9, "a")),
        ("reverted", j.reverted(9, 1)),
        ("pushed", j.pushed(9, "a")),
        ("remind", j.remind(9, 1)),
    ] {
        assert!(
            matches!(result, Err(JournalError::NoRun(9))),
            "{what}: {result:?}"
        );
    }
    for table in ["steps", "context_pages", "findings", "shadow_merges"] {
        let sql = format!("SELECT * FROM {table}");
        assert!(rows(&path, &sql).is_empty(), "{table}에 줄이 남음");
    }
}

#[test]
fn review_results_are_written_like_go() {
    let dir = TempDir::new("settle");
    let path = dir.path();
    let j = dir.created();
    // T-1은 두 번 올렸고 마지막에 올린 커밋 그대로, T-2는 바뀐 채로 병합됨. T-3은 닫힘, T-4는 검토 중
    for (task, sha, at) in [
        ("T-1", "a1", 1000),
        ("T-1", "a2", 2000),
        ("T-2", "b1", 3000),
        ("T-3", "c1", 4000),
        ("T-4", "d1", 5000),
    ] {
        let run = closed(&j, task, at, &finish("published", at + 500));
        j.pushed(run, sha).unwrap();
    }
    closed(&j, "T-5", 6000, &finish("interrupted", 6500));
    assert_eq!(j.unsettled().unwrap(), ["T-1", "T-2", "T-3", "T-4"]);
    let waiting = |reminded_at| {
        Some(Pending {
            run: 2,
            url: String::new(),
            published_at: 2500,
            reminded_at,
        })
    };
    assert_eq!(j.pending_review("T-1").unwrap(), waiting(None));
    j.remind(2, 2600).unwrap();
    assert_eq!(j.pending_review("T-1").unwrap(), waiting(Some(2600)));
    assert_eq!(j.pending_review("T-5").unwrap(), None);

    j.settle("T-1", "merged", "a2", 7000).unwrap();
    j.settle("T-2", "merged", "b9", 7100).unwrap();
    j.settle("T-3", "closed", "c1", 7200).unwrap();
    // 이미 적은 결말은 바꾸지 않는다
    j.settle("T-1", "closed", "", 9999).unwrap();
    assert_eq!(
        strings(
            &path,
            "SELECT task_id || '|' || settled || '|' || settled_at || '|' || merged_head FROM runs ORDER BY id"
        ),
        [
            "T-1|merged|7000|",
            "T-1|merged|7000|same",
            "T-2|merged|7100|changed",
            "T-3|closed|7200|",
            "T-4||0|",
            "T-5||0|",
        ]
    );
    assert_eq!(j.unsettled().unwrap(), ["T-4"]);
    assert_eq!(j.pending_review("T-1").unwrap(), None);
    assert_eq!(
        j.settled_tasks().unwrap(),
        BTreeMap::from([
            ("T-1".into(), true),
            ("T-2".into(), true),
            ("T-3".into(), true),
            ("T-4".into(), false),
            ("T-5".into(), false),
        ])
    );

    let watch = |run, task: &str, sha: &str, settled_at, merged_at| Watch {
        run,
        task_id: task.into(),
        title: format!("{task} 제목"),
        url: String::new(),
        merge_sha: sha.into(),
        settled_at,
        merged_at,
    };
    assert_eq!(
        j.merge_unknown(7000).unwrap(),
        [
            watch(2, "T-1", "", 7000, None),
            watch(3, "T-2", "", 7100, None)
        ]
    );
    assert_eq!(j.merge_unknown(7001).unwrap().len(), 1);
    j.merge_sha("T-1", "m1", Some(6900)).unwrap();
    j.merge_sha("T-2", "m2", None).unwrap();
    assert_eq!(j.merge_unknown(0).unwrap(), []);
    assert_eq!(
        j.watched(7000).unwrap(),
        [
            watch(2, "T-1", "m1", 7000, Some(6900)),
            watch(3, "T-2", "m2", 7100, None)
        ]
    );
    j.reverted(2, 8000).unwrap();
    assert_eq!(
        j.watched(7000).unwrap(),
        [watch(3, "T-2", "m2", 7100, None)]
    );
    assert_eq!(
        strings(
            &path,
            "SELECT merge_sha || '|' || merged_at || '|' || reverted_at FROM runs WHERE id <= 3 ORDER BY id"
        ),
        ["|0|0", "m1|6900|8000", "m2|0|0"]
    );
}

#[test]
fn poll_reads_match_go() {
    let dir = TempDir::new("reads");
    let j = dir.created();
    let blocked = Finish {
        cause: "question",
        ..finish("blocked", 1500)
    };
    let check = |ok| StepRecord {
        name: step::SPEC_CHECK,
        ok,
        ..StepRecord::default()
    };
    let run = closed(&j, "T-1", 1000, &blocked);
    j.step(run, &check(false)).unwrap();
    j.step(run, &check(false)).unwrap();
    // 명세 검사가 아니라 구현 중에 물은 실행은 세지 않는다
    let run = closed(&j, "T-1", 2000, &blocked);
    j.step(run, &check(true)).unwrap();
    assert_eq!(j.spec_blocks("T-1").unwrap(), 1);
    assert_eq!(j.spec_blocks("T-2").unwrap(), 0);

    closed(&j, "T-1", 3000, &finish("interrupted", 3500));
    j.start("T-1", "도는 중", false, 4000).unwrap();
    assert_eq!(j.last_handled("T-1").unwrap(), Some(2000));
    assert_eq!(j.last_handled("T-2").unwrap(), None);

    for (outcome, sha) in [
        ("published", "h1"),
        ("escalated", "h2"),
        ("interrupted", "h3"),
    ] {
        let run = closed(&j, "T-3", 5000, &finish(outcome, 5500));
        j.ci_rework(run, sha).unwrap();
    }
    let reworks = |handled, total| CiReworks { handled, total };
    assert_eq!(j.ci_reworks("T-3", "h1").unwrap(), reworks(true, 2));
    assert_eq!(j.ci_reworks("T-3", "h3").unwrap(), reworks(false, 2));
    assert_eq!(j.ci_reworks("T-1", "h1").unwrap(), reworks(false, 0));
}

/// 집계와 요약에 갈래가 모두 나오는 저널. 시각은 천 단위로 일감 번호를 따른다.
fn reader_fixture(j: &CoreJournal) {
    let verify = |ok| StepRecord {
        attempt: 1,
        name: step::VERIFY,
        ok,
        ..StepRecord::default()
    };
    let named = |name| StepRecord {
        name,
        ..verify(true)
    };
    let published = |attempts, ended_at| Finish {
        attempts,
        url: "https://example.com/pr",
        ..finish("published", ended_at)
    };
    let stopped = |outcome, cause, ended_at| Finish {
        cause,
        ..finish(outcome, ended_at)
    };

    // T-1: 멈췄다가 올라가 그대로 병합된 뒤 되돌려짐
    let run = closed(
        j,
        "T-1",
        1000,
        &stopped("escalated", "verify_exhausted", 3000),
    );
    j.step(run, &verify(false)).unwrap();
    let run = j.start("T-1", "T-1 제목", true, 1100).unwrap();
    j.step(
        run,
        &StepRecord {
            usage: Usage {
                cost_micros: 500_000,
                ..Usage::default()
            },
            ..verify(true)
        },
    )
    .unwrap();
    j.step(run, &named(step::REVIEW)).unwrap();
    j.pushed(run, "a1").unwrap();
    j.base_sha(run, "base1").unwrap();
    j.shadow_merge(run, "low", true, "", 1200).unwrap();
    j.finish(run, &published(1, 5100)).unwrap();
    j.settle("T-1", "merged", "a1", 9000).unwrap();
    j.merge_sha("T-1", "m1", Some(8900)).unwrap();
    j.reverted(run, 9500).unwrap();
    // T-2: 두 번 올려 병합됨. 병합 시점 head는 모름
    for (at, base) in [(2000, "base2"), (2500, "base3")] {
        let run = closed(j, "T-2", at, &published(2, at + 1000));
        j.base_sha(run, base).unwrap();
        j.shadow_merge(run, "medium", false, "retried", at).unwrap();
    }
    j.settle("T-2", "merged", "", 9100).unwrap();
    // T-3: 병합 없이 닫힘. T-4: 검토 중
    let run = closed(j, "T-3", 3000, &published(1, 4000));
    j.shadow_merge(run, "low", true, "", 3000).unwrap();
    j.settle("T-3", "closed", "", 9200).unwrap();
    let run = closed(j, "T-4", 4000, &published(3, 5000));
    j.shadow_merge(run, "high", false, "high_risk", 4000)
        .unwrap();
    // T-5: 시간 초과로 사람에게 넘어감. T-6: 멈췄지만 다시 도는 중. T-7: 넘어간 뒤 끊긴 실행이 있음
    let run = closed(j, "T-5", 5000, &stopped("escalated", "timeout", 6000));
    j.step(run, &named(step::TIMEOUT_VERIFY)).unwrap();
    closed(j, "T-6", 6000, &stopped("failed", "error", 7000));
    j.start("T-6", "T-6 제목", false, 6500).unwrap();
    closed(j, "T-7", 7000, &stopped("no_change", "no_change", 8000));
    closed(j, "T-7", 7500, &stopped("interrupted", "usage_limit", 8000));
}

#[test]
fn stats_match_go() {
    let dir = TempDir::new("stats");
    let j = dir.created();
    let reader = Reader::open(&dir.path()).unwrap();
    assert_eq!(reader.stats(i64::MIN).unwrap(), journal::Stats::default());
    reader_fixture(&j);

    let s = reader.stats(i64::MIN).unwrap();
    let outcome = |outcome: &str, runs, avg_attempts, avg_seconds| OutcomeStat {
        outcome: outcome.into(),
        runs,
        avg_attempts,
        avg_seconds,
    };
    assert_eq!(
        s.outcomes,
        [
            outcome("published", 5, 1.8, 1.6),
            outcome("escalated", 2, 1.0, 1.5),
            outcome("failed", 1, 1.0, 1.0),
            outcome("interrupted", 1, 1.0, 0.5),
            outcome("no_change", 1, 1.0, 1.0),
        ]
    );
    let causes: Vec<_> = [
        "error",
        "no_change",
        "timeout",
        "usage_limit",
        "verify_exhausted",
    ]
    .map(|cause| CauseStat {
        cause: cause.into(),
        runs: 1,
    })
    .into();
    assert_eq!(s.causes, causes);
    assert_eq!((s.published, s.first_try, s.unfinished), (5, 2, 1));
    assert_eq!(
        (s.published_with_cost, s.published_cost_micros),
        (1, 500_000)
    );
    let kind = |runs, published| KindStat { runs, published };
    assert_eq!((s.bugs, s.others), (kind(1, 1), kind(9, 4)));
    assert_eq!((s.merged, s.closed_unmerged, s.in_review), (2, 1, 1));
    assert_eq!((s.merged_known, s.merged_untouched), (1, 1));
    assert_eq!((s.merge_known, s.reverted), (1, 1));
    assert_eq!((s.verify_passed, s.verify_total), (1, 2));
    assert_eq!((s.review_approved, s.review_total), (1, 1));
    assert_eq!((s.timeout_verify_passed, s.timeout_verify_total), (1, 1));
    let shadow = |risk: &str, merge, n: [i64; 5]| ShadowStat {
        risk: risk.into(),
        merge,
        untouched: n[0],
        changed: n[1],
        closed: n[2],
        in_review: n[3],
        merge_unknown: n[4],
    };
    assert_eq!(
        s.shadow,
        [
            shadow("low", true, [1, 0, 1, 0, 0]),
            shadow("medium", false, [0, 1, 0, 0, 0]),
            shadow("high", false, [0, 0, 0, 1, 0]),
        ]
    );

    // 그때나 그 뒤에 시작한 실행만. T-1의 첫 실행과 그 단계가 빠진다
    let s = reader.stats(1100).unwrap();
    assert_eq!((s.published, s.verify_total), (5, 1));
    assert_eq!(s.outcomes[1].runs, 1);
    let s = reader.stats(3001).unwrap();
    assert_eq!((s.published, s.merged, s.closed_unmerged), (1, 0, 0));
    assert_eq!(s.shadow.len(), 1);
}

#[test]
fn digest_last_run_and_extractable_match_go() {
    let dir = TempDir::new("digest");
    let j = dir.created();
    let reader = Reader::open(&dir.path()).unwrap();
    assert_eq!(reader.last_run().unwrap(), None);
    reader_fixture(&j);

    let ids = |entries: &[Entry]| -> Vec<String> {
        entries
            .iter()
            .map(|e| format!("{} {}", e.task_id, e.ended_at))
            .collect()
    };
    let d = reader.digest(2500).unwrap();
    assert_eq!(ids(&d.published), ["T-2 3500", "T-3 4000", "T-4 5000"]);
    assert_eq!(ids(&d.handed), ["T-5 6000", "T-7 8000"]);
    assert_eq!(ids(&d.waiting), ["T-4 5000"]);
    assert_eq!(
        d.merged,
        [
            Entry {
                task_id: "T-1".into(),
                title: "T-1 제목".into(),
                outcome: "published".into(),
                url: "https://example.com/pr".into(),
                ended_at: 5100,
                merged_head: "same".into(),
                cause: String::new(),
                settled_at: Some(9000),
            },
            Entry {
                task_id: "T-2".into(),
                title: "T-2 제목".into(),
                outcome: "published".into(),
                url: "https://example.com/pr".into(),
                ended_at: 3500,
                merged_head: String::new(),
                cause: String::new(),
                settled_at: Some(9100),
            },
        ]
    );
    assert_eq!(ids(&d.closed), ["T-3 4000"]);
    assert_eq!(d.handed[0].cause, "timeout");
    assert_eq!(d.handed[0].settled_at, None);
    // 결말은 확인한 때로, 검토 대기는 기간과 상관없이 고른다
    let d = reader.digest(9150).unwrap();
    assert_eq!(
        (d.published.len(), d.handed.len(), d.merged.len()),
        (0, 0, 0)
    );
    assert_eq!((ids(&d.waiting).len(), ids(&d.closed).len()), (1, 1));

    let extract = |task: &str, base: &str| ExtractRow {
        task_id: task.into(),
        title: format!("{task} 제목"),
        base_sha: base.into(),
    };
    // 재작업한 일감도 처음 올라간 실행의 base다
    assert_eq!(
        reader.extractable(i64::MIN).unwrap(),
        [
            extract("T-1", "base1"),
            extract("T-2", "base2"),
            extract("T-3", ""),
            extract("T-4", "")
        ]
    );
    assert_eq!(
        reader.extractable(2001).unwrap(),
        [extract("T-3", ""), extract("T-4", "")]
    );

    let run = j.start("T-8", "마지막", false, 9000).unwrap();
    j.pushed(run, "z1").unwrap();
    j.finish(
        run,
        &Finish {
            cause: "budget",
            attempts: 2,
            ..finish("escalated", 9100)
        },
    )
    .unwrap();
    assert_eq!(
        reader.last_run().unwrap(),
        Some(LastRun {
            outcome: "escalated".into(),
            cause: "budget".into(),
            attempts: 2,
            cost_micros: 0,
            pushed_sha: "z1".into(),
        })
    );
}

fn go_factory() -> Option<OsString> {
    let go = std::env::var_os("FACTORY_GO_BIN");
    if go.is_none() {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI에서는 FACTORY_GO_BIN이 있어야 함"
        );
        eprintln!("FACTORY_GO_BIN이 없어 Go 바이너리와의 대조는 건너뜁니다");
    }
    go
}

fn factory(go: &OsString, args: &[&str]) -> Output {
    Command::new(go).args(args).output().unwrap()
}

fn printed(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn ok(go: &OsString, args: &[&str]) -> String {
    let out = factory(go, args);
    assert!(out.status.success(), "{args:?}: {}", printed(&out));
    String::from_utf8(out.stdout).unwrap()
}

fn write_config(project: &Path, repo: &str, agent: &str) -> String {
    let path = project.join("factory.yaml");
    fs::write(
        &path,
        format!(
            "repo: {{url: \"{repo}\", base: main}}\ntracker: {{kind: localmd, dir: tasks}}\n\
             publisher: {{kind: local, dir: changes}}\nnotifier: {{kind: log}}\nsandbox: {{kind: host}}\n\
             agent:\n  command: [\"{agent}\"]\nlimits: {{max_attempts: 1, max_minutes: 5}}\n"
        ),
    )
    .unwrap();
    path.to_str().unwrap().to_string()
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", printed(&out));
}

/// 가짜 에이전트로 도는 프로젝트를 만들고 설정 파일의 경로를 돌려준다.
fn go_project(project: &Path, tasks: &[&str]) -> String {
    let target = project.join("target");
    fs::create_dir_all(&target).unwrap();
    fs::create_dir_all(project.join("tasks")).unwrap();
    fs::write(
        target.join(".factory.yaml"),
        "verify:\n  - test -f done.txt\n",
    )
    .unwrap();
    git(&target, &["init", "-q", "-b", "main"]);
    git(&target, &["add", "."]);
    git(&target, &["commit", "-qm", "init"]);
    let agent = project.join("agent.sh");
    fs::write(&agent, "#!/bin/sh\ncat >/dev/null\necho ok > done.txt\n").unwrap();
    let mut mode = fs::metadata(&agent).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o755);
    fs::set_permissions(&agent, mode).unwrap();
    for task in tasks {
        fs::write(
            project.join(format!("tasks/{task}.md")),
            "---\ntitle: done 파일 만들기\nstatus: ready\n---\n## 완료 조건\n\n- done.txt가 있다\n",
        )
        .unwrap();
    }
    write_config(project, target.to_str().unwrap(), agent.to_str().unwrap())
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(since.as_millis()).unwrap()
}

/// Go가 만든 저널을 넘겨받아 쓰고 돌려주기를 진짜 Go `factory`와 번갈아 한다.
#[test]
fn go_and_rust_take_turns() {
    let Some(go) = go_factory() else { return };
    let dir = TempDir::new("turns");
    let folder = dir.0.to_str().unwrap();
    let project = dir.0.join("app");
    let config = go_project(&project, &["T-1", "T-2"]);
    let path = project.join(".factory/journal.db");

    assert!(ok(&go, &["-c", &config, "run", "T-1"]).contains("T-1: published"));
    let e = CoreJournal::open(&path).unwrap_err();
    assert!(matches!(e, JournalError::NotHandedOver(_)), "{e}");

    let j = CoreJournal::adopt(&path).unwrap();
    let at = now();
    let run = j.start("R-1", "Rust가 적은 실행", false, at).unwrap();
    let verify = StepRecord {
        attempt: 1,
        name: step::VERIFY,
        ok: true,
        started_at: at,
        ended_at: at + 1000,
        ..StepRecord::default()
    };
    j.step(run, &verify).unwrap();

    // 넘긴 동안 준비된 일감(T-2)도 닫히지 않은 실행(R-1)도 Go가 건드리지 않는다
    let before = state(&path);
    let out = factory(&go, &["-C", folder, "poll"]);
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "건너뜀\tapp\tRust factory가 쓰는 저널\n"
    );
    let out = factory(&go, &["-c", &config, "poll"]);
    assert_eq!(out.status.code(), Some(1), "{}", printed(&out));
    assert_eq!(state(&path), before);
    assert!(ok(&go, &["-c", &config, "status"]).contains("도는 중 1\n  R-1\t"));

    let e = CoreJournal::release(&path).unwrap_err();
    assert!(matches!(e, JournalError::UnfinishedRuns(_)), "{e}");
    j.finish(run, &finish("published", at + 2000)).unwrap();
    drop(j);
    CoreJournal::release(&path).unwrap();

    let status = ok(&go, &["-c", &config, "status"]);
    assert!(status.contains("검토 대기 2\n"), "{status}");
    assert!(status.contains("\tRust가 적은 실행\t"), "{status}");
    let stats = ok(&go, &["-c", &config, "stats"]);
    assert!(stats.contains("published\t2\t1.0\t"), "{stats}");
    assert!(stats.contains("검증 통과: 2/2 (100%)"), "{stats}");

    // 돌려받은 Go가 남은 일감을 마저 돌리고, 그 저널을 다시 넘겨받는다
    let poll = ok(&go, &["-C", folder, "poll"]);
    assert!(poll.contains("T-2: published"), "{poll}");
    let j = CoreJournal::adopt(&path).unwrap();
    assert_eq!(j.unsettled().unwrap(), ["R-1", "T-1", "T-2"]);
    let stats = Reader::open(&path).unwrap().stats(i64::MIN).unwrap();
    assert_eq!((stats.published, stats.verify_total), (3, 3));
    assert_eq!(
        strings(&path, "PRAGMA integrity_check"),
        ["ok"],
        "번갈아 쓴 뒤"
    );
}

/// Rust가 새로 만든 저널은 처음부터 Rust의 것이고, 돌려주면 Go가 그대로 쓴다.
#[test]
fn go_uses_a_journal_rust_created() {
    let Some(go) = go_factory() else { return };
    let dir = TempDir::new("created");
    let project = dir.0.join("app");
    let config = go_project(&project, &["T-1"]);
    let path = project.join(".factory/journal.db");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    drop(CoreJournal::create(&path).unwrap());

    let out = factory(&go, &["-c", &config, "run", "T-1"]);
    assert_eq!(out.status.code(), Some(1), "{}", printed(&out));
    assert!(rows(&path, "SELECT * FROM runs").is_empty());
    CoreJournal::release(&path).unwrap();
    let ddl = strings(&path, DDL_OF_GO_TABLES);
    assert!(ok(&go, &["-c", &config, "run", "T-1"]).contains("T-1: published"));
    assert_eq!(strings(&path, DDL_OF_GO_TABLES), ddl);
}
