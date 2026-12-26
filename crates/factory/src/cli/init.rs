//! 레포를 살펴보고 프로젝트 설정과 대상 레포 설정의 초안을 만든다. 대상 레포에는 아무것도 쓰지 않는다. Go `cmd/factory/init.go`.

use std::io::Write;
use std::path::{Path, PathBuf};

use gocompat::gofmt::quote;

use super::{print, Failure};
use crate::io::workspace::Peek;
use crate::io::{draft, host};
use crate::judge::address::credentials;
use crate::judge::outgoing::Masker;
use crate::judge::paths::CONFIG_PATH;
use crate::judge::plan;
use crate::roles::Cancel;

/// 비밀번호가 든 주소를 거절하는 글이다. 주소를 싣지 않는다.
const CREDENTIALS_IN_ADDRESS: &str = "레포 주소에 비밀번호나 토큰이 들어 있어 설정 파일을 만들지 않습니다. 주소에서 사용자 정보를 빼고 git 자격 증명 도우미(credential.helper)로 로그인하거나 SSH 주소(git@호스트:경로)를 쓰세요";

pub(super) fn command(
    cx: &Cancel,
    args: &[String],
    out: &mut dyn Write,
    masker: &Masker,
) -> Result<(), Failure> {
    let fail = |why: &str| Failure::Error(masker.text(why));
    if let [url] | [url, _] = args {
        if !credentials(url).is_empty() {
            return Err(fail(CREDENTIALS_IN_ADDRESS));
        }
    }
    let (url, dir) = match args {
        [url] => (url, folder_name(url).map_err(|e| fail(&e))?),
        [url, dir] => (url, PathBuf::from(dir)),
        _ => return Err(fail("init에는 레포 주소와 (선택) 만들 폴더가 필요합니다")),
    };
    let config = draft::join(&dir, "factory.yaml");
    if !draft::missing(&config) {
        return Err(fail(&format!("{}이 이미 있습니다", config.display())));
    }
    let url = draft::local_repo(url);
    let seen = host::in_temp_dir("factory-init-", |tmp| {
        look(cx, &url, &tmp.join("repo")).map_err(|e| e.to_string())
    });
    let seen = seen.map_err(|e| fail(&e))?;

    let mut say = |line: String| print(out, &line, masker);
    draft::make_project(&dir).map_err(|e| fail(&e))?;
    let text = plan::project_config(&url, &seen.branch);
    draft::write(&config, &text).map_err(|e| fail(&e))?;
    let (config, branch) = (config.display(), &seen.branch);
    say(format!("만듦\t{config}"))?;
    match seen.config {
        Found::Valid => say(format!(
            "대상 레포의 {branch} 브랜치에 {CONFIG_PATH}이 이미 있습니다"
        ))?,
        Found::Wrong(why) => {
            return Err(fail(&format!(
                "대상 레포에 {CONFIG_PATH}이 있지만 올바르지 않습니다: {why}"
            )))
        }
        Found::Missing(suggested) => {
            let path = draft::join(&dir, &format!("target{CONFIG_PATH}"));
            let text = suggested
                .target_config()
                .map_err(|e| fail(&e.to_string()))?;
            draft::write(&path, &text).map_err(|e| fail(&e))?;
            let stack = match suggested.stack.as_str() {
                "" => "알아보지 못함",
                stack => stack,
            };
            say(format!("만듦\t{}\t(빌드 도구: {stack})", path.display()))?;
            say(format!("이 초안을 고쳐 대상 레포의 {branch} 브랜치에 {CONFIG_PATH}로 올려야 일감을 돌릴 수 있습니다"))?;
        }
    }
    say(format!(
        "다음: {config}을 고친 뒤 `factory -c {config} doctor`"
    ))
}

/// 레포 주소에서 만들 폴더의 이름을 정한다.
fn folder_name(url: &str) -> Result<PathBuf, String> {
    let name = url.trim_end_matches('/').rsplit('/').next();
    let name = name.unwrap_or_default();
    match name.strip_suffix(".git").unwrap_or(name) {
        "" | "." | ".." => {
            let url = quote(url);
            Err(format!(
                "레포 주소 {url}에서 폴더 이름을 정할 수 없습니다. 만들 폴더를 함께 주세요"
            ))
        }
        name => Ok(name.into()),
    }
}

/// 레포의 기본 브랜치에서 본 것이다.
struct Seen {
    branch: String,
    config: Found,
}

/// 대상 레포의 설정이다.
enum Found {
    Valid,
    Wrong(String),
    /// 없다. 맨 위 폴더의 파일로 짐작한 초안을 준다
    Missing(plan::Suggestion),
}

fn look(cx: &Cancel, url: &str, dir: &Path) -> Result<Seen, String> {
    let peek = Peek::look(cx, url, None, dir).map_err(|e| e.to_string())?;
    let files = peek.root_files(cx).map_err(|e| e.to_string())?;
    let has = |name: &str| files.iter().any(|f| f == name);
    let scripts = if has("package.json") {
        let text = peek.file(cx, "package.json").map_err(|e| e.to_string())?;
        plan::package_scripts(&text)?
    } else {
        Vec::new()
    };
    let config = if has(CONFIG_PATH) {
        match peek.config(cx) {
            Ok(_) => Found::Valid,
            Err(why) => Found::Wrong(why.to_string()),
        }
    } else {
        Found::Missing(plan::suggest(&files, &scripts))
    };
    Ok(Seen {
        branch: peek.branch,
        config,
    })
}
