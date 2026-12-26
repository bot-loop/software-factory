//! 재생이 만지는 파일과 git: 사례 폴더, 문맥 페이지, 재생용 프로젝트 폴더, holdout 얹기, 결과 CSV.
//!
//! 쓰는 곳은 부른 쪽이 준 재생용 폴더와 결과 CSV뿐이다. 사례와 문맥 폴더는 읽기만 한다.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions as InsideOptions, OpenOptionsExt as _};
use gocompat::gofmt::{csv_record, errno_text};
use unicode_normalization::UnicodeNormalization;

use super::host::absolute;
use super::proc::{self, EnvPlan, ProcError, Program, Spawn, Streams};
use super::workspace::remove_all;
use super::{failed, make_dir, read_file, write_file};
use crate::judge::address::strip_userinfo;
use crate::roles::{Cancel, RoleError};

type Result<T> = std::result::Result<T, RoleError>;

fn local(why: impl Into<String>) -> RoleError {
    RoleError::Local(why.into())
}

// --- 사례 ---

/// `dir` 바로 아래의 사례 폴더 이름이다. 이름순이고 점으로 시작하는 폴더와 링크는 뺀다.
pub fn case_dirs(dir: &Path) -> Result<Vec<OsString>> {
    let mut names = entries(dir)?;
    names.retain(|(name, kind)| *kind == Kind::Dir && !name.as_bytes().starts_with(b"."));
    Ok(names.into_iter().map(|(name, _)| name).collect())
}

/// 사례 폴더의 `case.yaml`이다. 읽지 못하면 test 사례인지 알 수 없으므로 오류에 경로를 넣지 않는다.
pub fn read_case(dir: &Path) -> Result<Vec<u8>> {
    fs::read(dir.join("case.yaml")).map_err(|e| {
        let why = e.raw_os_error().and_then(errno_text);
        let why = why.map_or_else(|| e.kind().to_string(), String::from);
        local(format!("사례 하나의 case.yaml을 읽지 못했습니다: {why}"))
    })
}

pub fn read_task(dir: &Path) -> Result<Vec<u8>> {
    read_file(&dir.join("task.md"))
}

/// 사례의 `holdout/` 파일마다 그 폴더에서 센 경로와 내용이다. 폴더가 없으면 빈 목록이다.
pub fn holdout_files(dir: &Path) -> Result<Vec<(PathBuf, Vec<u8>)>> {
    let root = dir.join("holdout");
    if !has_holdout_entry(&root) {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for (path, kind) in walk(&root)? {
        match kind {
            Kind::Dir => {}
            Kind::File if path == Path::new(".") => files.push((path, read_file(&root)?)),
            Kind::File => {
                let raw = read_file(&root.join(&path))?;
                files.push((path, raw));
            }
            Kind::Other => {
                let path = path.display();
                return Err(local(format!("holdout/{path}: 보통 파일이 아닙니다")));
            }
        }
    }
    Ok(files)
}

fn has_holdout_entry(root: &Path) -> bool {
    !fs::symlink_metadata(root).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Dir,
    File,
    Other,
}

impl Kind {
    fn of(kind: fs::FileType) -> Kind {
        if kind.is_dir() {
            Kind::Dir
        } else if kind.is_file() {
            Kind::File
        } else {
            Kind::Other
        }
    }
}

/// 폴더 바로 아래의 이름과 종류다. 이름순이고 링크는 따라가지 않는다.
fn entries(dir: &Path) -> Result<Vec<(OsString, Kind)>> {
    let why = |e: &std::io::Error| failed("open", dir, e);
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| why(&e))? {
        let entry = entry.map_err(|e| why(&e))?;
        let kind = entry.file_type().map_err(|e| why(&e))?;
        out.push((entry.file_name(), Kind::of(kind)));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// `root`와 그 아래의 모든 것이다. Go `filepath.WalkDir`의 순서(폴더별 이름순, 폴더 먼저)이고 링크는 따라가지 않는다.
/// 경로는 `root`에서 센 것이고 `root` 자신은 `.`이다.
fn walk(root: &Path) -> Result<Vec<(PathBuf, Kind)>> {
    fn below(root: &Path, at: &Path, out: &mut Vec<(PathBuf, Kind)>) -> Result<()> {
        for (name, kind) in entries(&root.join(at))? {
            let path = at.join(name);
            out.push((path.clone(), kind));
            if kind == Kind::Dir {
                below(root, &path, out)?;
            }
        }
        Ok(())
    }
    let info = fs::symlink_metadata(root).map_err(|e| failed("lstat", root, &e))?;
    let kind = Kind::of(info.file_type());
    let mut out = vec![(PathBuf::from("."), kind)];
    if kind == Kind::Dir {
        below(root, Path::new(""), &mut out)?;
    }
    Ok(out)
}

// --- 문맥 페이지 ---

/// 재생이 복사하는 문맥 페이지다: `dir` 바로 아래의 `.md`를 이름순으로. 폴더가 없으면 빈 목록이다.
pub fn pages(dir: &Path) -> Result<Vec<(OsString, Vec<u8>)>> {
    if fs::metadata(dir).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
        return Ok(Vec::new()); // 팩토리도 없는 폴더는 문맥 없이 돈다
    }
    let mut names = entries(dir)?;
    names.retain(|(name, kind)| *kind != Kind::Dir && name.as_bytes().ends_with(b".md"));
    let read = |(name, _): (OsString, Kind)| Ok((name.clone(), read_file(&dir.join(name))?));
    names.into_iter().map(read).collect()
}

// --- 에이전트가 읽는 곳 ---

/// 경로 하나에서 따라가는 링크 수의 상한이다. Go `filepath.EvalSymlinks`와 같다.
const MAX_LINKS: usize = 255;

/// `dir`가 `places` 중 하나와 같거나 그 안이면 그 자리다. `dir`와 자리는 아직 없어도 된다.
pub fn inside<'a>(dir: &Path, places: &'a [String]) -> Result<Option<&'a str>> {
    let (real, rest) = real_path(dir)?;
    let same = |path: &Path| {
        let info = fs::metadata(path).map_err(|e| failed("stat", path, &e))?;
        Ok((info.dev(), info.ino()))
    };
    for place in places {
        let (target, missing) = real_path(Path::new(place))?;
        let target = same(&target)?;
        // 있는 부분은 글자가 아니라 같은 폴더인지 본다. 대소문자만 다른 표기를 놓치지 않는다
        for at in real.ancestors() {
            if same(at)? == target && under(&rest, &missing) {
                return Ok(Some(place));
            }
            // 자리에 없는 부분이 있으면 그 안인 dir도 같은 폴더에서 끊긴다. 위로 더 볼 것이 없다
            if !missing.as_os_str().is_empty() {
                break;
            }
        }
    }
    Ok(None)
}

/// 아직 없는 경로 `rest`가 `missing`과 같거나 그 안인지 본다. `missing`이 비면 늘 참이다.
/// 없는 이름은 파일 시스템에 물을 수 없다. 대소문자나 한글 자모 풀림만 다르면 어디서나 같은 이름으로 본다.
fn under(rest: &Path, missing: &Path) -> bool {
    let fold = |path: &Path| -> Vec<String> {
        let one = |part: Component| {
            let name: String = part.as_os_str().to_string_lossy().nfd().collect();
            caseless::default_case_fold_str(&name).nfd().collect()
        };
        path.components().map(one).collect()
    };
    fold(rest).starts_with(&fold(missing))
}

/// 절대 경로를 있는 부분(링크를 푼 것)과 아직 없는 끝부분으로 가른다. 다 있으면 끝부분이 비어 있다.
/// 대상이 아직 없는 링크도 대상을 따라간다. `canonicalize`는 그런 링크와 없는 이름을 같은 오류로 알려 쓰지 않는다.
fn real_path(path: &Path) -> Result<(PathBuf, PathBuf)> {
    let full = absolute(path).map_err(|e| failed("getwd", path, &e))?;
    let mut parts: Vec<OsString> = parts_of(&full);
    let mut real = PathBuf::from("/");
    let mut links = 0;
    // 링크 대상의 ..는 앞의 링크를 푼 자리에서 올라간다. 그래서 대상의 글자를 미리 줄이지 않는다
    while let Some(part) = parts.pop() {
        if part == ".." {
            real.pop();
            continue;
        }
        let next = real.join(&part);
        match fs::symlink_metadata(&next) {
            Ok(info) if info.is_symlink() => {}
            Ok(_) => {
                real = next;
                continue;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                real = next;
                continue;
            }
            Err(e) => return Err(failed("lstat", &next, &e)),
        }
        links += 1;
        if links > MAX_LINKS {
            let path = path.display();
            return Err(local(format!(
                "{path}: 링크가 순환하거나 너무 많이 이어집니다"
            )));
        }
        let target = fs::read_link(&next).map_err(|e| failed("readlink", &next, &e))?;
        if target.is_absolute() {
            real = PathBuf::from("/");
        }
        parts.extend(parts_of(&target));
    }
    let there =
        |path: &&Path| !fs::symlink_metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound);
    let known = real.ancestors().find(there).unwrap_or(Path::new("/"));
    let rest = real.strip_prefix(known).unwrap_or(Path::new(""));
    Ok((known.to_path_buf(), rest.to_path_buf()))
}

/// 경로의 이름들을 거꾸로 늘어놓은 것이다. 뒤에서 하나씩 꺼내 쓴다.
fn parts_of(path: &Path) -> Vec<OsString> {
    let named = |part: Component| match part {
        Component::Normal(_) | Component::ParentDir => Some(part.as_os_str().to_os_string()),
        _ => None,
    };
    let mut parts: Vec<OsString> = path.components().filter_map(named).collect();
    parts.reverse();
    parts
}

// --- 재생용 프로젝트 폴더 ---

/// git을 이 프로세스의 폴더에서 부른다. 사례의 상대 경로 레포는 여기서 센다. 오류는 끝난 까닭과 주소의 사용자 정보를 지운 출력이다.
fn git(cx: &Cancel, args: &[&dyn AsRef<std::ffi::OsStr>]) -> std::result::Result<(), String> {
    let args: Vec<&std::ffi::OsStr> = args.iter().map(|a| a.as_ref()).collect();
    let argv = proc::program(Program::Git, &args);
    let ended = proc::run(
        cx,
        Spawn {
            argv: &argv,
            dir: None,
            env: EnvPlan::default(),
            stdin: b"",
            streams: Streams::Merged,
        },
    );
    let failed = |why: &str, output: &str| Err(format!("{why}: {}", strip_userinfo(output)));
    match ended {
        Ok(exit) if exit.code() == 0 => Ok(()),
        Ok(exit) => failed(&exit.ended(), &exit.output),
        Err(ProcError::Io { message, output }) => failed(&message, &output),
        Err(e) => Err(e.to_string()),
    }
}

/// 한 번의 재생이 쓰는 폴더다. 원격(`origin.git`), 일감, 설정, 저널, 로그가 모두 이 안에 있다.
#[derive(Clone, Debug)]
pub struct Place(PathBuf);

impl Place {
    /// 앞서 돌다 멈춘 것을 지우고 새로 만든다. 원격은 `repo`의 사본이고 `branch`가 `base_sha`를 가리킨다.
    /// 실행마다 원격을 따로 두어 앞 실행이 올린 작업 브랜치가 다음 실행에 보이지 않게 한다.
    pub fn prepare(
        cx: &Cancel,
        dir: &Path,
        repo: &str,
        branch: &str,
        base_sha: &str,
    ) -> Result<Place> {
        let place = Place(dir.to_path_buf());
        remove(dir)?;
        make_dir(&dir.join("tasks"))?;
        let origin = place.origin();
        git(cx, &[&"clone", &"--quiet", &"--bare", &repo, &origin])
            .map_err(|e| local(format!("git clone: {e}")))?;
        let args: [&dyn AsRef<std::ffi::OsStr>; 6] =
            [&"--git-dir", &origin, &"branch", &"-f", &branch, &base_sha];
        git(cx, &args).map_err(|e| local(format!("base_sha {base_sha}: {e}")))?;
        Ok(place)
    }

    pub fn origin(&self) -> PathBuf {
        self.0.join("origin.git")
    }

    pub fn config(&self) -> PathBuf {
        self.0.join("factory.yaml")
    }

    pub fn journal(&self) -> PathBuf {
        self.0.join(".factory/journal.db")
    }

    /// 문맥 페이지를 복사해 두는 폴더다. 팩토리는 문맥 폴더 아래에 실행 기록을 덧붙이므로 원래 폴더를 주지 않는다.
    pub fn memory(&self) -> PathBuf {
        self.0.join("memory")
    }

    pub fn write_task(&self, id: &str, task: &[u8]) -> Result<()> {
        write_file(&self.0.join("tasks").join(format!("{id}.md")), task)
    }

    pub fn write_config(&self, text: &str) -> Result<()> {
        write_file(&self.config(), text.as_bytes())
    }

    pub fn copy_pages(&self, pages: &[(OsString, Vec<u8>)]) -> Result<()> {
        make_dir(&self.memory())?;
        let write = |(name, raw): &(OsString, Vec<u8>)| write_file(&self.memory().join(name), raw);
        pages.iter().try_for_each(write)
    }

    /// 사람이 읽는 로그 파일을 새로 만든다.
    pub fn log(&self, name: &str) -> Result<File> {
        let path = self.0.join(name);
        write_file(&path, b"")?;
        let file = OpenOptions::new().append(true).open(&path);
        file.map_err(|e| failed("open", &path, &e))
    }

    /// 올라간 커밋을 새 폴더에 꺼내 사례의 `holdout/` 파일을 얹는다.
    pub fn holdout_tree(&self, cx: &Cancel, sha: &str, case: &Path) -> Result<PathBuf> {
        let tree = self.0.join("holdout");
        git(cx, &[&"clone", &"--quiet", &self.origin(), &tree])
            .map_err(|e| local(format!("git clone: {e}")))?;
        let args: [&dyn AsRef<std::ffi::OsStr>; 6] =
            [&"-C", &tree, &"checkout", &"--quiet", &"--detach", &sha];
        git(cx, &args).map_err(|e| local(format!("git checkout {sha}: {e}")))?;
        let files = case.join("holdout");
        if has_holdout_entry(&files) {
            overlay(&tree, &files)
                .map_err(|e| local(format!("holdout 파일을 얹지 못했습니다: {e}")))?;
        }
        Ok(tree)
    }
}

/// 이름표 폴더(`<작업>/<이름표>`)에 남은 칸마다 사례 이름과 저널의 자리다. 저널이 있는지는 보지 않는다.
/// test 사례의 폴더는 칸이 끝나면 지워지므로 dev 사례만 있다.
pub fn cells(label: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut cells = Vec::new();
    for case in case_dirs(label)? {
        let folder = label.join(&case);
        for repeat in case_dirs(&folder)? {
            let journal = Place(folder.join(repeat)).journal();
            cells.push((case.to_string_lossy().into_owned(), journal));
        }
    }
    Ok(cells)
}

pub fn remove(dir: &Path) -> Result<()> {
    remove_all(dir).map_err(|e| local(e.to_string()))
}

/// `from` 폴더의 파일을 `tree` 위에 얹는다. `tree`는 에이전트가 올린 커밋이라 믿지 않는다.
/// 그 안의 링크가 `tree` 밖을 가리켜도 따라가지 않도록 `Dir` 안에서만 쓰고, 같은 자리에 있던 것은 지우고 새로 만든다.
pub fn overlay(tree: &Path, from: &Path) -> Result<()> {
    let root = Dir::open_ambient_dir(tree, ambient_authority());
    let root = root.map_err(|e| failed("open", tree, &e))?;
    for (path, kind) in walk(from)? {
        if path == Path::new(".") {
            continue;
        }
        match kind {
            Kind::Dir => root
                .create_dir_all(&path)
                .map_err(|e| failed("mkdirat", &path, &e))?,
            Kind::File => {
                let raw = read_file(&from.join(&path))?;
                put_inside(&root, &path, &raw)?;
            }
            Kind::Other => {
                let path = path.display();
                return Err(local(format!("{path}: 보통 파일이 아닙니다")));
            }
        }
    }
    Ok(())
}

fn put_inside(root: &Dir, path: &Path, raw: &[u8]) -> Result<()> {
    let removed = match root.symlink_metadata(path) {
        Ok(info) if info.is_dir() => root.remove_dir(path),
        Ok(_) => root.remove_file(path),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    };
    removed.map_err(|e| failed("unlinkat", path, &e))?;
    let mut how = InsideOptions::new();
    how.write(true).create_new(true).mode(0o644);
    let mut file = root
        .open_with(path, &how)
        .map_err(|e| failed("openat", path, &e))?;
    file.write_all(raw).map_err(|e| failed("write", path, &e))
}

// --- 결과 CSV ---

/// 이름을 준 결과 CSV의 글이다. 파일이 없으면 오류다.
pub fn read_named_results(path: &Path) -> Result<Vec<u8>> {
    read_file(path)
}

/// 결과 CSV의 글이다. 파일이 없으면 없음이다.
pub fn read_results(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        _ => read_file(path).map(Some),
    }
}

/// 덧붙이려고 연 결과 CSV다. 중간에 멈춰도 끝난 실행은 남도록 줄마다 바로 쓴다.
pub struct ResultsFile {
    path: PathBuf,
    file: File,
}

impl ResultsFile {
    /// 없거나 비었으면 머리 줄부터 쓴다.
    pub fn open(path: &Path, header: &[String]) -> Result<ResultsFile> {
        let mut how = OpenOptions::new();
        how.append(true).create(true).mode(0o644);
        let file = how.open(path).map_err(|e| failed("open", path, &e))?;
        let info = file.metadata().map_err(|e| failed("stat", path, &e))?;
        let mut results = ResultsFile {
            path: path.to_path_buf(),
            file,
        };
        if info.len() == 0 {
            results.append(header)?;
        }
        Ok(results)
    }

    pub fn append(&mut self, row: &[String]) -> Result<()> {
        let wrote = self.file.write_all(csv_record(row).as_bytes());
        wrote.map_err(|e| failed("write", &self.path, &e))
    }
}
