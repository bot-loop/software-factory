//! 일감 하나를 접수부터 검토 요청까지 처리하는 흐름. Go `internal/pipeline`.
//!
//! 바깥 도구는 `roles`로만 부르고 파일과 프로세스를 직접 열지 않는다.
//! 저널과 진행 로그에 글을 적는 자리는 `recorder` 하나이고, 나머지 자리는 `Masked`만 받는다.

mod poll;
mod publish;
mod recorder;
mod resume;
mod rework;
mod run;
mod scout;
mod settle;

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use jiff::Zoned;

pub use poll::{poll, Results};
pub use recorder::{Log, Recorder, Sink, Spent, Step};
pub use run::run;
pub use scout::{scout, CheckEnd, CheckResult};
pub use settle::clean;

use crate::core::{Cause, Outcome, Task};
use crate::io::host::{self, Clock, FreeBytes};
use crate::io::state::{BaselineFile, PromptDir, StateFile};
use crate::io::workspace::RepoRef;
use crate::judge::outgoing::{Masked, Masker, Secrets};
use crate::judge::prompt::RejectedKey;
use crate::roles::{Agent, Cancel, Memory, Notifier, Publisher, RunRecord, Runner, Stop, Tracker};

/// 시간 상한을 넘긴 실행을 닫기 전에 도는 검증의 상한이다.
pub const TIMEOUT_VERIFY: Duration = Duration::from_secs(10 * 60);

/// 흐름이 쓰는 바깥 역할과 설정이다.
pub struct Deps {
    pub tracker: Box<dyn Tracker>,
    pub publisher: Box<dyn Publisher>,
    pub notifier: Box<dyn Notifier>,
    /// 없으면 문맥 없이 돈다
    pub memory: Option<Box<dyn Memory>>,
    pub agent: Arc<dyn Agent>,
    /// 없으면 리뷰 단계를 건너뛴다
    pub reviewer: Option<Arc<dyn Agent>>,
    /// 첫 리뷰어가 승인한 시도를 완료 조건 밖의 결함만 보는 지시로 한 번 더 리뷰한다
    pub second_reviewer: Option<Arc<dyn Agent>>,
    /// 이 시각 전에는 두 번째 리뷰의 보안 지적을 기록만 하고 막지 않는다.
    /// 처음 켠 저장소에서 지적이 맞는지 사람이 먼저 보는 기간이다
    pub observe_until: Option<Zoned>,
    /// 구현 전에 별도 세션이 일감과 코드를 대조해 빈칸을 질문으로 남긴다
    pub spec_checker: Option<Arc<dyn Agent>>,
    /// 리뷰가 반려한 지적마다 근본 원인 지문을 짓는다. 리뷰 지시에는 지문을 적게 하지 않는다.
    /// 리뷰어에게 함께 적게 했더니 시도마다 새 결함을 찾아 일감을 막는 쪽으로 기울었다
    pub keyer: Option<Arc<dyn Agent>>,
    /// 준비와 검증 명령을 돌릴 곳
    pub runner: Arc<dyn Runner>,
    pub recorder: Recorder,
    pub log: Log,
    pub reported: StateFile,
    /// 있으면 에이전트 단계마다 지시 글을 남긴다
    pub prompts: Option<PromptDir>,
    pub now: Clock,

    /// 바뀐 내용에 들어 있으면 멈춘다. `masker`가 같은 값으로 나가는 글을 가린다
    pub secrets: Secrets,
    pub masker: Arc<Masker>,

    pub repo: RepoRef,
    pub work_root: PathBuf,
    /// 비어 있지 않으면 여기 있는 사람이 쓴 일감만 받는다
    pub allowed_authors: Vec<String>,
    pub max_attempts: i64,
    /// 구현 한 번의 시간 상한
    pub max_duration: Duration,
    pub timeout_verify: Duration,
    /// 실행 하나의 에이전트 비용 상한(미국 달러 × 1,000,000). 닿으면 다음 시도를 하지 않는다. 0이면 없음
    pub max_cost_micros: i64,
    /// 처음 올릴 때 「자동 병합했다면」 판정을 저널에 적는다. 병합은 하지 않는다
    pub shadow_merge: bool,
    /// 구현 에이전트가 완료 조건만으로 정할 수 없는 선택을 질문으로 남기고 멈출 수 있다
    pub ask_questions: bool,
    /// 리뷰어에게 완료 조건 항목마다 충족 여부를 받는다
    pub review_criteria: bool,
    /// 두 리뷰 지시에 자료로 넣을, 사람이 기각한 지문. 비었으면 지시가 그대로다
    pub rejected: Vec<RejectedKey>,
    /// 재생의 대조군. 구현 지시를 줄이고 문맥을 읽지 않는다
    pub control: bool,
    /// 이 바이너리의 버전. 실행마다 저널에 적는다
    pub factory_version: String,
    /// 있으면 실행마다 이 에이전트 프로그램의 버전을 저널에 적는다
    pub agent_program: Option<String>,
    /// `poll`과 `scout`에만 쓰는 것
    pub cycle: Cycle,
}

/// 주기 실행의 상한과 켜고 끄는 것이다. 수가 0이면 그 기능을 쓰지 않는다.
#[derive(Clone, Debug)]
pub struct Cycle {
    /// 검토를 기다리는 일감이 이만큼이면 새 일감을 시작하지 않는다
    pub max_in_review: i64,
    /// 오늘(지금 시간대의 0시부터) 시작한 실행이 이만큼이면 새 일감과 재작업을 시작하지 않는다
    pub max_runs_per_day: i64,
    /// 일감 하나에서 실패한 check로 여는 재작업의 상한
    pub max_ci_reworks: i64,
    /// 이만큼 검토를 기다린 일감을 알린다
    pub review_reminder_days: i64,
    pub notify_conflicts: bool,
    /// 병합을 확인한 뒤 이 날수 동안 되돌렸는지 본다
    pub revert_watch_days: i64,
    /// 이 날수 안에 병합한 것을 점검 일감에 늘어놓는다
    pub scout_merged_days: i64,
    /// 남은 디스크가 이보다 적으면 새 일감과 재작업을 시작하지 않는다
    pub min_free_bytes: u64,
    pub free_bytes: FreeBytes,
    /// 디스크를 재는 곳
    pub state_dir: PathBuf,
    /// 점검마다 지난 결과를 두는 파일
    pub baseline: BaselineFile,
}

impl Cycle {
    /// 상한을 모두 끈 것이다.
    pub fn off(state_dir: PathBuf) -> Cycle {
        Cycle {
            max_in_review: 0,
            max_runs_per_day: 0,
            max_ci_reworks: 0,
            review_reminder_days: 0,
            notify_conflicts: false,
            revert_watch_days: 0,
            scout_merged_days: 0,
            min_free_bytes: 0,
            free_bytes: host::free_bytes,
            baseline: BaselineFile {
                path: state_dir.join("checks-baseline.json"),
            },
            state_dir,
        }
    }
}

/// 실행 한 번의 결과다. 글은 모두 가린 것이다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunResult {
    /// 끝나지 않아 다음에 이어 가는 실행이면 없다
    pub outcome: Option<Outcome>,
    pub attempts: i64,
    pub url: Masked,
    pub detail: Masked,
}

/// 결과를 냈어도 사람이 봐야 하는 오류가 있거나, 결과를 내지 못했다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunError {
    pub result: RunResult,
    pub message: Masked,
    /// 에이전트의 사용량 한도로 멈췄는지. 그 뒤로는 에이전트를 부르지 않는다
    pub limited: bool,
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(self.message.as_str())
    }
}

impl std::error::Error for RunError {}

const HEAD_SKIPPED: &str = "작업하지 않음";
const HEAD_WAITING: &str = "대기";
const HEAD_ESCALATED: &str = "사람 확인 필요";
const HEAD_BLOCKED: &str = "요구사항 확인 필요";
const HEAD_QUESTION: &str = "질문";
const HEAD_FAILED: &str = "실패";
const HEAD_NO_CHANGE: &str = "변경 없음";

/// 알림에 싣는 사유의 끝. 바이트
const NOTICE_TAIL: usize = 1000;
/// 실행 기록 메모 하나의 글자 수 상한이다.
const NOTE_MAX: usize = 2000;

fn journal(e: ::journal::JournalError) -> String {
    format!("저널: {e}")
}

/// 흐름을 멈추는 결과다.
struct Halt {
    outcome: Outcome,
    /// 접수하지 않은 일감이면 없다
    cause: Option<Cause>,
    headline: &'static str,
    detail: String,
}

impl Deps {
    fn mask(&self, text: &str) -> Masked {
        self.masker.text(text)
    }

    fn error(&self, attempts: i64, message: &str) -> RunError {
        let result = RunResult {
            attempts,
            ..RunResult::default()
        };
        let message = self.mask(message);
        RunError {
            result,
            message,
            limited: false,
        }
    }

    /// 신호로 멈췄다. 실행을 닫지 않아 다음에 이어 간다.
    fn interrupted(&self, attempts: i64, why: &dyn fmt::Display) -> RunError {
        self.error(attempts, &format!("멈춤 (다음 실행에서 이어 감): {why}"))
    }

    fn signaled(cx: &Cancel) -> bool {
        cx.reason() == Some(Stop::Signal)
    }

    /// 흐름을 멈추는 결과를 일감, 알림, 기억, 저널에 남긴다. 알림과 기억이 실패해도 결과는 그대로다.
    /// 접수하지 않은 일감(`run`이 없음)은 볼 때마다 다시 걸리므로 같은 사유를 한 번만 알린다.
    /// `notes`는 사유 다음에 실행 기록에만 남길 메모다.
    fn halt(
        &self,
        cx: &Cancel,
        task: &Task,
        run: Option<i64>,
        attempts: i64,
        halt: &Halt,
        notes: &[Masked],
    ) -> RunResult {
        let Halt {
            outcome, headline, ..
        } = *halt;
        let id = &task.id;
        let detail = self.mask(&halt.detail);
        let result = RunResult {
            outcome: Some(outcome),
            attempts,
            url: Masked::default(),
            detail: detail.clone(),
        };
        let said = self.mask(&format!("{headline}: {}", detail.as_str()));
        match run {
            None if !self.first_time(id, &said) => return result,
            None => {}
            Some(run) => {
                let url = Masked::default();
                let ended =
                    (self.recorder).finish(run, outcome, halt.cause, attempts, &url, &detail);
                if let Err(e) = ended {
                    self.log.line(&format!("{id} 저널 닫기 실패: {e}"));
                }
            }
        }
        let comment = self.mask(&format!("{headline}\n\n{}", detail.as_str()));
        if let Err(e) = self.tracker.comment(cx, id, &comment) {
            self.log.line(&format!("{id} 코멘트 실패: {e}"));
        }
        if outcome != Outcome::Waiting {
            let tail = self.masker.tail(detail.as_str(), NOTICE_TAIL);
            let title = &task.title;
            self.notify(cx, &format!("[{headline}] {id} {title}\n{}", tail.as_str()));
        }
        let notes: Vec<Masked> = [detail].into_iter().chain(notes.iter().cloned()).collect();
        self.record(task, outcome, attempts, &Masked::default(), notes);
        result
    }

    /// 처음 알리는 사유인지 본다. 기록하지 못하면 알리지 않는다. 알리면 볼 때마다 되풀이된다.
    fn first_time(&self, key: &str, reason: &Masked) -> bool {
        let first = self.reported.first_time(key, reason.as_str());
        first.unwrap_or_else(|e| {
            self.log.line(&format!("{key} 알림 기록 실패: {e}"));
            false
        })
    }

    fn notify(&self, cx: &Cancel, message: &str) {
        if let Err(e) = self.notifier.notify(cx, &self.mask(message)) {
            self.log.line(&format!("알림 실패: {e}"));
        }
    }

    /// 실행 기록에 남길 메모 하나다. 머리 줄 아래에 글의 줄을 두 칸 들여 쓰고 빈 줄은 뺀다.
    /// 기록 파일은 빈 줄로 메모를, `### `로 실행을 나누므로 리뷰어가 쓴 글이 그 경계를 만들지 못하게 한다.
    /// 줄로 나누기 전에 가린다. 들여 쓴 여러 줄 값은 뒤의 가림이 찾을 수 없다.
    fn note(&self, head: &str, text: &str) -> Masked {
        let mut note = head.to_string();
        for line in self.mask(text).as_str().split('\n') {
            if !line.trim().is_empty() {
                note.push_str("\n  ");
                note.push_str(line.trim_end_matches([' ', '\t', '\r']));
            }
        }
        self.masker.clip(&note, NOTE_MAX)
    }

    fn record(
        &self,
        task: &Task,
        outcome: Outcome,
        attempts: i64,
        url: &Masked,
        notes: Vec<Masked>,
    ) {
        let Some(memory) = &self.memory else {
            return;
        };
        let record = RunRecord {
            task_id: task.id.clone(),
            title: self.mask(&task.title),
            outcome,
            attempts: u32::try_from(attempts).unwrap_or(0),
            notes,
            url: url.as_str().to_string(),
            at: (self.now)().timestamp(),
        };
        if let Err(e) = memory.record(&record) {
            self.log.line(&format!("{} 기억 기록 실패: {e}", task.id));
        }
    }

    /// 단계 하나를 적는다. 판정에 쓰지 않는 기록이라 적지 못하면 로그로 알리고 계속한다.
    fn step(
        &self,
        run: i64,
        attempt: i64,
        name: &'static str,
        started: &Zoned,
        ok: bool,
        detail: &str,
    ) {
        let step = Step {
            attempt,
            name,
            ok,
            detail: &self.mask(detail),
            started,
            spent: Spent::default(),
        };
        self.keep(run, step);
    }

    fn keep(&self, run: i64, step: Step) {
        let name = step.name;
        if let Err(e) = self.recorder.step(run, step) {
            self.log
                .line(&format!("저널에 {name} 단계를 적지 못함: {e}"));
        }
    }
}
