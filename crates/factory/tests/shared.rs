//! Go가 기대값을 쓴 사례(`testdata/factory/judge/*.json`)와 언어를 가리지 않는 `testdata/golden.json`으로
//! 판정이 Go와 같은지 본다.
//!
//! 기대값은 Go 테스트(`internal/pipeline`, `internal/workspace`, `internal/agent`의 `sharedcases_test.go`)가 `UPDATE_FACTORY_CASES=1`일 때만 쓴다.

use std::path::Path;

use factory::core::{priority_rank, Cause, Feedback, Outcome, Status, Task};
use factory::judge::answer::{self, AnswerError, Review};
use factory::judge::diff::{self, Size, TestChange};
use factory::judge::outgoing::{self, Masked, Masker, Secrets};
use factory::judge::paths::{self, Rules};
use factory::judge::plan::{self, CheckCommand, CheckPlan, CiRework, LastCheck, ShadowInput};
use factory::judge::plan::{News, NewsEntry, ProjectNews};
use factory::judge::prompt::{self, Implement, InstructionOptions, ReviewInput};
use factory::judge::spec;
use jiff::{SignedDuration, Timestamp};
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

    // Go 1.27의 유니코드 17에서는 보이는 글자다. Rust는 모르는 글자를 이스케이프한다
    let note = diff::dependency_note(&["\u{88f}/go.mod".to_string()]);
    assert!(note.contains(r#"- `"\u088f/go.mod"`"#), "{note}");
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

/// 대상 레포 설정의 규칙이 어느 파일에 맞는지, 읽을 수 없는 규칙의 오류 글이 무엇인지가 Go와 같다.
#[test]
fn path_rules_match_go() {
    check("paths.json", |case| {
        let rules = if flag(case, "default") {
            paths::DEFAULT_PROTECTED
                .iter()
                .map(|r| r.to_string())
                .collect()
        } else {
            texts(case, "rules")
        };
        let files = texts(case, "files");
        let error =
            |r: &String| paths::check_rule(r).map_or_else(|e| e.to_string(), |()| String::new());
        json!({
            "rules": rules,
            "errors": rules.iter().map(error).collect::<Vec<_>>(),
            "inside": paths::inside(&Rules::new(&rules), &files),
            "outside": paths::outside(&Rules::new(&rules), &files),
        })
    });
}

fn masker(case: &Json) -> Masker {
    let values = texts(case, "secrets").into_iter().enumerate();
    let secrets: Secrets = values.map(|(i, v)| (format!("S{i}"), v)).collect();
    Masker::new(&secrets)
}

#[test]
fn body_lines_match_go() {
    check("body-line.json", |case| {
        let m = masker(case);
        let given = text(case, "text");
        json!({"line": m.body_line(given).as_str(), "masked": m.text(given).as_str()})
    });
}

/// 끊은 글은 빈칸만 늘고 줄바꿈과 다른 공백은 그대로다.
#[test]
fn cut_refs_matches_go() {
    for name in ["cut-refs.json", "body-line.json"] {
        check(name, |case| {
            let m = masker(case);
            json!({"cut": m.cut_refs(&m.text(text(case, "text"))).as_str()})
        });
    }
}

/// 비밀값이 자르는 경계에 걸쳐도 앞뒤 조각이 남지 않는다.
#[test]
fn masking_happens_before_clipping() {
    const MAX_CHARS: usize = 2000; // Go noteMaxRunes
    check("clip.json", |case| {
        let m = masker(case);
        let pad = "가".repeat(number(case, "pad") as usize);
        let given = format!("{pad}{}", text(case, "text"));
        let clipped = m.clip(&given, MAX_CHARS);
        let tail = m.tail(&given, number(case, "bytes") as usize);
        json!({
            "clipped": clipped.as_str().strip_prefix(&pad).expect("앞에 붙인 글이 잘림"),
            "tail": tail.as_str(),
        })
    });

    let secrets: Secrets = [("KEY".to_string(), "fake-value-1".to_string())]
        .into_iter()
        .collect();
    let m = Masker::new(&secrets);
    for max in 0..20 {
        let (head, tail) = (
            m.clip("fake-value-1 뒤", max),
            m.tail("앞 fake-value-1", max),
        );
        assert!(!head.as_str().contains("fake"), "{max}: {head:?}");
        assert!(!tail.as_str().contains("-1"), "{max}: {tail:?}");
    }
}

/// `Masked::literal`은 소스에 적힌 글만 받는다. 돌면서 만든 글을 넘기면 컴파일되지 않는지는 그 함수의 문서 테스트가 본다.
/// 만든 글을 `'static`으로 바꾸는 길도 소스에 없어야 한다.
#[test]
fn masked_literal_takes_only_source_text() {
    fn sources(dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("폴더를 읽지 못함") {
            let path = entry.expect("폴더를 읽지 못함").path();
            if path.is_dir() {
                sources(&path, out);
            } else {
                let source = std::fs::read_to_string(&path).expect("소스를 읽지 못함");
                out.push(source.split_whitespace().collect());
            }
        }
    }
    let mut all = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
    let all = all.concat();
    assert!(all.contains("pubfnliteral(s:&'staticstr)->Masked{"));
    assert!(all.contains("pubfnjoin(parts:&[Masked],sep:&'staticstr)->Masked{"));
    assert!(all.contains("pubstructMasked(String);"));
    for leak in ["::leak(", ".leak("] {
        assert!(!all.contains(leak), "{leak}");
    }

    let parts = [Masked::literal("앞"), Masked::literal("뒤")];
    assert_eq!(Masked::join(&parts, ", ").as_str(), "앞, 뒤");
}

#[test]
fn context_note_matches_go() {
    check(
        "context-note.json",
        |case| json!({"note": outgoing::context_note(&texts(case, "used"), &texts(case, "dropped"))}),
    );
}

/// 추가 줄에 든 비밀값을 Go와 같게 찾는다. 여러 줄 값, CR이 든 값, 지운 줄, `+`로 시작하는 내용을 넣었다.
#[test]
fn secret_scan_matches_go() {
    check("secret-diff.json", |case| {
        let secrets = case["secrets"].as_object().into_iter().flatten();
        let secrets: Secrets = secrets
            .map(|(n, v)| (n.clone(), v.as_str().expect("값이 글자가 아님").to_string()))
            .collect();
        json!({"leaked": diff::leaked_secrets(text(case, "diff"), &secrets)})
    });
}

#[test]
fn diff_counts_match_go() {
    for name in ["diff.json", "secret-diff.json"] {
        check(name, |case| {
            let given = text(case, "diff");
            let c = diff::count_test_changes(given);
            let s = diff::size(given);
            let removed = c.removed();
            json!({
                "test_files": c.files,
                "deleted": c.deleted,
                "skips": c.skips_added,
                "skipped": c.skipped,
                "asserts": [c.asserts_added, c.asserts_removed],
                "harness": c.harness,
                "weakened": c.weakened(),
                "removed": removed.map(|r| json!({"reason": r.reason, "feedback": r.feedback})),
                "test_summary": c.summary(),
                "size": [s.files, s.added, s.removed, s.test_added, s.test_removed],
                "size_summary": s.summary(),
            })
        });
    }
}

#[test]
fn changed_files_match_go() {
    check("files.json", |case| {
        let files = texts(case, "files");
        json!({
            "tests": diff::test_files(&files),
            "deps": diff::dependency_files(&files),
            "note": diff::dependency_note(&files),
        })
    });
}

#[test]
fn shadow_merge_matches_go() {
    check("shadow.json", |case| {
        let mut files = texts(case, "files");
        files.extend((0..number(case, "more")).map(|i| format!("a{i}.go")));
        let size = Size {
            added: number(case, "added") as usize,
            removed: number(case, "removed") as usize,
            ..Size::default()
        };
        let tests = TestChange {
            skips_added: number(case, "skips") as usize,
            ..TestChange::default()
        };
        let v = plan::judge_shadow(&ShadowInput {
            files: &files,
            size,
            tests: &tests,
            attempt: number(case, "attempt"),
            flaky: flag(case, "flaky"),
            reviewed: flag(case, "reviewed"),
            second_reviewed: flag(case, "second"),
        });
        json!({"risk": v.risk.as_str(), "merge": v.merge, "reason": v.reason})
    });
}

fn time(case: &Json, key: &str) -> Timestamp {
    let given = text(case, key);
    given.parse().unwrap_or_else(|e| panic!("{given}: {e}"))
}

#[test]
fn check_plan_matches_go() {
    check("check-plan.json", |case| {
        let given = |key: &str| (!case[key].is_null()).then(|| texts(case, key));
        let paths = given("paths");
        let command = CheckCommand {
            run: text(case, "run"),
            network: flag(case, "network"),
            paths: paths.as_deref(),
        };
        let sha = command.sha().expect("해시를 세지 못함");
        let last = &case["last"];
        let last = (!last.is_null()).then(|| LastCheck {
            command_sha: if flag(last, "command_changed") {
                "다른 명령".to_string()
            } else {
                sha.clone()
            },
            base_sha: "base-1".to_string(),
            ran_at: time(last, "ran_at"),
            full_at: time(last, "full_at"),
        });
        let mut asked = false;
        let plan = plan::plan_check(
            &command,
            &sha,
            number(case, "every"),
            number(case, "full_every"),
            last.as_ref(),
            time(case, "now"),
            |base| {
                assert_eq!(base, "base-1");
                asked = true;
                Ok::<_, String>(given("changed"))
            },
        );
        let plan = match plan.expect("오류를 주지 않았음") {
            CheckPlan::Skip(why) => why,
            CheckPlan::Run => "run",
            CheckPlan::Full => "full",
        };
        json!({"sha": sha, "asked": asked, "plan": plan})
    });
}

/// 바뀐 파일을 묻다가 난 오류는 그대로 돌아온다. 건너뛰거나 돌린 것으로 치지 않는다.
#[test]
fn check_plan_returns_the_error() {
    let rules = ["docs/".to_string()];
    let command = CheckCommand {
        run: "true",
        network: false,
        paths: Some(&rules),
    };
    let now: Timestamp = "2026-12-08T09:00:00Z".parse().expect("시각");
    let last = LastCheck {
        command_sha: "s".to_string(),
        base_sha: "b".to_string(),
        ran_at: now,
        full_at: now,
    };
    let plan = plan::plan_check(&command, "s", 0, 7, Some(&last), now, |_| Err("git 실패"));
    assert_eq!(plan, Err("git 실패"));
}

#[test]
fn check_fingerprint_matches_go() {
    check("fingerprint.json", |case| {
        let (work, real) = ("/link/tree", "/private/link/tree");
        let output = text(case, "output")
            .replace("{work}", work)
            .replace("{real}", real);
        json!({"sha": plan::check_fingerprint(&output, work, Some(real))})
    });
}

fn task_with(id: &str, priority: i64) -> Task {
    Task {
        priority: priority as i32,
        ..task(&json!({ "id": id }))
    }
}

/// 처리 순서, 재작업할 일감, CI 재작업, 검토 대기 알림이 Go의 poll과 같다.
#[test]
fn picking_tasks_matches_go() {
    check("order.json", |case| {
        let tasks = items(case, "tasks").iter();
        let mut tasks: Vec<Task> = tasks
            .map(|t| task_with(text(t, "id"), number(t, "priority")))
            .collect();
        plan::sort_ready(&mut tasks);
        let order: Vec<&String> = tasks.iter().map(|t| &t.id).collect();
        json!({ "order": order })
    });
    check("rework.json", |case| {
        let review = texts(case, "in_review");
        let review: Vec<Task> = review.iter().map(|id| task_with(id, 3)).collect();
        let found = plan::rework_candidates(&review, &texts(case, "unfinished"));
        json!({"candidates": found.iter().map(|t| &t.id).collect::<Vec<_>>()})
    });
    check("ci-rework.json", |case| {
        let heads = texts(case, "heads");
        let handled = heads.iter().any(|h| h == "now");
        let failed = number(case, "failed") as usize;
        let verdict =
            match plan::ci_rework(failed, handled, heads.len() as i64, number(case, "max")) {
                CiRework::Start => "start",
                CiRework::Nothing => "nothing",
                CiRework::LimitReached => "limit",
            };
        json!({ "verdict": verdict })
    });
    check("reminder.json", |case| {
        let reminded = (!case["reminded"].is_null()).then(|| time(case, "reminded"));
        let every = SignedDuration::from_hours(number(case, "every_hours"));
        let days =
            plan::review_reminder(time(case, "published"), reminded, every, time(case, "now"));
        json!({ "days": days })
    });
}

fn news(id: &str, outcome: &str, cause: &str, as_pushed: Option<bool>) -> NewsEntry {
    NewsEntry {
        task_id: id.to_string(),
        title: format!("제목 {id}"),
        outcome: outcome.to_string(),
        url: format!("cr://{id}"),
        ended: "2026-12-05T09:00:01Z".parse().expect("시각"),
        cause: cause.to_string(),
        merged_as_pushed: as_pushed,
    }
}

/// Go의 `digestMessage`는 `cmd/factory` 안에 있어 공유 사례가 없다. 기대값은 Go를 같은 값으로 돌린 출력이다.
#[test]
fn digest_message_has_counts_before_lists() {
    let published = || vec![news("T-1", "published", "", None)];
    let full = News {
        published: published(),
        handed: vec![
            news("T-2", "failed", "timeout", None),
            news("T-3", "escalated", "setup_failed", None),
            news("T-4", "escalated", "timeout", None),
            news("T-5", "blocked", "blocked", None),
            news("T-6", "failed", "", None),
        ],
        waiting: published(),
        merged: vec![
            news("T-7", "published", "", Some(true)),
            news("T-8", "published", "", Some(false)),
            news("T-9", "published", "", None),
        ],
        closed: Vec::new(),
    };
    let project = |name: &str, news: Result<News, String>, settles: bool| ProjectNews {
        name: name.to_string(),
        news,
        settles,
    };
    let since = "2026-12-01T18:05:00+09:00[Asia/Seoul]"
        .parse()
        .expect("시각");
    let now = "2026-12-08T09:00:00Z".parse().expect("시각");
    let waiting_only = News {
        waiting: published(),
        ..News::default()
    };
    let projects = [
        project("가", Ok(full), true),
        project("나", Err("파일이 없음".to_string()), true),
        project("소식 없음", Ok(News::default()), true),
        project("결말을 모름", Ok(waiting_only), false),
    ];
    let want = "\
[요약] 2026-12-01 18:05 이후 (프로젝트 4개)

가: 올라감 1, 사람에게 넘어감 5 (timeout 2, blocked 1, setup_failed 1), 검토 대기 1, 병합 3 (손대지 않음 1), 닫힘 0
나: 읽지 못함 (파일이 없음)

== 가
올라감
- T-1 제목 T-1 cr://T-1
사람에게 넘어감
- T-2 제목 T-2 (failed, timeout)
- T-3 제목 T-3 (escalated, setup_failed)
- T-4 제목 T-4 (escalated, timeout)
- T-5 제목 T-5 (blocked, blocked)
- T-6 제목 T-6 (failed)
검토 대기
- T-1 제목 T-1 2일째 cr://T-1
병합
- T-7 제목 T-7 cr://T-7
- T-8 제목 T-8 cr://T-8
- T-9 제목 T-9 cr://T-9";
    assert_eq!(
        plan::digest_message(&since, now, &projects).as_deref(),
        Some(want)
    );
    assert_eq!(plan::digest_message(&since, now, &projects[2..]), None);
}

/// Go의 `suggest`, `projectConfig`, `targetConfig`도 `cmd/factory` 안에 있다. 기대값은 Go를 같은 값으로 돌린 출력이다.
#[test]
fn init_drafts_follow_the_build_tool() {
    let list = |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
    for (files, scripts, stack, setup, verify) in [
        (
            &["go.mod", "Cargo.toml"][..],
            &[][..],
            "Go",
            &["go mod download"][..],
            &[
                r#"test -z "$("$(go env GOROOT)/bin/gofmt" -l . | tee /dev/stderr)""#,
                "go vet ./...",
                "go test ./...",
            ][..],
        ),
        (
            &["Cargo.toml"],
            &[],
            "Rust",
            &["cargo fetch"],
            &["cargo fmt --check", "cargo test --offline"],
        ),
        (
            &["gradlew", "pom.xml"],
            &[],
            "Gradle",
            &["./gradlew --no-daemon testClasses"],
            &["./gradlew --no-daemon --offline test"],
        ),
        (
            &["pom.xml"],
            &[],
            "Maven",
            &["mvn -q dependency:go-offline"],
            &["mvn -q -o test"],
        ),
        (
            &["package.json", "pnpm-lock.yaml"],
            &["test", "dev", "lint"],
            "Node (pnpm)",
            &["pnpm install --frozen-lockfile"],
            &["pnpm run lint", "pnpm run test"],
        ),
        (
            &["package.json", "yarn.lock"],
            &["build", "typecheck"],
            "Node (yarn)",
            &["yarn install --frozen-lockfile"],
            &["yarn run typecheck", "yarn run build"],
        ),
        (&["package.json"], &[], "Node (npm)", &["npm ci"], &[]),
        (
            &["setup.py"],
            &[],
            "Python",
            &[],
            &["python3 -m unittest discover -q"],
        ),
        (&["README.md"], &["test"], "", &[], &[]),
    ] {
        let got = plan::suggest(&list(files), &list(scripts));
        assert_eq!(got.stack, stack);
        assert_eq!(got.setup, setup, "{stack}");
        assert_eq!(got.verify, verify, "{stack}");
    }

    let head = "# factory init이 만든 초안이다. 명령을 이 레포에서 직접 돌려 보고 고친 뒤 기본 브랜치에 .factory.yaml로 둔다.\n";
    let draft = |files: &[&str]| {
        let suggestion = plan::suggest(&list(files), &[]);
        suggestion.target_config().expect("초안을 적지 못함")
    };
    let go = "\
setup:
  - \"go mod download\"
verify:
  - \"test -z \\\"$(\\\"$(go env GOROOT)/bin/gofmt\\\" -l . | tee /dev/stderr)\\\"\"
  - \"go vet ./...\"
  - \"go test ./...\"
";
    let empty = "verify: []   # 꼭 채운다: 통과해야 올려도 되는 명령 (테스트, 린트)\n";
    assert_eq!(draft(&["go.mod"]), format!("{head}{go}"));
    assert_eq!(draft(&["README.md"]), format!("{head}{empty}"));

    let rest = "\
notifier: {kind: log}
sandbox:
  kind: docker
  image: factory-agent            # images/agent로 만든다. 빌드 도구가 든 이미지로 바꾼다
  agent_allow: [api.anthropic.com]
  proxy_image: factory-proxy      # images/proxy로 만든다
  agent_env: [ANTHROPIC_API_KEY]
  memory: 4g
  cpus: \"2\"
agent: {command: [claude, -p, --permission-mode, acceptEdits]}
reviewer: {command: [claude, -p]}
limits: {max_attempts: 3, max_minutes: 30, max_tasks_per_poll: 1}
";
    let local = "\
repo: {url: \"/srv/a \\\"b\", base: \"release,1\"}
tracker: {kind: localmd}        # tasks/ 폴더의 md 파일이 일감
publisher: {kind: local}        # 검토 요청은 changes/ 폴더에 기록
";
    assert_eq!(
        plan::project_config("/srv/a \"b", "release,1"),
        format!("{local}{rest}")
    );
    for url in [
        "https://github.com/someone/thing.git",
        "git@github.com:someone/thing.git",
        "https://github.com/someone/thing/",
    ] {
        let github = format!(
            "\
repo: {{url: \"{url}\", base: \"main\"}}
tracker:
  kind: github
  owner: \"someone\"
  repo: \"thing\"
  ready_label: ready
  allowed_authors: []           # 꼭 채운다: 일감을 맡기고 수정 요청을 낼 수 있는 GitHub 계정
publisher: {{kind: github}}       # 환경변수 GITHUB_TOKEN 필요
"
        );
        assert_eq!(plan::project_config(url, "main"), format!("{github}{rest}"));
    }
    assert!(plan::project_config("https://github.com/a/b/c", "main").contains("localmd"));
}
