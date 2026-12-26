//! 일감마다 따로 받는 작업 폴더. Go `internal/workspace`.
//!
//! `clean`은 이 프로그램만 만지는 clone이고, `tree`는 에이전트가 보는 사본이다.
//! 에이전트가 `.git` 안(훅, 설정)을 고쳐도 이 프로그램의 git 명령에 닿지 않게, 변경은 `tree`의 파일을
//! `clean`으로 복사해서만 받아 온다.
//!
//! 준비 명령은 `tree`가 아니라 base 커밋의 파일만 꺼낸 폴더에서 돈다. `tree`가 작업 브랜치(지난 실행의 에이전트가
//! 올린 내용)에서 만들어졌어도, 네트워크가 열린 준비 단계에서 실행되는 레포의 파일은 base의 것이다.
//! 준비 명령이 만든 것(의존성 등)만 `tree`로 옮긴다.
//!
//! 검증은 시도마다 새로 만드는 폴더에서 돈다. 그 폴더에는 올릴 내용(`clean`)과 준비 명령이 만든 것만 들어가고,
//! 에이전트가 올릴 내용 밖에 남긴 것은 들어가지 않는다.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, DirEntry, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use gocompat::gofmt::{path_error, quote};
use rustix::fs::OFlags;
use rustix::io::Errno;

use super::git;
use super::proc::CallError;
use super::runner::{home_dir, unique};
use crate::config::{Check, ConfigError, RepoConfig};
use crate::judge::outgoing::Masked;
use crate::judge::paths::{inside, Rules, CONFIG_PATH, DEFAULT_PROTECTED};
use crate::roles::{Cancel, Phase, Ran, Runner, RunnerError, Stop};

/// 두 번째 리뷰 지시에 넣는 위협 모델 파일의 최대 크기다. 넘으면 설정 오류로 멈춘다(잘라 넣으면 빠진 항목을 모른다).
pub const THREAT_MODEL_MAX: usize = 32 << 10;

/// 지우지 않는 까닭을 고를 때 대상이 없는 링크를 따라가는 횟수의 상한이다.
pub const MAX_LINK_HOPS: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceError {
    /// 대상 레포의 설정이 없거나 잘못됨
    Config(ConfigError),
    /// git을 부르다 신호나 상한으로 멈춤. `leftover`는 치우지 못한 것이고 없으면 빈 값이다
    Stopped { why: Stop, leftover: String },
    /// 레포가 정한 명령을 끝까지 돌리지 못함
    Command { command: String, error: RunnerError },
    /// 에이전트가 삭제 표시로 알린 파일을 지우지 않은 까닭
    Refused(&'static str),
    /// git, 폴더, 하위 저장소
    Failed(String),
}

impl WorkspaceError {
    /// 멈춰서 난 오류면 그 까닭이다.
    pub fn stopped(&self) -> Option<Stop> {
        match self {
            WorkspaceError::Stopped { why, .. } => Some(*why),
            WorkspaceError::Command {
                error: RunnerError::Stopped { why, .. },
                ..
            } => Some(*why),
            _ => None,
        }
    }

    /// 앞선 오류에 치우기의 실패를 붙인다.
    fn with(mut self, cleanup: &WorkspaceError) -> WorkspaceError {
        let note = cleanup.to_string();
        match &mut self {
            WorkspaceError::Config(e) => e.add_note(&note),
            WorkspaceError::Stopped { leftover, .. } => *leftover = note,
            // 치우기를 하는 자리(base 꺼내기, 설정만 읽기)는 이 둘을 내지 않는다
            WorkspaceError::Command { .. } | WorkspaceError::Refused(_) => {}
            WorkspaceError::Failed(why) => *why = format!("{why}; {note}"),
        }
        self
    }
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            WorkspaceError::Config(e) => e.fmt(f),
            WorkspaceError::Stopped { why, leftover } if leftover.is_empty() => why.fmt(f),
            WorkspaceError::Stopped { why, leftover } => write!(f, "{why}; {leftover}"),
            WorkspaceError::Command { command, error } => {
                write!(f, "명령 `{command}` 실행: {error}")
            }
            WorkspaceError::Refused(why) => f.write_str(why),
            WorkspaceError::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for WorkspaceError {}

type Result<T> = std::result::Result<T, WorkspaceError>;

fn failed(op: &'static str, path: &Path) -> impl FnOnce(io::Error) -> WorkspaceError {
    let path = path.to_string_lossy().into_owned();
    move |e| WorkspaceError::Failed(path_error(op, &path, &e))
}

/// 치우기의 실패를 버리지 않고 앞선 결과에 붙인다.
fn after_cleanup<T>(result: Result<T>, cleanup: Result<()>) -> Result<T> {
    match (result, cleanup) {
        (result, Ok(())) => result,
        (Ok(_), Err(e)) => Err(e),
        (Err(e), Err(cleanup)) => Err(e.with(&cleanup)),
    }
}

/// 멈춰야 하는 때에 실패한 git은 멈춤으로 본다. 같은 신호를 git이 먼저 받고 스스로 끝나기도 한다.
fn git<S: AsRef<OsStr>>(cx: &Cancel, dir: &Path, args: &[S]) -> Result<String> {
    git::run(cx, dir, args).map_err(|e| git_error(cx, e))
}

fn git_error(cx: &Cancel, e: CallError) -> WorkspaceError {
    match (cx.reason(), e) {
        (Some(why), _) | (None, CallError::Stopped(why)) => WorkspaceError::Stopped {
            why,
            leftover: String::new(),
        },
        (None, CallError::Failed { message, .. }) => WorkspaceError::Failed(message),
    }
}

/// 판정이 읽는 diff의 표기(이름 바꾸기, `a/`와 `b/`, 색)를 이 컴퓨터의 git 설정에 맡기지 않는다.
const DIFF: &[&str] = &[
    "--find-renames",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
];

/// `-z`로 받은 이름들이다. `-z` 없이는 git이 ASCII가 아닌 경로를 따옴표와 8진수로 바꿔 적어서 경로 규칙과 비교할 수 없다.
fn names(out: &str) -> Vec<String> {
    let names = out.split('\0').filter(|n| !n.is_empty());
    names.map(str::to_string).collect()
}

/// `git checkout-index`가 파일을 꺼낼 폴더다.
fn prefix(dir: &Path) -> OsString {
    let mut arg = OsString::from("--prefix=");
    arg.push(dir);
    arg.push("/");
    arg
}

/// 일감 ID를 폴더·브랜치 이름에 쓸 수 있게 바꾼다.
pub fn slug(id: &str) -> String {
    let mut out = String::new();
    let mut replaced = false;
    for c in id.chars() {
        let safe = c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
        if safe || !replaced {
            out.push(if safe { c } else { '-' });
        }
        replaced = !safe;
    }
    out.trim_matches(['-', '.']).to_string()
}

/// 일감의 작업 브랜치 이름이다.
pub fn branch_for(task: &str) -> String {
    format!("factory/{}", slug(task))
}

/// 대상 레포의 주소와 기준 브랜치.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoRef {
    pub url: String,
    pub base: String,
}

/// 명령을 차례로 돌린 결과. 첫 실패에서 멈춘다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran3 {
    pub ok: bool,
    /// 실패한 명령. 모두 통과하면 빈 값
    pub failed: String,
    /// 실패하면 그 명령의 출력, 모두 통과하면 전체 출력
    pub output: String,
}

/// 올릴 내용이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Collected {
    /// 갈림점 이후의 변경
    pub diff: String,
    /// 그 변경의 파일. 이름을 바꾼 파일은 옛 이름과 새 이름이 모두 있다
    pub files: Vec<String>,
    /// 작업 브랜치의 마지막 커밋 뒤로 바뀐 것이 있는지
    pub changed: bool,
}

/// `refresh_setup`의 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refreshed {
    /// 선언이 지난번 준비 때와 같아 준비 명령을 돌리지 않음
    NotNeeded,
    /// 준비 명령이 실패함
    Failed(Ran3),
    /// 준비 명령이 다시 쓴 선언 파일까지 넣은 올릴 내용
    Done(Collected),
}

/// 준비된 작업 폴더.
pub struct Workspace<'a> {
    pub clean: PathBuf,
    pub tree: PathBuf,
    /// 리뷰어가 도는 폴더. 리뷰마다 `empty_scratch`로 비워 지시에 담긴 것만 보게 한다
    pub scratch: PathBuf,
    pub branch: String,
    pub base: String,
    /// 작업 폴더를 만들 때의 `origin/<base>` 커밋
    pub base_sha: String,
    /// `origin/<base>`에서 읽은 대상 레포 설정. 에이전트가 설정 파일을 고쳐도 이번 실행의 판정 기준은 그대로다
    pub config: RepoConfig,
    /// 기본 보호 경로에 대상 레포가 더한 것과 위협 모델 파일
    pub protected: Vec<String>,
    /// 위협 모델 파일의 내용. `origin/<base>`에서 읽어 변경이 자기 리뷰 기준을 바꾸지 못한다. 없으면 빈 값
    pub threat_model: String,
    runner: &'a dyn Runner,
    /// base의 파일을 꺼내 준비 명령을 돌린 폴더. 에이전트는 보지 못한다
    setup_dir: PathBuf,
    /// 검증을 돌리는 폴더. 시도마다 새로 만든다
    verify_dir: PathBuf,
    /// 준비 폴더가 어떤 의존성 선언으로 준비됐는지. 빈 값이면 base의 것이고, `None`이면 어중간해서 다시 만들어야 한다
    setup_key: Option<String>,
    /// base에서 git이 관리하는 파일. 준비 폴더에서 이것을 뺀 나머지가 준비 명령이 만든 것이다
    tracked: HashSet<String>,
    /// 준비 명령을 돌리기 직전 준비 폴더의 의존성 선언 파일. 준비 명령이 다시 쓴 것을 가리는 데 쓴다
    setup_input: HashMap<String, Vec<u8>>,
    /// 지난 준비가 만든 파일의 상대 경로. 다시 준비할 때 에이전트의 폴더에서 지우고 새로 옮긴다
    setup_made: Vec<PathBuf>,
    /// 작업 브랜치와 `origin/<base>`의 갈림점. 이 일감의 변경은 여기서부터 센다.
    /// 재작업이나 이어 가기는 브랜치를 만든 때의 base라서, 그 뒤 base에 들어온 남의 변경이 섞이지 않는다
    fork_point: String,
}

/// 점검의 작업 폴더와 clone 안의 브랜치 이름이다. `slug`는 점으로 시작하는 이름을 만들지 않고
/// 일감의 브랜치는 모두 `factory/` 아래라서, 어떤 일감과도 겹치지 않는다. 이 브랜치는 원격에서 찾지도 올리지도 않는다.
const SCOUT_FOLDER: &str = ".scout";
const SCOUT_BRANCH: &str = "factory-scout";

/// 작업 브랜치를 시작하는 자리다.
#[derive(Clone, Copy, PartialEq)]
enum Start {
    /// 원격의 작업 브랜치. 없으면 오류다
    Pushed,
    /// 원격의 작업 브랜치. 없으면 base다
    PushedOrBase,
    /// 원격에 무엇이 있든 base다
    Base,
}

impl<'a> Workspace<'a> {
    /// 레포를 새로 받아 작업 브랜치를 만들고, 에이전트가 볼 사본을 만든다.
    /// 작업 브랜치가 원격에 이미 있으면 그 위에서 이어 가고, 없으면 base에서 새로 시작한다.
    /// `continued`는 재작업처럼 작업 브랜치가 꼭 있어야 하는 경우다.
    pub fn prepare(
        cx: &Cancel,
        runner: &'a dyn Runner,
        repo: &RepoRef,
        root: &Path,
        task: &str,
        continued: bool,
    ) -> Result<Workspace<'a>> {
        let slug = slug(task);
        if slug.is_empty() {
            return Err(WorkspaceError::Failed(format!(
                "일감 ID {}로 작업 폴더 이름을 만들 수 없습니다",
                quote(task)
            )));
        }
        let branch = branch_for(task);
        let start = if continued {
            Start::Pushed
        } else {
            Start::PushedOrBase
        };
        Workspace::open(cx, runner, repo, root.join(slug), branch, start)
    }

    /// 점검의 작업 폴더를 만든다. 원격에 어떤 작업 브랜치가 있든 늘 `origin/<base>`에서 시작한다.
    pub fn prepare_scout(
        cx: &Cancel,
        runner: &'a dyn Runner,
        repo: &RepoRef,
        root: &Path,
    ) -> Result<Workspace<'a>> {
        let (top, branch) = (root.join(SCOUT_FOLDER), SCOUT_BRANCH.to_string());
        Workspace::open(cx, runner, repo, top, branch, Start::Base)
    }

    /// `top` 아래에 작업 폴더를 만든다.
    fn open(
        cx: &Cancel,
        runner: &'a dyn Runner,
        repo: &RepoRef,
        top: PathBuf,
        branch: String,
        start: Start,
    ) -> Result<Workspace<'a>> {
        remove_all(&top)?;
        let (clean, scratch) = (top.join("repo"), top.join("review"));
        make_dir(&scratch)?;
        // 태그는 받지 않는다. 이름이 `origin/<base>`인 태그가 있으면 git이 base 브랜치 대신 그것을 읽을 수 있다
        let clone = ["clone", "--quiet", "--no-tags", "--", &repo.url].map(OsStr::new);
        git(cx, &top, &[&clone[..], &[clean.as_os_str()]].concat())?;

        let base = format!("origin/{}", repo.base);
        let pushed = format!("refs/remotes/origin/{branch}");
        let find = ["rev-parse", "--verify", "--quiet", &pushed];
        let from = if start == Start::Base {
            base.clone()
        } else {
            match git(cx, &clean, &find) {
                Ok(_) => format!("origin/{branch}"),
                Err(WorkspaceError::Failed(_)) if start == Start::PushedOrBase => base.clone(),
                Err(WorkspaceError::Failed(_)) => {
                    let why = format!("원격에 작업 브랜치 {branch}가 없습니다");
                    return Err(WorkspaceError::Failed(why));
                }
                Err(e) => return Err(e),
            }
        };
        git(cx, &clean, &["checkout", "--quiet", "-B", &branch, &from])?;
        let base_sha = git(cx, &clean, &["rev-parse", &base])?;
        let fork_point = git(cx, &clean, &["merge-base", "HEAD", &base]).map_err(|e| match e {
            WorkspaceError::Failed(why) => WorkspaceError::Failed(format!(
                "작업 브랜치 {branch}와 {}의 갈림점을 찾지 못했습니다: {why}",
                repo.base
            )),
            e => e,
        })?;

        let config = read_config(cx, &clean, &base)?;
        let threat_model = read_threat_model(cx, &clean, &base, &config.threat_model)?;
        let protected = DEFAULT_PROTECTED.iter().map(|p| p.to_string());
        let protected = protected.chain(config.protected_paths.iter().cloned());
        let own = Some(config.threat_model.clone()).filter(|p| !p.is_empty());
        let protected = protected.chain(own).collect();

        let listed = git(cx, &clean, &["ls-tree", "-r", "--name-only", "-z", &base])?;
        let w = Workspace {
            tree: top.join("tree"),
            setup_dir: top.join("setup"),
            verify_dir: top.join("verify"),
            base: repo.base.clone(),
            tracked: names(&listed).into_iter().collect(),
            setup_key: Some(String::new()),
            setup_input: HashMap::new(),
            setup_made: Vec::new(),
            clean,
            scratch,
            branch,
            base_sha,
            config,
            protected,
            threat_model,
            runner,
            fork_point,
        };
        copy_tree(&w.clean, &w.tree, &Copy::without_git())?;
        // 에이전트가 자기 변경을 git으로 볼 수 있게 사본에 새 저장소를 만든다. 이 뒤로 이 프로그램은 사본에서 git을 돌리지 않는다
        git(cx, &w.tree, &["init", "--quiet", "-b", &w.branch])?;
        git(cx, &w.tree, &["add", "-A"])?;
        let who = "user.name=factory";
        let mail = "user.email=factory@localhost";
        let mut commit = vec!["-c", who, "-c", mail, "commit", "--quiet"];
        commit.extend(["--allow-empty", "-m", "base"]);
        git(cx, &w.tree, &commit)?;
        Ok(w)
    }

    fn origin_base(&self) -> String {
        format!("origin/{}", self.base)
    }

    /// 사본의 지금 상태를 `clean`으로 가져와 스테이징하고, 갈림점 이후의 변경을 돌려준다.
    pub fn collect(&self, cx: &Cancel) -> Result<Collected> {
        for entry in entries(&self.clean)? {
            if entry.file_name() != ".git" {
                remove_all(&entry.path())?;
            }
        }
        copy_tree(&self.tree, &self.clean, &Copy::without_git())?;
        git(cx, &self.clean, &["add", "-A"])?;
        // 하위 저장소로 스테이징된 것이 있으면 멈춘다. 그 안의 파일은 diff에 보이지 않고,
        // 다음 git 명령이 그 저장소의 설정(fsmonitor 등)을 이 컴퓨터에서 실행할 수 있다
        let raw = self.staged(cx, &["--raw", "--no-renames"])?;
        let nested = |line: &&str| line.split_whitespace().nth(1) == Some("160000");
        if let Some(line) = raw.lines().find(nested) {
            return Err(WorkspaceError::Failed(format!(
                "작업 폴더에 하위 저장소가 생겼거나 바뀌었습니다: {line}"
            )));
        }
        let diff = self.staged(cx, DIFF)?;
        // --no-renames 없이는 이름을 바꾼 파일의 원래 경로가 빠져서, 보호 파일을 밖으로 옮긴 것을 못 본다
        let files = names(&self.staged(cx, &["--name-only", "--no-renames", "-z"])?);
        // 자식의 출력은 글로 바꿔 받는다. 이름이 바뀐 글이면 경로 규칙과 저널에 정확히 적을 수 없다
        if let Some(name) = files.iter().find(|n| n.contains('\u{FFFD}')) {
            return Err(WorkspaceError::Failed(format!(
                "이름이 UTF-8이 아닌 파일이 바뀌어 올릴 수 없습니다: {name}"
            )));
        }
        let since_head = ["diff", "--cached", "--name-only", "HEAD", "--"];
        let changed = !git(cx, &self.clean, &since_head)?.is_empty();
        Ok(Collected {
            diff,
            files,
            changed,
        })
    }

    /// `collect`가 스테이징한 변경의 diff이되, 이진 파일의 내용도 줄로 적는다. 비밀값 검사만 쓴다.
    /// git이 이진으로 보거나 속성(`-diff`)으로 가린 파일은 `Collected::diff`에 내용이 나오지 않는다.
    pub fn staged_text(&self, cx: &Cancel) -> Result<String> {
        self.staged(cx, &[DIFF, &["--text"]].concat())
    }

    /// 갈림점 대비 스테이징된 변경이다.
    fn staged(&self, cx: &Cancel, options: &[&str]) -> Result<String> {
        let args = [&["diff", "--cached"], options, &[&self.fork_point, "--"]].concat();
        git(cx, &self.clean, &args)
    }

    /// `collect`가 스테이징한 변경에서 지우지 않은(더하거나 고친) 파일. 이름을 바꾼 파일은 새 이름만 들어간다.
    pub fn kept(&self, cx: &Cancel) -> Result<Vec<String>> {
        let options = ["--name-only", "-z", "--no-renames", "--diff-filter=d"];
        Ok(names(&self.staged(cx, &options)?))
    }

    /// `collect`가 스테이징한 변경을 셀 때 쓰는 파일. git이 이름 바꾸기로 알아본 것은 새 이름 하나로 들어간다.
    /// 보호 경로와 범위 검사는 원래 이름도 봐야 해서 `Collected::files`를 쓴다.
    pub fn counted(&self, cx: &Cancel) -> Result<Vec<String>> {
        let options = ["--name-only", "-z", "--find-renames"];
        Ok(names(&self.staged(cx, &options)?))
    }

    /// 바뀐 파일 가운데 보호 경로에 해당하는 것이다.
    pub fn protected_changes<'f>(&self, files: &'f [String]) -> Vec<&'f str> {
        inside(&Rules::new(&self.protected), files)
    }

    /// `sha` 뒤로 base에서 바뀐 파일이다. `sha`를 모르면 `None`이다.
    pub fn changed_since(&self, cx: &Cancel, sha: &str) -> Result<Option<Vec<String>>> {
        // 상태 파일에서 읽은 값이라 git의 옵션으로 읽힐 모양은 받지 않는다
        let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if !(7..=64).contains(&sha.len()) || !sha.bytes().all(hex) {
            return Ok(None);
        }
        let commit = format!("{sha}^{{commit}}");
        match git(
            cx,
            &self.clean,
            &["rev-parse", "--verify", "--quiet", &commit],
        ) {
            Err(WorkspaceError::Failed(_)) => return Ok(None),
            known => known?,
        };
        let options = ["diff", "--name-only", "--no-renames", "-z"];
        let base = self.origin_base();
        let args = [&options[..], &[sha, &base, "--"]].concat();
        Ok(Some(names(&git(cx, &self.clean, &args)?)))
    }

    /// 에이전트가 삭제 표시로 알린 파일 하나를 `tree`에서 지운다. `collect` 전에 부른다.
    /// 지우지 않는 것: 절대 경로, 작업 폴더를 벗어나는 경로, `.git` 아래, 링크를 따라 작업 폴더 밖이나 `.git`에 닿는 경로,
    /// 없는 파일, 디렉터리, 일반 파일이 아닌 것(심볼릭 링크 자체 포함).
    pub fn delete(&self, path: &str) -> Result<()> {
        let refuse = |why| Err(WorkspaceError::Refused(why));
        if path.is_empty() {
            return refuse("경로가 비어 있음");
        }
        if path.starts_with('/') {
            return refuse("절대 경로는 지우지 않음");
        }
        let Some(path) = lexical(Path::new(path)) else {
            return refuse("작업 폴더를 벗어나는 경로");
        };
        if under_git(&path) {
            return refuse(UNDER_GIT);
        }
        let root = fs::canonicalize(&self.tree).map_err(failed("lstat", &self.tree))?;
        let Some(name) = path.file_name() else {
            return refuse(A_FOLDER);
        };
        // 마지막 이름을 뺀 폴더까지만 링크를 따라가 실제 위치를 본다. 마지막 이름은 따라가지 않는다
        let folder = path.parent().unwrap_or(Path::new(""));
        let Ok(dir) = fs::canonicalize(root.join(folder)) else {
            return refuse(unresolved_reason(&root, folder));
        };
        let Ok(resolved) = dir.strip_prefix(&root) else {
            return refuse(OUTSIDE_LINK);
        };
        if under_git(resolved) {
            return refuse(UNDER_GIT);
        }
        let target = dir.join(name);
        let kind = match fs::symlink_metadata(&target) {
            Ok(info) => info.file_type(),
            Err(e) if e.kind() == ErrorKind::NotFound => return refuse(MISSING),
            Err(_) => return refuse(UNREADABLE),
        };
        if kind.is_dir() {
            return refuse(A_FOLDER);
        }
        if !kind.is_file() {
            return refuse("일반 파일이 아님");
        }
        fs::remove_file(&target).or_else(|_| refuse("지우지 못함"))
    }

    /// 리뷰어가 돌 폴더와 그 컨테이너의 HOME을 비우고 폴더 경로를 돌려준다. 리뷰 한 번마다 불러,
    /// 앞 리뷰어가 남긴 파일, 설정, 기록을 다음 리뷰어가 보지 않게 한다.
    pub fn empty_scratch(&self) -> Result<&Path> {
        remove_all(&self.scratch)?;
        remove_all(&home_dir(&self.scratch))?;
        make_dir(&self.scratch)?;
        Ok(&self.scratch)
    }

    /// 레포가 정한 명령을 하나씩 돌리고 첫 실패에서 멈춘다.
    fn run_all(&self, cx: &Cancel, dir: &Path, phase: Phase, commands: &[String]) -> Result<Ran3> {
        let mut all = String::new();
        for command in commands {
            let ran = run_command(self.runner, cx, dir, phase, command);
            let ran = ran.map_err(|error| WorkspaceError::Command {
                command: command.clone(),
                error,
            })?;
            if ran.code != 0 {
                return Ok(Ran3 {
                    ok: false,
                    failed: command.clone(),
                    output: ran.output,
                });
            }
            all.push_str(&format!("$ {command}\n{}", ran.output));
        }
        Ok(Ran3 {
            ok: true,
            failed: String::new(),
            output: all,
        })
    }

    /// 점검 하나를 돌린다. 바깥 접속이 필요한 점검만 네트워크가 열린 단계로 돌린다.
    pub fn run_check(&self, cx: &Cancel, c: &Check) -> Result<Ran3> {
        let phase = if c.network {
            Phase::Setup
        } else {
            Phase::Verify
        };
        self.run_all(cx, &self.tree, phase, std::slice::from_ref(&c.run))
    }

    /// 링크를 따라간 `tree`의 경로가 다르면 그것이다. 그 경로로 찍는 도구가 있다(macOS의 임시 폴더).
    pub fn resolved_tree(&self) -> Option<String> {
        let resolved = fs::canonicalize(&self.tree).ok()?;
        (resolved != self.tree).then(|| resolved.to_string_lossy().into_owned())
    }

    /// 준비 명령(의존성 받기 등)을 돌린다. 이 단계에서만 네트워크가 열린다.
    /// 끝나면 준비 명령이 만든 것과 홈 폴더를 `tree` 쪽으로 옮긴다. 준비 폴더는 에이전트가 손대지 못한 채 남고, 검증이 이것을 쓴다.
    pub fn run_setup(&mut self, cx: &Cancel) -> Result<Ran3> {
        self.setup_with(cx, &[])
    }

    /// 올릴 내용이 의존성 선언 파일(`refresh_setup_on`)을 바꿨으면 준비 명령을 다시 돌린다.
    /// 준비 폴더는 base의 파일에 그 선언 파일들만 얹어 새로 만든다. 에이전트가 고친 다른 파일은 들어가지 않는다.
    /// 준비 명령이 선언 파일을 다시 썼으면(잠금 파일 등) 그것을 에이전트의 폴더로 가져와 올릴 내용에 넣는다.
    /// 네트워크가 닫힌 에이전트는 잠금 파일을 만들 수 없기 때문이다.
    /// `collect` 뒤에 부르고 `files`는 `Collected::files`다.
    pub fn refresh_setup(&mut self, cx: &Cancel, files: &[String]) -> Result<Refreshed> {
        let (declared, key) = self.declared(cx, files)?;
        if self.setup_key.as_ref() == Some(&key) {
            return Ok(Refreshed::NotNeeded);
        }
        // 아래가 실패하면 준비 폴더가 어중간하다
        self.setup_key = None;
        remove_all(&self.setup_dir)?;
        remove_all(&home_dir(&self.setup_dir))?;
        let ran = self.setup_with(cx, &declared)?;
        if !ran.ok {
            return Ok(Refreshed::Failed(ran));
        }
        self.take_rewritten(declared)?;
        let collected = self.collect(cx)?;
        self.setup_key = Some(self.declared(cx, &collected.files)?.1);
        Ok(Refreshed::Done(collected))
    }

    /// 올릴 내용의 의존성 선언 파일이 마지막으로 준비 명령을 돌린 때와 다른지다. `collect` 뒤에 부른다.
    pub fn setup_stale(&self, cx: &Cancel, files: &[String]) -> Result<bool> {
        let (_, key) = self.declared(cx, files)?;
        Ok(self.setup_key.as_ref() != Some(&key))
    }

    /// `files` 가운데 의존성 선언 파일과, 그 내용을 대표하는 값이다. 선언 파일이 base와 같으면 값은 비어 있다.
    fn declared(&self, cx: &Cancel, files: &[String]) -> Result<(Vec<String>, String)> {
        let declared = inside(&Rules::new(&self.config.refresh_setup_on), files);
        if declared.is_empty() {
            return Ok((Vec::new(), String::new()));
        }
        // 이름은 에이전트가 정한다. --literal-pathspecs 없이는 `:!`, `:(…)`로 시작하는 이름을 git이 경로 표기로 읽는다
        let options = ["--literal-pathspecs", "ls-files", "--stage", "-z", "--"];
        let staged = git(cx, &self.clean, &[&options[..], &declared[..]].concat())?;
        if let Some(line) = staged.split('\0').find(|l| l.starts_with("120000 ")) {
            return Err(WorkspaceError::Failed(format!(
                "의존성 선언 파일이 심볼릭 링크입니다: {line}"
            )));
        }
        let entries = staged.split('\0').filter_map(|l| l.split_once('\t'));
        let listed: HashSet<&str> = entries.map(|(_, name)| name).collect();
        let options = ["--name-only", "-z", "--no-renames", "--diff-filter=D"];
        let deleted = names(&self.staged(cx, &options)?);
        // 링크인지 보지 못한 파일이 남으면 안 된다
        let unseen = |n: &&&str| !listed.contains(**n) && !deleted.iter().any(|d| d == **n);
        if let Some(name) = declared.iter().find(unseen) {
            return Err(WorkspaceError::Failed(format!(
                "의존성 선언 파일 {name}이 스테이징된 목록에 없습니다"
            )));
        }
        // 지워진 파일은 staged에 없으므로 이름도 넣는다
        let key = format!("{}\n{staged}", declared.join("\n"));
        Ok((declared.into_iter().map(str::to_string).collect(), key))
    }

    /// `declared`에 base가 관리하는 선언 파일을 더한 이름들이다.
    fn with_base_declared(&self, mut declared: Vec<String>) -> Vec<String> {
        let rules = Rules::new(&self.config.refresh_setup_on);
        let tracked: Vec<String> = self.tracked.iter().cloned().collect();
        let base = inside(&rules, &tracked).into_iter().map(str::to_string);
        declared.extend(base);
        declared.sort();
        declared.dedup();
        declared
    }

    /// 준비 명령이 다시 쓴 선언 파일을 준비 폴더에서 에이전트의 폴더로 가져온다.
    /// 보는 것은 base에 있던 선언 파일과 에이전트가 바꾼 선언 파일뿐이다. 받아 온 의존성 안에 있는 같은 이름의 파일은 보지 않는다.
    /// 준비 명령이 손대지 않은 파일은 가져오지 않는다. 재작업에서 base가 앞으로 갔으면 준비 폴더의 base 파일이
    /// 작업 브랜치의 것과 달라, 남이 base에서 바꾼 잠금 파일이 이 일감의 변경으로 들어온다.
    fn take_rewritten(&self, declared: Vec<String>) -> Result<()> {
        for name in self.with_base_declared(declared) {
            let (want, perm) = match read_plain(&self.setup_dir, &name)? {
                Plain::File(want, perm) => (want, perm),
                // base에 처음부터 링크인 파일은 setup_input에 없다. 있었으면 준비 명령이 링크로 바꾼 것이다
                Plain::Link if self.setup_input.contains_key(&name) => {
                    return Err(WorkspaceError::Failed(format!(
                        "의존성 선언 파일 {name}이 심볼릭 링크로 바뀌었습니다"
                    )));
                }
                // 준비 명령이 지웠거나 파일이 아닌 것으로 바꿨으면 에이전트의 것을 둔다
                Plain::Link | Plain::Absent => continue,
                Plain::Unreadable(e) => return Err(failed("open", &self.setup_dir.join(&name))(e)),
            };
            if self.setup_input.get(&name) == Some(&want) {
                continue;
            }
            if fs::read(self.tree.join(&name)).is_ok_and(|have| have == want) {
                continue;
            }
            replace_file(&self.tree, &name, &want, perm)?;
        }
        Ok(())
    }

    /// 준비 폴더를 base의 파일에 `overlay`(올릴 내용의 파일)만 얹어 만들고 준비 명령을 돌린다.
    fn setup_with(&mut self, cx: &Cancel, overlay: &[String]) -> Result<Ran3> {
        self.export_base(cx, &self.setup_dir)?;
        self.overlay_staged(cx, &self.setup_dir, overlay, true)?;
        self.setup_input.clear();
        for name in self.with_base_declared(overlay.to_vec()) {
            // 읽을 수 없는 선언 파일은 견줄 것이 없다. 준비 명령이 쓴 것이면 가져온다
            if let Plain::File(before, _) = read_plain(&self.setup_dir, &name)? {
                self.setup_input.insert(name, before);
            }
        }
        let ran = self.run_all(cx, &self.setup_dir, Phase::Setup, &self.config.setup)?;
        if !ran.ok {
            return Ok(ran);
        }
        // 지난 준비가 옮긴 것을 지워야 다시 받은 의존성이 에이전트의 폴더에 들어간다. 그대로 두면 아래 복사가 덮어쓰지 않는다
        self.drop_setup_made()?;
        let mut made = Vec::new();
        self.made_by_setup()
            .list(&self.setup_dir, Path::new(""), &mut made)?;
        self.setup_made = made;
        copy_tree(&self.setup_dir, &self.tree, &self.made_by_setup())?;
        copy_home(&self.setup_dir, &self.tree)?;
        Ok(ran)
    }

    /// 지난 준비가 에이전트의 폴더로 옮긴 파일을 지운다. 에이전트가 가는 길을 심볼릭 링크나 파일로 바꿔 둔 경로는
    /// 폴더 밖을 지울 수 있으므로 건너뛴다. 이미 없거나 폴더로 바뀐 것도 건너뛴다.
    fn drop_setup_made(&self) -> Result<()> {
        for made in &self.setup_made {
            let Some(target) = through_folders(&self.tree, made) else {
                continue;
            };
            if fs::symlink_metadata(&target).is_ok_and(|info| !info.is_dir()) {
                fs::remove_file(&target).map_err(failed("remove", &target))?;
            }
        }
        Ok(())
    }

    /// 준비 폴더에서 준비 명령이 만든 것만 옮기는 방법이다. base의 파일은 옮기지 않고, 받는 쪽에 이미 있는 것은 덮어쓰지 않는다.
    /// 그래서 작업 브랜치가 고치거나 지운 base의 파일이 준비 폴더의 것으로 되돌아가지 않는다.
    fn made_by_setup(&self) -> Copy<'_> {
        Copy {
            skip_git: true,
            skip: Some(&self.tracked),
            keep_existing: true,
        }
    }

    /// base 커밋의 파일을 `dir`에 꺼낸다. 인덱스를 따로 써서 `clean`에 스테이징된 내용은 건드리지 않는다.
    fn export_base(&self, cx: &Cancel, dir: &Path) -> Result<()> {
        let index = self.clean.with_extension("index");
        let run = |args: &[&OsStr]| {
            let ended = git::run_index(cx, &self.clean, &index, args);
            ended.map_err(|e| git_error(cx, e))
        };
        let exported = run(&["read-tree".as_ref(), self.origin_base().as_ref()])
            .and_then(|_| run(&["checkout-index".as_ref(), "--all".as_ref(), &prefix(dir)]))
            // base에 파일이 하나도 없을 때
            .and_then(|_| make_dir(dir));
        after_cleanup(exported, remove_all(&index))
    }

    /// base의 파일만 꺼낸 새 폴더를 만든다. 명세 검사 세션이 여기서 돈다.
    /// 구현 에이전트의 `tree`와 다른 폴더라 그 세션이 파일을 고쳐도 구현에 들어가지 않는다. 다 쓰면 부른 쪽이 지운다.
    pub fn spec_tree(&self, cx: &Cancel) -> Result<PathBuf> {
        let dir = self.clean.with_file_name("spec");
        remove_all(&dir)?;
        self.export_base(cx, &dir)?;
        Ok(dir)
    }

    /// base의 파일을 꺼내 둔 `dir`에 올릴 내용의 파일 몇 개를 덮어쓴다.
    /// 올릴 내용에서 지워진 파일은 `remove_deleted`일 때 `dir`에서도 지운다.
    fn overlay_staged(
        &self,
        cx: &Cancel,
        dir: &Path,
        files: &[String],
        remove_deleted: bool,
    ) -> Result<()> {
        // 에이전트가 폴더를 링크로 바꿨으면 링크 너머에 같은 이름이 있어도 지워진 파일이다
        let staged = |f: &&String| {
            let at = through_folders(&self.clean, Path::new(f));
            at.is_some_and(|at| fs::symlink_metadata(at).is_ok())
        };
        let (present, deleted): (Vec<&String>, Vec<&String>) = files.iter().partition(staged);
        for f in deleted.iter().filter(|_| remove_deleted) {
            let target = dir.join(f);
            unless_missing(fs::remove_file(&target)).map_err(failed("remove", &target))?;
        }
        if present.is_empty() {
            return Ok(());
        }
        let dir = prefix(dir);
        let mut args: Vec<&OsStr> = vec!["--literal-pathspecs".as_ref()];
        args.extend([OsStr::new("checkout-index"), OsStr::new("--force")]);
        args.extend([&dir, OsStr::new("--")]);
        args.extend(present.into_iter().map(OsStr::new));
        git(cx, &self.clean, &args).map(drop)
    }

    /// 검증 명령을 하나씩 돌리고 첫 실패에서 멈춘다. 통과 여부는 이 프로그램이 받은 종료 코드로만 정한다.
    /// `collect` 뒤에 부른다. 에이전트가 `.gitignore`에 걸리는 파일이나 홈 폴더의 도구 설정을 바꿔도 검증 폴더에는 들어오지 않는다.
    pub fn run_verify(&self, cx: &Cancel) -> Result<Ran3> {
        self.fresh_verify_dir()?;
        // clean의 작업 폴더에는 .gitignore에 걸려 올라가지 않는 파일도 있다. 스테이징된 것만 꺼낸다
        let dir = prefix(&self.verify_dir);
        let args: [&OsStr; 3] = ["checkout-index".as_ref(), "--all".as_ref(), &dir];
        git(cx, &self.clean, &args)?;
        self.verify(cx)
    }

    /// base의 코드에 올릴 내용의 파일 몇 개(바뀐 테스트)만 얹어 검증 명령을 돌린다.
    /// 결함을 고치는 일감에서, 새 테스트가 고치기 전의 코드에서 실패하는지 보는 데 쓴다. `collect` 뒤에 부른다.
    pub fn run_verify_on_base(&self, cx: &Cancel, overlay: &[String]) -> Result<Ran3> {
        self.fresh_verify_dir()?;
        self.export_base(cx, &self.verify_dir)?;
        // 지워진 테스트는 base의 것을 그대로 둔다
        self.overlay_staged(cx, &self.verify_dir, overlay, false)?;
        self.verify(cx)
    }

    fn fresh_verify_dir(&self) -> Result<()> {
        remove_all(&self.verify_dir)?;
        remove_all(&home_dir(&self.verify_dir))
    }

    /// 소스를 채운 검증 폴더에 준비 명령이 만든 것을 더하고 검증 명령을 돌린다.
    fn verify(&self, cx: &Cancel) -> Result<Ran3> {
        copy_tree(&self.setup_dir, &self.verify_dir, &self.made_by_setup())?;
        copy_home(&self.setup_dir, &self.verify_dir)?;
        self.run_all(cx, &self.verify_dir, Phase::Verify, &self.config.verify)
    }

    /// 스테이징된 변경을 커밋해 원격에 작업 브랜치로 올리고 그 커밋의 SHA를 돌려준다.
    pub fn commit_and_push(&self, cx: &Cancel, message: &Masked) -> Result<String> {
        let commit = ["commit", "--quiet", "-m", message.as_str()];
        git(cx, &self.clean, &commit)?;
        let sha = git(cx, &self.clean, &["rev-parse", "HEAD"])?;
        let push = ["push", "--quiet", "--", "origin", &self.branch];
        git(cx, &self.clean, &push)?;
        Ok(sha)
    }
}

/// 레포가 정한 명령이나 재생 사례의 holdout 명령 하나를 돌린다. 셸은 여기서만 쓰고 명령의 글은 적힌 그대로다.
pub fn run_command(
    runner: &dyn Runner,
    cx: &Cancel,
    dir: &Path,
    phase: Phase,
    command: &str,
) -> std::result::Result<Ran, RunnerError> {
    let argv = ["sh", "-c", command].map(String::from);
    runner.run(cx, dir, phase, &argv, "")
}

/// clone의 `rev` 커밋에서 대상 레포 설정을 읽고 확인한다. 파일이 정말 없을 때만 설정 오류다.
fn read_config(cx: &Cancel, clone: &Path, rev: &str) -> Result<RepoConfig> {
    let raw = match git(cx, clone, &["show", &format!("{rev}:{CONFIG_PATH}")]) {
        Err(e @ WorkspaceError::Failed(_)) => {
            let list = ["ls-tree", "--name-only", rev, "--", CONFIG_PATH];
            return Err(match git(cx, clone, &list) {
                Ok(listed) if listed.is_empty() => WorkspaceError::Config(ConfigError::repo(
                    format!("{rev}에 {CONFIG_PATH} 파일이 없습니다"),
                )),
                Err(stopped @ WorkspaceError::Stopped { .. }) => stopped,
                _ => e,
            });
        }
        raw => raw?,
    };
    RepoConfig::parse(&raw).map_err(WorkspaceError::Config)
}

fn read_threat_model(cx: &Cancel, clone: &Path, rev: &str, path: &str) -> Result<String> {
    if path.is_empty() {
        return Ok(String::new());
    }
    let wrong = |why: String| {
        let why = format!("{CONFIG_PATH}의 threat_model {path}{why}");
        Err(WorkspaceError::Config(ConfigError::repo(why)))
    };
    // 폴더나 심볼릭 링크도 git show가 글(목록, 링크 경로)을 내놓으므로 일반 파일인지 먼저 본다
    let entry = git(cx, clone, &["ls-tree", rev, "--", path])?;
    if !entry.starts_with("100") {
        return wrong(format!("가 {rev}에 일반 파일로 없습니다"));
    }
    let text = git(cx, clone, &["show", &format!("{rev}:{path}")])?;
    if text.len() > THREAT_MODEL_MAX {
        let size = text.len();
        return wrong(format!(
            "가 {size}바이트입니다 ({THREAT_MODEL_MAX}바이트까지)"
        ));
    }
    Ok(text)
}

/// 레포 base 브랜치의 설정에 적힌 `required_sections`다.
/// 일감 상태를 바꾸기 전에 거르려고 작업 폴더 없이 읽는다. `root` 아래에 레포를 얕게 받았다가 지운다.
pub fn required_sections(cx: &Cancel, repo: &RepoRef, root: &Path) -> Result<Vec<String>> {
    let tmp = root.join(format!("base-config-{}", unique()));
    make_dir(&tmp)?;
    let config = Peek::look(cx, &repo.url, Some(&repo.base), &tmp.join("repo"))
        .and_then(|peek| peek.config(cx));
    after_cleanup(config.map(|c| c.required_sections), remove_all(&tmp))
}

/// 레포의 브랜치 하나를 내용 없이 얕게 받아 온 것이다. 일감을 돌리기 전에 레포를 살펴볼 때 쓴다.
pub struct Peek {
    dir: PathBuf,
    pub branch: String,
}

impl Peek {
    /// 레포를 `dir`에 얕게 받는다. `base`가 없으면 레포의 기본 브랜치를 본다.
    pub fn look(cx: &Cancel, url: &str, base: Option<&str>, dir: &Path) -> Result<Peek> {
        let mut args = vec!["clone", "--quiet", "--depth", "1", "--no-checkout"];
        args.extend(base.into_iter().flat_map(|base| ["--branch", base]));
        args.extend(["--", url]);
        let mut args: Vec<&OsStr> = args.into_iter().map(OsStr::new).collect();
        args.push(dir.as_os_str());
        git(cx, dir.parent().unwrap_or(dir), &args)?;
        Ok(Peek {
            branch: git(cx, dir, &["rev-parse", "--abbrev-ref", "HEAD"])?,
            dir: dir.to_path_buf(),
        })
    }

    /// 그 브랜치의 대상 레포 설정이다. 없거나 잘못됐으면 설정 오류다.
    pub fn config(&self, cx: &Cancel) -> Result<RepoConfig> {
        read_config(cx, &self.dir, "HEAD")
    }

    /// 대상 레포 설정이 실행 환경에서 돌리는 셸 명령 글이다(준비, 검증, 점검 순).
    pub fn commands(&self, cx: &Cancel) -> Result<Vec<String>> {
        let config = self.config(cx)?;
        let checks = config.checks.into_iter().map(|c| c.run);
        let commands = config.setup.into_iter().chain(config.verify);
        Ok(commands.chain(checks).collect())
    }

    /// 레포 맨 위 폴더에 있는 이름들이다.
    pub fn root_files(&self, cx: &Cancel) -> Result<Vec<String>> {
        let list = ["ls-tree", "--name-only", "-z", "HEAD"];
        Ok(names(&git(cx, &self.dir, &list)?))
    }

    /// 그 브랜치의 파일 하나를 읽는다.
    pub fn file(&self, cx: &Cancel, name: &str) -> Result<String> {
        git(cx, &self.dir, &["show", &format!("HEAD:{name}")])
    }
}

const UNDER_GIT: &str = ".git 아래는 지우지 않음";
const A_FOLDER: &str = "디렉터리는 지우지 않음";
const OUTSIDE_LINK: &str = "심볼릭 링크를 따라 작업 폴더 밖을 가리키는 경로";
const MISSING: &str = "없는 파일";
const UNREADABLE: &str = "경로를 읽을 수 없음";

/// `.`과 `..`를 글로 푼다. 맨 위(상대 경로면 시작한 곳)보다 위로 가면 `None`이다. 절대 경로의 맨 위는 `/`다.
fn lexical(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !out.has_root() {
                    return None;
                }
            }
            part => out.push(part),
        }
    }
    Some(out)
}

/// macOS의 파일 시스템은 대소문자를 가리지 않아서 `.GIT`도 git에게는 저장소다.
fn is_git(name: &OsStr) -> bool {
    name.eq_ignore_ascii_case(".git")
}

fn under_git(path: &Path) -> bool {
    path.iter().any(is_git)
}

/// 폴더 경로 `folder`(`root` 기준)를 끝까지 따라갈 수 없을 때 그 까닭을 고른다.
/// 앞에서부터 한 단계씩 따라가, 없는 단계에 닿기 전에 작업 폴더 밖으로 나가면 없는 파일이 아니라 밖을 가리키는 경로로 본다.
/// 대상이 없는 링크는 적힌 대상 경로로 판단한다. 링크 하나는 한 번만 따라가고 그 횟수도 `MAX_LINK_HOPS`를 넘지 않는다.
fn unresolved_reason(root: &Path, folder: &Path) -> &'static str {
    let mut followed: HashSet<PathBuf> = HashSet::new();
    let mut at = root.to_path_buf(); // 링크를 다 따라간 실제 경로
    let mut left = folder.to_path_buf();
    loop {
        let mut parts = left.components();
        let Some(part) = parts.next() else {
            return MISSING;
        };
        let rest = parts.as_path().to_path_buf();
        let next = at.join(part);
        if let Ok(resolved) = fs::canonicalize(&next) {
            if !resolved.starts_with(root) {
                return OUTSIDE_LINK;
            }
            (at, left) = (resolved, rest);
            continue;
        }
        match fs::symlink_metadata(&next) {
            Err(e) if e.kind() == ErrorKind::NotFound => return MISSING,
            Ok(info) if info.is_symlink() => {}
            // 읽지 못하거나, 있는데 따라갈 수 없는 단계 (권한 등)
            _ => return UNREADABLE,
        }
        if followed.contains(&next) {
            return "순환하는 심볼릭 링크를 지나는 경로";
        }
        if followed.len() >= MAX_LINK_HOPS {
            return "심볼릭 링크가 너무 길게 이어지는 경로";
        }
        let Ok(target) = fs::read_link(&next) else {
            return UNREADABLE;
        };
        followed.insert(next);
        // 링크 자리에 그 대상 경로를 넣고 작업 폴더 맨 위에서부터 다시 따라간다
        let target = lexical(&at.join(target)).unwrap_or_default();
        let Ok(within) = target.strip_prefix(root) else {
            return OUTSIDE_LINK;
        };
        left = within.join(rest);
        at = root.to_path_buf();
    }
}

fn make_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).map_err(failed("mkdir", dir))
}

fn entries(dir: &Path) -> Result<Vec<DirEntry>> {
    let read = fs::read_dir(dir).and_then(|entries| entries.collect());
    read.map_err(failed("open", dir))
}

fn unless_missing(done: io::Result<()>) -> io::Result<()> {
    match done {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// `root` 바로 아래에 있는 폴더의 이름이다. 이름순이고 링크는 빠진다. `root`가 없으면 비어 있다.
pub fn folders(root: &Path) -> Result<Vec<String>> {
    if matches!(root.try_exists(), Ok(false)) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in entries(root)? {
        let kind = entry.file_type().map_err(failed("lstat", &entry.path()))?;
        if kind.is_dir() {
            // 일감의 폴더 이름은 ASCII라 글로 바꿀 수 없는 이름은 일감의 것이 아니다
            out.extend(entry.file_name().into_string().ok());
        }
    }
    out.sort();
    Ok(out)
}

/// 쓰기 권한이 없는 폴더가 섞인 트리도 지운다. 준비 명령이 읽기 전용 폴더를 남기기도 한다(`go mod download`).
/// 심볼릭 링크는 따라가지 않고 링크만 지운다. 없는 경로는 오류가 아니다.
pub fn remove_all(root: &Path) -> Result<()> {
    let removed = match fs::symlink_metadata(root) {
        Ok(info) if info.is_dir() => {
            unlock(root)?;
            fs::remove_dir_all(root)
        }
        Ok(_) => fs::remove_file(root),
        Err(e) => Err(e),
    };
    unless_missing(removed).map_err(failed("remove", root))
}

fn unlock(dir: &Path) -> Result<()> {
    let open = Permissions::from_mode(0o755);
    fs::set_permissions(dir, open).map_err(failed("chmod", dir))?;
    for entry in entries(dir)? {
        let path = entry.path();
        if entry.file_type().map_err(failed("lstat", &path))?.is_dir() {
            unlock(&path)?;
        }
    }
    Ok(())
}

/// 폴더를 옮기는 방법이다.
struct Copy<'a> {
    /// 이름이 `.git`인 것을 깊이와 상관없이 뺀다. 에이전트가 하위 폴더에 저장소를 만들어 두면
    /// 이 프로그램의 git 명령이 그 저장소의 설정(fsmonitor 등)에 적힌 명령을 이 컴퓨터에서 실행하게 된다
    skip_git: bool,
    /// 옮기지 않을 상대 경로
    skip: Option<&'a HashSet<String>>,
    /// 받는 쪽에 이미 있는 것은 그대로 둔다. 거짓이면 지우고 새로 쓴다
    keep_existing: bool,
}

impl Copy<'_> {
    fn without_git() -> Copy<'static> {
        Copy {
            skip_git: true,
            skip: None,
            keep_existing: false,
        }
    }

    fn skips(&self, path: &Path) -> bool {
        let listed = |skip: &HashSet<String>| skip.contains(&*path.to_string_lossy());
        (self.skip_git && path.file_name().is_some_and(is_git)) || self.skip.is_some_and(listed)
    }

    /// 옮길 파일과 링크의 상대 경로를 모은다. 받는 쪽에 이미 있는지는 보지 않는다.
    fn list(&self, from: &Path, at: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for entry in entries(&from.join(at))? {
            let path = at.join(entry.file_name());
            if self.skips(&path) {
                continue;
            }
            let kind = entry.file_type();
            if kind.map_err(failed("lstat", &entry.path()))?.is_dir() {
                self.list(from, &path, out)?;
            } else {
                out.push(path);
            }
        }
        Ok(())
    }

    /// `from` 아래 폴더 `at`의 안을 `to`로 옮긴다. `to` 아래의 같은 폴더는 이미 있다.
    fn folder(&self, from: &Path, to: &Path, at: &Path) -> Result<()> {
        for entry in entries(&from.join(at))? {
            let path = at.join(entry.file_name());
            if self.skips(&path) {
                continue;
            }
            let (source, target) = (entry.path(), to.join(&path));
            let kind = entry.file_type().map_err(failed("lstat", &source))?;
            let mut exists = false;
            if let Ok(there) = fs::symlink_metadata(&target) {
                exists = there.is_dir() && kind.is_dir();
                if !exists && self.keep_existing {
                    continue;
                }
                if !exists {
                    // 있는 링크를 따라가 받는 폴더 밖에 쓰지 않게 한다
                    remove_all(&target)?;
                }
            }
            if kind.is_dir() {
                if !exists {
                    fs::create_dir(&target).map_err(failed("mkdir", &target))?;
                }
                self.folder(from, to, &path)?;
            } else if kind.is_symlink() {
                let link = fs::read_link(&source).map_err(failed("readlink", &source))?;
                symlink(link, &target).map_err(failed("symlink", &target))?;
            } else if kind.is_file() {
                let copied = reflink_copy::reflink_or_copy(&source, &target);
                copied.map_err(failed("copy", &source))?;
            }
            // 소켓·장치 파일 등은 옮기지 않는다
        }
        Ok(())
    }
}

/// 폴더 자리에 놓인 심볼릭 링크를 따라가지 않게 한다.
fn real_folder(dir: &Path) -> Result<()> {
    let info = fs::symlink_metadata(dir).map_err(failed("lstat", dir))?;
    if info.is_dir() {
        return Ok(());
    }
    let dir = dir.display();
    Err(WorkspaceError::Failed(format!("{dir}: 폴더가 아닙니다")))
}

/// `from`의 파일을 `to`로 옮긴다. 심볼릭 링크는 따라가지 않고 링크 그대로 옮긴다.
fn copy_tree(from: &Path, to: &Path, how: &Copy) -> Result<()> {
    real_folder(from)?;
    make_dir(to)?;
    real_folder(to)?;
    how.folder(from, to, Path::new(""))
}

/// 준비 명령이 쓴 홈 폴더를 `to`의 홈 폴더로 옮긴다. 컨테이너를 쓰지 않으면 홈 폴더가 없다.
fn copy_home(from: &Path, to: &Path) -> Result<()> {
    let (from, to) = (home_dir(from), home_dir(to));
    if fs::symlink_metadata(&from).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
        return Ok(());
    }
    let how = Copy {
        skip_git: false,
        skip: None,
        keep_existing: false,
    };
    copy_tree(&from, &to, &how)
}

/// `root` 아래 `path`의 실제 자리다. 가는 길에 폴더가 아닌 것(심볼릭 링크 포함)이 있으면 `None`이다.
fn through_folders(root: &Path, path: &Path) -> Option<PathBuf> {
    let mut at = root.to_path_buf();
    for part in path.parent()?.iter() {
        at.push(part);
        if !fs::symlink_metadata(&at).is_ok_and(|info| info.is_dir()) {
            return None;
        }
    }
    Some(at.join(path.file_name()?))
}

/// `read_plain`이 본 자리다.
enum Plain {
    File(Vec<u8>, Permissions),
    /// 없거나 일반 파일이 아님
    Absent,
    /// 파일 자리에 심볼릭 링크가 있음
    Link,
    Unreadable(io::Error),
}

/// `root` 아래 `name`의 일반 파일을 링크를 따라가지 않고 읽는다. `root`는 네트워크가 열린 준비 명령이 쓰던 폴더라서,
/// 링크를 따라가면 폴더 밖의 파일이 에이전트의 폴더로 들어온다. 가는 길의 폴더가 링크면 오류다.
fn read_plain(root: &Path, name: &str) -> Result<Plain> {
    let mut at = root.to_path_buf();
    let mut parts = name.split('/').peekable();
    while let Some(part) = parts.next() {
        at.push(part);
        if parts.peek().is_none() {
            break;
        }
        match fs::symlink_metadata(&at) {
            Ok(info) if info.is_symlink() => {
                return Err(WorkspaceError::Failed(format!(
                    "의존성 선언 파일 {name}의 가는 길에 심볼릭 링크가 있습니다"
                )));
            }
            Ok(info) if info.is_dir() => {}
            Ok(_) => return Ok(Plain::Absent),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Plain::Absent),
            Err(e) => return Err(failed("lstat", &at)(e)),
        }
    }
    // NONBLOCK은 이름이 FIFO로 바뀌었을 때 열다가 멈추지 않게 한다
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut how = OpenOptions::new();
    let how = how.read(true).custom_flags(flags.bits() as i32);
    let read = how.open(&at).and_then(|mut file| {
        let info = file.metadata()?;
        if !info.is_file() {
            return Ok(Plain::Absent);
        }
        let mut content = Vec::new();
        file.read_to_end(&mut content)?;
        Ok(Plain::File(content, info.permissions()))
    });
    Ok(read.unwrap_or_else(|e| match fs::symlink_metadata(&at) {
        _ if e.raw_os_error() == Some(Errno::LOOP.raw_os_error()) => Plain::Link,
        _ if e.kind() == ErrorKind::NotFound => Plain::Absent,
        Ok(info) if !info.is_file() => Plain::Absent,
        _ => Plain::Unreadable(e),
    }))
}

/// `root` 아래 `name` 자리에 새 파일을 쓴다. `root`는 에이전트가 쓰던 폴더라서, 가는 길에 심볼릭 링크가 있으면 쓰지 않고
/// 그 자리에 링크가 있으면 링크를 지우고 쓴다.
fn replace_file(root: &Path, name: &str, content: &[u8], perm: Permissions) -> Result<()> {
    let Some(target) = through_folders(root, Path::new(name)) else {
        return Err(WorkspaceError::Failed(format!(
            "의존성 선언 파일 {name}의 폴더가 폴더가 아닙니다"
        )));
    };
    unless_missing(fs::remove_file(&target)).map_err(failed("remove", &target))?;
    let mut new = OpenOptions::new();
    let new = new.write(true).create_new(true).mode(perm.mode() & 0o777);
    let written = new.open(&target).and_then(|mut to| to.write_all(content));
    written.map_err(failed("open", &target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::runner::Host;

    /// 같은 신호를 받은 git이 먼저 스스로 끝나도 실패가 아니라 멈춤이다. 바깥에서는 이 순서를 만들 수 없어 여기서 본다.
    #[test]
    fn a_git_that_failed_while_stopping_is_stopped() {
        let failed = || CallError::Failed {
            message: "git push: signal: interrupt: ".into(),
            output: String::new(),
        };
        let cx = Cancel::new();
        assert!(git_error(&cx, failed()).stopped().is_none());
        cx.stop();
        assert_eq!(git_error(&cx, failed()).stopped(), Some(Stop::Signal));
    }

    /// 준비 명령 전의 내용을 적는 읽기도 링크를 따라가지 않는다. 지금 흐름에서는 명령 전의 준비 폴더에 링크가 놓일 길이 없어
    /// 준비 폴더에 직접 놓고 본다. Go `TestSetupWith_StopsAtLinkedFolderBeforeSetup`.
    #[test]
    fn a_linked_folder_before_setup_stops_the_read() {
        let dir = std::env::temp_dir().join(format!("factory-setup-link-{}", unique()));
        let (source, outside) = (dir.join("source"), dir.join("outside"));
        for made in [&source, &outside] {
            fs::create_dir_all(made).unwrap();
        }
        let config = "verify:\n  - \"true\"\nrefresh_setup_on: [package.json]\n";
        fs::write(source.join(CONFIG_PATH), config).unwrap();
        let cx = Cancel::new();
        let commit = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        let commit = [&commit[..], &["commit", "--quiet", "-m", "init"]].concat();
        for args in [
            vec!["init", "--quiet", "-b", "main"],
            vec!["add", "-A"],
            commit,
        ] {
            git(&cx, &source, &args).unwrap();
        }
        let repo = RepoRef {
            url: source.to_string_lossy().into_owned(),
            base: "main".into(),
        };
        let host = Host::default();
        let mut w = Workspace::prepare(&cx, &host, &repo, &dir.join("work"), "s", false).unwrap();
        fs::write(outside.join("package.json"), "밖의 내용\n").unwrap();
        fs::create_dir_all(&w.setup_dir).unwrap();
        symlink(&outside, w.setup_dir.join("web")).unwrap();
        w.tracked.insert("web/package.json".into());
        let e = w.run_setup(&cx).unwrap_err().to_string();
        assert!(e.contains("가는 길에 심볼릭 링크"), "{e}");
        remove_all(&dir).unwrap();
    }

    /// 치우기의 실패는 앞선 오류의 종류를 바꾸지 않고 글에 붙는다.
    #[test]
    fn cleanup_failures_are_added_to_the_first_error() {
        let left = || Err(WorkspaceError::Failed("remove x".into()));
        let config = WorkspaceError::Config(ConfigError::repo("틀림"));
        let stopped = WorkspaceError::Stopped {
            why: Stop::Deadline,
            leftover: String::new(),
        };
        for (first, want) in [
            (config, "대상 레포 설정 오류: 틀림; remove x"),
            (stopped, "context deadline exceeded; remove x"),
            (WorkspaceError::Failed("a".into()), "a; remove x"),
        ] {
            let kind = std::mem::discriminant(&first);
            let got = after_cleanup::<()>(Err(first), left()).unwrap_err();
            assert_eq!(std::mem::discriminant(&got), kind);
            assert_eq!(got.to_string(), want);
        }
        assert_eq!(after_cleanup(Ok(1), left()), left().map(|()| 1));
        assert_eq!(after_cleanup(Ok(1), Ok(())), Ok(1));
    }
}
