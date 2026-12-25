//! 재생. `testdata/factory/replay/`의 사례를 Go와 Rust의 `replay run`으로 같은 경로에서 돌려 남은 것을 견준다.
//!
//! 견주는 방법과 허용 차이의 규칙은 `docs/design/rust-stage4.md`의 「대조」에 있다.
//! Go 바이너리는 `FACTORY_GO_BIN`(같은 커밋의 `go build ./cmd/factory`)으로 받는다. CI에서는 없으면 실패한다.
//! 뒤쪽은 Go `cmd/factory/replay_test.go`의 규칙을 빌드한 `factory`로 본다. 모델과 네트워크는 쓰지 않는다.

#![allow(clippy::unwrap_used)] // 테스트가 부르는 도움 함수에서도 바로 실패시킨다

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::LazyLock;

use factory::core::Cause;
use factory::io::replay as files;
use parity::journal::{built_from, compare, Dump, Side};
use parity::pair::{compare_text, read_allowed, settle, Difference};
use regex::Regex;
use serde::Deserialize;

const RUST: &str = env!("CARGO_BIN_EXE_factory");
const SECRET: &str = "replay-secret-value";
/// 사용자 설정(서명, 훅 등)을 읽지 않고 커밋할 수 있게 한다.
const GIT_ENV: &[(&str, &str)] = &[
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_SYSTEM", "/dev/null"),
    ("GIT_AUTHOR_NAME", "t"),
    ("GIT_AUTHOR_EMAIL", "t@example.com"),
    ("GIT_COMMITTER_NAME", "t"),
    ("GIT_COMMITTER_EMAIL", "t@example.com"),
];

// --- 틀 ---

/// 끝나면 지우는 빈 폴더.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("factory-replay-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        Dir(dir.canonicalize().unwrap())
    }

    fn at(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn testdata(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/factory");
    root.canonicalize().unwrap().join(name)
}

fn read(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn write(path: impl AsRef<Path>, body: &str) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

/// `dir` 아래의 파일마다 상대 경로와 내용이다. 링크는 대상을 적는다. `skip`이 참인 이름은 들어가지 않는다.
fn tree(dir: &Path, skip: &dyn Fn(&str) -> bool) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut left = vec![dir.to_path_buf()];
    while let Some(at) = left.pop() {
        for entry in fs::read_dir(&at).unwrap() {
            let entry = entry.unwrap();
            let (path, kind) = (entry.path(), entry.file_type().unwrap());
            if skip(entry.file_name().to_str().unwrap()) {
                continue;
            }
            let name = path.strip_prefix(dir).unwrap().to_str().unwrap();
            if kind.is_dir() {
                out.insert(format!("{name}/"), Vec::new());
                left.push(path);
            } else if kind.is_symlink() {
                let to = fs::read_link(&path).unwrap();
                out.insert(name.into(), format!("링크 {}", to.display()).into());
            } else {
                out.insert(name.into(), fs::read(&path).unwrap());
            }
        }
    }
    out
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .envs(GIT_ENV.iter().copied())
        .current_dir(dir)
        .output()
        .unwrap();
    let text = |raw: &[u8]| String::from_utf8_lossy(raw).trim().to_string();
    if out.status.success() {
        Ok(text(&out.stdout))
    } else {
        Err(format!("git {args:?}: {}", text(&out.stderr)))
    }
}

/// `factory`를 정해진 환경으로 부른다. PATH 앞에는 `dir/bin`(가짜 docker)이 있다.
fn factory(bin: &OsStr, dir: &Dir, args: &[&str]) -> Output {
    let mut path = OsString::from(dir.0.join("bin"));
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap());
    Command::new(bin)
        .args(args)
        .current_dir(&dir.0)
        .env_clear()
        .envs(GIT_ENV.iter().copied())
        .env("PATH", path)
        .env("HOME", dir.0.join("home"))
        .env("TZ", "UTC")
        .env("GITHUB_TOKEN", SECRET)
        .env("REPLAY_SECRET", "docker-secret-value")
        .output()
        .unwrap()
}

fn text(raw: &[u8]) -> String {
    String::from_utf8(raw.to_vec()).unwrap()
}

fn said(out: &Output) -> String {
    format!(
        "{}\n{}\n{}",
        out.status,
        text(&out.stdout),
        text(&out.stderr)
    )
}

// --- 사례 목록 ---

/// `cases.json`의 한 줄. Go가 낸 결과가 이것과 달라도 실패해서, 사례가 뜻한 자리에 닿는지 지킨다.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Listed {
    group: String,
    case: String,
    outcome: String,
    cause: String,
    holdout: String,
}

fn listed() -> Vec<Listed> {
    serde_json::from_str(&read(testdata("replay/cases.json"))).unwrap()
}

/// 재생으로 만들지 못하는 원인과 그것을 대신 보는 테스트다.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exempt {
    cause: String,
    why: String,
    test: String,
}

#[test]
fn every_cause_has_a_case() {
    let listed = listed();
    let exempt: Vec<Exempt> = serde_json::from_str(&read(testdata("replay/exempt.json"))).unwrap();
    let tests = read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pipeline.rs"));
    for e in &exempt {
        assert!(!e.why.is_empty(), "{}: 이유가 없음", e.cause);
        let test = format!("#[test]\nfn {}(", e.test);
        assert!(tests.contains(&test), "{}: 없는 테스트 {}", e.cause, e.test);
    }
    for cause in Cause::ALL {
        let cause = cause.as_str();
        let seen = listed.iter().any(|c| c.cause == cause);
        let excused = exempt.iter().any(|e| e.cause == cause);
        assert!(seen || excused, "{cause}: 사례도 이유도 없음");
        assert!(!(seen && excused), "{cause}: 사례가 있는데 이유가 남음");
    }
    // 목록과 폴더가 같아야 위에서 센 것이 정말 돈다
    let mut folders = BTreeSet::new();
    for group in fs::read_dir(testdata("replay/groups")).unwrap() {
        let group = group.unwrap();
        for case in fs::read_dir(group.path().join("cases")).unwrap() {
            let name = |n: OsString| n.into_string().unwrap();
            folders.insert((name(group.file_name()), name(case.unwrap().file_name())));
        }
    }
    let names: BTreeSet<_> = listed
        .iter()
        .map(|c| (c.group.clone(), c.case.clone()))
        .collect();
    assert_eq!(names, folders);
    assert_eq!(names.len(), listed.len());
}

// --- 재생 대조 ---

/// 돌릴 것 하나다. 한 묶음을 다른 인자로 또 돌리기도 한다.
struct Round {
    label: &'static str,
    group: &'static str,
    more: &'static [&'static str],
}

const ROUNDS: &[Round] = &[
    round("plain", "plain", &[]),
    round("review", "review", &[]),
    round("observe", "observe", &[]),
    round("docker", "docker", &[]),
    round("syntax", "syntax", &[]),
    round(
        "control",
        "plain",
        &["-control", "-only", "파일을 더함,다시 시켜 통과"],
    ),
    round("split", "split", &[]),
    round("split", "split", &["-split", "test"]),
];

const fn round(label: &'static str, group: &'static str, more: &'static [&'static str]) -> Round {
    Round { label, group, more }
}

/// `setup.sh`가 만든 폴더다.
fn lay_out() -> Dir {
    let dir = Dir::new();
    let out = Command::new("sh")
        .arg(testdata("replay/setup.sh"))
        .arg(&dir.0)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", said(&out));
    dir
}

fn replay(bin: &OsStr, dir: &Dir, r: &Round) -> Output {
    let group = dir.0.join("groups").join(r.group);
    let (config, cases) = (group.join("factory.yaml"), group.join("cases"));
    let (out, work) = (dir.at("results.csv"), dir.at("work"));
    let mut args = vec!["-c", config.to_str().unwrap(), "replay", "run"];
    args.extend(["-cases", cases.to_str().unwrap(), "-label", r.label]);
    args.extend(["-n", "1", "-out", &out, "-work", &work]);
    args.extend(r.more);
    factory(bin, dir, &args)
}

/// 한 구현이 남긴 것이다.
struct Ran {
    side: Side,
    outputs: Vec<Output>,
    /// `work`, `state`, `results.csv`를 옮겨 둔 곳
    kept: PathBuf,
}

fn run_all(bin: &OsStr, dir: &Dir, side: Side) -> Ran {
    let outputs = ROUNDS.iter().map(|r| replay(bin, dir, r)).collect();
    let kept = dir.0.join(format!("{side:?}"));
    fs::create_dir(&kept).unwrap();
    for name in ["work", "state", "results.csv"] {
        fs::rename(dir.0.join(name), kept.join(name)).unwrap();
    }
    fs::create_dir(dir.0.join("state")).unwrap();
    Ran {
        side,
        outputs,
        kept,
    }
}

/// 돌릴 때마다 다른 시각과 컨테이너 이름을 정해진 글로 바꾼다.
fn settled(raw: &[u8]) -> String {
    static WHEN: LazyLock<Regex> = LazyLock::new(|| {
        let time = r"[0-9]{4}-[0-9]{2}-[0-9]{2}[T ][0-9]{2}:[0-9]{2}(:[0-9]{2}(\.[0-9]+)?)?";
        Regex::new(&format!(r"{time}(Z|[+-][0-9]{{2}}:[0-9]{{2}})?")).unwrap()
    });
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(factory|factory-net|factory-proxy)-[0-9a-zA-Z]{26,}").unwrap()
    });
    let text = String::from_utf8_lossy(raw);
    let text = WHEN.replace_all(&text, "<시각>");
    NAME.replace_all(&text, "$1-<이름>").into_owned()
}

/// 칸 하나를 끝낼 때의 줄에서 맨 뒤의 걸린 초를 바꾼다.
fn without_seconds(printed: &str) -> String {
    static CELL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)(: [01] .* [0-9]+ [0-9]+) [0-9]+$").unwrap());
    CELL.replace_all(printed, "$1 <초>").into_owned()
}

/// 원격의 브랜치마다 커밋을 끝에서부터 트리 해시, 작성자, 글로 적은 것이다.
fn branches(origin: &Path) -> String {
    let names = git(origin, &["for-each-ref", "--format=%(refname)"]).unwrap();
    let format = "--format=%T%n%an <%ae> %cn <%ce>%n%B";
    let log = |name: &str| git(origin, &["log", format, name]).unwrap();
    names
        .lines()
        .map(|n| format!("{n}\n{}\n", log(n)))
        .collect()
}

/// 사례 하나가 남긴 것이다.
struct Left {
    /// 관문에서 걸러진 일감도 저널은 있다
    journal: Dump,
    files: BTreeMap<String, String>,
}

fn left(ran: &Ran, label: &str, case: &str) -> Left {
    let dir = ran.kept.join("work").join(label).join(case).join("1");
    let origin = dir.join("origin.git");
    let commit = |sha: &str| git(&origin, &["show", "-s", "--format=%T%n%P%n%B", sha]);
    let journal = Dump::read(&dir.join(".factory/journal.db"), ran.side, commit);
    let journal = journal.unwrap_or_else(|e| panic!("{:?} {label} {case}: {e}", ran.side));
    // git의 폴더와 저널은 위에서 따로 읽는다
    let skip =
        |name: &str| [".git", "origin.git"].contains(&name) || name.starts_with("journal.db");
    let files = tree(&dir, &skip).into_iter();
    let mut files: BTreeMap<String, String> =
        files.map(|(name, raw)| (name, settled(&raw))).collect();
    files.insert("origin.git".into(), branches(&origin));
    Left { journal, files }
}

/// 결과 CSV의 줄마다 열 이름과 값이다. 이 파일의 값에는 쉼표가 없다.
fn results(ran: &Ran) -> Vec<BTreeMap<String, String>> {
    let raw = read(ran.kept.join("results.csv"));
    let mut lines = raw.lines().map(|l| l.split(',').map(String::from));
    let header: Vec<String> = lines.next().unwrap().collect();
    let rows = lines.map(|l| header.iter().cloned().zip(l).collect());
    rows.collect()
}

fn compare_rows(
    case: &str,
    go: &BTreeMap<String, String>,
    rust: &BTreeMap<String, String>,
    guarded: bool,
) -> Vec<Difference> {
    assert!(go.keys().eq(rust.keys()));
    let mut found = Vec::new();
    for (column, a) in go {
        let b = &rust[column];
        let same = match column.as_str() {
            "seconds" => a.parse::<u64>().is_ok() && b.parse::<u64>().is_ok(),
            "factory_version" => {
                let commit = built_from(Side::Go, a);
                commit.is_some() && commit == built_from(Side::Rust, b)
            }
            _ => a == b,
        };
        if !same {
            let fixed = ["success", "outcome", "cause", "holdout"].contains(&column.as_str());
            found.push(Difference {
                case: case.into(),
                place: format!("results.csv {column}"),
                go: a.clone(),
                rust: b.clone(),
                fixed: fixed || guarded,
            });
        }
    }
    found
}

/// 재생이 쓰지 않는 것(운영 상태, 문맥 폴더, 사례, 대상 레포)의 내용이다.
fn inputs(dir: &Dir) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    for name in ["production", "groups", "target", "home"] {
        let files = tree(&dir.0.join(name), &|_| false).into_iter();
        out.extend(files.map(|(path, raw)| (format!("{name}/{path}"), raw)));
    }
    out
}

/// 이미 한 구현이 잰 결과를 다른 구현이 이어받으면 모든 칸을 건너뛰어야 한다.
fn takes_over(bin: &OsStr, dir: &Dir, before: &Ran) {
    let csv = read(before.kept.join("results.csv"));
    write(dir.0.join("results.csv"), &csv);
    for r in ROUNDS {
        let out = replay(bin, dir, r);
        let printed = text(&out.stdout);
        let skipped = printed.lines().all(|line| line.ends_with("건너뜀"));
        let who = format!(
            "{:?}의 결과를 이어받음: {} {:?}",
            before.side, r.label, r.more
        );
        assert!(out.status.success() && skipped, "{who}\n{}", said(&out));
        assert!(!printed.is_empty(), "{who}: 견준 칸이 없음");
    }
    assert_eq!(read(dir.0.join("results.csv")), csv);
    fs::remove_file(dir.0.join("results.csv")).unwrap();
}

#[test]
fn replay_records_match_go() {
    let Some(go_bin) = std::env::var_os("FACTORY_GO_BIN") else {
        let ci = std::env::var_os("CI").is_some();
        assert!(!ci, "CI에서는 FACTORY_GO_BIN이 있어야 함");
        eprintln!("FACTORY_GO_BIN이 없어 Go와 재생을 견주지 않습니다");
        return;
    };
    let dir = lay_out();
    let before = inputs(&dir);
    let go = run_all(&go_bin, &dir, Side::Go);
    let rust = run_all(OsStr::new(RUST), &dir, Side::Rust);
    assert!(inputs(&dir) == before, "재생이 자기 폴더 밖을 바꿈");

    let mut found = Vec::new();
    // 화면과 진행 로그, 종료 코드
    for ((r, a), b) in ROUNDS.iter().zip(&go.outputs).zip(&rust.outputs) {
        let label = r.label;
        assert!(a.status.success(), "Go {label}: {}", said(a));
        for (place, a, b) in [
            ("stdout", &a.stdout, &b.stdout),
            ("stderr", &a.stderr, &b.stderr),
        ] {
            let [a, b] = [a, b].map(|raw| without_seconds(&settled(raw)));
            found.extend(compare_text(label, place, &a, &b, false));
        }
        assert_eq!(a.status, b.status, "{label}\nRust {}", said(b));
    }
    let docker = |ran: &Ran| settled(&fs::read(ran.kept.join("state/docker.log")).unwrap());
    let (a, b) = (docker(&go), docker(&rust));
    assert!(a.contains("--network") && a.contains("<이름>"), "{a}");
    found.extend(compare_text("docker", "docker.log", &a, &b, false));

    let (a, b) = (results(&go), results(&rust));
    assert_eq!(a.len(), b.len(), "결과의 줄 수");
    let mut compared = Vec::new();
    let mut unseen: BTreeSet<_> = listed().into_iter().map(|c| (c.group, c.case)).collect();
    for (x, y) in a.iter().zip(&b) {
        let (label, name) = (x["label"].as_str(), x["case"].as_str());
        let id = format!("{label} {name}");
        let hidden = x["split"] == "test";
        if hidden {
            // 끝난 test 사례의 작업 폴더는 남지 않아 결과 줄만 견준다
            assert!(name.starts_with("t-"), "{id}");
            for ran in [&go, &rust] {
                let gone = !ran.kept.join("work").join(label).join(name).exists();
                assert!(gone, "{:?}: {id}의 작업 폴더가 남음", ran.side);
            }
        }
        // 사례가 뜻한 결과에 닿았는지
        let group = ROUNDS.iter().find(|r| r.label == label).unwrap().group;
        let want = listed().into_iter().find(|c| {
            c.group == group
                && if hidden {
                    c.case.starts_with("감춘")
                } else {
                    c.case == name
                }
        });
        let want = want.unwrap_or_else(|| panic!("{id}: 목록에 없음"));
        unseen.remove(&(want.group, want.case));
        if label != "control" {
            let got = (&x["outcome"], &x["cause"], &x["holdout"]);
            assert_eq!(got, (&want.outcome, &want.cause, &want.holdout), "Go {id}");
        }
        if hidden {
            found.extend(compare_rows(&id, x, y, false));
            compared.push((id, 0, 0));
            continue;
        }
        let (a, b) = (left(&go, label, name), left(&rust, label, name));
        let guarded = a.journal.guarded() || b.journal.guarded();
        found.extend(compare_rows(&id, x, y, guarded));
        found.extend(compare(&id, &a.journal, &b.journal));
        let names: BTreeSet<&String> = a.files.keys().chain(b.files.keys()).collect();
        for file in names {
            let body = |left: &Left| left.files.get(file).cloned().unwrap_or("<없음>".into());
            found.extend(compare_text(&id, file, &body(&a), &body(&b), guarded));
        }
        let rows = a.journal.rows();
        // 관문에서 걸러진 일감만 실행을 열지 않는다
        assert_eq!(rows == 0, x["outcome"] == "skipped", "{id}: 저널 {rows}줄");
        compared.push((id, rows, a.files.len()));
    }
    assert!(unseen.is_empty(), "돌지 않은 사례: {unseen:?}");

    let mut allowed = read_allowed(&read(testdata("expected-diff.json"))).unwrap();
    // 명령 대조의 허용 차이는 scenarios가 쓴다
    allowed.retain(|a| !a.case.starts_with("명령 ") && a.case != "GitHub");
    let settled = settle(&found, &allowed);
    for (id, rows, files) in &compared {
        let used = settled.used_by(id);
        let differs = found.iter().filter(|d| d.case == *id).count();
        let how = match (differs, used.as_slice()) {
            (0, _) => "같음".into(),
            (n, used) if used.len() == n => format!("허용 차이 {used:?}"),
            (n, used) => format!("다름 {n}곳, 허용 차이 {used:?}"),
        };
        println!("{id}: {how} (저널 {rows}줄, 파일 {files}개)");
    }
    let total: usize = compared.iter().map(|(_, rows, _)| rows).sum();
    println!("사례 {}개, 견준 저널 {total}줄", compared.len());
    assert!(total > 0);
    let n = settled.problems.len();
    assert_eq!(n, 0, "{n}곳\n{}", settled.problems.join("\n"));

    takes_over(OsStr::new(RUST), &dir, &go);
    takes_over(&go_bin, &dir, &rust);
}

// --- 재생의 규칙 ---

/// 대상 레포 하나, 사례 폴더, 가짜 에이전트를 둔 재생 환경이다.
/// 에이전트는 부를 때마다 `calls`에 한 줄을 적고 지시를 `prompt`에 남긴 뒤 스크립트를 돈다.
struct Fixture {
    dir: Dir,
    sha: String,
    /// `case.yaml`에 적을 대상 레포
    repo: String,
    cases: PathBuf,
}

const DONE: &str = "echo ok > done.txt";
const BODY: &str = "## 완료 조건\n\n- done.txt가 있다\n";

impl Fixture {
    fn new(script: &str, extra: &str) -> Fixture {
        let dir = Dir::new();
        let target = dir.0.join("target");
        write(
            target.join(".factory.yaml"),
            "verify:\n  - test -f done.txt\n",
        );
        git(&target, &["init", "-q", "-b", "main"]).unwrap();
        git(&target, &["add", "."]).unwrap();
        git(&target, &["commit", "-qm", "init"]).unwrap();
        let sha = git(&target, &["rev-parse", "HEAD"]).unwrap();
        // base_sha 뒤의 커밋은 재생에 보이지 않는다
        write(target.join("later.txt"), "base_sha 뒤에 생긴 파일\n");
        git(&target, &["add", "."]).unwrap();
        git(&target, &["commit", "-qm", "later"]).unwrap();

        let agent = dir.0.join("agent.sh");
        let at = dir.0.display();
        write(
            &agent,
            &format!("#!/bin/sh\n[ \"$1\" = --version ] && {{ echo fake; exit 0; }}\ncat > {at}/prompt\necho x >> {at}/calls\n{script}\n"),
        );
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();
        write(
            dir.0.join("factory.yaml"),
            &format!("sandbox: {{kind: host}}\nagent:\n  command: [\"{at}/agent.sh\"]\n{extra}"),
        );
        Fixture {
            sha,
            repo: target.to_str().unwrap().into(),
            cases: dir.0.join("cases"),
            dir,
        }
    }

    fn case(&self, name: &str, extra: &str, body: &str) {
        let (repo, sha) = (&self.repo, &self.sha);
        let case = self.cases.join(name);
        write(
            case.join("case.yaml"),
            &format!("repo: {repo}\nbase_sha: {sha}\n{extra}"),
        );
        if !body.is_empty() {
            let task = format!("---\ntitle: 일감\nstatus: done\n---\n{body}");
            write(case.join("task.md"), &task);
        }
    }

    fn run_as(&self, label: &str, more: &[&str]) -> Output {
        let config = self.dir.at("factory.yaml");
        let (out, work) = (self.dir.at("results.csv"), self.dir.at("work"));
        let mut args = vec!["-c", &config, "replay", "run", "-label", label];
        args.extend(["-cases", self.cases.to_str().unwrap()]);
        args.extend(["-out", &out, "-work", &work]);
        args.extend(more);
        factory(OsStr::new(RUST), &self.dir, &args)
    }

    /// 0으로 끝나야 하는 재생의 화면이다.
    fn run(&self, more: &[&str]) -> String {
        let out = self.run_as("base", more);
        assert!(out.status.success(), "{}", said(&out));
        text(&out.stdout)
    }

    /// 1로 끝나야 하는 재생의 표준 오류다.
    fn refused(&self, more: &[&str]) -> String {
        let out = self.run_as("base", more);
        assert_eq!(out.status.code(), Some(1), "{}", said(&out));
        text(&out.stderr)
    }

    fn results(&self) -> String {
        fs::read_to_string(self.dir.0.join("results.csv")).unwrap_or_default()
    }

    fn calls(&self) -> usize {
        let calls = fs::read_to_string(self.dir.0.join("calls")).unwrap_or_default();
        calls.lines().count()
    }
}

/// 견줄 설정의 상태 폴더, 일감 폴더, 문맥 폴더의 실행 기록, 알림이 재생 전과 바이트까지 같다.
#[test]
fn replay_leaves_the_production_state_alone() {
    // 운영 상태 폴더를 적지 않아 설정 파일 옆의 .factory인 때와 절대 경로로 적은 때
    for (state, extra) in [(".factory", ""), ("state", "work_dir: STATE\n")] {
        let more = "memory: {dir: MEMORY}\ntracker: {kind: localmd, dir: tasks}\npublisher: {kind: local, dir: changes}\nnotifier: {kind: log, path: notify.log}\nheartbeat: {url_env: NOPE}\nlimits: {max_runs_per_day: 1, max_in_review: 1}\n";
        let f = Fixture::new(DONE, more);
        let extra = extra.replace("STATE", &f.dir.at(state));
        let config = f.dir.0.join("factory.yaml");
        // 문맥 폴더가 절대 경로여야, 바꾸지 않은 설정이 운영의 실행 기록에 닿는다
        let filled = read(&config).replace("MEMORY", &f.dir.at("memory"));
        write(&config, &(filled + &extra));
        f.case("a", "holdout: [test ! -f later.txt]\n", BODY);
        for name in ["journal.db", "journal.db-wal", "state.json", "lock"] {
            write(f.dir.0.join(state).join(name), "운영의 것");
        }
        write(f.dir.0.join("memory/일감.md"), "규범");
        write(f.dir.0.join("memory/runs/R-1.md"), "운영의 실행 기록\n");
        write(f.dir.0.join("tasks/R-1.md"), "운영의 일감");
        write(f.dir.0.join("changes/R-1.md"), "운영의 검토 요청");
        write(f.dir.0.join("notify.log"), "운영의 알림\n");
        let ours = |name: &str| ["work", "results.csv", "calls", "prompt"].contains(&name);
        let before = tree(&f.dir.0, &ours);
        f.run(&["-n", "2"]);
        assert!(tree(&f.dir.0, &ours) == before, "{state}: 운영의 것이 바뀜");
        assert_eq!(
            f.results().matches("published,,pass,1,").count(),
            2,
            "{}",
            f.results()
        );
        assert!(f.dir.0.join("work/base/a/1/.factory/journal.db").exists());
        // 실행 기록은 복사한 문맥 폴더 아래에 남는다
        let runs = fs::read_dir(f.dir.0.join("work/base/a/1/memory/runs")).unwrap();
        assert_eq!(runs.count(), 1);
    }
}

/// 에이전트가 올린 커밋에 폴더 밖을 가리키는 링크가 있어도 holdout 파일은 그 폴더 밖에 쓰이지 않는다.
#[test]
fn holdout_overlay_stays_inside() {
    let dir = Dir::new();
    let at = |name: &str| dir.0.join(name);
    fs::create_dir(at("tree")).unwrap();
    write(at("outside/victim.txt"), "원래 글");
    write(at("one/file.txt"), "새 글");
    write(at("one/sub/a_test.go"), "숨긴 테스트");
    write(at("one/dir/x"), "x");

    // 파일 자리의 링크는 지우고 새 파일을 만든다. 밖의 파일은 그대로다
    symlink(at("outside/victim.txt"), at("tree/file.txt")).unwrap();
    // 안을 가리키는 폴더 링크는 따라가도 밖이 아니다
    fs::create_dir(at("tree/real")).unwrap();
    symlink("real", at("tree/dir")).unwrap();
    files::overlay(&at("tree"), &at("one")).unwrap();
    assert_eq!(read(at("outside/victim.txt")), "원래 글");
    assert_eq!(read(at("tree/file.txt")), "새 글");
    let info = fs::symlink_metadata(at("tree/file.txt")).unwrap();
    assert!(info.is_file());
    assert_eq!(read(at("tree/sub/a_test.go")), "숨긴 테스트");
    assert_eq!(read(at("tree/real/x")), "x");

    // 폴더 자리에 밖을 가리키는 링크: 절대 경로든 ..이든 그 아래에 쓰지 않고 오류다
    for (n, to) in [at("outside"), "../outside".into()].iter().enumerate() {
        let (link, from) = (format!("link{n}"), format!("two{n}"));
        symlink(to, at("tree").join(&link)).unwrap();
        write(at(&from).join(&link).join("planted.txt"), "심은 글");
        let why = files::overlay(&at("tree"), &at(&from)).unwrap_err();
        assert!(why.to_string().contains(&link), "{why}");
    }
    let outside = tree(&at("outside"), &|_| false);
    assert_eq!(outside.keys().collect::<Vec<_>>(), ["victim.txt"]);
}

/// 올린 커밋이 링크로 바뀌어 있을 때의 명령 전체다. 얹지 못한 것은 실패가 아니라 오류라 줄을 쓰지 않는다.
#[test]
fn planted_link_stops_the_holdout() {
    let f = Fixture::new(
        &format!("{DONE}; ln -s \"$(dirname \"$0\")/outside\" sub"),
        "",
    );
    fs::create_dir(f.dir.0.join("outside")).unwrap();
    f.case("a", "holdout: [\"true\"]\n", BODY);
    write(f.cases.join("a/holdout/sub/planted.txt"), "심은 글");
    let why = f.refused(&["-n", "1"]);
    assert!(why.contains("holdout 파일을 얹지 못했습니다"), "{why}");
    assert!(tree(&f.dir.0.join("outside"), &|_| false).is_empty());
    assert_eq!(f.results().lines().count(), 1);
}

#[test]
fn usage_limit_leaves_the_cell_open() {
    let script =
        format!("[ -f \"$(dirname \"$0\")/open\" ] || {{ echo LIMITHIT; exit 1; }}\n{DONE}");
    let f = Fixture::new(&script, "  limit_patterns: [LIMITHIT]\n");
    f.case("a", "", BODY);
    let why = f.refused(&["-n", "1"]);
    assert!(why.contains("a 1회: 사용량 한도 등으로"), "{why}");
    assert_eq!(f.results().lines().count(), 1, "끝나지 않은 칸을 적음");
    write(f.dir.0.join("open"), "");
    f.run(&["-n", "1"]);
    assert!(f.results().contains("base,a,1,1,published,"));
}

#[test]
fn finished_cells_are_not_run_again() {
    let f = Fixture::new(DONE, "");
    f.case("a", "", BODY);
    f.case("b", "", &format!("{BODY}- 둘째\n"));
    f.run(&["-n", "1"]);
    let out = f.run(&["-n", "2"]);
    assert_eq!(f.calls(), 4);
    assert!(out.contains("base a 1/2: 건너뜀"), "{out}");
    // -only는 고른 사례만 채운다
    let out = f.run(&["-n", "3", "-only", "b"]);
    assert!(f.calls() == 5 && !out.contains("base a"), "{out}");
    let why = f.refused(&["-only", "c"]);
    assert!(why.contains("묶음에 없는 사례"), "{why}");
    // 같은 설정을 다른 이름표로 부르면 모든 칸이 건너뛰어지므로 오류다
    let before = f.results();
    let out = f.run_as("other", &[]);
    assert!(text(&out.stderr).contains("\"base\""), "{}", said(&out));
    assert_eq!((out.status.code(), f.calls()), (Some(1), 5));
    assert_eq!(f.results(), before);
    // 설정이 바뀌면 같은 이름표로 새 칸을 잰다
    let config = f.dir.0.join("factory.yaml");
    write(&config, &(read(&config) + "limits: {max_attempts: 2}\n"));
    f.run(&["-n", "1", "-only", "a"]);
    assert_eq!(f.calls(), 6);
    assert!(f.results().contains(",published,dev,2,"));
}

#[test]
fn an_old_results_file_is_not_appended_to() {
    let f = Fixture::new(DONE, "");
    f.case("a", "", BODY);
    let old = "label,case,repeat,success,outcome,cause,holdout,attempts,cost_micros,seconds\n";
    write(f.dir.0.join("results.csv"), old);
    let why = f.refused(&[]);
    assert!(why.contains("새 파일"), "{why}");
    assert_eq!((f.results().as_str(), f.calls()), (old, 0));
}

#[test]
fn control_uses_the_short_prompt() {
    let f = Fixture::new(DONE, "memory: {dir: memory}\n");
    write(f.dir.0.join("memory/일감.md"), "기억한 규범");
    f.case("a", "", BODY);
    let prompt = || read(f.dir.0.join("prompt"));
    f.run(&["-n", "1"]);
    let now = prompt();
    assert!(
        now.contains("# 규칙") && now.contains("기억한 규범"),
        "{now}"
    );
    let out = f.run_as("ctl", &["-control", "-n", "1"]);
    assert!(out.status.success(), "{}", said(&out));
    let control = prompt();
    assert_eq!(f.calls(), 2);
    assert!(
        !control.contains("# 규칙") && !control.contains("기억한 규범"),
        "{control}"
    );
}

/// 초안은 돌리지 않고, dev를 잴 때는 test 사례의 일감 글을 열지 않는다.
#[test]
fn dev_runs_skip_drafts_and_never_open_test_cases() {
    let f = Fixture::new(DONE, "");
    f.case("a", "", BODY);
    f.case("draft", "draft: true\n", "");
    f.case("hidden", "split: test\n", ""); // task.md가 없다
    let out = f.run(&["-n", "1"]);
    assert!(out.starts_with("초안 건너뜀\tdraft\n"), "{out}");
    assert!(!(out + &f.results()).contains("hidden"));
    assert_eq!(f.calls(), 1);
}

#[test]
fn test_split_needs_finished_dev() {
    let f = Fixture::new(DONE, "");
    f.case("a", "", BODY);
    f.case("b", "split: test\n", &format!("{BODY}- 둘째\n"));
    let test = |n| ["-split", "test", "-n", n];
    let why = f.refused(&test("2"));
    assert!(why.contains("칸 2개"), "{why}");
    f.run(&["-n", "1"]);
    let why = f.refused(&test("2"));
    assert!(why.contains("칸 1개"), "{why}");
    // dev 칸이 다 차고 test 칸이 남은 상태라 -only를 거절하지 않으면 사례가 돈다
    let why = f.refused(&["-split", "test", "-n", "1", "-only", "b"]);
    assert!(why.contains("-only는 -split test"), "{why}");
    assert_eq!(f.calls(), 1);
    f.run(&test("1"));
    assert_eq!(f.calls(), 2);
}

#[test]
fn test_split_hides_its_cases() {
    let f = Fixture::new(DONE, "");
    f.case("a", "", BODY);
    let hidden = "split: test\nholdout: [test -f done.txt]\n";
    f.case("secretname", hidden, &format!("{BODY}- 숨긴 본문\n"));
    f.run(&["-n", "1"]);
    let traces = || -> Vec<String> {
        let work = fs::read_dir(f.dir.0.join("work/base")).unwrap();
        work.map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    let test = ["-split", "test", "-n", "1"];
    let out = f.run_as("base", &test);
    let (printed, logged) = (text(&out.stdout), text(&out.stderr));
    assert_eq!((printed.as_str(), logged.as_str()), ("test 1/1 끝남\n", ""));
    let got = f.results();
    assert!(!got.contains("secretname"), "{got}");
    assert!(got.contains("base,t-") && got.contains(",published,test,3,"));
    assert_eq!(traces(), ["a"]);
    assert_eq!(f.run(&test), "test 1/1 건너뜀\n");
    // 실패해도 이름과 원문 오류가 없고 폴더가 남지 않는다
    let case = f.cases.join("secretname");
    let gone = format!(
        "repo: {}\nbase_sha: {}\nsplit: test\n",
        f.repo,
        "0".repeat(40)
    );
    write(case.join("case.yaml"), &gone);
    let failed = "오류: test 사례를 끝내지 못했습니다. dev로 옮겨 확인합니다\n";
    assert_eq!(f.refused(&test), failed);
    assert_eq!(traces(), ["a"]);
    // task.md를 읽지 못한 것도 같다
    fs::remove_file(case.join("task.md")).unwrap();
    assert_eq!(f.refused(&test), failed);
}

#[test]
fn test_cases_inside_a_readable_place_are_refused() {
    for place in ["memory", "repo", "file-repo", "link"] {
        let mut f = Fixture::new(DONE, "");
        let target = PathBuf::from(&f.repo);
        match place {
            "memory" => {
                let config = f.dir.0.join("factory.yaml");
                write(&config, &(read(&config) + "memory: {dir: memory}\n"));
                f.cases = f.dir.0.join("memory/cases");
            }
            "repo" => f.cases = target.join("cases"),
            "file-repo" => {
                f.cases = target.join("cases");
                f.repo = format!("file://{}", f.repo);
            }
            _ => {
                write(target.join("cases/keep"), "");
                f.cases = f.dir.0.join("linked");
                symlink(target.join("cases"), &f.cases).unwrap();
            }
        }
        f.case("b", "split: test\n", BODY);
        let why = f.refused(&["-split", "test", "-n", "1"]);
        assert!(why.contains("에이전트가 읽는"), "{place}: {why}");
        assert_eq!((f.calls(), f.results().as_str()), (0, ""), "{place}");
    }
}

/// holdout 명령을 실행조차 하지 못한 것은 실패가 아니라 오류다.
#[test]
fn a_holdout_that_cannot_start_is_an_error() {
    let f = Fixture::new(DONE, "");
    let config = f.dir.0.join("factory.yaml");
    let boxed = "sandbox: {kind: docker, image: x, agent_network: true}";
    write(
        &config,
        &read(&config).replace("sandbox: {kind: host}", boxed),
    );
    // holdout 폴더에서만 docker가 스스로 실패한다
    let fake = read(testdata("replay/docker.sh")).replace(
        "cd \"$work\" ||",
        "case \"$work\" in */holdout) echo 이미지가 없습니다; exit 125 ;; esac\ncd \"$work\" ||",
    );
    let docker = f.dir.0.join("bin/docker");
    write(&docker, &fake);
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir(f.dir.0.join("state")).unwrap();
    f.case("a", "holdout: [make check]\n", BODY);
    let why = f.refused(&["-n", "1"]);
    assert!(
        why.contains("holdout 명령을 실행하지 못했습니다: make check"),
        "{why}"
    );
    assert_eq!(f.results().lines().count(), 1);
}

#[test]
fn options_are_checked_before_anything_runs() {
    let f = Fixture::new(DONE, "");
    f.case("a", "", BODY);
    for (label, more, want) in [
        ("", &[][..], "-label은"),
        ("a/b", &[], "-label은"),
        (".x", &[], "-label은"),
        ("x", &["-n", "0"], "-n은 1 이상"),
        ("x", &["-n", "x"], "쓰는 법"),
        ("x", &["-split", "all"], "-split은 dev나 test"),
        ("x", &["더"], "쓰는 법"),
        ("x", &["-journal", "j.db"], "쓰는 법"),
    ] {
        let out = f.run_as(label, more);
        let why = text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{label} {more:?}");
        assert!(why.contains(want), "{label} {more:?}: {why}");
    }
    for (args, want) in [
        (&["replay"][..], "run, compare, extract"),
        (&["replay", "extra"], "\"extra\"를 모릅니다"),
        (&["-C", "x", "replay", "compare"], "-C"),
    ] {
        let out = factory(OsStr::new(RUST), &f.dir, args);
        let why = text(&out.stderr);
        assert!(
            !out.status.success() && why.contains(want),
            "{args:?}: {why}"
        );
    }
    assert_eq!((f.calls(), f.results().as_str()), (0, ""));
}

// --- 에이전트가 읽는 곳 ---

/// `links`(이름, 대상)를 두고 `dir`가 `place` 안인지 본다. `dir`와 `place`는 대개 아직 없다.
fn inside(links: &[(&str, &str)], dir: &str, place: &str) -> Result<bool, String> {
    let root = Dir::new();
    fs::create_dir_all(root.0.join("a/b")).unwrap();
    write(root.0.join("file"), "");
    for (link, to) in links {
        let to = to.replace("ROOT", root.0.to_str().unwrap());
        symlink(to, root.0.join(link)).unwrap();
    }
    let place = [root.at(place)];
    let found = files::inside(&root.0.join(dir), &place).map_err(|e| e.to_string())?;
    assert!(found.is_none_or(|p| p == place[0]));
    Ok(found.is_some())
}

#[test]
fn a_missing_place_ignores_case() {
    for (what, dir, place, want) in [
        ("같은 글자", "memory/drafts", "memory", true),
        ("대소문자만 다름", "Memory/drafts", "memory", true),
        ("폴더 자신", "MEMORY", "memory", true),
        ("여러 단계", "Wiki/PAGES/drafts", "wiki/pages", true),
        ("길이가 달라지는 대소문자", "STRASSE/drafts", "straße", true),
        (
            "한글 자모 풀림",
            "\u{1100}\u{1175}\u{110b}\u{1165}\u{11a8}/x",
            "기억",
            true,
        ),
        ("앞부분만 같은 이름", "memory2/drafts", "memory", false),
        ("place의 위", "Wiki", "wiki/pages", false),
        ("다른 폴더 아래의 같은 이름", "a/memory", "memory", false),
    ] {
        assert_eq!(inside(&[], dir, place), Ok(want), "{what}");
        assert_eq!(
            inside(&[("me", ".")], &format!("me/{dir}"), place),
            Ok(want),
            "링크로: {what}"
        );
    }
}

/// 있는 폴더는 파일 시스템이 답한다. 대소문자를 가리는 곳에서는 다른 폴더라 막지 않는다.
#[test]
fn an_existing_place_asks_the_file_system() {
    let root = Dir::new();
    let place = [root.at("memory")];
    fs::create_dir(&place[0]).unwrap();
    let folds = root.0.join("Memory").exists();
    let found = files::inside(&root.0.join("Memory/drafts"), &place).unwrap();
    assert_eq!(found.is_some(), folds);
    assert!(files::inside(&root.0.join("memory/a/b"), &place)
        .unwrap()
        .is_some());
}

/// 대상이 아직 없는 링크는 대상을 따라가 견준다. 대상이 만들어지면 링크와 대상이 같은 폴더가 된다.
#[test]
fn a_dangling_link_compares_its_target() {
    let memory: &[(&str, &str)] = &[("memory", "wiki")];
    for (what, links, dir, place, want) in [
        (
            "절대 경로 대상",
            &[("memory", "ROOT/wiki")][..],
            "wiki/drafts",
            "memory",
            true,
        ),
        (
            "대상 자신",
            &[("memory", "ROOT/wiki")],
            "wiki",
            "memory",
            true,
        ),
        (
            "상대 경로 대상",
            &[("a/memory", "../wiki")],
            "wiki/drafts",
            "a/memory",
            true,
        ),
        (
            "다른 링크 너머의 상대 경로 대상",
            &[("a/b/memory", "../wiki"), ("short", "a/b")],
            "a/wiki/drafts",
            "short/memory",
            true,
        ),
        (
            "링크를 지나 위로 가는 대상",
            &[("short", "a/b"), ("memory", "short/../wiki")],
            "a/wiki/drafts",
            "memory",
            true,
        ),
        (
            "없는 폴더를 지나 위로 가는 대상",
            &[("memory", "none/../wiki")],
            "wiki/drafts",
            "memory",
            true,
        ),
        (
            "링크가 가리키는 링크",
            &[("memory", "next"), ("next", "a/wiki")],
            "a/wiki/drafts",
            "memory",
            true,
        ),
        (
            "링크 아래 폴더",
            &[("link", "wiki")],
            "wiki/pages/drafts",
            "link/pages",
            true,
        ),
        (
            "대상과 대소문자만 다름",
            memory,
            "Wiki/drafts",
            "memory",
            true,
        ),
        (
            "dir 쪽이 링크",
            &[("out", "memory/drafts")],
            "out",
            "memory",
            true,
        ),
        (
            "둘 다 링크",
            &[("out", "wiki/drafts"), ("memory", "wiki")],
            "out/x",
            "memory",
            true,
        ),
        (
            "대상과 앞부분만 같은 이름",
            memory,
            "wiki2/drafts",
            "memory",
            false,
        ),
        (
            "링크 아래 폴더의 옆",
            &[("link", "wiki")],
            "wiki/drafts",
            "link/pages",
            false,
        ),
        (
            "다른 폴더 아래의 같은 이름",
            memory,
            "a/wiki",
            "memory",
            false,
        ),
    ] {
        assert_eq!(inside(links, dir, place), Ok(want), "{what}");
    }
}

/// 끝까지 따라갈 수 없는 링크는 어디인지 알 수 없으므로 통과시키지 않는다.
#[test]
fn a_link_that_cannot_be_followed_is_an_error() {
    let ring = &[("memory", "back"), ("back", "memory")];
    for (what, links, dir, place) in [
        ("place가 순환", &ring[..], "drafts", "memory"),
        ("dir가 순환", ring, "back/drafts", "wiki"),
        (
            "파일을 폴더처럼 지남",
            &[("memory", "file/none/../../wiki")],
            "drafts",
            "memory",
        ),
    ] {
        assert!(inside(links, dir, place).is_err(), "{what}");
    }
}
