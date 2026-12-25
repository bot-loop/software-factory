//! 빌드한 커밋을 `FACTORY_VERSION`에 담는다. Go 바이너리와 같은 커밋이어도 구별되게 앞에 `rs-`를 붙인다.

use std::path::Path;
use std::process::Command;

/// git의 답에서 끝의 줄바꿈을 뗀 것이다. git이 없거나 실패하면 없다.
fn git(args: &[&str]) -> Option<String> {
    // `status`가 색인을 다시 쓰면 다음 빌드가 또 다시 본다
    let git = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .output();
    let out = git.ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    out.status.success().then(|| text.trim_end().to_string())
}

fn main() {
    let version = git(&["rev-parse", "HEAD"]).map_or_else(
        || "unknown".to_string(), // 저장소 밖에서 푼 소스다
        |commit| match git(&["status", "--porcelain"]).as_deref() {
            Some("") => commit,
            _ => format!("{commit}-dirty"),
        },
    );
    println!("cargo::rustc-env=FACTORY_VERSION=rs-{version}");

    // 커밋하거나 스테이징하거나 이 바이너리의 소스가 바뀌면 다시 본다. 없는 경로를 적으면 늘 다시 빌드하므로 있는 것만 적는다
    let in_git = ["HEAD", "logs/HEAD", "index"]
        .into_iter()
        .filter_map(|name| git(&["rev-parse", "--git-path", name]));
    let sources = ["..", "../../Cargo.toml", "../../Cargo.lock"].map(String::from);
    for path in in_git.chain(sources).filter(|p| Path::new(p).exists()) {
        println!("cargo::rerun-if-changed={path}");
    }
}
