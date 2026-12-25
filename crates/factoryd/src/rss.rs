//! 데몬 자신의 메모리 표본.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use journal::DaemonSample;

/// 하루 288줄이다.
pub const INTERVAL: Duration = Duration::from_secs(5 * 60);

/// 지금의 RSS. 운영체제가 값을 주지 않으면 `None`이다. 0으로 적으면 메모리가 준 것으로 읽힌다.
pub fn sample(started_at: i64) -> Option<DaemonSample> {
    let stats = memory_stats::memory_stats()?;
    Some(DaemonSample {
        created_at: now_millis(),
        started_at,
        pid: std::process::id(),
        rss_bytes: i64::try_from(stats.physical_mem).ok()?,
        version: env!("CARGO_PKG_VERSION").to_string(),
    })
}

/// 유닉스 밀리초. 시계가 1970년 앞이면 0이다.
pub fn now_millis() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}
