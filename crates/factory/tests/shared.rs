//! Go가 기대값을 쓴 사례(`testdata/factory/judge/*.json`)와 언어를 가리지 않는 `testdata/golden.json`으로
//! 판정이 Go와 같은지 본다.
//!
//! 기대값은 Go 테스트(`internal/pipeline`, `internal/agent`의 `sharedcases_test.go`)가 `UPDATE_FACTORY_CASES=1`일 때만 쓴다.

use std::path::Path;

use factory::core::{priority_rank, Cause, Feedback, Outcome, Status, Task};
use factory::judge::answer::{self, AnswerError, Review};
use factory::judge::prompt::{self, Implement, InstructionOptions, ReviewInput};
use factory::judge::spec;
use regex::Regex;
use serde_json::{json, Map, Value as Json};

fn load(path: &str) -> Json {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(path);
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn rows<'a>(file: &'a Json, what: &str) -> &'a [Json] {
    match file.as_array() {
        Some(rows) if !rows.is_empty() => rows,
        _ => panic!("{what}: 사례의 배열이 아님"),
    }
}

/// 사례마다 `run`이 낸 값을 같은 이름의 칸과 견준다. 다른 것을 모두 모아 한꺼번에 보인다.
fn check(name: &str, run: impl Fn(&Json) -> Json) {
    let file = load(&format!("factory/judge/{name}"));
    let mut diffs = Vec::new();
    for (i, case) in rows(&file, name).iter().enumerate() {
        let got = run(case);
        let got = got.as_object().expect("run은 칸의 이름과 값을 낸다");
        assert!(!got.is_empty());
        for (key, value) in got {
            let want = &case[key];
            if value != want {
                let label = case["name"].as_str().or(case["kind"].as_str());
                diffs.push(format!(
                    "{}번째 {:?}의 {key}\n  Rust {value}\n  Go   {want}",
                    i + 1,
                    label.unwrap_or_default()
                ));
            }
        }
    }
    assert!(
        diffs.is_empty(),
        "{name}: {}개 다름\n{}",
        diffs.len(),
        diffs.join("\n")
    );
}

/// 없는 칸은 Go의 빈 값이다. 형이 다른 값은 사례가 틀린 것이라 멈춘다.
fn text<'a>(case: &'a Json, key: &str) -> &'a str {
    match &case[key] {
        Json::Null => "",
        v => v
            .as_str()
            .unwrap_or_else(|| panic!("{key}가 글자가 아님: {v}")),
    }
}

fn number(case: &Json, key: &str) -> i64 {
    match &case[key] {
        Json::Null => 0,
        v => v
            .as_i64()
            .unwrap_or_else(|| panic!("{key}가 정수가 아님: {v}")),
    }
}

fn flag(case: &Json, key: &str) -> bool {
    match &case[key] {
        Json::Null => false,
        v => v
            .as_bool()
            .unwrap_or_else(|| panic!("{key}가 논리값이 아님: {v}")),
    }
}

fn items<'a>(case: &'a Json, key: &str) -> &'a [Json] {
    match &case[key] {
        Json::Null => &[],
        v => v
            .as_array()
            .unwrap_or_else(|| panic!("{key}가 목록이 아님: {v}")),
    }
}

fn texts(case: &Json, key: &str) -> Vec<String> {
    let read = |v: &Json| v.as_str().expect("글자의 목록이 아님").to_string();
    items(case, key).iter().map(read).collect()
}

fn task(case: &Json) -> Task {
    Task {
        id: text(case, "id").to_string(),
        title: text(case, "title").to_string(),
        body: text(case, "body").to_string(),
        status: Status::Ready,
        priority: 3,
        milestone: String::new(),
        blocked_by: Vec::new(),
        url: String::new(),
        author: String::new(),
        bug: false,
    }
}

#[test]
fn spec_gate_matches_go() {
    check("spec.json", |case| {
        let body = text(case, "body");
        json!({
            "problem": spec::spec_problem(body, &texts(case, "required")).unwrap_or_default(),
            "criteria": spec::criteria(body),
            "allowed_paths": spec::allowed_paths(body),
            "allows_test_deletion": spec::allows_test_deletion(body),
        })
    });
}

/// 숨은 글을 지우는 것이 글자 하나까지 Go와 같고, 일감의 제목과 본문 모두에 쓰인다.
#[test]
fn hidden_text_is_removed_like_go() {
    check("spec.json", |case| {
        let body = text(case, "body");
        let mut hidden = task(case);
        hidden.title = body.to_string();
        let seen = spec::visible(&hidden);
        assert_eq!(seen.title, seen.body);
        json!({"sanitized": seen.body})
    });
    check("hidden.json", |_| {
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for c in ('\0'..=char::MAX).filter(|c| spec::sanitize(&c.to_string()).is_empty()) {
            let c = u32::from(c);
            match ranges.last_mut() {
                Some((_, last)) if *last + 1 == c => *last = c,
                _ => ranges.push((c, c)),
            }
        }
        let ranges: Vec<Json> = ranges
            .iter()
            .map(|(first, last)| json!({"first": first, "last": last}))
            .collect();
        json!({"ranges": ranges})
    });
}

/// 저널과 CLI에 적는 글자, 답의 표시가 Go의 상수와 같고 빠진 것이 없다.
#[test]
fn words_match_go() {
    check("words.json", |case| {
        let words: Vec<&str> = match text(case, "kind") {
            "Status" => Status::ALL.iter().map(|s| s.as_str()).collect(),
            "Outcome" => Outcome::ALL.iter().map(|o| o.as_str()).collect(),
            "Cause" => Cause::ALL.iter().map(|c| c.as_str()).collect(),
            "Marker" => vec![
                answer::BLOCKED_MARKER,
                answer::QUESTION_MARKER,
                answer::DELETE_MARKER,
                answer::MISMATCH_MARKER,
                prompt::SECURITY_MARK,
                spec::ALLOW_TEST_DELETION,
                answer::NO_ISSUE_GIVEN,
            ],
            kind => panic!("모르는 종류 {kind}"),
        };
        json!({ "words": words })
    });
    check(
        "rank.json",
        |case| json!({"rank": priority_rank(text(case, "name"))}),
    );
    let file = load("factory/judge/agent-words.json");
    for case in rows(&file, "agent-words.json") {
        // Rust는 `\d`를 쓰지 않으므로 Go의 패턴을 같은 뜻의 꼴로 바꿔 견준다
        let want: Vec<String> = texts(case, "words")
            .iter()
            .map(|w| w.replace(r"\d", "[0-9]"))
            .collect();
        let got = match text(case, "kind") {
            "transient" => answer::DEFAULT_TRANSIENT_PATTERNS,
            "limit" => answer::DEFAULT_LIMIT_PATTERNS,
            "subtype" => &[answer::SUBTYPE_MAX_BUDGET, answer::SUBTYPE_MAX_TURNS],
            kind => panic!("모르는 종류 {kind}"),
        };
        assert_eq!(got, want, "{case}");
    }
}

/// 지시 글이 Go와 글자 그대로 같다. 종류가 빠지지 않는지는 Go `TestJudge_SharedCasesCoverEveryInstruction`이 본다.
#[test]
fn prompts_match_go() {
    check("prompt.json", |case| {
        let task = task(case);
        let (command, output) = (text(case, "command"), text(case, "output"));
        let protected = texts(case, "protected");
        let issues = texts(case, "issues");
        let input = ReviewInput {
            task: &task,
            diff: text(case, "diff"),
            verify_output: text(case, "verify"),
            test_changes: text(case, "test_changes"),
        };
        let written = match text(case, "kind") {
            "implement" => prompt::implement(
                &task,
                Implement {
                    memo: text(case, "memo"),
                    human: text(case, "human"),
                    feedback: text(case, "feedback"),
                    protected: &protected,
                    ask: flag(case, "ask"),
                },
            ),
            "control" => prompt::control(&task, text(case, "feedback")),
            "review" => prompt::review(input, &texts(case, "criteria")),
            "second_review" => prompt::second_review(
                input,
                text(case, "threat_model"),
                flag(case, "mark_security"),
            ),
            "spec_check" => prompt::spec_check(&task),
            "keys" => prompt::keys(&issues, &texts(case, "known")),
            "feedback_setup" => prompt::feedback_setup(command, output),
            "feedback_verify" => prompt::feedback_verify(command, output),
            "feedback_tests_missing" => prompt::feedback_tests_missing(&texts(case, "files")),
            "feedback_tests_weakened" => {
                prompt::feedback_tests_weakened(&texts(case, "files"), &texts(case, "skipped"))
                    .unwrap_or_default()
            }
            "feedback_repro" => prompt::feedback_repro().to_string(),
            "feedback_review" => prompt::feedback_review(&issues.join("\n- ")),
            "feedback_undeleted" => {
                let refused = items(case, "refused").iter();
                let refused: Vec<(String, String)> = refused
                    .map(|r| (text(r, "path").to_string(), text(r, "reason").to_string()))
                    .collect();
                let paths: Vec<&String> = refused.iter().map(|(path, _)| path).collect();
                let deletes = answer::deletes(text(case, "answer"));
                assert_eq!(paths, deletes.iter().collect::<Vec<_>>());
                prompt::feedback_undeleted(&refused).unwrap_or_default()
            }
            "format_feedback" => {
                let read = |i: &Json| Feedback {
                    author: text(i, "author").to_string(),
                    body: text(i, "body").to_string(),
                    path: text(i, "path").to_string(),
                    line: number(i, "line"),
                };
                let given: Vec<Feedback> = items(case, "items").iter().map(read).collect();
                prompt::format_feedback(&given)
            }
            "instructions" => {
                let o = &case["options"];
                let options = InstructionOptions {
                    spec_check: flag(o, "SpecCheck"),
                    control: flag(o, "Control"),
                    ask_questions: flag(o, "AskQuestions"),
                    review: flag(o, "Review"),
                    review_criteria: flag(o, "ReviewCriteria"),
                    second_review: flag(o, "SecondReview"),
                };
                let all: Vec<Json> = prompt::instructions(options, &protected)
                    .iter()
                    .map(|i| json!({"name": i.name, "text": i.text}))
                    .collect();
                return json!({ "instructions": all });
            }
            kind => panic!("모르는 지시 종류 {kind}"),
        };
        json!({ "text": written })
    });
}

/// Go는 빈 칸을 적지 않는다.
fn without_empty(pairs: &[(&str, Json)]) -> Json {
    let empty = |v: &Json| *v == json!("") || *v == json!([]);
    let kept = pairs.iter().filter(|(_, v)| !empty(v));
    Json::Object(Map::from_iter(
        kept.map(|(k, v)| (k.to_string(), v.clone())),
    ))
}

fn verdict(r: Result<Review, AnswerError>) -> Json {
    match r {
        Ok(r) => without_empty(&[
            ("verdict", json!(r.verdict.as_str())),
            ("issues", json!(r.issues)),
            ("criteria", json!(r.criteria)),
        ]),
        Err(e) => json!({"error": e.to_string()}),
    }
}

#[test]
fn answers_match_go() {
    check("answer.json", |case| {
        let given = text(case, "answer");
        let n = number(case, "n") as usize;
        let keys = answer::parse_keys(given, n);
        let spec_check = match answer::parse_spec_check(given) {
            Ok(s) => json!({"ready": s.ready, "questions": s.questions}),
            Err(e) => json!({"ready": false, "questions": [], "error": e.to_string()}),
        };
        json!({
            "blocked": answer::blocked_reason(given),
            "questions": answer::questions(given),
            "deletes": answer::deletes(given),
            "mismatches": answer::doc_mismatches(given),
            "review": verdict(answer::parse_review(given)),
            "review_by_item": verdict(answer::parse_review_criteria(given, &texts(case, "items"))),
            "spec_check": spec_check,
            "keyed": answer::keyed_issues(&vec!["지적".to_string(); n + 1], &keys),
            "keys": keys,
        })
    });
}

fn patterns(sources: &[&str]) -> Vec<Regex> {
    let compile = |s: &&str| Regex::new(s).expect("기본 패턴이 틀림");
    sources.iter().map(compile).collect()
}

#[test]
fn agent_output_matches_go() {
    let transient = patterns(answer::DEFAULT_TRANSIENT_PATTERNS);
    let limits = patterns(answer::DEFAULT_LIMIT_PATTERNS);
    check("agent.json", |case| {
        let out = text(case, "output");
        let r = answer::parse_agent_output(out);
        json!({
            "text": r.text,
            "cost_micros": r.cost_micros,
            "turns": r.turns,
            "subtype": r.subtype,
            "model": r.model,
            "transient_line": answer::transient_line(out, &transient).unwrap_or_default(),
            "limit_line": answer::limit_line(out, &limits).unwrap_or_default(),
            "with_earlier":
                answer::with_earlier(out, number(case, "earlier_cost"), number(case, "earlier_turns")),
        })
    });
}

/// Go와 일부러 다르게 둔 자리다. 까닭은 `docs/design/rust-stage4.md`의 「처음부터 아는 차이」에 있다.
#[test]
fn known_differences_from_go() {
    // Go는 앞 목록의 `true`가 남아 충족으로 읽는다
    let given = r#"{"verdict":"approve","criteria":[true],"criteria":[null]}"#;
    let review = answer::parse_review(given).expect("판정을 읽지 못함");
    assert_eq!(review.criteria, [false]);

    // Go는 음수로 돈다
    let out = r#"{"result":"a","total_cost_usd":1e300,"num_turns":9223372036854775807}"#;
    let read = answer::parse_agent_output(&answer::with_earlier(out, 1_000_000, 1));
    assert!(read.cost_micros > i64::MAX / 2);
    assert_eq!(read.turns, i64::MAX);

    // Go는 만 겹까지만 읽는다
    let deep = "[".repeat(20_000) + &"]".repeat(20_000);
    let given = format!(r#"{{"verdict":"approve","x":{deep}}}"#);
    assert!(answer::parse_review(&given).is_ok());
}

/// Go `TestGolden`과 같은 절 넷을 본다.
#[test]
fn golden_file_passes() {
    let golden = load("golden.json");
    for case in rows(&golden["spec_gate"], "spec_gate") {
        let passed = spec::spec_problem(text(case, "body"), &[]).is_none();
        assert_eq!(passed, flag(case, "ok"), "{case}");
    }
    for case in rows(&golden["sanitize"], "sanitize") {
        assert_eq!(spec::sanitize(text(case, "in")), text(case, "out"));
    }
    for case in rows(&golden["review"], "review") {
        // 빈 값이면 읽지 못해 오류여야 한다
        let got = answer::parse_review(text(case, "answer")).map(|r| r.verdict.as_str());
        assert_eq!(got.unwrap_or(""), text(case, "verdict"), "{case}");
    }
    for case in rows(&golden["blocked"], "blocked") {
        let want = flag(case, "blocked").then(|| text(case, "reason").to_string());
        assert_eq!(answer::blocked_reason(text(case, "answer")), want, "{case}");
    }
}
