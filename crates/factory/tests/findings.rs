//! 지적의 지문에 사람이 내린 판정. 빌드한 `factory`를 로컬 일감과 셸 스크립트 에이전트로 돌리고 저널을 표에서 바로 읽는다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use factory::config::{Env, ProjectConfig};
use factory::judge::prompt::{rejected_note, RejectedKey};
use journal::{record_verdict, CoreJournal, JournalError, Reader, Verdict, VerdictRow};
use rusqlite::types::Value;
use rusqlite::Connection;

/// 사용자 설정(서명, 훅 등)을 읽지 않고 커밋할 수 있게 한다.
const GIT_ENV: &[(&str, &str)] = &[
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_SYSTEM", "/dev/null"),
    ("GIT_AUTHOR_NAME", "t"),
    ("GIT_AUTHOR_EMAIL", "t@example.com"),
    ("GIT_COMMITTER_NAME", "t"),
    ("GIT_COMMITTER_EMAIL", "t@example.com"),
];
const SECRET: &str = "planted-token-value";
const REJECTED_HEAD: &str = "사람이 기각한 지적";

/// 끝나면 지우는 빈 폴더.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("factory-findings-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Dir(dir.canonicalize().unwrap())
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn script(path: &Path, body: &str) {
    write(path, &format!("#!/bin/sh\n{body}\n"));
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[derive(Debug)]
struct Said {
    code: i32,
    out: String,
    err: String,
}

/// 비밀값과 사용자의 git 설정을 물려받지 않는 명령이다.
fn run(dir: &Path, program: &str, args: &[&str]) -> Said {
    let mut command = Command::new(program);
    command.args(args).current_dir(dir).env_clear();
    command.env("PATH", std::env::var_os("PATH").unwrap());
    command.env("HOME", dir).env("TZ", "Asia/Seoul");
    command.env("GITHUB_TOKEN", SECRET);
    let out = command.envs(GIT_ENV.iter().copied()).output().unwrap();
    let text = |raw| String::from_utf8(raw).unwrap();
    Said {
        code: out.status.code().unwrap(),
        out: text(out.stdout),
        err: text(out.stderr),
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let said = run(dir, "git", args);
    assert_eq!(said.code, 0, "{args:?}: {said:?}");
    said.out.trim().into()
}

/// 리뷰어가 받은 지시를 `prompts/`에 남기는 프로젝트다. 승인한 뒤 두 번째 리뷰어도 승인한다.
struct Project(Dir);

impl Project {
    fn new(reviewer: &str) -> Project {
        let dir = Dir::new();
        let at = &dir.0;
        write(
            &at.join("source/.factory.yaml"),
            "verify:\n  - test -f hello.txt\n",
        );
        let source = at.join("source");
        git(&source, &["init", "--quiet", "-b", "main"]);
        git(&source, &["add", "-A"]);
        git(&source, &["commit", "--quiet", "-m", "init"]);
        let agent = at.join("bin/agent.sh");
        script(&agent, "cat >/dev/null\necho ok > hello.txt\necho 완료");
        let mut commands = Vec::new();
        for name in ["review", "review2"] {
            let path = at.join("bin").join(name);
            let kept = at.join("prompts").join(name);
            fs::create_dir_all(at.join("prompts")).unwrap();
            let kept = kept.display();
            script(
                &path,
                &format!("cat > {kept}\necho '{{\"verdict\": \"approve\", \"issues\": []}}'"),
            );
            commands.push(path.display().to_string());
        }
        write(
            &at.join("factory.yaml"),
            &format!(
                "repo: {{url: {}, base: main}}\ntracker: {{kind: localmd}}\npublisher: {{kind: local}}\n\
                 notifier: {{kind: log}}\nsandbox: {{kind: host}}\nagent: {{command: [{}]}}\n\
                 reviewer: {{command: [{}]{reviewer}}}\nsecond_reviewer: {{command: [{}]}}\n",
                source.display(),
                agent.display(),
                commands[0],
                commands[1]
            ),
        );
        let project = Project(dir);
        project.task("T-1");
        project
    }

    fn task(&self, id: &str) {
        write(
            &self.0 .0.join(format!("tasks/{id}.md")),
            "---\ntitle: 헬로 추가\nstatus: ready\n---\n설명\n\n## 완료 조건\n\n- hello.txt 파일이 있다\n",
        );
    }

    fn state(&self) -> PathBuf {
        self.0 .0.join(".factory")
    }

    fn journal(&self) -> PathBuf {
        self.state().join("journal.db")
    }

    /// 넘기기 전의 저널이다. Go가 만든 모양 그대로이고 `journal_parts`가 없다.
    fn go_journal(&self, sql: &str) {
        fs::create_dir_all(self.state()).unwrap();
        go_journal(&self.journal(), sql);
    }

    fn factory(&self, args: &[&str]) -> Said {
        run(&self.0 .0, env!("CARGO_BIN_EXE_factory"), args)
    }

    fn ok(&self, args: &[&str]) -> String {
        let said = self.factory(args);
        assert_eq!(said.code, 0, "{args:?}: {said:?}");
        said.out
    }

    fn reject(&self, key: &str, reason: &str) -> String {
        self.ok(&[
            "findings", "judge", "-verdict", "rejected", "-reason", reason, key,
        ])
    }

    /// 두 리뷰어가 받은 지시다. 읽은 것은 지워 다음 실행이 리뷰에 닿지 않으면 드러나게 한다.
    fn prompts(&self) -> [String; 2] {
        ["review", "review2"].map(|name| {
            let path = self.0 .0.join("prompts").join(name);
            let text = fs::read_to_string(&path);
            let text = text.unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            fs::remove_file(&path).unwrap();
            text
        })
    }
}

fn go_journal(path: &Path, sql: &str) {
    let db = Connection::open(path).unwrap();
    db.pragma_update(None, "journal_mode", "wal").unwrap();
    db.execute_batch(include_str!("../../../testdata/journal/go-schema.sql"))
        .unwrap();
    db.execute_batch(sql).unwrap();
}

const RUNS: &str = "
INSERT INTO runs (id, task_id, title, started_at, ended_at, outcome, url) VALUES
 (1, 'T-1', '하나', 1, 2, 'published', 'https://example.com/1'),
 (2, 'T-1', '하나', 3, 4, 'published', 'https://example.com/1'),
 (3, 'T-2', '둘', 5, 6, 'escalated', '');
INSERT INTO findings (run_id, attempt, step, key, text, created_at) VALUES
 (1, 1, 'review', 'missing-check', '빈 값을
 보지 않음', 1766000000000),
 (1, 2, 'review', 'missing-check', '또 보지 않음', 1766000060000),
 (2, 1, 'review2', 'missing-check', '다시', 1766000120000),
 (3, 1, 'review', 'missing-check', '다른 일감', 1766000180000),
 (3, 1, 'review', 'leaked-handle', '닫지 않음', 1766000180000),
 (3, 1, 'review', '', '지문 없음', 1766000180000);
";

/// 표 하나의 모든 줄이다.
fn dump(path: &Path, sql: &str) -> Vec<Vec<Value>> {
    let db = Connection::open(path).unwrap();
    let mut query = db.prepare(sql).unwrap();
    let width = query.column_count();
    let rows = query
        .query_map([], |r| (0..width).map(|i| r.get(i)).collect())
        .unwrap();
    rows.map(Result::unwrap).collect()
}

fn row(key: &str, verdict: Verdict, reason: &str, at: i64) -> VerdictRow {
    VerdictRow {
        key: key.into(),
        verdict,
        reason: reason.into(),
        created_at: at,
    }
}

// --- 적고 보기 ---

/// 실행 수는 서로 다른 실행으로 세고, 판정은 마지막 것을 보인다.
#[test]
fn findings_lists_repeated_keys_with_the_current_verdict() {
    let p = Project::new("");
    p.go_journal(RUNS);
    let unjudged = "\
지문\t실행\t일감\t마지막\t판정\t사유
missing-check\t3 (되풀이)\t2\t2025-12-18 04:36\t검증 필요\t
leaked-handle\t1\t1\t2025-12-18 04:36\t검증 필요\t
";
    assert_eq!(p.ok(&["findings"]), unjudged);

    let judge = ["findings", "judge", "-verdict", "confirmed"];
    let said = p.ok(&[&judge[..], &["missing-check"]].concat());
    assert_eq!(said, "확인\tmissing-check\t\n");
    let said = p.reject("missing-check", "의도한\n동작");
    assert_eq!(said, "기각\tmissing-check\t의도한 동작\n");
    let said = p.reject("only-judged", "미리");
    assert!(said.contains("알림: "), "{said}");
    let judged = "\
지문\t실행\t일감\t마지막\t판정\t사유
missing-check\t3 (되풀이)\t2\t2025-12-18 04:36\t기각\t의도한 동작
leaked-handle\t1\t1\t2025-12-18 04:36\t검증 필요\t
only-judged\t0\t0\t-\t기각\t미리
";
    assert_eq!(p.ok(&["findings"]), judged);

    let one = p.ok(&["findings", "-key", "missing-check"]);
    let lines: Vec<&str> = one.lines().collect();
    assert_eq!(lines[0], "지적 4\tmissing-check");
    assert_eq!(
        lines[1],
        "  2025-12-18 04:33\tT-1\t실행 1 시도 1 review\thttps://example.com/1\t빈 값을 보지 않음"
    );
    assert_eq!(lines[5], "판정 2");
    assert!(lines[6].ends_with("\t확인\t"), "{one}");
    assert!(lines[7].ends_with("\t기각\t의도한 동작"), "{one}");
}

#[test]
fn rejected_verdict_needs_a_reason() {
    let p = Project::new("");
    p.go_journal(RUNS);
    let judge = ["findings", "judge", "-verdict", "rejected"];
    for reason in [&[][..], &["-reason", ""], &["-reason", " \n"]] {
        let said = p.factory(&[&judge[..], reason, &["missing-check"]].concat());
        assert_eq!(said.code, 1, "{said:?}");
        assert!(said.err.contains("기각에는 사유"), "{said:?}");
    }
    // 거절한 판정은 표도 만들지 않는다
    let tables = "SELECT name FROM sqlite_master WHERE name LIKE '%verdicts%'";
    assert_eq!(dump(&p.journal(), tables).len(), 0);
}

/// 틀린 인자와 없는 저널은 아무것도 만들지 않고 1로 끝난다.
#[test]
fn bad_arguments_and_missing_journals_change_nothing() {
    let p = Project::new("");
    let judge = [
        "findings",
        "judge",
        "-verdict",
        "confirmed",
        "missing-check",
    ];
    for args in [
        &["findings", "judge", "missing-check"][..],
        &["findings", "judge", "-verdict", "maybe", "missing-check"],
        &["findings", "judge", "-verdict", "confirmed"],
        &[
            "findings",
            "judge",
            "-verdict",
            "confirmed",
            "Missing Check",
        ],
        &["findings", "judge", "-verdict", "confirmed", "a", "b"],
        &["findings", "extra"],
        &["findings", "rate"],
        &["findings", "rate", "없는-폴더"],
        &judge,
        &["-C", ".", "findings", "judge", "-verdict", "confirmed", "a"],
        &["-C", ".", "findings", "rate", "a"],
    ] {
        let said = p.factory(args);
        assert_eq!(
            (said.code, said.out.as_str()),
            (1, ""),
            "{args:?}: {said:?}"
        );
    }
    assert_eq!(p.ok(&["findings"]), "지문이 있는 리뷰 지적이 없습니다\n");
    assert!(!p.state().exists());
}

#[test]
fn verdict_reason_is_masked() {
    let p = Project::new("");
    p.go_journal(RUNS);
    let said = p.reject("missing-check", &format!("값은 {SECRET} 임"));
    assert_eq!(said, "기각\tmissing-check\t값은 *** 임\n");
    let kept = dump(&p.journal(), "SELECT reason FROM finding_verdicts");
    assert_eq!(kept, [[Value::Text("값은 *** 임".into())]]);
    // 지문 자체가 비밀값이면 가린 꼴로도 적지 않는다
    let said = p.factory(&["findings", "judge", "-verdict", "confirmed", SECRET]);
    assert_eq!(said.code, 1);
    assert!(!format!("{said:?}").contains(SECRET), "{said:?}");
    assert_eq!(
        dump(&p.journal(), "SELECT * FROM finding_verdicts").len(),
        1
    );
    // 표 밖(WAL, 지운 자리)에도 남지 않는다
    for entry in fs::read_dir(p.state()).unwrap() {
        let raw = fs::read(entry.unwrap().path()).unwrap();
        let found = raw.windows(SECRET.len()).any(|w| w == SECRET.as_bytes());
        assert!(!found);
    }
}

// --- 저널 ---

/// 넘기기 전의 저널에도 적지만 Go의 표는 정의도 줄도 그대로이고, 주인도 바뀌지 않는다.
#[test]
fn verdicts_leave_go_tables_unchanged() {
    let p = Project::new("");
    p.go_journal(RUNS);
    let path = p.journal();
    let tables = "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name";
    let go: Vec<String> = dump(&path, tables)
        .into_iter()
        .map(|r| match &r[0] {
            Value::Text(name) => name.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert!(
        go.contains(&"findings".to_string()) && go.len() >= 6,
        "{go:?}"
    );
    let snapshot = || -> Vec<_> {
        let table = |name: &String| {
            let schema =
                format!("SELECT sql FROM sqlite_master WHERE tbl_name = '{name}' ORDER BY name");
            let rows = format!("SELECT * FROM {name} ORDER BY rowid");
            (name.clone(), dump(&path, &schema), dump(&path, &rows))
        };
        go.iter().map(table).collect()
    };
    let before = snapshot();
    p.reject("missing-check", "의도한 동작");
    p.ok(&[
        "findings",
        "judge",
        "-verdict",
        "needs_check",
        "missing-check",
    ]);
    p.ok(&["findings"]);
    assert_eq!(snapshot(), before);

    let added: Vec<_> = dump(&path, tables)
        .into_iter()
        .map(|r| format!("{:?}", r[0]))
        .filter(|name| !go.iter().any(|g| name.contains(&format!("\"{g}\""))))
        .collect();
    assert_eq!(
        added,
        ["Text(\"finding_verdicts\")", "Text(\"journal_parts\")"]
    );
    // `core` 줄이 생기면 Go가 그 프로젝트를 건너뛴다
    let parts = dump(&path, "SELECT name, version FROM journal_parts");
    let ours = [Value::Text("verdicts".into()), Value::Integer(1)];
    assert_eq!(parts, [ours]);
    assert!(matches!(
        CoreJournal::open(&path),
        Err(JournalError::NotHandedOver(_))
    ));
}

/// 저널이 더 새것이면 적지 않는다. 도는 실행이 쥔 연결이 있어도 적고, 넘기고 돌려줘도 판정은 남는다.
#[test]
fn verdicts_follow_the_journal_rules() {
    let dir = Dir::new();
    let path = dir.0.join("journal.db");
    let judged = row("a-key", Verdict::Confirmed, "", 10);
    assert!(matches!(
        record_verdict(&path, &judged),
        Err(JournalError::Missing(_))
    ));
    assert!(!path.exists());

    let core = CoreJournal::create(&path).unwrap();
    let id = core.start("T-1", "제목", false, 1).unwrap();
    record_verdict(&path, &judged).unwrap();
    core.pushed(id, "abc").unwrap();
    record_verdict(&path, &row("b-key", Verdict::Rejected, "아님", 20)).unwrap();
    let again = row("a-key", Verdict::Rejected, "다시 봄", 30);
    record_verdict(&path, &again).unwrap();
    drop(core);

    let read = || Reader::open(&path).unwrap();
    let keys = |rows: Vec<VerdictRow>| rows.into_iter().map(|r| r.key).collect::<Vec<_>>();
    assert_eq!(keys(read().verdicts().unwrap()), ["a-key", "b-key"]);
    assert_eq!(read().verdict_history("a-key").unwrap(), [judged, again]);

    let db = Connection::open(&path).unwrap();
    db.execute("UPDATE runs SET ended_at = 2, outcome = 'failed'", [])
        .unwrap();
    CoreJournal::release(&path).unwrap();
    assert_eq!(read().verdicts().unwrap().len(), 2);
    db.execute("UPDATE journal_parts SET version = 2", [])
        .unwrap();
    let late = record_verdict(&path, &row("c-key", Verdict::Confirmed, "", 40));
    let Err(JournalError::TooNew { part, found, known }) = late else {
        panic!("{late:?}");
    };
    assert_eq!((part.as_str(), found, known), ("verdicts", 2, 1));
    assert_eq!(read().verdicts().unwrap().len(), 2);
}

// --- 리뷰 지시 ---

#[test]
fn rejected_keys_are_off_by_default() {
    let config = |more: &str| {
        let text = format!(
            "repo: {{url: u, base: main}}\ntracker: {{kind: localmd}}\npublisher: {{kind: local}}\n\
             notifier: {{kind: log}}\nsandbox: {{kind: host}}\nagent: {{command: [a]}}\n{more}"
        );
        ProjectConfig::parse("factory.yaml", &text).unwrap()
    };
    assert!(!config("reviewer: {command: [r]}").reviewer.rejected_keys);
    let alone = config("reviewer: {rejected_keys: true}").checked(&Env::new());
    let why = alone.unwrap_err().to_string();
    assert!(why.contains("reviewer.rejected_keys를 쓰려면"), "{why}");

    // 판정이 있어도 켜지 않으면 두 리뷰 지시는 판정이 없을 때와 글자까지 같다
    let p = Project::new("");
    p.ok(&["run", "T-1"]);
    let before = p.prompts();
    p.reject("missing-check", "의도한 동작");
    p.task("T-2");
    p.ok(&["run", "T-2"]);
    assert_eq!(p.prompts(), before.clone().map(|t| t.replace("T-1", "T-2")));
    assert!(!before.concat().contains(REJECTED_HEAD));
}

/// 켜면 두 리뷰 지시의 끝에 지금 기각인 지문만 최근 30개까지 붙는다.
#[test]
fn enabled_rejected_keys_reach_both_reviewers() {
    let p = Project::new(", rejected_keys: true");
    fs::create_dir_all(p.state()).unwrap();
    drop(CoreJournal::create(&p.journal()).unwrap());
    p.ok(&["run", "T-1"]);
    let plain = p.prompts();
    assert!(!plain.concat().contains(REJECTED_HEAD), "기각한 것이 없음");

    let judge = |key: &str, verdict, reason: &str, at| {
        record_verdict(&p.journal(), &row(key, verdict, reason, at)).unwrap();
    };
    judge("changed-mind", Verdict::Rejected, "처음", 1);
    judge("changed-mind", Verdict::Confirmed, "", 2);
    let name = |i: i64| format!("key-{i:02}");
    for i in 0..31 {
        judge(&name(i), Verdict::Rejected, &format!("사유\n{i}"), 10 + i);
    }
    // 적은 뒤에 비밀값이 된 글도 지시에 남기지 않는다
    judge(&name(30), Verdict::Rejected, SECRET, 50);
    p.task("T-2");
    p.ok(&["run", "T-2"]);
    let expected: Vec<RejectedKey> = (1..31)
        .map(|i| RejectedKey {
            key: name(i),
            reason: if i == 30 {
                "***".into()
            } else {
                format!("사유 {i}")
            },
        })
        .collect();
    let note = rejected_note(&expected);
    assert!(note.contains("- key-01: 사유 1\n") && note.contains(REJECTED_HEAD));
    for (with, without) in p.prompts().iter().zip(&plain) {
        let without = without.replace("T-1", "T-2");
        // 일감 글과 diff는 같으므로 다른 것은 끝에 붙은 절뿐이다
        assert_eq!(*with, without + &note);
    }
}

// --- 재생 ---

/// 켠 재생은 견줄 설정의 저널에서 읽은 지문을 리뷰 지시와 정체에 넣는다. 끈 재생의 정체는 판정이 있어도 그대로다.
#[test]
fn replay_uses_the_rejected_keys_of_the_compared_project() {
    let p = Project::new("");
    let dir = p.0 .0.clone();
    p.go_journal(RUNS);
    let sha = git(&dir.join("source"), &["rev-parse", "HEAD"]);
    let case = dir.join("cases/hello");
    let repo = dir.join("source").display().to_string();
    write(
        &case.join("case.yaml"),
        &format!("repo: {repo}\nbase_sha: {sha}\nexpect: published\n"),
    );
    fs::copy(dir.join("tasks/T-1.md"), case.join("task.md")).unwrap();
    let config = fs::read_to_string(dir.join("factory.yaml")).unwrap();
    let on = config.replace("bin/review]", "bin/review], rejected_keys: true");
    assert_ne!(on, config);
    write(&dir.join("on.yaml"), &on);
    let replay = |config: &str, label: &str| {
        let out = format!("{label}.csv");
        let args = ["-c", config, "replay", "run", "-label", label, "-n", "1"];
        let said = p.ok(&[&args[..], &["-out", &out]].concat());
        let csv = fs::read_to_string(dir.join(out)).unwrap();
        let cell = csv.lines().nth(1).unwrap().split(',').nth(10).unwrap();
        (said, cell.to_string(), p.prompts())
    };
    let (_, off, plain) = replay("factory.yaml", "off");
    let (said, empty, prompts) = replay("on.yaml", "empty");
    assert!(
        said.contains("알림: reviewer.rejected_keys를 켰지만"),
        "{said}"
    );
    assert_eq!(prompts, plain);
    p.reject("missing-check", "의도한 동작");
    let (_, still_off, prompts) = replay("factory.yaml", "off2");
    assert_eq!((still_off, prompts), (off.clone(), plain.clone()));
    let (said, first, prompts) = replay("on.yaml", "on");
    assert!(!said.contains("알림"), "{said}");
    for prompt in prompts {
        assert!(
            prompt.contains("- missing-check: 의도한 동작\n"),
            "{prompt}"
        );
    }
    p.reject("leaked-handle", "짧게 삶");
    let (_, second, _) = replay("on.yaml", "on2");
    let mut all = vec![off, empty, first, second];
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 4, "정체가 겹침: {all:?}");
}

/// 재생 저널 하나를 만든다. `sql`의 실행 번호는 1이다.
fn replayed(label: &Path, case: &str, repeat: i64, outcome: &str, sql: &str) {
    let state = label.join(case).join(repeat.to_string()).join(".factory");
    fs::create_dir_all(&state).unwrap();
    let run = format!(
        "INSERT INTO runs (id, task_id, title, started_at, outcome) VALUES (1, 'R-1', '', 1, '{outcome}');{sql}"
    );
    go_journal(&state.join("journal.db"), &run);
}

fn found(keys: &[&str]) -> String {
    let one = |key: &&str| {
        format!("INSERT INTO findings (run_id, attempt, step, key, text, created_at) VALUES (1, 1, 'review', '{key}', '', 1);")
    };
    keys.iter().map(one).collect()
}

fn review(ok: i64) -> String {
    format!("INSERT INTO steps (run_id, attempt, name, ok, detail, started_at, ended_at) VALUES (1, 1, 'review', {ok}, '', 1, 1);")
}

#[test]
fn rate_counts_reviewed_runs_of_one_label() {
    let p = Project::new("");
    p.go_journal(RUNS);
    let work = p.0 .0.join("work");
    let base = work.join("base");
    replayed(&base, "one", 1, "published", &found(&["bad", "good"]));
    replayed(&base, "one", 2, "published", &review(1));
    replayed(&base, "two", 1, "published", &found(&["bad"]));
    replayed(&base, "three", 1, "escalated", &found(&["good"]));
    let cand = work.join("cand");
    replayed(&cand, "one", 1, "published", &found(&["good", "good"]));
    replayed(&cand, "one", 2, "published", &review(1));
    replayed(&cand, "two", 1, "published", &found(&["bad", "good", ""]));
    // 아래 셋은 어떤 지문도 나올 수 없어 비율에 넣지 않는다
    replayed(&cand, "two", 2, "failed", &review(0));
    replayed(&cand, "two", 3, "", &found(&["bad"]));
    fs::create_dir_all(cand.join("two/4")).unwrap();

    // 판정은 이 프로젝트의 저널에서 읽는다
    p.reject("bad", "의도한 동작");
    p.ok(&["findings", "judge", "-verdict", "confirmed", "good"]);
    p.ok(&[
        "findings",
        "judge",
        "-verdict",
        "needs_check",
        "leaked-handle",
    ]);
    assert_eq!(
        p.ok(&["findings", "rate", "work/base"]),
        "리뷰한 실행 4, 리뷰 전에 끝난 실행 0, 끝나지 않은 칸 0, 지문 없는 지적 0\n\
         기각 재등장: 2/4 (50%)\n  bad\t2/4 (50%)\n\
         확인 유지: 2/3 (67%)\n  good\tone\t1/2 (50%)\n  good\tthree\t1/1 (100%)\n"
    );
    // 기준에서 `good`이 나온 사례만 센다. `two`는 넣지 않고, 재지 않은 `three`는 기록 없음이다
    assert_eq!(
        p.ok(&["findings", "rate", "-base", "work/base", "work/cand"]),
        "리뷰한 실행 3, 리뷰 전에 끝난 실행 1, 끝나지 않은 칸 2, 지문 없는 지적 1\n\
         기각 재등장: 1/3 (33%)\n  bad\t1/3 (33%)\n\
         확인 유지: 1/2 (50%)\n  good\tone\t1/2 (50%)\n  good\tthree\t기록 없음\n"
    );
    let said = p.factory(&["findings", "rate", "work"]);
    assert_eq!(said.code, 1);
    assert!(said.err.contains("재생 저널이 없습니다"), "{said:?}");
}
