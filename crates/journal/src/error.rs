use std::fmt;
use std::path::{Path, PathBuf};

use rusqlite::ErrorCode;

/// 저널을 열거나 읽거나 쓰지 못한 까닭.
#[derive(Debug)]
pub enum JournalError {
    /// 파일이 없다.
    Missing(PathBuf),
    /// SQLite 파일이 아니거나 `runs` 표가 없다.
    NotAJournal(PathBuf),
    /// 새로 만들 자리에 파일이 이미 있다.
    Exists(PathBuf),
    /// Go `factory`가 쓰는 저널이다. `journal_parts`에 `core` 줄이 없다.
    NotHandedOver(PathBuf),
    /// 닫히지 않은 실행이 있어 넘기거나 돌려줄 수 없다. 실행마다 글 하나다.
    UnfinishedRuns(Vec<String>),
    /// 저널에 없는 실행에 적으려 했다. 값은 실행 번호다.
    NoRun(i64),
    /// WAL이 아니다. 값은 지금의 `journal_mode`다.
    NotWal(String),
    /// 저널의 표가 이 바이너리가 아는 것보다 새것이다.
    TooNew {
        part: String,
        found: i64,
        known: i64,
    },
    /// 5초를 기다려도 잠금을 얻지 못했다.
    Busy,
    Sqlite(rusqlite::Error),
}

impl JournalError {
    /// `path`의 저널에서 난 SQLite 오류를 나눈다.
    /// 파일이 없는지는 열기가 실패한 뒤에 본다. 먼저 보면 `CREATE`를 준 열기를 테스트가 잡지 못한다.
    pub(crate) fn at(path: &Path, e: rusqlite::Error) -> JournalError {
        match e.sqlite_error_code() {
            Some(ErrorCode::CannotOpen) if matches!(path.try_exists(), Ok(false)) => {
                JournalError::Missing(path.to_path_buf())
            }
            Some(ErrorCode::NotADatabase) => JournalError::NotAJournal(path.to_path_buf()),
            Some(ErrorCode::DatabaseBusy) => JournalError::Busy,
            _ => JournalError::Sqlite(e),
        }
    }
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JournalError::Missing(p) => write!(f, "저널 {}이 없음", p.display()),
            JournalError::NotAJournal(p) => {
                write!(f, "{}은 factory의 저널이 아님", p.display())
            }
            JournalError::Exists(p) => write!(f, "저널 {}이 이미 있음", p.display()),
            JournalError::NotHandedOver(p) => write!(
                f,
                "저널 {}은 Go factory가 쓰는 저널임. 먼저 넘겨받아야 함(journal adopt)",
                p.display()
            ),
            JournalError::UnfinishedRuns(runs) => {
                write!(f, "닫히지 않은 실행 {}개: {}", runs.len(), runs.join(", "))
            }
            JournalError::NoRun(run) => write!(f, "실행 {run}이 저널에 없음"),
            JournalError::NotWal(mode) => {
                write!(f, "저널의 journal_mode가 wal이 아니라 {mode}임")
            }
            JournalError::TooNew { part, found, known } => write!(
                f,
                "저널의 {part} 표 버전 {found}이 이 바이너리가 아는 {known}보다 새것임"
            ),
            JournalError::Busy => write!(f, "저널의 잠금을 5초 안에 얻지 못함"),
            JournalError::Sqlite(e) => write!(f, "저널 오류: {e}"),
        }
    }
}

impl std::error::Error for JournalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            JournalError::Sqlite(e) => Some(e),
            _ => None,
        }
    }
}
