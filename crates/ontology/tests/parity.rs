//! 옛 구현(Go)과 같은 입력에 같은 출력을 내는지 대조한다.
//!
//! 사례(`testdata/ontology/cases*.txt`)를 새 실행 파일로 돌려 옛 구현이 낸 골든 출력(`golden*/이름.out`)과 견준다.
//! 골든은 `PARITY_UPDATE=<옛 바이너리>`로 이 시험을 돌릴 때만 다시 쓴다. 새 구현으로는 쓰지 않는다.
//!
//! - `cases.txt`: 지금 시각에 기대지 않는 사례. 시간대는 Asia/Seoul로 고정한다.
//!   `since=`만 주는 질의처럼 끝을 지금으로 삼는 사례도 있어서 `ONTOLOGY_NOW`로 지금을 `GOLDEN_NOW`에 고정한다.
//! - `cases-tz.txt`: 서머타임이 있는 시간대(America/New_York)에서만 갈리는 사례. 지금은 같이 고정한다.
//! - `cases-week.txt`: 주 경계 직전(일요일 끝)과 직후(월요일 시작)의 지금에서 같은 사례를 두 번 돌린다(`golden-week-before`, `golden-week-after`).
//! - `cases-now.txt`: 지금 시각에 기대는 사례. 골든을 둘 수 없어 `ONTOLOGY_GO_BIN`에 옛 바이너리를 주면 둘을 같은 때에 돌려 견준다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::{Path, PathBuf};

use parity::{check, read_cases, run, Case, Suite};

fn work_dir(name: &str) -> PathBuf {
    match std::env::var("ONTOLOGY_WORK") {
        Ok(base) => PathBuf::from(base).join(name),
        Err(_) => {
            std::env::temp_dir().join(format!("ontology-parity-{}-{name}", std::process::id()))
        }
    }
}

fn report(diffs: &[String]) {
    if diffs.is_empty() {
        return;
    }
    let shown: Vec<&str> = diffs.iter().take(200).map(String::as_str).collect();
    panic!(
        "옛 구현과 다른 사례 {}개:\n{}",
        diffs.len(),
        shown.join("\n")
    );
}

/// 골든을 쓴 때. 끝을 지금으로 삼는 사례의 출력이 이 시각의 주·일까지 나온다.
const GOLDEN_NOW: &str = "2026-12-18T12:00:00+09:00";

fn suite_in<'a>(cases: &str, golden: &str, work: &Path, tz: &'a str, now: &'a str) -> Suite<'a> {
    let data = support::testdata();
    Suite {
        cases: data.join(cases),
        golden: data.join(golden),
        new_bin: support::new_bin(),
        dir: work.to_path_buf(),
        env: vec![("TZ", tz), ("ONTOLOGY_NOW", now)],
    }
}

#[test]
fn parity_with_go() {
    let work = work_dir("main");
    support::build_work(&work);
    let diffs = check(&suite_in(
        "cases.txt",
        "golden",
        &work,
        "Asia/Seoul",
        GOLDEN_NOW,
    ))
    .unwrap();
    report(&diffs);
    if std::env::var("ONTOLOGY_WORK").is_err() {
        let _ = std::fs::remove_dir_all(&work);
    }
}

#[test]
fn parity_with_go_in_dst_zone() {
    let work = work_dir("tz");
    support::build_work(&work);
    let diffs = check(&suite_in(
        "cases-tz.txt",
        "golden-tz",
        &work,
        "America/New_York",
        GOLDEN_NOW,
    ))
    .unwrap();
    report(&diffs);
    if std::env::var("ONTOLOGY_WORK").is_err() {
        let _ = std::fs::remove_dir_all(&work);
    }
}

/// 주 경계의 직전(2026-12-20 일요일 23:59:59 KST)과 직후(12-21 월요일 00:00:00 KST).
/// 끝을 지금으로 삼는 주별 묶기가 월요일이 되는 순간 새 주 한 줄을 더하는지 Go와 견준다.
#[test]
fn parity_with_go_around_week_boundary() {
    for (name, now) in [
        ("before", "2026-12-20T23:59:59+09:00"),
        ("after", "2026-12-21T00:00:00+09:00"),
    ] {
        let work = work_dir(&format!("week-{name}"));
        support::build_work(&work);
        let diffs = check(&suite_in(
            "cases-week.txt",
            &format!("golden-week-{name}"),
            &work,
            "Asia/Seoul",
            now,
        ))
        .unwrap();
        report(&diffs);
        if std::env::var("ONTOLOGY_WORK").is_err() {
            let _ = std::fs::remove_dir_all(&work);
        }
    }
}

/// 지금 시각에 기대는 사례는 옛 바이너리를 같이 돌려 견준다. `ONTOLOGY_GO_BIN`이 없으면 건너뛴다.
#[test]
fn parity_with_go_now_dependent_cases() {
    let Ok(old) = std::env::var("ONTOLOGY_GO_BIN") else {
        eprintln!("ONTOLOGY_GO_BIN이 없어 지금 시각에 기대는 사례는 건너뜁니다");
        return;
    };
    let work = work_dir("now");
    support::build_work(&work);
    let mut cases = read_cases(&support::testdata().join("cases-now.txt")).unwrap();
    // 사례 파일은 인자가 하나도 없는 줄을 적을 수 없어 여기서 더한다
    cases.push(Case {
        name: "now-no-args".into(),
        args: Vec::new(),
    });
    let env = [("TZ", "Asia/Seoul")];
    let mut diffs = Vec::new();
    for c in &cases {
        let want = run(Path::new(&old), &c.args, &work, &env).unwrap();
        let got = run(&support::new_bin(), &c.args, &work, &env).unwrap();
        if want != got {
            diffs.push(format!(
                "== {} ({})\n-- 옛 구현\n{}\n-- 새 구현\n{}",
                c.name,
                c.args.join(" "),
                want.to_golden(),
                got.to_golden()
            ));
        }
    }
    report(&diffs);
    if std::env::var("ONTOLOGY_WORK").is_err() {
        let _ = std::fs::remove_dir_all(&work);
    }
}

/// 판 번호 문자열은 빌드 정보에서 와서 골든으로 견줄 수 없다. 모양만 본다.
#[test]
fn version_has_the_go_shape() {
    let work = work_dir("version");
    std::fs::create_dir_all(&work).unwrap();
    let plain = run(&support::new_bin(), &["version".to_string()], &work, &[]).unwrap();
    assert_eq!(plain.code, 0);
    assert!(plain.stderr.is_empty());
    let text = plain
        .stdout
        .strip_prefix("ontology v")
        .expect("ontology v로 시작");
    assert!(text.ends_with(" json_contract=1\n"), "{}", plain.stdout);
    let json = run(
        &support::new_bin(),
        &["-json".to_string(), "version".to_string()],
        &work,
        &[],
    )
    .unwrap();
    assert!(
        json.stdout.starts_with("{\"version\":\"v"),
        "{}",
        json.stdout
    );
    assert!(
        json.stdout.ends_with("\",\"json_contract\":1}\n"),
        "{}",
        json.stdout
    );
    let _ = std::fs::remove_dir_all(&work);
}
