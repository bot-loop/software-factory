//! 접수, 구현 시도, 검증, 리뷰. 올릴 변경이 나오면 `publish`가 잇는다.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gocompat::gofmt::{duration, quote};
use jiff::Zoned;
use journal::step;
use sha2::{Digest, Sha256};

use super::recorder::{Spent, Step};
use super::{
    Deps, Halt, RunError, RunResult, HEAD_BLOCKED, HEAD_ESCALATED, HEAD_FAILED, HEAD_NO_CHANGE,
    HEAD_QUESTION, HEAD_SKIPPED, HEAD_WAITING, NOTE_MAX,
};
use crate::core::{Cause, Outcome, Status, Task};
use crate::io::runner::home_dir;
use crate::io::workspace::{
    remove_all, required_sections, Collected, Ran3, Refreshed, Workspace, WorkspaceError,
};
use crate::judge::answer::{
    blocked_reason, deletes, doc_mismatches, keyed_issues, parse_keys, parse_review_criteria,
    parse_spec_check, questions, AgentOutput, Verdict, SUBTYPE_MAX_BUDGET,
};
use crate::judge::diff::{
    count_test_changes, dependency_note, leaked_secrets, size, test_files, TestChange,
};
use crate::judge::outgoing::{context_note, Masked};
use crate::judge::paths::{inside, outside, Rules, CONFIG_PATH};
use crate::judge::plan::{judge_shadow, ShadowInput, ShadowVerdict};
use crate::judge::prompt::{self, Implement, ReviewInput, SECURITY_MARK};
use crate::judge::spec::{
    allowed_path_problem, allowed_paths, allows_test_deletion, criteria, spec_problem, visible,
};
use crate::roles::{Agent, AgentError, Cancel, Context, Phase, Stop};

/// 사람과 지시에 보이는 명령 출력의 끝. 바이트
const OUTPUT_TAIL: usize = 4000;
/// 점검이 만든 일감의 제목 머리.
pub(super) const CHECK_TITLE: &str = "[점검] ";
/// 같은 일감을 명세 검사의 질문으로 멈추는 횟수의 상한이다. 닿으면 세션을 부르지 않는다.
const SPEC_CHECK_MAX_BLOCKS: i64 = 2;
/// 질문으로 멈출 때의 안내다. 앞에 묻는 쪽, 뒤에 질문 목록이 붙는다.
const QUESTION_GUIDE: &str =
    "답이 필요한 질문을 남겼습니다. 일감 글에 답을 적고 ready로 되돌려 주세요.\n- ";
/// 지문 짓기 지시에 넣는 지난 지문의 최대 수다. 많으면 맞지 않는 지문을 억지로 고른다.
const KNOWN_KEYS_MAX: usize = 30;
/// 사용량 한도 알림을 하루 한 번만 보내려고 일감 ID 자리에 두는 열쇠다.
const USAGE_LIMIT_KEY: &str = "사용량 한도";
/// 문서 불일치 메모의 머리. 문맥이 이 머리로 시작하는 메모를 뺀다(`io::localmd`).
pub(super) const NOTE_MISMATCH: &str = "문서 불일치 보고:";
/// 재작업이 반영한 요청 메모의 머리. 문맥에서 뺀다.
const NOTE_HUMAN: &str = "사람의 수정 요청:";

const VERSION_TIMEOUT: Duration = Duration::from_secs(30);
/// 저널에 적는 에이전트 버전 글의 상한. 바이트
const VERSION_MAX: usize = 200;

/// 준비된 일감 하나를 처리한다.
pub fn run(cx: &Cancel, d: &Deps, id: &str) -> Result<RunResult, RunError> {
    let task = (d.tracker.get(cx, id)).map_err(|e| d.error(0, &e.to_string()))?;
    if task.status != Status::Ready {
        let status = task.status.as_str();
        let why = format!("일감 {}의 상태가 {status}입니다 (ready만 시작)", task.id);
        return Err(d.error(0, &why));
    }
    let task = visible(&task);
    let refuse = |outcome, headline, detail| {
        let halt = Halt {
            outcome,
            cause: None,
            headline,
            detail,
        };
        Ok(d.halt(cx, &task, None, 0, &halt, &[]))
    };
    if !d.allowed_authors.is_empty() && !d.allowed_authors.contains(&task.author) {
        let detail = format!("작성자 {}가 허용 목록에 없습니다.", quote(&task.author));
        return refuse(Outcome::Skipped, HEAD_SKIPPED, detail);
    }
    // 명세 검사를 켜면 여기서 거르지 않고 실행을 연 뒤 같은 문제를 질문으로 남긴다
    if d.spec_checker.is_none() {
        if let Some(problem) = spec_problem(&task.body, &d.required_sections(cx, &task)) {
            return refuse(Outcome::Skipped, HEAD_SKIPPED, problem);
        }
    }
    let waiting = d.unfinished_blockers(cx, &task)?;
    if !waiting.is_empty() {
        let detail = format!("선행 일감이 끝나지 않았습니다: {}", waiting.join(", "));
        return refuse(Outcome::Waiting, HEAD_WAITING, detail);
    }
    d.start(cx, &task, Begin::New)
}

/// 실행을 여는 까닭이다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Begin<'a> {
    /// 준비된 일감. `in_progress`로 바꾼다
    New,
    /// 올리기 전에 멈춘 실행을 처음부터 다시 한다. 일감은 이미 `in_progress`다
    Again,
    /// 이미 올린 브랜치에서 이어 고친다. 일감은 `review` 그대로다
    Rework {
        /// `format_feedback`이 만든 글
        human: &'a str,
        /// 실패한 check를 고치는 것이면 그 check가 돈 커밋. 사람의 요청이면 빈 값
        ci_sha: &'a str,
    },
}

impl<'a> Begin<'a> {
    fn human(self) -> Option<&'a str> {
        match self {
            Begin::Rework { human, .. } => Some(human),
            Begin::New | Begin::Again => None,
        }
    }
}

/// 구현이 끝까지 가지 못한 까닭이다.
enum Exit {
    /// 정해진 결과로 멈춘다
    Halt(Halt),
    Broken(Broken),
}

/// 오류로 끝났다. `cause`는 원인을 아는 자리만 채운다.
struct Broken {
    kind: BrokenKind,
    cause: Option<Cause>,
    message: String,
}

enum BrokenKind {
    /// 한도 패턴에 맞은 출력 줄
    UsageLimit(String),
    /// 사람이 명령 줄에 건 상한에 닿은 답의 `subtype`
    Budget(String),
    Other,
}

impl Exit {
    fn escalated(cause: Cause, detail: String) -> Exit {
        Exit::Halt(Halt {
            outcome: Outcome::Escalated,
            cause: Some(cause),
            headline: HEAD_ESCALATED,
            detail,
        })
    }

    fn blocked(detail: String) -> Exit {
        Exit::Halt(Halt {
            outcome: Outcome::Blocked,
            cause: Some(Cause::Blocked),
            headline: HEAD_BLOCKED,
            detail,
        })
    }

    fn question(who: &str, questions: &[String]) -> Exit {
        Exit::Halt(Halt {
            outcome: Outcome::Blocked,
            cause: Some(Cause::Question),
            headline: HEAD_QUESTION,
            detail: format!("{who} {QUESTION_GUIDE}{}", questions.join("\n- ")),
        })
    }

    fn broken(cause: Option<Cause>, message: String) -> Exit {
        Exit::Broken(Broken {
            kind: BrokenKind::Other,
            cause,
            message,
        })
    }

    fn agent(what: &str, e: &AgentError) -> Exit {
        let kind = match e {
            AgentError::UsageLimit { line, .. } => BrokenKind::UsageLimit(line.clone()),
            AgentError::Budget { subtype, .. } => BrokenKind::Budget(subtype.clone()),
            AgentError::Stopped { .. } | AgentError::Failed { .. } => BrokenKind::Other,
        };
        Exit::Broken(Broken {
            kind,
            cause: Some(Cause::AgentError),
            message: format!("{what}: {e}"),
        })
    }
}

impl From<WorkspaceError> for Exit {
    fn from(e: WorkspaceError) -> Exit {
        Exit::broken(None, e.to_string())
    }
}

/// 올릴 변경이다. 내용은 작업 폴더의 `clean`에 스테이징돼 있다.
pub(super) struct Change {
    /// 검토 요청 본문
    pub(super) body: String,
    pub(super) shadow: ShadowVerdict,
}

/// 시도 하나의 결과다.
enum Tried {
    Done(Change),
    Again(Retry),
}

/// 다시 시키는 까닭이다.
struct Retry {
    /// 시도를 다 쓰면 적을 원인
    cause: Cause,
    /// 사람에게 보일 글
    reason: String,
    /// 다음 지시에 넣을 글
    feedback: String,
}

impl Deps {
    /// 대상 레포 base의 설정이 정한 필수 절이다.
    /// 읽지 못하면 로그만 남기고 검사하지 않는다. 설정이 없거나 틀린 것은 작업 폴더를 만들 때 사람에게 넘긴다.
    fn required_sections(&self, cx: &Cancel, task: &Task) -> Vec<String> {
        let read = required_sections(cx, &self.repo, &self.work_root);
        read.unwrap_or_else(|e| {
            self.log.line(&format!(
                "{} 필수 절 검사를 건너뜀 (base의 {CONFIG_PATH}를 읽지 못함): {e}",
                task.id
            ));
            Vec::new()
        })
    }

    fn unfinished_blockers(&self, cx: &Cancel, task: &Task) -> Result<Vec<String>, RunError> {
        let mut waiting = Vec::new();
        for id in &task.blocked_by {
            let blocker = self.tracker.get(cx, id);
            let blocker =
                blocker.map_err(|e| self.error(0, &format!("선행 일감 {id} 조회: {e}")))?;
            if blocker.status != Status::Done {
                waiting.push(id.clone());
            }
        }
        Ok(waiting)
    }

    /// 일감의 실행을 열고 끝까지 간다. 저널을 먼저 열어서, 그 사이에 죽어도 일감이 기록 없이 `in_progress`에 남지 않는다.
    /// 신호를 받으면 실행을 닫지 않고 둔다.
    pub(super) fn start(
        &self,
        cx: &Cancel,
        task: &Task,
        begin: Begin,
    ) -> Result<RunResult, RunError> {
        let id = &task.id;
        let run = (self.recorder).start(id, &self.mask(&task.title), task.bug);
        let run = run.map_err(|e| self.error(0, &format!("저널: {e}")))?;
        if let Begin::Rework { ci_sha, .. } = begin {
            if !ci_sha.is_empty() {
                if let Err(e) = self.recorder.ci_rework(run, ci_sha) {
                    self.log
                        .line(&format!("{id} 저널에 CI 재작업을 적지 못함: {e}"));
                }
            }
        }
        let accepted = match begin {
            Begin::New => self.tracker.set_status(cx, id, Status::InProgress),
            Begin::Again | Begin::Rework { .. } => Ok(()),
        };
        if let Err(e) = accepted {
            let why = self.mask(&e.to_string());
            let (failed, cause) = (Outcome::Failed, Some(Cause::Error));
            let ended = (self.recorder).finish(run, failed, cause, 0, &Masked::default(), &why);
            if let Err(e) = ended {
                self.log.line(&format!("{id} 저널 닫기 실패: {e}"));
            }
            return Err(self.error(0, why.as_str()));
        }
        self.step(run, 0, step::ACCEPT, &(self.now)(), true, "");

        let limited = cx.within(self.max_duration);
        let mut making = Making::new(self, &limited, task, run, begin.human());
        let ended = making.implement();
        let (attempts, notes) = (making.attempts, making.notes());
        // 멈춘 뒤에 나온 결과는 멈춤 때문일 수 있다(설정 읽기가 끊긴 것 등). 닫지 않고 다음 실행이 이어 가게 둔다
        if Deps::signaled(cx) {
            let why = match &ended {
                Err(Exit::Broken(b)) => b.message.clone(),
                _ => Stop::Signal.to_string(),
            };
            return Err(self.interrupted(attempts, &why));
        }
        let halted = |halt: &Halt| self.halt(cx, task, Some(run), attempts, halt, &notes);
        let broken = match ended {
            Ok(change) => {
                let ws = making.ready_workspace();
                let rework = begin.human().is_some();
                return self.publish(cx, task, run, attempts, ws, &change, rework, notes);
            }
            Err(Exit::Halt(halt)) => return Ok(halted(&halt)),
            Err(Exit::Broken(broken)) => broken,
        };
        let escalated = |cause, detail| {
            let Exit::Halt(halt) = Exit::escalated(cause, detail) else {
                unreachable!("escalated는 늘 Halt다")
            };
            Ok(halted(&halt))
        };
        match broken.kind {
            BrokenKind::UsageLimit(line) => {
                let requeue = begin.human().is_none();
                Err(self.usage_limited(cx, task, run, requeue, &line, &broken.message))
            }
            BrokenKind::Budget(subtype) => {
                let subtype = match subtype.as_str() {
                    "" => SUBTYPE_MAX_BUDGET,
                    subtype => subtype,
                };
                let detail = format!("에이전트가 자기 상한({subtype})에 닿아 멈췄습니다.");
                escalated(Cause::Budget, detail)
            }
            BrokenKind::Other if limited.reason() == Some(Stop::Deadline) => {
                let checked = making.verify_timed_out(cx);
                if Deps::signaled(cx) {
                    return Err(self.interrupted(attempts, &Stop::Signal));
                }
                let limit = i64::try_from(self.max_duration.as_nanos()).unwrap_or(i64::MAX);
                let limit = duration(limit);
                let detail = format!("시간 상한 {limit}을 넘겨 멈췄습니다.\n{checked}");
                escalated(Cause::Timeout, detail)
            }
            BrokenKind::Other => {
                let halt = Halt {
                    outcome: Outcome::Failed,
                    cause: broken.cause.or(Some(Cause::Error)),
                    headline: HEAD_FAILED,
                    detail: broken.message.clone(),
                };
                let result = halted(&halt);
                let message = self.mask(&broken.message);
                Err(RunError {
                    result,
                    message,
                    limited: false,
                })
            }
        }
    }

    /// 사용량 한도로 끝난 실행을 닫는다. 일감의 문제가 아니라서 시도 수를 세지 않고 `interrupted`로 닫고,
    /// `requeue`면 일감을 `ready`로 되돌려 사람이 손대지 않아도 다시 시작하게 한다.
    /// 재작업은 `review` 그대로 둔다. `interrupted` 실행은 수정 요청을 처리한 것으로 세지 않아 다음 `poll`이 다시 반영한다.
    /// 한도는 프로젝트 전체의 일이라 알림은 하루 한 번이다.
    fn usage_limited(
        &self,
        cx: &Cancel,
        task: &Task,
        run: i64,
        requeue: bool,
        line: &str,
        message: &str,
    ) -> RunError {
        let id = &task.id;
        let message = self.mask(message);
        let (outcome, cause) = (Outcome::Interrupted, Some(Cause::UsageLimit));
        let ended = (self.recorder).finish(run, outcome, cause, 0, &Masked::default(), &message);
        if let Err(e) = ended {
            self.log.line(&format!("{id} 저널 닫기 실패: {e}"));
        }
        if requeue {
            if let Err(e) = self.tracker.set_status(cx, id, Status::Ready) {
                self.log
                    .line(&format!("{id} 상태를 ready로 되돌리지 못함: {e}"));
            }
        }
        self.log.line(&format!("사용량 한도로 멈춤: {line}"));
        let today = (self.now)().strftime("%Y-%m-%d").to_string();
        if self.first_time(USAGE_LIMIT_KEY, &self.mask(&today)) {
            let title = &task.title;
            self.notify(cx, &format!("[{USAGE_LIMIT_KEY}] {id} {title}에서 멈췄습니다. 남은 일감은 다음 poll에 시작합니다.\n{line}"));
        }
        let result = RunResult {
            outcome: Some(outcome),
            detail: message.clone(),
            ..RunResult::default()
        };
        RunError {
            result,
            message,
            limited: true,
        }
    }

    /// 가린 출력의 끝이다.
    pub(super) fn tail(&self, output: &str) -> String {
        self.masker.tail(output, OUTPUT_TAIL).as_str().to_string()
    }

    /// 에이전트를 부른 단계를 그 답의 비용, 턴 수, 모델과 지시 글의 해시와 함께 적고, 정해 뒀으면 지시 글도 남긴다.
    fn agent_step(
        &self,
        run: i64,
        attempt: i64,
        call: &Call,
        answer: &AgentOutput,
        ok: bool,
        detail: &str,
    ) {
        let step = Step {
            attempt,
            name: call.name,
            ok,
            detail: &self.mask(detail),
            started: &call.started,
            spent: Spent {
                cost_micros: answer.cost_micros,
                turns: answer.turns,
                model: self.mask(&answer.model),
                prompt_sha: format!("{:x}", Sha256::digest(&call.prompt)),
            },
        };
        self.keep(run, step);
        if let Some(prompts) = &self.prompts {
            let text = self.mask(&call.prompt);
            if let Err(e) = prompts.save(run, attempt, call.name, &text) {
                let name = call.name;
                self.log
                    .line(&format!("{name} 단계의 지시 글을 남기지 못함: {e}"));
            }
        }
    }

    /// 답의 문서 불일치 줄을 이은 것이다. 없으면 빈 글이다.
    /// 여러 줄인 비밀값은 줄로 나누면 찾을 수 없어 나누기 전에 가리고, 숨은 글이 갈라놓은 비밀값은
    /// `doc_mismatches`가 숨은 글을 지운 뒤에 가린다.
    fn doc_mismatch(&self, answer: &str) -> Masked {
        let lines = doc_mismatches(self.mask(answer).as_str());
        self.masker.clip(&lines.join("\n"), NOTE_MAX)
    }

    /// 에이전트 프로그램에 `--version`만 붙여 검증 단계(네트워크와 비밀값 없음)로 돌린 출력의 첫 줄이다.
    fn agent_version(&self, cx: &Cancel, program: &str, dir: &Path) -> Result<String, String> {
        let cx = cx.within(VERSION_TIMEOUT);
        let argv = [program.to_string(), "--version".into()];
        let ran = self.runner.run(&cx, dir, Phase::Verify, &argv, "");
        let ran = ran.map_err(|e| e.to_string())?;
        if ran.code != 0 {
            return Err(format!("{program} --version이 {}로 끝났습니다", ran.code));
        }
        let line = ran.output.trim().lines().next().unwrap_or("").trim();
        if line.is_empty() {
            return Err(format!("{program} --version의 출력이 비었습니다"));
        }
        let whole = (0..=line.len().min(VERSION_MAX)).rev();
        let end = whole.into_iter().find(|i| line.is_char_boundary(*i));
        Ok(line[..end.unwrap_or(0)].to_string())
    }
}

/// 에이전트를 부른 것 하나다.
struct Call {
    name: &'static str,
    started: Zoned,
    prompt: String,
}

/// 리뷰 한 번이다. 첫 리뷰어와 두 번째 리뷰어가 같은 길로 돈다.
struct ReviewPass<'a> {
    name: &'static str,
    agent: &'a Arc<dyn Agent>,
    prompt: String,
    /// 항목별 판정을 받을 완료 조건 항목. 비면 판정만 읽는다
    criteria: Vec<String>,
}

/// 리뷰를 모두 지난 시도에서 본문과 판정에 쓰는 것이다.
#[derive(Default)]
struct Reviewed {
    second_approved: bool,
    /// 관찰 기간이라 막지 않은 두 번째 리뷰의 보안 지적. 올리는 변경을 본 리뷰의 것만 있다
    observed: Vec<Masked>,
}

/// 검증을 통과한 시도에서 리뷰와 본문에 쓰는 것이다.
struct Verified {
    /// 마지막 검증 출력의 끝
    output: String,
    /// 첫 실행에서 실패했다가 다시 돌려 통과한 검증 명령. 없으면 빈 글
    flaky: String,
    tests: TestChange,
    /// 리뷰 지시에 넣는 테스트 변경의 요약
    test_note: String,
    /// 바뀐 테스트를 고치기 전 코드에 얹어 본 결과. 보지 않았으면 빈 글
    base_note: &'static str,
}

/// 구현 한 번. 어느 결과로 끝나든 여기 모인 것을 실행 기록과 시간 초과 뒤의 검증이 읽는다.
struct Making<'a> {
    d: &'a Deps,
    /// 시간 상한이 걸린 것
    cx: &'a Cancel,
    task: &'a Task,
    run: i64,
    /// 재작업이 반영할 요청. 있으면 이미 올린 브랜치에서 잇고, 구현 전의 관문을 지나지 않는다
    human: Option<&'a str>,
    attempts: i64,
    ws: Option<Workspace<'a>>,
    /// 준비 명령까지 마쳤는지
    prepared: bool,
    /// 준비 명령이 다시 써서 올릴 내용에 들어간 파일. 에이전트가 바꾼 것이 아니라 범위와 파일 수에서 뺀다
    refreshed: Vec<String>,
    /// 리뷰가 고칠 점을 낸 시도마다 메모 하나
    reviews: Vec<Masked>,
    /// 구현 에이전트의 마지막 답에 있던 문서 불일치 줄
    mismatch: Masked,
    /// 지난 시도의 삭제 표시 가운데 지우지 않은 것. 다음 지시에 붙인다
    undeleted: String,
}

impl<'a> Making<'a> {
    fn new(
        d: &'a Deps,
        cx: &'a Cancel,
        task: &'a Task,
        run: i64,
        human: Option<&'a str>,
    ) -> Making<'a> {
        Making {
            d,
            cx,
            task,
            run,
            human,
            attempts: 0,
            ws: None,
            prepared: false,
            refreshed: Vec::new(),
            reviews: Vec::new(),
            mismatch: Masked::default(),
            undeleted: String::new(),
        }
    }

    /// 실행 기록에 남길 메모다.
    fn notes(&self) -> Vec<Masked> {
        let human = self.human.map(|text| self.d.note(NOTE_HUMAN, text));
        let mut notes: Vec<Masked> = human.into_iter().chain(self.reviews.clone()).collect();
        if !self.mismatch.as_str().is_empty() {
            notes.push(self.d.note(NOTE_MISMATCH, self.mismatch.as_str()));
        }
        notes
    }

    /// 대조 지시는 새 일감에만 쓴다.
    fn control(&self) -> bool {
        self.d.control && self.human.is_none()
    }

    fn log(&self, text: &str) {
        self.d.log.line(&format!("{} {text}", self.task.id));
    }

    /// `prepare` 뒤에만 부른다.
    fn ws(&self) -> &Workspace<'a> {
        self.ws.as_ref().expect("작업 폴더를 만들기 전이다")
    }

    fn ready_workspace(&self) -> &Workspace<'a> {
        self.ws()
    }

    fn step(&self, name: &'static str, started: &Zoned, ok: bool, detail: &str) {
        (self.d).step(self.run, self.attempts, name, started, ok, detail);
    }

    fn agent_step(&self, call: &Call, answer: &AgentOutput, ok: bool, detail: &str) {
        (self.d).agent_step(self.run, self.attempts, call, answer, ok, detail);
    }

    fn call(&self, name: &'static str, prompt: String) -> Call {
        let started = (self.d.now)();
        Call {
            name,
            started,
            prompt,
        }
    }

    fn implement(&mut self) -> Result<Change, Exit> {
        self.prepare()?;
        let context = self.context()?;
        let mut last: Option<Retry> = None;
        for attempt in 1..=self.d.max_attempts {
            self.check_cost()?;
            self.attempts = attempt;
            let feedback = last.as_ref().map_or("", |r| r.feedback.as_str());
            match self.attempt(&context, feedback)? {
                Tried::Done(change) => return Ok(change),
                Tried::Again(retry) => last = Some(retry),
            }
        }
        let max = self.d.max_attempts;
        self.attempts = max;
        let reason = last.as_ref().map_or("", |r| r.reason.as_str());
        let detail = format!("{max}번 구현했지만 통과하지 못했습니다.\n마지막 사유:\n{reason}");
        let cause = last.map_or(Cause::Error, |r| r.cause);
        Err(Exit::escalated(cause, detail))
    }

    /// 작업 폴더를 만들고 명세 검사, 준비 명령, 기준선 검증을 지난다.
    fn prepare(&mut self) -> Result<(), Exit> {
        let d = self.d;
        let runner = d.runner.as_ref();
        let id = &self.task.id;
        let ws = Workspace::prepare(
            self.cx,
            runner,
            &d.repo,
            &d.work_root,
            id,
            self.human.is_some(),
        );
        let mut ws = match ws {
            Err(WorkspaceError::Config(e)) => {
                return Err(Exit::escalated(Cause::Config, e.to_string()));
            }
            ws => ws?,
        };
        if let Err(e) = d.recorder.base_sha(self.run, &ws.base_sha) {
            d.log.line(&format!("저널에 base 커밋을 적지 못함: {e}"));
        }
        let version = d
            .agent_program
            .as_ref()
            .map_or(Ok(String::new()), |program| {
                d.agent_version(self.cx, program, &ws.scratch)
            });
        let version = version.unwrap_or_else(|e| {
            d.log.line(&format!("에이전트 버전을 읽지 못함: {e}"));
            String::new()
        });
        let wrote = (d.recorder).versions(self.run, &d.factory_version, &d.mask(&version));
        if let Err(e) = wrote {
            d.log.line(&format!("저널에 버전을 적지 못함: {e}"));
        }
        // 빈 명세에 준비와 기준선 검증 시간을 쓰지 않게 준비 전에 본다
        if let Some(checker) = d.spec_checker.as_ref().filter(|_| self.human.is_none()) {
            self.spec_check(checker, &ws)?;
        }
        // 새 일감은 앞의 관문들이 먼저 거른다. 재작업과 처음부터 다시 하는 실행은 그 관문을 지나지 않아 여기서 멈춘다
        if let Some(detail) = allowed_path_problem(&self.task.body) {
            return Err(Exit::blocked(detail));
        }

        let started = (d.now)();
        let ran = ws.run_setup(self.cx)?;
        if !ws.config.setup.is_empty() {
            self.step(step::SETUP, &started, ran.ok, &ran.failed);
        }
        if !ran.ok {
            let (failed, out) = (&ran.failed, d.tail(&ran.output));
            let detail = format!("준비 명령 `{failed}`이 실패했습니다.\n```\n{out}\n```");
            return Err(Exit::escalated(Cause::Setup, detail));
        }
        let baseline = ws.config.verify_baseline;
        self.ws = Some(ws);
        self.prepared = true;
        // 점검 일감은 base 실패가 전제다
        if baseline && self.human.is_none() && !self.task.title.starts_with(CHECK_TITLE) {
            self.baseline()?;
        }
        Ok(())
    }

    fn baseline(&self) -> Result<(), Exit> {
        let (ran, _) = self.verify(step::BASELINE, |ws, cx| ws.run_verify_on_base(cx, &[]))?;
        if ran.ok {
            return Ok(());
        }
        let (failed, out) = (&ran.failed, self.d.tail(&ran.output));
        let detail = format!("base에서 검증 명령 `{failed}`이 이미 실패해 에이전트를 부르지 않았습니다.\n```\n{out}\n```");
        Err(Exit::escalated(Cause::BaseBroken, detail))
    }

    /// 검증을 돌리고, 레포가 정했으면 실패한 것을 한 번 더 돌린다.
    /// 다시 돌려 통과했으면 첫 실행에서 실패한 명령을 함께 돌려준다.
    fn verify(
        &self,
        name: &'static str,
        run: impl Fn(&Workspace, &Cancel) -> Result<Ran3, WorkspaceError>,
    ) -> Result<(Ran3, String), Exit> {
        let ws = self.ws();
        let started = (self.d.now)();
        let first = run(ws, self.cx)?;
        self.step(name, &started, first.ok, &first.failed);
        if first.ok || !ws.config.verify_rerun {
            return Ok((first, String::new()));
        }
        let started = (self.d.now)();
        let again = run(ws, self.cx)?;
        self.step(step::VERIFY_RERUN, &started, again.ok, &again.failed);
        let flaky = if again.ok {
            first.failed
        } else {
            String::new()
        };
        Ok((again, flaky))
    }

    /// 구현 전 관문이다. 멈춰야 하면 `Halt`다.
    /// 완료 조건 관문에 걸린 일감은 세션의 답이 무엇이든 그 문제를 첫 질문으로 멈춘다.
    /// 점검이 만든 일감과, 세션의 질문으로 이미 여러 번 멈춘 일감에는 세션을 부르지 않는다.
    fn spec_check(&self, checker: &Arc<dyn Agent>, ws: &Workspace) -> Result<(), Exit> {
        let d = self.d;
        let problem = spec_problem(&self.task.body, &ws.config.required_sections);
        let mut found: Vec<String> = problem.into_iter().collect();
        let stop = |found: &[String]| match found {
            [] => Ok(()),
            found => Err(Exit::question("명세 검사가", found)),
        };
        if self.task.title.starts_with(CHECK_TITLE) {
            return stop(&found);
        }
        let blocks = d.recorder.spec_blocks(&self.task.id);
        let blocks = blocks.map_err(|e| Exit::broken(None, format!("저널: {e}")))?;
        if blocks >= SPEC_CHECK_MAX_BLOCKS {
            self.log(&format!(
                "명세 검사의 질문으로 이미 {blocks}번 멈춰 검사하지 않음"
            ));
            return stop(&found);
        }
        let dir = ws.spec_tree(self.cx);
        let dir = dir.map_err(|e| Exit::broken(None, format!("명세 검사 폴더: {e}")))?;
        self.log("명세 검사");
        let call = self.call(step::SPEC_CHECK, prompt::spec_check(self.task));
        let answered = checker.run(self.cx, &dir, &call.prompt);
        for left in [dir.clone(), home_dir(&dir)] {
            if let Err(e) = remove_all(&left) {
                self.log(&format!("명세 검사 폴더를 지우지 못함: {e}"));
            }
        }
        let read = match &answered {
            Ok(answer) => parse_spec_check(&answer.text)
                .map_err(|e| Exit::broken(Some(Cause::AgentError), format!("명세 검사: {e}"))),
            Err(e) => Err(Exit::agent("명세 검사", e)),
        };
        let answer = match &answered {
            Ok(answer) => answer,
            Err(e) => e.answer(),
        };
        let spec = match read {
            Ok(spec) => spec,
            Err(e) => {
                let Exit::Broken(broken) = &e else {
                    return Err(e);
                };
                let why = broken.message.trim_start_matches("명세 검사: ");
                self.agent_step(&call, answer, false, why);
                // 한도, 상한, 시간 초과, 멈춤은 구현 에이전트와 같게 다룬다
                let ours = !matches!(broken.kind, BrokenKind::Other) || self.cx.reason().is_some();
                if !ours && !found.is_empty() {
                    self.log(&format!("명세 검사 실패: {why}"));
                    return stop(&found);
                }
                return Err(e);
            }
        };
        found.extend(spec.questions);
        self.agent_step(&call, answer, found.is_empty(), &found.join("\n- "));
        stop(&found)
    }

    fn context(&self) -> Result<Context, Exit> {
        let d = self.d;
        let Some(memory) = d.memory.as_ref().filter(|_| !self.control()) else {
            return Ok(Context::default());
        };
        let context = memory.context(self.task);
        let context = context.map_err(|e| Exit::broken(None, format!("문맥 읽기: {e}")))?;
        if !context.dropped.is_empty() {
            let left = context.dropped.join(", ");
            self.log(&format!(
                "문맥 상한(memory.max_bytes)을 넘어 지시에 넣지 못한 페이지: {left}"
            ));
        }
        let names = |pages: &[String]| -> Vec<Masked> { pages.iter().map(|p| d.mask(p)).collect() };
        let (used, left) = (names(&context.used), names(&context.dropped));
        if let Err(e) = d.recorder.context_pages(self.run, &used, &left) {
            self.log(&format!("저널에 문맥 페이지를 적지 못함: {e}"));
        }
        Ok(context)
    }

    /// 지금까지의 비용이 상한에 닿았으면 다음 시도를 하지 않는다.
    fn check_cost(&self) -> Result<(), Exit> {
        let max = self.d.max_cost_micros;
        if max <= 0 {
            return Ok(());
        }
        let spent = self.d.recorder.run_cost(self.run);
        let spent = spent.map_err(|e| Exit::broken(None, format!("저널: {e}")))?;
        if spent < max {
            return Ok(());
        }
        let (spent, max) = (spent as f64 / 1e6, max as f64 / 1e6);
        let detail = format!("이번 실행의 에이전트 비용 ${spent:.2}이 상한 ${max:.2}에 닿아 다음 시도를 하지 않았습니다.");
        Err(Exit::escalated(Cause::Budget, detail))
    }

    /// 에이전트를 부르고, 바뀐 것을 검사하고, 검증과 리뷰를 지난다.
    fn attempt(&mut self, context: &Context, feedback: &str) -> Result<Tried, Exit> {
        self.log(&format!("구현 {}/{}", self.attempts, self.d.max_attempts));
        let answer = self.ask_agent(context, feedback)?;
        // 멈춤과 질문 뒤에 본다. 멈추는 답은 파일을 바꾸지 않는다.
        // 지운 파일은 diff에 삭제로 나와 아래 검사를 그대로 거친다
        self.undeleted = self.delete_marked(&answer);
        let mut got = self.ws().collect(self.cx)?;
        if !got.changed {
            return Err(Exit::Halt(Halt {
                outcome: Outcome::NoChange,
                cause: Some(Cause::NoChange),
                headline: HEAD_NO_CHANGE,
                detail: "에이전트가 파일을 바꾸지 않았습니다. 일감 설명을 보완해 주세요.".into(),
            }));
        }
        self.check_change(&got)?;
        if let Some(retry) = self.check_tests(&got)? {
            return Ok(Tried::Again(retry));
        }
        if let Some(retry) = self.refresh(&mut got)? {
            return Ok(Tried::Again(retry));
        }
        let verified = match self.verify_change(&got)? {
            Ok(verified) => verified,
            Err(retry) => return Ok(Tried::Again(retry)),
        };
        let reviewed = match self.review(&got, &verified)? {
            Ok(reviewed) => reviewed,
            Err(retry) => return Ok(Tried::Again(retry)),
        };
        Ok(Tried::Done(
            self.change(context, &got, &verified, &reviewed),
        ))
    }

    /// 구현 에이전트의 답이다. 답이 스스로 멈춤이나 질문을 알렸으면 `Halt`다.
    fn ask_agent(&mut self, context: &Context, feedback: &str) -> Result<String, Exit> {
        let d = self.d;
        let feedback = format!("{feedback}\n\n{}", self.undeleted);
        let feedback = feedback.trim();
        // 재작업은 사람이 이미 지적을 남긴 실행이라 묻지 않는다
        let ask = d.ask_questions && self.human.is_none();
        let text = if self.control() {
            prompt::control(self.task, feedback)
        } else {
            let options = Implement {
                memo: &context.memo,
                human: self.human.unwrap_or_default(),
                feedback,
                protected: &self.ws().protected,
                ask,
            };
            prompt::implement(self.task, options)
        };
        let call = self.call(step::AGENT, text);
        let answered = d.agent.run(self.cx, &self.ws().tree, &call.prompt);
        // 오류로 끝난 답도 마지막 답이다. 실패를 알리기 전에 적은 불일치 줄을 남긴다
        let answer = match &answered {
            Ok(answer) => answer,
            Err(e) => e.answer(),
        };
        self.mismatch = d.doc_mismatch(&answer.text);
        if let Err(e) = &answered {
            let detail = format!("{e}\n{}", self.mismatch.as_str());
            self.agent_step(&call, answer, false, detail.trim());
            return Err(Exit::agent("구현 에이전트", e));
        }
        self.agent_step(&call, answer, true, self.mismatch.as_str());
        if let Some(reason) = blocked_reason(&answer.text) {
            let detail = format!("에이전트가 요구사항을 충족할 수 없다고 알렸습니다: {reason}");
            return Err(Exit::blocked(detail));
        }
        let asked = questions(&answer.text);
        if ask && !asked.is_empty() {
            return Err(Exit::question("에이전트가", &asked));
        }
        Ok(answer.text.clone())
    }

    /// 답의 삭제 표시가 가리키는 파일을 작업 폴더에서 지운다. 지우지 않은 것이 있으면 다음 지시에 넣을 글이다.
    fn delete_marked(&self, answer: &str) -> String {
        let mut refused = Vec::new();
        for path in deletes(answer) {
            if let Err(e) = self.ws().delete(&path) {
                self.log(&format!("삭제 표시 `{path}`를 지우지 않음: {e}"));
                refused.push((path, e.to_string()));
            }
        }
        prompt::feedback_undeleted(&refused).unwrap_or_default()
    }

    /// 다시 시키지 않고 사람에게 넘길 변경인지 본다: 보호 경로, 범위 밖, 파일 수, 비밀값.
    fn check_change(&self, got: &Collected) -> Result<(), Exit> {
        let ws = self.ws();
        let hit = ws.protected_changes(&got.files);
        if !hit.is_empty() {
            let detail = format!(
                "에이전트가 보호 경로를 바꿔서 멈췄습니다. 이 경로는 사람이 직접 고칩니다: {}",
                hit.join(", ")
            );
            return Err(Exit::escalated(Cause::Protected, detail));
        }
        let outside = self.outside(&got.files);
        if !outside.is_empty() {
            let detail = format!(
                "에이전트가 일감이 정한 범위 밖을 바꿔서 멈췄습니다: {}",
                outside.join(", ")
            );
            return Err(Exit::escalated(Cause::OutOfScope, detail));
        }
        let max = ws.config.max_changed_files;
        if max > 0 {
            let counted = ws.counted(self.cx)?;
            let n = counted.iter().filter(|f| self.by_agent(f)).count();
            if i64::try_from(n).unwrap_or(i64::MAX) > max {
                let detail = format!("에이전트가 파일 {n}개를 바꿔 상한 {max}개(max_changed_files)를 넘었습니다. 일감을 더 작게 나눠 주세요.");
                return Err(Exit::escalated(Cause::TooLarge, detail));
            }
        }
        self.check_secrets()
    }

    fn by_agent(&self, file: &str) -> bool {
        !self.refreshed.iter().any(|f| f == file)
    }

    /// 일감이 정한 범위 밖의 파일이다. 일감이 범위를 적지 않았으면 비어 있다.
    fn outside<'f>(&self, files: &'f [String]) -> Vec<&'f str> {
        let allowed = allowed_paths(&self.task.body);
        if allowed.is_empty() {
            return Vec::new();
        }
        let mut found = outside(&Rules::new(allowed), files);
        found.retain(|f| self.by_agent(f));
        found
    }

    /// 스테이징된 변경에 비밀값이 들었으면 멈춘다. 이진 파일의 내용과 새 파일 이름도 본다. 값이 든 사유를 다음 지시에 넣게 되므로 다시 시키지 않고, 이름만 적는다.
    fn check_secrets(&self) -> Result<(), Exit> {
        let text = self.ws().staged_text(self.cx)?;
        let names = leaked_secrets(&text, &self.d.secrets);
        if names.is_empty() {
            return Ok(());
        }
        let names = names.join(", ");
        let detail = format!("에이전트가 바꾼 내용에 비밀값이 들어 있어 멈췄습니다: {names}");
        Err(Exit::escalated(Cause::SecretLeak, detail))
    }

    /// 검증 전에 테스트를 약하게 했거나 더하지 않은 시도를 되돌린다. 그런 시도에 검증 시간을 쓰지 않는다.
    fn check_tests(&self, got: &Collected) -> Result<Option<Retry>, Exit> {
        // 테스트 삭제와 건너뛰기의 허용은 사람이 쓴 일감 본문에서만 받는다
        if !allows_test_deletion(&self.task.body) {
            if let Some(weak) = count_test_changes(&got.diff).removed() {
                return Ok(Some(Retry {
                    cause: Cause::TestsWeakened,
                    reason: weak.reason,
                    feedback: weak.feedback,
                }));
            }
        }
        let ws = self.ws();
        let required = &ws.config.require_tests_for;
        if required.is_empty() {
            return Ok(None);
        }
        let started = (self.d.now)();
        // 지운 테스트 파일은 세지 않는다. 테스트를 지우는 것으로는 바꾼 코드를 확인하지 못한다
        let kept = ws.kept(self.cx)?;
        let mut untested = Vec::new();
        if test_files(&kept).is_empty() {
            let found = inside(&Rules::new(required), &got.files);
            let mine = found.into_iter().filter(|f| self.by_agent(f));
            untested.extend(mine.map(str::to_string));
        }
        let names = untested.join(", ");
        self.step(step::REQUIRE_TESTS, &started, untested.is_empty(), &names);
        Ok((!untested.is_empty()).then(|| Retry {
            cause: Cause::TestsMissing,
            reason: format!("테스트가 따라야 하는 경로(require_tests_for)의 파일을 바꿨지만 바뀐 테스트 파일이 없습니다: {names}"),
            feedback: prompt::feedback_tests_missing(&untested),
        }))
    }

    /// 의존성 선언을 바꿨으면 검증 전에 그 선언으로 의존성을 다시 받는다. 검증은 네트워크가 닫혀 있다.
    /// 준비 명령이 다시 쓴 잠금 파일이 들어갔을 수 있어 `got`을 바꾸고 비밀값을 다시 본다.
    fn refresh(&mut self, got: &mut Collected) -> Result<Option<Retry>, Exit> {
        let started = (self.d.now)();
        let ws = self.ws.as_mut().expect("작업 폴더를 만들기 전이다");
        let again = match ws.refresh_setup(self.cx, &got.files)? {
            Refreshed::NotNeeded => return Ok(None),
            Refreshed::Failed(ran) => {
                self.step(step::SETUP, &started, false, &ran.failed);
                let (failed, out) = (&ran.failed, self.d.tail(&ran.output));
                return Ok(Some(Retry {
                    cause: Cause::RefreshExhausted,
                    reason: format!("의존성 선언을 바꾼 뒤 준비 명령 `{failed}`이 실패했습니다.\n```\n{out}\n```"),
                    feedback: prompt::feedback_setup(failed, &out),
                }));
            }
            Refreshed::Done(again) => again,
        };
        self.step(step::SETUP, &started, true, "");
        for file in &again.files {
            if !got.files.contains(file) && !self.refreshed.contains(file) {
                self.refreshed.push(file.clone());
            }
        }
        *got = again;
        self.check_secrets()?;
        Ok(None)
    }

    /// 검증 명령을 돌리고 바뀐 테스트가 고치기 전 코드에서 실패하는지 본다.
    fn verify_change(&self, got: &Collected) -> Result<Result<Verified, Retry>, Exit> {
        let (ran, flaky) = self.verify(step::VERIFY, |ws, cx| ws.run_verify(cx))?;
        let output = self.d.tail(&ran.output);
        if !ran.ok {
            let failed = &ran.failed;
            return Ok(Err(Retry {
                cause: Cause::VerifyExhausted,
                reason: format!("검증 명령 `{failed}`이 실패했습니다.\n```\n{output}\n```"),
                feedback: prompt::feedback_verify(failed, &output),
            }));
        }
        let tests = count_test_changes(&got.diff);
        let mut test_note = tests.summary();
        let mut base_note = "";
        if self.task.bug {
            // 고친 뒤에 통과하는 것만으로는 테스트가 그 결함을 잡는지 알 수 없다
            if !self.fails_on_base(&got.files)? {
                return Ok(Err(Retry {
                    cause: Cause::ReproExhausted,
                    reason: "결함을 드러내는 테스트가 없습니다. 바뀐 테스트가 없거나, 고치기 전 코드에서도 검증을 통과합니다.".into(),
                    feedback: prompt::feedback_repro().into(),
                }));
            }
            test_note += "\n재현 확인: 바뀐 테스트 파일만 고치기 전 코드에 얹었을 때 검증 명령이 실패함 (파이프라인이 직접 실행). \
                컴파일 실패도 실패로 센 것이므로, 테스트가 일감의 증상을 실제로 확인하는지는 따로 본다.";
        } else if tests_with_code(&got.files) {
            // 결과로 막거나 다시 시키지 않는다. 기존 동작을 고정하는 테스트는 고치기 전 코드에서도 통과하는 것이 맞다
            base_note = if self.fails_on_base(&got.files)? {
                "변경 전 확인: 바뀐 테스트 파일만 고치기 전 코드에 얹었을 때 검증 명령이 실패했습니다."
            } else {
                "변경 전 확인: 바뀐 테스트 파일만 고치기 전 코드에 얹어도 검증 명령이 통과했습니다. 새 테스트가 이번 변경을 확인하는지 봐 주세요."
            };
            test_note = format!("{test_note}\n{base_note}");
        }
        Ok(Ok(Verified {
            output,
            flaky,
            tests,
            test_note,
            base_note,
        }))
    }

    /// 바뀐 테스트 파일만 base 코드에 얹었을 때 검증이 실패하는지다. 바뀐 테스트가 없으면 거짓이다.
    fn fails_on_base(&self, files: &[String]) -> Result<bool, Exit> {
        let started = (self.d.now)();
        let tests: Vec<String> = test_files(files).into_iter().map(str::to_string).collect();
        let fails = !tests.is_empty() && !self.ws().run_verify_on_base(self.cx, &tests)?.ok;
        self.step(step::REPRO, &started, fails, "");
        Ok(fails)
    }

    /// 리뷰어를 차례로 부른다. 두 번째 리뷰어는 첫 리뷰어가 승인한 뒤에만 돌고 첫 리뷰어의 답을 받지 않는다.
    fn review(
        &mut self,
        got: &Collected,
        verified: &Verified,
    ) -> Result<Result<Reviewed, Retry>, Exit> {
        let d = self.d;
        let mut reviewed = Reviewed::default();
        let Some(reviewer) = &d.reviewer else {
            return Ok(Ok(reviewed));
        };
        let input = || ReviewInput {
            task: self.task,
            diff: &got.diff,
            verify_output: &verified.output,
            test_changes: &verified.test_note,
        };
        let observing = d.observe_until.as_ref().is_some_and(|end| (d.now)() < *end);
        let criteria = if d.review_criteria {
            criteria(&self.task.body)
        } else {
            Vec::new()
        };
        let rejected = prompt::rejected_note(&d.rejected);
        let mut passes = vec![ReviewPass {
            name: step::REVIEW,
            agent: reviewer,
            prompt: prompt::review(input(), &criteria) + &rejected,
            criteria,
        }];
        if let Some(second) = &d.second_reviewer {
            passes.push(ReviewPass {
                name: step::REVIEW2,
                agent: second,
                prompt: prompt::second_review(input(), &self.ws().threat_model, observing)
                    + &rejected,
                criteria: Vec::new(),
            });
        }
        for pass in passes {
            let (name, second) = (pass.name, pass.name == step::REVIEW2);
            let issues = self.review_once(pass)?;
            let Some(issues) = issues else {
                reviewed.second_approved = second;
                continue;
            };
            let keys = self.issue_keys(&issues);
            self.write_findings(name, &keys, &issues);
            let note = self.d.note(
                &format!("시도 {} 리뷰 지적:", self.attempts),
                &keyed_issues(&issues, &keys),
            );
            self.reviews.push(note);
            let mut blocking = issues;
            if second && observing {
                let (held, rest) = d.hold_security(&blocking, &keys);
                reviewed.observed = held;
                if rest.is_empty() {
                    self.log("두 번째 리뷰의 보안 지적을 관찰 기간이라 막지 않음");
                    continue;
                }
                // 보안이 아닌 지적은 막는다. 다음 지시에는 그것만 넣는다
                blocking = rest;
            }
            let issues = blocking.join("\n- ");
            return Ok(Err(Retry {
                cause: Cause::ReviewExhausted,
                reason: format!("리뷰에서 고칠 점이 나왔습니다.\n- {issues}"),
                feedback: prompt::feedback_review(&issues),
            }));
        }
        Ok(Ok(reviewed))
    }

    /// 리뷰 한 번의 지적이다. 승인했으면 `None`이다. 읽지 못한 답은 통과로 치지 않는다.
    fn review_once(&self, pass: ReviewPass) -> Result<Option<Vec<String>>, Exit> {
        let scratch = self.ws().empty_scratch()?;
        let call = self.call(pass.name, pass.prompt);
        let answer = match pass.agent.run(self.cx, scratch, &call.prompt) {
            Ok(answer) => answer,
            Err(e) => {
                self.agent_step(&call, e.answer(), false, &e.to_string());
                return Err(Exit::agent("리뷰 에이전트", &e));
            }
        };
        let review = match parse_review_criteria(&answer.text, &pass.criteria) {
            Ok(review) => review,
            Err(e) => {
                let why = e.to_string();
                self.agent_step(&call, &answer, false, &why);
                return Err(Exit::broken(Some(Cause::ReviewUnreadable), why));
            }
        };
        let approved = review.verdict == Verdict::Approve;
        self.agent_step(&call, &answer, approved, &review.issues.join("\n- "));
        Ok((!approved).then_some(review.issues))
    }

    /// 지적마다 근본 원인 지문을 짓는다. 지문은 기록일 뿐이라 짓지 못해도 멈추지 않고 빈 지문으로 둔다.
    fn issue_keys(&self, issues: &[String]) -> Vec<String> {
        let d = self.d;
        let none = vec![String::new(); issues.len()];
        let Some(keyer) = &d.keyer else {
            return none;
        };
        // 지난 지문은 같은 원인에 같은 지문을 쓰게 돕는 것뿐이라 없어도 짓는다
        let known = d.recorder.finding_keys(KNOWN_KEYS_MAX);
        let known = known.unwrap_or_else(|e| {
            self.log(&format!("지난 리뷰 지문 읽기 실패: {e}"));
            Vec::new()
        });
        let scratch = match self.ws().empty_scratch() {
            Ok(scratch) => scratch,
            Err(e) => {
                self.log(&format!("지문을 지을 빈 폴더를 만들지 못함: {e}"));
                return none;
            }
        };
        // 지문에 비밀값이 옮겨지지 않게 가린 지적을 넣는다
        let masked = issues.iter().map(|i| d.mask(i).as_str().to_string());
        let masked: Vec<String> = masked.collect();
        let call = self.call(step::KEYS, prompt::keys(&masked, &known));
        match keyer.run(self.cx, scratch, &call.prompt) {
            Ok(answer) => {
                let keys = parse_keys(&answer.text, issues.len());
                let named = keys.iter().any(|k| !k.is_empty());
                self.agent_step(&call, &answer, named, &keys.join("\n"));
                keys
            }
            Err(e) => {
                self.agent_step(&call, e.answer(), false, &e.to_string());
                self.log(&format!("리뷰 지적 지문을 짓지 못함: {e}"));
                none
            }
        }
    }

    /// 비밀값이 든 지문은 빈 값으로 적는다. 가린 꼴은 지문의 꼴이 아니고, 다른 원인이 같은 지문으로 세어진다.
    fn write_findings(&self, name: &'static str, keys: &[String], issues: &[String]) {
        let d = self.d;
        let found: Vec<(Masked, Masked)> = keys
            .iter()
            .zip(issues)
            .map(|(key, issue)| {
                let masked = d.mask(key);
                let clean = masked.as_str() == key;
                let key = if clean { masked } else { Masked::default() };
                (key, d.mask(issue))
            })
            .collect();
        if let Err(e) = (d.recorder).findings(self.run, self.attempts, name, &found) {
            self.log(&format!("리뷰 지적 기록 실패: {e}"));
        }
    }

    /// 검토 요청 본문과 그림자 병합 판정이다.
    fn change(
        &self,
        context: &Context,
        got: &Collected,
        verified: &Verified,
        reviewed: &Reviewed,
    ) -> Change {
        let d = self.d;
        let changed = size(&got.diff);
        let tests = &verified.tests;
        let mut body = dependency_note(&got.files);
        body += &format!(
            "일감 {}를 구현했습니다 (시도 {}회, 검증 통과).\n\n테스트 변경: {}\n{}",
            self.task.id,
            self.attempts,
            tests.summary(),
            changed.summary()
        );
        if tests.weakened() {
            body += "\n\n**주의: 테스트가 약해졌을 수 있습니다. 병합 전에 테스트 변경을 직접 확인해 주세요.**";
        }
        if d.reviewer.is_none() {
            body += "\n\nAI 리뷰는 설정되지 않아 건너뛰었습니다.";
        }
        body += &context_note(&context.used, &context.dropped);
        if !verified.base_note.is_empty() {
            body += &format!("\n\n{}", verified.base_note);
        }
        if !verified.flaky.is_empty() {
            let flaky = &verified.flaky;
            body +=
                &format!("\n\n검증 명령 `{flaky}`이 첫 실행에서 실패했고 다시 돌려 통과했습니다.");
        }
        if !self.mismatch.as_str().is_empty() {
            // 줄마다 정해진 머리로 시작하므로 코드 블록을 닫지 못한다
            let lines = d.masker.cut_refs(&self.mismatch);
            body += &format!("\n\n에이전트가 마지막 답에 적은 문서 불일치입니다. 맞는지 확인해 주세요.\n```\n{}\n```", lines.as_str());
        }
        if let (Some(until), false) = (&d.observe_until, reviewed.observed.is_empty()) {
            // 지적은 한 줄이고 `- `로 시작하므로 블록을 닫지 못한다
            let lines = Masked::join(&reviewed.observed, "\n");
            let until = until.strftime("%Y-%m-%d");
            body += &format!("\n\n두 번째 리뷰가 보안 지적을 냈지만 관찰 기간({until}까지)이라 막지 않았습니다. 지적이 맞는지 봐 주세요.\n```\n{}\n```", lines.as_str());
        }
        if self.task.bug {
            body += "\n\n재현 확인: 바뀐 테스트 파일만 고치기 전 코드에 얹었을 때 검증 명령이 실패했습니다. \
                그 테스트가 일감의 증상을 실제로 확인하는지 먼저 봐 주세요.";
        }
        let shadow = judge_shadow(&ShadowInput {
            files: &got.files,
            size: changed,
            tests,
            attempt: self.attempts,
            flaky: !verified.flaky.is_empty(),
            reviewed: d.reviewer.is_some(),
            second_reviewed: reviewed.second_approved,
        });
        Change { body, shadow }
    }

    /// 시간 상한을 넘긴 실행의 작업 폴더를 한 번 검증해 저널에 적고, 사람에게 보일 한 줄을 돌려준다.
    /// 결과와 상관없이 올리지 않는다. 상한은 끝난 실행의 것이 아니라 `cx`에서 새로 만든다.
    /// 신호를 받으면 적지 않는다.
    fn verify_timed_out(&self, cx: &Cancel) -> String {
        let limited = cx.within(self.d.timeout_verify);
        let started = (self.d.now)();
        let (ok, detail) = self.check_timed_out(&limited);
        if Deps::signaled(cx) {
            return String::new();
        }
        self.step(step::TIMEOUT_VERIFY, &started, ok, &detail);
        if ok {
            "시간 초과 뒤 검증: 통과".into()
        } else {
            format!("시간 초과 뒤 검증: 실패 ({detail})")
        }
    }

    /// 올리기 전과 같은 검사(보호 경로, 범위, 비밀값)를 지난 변경만 검증 명령으로 돌린다.
    /// 준비 명령은 네트워크가 열리므로 다시 돌리지 않는다.
    fn check_timed_out(&self, cx: &Cancel) -> (bool, String) {
        let refused = |why: String| (false, why);
        let Some(ws) = self.ws.as_ref().filter(|_| self.prepared) else {
            return refused("준비 전이라 돌리지 않음".into());
        };
        let got = match ws.collect(cx) {
            Ok(got) => got,
            Err(e) => return refused(format!("변경을 모으지 못함: {e}")),
        };
        if !got.changed {
            return refused("변경 없음".into());
        }
        let hit = ws.protected_changes(&got.files);
        if !hit.is_empty() {
            return refused(format!("보호 경로를 바꿈: {}", hit.join(", ")));
        }
        let outside = self.outside(&got.files);
        if !outside.is_empty() {
            let outside = outside.join(", ");
            return refused(format!("일감이 정한 범위 밖을 바꿈: {outside}"));
        }
        let text = match ws.staged_text(cx) {
            Ok(text) => text,
            Err(e) => return refused(format!("변경을 모으지 못함: {e}")),
        };
        let names = leaked_secrets(&text, &self.d.secrets);
        if !names.is_empty() {
            return refused(format!("비밀값이 들어 있음: {}", names.join(", ")));
        }
        let stale = match ws.setup_stale(cx, &got.files) {
            Ok(stale) => stale,
            Err(e) => return refused(format!("의존성 선언을 읽지 못함: {e}")),
        };
        let (ok, detail) = match ws.run_verify(cx) {
            Ok(ran) if ran.ok => (true, String::new()),
            _ if cx.reason() == Some(Stop::Deadline) => (false, "검증도 시간을 넘김".into()),
            Ok(ran) => (false, ran.failed),
            Err(e) => (false, format!("검증을 돌리지 못함: {e}")),
        };
        match (stale, detail.as_str()) {
            (false, _) => (ok, detail),
            (true, "") => (ok, "의존성 다시 받지 않음".into()),
            (true, detail) => (ok, format!("의존성 다시 받지 않음: {detail}")),
        }
    }
}

impl Deps {
    /// 지적을 막지 않을 보안 지적과 막을 나머지로 가른다. 표시가 없는 지적은 막는다.
    /// 앞의 것은 검토 요청 본문에 넣을 목록 줄이다. 지문을 붙이고, 지문을 뺀 글이 같은 지적은 한 번만 남긴다.
    fn hold_security(&self, issues: &[String], keys: &[String]) -> (Vec<Masked>, Vec<String>) {
        let (mut seen, mut held, mut rest) = (Vec::new(), Vec::new(), Vec::new());
        for (i, issue) in issues.iter().enumerate() {
            if !issue.trim().starts_with(SECURITY_MARK) {
                rest.push(issue.clone());
                continue;
            }
            let text = self.masker.body_line(issue);
            if seen.contains(&text) {
                continue;
            }
            seen.push(text);
            let line = keyed_issues(std::slice::from_ref(issue), &keys[i.min(keys.len())..]);
            held.push(self.masker.body_line(&line));
        }
        (held, rest)
    }
}

/// 바뀐 파일에 테스트 파일과 테스트 아닌 파일이 둘 다 있는지다.
fn tests_with_code(files: &[String]) -> bool {
    let tests = test_files(files).len();
    tests > 0 && tests < files.len()
}
