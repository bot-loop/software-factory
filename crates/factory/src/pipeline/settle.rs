//! 올린 검토 요청의 그 뒤: 결말, 되돌림, 오래 기다린 검토, base와의 충돌. 결말이 난 작업 폴더도 지운다.

use std::collections::BTreeMap;

use ::journal::Pending;
use jiff::{SignedDuration, Timestamp};

use super::recorder::timestamp;
use super::{journal, Deps};
use crate::core::Task;
use crate::io::workspace::{branch_for, folders, remove_all, slug};
use crate::judge::outgoing::Masked;
use crate::judge::plan::review_reminder;
use crate::judge::spec::visible;
use crate::roles::Cancel;

const HEAD_REVERTED: &str = "되돌림";
const HEAD_CONFLICT: &str = "base와 충돌";
const CONFLICT_KEY: &str = "충돌:";
/// 알림에 적는 커밋 해시의 글자 수다.
const SHORT_SHA: usize = 12;

impl Deps {
    /// 올린 검토 요청이 병합됐는지 병합 없이 닫혔는지 저널에 적는다. 창구가 결말을 모르면 아무것도 하지 않는다.
    pub(super) fn settle(&self, cx: &Cancel) -> Result<(), String> {
        let Some(settler) = self.publisher.settler() else {
            return Ok(());
        };
        for id in self.recorder.unsettled().map_err(|e| e.to_string())? {
            match settler.settled(cx, &branch_for(&id)) {
                Ok(None) => {}
                Ok(Some(settled)) => {
                    let wrote = self.recorder.settle(&id, &settled);
                    wrote.map_err(|e| e.to_string())?;
                    let end = settled.end.as_str();
                    self.log.line(&format!("{id} 검토 요청: {end}"));
                }
                Err(e) => self
                    .log
                    .line(&format!("{id} 검토 요청의 결말을 확인하지 못했습니다: {e}")),
            }
        }
        Ok(())
    }

    /// 병합을 확인한 지 얼마 안 된 실행마다 그 병합 커밋이 base에서 되돌려졌는지 묻고, 되돌려졌으면 적고 알린다.
    /// 병합한 때 뒤의 커밋에서 찾는다. 병합을 확인하기 전에 되돌린 커밋도 본다. 병합한 때를 모르면 확인한 때부터 본다.
    pub(super) fn watch_reverts(&self, cx: &Cancel) -> Result<(), String> {
        let days = self.cycle.revert_watch_days;
        let Some(watcher) = self.publisher.reverts().filter(|_| days > 0) else {
            return Ok(());
        };
        let since = self.days_ago(days);
        for w in self.recorder.merge_unknown(since).map_err(journal)? {
            let id = &w.task_id;
            match watcher.merge_commit(cx, &branch_for(id)) {
                Ok(None) => {}
                Ok(Some(commit)) => self.recorder.merge_sha(id, &commit).map_err(journal)?,
                Err(e) => self
                    .log
                    .line(&format!("{id} 병합 커밋을 확인하지 못했습니다: {e}")),
            }
        }
        for w in self.recorder.watched(since).map_err(journal)? {
            let (id, title, sha) = (&w.task_id, &w.title, w.merge_sha.as_str());
            let from = timestamp(w.merged_at.unwrap_or(w.settled_at));
            match watcher.reverted(cx, &self.repo.base, sha, from) {
                Ok(false) => {}
                Ok(true) => {
                    self.recorder.reverted(w.run).map_err(journal)?;
                    let short = sha.get(..SHORT_SHA).unwrap_or(sha);
                    self.notify(cx, &format!("[{HEAD_REVERTED}] {id} {title}\n병합 커밋 {short}이 base에서 되돌려졌습니다: {}", w.url));
                }
                Err(e) => self.log.line(&format!("{id} 되돌림 확인 실패: {e}")),
            }
        }
        Ok(())
    }

    /// 정한 날수를 넘겨 검토를 기다리는 일감을 알린다. 같은 일감은 그 날수마다 한 번만 알리고, 다시 올리면 처음부터 센다.
    pub(super) fn remind(&self, cx: &Cancel) -> Result<(), String> {
        let every = days(self.cycle.review_reminder_days);
        if every <= SignedDuration::ZERO {
            return Ok(());
        }
        for (task, pending) in self.pending_reviews(cx)? {
            let now = (self.now)();
            let published = timestamp(pending.published_at);
            let reminded = pending.reminded_at.map(timestamp);
            let due = review_reminder(published, reminded, every, now.timestamp());
            let Some(days) = due else {
                continue;
            };
            let task = visible(&task);
            let (id, title) = (&task.id, &task.title);
            let message = self.mask(&format!(
                "[검토 대기] {id} {title}\n검토 요청이 {days}일째 기다리고 있습니다: {}",
                pending.url
            ));
            // 알림이 가지 않았으면 알렸다고 적지 않는다. 다음 `poll`이 다시 알린다
            if let Err(e) = self.notifier.notify(cx, &message) {
                self.log.line(&format!("{id} 검토 대기 알림 실패: {e}"));
                continue;
            }
            self.recorder.remind(pending.run, &now).map_err(journal)?;
            self.log.line(&format!("{id} 검토 대기 {days}일째를 알림"));
        }
        Ok(())
    }

    /// 검토 요청이 base와 충돌하면 머리 커밋마다 한 번 알린다.
    pub(super) fn tell_conflicts(&self, cx: &Cancel) -> Result<(), String> {
        let on = self.cycle.notify_conflicts;
        let Some(checker) = self.publisher.conflicts().filter(|_| on) else {
            return Ok(());
        };
        for (task, pending) in self.pending_reviews(cx)? {
            let (id, title) = (&task.id, &task.title);
            match checker.conflicted(cx, &branch_for(id)) {
                Ok(None) => {}
                Ok(Some(head)) => {
                    if self.first_time_for(CONFLICT_KEY, id, &head) {
                        self.notify(cx, &format!("[{HEAD_CONFLICT}] {id} {title}\n검토 요청이 base와 충돌해 병합할 수 없습니다: {}", pending.url));
                    }
                }
                Err(e) => self.log.line(&format!("{id} 충돌 확인 실패: {e}")),
            }
        }
        Ok(())
    }

    /// 검토 중인 일감 가운데 올린 기록이 있고 결말이 나지 않은 것이다. 사람이 직접 `review`로 바꾼 일감은 빠진다.
    fn pending_reviews(&self, cx: &Cancel) -> Result<Vec<(Task, Pending)>, String> {
        let mut out = Vec::new();
        for task in self.tracker.list_review(cx).map_err(|e| e.to_string())? {
            let pending = self.recorder.pending_review(&task.id).map_err(journal)?;
            out.extend(pending.map(|p| (task, p)));
        }
        Ok(out)
    }

    /// 지금에서 `n`일 전이다. 적을 수 있는 때보다 앞이면 가장 이른 때다.
    pub(super) fn days_ago(&self, n: i64) -> Timestamp {
        let now = (self.now)().timestamp();
        now.checked_sub(days(n)).unwrap_or(Timestamp::MIN)
    }
}

fn days(n: i64) -> SignedDuration {
    SignedDuration::from_secs(n.saturating_mul(24 * 60 * 60))
}

/// 결말이 난 일감(마지막 실행이 올라갔고 그 검토 요청이 병합되거나 닫힘)의 작업 폴더를 지우고 지운 이름을 돌려준다.
/// 같은 폴더 이름을 쓰는 일감이 여럿이면 모두 결말이 났을 때만 지운다. 저널에 없는 폴더는 둔다.
/// 오류로 끝나도 그때까지 지운 이름을 함께 돌려준다. 잠금은 부른 쪽이 쥔다.
pub fn clean(cx: &Cancel, d: &Deps) -> (Vec<String>, Result<(), Masked>) {
    let mut removed = Vec::new();
    let ended = d.clean(cx, &mut removed);
    (removed, ended.map_err(|why| d.mask(&why)))
}

impl Deps {
    fn clean(&self, cx: &Cancel, removed: &mut Vec<String>) -> Result<(), String> {
        let found = folders(&self.work_root).map_err(|e| e.to_string())?;
        // 폴더 이름 → 그 이름을 쓰는 일감이 모두 결말이 났는지
        let mut settled: BTreeMap<String, bool> = BTreeMap::new();
        for (id, done) in self.recorder.settled_tasks().map_err(journal)? {
            *settled.entry(slug(&id)).or_insert(true) &= done;
        }
        for name in found {
            if settled.get(&name) != Some(&true) {
                continue;
            }
            if let Some(why) = cx.reason() {
                return Err(why.to_string());
            }
            remove_all(&self.work_root.join(&name)).map_err(|e| e.to_string())?;
            removed.push(name);
        }
        Ok(())
    }
}
