//! 시각을 읽고 찍고 가르는 순수 함수들. Go `time` 패키지와 같은 결과를 내도록 옮겼다.
//!
//! 날짜는 이 기계의 시간대(`TZ`, 없으면 /etc/localtime)로 가른다. 시각은 밀리초 정수로 저널에 있다.

use jiff::civil::{Date, DateTime};
use jiff::tz::{Offset, TimeZone};
use jiff::{Span, Timestamp};

/// 시각 하나를 이 기계의 시간대와 함께 든 것이다. Go의 `time.Time`(지역 시간대)에 해당한다.
#[derive(Clone)]
pub struct Clock {
    pub tz: TimeZone,
}

impl Clock {
    /// 이 기계의 시간대.
    pub fn system() -> Clock {
        Clock {
            tz: TimeZone::system(),
        }
    }

    /// 시간대를 정해 만든다(테스트용).
    pub fn with_tz(name: &str) -> Clock {
        Clock {
            tz: TimeZone::get(name).unwrap_or(TimeZone::UTC),
        }
    }

    fn offset_at(&self, ts: Timestamp) -> i64 {
        i64::from(self.tz.to_offset(ts).seconds())
    }

    /// 벽시계 값(년, 월, 일, 시, 분, 초, 나노초)을 이 시간대의 순간으로 바꾼다. Go `time.Date`와 같이
    /// 일이 달 밖이어도 넘겨서 센다. 서머타임 틈과 겹침은 Go와 같은 쪽을 고른다.
    #[allow(clippy::too_many_arguments)]
    pub fn date(&self, y: i16, m: i8, d: i64, h: i8, mi: i8, s: i8, ns: i32) -> Option<Timestamp> {
        let first = Date::new(y, m, 1).ok()?;
        let day = first.checked_add(Span::new().days(d - 1)).ok()?;
        let dt = day.at(h, mi, s, ns);
        self.wall_to_instant(dt)
    }

    /// Go의 `Date`가 벽시계를 순간으로 바꾸는 방식이다. 벽시계를 UTC로 본 순간의 오프셋으로 빼 보고,
    /// 그 결과의 오프셋이 다르면 그 오프셋으로 다시 뺀다.
    pub fn wall_to_instant(&self, dt: DateTime) -> Option<Timestamp> {
        let as_utc = dt.to_zoned(TimeZone::UTC).ok()?.timestamp();
        let off1 = self.offset_at(as_utc);
        let guess = as_utc.checked_sub(Span::new().seconds(off1)).ok()?;
        let off2 = self.offset_at(guess);
        as_utc.checked_sub(Span::new().seconds(off2)).ok()
    }

    /// 순간 t의 이 시간대 날짜.
    pub fn local_date(&self, t: Timestamp) -> Date {
        t.to_zoned(self.tz.clone()).date()
    }

    /// 순간 t의 이 시간대 벽시계.
    pub fn local_datetime(&self, t: Timestamp) -> DateTime {
        t.to_zoned(self.tz.clone()).datetime()
    }

    /// Go `t.AddDate(0, 0, days)`. 시각은 그대로 두고 날짜만 옮긴다.
    pub fn add_days(&self, t: Timestamp, days: i64) -> Option<Timestamp> {
        let dt = self.local_datetime(t);
        let day = dt.date().checked_add(Span::new().days(days)).ok()?;
        self.wall_to_instant(day.at(dt.hour(), dt.minute(), dt.second(), dt.subsec_nanosecond()))
    }

    /// 밀리초 시각을 `time.RFC3339`로 찍는다. 오프셋이 0이면 `Z`다. 초 아래는 버린다.
    pub fn format_millis(&self, ms: i64) -> String {
        let Ok(ts) = Timestamp::from_millisecond(ms) else {
            return self.format_out_of_range(ms);
        };
        let z = ts.to_zoned(self.tz.clone());
        let dt = z.datetime();
        let off = z.offset();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}",
            dt.year(),
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second(),
            offset_text(off)
        )
    }
}

impl Clock {
    /// jiff가 다루는 범위(9999년) 밖의 시각. Go는 해를 넓혀 그대로 적는다.
    /// 오프셋은 범위의 끝에서 가까운 쪽 값을 쓴다(고정 오프셋 시간대는 정확하다).
    fn format_out_of_range(&self, ms: i64) -> String {
        let edge = if ms < 0 {
            Timestamp::MIN
        } else {
            Timestamp::MAX
        };
        let off = edge.to_zoned(self.tz.clone()).offset();
        let secs = ms.div_euclid(1000) + i64::from(off.seconds());
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let (y, m, d) = civil_from_days(days);
        let year = if y < 0 {
            format!("-{:04}", -y)
        } else {
            format!("{y:04}")
        };
        format!(
            "{year}-{m:02}-{d:02}T{:02}:{:02}:{:02}{}",
            rem / 3600,
            (rem % 3600) / 60,
            rem % 60,
            offset_text(off)
        )
    }
}

/// 1970-01-01부터 센 날수를 (해, 달, 날)로 바꾼다.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn offset_text(off: Offset) -> String {
    let total = off.seconds();
    if total == 0 {
        return "Z".to_string();
    }
    let sign = if total < 0 { '-' } else { '+' };
    let abs = total.abs();
    format!("{sign}{:02}:{:02}", abs / 3600, (abs % 3600) / 60)
}

/// 밀리초 시각을 순간으로 바꾼다. 범위 밖이면 가장 가까운 끝으로 둔다.
pub fn from_millis(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).unwrap_or(if ms < 0 {
        Timestamp::MIN
    } else {
        Timestamp::MAX
    })
}

/// Go `UnixMilli()`. 밀리초 아래는 버린다(내림).
pub fn unix_milli(t: Timestamp) -> i64 {
    t.as_nanosecond().div_euclid(1_000_000) as i64
}

/// 월요일부터 센 그 날의 요일 번호(월요일 0). 주는 월요일에 시작한다.
pub fn since_monday(d: Date) -> i64 {
    i64::from(d.weekday().to_monday_zero_offset())
}

/// 날짜를 묶는 단위와 묶음 하나의 길이(달수, 날수).
pub fn period_step(unit: &str) -> Option<(i32, i64)> {
    match unit {
        "day" => Some((0, 1)),
        "week" => Some((0, 7)),
        "month" => Some((1, 0)),
        _ => None,
    }
}

/// t가 든 묶음의 첫날이다. 날은 그날, 주는 그 주의 월요일, 달은 그 달 1일이다.
pub fn period(clock: &Clock, t: Timestamp, unit: &str) -> Date {
    let day = clock.local_date(t);
    match unit {
        "week" => day
            .checked_sub(Span::new().days(since_monday(day)))
            .unwrap_or(day),
        "month" => day
            .checked_sub(Span::new().days(i64::from(day.day()) - 1))
            .unwrap_or(day),
        _ => day,
    }
}

/// 묶음의 첫날 p에서 한 묶음 뒤의 날.
pub fn next_period(p: Date, unit: &str) -> Option<Date> {
    let (months, days) = period_step(unit)?;
    p.checked_add(Span::new().months(months).days(days)).ok()
}

/// 날짜를 `2006-01-02`로 찍는다.
pub fn date_text(d: Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())
}

/// 상대 시각이나 날짜로 적은 값이 가리키는 구간 [from, to)다.
/// `7d`는 now에서 달력으로 7일 전의 그 순간, `4w`는 28일 전이 든 주의 월요일 0시, `0w`는 이번 주 월요일 0시다.
pub fn time_range(clock: &Clock, value: &str, now: Timestamp) -> Option<(Timestamp, Timestamp)> {
    if let Some(days) = value.strip_suffix('d') {
        if let Some(n) = parse_u16(days).filter(|n| *n > 0) {
            let from = clock.add_days(now, -i64::from(n))?;
            return Some((from, add_millis(from, 1)?));
        }
    }
    if let Some(weeks) = value.strip_suffix('w') {
        if let Some(n) = parse_u16(weeks) {
            let today = clock.local_date(now);
            let day = i64::from(today.day()) - 7 * i64::from(n) - since_monday(today);
            let from = clock.date(today.year(), today.month(), day, 0, 0, 0, 0)?;
            return Some((from, add_millis(from, 1)?));
        }
    }
    parse_local(clock, value)
}

/// Go `strconv.ParseUint(s, 10, 16)`. 부호와 공백은 받지 않는다.
fn parse_u16(s: &str) -> Option<u16> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u16>().ok()
}

/// 순간에 밀리초를 더한다.
pub fn add_millis(t: Timestamp, ms: i64) -> Option<Timestamp> {
    t.checked_add(Span::new().milliseconds(ms)).ok()
}

/// 값에서 읽은 날짜와 시각의 조각이다.
struct Wall {
    dt: DateTime,
    /// 시간대를 적었으면 그 오프셋(초).
    offset: Option<i64>,
}

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    DateOnly,
    Minute,
    Second,
    Rfc3339,
}

/// 읽기 실패의 까닭이다. Go `time.ParseError`의 글자를 만든다.
struct ParseFail {
    value_elem: String,
    layout_elem: &'static str,
    /// 범위 오류나 남은 글자처럼 문구가 따로 있는 경우.
    message: Option<String>,
}

fn is_digit(s: &[u8], i: usize) -> bool {
    s.get(i).is_some_and(u8::is_ascii_digit)
}

/// 앞쪽 숫자 하나나 둘을 읽는다. fixed면 꼭 둘이다.
fn get_num(s: &str, fixed: bool) -> Option<(i64, &str)> {
    let b = s.as_bytes();
    if !is_digit(b, 0) {
        return None;
    }
    if !is_digit(b, 1) {
        if fixed {
            return None;
        }
        return Some((i64::from(b[0] - b'0'), &s[1..]));
    }
    Some((
        i64::from(b[0] - b'0') * 10 + i64::from(b[1] - b'0'),
        &s[2..],
    ))
}

fn days_in(year: i16, month: i8) -> i8 {
    Date::new(year, month, 1).map_or(31, |d| d.days_in_month())
}

/// Go `time.Parse`의 해당 레이아웃 읽기. 레이아웃은 날짜만, 분까지, 초까지, RFC3339 넷뿐이다.
fn parse_layout(layout: Layout, value: &str) -> Result<Wall, ParseFail> {
    let fail = |rest: &str, elem: &'static str| ParseFail {
        value_elem: rest.to_string(),
        layout_elem: elem,
        message: None,
    };
    let range = |what: &str| ParseFail {
        value_elem: String::new(),
        layout_elem: "",
        message: Some(format!(": {what} out of range")),
    };
    let mut rest = value;
    // 2006
    let b = rest.as_bytes();
    if rest.len() < 4 || !is_digit(b, 0) || !b[..4].iter().all(u8::is_ascii_digit) {
        return Err(fail(rest, "2006"));
    }
    let year: i64 = rest[..4].parse().unwrap_or(0);
    rest = &rest[4..];
    // -01
    rest = rest.strip_prefix('-').ok_or_else(|| fail(rest, "-"))?;
    let (month, r) = get_num(rest, true).ok_or_else(|| fail(rest, "01"))?;
    rest = r;
    if !(1..=12).contains(&month) {
        return Err(range("month"));
    }
    // -02
    rest = rest.strip_prefix('-').ok_or_else(|| fail(rest, "-"))?;
    let (day, r) = get_num(rest, true).ok_or_else(|| fail(rest, "02"))?;
    rest = r;
    let year16 = i16::try_from(year).unwrap_or(0);
    if day < 1 || day > i64::from(days_in(year16, month as i8)) {
        return Err(range("day"));
    }
    let (mut hour, mut min, mut sec, mut nsec) = (0, 0, 0, 0);
    let mut offset = None;
    if layout != Layout::DateOnly {
        rest = rest.strip_prefix('T').ok_or_else(|| fail(rest, "T"))?;
        let (h, r) = get_num(rest, false).ok_or_else(|| fail(rest, "15"))?;
        rest = r;
        if h >= 24 {
            return Err(range("hour"));
        }
        hour = h;
        rest = rest.strip_prefix(':').ok_or_else(|| fail(rest, ":"))?;
        let (m, r) = get_num(rest, true).ok_or_else(|| fail(rest, "04"))?;
        rest = r;
        if m >= 60 {
            return Err(range("minute"));
        }
        min = m;
        if layout != Layout::Minute {
            rest = rest.strip_prefix(':').ok_or_else(|| fail(rest, ":"))?;
            let (s, r) = get_num(rest, true).ok_or_else(|| fail(rest, "05"))?;
            rest = r;
            if s >= 60 {
                return Err(range("second"));
            }
            sec = s;
            // 레이아웃에 없어도 값에 소수 초가 있으면 읽는다
            let rb = rest.as_bytes();
            if rb.len() >= 2 && (rb[0] == b'.' || rb[0] == b',') && rb[1].is_ascii_digit() {
                let mut n = 2;
                while n < rb.len() && rb[n].is_ascii_digit() {
                    n += 1;
                }
                let digits = &rest[1..n.min(10)];
                let mut v: i64 = digits.parse().unwrap_or(0);
                for _ in digits.len()..9 {
                    v *= 10;
                }
                nsec = v;
                rest = &rest[n..];
            }
        }
        if layout == Layout::Rfc3339 {
            if let Some(r) = rest.strip_prefix('Z') {
                rest = r;
                offset = Some(0);
            } else {
                let rb = rest.as_bytes();
                let ok_shape = rb.len() >= 6 && (rb[0] == b'+' || rb[0] == b'-') && rb[3] == b':';
                let hh = if ok_shape {
                    get_num(&rest[1..], true)
                } else {
                    None
                };
                let mm = if ok_shape {
                    get_num(&rest[4..], true)
                } else {
                    None
                };
                match (hh, mm) {
                    (Some((hr, _)), Some((mn, _))) => {
                        if hr > 24 {
                            return Err(range("time zone offset hour"));
                        }
                        if mn > 60 {
                            return Err(range("time zone offset minute"));
                        }
                        let secs = (hr * 60 + mn) * 60;
                        offset = Some(if rb[0] == b'-' { -secs } else { secs });
                        rest = &rest[6..];
                    }
                    _ => return Err(fail(rest, "Z07:00")),
                }
            }
        }
    }
    if !rest.is_empty() {
        return Err(ParseFail {
            value_elem: String::new(),
            layout_elem: "",
            message: Some(format!(": extra text: {}", time_quote(rest))),
        });
    }
    let dt = Date::new(year16, month as i8, day as i8)
        .map_err(|_| range("day"))?
        .at(hour as i8, min as i8, sec as i8, nsec as i32);
    Ok(Wall { dt, offset })
}

/// `time` 패키지의 오류 글자 안에서 값을 감싸는 따옴표다. ASCII 밖의 바이트는 `\x`로 쓴다.
fn time_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        if (c as u32) >= 0x80 || (c as u32) < 0x20 {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("\\x{b:02x}"));
            }
        } else {
            if c == '"' || c == '\\' {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out.push('"');
    out
}

fn wall_instant(clock: &Clock, w: &Wall) -> Option<Timestamp> {
    match w.offset {
        Some(off) => {
            let as_utc = w.dt.to_zoned(TimeZone::UTC).ok()?.timestamp();
            as_utc.checked_sub(Span::new().seconds(off)).ok()
        }
        None => clock.wall_to_instant(w.dt),
    }
}

/// 날짜만, 분까지, 초까지, RFC3339로 적은 값이 가리키는 구간이다. 시간대를 안 적으면 이 기계의 시간대다.
fn parse_local(clock: &Clock, value: &str) -> Option<(Timestamp, Timestamp)> {
    for layout in [
        Layout::DateOnly,
        Layout::Minute,
        Layout::Second,
        Layout::Rfc3339,
    ] {
        let Ok(w) = parse_layout(layout, value) else {
            continue;
        };
        let from = wall_instant(clock, &w)?;
        let to = match layout {
            Layout::DateOnly => {
                let day = w.dt.date().checked_add(Span::new().days(1)).ok()?;
                clock.wall_to_instant(day.at(
                    w.dt.hour(),
                    w.dt.minute(),
                    w.dt.second(),
                    w.dt.subsec_nanosecond(),
                ))?
            }
            Layout::Minute => add_millis(from, 60_000)?,
            _ => add_millis(from, 1000)?,
        };
        return Some((from, to));
    }
    None
}

/// 표에 찍힌 RFC3339 글자를 순간으로 되돌린다. 읽을 수 없으면 Go `time.Parse`의 오류 글자다.
pub fn parse_rfc3339(clock: &Clock, value: &str) -> Result<Timestamp, String> {
    match parse_layout(Layout::Rfc3339, value) {
        Ok(w) => wall_instant(clock, &w)
            .ok_or_else(|| format!("parsing time {}: out of range", time_quote(value))),
        Err(e) => Err(match e.message {
            Some(m) => format!("parsing time {}{m}", time_quote(value)),
            None => format!(
                "parsing time {} as {}: cannot parse {} as {}",
                time_quote(value),
                time_quote("2006-01-02T15:04:05Z07:00"),
                time_quote(&e.value_elem),
                time_quote(e.layout_elem)
            ),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seoul() -> Clock {
        Clock::with_tz("Asia/Seoul")
    }

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn formats_millis_in_local_zone_and_z_for_utc() {
        assert_eq!(seoul().format_millis(0), "1970-01-01T09:00:00+09:00");
        assert_eq!(
            Clock::with_tz("UTC").format_millis(1_000),
            "1970-01-01T00:00:01Z"
        );
        // 초 아래는 버린다
        assert_eq!(
            Clock::with_tz("UTC").format_millis(1_999),
            "1970-01-01T00:00:01Z"
        );
    }

    #[test]
    fn relative_days_are_calendar_days() {
        let c = seoul();
        let now = ts("2026-12-09T06:30:00Z");
        let (from, to) = time_range(&c, "7d", now).unwrap();
        assert_eq!(from, ts("2026-12-02T06:30:00Z"));
        assert_eq!(unix_milli(to) - unix_milli(from), 1);
        assert!(time_range(&c, "0d", now).is_none());
        assert!(time_range(&c, "-1d", now).is_none());
        assert!(time_range(&c, "70000d", now).is_none());
    }

    #[test]
    fn relative_weeks_start_on_monday() {
        let c = seoul();
        // 2026-12-09은 수요일이다
        let now = ts("2026-12-09T06:30:00Z");
        let (from, _) = time_range(&c, "0w", now).unwrap();
        assert_eq!(from, ts("2026-12-06T15:00:00Z"));
        let (from, _) = time_range(&c, "4w", now).unwrap();
        assert_eq!(from, ts("2026-11-08T15:00:00Z"));
    }

    #[test]
    fn absolute_values_cover_their_unit() {
        let c = Clock::with_tz("UTC");
        let now = ts("2026-12-09T06:30:00Z");
        let span = |v: &str| {
            let (a, b) = time_range(&c, v, now).unwrap();
            (unix_milli(b) - unix_milli(a)) / 1000
        };
        assert_eq!(span("2026-12-01"), 86_400);
        assert_eq!(span("2026-12-01T09:00"), 60);
        assert_eq!(span("2026-12-01T09:00:00"), 1);
        assert_eq!(span("2026-12-01T09:00:00+09:00"), 1);
        assert_eq!(span("2026-12-01T09:00:00.5Z"), 1);
        assert!(time_range(&c, "2026-13-01", now).is_none());
        assert!(time_range(&c, "2026-02-30", now).is_none());
        assert!(time_range(&c, "2026-12-01T24:00", now).is_none());
        assert!(time_range(&c, "yesterday", now).is_none());
        assert!(time_range(&c, "2026-12-01 09:00", now).is_none());
    }

    #[test]
    fn offset_value_is_exact_instant() {
        let c = seoul();
        let (from, _) =
            time_range(&c, "2026-12-01T09:00:00+09:00", ts("2026-12-09T00:00:00Z")).unwrap();
        assert_eq!(from, ts("2026-12-01T00:00:00Z"));
    }

    #[test]
    fn period_groups_by_local_date() {
        let c = seoul();
        // 2026-12-06 일요일 16:00Z는 서울로 12-07 월요일 01:00
        let t = ts("2026-12-06T16:00:00Z");
        assert_eq!(date_text(period(&c, t, "day")), "2026-12-07");
        assert_eq!(date_text(period(&c, t, "week")), "2026-12-07");
        assert_eq!(date_text(period(&c, t, "month")), "2026-12-01");
        let u = ts("2026-12-06T14:00:00Z");
        assert_eq!(date_text(period(&c, u, "week")), "2026-11-30");
    }

    #[test]
    fn dst_gap_picks_go_side() {
        // 미국 동부 2026-03-08 02:30은 존재하지 않는다. Go는 01:30 EST(06:30Z)로 읽는다
        let c = Clock::with_tz("America/New_York");
        let (from, _) = time_range(&c, "2026-03-08T02:30", ts("2026-12-09T00:00:00Z")).unwrap();
        assert_eq!(from, ts("2026-03-08T06:30:00Z"));
        // 겹치는 11-01 01:30은 먼저 오는 쪽(EDT)이다
        let (from, _) = time_range(&c, "2026-11-01T01:30", ts("2026-12-09T00:00:00Z")).unwrap();
        assert_eq!(from, ts("2026-11-01T05:30:00Z"));
    }

    #[test]
    fn rfc3339_errors_use_go_text() {
        let c = Clock::with_tz("UTC");
        assert_eq!(
            parse_rfc3339(&c, "abc").unwrap_err(),
            "parsing time \"abc\" as \"2006-01-02T15:04:05Z07:00\": cannot parse \"abc\" as \"2006\""
        );
        assert_eq!(
            parse_rfc3339(&c, "2026-12-01").unwrap_err(),
            "parsing time \"2026-12-01\" as \"2006-01-02T15:04:05Z07:00\": cannot parse \"\" as \"T\""
        );
        assert_eq!(
            parse_rfc3339(&c, "2026-13-01T00:00:00Z").unwrap_err(),
            "parsing time \"2026-13-01T00:00:00Z\": month out of range"
        );
        assert!(parse_rfc3339(&c, "2026-12-01T09:00:00+09:00").is_ok());
    }
}
