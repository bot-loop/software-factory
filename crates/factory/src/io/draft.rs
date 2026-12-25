//! 사람이 고쳐 쓸 초안 파일: `init`의 설정 초안과 `replay extract`의 사례 초안.
//!
//! 이미 있는 것은 덮어쓰지 않는다. 있는지는 부르는 쪽이 먼저 본다.

use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::host::{absolute, in_fresh_dir};
use super::runner::clean;
use super::{failed, make_dir, write_file};

type Result<T> = std::result::Result<T, String>;

/// Go `filepath.Join`이다.
pub fn join(dir: &Path, name: &str) -> PathBuf {
    clean(&dir.join(name))
}

/// 파일이 없는 것이 확실한지다. 읽지 못해 모르면 거짓이다.
pub fn missing(path: &Path) -> bool {
    fs::metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

/// 그 이름으로 무엇이든 있는지다. 대상이 없는 링크도 있는 것이다.
pub fn taken(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(failed("lstat", path, &e).to_string()),
    }
}

/// 이 컴퓨터에 있는 경로면 절대 경로로, 아니면 그대로 준다. 설정 파일이 어디 있든 같은 레포를 가리키게 한다.
pub fn local_repo(url: &str) -> String {
    match (fs::metadata(url), absolute(Path::new(url))) {
        (Ok(_), Ok(path)) => path.to_string_lossy().into_owned(),
        _ => url.to_string(),
    }
}

/// `dir`와 그 안의 `tasks`를 만든다.
pub fn make_project(dir: &Path) -> Result<()> {
    make_dir(&join(dir, "tasks")).map_err(|e| e.to_string())
}

pub fn write(path: &Path, text: &str) -> Result<()> {
    write_file(path, text.as_bytes()).map_err(|e| e.to_string())
}

/// 초안 폴더 하나를 만든다. 같은 폴더의 임시 폴더에 다 쓴 뒤 이름을 바꿔서 반쪽 초안이 남지 않는다.
/// 임시 폴더의 이름은 `.`으로 시작해 `replay run`이 사례로 읽지 않는다.
pub fn write_folder(dst: &Path, files: &[(&str, &str)]) -> Result<()> {
    let parent = clean(dst.parent().unwrap_or(Path::new("")));
    make_dir(&parent).map_err(|e| e.to_string())?;
    in_fresh_dir(&parent, ".draft-", |tmp| {
        for (name, text) in files {
            write(&tmp.join(name), text)?;
        }
        let open = Permissions::from_mode(0o755);
        fs::set_permissions(tmp, open).map_err(|e| failed("chmod", tmp, &e).to_string())?;
        fs::rename(tmp, dst).map_err(|e| failed("rename", dst, &e).to_string())
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::io::host::in_temp_dir;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_folder_appears_whole_or_not_at_all() {
        in_temp_dir("factory-draft-", |at| {
            let dst = at.join("drafts/pr-1");
            // 폴더 안의 이름이 없는 폴더를 거치면 두 번째 쓰기가 실패한다
            assert!(write_folder(&dst, &[("a", "1"), ("없음/b", "2")]).is_err());
            assert!(!taken(&dst)?);
            assert_eq!(fs::read_dir(at.join("drafts")).unwrap().count(), 0);

            write_folder(&dst, &[("a", "1"), ("b", "2")])?;
            assert_eq!(fs::read_to_string(dst.join("b")).unwrap(), "2");
            assert_eq!(fs::read_dir(at.join("drafts")).unwrap().count(), 1);
            let mode = fs::metadata(&dst).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_dangling_link_is_taken_but_missing() {
        in_temp_dir("factory-draft-", |at| {
            let link = at.join("link");
            symlink(at.join("없음"), &link).unwrap();
            assert!(taken(&link)? && missing(&link));
            assert!(!taken(&at.join("없음"))?);
            Ok(())
        })
        .unwrap();
    }
}
