//! 검토 중인 일감의 수정 요청과 실패한 check를 반영한다. 새 일감과 함께 쓰는 하루 상한과 디스크 하한도 여기 있다.

use gocompat::gofmt::errno_text;

use super::poll::{Agents, Results};
use super::run::Begin;
use super::{journal, Deps};
use crate::core::{Feedback, Task};
use crate::io::workspace::branch_for;
use crate::judge::outgoing::Masked;
use crate::judge::plan::{ci_rework, rework_candidates, CiRework};
use crate::judge::prompt::format_feedback;
use crate::judge::spec::visible;
use crate::roles::Cancel;

const HEAD_CI_LIMIT: &str = "CI 재작업 상한";
/// 한 번만 알리려고 적는 파일의 열쇠 앞부분이다. 일감 ID 앞에 붙여 그 일감의 다른 알림과 섞이지 않게 한다.
const CI_LIMIT_KEY: &str = "CI 상한:";
/// 남은 디스크 알림의 열쇠다. 사유를 부족과 충분으로 번갈아 적어 부족해질 때마다 한 번 알린다.
const DISK_KEY: &str = "디스크:";

/// 재작업이 반영할 것이다.
struct Request {
    items: Vec<Feedback>,
    /// 실패한 check가 돈 커밋. 사람의 요청이면 빈 값
    ci_sha: String,
}

impl Deps {
    /// 검토 요청에 고칠 것이 있으면 올려 둔 브랜치에서 이어서 고쳐 다시 올린다.
    /// 그 일감의 마지막 실행이 시작된 뒤에 나온 요청만 본다. 일감의 상태는 `review` 그대로다.
    pub(super) fn rework(&self, cx: &Cancel, results: &mut Results) -> Result<Agents, String> {
        let tasks = self.tracker.list_review(cx).map_err(|e| e.to_string())?;
        let open = self.recorder.unfinished().map_err(journal)?;
        let open: Vec<String> = open.into_iter().map(|run| run.task_id).collect();
        for task in rework_candidates(&tasks, &open) {
            if Deps::signaled(cx) {
                break;
            }
            let id = &task.id;
            let Some(request) = self.requested(cx, task)? else {
                continue;
            };
            if self.held_back(cx, "재작업")? {
                break;
            }
            let (n, ci_sha) = (request.items.len(), request.ci_sha.as_str());
            self.log.line(&match ci_sha {
                "" => format!("{id} 수정 요청 {n}건 반영"),
                sha => format!("{id} 실패한 check {n}개 반영 ({sha})"),
            });
            let human = format_feedback(&request.items);
            let begin = Begin::Rework {
                human: &human,
                ci_sha,
            };
            let (result, limited) = self.told(id, self.start(cx, &visible(task), begin));
            results.insert(id.clone(), result);
            if limited {
                return Ok(Agents::Limited);
            }
        }
        Ok(Agents::Available)
    }

    /// 이 일감에서 반영할 것이다. 창구에서 읽지 못하면 로그만 남기고 없는 것으로 본다.
    /// 사람의 요청이 없을 때만 CI의 실패를 본다. 사람이 지적한 회차에는 함께 넣지 않는다.
    fn requested(&self, cx: &Cancel, task: &Task) -> Result<Option<Request>, String> {
        let id = &task.id;
        let since = self.recorder.last_handled(id).map_err(journal)?;
        let asked = (self.publisher).changes_requested(cx, id, &branch_for(id), since);
        let items = match asked {
            Ok(items) => items,
            Err(e) => {
                self.log.line(&format!("{id} 수정 요청 조회 실패: {e}"));
                return Ok(None);
            }
        };
        if !items.is_empty() {
            let ci_sha = String::new();
            return Ok(Some(Request { items, ci_sha }));
        }
        Ok(self.failed_checks(cx, task).unwrap_or_else(|why| {
            self.log.line(&format!("{id} check 조회 실패: {why}"));
            None
        }))
    }

    /// 상한에 닿았으면 커밋마다 한 번 알리고 없는 것으로 본다.
    fn failed_checks(&self, cx: &Cancel, task: &Task) -> Result<Option<Request>, String> {
        let max = self.cycle.max_ci_reworks;
        let Some(reader) = self.publisher.checks().filter(|_| max > 0) else {
            return Ok(None);
        };
        let (id, branch) = (&task.id, branch_for(&task.id));
        let found = reader.failed_checks(cx, &branch);
        let Some(found) = found.map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        if found.failed.is_empty() {
            return Ok(None);
        }
        let done = self.recorder.ci_reworks(id, &found.head);
        let done = done.map_err(|e| e.to_string())?;
        match ci_rework(found.failed.len(), done.handled, done.total, max) {
            CiRework::Nothing => Ok(None),
            CiRework::Start => Ok(Some(Request {
                items: found.failed,
                ci_sha: found.head,
            })),
            CiRework::LimitReached => {
                if self.first_time_for(CI_LIMIT_KEY, id, &found.head) {
                    let title = &task.title;
                    self.notify(cx, &format!("[{HEAD_CI_LIMIT}] {id} {title}\ncheck 실패가 남았지만 CI 재작업 상한 {max}회에 닿았습니다: {branch}"));
                }
                Ok(None)
            }
        }
    }

    /// 일감 하나에 값마다 한 번만 알리는 것의 기록이다. 기록하지 못하면 알리지 않는다.
    pub(super) fn first_time_for(&self, key: &str, id: &str, value: &str) -> bool {
        let first = (self.reported).first_time(&format!("{key}{id}"), self.mask(value).as_str());
        first.unwrap_or_else(|e| {
            self.log.line(&format!("{id} 알림 기록 실패: {e}"));
            false
        })
    }

    /// 하루 상한이나 디스크 하한 때문에 `what`을 시작하지 않을지다. 까닭은 진행 로그에 남긴다.
    pub(super) fn held_back(&self, cx: &Cancel, what: &str) -> Result<bool, String> {
        Ok(self.daily_limit_reached(what)? || self.disk_low(cx, what)?)
    }

    /// 저널로 센다. `poll`은 매번 새 프로세스로 뜬다. 새 일감과 재작업은 실행을 새로 열어 세지고, 올린 뒤를 이어 가는 것은 세지지 않는다.
    fn daily_limit_reached(&self, what: &str) -> Result<bool, String> {
        let max = self.cycle.max_runs_per_day;
        if max <= 0 {
            return Ok(false);
        }
        let today = (self.now)().start_of_day();
        let today = today.map_err(|e| format!("오늘 0시를 알지 못함: {e}"))?;
        let n = self.recorder.started_since(&today).map_err(journal)?;
        if n < max {
            return Ok(false);
        }
        self.log.line(&format!(
            "오늘 시작한 실행이 {n}개라 {what}을 시작하지 않습니다 (상한 {max})"
        ));
        Ok(true)
    }

    /// 부족해진 뒤 처음이면 알린다. 알림이 실패해도 로그만 남긴다.
    fn disk_low(&self, cx: &Cancel, what: &str) -> Result<bool, String> {
        let min = self.cycle.min_free_bytes;
        if min == 0 {
            return Ok(false);
        }
        let free = (self.cycle.free_bytes)(&self.cycle.state_dir).map_err(|e| {
            let known = e.raw_os_error().and_then(errno_text);
            let why = known.map_or_else(|| e.to_string(), str::to_string);
            format!("남은 디스크를 재지 못했습니다: {why}")
        })?;
        let first = |state: &str| {
            let first = self.reported.first_time(DISK_KEY, state);
            first.map_err(|e| e.to_string())
        };
        if free >= min {
            first("충분")?;
            return Ok(false);
        }
        let (free, min) = (free >> 20, min >> 20);
        self.log.line(&format!(
            "남은 디스크가 {free}MB라 {what}을 시작하지 않습니다 (하한 {min}MB)"
        ));
        if first("부족")? {
            let message: Masked = self.mask(&format!("[디스크 부족] 남은 디스크가 {free}MB라 새 일감과 재작업을 시작하지 않습니다 (하한 limits.min_free_mb {min}MB). factory clean으로 결말이 난 일감의 작업 폴더를 지울 수 있습니다."));
            if let Err(e) = self.notifier.notify(cx, &message) {
                self.log.line(&format!("디스크 부족 알림 실패: {e}"));
            }
        }
        Ok(true)
    }
}
