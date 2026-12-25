//! Go `flag` 패키지(ContinueOnError)와 같은 뜻으로 명령줄 옵션을 읽는다.
//!
//! 단일 대시와 이중 대시를 구별하지 않고, `-x=1` 꼴을 받고, 논리 옵션은 다음 인자를 값으로 먹지 않는다.
//! 첫 위치 인자에서 옵션 읽기가 멈추므로 그 뒤의 `-json` 같은 인자는 위치 인자다. `--`는 옵션 읽기를 끝낸다.

use std::collections::BTreeMap;

/// 옵션 하나의 정의다.
#[derive(Debug, Clone, Copy)]
pub struct Def {
    pub name: &'static str,
    pub is_bool: bool,
}

/// 옵션을 읽은 결과다.
#[derive(Debug, Default, Clone)]
pub struct Flags {
    /// 준 옵션과 마지막 값. 이름순이라 Go의 `Visit` 순서와 같다.
    set: BTreeMap<String, String>,
    /// 옵션 뒤의 위치 인자들.
    pub args: Vec<String>,
}

impl Flags {
    /// 문자열 옵션의 값. 주지 않았으면 빈 글자다.
    pub fn string(&self, name: &str) -> &str {
        self.set.get(name).map_or("", String::as_str)
    }

    /// 논리 옵션의 값.
    pub fn boolean(&self, name: &str) -> bool {
        self.set.get(name).is_some_and(|v| v == "true")
    }

    /// 옵션을 줬는지. 값이 빈 글자여도 줬으면 참이다.
    pub fn is_set(&self, name: &str) -> bool {
        self.set.contains_key(name)
    }

    /// 준 옵션의 이름들(이름순).
    pub fn visited(&self) -> impl Iterator<Item = &str> {
        self.set.keys().map(String::as_str)
    }

    /// 위치 인자의 개수. Go의 `NArg`.
    pub fn narg(&self) -> usize {
        self.args.len()
    }

    /// 위치 인자 i. 없으면 빈 글자다. Go의 `Arg`.
    pub fn arg(&self, i: usize) -> &str {
        self.args.get(i).map_or("", String::as_str)
    }
}

/// 옵션 읽기가 실패한 까닭이다.
#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    /// `-h`나 `-help`.
    Help,
    /// 그 밖의 오류. 글자는 Go의 오류 문구다.
    Msg(String),
}

impl ParseError {
    pub fn text(&self) -> String {
        match self {
            ParseError::Help => "flag: help requested".to_string(),
            ParseError::Msg(m) => m.clone(),
        }
    }
}

/// 오류 줄과 사용법을 쓰는 곳이다. 옵션 `-json`을 읽은 뒤에 쓰는 줄은 버린다.
pub trait Diag {
    /// 오류 줄과 사용법을 쓴다. 쓸 때마다 `-json`을 읽었는지 따로 본다.
    fn write_line(&mut self, text: &str);
    /// `-json` 옵션의 값이 바뀔 때 부른다.
    fn set_json(&mut self, on: bool);
}

/// Go `strconv.ParseBool`.
pub fn parse_bool(s: &str) -> Option<bool> {
    match s {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

fn fail(diag: &mut dyn Diag, usage: &str, msg: String) -> ParseError {
    diag.write_line(&msg);
    diag.write_line(usage);
    ParseError::Msg(msg)
}

/// Go `FlagSet.Parse`와 같다. 받는 옵션은 `defs`에 든 것뿐이다.
/// 오류는 `diag`에 오류 줄과 사용법을 쓴 뒤 돌려준다.
pub fn parse(
    args: &[String],
    defs: &[Def],
    usage: &str,
    diag: &mut dyn Diag,
) -> Result<Flags, ParseError> {
    let mut flags = Flags::default();
    let mut rest: &[String] = args;
    while let Some(s) = rest.first() {
        if s.len() < 2 || !s.starts_with('-') {
            break;
        }
        let mut minuses = 1;
        if s.as_bytes()[1] == b'-' {
            minuses += 1;
            if s.len() == 2 {
                rest = &rest[1..];
                break;
            }
        }
        let name_full = &s[minuses..];
        if name_full.is_empty() || name_full.starts_with('-') || name_full.starts_with('=') {
            return Err(fail(diag, usage, format!("bad flag syntax: {s}")));
        }
        rest = &rest[1..];
        let (name, value) = match name_full.as_bytes()[1..].iter().position(|&b| b == b'=') {
            Some(i) => (&name_full[..i + 1], Some(name_full[i + 2..].to_string())),
            None => (name_full, None),
        };
        let Some(def) = defs.iter().find(|d| d.name == name) else {
            if name == "help" || name == "h" {
                diag.write_line(usage);
                return Err(ParseError::Help);
            }
            return Err(fail(
                diag,
                usage,
                format!("flag provided but not defined: -{name}"),
            ));
        };
        let stored;
        if def.is_bool {
            let text = value.unwrap_or_else(|| "true".to_string());
            match parse_bool(&text) {
                Some(b) => stored = b.to_string(),
                None => {
                    let msg = format!(
                        "invalid boolean value {} for -{name}: parse error",
                        crate::gofmt::quote(&text)
                    );
                    return Err(fail(diag, usage, msg));
                }
            }
            if name == "json" {
                diag.set_json(stored == "true");
            }
        } else {
            let v = match value {
                Some(v) => v,
                None => match rest.first() {
                    Some(next) => {
                        let v = next.clone();
                        rest = &rest[1..];
                        v
                    }
                    None => {
                        return Err(fail(
                            diag,
                            usage,
                            format!("flag needs an argument: -{name}"),
                        ));
                    }
                },
            };
            stored = v;
        }
        flags.set.insert(name.to_string(), stored);
    }
    flags.args = rest.to_vec();
    Ok(flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn def(name: &'static str, is_bool: bool) -> Def {
        Def { name, is_bool }
    }

    const DEFS: &[Def] = &[
        def("s", false),
        def("d", false),
        def("C", false),
        def("json", true),
        def("sum", true),
        def("fail", true),
        def("ratio", false),
    ];

    #[derive(Default)]
    struct Sink {
        lines: Vec<String>,
        json: bool,
    }

    impl Diag for Sink {
        fn write_line(&mut self, text: &str) {
            if !self.json {
                self.lines.push(text.to_string());
            }
        }
        fn set_json(&mut self, on: bool) {
            self.json = on;
        }
    }

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn parse_ok(a: &[&str]) -> Flags {
        parse(&v(a), DEFS, "사용법", &mut Sink::default()).unwrap()
    }

    #[test]
    fn single_and_double_dash_are_the_same() {
        let f = parse_ok(&["-d", "a.db", "--json", "list", "run"]);
        assert_eq!(f.string("d"), "a.db");
        assert!(f.boolean("json"));
        assert_eq!(f.args, v(&["list", "run"]));
    }

    #[test]
    fn equals_form_and_bool_values() {
        let f = parse_ok(&["-d=x.db", "-json=false", "-fail=1", "count"]);
        assert_eq!(f.string("d"), "x.db");
        assert!(!f.boolean("json"));
        assert!(f.boolean("fail"));
        assert!(f.is_set("json"));
    }

    #[test]
    fn bool_flag_does_not_eat_the_next_argument() {
        let f = parse_ok(&["-json", "types"]);
        assert_eq!(f.args, v(&["types"]));
    }

    #[test]
    fn string_flag_takes_dash_value() {
        let f = parse_ok(&["-ratio", "-x", "count"]);
        assert_eq!(f.string("ratio"), "-x");
    }

    #[test]
    fn flags_stop_at_first_positional() {
        let f = parse_ok(&["list", "run", "-json"]);
        assert_eq!(f.args, v(&["list", "run", "-json"]));
        assert!(!f.is_set("json"));
    }

    #[test]
    fn double_dash_ends_flags_and_lone_dash_is_positional() {
        assert_eq!(parse_ok(&["--", "-json"]).args, v(&["-json"]));
        assert_eq!(parse_ok(&["-", "x"]).args, v(&["-", "x"]));
    }

    #[test]
    fn errors_match_go_messages() {
        let cases = [
            (vec!["-nope"], "flag provided but not defined: -nope"),
            (vec!["-s"], "flag needs an argument: -s"),
            (vec!["---x"], "bad flag syntax: ---x"),
            (vec!["-=x"], "bad flag syntax: -=x"),
            (
                vec!["-json=x"],
                "invalid boolean value \"x\" for -json: parse error",
            ),
        ];
        for (a, want) in cases {
            let mut sink = Sink::default();
            let err = parse(&v(&a), DEFS, "U", &mut sink).unwrap_err();
            assert_eq!(err.text(), want);
            assert_eq!(sink.lines, vec![want.to_string(), "U".to_string()]);
        }
    }

    #[test]
    fn help_prints_usage_only() {
        let mut sink = Sink::default();
        assert_eq!(
            parse(&v(&["-h"]), DEFS, "U", &mut sink).unwrap_err(),
            ParseError::Help
        );
        assert_eq!(sink.lines, vec!["U".to_string()]);
    }

    #[test]
    fn json_hides_later_diagnostics() {
        let mut sink = Sink::default();
        let _ = parse(&v(&["-json", "-nope"]), DEFS, "U", &mut sink);
        assert!(sink.lines.is_empty());
    }

    #[test]
    fn only_given_defs_are_accepted() {
        let mut sink = Sink::default();
        let a = v(&["-poll", "x"]);
        let err = parse(&a, DEFS, "U", &mut sink).unwrap_err();
        assert_eq!(err.text(), "flag provided but not defined: -poll");
        let f = parse(&a, &[def("poll", true)], "U", &mut sink).unwrap();
        assert!(f.boolean("poll"));
        assert_eq!(f.args, v(&["x"]));
    }

    #[test]
    fn visited_is_sorted_by_name() {
        let f = parse_ok(&["-sum", "-json", "-C", "p", "count"]);
        assert_eq!(f.visited().collect::<Vec<_>>(), vec!["C", "json", "sum"]);
    }
}
