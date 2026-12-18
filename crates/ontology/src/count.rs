//! count의 세기와 표 모양을 정하는 순수 함수들. 저널을 열지 않는다.

use jiff::civil::Date;

use crate::gofmt::round_half_away;
use crate::timeutil::{date_text, next_period};

/// 열마다의 값 하나씩과, 그 값들을 가진 객체의 수다.
/// `measures`는 `-stat`으로 셌을 때 그 객체들이 가진 요약할 값이고 값이 빈 객체는 들지 않는다.
/// `matches`는 `-ratio`로 셌을 때 그 객체들 가운데 조건에도 맞는 수다.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tally {
    pub values: Vec<String>,
    pub count: i64,
    pub measures: Vec<f64>,
    pub matches: i64,
}

impl Tally {
    /// 최소, 중앙값, 최대, 합. 값이 짝수 개면 중앙값은 가운데 둘의 평균이고 넷 모두 소수 첫째 자리까지 반올림한다.
    /// 값이 없으면 `None`이다.
    pub fn summary(&self) -> Option<[f64; 4]> {
        if self.measures.is_empty() {
            return None;
        }
        let mut sorted = self.measures.clone();
        sorted.sort_by(f64::total_cmp);
        let n = sorted.len();
        let median = if n.is_multiple_of(2) {
            (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
        } else {
            sorted[n / 2]
        };
        let total: f64 = sorted.iter().sum();
        let raw = [sorted[0], median, sorted[n - 1], total];
        // 0을 더해 -0을 0으로 찍는다
        Some(raw.map(|v| round_half_away(v * 10.0) / 10.0 + 0.0))
    }
}

/// 줄을 값의 순서로 늘어놓고 값이 같은 줄의 수를 더해 한 줄로 만든다.
pub fn merge(mut rows: Vec<Tally>) -> Vec<Tally> {
    rows.sort_by(|a, b| a.values.cmp(&b.values));
    let mut out: Vec<Tally> = Vec::with_capacity(rows.len());
    for r in rows {
        match out.last_mut() {
            Some(last) if last.values == r.values => {
                last.count += r.count;
                last.matches += r.matches;
                last.measures.extend(r.measures);
            }
            _ => out.push(r),
        }
    }
    out
}

/// 객체를 열들의 값별로 센 결과다.
#[derive(Debug, Clone, Default)]
pub struct Counted {
    /// 명령에 적은 그대로의 열. `outcome`, `started_at:week`.
    pub columns: Vec<String>,
    /// 값의 순서. 같은 값은 한 줄이다.
    pub tallies: Vec<Tally>,
    /// 열 하나를 날, 주, 달로 묶었으면 그 단위. 아니면 빈 글자다.
    pub unit: String,
    /// 묶은 열의 자리.
    pub at: usize,
    /// 수가 0이어도 줄을 내는 첫 묶음. 조건이 시작을 정하지 않았으면 `None`이다.
    pub from: Option<Date>,
    /// 수가 0이어도 줄을 내는 끝 묶음.
    pub to: Option<Date>,
    /// 객체가 있는 가장 앞의 묶음.
    pub first: Option<Date>,
}

impl Counted {
    /// 다른 저널에서 같은 명령으로 센 결과를 더한다. 묶음 설정은 마지막으로 더한 쪽을 따른다.
    pub fn add(&mut self, other: Counted) {
        let mut all = std::mem::take(&mut self.tallies);
        all.extend(other.tallies.clone());
        let mut next = other;
        next.tallies = merge(all);
        if next.first.is_none() || (self.first.is_some() && self.first < next.first) {
            next.first = self.first;
        }
        *self = next;
    }

    /// 찍을 순서의 줄이다. 많은 값부터, 수가 같으면 값의 순서다.
    /// 날, 주, 달로 묶었으면 값의 순서 그대로이고 구간 안에서 객체가 없는 묶음도 수 0으로 낸다.
    pub fn ordered(&self) -> Vec<Tally> {
        let mut out = self.tallies.clone();
        if self.unit.is_empty() {
            out.sort_by_key(|t| std::cmp::Reverse(t.count));
            return out;
        }
        // 조건이 시작을 정하지 않았으면 객체가 있는 첫 묶음부터 채운다
        let Some(from) = self.from.or(self.first) else {
            return out;
        };
        // 0인 줄은 결과에 나온 다른 열의 값들마다 낸다. 시각이 빈 객체는 어느 묶음에도 들지 않는다
        let mut others = Vec::new();
        for t in &self.tallies {
            if !t.values[self.at].is_empty() {
                let mut rest = t.values.clone();
                rest[self.at] = String::new();
                others.push(Tally {
                    values: rest,
                    ..Tally::default()
                });
            }
        }
        let mut others = merge(others);
        if self.columns.len() == 1 {
            // 다른 열이 없으면 객체가 하나도 없어도 묶음마다 한 줄이다
            others = vec![Tally {
                values: vec![String::new()],
                ..Tally::default()
            }];
        }
        let Some(to) = self.to else {
            return out;
        };
        let mut p = from;
        loop {
            if p > to {
                break;
            }
            for t in &others {
                let mut values = t.values.clone();
                values[self.at] = date_text(p);
                out.push(Tally {
                    values,
                    ..Tally::default()
                });
            }
            match next_period(p, &self.unit) {
                Some(n) => p = n,
                None => break,
            }
        }
        merge(out)
    }

    /// `ordered`가 돌려준 줄마다 앞 묶음의 수를 뺀 값을 같은 자리에 돌려준다.
    /// 앞 묶음은 묶은 열 밖의 값이 같고 묶음이 하나 앞인 줄이다. 구간의 첫 묶음과 묶은 칸이 빈 줄은 빈 글자다.
    pub fn deltas(&self, rows: &[Tally]) -> Vec<String> {
        let mut out = vec![String::new(); rows.len()];
        if self.unit.is_empty() {
            return out;
        }
        let mut prev: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
        for (i, t) in rows.iter().enumerate() {
            if t.values[self.at].is_empty() {
                continue;
            }
            let mut rest = t.values.clone();
            rest[self.at] = String::new();
            let key = rest.join("\0");
            if let Some(n) = prev.get(&key) {
                out[i] = (t.count - n).to_string();
            }
            prev.insert(key, t.count);
        }
        out
    }
}

/// 마지막 값을 뺀 나머지 값이 같은 줄들을 한 줄로 모으고 줄마다 `heads`의 값별 수를 늘어놓는다. 짝이 없는 칸은 0이다.
fn spread_counts(tallies: &[Tally], heads: &[String]) -> (Vec<Vec<String>>, Vec<Vec<i64>>) {
    let rest = |t: &Tally| t.values[..t.values.len() - 1].to_vec();
    let mut sorted: Vec<&Tally> = tallies.iter().collect();
    sorted.sort_by_key(|t| rest(t));
    let mut rests: Vec<Vec<String>> = Vec::new();
    let mut counts: Vec<Vec<i64>> = Vec::new();
    for (i, t) in sorted.iter().enumerate() {
        if i == 0 || rest(sorted[i - 1]) != rest(t) {
            rests.push(rest(t));
            counts.push(vec![0; heads.len()]);
        }
        if let Some(last) = t.values.last() {
            if let Some(idx) = heads.iter().position(|h| h == last) {
                if let Some(row) = counts.last_mut() {
                    row[idx] = t.count;
                }
            }
        }
    }
    (rests, counts)
}

/// 나머지 값 뒤에 수를 칸으로 늘어놓는다.
pub fn spread(tallies: &[Tally], heads: &[String]) -> Vec<Vec<String>> {
    let (rests, counts) = spread_counts(tallies, heads);
    rests
        .into_iter()
        .zip(counts)
        .map(|(mut rest, row)| {
            rest.extend(row.iter().map(i64::to_string));
            rest
        })
        .collect()
}

/// 나머지 값 뒤에 그 줄의 합을, 그 뒤에 칸마다 합에 대한 백분율을 정수로 반올림해 늘어놓는다.
/// 합이 0인 줄의 백분율 칸은 빈 칸이다. 반올림 때문에 한 줄의 백분율을 더해도 100이 아닐 수 있다.
pub fn shares(tallies: &[Tally], heads: &[String]) -> Vec<Vec<String>> {
    let (rests, counts) = spread_counts(tallies, heads);
    rests
        .into_iter()
        .zip(counts)
        .map(|(mut rest, row)| {
            let total: i64 = row.iter().sum();
            rest.push(total.to_string());
            for n in row {
                rest.push(percent(n, total));
            }
            rest
        })
        .collect()
}

/// 백분율을 정수로 반올림해 `%`를 붙인다. 분모가 0이면 빈 칸이다.
pub fn percent(n: i64, total: i64) -> String {
    if total > 0 {
        format!(
            "{}%",
            round_half_away(100.0 * n as f64 / total as f64) as i64
        )
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(values: &[&str], count: i64) -> Tally {
        Tally {
            values: values.iter().map(|s| s.to_string()).collect(),
            count,
            ..Tally::default()
        }
    }

    fn d(s: &str) -> Date {
        s.parse().unwrap()
    }

    fn weekly(tallies: Vec<Tally>, columns: &[&str], at: usize) -> Counted {
        Counted {
            columns: columns.iter().map(|s| s.to_string()).collect(),
            tallies,
            unit: "week".into(),
            at,
            from: None,
            to: Some(d("2026-12-07")),
            first: Some(d("2026-11-23")),
        }
    }

    #[test]
    fn summary_rounds_and_takes_median() {
        let x = Tally {
            measures: vec![3.0, 1.0, 2.0, 10.0],
            ..Tally::default()
        };
        assert_eq!(x.summary().unwrap(), [1.0, 2.5, 10.0, 16.0]);
        let y = Tally {
            measures: vec![0.04, 0.06],
            ..Tally::default()
        };
        assert_eq!(y.summary().unwrap(), [0.0, 0.1, 0.1, 0.1]);
        assert!(Tally::default().summary().is_none());
        let z = Tally {
            measures: vec![-0.04],
            ..Tally::default()
        };
        assert_eq!(z.summary().unwrap()[0].to_string(), "0");
    }

    #[test]
    fn merge_adds_equal_rows_in_value_order() {
        let got = merge(vec![t(&["b"], 1), t(&["a"], 2), t(&["b"], 4)]);
        assert_eq!(got, vec![t(&["a"], 2), t(&["b"], 5)]);
    }

    #[test]
    fn plain_count_sorts_by_count_then_value() {
        let c = Counted {
            columns: vec!["outcome".into()],
            tallies: vec![t(&["a"], 1), t(&["b"], 3), t(&["c"], 3)],
            ..Counted::default()
        };
        let v: Vec<_> = c.ordered().iter().map(|x| x.values[0].clone()).collect();
        assert_eq!(v, vec!["b", "c", "a"]);
    }

    #[test]
    fn grouped_count_fills_empty_periods_with_zero() {
        let c = weekly(
            vec![t(&["2026-11-23"], 2), t(&["2026-12-07"], 1)],
            &["started_at:week"],
            0,
        );
        let rows = c.ordered();
        let got: Vec<_> = rows
            .iter()
            .map(|r| (r.values[0].as_str(), r.count))
            .collect();
        assert_eq!(
            got,
            vec![("2026-11-23", 2), ("2026-11-30", 0), ("2026-12-07", 1)]
        );
    }

    #[test]
    fn zero_rows_repeat_for_each_other_value() {
        let c = weekly(
            vec![t(&["2026-11-23", "a"], 1), t(&["2026-12-07", "b"], 1)],
            &["started_at:week", "outcome"],
            0,
        );
        let rows = c.ordered();
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[2].values, vec!["2026-11-30", "a"]);
        assert_eq!(rows[2].count, 0);
    }

    #[test]
    fn deltas_subtract_previous_period() {
        let c = weekly(
            vec![t(&["2026-11-23"], 2), t(&["2026-12-07"], 5)],
            &["started_at:week"],
            0,
        );
        let rows = c.ordered();
        assert_eq!(c.deltas(&rows), vec!["", "-2", "5"]);
    }

    #[test]
    fn spread_fills_missing_cells_with_zero() {
        let rows = vec![t(&["w1", "a"], 1), t(&["w1", "b"], 2), t(&["w2", "b"], 3)];
        let heads = vec!["a".to_string(), "b".to_string()];
        assert_eq!(
            spread(&rows, &heads),
            vec![vec!["w1", "1", "2"], vec!["w2", "0", "3"]]
        );
        assert_eq!(
            shares(&rows, &heads),
            vec![vec!["w1", "3", "33%", "67%"], vec!["w2", "3", "0%", "100%"]]
        );
    }

    #[test]
    fn percent_rounds_half_away_and_blanks_zero_total() {
        assert_eq!(percent(1, 8), "13%");
        assert_eq!(percent(1, 3), "33%");
        assert_eq!(percent(0, 0), "");
    }

    #[test]
    fn add_merges_and_keeps_earliest_first() {
        let mut a = Counted {
            tallies: vec![t(&["x"], 1)],
            first: Some(d("2026-01-05")),
            ..Counted::default()
        };
        let b = Counted {
            tallies: vec![t(&["x"], 2), t(&["y"], 1)],
            first: Some(d("2026-02-02")),
            unit: "week".into(),
            ..Counted::default()
        };
        a.add(b);
        assert_eq!(a.tallies, vec![t(&["x"], 3), t(&["y"], 1)]);
        assert_eq!(a.first, Some(d("2026-01-05")));
        assert_eq!(a.unit, "week");
    }
}
