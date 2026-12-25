//! 주기 실행 한 번. 차례는 이어 가기, 결말과 되돌림 확인, 재작업, 검토 알림, 새 일감이다.

use std::collections::BTreeMap;

use super::{run, Deps, RunResult};
use crate::core::Outcome;
use crate::judge::outgoing::Masked;
use crate::judge::plan::sort_ready;
use crate::roles::Cancel;

/// 일감 ID마다 이번에 돌린 실행의 결과다. ID순이다.
pub type Results = BTreeMap<String, RunResult>;

/// 에이전트를 부르는 갈래를 이어 갈지다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Agents {
    Available,
    /// 사용량 한도에 걸려 이번에는 더 부르지 않는다
    Limited,
}

/// 멈춘 실행을 이어 가고, 수정 요청을 반영하고, 오래 기다린 검토를 알린 뒤 준비된 일감을 `limit`개까지 처리한다.
/// `limit`이 0이면 제한이 없다. 접수하지 않은 일감(작업하지 않음, 대기)과 이어 가다 끝내지 못한 실행은 세지 않는다.
/// 사용량 한도에 걸리면 그 뒤로는 에이전트를 부르지 않고 결말 확인과 알림만 한다.
/// 오류로 끝나도 그때까지의 결과를 함께 돌려준다.
pub fn poll(cx: &Cancel, d: &Deps, limit: i64) -> (Results, Result<(), Masked>) {
    let mut results = Results::new();
    let ended = d.poll(cx, limit, &mut results);
    (results, ended.map_err(|why| d.mask(&why)))
}

impl Deps {
    fn poll(&self, cx: &Cancel, limit: i64, results: &mut Results) -> Result<(), String> {
        let mut resumed = Results::new();
        let mut agents = self.resume(cx, &mut resumed)?;
        results.extend(resumed);
        self.settle(cx)?;
        self.watch_reverts(cx)?;
        if agents == Agents::Available {
            agents = self.rework(cx, results)?;
        }
        self.remind(cx)?;
        self.tell_conflicts(cx)?;
        if agents == Agents::Limited {
            return Ok(());
        }
        self.start_ready(cx, limit, results)
    }

    fn start_ready(&self, cx: &Cancel, limit: i64, results: &mut Results) -> Result<(), String> {
        let mut tasks = self.tracker.list_ready(cx).map_err(|e| e.to_string())?;
        sort_ready(&mut tasks);
        let limit = usize::try_from(limit).ok().filter(|n| *n > 0);
        let mut started = results.values().filter(|r| r.outcome.is_some()).count();
        // 사람이 검토할 수 있는 양보다 많이 만들면 검토 요청이 쌓여 방치된다. 쌓인 만큼 새 일감을 미룬다
        let max = usize::try_from(self.cycle.max_in_review).ok();
        let max = max.filter(|n| *n > 0);
        let mut waiting = 0;
        if max.is_some() && !tasks.is_empty() {
            let in_review = self.tracker.list_review(cx).map_err(|e| e.to_string())?;
            waiting = in_review.len();
        }
        for task in &tasks {
            // 신호를 받은 뒤에 연 실행은 아무 일도 못 하고 열린 채 남는다
            if Deps::signaled(cx) || limit.is_some_and(|n| started >= n) {
                break;
            }
            if let Some(max) = max.filter(|n| waiting >= *n) {
                self.log.line(&format!(
                    "검토를 기다리는 일감이 {waiting}개라 새 일감을 시작하지 않습니다 (상한 {max})"
                ));
                break;
            }
            if self.held_back(cx, "새 일감")? {
                break;
            }
            let (result, limited) = self.told(&task.id, run(cx, self, &task.id));
            let outcome = result.outcome;
            results.insert(task.id.clone(), result);
            if limited {
                break;
            }
            if !matches!(outcome, Some(Outcome::Skipped | Outcome::Waiting)) {
                started += 1;
            }
            if outcome == Some(Outcome::Published) {
                waiting += 1;
            }
        }
        Ok(())
    }
}
