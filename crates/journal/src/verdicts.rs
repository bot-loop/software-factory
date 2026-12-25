//! 리뷰 지적의 지문마다 사람이 내린 판정(`finding_verdicts`)과, 판정을 지적(`findings`)에 이어 읽는 질의.
//!
//! 표는 Rust의 것이라 넘기기 전의 저널에도 적는다. 실행 표는 읽기만 한다. 같은 지문의 마지막 줄이 지금의 판정이다.

use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::types::Type;
use rusqlite::{params, OptionalExtension, Row, ToSql};

use crate::core::{check_version, connect_existing, immediate, part_version, write_part};
use crate::reader::text;
use crate::{has_table, JournalError, Reader};

const DDL: &str = include_str!("verdicts.sql");

/// `journal_parts`에 적는 이 표의 이름과 버전.
const PART: &str = "verdicts";
const VERSION: i64 = 1;

/// 지문 하나에 사람이 내린 판정.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// 고칠 점이 맞다
    Confirmed,
    /// 아직 모른다. 판정이 없는 지문과 같다
    NeedsCheck,
    /// 고칠 점이 아니다
    Rejected,
}

impl Verdict {
    pub const ALL: [Verdict; 3] = [Verdict::Confirmed, Verdict::NeedsCheck, Verdict::Rejected];

    /// 표에 적는 이름이다.
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Confirmed => "confirmed",
            Verdict::NeedsCheck => "needs_check",
            Verdict::Rejected => "rejected",
        }
    }

    pub fn from_name(name: &str) -> Option<Verdict> {
        Verdict::ALL.into_iter().find(|v| v.as_str() == name)
    }
}

/// 적힌 판정 하나. 시각은 유닉스 밀리초다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerdictRow {
    pub key: String,
    pub verdict: Verdict,
    pub reason: String,
    pub created_at: i64,
}

/// 지문 하나가 얼마나 나왔는지와 지금의 판정.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyStat {
    pub key: String,
    /// 서로 다른 실행의 수. 판정만 있고 지적이 없으면 0이다
    pub runs: i64,
    /// 서로 다른 일감의 수
    pub tasks: i64,
    /// 마지막으로 나온 때
    pub last: Option<i64>,
    pub verdict: Option<VerdictRow>,
}

/// 지적 하나와 그것이 나온 실행.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingAt {
    pub run: i64,
    pub task_id: String,
    pub url: String,
    pub attempt: i64,
    pub step: String,
    pub text: String,
    pub created_at: i64,
}

/// 재생 저널 하나(사례 하나의 한 번)에서 본 지적.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplayedRun {
    /// 리뷰가 판정을 냈는지. 리뷰에 닿지 못한 실행에서는 어떤 지문도 나올 수 없다
    pub reviewed: bool,
    pub keys: BTreeSet<String>,
    /// 지문을 짓지 못한 지적의 수
    pub unnamed: i64,
}

/// 판정을 한 줄 더한다. 이미 있는 저널에만 적고, 누가 쓰는 저널이든 실행 표는 바꾸지 않는다.
/// 상태 폴더의 잠금은 필요 없다. 데몬의 쓰기처럼 짧은 트랜잭션 하나라 도는 실행과 함께 적을 수 있다.
pub fn record_verdict(path: &Path, row: &VerdictRow) -> Result<(), JournalError> {
    let sqlite = |e| JournalError::at(path, e);
    let mut conn = connect_existing(path)?;
    let tx = immediate(&mut conn).map_err(sqlite)?;
    let found = part_version(&tx, PART).map_err(sqlite)?;
    if let Some(found) = found {
        check_version(PART, found, VERSION)?;
    }
    if found != Some(VERSION) {
        tx.execute_batch(DDL).map_err(sqlite)?;
        write_part(&tx, PART, VERSION).map_err(sqlite)?;
    }
    tx.execute(
        "INSERT INTO finding_verdicts (key, verdict, reason, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![row.key, row.verdict.as_str(), row.reason, row.created_at],
    )
    .map_err(sqlite)?;
    tx.commit().map_err(sqlite)
}

/// 지문마다 지금의 판정인 줄이다.
const CURRENT: &str = "id IN (SELECT MAX(id) FROM finding_verdicts GROUP BY key)";

impl Reader {
    /// 지문마다 지금의 판정이다. 나중에 판정한 것부터다. 판정한 적이 없으면 빈 목록이다.
    pub fn verdicts(&self) -> Result<Vec<VerdictRow>, JournalError> {
        self.verdict_rows(CURRENT, &[])
    }

    /// 지문 하나의 판정을 적은 차례로 모두 돌려준다.
    pub fn verdict_history(&self, key: &str) -> Result<Vec<VerdictRow>, JournalError> {
        let mut rows = self.verdict_rows("key = ?1", &[&key])?;
        rows.reverse();
        Ok(rows)
    }

    fn verdict_rows(
        &self,
        filter: &str,
        params: &[&dyn ToSql],
    ) -> Result<Vec<VerdictRow>, JournalError> {
        let sql = format!(
            "SELECT key, verdict, reason, created_at FROM finding_verdicts WHERE {filter} ORDER BY id DESC"
        );
        self.rows_of("finding_verdicts", &sql, params, |r| {
            let name = text(r, 1)?;
            let verdict = Verdict::from_name(&name).ok_or_else(|| {
                let why = format!("모르는 판정 {name}");
                rusqlite::Error::FromSqlConversionFailure(1, Type::Text, why.into())
            })?;
            Ok(VerdictRow {
                key: text(r, 0)?,
                verdict,
                reason: text(r, 2)?,
                created_at: r.get(3)?,
            })
        })
    }

    /// 지적이나 판정이 있는 지문이다. 실행 수가 많은 것부터이고, 같으면 나중에 나온 것, 이름 차례다.
    /// 지문을 짓지 못한 지적은 세지 않는다.
    pub fn key_stats(&self) -> Result<Vec<KeyStat>, JournalError> {
        let mut stats = self.rows_of(
            "findings",
            "SELECT f.key, COUNT(DISTINCT f.run_id), COUNT(DISTINCT r.task_id), MAX(f.created_at)
             FROM findings f JOIN runs r ON r.id = f.run_id WHERE f.key != '' GROUP BY f.key",
            &[],
            |r| {
                Ok(KeyStat {
                    key: text(r, 0)?,
                    runs: r.get(1)?,
                    tasks: r.get(2)?,
                    last: r.get(3)?,
                    verdict: None,
                })
            },
        )?;
        for row in self.verdicts()? {
            match stats.iter_mut().find(|s| s.key == row.key) {
                Some(stat) => stat.verdict = Some(row),
                None => stats.push(KeyStat {
                    key: row.key.clone(),
                    runs: 0,
                    tasks: 0,
                    last: None,
                    verdict: Some(row),
                }),
            }
        }
        stats.sort_by(|a, b| (b.runs, b.last, &a.key).cmp(&(a.runs, a.last, &b.key)));
        Ok(stats)
    }

    /// 그 지문이 붙은 지적을 적은 차례로 돌려준다.
    pub fn findings_of(&self, key: &str) -> Result<Vec<FindingAt>, JournalError> {
        self.rows_of(
            "findings",
            "SELECT f.run_id, r.task_id, r.url, f.attempt, f.step, f.text, f.created_at
             FROM findings f JOIN runs r ON r.id = f.run_id WHERE f.key = ?1 ORDER BY f.id",
            &[&key],
            |r| {
                Ok(FindingAt {
                    run: r.get(0)?,
                    task_id: text(r, 1)?,
                    url: text(r, 2)?,
                    attempt: r.get(3)?,
                    step: text(r, 4)?,
                    text: text(r, 5)?,
                    created_at: r.get(6)?,
                })
            },
        )
    }

    /// 재생 저널 하나의 지적이다. 끝나지 않은 실행이 있으면 없음이다(`replay run`이 결과로 적지 않는 칸이다).
    /// 관문에서 걸러진 일감은 실행이 열리지 않아 리뷰가 없던 것으로 읽는다.
    pub fn replayed(&self) -> Result<Option<ReplayedRun>, JournalError> {
        let read = || {
            let unfinished = self
                .conn
                .query_row(
                    "SELECT 1 FROM runs WHERE outcome IN ('', 'interrupted') LIMIT 1",
                    [],
                    |_| Ok(()),
                )
                .optional()?;
            if unfinished.is_some() {
                return Ok(None);
            }
            // 승인했거나 고칠 점을 적은 리뷰만 판정을 낸 것이다. 읽지 못한 답과 실패한 에이전트는 뺀다
            let (reviewed, unnamed) = self.conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM steps WHERE name IN ('review', 'review2') AND ok = 1)
                     OR EXISTS (SELECT 1 FROM findings),
                 (SELECT COUNT(*) FROM findings WHERE key = '')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let mut query = self
                .conn
                .prepare("SELECT DISTINCT key FROM findings WHERE key != ''")?;
            let keys = query.query_map([], |r| text(r, 0))?;
            Ok(Some(ReplayedRun {
                reviewed,
                keys: keys.collect::<rusqlite::Result<_>>()?,
                unnamed,
            }))
        };
        read().map_err(|e| JournalError::at(&self.path, e))
    }

    /// `table`이 없으면 빈 목록이다. 판정은 처음 적을 때 표가 생기고, `findings`는 옛 Go가 만든 저널에 없을 수 있다.
    fn rows_of<T>(
        &self,
        table: &str,
        sql: &str,
        params: &[&dyn ToSql],
        row: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, JournalError> {
        let read = || {
            if !has_table(&self.conn, table)? {
                return Ok(Vec::new());
            }
            self.conn.prepare(sql)?.query_map(params, row)?.collect()
        };
        read().map_err(|e| JournalError::at(&self.path, e))
    }
}
