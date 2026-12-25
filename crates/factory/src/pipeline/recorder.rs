//! 저널과 진행 로그에 글을 적는 자리. `journal`은 `Masked`를 모르므로 여기서만 풀어 적는다.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::Timestamp;
use jiff::Zoned;
use journal::{
    CheckTask, CiReworks, CoreJournal, DoneStep, Entry, Finding, Finish, JournalError, OpenRun,
    Pending, Reader, StepRecord, Usage, Verdict, VerdictRow, Watch,
};

use crate::core::{Cause, Outcome};
use crate::io;
use crate::io::host::Clock;
use crate::judge::outgoing::{Masked, Masker};
use crate::judge::plan::ShadowVerdict;
use crate::roles::{MergeCommit, Settled};

/// 바깥으로 글이 나가는 자리다. 자리마다 비밀값을 심어 보는 사례가 `every_sink_masks_planted_secrets`에 있어야 한다.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sink {
    Journal,
    Comment,
    ChangeTitle,
    ChangeBody,
    Commit,
    Notice,
    RunRecord,
    /// 한 번만 알리려고 사유를 적어 두는 파일
    Reported,
    /// 상태 폴더에 남긴 지시 글
    Prompt,
    Log,
    /// `run`이 표준 출력에 찍는 결과
    Printed,
    /// 종료 직전의 `오류:` 줄
    Stderr,
}

impl Sink {
    pub const ALL: &'static [Sink] = &[
        Sink::Journal,
        Sink::Comment,
        Sink::ChangeTitle,
        Sink::ChangeBody,
        Sink::Commit,
        Sink::Notice,
        Sink::RunRecord,
        Sink::Reported,
        Sink::Prompt,
        Sink::Log,
        Sink::Printed,
        Sink::Stderr,
    ];
}

/// 에이전트를 부른 단계에 함께 적는 값이다.
#[derive(Clone, Debug, Default)]
pub struct Spent {
    pub cost_micros: i64,
    pub turns: i64,
    pub model: Masked,
    /// 지시 글의 SHA-256
    pub prompt_sha: String,
}

/// 저널에 적는 단계 하나다. 끝난 때는 적는 때다.
pub struct Step<'a> {
    pub attempt: i64,
    /// `journal::step`의 이름
    pub name: &'static str,
    pub ok: bool,
    pub detail: &'a Masked,
    pub started: &'a Zoned,
    pub spent: Spent,
}

/// 저널에 적는 길은 이것 하나다. 상태 폴더의 `lock`을 쥔 동안만 연다.
pub struct Recorder {
    journal: CoreJournal,
    /// 최근 병합처럼 읽기 전용 연결로만 읽는 것에 쓴다
    path: PathBuf,
    now: Clock,
}

type Result<T> = std::result::Result<T, JournalError>;

impl Recorder {
    /// 이미 있는 저널을 연다. Go가 쓰는 저널이면 `NotHandedOver`다.
    pub fn open(path: &Path, now: Clock) -> Result<Recorder> {
        CoreJournal::open(path).map(|journal| Recorder::with(journal, path, now))
    }

    /// 저널이 없으면 만든다. 새로 만든 저널은 처음부터 Rust의 것이다.
    pub fn open_or_create(path: &Path, now: Clock) -> Result<Recorder> {
        match Recorder::open(path, now) {
            Err(JournalError::Missing(_)) => {
                CoreJournal::create(path).map(|journal| Recorder::with(journal, path, now))
            }
            opened => opened,
        }
    }

    fn with(journal: CoreJournal, path: &Path, now: Clock) -> Recorder {
        Recorder {
            journal,
            path: path.to_path_buf(),
            now,
        }
    }

    /// Go가 쓰던 저널을 넘겨받는다.
    pub fn adopt(path: &Path) -> Result<()> {
        CoreJournal::adopt(path).map(drop)
    }

    /// 넘겨받은 저널을 Go에 돌려준다.
    pub fn release(path: &Path) -> Result<()> {
        CoreJournal::release(path)
    }

    /// 사람이 지문에 내린 판정을 적는다. 누가 쓰는 저널이든 적고, 도는 실행이 있어도 적는다.
    pub fn judge(
        path: &Path,
        key: &Masked,
        verdict: Verdict,
        reason: &Masked,
        at: &Zoned,
    ) -> Result<()> {
        let row = VerdictRow {
            key: key.as_str().into(),
            verdict,
            reason: reason.as_str().into(),
            created_at: millis(at),
        };
        journal::record_verdict(path, &row)
    }

    fn at(&self) -> i64 {
        millis(&(self.now)())
    }

    pub(super) fn start(&self, task: &str, title: &Masked, bug: bool) -> Result<i64> {
        self.journal.start(task, title.as_str(), bug, self.at())
    }

    pub(super) fn step(&self, run: i64, s: Step) -> Result<()> {
        let record = StepRecord {
            attempt: s.attempt,
            name: s.name,
            ok: s.ok,
            detail: s.detail.as_str(),
            started_at: millis(s.started),
            ended_at: self.at(),
            usage: Usage {
                cost_micros: s.spent.cost_micros,
                turns: s.spent.turns,
                model: s.spent.model.as_str(),
                prompt_sha: &s.spent.prompt_sha,
            },
        };
        self.journal.step(run, &record)
    }

    pub(super) fn finish(
        &self,
        run: i64,
        outcome: Outcome,
        cause: Option<Cause>,
        attempts: i64,
        url: &Masked,
        detail: &Masked,
    ) -> Result<()> {
        let end = Finish {
            outcome: outcome.as_str(),
            cause: cause.map_or("", Cause::as_str),
            attempts,
            url: url.as_str(),
            detail: detail.as_str(),
            ended_at: self.at(),
        };
        self.journal.finish(run, &end)
    }

    /// 지적을 지문과 함께 적는다. 짝이 없는 지문은 빈 값이다.
    pub(super) fn findings(
        &self,
        run: i64,
        attempt: i64,
        step: &'static str,
        found: &[(Masked, Masked)],
    ) -> Result<()> {
        let found: Vec<Finding> = found
            .iter()
            .map(|(key, text)| Finding {
                key: key.as_str(),
                text: text.as_str(),
            })
            .collect();
        self.journal.findings(run, attempt, step, &found, self.at())
    }

    pub(super) fn context_pages(&self, run: i64, used: &[Masked], left: &[Masked]) -> Result<()> {
        let names = |pages: &[Masked]| -> Vec<String> {
            pages.iter().map(|p| p.as_str().to_string()).collect()
        };
        self.journal.context_pages(run, &names(used), &names(left))
    }

    pub(super) fn shadow_merge(&self, run: i64, v: &ShadowVerdict) -> Result<()> {
        let risk = v.risk.as_str();
        self.journal
            .shadow_merge(run, risk, v.merge, &v.reason, self.at())
    }

    pub(super) fn versions(&self, run: i64, factory: &str, agent: &Masked) -> Result<()> {
        self.journal.versions(run, factory, agent.as_str())
    }

    pub(super) fn base_sha(&self, run: i64, sha: &str) -> Result<()> {
        self.journal.base_sha(run, sha)
    }

    pub(super) fn pushed(&self, run: i64, sha: &str) -> Result<()> {
        self.journal.pushed(run, sha)
    }

    /// 이 실행에서 이미 성공한 단계다.
    pub(super) fn done(&self, run: i64, name: &str) -> Result<Option<DoneStep>> {
        self.journal.done(run, name)
    }

    pub(super) fn run_cost(&self, run: i64) -> Result<i64> {
        self.journal.run_cost(run)
    }

    pub(super) fn spec_blocks(&self, task: &str) -> Result<i64> {
        self.journal.spec_blocks(task)
    }

    pub(super) fn finding_keys(&self, most: usize) -> Result<Vec<String>> {
        self.journal.finding_keys(most)
    }

    /// 닫히지 않은 실행이다. 오래된 것부터다.
    pub(super) fn unfinished(&self) -> Result<Vec<OpenRun>> {
        self.journal.unfinished()
    }

    /// 이 일감에서 끝까지 간 마지막 실행이 시작된 때다. 없으면 가장 이른 때라 모든 요청이 그 뒤다.
    pub(super) fn last_handled(&self, task: &str) -> Result<Timestamp> {
        let at = self.journal.last_handled(task)?;
        Ok(at.map_or(Timestamp::MIN, timestamp))
    }

    pub(super) fn started_since(&self, since: &Zoned) -> Result<i64> {
        self.journal.started_since(millis(since))
    }

    pub(super) fn ci_rework(&self, run: i64, sha: &str) -> Result<()> {
        self.journal.ci_rework(run, sha)
    }

    pub(super) fn ci_reworks(&self, task: &str, sha: &str) -> Result<CiReworks> {
        self.journal.ci_reworks(task, sha)
    }

    /// 검토 요청의 결말을 아직 모르는 일감이다.
    pub(super) fn unsettled(&self) -> Result<Vec<String>> {
        self.journal.unsettled()
    }

    pub(super) fn settle(&self, task: &str, s: &Settled) -> Result<()> {
        (self.journal).settle(task, s.end.as_str(), &s.head, self.at())
    }

    pub(super) fn settled_tasks(&self) -> Result<BTreeMap<String, bool>> {
        self.journal.settled_tasks()
    }

    /// `since` 뒤에 병합을 확인했지만 병합 커밋을 모르는 실행이다.
    pub(super) fn merge_unknown(&self, since: Timestamp) -> Result<Vec<Watch>> {
        self.journal.merge_unknown(since.as_millisecond())
    }

    pub(super) fn merge_sha(&self, task: &str, c: &MergeCommit) -> Result<()> {
        (self.journal).merge_sha(task, &c.sha, Some(c.merged_at.as_millisecond()))
    }

    /// 되돌려졌는지 볼 실행이다.
    pub(super) fn watched(&self, since: Timestamp) -> Result<Vec<Watch>> {
        self.journal.watched(since.as_millisecond())
    }

    pub(super) fn reverted(&self, run: i64) -> Result<()> {
        self.journal.reverted(run, self.at())
    }

    pub(super) fn pending_review(&self, task: &str) -> Result<Option<Pending>> {
        self.journal.pending_review(task)
    }

    pub(super) fn remind(&self, run: i64, at: &Zoned) -> Result<()> {
        self.journal.remind(run, millis(at))
    }

    pub(super) fn check_task(&self, check: &str) -> Result<Option<CheckTask>> {
        self.journal.check_task(check)
    }

    pub(super) fn record_check(&self, check: &str, task: &str) -> Result<()> {
        self.journal.record_check(check, task, self.at())
    }

    /// `since` 뒤에 병합을 확인한 실행이다. 확인한 차례다.
    pub(super) fn merged_since(&self, since: Timestamp) -> Result<Vec<Entry>> {
        let news = Reader::open(&self.path)?.digest(since.as_millisecond())?;
        let mut merged = news.merged;
        merged.sort_by_key(|e| e.settled_at);
        Ok(merged)
    }
}

fn millis(at: &Zoned) -> i64 {
    at.timestamp().as_millisecond()
}

/// 저널에 적힌 때다. 적을 수 있는 범위 밖의 수는 끝의 값으로 읽는다.
pub(super) fn timestamp(millis: i64) -> Timestamp {
    let end = if millis < 0 {
        Timestamp::MIN
    } else {
        Timestamp::MAX
    };
    Timestamp::from_millisecond(millis).unwrap_or(end)
}

/// 진행 로그. 줄마다 가린 뒤에 내보낸다.
#[derive(Clone)]
pub struct Log {
    masker: Arc<Masker>,
    out: io::Log,
}

impl Log {
    pub fn new(masker: Arc<Masker>, out: io::Log) -> Log {
        Log { masker, out }
    }

    pub fn line(&self, text: &str) {
        (self.out)(self.masker.text(text).as_str());
    }

    /// 에이전트와 실행기처럼 `io::Log`를 받는 쪽에 넘길 것이다. 같은 가림을 거친다.
    pub fn as_io(&self) -> io::Log {
        let log = self.clone();
        Arc::new(move |text| log.line(text))
    }
}
