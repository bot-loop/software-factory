//! `/hooks`. Claude Code의 훅을 받아 상태 폴더의 편집을 막고 도구 호출을 저널에 적는다.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use journal::{HookEvent, Record};
use redact::Redactor;
use serde::Deserialize;
use serde_json::json;
use tokio::task::spawn_blocking;

use crate::guard::{self, Verdict};
use crate::outgoing::Outgoing;
use crate::recorder::{Recorder, Rejected};
use crate::rss;

/// 편집을 막을 수 있는 이벤트.
const GUARDED: &str = "PreToolUse";

const MAX_SESSION: usize = 64;
const MAX_TOOL: usize = 200;
const MAX_MESSAGE: usize = 200;

/// 받는 훅 한 종류. `matcher`, `timeout`, `on_failure`는 Claude Code 설정에 적을 값이다.
#[derive(Debug, PartialEq, Eq)]
pub struct Hook {
    pub event: &'static str,
    /// `None`이면 모든 도구
    pub matcher: Option<&'static str>,
    /// 초
    pub timeout: u64,
    /// 데몬에 닿지 못하거나 2xx가 아닌 답을 받은 때의 동작
    pub on_failure: &'static str,
    /// 거절하지 않은 때 저널에 적는 `decision`
    pub decision: &'static str,
}

/// 저널을 지키는 `PreToolUse`만 막는 쪽이다. 나머지는 이미 일어난 일의 기록이라 막을 것이 없다.
pub const HOOKS: [Hook; 4] = [
    Hook {
        event: GUARDED,
        matcher: Some("Edit|Write|NotebookEdit"),
        timeout: 5,
        on_failure: "block",
        decision: "none",
    },
    Hook {
        event: "PostToolUse",
        matcher: None,
        timeout: 2,
        on_failure: "continue",
        decision: "ok",
    },
    Hook {
        event: "PostToolUseFailure",
        matcher: None,
        timeout: 2,
        on_failure: "continue",
        decision: "failed",
    },
    Hook {
        event: "SessionEnd",
        matcher: None,
        timeout: 1,
        on_failure: "continue",
        decision: "",
    },
];

/// 훅 입력에서 읽는 필드. 입력에는 필드가 계속 늘어 나머지는 버린다.
#[derive(Deserialize)]
struct Input {
    hook_event_name: String,
    session_id: Option<String>,
    cwd: Option<PathBuf>,
    tool_name: Option<String>,
    duration_ms: Option<f64>,
}

/// 편집 도구의 입력. 다른 도구의 `tool_input`은 모양을 모르므로 편집일 때만 읽는다.
#[derive(Deserialize)]
struct EditInput {
    tool_input: Option<Targets>,
}

#[derive(Deserialize)]
struct Targets {
    file_path: Option<PathBuf>,
    notebook_path: Option<PathBuf>,
}

/// 읽은 훅 하나.
struct Call {
    hook: &'static Hook,
    input: Input,
    /// 편집할 파일. 판정할 것이 없으면 비어 있다
    targets: Vec<PathBuf>,
}

/// 처리하지 못한 까닭. 글은 가리지 않은 것이다.
#[derive(Debug, PartialEq, Eq)]
struct Refusal {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl Refusal {
    fn bad(code: &'static str, message: impl Into<String>) -> Refusal {
        Refusal {
            status: StatusCode::BAD_REQUEST,
            code,
            message: message.into(),
        }
    }

    fn unavailable(code: &'static str, message: &str) -> Refusal {
        Refusal {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code,
            message: message.to_string(),
        }
    }
}

fn parse(body: &[u8]) -> Result<Call, Refusal> {
    // serde의 오류 글은 받은 값을 이스케이프해 옮겨 적어 가림을 지나칠 수 있다
    let bad_input = |e: serde_json::Error| {
        let at = format!("{}줄 {}번째", e.line(), e.column());
        Refusal::bad("bad_input", format!("훅 입력을 읽지 못함({at})"))
    };
    let input: Input = serde_json::from_slice(body).map_err(bad_input)?;
    let Some(hook) = HOOKS.iter().find(|h| h.event == input.hook_event_name) else {
        return Err(Refusal::bad(
            "unknown_event",
            format!("받지 않는 이벤트: {}", input.hook_event_name),
        ));
    };
    let mut targets = Vec::new();
    if hook.event == GUARDED {
        let Some(tool) = input.tool_name.as_deref() else {
            return Err(Refusal::bad("bad_input", "tool_name이 없음"));
        };
        // matcher를 넓혀 둔 설정에서는 읽기 도구도 온다
        if hook
            .matcher
            .is_some_and(|m| m.split('|').any(|t| t == tool))
        {
            let edit: EditInput = serde_json::from_slice(body).map_err(bad_input)?;
            if let Some(found) = edit.tool_input {
                targets.extend(found.file_path);
                targets.extend(found.notebook_path);
            }
            if targets.is_empty() {
                return Err(Refusal::bad("no_path", "편집할 파일의 경로가 없음"));
            }
        }
    }
    Ok(Call {
        hook,
        input,
        targets,
    })
}

/// 푼 경로들의 판정. 하나라도 풀지 못했으면 막는다.
fn judge(targets: &[Option<PathBuf>], state_dirs: &[PathBuf]) -> Verdict {
    let mut verdicts = targets.iter().map(|target| match target {
        Some(path) => guard::decide(path, state_dirs),
        None => Verdict::Deny(guard::UNRESOLVED),
    });
    verdicts
        .find(|v| *v != Verdict::NoOpinion)
        .unwrap_or(Verdict::NoOpinion)
}

fn has_parent(path: &Path) -> bool {
    path.components().any(|c| c == Component::ParentDir)
}

/// 있는 데까지 실제 위치로 풀고 아직 없는 나머지를 붙인다. 풀 수 없으면 `None`이다.
fn resolve(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let parts: Vec<Component> = path.components().collect();
    for end in (1..=parts.len()).rev() {
        let head: PathBuf = parts[..end].iter().collect();
        match fs::canonicalize(&head) {
            Ok(mut real) => {
                for part in &parts[end..] {
                    match part {
                        Component::Normal(name) => real.push(name),
                        // `..`이다. 없는 폴더의 위가 어디가 될지 모른다
                        _ => return None,
                    }
                }
                return Some(real);
            }
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                // 끊어진 링크에 쓰면 링크가 가리키는 자리에 파일이 생긴다
                if fs::symlink_metadata(&head).is_ok() {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    None
}

/// 프로젝트마다의 `.factory`. 아직 없는 것도 넣는다. 풀 수 없는 폴더는 그리로 가는 편집도 풀 수 없어 막히므로 뺀다.
fn state_dirs(projects_dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(projects_dir)? {
        out.extend(resolve(&entry?.path().join(".factory")));
    }
    Ok(out)
}

/// `cwd`가 든 체크아웃의 프로젝트. 겹치면 가장 긴 경로다.
fn owner<'a>(cwd: &Path, checkouts: &[(&'a str, PathBuf)]) -> Option<&'a str> {
    let inside = checkouts.iter().filter(|(_, dir)| cwd.starts_with(dir));
    let nearest = inside.max_by_key(|(_, dir)| dir.components().count());
    nearest.map(|(name, _)| *name)
}

/// 답 하나. 본문은 [`Outgoing`]으로만 낸다.
#[derive(Debug, PartialEq)]
pub struct Answer {
    pub status: StatusCode,
    pub body: Option<Outgoing>,
}

impl IntoResponse for Answer {
    fn into_response(self) -> Response {
        match self.body {
            Some(body) => (self.status, Json(body.into_value())).into_response(),
            None => self.status.into_response(),
        }
    }
}

/// 훅을 처리하는 데 쓰는 것.
pub struct Hooks {
    pub projects_dir: PathBuf,
    pub checkouts: BTreeMap<String, Vec<PathBuf>>,
    pub redactor: Arc<Redactor>,
    pub recorder: Arc<Recorder>,
}

/// `Content-Type`은 보지 않는다. 본문의 상한은 `http`의 거르기가 본다.
pub async fn receive(State(hooks): State<Arc<Hooks>>, body: Bytes) -> Response {
    // 경로를 푸는 동안 디스크를 기다린다
    match spawn_blocking(move || hooks.answer(&body)).await {
        Ok(answer) => answer.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

impl Hooks {
    /// 200은 기록을 큐에 넣었다는 뜻이고 저널에 적혔다는 뜻이 아니다.
    pub fn answer(&self, body: &[u8]) -> Answer {
        match self.handle(body) {
            Ok(Verdict::NoOpinion) => Answer {
                status: StatusCode::OK,
                body: None,
            },
            Ok(Verdict::Deny(reason)) => Answer {
                status: StatusCode::OK,
                body: Some(Outgoing::new(
                    &self.redactor,
                    json!({"hookSpecificOutput": {
                        "hookEventName": GUARDED,
                        "permissionDecision": "deny",
                        "permissionDecisionReason": reason,
                    }}),
                )),
            },
            Err(refusal) => {
                let error = json!({"code": refusal.code, "message": refusal.message});
                let error = Outgoing::new(&self.redactor, error).cut("message", MAX_MESSAGE);
                Answer {
                    status: refusal.status,
                    body: Some(Outgoing::new(
                        &self.redactor,
                        json!({"error": error.into_value()}),
                    )),
                }
            }
        }
    }

    fn handle(&self, body: &[u8]) -> Result<Verdict, Refusal> {
        let call = parse(body)?;
        let verdict = self.verdict(&call.targets);
        let decision = match verdict {
            Verdict::NoOpinion => call.hook.decision,
            Verdict::Deny(_) => "deny",
        };
        match self.record(&call, decision) {
            Err(Rejected::Closing) => Err(Refusal::unavailable("closing", "데몬이 끝나는 중")),
            // 편집의 판정은 기록하지 못해도 낸다
            Err(Rejected::Full) if call.hook.event != GUARDED => Err(Refusal::unavailable(
                "queue_full",
                "저널에 적을 큐가 가득 참",
            )),
            Ok(()) | Err(Rejected::Full) => Ok(verdict),
        }
    }

    fn verdict(&self, targets: &[PathBuf]) -> Verdict {
        if targets.is_empty() {
            return Verdict::NoOpinion;
        }
        // 링크 뒤의 `..`은 글자로 정리할 때와 링크를 따라갈 때 다른 파일이 된다.
        // 편집 도구가 어느 쪽으로 여는지 모르므로 풀지 않고 막는다
        if targets.iter().any(|t| has_parent(t)) {
            return Verdict::Deny(guard::PARENT);
        }
        let targets: Vec<_> = targets.iter().map(|t| resolve(t)).collect();
        match state_dirs(&self.projects_dir) {
            Ok(dirs) => judge(&targets, &dirs),
            // 지킬 폴더를 모르면 어떤 편집도 판정할 수 없다
            Err(_) => Verdict::Deny(guard::UNRESOLVED),
        }
    }

    /// 체크아웃 밖에서 온 훅은 적을 저널이 없어 버린다.
    fn record(&self, call: &Call, decision: &str) -> Result<(), Rejected> {
        let Some(project) = self.project(call.input.cwd.as_deref()) else {
            return Ok(());
        };
        let text = |value: &Option<String>, max: usize| -> String {
            let masked = self.redactor.text(value.as_deref().unwrap_or_default());
            masked.chars().take(max).collect()
        };
        let event = HookEvent {
            created_at: rss::now_millis(),
            session_id: text(&call.input.session_id, MAX_SESSION),
            event: call.hook.event.to_string(),
            tool: text(&call.input.tool_name, MAX_TOOL),
            decision: decision.to_string(),
            duration_ms: call.input.duration_ms.unwrap_or_default() as i64,
        };
        self.recorder.record(project, Record::Hook(event))
    }

    fn project(&self, cwd: Option<&Path>) -> Option<&str> {
        let cwd = fs::canonicalize(cwd.filter(|p| p.is_absolute())?).ok()?;
        let mut checkouts = Vec::new();
        for (name, dirs) in &self.checkouts {
            let real = dirs.iter().filter_map(|dir| fs::canonicalize(dir).ok());
            checkouts.extend(real.map(|dir| (name.as_str(), dir)));
        }
        owner(&cwd, &checkouts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_checkout_owns_the_cwd() {
        let checkouts = [
            ("a", PathBuf::from("/src")),
            ("b", PathBuf::from("/src/deep/b")),
            ("c", PathBuf::from("/src/deep")),
        ];
        for (cwd, want) in [
            ("/src", Some("a")),
            ("/src/x", Some("a")),
            ("/src/deep/b/pkg", Some("b")),
            ("/src/deep/bb", Some("c")),
            ("/srcx", None),
        ] {
            assert_eq!(owner(Path::new(cwd), &checkouts), want, "{cwd}");
        }
    }

    #[test]
    fn one_unresolved_target_is_enough_to_deny() {
        let dirs = [PathBuf::from("/p/a/.factory")];
        let free = Some(PathBuf::from("/src/x"));
        let kept = Some(PathBuf::from("/p/a/.factory/journal.db"));
        for (targets, want) in [
            (vec![], Verdict::NoOpinion),
            (vec![free.clone()], Verdict::NoOpinion),
            (vec![free.clone(), kept], Verdict::Deny(guard::STATE_DIR)),
            (vec![free, None], Verdict::Deny(guard::UNRESOLVED)),
        ] {
            assert_eq!(judge(&targets, &dirs), want, "{targets:?}");
        }
    }

    /// 다른 도구의 입력은 모양이 달라도 기록을 막지 않는다.
    #[test]
    fn reads_only_known_fields() {
        for body in [
            r#"{"hook_event_name":"PostToolUse","tool_name":"mcp__x__y","tool_input":[1],"duration_ms":1.5,"new":{}}"#,
            r#"{"hook_event_name":"PostToolUse","tool_input":{"file_path":7}}"#,
            r#"{"hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{"file_path":7}}"#,
            r#"{"hook_event_name":"SessionEnd","session_id":null,"cwd":null}"#,
        ] {
            let call = parse(body.as_bytes()).map_err(|e| e.message);
            assert!(call.is_ok_and(|c| c.targets.is_empty()), "{body}");
        }
    }
}
