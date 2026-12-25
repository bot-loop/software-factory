//! 바깥 도구가 맞춰야 할 역할과 멈춤. Go `internal/core`의 인터페이스와 `context.Context`의 자리다.
//!
//! 바깥으로 나가는 글은 `Masked`로만 받는다. 가림을 빠뜨린 호출은 컴파일되지 않는다.
//! 이 모듈이 아는 바깥은 상한을 셀 시계뿐이다. 파일, 프로세스, 네트워크는 `io`가 안다.

use std::fmt;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use jiff::Timestamp;

use crate::core::{Feedback, Outcome, Status, Task};
use crate::judge::answer::AgentOutput;
use crate::judge::outgoing::Masked;

/// 멈춘 까닭이다. 신호면 실행을 열어 두고 다음에 이어 가고, 상한이면 실행을 닫는다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Signal,
    Deadline,
}

/// Go가 저널의 `detail`에 적는 글과 같다.
impl fmt::Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Stop::Signal => "context canceled",
            Stop::Deadline => "context deadline exceeded",
        })
    }
}

/// 신호와 시간 상한. 자식 프로세스 기다리기, 잠자기, HTTP 부르기가 모두 받는다.
/// 사본과 `within`으로 만든 것은 신호를 함께 본다.
#[derive(Clone, Default)]
pub struct Cancel {
    signal: Arc<Signal>,
    deadline: Option<Instant>,
}

#[derive(Default)]
struct Signal {
    on: Mutex<bool>,
    changed: Condvar,
}

impl Signal {
    /// 참으로만 바뀌는 값이라 쥔 스레드가 패닉했어도 그대로 읽는다.
    fn lock(&self) -> MutexGuard<'_, bool> {
        self.on.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Cancel {
    /// 상한이 없고 신호를 받지 않은 것.
    pub fn new() -> Cancel {
        Cancel::default()
    }

    /// 신호를 받았다고 알린다. 자고 있는 `sleep`이 바로 깬다.
    pub fn stop(&self) {
        *self.signal.lock() = true;
        self.signal.changed.notify_all();
    }

    /// 지금부터 `limit`까지로 줄인 것. 부모의 상한을 넘지 않는다.
    pub fn within(&self, limit: Duration) -> Cancel {
        let mine = Instant::now().checked_add(limit);
        Cancel {
            signal: Arc::clone(&self.signal),
            deadline: self.deadline.into_iter().chain(mine).min(),
        }
    }

    /// 상한까지 남은 시간이다. 상한이 없으면 `None`이다. 도중에 끊지 못하는 HTTP 요청의 상한을 줄일 때 쓴다.
    pub fn left(&self) -> Option<Duration> {
        let now = Instant::now();
        self.deadline.map(|at| at.saturating_duration_since(now))
    }

    /// 멈춰야 하면 그 까닭이다. 둘 다면 신호다.
    pub fn reason(&self) -> Option<Stop> {
        self.stopped(*self.signal.lock())
    }

    fn stopped(&self, signaled: bool) -> Option<Stop> {
        if signaled {
            return Some(Stop::Signal);
        }
        let over = self.deadline.is_some_and(|at| Instant::now() >= at);
        over.then_some(Stop::Deadline)
    }

    /// `d`만큼 잔다. 그 전에 멈춰야 하면 바로 돌아온다.
    pub fn sleep(&self, d: Duration) -> Result<(), Stop> {
        let wake = Instant::now().checked_add(d);
        let mut signaled = self.signal.lock();
        loop {
            if let Some(why) = self.stopped(*signaled) {
                return Err(why);
            }
            let now = Instant::now();
            if wake.is_some_and(|at| now >= at) {
                return Ok(());
            }
            let next = wake.into_iter().chain(self.deadline).min();
            let left = next.map_or(Duration::MAX, |at| at.saturating_duration_since(now));
            let woken = self.signal.changed.wait_timeout(signaled, left);
            signaled = woken.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// 일감, 결과물, 알림, 기억 창구의 실패. 글에 주소와 토큰을 넣지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleError {
    /// 2xx가 아닌 답. `at`은 어느 요청인지이고 `body`는 답의 앞부분이다
    Http {
        at: String,
        status: u16,
        body: String,
    },
    /// 연결 실패, 시간 초과
    Transport(String),
    /// 병합 경로로 가는 GET 아닌 요청이라 보내지 않음
    MergeRefused(String),
    Stopped(Stop),
    /// 파일처럼 이 컴퓨터 안에서 난 실패
    Local(String),
}

impl fmt::Display for RoleError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            RoleError::Http { at, status, body } => write!(f, "{at} HTTP {status}: {body}"),
            RoleError::MergeRefused(what) => write!(f, "병합 요청은 보내지 않습니다: {what}"),
            RoleError::Transport(why) | RoleError::Local(why) => f.write_str(why),
            RoleError::Stopped(why) => why.fmt(f),
        }
    }
}

impl std::error::Error for RoleError {}

/// `Tracker::create`의 답. 제목이 같은 끝나지 않은 일감이 있으면 `created`가 거짓이고 그 ID다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    pub id: String,
    pub created: bool,
}

/// 일감 창구 (Jira, GitHub Issues, 로컬 md).
pub trait Tracker: Send + Sync {
    fn list_ready(&self, cx: &Cancel) -> Result<Vec<Task>, RoleError>;
    /// 검토 요청이 올라가 사람을 기다리는 일감이다.
    fn list_review(&self, cx: &Cancel) -> Result<Vec<Task>, RoleError>;
    fn get(&self, cx: &Cancel, id: &str) -> Result<Task, RoleError>;
    /// draft 일감을 만든다. 끝나지 않은 일감 중 제목이 같은 것이 있으면 만들지 않는다.
    fn create(&self, cx: &Cancel, title: &Masked, body: &Masked) -> Result<Created, RoleError>;
    fn set_status(&self, cx: &Cancel, id: &str, s: Status) -> Result<(), RoleError>;
    fn comment(&self, cx: &Cancel, id: &str, body: &Masked) -> Result<(), RoleError>;
}

/// 올린 브랜치를 검토 요청으로 여는 데 필요한 값이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeRequest {
    pub task_id: String,
    pub branch: String,
    pub base: String,
    pub title: Masked,
    pub body: Masked,
    pub milestone: String,
}

/// 결과물 창구 (GitHub PR, 로컬 기록).
/// 선택 역할은 할 수 있는 어댑터만 `Some`을 돌려준다. 로컬 기록처럼 알 수 없는 창구는 `None`이다.
pub trait Publisher: Send + Sync {
    /// 검토 요청의 주소를 돌려준다.
    fn open(&self, cx: &Cancel, cr: &ChangeRequest) -> Result<String, RoleError>;
    /// 그 브랜치의 검토 요청에 `since` 뒤로 사람이 수정을 요청했으면 그 지적이다. 없으면 비어 있다.
    fn changes_requested(
        &self,
        cx: &Cancel,
        task: &str,
        branch: &str,
        since: Timestamp,
    ) -> Result<Vec<Feedback>, RoleError>;

    fn settler(&self) -> Option<&dyn Settler> {
        None
    }
    fn checks(&self) -> Option<&dyn CheckReader> {
        None
    }
    fn conflicts(&self) -> Option<&dyn ConflictChecker> {
        None
    }
    fn reverts(&self) -> Option<&dyn RevertWatcher> {
        None
    }
    fn reviews(&self) -> Option<&dyn ReviewReader> {
        None
    }
}

/// 검토 요청의 결말.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewEnd {
    Merged,
    /// 병합 없이 닫힘
    Closed,
}

impl ReviewEnd {
    /// 저널에 적는 글자다.
    pub fn as_str(self) -> &'static str {
        match self {
            ReviewEnd::Merged => "merged",
            ReviewEnd::Closed => "closed",
        }
    }
}

/// 끝난 검토 요청. `head`는 병합 시점 브랜치 머리의 커밋이고 모르면 빈 값이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settled {
    pub end: ReviewEnd,
    pub head: String,
}

/// 검토 요청이 어떻게 끝났는지 안다.
pub trait Settler: Send + Sync {
    /// 그 브랜치의 가장 최근 검토 요청의 결말이다. 열려 있거나 검토 요청이 없으면 `None`이다.
    fn settled(&self, cx: &Cancel, branch: &str) -> Result<Option<Settled>, RoleError>;
}

/// 열린 검토 요청의 머리 커밋과 거기서 실패한 check다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedChecks {
    pub head: String,
    /// 끝나지 않은 check가 하나라도 있으면 비어 있다
    pub failed: Vec<Feedback>,
}

/// 검토 요청 브랜치의 CI 결과를 읽는다.
pub trait CheckReader: Send + Sync {
    /// 열린 검토 요청이 없으면 `None`이다.
    fn failed_checks(&self, cx: &Cancel, branch: &str) -> Result<Option<FailedChecks>, RoleError>;
}

/// 검토 요청이 base와 충돌하는지 안다.
pub trait ConflictChecker: Send + Sync {
    /// 그 브랜치의 열린 검토 요청이 base와 충돌하면 그 머리 커밋이다.
    /// 충돌하지 않거나, 열린 검토 요청이 없거나, 아직 계산되지 않았으면 `None`이다.
    fn conflicted(&self, cx: &Cancel, branch: &str) -> Result<Option<String>, RoleError>;
}

/// 병합 커밋과 병합한 때다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeCommit {
    pub sha: String,
    pub merged_at: Timestamp,
}

/// 병합된 검토 요청이 base에서 되돌려졌는지 안다.
pub trait RevertWatcher: Send + Sync {
    /// 그 브랜치의 가장 최근 검토 요청이 병합됐으면 그 병합 커밋이다.
    fn merge_commit(&self, cx: &Cancel, branch: &str) -> Result<Option<MergeCommit>, RoleError>;
    /// `since` 뒤로 `base`에 `merge_sha`를 되돌린 커밋이 있는지다.
    fn reverted(
        &self,
        cx: &Cancel,
        base: &str,
        merge_sha: &str,
        since: Timestamp,
    ) -> Result<bool, RoleError>;
}

/// 사람이 본 검토 요청 하나다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewedChange {
    pub number: i64,
    pub url: String,
    /// 열려 있으면 `None`
    pub end: Option<ReviewEnd>,
    /// 리뷰의 글, 그 뒤에 줄 코멘트. 각각 오래된 것부터
    pub feedback: Vec<Feedback>,
}

/// 끝난 검토 요청에서도 사람의 지적을 읽는다.
pub trait ReviewReader: Send + Sync {
    /// 그 브랜치의 가장 최근 검토 요청과 사람의 수정 요청이다. 검토 요청이 없으면 `None`이다.
    fn reviewed(&self, cx: &Cancel, branch: &str) -> Result<Option<ReviewedChange>, RoleError>;
}

/// 알림 창구 (Slack, Discord, 로컬 로그).
pub trait Notifier: Send + Sync {
    fn notify(&self, cx: &Cancel, msg: &Masked) -> Result<(), RoleError>;
}

/// 에이전트의 답. 명령의 출력에서 읽은 글, 비용, 턴 수, 모델이다.
pub type AgentAnswer = AgentOutput;

/// 에이전트를 부르지 못했거나 실패로 끝났다. 실패한 실행에도 든 비용이 있어 그때까지의 답을 함께 준다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentError {
    /// 사용량 한도. 일감의 문제가 아니다. `line`은 한도 패턴에 맞은 출력 줄이다
    UsageLimit {
        line: String,
        answer: AgentAnswer,
    },
    /// 사람이 명령 줄에 건 자기 상한(비용, 턴 수)
    Budget {
        subtype: String,
        answer: AgentAnswer,
    },
    Stopped {
        why: Stop,
        answer: AgentAnswer,
    },
    Failed {
        message: String,
        answer: AgentAnswer,
    },
}

impl AgentError {
    pub fn answer(&self) -> &AgentAnswer {
        match self {
            AgentError::UsageLimit { answer, .. }
            | AgentError::Budget { answer, .. }
            | AgentError::Stopped { answer, .. }
            | AgentError::Failed { answer, .. } => answer,
        }
    }
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            AgentError::UsageLimit { line, .. } => write!(f, "사용량 한도: {line}"),
            AgentError::Budget { subtype, .. } => write!(f, "에이전트 상한: {subtype}"),
            AgentError::Stopped { why, .. } => why.fmt(f),
            AgentError::Failed { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for AgentError {}

/// 작업 폴더에서 지시를 수행하고 답을 돌려준다. 구현과 리뷰가 같은 역할을 쓴다.
pub trait Agent: Send + Sync {
    fn run(&self, cx: &Cancel, dir: &Path, prompt: &str) -> Result<AgentAnswer, AgentError>;
}

/// 일감에 맞는 문맥이다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub memo: String,
    /// 문맥에 넣은 것의 이름
    pub used: Vec<String>,
    /// 맞는 것인데 크기 상한 때문에 넣지 못한 것의 이름
    pub dropped: Vec<String>,
}

/// 실행 한 번의 결과다. 기억에 원본으로 쌓인다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRecord {
    pub task_id: String,
    pub title: Masked,
    pub outcome: Outcome,
    pub attempts: u32,
    pub notes: Vec<Masked>,
    pub url: String,
    pub at: Timestamp,
}

/// 기억: 일감에 맞는 문맥을 주고, 실행 결과를 받아 쌓는다.
pub trait Memory: Send + Sync {
    fn context(&self, t: &Task) -> Result<Context, RoleError>;
    fn record(&self, r: &RunRecord) -> Result<(), RoleError>;
}

/// 명령의 단계다. 단계마다 네트워크와 넘기는 환경변수가 다르다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// 의존성 받기. 네트워크 열림, 비밀값 없음
    Setup,
    /// 에이전트. 네트워크는 설정대로, 정해 둔 환경변수만
    Agent,
    /// 검증. 네트워크 닫힘, 비밀값 없음
    Verify,
}

/// 끝까지 돈 명령. 0이 아닌 종료 코드도 여기다. 신호로 죽었으면 `code`가 -1이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub output: String,
    pub code: i32,
}

/// 명령을 끝까지 돌리지 못했다. 명령이 실패로 끝난 것(`Ran::code`)과 다르다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunnerError {
    /// 신호나 상한으로 끝냄. `leftover`는 치우지 못한 컨테이너와 네트워크이고 없으면 빈 값이다
    Stopped {
        why: Stop,
        output: String,
        leftover: String,
    },
    /// 컨테이너를 띄우지 못함
    Docker { message: String, output: String },
    /// 명령이 비었거나 프로그램을 띄우지 못함
    Failed { message: String, output: String },
}

impl RunnerError {
    /// 멈추기 전까지 나온 출력이다.
    pub fn output(&self) -> &str {
        match self {
            RunnerError::Stopped { output, .. }
            | RunnerError::Docker { output, .. }
            | RunnerError::Failed { output, .. } => output,
        }
    }
}

impl fmt::Display for RunnerError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            RunnerError::Stopped { why, leftover, .. } if leftover.is_empty() => why.fmt(f),
            RunnerError::Stopped { why, leftover, .. } => write!(f, "{why}; {leftover}"),
            RunnerError::Docker { message, .. } | RunnerError::Failed { message, .. } => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for RunnerError {}

/// 준비, 에이전트, 검증 명령을 정해진 곳에서 돌린다.
pub trait Runner: Send + Sync {
    /// 글은 표준 출력과 표준 오류를 나온 순서대로 합친 것이다.
    fn run(
        &self,
        cx: &Cancel,
        dir: &Path,
        phase: Phase,
        argv: &[String],
        stdin: &str,
    ) -> Result<Ran, RunnerError>;
}
