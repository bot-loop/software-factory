//! 스키마(`schema.yaml`)의 형, 읽기, 확인. 저널을 열지 않는 순수한 부분이다.

use std::collections::{BTreeMap, BTreeSet};

use crate::cond;
use crate::gofmt::{path_error, quote};
use crate::timeutil::Clock;
use crate::yaml::{self, Decoder, Doc, Node};

/// 객체 종류 하나다. 표의 행을 `key` 열의 값으로 묶어 객체로 본다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Object {
    pub table: String,
    pub key: String,
    pub properties: Vec<String>,
    /// 밀리초 시각으로 읽을 속성.
    pub times: Vec<String>,
    /// 정수로 견줄 속성.
    pub numbers: Vec<String>,
    pub descriptions: BTreeMap<String, String>,
    pub derived: Vec<Derived>,
    /// 같은 객체의 두 시각의 차이에 붙인 이름. 값은 `settled_at-ended_at:h` 꼴이다.
    pub durations: BTreeMap<String, String>,
    /// 조건 목록에 붙인 이름. 조건 자리의 `@이름`이 그 목록으로 펼쳐진다.
    pub segments: BTreeMap<String, Vec<String>>,
}

impl Object {
    /// 표의 열인 이름, 곧 key와 속성이다.
    pub fn columns(&self) -> Vec<String> {
        let mut v = vec![self.key.clone()];
        v.extend(self.properties.iter().cloned());
        v
    }

    /// 조건과 count의 열에 쓸 수 있는 이름. key, 속성, 파생 속성이다.
    pub fn fields(&self) -> Vec<String> {
        let mut v = self.columns();
        v.extend(self.derived.iter().map(|d| d.name.clone()));
        v
    }

    /// 이름이 `name`인 파생 속성.
    pub fn derived_by(&self, name: &str) -> Option<&Derived> {
        self.derived.iter().find(|d| d.name == name)
    }

    /// 크기로 견주고 요약할 수 있는 이름. 숫자 속성과 파생 속성이다.
    pub fn numeric(&self) -> Vec<String> {
        let mut v = self.numbers.clone();
        v.extend(self.derived.iter().map(|d| d.name.clone()));
        v
    }
}

/// 이 객체를 가리키는 링크로 이어진 객체들을 센 수나 그 숫자 속성의 합, 최소, 최대다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Derived {
    pub name: String,
    pub of: String,
    pub agg: String,
    pub property: String,
    pub where_: Vec<String>,
}

/// `from` 객체의 `column` 값이 `to` 객체의 key라는 뜻이다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Link {
    pub name: String,
    pub from: String,
    pub column: String,
    pub to: String,
}

/// 조건에 맞는 `on` 종류의 객체마다 낼 명령의 틀이다. 명령은 찍기만 하고 실행하지 않는다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Action {
    pub name: String,
    pub description: String,
    pub on: String,
    pub when: Vec<String>,
    pub command: String,
    pub latest_per: String,
}

/// 이름 붙인 명령이다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub name: String,
    pub description: String,
    pub params: BTreeMap<String, String>,
    pub args: Vec<String>,
}

/// 저장소의 표를 객체와 링크로 읽는 방법이다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schema {
    pub objects: BTreeMap<String, Object>,
    pub links: Vec<Link>,
    pub queries: Vec<Query>,
    pub actions: Vec<Action>,
}

/// 파생 속성의 집계 이름과 그 SQL 틀이다. `%s`는 모을 열이다.
pub fn aggregate_sql(agg: &str, column: &str) -> Option<String> {
    Some(match agg {
        "count" => format!("COUNT(DISTINCT {column})"),
        "sum" => format!("COALESCE(SUM({column}), 0)"),
        "min" => format!("MIN({column})"),
        "max" => format!("MAX({column})"),
        _ => return None,
    })
}

impl Schema {
    /// 객체 종류 이름을 순서대로 돌려준다.
    pub fn types(&self) -> Vec<String> {
        self.objects.keys().cloned().collect()
    }

    /// 종류 `to`를 가리키는 `from`의 링크. 하나여야 한다.
    pub fn inward(&self, to: &str, from: &str) -> Result<&Link, String> {
        let found: Vec<&Link> = self
            .links
            .iter()
            .filter(|l| l.from == from && l.to == to)
            .collect();
        if found.len() != 1 {
            return Err(format!(
                "of {}: {to}를 가리키는 링크가 하나인 종류가 아닙니다",
                quote(from)
            ));
        }
        Ok(found[0])
    }
}

// ----- 이름 모양 -----

/// 스키마의 이름이 SQL에 그대로 들어가므로 이 모양만 받는다. `^[a-z_][a-z0-9_]*$`.
pub fn is_ident(s: &str) -> bool {
    let mut b = s.bytes();
    match b.next() {
        Some(c) if c.is_ascii_lowercase() || c == b'_' => {}
        _ => return false,
    }
    b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

/// 질의와 액션의 이름 모양. `^[a-z0-9][a-z0-9_-]*$`.
pub fn is_query_name(s: &str) -> bool {
    let mut b = s.bytes();
    match b.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
}

/// `s`의 `i`에서 시작하는 자리표시자 `{이름}`의 끝(다음 위치)과 이름. 없으면 `None`.
pub fn placeholder_at(s: &str, i: usize) -> Option<(usize, &str)> {
    let b = s.as_bytes();
    if b.get(i) != Some(&b'{') {
        return None;
    }
    let mut j = i + 1;
    while j < b.len() && (b[j].is_ascii_lowercase() || b[j].is_ascii_digit() || b[j] == b'_') {
        j += 1;
    }
    if j > i + 1 && b.get(j) == Some(&b'}') {
        Some((j + 1, &s[i + 1..j]))
    } else {
        None
    }
}

/// 글자 안의 모든 자리표시자(처음 나오는 순서). `(시작, 끝, 이름)`.
pub fn placeholders(s: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if let Some((end, name)) = placeholder_at(s, i) {
            out.push((i, end, name));
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// 중괄호 자리 `\{[^{}]*\}`를 모두 찾는다.
pub fn braces(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'{' && b[j] != b'}' {
                j += 1;
            }
            if j < b.len() && b[j] == b'}' {
                out.push(&s[i..=j]);
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

// ----- 읽기 -----

/// 스키마 파일을 읽고 이름과 참조가 맞는지 확인한다.
pub fn load(path: &str, clock: &Clock, now: jiff::Timestamp) -> Result<Schema, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            // 열 수 없으면 open, 열었지만 읽을 수 없으면(폴더 등) read다
            let op = if std::path::Path::new(path).is_dir() {
                "read"
            } else {
                "open"
            };
            let msg = path_error(op, path, &e);
            return Err(if op == "read" {
                format!("{path}: yaml: input error: {msg}")
            } else {
                msg
            });
        }
    };
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("{path}: yaml: invalid leading UTF-8 octet"))?;
    let root = match yaml::parse(&text) {
        Ok(Doc::Root(n)) => n,
        Ok(Doc::Empty) => return Err(format!("{path}: EOF")),
        Err(e) => return Err(format!("{path}: {e}")),
    };
    let mut d = Decoder::default();
    let schema = decode(&root, &mut d);
    if let Some(e) = d.finish() {
        return Err(format!("{path}: {e}"));
    }
    schema.validate(clock, now)?;
    Ok(schema)
}

/// 읽은 글을 확인 없이 스키마로 푼다(테스트와 `load`가 쓴다). 형이 틀린 곳은 오류 글자로 돌려준다.
pub fn parse_text(text: &str) -> Result<Schema, String> {
    let root = match yaml::parse(text)? {
        Doc::Root(n) => n,
        Doc::Empty => return Err("EOF".to_string()),
    };
    let mut d = Decoder::default();
    let schema = decode(&root, &mut d);
    match d.finish() {
        Some(e) => Err(e),
        None => Ok(schema),
    }
}

fn decode(root: &Node, d: &mut Decoder) -> Schema {
    let mut s = Schema::default();
    d.structure(
        root,
        "main.Schema",
        &["objects", "links", "queries", "actions"],
        |d, name, v| match name {
            "objects" => {
                if let Some(m) = d.map_of(v, "map[string]main.Object", |d, n| {
                    if n.is_null() {
                        Some(Object::default())
                    } else {
                        decode_object(d, n)
                    }
                }) {
                    s.objects = m.into_iter().collect();
                }
            }
            "links" => {
                if let Some(l) = d.struct_list(v, "[]main.Link", decode_link) {
                    s.links = l;
                }
            }
            "queries" => {
                if let Some(q) = d.struct_list(v, "[]main.Query", decode_query) {
                    s.queries = q;
                }
            }
            "actions" => {
                if let Some(a) = d.struct_list(v, "[]main.Action", decode_action) {
                    s.actions = a;
                }
            }
            _ => {}
        },
    );
    s
}

fn decode_object(d: &mut Decoder, n: &Node) -> Option<Object> {
    let mut o = Object::default();
    let known = [
        "table",
        "key",
        "properties",
        "times",
        "numbers",
        "descriptions",
        "derived",
        "durations",
        "segments",
    ];
    let ok = d.structure(n, "main.Object", &known, |d, name, v| match name {
        "table" => o.table = d.string(v).unwrap_or(std::mem::take(&mut o.table)),
        "key" => o.key = d.string(v).unwrap_or(std::mem::take(&mut o.key)),
        "properties" => o.properties = d.strings(v).unwrap_or_default(),
        "times" => o.times = d.strings(v).unwrap_or_default(),
        "numbers" => o.numbers = d.strings(v).unwrap_or_default(),
        "descriptions" => {
            o.descriptions = d.string_map(v).unwrap_or_default().into_iter().collect()
        }
        "derived" => {
            o.derived = d
                .struct_list(v, "[]main.Derived", decode_derived)
                .unwrap_or_default()
        }
        "durations" => o.durations = d.string_map(v).unwrap_or_default().into_iter().collect(),
        "segments" => o.segments = d.list_map(v).unwrap_or_default().into_iter().collect(),
        _ => {}
    });
    if ok {
        Some(o)
    } else {
        None
    }
}

fn decode_derived(d: &mut Decoder, n: &Node) -> Option<Derived> {
    let mut x = Derived::default();
    let ok = d.structure(
        n,
        "main.Derived",
        &["name", "of", "agg", "property", "where"],
        |d, name, v| match name {
            "name" => x.name = d.string(v).unwrap_or_default(),
            "of" => x.of = d.string(v).unwrap_or_default(),
            "agg" => x.agg = d.string(v).unwrap_or_default(),
            "property" => x.property = d.string(v).unwrap_or_default(),
            "where" => x.where_ = d.strings(v).unwrap_or_default(),
            _ => {}
        },
    );
    ok.then_some(x)
}

fn decode_link(d: &mut Decoder, n: &Node) -> Option<Link> {
    let mut x = Link::default();
    let ok = d.structure(
        n,
        "main.Link",
        &["name", "from", "column", "to"],
        |d, name, v| match name {
            "name" => x.name = d.string(v).unwrap_or_default(),
            "from" => x.from = d.string(v).unwrap_or_default(),
            "column" => x.column = d.string(v).unwrap_or_default(),
            "to" => x.to = d.string(v).unwrap_or_default(),
            _ => {}
        },
    );
    ok.then_some(x)
}

fn decode_query(d: &mut Decoder, n: &Node) -> Option<Query> {
    let mut x = Query::default();
    let ok = d.structure(
        n,
        "main.Query",
        &["name", "description", "params", "args"],
        |d, name, v| match name {
            "name" => x.name = d.string(v).unwrap_or_default(),
            "description" => x.description = d.string(v).unwrap_or_default(),
            "params" => x.params = d.string_map(v).unwrap_or_default().into_iter().collect(),
            "args" => x.args = d.strings(v).unwrap_or_default(),
            _ => {}
        },
    );
    ok.then_some(x)
}

fn decode_action(d: &mut Decoder, n: &Node) -> Option<Action> {
    let mut x = Action::default();
    let known = ["name", "description", "on", "when", "command", "latest_per"];
    let ok = d.structure(n, "main.Action", &known, |d, name, v| match name {
        "name" => x.name = d.string(v).unwrap_or_default(),
        "description" => x.description = d.string(v).unwrap_or_default(),
        "on" => x.on = d.string(v).unwrap_or_default(),
        "when" => x.when = d.strings(v).unwrap_or_default(),
        "command" => x.command = d.string(v).unwrap_or_default(),
        "latest_per" => x.latest_per = d.string(v).unwrap_or_default(),
        _ => {}
    });
    ok.then_some(x)
}

// ----- 확인 -----

fn join(v: &[String], sep: &str) -> String {
    v.join(sep)
}

impl Schema {
    /// 이름과 참조가 맞는지 확인한다. 첫 오류를 Go와 같은 글자로 돌려준다.
    pub fn validate(&self, clock: &Clock, now: jiff::Timestamp) -> Result<(), String> {
        if self.objects.is_empty() {
            return Err("objects가 비어 있습니다".to_string());
        }
        for (name, o) in &self.objects {
            let mut ids = vec![name.clone(), o.table.clone(), o.key.clone()];
            ids.extend(o.properties.iter().cloned());
            for id in ids {
                if !is_ident(&id) {
                    return Err(format!(
                        "객체 {name}: 이름 {}는 쓸 수 없습니다 (소문자, 숫자, _)",
                        quote(&id)
                    ));
                }
            }
            for t in &o.times {
                if !o.properties.contains(t) {
                    return Err(format!(
                        "객체 {name}: times의 {}가 properties에 없습니다",
                        quote(t)
                    ));
                }
            }
            for n in &o.numbers {
                if !o.properties.contains(n) || o.times.contains(n) {
                    return Err(format!(
                        "객체 {name}: numbers의 {}는 properties에 있고 times에 없어야 합니다",
                        quote(n)
                    ));
                }
            }
            for (d, expr) in &o.durations {
                if !is_ident(d) || o.fields().contains(d) {
                    return Err(format!(
                        "객체 {name}: durations의 {}는 key, 속성, 파생 속성과 겹치지 않는 소문자, 숫자, _ 이름이어야 합니다",
                        quote(d)
                    ));
                }
                if let Err(e) = cond::span(o, expr) {
                    return Err(format!("객체 {name}: durations의 {d}: {e}"));
                }
            }
            for (d, text) in &o.descriptions {
                let is_duration = o.durations.contains_key(d);
                if !o.fields().contains(d) && !is_duration {
                    return Err(format!(
                        "객체 {name}: descriptions의 {}가 key나 properties에 없습니다",
                        quote(d)
                    ));
                }
                if text.contains(['\r', '\n']) {
                    return Err(format!(
                        "객체 {name}: descriptions의 {}는 한 줄로 적습니다",
                        quote(d)
                    ));
                }
            }
        }
        for l in &self.links {
            let from = self.objects.get(&l.from);
            let to_ok = self.objects.contains_key(&l.to);
            let Some(from) = from.filter(|_| to_ok) else {
                return Err(format!(
                    "링크 {}: 객체 {} 또는 {}가 없습니다",
                    l.name,
                    quote(&l.from),
                    quote(&l.to)
                ));
            };
            if !is_ident(&l.name) || !from.columns().contains(&l.column) {
                return Err(format!(
                    "링크 {}: 열 {}가 객체 {}의 key나 properties에 없습니다",
                    l.name,
                    quote(&l.column),
                    l.from
                ));
            }
        }
        for typ in self.types() {
            for (i, d) in self.objects[&typ].derived.iter().enumerate() {
                if let Err(e) = self.validate_derived(&typ, i, d, clock, now) {
                    return Err(format!("객체 {typ}: 파생 속성 {}: {e}", d.name));
                }
            }
        }
        let mut names = BTreeSet::new();
        for q in &self.queries {
            if !names.insert(q.name.clone()) {
                return Err(format!("질의 {}: 이름이 겹칩니다", q.name));
            }
            if let Err(e) = q.validate() {
                return Err(format!("질의 {}: {e}", q.name));
            }
        }
        // 묶음의 조건은 링크 조건, 파생 속성, 계산 속성을 쓸 수 있어 그 확인이 끝난 뒤에 읽어 본다
        for typ in self.types() {
            for (name, conditions) in &self.objects[&typ].segments {
                if let Err(e) = self.validate_segment(&typ, name, conditions, clock, now) {
                    return Err(format!("객체 {typ}: 조건 묶음 @{name}: {e}"));
                }
            }
        }
        // 액션의 조건은 묶음(@이름)도 쓰므로 묶음 확인 뒤에 본다
        let mut actions = BTreeSet::new();
        for a in &self.actions {
            if !actions.insert(a.name.clone()) {
                return Err(format!("액션 {}: 이름이 겹칩니다", a.name));
            }
            if let Err(e) = a.validate(self, clock, now) {
                return Err(format!("액션 {}: {e}", a.name));
            }
        }
        Ok(())
    }

    fn validate_segment(
        &self,
        typ: &str,
        name: &str,
        conditions: &[String],
        clock: &Clock,
        now: jiff::Timestamp,
    ) -> Result<(), String> {
        if !is_ident(name) {
            return Err("이름은 소문자, 숫자, _로 적습니다".to_string());
        }
        if conditions.is_empty() {
            return Err("조건이 없습니다".to_string());
        }
        for c in conditions {
            if c.starts_with('@') {
                return Err(format!(
                    "{}: 묶음 안에서 다른 묶음을 쓰지 않습니다",
                    quote(c)
                ));
            }
        }
        // 상대 시각은 질의할 때의 지금으로 센다. 여기서는 모양만 본다
        cond::filters(self, typ, conditions, clock, now).map(|_| ())
    }

    fn validate_derived(
        &self,
        typ: &str,
        i: usize,
        d: &Derived,
        clock: &Clock,
        now: jiff::Timestamp,
    ) -> Result<(), String> {
        let o = &self.objects[typ];
        if !is_ident(&d.name) {
            return Err("이름은 소문자, 숫자, _로 적습니다".to_string());
        }
        let before: Vec<String> = o.fields().into_iter().take(o.columns().len() + i).collect();
        if before.contains(&d.name) {
            return Err("이름이 key나 속성이나 다른 파생 속성과 겹칩니다".to_string());
        }
        self.inward(typ, &d.of).map(|_| ())?;
        let target = &self.objects[&d.of];
        if aggregate_sql(&d.agg, "x").is_none() {
            return Err(format!(
                "agg {}를 모릅니다 (count, sum, min, max)",
                quote(&d.agg)
            ));
        }
        if (d.agg == "count") != d.property.is_empty() {
            return Err("property는 sum, min, max에만 적습니다".to_string());
        }
        if !d.property.is_empty() && !target.numbers.contains(&d.property) {
            return Err(format!(
                "property {}가 {}의 숫자 속성({})이 아닙니다",
                quote(&d.property),
                d.of,
                join(&target.numbers, ", ")
            ));
        }
        for c in &d.where_ {
            let name = cond::condition_name(c);
            if target.derived_by(name).is_some() || name.contains('.') {
                return Err(format!(
                    "where의 {}: 다른 파생 속성과 링크를 건너는 조건은 쓰지 않습니다",
                    quote(c)
                ));
            }
            if let Err(e) = cond::condition(self, &d.of, c, clock, now) {
                return Err(format!("where: {e}"));
            }
        }
        Ok(())
    }
}

impl Query {
    /// 질의 하나의 모양을 본다. 저널과 스키마를 고르는 -d, -C, -s는 부르는 사람이 정하므로 정의에 두지 않는다.
    pub fn validate(&self) -> Result<(), String> {
        if !is_query_name(&self.name) {
            return Err("이름은 소문자, 숫자, -, _로 적습니다".to_string());
        }
        if self.description.trim().is_empty() || self.args.is_empty() {
            return Err("description과 args를 적습니다".to_string());
        }
        let mut used = BTreeSet::new();
        for a in &self.args {
            if let Err(e) = allowed_arg(a) {
                return Err(format!("args의 {e}"));
            }
            for b in braces(a) {
                if placeholder_at(b, 0).is_none_or(|(end, _)| end != b.len()) {
                    // 중괄호 안이 자리표시자 모양이 아니다
                    return Err(format!(
                        "args의 {b}: 자리표시자 이름은 소문자, 숫자, _로 적습니다"
                    ));
                }
            }
            for (_, _, name) in placeholders(a) {
                if !self.params.contains_key(name) {
                    return Err(format!("args의 {{{name}}}가 params에 없습니다"));
                }
                used.insert(name.to_string());
            }
        }
        for p in self.params.keys() {
            if !used.contains(p) {
                return Err(format!("params의 {p}를 args에서 쓰지 않습니다"));
            }
        }
        if let Err(e) = self.fill(&self.params) {
            return Err(format!("기본값으로 {e}"));
        }
        Ok(())
    }

    /// `이름=값` 목록으로 매개변수를 바꾼 인자. 주지 않은 매개변수는 기본값이다.
    pub fn expand(&self, given: &[String]) -> Result<Vec<String>, String> {
        let mut values = self.params.clone();
        for g in given {
            let (name, value) = match g.split_once('=') {
                Some((n, v)) if self.params.contains_key(n) => (n, v),
                _ => {
                    return Err(format!(
                        "질의 {}: {}는 매개변수({})의 이름=값이 아닙니다",
                        self.name,
                        quote(g),
                        self.params.keys().cloned().collect::<Vec<_>>().join(", ")
                    ));
                }
            };
            values.insert(name.to_string(), value.to_string());
        }
        self.fill(&values)
            .map_err(|e| format!("질의 {}: {e}", self.name))
    }

    /// args의 `{이름}`을 값으로 바꾼다. 바꾼 인자도 `allowed_arg`로 본다.
    fn fill(&self, values: &BTreeMap<String, String>) -> Result<Vec<String>, String> {
        let mut out = Vec::with_capacity(self.args.len());
        for a in &self.args {
            let mut s = String::new();
            let mut last = 0;
            for (start, end, name) in placeholders(a) {
                s.push_str(&a[last..start]);
                s.push_str(values.get(name).map_or("", String::as_str));
                last = end;
            }
            s.push_str(&a[last..]);
            allowed_arg(&s).map_err(|e| format!("매개변수를 바꾼 인자 {e}"))?;
            out.push(s);
        }
        Ok(out)
    }
}

/// 질의의 인자 하나가 저널과 스키마를 고르는 옵션(-d, -C, -s)이나 q, report가 아닌지 본다.
pub fn allowed_arg(a: &str) -> Result<(), String> {
    let trimmed = a.trim_start_matches('-');
    let flag_name = trimmed.split('=').next().unwrap_or("");
    if a == "q" || (a.starts_with('-') && ["d", "C", "s"].contains(&flag_name)) {
        return Err(format!(
            "{}: -d, -C, -s, q는 질의의 인자에 넣지 않습니다",
            quote(a)
        ));
    }
    if a == "report" {
        return Err(format!(
            "{}: report는 저장된 질의를 모두 돌리므로 질의의 인자에 넣지 않습니다",
            quote(a)
        ));
    }
    if a.starts_with('-') && flag_name == "fail" {
        return Err(format!(
            "{}: -fail은 명령줄에서만 주고 질의의 인자에 넣지 않습니다",
            quote(a)
        ));
    }
    Ok(())
}

impl Action {
    /// 액션 하나의 모양을 본다. 조건 없는 액션은 모든 객체에 명령을 내므로 `when`을 비우지 않는다.
    pub fn validate(&self, s: &Schema, clock: &Clock, now: jiff::Timestamp) -> Result<(), String> {
        if !is_query_name(&self.name) {
            return Err("이름은 소문자, 숫자, -, _로 적습니다".to_string());
        }
        if self.description.trim().is_empty() || self.description.contains(['\r', '\n']) {
            return Err("description을 한 줄로 적습니다".to_string());
        }
        let Some(o) = s.objects.get(&self.on) else {
            return Err(format!(
                "on {}: 객체 종류가 아닙니다 ({})",
                quote(&self.on),
                s.types().join(", ")
            ));
        };
        if self.when.is_empty() {
            return Err("when에 조건을 하나 이상 적습니다".to_string());
        }
        if let Err(e) = cond::filters(s, &self.on, &self.when, clock, now) {
            return Err(format!("when: {e}"));
        }
        if !self.latest_per.is_empty() && !o.properties.contains(&self.latest_per) {
            return Err(format!(
                "latest_per {}: {}의 속성({})입니다",
                quote(&self.latest_per),
                self.on,
                o.properties.join(", ")
            ));
        }
        if self.command.trim().is_empty() || self.command.contains(['\r', '\n']) {
            return Err("command를 한 줄로 적습니다".to_string());
        }
        for b in braces(&self.command) {
            let ok = placeholder_at(b, 0).filter(|(end, _)| *end == b.len());
            match ok {
                Some((_, name)) if o.columns().iter().any(|c| c == name) => {}
                _ => {
                    return Err(format!(
                        "command의 {b}: 자리표시자는 {}의 key나 속성({})입니다",
                        self.on,
                        o.columns().join(", ")
                    ));
                }
            }
        }
        if let Some(p) = quoted_placeholder(&self.command) {
            return Err(format!(
                "command의 {p}: 자리표시자를 따옴표, 백틱, $( 안이나 $, \\ 바로 뒤에 두지 않습니다. 값을 감싸는 따옴표는 act가 붙입니다"
            ));
        }
        Ok(())
    }

    /// 객체 하나로 채운 명령 줄이다. 값은 `shell_quote`로 감싼다.
    pub fn fill(&self, o: &Object, value: impl Fn(&Object, &str) -> String) -> String {
        let mut out = String::new();
        let mut last = 0;
        for (start, end, name) in placeholders(&self.command) {
            out.push_str(&self.command[last..start]);
            out.push_str(&shell_quote(&value(o, name)));
            last = end;
        }
        out.push_str(&self.command[last..]);
        out
    }
}

/// command에서 따옴표 밖의 한 낱말 자리에 있지 않은 첫 자리표시자. 없으면 `None`.
pub fn quoted_placeholder(command: &str) -> Option<String> {
    let b = command.as_bytes();
    let mut quote_ch: u8 = 0;
    let mut depth = 0;
    let mut i = 0;
    while i < b.len() {
        if let Some((end, _)) = placeholder_at(command, i) {
            let prev_special = i > 0 && (b[i - 1] == b'$' || b[i - 1] == b'\\');
            if quote_ch != 0 || depth > 0 || prev_special {
                return Some(command[i..end].to_string());
            }
            i = end;
            continue;
        }
        let c = b[i];
        if quote_ch == b'\'' {
            if c == b'\'' {
                quote_ch = 0;
            }
        } else if c == b'\\' {
            // 다음 글자는 이스케이프된다. 다음이 자리표시자이면 위에서 거부하도록 건너뛰지 않는다
            if i + 1 < b.len() && b[i + 1] != b'{' {
                i += 1;
            }
        } else if quote_ch != 0 {
            if c == quote_ch {
                quote_ch = 0;
            }
        } else if c == b'\'' || c == b'"' || c == b'`' {
            quote_ch = c;
        } else if c == b'$' && i + 1 < b.len() && b[i + 1] == b'(' {
            depth += 1;
            i += 1;
        } else if c == b')' && depth > 0 {
            depth -= 1;
        }
        i += 1;
    }
    None
}

/// 값을 셸의 한 낱말로 만든다. 안전한 글자뿐이면 그대로, 아니면 작은따옴표로 감싼다.
pub fn shell_quote(v: &str) -> String {
    let safe = !v.is_empty()
        && v.bytes().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    b'_' | b'.' | b'/' | b':' | b'@' | b'%' | b'+' | b'=' | b',' | b'-'
                )
        });
    if safe {
        return v.to_string();
    }
    format!("'{}'", v.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock() -> Clock {
        Clock::with_tz("Asia/Seoul")
    }

    fn now() -> jiff::Timestamp {
        "2026-12-09T06:30:00Z".parse().unwrap()
    }

    fn check(text: &str) -> Result<(), String> {
        parse_text(text)?.validate(&clock(), now())
    }

    fn err_of(text: &str) -> String {
        check(text).unwrap_err()
    }

    const HEAD: &str = "objects:\n  task: {table: runs, key: task_id, properties: [title]}\n  run: {table: runs, key: id, properties: [task_id, outcome, attempts], numbers: [attempts], derived: [DERIVED]}\n  step: {table: steps, key: id, properties: [run_id, ok, name]}\nlinks:\n  - {name: task, from: run, column: task_id, to: task}\n  - {name: run, from: step, column: run_id, to: run}\n";

    fn derived(d: &str) -> String {
        HEAD.replace("DERIVED", d)
    }

    #[test]
    fn rejects_bad_names_and_references() {
        assert!(
            err_of("objects:\n  a: {table: \"runs; DROP TABLE runs\", key: id}\n")
                .contains("쓸 수 없습니다")
        );
        assert!(err_of("objects:\n  a: {table: runs, key: id}\nlinks:\n  - {name: x, from: a, column: id, to: b}\n")
            .contains("링크 x: 객체 \"a\" 또는 \"b\"가 없습니다"));
        assert!(err_of("objects:\n  a: {table: runs, key: id}\nlinks:\n  - {name: x, from: a, column: other, to: a}\n")
            .contains("열 \"other\"가 객체 a의 key나 properties에 없습니다"));
        assert!(
            err_of("objects:\n  a: {table: runs, key: id, times: [started_at]}\n")
                .contains("times의 \"started_at\"가 properties에 없습니다")
        );
        assert!(err_of(
            "objects:\n  a: {table: runs, key: id, properties: [x], times: [x], numbers: [x]}\n"
        )
        .contains("numbers의 \"x\"는 properties에 있고 times에 없어야 합니다"));
        assert_eq!(err_of("links: []\n"), "objects가 비어 있습니다");
    }

    #[test]
    fn unknown_key_is_a_yaml_error_with_line() {
        assert_eq!(
            err_of("objects:\n  a: {table: runs, key: id, extra: 1}\n"),
            "yaml: unmarshal errors:\n  line 2: field extra not found in type main.Object"
        );
    }

    #[test]
    fn descriptions_must_name_a_field_and_fit_one_line() {
        let base = "objects:\n  a: {table: runs, key: id, properties: [x], descriptions: {DESC}}\n";
        assert!(err_of(&base.replace("DESC", "nope: 없음"))
            .contains("descriptions의 \"nope\"가 key나 properties에 없습니다"));
        assert!(
            err_of(&base.replace("DESC", "x: \"첫 줄\\n둘째 줄\"")).contains("한 줄로 적습니다")
        );
        assert!(check(&base.replace("DESC", "x: 맞음")).is_ok());
    }

    #[test]
    fn derived_rules() {
        assert!(check(&derived("{name: n, of: step, agg: count, where: [ok=0]}")).is_ok());
        for (name, d) in [
            ("겹치는 이름", "{name: outcome, of: step, agg: count}"),
            ("가리키는 쪽 링크", "{name: n, of: task, agg: count}"),
            ("모르는 agg", "{name: n, of: step, agg: avg}"),
            (
                "count에 property",
                "{name: n, of: step, agg: count, property: ok}",
            ),
            (
                "숫자 속성이 아닌 property",
                "{name: n, of: step, agg: max, property: ok}",
            ),
            ("property 없는 sum", "{name: n, of: step, agg: sum}"),
            (
                "읽을 수 없는 where",
                "{name: n, of: step, agg: count, where: [nope=1]}",
            ),
            (
                "링크 조건",
                "{name: n, of: step, agg: count, where: [run.outcome=x]}",
            ),
        ] {
            let e = err_of(&derived(d));
            assert!(e.starts_with("객체 run: 파생 속성 "), "{name}: {e}");
        }
        assert!(
            err_of(&derived("{name: n, of: step, agg: avg}")).contains("agg \"avg\"를 모릅니다")
        );
    }

    #[test]
    fn durations_rules() {
        let head = "objects:\n  run: {table: runs, key: id, properties: [outcome, started_at, ended_at], times: [started_at, ended_at], durations: {DUR}}\n";
        assert!(check(&head.replace("DUR", "run_s: ended_at-started_at:s")).is_ok());
        for d in [
            "outcome: ended_at-started_at:s",
            "id: ended_at-started_at:s",
            "x: ended_at-outcome:s",
            "x: ended_at-nope:s",
            "x: ended_at-started_at:w",
            "x: ended_at-started_at",
            "X-y: ended_at-started_at:s",
        ] {
            let e = err_of(&head.replace("DUR", d));
            assert!(e.starts_with("객체 run: durations"), "{d}: {e}");
        }
    }

    #[test]
    fn segments_rules() {
        let head = "objects:\n  run: {table: runs, key: id, properties: [outcome, ended_at], times: [ended_at], segments: {SEG}}\n";
        assert!(check(&head.replace("SEG", "done: ['outcome!=', 'ended_at<3d']")).is_ok());
        for s in [
            "Done: ['outcome!=']",
            "done: []",
            "done: [nope=1]",
            "done: ['outcome!='], all: ['@done']",
        ] {
            let e = err_of(&head.replace("SEG", s));
            assert!(e.starts_with("객체 run: 조건 묶음 @"), "{s}: {e}");
        }
    }

    #[test]
    fn query_rules() {
        let head = "objects:\n  run: {table: runs, key: id, properties: [outcome]}\nqueries:\n";
        assert!(check(&format!("{head}  - {{name: ok-1, description: 맞음, params: {{o: x}}, args: [list, run, 'outcome={{o}}']}}\n")).is_ok());
        for q in [
            "{name: Big, description: 가, args: [list, run]}",
            "{name: a, args: [list, run]}",
            "{name: a, description: 가}",
            "{name: a, description: 가, args: [list, run, 'outcome={o}']}",
            "{name: a, description: 가, params: {o: x}, args: [list, run]}",
            "{name: a, description: 가, args: [-d, x.db, list, run]}",
            "{name: a, description: 가, args: [-C=p, list, run]}",
            "{name: a, description: 가, args: [q, b]}",
            "{name: a, description: 가, args: [report]}",
            "{name: a, description: 가, args: [-fail, list, run]}",
        ] {
            let e = err_of(&format!("{head}  - {q}\n"));
            assert!(
                e.starts_with("질의 a: ") || e.starts_with("질의 Big: "),
                "{q}: {e}"
            );
        }
        let dup = format!("{head}  - {{name: a, description: 가, args: [list, run]}}\n  - {{name: a, description: 나, args: [list, run]}}\n");
        assert_eq!(err_of(&dup), "질의 a: 이름이 겹칩니다");
    }

    #[test]
    fn malformed_placeholders_fail_at_load() {
        let head = "objects:\n  run: {table: runs, key: id, properties: [started_at], times: [started_at]}\nqueries:\n  - {name: a, description: 가, params: {since: 4w}, args: [list, run, 'started_at>={since}', ARG]}\n";
        for arg in [
            "'started_at>={Since}'",
            "'started_at>={since-1}'",
            "'started_at>={}'",
            "'started_at>={ since }'",
        ] {
            let e = err_of(&head.replace("ARG", arg));
            assert!(
                e.starts_with("질의 a: args의 ") && e.contains("자리표시자"),
                "{arg}: {e}"
            );
        }
    }

    #[test]
    fn expand_fills_and_rejects() {
        let q = Query {
            name: "w".into(),
            description: "d".into(),
            params: BTreeMap::from([("since".to_string(), "4w".to_string())]),
            args: vec!["count".into(), "started_at>={since}".into()],
        };
        assert_eq!(q.expand(&[]).unwrap(), vec!["count", "started_at>=4w"]);
        assert_eq!(
            q.expand(&["since=8w".to_string()]).unwrap()[1],
            "started_at>=8w"
        );
        assert_eq!(
            q.expand(&["nope=1".to_string()]).unwrap_err(),
            "질의 w: \"nope=1\"는 매개변수(since)의 이름=값이 아닙니다"
        );
        assert!(q.expand(&["since".to_string()]).is_err());
    }

    #[test]
    fn quoted_placeholder_detects_unsafe_positions() {
        assert_eq!(quoted_placeholder("factory run {task_id}"), None);
        assert_eq!(
            quoted_placeholder("echo '{task_id}'").as_deref(),
            Some("{task_id}")
        );
        assert_eq!(quoted_placeholder("echo \"{id}\"").as_deref(), Some("{id}"));
        assert_eq!(quoted_placeholder("echo `{id}`").as_deref(), Some("{id}"));
        assert_eq!(quoted_placeholder("echo $({id})").as_deref(), Some("{id}"));
        assert_eq!(quoted_placeholder("echo ${id}").as_deref(), Some("{id}"));
        assert_eq!(quoted_placeholder("echo \\{id}").as_deref(), Some("{id}"));
        assert_eq!(quoted_placeholder("echo 'a' {id} 'b'"), None);
    }

    #[test]
    fn shell_quote_wraps_unsafe_values() {
        assert_eq!(shell_quote("T-1"), "T-1");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote("$x"), "'$x'");
        assert_eq!(shell_quote("한글"), "'한글'");
    }

    #[test]
    fn placeholder_helpers() {
        assert_eq!(
            placeholders("a{x}b{y_1}"),
            vec![(1, 4, "x"), (5, 10, "y_1")]
        );
        assert_eq!(braces("{a} {B c} {"), vec!["{a}", "{B c}"]);
        assert!(placeholder_at("{Big}", 0).is_none());
        assert!(is_ident("a_1") && !is_ident("A") && !is_ident("1a") && !is_ident(""));
        assert!(is_query_name("1-a_b") && !is_query_name("-a"));
    }

    #[test]
    fn action_rules() {
        let head = "objects:\n  run: {table: runs, key: id, properties: [task_id, outcome, cause], }\nactions:\n";
        let ok = format!("{head}  - {{name: a, description: 가, on: run, when: [outcome=x], command: 'echo {{task_id}}'}}\n");
        assert!(check(&ok).is_ok());
        for (name, a) in [
            ("빈 when", "{name: a, description: 가, on: run, command: 'echo {id}'}"),
            ("모르는 종류", "{name: a, description: 가, on: nope, when: [outcome=x], command: x}"),
            ("모르는 자리", "{name: a, description: 가, on: run, when: [outcome=x], command: 'echo {nope}'}"),
            ("따옴표 안", "{name: a, description: 가, on: run, when: [outcome=x], command: \"echo '{id}'\"}"),
            ("latest_per", "{name: a, description: 가, on: run, when: [outcome=x], latest_per: nope, command: x}"),
        ] {
            let e = err_of(&format!("{head}  - {a}\n"));
            assert!(e.starts_with("액션 a: "), "{name}: {e}");
        }
    }
}
