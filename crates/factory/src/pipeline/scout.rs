//! 대상 레포가 정한 점검을 base에서 돌리고 실패한 것을 draft 일감으로 만든다.

use jiff::SignedDuration;

use super::recorder::timestamp;
use super::run::CHECK_TITLE;
use super::{journal, Deps};
use crate::config::Check;
use crate::io::state::{Baseline, CheckRecord};
use crate::io::workspace::Workspace;
use crate::judge::outgoing::Masked;
use crate::judge::plan::{
    check_body, check_fingerprint, check_warnings, merged_list, plan_check, CheckCommand,
    CheckPlan, LastCheck,
};
use crate::roles::Cancel;

const WORK_ID: &str = "scout";
/// 일감 창구가 방금 만든 일감을 목록에 내주기까지 걸리는 시간을 넉넉히 잡은 것이다(GitHub에서 몇 초).
/// 이 안에 같은 점검이 또 실패하면 창구에 묻지 않고 저널에 적어 둔 일감으로 본다.
const CHECK_GRACE: SignedDuration = SignedDuration::from_mins(10);

/// 점검 하나의 결과다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckResult {
    pub name: String,
    pub end: CheckEnd,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckEnd {
    /// 돌리지 않았다. 글은 그 까닭이다
    Skipped(&'static str),
    /// 통과했다. 출력에서 `경고`로 시작하는 줄을 함께 준다
    Passed { warnings: Vec<String> },
    /// 지난 점검과 같은 실패라 일감 창구를 부르지 않았다
    Same { task: String },
    /// 실패해 일감을 만들었다
    Created { task: String },
    /// 같은 점검의 일감이 이미 열려 있다
    Open { task: String },
}

impl CheckEnd {
    fn task(&self) -> &str {
        match self {
            CheckEnd::Skipped(_) | CheckEnd::Passed { .. } => "",
            CheckEnd::Same { task } | CheckEnd::Created { task } | CheckEnd::Open { task } => task,
        }
    }
}

/// 점검을 모두 돌린다. 맡길지는 사람이 정하므로 일감은 draft다.
/// 기준선의 간격과 바뀐 경로에 따라 건너뛰고, 지난번과 같은 실패는 다음 전체 점검까지 일감 창구에 묻지 않는다.
/// 오류로 끝나도 그때까지의 결과를 함께 돌려준다.
pub fn scout(cx: &Cancel, d: &Deps) -> (Vec<CheckResult>, Result<(), Masked>) {
    let mut results = Vec::new();
    let ended = d.scout(cx, &mut results);
    (results, ended.map_err(|why| d.mask(&why)))
}

impl Deps {
    fn scout(&self, cx: &Cancel, results: &mut Vec<CheckResult>) -> Result<(), String> {
        let runner = self.runner.as_ref();
        let ws = Workspace::prepare(cx, runner, &self.repo, &self.work_root, WORK_ID, false);
        let mut ws = ws.map_err(|e| e.to_string())?;
        let checks = ws.config.checks.clone();
        if checks.is_empty() {
            return Ok(());
        }
        let mut base = self.cycle.baseline.load().map_err(|e| e.to_string())?;
        let merges = self.recent_merges()?;
        let mut ready = false;
        for check in &checks {
            let (sha, plan) = self.plan(cx, &ws, check, &base)?;
            if let CheckPlan::Skip(why) = plan {
                results.push(CheckResult {
                    name: check.name.clone(),
                    end: CheckEnd::Skipped(why),
                });
                continue;
            }
            // 돌릴 점검이 하나라도 있을 때만 준비 명령을 돌린다
            if !ready {
                let ran = ws.run_setup(cx).map_err(|e| e.to_string())?;
                if !ran.ok {
                    let (failed, out) = (&ran.failed, self.tail(&ran.output));
                    return Err(format!("준비 명령 `{failed}` 실패: {out}"));
                }
                ready = true;
            }
            let full = plan == CheckPlan::Full;
            let last = base.checks.get(&check.name);
            let ran = ws.run_check(cx, check).map_err(|e| e.to_string())?;
            let mut fingerprint = String::new();
            let end = if ran.ok {
                CheckEnd::Passed {
                    warnings: check_warnings(self.mask(&ran.output).as_str()),
                }
            } else {
                let tree = ws.tree.to_string_lossy();
                fingerprint = check_fingerprint(&ran.output, &tree, ws.resolved_tree().as_deref());
                // 설정이 바뀐 점검은 전체로 돌리므로 여기서 지난 기록은 같은 설정의 것이다
                match last.filter(|l| !full && !l.passed && l.fingerprint == fingerprint) {
                    Some(last) => CheckEnd::Same {
                        task: last.task_id.clone(),
                    },
                    None => self.report_check(cx, check, &ran.output, &merges)?,
                }
            };
            let now = (self.now)().timestamp();
            let record = CheckRecord {
                command_sha: sha,
                base_sha: ws.base_sha.clone(),
                passed: ran.ok,
                fingerprint,
                task_id: end.task().to_string(),
                ran_at: now,
                full_at: last.filter(|_| !full).map_or(now, |l| l.full_at),
            };
            base.checks.insert(check.name.clone(), record);
            (self.cycle.baseline.save(&base)).map_err(|e| e.to_string())?;
            results.push(CheckResult {
                name: check.name.clone(),
                end,
            });
        }
        Ok(())
    }

    /// 점검 설정의 해시와 이번에 어떻게 돌릴지다.
    fn plan(
        &self,
        cx: &Cancel,
        ws: &Workspace,
        check: &Check,
        base: &Baseline,
    ) -> Result<(String, CheckPlan), String> {
        let command = CheckCommand {
            run: &check.run,
            network: check.network,
            paths: check.paths.as_deref(),
        };
        let sha = command.sha().map_err(|e| e.to_string())?;
        let last = base.checks.get(&check.name).map(|l| LastCheck {
            command_sha: l.command_sha.clone(),
            base_sha: l.base_sha.clone(),
            ran_at: l.ran_at,
            full_at: l.full_at,
        });
        let plan = plan_check(
            &command,
            &sha,
            check.every,
            ws.config.full_every(),
            last.as_ref(),
            (self.now)().timestamp(),
            |sha| ws.changed_since(cx, sha),
        );
        let plan = plan.map_err(|e| format!("점검 {}: {e}", check.name))?;
        Ok((sha, plan))
    }

    /// 실패한 점검의 일감을 만들거나 이미 있는 일감을 찾는다.
    fn report_check(
        &self,
        cx: &Cancel,
        check: &Check,
        output: &str,
        merges: &str,
    ) -> Result<CheckEnd, String> {
        let name = &check.name;
        let recent = self.recorder.check_task(name).map_err(journal)?;
        let now = (self.now)().timestamp();
        let fresh = |at: i64| now.duration_since(timestamp(at)) < CHECK_GRACE;
        if let Some(recent) = recent.filter(|r| fresh(r.created_at)) {
            let task = recent.task_id;
            return Ok(CheckEnd::Open { task });
        }
        let body = check_body(
            &self.repo.base,
            &check.run,
            &self.tail(output),
            &check.done,
            &check.scope,
        );
        let title = self.mask(&format!("{CHECK_TITLE}{name}"));
        let made = (self.tracker).create(cx, &title, &self.mask(&(body + merges)));
        let made = made.map_err(|e| format!("점검 {name}의 일감 만들기: {e}"))?;
        let task = made.id;
        if !made.created {
            return Ok(CheckEnd::Open { task });
        }
        self.recorder.record_check(name, &task).map_err(journal)?;
        self.notify(cx, &format!("[점검 실패] {name} → 일감 {task} (draft)"));
        Ok(CheckEnd::Created { task })
    }

    /// 점검 일감의 끝에 붙일 최근 병합 목록이다. 끄거나 그 기간에 병합이 없으면 빈 글이다.
    fn recent_merges(&self) -> Result<String, String> {
        let days = self.cycle.scout_merged_days;
        if days <= 0 {
            return Ok(String::new());
        }
        let merged = self.recorder.merged_since(self.days_ago(days));
        let merged = merged.map_err(journal)?;
        let line = |e: &::journal::Entry| [e.task_id.clone(), e.title.clone(), e.url.clone()];
        Ok(merged_list(
            days,
            &merged.iter().map(line).collect::<Vec<_>>(),
        ))
    }
}
