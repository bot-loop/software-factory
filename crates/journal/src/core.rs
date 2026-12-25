//! Go `internal/journal`의 표에 쓴다. 넘겨받은 저널(`journal_parts`의 `core` 줄)만 연다.
//!
//! 메서드의 이름과 뜻은 Go `Journal`과 같다. 시각은 모두 유닉스 밀리초다.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Params, Row, Transaction, TransactionBehavior,
};

use crate::reader::text;
use crate::{has_table, require_journal, JournalError, BUSY_TIMEOUT};

const DDL: &str = include_str!("core.sql");

/// `daemon.sql`의 같은 표와 정의가 같다. 데몬이 켜진 적 없는 저널에는 이 표가 없다.
const PARTS_DDL: &str = "CREATE TABLE IF NOT EXISTS journal_parts (
	name    TEXT    PRIMARY KEY,
	version INTEGER NOT NULL
)";

const PART: &str = "core";
const VERSION: i64 = 1;

/// 예전 Go가 만든 저널에 없을 수 있는 열. Go `Open`의 목록과 차례가 같다.
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    ("runs", "bug", "INTEGER NOT NULL DEFAULT 0"),
    ("runs", "settled", "TEXT NOT NULL DEFAULT ''"),
    ("runs", "reminded_at", "INTEGER NOT NULL DEFAULT 0"),
    ("runs", "settled_at", "INTEGER NOT NULL DEFAULT 0"),
    ("runs", "cost_micros", "INTEGER NOT NULL DEFAULT 0"),
    ("runs", "pushed_sha", "TEXT NOT NULL DEFAULT ''"),
    ("runs", "merged_head", "TEXT NOT NULL DEFAULT ''"),
    ("runs", "cause", "TEXT NOT NULL DEFAULT ''"),
    ("runs", "base_sha", "TEXT NOT NULL DEFAULT ''"),
    ("runs", "ci_sha", "TEXT NOT NULL DEFAULT ''"),
    ("runs", "merge_sha", "TEXT NOT NULL DEFAULT ''"),
    ("runs", "reverted_at", "INTEGER NOT NULL DEFAULT 0"),
    ("runs", "merged_at", "INTEGER NOT NULL DEFAULT 0"),
    ("runs", "factory_version", "TEXT NOT NULL DEFAULT ''"),
    ("runs", "agent_version", "TEXT NOT NULL DEFAULT ''"),
    ("steps", "cost_micros", "INTEGER NOT NULL DEFAULT 0"),
    ("steps", "turns", "INTEGER NOT NULL DEFAULT 0"),
    ("steps", "model", "TEXT NOT NULL DEFAULT ''"),
    ("steps", "prompt_sha", "TEXT NOT NULL DEFAULT ''"),
    ("context_pages", "started_at", "INTEGER NOT NULL DEFAULT 0"),
];

/// 단계 이름(`steps.name`). 뜻은 `SPEC.md` §3에 있다.
pub mod step {
    pub const ACCEPT: &str = "accept";
    pub const SETUP: &str = "setup";
    pub const BASELINE: &str = "baseline";
    pub const AGENT: &str = "agent";
    pub const VERIFY: &str = "verify";
    pub const VERIFY_RERUN: &str = "verify_rerun";
    pub const REVIEW: &str = "review";
    pub const REVIEW2: &str = "review2";
    pub const KEYS: &str = "keys";
    pub const REPRO: &str = "repro";
    pub const REQUIRE_TESTS: &str = "require_tests";
    pub const PUSH: &str = "push";
    pub const OPEN_CR: &str = "open_cr";
    pub const COMMENT: &str = "comment";
    pub const SET_REVIEW: &str = "set_review";
    pub const SPEC_CHECK: &str = "spec_check";
    pub const TIMEOUT_VERIFY: &str = "timeout_verify";
}

/// 끝난 단계 하나.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StepRecord<'a> {
    pub attempt: i64,
    /// [`step`]의 이름
    pub name: &'a str,
    pub ok: bool,
    pub detail: &'a str,
    pub started_at: i64,
    pub ended_at: i64,
    pub usage: Usage<'a>,
}

/// 에이전트 단계에 함께 적는 것. 모르면 0이나 빈 값이다.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage<'a> {
    /// 미국 달러 × 1,000,000
    pub cost_micros: i64,
    pub turns: i64,
    /// 에이전트가 알린 모델 이름
    pub model: &'a str,
    /// 지시 글의 SHA-256 16진수
    pub prompt_sha: &'a str,
}

/// 실행을 닫을 때 적는 것.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Finish<'a> {
    pub outcome: &'a str,
    /// 멈춘 원인. 올라간 실행과 이어 가기가 닫은 실행은 빈 값이다.
    pub cause: &'a str,
    pub attempts: i64,
    pub url: &'a str,
    pub detail: &'a str,
    pub ended_at: i64,
}

/// 리뷰가 낸 고칠 점 하나. 지문을 읽지 못했으면 `key`가 빈 값이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finding<'a> {
    pub key: &'a str,
    pub text: &'a str,
}

/// 닫히지 않은 실행.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRun {
    pub id: i64,
    pub task_id: String,
    pub title: String,
}

/// 점검이 만든 일감.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckTask {
    pub task_id: String,
    pub created_at: i64,
}

/// 병합 뒤 되돌려졌는지 지켜보는 실행.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub run: i64,
    pub task_id: String,
    pub title: String,
    pub url: String,
    pub merge_sha: String,
    /// 병합을 확인한 때
    pub settled_at: i64,
    /// 병합한 때. 모르면 `None`
    pub merged_at: Option<i64>,
}

/// 올린 뒤 결말이 나지 않아 검토를 기다리는 실행.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub run: i64,
    pub url: String,
    pub published_at: i64,
    /// 검토를 기다린다고 마지막으로 알린 때
    pub reminded_at: Option<i64>,
}

/// 성공한 단계의 기록.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoneStep {
    pub attempt: i64,
    pub detail: String,
}

/// CI 재작업의 수.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CiReworks {
    /// 그 head 커밋의 check 실패로 연 재작업이 있는지
    pub handled: bool,
    pub total: i64,
}

/// 넘겨받은 저널. 상태 폴더의 잠금(`lock`)을 쥔 동안만 만들고, 닫을 때까지 연결 하나를 쓴다.
#[derive(Debug)]
pub struct CoreJournal {
    path: PathBuf,
    conn: Mutex<Connection>,
}

impl CoreJournal {
    /// 저널을 새로 만들어 연다. 만드는 도중에 끊기면 표가 없는 파일이 남을 수 있고 [`CoreJournal::open`]이 거절한다.
    pub fn create(path: &Path) -> Result<CoreJournal, JournalError> {
        // 볼 수 없는 경로(권한)는 아래 열기가 까닭을 알린다
        if matches!(path.try_exists(), Ok(true)) {
            return Err(JournalError::Exists(path.to_path_buf()));
        }
        let sqlite = |e| JournalError::at(path, e);
        let mut conn = connect(path, OpenFlags::SQLITE_OPEN_CREATE)?;
        let mode: String = conn
            .query_row("PRAGMA journal_mode = wal", [], |r| r.get(0))
            .map_err(sqlite)?;
        if mode != "wal" {
            return Err(JournalError::NotWal(mode));
        }
        let tx = immediate(&mut conn).map_err(sqlite)?;
        tx.execute_batch(DDL).map_err(sqlite)?;
        write_part(&tx, PART, VERSION).map_err(sqlite)?;
        tx.commit().map_err(sqlite)?;
        Ok(CoreJournal::with(path, conn))
    }

    /// 넘겨받은 저널을 연다. 저널을 바꾸지 않는다.
    pub fn open(path: &Path) -> Result<CoreJournal, JournalError> {
        let conn = connect_existing(path)?;
        require_core(&conn, path)?;
        Ok(CoreJournal::with(path, conn))
    }

    /// Go 저널을 넘겨받는다. 표와 열을 Go `Open`처럼 채우고 `core` 줄을 적는 일이 트랜잭션 하나다.
    /// 닫히지 않은 실행이 있으면 아무것도 바꾸지 않는다. 이미 넘겨받은 저널이면 다시 해도 같다.
    pub fn adopt(path: &Path) -> Result<CoreJournal, JournalError> {
        let sqlite = |e| JournalError::at(path, e);
        let mut conn = connect_existing(path)?;
        let tx = immediate(&mut conn).map_err(sqlite)?;
        if let Some(found) = part_version(&tx, PART).map_err(sqlite)? {
            check_version(PART, found, VERSION)?;
        }
        refuse_unfinished(&tx, path)?;
        tx.execute_batch(DDL).map_err(sqlite)?;
        add_columns(&tx).map_err(sqlite)?;
        write_part(&tx, PART, VERSION).map_err(sqlite)?;
        tx.commit().map_err(sqlite)?;
        Ok(CoreJournal::with(path, conn))
    }

    /// 저널을 Go에 돌려준다. 표와 줄은 그대로 두고 `core` 줄만 지운다.
    pub fn release(path: &Path) -> Result<(), JournalError> {
        let sqlite = |e| JournalError::at(path, e);
        let mut conn = connect_existing(path)?;
        let tx = immediate(&mut conn).map_err(sqlite)?;
        require_core(&tx, path)?;
        refuse_unfinished(&tx, path)?;
        tx.execute("DELETE FROM journal_parts WHERE name = ?1", [PART])
            .map_err(sqlite)?;
        tx.commit().map_err(sqlite)
    }

    fn with(path: &Path, conn: Connection) -> CoreJournal {
        CoreJournal {
            path: path.to_path_buf(),
            conn: Mutex::new(conn),
        }
    }

    /// 새 실행을 열고 번호를 돌려준다. `bug`는 결함을 고치는 일감인지다.
    pub fn start(
        &self,
        task_id: &str,
        title: &str,
        bug: bool,
        at: i64,
    ) -> Result<i64, JournalError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO runs (task_id, title, bug, started_at) VALUES (?1, ?2, ?3, ?4)",
                params![task_id, title, bug, at],
            )?;
            Ok(tx.last_insert_rowid())
        })
    }

    /// 끝난 단계를 적는다.
    pub fn step(&self, run: i64, s: &StepRecord<'_>) -> Result<(), JournalError> {
        self.write_run(run, |tx| {
            tx.execute(
                "INSERT INTO steps (run_id, attempt, name, ok, detail, started_at, ended_at, cost_micros, turns, model, prompt_sha)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    run,
                    s.attempt,
                    s.name,
                    s.ok,
                    s.detail,
                    s.started_at,
                    s.ended_at,
                    s.usage.cost_micros,
                    s.usage.turns,
                    s.usage.model,
                    s.usage.prompt_sha
                ],
            )
        })
    }

    /// 실행을 닫는다. 실행의 비용은 그 단계들의 비용 합이다.
    pub fn finish(&self, run: i64, f: &Finish<'_>) -> Result<(), JournalError> {
        self.write_run(run, |tx| {
            tx.execute(
                "UPDATE runs SET ended_at = ?1, outcome = ?2, cause = ?3, attempts = ?4, url = ?5, detail = ?6,
                 cost_micros = (SELECT COALESCE(SUM(cost_micros), 0) FROM steps WHERE run_id = ?7) WHERE id = ?7",
                params![f.ended_at, f.outcome, f.cause, f.attempts, f.url, f.detail, run],
            )
        })
    }

    /// 실행의 단계들에 적힌 비용 합(미국 달러 × 1,000,000).
    pub fn run_cost(&self, run: i64) -> Result<i64, JournalError> {
        self.one(
            "SELECT COALESCE(SUM(cost_micros), 0) FROM steps WHERE run_id = ?1",
            [run],
            |r| r.get(0),
        )
    }

    /// `since`와 그 뒤에 시작한 실행의 수.
    pub fn started_since(&self, since: i64) -> Result<i64, JournalError> {
        self.one(
            "SELECT COUNT(*) FROM runs WHERE started_at >= ?1",
            [since],
            |r| r.get(0),
        )
    }

    /// 지시에 넣은 문맥 페이지(`used`)와 상한 때문에 뺀 페이지(`dropped`)를 한 줄씩 적는다.
    /// 줄마다 그 실행의 시작 시각을 함께 적어 실행 표를 거치지 않고 기간으로 거를 수 있게 한다.
    pub fn context_pages<S: AsRef<str>>(
        &self,
        run: i64,
        used: &[S],
        dropped: &[S],
    ) -> Result<(), JournalError> {
        if used.is_empty() && dropped.is_empty() {
            return Ok(());
        }
        self.write_run(run, |tx| {
            let mut insert = tx.prepare(
                "INSERT INTO context_pages (run_id, page, dropped, started_at)
                 SELECT ?1, ?2, ?3, started_at FROM runs WHERE id = ?1",
            )?;
            for (flag, pages) in [(false, used), (true, dropped)] {
                for page in pages {
                    insert.execute(params![run, page.as_ref(), flag])?;
                }
            }
            Ok(())
        })
    }

    /// 리뷰 한 번이 낸 고칠 점을 적는다.
    pub fn findings(
        &self,
        run: i64,
        attempt: i64,
        step: &str,
        found: &[Finding<'_>],
        at: i64,
    ) -> Result<(), JournalError> {
        if found.is_empty() {
            return Ok(());
        }
        self.write_run(run, |tx| {
            let mut insert = tx.prepare(
                "INSERT INTO findings (run_id, attempt, step, key, text, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for f in found {
                insert.execute(params![run, attempt, step, f.key, f.text, at])?;
            }
            Ok(())
        })
    }

    /// 최근에 쓴 지문을 새것부터 `n`개까지 겹치지 않게 돌려준다.
    pub fn finding_keys(&self, n: usize) -> Result<Vec<String>, JournalError> {
        self.all(
            "SELECT key FROM findings WHERE key != '' GROUP BY key ORDER BY MAX(id) DESC LIMIT ?1",
            [i64::try_from(n).unwrap_or(i64::MAX)],
            |r| text(r, 0),
        )
    }

    /// 점검이 실패해 일감을 만들었음을 적는다. 같은 점검의 앞선 기록은 덮어쓴다.
    pub fn record_check(&self, name: &str, task_id: &str, at: i64) -> Result<(), JournalError> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO checks (name, task_id, created_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(name) DO UPDATE SET task_id = excluded.task_id, created_at = excluded.created_at",
                params![name, task_id, at],
            )
        })?;
        Ok(())
    }

    /// 그 점검으로 마지막에 만든 일감.
    pub fn check_task(&self, name: &str) -> Result<Option<CheckTask>, JournalError> {
        self.maybe(
            "SELECT task_id, created_at FROM checks WHERE name = ?1",
            [name],
            |r| {
                Ok(CheckTask {
                    task_id: text(r, 0)?,
                    created_at: r.get(1)?,
                })
            },
        )
    }

    /// 실행의 「자동 병합했다면」 판정을 적는다. 같은 실행에 다시 적으면 나중 값으로 바꾼다.
    pub fn shadow_merge(
        &self,
        run: i64,
        risk: &str,
        merge: bool,
        reason: &str,
        at: i64,
    ) -> Result<(), JournalError> {
        self.write_run(run, |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO shadow_merges (run_id, risk, would_merge, reason, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![run, risk, merge, reason, at],
            )
        })
    }

    /// 그 일감에서 명세 검사가 질문을 내 `question`으로 멈춘 실행의 수.
    pub fn spec_blocks(&self, task_id: &str) -> Result<i64, JournalError> {
        self.one(
            "SELECT COUNT(DISTINCT r.id) FROM runs r JOIN steps s ON s.run_id = r.id
             WHERE r.task_id = ?1 AND r.cause = 'question' AND s.name = ?2 AND s.ok = 0",
            [task_id, step::SPEC_CHECK],
            |r| r.get(0),
        )
    }

    /// 닫히지 않은 실행을 오래된 것부터 돌려준다.
    pub fn unfinished(&self) -> Result<Vec<OpenRun>, JournalError> {
        self.read(unfinished)
    }

    /// 검토 요청을 올렸고 그 결말을 아직 적지 않은 일감의 ID.
    pub fn unsettled(&self) -> Result<Vec<String>, JournalError> {
        self.all(
            "SELECT DISTINCT task_id FROM runs WHERE outcome = 'published' AND settled = '' ORDER BY task_id",
            [],
            |r| text(r, 0),
        )
    }

    /// 일감마다 결말이 났는지. 마지막 실행이 닫혔고 올라갔으며 그 검토 요청의 결말을 적었으면 참이다.
    pub fn settled_tasks(&self) -> Result<BTreeMap<String, bool>, JournalError> {
        let tasks = self.all(
            "SELECT task_id, ended_at IS NOT NULL AND outcome = 'published' AND settled != '' FROM runs r
             WHERE id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id)",
            [],
            |r| Ok((text(r, 0)?, r.get(1)?)),
        )?;
        Ok(tasks.into_iter().collect())
    }

    /// 실행을 돌린 팩토리 바이너리와 에이전트 명령의 버전을 적는다.
    pub fn versions(&self, run: i64, factory: &str, agent: &str) -> Result<(), JournalError> {
        self.write_run(run, |tx| {
            tx.execute(
                "UPDATE runs SET factory_version = ?1, agent_version = ?2 WHERE id = ?3",
                params![factory, agent, run],
            )
        })
    }

    /// 실행의 작업 폴더를 만든 base 커밋을 적는다.
    pub fn base_sha(&self, run: i64, sha: &str) -> Result<(), JournalError> {
        self.write_run(run, |tx| {
            tx.execute(
                "UPDATE runs SET base_sha = ?1 WHERE id = ?2",
                params![sha, run],
            )
        })
    }

    /// 실행이 실패한 check를 고치려고 연 재작업이고 그 check가 돈 head 커밋이 `sha`라고 적는다.
    pub fn ci_rework(&self, run: i64, sha: &str) -> Result<(), JournalError> {
        self.write_run(run, |tx| {
            tx.execute(
                "UPDATE runs SET ci_sha = ?1 WHERE id = ?2",
                params![sha, run],
            )
        })
    }

    /// 그 일감의 CI 재작업. 도중에 멈춘 실행(`interrupted`)은 처음부터 다시 하므로 세지 않는다.
    pub fn ci_reworks(&self, task_id: &str, sha: &str) -> Result<CiReworks, JournalError> {
        self.one(
            "SELECT COALESCE(SUM(ci_sha = ?1), 0) > 0, COUNT(*) FROM runs
             WHERE task_id = ?2 AND ci_sha != '' AND outcome != 'interrupted'",
            [sha, task_id],
            |r| {
                Ok(CiReworks {
                    handled: r.get(0)?,
                    total: r.get(1)?,
                })
            },
        )
    }

    /// 그 일감을 마지막으로 올린 실행에 병합 커밋과 병합한 때를 적는다. 때를 모르면 0으로 적는다.
    pub fn merge_sha(
        &self,
        task_id: &str,
        sha: &str,
        merged_at: Option<i64>,
    ) -> Result<(), JournalError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE runs SET merge_sha = ?1, merged_at = ?3
                 WHERE id = (SELECT MAX(id) FROM runs WHERE task_id = ?2 AND outcome = 'published')",
                params![sha, task_id, merged_at.unwrap_or(0)],
            )
        })?;
        Ok(())
    }

    /// 병합 커밋을 알고 아직 되돌려지지 않았고 `since`나 그 뒤에 병합을 확인한 실행.
    pub fn watched(&self, since: i64) -> Result<Vec<Watch>, JournalError> {
        self.all(
            "SELECT id, task_id, title, url, merge_sha, settled_at, merged_at FROM runs
             WHERE merge_sha != '' AND reverted_at = 0 AND settled_at >= ?1 ORDER BY id",
            [since],
            watch,
        )
    }

    /// `since`나 그 뒤에 병합을 확인했는데 병합 커밋을 모르는, 일감마다 마지막으로 올린 실행.
    pub fn merge_unknown(&self, since: i64) -> Result<Vec<Watch>, JournalError> {
        self.all(
            "SELECT id, task_id, title, url, merge_sha, settled_at, merged_at FROM runs
             WHERE merge_sha = '' AND settled = 'merged' AND settled_at >= ?1
             AND id = (SELECT MAX(id) FROM runs r WHERE r.task_id = runs.task_id AND r.outcome = 'published')
             ORDER BY id",
            [since],
            watch,
        )
    }

    /// 실행의 병합 커밋이 base에서 되돌려진 것을 확인한 때를 적는다.
    pub fn reverted(&self, run: i64, at: i64) -> Result<(), JournalError> {
        self.write_run(run, |tx| {
            tx.execute(
                "UPDATE runs SET reverted_at = ?1 WHERE id = ?2",
                params![at, run],
            )
        })
    }

    /// 실행이 올린 커밋을 적는다.
    pub fn pushed(&self, run: i64, sha: &str) -> Result<(), JournalError> {
        self.write_run(run, |tx| {
            tx.execute(
                "UPDATE runs SET pushed_sha = ?1 WHERE id = ?2",
                params![sha, run],
            )
        })
    }

    /// 그 일감의 검토 요청이 어떻게 끝났는지(`merged`, `closed`)와 확인한 때를 적는다.
    /// 재작업으로 여러 번 올린 실행은 같은 검토 요청이라 함께 적는다.
    /// 병합 시점의 `head`를 알면 마지막으로 올린 실행의 커밋과 견줘 `merged_head`에 `same`이나 `changed`를 적는다.
    /// 앞서 올린 실행과 커밋을 모르는 실행은 빈 값으로 둔다.
    pub fn settle(
        &self,
        task_id: &str,
        result: &str,
        head: &str,
        at: i64,
    ) -> Result<(), JournalError> {
        self.write(|tx| {
            tx.execute(
                "UPDATE runs SET settled = ?1, settled_at = ?2,
                 merged_head = CASE
                     WHEN ?1 != 'merged' OR ?4 = '' OR pushed_sha = '' OR id != (SELECT MAX(id) FROM runs WHERE task_id = ?3 AND outcome = 'published') THEN ''
                     WHEN pushed_sha = ?4 THEN 'same' ELSE 'changed' END
                 WHERE task_id = ?3 AND outcome = 'published' AND settled = ''",
                params![result, at, task_id, head],
            )
        })?;
        Ok(())
    }

    /// 그 일감을 마지막으로 올린 실행이 아직 검토를 기다리면 그 실행.
    pub fn pending_review(&self, task_id: &str) -> Result<Option<Pending>, JournalError> {
        let last = self.maybe(
            "SELECT id, url, ended_at, reminded_at, settled FROM runs
             WHERE task_id = ?1 AND outcome = 'published' ORDER BY id DESC LIMIT 1",
            [task_id],
            |r| {
                let pending = Pending {
                    run: r.get(0)?,
                    url: text(r, 1)?,
                    published_at: r.get(2)?,
                    reminded_at: known(r.get(3)?),
                };
                Ok((pending, text(r, 4)?))
            },
        )?;
        Ok(last
            .filter(|(_, settled)| settled.is_empty())
            .map(|(pending, _)| pending))
    }

    /// 그 실행의 검토 요청이 기다리고 있다고 알렸음을 적는다.
    pub fn remind(&self, run: i64, at: i64) -> Result<(), JournalError> {
        self.write_run(run, |tx| {
            tx.execute(
                "UPDATE runs SET reminded_at = ?1 WHERE id = ?2",
                params![at, run],
            )
        })
    }

    /// 이 실행에서 그 단계가 성공했으면 마지막 성공 기록.
    pub fn done(&self, run: i64, name: &str) -> Result<Option<DoneStep>, JournalError> {
        self.maybe(
            "SELECT attempt, detail FROM steps WHERE run_id = ?1 AND name = ?2 AND ok = 1 ORDER BY id DESC LIMIT 1",
            params![run, name],
            |r| {
                Ok(DoneStep {
                    attempt: r.get(0)?,
                    detail: text(r, 1)?,
                })
            },
        )
    }

    /// 그 일감에서 끝까지 간 마지막 실행이 시작된 때. 도중에 멈춰 버려진 실행(`interrupted`)은 세지 않는다.
    pub fn last_handled(&self, task_id: &str) -> Result<Option<i64>, JournalError> {
        self.one(
            "SELECT MAX(started_at) FROM runs WHERE task_id = ?1 AND ended_at IS NOT NULL AND outcome != 'interrupted'",
            [task_id],
            |r| r.get(0),
        )
    }

    /// 앞선 호출이 패닉했어도 트랜잭션은 되돌려져 연결을 그대로 쓸 수 있다.
    fn locked<T>(
        &self,
        body: impl FnOnce(&mut Connection) -> rusqlite::Result<T>,
    ) -> Result<T, JournalError> {
        let mut conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        body(&mut conn).map_err(|e| JournalError::at(&self.path, e))
    }

    fn read<T>(
        &self,
        body: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T, JournalError> {
        self.locked(|conn| body(conn))
    }

    fn one<T>(
        &self,
        sql: &str,
        params: impl Params,
        row: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, JournalError> {
        self.read(|conn| conn.query_row(sql, params, row))
    }

    fn maybe<T>(
        &self,
        sql: &str,
        params: impl Params,
        row: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>, JournalError> {
        self.read(|conn| conn.query_row(sql, params, row).optional())
    }

    fn all<T>(
        &self,
        sql: &str,
        params: impl Params,
        row: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, JournalError> {
        self.read(|conn| conn.prepare(sql)?.query_map(params, row)?.collect())
    }

    fn write<T>(
        &self,
        body: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, JournalError> {
        self.locked(|conn| {
            let tx = immediate(conn)?;
            let out = body(&tx)?;
            tx.commit()?;
            Ok(out)
        })
    }

    /// 실행 하나에 딸린 것을 적는다. 그 실행이 없으면 아무것도 적지 않는다.
    fn write_run<T>(
        &self,
        run: i64,
        body: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>,
    ) -> Result<(), JournalError> {
        let found = self.write(|tx| {
            let found = tx
                .query_row("SELECT 1 FROM runs WHERE id = ?1", [run], |_| Ok(()))
                .optional()?;
            if found.is_some() {
                body(tx)?;
            }
            Ok(found)
        })?;
        found.ok_or(JournalError::NoRun(run))
    }
}

fn connect(path: &Path, extra: OpenFlags) -> Result<Connection, JournalError> {
    let sqlite = |e| JournalError::at(path, e);
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX | extra;
    let conn = Connection::open_with_flags(path, flags).map_err(sqlite)?;
    conn.busy_timeout(BUSY_TIMEOUT).map_err(sqlite)?;
    Ok(conn)
}

/// 없는 파일을 만들지 않고, WAL이 아니면 바꾸지 않고 거절한다.
pub(crate) fn connect_existing(path: &Path) -> Result<Connection, JournalError> {
    let conn = connect(path, OpenFlags::empty())?;
    require_journal(&conn, path)?;
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .map_err(|e| JournalError::at(path, e))?;
    if mode != "wal" {
        return Err(JournalError::NotWal(mode));
    }
    Ok(conn)
}

/// 읽고 나서 쓰기 잠금을 얻으면 그 사이 데몬이 썼을 때 기다리지 않고 실패하므로 처음부터 쓰기로 연다.
pub(crate) fn immediate(conn: &mut Connection) -> rusqlite::Result<Transaction<'_>> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
}

/// `journal_parts`에 적힌 `part`의 버전. `core` 줄이 없으면 Go가 쓰는 저널이다.
pub(crate) fn part_version(conn: &Connection, part: &str) -> rusqlite::Result<Option<i64>> {
    if !has_table(conn, "journal_parts")? {
        return Ok(None);
    }
    conn.query_row(
        "SELECT version FROM journal_parts WHERE name = ?1",
        [part],
        |r| r.get(0),
    )
    .optional()
}

pub(crate) fn check_version(part: &str, found: i64, known: i64) -> Result<(), JournalError> {
    if found > known {
        return Err(JournalError::TooNew {
            part: part.to_string(),
            found,
            known,
        });
    }
    Ok(())
}

fn require_core(conn: &Connection, path: &Path) -> Result<(), JournalError> {
    match part_version(conn, PART).map_err(|e| JournalError::at(path, e))? {
        Some(found) => check_version(PART, found, VERSION),
        None => Err(JournalError::NotHandedOver(path.to_path_buf())),
    }
}

pub(crate) fn write_part(tx: &Transaction<'_>, part: &str, version: i64) -> rusqlite::Result<()> {
    tx.execute_batch(PARTS_DDL)?;
    tx.execute(
        "INSERT INTO journal_parts (name, version) VALUES (?1, ?2)
         ON CONFLICT(name) DO UPDATE SET version = excluded.version",
        params![part, version],
    )?;
    Ok(())
}

fn add_columns(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    for (table, column, decl) in ADDED_COLUMNS {
        let known: bool = tx.query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info(?1) WHERE name = ?2",
            [table, column],
            |r| r.get(0),
        )?;
        if !known {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
        }
    }
    Ok(())
}

fn unfinished(conn: &Connection) -> rusqlite::Result<Vec<OpenRun>> {
    conn.prepare("SELECT id, task_id, title FROM runs WHERE ended_at IS NULL ORDER BY id")?
        .query_map([], |r| {
            Ok(OpenRun {
                id: r.get(0)?,
                task_id: text(r, 1)?,
                title: text(r, 2)?,
            })
        })?
        .collect()
}

fn refuse_unfinished(conn: &Connection, path: &Path) -> Result<(), JournalError> {
    let runs = unfinished(conn).map_err(|e| JournalError::at(path, e))?;
    if runs.is_empty() {
        return Ok(());
    }
    Err(JournalError::UnfinishedRuns(
        runs.iter()
            .map(|r| format!("{}(실행 {})", r.task_id, r.id))
            .collect(),
    ))
}

/// 0은 모르는 때다.
pub(crate) fn known(at: i64) -> Option<i64> {
    (at > 0).then_some(at)
}

fn watch(r: &Row<'_>) -> rusqlite::Result<Watch> {
    Ok(Watch {
        run: r.get(0)?,
        task_id: text(r, 1)?,
        title: text(r, 2)?,
        url: text(r, 3)?,
        merge_sha: text(r, 4)?,
        settled_at: r.get(5)?,
        merged_at: known(r.get(6)?),
    })
}
