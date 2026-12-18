//! 조건("속성<연산자>값")을 SQL의 WHERE 식과 묶을 값으로 바꾸는 순수 함수들.
//! SQL에는 스키마의 열 이름, 파생 속성의 식, `OPERATORS`의 연산자만 들어간다. 값은 늘 묶는 값(?)으로 넘긴다.

use std::collections::BTreeSet;

use jiff::Timestamp;

use crate::gofmt::quote;
use crate::schema::{aggregate_sql, Derived, Link, Object, Schema};
use crate::timeutil::{time_range, unix_milli, Clock};

/// 조건의 연산자다. `>=`를 `>`로 읽지 않게 긴 것부터 맞춘다.
pub const OPERATORS: [&str; 6] = [">=", "<=", "!=", "=", ">", "<"];

/// SQL에 묶는 값 하나.
#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    Int(i64),
    Float(f64),
    Text(String),
}

/// 조건 하나를 WHERE에 넣을 식과 묶을 값으로 바꾼 것이다.
#[derive(Debug, Clone, PartialEq)]
pub struct Filter {
    pub expr: String,
    pub args: Vec<Param>,
    /// 시각 속성을 `>=` `<=` `>` `<`로 견준 조건이면 그 속성이다. 첫 값이 밀리초다.
    pub time: Option<String>,
    /// `time`이 있을 때 그 순간부터(참)인지 그 순간 앞까지(거짓)인지.
    pub after: bool,
}

impl Filter {
    fn plain(expr: String, args: Vec<Param>) -> Filter {
        Filter {
            expr,
            args,
            time: None,
            after: false,
        }
    }
}

/// 조건에서 연산자 앞의 이름이다. 값에도 `.`이 들 수 있어 링크는 이 이름에서만 찾는다.
pub fn condition_name(c: &str) -> &str {
    match c.find(['!', '=', '<', '>']) {
        Some(i) => &c[..i],
        None => c,
    }
}

/// `"<시각 속성>-<시각 속성>:<단위>"`를 앞 시각, 뒤 시각, 단위의 초로 나눈다.
pub fn span(o: &Object, expr: &str) -> Result<(String, String, f64), String> {
    let (names, unit) = expr.split_once(':').unwrap_or((expr, ""));
    let parts = names.split_once('-');
    let Some((later, earlier)) =
        parts.filter(|(a, b)| o.times.iter().any(|t| t == a) && o.times.iter().any(|t| t == b))
    else {
        return Err(format!(
            "{}를 읽을 수 없습니다 (시각 속성({}) 둘을 -로 잇고 뒤에 :s, :m, :h, :d)",
            quote(expr),
            o.times.join(", ")
        ));
    };
    let size = match unit {
        "s" => 1.0,
        "m" => 60.0,
        "h" => 3600.0,
        "d" => 86400.0,
        _ => {
            return Err(format!(
                "{}: 단위를 :s, :m, :h, :d 가운데 하나로 적습니다",
                quote(expr)
            ));
        }
    };
    Ok((later.to_string(), earlier.to_string(), size))
}

fn parse_i64(s: &str) -> Option<i64> {
    s.parse::<i64>().ok()
}

/// Go `strconv.ParseFloat(s, 64)`에 가깝게 읽는다. 범위를 넘는 값은 오류다.
fn parse_f64(s: &str) -> Option<f64> {
    if s.is_empty() || s.contains('_') {
        return None;
    }
    let v: f64 = s.parse().ok()?;
    if v.is_infinite() && !s.to_ascii_lowercase().contains("inf") {
        return None;
    }
    Some(v)
}

fn empty_object() -> Object {
    Object::default()
}

/// 종류 `typ`의 `"속성<연산자>값"` 하나를 읽는다.
pub fn condition(
    s: &Schema,
    typ: &str,
    c: &str,
    clock: &Clock,
    now: Timestamp,
) -> Result<Filter, String> {
    let fallback = empty_object();
    let o = s.objects.get(typ).unwrap_or(&fallback);
    let i = c.find(['!', '=', '<', '>']);
    let j = i.and_then(|i| OPERATORS.iter().position(|op| c[i..].starts_with(op)));
    if let (Some(i), Some(j)) = (i, j) {
        if let Some(expr) = o.durations.get(&c[..i]) {
            return duration_filter(o, c, expr, OPERATORS[j], &c[i + OPERATORS[j].len()..]);
        }
    }
    let fields = o.fields();
    let (i, j) = match (i, j) {
        (Some(i), Some(j)) if fields.iter().any(|f| f == &c[..i]) => (i, j),
        _ => {
            return Err(format!(
                "조건 {}를 읽을 수 없습니다 ({} 뒤에 {}와 값)",
                quote(c),
                fields.join(", "),
                OPERATORS.join(", ")
            ));
        }
    };
    let name = &c[..i];
    let op = OPERATORS[j];
    let value = &c[i + op.len()..];
    if let Some(d) = o.derived_by(name) {
        // 파생 속성은 정수다. =와 !=는 글자로, 나머지는 정수와 견준다.
        // 값 없이 쓴 =와 !=는 시각 속성처럼 표에 빈 칸으로 찍히는지를 본다.
        let (expr, mut args) = derived_sql(s, typ, d, clock, now)?;
        if value.is_empty() && op == "=" {
            return Ok(Filter::plain(format!("{expr} IS NULL"), args));
        }
        if value.is_empty() && op == "!=" {
            return Ok(Filter::plain(format!("{expr} IS NOT NULL"), args));
        }
        match op {
            "=" => {
                args.push(Param::Text(value.to_string()));
                return Ok(Filter::plain(format!("CAST({expr} AS TEXT) = ?"), args));
            }
            "!=" => {
                args.push(Param::Text(value.to_string()));
                return Ok(Filter::plain(
                    format!("CAST({expr} AS TEXT) IS NOT ?"),
                    args,
                ));
            }
            _ => {}
        }
        let n = parse_i64(value).ok_or_else(|| {
            format!(
                "조건 {}: 수 {}를 읽을 수 없습니다 (3 같은 정수)",
                quote(c),
                quote(value)
            )
        })?;
        args.push(Param::Int(n));
        return Ok(Filter::plain(format!("{expr} {op} ?"), args));
    }
    // 시각 속성에 값 없이 쓴 =와 !=는 표에 빈 칸으로 찍히는지를 본다. 저널은 없는 시각을 NULL로도 0으로도 적는다.
    if value.is_empty() && (op == "=" || op == "!=") && o.times.iter().any(|t| t == name) {
        let tail = if op == "=" { "IS NULL" } else { "IS NOT NULL" };
        return Ok(Filter::plain(
            format!("NULLIF({name}, 0) {tail}"),
            Vec::new(),
        ));
    }
    match op {
        "=" => {
            return Ok(Filter::plain(
                format!("CAST({name} AS TEXT) = ?"),
                vec![Param::Text(value.to_string())],
            ));
        }
        "!=" => {
            // =의 여집합이다. IS NOT은 NULL도 값과 다르다고 본다
            return Ok(Filter::plain(
                format!("CAST({name} AS TEXT) IS NOT ?"),
                vec![Param::Text(value.to_string())],
            ));
        }
        _ => {}
    }
    // 견주는 뜻이 스키마에 적힌 속성만 받는다. 글자 속성은 "T-10"이 "T-2"보다 앞서서 받지 않는다.
    if o.numbers.iter().any(|n| n == name) {
        let n = parse_i64(value).ok_or_else(|| {
            format!(
                "조건 {}: 수 {}를 읽을 수 없습니다 (3 같은 정수)",
                quote(c),
                quote(value)
            )
        })?;
        return Ok(Filter::plain(format!("{name} {op} ?"), vec![Param::Int(n)]));
    }
    if !o.times.iter().any(|t| t == name) {
        let both: Vec<String> = o.times.iter().chain(o.numbers.iter()).cloned().collect();
        return Err(format!(
            "조건 {}: {op}는 시각 속성과 숫자 속성({})에만 씁니다",
            quote(c),
            both.join(", ")
        ));
    }
    let Some((from, to)) = time_range(clock, value, now) else {
        return Err(format!(
            "조건 {}: 시각 {}를 읽을 수 없습니다 (2026-12-01, 2026-12-01T09:00, 2026-12-01T09:00:00, 2026-12-01T09:00:00+09:00, 7d 같은 날수, 또는 4w 같은 주의 수)",
            quote(c),
            quote(value)
        ));
    };
    // 값이 가리키는 구간을 통째로 넣거나 뺀다. <=는 구간의 끝까지, >는 구간이 끝난 뒤부터다.
    // 0으로 적힌 없는 시각은 NULL처럼 어느 쪽에도 맞지 않게 한다.
    let column = format!("NULLIF({name}, 0)");
    let (ms, after, cmp) = match op {
        ">=" => (unix_milli(from), true, ">="),
        ">" => (unix_milli(to), true, ">="),
        "<=" => (unix_milli(to), false, "<"),
        _ => (unix_milli(from), false, "<"),
    };
    Ok(Filter {
        expr: format!("{column} {cmp} ?"),
        args: vec![Param::Int(ms)],
        time: Some(name.to_string()),
        after,
    })
}

/// 계산 속성(두 시각의 차이)의 크기 비교 하나를 읽는다. 값은 정수나 소수다.
fn duration_filter(
    o: &Object,
    c: &str,
    expr: &str,
    op: &str,
    value: &str,
) -> Result<Filter, String> {
    if op == "=" || op == "!=" {
        return Err(format!(
            "조건 {}: 계산 속성은 >=, <=, >, <로만 견줍니다",
            quote(c)
        ));
    }
    let n = parse_f64(value).ok_or_else(|| {
        format!(
            "조건 {}: 수 {}를 읽을 수 없습니다 (48이나 1.5 같은 수)",
            quote(c),
            quote(value)
        )
    })?;
    let (later, earlier, size) = span(o, expr)?;
    let diff = format!("(NULLIF({later}, 0) / 1000 - NULLIF({earlier}, 0) / 1000) / {size:.1}");
    Ok(Filter::plain(
        format!("{diff} {op} ?"),
        vec![Param::Float(n)],
    ))
}

/// 조건 목록의 `@이름`을 그 묶음의 조건들로 바꾼다. 묶음 안에는 다른 묶음이 없다.
pub fn expand_segments(
    o: &Object,
    typ: &str,
    conditions: &[String],
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for c in conditions {
        let Some(name) = c.strip_prefix('@') else {
            out.push(c.clone());
            continue;
        };
        match o.segments.get(name) {
            Some(seg) => out.extend(seg.iter().cloned()),
            None => {
                return Err(format!(
                    "조건 {}: {typ}의 조건 묶음이 아닙니다 ({})",
                    quote(c),
                    o.segments.keys().cloned().collect::<Vec<_>>().join(", ")
                ));
            }
        }
    }
    Ok(out)
}

/// 종류 `typ`의 조건들을 읽는다. `run.outcome=escalated`처럼 이름 앞에 종류와 `.`을 붙인 조건은
/// 링크로 이어진 그 종류의 객체에 건다. 같은 종류에 건 조건은 식 하나로 묶고 링크 조건은 점이 없는 조건들 뒤에 온다.
pub fn filters(
    s: &Schema,
    typ: &str,
    conditions: &[String],
    clock: &Clock,
    now: Timestamp,
) -> Result<Vec<Filter>, String> {
    let fallback = empty_object();
    let o = s.objects.get(typ).unwrap_or(&fallback);
    let expanded = expand_segments(o, typ, conditions)?;
    let mut out = Vec::new();
    let mut others: Vec<String> = Vec::new();
    let mut linked: Vec<(String, Vec<String>)> = Vec::new();
    for c in &expanded {
        if let Some((other, _)) = condition_name(c).split_once('.') {
            match linked.iter_mut().find(|(k, _)| k == other) {
                Some((_, list)) => list.push(c.clone()),
                None => {
                    others.push(other.to_string());
                    linked.push((other.to_string(), vec![c.clone()]));
                }
            }
            continue;
        }
        out.push(condition(s, typ, c, clock, now)?);
    }
    for other in &others {
        let conds = linked
            .iter()
            .find(|(k, _)| k == other)
            .map(|(_, v)| v.as_slice())
            .unwrap_or(&[]);
        out.push(link_filter(s, typ, other, conds, clock, now)?);
    }
    Ok(out)
}

/// 종류 `other`에 건 조건들(앞에 `other.`가 붙은 채)을, 그 조건에 모두 맞는 이어진 `other` 객체가 있는지 보는 식으로 바꾼다.
/// 링크는 한 번만 건넌다. 이어진 객체의 시각 조건은 이 종류의 시각이 아니므로 `time`을 두지 않는다.
fn link_filter(
    s: &Schema,
    typ: &str,
    other: &str,
    conditions: &[String],
    clock: &Clock,
    now: Timestamp,
) -> Result<Filter, String> {
    let mut found: Vec<&Link> = Vec::new();
    let mut near: Vec<String> = Vec::new();
    for l in &s.links {
        if l.from == typ {
            near.push(l.to.clone());
        } else if l.to == typ {
            near.push(l.from.clone());
        } else {
            continue;
        }
        if l.from == other || l.to == other {
            found.push(l);
        }
    }
    near.sort();
    near.dedup();
    if found.len() != 1 {
        let reason = if found.len() > 1 {
            "링크가 둘 이상이라 어느 것인지 모릅니다"
        } else {
            "링크로 이어진 종류가 아닙니다"
        };
        let first = conditions.first().map_or("", String::as_str);
        return Err(format!(
            "조건 {}: {other}는 {typ}와 {reason} ({})",
            quote(first),
            near.join(", ")
        ));
    }
    let fallback = empty_object();
    let target = s.objects.get(other).unwrap_or(&fallback);
    let mut wheres = Vec::new();
    let mut args = Vec::new();
    for c in conditions {
        let inner = c.strip_prefix(&format!("{other}.")).unwrap_or(c);
        if condition_name(inner).contains('.') {
            return Err(format!("조건 {}: 링크는 한 번만 건넙니다", quote(c)));
        }
        let f = condition(s, other, inner, clock, now)
            .map_err(|e| format!("조건 {}: {other}의 {e}", quote(c)))?;
        wheres.push(f.expr);
        args.extend(f.args);
    }
    let l = found[0];
    let clause = wheres.join(" AND ");
    if l.from == typ {
        // 이 객체의 열이 가리키는 객체의 key다
        return Ok(Filter::plain(
            format!(
                "{} IN (SELECT {} FROM {} WHERE {clause})",
                l.column, target.key, target.table
            ),
            args,
        ));
    }
    // 이어진 객체의 열이 이 객체의 key를 가리킨다
    let o = s.objects.get(typ).unwrap_or(&fallback);
    Ok(Filter::plain(
        format!(
            "{} IN (SELECT {} FROM {} WHERE {clause})",
            o.key, l.column, target.table
        ),
        args,
    ))
}

/// 종류 `typ`의 파생 속성 `d`를 그 객체마다 값 하나를 내는 상관 부분 질의로 바꾼다.
pub fn derived_sql(
    s: &Schema,
    typ: &str,
    d: &Derived,
    clock: &Clock,
    now: Timestamp,
) -> Result<(String, Vec<Param>), String> {
    let fallback = empty_object();
    let o = s.objects.get(typ).unwrap_or(&fallback);
    let target = s.objects.get(&d.of).unwrap_or(&fallback);
    let l = s.inward(typ, &d.of)?;
    let mut read: BTreeSet<String> = BTreeSet::new();
    read.insert(d.property.clone());
    for c in &d.where_ {
        let name = condition_name(c);
        if let Some(expr) = target.durations.get(name) {
            // 스키마 확인이 읽어 본 식
            if let Ok((later, earlier, _)) = span(target, expr) {
                read.insert(later);
                read.insert(earlier);
            }
        }
        read.insert(name.to_string());
    }
    let mut cols = vec![format!("d.{} AS {}", target.key, target.key)];
    for p in &target.properties {
        if read.contains(p) {
            cols.push(format!("MAX(d.{p}) AS {p}"));
        }
    }
    let objects = format!(
        "SELECT {} FROM {} AS d WHERE d.{} = {}.{} GROUP BY d.{}",
        cols.join(", "),
        target.table,
        l.column,
        o.table,
        o.key,
        target.key
    );
    let column = if d.property.is_empty() {
        &target.key
    } else {
        &d.property
    };
    let mut wheres = Vec::new();
    let mut args = Vec::new();
    for c in &d.where_ {
        let f = condition(s, &d.of, c, clock, now)?;
        wheres.push(f.expr);
        args.extend(f.args);
    }
    let clause = if wheres.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", wheres.join(" AND "))
    };
    let agg = aggregate_sql(&d.agg, column).unwrap_or_default();
    Ok((format!("(SELECT {agg} FROM ({objects}){clause})"), args))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::parse_text;

    const TEXT: &str = "objects:
  task: {table: runs, key: task_id, properties: [title], derived: [{name: runs, of: run, agg: count}]}
  run:
    table: runs
    key: id
    properties: [task_id, outcome, attempts, settled, settled_at, ended_at, started_at]
    times: [settled_at, ended_at, started_at]
    numbers: [attempts]
    derived:
      - {name: failed, of: step, agg: count, where: [ok=0]}
    durations: {review_h: settled_at-ended_at:h}
    segments: {waiting: [outcome=published, settled_at=]}
  step: {table: steps, key: id, properties: [run_id, ok, name]}
links:
  - {name: task, from: run, column: task_id, to: task}
  - {name: run, from: step, column: run_id, to: run}
";

    fn schema() -> Schema {
        parse_text(TEXT).unwrap()
    }

    fn clock() -> Clock {
        Clock::with_tz("Asia/Seoul")
    }

    fn now() -> Timestamp {
        "2026-12-09T06:30:00Z".parse().unwrap()
    }

    fn cond(typ: &str, c: &str) -> Result<Filter, String> {
        condition(&schema(), typ, c, &clock(), now())
    }

    #[test]
    fn equality_and_inequality_compare_text() {
        let f = cond("run", "outcome=escalated").unwrap();
        assert_eq!(f.expr, "CAST(outcome AS TEXT) = ?");
        assert_eq!(f.args, vec![Param::Text("escalated".into())]);
        let f = cond("run", "outcome!=").unwrap();
        assert_eq!(f.expr, "CAST(outcome AS TEXT) IS NOT ?");
        assert_eq!(f.args, vec![Param::Text(String::new())]);
    }

    #[test]
    fn empty_time_value_checks_null_or_zero() {
        assert_eq!(
            cond("run", "settled_at=").unwrap().expr,
            "NULLIF(settled_at, 0) IS NULL"
        );
        assert_eq!(
            cond("run", "settled_at!=").unwrap().expr,
            "NULLIF(settled_at, 0) IS NOT NULL"
        );
    }

    #[test]
    fn numbers_need_integers() {
        let f = cond("run", "attempts>=2").unwrap();
        assert_eq!(
            (f.expr.as_str(), f.args.clone()),
            ("attempts >= ?", vec![Param::Int(2)])
        );
        assert_eq!(
            cond("run", "attempts>=x").unwrap_err(),
            "조건 \"attempts>=x\": 수 \"x\"를 읽을 수 없습니다 (3 같은 정수)"
        );
        assert!(cond("run", "outcome>=x").unwrap_err().contains(
            "시각 속성과 숫자 속성(settled_at, ended_at, started_at, attempts)에만 씁니다"
        ));
    }

    #[test]
    fn time_comparisons_cover_their_range() {
        let ge = cond("run", "started_at>=2026-12-01").unwrap();
        let gt = cond("run", "started_at>2026-12-01").unwrap();
        let le = cond("run", "started_at<=2026-12-01").unwrap();
        let lt = cond("run", "started_at<2026-12-01").unwrap();
        let ms = |f: &Filter| match f.args[0] {
            Param::Int(n) => n,
            _ => panic!(),
        };
        assert_eq!(ms(&ge), ms(&lt));
        assert_eq!(ms(&gt), ms(&le));
        assert_eq!(ms(&gt) - ms(&ge), 86_400_000);
        assert!(ge.after && gt.after && !le.after && !lt.after);
        assert_eq!(ge.time.as_deref(), Some("started_at"));
        assert!(lt.expr.ends_with("< ?") && ge.expr.ends_with(">= ?"));
    }

    #[test]
    fn bad_time_value_lists_formats() {
        let e = cond("run", "started_at>=어제").unwrap_err();
        assert!(
            e.starts_with(
                "조건 \"started_at>=어제\": 시각 \"어제\"를 읽을 수 없습니다 (2026-12-01,"
            ),
            "{e}"
        );
    }

    #[test]
    fn unknown_name_lists_fields_and_operators() {
        let e = cond("task", "nope=1").unwrap_err();
        assert_eq!(e, "조건 \"nope=1\"를 읽을 수 없습니다 (task_id, title, runs 뒤에 >=, <=, !=, =, >, <와 값)");
        assert!(cond("task", "title").is_err());
        assert!(cond("task", "title!1").is_err());
    }

    #[test]
    fn derived_conditions() {
        let f = cond("task", "runs>=2").unwrap();
        assert!(f.expr.starts_with("(SELECT COUNT(DISTINCT id) FROM (SELECT d.id AS id FROM runs AS d WHERE d.task_id = runs.task_id GROUP BY d.id)) >= ?"), "{}", f.expr);
        assert_eq!(f.args, vec![Param::Int(2)]);
        assert!(cond("task", "runs=").unwrap().expr.ends_with(" IS NULL"));
        assert!(cond("task", "runs=1").unwrap().expr.starts_with("CAST("));
        assert!(cond("task", "runs>=x")
            .unwrap_err()
            .contains("수 \"x\"를 읽을 수 없습니다"));
    }

    #[test]
    fn duration_conditions() {
        let f = cond("run", "review_h>48").unwrap();
        assert_eq!(
            f.expr,
            "(NULLIF(settled_at, 0) / 1000 - NULLIF(ended_at, 0) / 1000) / 3600.0 > ?"
        );
        assert_eq!(f.args, vec![Param::Float(48.0)]);
        assert!(cond("run", "review_h=48")
            .unwrap_err()
            .contains("계산 속성은 >=, <=, >, <로만 견줍니다"));
        assert!(cond("run", "review_h>x")
            .unwrap_err()
            .contains("48이나 1.5 같은 수"));
        assert_eq!(
            cond("run", "review_h>1.5").unwrap().args,
            vec![Param::Float(1.5)]
        );
    }

    #[test]
    fn segments_expand_in_place() {
        let s = schema();
        let o = &s.objects["run"];
        let got = expand_segments(o, "run", &["@waiting".into(), "bug=1".into()]).unwrap();
        assert_eq!(got, vec!["outcome=published", "settled_at=", "bug=1"]);
        let e = expand_segments(o, "run", &["@nope".into()]).unwrap_err();
        assert_eq!(e, "조건 \"@nope\": run의 조건 묶음이 아닙니다 (waiting)");
    }

    #[test]
    fn linked_conditions_share_one_subquery() {
        let s = schema();
        let fs = filters(
            &s,
            "run",
            &[
                "step.name=verify".into(),
                "step.ok=0".into(),
                "outcome=x".into(),
            ],
            &clock(),
            now(),
        )
        .unwrap();
        assert_eq!(fs.len(), 2);
        assert_eq!(fs[0].expr, "CAST(outcome AS TEXT) = ?");
        assert_eq!(
            fs[1].expr,
            "id IN (SELECT run_id FROM steps WHERE CAST(name AS TEXT) = ? AND CAST(ok AS TEXT) = ?)"
        );
        assert_eq!(fs[1].time, None);
    }

    #[test]
    fn linked_condition_errors() {
        let s = schema();
        let f = |c: &str| filters(&s, "run", &[c.to_string()], &clock(), now()).unwrap_err();
        assert_eq!(
            f("nope.x=1"),
            "조건 \"nope.x=1\": nope는 run와 링크로 이어진 종류가 아닙니다 (step, task)"
        );
        assert!(f("step.nope=1")
            .starts_with("조건 \"step.nope=1\": step의 조건 \"nope=1\"를 읽을 수 없습니다"));
        assert!(f("step.run.x=1").contains("링크는 한 번만 건넙니다"));
    }

    #[test]
    fn condition_name_stops_at_operator() {
        assert_eq!(condition_name("run.outcome=a.b"), "run.outcome");
        assert_eq!(condition_name("x"), "x");
        assert_eq!(condition_name("a>=1"), "a");
    }

    #[test]
    fn span_validates_names_and_unit() {
        let s = schema();
        let o = &s.objects["run"];
        assert_eq!(
            span(o, "settled_at-ended_at:h").unwrap(),
            ("settled_at".into(), "ended_at".into(), 3600.0)
        );
        assert!(span(o, "settled_at-nope:h").is_err());
        assert!(span(o, "settled_at-ended_at")
            .unwrap_err()
            .contains("단위를 :s, :m, :h, :d"));
        assert!(span(o, "ended_at").is_err());
    }
}
