//! 일감별로 마지막에 알린 사유를 파일에 남긴다. Go `internal/state`이고 파일의 모양이 같다.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::{make_dir, read_file, write_file};
use crate::roles::RoleError;

/// JSON 파일 하나에 일감 ID → 마지막 사유를 둔다. 부르는 쪽이 상태 폴더의 잠금을 쥔다.
#[derive(Clone, Debug)]
pub struct StateFile {
    pub path: PathBuf,
}

impl StateFile {
    /// 이 일감에 이 사유를 처음 알리는지 답하고, 처음이면 기록한다.
    pub fn first_time(&self, task: &str, reason: &str) -> Result<bool, RoleError> {
        let mut seen = self.read()?;
        if seen.get(task).map_or("", String::as_str) == reason {
            return Ok(false);
        }
        seen.insert(task.to_string(), reason.to_string());
        let out = gocompat::json::marshal_indent(&seen)
            .map_err(|e| self.broken("쓰지 못했습니다", &e))?;
        make_dir(self.path.parent().unwrap_or(Path::new(".")))?;
        write_file(&self.path, out.as_bytes())?;
        Ok(true)
    }

    fn read(&self) -> Result<BTreeMap<String, String>, RoleError> {
        if let Err(e) = std::fs::metadata(&self.path) {
            if e.kind() == ErrorKind::NotFound {
                return Ok(BTreeMap::new());
            }
        }
        let raw = String::from_utf8_lossy(&read_file(&self.path)?).into_owned();
        // Go는 `null`인 값을 빈 글로 읽는다
        let seen: BTreeMap<String, Option<String>> =
            serde_json::from_str(&raw).map_err(|e| self.broken("읽지 못했습니다", &e))?;
        let text = |(task, reason): (String, Option<String>)| (task, reason.unwrap_or_default());
        Ok(seen.into_iter().map(text).collect())
    }

    fn broken(&self, what: &str, e: &serde_json::Error) -> RoleError {
        let path = self.path.display();
        RoleError::Local(format!("{path}: JSON을 {what}: {e}"))
    }
}
