//! `findings`, `findings judge`, `findings rate`. 리뷰 지적의 지문에 사람이 내린 판정을 적고 보고, 재생에서 잰다.
//!
//! 판정은 사람이 한다. 리뷰어에게 시키지 않고, 리뷰 지시에 넣는 것은 `reviewer.rejected_keys`를 켠 때뿐이다.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use gocompat::flags::{self, Def};
use gocompat::gofmt::quote;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use journal::{FindingAt, JournalError, KeyStat, Reader, ReplayedRun, Verdict, VerdictRow};

use super::status::{rate, read_journal};
use super::{print, value, Command, Ended, Project, Quiet};
use crate::io::host;
use crate::io::replay as files;
use crate::judge::answer::normalize_key;
use crate::judge::prompt::RejectedKey;
use crate::pipeline::Recorder;

const LIST: &[Def] = &[value("key")];
const JUDGE: &[Def] = &[value("verdict"), value("reason")];
const RATE: &[Def] = &[value("base")];

const LIST_USAGE: &str = "쓰는 법: factory findings [-key 지문]";
const JUDGE_USAGE: &str =
    "쓰는 법: factory findings judge -verdict confirmed|needs_check|rejected [-reason 글] <지문>";
const RATE_USAGE: &str =
    "쓰는 법: factory findings rate [-base <작업>/<기준 이름표>] <작업>/<이름표>";

/// 리뷰 지시에 넣는 기각한 지문의 상한이다. 근거 없이 정한 값이라 재 보고 고친다.
const REJECTED_MAX: usize = 30;

/// 적을 판정이다. 사유는 아직 가리지 않은 글이다.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Judgement {
    key: String,
    verdict: Verdict,
    reason: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct RateOptions {
    /// `<작업>/<이름표>`
    label: PathBuf,
    /// 확인한 지문이 나와야 하는 사례를 정하는 이름표. 적지 않았으면 `label` 자신이다
    base: Option<PathBuf>,
}

/// `findings` 뒤의 인자를 읽는다. 틀린 인자는 저널을 열기 전에 알린다.
pub(super) fn read(args: &[String]) -> Result<Command, String> {
    match args.first().map(String::as_str) {
        Some("judge") => read_judge(&args[1..]).map(Command::Judge),
        Some("rate") => {
            let given = flags::parse(&args[1..], RATE, "", &mut Quiet).map_err(|_| RATE_USAGE)?;
            if given.narg() != 1 || given.arg(0).is_empty() {
                return Err(RATE_USAGE.into());
            }
            let base = given.string("base");
            Ok(Command::Rate(RateOptions {
                label: given.arg(0).into(),
                base: (!base.is_empty()).then(|| base.into()),
            }))
        }
        _ => {
            let given = flags::parse(args, LIST, "", &mut Quiet).map_err(|_| LIST_USAGE)?;
            if given.narg() != 0 {
                let name = quote(given.arg(0));
                return Err(format!("findings {name}를 모릅니다 (judge, rate)"));
            }
            let key = given.string("key").to_string();
            Ok(Command::Findings { key })
        }
    }
}

fn read_judge(args: &[String]) -> Result<Judgement, String> {
    let given = flags::parse(args, JUDGE, "", &mut Quiet).map_err(|_| JUDGE_USAGE)?;
    let verdict = Verdict::from_name(given.string("verdict"));
    let (Some(verdict), 1) = (verdict, given.narg()) else {
        return Err(JUDGE_USAGE.into());
    };
    let (key, reason) = (given.arg(0), given.string("reason"));
    // 저널에 적히는 지문과 꼴이 다르면 어느 지적에도 이어지지 않는다
    if key.is_empty() || normalize_key(key) != key {
        let key = quote(key);
        return Err(format!(
            "지문 {key}의 꼴이 틀립니다 (영어 소문자, 숫자, 하이픈으로 60자까지)"
        ));
    }
    if verdict == Verdict::Rejected && reason.trim().is_empty() {
        return Err("기각에는 사유가 있어야 합니다 (-reason '왜 고칠 점이 아닌지')".into());
    }
    Ok(Judgement {
        key: key.into(),
        verdict,
        reason: reason.trim().into(),
    })
}

impl Project {
    /// 저널만 읽는다. 누가 쓰는 저널이든 읽고, 저널이 없으면 만들지 않는다.
    pub(super) fn findings(&self, key: &str, out: &mut dyn Write) -> Result<(), Ended> {
        self.readable()?;
        let journal = self.journal();
        let lines = if key.is_empty() {
            list_lines(&read_journal(&journal, Reader::key_stats)?)
        } else {
            let read = |r: &Reader| Ok((r.findings_of(key)?, r.verdict_history(key)?));
            let (found, verdicts) = read_journal(&journal, read)?;
            key_lines(key, &found, &verdicts)
        };
        self.print_lines(out, &lines)
    }

    pub(super) fn judge(&self, j: &Judgement, out: &mut dyn Write) -> Result<(), Ended> {
        self.readable()?;
        let journal = self.journal();
        let (key, reason) = (self.masker.text(&j.key), self.masker.text(&j.reason));
        if key.as_str() != j.key {
            return Err("지문에 비밀값이 들어 있어 적지 않습니다".to_string().into());
        }
        Recorder::judge(&journal, &key, j.verdict, &reason, &host::now())
            .map_err(|e| e.to_string())?;
        let (key, label) = (key.as_str(), label(Some(j.verdict)));
        let reason = one_line(reason.as_str());
        print(out, &format!("{label}\t{key}\t{reason}"), &self.masker)?;
        let found = read_journal(&journal, |r| r.findings_of(key))?;
        if found.is_empty() {
            let notice = format!("알림: 이 저널의 지적에는 아직 없는 지문입니다: {key}");
            print(out, &notice, &self.masker)?;
        }
        Ok(())
    }

    /// 재생 한 벌에서 기각한 지문과 확인한 지문이 다시 나온 비율이다. 판정은 이 프로젝트의 저널에서 읽는다.
    pub(super) fn rate(&self, o: &RateOptions, out: &mut dyn Write) -> Result<(), Ended> {
        self.readable()?;
        let verdicts = read_journal(&self.journal(), Reader::verdicts)?;
        let label = Replayed::read(&o.label)?;
        let base = o.base.as_deref().map(Replayed::read).transpose()?;
        let base = base.as_ref().unwrap_or(&label);
        self.print_lines(out, &rate_lines(&verdicts, &label, base))
    }

    fn readable(&self) -> Result<(), String> {
        let checked = self.config.checked_to_read(&self.env);
        checked.map_err(|e| e.to_string())
    }

    /// 리뷰 지시에 넣을 기각한 지문이다. `reviewer.rejected_keys`를 켜지 않았으면 비어 있고 저널도 읽지 않는다.
    pub(super) fn rejected(&self) -> Result<Vec<RejectedKey>, String> {
        if !self.config.reviewer.rejected_keys {
            return Ok(Vec::new());
        }
        if let Some(rejected) = &self.how.rejected {
            return Ok(rejected.clone());
        }
        let verdicts = read_journal(&self.journal(), Reader::verdicts)?;
        let rejected = keys_with(&verdicts, Verdict::Rejected).take(REJECTED_MAX);
        let mut rejected: Vec<RejectedKey> = rejected
            .map(|v| RejectedKey {
                key: v.key.clone(),
                // 적은 뒤에 비밀값이 된 글이 있을 수 있어 다시 가린다
                reason: self.masker.text(&v.reason).as_str().into(),
            })
            .collect();
        // 같은 목록이면 판정한 차례가 달라도 지시와 재생의 정체가 같게 한다
        rejected.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(rejected)
    }
}

fn keys_with(verdicts: &[VerdictRow], want: Verdict) -> impl Iterator<Item = &VerdictRow> {
    verdicts.iter().filter(move |v| v.verdict == want)
}

/// 판정의 이름이다. 판정이 없는 지문은 아직 확인하지 않은 것이다.
fn label(verdict: Option<Verdict>) -> &'static str {
    match verdict {
        Some(Verdict::Confirmed) => "확인",
        Some(Verdict::Rejected) => "기각",
        Some(Verdict::NeedsCheck) | None => "검증 필요",
    }
}

fn one_line(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ")
}

fn when(millis: i64) -> String {
    let at = Timestamp::from_millisecond(millis).unwrap_or(Timestamp::MIN);
    let at = at.to_zoned(TimeZone::system());
    at.strftime("%Y-%m-%d %H:%M").to_string()
}

fn list_lines(stats: &[KeyStat]) -> Vec<String> {
    if stats.is_empty() {
        return vec!["지문이 있는 리뷰 지적이 없습니다".into()];
    }
    let mut out = vec!["지문\t실행\t일감\t마지막\t판정\t사유".to_string()];
    out.extend(stats.iter().map(|s| {
        let runs = match s.runs {
            n if n > 1 => format!("{n} (되풀이)"),
            n => n.to_string(),
        };
        let last = s.last.map_or("-".to_string(), when);
        let verdict = s.verdict.as_ref();
        let reason = verdict.map_or(String::new(), |v| one_line(&v.reason));
        let label = label(verdict.map(|v| v.verdict));
        format!("{}\t{runs}\t{}\t{last}\t{label}\t{reason}", s.key, s.tasks)
    }));
    out
}

/// 지문 하나의 지적과 판정이다. 둘 다 적은 차례이고 마지막 판정이 지금의 판정이다.
fn key_lines(key: &str, found: &[FindingAt], verdicts: &[VerdictRow]) -> Vec<String> {
    let mut out = vec![format!("지적 {}\t{key}", found.len())];
    out.extend(found.iter().map(|f| {
        let (at, text) = (when(f.created_at), one_line(&f.text));
        let (task, run, attempt) = (&f.task_id, f.run, f.attempt);
        let (step, url) = (&f.step, &f.url);
        format!("  {at}\t{task}\t실행 {run} 시도 {attempt} {step}\t{url}\t{text}")
    }));
    out.push(format!("판정 {}", verdicts.len()));
    out.extend(verdicts.iter().map(|v| {
        let (at, label) = (when(v.created_at), label(Some(v.verdict)));
        format!("  {at}\t{label}\t{}", one_line(&v.reason))
    }));
    out
}

/// 이름표 하나의 재생 기록이다.
#[derive(Default)]
struct Replayed {
    /// 사례마다 리뷰가 판정을 낸 실행에서 나온 지문
    cases: BTreeMap<String, Vec<BTreeSet<String>>>,
    /// 리뷰가 판정을 내지 않고 끝난 실행. 지문이 나올 수 없어 비율에서 뺀다
    unreviewed: usize,
    /// 끝나지 않은 칸
    unfinished: usize,
    /// 지문을 짓지 못한 지적. 많으면 비율이 낮게 나온다
    unnamed: i64,
}

impl Replayed {
    fn read(label: &Path) -> Result<Replayed, String> {
        let mut all = Replayed::default();
        let mut journals = 0;
        for (case, journal) in files::cells(label).map_err(|e| e.to_string())? {
            let run = match Reader::open(&journal) {
                Err(JournalError::Missing(_)) => None,
                opened => {
                    journals += 1;
                    let run = opened.and_then(|r| r.replayed());
                    run.map_err(|e| e.to_string())?
                }
            };
            all.add(case, run);
        }
        if journals == 0 {
            let label = label.display();
            return Err(format!(
                "{label} 아래에 재생 저널이 없습니다 (replay run의 <-work>/<-label> 폴더를 줍니다)"
            ));
        }
        Ok(all)
    }

    fn add(&mut self, case: String, run: Option<ReplayedRun>) {
        match run {
            None => self.unfinished += 1,
            Some(run) if !run.reviewed => self.unreviewed += 1,
            Some(run) => {
                self.unnamed += run.unnamed;
                self.cases.entry(case).or_default().push(run.keys);
            }
        }
    }

    fn runs(&self) -> impl Iterator<Item = &BTreeSet<String>> {
        self.cases.values().flatten()
    }
}

/// 두 비율과 지문마다의 내역이다. 확인한 지문은 `base`에서 한 번이라도 나온 사례에서만 센다.
fn rate_lines(verdicts: &[VerdictRow], label: &Replayed, base: &Replayed) -> Vec<String> {
    let total = label.runs().count();
    let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    let rate = |part, total| rate(count(part), count(total));
    let mut out = vec![format!(
        "리뷰한 실행 {total}, 리뷰 전에 끝난 실행 {}, 끝나지 않은 칸 {}, 지문 없는 지적 {}",
        label.unreviewed, label.unfinished, label.unnamed
    )];

    let rejected: BTreeSet<&str> = keys_with(verdicts, Verdict::Rejected)
        .map(|v| v.key.as_str())
        .collect();
    let again = label.runs();
    let again = again.filter(|keys| keys.iter().any(|k| rejected.contains(k.as_str())));
    out.push(format!("기각 재등장: {}", rate(again.count(), total)));
    for key in &rejected {
        let seen = label.runs().filter(|keys| keys.contains(*key)).count();
        out.push(format!("  {key}\t{}", rate(seen, total)));
    }

    let confirmed: BTreeSet<&str> = keys_with(verdicts, Verdict::Confirmed)
        .map(|v| v.key.as_str())
        .collect();
    let (mut kept, mut expected, mut lines) = (0, 0, Vec::new());
    for key in confirmed {
        let has = |keys: &BTreeSet<String>| keys.contains(key);
        for (case, _) in base.cases.iter().filter(|(_, runs)| runs.iter().any(has)) {
            let runs = label.cases.get(case).map_or(&[][..], Vec::as_slice);
            let seen = runs.iter().filter(|keys| has(keys)).count();
            (kept, expected) = (kept + seen, expected + runs.len());
            lines.push(format!("  {key}\t{case}\t{}", rate(seen, runs.len())));
        }
    }
    out.push(format!("확인 유지: {}", rate(kept, expected)));
    out.extend(lines);
    out
}
