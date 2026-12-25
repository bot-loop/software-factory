//! 스테이징된 변경을 올리고 검토 요청까지 연다.

use journal::step;

use super::recorder::{Spent, Step};
use super::run::Change;
use super::{Deps, Halt, RunError, RunResult, HEAD_FAILED};
use crate::core::{Cause, Outcome, Status, Task};
use crate::io::workspace::{branch_for, Workspace};
use crate::judge::outgoing::Masked;
use crate::roles::{Cancel, ChangeRequest};

/// 일감에 남기는 코멘트의 머리다.
pub(super) const NOTE_OPENED: &str = "검토 요청을 올렸습니다: ";
const NOTE_REWORKED: &str = "검토에서 나온 수정 요청을 반영해 다시 올렸습니다: ";

impl Deps {
    #[allow(clippy::too_many_arguments)] // 실행 하나의 값이고 부르는 곳이 하나다
    pub(super) fn publish(
        &self,
        cx: &Cancel,
        task: &Task,
        run: i64,
        attempts: i64,
        ws: &Workspace,
        change: &Change,
        rework: bool,
        notes: Vec<Masked>,
    ) -> Result<RunResult, RunError> {
        let started = (self.now)();
        let mark = if rework {
            " (수정 요청 반영)"
        } else {
            ""
        };
        let message = self.mask(&format!("{}{mark}\n\nTask: {}", task.title, task.id));
        let sha = match ws.commit_and_push(cx, &message) {
            Ok(sha) => sha,
            Err(e) => {
                let why = e.to_string();
                self.step(run, attempts, step::PUSH, &started, false, &why);
                if Deps::signaled(cx) {
                    return Err(self.interrupted(attempts, &why));
                }
                let message = self.mask(&why);
                let halt = Halt {
                    outcome: Outcome::Failed,
                    cause: Some(Cause::Error),
                    headline: HEAD_FAILED,
                    detail: why,
                };
                let result = self.halt(cx, task, Some(run), attempts, &halt, &notes);
                return Err(RunError {
                    result,
                    message,
                    limited: false,
                });
            }
        };
        // SHA를 push 단계보다 먼저 적는다. push 단계가 성공으로 남은 실행은 이어 갈 때 다시 올리지 않는다
        let journal = |e| self.error(attempts, &format!("저널: {e}"));
        self.recorder.pushed(run, &sha).map_err(journal)?;
        // 판정은 처음 올릴 때 한 번만 한다. 자동 병합이 있었다면 재작업 전에 이미 병합됐을 것이다
        if self.shadow_merge && !rework {
            if let Err(e) = self.recorder.shadow_merge(run, &change.shadow) {
                let id = &task.id;
                self.log
                    .line(&format!("{id} 저널에 그림자 병합 판정을 적지 못함: {e}"));
            }
        }
        let body = self.mask(&change.body);
        let pushed = Step {
            attempt: attempts,
            name: step::PUSH,
            ok: true,
            detail: &body,
            started: &started,
            spent: Spent::default(),
        };
        self.recorder.step(run, pushed).map_err(journal)?;
        let note = if rework { NOTE_REWORKED } else { NOTE_OPENED };
        self.after_push(cx, task, run, attempts, body, note, notes)
    }

    /// 브랜치를 올린 뒤의 단계다. 여기서 오류가 나면 실행을 닫지 않는다. 이미 끝낸 단계가 저널에 있어 남은 단계부터 이어 갈 수 있다.
    #[allow(clippy::too_many_arguments)] // `publish`와 같은 값에 코멘트의 머리만 더 받는다
    pub(super) fn after_push(
        &self,
        cx: &Cancel,
        task: &Task,
        run: i64,
        attempts: i64,
        body: Masked,
        note: &'static str,
        notes: Vec<Masked>,
    ) -> Result<RunResult, RunError> {
        let id = &task.id;
        let error = |message: String| self.error(attempts, &message);
        let request = ChangeRequest {
            task_id: id.clone(),
            branch: branch_for(id),
            base: self.repo.base.clone(),
            title: self.mask(&task.title),
            body,
            milestone: task.milestone.clone(),
        };
        let url = self.once(run, attempts, step::OPEN_CR, || {
            (self.publisher.open(cx, &request)).map_err(|e| e.to_string())
        });
        let url = url.map_err(|e| error(format!("검토 요청 열기: {e}")))?;
        let comment = self.mask(&format!("{note}{url}"));
        self.once(run, attempts, step::COMMENT, || {
            let sent = self.tracker.comment(cx, id, &comment);
            sent.map(|()| String::new()).map_err(|e| e.to_string())
        })
        .map_err(error)?;
        self.once(run, attempts, step::SET_REVIEW, || {
            let set = self.tracker.set_status(cx, id, Status::Review);
            set.map(|()| String::new()).map_err(|e| e.to_string())
        })
        .map_err(error)?;
        let url = self.mask(&url);
        let (outcome, none) = (Outcome::Published, Masked::default());
        let ended = (self.recorder).finish(run, outcome, None, attempts, &url, &none);
        ended.map_err(|e| error(format!("저널: {e}")))?;
        let title = &task.title;
        self.notify(cx, &format!("[완료] {id} {title}\n{}", url.as_str()));
        self.record(task, outcome, attempts, &url, notes);
        Ok(RunResult {
            outcome: Some(outcome),
            attempts,
            url,
            detail: none,
        })
    }

    /// 이 실행에서 아직 성공한 적 없는 단계만 하고, 이미 했으면 그때 남긴 값을 돌려준다.
    /// 성공을 저널에 적지 못하면 오류다. 적지 못한 단계는 다음에 또 하게 된다.
    fn once(
        &self,
        run: i64,
        attempt: i64,
        name: &'static str,
        go: impl FnOnce() -> Result<String, String>,
    ) -> Result<String, String> {
        let journal = |e| format!("저널: {e}");
        if let Some(before) = self.recorder.done(run, name).map_err(journal)? {
            return Ok(before.detail);
        }
        let started = (self.now)();
        let detail = go().inspect_err(|why| self.step(run, attempt, name, &started, false, why))?;
        let done = Step {
            attempt,
            name,
            ok: true,
            detail: &self.mask(&detail),
            started: &started,
            spent: Spent::default(),
        };
        self.recorder.step(run, done).map_err(journal)?;
        Ok(detail)
    }
}
