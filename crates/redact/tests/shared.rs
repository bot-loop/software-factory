//! Go와 같은 표(`testdata/redact/cases.json`)로 값 가림을, `wiki`의 규칙으로 모양 가림을 견준다.
//! 토큰 꼴의 글은 저장소에 그대로 적지 않고 이어 붙여 만든다.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use redact::Redactor;
use serde_json::Value;
use wiki::rules::secret_hits;

fn load(name: &str) -> Value {
    let path = format!("{}/../../testdata/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key]
        .as_str()
        .unwrap_or_else(|| panic!("{key} 없음: {row}"))
}

fn no_values() -> Redactor {
    Redactor::new::<&str>([])
}

#[test]
fn matches_go_on_shared_cases() {
    let cases = load("redact/cases.json");
    let cases = cases.as_array().expect("배열이 아님");
    assert!(cases.len() >= 30, "사례가 너무 적음: {}", cases.len());
    let mut bad = Vec::new();
    for row in cases {
        let secrets = row["secrets"].as_array().expect("secrets 없음");
        let secrets = secrets.iter().map(|s| s.as_str().expect("글이 아님"));
        let got = Redactor::new(secrets).text(text(row, "text"));
        if got != text(row, "want") {
            bad.push(format!("{}: {got:?}, 기대 {row}", text(row, "name")));
        }
    }
    assert!(bad.is_empty(), "{}개 다름:\n{}", bad.len(), bad.join("\n"));
}

/// `values_only`는 Go `Redact`와 글자까지 같다. 뒤의 사례에는 `new`라면 모양이나 줄 단위로 더 가릴 글과 짧은 값이 있다.
#[test]
fn values_only_matches_go() {
    for (file, want) in [
        ("redact/cases.json", "want"),
        ("factory/judge/mask.json", "masked"),
    ] {
        let cases = load(file);
        let cases = cases.as_array().expect("배열이 아님");
        assert!(cases.len() >= 10, "{file}: 사례가 {}개뿐임", cases.len());
        for row in cases {
            let secrets = row["secrets"].as_array().into_iter().flatten();
            let secrets = secrets.map(|s| s.as_str().expect("글이 아님"));
            let got = Redactor::values_only(secrets).text(text(row, "text"));
            assert_eq!(got, text(row, want), "{file}: {}", text(row, "name"));
        }
    }
}

/// (`secret_hits`의 종류, 찾아야 할 글, 가린 글).
fn shapes() -> Vec<(&'static str, String, &'static str)> {
    let a = |n: usize| "a1".repeat(n / 2);
    let key = |label: &str| {
        format!("-----BEGIN {label}-----\nbody-one\nbody-two\n-----END {label}-----",)
    };
    vec![
        ("GitHub 토큰", format!("ghp_{}", a(36)), "***"),
        ("GitHub 토큰", format!("ghs_{}", a(40)), "***"),
        ("GitHub 세분화 토큰", format!("github_pat_{}", a(22)), "***"),
        ("sk- 키", format!("sk-ant-{}", a(20)), "***"),
        ("Slack 토큰", format!("xoxb-{}", a(12)), "***"),
        ("AWS 액세스 키", format!("AKIA{}", "A1".repeat(8)), "***"),
        ("AWS 액세스 키", format!("ASIA{}", "A1".repeat(8)), "***"),
        ("개인 키", key("PRIVATE KEY"), "***"),
        ("개인 키", key("RSA PRIVATE KEY"), "***"),
        ("개인 키", key("PGP PRIVATE KEY BLOCK"), "***"),
        (
            "비밀번호 대입",
            format!("password={}", a(8)),
            "password=***",
        ),
        (
            "비밀번호 대입",
            format!("\"PassWd\" : \"{}\"", a(8)),
            "\"PassWd\" : \"***\"",
        ),
        (
            "비밀번호 대입",
            format!("pwd\u{1f}=`{}`", a(8)),
            "pwd\u{1f}=`***`",
        ),
        (
            "주소 안 자격 증명",
            format!("postgres://u:{}@db.internal/x", a(8)),
            "postgres://u:***@db.internal/x",
        ),
    ]
}

#[test]
fn masks_every_shape_wiki_flags() {
    let r = no_values();
    let shapes = shapes();
    for (kind, planted, want) in &shapes {
        let doc = format!("앞\n키 {planted} 뒤\n끝");
        assert!(
            secret_hits(&doc).iter().any(|(_, k)| k == kind),
            "{kind}: 위키가 찾지 못하는 사례"
        );
        assert_eq!(r.text(&doc), format!("앞\n키 {want} 뒤\n끝"), "{kind}");
    }
    // 하나를 가린 자리가 다른 모양의 시작이 되는 경우까지 본다
    for (one, first, _) in &shapes {
        for (two, second, _) in &shapes {
            for gap in ["", " ", "_", "-", "\n"] {
                let doc = format!("{first}{gap}{second}{gap}{first}");
                let masked = r.text(&doc);
                assert_eq!(secret_hits(&masked), [], "{one}, {two}, 사이 {gap:?}");
            }
        }
    }
}

/// 위키 점검에 종류가 늘고 그 사례가 골든에 들어오면 여기서도 걸린다.
#[test]
fn masks_every_shape_in_wiki_golden() {
    // 골든은 비밀값 모양의 파일을 `parts` 조각으로 나눠 적는다
    fn files_in_parts(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(map) => match map.get("parts").and_then(Value::as_array) {
                Some(parts) => out.push(parts.iter().filter_map(Value::as_str).collect()),
                None => map.values().for_each(|v| files_in_parts(v, out)),
            },
            Value::Array(items) => items.iter().for_each(|v| files_in_parts(v, out)),
            _ => {}
        }
    }
    let mut files = Vec::new();
    files_in_parts(&load("wiki/golden.json"), &mut files);
    let r = no_values();
    let mut kinds = BTreeSet::new();
    for file in &files {
        assert_eq!(secret_hits(&r.text(file)), []);
        // 꼬리 없는 개인 키는 글 끝까지 가려지므로 줄마다 따로도 본다
        for line in file.split('\n') {
            kinds.extend(secret_hits(line).into_iter().map(|(_, kind)| kind));
            assert_eq!(secret_hits(&r.text(line)), []);
        }
    }
    let planted: BTreeSet<_> = shapes().into_iter().map(|(kind, ..)| kind).collect();
    assert_eq!(kinds, planted, "골든과 이 파일의 종류가 다름");
}

#[test]
fn leaves_text_wiki_does_not_flag() {
    let r = no_values();
    for s in [
        "password=$VAR",
        "password: 짧음",
        "password=short",
        "password:\nnext-line-word",
        "postgres://u:abcdefgh1@example.com/db",
        "postgres://u:abcdefgh1@localhost:5432/db",
        "https://github.com/bot-loop/software-factory/issues/74",
        "risk-assessment-of-the-whole-pipeline",
        "-----BEGIN PUBLIC KEY-----\nabc\n-----END PUBLIC KEY-----",
        "줄 끝\r\n빈 줄\n\n",
    ] {
        assert_eq!(secret_hits(s), [], "위키가 찾는 글: {s:?}");
        assert_eq!(r.text(s), s);
    }
}

#[test]
fn private_key_is_masked_to_its_end_line() {
    let r = no_values();
    let label = "RSA PRIVATE KEY";
    // 꼬리가 없거나 중간에서 잘렸으면 글 끝까지다
    for cut in ["", "\n-----END RSA PRIV", "\n-----END CERTIFICATE-----\n뒤"] {
        let doc = format!("앞 -----BEGIN {label}-----\nbody{cut}");
        assert_eq!(r.text(&doc), "앞 ***", "{cut:?}");
    }
    let key = format!("-----BEGIN {label}-----\nbody\n-----END {label}-----");
    assert_eq!(
        r.text(&format!("{key}\n사이 글\n{key}\n뒤")),
        "***\n사이 글\n***\n뒤"
    );
}

/// Go에 없는 꼴이라 공유 사례에 넣지 않는다.
#[test]
fn masks_forms_only_rust_knows() {
    let value = "first-line-1\n  \"quoted\" line-2\nshort\n";
    let r = Redactor::new([value]);
    for (form, text, want) in [
        (
            "한 줄로 줄임",
            "x first-line-1 \"quoted\" line-2 short y",
            "x *** y",
        ),
        ("한 줄만", "x first-line-1 y", "x *** y"),
        ("들여 쓴 줄만", "x \"quoted\" line-2 y", "x *** y"),
        ("짧은 줄은 둠", "x short y", "x short y"),
        (
            "JSON 전체",
            r#"{"k":"first-line-1\n  \"quoted\" line-2\nshort\n"}"#,
            r#"{"k":"***"}"#,
        ),
        (
            "JSON 한 줄",
            r#"{"k":"\"quoted\" line-2"}"#,
            r#"{"k":"***"}"#,
        ),
    ] {
        assert_eq!(r.text(text), want, "{form}");
    }
    // 숨은 글자를 지운 줄도 찾는다
    let r = Redactor::new(["one\u{200b}-line-1\ntwo"]);
    assert_eq!(r.text("x one-line-1 y"), "x *** y");
}

#[test]
fn values_shorter_than_eight_bytes_are_ignored() {
    assert_eq!(Redactor::new(["abcdefg", ""]).text("abcdefg"), "abcdefg");
    assert_eq!(Redactor::new(["abcdefgh"]).text("abcdefgh"), "***");
}

/// 줄을 지키는 가림은 채운 빈 줄 말고는 `text`와 같다.
#[test]
fn keeping_lines_masks_the_same_text() {
    let key = "-----BEGIN PRIVATE KEY-----\nbody-one\n\nbody-two\n-----END PRIVATE KEY-----";
    let known = "first-line-1\n  second-line-2\nend";
    let r = Redactor::new([known, "one-line-value"]);
    let pieces = [
        "글",
        "\n",
        "\r\n",
        key,
        known,
        "password=one-line-value",
        "https://",
        ":abcdefgh1@db.internal/x",
        "-----BEGIN PRIVATE KEY-----",
        " first-line-1 ",
    ];
    let mut docs = vec![String::new()];
    for _ in 0..4 {
        let longer = docs
            .iter()
            .flat_map(|d| pieces.iter().map(move |p| format!("{d}{p}")));
        docs = longer.collect();
    }
    assert_eq!(docs.len(), 10_000);
    let written = |s: &str| -> Vec<String> {
        let lines = s.split('\n').filter(|l| !l.is_empty());
        lines.map(str::to_string).collect()
    };
    for doc in docs {
        let got = r.text_keeping_lines(&doc);
        assert_eq!(got.matches('\n').count(), doc.matches('\n').count());
        assert_eq!(written(&got), written(&r.text(&doc)), "{doc:?}");
    }
}

/// 글이 네 배가 되면 시간도 네 배쯤이다. 줄마다 남은 글을 다시 가리면 열여섯 배가 된다.
#[test]
fn keeping_lines_takes_time_in_proportion_to_size() {
    let r = Redactor::new(["first-secret-line\nsecond-secret-line"]);
    let time = |lines: usize| -> Duration {
        let doc = "first-secret-line\nsecond-secret-line\n".repeat(lines);
        let once = || {
            let start = Instant::now();
            let got = r.text_keeping_lines(&doc);
            assert_eq!(got, "***\n\n".repeat(lines));
            start.elapsed()
        };
        // 다른 일에 밀린 회차를 거른다
        (0..7).map(|_| once()).min().unwrap_or_default()
    };
    let (small, large) = (time(1_000), time(4_000));
    assert!(large < small * 8, "{small:?}에서 {large:?}로 늘어남");
}

/// 아는 PEM 값의 머리 줄만 가리면 글에 든 다른 키의 머리가 사라져 본문이 남는다.
#[test]
fn known_pem_does_not_hide_the_head_of_another_key() {
    let key = |body: &str| {
        let label = "PRIVATE KEY";
        format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
    };
    let r = Redactor::new([key("known-body-line")]);
    assert_eq!(r.text(&key("other-body-line")), "***\n");
}

/// 모양을 먼저 바꾸면 값의 뒷부분이 남는다.
#[test]
fn known_values_are_masked_before_shapes() {
    let url = "postgres://u:abcdefgh1@db.internal/x?token=tail-part";
    assert_eq!(Redactor::new([url]).text(url), "***");
}

#[test]
fn very_long_lines_are_masked() {
    let line = format!(
        "{}a.b://{} password=abcdefgh1",
        "a.b-".repeat(50_000),
        "x".repeat(200_000)
    );
    let masked = no_values().text(&line);
    assert!(masked.ends_with(" password=***"));
    assert_eq!(secret_hits(&masked), []);
}
