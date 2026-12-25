//! 데몬을 `projects_dir`마다 하나로 두는 파일 잠금.

use std::fmt;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;

const LOCK_FILE: &str = ".factoryd.lock";

/// 쥐고 있는 잠금. 프로세스가 죽으면 운영체제가 풀므로 파일을 지우지 않는다.
#[derive(Debug)]
pub struct Lock {
    _file: File,
}

#[derive(Debug)]
pub enum LockError {
    Held,
    Io(io::Error),
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LockError::Held => write!(f, "다른 factoryd가 돌고 있음"),
            LockError::Io(e) => write!(f, "잠금 파일 {LOCK_FILE}: {e}"),
        }
    }
}

impl std::error::Error for LockError {}

pub fn acquire(projects_dir: &Path) -> Result<Lock, LockError> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(projects_dir.join(LOCK_FILE))
        .map_err(LockError::Io)?;
    match file.try_lock() {
        Ok(()) => Ok(Lock { _file: file }),
        Err(TryLockError::WouldBlock) => Err(LockError::Held),
        Err(TryLockError::Error(e)) => Err(LockError::Io(e)),
    }
}
