//! `journal_status`: 프로젝트마다 지금 상태와 데몬 자신의 상태.

use jiff::Timestamp;
use journal::{Board, BoardRow, DaemonSample, JournalError, Reader};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{Code, DaemonView, ReadState, ToolError, MAX_CHARS};
use crate::outgoing::Outgoing;
use crate::{projects, rss};

/// 묶음마다 내는 줄 수.
const ROWS: usize = 50;

const HOUR: i64 = 60 * 60 * 1000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
    /// 프로젝트 이름. 안 적으면 모든 프로젝트를 읽는다
    #[serde(default)]
    pub project: Option<String>,
}

pub fn run(state: &ReadState, input: &Input) -> Result<Outgoing, ToolError> {
    let mut projects = Vec::new();
    let mut errors = Vec::new();
    // 앞 묶음이 쓰고 남은 글자 수. 줄을 잘라도 `total`은 남는다
    let mut left = MAX_CHARS;
    for p in state.projects(input.project.as_deref())? {
        match Reader::open(&p.journal).and_then(|r| r.board()) {
            Ok(board) => projects.push(groups(state, &p.name, &board, &mut left)),
            Err(e) => {
                let e = ToolError::from(&e);
                projects.push(json!({
                    "project": p.name,
                    "error": {"code": e.code.as_str(), "message": e.message},
                }));
                errors.push((p.name, e));
            }
        }
    }
    if !errors.is_empty() && errors.len() == projects.len() {
        return Err(all_failed(&errors));
    }
    let daemon = daemon(state);
    Ok(Outgoing::new(
        &state.redactor,
        json!({"projects": projects, "daemon": daemon}),
    ))
}

/// 하나라도 사람이 볼 것이 있으면 그 코드다. 모두 잠겨 있을 때만 다시 부르면 된다.
fn all_failed(errors: &[(String, ToolError)]) -> ToolError {
    let code = errors
        .iter()
        .map(|(_, e)| e.code)
        .find(|c| *c != Code::Busy);
    let texts: Vec<String> = errors
        .iter()
        .map(|(name, e)| format!("{name}: {}", e.message))
        .collect();
    ToolError::new(code.unwrap_or(Code::Busy), texts.join("\n"))
}

fn groups(state: &ReadState, name: &str, board: &Board, left: &mut usize) -> Value {
    let mut group = |rows: &[BoardRow]| {
        let newest: Vec<Value> = rows.iter().rev().take(ROWS).map(row).collect();
        let out = json!({"total": rows.len(), "rows": newest});
        let out = Outgoing::new(&state.redactor, out)
            .cut("rows", *left)
            .into_value();
        *left = left.saturating_sub(out["rows"].to_string().chars().count());
        out
    };
    json!({
        "project": name,
        "blocked": group(&board.blocked),
        "waiting": group(&board.waiting),
        "running": group(&board.running),
    })
}

fn row(r: &BoardRow) -> Value {
    json!({
        "task_id": r.task_id,
        "title": r.title,
        "outcome": r.outcome,
        "cause": r.cause,
        "url": r.url,
        "since": utc(r.since),
    })
}

/// 초까지 적은 UTC. 저널에 때가 없거나(0) 적을 수 없는 값이면 `None`이다.
fn utc(millis: i64) -> Option<String> {
    let at = Timestamp::from_millisecond(millis).ok()?;
    (millis != 0).then(|| at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
}

fn daemon(state: &ReadState) -> Value {
    let DaemonView {
        home,
        started_at,
        status,
    } = &state.daemon;
    let journal = projects::journal_path(&state.projects_dir, home);
    let (samples, error) = match own_samples(&journal, *started_at) {
        Ok(samples) => (samples, String::new()),
        Err(e) => (Vec::new(), e.to_string()),
    };
    let now = rss::sample(*started_at);
    let (after_hour, max_day) = memory(&samples, now.as_ref(), *started_at, rss::now_millis());
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
        "started_at": utc(*started_at),
        "rss_bytes": now.map(|s| s.rss_bytes),
        "rss_after_hour_bytes": after_hour,
        "rss_max_day_bytes": max_day,
        "samples_error": error,
        "queued": status.queued(),
        "dropped": status.dropped(),
        "write_errors": status.write_errors(),
        "last_write_error": status.last_error().unwrap_or_default(),
    })
}

/// 이 프로세스가 적은 표본.
fn own_samples(
    journal: &std::path::Path,
    started_at: i64,
) -> Result<Vec<DaemonSample>, JournalError> {
    let mut samples = Reader::open(journal)?.samples(started_at)?;
    samples.retain(|s| s.pid == std::process::id() && s.started_at == started_at);
    Ok(samples)
}

/// 시작 한 시간 뒤의 첫 표본과, 지금을 더한 지난 하루의 가장 큰 값.
/// 시작 직후는 할당이 덜 끝나 기준으로 쓰지 않는다.
fn memory(
    samples: &[DaemonSample],
    now: Option<&DaemonSample>,
    started_at: i64,
    now_millis: i64,
) -> (Option<i64>, Option<i64>) {
    let after_hour = samples
        .iter()
        .find(|s| s.created_at >= started_at + HOUR)
        .map(|s| s.rss_bytes);
    let max_day = samples
        .iter()
        .chain(now)
        .filter(|s| s.created_at >= now_millis - 24 * HOUR)
        .map(|s| s.rss_bytes)
        .max();
    (after_hour, max_day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_utc_seconds() {
        assert_eq!(
            utc(1_766_501_060_123).as_deref(),
            Some("2025-12-23T14:44:20Z")
        );
        assert_eq!(utc(0), None);
        assert_eq!(utc(i64::MAX), None);
    }

    #[test]
    fn memory_compares_an_hour_after_start_with_the_last_day() {
        let at = |hours: i64, rss_bytes| DaemonSample {
            created_at: hours * HOUR,
            started_at: 0,
            pid: 1,
            rss_bytes,
            version: String::new(),
        };
        let samples = [at(0, 9), at(1, 5), at(2, 4), at(30, 6)];
        let now = at(40, 3);
        assert_eq!(memory(&samples[..1], None, 0, HOUR), (None, Some(9)));
        assert_eq!(
            memory(&samples, Some(&now), 0, 40 * HOUR),
            (Some(5), Some(6))
        );
        assert_eq!(memory(&samples, Some(&now), 0, 70 * HOUR), (Some(5), None));
        assert_eq!(memory(&[], None, 0, HOUR), (None, None));
    }

    #[test]
    fn locked_journals_only_are_worth_a_retry() {
        let e = |code| ("p".to_string(), ToolError::new(code, "글"));
        let busy = all_failed(&[e(Code::Busy), e(Code::Busy)]);
        assert_eq!(busy, ToolError::new(Code::Busy, "p: 글\np: 글"));
        let mixed = all_failed(&[e(Code::Busy), e(Code::JournalUnavailable)]);
        assert_eq!(mixed.code, Code::JournalUnavailable);
    }
}
