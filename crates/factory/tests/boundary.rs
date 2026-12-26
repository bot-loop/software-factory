//! 층의 경계를 소스에서 지킨다. 판정은 파일, 프로세스, 네트워크, 환경변수, 시계를 모른다.
//!
//! 단위마다 새 파일을 `LAYERS`에 더한다.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Layer {
    /// 크레이트의 첫 파일. 모듈 선언만 있다
    Root,
    /// 자료형. 아무 층에도 기대지 않는다
    Core,
    /// 판정. `core`에만 기댄다
    Judge,
    /// 설정 글을 풀고 검사한다. 글은 받기만 한다
    Config,
    /// 바깥 도구의 역할과 멈춤. 바깥 가운데 시계만 안다
    Roles,
    /// 어댑터. 파일, 프로세스, 네트워크를 만진다
    Io,
    /// 일감 하나의 흐름. 바깥은 `io`로만 만진다
    Pipeline,
    /// 명령줄. 환경변수, 표준 출력, 종료 코드를 안다
    Cli,
}

/// `src` 아래의 파일과 그 층이다.
const LAYERS: &[(&str, Layer)] = &[
    ("lib.rs", Layer::Root),
    ("core.rs", Layer::Core),
    ("config.rs", Layer::Config),
    ("judge/mod.rs", Layer::Judge),
    ("judge/address.rs", Layer::Judge),
    ("judge/answer.rs", Layer::Judge),
    ("judge/blocks.rs", Layer::Judge),
    ("judge/comments.rs", Layer::Judge),
    ("judge/diff.rs", Layer::Judge),
    ("judge/hidden.rs", Layer::Judge),
    ("judge/markup.rs", Layer::Judge),
    ("judge/outgoing.rs", Layer::Judge),
    ("judge/paths.rs", Layer::Judge),
    ("judge/plan.rs", Layer::Judge),
    ("judge/prompt.rs", Layer::Judge),
    ("judge/replay.rs", Layer::Judge),
    ("judge/spec.rs", Layer::Judge),
    ("roles.rs", Layer::Roles),
    ("io/mod.rs", Layer::Io),
    ("io/agent.rs", Layer::Io),
    ("io/draft.rs", Layer::Io),
    ("io/git.rs", Layer::Io),
    ("io/github.rs", Layer::Io),
    ("io/heartbeat.rs", Layer::Io),
    ("io/host.rs", Layer::Io),
    ("io/http.rs", Layer::Io),
    ("io/jira.rs", Layer::Io),
    ("io/localmd.rs", Layer::Io),
    ("io/notify.rs", Layer::Io),
    ("io/proc.rs", Layer::Io),
    ("io/replay.rs", Layer::Io),
    ("io/runner.rs", Layer::Io),
    ("io/state.rs", Layer::Io),
    ("io/workspace.rs", Layer::Io),
    ("pipeline/mod.rs", Layer::Pipeline),
    ("pipeline/poll.rs", Layer::Pipeline),
    ("pipeline/publish.rs", Layer::Pipeline),
    ("pipeline/recorder.rs", Layer::Pipeline),
    ("pipeline/resume.rs", Layer::Pipeline),
    ("pipeline/rework.rs", Layer::Pipeline),
    ("pipeline/run.rs", Layer::Pipeline),
    ("pipeline/scout.rs", Layer::Pipeline),
    ("pipeline/settle.rs", Layer::Pipeline),
    ("cli/mod.rs", Layer::Cli),
    ("cli/digest.rs", Layer::Cli),
    ("cli/doctor.rs", Layer::Cli),
    ("cli/extract.rs", Layer::Cli),
    ("cli/findings.rs", Layer::Cli),
    ("cli/init.rs", Layer::Cli),
    ("cli/replay.rs", Layer::Cli),
    ("cli/status.rs", Layer::Cli),
    ("main.rs", Layer::Cli),
];

/// 순수한 층의 소스에 나오면 안 되는 이름이다. 주석과 공백을 지운 소스에서 찾는다.
/// 묶은 `use`와 별명은 경로를 숨기므로 아예 쓰지 않는다. `std::path`는 글로 다루는 함수만 쓴다.
const FORBIDDEN: &[&str] = &[
    "std::fs",
    "std::process",
    "std::net",
    "std::env",
    "std::thread",
    "std::os",
    "std::io",
    "std::{",
    "std::*",
    "usestdas",
    "use::stdas",
    "externcrate",
    "print!",
    "println!",
    "dbg!",
    "SystemTime",
    "Instant::now",
    "Zoned::now",
    "Timestamp::now",
    ".exists(",
    ".try_exists(",
    ".is_file(",
    ".is_dir(",
    ".is_symlink(",
    ".canonicalize(",
    ".metadata(",
    ".symlink_metadata(",
    ".read_dir(",
    ".read_link(",
    "reqwest",
    "rustix",
    "rusqlite",
    "libc::",
    "crate::{",
    "crate::*",
    "usecrateas",
    "super::super",
    "crate::io",
    "crate::pipeline",
    "crate::cli",
];

/// 자식 프로세스를 띄우는 길이다. `io/proc.rs`에만 있어야 한다.
const SPAWNS: &[&str] = &[
    "Command::new",
    "process::Command",
    "process::{",
    "process::*",
    "process::Child",
    "usestd::process;",
    "usestd::processas",
];

/// 셸의 이름이다. 따옴표까지 찾는다.
const SHELLS: &[&str] = &[
    r#""sh""#,
    r#""bash""#,
    r#""zsh""#,
    r#""dash""#,
    r#"/sh""#,
    r#"/bash""#,
    r#"/zsh""#,
    r#""env""#,
];

/// 셸을 부르는 자리. 설계가 정한 곳은 둘이다: `doctor`의 도구 찾기와 레포가 적은 명령.
/// 사례의 `holdout` 명령도 레포가 적은 명령과 같은 자리로 돈다.
const SHELL_SITES: &[&str] = &["cli/doctor.rs", "io/workspace.rs"];

/// 네트워크로 나가는 길이다. `io/http.rs`에만 있어야 한다.
const NETWORK: &[&str] = &[
    "reqwest",
    "hyper",
    "std::net",
    "std::os::unix::net",
    "TcpStream",
    "UdpSocket",
    "UnixStream",
    "ToSocketAddrs",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn read(name: &str) -> String {
    let path = root().join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// `src` 아래 Rust 파일의 이름이다. `src`를 뗀 꼴이고 나누는 글자는 `/`다.
fn sources(dir: &Path) -> Vec<String> {
    let name = |path: PathBuf| {
        let name = path.strip_prefix(root()).expect("src 밖의 파일");
        name.to_string_lossy().replace('\\', "/")
    };
    rust_files(dir).into_iter().map(name).collect()
}

/// 폴더와 그 아래의 Rust 파일이다.
fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    let mut out = Vec::new();
    for entry in entries {
        let path = entry.expect("폴더를 읽지 못함").path();
        if path.is_dir() {
            out.extend(rust_files(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    out
}

/// 줄 전체가 주석인 줄을 뺀 소스다.
fn code(source: &str) -> String {
    let lines = source.lines();
    lines
        .filter(|line| !line.trim_start().starts_with("//"))
        .map(|line| format!("{line}\n"))
        .collect()
}

fn forbidden_names(source: &str) -> Vec<&'static str> {
    found_names(source, FORBIDDEN)
}

/// 주석과 공백을 지운 소스에 나오는 이름이다.
fn found_names(source: &str, names: &[&'static str]) -> Vec<&'static str> {
    let packed: String = code(source).split_whitespace().collect();
    let names = names.iter().copied();
    names.filter(|name| packed.contains(name)).collect()
}

fn files_in(layer: Layer) -> impl Iterator<Item = &'static str> {
    let listed = LAYERS.iter().filter(move |(_, l)| *l == layer);
    listed.map(|(name, _)| *name)
}

/// 유니코드를 보는 정규식 묶음이 든 줄이다. ASCII로 적은 `(?-u:\b)`는 뺀다.
fn unicode_classes(source: &str) -> Vec<String> {
    let names = [r"\b", r"\B", r"\d", r"\D", r"\s", r"\S", r"\w", r"\W"];
    code(source)
        .lines()
        .filter(|line| {
            let line = line.replace(r"(?-u:\b)", "");
            names.iter().any(|name| line.contains(name))
        })
        .map(str::to_string)
        .collect()
}

fn pure_files() -> impl Iterator<Item = &'static str> {
    let pure = |l: &Layer| matches!(l, Layer::Core | Layer::Judge | Layer::Config);
    LAYERS.iter().filter(move |(_, l)| pure(l)).map(|(n, _)| *n)
}

#[test]
fn judge_modules_have_no_io() {
    for file in pure_files() {
        let found = forbidden_names(&read(file));
        assert!(found.is_empty(), "{file}가 입출력을 앎: {found:?}");
    }
    // 자료형은 판정에 기대지 않고, 판정과 설정은 역할을 모른다
    assert!(!code(&read("core.rs")).contains("judge"));
    for file in pure_files() {
        let source = code(&read(file));
        assert!(!source.contains("crate::roles"), "{file}가 역할을 앎");
    }
    for file in files_in(Layer::Roles) {
        assert_eq!(forbidden_names(&read(file)), ["Instant::now"], "{file}");
    }
    // 입출력을 하는 층에서는 같은 목록이 걸려야 찾기가 헛돌지 않은 것이다
    let mut found = BTreeSet::new();
    for file in files_in(Layer::Io) {
        let names = forbidden_names(&read(file));
        let above = |n: &&str| ["crate::pipeline", "crate::cli"].contains(n);
        assert!(!names.iter().any(above), "{file}가 위층을 앎: {names:?}");
        found.extend(names);
    }
    for name in ["std::fs", "std::process", "std::env", "std::thread"] {
        assert!(found.contains(name), "io에서 {name}을 찾지 못함: {found:?}");
    }
}

/// 흐름과 명령줄도 파일, 프로세스, 네트워크를 직접 열지 않는다. 흐름은 환경변수와 시계도 모른다.
#[test]
fn upper_layers_touch_the_outside_only_through_io() {
    for file in files_in(Layer::Pipeline) {
        let found = forbidden_names(&read(file));
        assert!(found.iter().all(|n| *n == "crate::io"), "{file}: {found:?}");
    }
    assert_eq!(
        forbidden_names(&read("cli/mod.rs")),
        [
            "std::process",
            "std::env",
            "std::thread",
            "std::io",
            "crate::io",
            "crate::pipeline"
        ]
    );
    assert_eq!(
        forbidden_names(&read("cli/replay.rs")),
        ["std::io", "Instant::now", "crate::io"]
    );
    assert_eq!(forbidden_names(&read("cli/status.rs")), ["crate::pipeline"]);
    assert_eq!(
        forbidden_names(&read("cli/findings.rs")),
        ["std::io", "crate::io", "crate::pipeline"]
    );
    for file in ["digest", "doctor", "extract", "init"] {
        let found = forbidden_names(&read(&format!("cli/{file}.rs")));
        assert_eq!(found, ["std::io", "crate::io"], "cli/{file}.rs");
    }
    assert_eq!(forbidden_names(&read("main.rs")), ["std::process"]);
}

/// 저널은 `Masked`를 모르므로 거기에 글을 적는 길을 한 파일로 묶는다. 그 파일의 함수는 글을 `Masked`로만 받는다.
#[test]
fn only_the_recorder_writes_text() {
    found_only_in(
        "pipeline/recorder.rs",
        &["CoreJournal", "StepRecord", "Finish{", "record_verdict"],
    );
    // 이름을 숨기는 꼴로도 가져오지 않는다
    for file in sources(&root()) {
        let hidden = found_names(&read(&file), &["journal::*", "usejournalas", "usejournal;"]);
        assert!(hidden.is_empty(), "{file}: {hidden:?}");
    }
    // 글(`&str`, `String`)을 그대로 받는 자리는 글이 이름이나 해시인 것뿐이다
    let packed: String = code(&read("pipeline/recorder.rs"))
        .split_whitespace()
        .collect();
    let plain: Vec<&str> = packed
        .split("fn")
        .skip(1)
        .filter_map(|f| f.split('{').next())
        .filter(|head| head.contains("&self") && head.contains("str"))
        .collect();
    assert_eq!(
        plain,
        [
            // 일감 ID
            "start(&self,task:&str,title:&Masked,bug:bool)->Result<i64>",
            // 단계 이름은 소스에 적힌 글이다
            "findings(&self,run:i64,attempt:i64,step:&'staticstr,found:&[(Masked,Masked)],)->Result<()>",
            // 이 바이너리의 버전
            "versions(&self,run:i64,factory:&str,agent:&Masked)->Result<()>",
            "base_sha(&self,run:i64,sha:&str)->Result<()>",
            "pushed(&self,run:i64,sha:&str)->Result<()>",
            "done(&self,run:i64,name:&str)->Result<Option<DoneStep>>",
            "spec_blocks(&self,task:&str)->Result<i64>",
            "last_handled(&self,task:&str)->Result<Timestamp>",
            "ci_rework(&self,run:i64,sha:&str)->Result<()>",
            "ci_reworks(&self,task:&str,sha:&str)->Result<CiReworks>",
            // 결말의 이름은 소스에 적힌 글이고 나머지는 커밋이다
            "settle(&self,task:&str,s:&Settled)->Result<()>",
            "merge_sha(&self,task:&str,c:&MergeCommit)->Result<()>",
            "pending_review(&self,task:&str)->Result<Option<Pending>>",
            // 점검 이름은 대상 레포의 설정에서, 일감 ID는 창구에서 온다
            "check_task(&self,check:&str)->Result<Option<CheckTask>>",
            "record_check(&self,check:&str,task:&str)->Result<()>",
            // 진행 로그. 받은 뒤에 가린다
            "line(&self,text:&str)",
        ]
    );
}

/// `names`가 `only`에만 나오는지 본다. 심은 글로 찾기가 헛돌지 않는지도 본다.
fn found_only_in(only: &str, names: &[&'static str]) {
    let mut using = Vec::new();
    for file in sources(&root()) {
        let found = found_names(&read(&file), names);
        if !found.is_empty() {
            using.push((file, found));
        }
    }
    let files: Vec<&str> = using.iter().map(|(f, _)| f.as_str()).collect();
    assert_eq!(files, [only], "{using:?}");
    for name in names {
        let planted = format!("fn f() {{\n    {name} x\n}}\n");
        assert!(found_names(&planted, names).contains(name), "{name}");
    }
}

/// 인자가 셸을 거치지 않는지, 멈출 때 끝내는지를 `io/proc.rs` 한 곳에서만 지키면 되게 한다.
#[test]
fn only_proc_spawns() {
    found_only_in("io/proc.rs", SPAWNS);
    assert!(code(&read("io/proc.rs")).contains("Command::new("));
}

/// 요청의 상한, 리다이렉트, 오류 글의 가림을 `io/http.rs` 한 곳에서만 지키면 되게 한다.
#[test]
fn only_http_reaches_the_network() {
    found_only_in("io/http.rs", NETWORK);
    let source = read("io/http.rs");
    assert_eq!(code(&source).matches("Client::builder()").count(), 1);
}

/// 병합을 부르는 글자다. 앞의 둘은 REST 경로, 다음 둘은 GraphQL, 마지막은 명령이다.
const MERGE_CALLS: &[&str] = &[
    "/merge",
    "|merges",
    "mergePullRequest",
    "enablePullRequestAutoMerge",
    "gh pr merge",
];

/// 병합을 부르는 글자가 든 줄이다. 줄 전체가 주석인 줄은 뺀다.
fn merge_calls(source: &str) -> Vec<String> {
    let code = code(source);
    let lines = code.lines().map(str::trim);
    lines
        .filter(|line| MERGE_CALLS.iter().any(|call| line.contains(call)))
        .map(str::to_string)
        .collect()
}

/// 병합은 사람만 한다. 병합을 부르는 글자는 요청을 막는 정규식 한 줄에만 있다. Go `TestSource_HasNoMergeCall`.
#[test]
fn source_has_no_merge_call() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let (mut files, mut found) = (0, Vec::new());
    for entry in std::fs::read_dir(&crates).expect("crates 폴더") {
        let src = entry.expect("폴더를 읽지 못함").path().join("src");
        for path in rust_files(&src) {
            files += 1;
            let source = std::fs::read_to_string(&path).expect("소스를 읽지 못함");
            let name = path.strip_prefix(&crates).expect("crates 밖의 파일");
            let name = name.to_string_lossy().into_owned();
            found.extend(merge_calls(&source).into_iter().map(|l| (name.clone(), l)));
        }
    }
    let guard = r##"const MERGE_ENDPOINT: &str = r"^/(pulls/[^/]+/merge|merges)/?$";"##;
    let allowed = ("factory/src/io/github.rs".to_string(), guard.to_string());
    assert_eq!(found, [allowed]);
    assert!(files > 40, "Rust 파일 {files}개만 봤음");
    for call in MERGE_CALLS {
        assert_eq!(merge_calls(&format!("// {call}\nf(\"x{call}\");")).len(), 1);
    }
}

/// 팩토리가 만든 글이나 일감의 글이 셸에 닿지 않게, 셸을 부르는 자리를 정해 둔 곳으로 묶는다.
#[test]
fn shell_is_used_only_for_repository_commands() {
    let mut sites = Vec::new();
    for file in sources(&root()) {
        let packed: String = code(&read(&file)).split_whitespace().collect();
        let found = SHELLS.iter().map(|name| packed.matches(name).count());
        sites.extend(std::iter::repeat_n(file, found.sum()));
    }
    sites.sort();
    assert_eq!(sites, SHELL_SITES);
    // 그 자리의 인자는 레포가 적은 명령 하나뿐이고 이어 붙이지 않는다
    let packed: String = code(&read("io/workspace.rs")).split_whitespace().collect();
    assert!(packed.contains(r#"["sh","-c",command].map(String::from)"#));
    // doctor의 셸 글은 소스에 적힌 것이고, 레포에서 온 이름은 인자로만 간다
    let doctor: String = code(&read("cli/doctor.rs")).split_whitespace().collect();
    assert!(doctor.contains("script:&'staticstr"));
    assert!(doctor.contains(r#"["sh","-c",script].into_iter().chain(args."#));
    for leak in ["leak()", "from_raw_parts", "transmute"] {
        assert!(!doctor.contains(leak), "{leak}");
    }
}

/// 셸 글을 풀 때 쓰는 것들이다. 낱말 나누기, 셸 문법의 이름, 명령 앞의 감싸개, 셸 내장.
const SHELL_PARSING: &[&str] = &[
    "brush",
    "Regex",
    "re(",
    "split_whitespace",
    "split_ascii_whitespace",
    "char_indices",
    ".chars()",
    ".bytes()",
    ".as_bytes()",
    "split_once",
    "strip_prefix",
    "&&\"",
    "\"|\"",
    "'|'",
    "';'",
    "'$'",
    "'&'",
    "\"timeout\"",
    "\"nohup\"",
    "\"exec\"",
    "\"nice\"",
    "\"cd\"",
    "\"[[",
    "heredoc",
];

/// 셸 글을 읽는 곳은 `shellnames` 하나다. `doctor`가 스스로 풀면 도구를 놓치는 규칙이 두 벌이 된다.
#[test]
fn doctor_uses_shellnames() {
    let doctor = read("cli/doctor.rs");
    let packed: String = code(&doctor).split_whitespace().collect();
    for call in [
        "shellnames::command_names(command)",
        "shellnames::dialect(command)",
    ] {
        assert_eq!(packed.matches(call).count(), 1, "{call}");
    }
    assert_eq!(found_names(&doctor, SHELL_PARSING), [""; 0]);
    for name in SHELL_PARSING {
        let planted = format!("fn f() {{\n    x {name} y\n}}\n");
        assert!(
            found_names(&planted, SHELL_PARSING).contains(name),
            "{name}"
        );
    }
    found_only_in("cli/doctor.rs", &["shellnames::"]);
}

/// Go 사용법 글에 있는 명령을 모두 받고, 그 설명도 그대로 보인다.
#[test]
fn every_go_command_exists() {
    let go = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cmd/factory/main.go");
    let go = std::fs::read_to_string(go).expect("cmd/factory/main.go");
    let usage = go.split_once("const usage = `").expect("사용법 글").1;
    let usage = usage.split_once('`').expect("사용법 글의 끝").0;

    // 어떤 명령도 실제로 돌지 않게 없는 설정을 준다
    let run = |args: &[&str]| {
        let mut factory = std::process::Command::new(env!("CARGO_BIN_EXE_factory"));
        factory.args(["-c", "/없는 폴더/factory.yaml"]).args(args);
        let out = factory.output().expect("factory를 띄우지 못함");
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        String::from_utf8(out.stderr).expect("UTF-8")
    };
    let ours = run(&[]);
    let mut commands = Vec::new();
    for line in usage.lines() {
        assert!(ours.contains(line), "사용법에 없는 줄: {line}");
        let Some(line) = line.strip_prefix("  ") else {
            continue;
        };
        let mut words = line.split_whitespace();
        let mut command = vec![words.next().expect("명령 이름")];
        if command == ["replay"] {
            command.extend(words.next());
        }
        commands.push(command);
    }
    assert!(commands.len() >= 13, "{commands:?}");
    for command in &commands {
        let said = run(command);
        assert!(!said.contains("모릅니다"), "{command:?}: {said}");
    }
    for unknown in [&["findoctor"][..], &["replay", "extra"]] {
        assert!(run(unknown).contains("모릅니다"), "{unknown:?}");
    }
}

/// 찾기가 헛돌지 않는지 심은 글로 본다.
#[test]
fn the_search_finds_what_it_looks_for() {
    for name in FORBIDDEN {
        let planted = format!("fn f() {{\n    {name}x\n}}\n");
        assert!(forbidden_names(&planted).contains(name), "{name}");
    }
    assert_eq!(
        forbidden_names("use std::\n    fs::File;\n// std::env\n"),
        ["std::fs"]
    );
    assert!(forbidden_names(include_str!("boundary.rs")).len() > 1);

    assert_eq!(unicode_classes(r#"re(r"(?-u:\b)a[0-9]\t\n")"#).len(), 0);
    for class in [r"\bTBD", r"\d+", r"\s*", r"[^\w]", r"(?-u:\b)a\S"] {
        assert_eq!(unicode_classes(class).len(), 1, "{class}");
    }
}

#[test]
fn every_source_file_belongs_to_a_layer() {
    let found: BTreeSet<String> = sources(&root()).into_iter().collect();
    let listed: BTreeSet<String> = LAYERS.iter().map(|(name, _)| name.to_string()).collect();
    assert_eq!(listed.len(), LAYERS.len(), "두 번 적은 파일이 있음");
    assert_eq!(found, listed, "왼쪽은 src의 파일, 오른쪽은 LAYERS");
    for (name, layer) in LAYERS {
        let in_judge = name.starts_with("judge/");
        assert_eq!(in_judge, *layer == Layer::Judge, "{name}의 층이 {layer:?}");
        let in_io = name.starts_with("io/");
        assert_eq!(in_io, *layer == Layer::Io, "{name}의 층이 {layer:?}");
        let in_pipeline = name.starts_with("pipeline/");
        assert_eq!(in_pipeline, *layer == Layer::Pipeline, "{name}: {layer:?}");
        let in_cli = name.starts_with("cli/") || *name == "main.rs";
        assert_eq!(in_cli, *layer == Layer::Cli, "{name}: {layer:?}");
    }
}

/// Go의 `\b`, `\d`, `\s`, `\w`는 ASCII만 본다. `regex`는 유니코드를 보므로 그대로 쓰면 한글이 붙은 글에서 갈린다.
#[test]
fn judge_patterns_are_ascii() {
    for file in pure_files() {
        let found = unicode_classes(&read(file));
        assert!(found.is_empty(), "{file}: {found:?}");
    }
    assert!(read("judge/spec.rs").contains(r"(?-u:\b)"));
}
