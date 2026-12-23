//! 파이썬 `datetime.date`가 점검에서 하는 일: ISO 문자열 읽기, 날수 빼기, 글로 찍기.

use std::fmt;

/// 달력의 날짜(서기 1년부터 9999년).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn is_leap(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if is_leap(y) => 29,
        _ => 28,
    }
}

/// 서기 1년 1월 1일을 1로 센 날짜 번호(파이썬 `toordinal`).
fn days_before_year(y: i32) -> i64 {
    let y = i64::from(y) - 1;
    y * 365 + y / 4 - y / 100 + y / 400
}

impl Date {
    pub fn new(year: i32, month: u32, day: u32) -> Option<Date> {
        if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
            return None;
        }
        if day < 1 || day > days_in_month(year, month) {
            return None;
        }
        Some(Date { year, month, day })
    }

    pub fn ordinal(&self) -> i64 {
        let mut n = days_before_year(self.year);
        for m in 1..self.month {
            n += i64::from(days_in_month(self.year, m));
        }
        n + i64::from(self.day)
    }

    fn from_ordinal(mut n: i64) -> Option<Date> {
        if n < 1 {
            return None;
        }
        let mut year = 1;
        // 연 단위로 올라간다. 값이 작아 느리지 않다
        while year < 10000 {
            let len = if is_leap(year) { 366 } else { 365 };
            if n <= len {
                break;
            }
            n -= len;
            year += 1;
        }
        let mut month = 1;
        while month <= 12 && n > i64::from(days_in_month(year, month)) {
            n -= i64::from(days_in_month(year, month));
            month += 1;
        }
        Date::new(year, month, u32::try_from(n).ok()?)
    }

    /// `(self - other).days`.
    pub fn days_since(&self, other: &Date) -> i64 {
        self.ordinal() - other.ordinal()
    }

    /// `datetime.date.fromisoformat`. `YYYY-MM-DD`, `YYYYMMDD`와 ISO 주 날짜(`YYYY-Www-D`, `YYYYWwwD`, `YYYY-Www`, `YYYYWww`)를 받는다.
    pub fn from_iso(text: &str) -> Option<Date> {
        if !text.is_ascii() {
            return None;
        }
        let b = text.as_bytes();
        let num = |s: &[u8]| -> Option<u32> {
            if s.iter().all(u8::is_ascii_digit) {
                std::str::from_utf8(s).ok()?.parse().ok()
            } else {
                None
            }
        };
        match b.len() {
            10 if b[4] == b'-' && b[7] == b'-' => {
                Date::new(num(&b[0..4])? as i32, num(&b[5..7])?, num(&b[8..10])?)
            }
            8 if b.iter().all(u8::is_ascii_digit) => {
                Date::new(num(&b[0..4])? as i32, num(&b[4..6])?, num(&b[6..8])?)
            }
            10 if b[4] == b'-' && b[5] == b'W' && b[8] == b'-' => {
                iso_week(num(&b[0..4])? as i32, num(&b[6..8])?, num(&b[9..10])?)
            }
            8 if b[4] == b'-' && b[5] == b'W' => iso_week(num(&b[0..4])? as i32, num(&b[6..8])?, 1),
            8 if b[4] == b'W' => iso_week(num(&b[0..4])? as i32, num(&b[5..7])?, num(&b[7..8])?),
            7 if b[4] == b'W' => iso_week(num(&b[0..4])? as i32, num(&b[5..7])?, 1),
            _ => None,
        }
    }
}

/// ISO 주 날짜를 달력 날짜로 바꾼다. 1월 4일이 든 주가 1주다.
fn iso_week(year: i32, week: u32, day: u32) -> Option<Date> {
    if !(1..=9999).contains(&year) || !(1..=7).contains(&day) || week < 1 {
        return None;
    }
    let jan4 = Date::new(year, 1, 4)?;
    // 월요일을 0으로 센 요일
    let weekday = (jan4.ordinal() + 6) % 7;
    let week1_monday = jan4.ordinal() - weekday;
    // 그해에 53주가 있는지: 다음 해 1주의 월요일까지 날수로 본다
    let next_jan4 = Date::new(year + 1, 1, 4);
    let weeks = match next_jan4 {
        Some(n) => {
            let w = (n.ordinal() + 6) % 7;
            (n.ordinal() - w - week1_monday) / 7
        }
        None => 52,
    };
    if i64::from(week) > weeks {
        return None;
    }
    Date::from_ordinal(week1_monday + i64::from(week - 1) * 7 + i64::from(day - 1))
}

/// 이 기계의 시간대로 본 오늘.
pub fn today() -> Date {
    let now = jiff::Zoned::now();
    Date {
        year: i32::from(now.year()),
        month: u32::try_from(now.month()).unwrap_or(1),
        day: u32::try_from(now.day()).unwrap_or(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso(s: &str) -> Option<String> {
        Date::from_iso(s).map(|d| d.to_string())
    }

    #[test]
    fn reads_the_same_forms_as_python() {
        assert_eq!(iso("2026-12-01").as_deref(), Some("2026-12-01"));
        assert_eq!(iso("20261201").as_deref(), Some("2026-12-01"));
        assert_eq!(iso("2026-W01-1").as_deref(), Some("2025-12-29"));
        assert_eq!(iso("2026W011").as_deref(), Some("2025-12-29"));
        assert_eq!(iso("2026-W01").as_deref(), Some("2025-12-29"));
        assert_eq!(iso("2026-W53-1").as_deref(), Some("2026-12-28"));
        assert_eq!(iso("2026W53").as_deref(), Some("2026-12-28"));
        assert_eq!(iso("2025-W53-1"), None);
        assert_eq!(iso("2026-12-1"), None);
        assert_eq!(iso("2026-02-30"), None);
        assert_eq!(iso("0000-01-01"), None);
        assert_eq!(iso("2026-w01-1"), None);
        assert_eq!(iso("2026-W00-1"), None);
        assert_eq!(iso("２０２６-１２-０１"), None);
        assert_eq!(iso(" 2026-12-01"), None);
    }

    #[test]
    fn counts_days() {
        let a = Date::new(2026, 12, 19).unwrap();
        let b = Date::new(2026, 12, 1).unwrap();
        assert_eq!(a.days_since(&b), 18);
        assert_eq!(b.days_since(&a), -18);
    }
}
