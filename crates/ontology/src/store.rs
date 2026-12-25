//! 저널(SQLite)을 스키마대로 읽는다. 읽기 전용으로만 열고 쓰는 문장은 어디에도 없다.

use std::collections::BTreeMap;

use jiff::Timestamp;
use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, OpenFlags};

use crate::cond::{self, Filter, Param};
use crate::count::{merge, Counted, Tally};
use crate::gofmt::{quote, sprint_float};
use crate::schema::{Object, Schema};
use crate::timeutil::{date_text, from_millis, parse_rfc3339, period, Clock};

/// 객체 하나다. `values`는 스키마의 properties 순서다.
/// `derived`는 count가 열과 `-stat`에 쓰는 파생 속성만 계산해 든 값이다.
#[derive(Debug, Clone, Default)]
pub struct Instance {
    pub key: String,
    pub values: Vec<String>,
    pub derived: BTreeMap<String, String>,
}

impl Instance {
    /// 이름 하나의 값이다. `column`은 o의 key, 속성, 읽어 둔 파생 속성이어야 한다.
    pub fn value(&self, o: &Object, column: &str) -> String {
        if let Some(i) = o.properties.iter().position(|p| p == column) {
            return self.values.get(i).cloned().unwrap_or_default();
        }
        if o.derived_by(column).is_some() {
            return self.derived.get(column).cloned().unwrap_or_default();
        }
        self.key.clone()
    }
}

/// 객체에서 링크 하나를 따라간 결과다. `out`이면 이 객체가 가리키는 쪽이고 아니면 이 객체를 가리키는 쪽이다.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Related {
    pub link: String,
    pub out: bool,
    #[serde(rename = "type")]
    pub kind: String,
    pub keys: Vec<String>,
}

/// SQLite의 결과 코드 글자(`sqlite3_errstr`)다. 큰 코드는 앞 8비트(기본 코드)로 본다.
fn errstr(code: i32) -> &'static str {
    match code & 0xff {
        1 => "SQL logic error",
        3 => "access permission denied",
        4 => "query aborted",
        5 => "database is locked",
        6 => "database table is locked",
        7 => "out of memory",
        8 => "attempt to write a readonly database",
        9 => "interrupted",
        10 => "disk I/O error",
        11 => "database disk image is malformed",
        12 => "unknown operation",
        13 => "database or disk is full",
        14 => "unable to open database file",
        15 => "locking protocol",
        17 => "database schema has changed",
        18 => "string or blob too big",
        19 => "constraint failed",
        20 => "datatype mismatch",
        21 => "bad parameter or other API misuse",
        22 => "large file support is disabled",
        23 => "authorization denied",
        25 => "column index out of range",
        26 => "file is not a database",
        27 => "notification message",
        28 => "warning message",
        100 => "another row available",
        101 => "no more rows available",
        _ => "unknown error",
    }
}

/// SQLite 오류를 Go의 `modernc.org/sqlite`가 찍는 글자로 바꾼다: `<코드 설명>: <메시지> (<코드>)`.
pub fn db_err(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(f, msg) => coded(f.extended_code.get(), msg.as_deref()),
        // 문장을 읽다 난 오류는 문장과 자리가 따로 실려 온다. 메시지만 쓴다
        rusqlite::Error::SqlInputError { error, msg, .. } => {
            coded(error.extended_code.get(), Some(msg))
        }
        rusqlite::Error::QueryReturnedNoRows => "sql: no rows in result set".to_string(),
        other => other.to_string(),
    }
}

/// `<코드 설명>: <메시지> (<코드>)`. 메시지가 코드 설명과 같거나 없으면 한 번만 쓴다.
fn coded(code: i32, msg: Option<&str>) -> String {
    let s = errstr(code);
    match msg {
        Some(m) if m != s => format!("{s}: {m} ({code})"),
        _ => format!("{s} ({code})"),
    }
}

/// 파일을 여는 단계의 오류. rusqlite가 경로를 덧붙이므로 코드 설명만 쓴다.
fn open_err(e: &rusqlite::Error) -> String {
    match e {
        // 열 때의 오류는 확장 코드 없이 기본 코드로 나온다
        rusqlite::Error::SqliteFailure(f, _) => coded(f.extended_code.get() & 0xff, None),
        other => db_err(other),
    }
}

fn to_value(p: &Param) -> Value {
    match p {
        Param::Int(n) => Value::Integer(*n),
        Param::Float(f) => Value::Real(*f),
        Param::Text(s) => Value::Text(s.clone()),
    }
}

/// key로 묶은 객체를 읽는 문장이다. 같은 key의 행이 여럿이면 속성마다 가장 큰 값을 쓴다.
pub fn select_sql(o: &Object, where_: &str) -> String {
    let mut cols = vec![format!("CAST({} AS TEXT)", o.key)];
    cols.extend(o.properties.iter().map(|p| format!("MAX({p})")));
    format!(
        "SELECT {} FROM {}{where_} GROUP BY {} ORDER BY {}",
        cols.join(", "),
        o.table,
        o.key,
        o.key
    )
}

/// 저널 한 줄의 값을 표에 찍을 글자로 바꾼다. 시각 속성의 정수는 이 기계의 시간대로 찍고, 0은 없는 시각이라 빈 글자다.
fn format_value(v: ValueRef<'_>, is_time: bool, clock: &Clock) -> String {
    match v {
        ValueRef::Null => String::new(),
        ValueRef::Integer(x) => {
            if !is_time {
                x.to_string()
            } else if x == 0 {
                String::new()
            } else {
                clock.format_millis(x)
            }
        }
        ValueRef::Real(f) => sprint_float(f),
        ValueRef::Text(b) | ValueRef::Blob(b) => String::from_utf8_lossy(b).into_owned(),
    }
}

/// 스키마대로 저장소를 읽는다.
pub struct Store<'a> {
    conn: Connection,
    pub schema: &'a Schema,
    clock: &'a Clock,
    now: Timestamp,
}

impl<'a> Store<'a> {
    /// SQLite 파일을 읽기 전용으로 연다. `now`는 조건의 상대 시각을 세는 기준이다.
    pub fn open(
        path: &str,
        schema: &'a Schema,
        clock: &'a Clock,
        now: Timestamp,
    ) -> Result<Store<'a>, String> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| format!("{path}: {}", open_err(&e)))?;
        // 열린 파일이 SQLite 저널인지 헤더를 읽어 본다
        conn.query_row("PRAGMA schema_version", [], |r| r.get::<_, i64>(0))
            .map_err(|e| format!("{path}: {}", db_err(&e)))?;
        Ok(Store {
            conn,
            schema,
            clock,
            now,
        })
    }

    fn object(&self, typ: &str) -> Result<&'a Object, String> {
        self.schema.objects.get(typ).ok_or_else(|| {
            format!(
                "객체 종류 {}를 모릅니다 ({})",
                quote(typ),
                self.schema.types().join(", ")
            )
        })
    }

    /// `where_`에 맞는 객체를 읽는다. `extra`는 속성 뒤에 더 읽을 식(파생 속성)이고 그 값이 `Instance::derived`에 `names`의 같은 자리 이름으로 든다.
    fn query(
        &self,
        o: &Object,
        names: &[String],
        extra: &[String],
        where_: &str,
        args: &[Param],
    ) -> Result<Vec<Instance>, String> {
        let mut q = select_sql(o, where_);
        if !extra.is_empty() {
            q = q.replacen(" FROM ", &format!(", {} FROM ", extra.join(", ")), 1);
        }
        let mut stmt = self.conn.prepare(&q).map_err(|e| db_err(&e))?;
        let values: Vec<Value> = args.iter().map(to_value).collect();
        let mut rows = stmt
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(|e| db_err(&e))?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(|e| db_err(&e))? {
            let key = match row.get_ref(0).map_err(|e| db_err(&e))? {
                ValueRef::Null => {
                    return Err(format!(
                        "sql: Scan error on column index 0, name \"CAST({} AS TEXT)\": converting NULL to string is unsupported",
                        o.key
                    ));
                }
                v => format_value(v, false, self.clock),
            };
            let mut in_ = Instance {
                key,
                values: Vec::with_capacity(o.properties.len()),
                derived: BTreeMap::new(),
            };
            for (i, p) in o.properties.iter().enumerate() {
                let v = row.get_ref(i + 1).map_err(|e| db_err(&e))?;
                in_.values
                    .push(format_value(v, o.times.contains(p), self.clock));
            }
            for (i, name) in names.iter().enumerate().take(extra.len()) {
                let v = row
                    .get_ref(o.properties.len() + 1 + i)
                    .map_err(|e| db_err(&e))?;
                in_.derived
                    .insert(name.clone(), format_value(v, false, self.clock));
            }
            out.push(in_);
        }
        Ok(out)
    }

    /// 스키마에 적힌 표와 열이 저장소에 실제로 있는지, 시각 속성과 숫자 속성이 정수로 선언된 열인지 본다.
    /// 문제가 여럿이면 줄바꿈으로 이은 글자다.
    pub fn check(&self) -> Result<(), String> {
        let mut problems: Vec<String> = Vec::new();
        for typ in self.schema.types() {
            let o = &self.schema.objects[&typ];
            if let Err(e) = self.query(o, &[], &[], " WHERE 0", &[]) {
                problems.push(format!("객체 {typ}: {e}"));
                continue;
            }
            for d in &o.derived {
                let r = cond::derived_sql(self.schema, &typ, d, self.clock, self.now).and_then(
                    |(expr, args)| {
                        self.query(o, std::slice::from_ref(&d.name), &[expr], " WHERE 0", &args)
                    },
                );
                if let Err(e) = r {
                    problems.push(format!("객체 {typ}: 파생 속성 {}: {e}", d.name));
                }
            }
            for (name, use_, columns) in [
                ("times", "시각으로 읽습니다", &o.times),
                ("numbers", "숫자로 견줍니다", &o.numbers),
            ] {
                for c in columns {
                    match self.declared_type(&o.table, c) {
                        Err(e) => problems.push(format!("객체 {typ}: {name}의 {c}: {e}")),
                        // SQLite는 선언에 INT가 든 열만 정수로 견준다. 글자 열은 "10"이 "9"보다 앞서고, 어떤 밀리초 수보다도 뒤다.
                        Ok(declared) if !declared.to_uppercase().contains("INT") => {
                            problems.push(format!(
                                "객체 {typ}: {name}의 {c}는 저널에서 {} 열입니다 (정수 열만 {use_})",
                                quote(&declared)
                            ));
                        }
                        Ok(_) => {}
                    }
                }
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("\n"))
        }
    }

    fn declared_type(&self, table: &str, column: &str) -> Result<String, String> {
        self.conn
            .query_row(
                "SELECT type FROM pragma_table_info(?) WHERE name = ?",
                [table, column],
                |r| r.get_ref(0).map(|v| format_value(v, false, self.clock)),
            )
            .map_err(|e| db_err(&e))
    }

    /// 조회를 틀리게 하지는 않지만 스키마를 고칠 거리를 돌려준다.
    /// 스키마의 어느 객체도 읽지 않는 열과, 이름이 `_at`으로 끝나는 정수 열인데 times에 없는 속성이다.
    pub fn notices(&self) -> Result<Vec<String>, String> {
        let mut notices = Vec::new();
        let mut tables: Vec<String> = Vec::new();
        let mut read: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut failed: BTreeMap<String, bool> = BTreeMap::new();
        for typ in self.schema.types() {
            let o = &self.schema.objects[&typ];
            if self.query(o, &[], &[], " WHERE 0", &[]).is_err() {
                failed.insert(o.table.clone(), true);
                continue;
            }
            if !read.contains_key(&o.table) {
                tables.push(o.table.clone());
            }
            read.entry(o.table.clone()).or_default().extend(o.columns());
            for p in &o.properties {
                if !p.ends_with("_at") || o.times.contains(p) {
                    continue;
                }
                let declared = self
                    .declared_type(&o.table, p)
                    .map_err(|e| format!("객체 {typ}: {p}: {e}"))?;
                if declared.to_uppercase().contains("INT") {
                    notices.push(format!(
                        "객체 {typ}, 속성 {p}: 이름이 _at으로 끝나는 정수 열인데 times에 없습니다"
                    ));
                }
            }
        }
        tables.sort();
        for table in tables {
            if failed.contains_key(&table) {
                continue;
            }
            for c in self.table_columns(&table)? {
                if !read[&table].contains(&c) {
                    notices.push(format!(
                        "표 {table}, 열 {c}: 어느 객체의 key나 속성도 아닙니다"
                    ));
                }
            }
        }
        Ok(notices)
    }

    /// 표의 열 이름을 선언 순서로 돌려준다.
    fn table_columns(&self, table: &str) -> Result<Vec<String>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT name FROM pragma_table_info(?) ORDER BY cid")
            .map_err(|e| db_err(&e))?;
        let mut rows = stmt.query([table]).map_err(|e| db_err(&e))?;
        let mut names = Vec::new();
        while let Some(row) = rows.next().map_err(|e| db_err(&e))? {
            names.push(format_value(
                row.get_ref(0).map_err(|e| db_err(&e))?,
                false,
                self.clock,
            ));
        }
        Ok(names)
    }

    /// 그 종류의 객체를 돌려준다. 조건은 모두 맞는 것만 고른다.
    pub fn list(&self, typ: &str, conditions: &[String]) -> Result<Vec<Instance>, String> {
        let o = self.object(typ)?;
        self.list_with(typ, o, conditions, &[])
            .map(|(items, _)| items)
    }

    /// 조건에 맞는 객체와, 그 조건들을 읽은 것을 돌려준다. `derived`는 객체마다 계산해 `Instance::derived`에 넣을 파생 속성의 이름이다.
    fn list_with(
        &self,
        typ: &str,
        o: &Object,
        conditions: &[String],
        derived: &[String],
    ) -> Result<(Vec<Instance>, Vec<Filter>), String> {
        let filters = cond::filters(self.schema, typ, conditions, self.clock, self.now)?;
        // 식의 ?가 where의 ?보다 앞이다
        let mut extra = Vec::new();
        let mut where_ = Vec::new();
        let mut args: Vec<Param> = Vec::new();
        for name in derived {
            if let Some(d) = o.derived_by(name) {
                let (expr, dargs) = cond::derived_sql(self.schema, typ, d, self.clock, self.now)?;
                extra.push(expr);
                args.extend(dargs);
            }
        }
        for f in &filters {
            where_.push(f.expr.clone());
            args.extend(f.args.clone());
        }
        let clause = if where_.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", where_.join(" AND "))
        };
        let items = self.query(o, derived, &extra, &clause, &args)?;
        Ok((items, filters))
    }

    /// 조건에 맞는 객체를 열들의 값별로 센다. 시각 속성 하나는 `started_at:week`처럼 날, 주, 달로 묶을 수 있다.
    pub fn count(
        &self,
        typ: &str,
        columns: &str,
        conditions: &[String],
    ) -> Result<Counted, String> {
        self.tally(typ, columns, "", "", conditions)
    }

    /// `count`처럼 세면서 줄마다 그 객체들이 가진 `stat`의 값을 모은다.
    pub fn measure(
        &self,
        typ: &str,
        columns: &str,
        stat: &str,
        conditions: &[String],
    ) -> Result<Counted, String> {
        self.tally(typ, columns, stat, "", conditions)
    }

    /// `count`처럼 세면서 줄마다 그 객체들 가운데 조건 `match_`에도 맞는 수를 센다.
    pub fn ratio(
        &self,
        typ: &str,
        columns: &str,
        match_: &str,
        conditions: &[String],
    ) -> Result<Counted, String> {
        self.tally(typ, columns, "", match_, conditions)
    }

    fn tally(
        &self,
        typ: &str,
        columns: &str,
        stat: &str,
        match_: &str,
        conditions: &[String],
    ) -> Result<Counted, String> {
        let o = self.object(typ)?;
        let reader = if stat.is_empty() {
            None
        } else {
            Some(Measure::new(o, stat)?)
        };
        let mut c = Counted {
            columns: columns.split(',').map(str::to_string).collect(),
            ..Counted::default()
        };
        let mut names = Vec::with_capacity(c.columns.len());
        for (i, column) in c.columns.clone().iter().enumerate() {
            let (name, unit) = match column.split_once(':') {
                Some((n, u)) => (n, Some(u)),
                None => (column.as_str(), None),
            };
            if !o.fields().iter().any(|f| f == name) {
                return Err(format!(
                    "{typ}에 열 {}가 없습니다 ({})",
                    quote(name),
                    o.fields().join(", ")
                ));
            }
            names.push(name.to_string());
            let Some(unit) = unit else { continue };
            if crate::timeutil::period_step(unit).is_none() || !o.times.iter().any(|t| t == name) {
                return Err(format!(
                    "열 {}를 읽을 수 없습니다 (시각 속성({}) 뒤에 :day, :week, :month)",
                    quote(column),
                    o.times.join(", ")
                ));
            }
            if !c.unit.is_empty() {
                return Err(format!(
                    "날, 주, 달로 묶는 열은 하나만 적습니다 ({}, {})",
                    c.columns[c.at], column
                ));
            }
            c.unit = unit.to_string();
            c.at = i;
            c.to = Some(period(self.clock, self.now, unit));
        }
        // 열과 -stat에 쓴 파생 속성만 계산한다
        let derived: Vec<String> = o
            .derived
            .iter()
            .filter(|d| names.contains(&d.name) || d.name == stat)
            .map(|d| d.name.clone())
            .collect();
        let (items, filters) = self.list_with(typ, o, conditions, &derived)?;
        let mut matched: Option<std::collections::BTreeSet<String>> = None;
        if !match_.is_empty() {
            let mut all = conditions.to_vec();
            all.push(match_.to_string());
            let (both, _) = self.list_with(typ, o, &all, &[])?;
            matched = Some(both.into_iter().map(|i| i.key).collect());
        }
        // 묶은 속성에 건 시각 조건이 0을 채울 구간을 정한다. 끝을 정한 조건이 없으면 지금까지다
        for f in &filters {
            if c.unit.is_empty() || f.time.as_deref() != Some(names[c.at].as_str()) {
                continue;
            }
            let Some(Param::Int(ms)) = f.args.first() else {
                continue;
            };
            let edge = from_millis(*ms);
            if f.after {
                let p = period(self.clock, edge, &c.unit);
                if c.from.is_none_or(|from| p > from) {
                    c.from = Some(p);
                }
            } else {
                let before = crate::timeutil::add_millis(edge, -1).unwrap_or(edge);
                let p = period(self.clock, before, &c.unit);
                if c.to.is_some_and(|to| p < to) {
                    c.to = Some(p);
                }
            }
        }
        let mut tallies = Vec::with_capacity(items.len());
        for in_ in &items {
            let mut values: Vec<String> = names.iter().map(|n| in_.value(o, n)).collect();
            if !c.unit.is_empty() && !values[c.at].is_empty() {
                // 속성 값은 표에 찍히는 글자다. 가리키는 때로 되돌려 묶는다
                let at = parse_rfc3339(self.clock, &values[c.at])
                    .map_err(|e| format!("{typ} {}의 {}: {e}", in_.key, names[c.at]))?;
                let p = period(self.clock, at, &c.unit);
                if c.first.is_none_or(|f| p < f) {
                    c.first = Some(p);
                }
                values[c.at] = date_text(p);
            }
            let mut t = Tally {
                values,
                count: 1,
                ..Tally::default()
            };
            if matched.as_ref().is_some_and(|m| m.contains(&in_.key)) {
                t.matches = 1;
            }
            if let Some(r) = &reader {
                if let Some(m) = r
                    .read(in_, o, self.clock)
                    .map_err(|e| format!("{typ} {}의 {stat}: {e}", in_.key))?
                {
                    t.measures = vec![m];
                }
            }
            tallies.push(t);
        }
        c.tallies = merge(tallies);
        Ok(c)
    }

    /// 객체 하나와, 링크로 이어진 객체의 key를 돌려준다.
    pub fn show(&self, typ: &str, key: &str) -> Result<(Instance, Vec<Related>), String> {
        let o = self.object(typ)?;
        let found = self.query(
            o,
            &[],
            &[],
            &format!(" WHERE {} = ?", o.key),
            &[Param::Text(key.to_string())],
        )?;
        let Some(first) = found.into_iter().next() else {
            return Err(format!("{typ} {}가 없습니다", quote(key)));
        };
        let mut related = Vec::new();
        for l in &self.schema.links {
            if l.from == typ {
                related.push(Related {
                    link: l.name.clone(),
                    out: true,
                    kind: l.to.clone(),
                    keys: vec![first.value(o, &l.column)],
                });
            }
            if l.to == typ {
                let from = &self.schema.objects[&l.from];
                let pointing = self.query(
                    from,
                    &[],
                    &[],
                    &format!(" WHERE {} = ?", l.column),
                    &[Param::Text(key.to_string())],
                )?;
                related.push(Related {
                    link: l.name.clone(),
                    out: false,
                    kind: l.from.clone(),
                    keys: pointing.into_iter().map(|p| p.key).collect(),
                });
            }
        }
        Ok((first, related))
    }
}

/// `-stat`의 값을 객체에서 요약할 수로 읽는 방법이다.
enum Measure {
    /// 숫자 속성이나 파생 속성 하나.
    Number(String),
    /// 두 시각 속성의 차이: 앞 시각, 뒤 시각, 단위의 초.
    Span(String, String, f64),
}

impl Measure {
    fn new(o: &Object, stat: &str) -> Result<Measure, String> {
        if o.numeric().iter().any(|n| n == stat) {
            // 숫자 속성은 check가 정수 열임을 확인한 열이다
            return Ok(Measure::Number(stat.to_string()));
        }
        let expr = o.durations.get(stat).map_or(stat, String::as_str);
        if !expr.contains(['-', ':']) {
            return Err(format!(
                "-stat은 숫자 속성({})에만 씁니다. 두 시각의 차이는 settled_at-ended_at:h처럼 적습니다",
                o.numbers.join(", ")
            ));
        }
        let (later, earlier, size) = cond::span(o, expr).map_err(|e| format!("-stat {e}"))?;
        Ok(Measure::Span(later, earlier, size))
    }

    /// 값이 빈 객체는 `None`이다.
    fn read(&self, in_: &Instance, o: &Object, clock: &Clock) -> Result<Option<f64>, String> {
        match self {
            Measure::Number(name) => {
                let v = in_.value(o, name);
                if v.is_empty() {
                    return Ok(None);
                }
                parse_float(&v).map(Some)
            }
            Measure::Span(later, earlier, size) => {
                let (a, b) = (in_.value(o, later), in_.value(o, earlier));
                if a.is_empty() || b.is_empty() {
                    return Ok(None);
                }
                let from = parse_rfc3339(clock, &b)?;
                let to = parse_rfc3339(clock, &a)?;
                let diff = to.as_nanosecond() - from.as_nanosecond();
                Ok(Some(diff as f64 / (size * 1e9)))
            }
        }
    }
}

/// Go `strconv.ParseFloat(v, 64)`의 오류 글자까지 옮긴 것이다.
fn parse_float(v: &str) -> Result<f64, String> {
    let bad = || format!("strconv.ParseFloat: parsing {}: invalid syntax", quote(v));
    if v.contains('_') || v.trim() != v {
        return Err(bad());
    }
    match v.parse::<f64>() {
        Ok(f) if f.is_infinite() && !v.to_ascii_lowercase().contains("inf") => Err(format!(
            "strconv.ParseFloat: parsing {}: value out of range",
            quote(v)
        )),
        Ok(f) => Ok(f),
        Err(_) => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::parse_text;

    const SCHEMA: &str = "objects:
  run:
    table: runs
    key: id
    properties: [task_id, outcome, attempts, settled, settled_at, ended_at, started_at]
    times: [settled_at, ended_at, started_at]
    numbers: [attempts]
    derived:
      - {name: steps, of: step, agg: count}
    durations: {review_h: settled_at-ended_at:h}
  step: {table: steps, key: id, properties: [run_id, name, ok, started_at], times: [started_at]}
links:
  - {name: run, from: step, column: run_id, to: run}
";

    const DDL: &str = "
CREATE TABLE runs (id INTEGER PRIMARY KEY, task_id TEXT NOT NULL, title TEXT NOT NULL, started_at INTEGER NOT NULL,
  ended_at INTEGER, outcome TEXT NOT NULL DEFAULT '', attempts INTEGER NOT NULL DEFAULT 0,
  settled TEXT NOT NULL DEFAULT '', settled_at INTEGER NOT NULL DEFAULT 0);
CREATE TABLE steps (id INTEGER PRIMARY KEY, run_id INTEGER NOT NULL, name TEXT NOT NULL, ok INTEGER NOT NULL, started_at INTEGER NOT NULL);
INSERT INTO runs VALUES (1,'T-1','a',1000,2000,'escalated',3,'',0),(2,'T-1','a',3000,4000,'published',1,'merged',7200000),(3,'T-2','b',5000,NULL,'',0,'',0);
INSERT INTO steps VALUES (1,2,'agent',1,3000),(2,2,'verify',1,3100),(3,3,'agent',0,5000);
";

    struct Fixture {
        dir: std::path::PathBuf,
        schema: Schema,
        clock: Clock,
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let dir =
                std::env::temp_dir().join(format!("ontology-store-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let db = dir.join("j.db");
            let c = Connection::open(&db).unwrap();
            c.execute_batch(DDL).unwrap();
            Fixture {
                dir,
                schema: parse_text(SCHEMA).unwrap(),
                clock: Clock::with_tz("Asia/Seoul"),
            }
        }

        fn store(&self) -> Store<'_> {
            let now = "2026-12-09T06:30:00Z".parse().unwrap();
            Store::open(
                self.dir.join("j.db").to_str().unwrap(),
                &self.schema,
                &self.clock,
                now,
            )
            .unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn keys(items: &[Instance]) -> Vec<&str> {
        items.iter().map(|i| i.key.as_str()).collect()
    }

    fn c(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    /// SQLite 3.51.2까지는 WAL 파일에 두 연결이 같은 때에 쓰면 파일이 드물게 깨진다(3.51.3에서 고침).
    /// 함께 빌드되는 판이 그 아래로 내려가면 막는다.
    #[test]
    fn bundled_sqlite_has_the_wal_reset_fix() {
        assert!(
            rusqlite::version_number() >= 3_051_003,
            "SQLite {}에는 WAL 결함이 있다",
            rusqlite::version()
        );
    }

    #[test]
    fn lists_with_conditions() {
        let f = Fixture::new("list");
        let s = f.store();
        assert_eq!(keys(&s.list("run", &[]).unwrap()), vec!["1", "2", "3"]);
        assert_eq!(
            keys(&s.list("run", &c(&["outcome=published"])).unwrap()),
            vec!["2"]
        );
        assert_eq!(
            keys(&s.list("run", &c(&["outcome!=escalated"])).unwrap()),
            vec!["2", "3"]
        );
        assert_eq!(keys(&s.list("run", &c(&["ended_at="])).unwrap()), vec!["3"]);
        assert_eq!(
            keys(&s.list("run", &c(&["settled_at!="])).unwrap()),
            vec!["2"]
        );
        assert_eq!(
            keys(&s.list("run", &c(&["attempts>=2"])).unwrap()),
            vec!["1"]
        );
        assert_eq!(
            keys(&s.list("run", &c(&["review_h>1"])).unwrap()),
            vec!["2"]
        );
        assert_eq!(
            keys(&s.list("run", &c(&["step.name=verify"])).unwrap()),
            vec!["2"]
        );
    }

    #[test]
    fn times_print_in_local_zone_and_zero_is_empty() {
        let f = Fixture::new("times");
        let s = f.store();
        let items = s.list("run", &[]).unwrap();
        assert_eq!(items[0].values[6], "1970-01-01T09:00:01+09:00");
        assert_eq!(items[0].values[4], "");
        assert_eq!(items[2].values[5], "");
    }

    #[test]
    fn unknown_type_lists_known_ones() {
        let f = Fixture::new("type");
        let e = f.store().list("nope", &[]).unwrap_err();
        assert_eq!(e, "객체 종류 \"nope\"를 모릅니다 (run, step)");
    }

    #[test]
    fn count_tallies_objects_by_value() {
        let f = Fixture::new("count");
        let s = f.store();
        let counted = s.count("run", "outcome", &[]).unwrap().ordered();
        let rows: Vec<_> = counted
            .iter()
            .map(|t| (t.values[0].as_str(), t.count))
            .collect();
        assert_eq!(rows, vec![("", 1), ("escalated", 1), ("published", 1)]);
        let c2 = s.count("step", "name,ok", &[]).unwrap().ordered();
        assert_eq!(
            c2[0].values,
            ["agent", "0"]
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn count_errors_use_go_text() {
        let f = Fixture::new("counterr");
        let s = f.store();
        assert_eq!(
            s.count("run", "nope", &[]).unwrap_err(),
            "run에 열 \"nope\"가 없습니다 (id, task_id, outcome, attempts, settled, settled_at, ended_at, started_at, steps)"
        );
        assert!(s
            .count("run", "outcome:week", &[])
            .unwrap_err()
            .starts_with("열 \"outcome:week\"를 읽을 수 없습니다"));
        assert!(s
            .count("run", "started_at:week,ended_at:day", &[])
            .unwrap_err()
            .starts_with("날, 주, 달로 묶는 열은 하나만 적습니다 (started_at:week, ended_at:day)"));
    }

    #[test]
    fn derived_count_and_stat() {
        let f = Fixture::new("derived");
        let s = f.store();
        let rows = s.count("run", "steps", &[]).unwrap().ordered();
        assert_eq!(rows.len(), 3);
        let m = s
            .measure("run", "outcome", "review_h", &[])
            .unwrap()
            .ordered();
        let published = m.iter().find(|t| t.values[0] == "published").unwrap();
        assert_eq!(published.summary().unwrap(), [2.0, 2.0, 2.0, 2.0]);
        assert!(s
            .measure("run", "outcome", "task_id", &[])
            .unwrap_err()
            .starts_with("-stat은 숫자 속성(attempts)에만 씁니다"));
    }

    #[test]
    fn ratio_counts_matches() {
        let f = Fixture::new("ratio");
        let s = f.store();
        let r = s
            .ratio("run", "outcome", "attempts>=1", &[])
            .unwrap()
            .ordered();
        let matches: i64 = r.iter().map(|t| t.matches).sum();
        assert_eq!(matches, 2);
    }

    #[test]
    fn show_follows_links_both_ways() {
        let f = Fixture::new("show");
        let s = f.store();
        let (run, related) = s.show("run", "2").unwrap();
        assert_eq!(run.key, "2");
        assert_eq!(related.len(), 1);
        assert_eq!((related[0].out, related[0].kind.as_str()), (false, "step"));
        assert_eq!(related[0].keys, vec!["1", "2"]);
        let (_, related) = s.show("step", "3").unwrap();
        assert_eq!(related[0].keys, vec!["3"]);
        assert_eq!(s.show("run", "99").unwrap_err(), "run \"99\"가 없습니다");
    }

    #[test]
    fn check_reports_missing_column_and_text_times() {
        let f = Fixture::new("check");
        assert!(f.store().check().is_ok());
        let conn = Connection::open(f.dir.join("j.db")).unwrap();
        conn.execute_batch("ALTER TABLE runs DROP COLUMN outcome;")
            .unwrap();
        drop(conn);
        let e = f.store().check().unwrap_err();
        assert!(
            e.contains("객체 run: SQL logic error: no such column: outcome (1)"),
            "{e}"
        );
        assert!(!e.contains("객체 step"));
    }

    #[test]
    fn store_is_read_only() {
        let f = Fixture::new("ro");
        let s = f.store();
        assert!(s.conn.execute("DELETE FROM steps", []).is_err());
    }

    #[test]
    fn open_errors_use_modernc_text() {
        let f = Fixture::new("open");
        let missing = f.dir.join("none.db");
        let e = Store::open(
            missing.to_str().unwrap(),
            &f.schema,
            &f.clock,
            Timestamp::UNIX_EPOCH,
        )
        .err()
        .unwrap();
        assert!(e.ends_with(": unable to open database file (14)"), "{e}");
        let junk = f.dir.join("junk.db");
        std::fs::write(&junk, "이것은 데이터베이스가 아닙니다".repeat(100)).unwrap();
        let e = Store::open(
            junk.to_str().unwrap(),
            &f.schema,
            &f.clock,
            Timestamp::UNIX_EPOCH,
        )
        .err()
        .unwrap();
        assert!(e.ends_with(": file is not a database (26)"), "{e}");
    }

    #[test]
    fn select_sql_groups_by_key() {
        let s = parse_text(SCHEMA).unwrap();
        assert_eq!(
            select_sql(&s.objects["step"], " WHERE ok = ?"),
            "SELECT CAST(id AS TEXT), MAX(run_id), MAX(name), MAX(ok), MAX(started_at) FROM steps WHERE ok = ? GROUP BY id ORDER BY id"
        );
    }

    #[test]
    fn parse_float_errors() {
        assert_eq!(parse_float("3").unwrap(), 3.0);
        assert_eq!(
            parse_float("abc").unwrap_err(),
            "strconv.ParseFloat: parsing \"abc\": invalid syntax"
        );
        assert_eq!(
            parse_float("1e999").unwrap_err(),
            "strconv.ParseFloat: parsing \"1e999\": value out of range"
        );
    }
}
