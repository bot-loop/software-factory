//! 작업 폴더와 대상 레포 설정. 원격은 이 컴퓨터의 폴더이고 네트워크를 쓰지 않는다.
//!
//! 이름 끝의 주석은 뜻이 같은 Go `internal/workspace`의 테스트다. 설정 해석의 기대값은 Go가 쓴
//! `testdata/factory/judge/repo-config.json`이다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::fs::{self, Permissions};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, Once};

use factory::config::{Check, RepoConfig};
use factory::io::runner::{home_dir, Host};
use factory::io::workspace::{
    branch_for, remove_all, required_sections, slug, Collected, Peek, Ran3, Refreshed, RepoRef,
    Workspace, WorkspaceError, MAX_LINK_HOPS, THREAT_MODEL_MAX,
};
use factory::judge::outgoing::Masked;
use factory::judge::paths::{check_rule, inside, outside, Rules, CONFIG_PATH, DEFAULT_PROTECTED};
use factory::roles::{Cancel, Phase, Ran, Runner, RunnerError, Stop};
use regex::Regex;
use serde_json::{json, Value as Json};

static HOST: Host = Host {
    drop: Vec::new(),
    agent_keep: Vec::new(),
    offline: false,
};

/// 이 프로그램이 돌리는 git이 사용자 설정(서명, 훅 등)을 읽지 않고 커밋할 수 있게 한다.
fn isolate_git() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        for (name, value) in [
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_SYSTEM", "/dev/null"),
            ("GIT_AUTHOR_NAME", "t"),
            ("GIT_AUTHOR_EMAIL", "t@example.com"),
            ("GIT_COMMITTER_NAME", "t"),
            ("GIT_COMMITTER_EMAIL", "t@example.com"),
        ] {
            std::env::set_var(name, value);
        }
    });
}

/// 끝나면 지우는 빈 폴더.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        isolate_git();
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("factory-workspace-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Dir(dir)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn cx() -> Cancel {
    Cancel::new()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output();
    let out = out.unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    assert!(out.status.success(), "git {args:?}: {}", text(&out.stderr));
    text(&out.stdout)
}

fn write(path: impl AsRef<Path>, body: &str) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn read(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn exists(path: impl AsRef<Path>) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn commit(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "--quiet", "--allow-empty", "-m", message]);
}

/// 원격 저장소와 작업 폴더의 뿌리.
struct Lab {
    dir: Dir,
    repo: RepoRef,
    root: PathBuf,
}

impl Lab {
    fn new(files: &[(&str, &str)]) -> Lab {
        let dir = Dir::new();
        let source = dir.join("source");
        fs::create_dir(&source).unwrap();
        git(&source, &["init", "--quiet", "-b", "main"]);
        for (name, body) in files {
            write(source.join(name), body);
        }
        commit(&source, "init");
        git(
            &dir.0,
            &["clone", "--quiet", "--bare", "source", "remote.git"],
        );
        let url = dir.join("remote.git").to_string_lossy().into_owned();
        let base = "main".to_string();
        Lab {
            root: dir.join("work"),
            repo: RepoRef { url, base },
            dir,
        }
    }

    fn prepare(&self, task: &str, continued: bool) -> Result<Workspace<'static>, WorkspaceError> {
        Workspace::prepare(&cx(), &HOST, &self.repo, &self.root, task, continued)
    }

    /// 다른 사람이 `branch`에 올린 것처럼 원격을 앞으로 보낸다.
    fn push(&self, branch: &str, files: &[(&str, &str)]) {
        self.push_with(branch, |other| {
            for (name, body) in files {
                write(other.join(name), body);
            }
        });
    }

    fn push_with(&self, branch: &str, change: impl Fn(&Path)) {
        let other = self.dir.join("other");
        git(&self.dir.0, &["clone", "--quiet", "remote.git", "other"]);
        git(&other, &["checkout", "--quiet", "-B", branch]);
        change(&other);
        commit(&other, "다른 변경");
        git(&other, &["push", "--quiet", "origin", branch]);
        fs::remove_dir_all(&other).unwrap();
    }

    fn has_work_branch(&self, task: &str) -> bool {
        let branch = branch_for(task);
        let list = ["branch", "--list", &branch];
        !git(&self.dir.join("remote.git"), &list).is_empty()
    }
}

fn passed(ran: Result<Ran3, WorkspaceError>) -> Ran3 {
    let ran = ran.unwrap();
    assert!(ran.ok, "{ran:?}");
    ran
}

fn collect(w: &Workspace) -> Collected {
    w.collect(&cx()).unwrap()
}

fn is_config(e: &WorkspaceError) -> bool {
    matches!(e, WorkspaceError::Config(_))
}

/// 성공하면 안 되는 준비의 오류다.
fn refused(prepared: Result<Workspace, WorkspaceError>) -> WorkspaceError {
    match prepared {
        Ok(w) => panic!("{}를 준비함", w.tree.display()),
        Err(e) => e,
    }
}

const PASS: &str = "verify:\n  - \"true\"\n";

const FLOW_CONFIG: &str = r#"setup:
  - mkdir -p deps && cp deps.txt deps/lib.txt
verify:
  - test -f deps/lib.txt
  - test ! -e ignored.log
  - grep -qx changed app.txt
protected_paths: [norms/]
refresh_setup_on: [deps.txt]
verify_baseline: true
verify_rerun: true
max_changed_files: 5
require_tests_for: ["*.go"]
checks:
  - name: deps
    run: test -f deps/lib.txt
"#;

const DEPS_CONFIG: &str = "setup:
  - mkdir -p deps && cp deps.txt deps/lib.txt
verify:
  - test -f deps/lib.txt
refresh_setup_on: [deps.txt, extra.lock]
";

fn flow() -> Lab {
    Lab::new(&[
        (CONFIG_PATH, FLOW_CONFIG),
        (".gitignore", "deps/\n*.log\n"),
        ("app.txt", "base\n"),
        ("old.txt", "old\n"),
        ("deps.txt", "v1\n"),
    ])
}

// --- 흐름 ---

/// 준비·점검·수집·검증을 거쳐 원격에 올리고, 다음 실행이 그 브랜치에서 이어 간다. Go `TestPrepareCollectVerifyAndPush`.
#[test]
fn a_task_goes_from_clone_to_push_and_continues() {
    let lab = flow();
    let mut w = lab.prepare("task/1 x", false).unwrap();
    assert_eq!(
        (w.branch.as_str(), w.base.as_str()),
        ("factory/task-1-x", "main")
    );
    assert_eq!(
        w.base_sha,
        git(&lab.dir.join("source"), &["rev-parse", "HEAD"])
    );
    assert_eq!(w.protected[..DEFAULT_PROTECTED.len()], *DEFAULT_PROTECTED);
    assert_eq!(w.protected[DEFAULT_PROTECTED.len()..], ["norms/"]);
    assert_eq!(w.config, RepoConfig::parse(FLOW_CONFIG).unwrap());
    assert_eq!(read(w.tree.join("app.txt")), "base\n");
    assert!(
        exists(w.tree.join(".git")),
        "사본에 에이전트용 저장소가 없음"
    );

    passed(w.run_setup(&cx()));
    assert_eq!(read(w.tree.join("deps/lib.txt")), "v1\n");

    passed(w.run_check(&cx(), &w.config.checks[0]));
    let bad = Check {
        run: "echo bad; exit 4".into(),
        network: true,
        ..Check::default()
    };
    let ran = w.run_check(&cx(), &bad).unwrap();
    assert_eq!((ran.ok, ran.output.as_str()), (false, "bad\n"));

    // 에이전트의 변경: 고치기, 더하기, 지우기, 링크, 하위 저장소, 올리지 않을 파일
    write(w.tree.join("app.txt"), "changed\n");
    write(w.tree.join("new.txt"), "new file\n");
    write(w.tree.join("sub/x.txt"), "x\n");
    write(w.tree.join("sub/.git/config"), "[core]\n");
    write(w.tree.join("ignored.log"), "log\n");
    fs::remove_file(w.tree.join("old.txt")).unwrap();
    symlink("app.txt", w.tree.join("link")).unwrap();

    let got = collect(&w);
    let all = ["app.txt", "link", "new.txt", "old.txt", "sub/x.txt"];
    assert_eq!(got.files, all);
    assert!(got.changed);
    assert!(
        got.diff.contains("+changed") && got.diff.contains("-old"),
        "{}",
        got.diff
    );
    assert!(!exists(w.clean.join("sub/.git")));
    let link = fs::read_link(w.clean.join("link")).unwrap();
    assert_eq!(link, Path::new("app.txt"));
    let kept = ["app.txt", "link", "new.txt", "sub/x.txt"];
    assert_eq!(w.kept(&cx()).unwrap(), kept);
    assert_eq!(w.counted(&cx()).unwrap(), all);

    let ran = passed(w.run_verify(&cx()));
    assert!(ran.output.contains("$ grep -qx changed app.txt\n"));
    // base 코드에 새 파일만 얹으면 app.txt가 base 그대로라 마지막 검증에서 실패한다
    let ran = w.run_verify_on_base(&cx(), &["new.txt".into()]).unwrap();
    assert_eq!(
        (ran.ok, ran.failed.as_str()),
        (false, "grep -qx changed app.txt")
    );

    write(w.scratch.join("left.txt"), "x");
    let scratch = w.empty_scratch().unwrap();
    assert_eq!(fs::read_dir(scratch).unwrap().count(), 0);

    let sha = w.commit_and_push(&cx(), &Masked::literal("작업")).unwrap();
    let remote = lab.dir.join("remote.git");
    assert_eq!(git(&remote, &["rev-parse", &w.branch]), sha);
    assert_eq!(git(&remote, &["log", "-1", "--format=%s", &sha]), "작업");
    assert!(!collect(&w).changed, "올린 뒤에는 바뀐 것이 없어야 함");

    let again = lab.prepare("task/1 x", true).unwrap();
    assert_eq!(read(again.tree.join("app.txt")), "changed\n");
    assert_eq!(again.base_sha, w.base_sha);
}

/// Go `TestPrepare_Refuses`.
#[test]
fn prepare_refuses_what_it_cannot_start() {
    let lab = flow();
    let e = refused(lab.prepare("///", false)).to_string();
    assert_eq!(e, "일감 ID \"///\"로 작업 폴더 이름을 만들 수 없습니다");
    let e = refused(lab.prepare("nobranch", true)).to_string();
    assert_eq!(e, "원격에 작업 브랜치 factory/nobranch가 없습니다");
    let missing = RepoRef {
        url: lab.dir.join("없는-원격.git").to_string_lossy().into_owned(),
        base: "main".into(),
    };
    let e = Workspace::prepare(&cx(), &HOST, &missing, &lab.root, "t", false);
    assert!(matches!(refused(e), WorkspaceError::Failed(_)));
    let bare = Lab::new(&[("a.txt", "a\n")]);
    let e = refused(bare.prepare("t", false));
    assert!(is_config(&e));
    assert_eq!(
        e.to_string(),
        "대상 레포 설정 오류: origin/main에 .factory.yaml 파일이 없습니다"
    );
}

#[test]
fn task_ids_become_folder_and_branch_names() {
    for (id, want) in [
        ("KEY-12", "KEY-12"),
        ("task/1 x", "task-1-x"),
        ("a - !b", "a---b"),
        ("../../etc", "etc"),
        ("한글 일감 3", "3"),
        ("--upload-pack=x", "upload-pack-x"),
        ("v1.2_3.", "v1.2_3"),
        ("...", ""),
    ] {
        assert_eq!(slug(id), want, "{id}");
    }
    assert_eq!(branch_for("task/1 x"), "factory/task-1-x");
}

/// 멈춤으로 끝난 git은 설정 오류나 실패가 아니다. Go `TestReadConfig_StoppedIsNotConfigError`.
#[test]
fn stopping_is_not_a_config_error() {
    let lab = flow();
    let peek = Peek::look(&cx(), &lab.repo.url, None, &lab.dir.join("peek")).unwrap();
    let w = lab.prepare("t", false).unwrap();
    let stopped = cx();
    stopped.stop();
    let e = peek.config(&stopped).unwrap_err();
    assert_eq!(e.stopped(), Some(Stop::Signal), "{e}");
    let e = w.changed_since(&stopped, &w.base_sha).unwrap_err();
    assert_eq!(e.stopped(), Some(Stop::Signal), "{e}");
    let e = w.collect(&stopped).unwrap_err();
    assert_eq!(e.stopped(), Some(Stop::Signal), "{e}");
}

/// 명령을 끝까지 돌리지 못하면 실패한 검증이 아니라 오류다. 그때까지의 출력을 함께 준다.
#[test]
fn an_unfinished_command_is_not_a_failed_verify() {
    struct Stopping;
    impl Runner for Stopping {
        fn run(
            &self,
            _: &Cancel,
            _: &Path,
            _: Phase,
            _: &[String],
            _: &str,
        ) -> Result<Ran, RunnerError> {
            Err(RunnerError::Stopped {
                why: Stop::Deadline,
                output: "여기까지".into(),
                leftover: String::new(),
            })
        }
    }
    let lab = Lab::new(&[(CONFIG_PATH, PASS)]);
    let w = Workspace::prepare(&cx(), &Stopping, &lab.repo, &lab.root, "t", false);
    let mut w = w.unwrap();
    passed(w.run_setup(&cx()));
    let e = w.run_verify(&cx()).unwrap_err();
    assert_eq!(e.stopped(), Some(Stop::Deadline));
    assert_eq!(e.to_string(), "명령 `true` 실행: context deadline exceeded");
    let WorkspaceError::Command { error, .. } = e else {
        panic!("{e}");
    };
    assert_eq!(error.output(), "여기까지");
}

/// 네트워크는 준비와 바깥 접속이 필요한 점검에만 열린다. 명령은 셸에 레포가 적은 그대로 간다.
#[test]
fn only_setup_and_network_checks_run_in_the_open_phase() {
    #[derive(Default)]
    struct Recorder(Mutex<Vec<(Phase, Vec<String>)>>);
    impl Runner for Recorder {
        fn run(
            &self,
            _: &Cancel,
            _: &Path,
            phase: Phase,
            argv: &[String],
            _: &str,
        ) -> Result<Ran, RunnerError> {
            self.0.lock().unwrap().push((phase, argv.to_vec()));
            let output = String::new();
            Ok(Ran { output, code: 0 })
        }
    }
    let config = "setup: [s]
verify: ['v \"$(x)\"; y']
checks:
  - {name: a, run: closed}
  - {name: b, run: open, network: true}
";
    let lab = Lab::new(&[(CONFIG_PATH, config)]);
    let seen = Recorder::default();
    let w = Workspace::prepare(&cx(), &seen, &lab.repo, &lab.root, "t", false);
    let mut w = w.unwrap();
    passed(w.run_setup(&cx()));
    passed(w.run_verify(&cx()));
    passed(w.run_verify_on_base(&cx(), &[]));
    for check in &w.config.checks {
        passed(w.run_check(&cx(), check));
    }
    let want = [
        (Phase::Setup, "s"),
        (Phase::Verify, "v \"$(x)\"; y"),
        (Phase::Verify, "v \"$(x)\"; y"),
        (Phase::Verify, "closed"),
        (Phase::Setup, "open"),
    ];
    let want = want.map(|(phase, command)| (phase, owned(&["sh", "-c", command])));
    assert_eq!(*seen.0.lock().unwrap(), want);
}

/// Go `TestLookAndRequiredSections`.
#[test]
fn a_repo_can_be_looked_at_without_a_workspace() {
    let config =
        "setup: [s]\nverify: [v]\nchecks:\n  - name: c\n    run: r\nrequired_sections: [범위]\n";
    let lab = Lab::new(&[(CONFIG_PATH, config), ("a.txt", "내용\n")]);
    let sections = required_sections(&cx(), &lab.repo, &lab.root).unwrap();
    assert_eq!(sections, ["범위"]);
    let left = || fs::read_dir(&lab.root).unwrap().count();
    assert_eq!(left(), 0, "받아 온 레포가 남음");

    let p = Peek::look(&cx(), &lab.repo.url, None, &lab.dir.join("peek")).unwrap();
    assert_eq!(p.branch, "main");
    p.config(&cx()).unwrap();
    assert_eq!(p.commands(&cx()).unwrap(), ["s", "v", "r"]);
    assert_eq!(p.root_files(&cx()).unwrap(), [CONFIG_PATH, "a.txt"]);
    assert_eq!(p.file(&cx(), "a.txt").unwrap(), "내용");
    p.file(&cx(), "없음.txt").unwrap_err();

    let no_branch = RepoRef {
        base: "없는-브랜치".into(),
        ..lab.repo.clone()
    };
    let base = Some(no_branch.base.as_str());
    assert!(Peek::look(&cx(), &no_branch.url, base, &lab.dir.join("none")).is_err());
    required_sections(&cx(), &no_branch, &lab.root).unwrap_err();
    assert_eq!(left(), 0, "실패한 뒤에도 치워야 함");

    // Go `TestReadConfig_MissingFileIsConfigError`
    let bare = Lab::new(&[("a.txt", "a\n")]);
    let p = Peek::look(&cx(), &bare.repo.url, Some("main"), &bare.dir.join("peek")).unwrap();
    assert!(is_config(&p.config(&cx()).unwrap_err()));
    assert!(is_config(&p.commands(&cx()).unwrap_err()));
}

/// Go `TestChangedSince`.
/// 이 컴퓨터의 git 설정이 바꾸는 표기를 판정이 읽는 diff에 남기지 않는다. Go `TestRun_GitConfigDoesNotChangeTheVerdict`.
#[test]
fn git_settings_do_not_change_the_diff() {
    let lab = Lab::new(&[
        (CONFIG_PATH, PASS),
        ("a_test.go", "a\nb\nc\n"),
        (".gitattributes", "k.txt diff=hide\n"),
    ]);
    let w = lab.prepare("T-1", false).unwrap();
    for (key, value) in [
        ("diff.renames", "false"),
        ("diff.noprefix", "true"),
        ("diff.external", "false"),
        ("color.ui", "always"),
        ("diff.hide.textconv", "true"),
    ] {
        git(&w.clean, &["config", key, value]);
    }
    fs::rename(w.tree.join("a_test.go"), w.tree.join("b_test.go")).unwrap();
    write(w.tree.join("k.bin"), "\0내용\n");
    write(w.tree.join("k.txt"), "가린 내용\n");
    let got = collect(&w);
    let moved = "diff --git a/a_test.go b/b_test.go\nsimilarity index 100%\nrename from a_test.go\nrename to b_test.go\n";
    assert!(got.diff.starts_with(moved), "{}", got.diff);
    assert!(got.diff.contains("Binary files"), "{}", got.diff);
    let text = w.staged_text(&cx()).unwrap();
    assert!(text.starts_with(moved), "{text}");
    assert!(text.contains("+\0내용"), "{text}");
    for diff in [&got.diff, &text] {
        assert!(diff.contains("+가린 내용"), "{diff}");
    }
}

#[test]
fn changes_on_base_are_counted_from_a_known_commit() {
    let lab = Lab::new(&[(CONFIG_PATH, PASS), ("a.txt", "a\n")]);
    let w = lab.prepare("scout", false).unwrap();
    assert_eq!(w.config.full_every(), 7);
    let old = w.base_sha;
    lab.push_with("main", |other| {
        fs::rename(other.join("a.txt"), other.join("b.txt")).unwrap();
    });
    let w = lab.prepare("scout", false).unwrap();
    let files = w.changed_since(&cx(), &old).unwrap();
    assert_eq!(files.unwrap(), ["a.txt", "b.txt"]);
    let files = w.changed_since(&cx(), &w.base_sha).unwrap();
    assert!(files.unwrap().is_empty());
    for sha in [&"0".repeat(40), "", "--output=x", "main", "origin/main"] {
        assert_eq!(w.changed_since(&cx(), sha).unwrap(), None, "{sha}");
    }
}

// --- 의존성 선언을 바꾼 뒤의 준비 ---

fn done(refreshed: Result<Refreshed, WorkspaceError>) -> Collected {
    match refreshed.unwrap() {
        Refreshed::Done(collected) => collected,
        other => panic!("{other:?}"),
    }
}

/// 준비 명령이 다시 쓴 선언 파일(잠금 파일)을 올릴 내용에 넣는다. Go `TestRefreshSetup`.
#[test]
fn changed_declarations_run_setup_again() {
    let config = r#"setup:
  - mkdir -p deps && cp deps.txt deps/lib.txt && cp deps.txt deps.lock
verify:
  - cmp deps.txt deps/lib.txt
refresh_setup_on: [deps.txt, "*.lock"]
"#;
    let lab = Lab::new(&[
        (CONFIG_PATH, config),
        (".gitignore", "deps/\n"),
        ("app.txt", "a\n"),
        ("deps.txt", "v1\n"),
        ("deps.lock", "v1\n"),
    ]);
    let mut w = lab.prepare("r", false).unwrap();
    passed(w.run_setup(&cx()));
    let app = ["app.txt".to_string()];
    let same = w.refresh_setup(&cx(), &app).unwrap();
    assert_eq!(same, Refreshed::NotNeeded);
    assert!(!w.setup_stale(&cx(), &app).unwrap());

    write(w.tree.join("deps.txt"), "v2\n");
    let files = collect(&w).files;
    assert!(w.setup_stale(&cx(), &files).unwrap());
    let got = done(w.refresh_setup(&cx(), &files));
    assert_eq!(got.files, ["deps.lock", "deps.txt"]);
    assert!(got.diff.contains("+v2"), "{}", got.diff);
    assert_eq!(read(w.tree.join("deps.lock")), "v2\n");
    // 검증 폴더의 의존성은 새 선언으로 받은 것이다
    passed(w.run_verify(&cx()));
    assert!(!w.setup_stale(&cx(), &got.files).unwrap());
    let same = w.refresh_setup(&cx(), &got.files).unwrap();
    assert_eq!(same, Refreshed::NotNeeded);

    fs::remove_file(w.tree.join("deps.txt")).unwrap();
    symlink("app.txt", w.tree.join("deps.txt")).unwrap();
    let files = collect(&w).files;
    let e = w.refresh_setup(&cx(), &files).unwrap_err().to_string();
    assert!(e.starts_with("의존성 선언 파일이 심볼릭 링크입니다"), "{e}");
}

/// 실패하면 그 명령과 출력을 알리고, 다음에는 준비 폴더를 다시 만든다. Go `TestRefreshSetup_Failure`.
#[test]
fn a_failed_refresh_is_tried_again() {
    let command = "grep -qx v1 deps.txt || { echo 깨짐; exit 1; }";
    let config = format!("setup:\n  - {command}\n{PASS}refresh_setup_on: [deps.txt]\n");
    let lab = Lab::new(&[(CONFIG_PATH, &config), ("deps.txt", "v1\n")]);
    let mut w = lab.prepare("f", false).unwrap();
    write(w.tree.join("deps.txt"), "v2\n");
    let files = collect(&w).files;
    for _ in 0..2 {
        let want = Ran3 {
            ok: false,
            failed: command.into(),
            output: "깨짐\n".into(),
        };
        let got = w.refresh_setup(&cx(), &files).unwrap();
        assert_eq!(got, Refreshed::Failed(want));
        assert!(w.setup_stale(&cx(), &files).unwrap());
    }
    // 선언을 base의 것으로 되돌려도 어중간한 준비 폴더를 그대로 쓰지 않는다
    write(w.tree.join("deps.txt"), "v1\n");
    let files = collect(&w).files;
    assert!(files.is_empty());
    done(w.refresh_setup(&cx(), &files));
}

/// 다시 받은 의존성은 다음 시도부터 에이전트의 폴더에도 보인다. Go `TestRefreshSetup_UpdatesAgentTree`.
#[test]
fn refreshed_dependencies_reach_the_agent() {
    let lab = Lab::new(&[
        (CONFIG_PATH, DEPS_CONFIG),
        (".gitignore", "deps/\n"),
        ("deps.txt", "v1\n"),
    ]);
    let mut w = lab.prepare("T-1", false).unwrap();
    passed(w.run_setup(&cx()));
    write(w.tree.join("deps.txt"), "v2\n");
    write(w.tree.join("mine.txt"), "에이전트가 만든 파일\n");
    let files = collect(&w).files;
    done(w.refresh_setup(&cx(), &files));
    assert_eq!(read(w.tree.join("deps/lib.txt")), "v2\n");
    assert_eq!(read(w.tree.join("mine.txt")), "에이전트가 만든 파일\n");
}

/// 에이전트가 의존성 폴더를 폴더 밖을 가리키는 링크로 바꿔 둬도 링크 너머를 지우거나 쓰지 않는다.
/// Go `TestRefreshSetup_DoesNotFollowAgentSymlink`.
#[test]
fn refresh_does_not_follow_planted_links() {
    let lab = Lab::new(&[
        (CONFIG_PATH, DEPS_CONFIG),
        (".gitignore", "deps\n"),
        ("deps.txt", "v1\n"),
    ]);
    let mut w = lab.prepare("T-1", false).unwrap();
    passed(w.run_setup(&cx()));
    let outside = lab.dir.join("outside");
    write(outside.join("lib.txt"), "폴더 밖\n");
    fs::remove_dir_all(w.tree.join("deps")).unwrap();
    symlink(&outside, w.tree.join("deps")).unwrap();
    write(w.tree.join("deps.txt"), "v2\n");
    let files = collect(&w).files;
    done(w.refresh_setup(&cx(), &files));
    assert_eq!(read(outside.join("lib.txt")), "폴더 밖\n");
}

/// 컨테이너의 홈 폴더 대신 작업 폴더 옆의 홈 폴더에 쓰는 실행기. 준비 단계가 끝날 때마다 `after`를 부른다.
struct WithHome<F> {
    after: F,
}

impl<F: Fn(&Path) + Send + Sync> Runner for WithHome<F> {
    fn run(
        &self,
        cx: &Cancel,
        dir: &Path,
        phase: Phase,
        argv: &[String],
        stdin: &str,
    ) -> Result<Ran, RunnerError> {
        let home = home_dir(dir);
        fs::create_dir_all(&home).unwrap();
        let set = "export HOME=\"$1\"; exec sh -c \"$2\"";
        let home = home.to_string_lossy().into_owned();
        let argv = ["sh", "-c", set, "sh", &home, &argv[2]].map(String::from);
        let ran = HOST.run(cx, dir, phase, &argv, stdin);
        if phase == Phase::Setup {
            (self.after)(dir);
        }
        ran
    }
}

/// 준비 명령이 홈 폴더에 받은 것은 에이전트와 검증에 간다. 에이전트가 자기 홈 폴더에서 바꾼 것은 검증에 가지 않고,
/// 다시 준비할 때 에이전트가 심은 링크를 따라 폴더 밖에 쓰지 않는다.
#[test]
fn the_home_folder_is_copied_without_following_links() {
    let config = "setup:
  - mkdir -p $HOME/cache && cp deps.txt $HOME/cache/lib && ln -sf lib $HOME/cache/latest
verify:
  - cmp deps.txt $HOME/cache/latest
  - test ! -e $HOME/tool.cfg
refresh_setup_on: [deps.txt]
";
    let lab = Lab::new(&[(CONFIG_PATH, config), ("deps.txt", "v1\n")]);
    let runner = WithHome {
        after: |_: &Path| {},
    };
    let w = Workspace::prepare(&cx(), &runner, &lab.repo, &lab.root, "h", false);
    let mut w = w.unwrap();
    passed(w.run_setup(&cx()));
    let home = home_dir(&w.tree);
    assert_eq!(read(home.join("cache/latest")), "v1\n");

    let victim = lab.dir.join("victim");
    write(&victim, "폴더 밖\n");
    write(home.join("tool.cfg"), "에이전트의 설정\n");
    fs::remove_file(home.join("cache/lib")).unwrap();
    symlink(&victim, home.join("cache/lib")).unwrap();
    write(w.tree.join("deps.txt"), "v2\n");
    let files = collect(&w).files;
    done(w.refresh_setup(&cx(), &files));
    assert_eq!(read(&victim), "폴더 밖\n");
    assert_eq!(read(home.join("cache/lib")), "v2\n");
    assert_eq!(read(home.join("tool.cfg")), "에이전트의 설정\n");
    passed(w.run_verify(&cx()));
}

/// 준비 명령이 다시 쓴 선언 파일을 에이전트의 폴더에 쓸 때 심어 둔 링크를 따라가지 않는다.
/// Go `TestReplaceFile_DoesNotWriteThroughSymlinks`.
#[test]
fn rewritten_declarations_are_not_written_through_links() {
    let config = "setup:
  - cp deps.txt go.sum && cp deps.txt sub/go.sum
verify: [x]
refresh_setup_on: [deps.txt, go.sum]
";
    let lab = Lab::new(&[
        (CONFIG_PATH, config),
        ("deps.txt", "v1\n"),
        ("go.sum", "v1\n"),
        ("sub/go.sum", "v1\n"),
    ]);
    let victim = lab.dir.join("outside/go.sum");
    write(&victim, "keep");
    let tree = lab.root.join("T-1/tree");
    // 올릴 내용을 모은 뒤에 링크로 바뀐 경우다. 모으기 전에 바뀌었으면 선언 파일이 링크라는 오류로 먼저 멈춘다
    let runner = WithHome {
        after: |_: &Path| {
            if read(tree.join("deps.txt")) == "v2\n" {
                fs::remove_file(tree.join("go.sum")).unwrap();
                symlink(&victim, tree.join("go.sum")).unwrap();
            }
        },
    };
    let w = Workspace::prepare(&cx(), &runner, &lab.repo, &lab.root, "T-1", false);
    let mut w = w.unwrap();
    passed(w.run_setup(&cx()));
    write(w.tree.join("deps.txt"), "v2\n");
    let files = collect(&w).files;
    let got = done(w.refresh_setup(&cx(), &files));
    assert_eq!(got.files, ["deps.txt", "go.sum", "sub/go.sum"]);
    assert_eq!(fs::read(w.tree.join("go.sum")).unwrap(), b"v2\n");
    assert!(!w.tree.join("go.sum").is_symlink());
    assert_eq!(read(&victim), "keep");

    // 가는 길의 폴더가 링크면 쓰지 않고 멈춘다
    fs::remove_dir_all(w.tree.join("sub")).unwrap();
    symlink(lab.dir.join("outside"), w.tree.join("sub")).unwrap();
    write(w.tree.join("deps.txt"), "v3\n");
    let files = collect(&w).files;
    let e = w.refresh_setup(&cx(), &files).unwrap_err().to_string();
    assert_eq!(e, "의존성 선언 파일 sub/go.sum의 폴더가 폴더가 아닙니다");
    assert_eq!(read(&victim), "keep");
}

/// base의 파일로 작업 폴더를 만들어 준비한 뒤, 에이전트가 `edit`로 고친 내용을 모아 준비를 다시 돌린다.
fn refresh_after(
    lab: &Lab,
    edit: impl Fn(&Path),
) -> (Workspace<'static>, Result<Refreshed, WorkspaceError>) {
    let mut w = lab.prepare("T-1", false).unwrap();
    passed(w.run_setup(&cx()));
    edit(&w.tree);
    let files = collect(&w).files;
    let got = w.refresh_setup(&cx(), &files);
    (w, got)
}

/// 다시 돌린 준비 명령이 폴더를 밖으로 가는 링크로 바꾸면, 그 너머의 같은 이름 파일을 에이전트의 폴더로 가져오지 않는다.
/// Go `TestRefreshSetup_StopsAtLinkedFolderInSetup`.
#[test]
fn a_linked_folder_in_setup_stops_the_run() {
    let outside = Dir::new();
    write(outside.join("package.json"), "밖의 내용\n");
    let config = format!(
        "setup:\n  - if grep -qx v2 deps.txt; then rm -rf web && ln -s '{}' web; fi\n{PASS}refresh_setup_on: [deps.txt, package.json]\n",
        outside.0.display()
    );
    let lab = Lab::new(&[
        (CONFIG_PATH, &config),
        ("deps.txt", "v1\n"),
        ("web/package.json", "base\n"),
    ]);
    let (w, got) = refresh_after(&lab, |tree| write(tree.join("deps.txt"), "v2\n"));
    let e = got.unwrap_err().to_string();
    assert_eq!(
        e,
        "의존성 선언 파일 web/package.json의 가는 길에 심볼릭 링크가 있습니다"
    );
    assert_eq!(read(w.tree.join("web/package.json")), "base\n");
}

/// 준비 명령이 선언 파일 자체를 링크로 바꿔도 따라가 읽지 않고 멈춘다. Go `TestRefreshSetup_StopsAtLinkedFileInSetup`.
#[test]
fn a_linked_file_in_setup_stops_the_run() {
    let outside = Dir::new();
    let victim = outside.join("victim");
    write(&victim, "밖의 내용\n");
    let config = format!(
        "setup:\n  - if grep -qx v2 deps.txt; then ln -sf '{}' go.sum; fi\n{PASS}refresh_setup_on: [deps.txt, go.sum]\n",
        victim.display()
    );
    let lab = Lab::new(&[
        (CONFIG_PATH, &config),
        ("deps.txt", "v1\n"),
        ("go.sum", "base\n"),
    ]);
    let (w, got) = refresh_after(&lab, |tree| write(tree.join("deps.txt"), "v2\n"));
    let e = got.unwrap_err().to_string();
    assert_eq!(e, "의존성 선언 파일 go.sum이 심볼릭 링크로 바뀌었습니다");
    assert_eq!(read(w.tree.join("go.sum")), "base\n");
}

/// base에 처음부터 링크인 선언 파일은 그대로 두고, 에이전트가 지운 선언 파일도 멈출 까닭이 아니다.
/// Go `TestRefreshSetup_KeepsBaseLinkAndDeletion`.
#[test]
fn a_base_link_and_a_deletion_do_not_stop_the_refresh() {
    let config = format!(
        "setup:\n  - cp deps.txt deps.lock\n{PASS}refresh_setup_on: [deps.txt, \"*.lock\"]\n"
    );
    let lab = Lab::new(&[
        (CONFIG_PATH, &config),
        ("deps.txt", "v1\n"),
        ("deps.lock", "v1\n"),
        ("old.lock", "old\n"),
    ]);
    lab.push_with("main", |other| {
        symlink("deps.txt", other.join("link.lock")).unwrap();
    });
    let (w, got) = refresh_after(&lab, |tree| {
        write(tree.join("deps.txt"), "v2\n");
        fs::remove_file(tree.join("old.lock")).unwrap();
    });
    done(got);
    assert_eq!(read(w.tree.join("deps.lock")), "v2\n");
}

/// git의 경로 표기처럼 보이는 이름의 선언 파일이 링크로 올라와도 찾아낸다. Go `TestRefreshSetup_LinkWithPathspecName`.
#[test]
fn a_link_with_a_pathspec_name_is_found() {
    let config = format!("{PASS}refresh_setup_on: [package.json]\n");
    for folder in [":!x", ":(glob)x"] {
        let lab = Lab::new(&[
            (CONFIG_PATH, &config),
            ("app.txt", "a\n"),
            ("package.json", "{}\n"),
        ]);
        let (_, got) = refresh_after(&lab, |tree| {
            // 다른 선언 파일이 함께 바뀌어야 git이 :! 이름을 제외 표기로 읽어 링크를 놓친다
            write(tree.join("package.json"), "{\"a\":1}\n");
            fs::create_dir(tree.join(folder)).unwrap();
            symlink("../app.txt", tree.join(folder).join("package.json")).unwrap();
        });
        let e = got.unwrap_err().to_string();
        assert!(e.starts_with("의존성 선언 파일이 심볼릭 링크입니다"), "{e}");
    }
}

/// 지우지 않았는데 스테이징된 목록에 없는 선언 파일이 있으면 멈춘다. Go `TestSetupStale_UnlistedDeclarationStops`.
#[test]
fn an_unlisted_declaration_stops_the_run() {
    let config = format!("{PASS}refresh_setup_on: [\"*.lock\"]\n");
    let lab = Lab::new(&[(CONFIG_PATH, &config)]);
    let w = lab.prepare("T-1", false).unwrap();
    let files = ["ghost.lock".to_string()];
    let e = w.setup_stale(&cx(), &files).unwrap_err().to_string();
    assert_eq!(
        e,
        "의존성 선언 파일 ghost.lock이 스테이징된 목록에 없습니다"
    );
}

/// 리뷰어가 컨테이너의 HOME에 남긴 것은 다음 리뷰어에게 남지 않는다. Go `TestEmptyScratch_EmptiesReviewerHome`.
#[test]
fn the_reviewer_home_is_emptied() {
    let lab = Lab::new(&[(CONFIG_PATH, PASS)]);
    let w = lab.prepare("T-1", false).unwrap();
    let left = home_dir(&w.scratch).join(".claude/settings.json");
    write(&left, "{}\n");
    w.empty_scratch().unwrap();
    assert!(!exists(&left));
}

/// 준비 폴더에서 옮길 때 base의 파일과 받는 쪽에 이미 있는 것을 건드리지 않는다. Go `TestCopyTree_KeepExistingAndSkip`.
#[test]
fn only_what_setup_made_is_copied() {
    let config = "setup:
  - echo setup > tracked.txt
  - mkdir made .GIT && echo new > made/new.txt && echo setup > made/mine.txt && echo x > .GIT/config
  - mkdir made/.git && echo x > made/.git/config
  - echo '#!/bin/sh' > made/tool && chmod 755 made/tool
verify:
  - test -x made/tool
  - grep -qx base tracked.txt
";
    let lab = Lab::new(&[(CONFIG_PATH, config), ("tracked.txt", "base\n")]);
    let mut w = lab.prepare("c", false).unwrap();
    // 준비 폴더가 없는 것은 오류다. 없는 홈 폴더는 넘어간다
    w.run_verify(&cx()).unwrap_err();
    write(w.tree.join("made/mine.txt"), "agent\n");
    let git_config = read(w.tree.join(".git/config"));
    passed(w.run_setup(&cx()));
    assert_eq!(read(w.tree.join("made/new.txt")), "new\n");
    assert_eq!(read(w.tree.join("made/mine.txt")), "agent\n");
    assert_eq!(read(w.tree.join("tracked.txt")), "base\n");
    assert_eq!(read(w.tree.join(".git/config")), git_config);
    assert!(!exists(w.tree.join("made/.git")));
    passed(w.run_verify(&cx()));
}

// --- 이어 가기: 그사이 base가 앞으로 감 ---

fn first_attempt_pushed(lab: &Lab, file: &str, body: &str) {
    let w = lab.prepare("T-1", false).unwrap();
    write(w.tree.join(file), body);
    collect(&w);
    w.commit_and_push(&cx(), &Masked::literal("첫 시도"))
        .unwrap();
    assert!(lab.has_work_branch("T-1"));
}

/// 남이 base에 올린 변경을 이 일감의 변경으로 세지 않는다. Go `TestCollect_ReworkIgnoresBaseMovedSince`.
#[test]
fn rework_ignores_what_others_pushed_to_base() {
    let lab = flow();
    first_attempt_pushed(&lab, "app.txt", "changed\n");
    let others = [("old.txt", "사람이 고침\n"), ("norms/새 규범.md", "규범\n")];
    lab.push("main", &others);

    let again = lab.prepare("T-1", false).unwrap();
    write(again.tree.join("new.txt"), "수정 요청 반영\n");
    let got = collect(&again);
    assert!(got.changed);
    assert_eq!(got.files, ["app.txt", "new.txt"]);
    assert!(again.protected_changes(&got.files).is_empty());
    assert!(!got.diff.contains("old.txt") && !got.diff.contains("norms/"));
    assert_eq!(again.counted(&cx()).unwrap(), ["app.txt", "new.txt"]);
}

/// 준비 명령이 다시 쓰지 않은 선언 파일은 가져오지 않는다. Go `TestRefreshSetup_ReworkTakesOnlyRewritten`.
#[test]
fn rework_takes_only_rewritten_declarations() {
    let lab = Lab::new(&[
        (CONFIG_PATH, DEPS_CONFIG),
        (".gitignore", "deps/\n"),
        ("app.txt", "a\n"),
        ("deps.txt", "v1\n"),
        ("extra.lock", "old\n"),
    ]);
    first_attempt_pushed(&lab, "deps.txt", "v2\n");
    lab.push("main", &[("extra.lock", "남이 바꿈\n")]);

    let mut again = lab.prepare("T-1", true).unwrap();
    passed(again.run_setup(&cx()));
    write(again.tree.join("app.txt"), "수정 요청 반영\n");
    let files = collect(&again).files;
    let got = done(again.refresh_setup(&cx(), &files));
    assert_eq!(got.files, ["app.txt", "deps.txt"]);
    assert_eq!(read(again.tree.join("extra.lock")), "old\n");
    // 준비 명령은 브랜치의 선언(v2)으로 돌았다
    assert_eq!(read(again.tree.join("deps/lib.txt")), "v2\n");
}

/// 준비 폴더는 base 끝의 파일로 만든다. Go `TestRunSetup_ReworkAfterBaseChangedSetup`.
#[test]
fn rework_runs_the_setup_of_the_base_tip() {
    let verify = "verify:\n  - test -f app.txt\n";
    let old = format!("setup:\n  - echo old\n{verify}");
    let lab = Lab::new(&[(CONFIG_PATH, &old), ("app.txt", "a\n")]);
    first_attempt_pushed(&lab, "app.txt", "changed\n");
    let new = format!("setup:\n  - sh scripts/boot.sh\n{verify}");
    let boot = "mkdir -p deps && echo ok > deps/x\n";
    lab.push("main", &[(CONFIG_PATH, &new), ("scripts/boot.sh", boot)]);
    let mut again = lab.prepare("T-1", true).unwrap();
    passed(again.run_setup(&cx()));
}

/// 기준선 확인은 남은 작업 브랜치가 있어도 base 끝으로 본다. Go `TestRunVerifyOnBase_UsesBaseTipWhenBranchExists`.
#[test]
fn the_baseline_is_the_base_tip() {
    let config = "verify:\n  - test -f ok.flag\nverify_baseline: true\n";
    let lab = Lab::new(&[(CONFIG_PATH, config), ("app.txt", "a\n")]);
    first_attempt_pushed(&lab, "app.txt", "changed\n");
    lab.push("main", &[("ok.flag", "x\n")]);
    let mut again = lab.prepare("T-1", false).unwrap();
    passed(again.run_setup(&cx()));
    passed(again.run_verify_on_base(&cx(), &[]));
    // 명세 검사 폴더도 같은 base다
    let spec = again.spec_tree(&cx()).unwrap();
    assert!(exists(spec.join("ok.flag")));
    assert_eq!(read(spec.join("app.txt")), "a\n");
}

// --- 안전장치 ---

/// 작업 브랜치나 에이전트가 설정을 바꿔도 준비, 검증, 보호 경로는 base의 것이다.
#[test]
fn verify_uses_the_base_config() {
    let base = "setup:\n  - echo base > made\nverify:\n  - test -f must-exist\nprotected_paths: [norms/]\n";
    let lab = Lab::new(&[(CONFIG_PATH, base), ("app.txt", "a\n")]);
    let loose = "setup:\n  - echo loose > made\nverify:\n  - \"true\"\n";
    lab.push(&branch_for("T-1"), &[(CONFIG_PATH, loose)]);
    let mut w = lab.prepare("T-1", true).unwrap();
    assert_eq!(read(w.tree.join(CONFIG_PATH)), loose);
    assert_eq!(w.config, RepoConfig::parse(base).unwrap());
    assert!(w.protected.contains(&"norms/".to_string()));
    passed(w.run_setup(&cx()));
    assert_eq!(read(w.tree.join("made")), "base\n");
    write(w.tree.join(CONFIG_PATH), "verify:\n  - echo 통과\n");
    let files = collect(&w).files;
    assert_eq!(w.protected_changes(&files), [CONFIG_PATH]);
    let ran = w.run_verify(&cx()).unwrap();
    assert_eq!((ran.ok, ran.failed.as_str()), (false, "test -f must-exist"));
}

/// 원격에 이름이 `origin/main`인 태그가 있어도 base는 `main` 브랜치다. 작업 브랜치를 이어 가는 실행도 같다.
#[test]
fn a_tag_named_like_the_base_is_ignored() {
    let lab = Lab::new(&[(CONFIG_PATH, PASS)]);
    let remote = lab.dir.join("remote.git");
    let base = git(&remote, &["rev-parse", "main"]);
    lab.push(
        &branch_for("t"),
        &[(CONFIG_PATH, "verify:\n  - 태그의 명령\n")],
    );
    git(&remote, &["tag", "origin/main", &branch_for("t")]);
    for continued in [true, false] {
        let w = lab.prepare("t", continued).unwrap();
        assert_eq!(w.base_sha, base);
        assert_eq!(w.config, RepoConfig::parse(PASS).unwrap());
    }
}

/// 에이전트가 자기 저장소와 하위 폴더에 심은 훅과 설정은 이 프로그램의 git이 읽지 않는다.
#[test]
fn planted_hooks_do_not_run() {
    let lab = Lab::new(&[(CONFIG_PATH, PASS), ("app.txt", "a\n")]);
    let mut w = lab.prepare("T-1", false).unwrap();
    passed(w.run_setup(&cx()));
    let ran = lab.dir.join("ran");
    let script = format!("#!/bin/sh\necho \"$0\" >> '{}'\n", ran.display());
    let hook = lab.dir.join("hook");
    write(&hook, &script);
    fs::set_permissions(&hook, Permissions::from_mode(0o755)).unwrap();
    let config = format!("[core]\n\tfsmonitor = {}\n", hook.display());
    for repo in [".git", "sub/.git", "sub/deep/.GIT"] {
        let repo = w.tree.join(repo);
        for name in ["pre-commit", "commit-msg", "post-commit", "pre-push"] {
            let to = repo.join("hooks").join(name);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(&hook, to).unwrap();
        }
        write(repo.join("config"), &config);
        write(repo.join("HEAD"), "ref: refs/heads/main\n");
        fs::create_dir_all(repo.join("objects")).unwrap();
        fs::create_dir_all(repo.join("refs")).unwrap();
    }
    write(w.tree.join("app.txt"), "changed\n");
    write(w.tree.join("sub/x.txt"), "x\n");
    assert_eq!(collect(&w).files, ["app.txt", "sub/x.txt"]);
    passed(w.run_verify(&cx()));
    w.commit_and_push(&cx(), &Masked::literal("작업")).unwrap();
    assert!(!exists(&ran), "심은 것이 돎: {}", read(&ran));

    // 심은 훅이 진짜로 도는 것인지 본다
    let own = w.clean.join(".git/hooks/pre-commit");
    fs::create_dir_all(own.parent().unwrap()).unwrap();
    // 이 프로세스가 쓰던 파일은 다른 스레드가 자식을 띄우는 사이에 리눅스가 실행하지 못하기도 한다(ETXTBSY)
    let copied = Command::new("cp").arg("-p").args([&hook, &own]).status();
    assert!(copied.unwrap().success());
    git(&w.clean, &["commit", "--quiet", "--allow-empty", "-m", "x"]);
    assert!(exists(&ran));
}

/// 하위 저장소(gitlink)가 올릴 내용에 있으면 멈춘다. 그 안의 파일은 diff에 보이지 않는다.
#[test]
fn nested_repository_is_refused() {
    let lab = Lab::new(&[(CONFIG_PATH, PASS), ("app.txt", "a\n")]);
    lab.push_with(&branch_for("T-1"), |other| {
        let sub = other.join("vendor/lib");
        fs::create_dir_all(&sub).unwrap();
        git(&sub, &["init", "--quiet", "-b", "main"]);
        write(sub.join("x.txt"), "x\n");
        commit(&sub, "숨은 내용");
    });
    let w = lab.prepare("T-1", true).unwrap();
    let e = w.collect(&cx()).unwrap_err().to_string();
    assert!(
        e.starts_with("작업 폴더에 하위 저장소가 생겼거나 바뀌었습니다: :000000 160000"),
        "{e}"
    );
    assert!(e.ends_with("vendor/lib"), "{e}");
}

/// 지우기는 작업 폴더 안의 일반 파일에만 닿는다. 사유의 글도 Go와 같다. Go `TestDelete`.
#[test]
fn delete_stays_inside_the_tree() {
    let lab = Lab::new(&[(CONFIG_PATH, PASS)]);
    let w = lab.prepare("T-1", false).unwrap();
    let root = &w.tree;
    for f in [
        "internal/x/old.go",
        "internal/x/keep.go",
        "a/b.txt",
        "sub/.git/config",
        "worktree/.git",
    ] {
        write(root.join(f), "x\n");
    }
    let outside = lab.dir.join("outside");
    let victim = outside.join("victim");
    write(&victim, "x\n");
    let sibling = root.with_file_name("sibling");
    write(&sibling, "x\n");
    for (link, target) in [
        ("out", outside.clone()),
        ("direct", victim.clone()),
        ("gitlink", root.join(".git")),
        ("gone", outside.join("nowhere")),
        ("chain", "gone".into()),
        ("inner", "nothing-here".into()),
        ("loop-a", "loop-b".into()),
        ("loop-b", "loop-a".into()),
        ("self", "self".into()),
        ("into-loop", "loop-a/deeper".into()),
        ("file", "internal/x/keep.go".into()),
        ("folder", "internal".into()),
    ] {
        symlink(target, root.join(link)).unwrap();
    }

    let outside_link = "심볼릭 링크를 따라 작업 폴더 밖을 가리키는 경로";
    let in_loop = "순환하는 심볼릭 링크를 지나는 경로";
    let above = "작업 폴더를 벗어나는 경로";
    let folder = "디렉터리는 지우지 않음";
    let irregular = "일반 파일이 아님";
    let in_git = ".git 아래는 지우지 않음";
    let (missing, unreadable) = ("없는 파일", "경로를 읽을 수 없음");
    let victim_path = victim.to_str().unwrap();
    for (path, reason) in [
        ("", "경로가 비어 있음"),
        (victim_path, "절대 경로는 지우지 않음"),
        ("../sibling", above),
        ("internal/../../sibling", above),
        ("internal/x", folder),
        (".", folder),
        ("out/victim", outside_link),
        ("out/missing.go", outside_link),
        ("out/none/missing.go", outside_link),
        ("gone/missing.go", outside_link),
        ("gone/none/missing.go", outside_link),
        ("chain/missing.go", outside_link),
        ("inner/missing.go", missing),
        ("loop-a/missing.go", in_loop),
        ("loop-b/none/missing.go", in_loop),
        ("self/missing.go", in_loop),
        ("into-loop/missing.go", in_loop),
        ("internal/x/keep.go/missing.go", unreadable),
        ("file/missing.go", unreadable),
        ("loop-a", irregular),
        ("direct", irregular),
        (".git/config", in_git),
        (".GIT/config", in_git),
        ("sub/.git/config", in_git),
        ("gitlink/config", in_git),
        ("worktree/.git", in_git),
        ("internal/x/none.go", missing),
        ("none/none.go", missing),
    ] {
        let got = w.delete(path);
        assert_eq!(got, Err(WorkspaceError::Refused(reason)), "{path}");
    }
    for kept in [
        victim,
        sibling,
        root.join("internal/x/keep.go"),
        root.join(".git/config"),
        root.join("sub/.git/config"),
        root.join("direct"),
    ] {
        assert!(exists(&kept), "지우면 안 되는 {}가 없어짐", kept.display());
    }

    for path in ["folder/x/old.go", "./a/../a/b.txt"] {
        assert_eq!(w.delete(path), Ok(()), "{path}");
    }
    assert!(!exists(root.join("internal/x/old.go")) && !exists(root.join("a/b.txt")));
}

/// 까닭을 고를 때 링크를 따라가는 횟수에 상한이 있다. Go `TestDeleteLongLinkChain`.
#[test]
fn delete_gives_up_on_long_link_chains() {
    let lab = Lab::new(&[(CONFIG_PATH, PASS)]);
    let w = lab.prepare("T-1", false).unwrap();
    // 마지막 링크의 대상은 없다
    for i in 0..MAX_LINK_HOPS + 5 {
        symlink(format!("l{}", i + 1), w.tree.join(format!("l{i}"))).unwrap();
    }
    let too_long = WorkspaceError::Refused("심볼릭 링크가 너무 길게 이어지는 경로");
    assert_eq!(w.delete("l0/missing.go"), Err(too_long));
    let missing = WorkspaceError::Refused("없는 파일");
    assert_eq!(w.delete("l10/missing.go"), Err(missing));
}

/// 폴더를 비울 때 링크만 지우고 링크 너머의 파일과 권한은 그대로 둔다.
#[test]
fn clean_does_not_follow_links() {
    let dir = Dir::new();
    let outside = dir.join("outside");
    write(outside.join("sub/keep.txt"), "keep\n");
    let closed = Permissions::from_mode(0o500);
    fs::set_permissions(outside.join("sub"), closed).unwrap();
    let untouched = || {
        assert_eq!(read(outside.join("sub/keep.txt")), "keep\n");
        let mode = fs::metadata(outside.join("sub")).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o500, "링크 너머의 권한이 바뀜");
    };

    let top = dir.join("top");
    fs::create_dir_all(top.join("deep")).unwrap();
    symlink(&outside, top.join("deep/link")).unwrap();
    symlink(outside.join("sub"), top.join("sub")).unwrap();
    remove_all(&top).unwrap();
    assert!(!exists(&top));
    untouched();

    // 지울 것 자체가 링크이거나 파일이거나 없을 때
    symlink(outside.join("sub"), &top).unwrap();
    remove_all(&top).unwrap();
    assert!(!exists(&top));
    untouched();
    write(&top, "x");
    remove_all(&top).unwrap();
    assert!(!exists(&top));
    remove_all(&top).unwrap();
    fs::set_permissions(outside.join("sub"), Permissions::from_mode(0o700)).unwrap();
}

/// Go `TestRemoveAll_ReadOnlyDirectories`.
#[test]
fn read_only_folders_are_removed() {
    let dir = Dir::new();
    let top = dir.join("top");
    let deep = top.join("home/go/pkg/mod/x@v1");
    write(deep.join("f.go"), "");
    fs::set_permissions(deep.join("f.go"), Permissions::from_mode(0o444)).unwrap();
    for d in [&deep, deep.parent().unwrap()] {
        fs::set_permissions(d, Permissions::from_mode(0o555)).unwrap();
    }
    remove_all(&top).unwrap();
    assert!(!exists(&top));
}

/// `-`로 시작하는 주소와 브랜치는 옵션이 아니라 이름이다.
#[test]
fn git_operands_follow_a_separator() {
    let lab = Lab::new(&[(CONFIG_PATH, PASS)]);
    let remote = lab.dir.join("remote.git");
    git(&remote, &["update-ref", "refs/heads/-dash", "main"]);

    // 준비할 때는 원격을 상대 경로로 둘 수 없어 오류로 가른다. 128은 없는 저장소, 129는 모르는 옵션이다
    let odd = RepoRef {
        url: "-x".into(),
        ..lab.repo.clone()
    };
    let e = Workspace::prepare(&cx(), &HOST, &odd, &lab.root, "t", false);
    let e = refused(e).to_string();
    assert!(e.contains("exit status 128"), "{e}");
    let dashed = RepoRef {
        base: "-dash".into(),
        ..lab.repo.clone()
    };
    let w = Workspace::prepare(&cx(), &HOST, &dashed, &lab.root, "t", false).unwrap();
    assert_eq!(w.base, "-dash");

    // 살펴볼 때는 상대 경로의 원격을 받을 수 있다
    fs::rename(&remote, lab.dir.join("-remote.git")).unwrap();
    for base in [None, Some("-dash")] {
        let to = lab.dir.join(base.unwrap_or("default"));
        let p = Peek::look(&cx(), "-remote.git", base, &to).unwrap();
        assert_eq!(p.branch, base.unwrap_or("main"));
        p.config(&cx()).unwrap();
    }
}

/// 보호 파일의 이름을 바꿔 밖으로 옮겨도 원래 경로가 보인다. 셀 때는 하나로 센다.
#[test]
fn a_renamed_protected_file_is_still_seen() {
    let text = "on: push\njobs: {}\n";
    let lab = Lab::new(&[(CONFIG_PATH, PASS), (".github/workflows/ci.yml", text)]);
    let w = lab.prepare("T-1", false).unwrap();
    fs::rename(
        w.tree.join(".github/workflows/ci.yml"),
        w.tree.join("ci.yml"),
    )
    .unwrap();
    let files = collect(&w).files;
    assert_eq!(files, [".github/workflows/ci.yml", "ci.yml"]);
    assert_eq!(w.protected_changes(&files), [".github/workflows/ci.yml"]);
    assert_eq!(w.counted(&cx()).unwrap(), ["ci.yml"]);
    assert_eq!(w.kept(&cx()).unwrap(), ["ci.yml"]);
}

/// 작업 폴더나 그 홈 폴더 자리에 링크가 놓였으면 따라가지 않고 멈춘다.
#[test]
fn a_folder_swapped_for_a_link_stops_the_run() {
    let config = format!("setup:\n  - touch $HOME/made\n{PASS}");
    let lab = Lab::new(&[(CONFIG_PATH, &config)]);
    let outside = lab.dir.join("outside");
    write(outside.join("keep.txt"), "keep\n");
    let runner = WithHome {
        after: |_: &Path| {},
    };
    let w = Workspace::prepare(&cx(), &runner, &lab.repo, &lab.root, "t", false);
    let mut w = w.unwrap();
    symlink(&outside, home_dir(&w.tree)).unwrap();
    let e = w.run_setup(&cx()).unwrap_err().to_string();
    assert!(e.ends_with("tree.home: 폴더가 아닙니다"), "{e}");
    fs::remove_dir_all(&w.tree).unwrap();
    symlink(&outside, &w.tree).unwrap();
    let e = w.collect(&cx()).unwrap_err().to_string();
    assert!(e.ends_with("tree: 폴더가 아닙니다"), "{e}");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

/// 이름이 UTF-8이 아닌 파일은 경로 규칙과 저널에 정확히 적을 수 없어 올리지 않는다.
#[test]
fn non_utf8_file_name_stops_the_run() {
    let lab = Lab::new(&[(CONFIG_PATH, PASS), ("app.txt", "a\n")]);
    let w = lab.prepare("T-1", false).unwrap();
    // macOS는 이런 이름의 파일을 만들지 못한다. 바뀐 글자가 이름에 든 파일로 같은 길을 지난다
    #[cfg(target_os = "linux")]
    let name = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"a\xff.txt");
    #[cfg(not(target_os = "linux"))]
    let name = "a\u{FFFD}.txt";
    fs::write(w.tree.join(name), "x\n").unwrap();
    let e = w.collect(&cx()).unwrap_err().to_string();
    let want = "이름이 UTF-8이 아닌 파일이 바뀌어 올릴 수 없습니다: a\u{FFFD}.txt";
    assert_eq!(e, want);
    fs::remove_file(w.tree.join(name)).unwrap();
    write(w.tree.join("한글 이름.txt"), "x\n");
    assert_eq!(collect(&w).files, ["한글 이름.txt"]);
}

// --- 위협 모델 ---

fn with_model(path: &str) -> String {
    format!("{PASS}threat_model: {path}\n")
}

/// 위협 모델은 base에서 읽고 그 경로는 보호 경로가 된다. 작업 브랜치가 고쳐 놓았어도 같다.
/// Go `TestPrepare_ThreatModelFromBase`, `TestPrepare_ThreatModelIgnoresWorkBranch`.
#[test]
fn the_threat_model_comes_from_base() {
    let model = "# 위협\n받아들인 위험: 로컬 사용자\n";
    let lab = Lab::new(&[(CONFIG_PATH, &with_model("위협.md")), ("위협.md", model)]);
    lab.push(&branch_for("T-1"), &[("위협.md", "작업 브랜치의 글\n")]);
    let w = lab.prepare("T-1", true).unwrap();
    assert_eq!(w.threat_model, model.trim());
    assert_eq!(read(w.tree.join("위협.md")), "작업 브랜치의 글\n");
    assert_eq!(w.protected.last().unwrap(), "위협.md");
}

/// Go `TestPrepare_ThreatModelRefuses`. 받지 않는 경로 꼴은 공유 사례가 본다.
#[test]
fn a_missing_or_huge_threat_model_is_a_config_error() {
    let (none, big) = (with_model("none.md"), with_model("big.md"));
    let lab = Lab::new(&[(CONFIG_PATH, &none)]);
    let e = refused(lab.prepare("t", false));
    assert!(is_config(&e));
    let want = "대상 레포 설정 오류: .factory.yaml의 threat_model none.md가 origin/main에 일반 파일로 없습니다";
    assert_eq!(e.to_string(), want);

    let text = "a".repeat(THREAT_MODEL_MAX + 1);
    let lab = Lab::new(&[(CONFIG_PATH, &big), ("big.md", &text)]);
    let e = refused(lab.prepare("t", false));
    assert!(is_config(&e));
    let want = "대상 레포 설정 오류: .factory.yaml의 threat_model big.md가 32769바이트입니다 (32768바이트까지)";
    assert_eq!(e.to_string(), want);
    let fits = Lab::new(&[(CONFIG_PATH, &big), ("big.md", &text[1..])]);
    let w = fits.prepare("t", false).unwrap();
    assert_eq!(w.threat_model.len(), THREAT_MODEL_MAX);

    let lab = Lab::new(&[(CONFIG_PATH, PASS)]);
    let w = lab.prepare("t", false).unwrap();
    assert_eq!(w.threat_model, "");
    assert_eq!(w.protected, DEFAULT_PROTECTED);
}

/// git show는 링크의 대상과 폴더의 목록도 내놓는다. 그것을 위협 모델로 넣지 않는다. Go `TestPrepare_ThreatModelNotRegularFile`.
#[test]
fn a_threat_model_is_a_regular_file() {
    for path in ["link.md", "docs", "docs/"] {
        let lab = Lab::new(&[(CONFIG_PATH, &with_model(path)), ("docs/t.md", "x\n")]);
        lab.push_with("main", |other| {
            symlink("docs/t.md", other.join("link.md")).unwrap();
        });
        let e = refused(lab.prepare("t", false));
        assert!(is_config(&e), "{path}: {e}");
    }
}

// --- 대상 레포 설정 ---

fn config_json(c: &RepoConfig) -> Json {
    let check = |k: &Check| {
        json!({
            "name": k.name, "run": k.run, "network": k.network, "done": k.done,
            "scope": k.scope, "every": k.every, "paths": k.paths,
        })
    };
    json!({
        "setup": c.setup, "verify": c.verify, "protected_paths": c.protected_paths,
        "refresh_setup_on": c.refresh_setup_on,
        "checks": c.checks.iter().map(check).collect::<Vec<_>>(),
        "checks_full_every": c.checks_full_every, "required_sections": c.required_sections,
        "verify_baseline": c.verify_baseline, "verify_rerun": c.verify_rerun,
        "max_changed_files": c.max_changed_files, "require_tests_for": c.require_tests_for,
        "threat_model": c.threat_model,
    })
}

/// 읽은 값과 오류 글이 Go와 같다. Go `TestRepoConfig_SharedCases`가 기대값을 쓴다.
/// Go `TestReadConfig_CheckDoneAndScope`, `TestReadConfig_CheckSchedule`, `TestReadConfig_Invalid`,
/// `TestReadConfig_RejectsUnsupportedPathRule`과 위협 모델의 경로 꼴이 모두 이 사례에 있다.
#[test]
fn repo_config_matches_go() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/factory/judge/repo-config.json");
    let cases: Vec<Json> = serde_json::from_str(&read(path)).unwrap();
    assert!(cases.len() >= 60, "사례가 {}개뿐임", cases.len());
    let mut diffs = Vec::new();
    for case in &cases {
        let (name, want) = (&case["name"], case["error"].as_str().unwrap());
        // git이 읽어 준 글은 앞뒤 공백이 없다
        let got = RepoConfig::parse(case["text"].as_str().unwrap().trim());
        let same = match &got {
            Ok(c) => want.is_empty() && config_json(c) == case["config"],
            Err(e) if case["syntax"] == true => {
                let head = "대상 레포 설정 오류: .factory.yaml: yaml: line ";
                want.starts_with(head) && e.to_string().starts_with(head)
            }
            Err(e) => e.to_string() == want,
        };
        if !same {
            diffs.push(format!("{name}\n  Rust {got:?}\n  Go   {case}"));
        }
    }
    assert!(diffs.is_empty(), "{}", diffs.join("\n"));
}

// --- 경로 규칙 ---

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn hits(rule: &str, file: &str) -> bool {
    !inside(&Rules::new([rule]), &[file.to_string()]).is_empty()
}

fn allows(rule: &str, file: &str) -> bool {
    outside(&Rules::new([rule]), &[file.to_string()]).is_empty()
}

/// Go `TestProtectedChanges`, `TestProtectedChanges_CodexConfig`.
#[test]
fn protected_paths_catch_what_go_catches() {
    let config = format!("{PASS}protected_paths: [norms/, raw/MANIFEST, \"*.lock\"]\n");
    let lab = Lab::new(&[(CONFIG_PATH, &config)]);
    let w = lab.prepare("t", false).unwrap();
    let hit = [
        ".github/workflows/ci.yml",
        ".claude", // 폴더 자리에 놓은 심볼릭 링크
        ".codex/config.toml",
        ".codex",
        "docs/AGENTS.md",
        "pkg/.gitattributes",
        "raw/MANIFEST",
        "web/yarn.lock",
    ];
    let miss = [
        "src/main.go",
        "src/.codex.go",
        "sub/raw/MANIFEST",
        "norms.md",
        "tools/cfg/settings.json",
    ];
    let files = owned(&[&hit[..], &miss[..]].concat());
    assert_eq!(w.protected_changes(&files), hit);
}

/// Go `TestOutsidePaths`.
#[test]
fn allowed_paths_leave_the_rest_outside() {
    let rules = Rules::new(["docs/", "raw/MANIFEST", "*.lock"]);
    let files = owned(&[
        "docs",
        "docs/a/b.md",
        "raw/MANIFEST",
        "web/yarn.lock",
        "sub/raw/MANIFEST",
        "docs.md",
        "app/b.txt",
    ]);
    let want = ["sub/raw/MANIFEST", "docs.md", "app/b.txt"];
    assert_eq!(outside(&rules, &files), want);
}

/// Go `TestPathRuleShapes`, `TestCheckPathRule_RejectsUnsupportedShapes`.
#[test]
fn path_rule_shapes() {
    let cases: [(&str, &[&str], &[&str]); 8] = [
        (
            "app",
            &["app", "app/z.go", "app/x/z.go", "src/app/z.go"],
            &["apps/z.go", "z.go"],
        ),
        (
            "app/",
            &["app", "app/z.go", "app/x/z.go"],
            &["src/app/z.go", "apps/z.go"],
        ),
        (
            "app/**",
            &["app", "app/z.go", "app/x/y/z.go"],
            &["src/app/z.go", "apps/z.go"],
        ),
        (
            "app/**/*.go",
            &["app/z.go", "app/x/y/z.go"],
            &["app/z.md", "src/app/z.go"],
        ),
        ("app/*.go", &["app/z.go"], &["app/x/z.go"]),
        (
            "**/MANIFEST",
            &["MANIFEST", "raw/MANIFEST", "a/b/MANIFEST", "raw/MANIFEST/x"],
            &["MANIFEST.md"],
        ),
        ("*.lock", &["yarn.lock", "web/yarn.lock"], &["yarn.lock.md"]),
        ("raw/MANIFEST", &["raw/MANIFEST"], &["sub/raw/MANIFEST"]),
    ];
    for (rule, hit, miss) in cases {
        assert!(check_rule(rule).is_ok(), "{rule}");
        for f in hit {
            assert!(hits(rule, f), "{rule}가 {f}를 놓침");
        }
        for f in miss {
            assert!(!hits(rule, f), "{rule}가 {f}에 맞음");
        }
    }
    for rule in [
        "",
        "/app",
        "app//x",
        "app/[x",
        "app\\",
        "app/**.go",
        "a**/x",
        "./app",
        "app/../x",
    ] {
        assert!(check_rule(rule).is_err(), "{rule:?}를 받음");
    }
}

/// `**`를 받기 전의 규칙 판정이다. 끝의 `/`는 폴더, `/`가 없으면 파일 이름, 나머지는 경로 전체의 glob이다.
fn legacy(rule: &str, file: &str) -> bool {
    if let Some(dir) = rule.strip_suffix('/') {
        return file == dir || file.starts_with(rule);
    }
    let name = file.rsplit('/').next().unwrap();
    let target = if rule.contains('/') { file } else { name };
    let glob = rule.replace('.', "\\.");
    let glob = glob.replace('*', "[^/]*").replace('?', "[^/]");
    Regex::new(&format!("^(?:{glob})$"))
        .unwrap()
        .is_match(target)
}

/// 막는 쪽은 옛 판정보다 좁아지지 않고 허용하는 쪽은 넓어지지 않는다.
/// Go `TestPathRule_WidensLegacy`, `TestOutsidePaths_NoWiderThanLegacy`.
#[test]
fn path_rules_only_got_stricter() {
    let more = [
        "norms/",
        "raw/MANIFEST",
        "*.lock",
        "docs/*",
        "*",
        "a/*/c",
        "?.go",
        "[ab].txt",
        "x/y/",
        "internal/*",
        "internal",
        "internal/",
        "docs/",
    ];
    let files = [
        ".github/workflows/ci.yml",
        ".github",
        ".claude",
        ".claude/settings.json",
        "docs/AGENTS.md",
        "AGENTS.md",
        "AGENTS.md/x",
        "pkg/.gitattributes",
        "raw/MANIFEST",
        "raw/MANIFEST/x",
        "sub/raw/MANIFEST",
        "web/yarn.lock",
        "web/yarn.lock/x",
        "norms",
        "norms/a.md",
        "norms.md",
        "docs",
        "docs/a",
        "docs/a/b",
        "a/b/c",
        "a/b/c/d",
        "b.go",
        "x/b.go",
        "a.txt",
        "x/y",
        "x/y/z",
        ".factory.yaml",
        "sub/.factory.yaml",
        "internal/a.go",
        "internal/a/b.go",
        "internal",
        "x/internal/a.go",
    ];
    let (mut caught, mut passed) = (0, 0);
    for rule in DEFAULT_PROTECTED.iter().copied().chain(more) {
        for f in files {
            if legacy(rule, f) {
                caught += 1;
                assert!(hits(rule, f), "{rule}가 전에는 {f}를 막았음");
            } else {
                passed += 1;
                assert!(!allows(rule, f), "{rule}가 전에는 {f}를 허용하지 않았음");
            }
        }
    }
    assert!(caught > 50 && passed > 50, "{caught} {passed}");
    let files = owned(&["internal/a.go", "internal/a/b.go", "cmd/x.go"]);
    assert_eq!(outside(&Rules::new(["internal/**"]), &files), ["cmd/x.go"]);
}
