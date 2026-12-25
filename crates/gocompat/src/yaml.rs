//! YAML 문서를 노드 나무로 읽고 Go `yaml.v3`와 같은 모양의 오류 글자로 풀어 주는 해석기다.
//!
//! 구문 분석은 `saphyr-parser`가 하고, 스키마 구조체로 푸는 규칙(알 수 없는 키, 중복 키, 형이 다른 값, null)은
//! `yaml.v3`의 `Decoder.KnownFields(true)`를 따라 직접 옮겼다. 구문 오류의 문구만은 파서가 달라 다를 수 있다.

use std::collections::HashMap;
use std::rc::Rc;

use saphyr_parser::{Event, Parser, ScalarStyle};

use crate::gofmt::quote;

/// 노드의 종류.
#[derive(Debug, Clone)]
pub enum Kind {
    Scalar {
        value: String,
        /// 따옴표나 `|`, `>`로 적었거나 `!!str` 꼬리표가 있어 글자로 정해진 값.
        string: bool,
        /// 명시한 꼬리표(`!!int` 같은 짧은 꼴).
        tag: Option<String>,
    },
    Seq(Vec<Node>),
    Map(Vec<(Node, Node)>),
    /// 별칭(`*이름`). 앵커가 가리키는 노드를 복사하지 않고 함께 쓴다. 겹겹이 단 별칭이 메모리를 터뜨리지 않게 한다.
    Alias(Rc<Node>),
}

/// 노드 하나. `line`은 1부터 센 시작 줄이다.
#[derive(Debug, Clone)]
pub struct Node {
    pub line: usize,
    pub kind: Kind,
}

/// 문서를 읽은 결과.
pub enum Doc {
    /// 문서가 하나도 없다(`yaml.v3`의 `io.EOF`).
    Empty,
    Root(Node),
}

/// 첫 문서만 읽는다. 구문 오류는 `yaml: line N: ...` 꼴의 글자로 돌려준다.
pub fn parse(text: &str) -> Result<Doc, String> {
    let parser = Parser::new_from_str(text);
    let mut builder = Builder::default();
    for next in parser {
        let (ev, span) =
            next.map_err(|e| format!("yaml: line {}: {}", e.marker().line(), e.info()))?;
        let line = span.start.line();
        match ev {
            Event::StreamStart | Event::Nothing | Event::DocumentStart(_) => {}
            Event::StreamEnd | Event::DocumentEnd => break,
            Event::Alias(id) => {
                let target = match builder.anchors.get(&id) {
                    Some(t) => t.clone(),
                    // 아직 닫히지 않은 노드를 가리키는 별칭. 비어 있는 같은 종류 노드로 갈음한다
                    None => match builder.open_anchors.get(&id) {
                        Some(&(open_line, is_map)) => Rc::new(Node {
                            line: open_line,
                            kind: if is_map {
                                Kind::Map(Vec::new())
                            } else {
                                Kind::Seq(Vec::new())
                            },
                        }),
                        None => return Err(format!("yaml: line {line}: unknown anchor")),
                    },
                };
                builder.push(Node {
                    line,
                    kind: Kind::Alias(target),
                });
            }
            Event::Scalar(value, style, anchor, tag) => {
                let explicit = tag.as_ref().map(|t| short_tag(&t.handle, &t.suffix));
                let string = style != ScalarStyle::Plain || explicit.as_deref() == Some("!!str");
                let n = Node {
                    line,
                    kind: Kind::Scalar {
                        value: value.into_owned(),
                        string,
                        tag: explicit,
                    },
                };
                builder.anchor(anchor, &n);
                builder.push(n);
            }
            Event::SequenceStart(anchor, _) => {
                builder.open_anchors.insert(anchor, (line, false));
                builder.open(Frame::Seq(anchor, line, Vec::new()))
            }
            Event::MappingStart(anchor, _) => {
                builder.open_anchors.insert(anchor, (line, true));
                builder.open(Frame::Map(anchor, line, Vec::new(), None))
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let n = builder.close();
                let id = builder.last_anchor;
                builder.anchor(id, &n);
                builder.push(n);
            }
        }
    }
    match builder.root {
        Some(n) => Ok(Doc::Root(n)),
        None => Ok(Doc::Empty),
    }
}

fn short_tag(handle: &str, suffix: &str) -> String {
    if handle == "tag:yaml.org,2002:" || handle == "!!" {
        format!("!!{suffix}")
    } else {
        format!("{handle}{suffix}")
    }
}

enum Frame {
    Seq(usize, usize, Vec<Node>),
    Map(usize, usize, Vec<(Node, Node)>, Option<Node>),
}

#[derive(Default)]
struct Builder {
    stack: Vec<Frame>,
    root: Option<Node>,
    anchors: HashMap<usize, Rc<Node>>,
    open_anchors: HashMap<usize, (usize, bool)>,
    last_anchor: usize,
}

impl Builder {
    fn open(&mut self, f: Frame) {
        self.stack.push(f);
    }

    fn anchor(&mut self, id: usize, n: &Node) {
        if id != 0 {
            self.anchors.insert(id, Rc::new(n.clone()));
        }
    }

    fn close(&mut self) -> Node {
        match self.stack.pop() {
            Some(Frame::Seq(a, line, items)) => {
                self.last_anchor = a;
                Node {
                    line,
                    kind: Kind::Seq(items),
                }
            }
            Some(Frame::Map(a, line, pairs, _)) => {
                self.last_anchor = a;
                Node {
                    line,
                    kind: Kind::Map(pairs),
                }
            }
            None => Node {
                line: 0,
                kind: Kind::Seq(Vec::new()),
            },
        }
    }

    fn push(&mut self, n: Node) {
        match self.stack.last_mut() {
            Some(Frame::Seq(_, _, items)) => items.push(n),
            Some(Frame::Map(_, _, pairs, pending)) => match pending.take() {
                Some(key) => pairs.push((key, n)),
                None => *pending = Some(n),
            },
            None => {
                if self.root.is_none() {
                    self.root = Some(n);
                }
            }
        }
    }
}

/// 꼬리표가 없는 평범한 글자가 풀리는 꼬리표. `yaml.v3`의 `resolve`와 같다.
pub fn resolve_tag(value: &str) -> &'static str {
    match value {
        "" | "~" | "null" | "Null" | "NULL" => return "!!null",
        "true" | "True" | "TRUE" | "false" | "False" | "FALSE" => return "!!bool",
        ".nan" | ".NaN" | ".NAN" | ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF"
        | "-.inf" | "-.Inf" | "-.INF" => return "!!float",
        _ => {}
    }
    let plain: String = value.chars().filter(|c| *c != '_').collect();
    if is_int(&plain) {
        return "!!int";
    }
    if is_float(&plain) {
        return "!!float";
    }
    if is_timestamp(value) {
        return "!!timestamp";
    }
    "!!str"
}

fn is_int(s: &str) -> bool {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    if body.is_empty() {
        return false;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0b", 2), ("0B", 2)] {
        if let Some(digits) = body.strip_prefix(prefix) {
            return !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix));
        }
    }
    if body.len() > 1 && body.starts_with('0') {
        return body.chars().all(|c| c.is_digit(8));
    }
    body.chars().all(|c| c.is_ascii_digit())
}

/// `is_int`가 참인 글을 읽는다. `i64`를 넘으면 `None`이다.
fn parse_int(s: &str) -> Option<i64> {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    let (digits, radix) = match body.get(..2) {
        Some("0x" | "0X") => (&body[2..], 16),
        Some("0o") => (&body[2..], 8),
        Some("0b" | "0B") => (&body[2..], 2),
        Some(two) if two.starts_with('0') => (body, 8),
        _ => (body, 10),
    };
    let n = i128::from_str_radix(digits, radix).ok()?;
    i64::try_from(if s.starts_with('-') { -n } else { n }).ok()
}

/// 실수 꼬리표가 붙은 글을 읽는다.
fn parse_float(s: &str) -> Option<f64> {
    match s.trim_start_matches(['+', '-']) {
        ".inf" | ".Inf" | ".INF" if s.starts_with('-') => Some(f64::NEG_INFINITY),
        ".inf" | ".Inf" | ".INF" => Some(f64::INFINITY),
        ".nan" | ".NaN" | ".NAN" => Some(f64::NAN),
        _ => s.parse().ok(),
    }
}

fn is_float(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i - int_start;
    let mut frac_digits = 0;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let f = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        frac_digits = i - f;
        if int_digits == 0 && frac_digits == 0 {
            return false;
        }
    } else if int_digits == 0 {
        return false;
    }
    let _ = frac_digits;
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let e = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == e {
            return false;
        }
    }
    i == b.len()
}

fn is_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = |from: usize, max: usize| {
        let mut n = 0;
        while from + n < b.len() && b[from + n].is_ascii_digit() && n < max {
            n += 1;
        }
        n
    };
    if digits(0, 4) != 4 || b.get(4) != Some(&b'-') {
        return false;
    }
    let m = digits(5, 2);
    if m == 0 || b.get(5 + m) != Some(&b'-') {
        return false;
    }
    let d = digits(6 + m, 2);
    d != 0 && 6 + m + d == b.len()
}

/// 값이 길면 앞 7바이트와 `...`만 보인다. `yaml.v3`의 오류 문구와 같다.
fn short_value(value: &str) -> String {
    if value.len() > 10 {
        // Go는 7바이트에서 자른다. 글자 중간이면 깨진 바이트가 남아 읽을 때 U+FFFD가 된다
        let mut end = 7;
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        let broken = if end < 7 { "\u{FFFD}" } else { "" };
        format!(" `{}{broken}...`", &value[..end])
    } else {
        format!(" `{value}`")
    }
}

impl Node {
    /// 꼬리표. 글자로 정해진 값은 `!!str`이다.
    fn tag(&self) -> String {
        match &self.kind {
            Kind::Alias(t) => t.tag(),
            Kind::Seq(_) => "!!seq".to_string(),
            Kind::Map(_) => "!!map".to_string(),
            Kind::Scalar { tag: Some(t), .. } => t.clone(),
            Kind::Scalar { string: true, .. } => "!!str".to_string(),
            Kind::Scalar { value, .. } => resolve_tag(value).to_string(),
        }
    }

    /// 값이 없는 null 노드인가.
    pub fn is_null(&self) -> bool {
        let n = self.resolved();
        matches!(&n.kind, Kind::Scalar { .. }) && n.tag() == "!!null"
    }

    /// 별칭이면 가리키는 노드를, 아니면 자기 자신을 돌려준다.
    pub fn resolved(&self) -> &Node {
        match &self.kind {
            Kind::Alias(t) => t,
            _ => self,
        }
    }
}

/// 노드를 Go 값으로 푸는 해석기. 오류는 모아 두었다가 한꺼번에 낸다.
#[derive(Default)]
pub struct Decoder {
    pub errors: Vec<String>,
    /// 병합 키의 값이 사전이 아니라서 풀기를 멈춘 오류. `yaml.v3`는 이때 TypeError와 따로 곧바로 실패한다.
    pub fatal: Option<String>,
    /// `yaml.v3`의 `decodeCount`, `aliasCount`, `aliasDepth`. 별칭을 펼친 비율이 한도를 넘으면 멈춘다.
    decode_count: usize,
    alias_count: usize,
    alias_depth: usize,
}

const ALIAS_RANGE_LOW: usize = 400_000;
const ALIAS_RANGE_HIGH: usize = 4_000_000;

/// 별칭으로 펼쳐도 되는 비율. 문서가 클수록 줄어든다.
fn allowed_alias_ratio(decode_count: usize) -> f64 {
    if decode_count <= ALIAS_RANGE_LOW {
        0.99
    } else if decode_count >= ALIAS_RANGE_HIGH {
        0.10
    } else {
        let span = (ALIAS_RANGE_HIGH - ALIAS_RANGE_LOW) as f64;
        0.99 - 0.89 * ((decode_count - ALIAS_RANGE_LOW) as f64 / span)
    }
}

/// 병합 키(`<<`)인가. 따옴표 없는 `<<`만 해당한다.
fn is_merge(n: &Node) -> bool {
    matches!(&n.kind, Kind::Scalar { value, string: false, tag: None } if value == "<<")
}

/// 글자 값. 열쇠가 글자가 아니면 `None`.
fn key_text(n: &Node) -> Option<&str> {
    match &n.resolved().kind {
        Kind::Scalar { value, .. } if !n.is_null() => Some(value),
        _ => None,
    }
}

impl Decoder {
    /// 노드 하나를 푸는 일을 센다(`yaml.v3`의 `unmarshal` 맨 앞). 별칭 비율이 한도를 넘으면 `fatal`을 두고 `None`.
    fn tick(&mut self) -> Option<()> {
        if self.fatal.is_some() {
            return None;
        }
        self.decode_count += 1;
        if self.alias_depth > 0 {
            self.alias_count += 1;
        }
        if self.alias_count > 100
            && self.decode_count > 1000
            && self.alias_count as f64 / self.decode_count as f64
                > allowed_alias_ratio(self.decode_count)
        {
            self.fatal = Some("yaml: document contains excessive aliasing".into());
            return None;
        }
        Some(())
    }

    /// 노드에 들어간다. 별칭이면 가리키는 노드로 바꿔 주고 별칭 깊이를 올린다. 끝나면 `leave`를 부른다.
    fn enter<'a>(&mut self, n: &'a Node) -> Option<(&'a Node, bool)> {
        self.tick()?;
        if let Kind::Alias(t) = &n.kind {
            self.alias_depth += 1;
            if self.tick().is_none() {
                self.alias_depth -= 1;
                return None;
            }
            Some((t, true))
        } else {
            Some((n, false))
        }
    }

    fn leave(&mut self, aliased: bool) {
        if aliased {
            self.alias_depth -= 1;
        }
    }

    /// 형이 맞지 않는 노드의 오류를 쌓는다.
    pub fn terror(&mut self, n: &Node, ty: &str) {
        let tag = n.tag();
        let value = match &n.kind {
            Kind::Scalar { value, .. } => short_value(value),
            _ => String::new(),
        };
        self.errors.push(format!(
            "line {}: cannot unmarshal {tag}{value} into {ty}",
            n.line
        ));
    }

    /// 글자 하나. null은 `None`(아무것도 바꾸지 않음)이다.
    pub fn string(&mut self, n: &Node) -> Option<String> {
        let (n, a) = self.enter(n)?;
        let r = self.string_in(n);
        self.leave(a);
        r
    }

    fn string_in(&mut self, n: &Node) -> Option<String> {
        match &n.kind {
            Kind::Scalar { value, .. } => {
                if n.is_null() {
                    None
                } else {
                    Some(value.clone())
                }
            }
            _ => {
                self.terror(n, "string");
                None
            }
        }
    }

    /// 정수(Go `int`). 실수는 소수점 아래를 버린다. null은 `None`이다.
    pub fn int(&mut self, n: &Node) -> Option<i64> {
        self.scalar(n, "int", |tag, value| {
            let plain = value.replace('_', "");
            match tag {
                "!!int" => parse_int(&plain),
                // Go의 비교와 같이 위쪽만 본다. NaN은 거짓이다
                "!!float" => parse_float(&plain)
                    .filter(|v| *v <= i64::MAX as f64)
                    .map(|v| v as i64),
                _ => None,
            }
        })
    }

    /// 실수(Go `float64`). 정수도 받는다. null은 `None`이다.
    pub fn float(&mut self, n: &Node) -> Option<f64> {
        self.scalar(n, "float64", |tag, value| {
            let plain = value.replace('_', "");
            match tag {
                "!!int" => match parse_int(&plain) {
                    Some(v) => Some(v as f64),
                    None => plain.parse().ok(),
                },
                "!!float" => parse_float(&plain),
                _ => None,
            }
        })
    }

    /// 논리값. YAML 1.1의 `yes`, `off` 같은 글도 받는다. null은 `None`이다.
    pub fn boolean(&mut self, n: &Node) -> Option<bool> {
        self.scalar(n, "bool", |tag, value| match (tag, value) {
            ("!!bool", "true" | "True" | "TRUE") => Some(true),
            ("!!bool", "false" | "False" | "FALSE") => Some(false),
            ("!!str", "y" | "Y" | "yes" | "Yes" | "YES" | "on" | "On" | "ON") => Some(true),
            ("!!str", "n" | "N" | "no" | "No" | "NO" | "off" | "Off" | "OFF") => Some(false),
            _ => None,
        })
    }

    /// 꼬리표와 글로 값 하나를 읽는다. `read`가 읽지 못하면 형이 맞지 않는 오류다.
    fn scalar<T>(
        &mut self,
        n: &Node,
        ty: &str,
        read: impl Fn(&str, &str) -> Option<T>,
    ) -> Option<T> {
        let (n, a) = self.enter(n)?;
        let got = match &n.kind {
            Kind::Scalar { value, .. } => read(&n.tag(), value),
            _ => None,
        };
        if got.is_none() && !n.is_null() {
            self.terror(n, ty);
        }
        self.leave(a);
        got
    }

    /// 글자 목록. 풀리지 않은 원소와 null 원소는 빠진다. null 자체는 빈 목록(없음)이다.
    pub fn strings(&mut self, n: &Node) -> Option<Vec<String>> {
        let (n, a) = self.enter(n)?;
        let r = self.strings_in(n);
        self.leave(a);
        r
    }

    fn strings_in(&mut self, n: &Node) -> Option<Vec<String>> {
        match &n.kind {
            Kind::Seq(items) => Some(items.iter().filter_map(|i| self.string(i)).collect()),
            _ if n.is_null() => None,
            _ => {
                self.terror(n, "[]string");
                None
            }
        }
    }

    /// 병합 키(`<<`)를 펼친다. 직접 쓴 열쇠가 먼저고, 병합한 사전의 열쇠는 이미 있으면 빠진다.
    /// 값이 사전이나 사전의 목록이 아니면 `fatal`을 두고 `None`을 돌려준다.
    fn flatten(&mut self, pairs: &[(Node, Node)]) -> Option<Vec<(Node, Node)>> {
        if !pairs.iter().any(|(k, _)| is_merge(k)) {
            return Some(pairs.to_vec());
        }
        let mut out: Vec<(Node, Node)> = pairs
            .iter()
            .filter(|(k, _)| !is_merge(k))
            .cloned()
            .collect();
        for (_, v) in pairs.iter().filter(|(k, _)| is_merge(k)) {
            let mut maps: Vec<&Node> = Vec::new();
            match &v.resolved().kind {
                Kind::Map(_) => maps.push(v.resolved()),
                Kind::Seq(items) => {
                    for i in items {
                        if !matches!(i.resolved().kind, Kind::Map(_)) {
                            self.fatal = Some(
                                "yaml: map merge requires map or sequence of maps as the value"
                                    .into(),
                            );
                            return None;
                        }
                        maps.push(i.resolved());
                    }
                }
                _ => {
                    self.fatal = Some(
                        "yaml: map merge requires map or sequence of maps as the value".into(),
                    );
                    return None;
                }
            }
            for m in maps {
                let Kind::Map(inner) = &m.kind else { continue };
                if self.duplicate_keys(inner) {
                    return None;
                }
                for (k, val) in self.flatten(inner)? {
                    let name = key_text(&k);
                    if name.is_some() && out.iter().any(|(ek, _)| key_text(ek) == name) {
                        continue;
                    }
                    out.push((k, val));
                }
            }
        }
        Some(out)
    }

    /// 열쇠가 글자인 사전에 같은 열쇠가 둘이면 오류를 쌓고 참을 돌려준다.
    pub fn duplicate_keys(&mut self, pairs: &[(Node, Node)]) -> bool {
        let before = self.errors.len();
        for (i, (a, _)) in pairs.iter().enumerate() {
            for (b, _) in pairs.iter().skip(i + 1) {
                if let (Kind::Scalar { value: va, .. }, Kind::Scalar { value: vb, .. }) =
                    (&a.resolved().kind, &b.resolved().kind)
                {
                    if va == vb {
                        self.errors.push(format!(
                            "line {}: mapping key {} already defined at line {}",
                            b.line,
                            quote(vb),
                            a.line
                        ));
                    }
                }
            }
        }
        self.errors.len() > before
    }

    /// 글자에서 글자로 가는 사전.
    pub fn string_map(&mut self, n: &Node) -> Option<Vec<(String, String)>> {
        self.map_of(n, "map[string]string", |d, v| {
            if v.is_null() {
                Some(String::new())
            } else {
                d.string(v)
            }
        })
    }

    /// 글자에서 글자 목록으로 가는 사전.
    pub fn list_map(&mut self, n: &Node) -> Option<Vec<(String, Vec<String>)>> {
        self.map_of(n, "map[string][]string", |d, v| {
            if v.is_null() {
                Some(Vec::new())
            } else {
                d.strings(v)
            }
        })
    }

    /// 열쇠가 글자인 사전을 푼다. 값은 `f`가 푼다. 값이 풀리지 않으면 그 열쇠는 빠지고, null 값은 빈 값으로 든다.
    pub fn map_of<T>(
        &mut self,
        n: &Node,
        ty: &str,
        f: impl FnMut(&mut Decoder, &Node) -> Option<T>,
    ) -> Option<Vec<(String, T)>> {
        let (n, a) = self.enter(n)?;
        let r = self.map_of_in(n, ty, f);
        self.leave(a);
        r
    }

    fn map_of_in<T>(
        &mut self,
        n: &Node,
        ty: &str,
        mut f: impl FnMut(&mut Decoder, &Node) -> Option<T>,
    ) -> Option<Vec<(String, T)>> {
        match &n.kind {
            Kind::Map(pairs) => {
                if self.duplicate_keys(pairs) {
                    return None;
                }
                let pairs = self.flatten(pairs)?;
                let mut out = Vec::new();
                for (k, v) in &pairs {
                    let Some(key) = self.string(k) else { continue };
                    if let Some(val) = f(self, v) {
                        out.push((key, val));
                    }
                }
                Some(out)
            }
            _ if n.is_null() => None,
            _ => {
                self.terror(n, ty);
                None
            }
        }
    }

    /// 구조체로 푼다. `fields`에 없는 열쇠는 `type_name`을 붙여 알 수 없는 항목 오류로 쌓고,
    /// 같은 항목을 두 번 쓰면 오류다. 맞는 항목은 `set(이름, 값)`이 받는다.
    pub fn structure(
        &mut self,
        n: &Node,
        type_name: &str,
        fields: &[&str],
        set: impl FnMut(&mut Decoder, &str, &Node),
    ) -> bool {
        let Some((n, a)) = self.enter(n) else {
            return false;
        };
        let r = self.structure_in(n, type_name, fields, set);
        self.leave(a);
        r
    }

    fn structure_in(
        &mut self,
        n: &Node,
        type_name: &str,
        fields: &[&str],
        mut set: impl FnMut(&mut Decoder, &str, &Node),
    ) -> bool {
        match &n.kind {
            Kind::Map(pairs) => {
                if self.duplicate_keys(pairs) {
                    return false;
                }
                let Some(pairs) = self.flatten(pairs) else {
                    return false;
                };
                let mut done: Vec<String> = Vec::new();
                for (k, v) in &pairs {
                    let Some(name) = self.string(k) else { continue };
                    if fields.contains(&name.as_str()) {
                        if done.contains(&name) {
                            self.errors.push(format!(
                                "line {}: field {name} already set in type {type_name}",
                                k.line
                            ));
                            continue;
                        }
                        done.push(name.clone());
                        set(self, &name, v);
                    } else {
                        self.errors.push(format!(
                            "line {}: field {name} not found in type {type_name}",
                            k.line
                        ));
                    }
                }
                true
            }
            _ if n.is_null() => false,
            _ => {
                self.terror(n, type_name);
                false
            }
        }
    }

    /// 구조체 목록. 풀리지 않은 원소는 빠진다.
    pub fn struct_list<T>(
        &mut self,
        n: &Node,
        list_type: &str,
        f: impl FnMut(&mut Decoder, &Node) -> Option<T>,
    ) -> Option<Vec<T>> {
        let (n, a) = self.enter(n)?;
        let r = self.struct_list_in(n, list_type, f);
        self.leave(a);
        r
    }

    fn struct_list_in<T>(
        &mut self,
        n: &Node,
        list_type: &str,
        mut f: impl FnMut(&mut Decoder, &Node) -> Option<T>,
    ) -> Option<Vec<T>> {
        match &n.kind {
            Kind::Seq(items) => Some(items.iter().filter_map(|i| f(self, i)).collect()),
            _ if n.is_null() => None,
            _ => {
                self.terror(n, list_type);
                None
            }
        }
    }

    /// 오류를 `yaml.v3`의 TypeError 글자로 묶는다. 없으면 `None`.
    pub fn finish(&self) -> Option<String> {
        if let Some(f) = &self.fatal {
            return Some(f.clone());
        }
        if self.errors.is_empty() {
            None
        } else {
            Some(format!(
                "yaml: unmarshal errors:\n  {}",
                self.errors.join("\n  ")
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(text: &str) -> Node {
        match parse(text).unwrap() {
            Doc::Root(n) => n,
            Doc::Empty => panic!("빈 문서"),
        }
    }

    #[test]
    fn empty_stream_is_eof() {
        assert!(matches!(parse("").unwrap(), Doc::Empty));
        assert!(matches!(parse("# 주석만\n").unwrap(), Doc::Empty));
    }

    #[test]
    fn resolves_core_tags() {
        for (v, want) in [
            ("", "!!null"),
            ("~", "!!null"),
            ("true", "!!bool"),
            ("yes", "!!str"),
            ("12", "!!int"),
            ("0x1F", "!!int"),
            ("1_000", "!!int"),
            ("1.5", "!!float"),
            (".5", "!!float"),
            ("1e3", "!!float"),
            ("4w", "!!str"),
            ("2026-12-01", "!!timestamp"),
            ("-", "!!str"),
        ] {
            assert_eq!(resolve_tag(v), want, "{v}");
        }
    }

    #[test]
    fn seq_into_string_reports_go_message() {
        let n = root("a: [1, 2]\n");
        let Kind::Map(pairs) = &n.kind else { panic!() };
        let mut d = Decoder::default();
        assert_eq!(d.string(&pairs[0].1), None);
        assert_eq!(d.errors, vec!["line 1: cannot unmarshal !!seq into string"]);
    }

    #[test]
    fn scalar_into_list_shows_short_value() {
        let n = root("a: 이것은 아주 긴 글자입니다\n");
        let Kind::Map(pairs) = &n.kind else { panic!() };
        let mut d = Decoder::default();
        d.strings(&pairs[0].1);
        assert_eq!(
            d.errors,
            vec!["line 1: cannot unmarshal !!str `이것\u{FFFD}...` into []string"]
        );
    }

    #[test]
    fn floats_take_integers_and_refuse_text() {
        let n = root("a: [1.5, 2, 1_000.25, -3, .inf, 열]\n");
        let Kind::Map(pairs) = &n.kind else { panic!() };
        let Kind::Seq(items) = &pairs[0].1.kind else {
            panic!()
        };
        let mut d = Decoder::default();
        let got: Vec<Option<f64>> = items.iter().map(|i| d.float(i)).collect();
        assert_eq!(
            got,
            [1.5, 2.0, 1000.25, -3.0, f64::INFINITY]
                .map(Some)
                .into_iter()
                .chain([None])
                .collect::<Vec<_>>()
        );
        assert_eq!(
            d.errors,
            ["line 1: cannot unmarshal !!str `열` into float64"]
        );
    }

    #[test]
    fn duplicate_keys_are_reported_with_lines() {
        let n = root("a: 1\nb: 2\na: 3\n");
        let mut d = Decoder::default();
        d.string_map(&n);
        assert_eq!(
            d.errors,
            vec!["line 3: mapping key \"a\" already defined at line 1"]
        );
    }

    #[test]
    fn unknown_field_names_the_type() {
        let n = root("table: runs\nextra: 1\n");
        let mut d = Decoder::default();
        d.structure(&n, "main.Object", &["table"], |_, _, _| {});
        assert_eq!(
            d.errors,
            vec!["line 2: field extra not found in type main.Object"]
        );
        assert_eq!(
            d.finish().unwrap(),
            "yaml: unmarshal errors:\n  line 2: field extra not found in type main.Object"
        );
    }

    #[test]
    fn null_elements_drop_and_null_map_values_stay_empty() {
        let n = root("a: [x, ~, y]\nb: {k: ~}\n");
        let Kind::Map(pairs) = &n.kind else { panic!() };
        let mut d = Decoder::default();
        assert_eq!(d.strings(&pairs[0].1).unwrap(), vec!["x", "y"]);
        assert_eq!(
            d.string_map(&pairs[1].1).unwrap(),
            vec![("k".to_string(), String::new())]
        );
        assert!(d.errors.is_empty());
    }

    #[test]
    fn syntax_error_has_yaml_prefix() {
        let err = parse("a: [1, 2\nb: 3\n").err().unwrap();
        assert!(err.starts_with("yaml: line "), "{err}");
    }

    #[test]
    fn anchors_expand_to_the_anchored_node() {
        let n = root("a: &x [1, 2]\nb: *x\n");
        let Kind::Map(pairs) = &n.kind else { panic!() };
        let mut d = Decoder::default();
        assert_eq!(d.strings(&pairs[1].1).unwrap(), vec!["1", "2"]);
    }

    #[test]
    fn excessive_aliasing_stops_with_go_message() {
        let args: Vec<String> = (0..600).map(|i| format!("v{i}")).collect();
        let mut text = format!("- &q [{}]\n", args.join(", "));
        text.push_str(&"- *q\n".repeat(400));
        let root = root(&text);
        let mut d = Decoder::default();
        d.struct_list(&root, "[][]string", |d, n| d.strings(n));
        assert_eq!(
            d.finish().as_deref(),
            Some("yaml: document contains excessive aliasing")
        );
    }

    #[test]
    fn few_aliases_decode_normally() {
        let root = root("- &q [a, b]\n- *q\n- *q\n");
        let mut d = Decoder::default();
        let got = d.struct_list(&root, "[][]string", |d, n| d.strings(n));
        assert!(d.finish().is_none());
        assert_eq!(got.map(|v| v.len()), Some(3));
    }
}
