use std::path::PathBuf;

use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};

use crate::{has_table, require_journal, JournalError, Record, BUSY_TIMEOUT};

const DDL: &str = include_str!("daemon.sql");

/// `journal_parts`에 적는 이 크레이트의 표 이름과 버전.
/// Go가 은퇴할 때까지는 새 표와 기본값 있는 새 열을 더하는 변경만 하고 그때 버전을 올린다.
const PART: &str = "daemon";
const VERSION: i64 = 1;

/// 한 트랜잭션의 줄 수. Go가 잠금을 기다리는 시간을 짧게 둔다.
const MAX_ROWS: usize = 1000;

/// Rust가 소유한 표에 쓴다. 부를 때마다 연결을 열고 닫는다. `factoryd`만 쓴다.
#[derive(Debug, Clone)]
pub struct Writer {
    path: PathBuf,
}

impl Writer {
    /// 파일은 [`Writer::append`]와 [`Writer::prune`]이 연다.
    pub fn new(path: impl Into<PathBuf>) -> Writer {
        Writer { path: path.into() }
    }

    /// `records`를 차례로 적고 적은 수를 돌려준다. 빈 목록이면 저널을 열지 않는다.
    /// 1,000줄마다 트랜잭션을 나누므로 도중에 실패하면 앞 트랜잭션의 줄은 남는다.
    pub fn append(&self, records: &[Record]) -> Result<usize, JournalError> {
        if records.is_empty() {
            return Ok(0);
        }
        let mut conn = self.open()?;
        for chunk in records.chunks(MAX_ROWS) {
            self.write(&mut conn, |tx| insert(tx, chunk))?;
        }
        Ok(records.len())
    }

    /// Rust가 소유한 표에서 `before`(밀리초) 앞의 줄을 오래된 것부터 `limit`개까지 지우고 지운 수를 돌려준다.
    /// `limit`이 1,000을 넘으면 1,000으로 본다.
    pub fn prune(&self, before: i64, limit: usize) -> Result<usize, JournalError> {
        let limit = limit.min(MAX_ROWS);
        let mut conn = self.open()?;
        self.write(&mut conn, |tx| {
            let mut gone = 0;
            for table in ["daemon_samples", "hook_events"] {
                gone += tx.execute(
                    &format!(
                        "DELETE FROM {table} WHERE id IN
                         (SELECT id FROM {table} WHERE created_at < ?1 ORDER BY created_at, id LIMIT ?2)"
                    ),
                    params![before, (limit - gone) as i64],
                )?;
            }
            Ok(gone)
        })
    }

    /// `CREATE`를 주지 않아 없는 파일을 만들지 않는다. WAL로 바꾸는 일도 Go의 몫이라 다르면 거절한다.
    fn open(&self) -> Result<Connection, JournalError> {
        let sqlite = |e| JournalError::at(&self.path, e);
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&self.path, flags).map_err(sqlite)?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(sqlite)?;
        require_journal(&conn, &self.path)?;
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .map_err(sqlite)?;
        if mode != "wal" {
            return Err(JournalError::NotWal(mode));
        }
        Ok(conn)
    }

    /// 버전 확인, 표 준비, `body`를 `BEGIN IMMEDIATE` 하나로 한다.
    /// 읽고 나서 쓰기 잠금을 얻는 `BEGIN DEFERRED`는 그 사이 Go가 쓰면 `busy_timeout`을 기다리지 않고 바로 실패한다.
    fn write<T>(
        &self,
        conn: &mut Connection,
        body: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, JournalError> {
        let sqlite = |e| JournalError::at(&self.path, e);
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite)?;
        let found = part_version(&tx).map_err(sqlite)?;
        if let Some(found) = found.filter(|v| *v > VERSION) {
            return Err(JournalError::TooNew {
                part: PART.to_string(),
                found,
                known: VERSION,
            });
        }
        if found != Some(VERSION) {
            prepare(&tx).map_err(sqlite)?;
        }
        let out = body(&tx).map_err(sqlite)?;
        tx.commit().map_err(sqlite)?;
        Ok(out)
    }
}

/// 저널에 적힌 표 버전. 아직 표가 없으면 `None`이다.
fn part_version(tx: &Transaction<'_>) -> rusqlite::Result<Option<i64>> {
    if !has_table(tx, "journal_parts")? {
        return Ok(None);
    }
    tx.query_row(
        "SELECT version FROM journal_parts WHERE name = ?1",
        [PART],
        |r| r.get(0),
    )
    .optional()
}

fn prepare(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(DDL)?;
    tx.execute(
        "INSERT INTO journal_parts (name, version) VALUES (?1, ?2)
         ON CONFLICT(name) DO UPDATE SET version = excluded.version",
        params![PART, VERSION],
    )?;
    Ok(())
}

fn insert(tx: &Transaction<'_>, records: &[Record]) -> rusqlite::Result<()> {
    let mut sample = tx.prepare(
        "INSERT INTO daemon_samples (created_at, started_at, pid, rss_bytes, version)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut hook = tx.prepare(
        "INSERT INTO hook_events (created_at, session_id, event, tool, decision, duration_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for record in records {
        match record {
            Record::Sample(s) => sample.execute(params![
                s.created_at,
                s.started_at,
                s.pid,
                s.rss_bytes,
                s.version
            ])?,
            Record::Hook(h) => hook.execute(params![
                h.created_at,
                h.session_id,
                h.event,
                h.tool,
                h.decision,
                h.duration_ms
            ])?,
        };
    }
    Ok(())
}
