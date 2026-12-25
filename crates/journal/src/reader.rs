use std::path::{Path, PathBuf};

use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row, ToSql};

use crate::core::known;
use crate::step;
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

/// 요약에 나오는 일감 하나와 그 근거인 실행.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub task_id: String,
    pub title: String,
    pub outcome: String,
    pub url: String,
    pub ended_at: i64,
    /// 병합 시점 head와 올린 커밋의 비교(`same`, `changed`). 모르면 빈 값
    pub merged_head: String,
    pub cause: String,
    /// 결말을 확인한 때
    pub settled_at: Option<i64>,
}

/// 한 기간의 소식. 목록마다 일감은 한 번만 나온다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Digest {
    /// 기간 안에 시작한 실행이 올린 일감
    pub published: Vec<Entry>,
    /// 기간 안에 시작한 마지막 실행이 사람이 봐야 하는 결과로 끝난 일감
    pub handed: Vec<Entry>,
    /// 올린 뒤 결말이 나지 않은 일감. 기간과 상관없이 전부다
    pub waiting: Vec<Entry>,
    /// 기간 안에 병합이 확인된 일감
    pub merged: Vec<Entry>,
    /// 기간 안에 병합 없이 닫힌 것이 확인된 일감
    pub closed: Vec<Entry>,
}

/// 결과 하나의 집계.
#[derive(Debug, Clone, PartialEq)]
pub struct OutcomeStat {
    pub outcome: String,
    pub runs: i64,
    pub avg_attempts: f64,
    pub avg_seconds: f64,
}

/// 원인 하나의 닫힌 실행 수.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CauseStat {
    pub cause: String,
    pub runs: i64,
}

/// 일감 유형 하나의 닫힌 실행 수와 그중 올라간 수.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KindStat {
    pub runs: i64,
    pub published: i64,
}

/// 등급과 판정이 같은 일감을 사람의 결말로 나눠 센 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowStat {
    pub risk: String,
    pub merge: bool,
    pub untouched: i64,
    pub changed: i64,
    pub closed: i64,
    pub in_review: i64,
    pub merge_unknown: i64,
}

/// 실행의 집계. 뜻은 Go `journal.Stats`와 같다.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub outcomes: Vec<OutcomeStat>,
    /// 많은 순, 같으면 이름순
    pub causes: Vec<CauseStat>,
    pub published: i64,
    pub first_try: i64,
    pub published_with_cost: i64,
    /// 미국 달러 × 1,000,000
    pub published_cost_micros: i64,
    pub bugs: KindStat,
    pub others: KindStat,
    pub merged: i64,
    pub closed_unmerged: i64,
    pub in_review: i64,
    /// 병합 중 병합 시점 head를 아는 것
    pub merged_known: i64,
    /// 그중 올린 커밋 그대로 병합된 것
    pub merged_untouched: i64,
    pub unfinished: i64,
    pub verify_passed: i64,
    pub verify_total: i64,
    pub review_approved: i64,
    pub review_total: i64,
    /// 병합 중 병합 커밋을 아는 것
    pub merge_known: i64,
    /// 그중 base에서 되돌려진 것
    pub reverted: i64,
    pub timeout_verify_passed: i64,
    pub timeout_verify_total: i64,
    /// 등급 순(low, medium, high), 같은 등급은 병합이 먼저
    pub shadow: Vec<ShadowStat>,
}

/// 저널에 마지막으로 열린 실행의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastRun {
    pub outcome: String,
    pub cause: String,
    pub attempts: i64,
    pub cost_micros: i64,
    pub pushed_sha: String,
}

/// 사례로 꺼낼 수 있는 일감 하나. 처음 올라간 실행의 값이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractRow {
    pub task_id: String,
    pub title: String,
    pub base_sha: String,
}

/// 표의 칸 하나. SQLite에 적힌 형 그대로다.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    Int(i64),
    Real(f64),
    /// 깨진 UTF-8은 U+FFFD로 바꾼 것이다
    Text(String),
    Blob(Vec<u8>),
}

/// 통째로 읽은 표. 줄은 적은 차례다.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
}

/// 읽기 전용으로 연 저널. 쓰는 메서드가 없다.
#[derive(Debug)]
pub struct Reader {
    pub(crate) path: PathBuf,
    pub(crate) conn: Connection,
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

    /// `since`(밀리초)나 그 뒤에 시작한 실행을 집계한다. 전체면 `i64::MIN`을 준다.
    /// 단계와 검토 요청의 결말도 그 실행들의 것만 센다.
    pub fn stats(&self, since: i64) -> Result<Stats, JournalError> {
        self.read_stats(since)
            .map_err(|e| JournalError::at(&self.path, e))
    }

    fn read_stats(&self, since: i64) -> rusqlite::Result<Stats> {
        let conn = &self.conn;
        let mut s = Stats {
            outcomes: self.all(
                "SELECT outcome, COUNT(*), AVG(attempts), AVG(ended_at - started_at) / 1000.0
                 FROM runs WHERE ended_at IS NOT NULL AND started_at >= ?1 GROUP BY outcome ORDER BY COUNT(*) DESC, outcome",
                &[&since],
                |r| {
                    Ok(OutcomeStat {
                        outcome: text(r, 0)?,
                        runs: r.get(1)?,
                        avg_attempts: r.get(2)?,
                        avg_seconds: r.get(3)?,
                    })
                },
            )?,
            causes: self.all(
                "SELECT cause, COUNT(*) FROM runs WHERE ended_at IS NOT NULL AND cause != '' AND started_at >= ?1
                 GROUP BY cause ORDER BY COUNT(*) DESC, cause",
                &[&since],
                |r| {
                    Ok(CauseStat {
                        cause: text(r, 0)?,
                        runs: r.get(1)?,
                    })
                },
            )?,
            shadow: self.read_shadow(since)?,
            ..Stats::default()
        };
        s.unfinished = conn.query_row(
            "SELECT COUNT(*) FROM runs WHERE ended_at IS NULL AND started_at >= ?1",
            [since],
            |r| r.get(0),
        )?;
        (
            s.published,
            s.first_try,
            s.published_with_cost,
            s.published_cost_micros,
        ) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(attempts = 1), 0), COALESCE(SUM(cost_micros > 0), 0), COALESCE(SUM(cost_micros), 0)
             FROM runs WHERE outcome = 'published' AND started_at >= ?1",
            [since],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        for (settled, n) in [
            ("merged", &mut s.merged),
            ("closed", &mut s.closed_unmerged),
            ("", &mut s.in_review),
        ] {
            *n = conn.query_row(
                "SELECT COUNT(*) FROM runs r WHERE outcome = 'published' AND settled = ?1 AND started_at >= ?2
                 AND id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id AND outcome = 'published')",
                params![settled, since],
                |r| r.get(0),
            )?;
        }
        (
            s.merged_known,
            s.merged_untouched,
            s.merge_known,
            s.reverted,
        ) = conn.query_row(
            "SELECT COALESCE(SUM(merged_head != ''), 0), COALESCE(SUM(merged_head = 'same'), 0),
             COALESCE(SUM(merge_sha != ''), 0), COALESCE(SUM(merge_sha != '' AND reverted_at > 0), 0) FROM runs r
             WHERE outcome = 'published' AND settled = 'merged' AND started_at >= ?1
             AND id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id AND outcome = 'published')",
            [since],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        for (bug, kind) in [(true, &mut s.bugs), (false, &mut s.others)] {
            *kind = conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(outcome = 'published'), 0) FROM runs
                 WHERE ended_at IS NOT NULL AND bug = ?1 AND started_at >= ?2",
                params![bug, since],
                |r| {
                    Ok(KindStat {
                        runs: r.get(0)?,
                        published: r.get(1)?,
                    })
                },
            )?;
        }
        for (name, passed, total) in [
            (step::VERIFY, &mut s.verify_passed, &mut s.verify_total),
            (step::REVIEW, &mut s.review_approved, &mut s.review_total),
            (
                step::TIMEOUT_VERIFY,
                &mut s.timeout_verify_passed,
                &mut s.timeout_verify_total,
            ),
        ] {
            (*passed, *total) = conn.query_row(
                "SELECT COALESCE(SUM(ok), 0), COUNT(*) FROM steps WHERE name = ?1
                 AND run_id IN (SELECT id FROM runs WHERE started_at >= ?2)",
                params![name, since],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
        }
        Ok(s)
    }

    /// 일감마다 처음 올린 실행(r)의 판정을 마지막으로 올린 실행(l)까지의 결말과 맞춰 센다.
    fn read_shadow(&self, since: i64) -> rusqlite::Result<Vec<ShadowStat>> {
        self.all(
            "SELECT s.risk, s.would_merge,
             SUM(r.settled = 'merged' AND l.id = r.id AND l.merged_head = 'same'),
             SUM(r.settled = 'merged' AND (l.id != r.id OR l.merged_head = 'changed')),
             SUM(r.settled = 'closed'),
             SUM(r.settled = ''),
             SUM(r.settled = 'merged' AND l.id = r.id AND l.merged_head = '')
             FROM shadow_merges s
             JOIN runs r ON r.id = s.run_id
             JOIN runs l ON l.id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id AND outcome = 'published')
             WHERE r.outcome = 'published' AND r.started_at >= ?1
             AND r.id = (SELECT MIN(id) FROM runs WHERE task_id = r.task_id AND outcome = 'published')
             GROUP BY s.risk, s.would_merge
             ORDER BY CASE s.risk WHEN 'low' THEN 0 WHEN 'medium' THEN 1 ELSE 2 END, s.would_merge DESC",
            &[&since],
            |r| {
                Ok(ShadowStat {
                    risk: text(r, 0)?,
                    merge: r.get(1)?,
                    untouched: r.get(2)?,
                    changed: r.get(3)?,
                    closed: r.get(4)?,
                    in_review: r.get(5)?,
                    merge_unknown: r.get(6)?,
                })
            },
        )
    }

    /// `since`(밀리초) 뒤의 소식을 읽는다. 사람이 봐야 하는 결과는 일감이 `in_progress`로 남는
    /// `escalated`, `blocked`, `failed`, `no_change`다. 그 뒤에 같은 일감의 실행이 다시 열렸으면 세지 않는다.
    pub fn digest(&self, since: i64) -> Result<Digest, JournalError> {
        self.read_digest(since)
            .map_err(|e| JournalError::at(&self.path, e))
    }

    fn read_digest(&self, since: i64) -> rusqlite::Result<Digest> {
        const LAST_PUBLISHED: &str = "outcome = 'published'
            AND id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id AND outcome = 'published')";
        let entries = |filter: &str, params: &[&dyn ToSql]| {
            let sql = format!(
                "SELECT task_id, title, outcome, url, ended_at, merged_head, cause, settled_at FROM runs r
                 WHERE {filter} ORDER BY id"
            );
            self.all(&sql, params, |r| {
                Ok(Entry {
                    task_id: text(r, 0)?,
                    title: text(r, 1)?,
                    outcome: text(r, 2)?,
                    url: text(r, 3)?,
                    ended_at: r.get(4)?,
                    merged_head: text(r, 5)?,
                    cause: text(r, 6)?,
                    settled_at: known(r.get(7)?),
                })
            })
        };
        let settled = format!("{LAST_PUBLISHED} AND settled = ?1 AND settled_at >= ?2");
        Ok(Digest {
            published: entries(
                &format!("{LAST_PUBLISHED} AND started_at >= ?1"),
                &[&since],
            )?,
            handed: entries(
                "outcome IN ('escalated', 'blocked', 'failed', 'no_change') AND started_at >= ?1
                 AND id = (SELECT MAX(id) FROM runs WHERE task_id = r.task_id AND outcome != 'interrupted')",
                &[&since],
            )?,
            waiting: entries(&format!("{LAST_PUBLISHED} AND settled = ''"), &[])?,
            merged: entries(&settled, &[&"merged", &since])?,
            closed: entries(&settled, &[&"closed", &since])?,
        })
    }

    /// 번호가 가장 큰 실행의 결과. 실행이 없으면 `None`이다.
    pub fn last_run(&self) -> Result<Option<LastRun>, JournalError> {
        self.conn
            .query_row(
                "SELECT outcome, cause, attempts, cost_micros, pushed_sha FROM runs ORDER BY id DESC LIMIT 1",
                [],
                |r| {
                    Ok(LastRun {
                        outcome: text(r, 0)?,
                        cause: text(r, 1)?,
                        attempts: r.get(2)?,
                        cost_micros: r.get(3)?,
                        pushed_sha: text(r, 4)?,
                    })
                },
            )
            .optional()
            .map_err(|e| JournalError::at(&self.path, e))
    }

    /// 일감마다 처음 올라간 실행 가운데 `since`(밀리초)나 그 뒤에 시작한 것을 실행 차례로 돌려준다.
    pub fn extractable(&self, since: i64) -> Result<Vec<ExtractRow>, JournalError> {
        self.all(
            "SELECT task_id, title, base_sha FROM runs
             WHERE id IN (SELECT MIN(id) FROM runs WHERE outcome = 'published' GROUP BY task_id) AND started_at >= ?1 ORDER BY id",
            &[&since],
            |r| {
                Ok(ExtractRow {
                    task_id: text(r, 0)?,
                    title: text(r, 1)?,
                    base_sha: text(r, 2)?,
                })
            },
        )
        .map_err(|e| JournalError::at(&self.path, e))
    }

    /// 표의 모든 열과 줄이다. 두 구현의 저널을 견줄 때 쓴다. 없는 표면 오류다.
    pub fn table(&self, name: &str) -> Result<Table, JournalError> {
        self.read_table(name)
            .map_err(|e| JournalError::at(&self.path, e))
    }

    fn read_table(&self, name: &str) -> rusqlite::Result<Table> {
        let name = name.replace('"', "\"\"");
        let sql = format!("SELECT * FROM \"{name}\" ORDER BY rowid");
        let mut stmt = self.conn.prepare(&sql)?;
        let columns = stmt.column_names().map(String::from).collect();
        let width = stmt.column_count();
        let cell = |r: &Row<'_>, i: usize| {
            Ok(match r.get_ref(i)? {
                ValueRef::Null => Cell::Null,
                ValueRef::Integer(n) => Cell::Int(n),
                ValueRef::Real(v) => Cell::Real(v),
                ValueRef::Text(_) => Cell::Text(text(r, i)?),
                ValueRef::Blob(raw) => Cell::Blob(raw.to_vec()),
            })
        };
        let rows = stmt.query_map([], |r| (0..width).map(|i| cell(r, i)).collect())?;
        let rows = rows.collect::<rusqlite::Result<_>>()?;
        Ok(Table { columns, rows })
    }

    fn all<T>(
        &self,
        sql: &str,
        params: &[&dyn ToSql],
        row: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<Vec<T>> {
        self.conn.prepare(sql)?.query_map(params, row)?.collect()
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
pub(crate) fn text(r: &Row<'_>, i: usize) -> rusqlite::Result<String> {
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
    fn a_table_is_read_whole() {
        let dir = TempDir::new("table");
        let path = journal(
            &dir,
            "INSERT INTO checks VALUES ('나중', 'T-2', 2), ('가장 먼저', 'T-1', 1);
             INSERT INTO runs (id, task_id, title, started_at) VALUES (7, 'T', x'00ff', 1.5);",
        );
        let reader = Reader::open(&path).unwrap();
        let checks = reader.table("checks").unwrap();
        assert_eq!(checks.columns, ["name", "task_id", "created_at"]);
        let row = |name: &str, task: &str, at| {
            vec![
                Cell::Text(name.into()),
                Cell::Text(task.into()),
                Cell::Int(at),
            ]
        };
        assert_eq!(
            checks.rows,
            [row("나중", "T-2", 2), row("가장 먼저", "T-1", 1)]
        );
        let runs = reader.table("runs").unwrap();
        let start = [
            Cell::Int(7),
            Cell::Text("T".into()),
            Cell::Blob(vec![0, 0xff]),
            Cell::Real(1.5),
            Cell::Null,
        ];
        assert_eq!(runs.rows[0][..5], start);
        assert!(reader.table("없는 표").is_err());
        assert!(reader.table("runs\" WHERE 0 --").is_err());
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
