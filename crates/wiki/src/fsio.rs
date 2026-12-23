//! 실제 파일로 된 저장소. 파일을 여는 곳은 여기뿐이다.

use std::fs;
use std::io::Write;
use std::path::{absolute, Component, Path, PathBuf};

use crate::store::{Entry, Kind, Store};

/// 이 컴퓨터의 파일 시스템.
#[derive(Debug, Default, Clone, Copy)]
pub struct Disk;

fn at<T>(path: &Path, r: std::io::Result<T>) -> Result<T, String> {
    r.map_err(|e| format!("{}: {e}", path.display()))
}

impl Store for Disk {
    fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        at(path, fs::read(path))
    }
    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }
    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
    fn is_link(&self, path: &Path) -> bool {
        path.is_symlink()
    }
    /// 글자로 견주면 별칭 경로(`/tmp`와 `/private/tmp`)로 적은 저장소를 놓친다. 한 단계씩 실제 위치를 따라가서,
    /// 저장소 안에 있다가 `..`가 아닌 이름으로 밖에 나가면 링크를 탄 것으로 본다.
    fn escapes(&self, root: &Path, path: &Path) -> bool {
        let (Ok(root), Ok(path)) = (fs::canonicalize(root), absolute(path)) else {
            return true;
        };
        let mut at = PathBuf::new();
        let mut inside = false;
        for part in path.components() {
            at.push(part);
            let Ok(real) = fs::canonicalize(&at) else {
                // 없는 폴더는 읽을 것도 쓸 곳도 없다. 끊긴 링크만 막는다
                return inside && at.is_symlink();
            };
            let now = real.starts_with(&root);
            if inside && !now && part != Component::ParentDir {
                return true;
            }
            inside = now;
        }
        false
    }
    fn size(&self, path: &Path) -> Result<u64, String> {
        Ok(at(path, fs::metadata(path))?.len())
    }
    /// 읽지 못하는 폴더는 파이썬 `glob`처럼 빈 폴더로 본다.
    fn list(&self, dir: &Path) -> Vec<Entry> {
        let Ok(items) = fs::read_dir(dir) else {
            return Vec::new();
        };
        items
            .flatten()
            .map(|item| {
                let kind = match item.file_type() {
                    Ok(t) if t.is_dir() => Kind::Dir,
                    // 링크는 가리키는 쪽이 파일일 때만 파일이다
                    _ if item.path().is_file() => Kind::File,
                    _ => Kind::Other,
                };
                Entry {
                    name: item.file_name().to_string_lossy().into_owned(),
                    kind,
                }
            })
            .collect()
    }
    fn write(&mut self, path: &Path, data: &[u8]) -> Result<(), String> {
        // create_new는 끊긴 링크도 따라가지 않아 저장소 밖에 파일을 만들지 않는다
        let mut f = at(
            path,
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path),
        )?;
        at(path, f.write_all(data))
    }
    fn append(&mut self, path: &Path, data: &[u8]) -> Result<(), String> {
        if self.is_link(path) {
            return Err(format!("{}: 심볼릭 링크라서 쓰지 않습니다", path.display()));
        }
        let mut f = at(
            path,
            fs::OpenOptions::new().append(true).create(true).open(path),
        )?;
        at(path, f.write_all(data))
    }
}
