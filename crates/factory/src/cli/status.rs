//! 읽기만 하는 명령(`list`, `status`, `stats`)과 `scout`, `clean`이 찍는 글.

use std::path::Path;

use gocompat::gofmt::{duration, round_half_away};
use jiff::{Timestamp, Zoned};
use journal::{Board, BoardRow, JournalError, Reader, Stats};

use crate::core::Task;
use crate::judge::plan::age;
use crate::pipeline::{CheckEnd, CheckResult};

/// 저널을 읽는다. 저널이 없으면 파일을 만들지 않고 빈 값을 돌려준다. 어느 쪽이 쓰는 저널이든 읽는다.
pub(super) fn read_journal<T: Default>(
    path: &Path,
    read: impl FnOnce(&Reader) -> Result<T, JournalError>,
) -> Result<T, String> {
    match Reader::open(path) {
        Err(JournalError::Missing(_)) => Ok(T::default()),
        opened => opened.and_then(|r| read(&r)).map_err(|e| e.to_string()),
    }
}

/// 준비된 일감의 줄이다. 순서는 창구가 준 그대로다.
pub(super) fn ready_lines(tasks: &[Task]) -> Vec<String> {
    let line = |t: &Task| {
        let (id, priority, milestone, title) = (&t.id, t.priority, &t.milestone, &t.title);
        format!("{id}\t우선순위 {priority}\t{milestone}\t{title}")
    };
    tasks.iter().map(line).collect()
}

/// 지금 사람이 알아야 할 일감을 세 묶음으로 낸다. 빈 묶음도 머리 줄은 내서 없는 것이 보이게 한다.
pub(super) fn board_lines(board: &Board, now: Timestamp) -> Vec<String> {
    let groups = [
        ("사람 차례", &board.blocked),
        ("검토 대기", &board.waiting),
        ("도는 중", &board.running),
    ];
    let mut out = Vec::new();
    for (head, rows) in groups {
        out.push(format!("{head} {}", rows.len()));
        out.extend(rows.iter().map(|r| board_line(r, now)));
    }
    out
}

fn board_line(r: &BoardRow, now: Timestamp) -> String {
    let what = match (r.outcome.as_str(), r.cause.as_str()) {
        ("", "") => "-".to_string(),
        (outcome, "") => outcome.to_string(),
        (outcome, cause) => format!("{outcome}({cause})"),
    };
    let since = Timestamp::from_millisecond(r.since).unwrap_or(Timestamp::MIN);
    let (id, age, title, url) = (&r.task_id, age(since, now), &r.title, &r.url);
    format!("  {id}\t{what}\t{age}\t{title}\t{url}")
}

/// 실행의 집계다. `settles`는 결과물 창구가 검토 요청의 결말을 아는지이고, 모르면 병합률을 보이지 않는다.
pub(super) fn stats_lines(s: &Stats, since: Option<&Zoned>, settles: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(since) = since {
        let since = since.strftime("%Y-%m-%d %H:%M");
        out.push(format!("기간: {since} 이후에 시작한 실행"));
    }
    out.push("결과\t실행\t평균 시도\t평균 시간".into());
    for o in &s.outcomes {
        let took = duration(round_half_away(o.avg_seconds) as i64 * 1_000_000_000);
        let (outcome, runs, attempts) = (&o.outcome, o.runs, o.avg_attempts);
        out.push(format!("{outcome}\t{runs}\t{attempts:.1}\t{took}"));
    }
    if !s.causes.is_empty() {
        out.push("원인\t실행".into());
        let line = |c: &journal::CauseStat| format!("{}\t{}", c.cause, c.runs);
        out.extend(s.causes.iter().map(line));
    }
    out.push(format!("닫히지 않은 실행: {}", s.unfinished));
    let verified = rate(s.verify_passed, s.verify_total);
    out.push(format!("검증 통과: {verified}"));
    let approved = rate(s.review_approved, s.review_total);
    out.push(format!("리뷰 승인: {approved}"));
    let first = rate(s.first_try, s.published);
    out.push(format!("첫 시도에 올라감: {first}"));
    if s.timeout_verify_total > 0 {
        let (passed, total) = (s.timeout_verify_passed, s.timeout_verify_total);
        out.push(format!("시간 초과 뒤 검증 통과: {passed}/{total}"));
    }
    if settles {
        out.extend(settled_lines(s));
    }
    if s.merge_known > 0 {
        let (reverted, known) = (s.reverted, s.merge_known);
        out.push(format!("병합 뒤 되돌림: {reverted}/{known}"));
    }
    if s.published_with_cost > 0 {
        let cost = s.published_cost_micros as f64 / s.published_with_cost as f64 / 1e6;
        out.push(format!("올라간 실행당 평균 비용 ${cost:.2}"));
    }
    if s.bugs.runs > 0 {
        let (bugs, others) = (s.bugs, s.others);
        let (a, b) = (
            rate(bugs.published, bugs.runs),
            rate(others.published, others.runs),
        );
        out.push(format!("결함 일감이 올라감: {a}"));
        out.push(format!("그 밖의 일감이 올라감: {b}"));
    }
    out
}

fn settled_lines(s: &Stats) -> Vec<String> {
    // 병합 시점 머리를 아는 병합이 없으면(이 기록이 생기기 전의 병합) 붙이지 않는다
    let untouched = match s.merged_known {
        0 => String::new(),
        _ => format!(" (손대지 않음 {})", s.merged_untouched),
    };
    let (merged, closed, open) = (s.merged, s.closed_unmerged, s.in_review);
    let mut out = vec![
        format!("검토 요청: 병합 {merged}{untouched}, 병합 없이 닫힘 {closed}, 검토 중 {open}"),
        format!("병합률: {}", rate(merged, merged + closed)),
    ];
    if s.shadow.is_empty() {
        return out;
    }
    out.push("그림자 병합\t판정\t그대로 병합\t수정 뒤 병합\t닫힘\t검토 중\t병합(head 모름)".into());
    for g in &s.shadow {
        let judged = if g.merge { "병합" } else { "보류" };
        let counts = [
            g.untouched,
            g.changed,
            g.closed,
            g.in_review,
            g.merge_unknown,
        ];
        let counts = counts.map(|n| n.to_string()).join("\t");
        out.push(format!("{}\t{judged}\t{counts}", g.risk));
    }
    out
}

pub(super) fn rate(part: i64, total: i64) -> String {
    if total == 0 {
        return "기록 없음".into();
    }
    let percent = 100.0 * part as f64 / total as f64;
    format!("{part}/{total} ({percent:.0}%)")
}

/// 점검 하나의 결과다. 통과한 점검의 경고는 줄마다 따로 낸다.
pub(super) fn check_lines(r: &CheckResult) -> Vec<String> {
    let name = &r.name;
    let one = match &r.end {
        CheckEnd::Skipped(why) => format!("건너뜀\t{name}\t{why}"),
        CheckEnd::Passed { warnings } => {
            let text = |w: &String| {
                let rest = w.strip_prefix("경고").unwrap_or(w);
                let rest = rest.trim_start_matches([':', '\t', ' ']);
                format!("경고\t{name}\t{rest}")
            };
            let head = format!("통과\t{name}");
            return std::iter::once(head)
                .chain(warnings.iter().map(text))
                .collect();
        }
        CheckEnd::Same { task } => {
            format!("실패\t{name}\t지난 점검과 같아 일감을 만들지 않았습니다 (일감 {task})")
        }
        CheckEnd::Created { task } => {
            format!("실패\t{name}\t일감 {task}를 만들었습니다 (draft)")
        }
        CheckEnd::Open { task } => format!("실패\t{name}\t일감 {task}가 이미 열려 있습니다"),
    };
    vec![one]
}
