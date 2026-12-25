use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, Row};

use crate::{has_table, require_journal, DaemonSample, JournalError, BUSY_TIMEOUT};

/// 지금 사람이 알아야 할 일감. 뜻은 `SPEC.md` §2-3 「지금 상태」에 있다. 줄은 실행이 열린 차례다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Board {
    /// 도는 중
    pub running: Vec<BoardRow>,
    /// 사람 차례
    pub blocked: Vec<BoardRow>,
    /// 검토 대기
    pub waiting: Vec<BoardRow>,
}

/// 일감 하나의 가장 나중 실행.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardRow {
    pub task_id: String,
    pub title: String,
    pub outcome: String,
    pub cause: String,
    pub url: String,
    /// 도는 중이면 시작한 때, 아니면 끝난 때(유닉스 밀리초)
    pub since: i64,
}

/// 읽기 전용으로 연 저널. 쓰는 메서드가 없다.
#[derive(Debug)]
pub struct Reader {
    path: PathBuf,
    conn: Connection,
}

impl Reader {
    /// WAL 저널을 읽으면 옆에 `-wal`, `-shm` 파일이 남을 수 있다. 다음에 쓰기 연결이 닫힐 때 없어진다.
    pub fn open(path: &Path) -> Result<Reader, JournalError> {
        let sqlite = |e| JournalError::at(path, e);
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags).map_err(sqlite)?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(sqlite)?;
        conn.pragma_update(None, "query_only", true)
            .map_err(sqlite)?;
        require_journal(&conn, path)?;
        Ok(Reader {
            path: path.to_path_buf(),
            conn,
        })
    }

    /// Go의 `Journal.Board`와 같다. 일감마다 가장 나중 실행 하나만 본다.
    pub fn board(&self) -> Result<Board, JournalError> {
        self.read_board()
            .map_err(|e| JournalError::at(&self.path, e))
    }

    fn read_board(&self) -> rusqlite::Result<Board> {
        let mut stmt = self.conn.prepare(
            "SELECT task_id, title, outcome, cause, url, started_at, COALESCE(ended_at, 0), settled
             FROM runs WHERE id IN (SELECT MAX(id) FROM runs GROUP BY task_id) ORDER BY id",
        )?;
        let mut rows = stmt.query([])?;
        let mut board = Board::default();
        while let Some(r) = rows.next()? {
            let mut row = BoardRow {
                task_id: text(r, 0)?,
                title: text(r, 1)?,
                outcome: text(r, 2)?,
                cause: text(r, 3)?,
                url: text(r, 4)?,
                since: r.get(6)?,
            };
            match row.outcome.as_str() {
                "" => {
                    row.since = r.get(5)?;
                    board.running.push(row);
                }
                "published" if text(r, 7)?.is_empty() => board.waiting.push(row),
                "escalated" | "blocked" | "failed" => board.blocked.push(row),
                _ => {}
            }
        }
        Ok(board)
    }

    /// `since`(밀리초)와 그 뒤의 메모리 표본을 오래된 것부터 돌려준다. 표가 아직 없으면 빈 목록이다.
    pub fn samples(&self, since: i64) -> Result<Vec<DaemonSample>, JournalError> {
        self.read_samples(since)
            .map_err(|e| JournalError::at(&self.path, e))
    }

    fn read_samples(&self, since: i64) -> rusqlite::Result<Vec<DaemonSample>> {
        if !has_table(&self.conn, "daemon_samples")? {
            return Ok(Vec::new());
        }
        self.conn
            .prepare(
                "SELECT created_at, started_at, pid, rss_bytes, version
                 FROM daemon_samples WHERE created_at >= ?1 ORDER BY created_at, id",
            )?
            .query_map([since], |r| {
                Ok(DaemonSample {
                    created_at: r.get(0)?,
                    started_at: r.get(1)?,
                    pid: r.get(2)?,
                    rss_bytes: r.get(3)?,
                    version: text(r, 4)?,
                })
            })?
            .collect()
    }
}

/// 깨진 UTF-8은 U+FFFD로 바꾼다. 글 하나가 깨졌다고 상태 전체를 못 읽게 하지 않는다.
fn text(r: &Row<'_>, i: usize) -> rusqlite::Result<String> {
    let v = r.get_ref(i)?;
    let bytes = v
        .as_bytes()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(i, v.data_type(), Box::new(e)))?;
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::ErrorCode;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> TempDir {
            let dir =
                std::env::temp_dir().join(format!("journal-reader-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn journal(dir: &TempDir, sql: &str) -> PathBuf {
        let path = dir.0.join("journal.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "wal").unwrap();
        conn.execute_batch(include_str!("../../../testdata/journal/go-schema.sql"))
            .unwrap();
        conn.execute_batch(sql).unwrap();
        path
    }

    /// 장치가 둘(`READ_ONLY`, `query_only`)이고 어느 쪽이 막아도 쓰기의 오류가 같다. 하나만 빠져도 드러나게 따로 본다.
    #[test]
    fn reader_connection_rejects_writes() {
        let dir = TempDir::new("rejects");
        let path = journal(&dir, "");
        let reader = Reader::open(&path).unwrap();

        assert!(reader.conn.is_readonly("main").unwrap());
        let query_only: i64 = reader
            .conn
            .query_row("PRAGMA query_only", [], |r| r.get(0))
            .unwrap();
        assert_eq!(query_only, 1);

        for sql in [
            "INSERT INTO runs (task_id, title, started_at) VALUES ('T', 't', 1)",
            "CREATE TABLE extra (id INTEGER)",
        ] {
            let e = reader.conn.execute(sql, []).unwrap_err();
            assert_eq!(e.sqlite_error_code(), Some(ErrorCode::ReadOnly), "{sql}");
        }
    }

    #[test]
    fn broken_utf8_does_not_hide_the_board() {
        let dir = TempDir::new("utf8");
        let path = journal(
            &dir,
            "INSERT INTO runs (task_id, title, started_at) VALUES
             ('T-1', CAST(x'ED959CEA' AS TEXT), 1), ('T-2', '멀쩡함', 2);",
        );
        let board = Reader::open(&path).unwrap().board().unwrap();
        let titles: Vec<_> = board.running.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["한\u{FFFD}", "멀쩡함"]);
    }
}
