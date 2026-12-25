//! 편집 훅의 판정. 파일을 모르고 `hooks`가 실제 위치로 푼 경로만 견준다.

use std::path::{Path, PathBuf};

/// 거절하는 이유는 고정한 글이다. 요청의 경로나 내용을 되돌려 주지 않는다.
pub const STATE_DIR: &str = "factoryd: 팩토리의 상태 폴더(.factory)는 직접 고치지 않습니다. 저널은 factory와 factoryd만 씁니다";
pub const UNRESOLVED: &str = "factoryd: 고칠 파일의 실제 위치를 알 수 없어 막습니다. 상대 경로, 끊어진 링크, 읽지 못하는 폴더는 판정하지 못합니다";
pub const PARENT: &str = "factoryd: 경로에 ..이 있어 막습니다. .. 없는 절대 경로로 다시 부르세요";

/// 에이전트가 일하는 폴더. 상태 폴더 안에서 이 아래만 고칠 수 있다.
const WORK: &str = "work";

/// `allow`는 두지 않는다. Claude Code에서 `allow`는 사용자의 권한 확인을 건너뛴다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    NoOpinion,
    Deny(&'static str),
}

/// `target`과 `state_dirs`는 심볼릭 링크를 모두 푼 경로다.
pub fn decide(target: &Path, state_dirs: &[PathBuf]) -> Verdict {
    let kept = |dir: &PathBuf| {
        let work = dir.join(WORK);
        target.starts_with(dir) && (target == work || !target.starts_with(work))
    };
    if state_dirs.iter().any(kept) {
        Verdict::Deny(STATE_DIR)
    } else {
        Verdict::NoOpinion
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_work_is_free_inside_a_state_dir() {
        let dirs = [
            PathBuf::from("/p/a/.factory"),
            PathBuf::from("/p/b/.factory"),
        ];
        for path in [
            "/p/a/.factory",
            "/p/a/.factory/journal.db",
            "/p/b/.factory/journal.db-wal",
            "/p/b/.factory/new/file",
            "/p/a/.factory/work",
            "/p/a/.factory/worker/x",
        ] {
            let got = decide(Path::new(path), &dirs);
            assert_eq!(got, Verdict::Deny(STATE_DIR), "{path}");
        }
        for path in [
            "/p/a/.factory/work/T-1/main.go",
            "/p/a/.factory2/journal.db",
            "/p/a/factory.yaml",
            "/p/c/.factory/journal.db",
            "/",
        ] {
            let got = decide(Path::new(path), &dirs);
            assert_eq!(got, Verdict::NoOpinion, "{path}");
        }
    }

    /// 상태 폴더가 다른 상태 폴더의 `work` 안에 있어도 지킨다.
    #[test]
    fn a_state_dir_inside_work_is_kept() {
        let dirs = [
            PathBuf::from("/p/a/.factory"),
            PathBuf::from("/p/a/.factory/work/b/.factory"),
        ];
        let got = decide(Path::new("/p/a/.factory/work/b/.factory/journal.db"), &dirs);
        assert_eq!(got, Verdict::Deny(STATE_DIR));
    }
}
