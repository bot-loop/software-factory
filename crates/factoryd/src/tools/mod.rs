//! 읽기 도구가 함께 쓰는 것: 읽는 자리, 오류 코드, 동시 실행 수와 시간 제한, 답 만들기.

pub mod ontology;
pub mod status;
pub mod wiki;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use journal::JournalError;
use redact::Redactor;
use rmcp::model::CallToolResult;
use rmcp::ErrorData;
use serde_json::json;
use tokio::sync::Semaphore;
use tokio::task::{spawn_blocking, JoinError};
use tokio::time::timeout;

use crate::outgoing::Outgoing;
use crate::projects::{self, Project};
use crate::recorder::Status;

/// 결과 글의 상한. Claude Code는 50,000자를 넘는 결과를 파일로 옮긴다.
pub const MAX_CHARS: usize = 40_000;

const SLOTS: usize = 4;
const LIMIT: Duration = Duration::from_secs(10);

/// 도구가 읽는 자리. 쓰는 손잡이는 넣지 않는다.
pub struct ReadState {
    pub projects_dir: PathBuf,
    pub schema: PathBuf,
    pub wiki: PathBuf,
    pub redactor: Arc<Redactor>,
    pub daemon: DaemonView,
}

/// 데몬 자신의 상태를 읽는 손잡이.
pub struct DaemonView {
    /// 메모리 표본이 있는 프로젝트
    pub home: String,
    pub started_at: i64,
    pub status: Arc<Status>,
}

impl ReadState {
    /// 저널이 있는 프로젝트. `name`을 주면 그 프로젝트 하나다.
    fn projects(&self, name: Option<&str>) -> Result<Vec<Project>, ToolError> {
        let mut found = projects::find(&self.projects_dir).map_err(|e| {
            ToolError::new(
                Code::JournalUnavailable,
                format!("projects_dir를 읽지 못함: {e}"),
            )
        })?;
        let Some(name) = name else {
            return Ok(found);
        };
        match found.iter().position(|p| p.name == name) {
            Some(at) => Ok(vec![found.swap_remove(at)]),
            None => {
                let known: Vec<&str> = found.iter().map(|p| p.name.as_str()).collect();
                Err(ToolError::new(
                    Code::UnknownProject,
                    format!(
                        "저널이 있는 프로젝트 {name:?}이 없음. 있는 것: {}",
                        known.join(", ")
                    ),
                ))
            }
        }
    }
}

/// 도구 오류의 종류. 부른 쪽이 다시 부를지, 사람이 볼지를 가른다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    BadInput,
    ArgNotAllowed,
    UnknownProject,
    QueryFailed,
    JournalUnavailable,
    WikiUnavailable,
    Busy,
    Timeout,
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Code::BadInput => "bad_input",
            Code::ArgNotAllowed => "arg_not_allowed",
            Code::UnknownProject => "unknown_project",
            Code::QueryFailed => "query_failed",
            Code::JournalUnavailable => "journal_unavailable",
            Code::WikiUnavailable => "wiki_unavailable",
            Code::Busy => "busy",
            Code::Timeout => "timeout",
        }
    }
}

/// 가리지 않은 오류다. [`Slots::answer`]가 가려서 낸다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError {
    pub code: Code,
    pub message: String,
}

impl ToolError {
    pub fn new(code: Code, message: impl Into<String>) -> ToolError {
        ToolError {
            code,
            message: message.into(),
        }
    }

    fn outgoing(&self, redactor: &Redactor) -> Outgoing {
        let error = json!({"code": self.code.as_str(), "message": self.message});
        let error = Outgoing::new(redactor, error).cut("message", MAX_CHARS);
        Outgoing::new(redactor, json!({"error": error.into_value()}))
    }
}

impl From<&JournalError> for ToolError {
    fn from(e: &JournalError) -> ToolError {
        let code = match e {
            JournalError::Busy => Code::Busy,
            _ => Code::JournalUnavailable,
        };
        ToolError::new(code, e.to_string())
    }
}

/// 함께 도는 읽기의 자리. 복사해도 같은 자리를 나눠 쓴다.
#[derive(Clone)]
pub struct Slots {
    free: Arc<Semaphore>,
    limit: Duration,
}

impl Default for Slots {
    fn default() -> Slots {
        Slots::new(SLOTS, LIMIT)
    }
}

impl Slots {
    fn new(count: usize, limit: Duration) -> Slots {
        Slots {
            free: Arc::new(Semaphore::new(count)),
            limit,
        }
    }

    /// `read`를 돌려 MCP의 답으로 바꾼다. 도구의 답은 모두 여기서 만든다.
    pub async fn answer(
        &self,
        redactor: &Redactor,
        read: impl FnOnce() -> Result<Outgoing, ToolError> + Send + 'static,
    ) -> Result<CallToolResult, ErrorData> {
        match self.run(read).await {
            Ok(Ok(out)) => Ok(CallToolResult::structured(out.into_value())),
            Ok(Err(e)) => Ok(CallToolResult::structured_error(
                e.outgoing(redactor).into_value(),
            )),
            // 패닉의 글에는 읽던 값이 들 수 있어 싣지 않는다
            Err(_) => Err(ErrorData::internal_error("도구가 도중에 멈춤", None)),
        }
    }

    /// 자리가 없으면 기다리지 않는다. 시간을 넘긴 일은 멈출 수 없어 끝날 때까지 자리를 쥔다.
    async fn run<T: Send + 'static>(
        &self,
        read: impl FnOnce() -> Result<T, ToolError> + Send + 'static,
    ) -> Result<Result<T, ToolError>, JoinError> {
        let Ok(slot) = self.free.clone().try_acquire_owned() else {
            return Ok(Err(ToolError::new(
                Code::Busy,
                "다른 읽기가 자리를 모두 쓰는 중임. 잠시 뒤 다시 부름",
            )));
        };
        let task = spawn_blocking(move || {
            let _slot = slot;
            read()
        });
        timeout(self.limit, task).await.unwrap_or_else(|_| {
            Ok(Err(ToolError::new(
                Code::Timeout,
                format!("{}초 안에 끝나지 않음", self.limit.as_secs()),
            )))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn code<T>(r: Result<Result<T, ToolError>, JoinError>) -> Option<Code> {
        r.unwrap().err().map(|e| e.code)
    }

    #[tokio::test]
    async fn a_full_house_is_busy_until_a_read_ends() {
        let slots = Slots::default();
        let mut running = Vec::new();
        for _ in 0..SLOTS {
            let (go, wait) = channel::<()>();
            let (started, on) = tokio::sync::oneshot::channel();
            let slots = slots.clone();
            let task = tokio::spawn(async move {
                let read = move || {
                    started.send(()).unwrap();
                    wait.recv().unwrap();
                    Ok(())
                };
                slots.run(read).await
            });
            on.await.unwrap();
            running.push((go, task));
        }
        assert_eq!(code(slots.run(|| Ok(())).await), Some(Code::Busy));
        let (go, task) = running.pop().unwrap();
        go.send(()).unwrap();
        assert_eq!(code(task.await.unwrap()), None);
        assert_eq!(code(slots.run(|| Ok(())).await), None);
        for (go, _) in running {
            go.send(()).unwrap();
        }
    }

    #[tokio::test]
    async fn a_late_read_times_out_and_keeps_its_slot() {
        let slots = Slots::new(1, Duration::from_millis(50));
        let (go, wait) = channel::<()>();
        let late = slots.run(move || {
            wait.recv().unwrap();
            Ok(())
        });
        assert_eq!(code(late.await), Some(Code::Timeout));
        assert_eq!(code(slots.run(|| Ok(())).await), Some(Code::Busy));
        go.send(()).unwrap();
        // 자리가 돌아올 때까지 기다린다
        let _ = slots.free.acquire().await.unwrap();
        assert_eq!(code(slots.run(|| Ok(())).await), None);
    }

    #[tokio::test]
    async fn a_panic_does_not_leak_its_text() {
        let redactor = Redactor::new(Vec::<String>::new());
        let read = || -> Result<Outgoing, ToolError> { panic!("읽던 값") };
        let e = Slots::default().answer(&redactor, read).await.unwrap_err();
        assert!(!format!("{e:?}").contains("읽던 값"), "{e:?}");
    }

    /// 값이 자르는 자리에 걸쳐도 앞부분이 남지 않는다.
    #[test]
    fn long_errors_are_masked_before_cutting() {
        let secret = "planted-secret-value";
        let message = "가".repeat(MAX_CHARS - 5) + secret;
        let out = ToolError::new(Code::QueryFailed, message).outgoing(&Redactor::new([secret]));
        let out = out.into_value();
        let text = out["error"]["message"].as_str().unwrap();
        assert!(!text.contains("pl"), "비밀값의 앞부분이 남음");
        assert!(text.chars().count() <= MAX_CHARS);
        assert_eq!(out["error"]["code"], "query_failed");
    }
}
