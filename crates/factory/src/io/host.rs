//! 이 컴퓨터에서 읽는 것: 환경변수, 시계, 남은 디스크, 상태 폴더의 잠금, 신호.

use std::fmt;
use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::thread;

use gocompat::gofmt::path_error;
use jiff::Zoned;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use super::runner::{home_dir, unique};
use super::workspace::remove_all;
use super::{failed, make_dir, read_file};
use crate::roles::{Cancel, RoleError};

/// 지금 시각을 주는 것. 테스트가 정해진 때로 바꿔 끼운다.
pub type Clock = fn() -> Zoned;

/// 이 컴퓨터 시간대의 지금이다.
pub fn now() -> Zoned {
    Zoned::now()
}

/// 환경변수의 값. 없으면 빈 글이다.
/// UTF-8이 아니면 오류다. 바꿔 읽은 비밀값으로는 원래 값을 가리지 못한다. 오류에 값을 넣지 않는다.
pub fn env(name: &str) -> Result<String, String> {
    let value = std::env::var_os(name).unwrap_or_default();
    let not_text = |_| format!("환경변수 {name}의 값이 UTF-8이 아닙니다");
    value.into_string().map_err(not_text)
}

/// 남은 디스크를 재는 것. 테스트가 정해진 값으로 바꿔 끼운다.
pub type FreeBytes = fn(&Path) -> io::Result<u64>;

/// `dir`가 있는 파일 시스템에서 일반 사용자가 쓸 수 있는 바이트다. Go `freeBytes`.
/// macOS의 `statvfs`는 블록 수가 32비트라 Go와 같은 `statfs`를 부른다.
pub fn free_bytes(dir: &Path) -> io::Result<u64> {
    let st = rustix::fs::statfs(dir)?;
    // 블록 크기의 형이 운영체제마다 달라 `as`로 맞춘다. 음수일 수 없다
    Ok(st.f_bavail.saturating_mul(st.f_bsize as u64))
}

/// 설정 파일의 글이다.
pub fn read_config(path: &Path) -> Result<String, RoleError> {
    let not_text = |_| RoleError::Local(format!("{}: UTF-8이 아닙니다", path.display()));
    String::from_utf8(read_file(path)?).map_err(not_text)
}

/// `dir` 바로 아래의 폴더에 있는 `factory.yaml`들이다. 이름순이다.
pub fn project_configs(dir: &Path) -> Result<Vec<PathBuf>, RoleError> {
    let why = |e: &io::Error| failed("open", dir, e);
    let mut found = Vec::new();
    for entry in dir.read_dir().map_err(|e| why(&e))? {
        let config = entry.map_err(|e| why(&e))?.path().join("factory.yaml");
        if config.exists() {
            found.push(config);
        }
    }
    found.sort();
    Ok(found)
}

/// 상태 폴더가 없으면 만든다.
pub fn make_state_dir(dir: &Path) -> Result<(), RoleError> {
    make_dir(dir)
}

/// Go `filepath.Abs`다. 지금 폴더를 셸이 준 `PWD`의 꼴로 쓰고 `.`과 `..`을 지운다.
/// 상태 폴더의 경로로 컨테이너의 임자 표를 만들므로, 링크를 거친 폴더에서도 Go와 같은 글이어야 Go가 남긴 것을 찾는다.
pub fn absolute(path: &Path) -> io::Result<PathBuf> {
    let mut out = PathBuf::new();
    let full = working_dir()?.join(path);
    for part in full.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    Ok(out)
}

fn working_dir() -> io::Result<PathBuf> {
    let place = |path: &Path| path.metadata().map(|m| (m.dev(), m.ino()));
    let named = std::env::var_os("PWD").map(PathBuf::from);
    let here = place(Path::new("."))?;
    // PWD는 물려받은 값이라 지금 폴더가 아닐 수 있다. 읽지 못하면 쓰지 않는다
    let named = named.filter(|p| p.is_absolute() && place(p).is_ok_and(|p| p == here));
    named.map_or_else(std::env::current_dir, Ok)
}

/// `parent` 안에 이 사용자만 여는 빈 폴더를 만들어 `f`에 주고, 끝나면 컨테이너가 쓴 홈 폴더까지 지운다.
/// 지우지 못한 것도 오류다.
pub fn in_fresh_dir<T>(
    parent: &Path,
    prefix: &str,
    f: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    let dir = parent.join(format!("{prefix}{}", unique()));
    let made = DirBuilder::new().mode(0o700).create(&dir);
    made.map_err(|e| failed("mkdir", &dir, &e).to_string())?;
    let done = f(&dir);
    let left = [remove_all(&dir), remove_all(&home_dir(&dir))];
    let left: Vec<String> = left
        .into_iter()
        .filter_map(|removed| removed.err().map(|e| e.to_string()))
        .collect();
    if left.is_empty() {
        return done;
    }
    let first = done.err().into_iter();
    Err(first.chain(left).collect::<Vec<_>>().join("\n"))
}

/// 이 컴퓨터의 임시 폴더에서 하는 `in_fresh_dir`다.
pub fn in_temp_dir<T>(
    prefix: &str,
    f: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    in_fresh_dir(&std::env::temp_dir(), prefix, f)
}

/// 상태 폴더의 잠금. 버리거나 프로세스가 끝나면 풀린다.
#[derive(Debug)]
pub struct StateLock {
    _file: File,
}

#[derive(Debug)]
pub enum LockError {
    /// 다른 factory(Go든 Rust든)가 쥐고 있다. `poll`은 이때 살아 있음 신호를 보내지 않는다
    Held(PathBuf),
    Failed(String),
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            LockError::Held(dir) => write!(
                f,
                "다른 factory가 {}에서 돌고 있습니다: resource temporarily unavailable",
                dir.display()
            ),
            LockError::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for LockError {}

/// 같은 상태 폴더로 factory가 둘 뜨지 않게 한다. Go와 같은 `lock` 파일을 같은 방법(`flock`)으로 잠근다.
/// 이미 쥔 쪽이 있으면 기다리지 않는다.
pub fn lock(dir: &Path) -> Result<StateLock, LockError> {
    let path = dir.join("lock");
    let failed =
        |op: &str, e: &io::Error| LockError::Failed(path_error(op, &path.to_string_lossy(), e));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o644)
        .open(&path)
        .map_err(|e| failed("open", &e))?;
    match file.try_lock() {
        Ok(()) => Ok(StateLock { _file: file }),
        Err(TryLockError::WouldBlock) => Err(LockError::Held(dir.to_path_buf())),
        Err(TryLockError::Error(e)) => Err(failed("lock", &e)),
    }
}

/// `SIGINT`, `SIGTERM`, `SIGHUP`를 받으면 `cx`를 멈춘다. 프로세스를 끝내지는 않는다.
/// 부른 뒤로는 프로세스가 끝날 때까지 받는다. 두 번째 신호도 같은 일만 한다(Go와 같음).
pub fn stop_on_signals(cx: &Cancel) -> io::Result<()> {
    let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP])?;
    let cx = cx.clone();
    thread::Builder::new()
        .name("signals".into())
        .spawn(move || signals.forever().for_each(|_| cx.stop()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    use super::*;

    #[test]
    fn env_never_changes_or_shows_a_value() {
        assert_eq!(env("FACTORY_TEST_HOST_UNSET"), Ok(String::new()));
        std::env::set_var("FACTORY_TEST_HOST_TEXT", " 값 ");
        assert_eq!(env("FACTORY_TEST_HOST_TEXT").unwrap(), " 값 ");
        let raw = OsStr::from_bytes(b"secret-\xff");
        std::env::set_var("FACTORY_TEST_HOST_RAW", raw);
        let why = env("FACTORY_TEST_HOST_RAW").unwrap_err();
        assert!(why.contains("FACTORY_TEST_HOST_RAW") && !why.contains("secret"));
    }

    #[test]
    fn absolute_paths_are_cleaned_like_go() {
        let here = working_dir().unwrap();
        for (path, want) in [
            ("a/../b/./c", here.join("b/c")),
            (".", here.clone()),
            ("/x/../../y/", PathBuf::from("/y")),
        ] {
            assert_eq!(absolute(Path::new(path)).unwrap(), want, "{path}");
        }
    }

    #[test]
    fn free_bytes_reads_the_file_system() {
        let dir = std::env::temp_dir();
        assert!(free_bytes(&dir).unwrap() > 0);
        assert!(free_bytes(&dir.join("factory-host-없음")).is_err());
    }

    #[test]
    fn a_missing_state_dir_is_not_a_held_lock() {
        let dir = std::env::temp_dir().join("factory-host-없음");
        let why = lock(&dir).unwrap_err();
        assert!(
            matches!(&why, LockError::Failed(w) if w.contains("no such file")),
            "{why}"
        );
    }
}
