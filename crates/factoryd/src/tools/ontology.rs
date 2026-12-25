//! `ontology_query`: `ontology` 명령줄을 그대로 부른다. 파일을 고르는 옵션은 데몬이 정한다.

use ::ontology::cli;
use ::ontology::flags::{self, Def, Diag};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{Code, ReadState, ToolError, MAX_CHARS};
use crate::outgoing::Outgoing;

const MAX_ARGS: usize = 32;
const MAX_ARG_CHARS: usize = 500;

/// 받는 옵션. 여기 없는 것은 모두 거절한다.
const OPTIONS: &[Def] = &[
    flag("sum"),
    flag("wide"),
    flag("share"),
    flag("delta"),
    value("stat"),
    value("ratio"),
];

const COMMANDS: &[&str] = &["types", "list", "count", "show", "q", "check", "report"];

const fn flag(name: &'static str) -> Def {
    Def {
        name,
        is_bool: true,
    }
}

const fn value(name: &'static str) -> Def {
    Def {
        name,
        is_bool: false,
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
    /// ontology 명령줄의 인자. 옵션은 -sum, -wide, -share, -delta, -stat <값>, -ratio <조건>만 받고 명령 앞에 적는다. 명령은 types, list, count, show, q, check, report. 예: ["q", "merge-rate"], ["list", "run", "outcome=escalated"]
    #[schemars(length(min = 1, max = 32), inner(length(max = 500)))]
    pub args: Vec<String>,
    /// 프로젝트 이름. 적으면 그 저널만, 안 적으면 모든 프로젝트를 읽는다. show에는 있어야 하고 report와 -sum에는 적지 않는다
    #[serde(default)]
    pub project: Option<String>,
    /// 출력 꼴. json은 list, show, count, types와 이름 없는 q에만 쓴다
    #[serde(default)]
    pub format: Format,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Text,
    Json,
}

pub fn run(state: &ReadState, input: &Input) -> Result<Outgoing, ToolError> {
    check_args(&input.args)?;
    let path = |p: &std::path::Path| p.to_string_lossy().into_owned();
    let mut args = vec!["-s".to_string(), path(&state.schema)];
    match input.project.as_deref() {
        Some(name) => {
            for p in state.projects(Some(name))? {
                args.extend(["-d".to_string(), path(&p.journal)]);
            }
        }
        None => args.extend(["-C".to_string(), path(&state.projects_dir)]),
    }
    if input.format == Format::Json {
        args.push("-json".to_string());
    }
    args.extend(input.args.iter().cloned());

    let failed = |message: &str| ToolError::new(Code::QueryFailed, message.trim());
    let env = cli::system_env().map_err(|e| failed(&e))?;
    let (out, err, code) = cli::cli(&args, &env);
    if code != 0 {
        return Err(failed(&err.replace(cli::USAGE, "")));
    }
    let (format, output) = match input.format {
        Format::Text => ("text", Value::String(out)),
        Format::Json => {
            let v = serde_json::from_str(&out);
            ("json", v.map_err(|e| failed(&format!("JSON이 아님: {e}")))?)
        }
    };
    let answer = json!({"exit_code": code, "format": format, "output": output});
    Ok(Outgoing::new(&state.redactor, answer).cut("output", MAX_CHARS))
}

/// `ontology`와 같은 해석기로 읽는다. 따로 읽으면 `-s=x`나 옵션의 값 자리에 숨긴 것을 다르게 볼 수 있다.
fn check_args(args: &[String]) -> Result<(), ToolError> {
    if args.is_empty() || args.len() > MAX_ARGS {
        return Err(ToolError::new(
            Code::BadInput,
            format!("args는 1~{MAX_ARGS}개임: {}개", args.len()),
        ));
    }
    if let Some(at) = args.iter().position(|a| a.chars().count() > MAX_ARG_CHARS) {
        return Err(ToolError::new(
            Code::BadInput,
            format!("args의 {}번째가 {MAX_ARG_CHARS}자를 넘음", at + 1),
        ));
    }
    let refuse = |what: &str| {
        let options: Vec<String> = OPTIONS.iter().map(|d| format!("-{}", d.name)).collect();
        ToolError::new(
            Code::ArgNotAllowed,
            format!(
                "{what}. 받는 옵션: {}. 받는 명령: {}",
                options.join(", "),
                COMMANDS.join(", ")
            ),
        )
    };
    let parsed = flags::parse(args, OPTIONS, "", &mut Quiet).map_err(|e| refuse(&e.text()))?;
    let command = parsed.arg(0);
    if COMMANDS.contains(&command) {
        Ok(())
    } else {
        Err(refuse(&format!("받지 않는 명령 {command:?}")))
    }
}

/// 해석기가 쓰는 오류 줄을 버린다. 같은 글을 [`flags::ParseError`]로도 받는다.
struct Quiet;

impl Diag for Quiet {
    fn write_line(&mut self, _: &str) {}
    fn set_json(&mut self, _: bool) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(args: &[&str]) -> Option<Code> {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        check_args(&args).err().map(|e| e.code)
    }

    #[test]
    fn ontology_query_refuses_path_options() {
        for args in [
            &["-s", "/etc/passwd", "types"][..],
            &["--s", "/etc/passwd", "types"],
            &["-s=/etc/passwd", "types"],
            &["-d=x", "list", "run"],
            &["-d", "x", "list", "run"],
            &["-C", "/", "list", "run"],
            &["--C=/", "list", "run"],
            &["-sum", "-C", "/", "count", "run", "outcome"],
            // 값을 먹는 옵션 뒤에 숨긴 것
            &["-ratio", "a=1", "-s", "x", "count", "run", "outcome"],
            &["-stat", "-sum", "-d=x", "count", "run", "outcome"],
            &["-s"],
        ] {
            assert_eq!(check(args), Some(Code::ArgNotAllowed), "{args:?}");
        }
    }

    #[test]
    fn refuses_other_options_and_commands() {
        for args in [
            &["-json", "types"][..],
            &["-csv", "list", "run"],
            &["-fail", "list", "run"],
            &["-h"],
            &["-nope", "types"],
            &["-stat"],
            &["-sum=maybe", "count", "run", "outcome"],
            &["act"],
            &["version"],
            &["-sum"],
            &["--", "-s", "x"],
            &[""],
        ] {
            assert_eq!(check(args), Some(Code::ArgNotAllowed), "{args:?}");
        }
    }

    #[test]
    fn accepts_the_allowed_ones() {
        for args in [
            &["q", "merge-rate", "since=8w"][..],
            &["-sum", "-wide", "count", "run", "started_at:week,outcome"],
            &["-sum=false", "--delta", "count", "run", "started_at:week"],
            &["-stat", "attempts", "count", "run", "outcome"],
            // 값 자리의 글은 옵션이 아니라 조건이다
            &["-ratio", "-s", "count", "run", "outcome"],
            // 명령 뒤의 글은 조건이다
            &["list", "run", "-s"],
        ] {
            assert_eq!(check(args), None, "{args:?}");
        }
    }

    #[test]
    fn bounds_the_arguments() {
        assert_eq!(check(&[]), Some(Code::BadInput));
        assert_eq!(check(&["types"; MAX_ARGS]), None);
        assert_eq!(check(&["types"; MAX_ARGS + 1]), Some(Code::BadInput));
        let long = "가".repeat(MAX_ARG_CHARS);
        assert_eq!(check(&["list", &long]), None);
        assert_eq!(check(&["list", &(long + "가")]), Some(Code::BadInput));
    }
}
