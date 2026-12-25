//! `git` 부르기. Go `internal/gitx`.

use std::ffi::OsStr;
use std::path::Path;

use super::proc::{self, CallError, EnvPlan, Program, Streams};
use crate::roles::Cancel;

/// `dir`에서 git을 돌리고 앞뒤 공백을 뺀 출력을 돌려준다. 실패하면 출력이 오류에 들어간다.
pub fn run<S: AsRef<OsStr>>(cx: &Cancel, dir: &Path, args: &[S]) -> Result<String, CallError> {
    call(cx, dir, EnvPlan::default(), args)
}

/// `run`과 같되 저장소의 인덱스 대신 `index` 파일을 인덱스로 쓴다.
/// 스테이징된 내용을 건드리지 않고 다른 커밋의 파일을 꺼낼 때 쓴다.
pub fn run_index<S: AsRef<OsStr>>(
    cx: &Cancel,
    dir: &Path,
    index: &Path,
    args: &[S],
) -> Result<String, CallError> {
    let env = EnvPlan {
        set: vec![("GIT_INDEX_FILE".into(), index.into())],
        ..EnvPlan::default()
    };
    call(cx, dir, env, args)
}

fn call<S: AsRef<OsStr>>(
    cx: &Cancel,
    dir: &Path,
    env: EnvPlan,
    args: &[S],
) -> Result<String, CallError> {
    proc::call(cx, Program::Git, args, Some(dir), env, Streams::Merged)
}
