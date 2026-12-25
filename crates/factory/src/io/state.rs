//! 상태 폴더의 파일: 일감별로 마지막에 알린 사유(Go `internal/state`), 지시 글, 점검의 기준선. 파일의 모양이 Go와 같다.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::runner::unique;
use super::{failed, make_dir, read_file, write_file};
use crate::judge::outgoing::Masked;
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

/// 상한을 넘겨 자른 지시 글의 끝에 붙인다.
const PROMPT_CUT: &str = "\n…(잘림)";

/// 에이전트 단계의 지시 글을 남기는 폴더. 처음 남길 때 만든다.
#[derive(Clone, Debug)]
pub struct PromptDir {
    pub dir: PathBuf,
    /// 파일 하나의 바이트 상한. 넘으면 글자 경계에서 앞부분만 남긴다
    pub max_bytes: usize,
}

impl PromptDir {
    /// `<실행>-<시도>-<단계>.txt`에 쓴다.
    pub fn save(&self, run: i64, attempt: i64, step: &str, text: &Masked) -> Result<(), RoleError> {
        let mut text = text.as_str().to_string();
        if text.len() > self.max_bytes {
            let whole = (0..=self.max_bytes)
                .rev()
                .find(|i| text.is_char_boundary(*i));
            text.truncate(whole.unwrap_or(0));
            text.push_str(PROMPT_CUT);
        }
        make_dir(&self.dir)?;
        let name = format!("{run}-{attempt}-{step}.txt");
        write_file(&self.dir.join(name), text.as_bytes())
    }
}

const BASELINE_VERSION: i64 = 1;

/// 점검 하나의 지난 결과다.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CheckRecord {
    pub command_sha: String,
    pub base_sha: String,
    pub passed: bool,
    pub fingerprint: String,
    pub task_id: String,
    pub ran_at: Timestamp,
    /// 지난 결과를 보지 않고 전체로 돌린 때
    pub full_at: Timestamp,
}

impl Default for CheckRecord {
    fn default() -> CheckRecord {
        CheckRecord {
            command_sha: String::new(),
            base_sha: String::new(),
            passed: false,
            fingerprint: String::new(),
            task_id: String::new(),
            ran_at: Timestamp::UNIX_EPOCH,
            full_at: Timestamp::UNIX_EPOCH,
        }
    }
}

/// 점검 이름마다 지난 결과다.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Baseline {
    #[serde(default)]
    version: i64,
    #[serde(default, deserialize_with = "or_empty")]
    pub checks: BTreeMap<String, CheckRecord>,
}

/// Go는 `null`인 `checks`를 빈 기준선으로 읽는다.
fn or_empty<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, CheckRecord>, D::Error> {
    Option::deserialize(d).map(Option::unwrap_or_default)
}

/// 점검의 기준선을 두는 JSON 파일 하나. Go `CheckBaseline`.
#[derive(Clone, Debug)]
pub struct BaselineFile {
    pub path: PathBuf,
}

impl BaselineFile {
    /// 파일이 없으면 빈 기준선이고, 읽을 수 없는 내용이면 덮어쓰지 않게 오류를 낸다.
    pub fn load(&self) -> Result<Baseline, RoleError> {
        let empty = Baseline {
            version: BASELINE_VERSION,
            checks: BTreeMap::new(),
        };
        if matches!(self.path.try_exists(), Ok(false)) {
            return Ok(empty);
        }
        let raw = read_file(&self.path);
        let raw = raw.map_err(|e| RoleError::Local(format!("점검 기준선: {e}")))?;
        let path = self.path.display();
        let again = "파일을 지우면 처음부터 다시 봅니다";
        let read: Baseline = serde_json::from_slice(&raw).map_err(|e| {
            RoleError::Local(format!(
                "점검 기준선 {path}를 읽을 수 없습니다. {again}: {e}"
            ))
        })?;
        if read.version != BASELINE_VERSION {
            let found = read.version;
            return Err(RoleError::Local(format!(
                "점검 기준선 {path}의 version이 {found}입니다 ({BASELINE_VERSION}만 읽음). {again}"
            )));
        }
        Ok(read)
    }

    /// 임시 파일에 쓰고 이름을 바꿔, 중간에 끊겨도 반쯤 쓰인 기준선이 남지 않게 한다.
    pub fn save(&self, baseline: &Baseline) -> Result<(), RoleError> {
        let raw = gocompat::json::marshal_indent(baseline)
            .map_err(|e| RoleError::Local(format!("점검 기준선: {e}")))?;
        let folder = self.path.parent().unwrap_or(Path::new("."));
        let tmp = folder.join(format!(".checks-baseline-{}", unique()));
        let mut how = OpenOptions::new();
        how.write(true).create_new(true).mode(0o600);
        let wrote = how
            .open(&tmp)
            .and_then(|mut file| file.write_all(format!("{raw}\n").as_bytes()))
            .map_err(|e| failed("write", &tmp, &e))
            .and_then(|()| {
                fs::rename(&tmp, &self.path).map_err(|e| failed("rename", &self.path, &e))
            });
        wrote.map_err(|e| {
            let left = match fs::remove_file(&tmp) {
                Err(left) if left.kind() != ErrorKind::NotFound => {
                    format!("\n{}", failed("remove", &tmp, &left))
                }
                _ => String::new(),
            };
            RoleError::Local(format!("점검 기준선 저장: {e}{left}"))
        })
    }
}
