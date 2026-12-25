//! 점검이 보는 저장소. 판정 코드는 이 트레이트만 알고, 실제 파일은 `fsio`가 연다.

use std::collections::BTreeMap;
use std::path::Path;

/// 폴더 안의 항목 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
}

/// 항목의 종류. 링크는 가리키는 쪽으로 본다(`is_file`). 폴더는 링크가 아닌 진짜 폴더만 `Dir`이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Other,
}

/// 읽기와 쓰기 입구.
pub trait Store {
    fn read(&self, path: &Path) -> Result<Vec<u8>, String>;
    /// 파일에 적힌 그대로의 바이트. 해시와 바이트 수를 구할 때만 쓴다. `read`가 글을 바꾸는 저장소에서 둘이 갈린다.
    fn original(&self, path: &Path) -> Result<Vec<u8>, String> {
        self.read(path)
    }
    /// 파일 이름처럼 `read`를 거치지 않은 글을 읽은 글과 견주거나 내보낼 때의 꼴.
    fn shown(&self, text: &str) -> String {
        text.to_string()
    }
    fn is_file(&self, path: &Path) -> bool;
    fn is_dir(&self, path: &Path) -> bool;
    fn exists(&self, path: &Path) -> bool;
    /// 경로 자체가 심볼릭 링크인지. 가리키는 쪽이 없어도 참이다.
    fn is_link(&self, path: &Path) -> bool;
    /// `root` 아래로 적은 경로가 링크를 거쳐 `root` 밖으로 나가는지. 처음부터 밖을 적은 경로는 거짓이다.
    fn escapes(&self, root: &Path, path: &Path) -> bool;
    fn size(&self, path: &Path) -> Result<u64, String>;
    /// 폴더 바로 아래의 항목. 폴더가 없으면 빈 목록이다. 순서는 정해지지 않았다.
    fn list(&self, dir: &Path) -> Vec<Entry>;
    /// 파일을 새로 만들어 쓴다. 무엇이든(끊긴 링크도) 이미 있거나 위 폴더가 없으면 오류다.
    fn write(&mut self, path: &Path, data: &[u8]) -> Result<(), String>;
    /// 파일 뒤에 덧붙인다. 없으면 만들고, 링크면 오류다.
    fn append(&mut self, path: &Path, data: &[u8]) -> Result<(), String>;
}

/// 읽기만 넘기는 저장소. 데몬처럼 위키를 고치면 안 되는 쪽이 감싸서 쓴다.
#[derive(Debug, Default, Clone, Copy)]
pub struct ReadOnly<S>(pub S);

impl<S: Store> Store for ReadOnly<S> {
    fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        self.0.read(path)
    }
    fn original(&self, path: &Path) -> Result<Vec<u8>, String> {
        self.0.original(path)
    }
    fn shown(&self, text: &str) -> String {
        self.0.shown(text)
    }
    fn is_file(&self, path: &Path) -> bool {
        self.0.is_file(path)
    }
    fn is_dir(&self, path: &Path) -> bool {
        self.0.is_dir(path)
    }
    fn exists(&self, path: &Path) -> bool {
        self.0.exists(path)
    }
    fn is_link(&self, path: &Path) -> bool {
        self.0.is_link(path)
    }
    fn escapes(&self, root: &Path, path: &Path) -> bool {
        self.0.escapes(root, path)
    }
    fn size(&self, path: &Path) -> Result<u64, String> {
        self.0.size(path)
    }
    fn list(&self, dir: &Path) -> Vec<Entry> {
        self.0.list(dir)
    }
    fn write(&mut self, path: &Path, _: &[u8]) -> Result<(), String> {
        refuse(path)
    }
    fn append(&mut self, path: &Path, _: &[u8]) -> Result<(), String> {
        refuse(path)
    }
}

fn refuse(path: &Path) -> Result<(), String> {
    Err(format!(
        "{}: 읽기 전용 저장소라 쓰지 않습니다",
        path.display()
    ))
}

/// 시험용 메모리 저장소. 경로는 `/`로 이은 글이다.
#[derive(Debug, Default, Clone)]
pub struct MemStore {
    files: BTreeMap<String, Vec<u8>>,
    dirs: std::collections::BTreeSet<String>,
}

fn key(path: &Path) -> String {
    let s = path.to_string_lossy();
    s.trim_end_matches('/').to_string()
}

impl MemStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 파일을 두고 위 폴더들을 만든다.
    pub fn put(&mut self, path: &str, data: &str) {
        self.put_bytes(path, data.as_bytes());
    }

    pub fn put_bytes(&mut self, path: &str, data: &[u8]) {
        let mut cur = String::new();
        let parts: Vec<&str> = path.split('/').collect();
        for p in &parts[..parts.len() - 1] {
            if !cur.is_empty() {
                cur.push('/');
            }
            cur.push_str(p);
            self.dirs.insert(cur.clone());
        }
        self.files.insert(path.to_string(), data.to_vec());
    }

    pub fn text(&self, path: &str) -> Option<String> {
        self.files
            .get(path)
            .map(|b| String::from_utf8_lossy(b).into_owned())
    }
}

impl Store for MemStore {
    fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        let k = key(path);
        self.files
            .get(&k)
            .cloned()
            .ok_or_else(|| format!("{k}: 파일이 없습니다"))
    }
    fn is_file(&self, path: &Path) -> bool {
        self.files.contains_key(&key(path))
    }
    fn is_dir(&self, path: &Path) -> bool {
        self.dirs.contains(&key(path))
    }
    fn exists(&self, path: &Path) -> bool {
        self.is_file(path) || self.is_dir(path)
    }
    fn is_link(&self, _path: &Path) -> bool {
        false
    }
    fn escapes(&self, _root: &Path, _path: &Path) -> bool {
        false
    }
    fn size(&self, path: &Path) -> Result<u64, String> {
        Ok(self.read(path)?.len() as u64)
    }
    fn list(&self, dir: &Path) -> Vec<Entry> {
        let prefix = {
            let k = key(dir);
            if k.is_empty() {
                String::new()
            } else {
                format!("{k}/")
            }
        };
        let mut found: BTreeMap<String, Kind> = BTreeMap::new();
        for f in self.files.keys() {
            if let Some(rest) = f.strip_prefix(&prefix) {
                match rest.split_once('/') {
                    Some((d, _)) => {
                        found.insert(d.to_string(), Kind::Dir);
                    }
                    None => {
                        found.insert(rest.to_string(), Kind::File);
                    }
                }
            }
        }
        for d in &self.dirs {
            if let Some(rest) = d.strip_prefix(&prefix) {
                let first = rest.split('/').next().unwrap_or(rest);
                found.entry(first.to_string()).or_insert(Kind::Dir);
            }
        }
        found
            .into_iter()
            .map(|(name, kind)| Entry { name, kind })
            .collect()
    }
    fn write(&mut self, path: &Path, data: &[u8]) -> Result<(), String> {
        let k = key(path);
        if let Some((parent, _)) = k.rsplit_once('/') {
            if !self.dirs.contains(parent) {
                return Err(format!("{k}: 위 폴더가 없습니다"));
            }
        }
        if self.exists(path) {
            return Err(format!("{k}: 이미 있습니다"));
        }
        self.files.insert(k, data.to_vec());
        Ok(())
    }
    fn append(&mut self, path: &Path, data: &[u8]) -> Result<(), String> {
        let k = key(path);
        self.files.entry(k).or_default().extend_from_slice(data);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{cli, Env};
    use crate::date::Date;

    #[test]
    fn read_only_store_refuses_writes() {
        let mut mem = MemStore::new();
        mem.put("raw/2026-12-01-a.md", "원본");
        let mut st = ReadOnly(mem);
        for path in ["raw/새 글.md", "raw/2026-12-01-a.md"] {
            for result in [
                st.write(Path::new(path), b"x"),
                st.append(Path::new(path), b"x"),
            ] {
                assert!(result.is_err_and(|e| e.contains("읽기 전용")), "{path}");
            }
        }
        // 쓰는 점검도 실패로 끝난다
        let mut env = Env {
            today: Date::from_iso("2026-12-20").unwrap(),
            stdin: &mut || Ok(Vec::new()),
        };
        let args = ["--root", "", "--add-raw"].map(String::from);
        let (out, err, code) = cli(&args, &mut st, &mut env);
        assert_eq!((out.as_str(), code), ("", 1));
        assert!(err.contains("읽기 전용"), "{err}");
        assert_eq!(st.list(Path::new("raw")).len(), 1);
        assert_eq!(st.0.text("raw/2026-12-01-a.md").as_deref(), Some("원본"));
    }
}
