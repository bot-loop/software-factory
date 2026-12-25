//! 저널(`journal.db`)을 Go `factory`와 함께 쓰는 크레이트.
//!
//! - 파일과 `runs`, `steps` 같은 표는 Go `internal/journal`이 만들고 쓴다. 이 크레이트는 그 표를 읽기만 한다.
//! - Rust가 소유한 표는 `daemon.sql`의 셋이고 [`Writer`]만 쓴다.
//! - 잠금과 버전 규칙은 `SPEC.md` §3 「Rust가 소유한 표」에 있다.

mod error;
mod reader;
mod writer;

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension};

pub use error::JournalError;
pub use reader::{Board, BoardRow, Reader};
pub use writer::Writer;

/// Go `Open`의 `busy_timeout`과 같다.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// 데몬이 5분마다 적는 자기 메모리. 시각은 유닉스 밀리초다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonSample {
    pub created_at: i64,
    pub started_at: i64,
    pub pid: u32,
    pub rss_bytes: i64,
    pub version: String,
}

/// 훅 한 번. 도구 인자, 결과, 오류 글, `cwd`는 비밀값이 들 수 있어 자리를 두지 않는다. 시각은 유닉스 밀리초다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookEvent {
    pub created_at: i64,
    pub session_id: String,
    pub event: String,
    pub tool: String,
    pub decision: String,
    pub duration_ms: i64,
}

/// [`Writer::append`]가 받는 한 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    Sample(DaemonSample),
    Hook(HookEvent),
}

fn has_table(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |_| Ok(()),
    )
    .optional()
    .map(|found| found.is_some())
}

/// Go가 만든 저널인지 본다. SQLite 파일이 아니면 첫 질의가 실패한다.
fn require_journal(conn: &Connection, path: &Path) -> Result<(), JournalError> {
    if has_table(conn, "runs").map_err(|e| JournalError::at(path, e))? {
        Ok(())
    } else {
        Err(JournalError::NotAJournal(path.to_path_buf()))
    }
}
