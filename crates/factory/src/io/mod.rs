//! 바깥을 만지는 어댑터. 판정은 `judge`가 하고 여기서는 부르고 읽기만 한다.

pub mod agent;
pub mod draft;
pub mod git;
pub mod github;
pub mod heartbeat;
pub mod host;
pub mod http;
pub mod jira;
pub mod localmd;
pub mod notify;
pub mod proc;
pub mod replay;
pub mod runner;
pub mod state;
pub mod workspace;

use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::sync::Arc;

use gocompat::gofmt::path_error;
use regex::Regex;

use crate::roles::RoleError;

/// 진행 로그를 받는 곳. 가리는 일은 받는 쪽이 한다.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// 소스에 적힌 정규식을 읽는다. 틀린 정규식은 그것을 처음 쓰는 테스트에서 드러난다.
fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("정규식 {pattern}: {e}"))
}

const ENOTDIR: i32 = 20;

/// Go `PathError`와 같은 글의 오류다.
fn failed(op: &str, path: &Path, e: &io::Error) -> RoleError {
    RoleError::Local(path_error(op, &path.to_string_lossy(), e))
}

/// 파일을 통째로 읽는다. 폴더는 열리고 읽다가 실패하므로 두 실패의 글이 다르다.
fn read_file(path: &Path) -> Result<Vec<u8>, RoleError> {
    let mut file = File::open(path).map_err(|e| failed("open", path, &e))?;
    let mut raw = Vec::new();
    file.read_to_end(&mut raw)
        .map_err(|e| failed("read", path, &e))?;
    Ok(raw)
}

/// 파일을 새 내용으로 바꾼다. 없으면 0644로 만든다.
fn write_file(path: &Path, raw: &[u8]) -> Result<(), RoleError> {
    let how = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .clone();
    put(how, path, raw)
}

/// 파일 끝에 한 번에 덧붙인다. 없으면 0644로 만든다.
fn append_file(path: &Path, text: &str) -> Result<(), RoleError> {
    let how = OpenOptions::new().append(true).create(true).clone();
    put(how, path, text.as_bytes())
}

fn put(mut how: OpenOptions, path: &Path, raw: &[u8]) -> Result<(), RoleError> {
    let mut file = how
        .mode(0o644)
        .open(path)
        .map_err(|e| failed("open", path, &e))?;
    file.write_all(raw).map_err(|e| failed("write", path, &e))
}

/// 폴더와 그 위를 0755로 만든다. 이미 있으면 그대로 둔다.
fn make_dir(path: &Path) -> Result<(), RoleError> {
    let mut how = DirBuilder::new();
    how.recursive(true).mode(0o755);
    how.create(path).map_err(|e| {
        // 폴더가 있을 자리에 파일이 있으면 Go처럼 그 파일을 알린다
        match path.ancestors().find(|p| p.is_file()) {
            Some(file) => failed("mkdir", file, &io::Error::from_raw_os_error(ENOTDIR)),
            None => failed("mkdir", path, &e),
        }
    })
}
