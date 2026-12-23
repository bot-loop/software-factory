//! 옛 구현(llm-wiki의 `tools/lint.py`)과 같은 폴더에 같은 출력과 종료 코드를 내는지 대조한다.
//!
//! 사례와 골든은 `testdata/wiki/golden.json` 하나에 있고 `testdata/wiki/golden.py`가 옛 구현으로 쓴다.
//! 사례가 4천 개를 넘어 프로세스를 띄우지 않고 `cli`를 부른다. 파일은 임시 폴더에 실제로 두고 `Disk`로 읽는다.
//! 실행 파일은 인자 사례로 따로 본다.
//!
//! 실제 저장소에서 두 구현을 견주려면 `WIKI_LINT_REPO=<llm-wiki 저장소>`를 준다(파이썬 필요). 원본을 쓰는 점검은 돌리지 않는다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;
use wiki::cli::{cli, Env};
use wiki::date::Date;
use wiki::fsio::Disk;

/// 실행 한 번의 결과. 트레이스백으로 끝난 실행은 글을 견주지 않고 `err`를 `traceback`으로 둔다.
#[derive(Debug, PartialEq, Eq)]
struct Got {
    code: i64,
    out: String,
    err: String,
    changed: BTreeMap<String, Vec<u8>>,
}

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!("wiki-parity-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Temp(dir.canonicalize().unwrap())
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn golden() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/wiki/golden.json");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().to_string())
        .collect()
}

/// 골든에 적힌 파일 하나의 바이트.
fn bytes(v: &Value) -> Vec<u8> {
    if let Some(text) = v.as_str() {
        return text.as_bytes().to_vec();
    }
    if let Some(parts) = v.get("parts") {
        return strings(parts).concat().into_bytes();
    }
    base64(v["base64"].as_str().unwrap())
}

fn base64(text: &str) -> Vec<u8> {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in text.bytes().filter(|c| *c != b'=') {
        acc = acc << 6 | u32::try_from(ABC.iter().position(|a| *a == c).unwrap()).unwrap();
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from(acc >> bits & 0xff).unwrap());
        }
    }
    out
}

fn files(v: &Value) -> BTreeMap<String, Vec<u8>> {
    let Some(map) = v.as_object() else {
        return BTreeMap::new();
    };
    map.iter()
        .map(|(rel, data)| (rel.clone(), bytes(data)))
        .collect()
}

fn plant(root: &Path, files: &BTreeMap<String, Vec<u8>>) {
    fs::create_dir_all(root).unwrap();
    for (rel, data) in files {
        let path = root.join(rel);
        if rel.ends_with('/') {
            fs::create_dir_all(path).unwrap();
            continue;
        }
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
}

fn tree(root: &Path, dir: &Path, found: &mut BTreeMap<String, Vec<u8>>) {
    for item in fs::read_dir(dir).unwrap().flatten() {
        let path = item.path();
        if path.is_dir() {
            tree(root, &path, found);
        } else {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();
            found.insert(rel, fs::read(&path).unwrap());
        }
    }
}

fn want(run: Option<&Value>) -> Got {
    let Some(run) = run else {
        return Got {
            code: 0,
            out: String::new(),
            err: String::new(),
            changed: BTreeMap::new(),
        };
    };
    Got {
        code: run["code"].as_i64().unwrap(),
        out: run["out"].as_str().unwrap().to_string(),
        err: run
            .get("err")
            .map_or("", |e| e.as_str().unwrap())
            .to_string(),
        changed: files(&run["changed"]),
    }
}

fn full_args(root: &Path, args: &[String]) -> Vec<String> {
    let root = root.to_str().unwrap();
    let mut argv = vec!["--root".to_string(), root.to_string()];
    argv.extend(args.iter().map(|a| a.replace("{root}", root)));
    argv
}

/// 오류로 끝난 실행의 글은 옛 구현에서 트레이스백이다.
fn stderr_text(err: String) -> String {
    if err.starts_with("오류: ") {
        "traceback".to_string()
    } else {
        err
    }
}

fn run_here(
    root: &Path,
    before: &BTreeMap<String, Vec<u8>>,
    today: Date,
    args: &[String],
    stdin: &str,
) -> Got {
    let mut read = || Ok(stdin.as_bytes().to_vec());
    let mut env = Env {
        today,
        stdin: &mut read,
    };
    let (out, err, code) = cli(&full_args(root, args), &mut Disk, &mut env);
    let mut after = BTreeMap::new();
    tree(root, root, &mut after);
    let lost: Vec<_> = before
        .keys()
        .filter(|rel| !rel.ends_with('/') && !after.contains_key(*rel))
        .collect();
    assert!(lost.is_empty(), "파일이 사라졌습니다: {lost:?}");
    after.retain(|rel, data| before.get(rel) != Some(data));
    let place = root.to_str().unwrap();
    Got {
        code: i64::from(code),
        out: out.replace(place, "{root}"),
        err: stderr_text(err).replace(place, "{root}"),
        changed: after,
    }
}

#[test]
fn parity_with_python() {
    let golden = golden();
    let standard: Vec<Vec<String>> = golden["standard"]
        .as_array()
        .unwrap()
        .iter()
        .map(strings)
        .collect();
    let temp = Temp::new("cases");
    let (mut ran, mut diffs) = (0, Vec::new());
    for (n, case) in golden["cases"].as_array().unwrap().iter().enumerate() {
        let before = files(&case["files"]);
        let today = Date::from_iso(case["today"].as_str().unwrap()).unwrap();
        let mut listed: Vec<(Vec<String>, String, Option<&Value>)> = standard
            .iter()
            .map(|args| (args.clone(), String::new(), None))
            .collect();
        for run in case["runs"].as_array().unwrap() {
            let args = strings(&run["args"]);
            match listed
                .iter_mut()
                .find(|(a, _, _)| *a == args && run.get("stdin").is_none())
            {
                Some(slot) => slot.2 = Some(run),
                None => {
                    let stdin = run.get("stdin").map_or("", |s| s.as_str().unwrap());
                    listed.push((args, stdin.to_string(), Some(run)));
                }
            }
        }
        let mut root = temp.0.join(n.to_string());
        plant(&root, &before);
        for (i, (args, stdin, run)) in listed.iter().enumerate() {
            let (want, got) = (want(*run), run_here(&root, &before, today, args, stdin));
            ran += 1;
            if !got.changed.is_empty() {
                // 쓴 폴더는 버리고 처음 모습으로 다시 만든다
                root = temp.0.join(format!("{n}-{i}"));
                plant(&root, &before);
            }
            if got != want {
                diffs.push(format!(
                    "== {} {args:?}\n-- 옛 구현\n{want:?}\n-- 새 구현\n{got:?}",
                    case["name"]
                ));
            }
        }
    }
    assert!(ran > 4000, "돌린 사례가 {ran}개뿐입니다");
    assert!(
        diffs.is_empty(),
        "옛 구현과 다른 실행 {}개:\n{}",
        diffs.len(),
        diffs[..diffs.len().min(20)].join("\n")
    );
}

fn spawn(mut command: Command, stdin: &str) -> (i64, String, String) {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // 표준 입력을 읽지 않고 끝나는 실행도 있다
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    let out = child.wait_with_output().unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (
        i64::from(out.status.code().unwrap()),
        text(out.stdout),
        text(out.stderr),
    )
}

/// 인자 해석과 실행 파일. 첫 사례의 폴더에서 실제 프로세스를 띄운다.
#[test]
fn binary_reads_arguments_like_python() {
    let golden = golden();
    let temp = Temp::new("argv");
    plant(&temp.0, &files(&golden["cases"][0]["files"]));
    let mut diffs = Vec::new();
    for run in golden["argv"].as_array().unwrap() {
        let want = want(Some(run));
        let mut command = Command::new(env!("CARGO_BIN_EXE_wiki"));
        command
            .args(full_args(&temp.0, &strings(&run["args"])))
            .env("WIKI_TODAY", "2026-12-20");
        let (code, out, err) = spawn(command, "");
        let place = temp.0.to_str().unwrap();
        let got = Got {
            code,
            out: out.replace(place, "{root}"),
            err: stderr_text(err),
            changed: BTreeMap::new(),
        };
        if got != want {
            diffs.push(format!(
                "== {:?}\n-- 옛 구현\n{want:?}\n-- 새 구현\n{got:?}",
                run["args"]
            ));
        }
    }
    assert!(
        diffs.is_empty(),
        "옛 구현과 다른 인자 {}개:\n{}",
        diffs.len(),
        diffs.join("\n")
    );
}

/// 실제 저장소. `WIKI_LINT_REPO`가 있을 때만 두 구현을 같은 날에 돌려 견준다.
#[test]
fn parity_on_a_real_repository() {
    let Ok(repo) = std::env::var("WIKI_LINT_REPO") else {
        return;
    };
    let golden = golden();
    let mut results: HashMap<String, usize> = HashMap::new();
    for args in golden["standard"].as_array().unwrap().iter().map(strings) {
        if args
            .iter()
            .any(|a| a == "--add-raw" || a == "--collect-runs")
        {
            continue;
        }
        let argv = full_args(Path::new(&repo), &args);
        let mut old = Command::new("python3");
        old.arg(Path::new(&repo).join("tools/lint.py"))
            .args(&argv)
            .env("PYTHONDONTWRITEBYTECODE", "1");
        let mut new = Command::new(env!("CARGO_BIN_EXE_wiki"));
        new.args(&argv);
        let (old, new) = (spawn(old, ""), spawn(new, ""));
        assert_eq!(old, new, "{args:?}");
        *results.entry(format!("종료 {}", old.0)).or_default() += 1;
    }
    println!("{results:?}");
}

/// 링크를 따라 저장소 밖을 읽거나 쓰지 않는다. 옛 구현은 따라가므로 골든과 견주지 않는다.
#[cfg(unix)]
#[test]
fn collect_runs_does_not_follow_links() {
    use std::os::unix::fs::symlink;
    let temp = Temp::new("links");
    let outside = temp.0.join("outside.md");
    fs::write(&outside, "### 바깥 글\n").unwrap();
    let today = Date::from_iso("2026-12-20").unwrap();
    let args = [
        "--collect-runs".to_string(),
        "{root}/norms/runs".to_string(),
    ];
    let record = BTreeMap::from([
        ("raw/".to_string(), Vec::new()),
        (
            "norms/runs/T-1.md".to_string(),
            "### 기록\n".as_bytes().to_vec(),
        ),
    ]);
    let collect = |root: &Path| {
        let mut read = || Ok(Vec::new());
        cli(
            &full_args(root, &args),
            &mut Disk,
            &mut Env {
                today,
                stdin: &mut read,
            },
        )
    };

    // 기록이 링크면 멀쩡한 기록도 쓰기 전에 멈춘다
    let root = temp.0.join("source");
    plant(&root, &record);
    symlink(&outside, root.join("norms/runs/T-2.md")).unwrap();
    let (_, err, code) = collect(&root);
    assert!(code == 1 && err.contains("심볼릭 링크"), "{code} {err}");
    assert_eq!(fs::read_dir(root.join("raw")).unwrap().count(), 0);

    // 쓸 자리에 끊긴 링크가 있으면 가리키는 곳에 만들지 않는다
    let root = temp.0.join("target");
    plant(&root, &record);
    let made = temp.0.join("made.md");
    symlink(&made, root.join("raw/2026-12-20-실행-T-1.md")).unwrap();
    assert_eq!(collect(&root).2, 1);
    assert!(!made.exists());

    // 원본 목록이 링크면 덧붙이지 않는다
    let root = temp.0.join("manifest");
    plant(&root, &record);
    symlink(&outside, root.join("raw/MANIFEST")).unwrap();
    assert_eq!(collect(&root).2, 1);
    assert_eq!(fs::read_to_string(&outside).unwrap(), "### 바깥 글\n");

    // 실행 기록 폴더나 그 위 폴더가 링크여도 같다
    let away = temp.0.join("away");
    plant(&away, &record);
    for (name, link, to) in [
        ("runs", "norms/runs", "norms/runs"),
        ("norms", "norms", "norms"),
    ] {
        let root = temp.0.join(name);
        plant(&root, &BTreeMap::from([("raw/".to_string(), Vec::new())]));
        fs::create_dir_all(root.join(link).parent().unwrap()).unwrap();
        symlink(away.join(to), root.join(link)).unwrap();
        let (_, err, code) = collect(&root);
        assert!(
            code == 1 && err.contains("저장소 밖"),
            "{name}: {code} {err}"
        );
        assert_eq!(fs::read_dir(root.join("raw")).unwrap().count(), 0);
    }

    // 저장소와 실행 기록 폴더를 서로 다른 별칭으로 적어도, `..`를 섞어도 같다
    let real = temp.0.join("runs");
    let alias = temp.0.join("alias");
    symlink(&real, &alias).unwrap();
    for (root, runs) in [
        (&alias, real.join("norms/runs")),
        (&real, alias.join("norms/runs")),
        (&real, real.join("norms/../norms/runs")),
        (&real, real.join("../alias/norms/runs")),
    ] {
        let argv = full_args(
            root,
            &[
                "--collect-runs".to_string(),
                runs.to_str().unwrap().to_string(),
            ],
        );
        let mut read = || Ok(Vec::new());
        let (_, err, code) = cli(
            &argv,
            &mut Disk,
            &mut Env {
                today,
                stdin: &mut read,
            },
        );
        assert!(
            code == 1 && err.contains("저장소 밖"),
            "{runs:?}: {code} {err}"
        );
        assert_eq!(fs::read_dir(real.join("raw")).unwrap().count(), 0);
    }

    // raw가 링크면 들여오기도 등록도 바깥 폴더에 쓰지 않는다
    let root = temp.0.join("raw-link");
    plant(
        &root,
        &BTreeMap::from([(
            "norms/runs/T-1.md".to_string(),
            "### 기록\n".as_bytes().to_vec(),
        )]),
    );
    symlink(away.join("raw"), root.join("raw")).unwrap();
    assert_eq!(collect(&root).2, 1);
    fs::write(away.join("raw/2026-12-08-a.md"), "원본").unwrap();
    let add = full_args(&root, &["--add-raw".to_string()]);
    let mut read = || Ok(Vec::new());
    assert_eq!(
        cli(
            &add,
            &mut Disk,
            &mut Env {
                today,
                stdin: &mut read
            }
        )
        .2,
        1
    );
    assert_eq!(fs::read_dir(away.join("raw")).unwrap().count(), 1);

    // 부른 사람이 직접 적은 저장소 밖의 폴더에서는 들여온다
    let root = temp.0.join("root");
    plant(&root, &BTreeMap::from([("raw/".to_string(), Vec::new())]));
    for (n, runs) in [away.join("norms/runs"), root.join("../source/norms/runs")]
        .iter()
        .enumerate()
    {
        let _ = fs::remove_file(temp.0.join("source/norms/runs/T-2.md"));
        fs::write(runs.join("T-1.md"), format!("### 기록 {n}\n")).unwrap();
        let argv = full_args(
            &root,
            &[
                "--collect-runs".to_string(),
                runs.to_str().unwrap().to_string(),
            ],
        );
        let mut read = || Ok(Vec::new());
        let (out, err, code) = cli(
            &argv,
            &mut Disk,
            &mut Env {
                today,
                stdin: &mut read,
            },
        );
        assert!(code == 0 && out.starts_with("등록: "), "{code} {out} {err}");
    }
}
