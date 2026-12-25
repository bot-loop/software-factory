//! 네트워크 없이 로컬 마크다운 파일로 일감·결과물·기억 역할을 채운다. Go `internal/localmd`.

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use gocompat::gofmt::{quote, to_lower};
use gocompat::yaml::{self, Decoder, Doc, Node};
use gocompat::yaml_out::{self, Value};
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};
use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use super::host::Clock;
use super::{append_file, failed, make_dir, read_file, write_file};
use crate::core::{priority_rank, Feedback, Status, Task};
use crate::judge::outgoing::Masked;
use crate::roles::{self, Cancel, ChangeRequest, Context, Created, RoleError, RunRecord};

const FENCE: &[u8] = b"---\n";
const CREATED_PREFIX: &str = "CHK-";

fn local(why: impl Into<String>) -> RoleError {
    RoleError::Local(why.into())
}

/// 파일 이름 하나로 쓸 수 있는지 본다. 다른 폴더의 파일을 가리키면 안 된다.
fn one_name(id: &str) -> Result<&str, RoleError> {
    if id.is_empty() || id.contains('/') {
        return Err(local(format!("일감 ID {}가 올바르지 않습니다", quote(id))));
    }
    Ok(id)
}

/// 사람이 읽을 분 단위 시각이다.
fn minute(at: &Zoned) -> String {
    at.strftime("%Y-%m-%d %H:%M").to_string()
}

/// 이름순의 폴더 항목. 폴더인지는 링크를 따라가지 않고 본다.
fn entries(dir: &Path) -> std::io::Result<Vec<(OsString, bool)>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        out.push((entry.file_name(), entry.file_type()?.is_dir()));
    }
    out.sort();
    Ok(out)
}

/// 파일을 머리말(YAML)과 본문으로 나눈다.
fn split_frontmatter(raw: &[u8]) -> Result<(&[u8], &[u8]), &'static str> {
    let rest = raw
        .strip_prefix(FENCE)
        .ok_or("머리말(---)로 시작하지 않습니다")?;
    let end = rest
        .windows(FENCE.len() + 1)
        .position(|w| w[0] == b'\n' && &w[1..] == FENCE)
        .ok_or("머리말이 닫히지 않았습니다")?;
    Ok((&rest[..=end], &rest[end + 1 + FENCE.len()..]))
}

fn parse_yaml(head: &[u8]) -> Result<Doc, String> {
    let head = std::str::from_utf8(head).map_err(|_| "yaml: invalid UTF-8")?;
    yaml::parse(head)
}

// --- 일감 ---

/// 일감 파일 `<dir>/<ID>.md`의 머리말.
#[derive(Default)]
struct Frontmatter {
    title: String,
    status: String,
    priority: String,
    milestone: String,
    blocked_by: Vec<String>,
    /// `bug`면 결함을 고치는 일감
    kind: String,
}

impl Frontmatter {
    fn parse(head: &[u8]) -> Result<Frontmatter, String> {
        let root = match parse_yaml(head)? {
            Doc::Empty => return Err("EOF".into()),
            Doc::Root(root) => root,
        };
        let mut fm = Frontmatter::default();
        let mut d = Decoder::default();
        let fields = [
            "title",
            "status",
            "priority",
            "milestone",
            "blocked_by",
            "kind",
        ];
        d.structure(&root, "localmd.frontmatter", &fields, |d, name, v| {
            if name == "blocked_by" {
                fm.blocked_by = d.strings(v).unwrap_or_default();
                return;
            }
            let text = d.string(v).unwrap_or_default();
            match name {
                "title" => fm.title = text,
                "status" => fm.status = text,
                "priority" => fm.priority = text,
                "milestone" => fm.milestone = text,
                _ => fm.kind = text,
            }
        });
        d.finish().map_or(Ok(fm), Err)
    }

    /// 제목과 상태는 늘 쓰고 나머지는 비면 뺀다.
    fn yaml(&self) -> String {
        let mut pairs = vec![
            ("title".to_string(), Value::from(self.title.as_str())),
            ("status".to_string(), Value::from(self.status.as_str())),
        ];
        let mut add = |name: &str, value: &str| {
            if !value.is_empty() {
                pairs.push((name.to_string(), Value::from(value)));
            }
        };
        add("priority", &self.priority);
        add("milestone", &self.milestone);
        if !self.blocked_by.is_empty() {
            let ids = self.blocked_by.iter().map(|id| Value::from(id.as_str()));
            pairs.push(("blocked_by".into(), Value::Seq(ids.collect())));
        }
        if !self.kind.is_empty() {
            pairs.push(("kind".into(), Value::from(self.kind.as_str())));
        }
        yaml_out::marshal(&Value::Map(pairs))
    }
}

/// 폴더의 md 파일을 일감으로 쓴다. 파일 이름(확장자 제외)이 일감 ID다.
#[derive(Clone, Debug)]
pub struct Tracker {
    pub dir: PathBuf,
    pub now: Clock,
}

impl Tracker {
    fn path(&self, id: &str) -> Result<PathBuf, RoleError> {
        if id.starts_with('.') {
            return Err(local(format!("일감 ID {}가 올바르지 않습니다", quote(id))));
        }
        Ok(self.dir.join(format!("{}.md", one_name(id)?)))
    }

    /// 본문은 바이트 그대로 준다. 상태를 바꾸며 UTF-8이 아닌 본문을 고쳐 쓰지 않는다.
    fn read(&self, id: &str) -> Result<(Frontmatter, Vec<u8>), RoleError> {
        let path = self.path(id)?;
        let raw = read_file(&path)?;
        let at = |why: String| local(format!("{}: {why}", path.display()));
        let (head, body) = split_frontmatter(&raw).map_err(|why| at(why.into()))?;
        Ok((Frontmatter::parse(head).map_err(at)?, body.to_vec()))
    }

    fn write(&self, id: &str, fm: &Frontmatter, body: &[u8]) -> Result<(), RoleError> {
        let head = fm.yaml();
        let raw = [FENCE, head.as_bytes(), FENCE, body].concat();
        write_file(&self.path(id)?, &raw)
    }

    fn task(&self, id: &str) -> Result<Task, RoleError> {
        let (fm, body) = self.read(id)?;
        let status = match fm.status.as_str() {
            "" => Status::Ready,
            name => *Status::ALL
                .iter()
                .find(|s| s.as_str() == name)
                .ok_or_else(|| local(format!("일감 {id}의 status {}를 모릅니다", quote(name))))?,
        };
        Ok(Task {
            id: id.to_string(),
            title: fm.title,
            body: String::from_utf8_lossy(&body).into_owned(),
            status,
            priority: priority_rank(&fm.priority),
            milestone: fm.milestone,
            blocked_by: fm.blocked_by,
            url: self.path(id)?.to_string_lossy().into_owned(),
            author: String::new(),
            bug: fm.kind == "bug",
        })
    }

    /// ID순이다. 읽지 못하는 일감이 하나라도 있으면 오류다.
    fn tasks(&self) -> Result<Vec<Task>, RoleError> {
        let mut tasks = Vec::new();
        for (name, is_dir) in entries(&self.dir).map_err(|e| failed("open", &self.dir, &e))? {
            // 이름이 UTF-8이 아니면 바꾼 이름의 파일이 없어 그 이름이 든 오류가 된다
            let name = name.to_string_lossy();
            let Some(id) = name.strip_suffix(".md") else {
                continue;
            };
            if is_dir || id.starts_with('.') || id.is_empty() {
                continue;
            }
            tasks.push(self.task(id)?);
        }
        tasks.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(tasks)
    }
}

impl roles::Tracker for Tracker {
    fn list_ready(&self, _: &Cancel) -> Result<Vec<Task>, RoleError> {
        let mut tasks = self.tasks()?;
        tasks.retain(|t| t.status == Status::Ready);
        Ok(tasks)
    }

    fn list_review(&self, _: &Cancel) -> Result<Vec<Task>, RoleError> {
        let mut tasks = self.tasks()?;
        tasks.retain(|t| t.status == Status::Review);
        Ok(tasks)
    }

    fn get(&self, _: &Cancel, id: &str) -> Result<Task, RoleError> {
        self.task(id)
    }

    /// draft 일감 파일 `CHK-<번호>.md`를 만든다.
    fn create(&self, _: &Cancel, title: &Masked, body: &Masked) -> Result<Created, RoleError> {
        let mut next: i64 = 1;
        for task in self.tasks()? {
            if task.title == title.as_str() && task.status != Status::Done {
                return Ok(Created {
                    id: task.id,
                    created: false,
                });
            }
            // Go처럼 머리말 없이 번호뿐인 ID도 센다
            let number = task.id.strip_prefix(CREATED_PREFIX).unwrap_or(&task.id);
            if let Ok(n) = number.parse::<i64>() {
                next = next.max(n.saturating_add(1));
            }
        }
        let id = format!("{CREATED_PREFIX}{next}");
        let fm = Frontmatter {
            title: title.as_str().to_string(),
            status: Status::Draft.as_str().to_string(),
            ..Frontmatter::default()
        };
        let body = format!("{}\n", body.as_str().trim());
        self.write(&id, &fm, body.as_bytes())?;
        Ok(Created { id, created: true })
    }

    fn set_status(&self, _: &Cancel, id: &str, s: Status) -> Result<(), RoleError> {
        let (mut fm, body) = self.read(id)?;
        fm.status = s.as_str().to_string();
        self.write(id, &fm, &body)
    }

    /// 본문 끝에 코멘트 절을 덧붙인다.
    fn comment(&self, _: &Cancel, id: &str, text: &Masked) -> Result<(), RoleError> {
        let (fm, mut body) = self.read(id)?;
        while body.last() == Some(&b'\n') {
            body.pop();
        }
        let (at, text) = (minute(&(self.now)()), text.as_str().trim());
        body.extend(format!("\n\n## 코멘트 {at}\n\n{text}\n").bytes());
        self.write(id, &fm, &body)
    }
}

// --- 결과물 ---

/// 검토 요청을 `<dir>/<일감 ID>.md` 파일로 남긴다. 브랜치는 이미 원격에 올라가 있다.
#[derive(Clone, Debug)]
pub struct Publisher {
    pub dir: PathBuf,
}

impl roles::Publisher for Publisher {
    /// 검토 요청 기록을 쓰고 그 경로를 돌려준다. 같은 일감이면 덮어쓴다.
    fn open(&self, _: &Cancel, cr: &ChangeRequest) -> Result<String, RoleError> {
        let id = one_name(&cr.task_id)?;
        make_dir(&self.dir)?;
        let path = self.dir.join(format!("{id}.md"));
        let (title, body) = (cr.title.as_str(), cr.body.as_str());
        let mut text = format!(
            "# {title}\n\n- 일감: {id}\n- 브랜치: {} → {}\n",
            cr.branch, cr.base
        );
        if !cr.milestone.is_empty() {
            text.push_str(&format!("- 마일스톤: {}\n", cr.milestone));
        }
        text.push_str(&format!("\n{body}\n"));
        write_file(&path, text.as_bytes())?;
        Ok(path.to_string_lossy().into_owned())
    }

    /// `<dir>/<일감 ID>.review.md` 파일을 사람의 수정 요청으로 읽는다. 파일이 `since` 뒤에 고쳐졌을 때만 돌려준다.
    fn changes_requested(
        &self,
        _: &Cancel,
        task: &str,
        _branch: &str,
        since: Timestamp,
    ) -> Result<Vec<Feedback>, RoleError> {
        let path = self.dir.join(format!("{}.review.md", one_name(task)?));
        let changed = match fs::metadata(&path).and_then(|info| info.modified()) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            changed => changed.map_err(|e| failed("stat", &path, &e))?,
        };
        let changed = Timestamp::try_from(changed)
            .map_err(|e| local(format!("{}: 고친 시각을 읽지 못함: {e}", path.display())))?;
        if changed <= since {
            return Ok(Vec::new());
        }
        let raw = read_file(&path)?;
        let body = String::from_utf8_lossy(&raw).trim().to_string();
        if body.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![Feedback {
            author: "local".into(),
            body,
            ..Feedback::default()
        }])
    }
}

// --- 기억 ---

const RUNS_DIR: &str = "runs";
/// llm-wiki의 `tools/lint.py`가 같은 값을 쓴다(`MIN_NORM_TITLE`). 바꾸면 그쪽도 고친다.
const MIN_TITLE_CHARS: usize = 2;

/// 파이프라인이 실행 기록에 남기는 사람의 수정 요청, 시도별 리뷰 지적, 문서 불일치 보고 메모의 머리 줄이다.
/// 수정 요청과 리뷰 지적은 다음 실행의 지시에 피드백(태그로 감싼 자료)으로만 들어가야 하고,
/// 문서 불일치 보고는 사람이 확인하지 않은 에이전트의 글이라 문맥에서 뺀다.
static RUN_NOTE_HEAD: LazyLock<Regex> = LazyLock::new(|| {
    let head = "^(사람의 수정 요청:|시도 [0-9]+ 리뷰 지적:|문서 불일치 보고:)$";
    Regex::new(head).unwrap_or_else(|e| panic!("정규식 {head}: {e}"))
});

/// 실행 기록에서 위 메모를 뺀다. 메모는 빈 줄로 나뉜다.
fn without_run_notes(record: &str) -> String {
    let head = |block: &str| RUN_NOTE_HEAD.is_match(block.split('\n').next().unwrap_or(""));
    let kept: Vec<&str> = record.split("\n\n").filter(|b| !head(b)).collect();
    kept.join("\n\n")
}

/// 페이지 머리말에 `superseded_by`가 있는지다. 다른 페이지가 대신하게 된 낡은 페이지다.
/// 머리말이 있는데 읽지 못하면 오류다. 대체됐는지 모르는 페이지를 지시에 넣으면 낡은 규칙을 따르게 된다.
fn superseded(raw: &[u8]) -> Result<bool, String> {
    let Ok((head, _)) = split_frontmatter(raw) else {
        return Ok(false); // 머리말 없는 글(실행 기록 등)
    };
    let Doc::Root(root) = parse_yaml(head)? else {
        return Ok(false);
    };
    let mut d = Decoder::default();
    // 모르는 열쇠는 넘어간다. 형의 이름은 Go가 이름 없는 구조체를 적는 글이다
    let go_type = r#"struct { SupersededBy string "yaml:\"superseded_by\"" }"#;
    let fields: Vec<(String, Node)> = d
        .map_of(&root, go_type, |_, v| Some(v.clone()))
        .unwrap_or_default();
    let by = fields.iter().find(|(name, _)| name == "superseded_by");
    let by = by.and_then(|(_, v)| d.string(v)).unwrap_or_default();
    d.finish().map_or(Ok(!by.is_empty()), Err)
}

/// 폴더의 md 페이지를 기억으로 쓴다.
/// 문맥: 페이지 제목(파일 이름)이 일감 글에 나오면 그 페이지를 넣는다. 그 일감의 지난 실행 기록이 있으면 그것도 넣는다.
/// 기록: 실행 결과를 `runs/<프로젝트>--<일감 ID>.md`에 덧붙인다.
#[derive(Clone, Debug)]
pub struct Memory {
    pub dir: PathBuf,
    /// 문맥 바이트 상한. 0이면 없다
    pub max_bytes: usize,
    /// 여러 프로젝트가 같은 폴더를 기억으로 쓸 때 기록 파일을 가르는 이름이다.
    /// 일감 ID는 프로젝트마다 겹친다(GitHub 이슈 번호 1은 레포마다 있다). 비면 붙이지 않는다
    pub project: String,
    /// 기록에 적는 시각의 시간대
    pub zone: TimeZone,
}

impl Memory {
    /// `dir`를 뗀 실행 기록의 이름이다.
    fn run_name(&self, task: &str) -> Result<String, RoleError> {
        let task = one_name(task)?;
        if self.project.is_empty() {
            return Ok(format!("{RUNS_DIR}/{task}.md"));
        }
        if self.project.contains('/') {
            let project = quote(&self.project);
            return Err(local(format!(
                "프로젝트 이름 {project}가 올바르지 않습니다"
            )));
        }
        Ok(format!("{RUNS_DIR}/{}--{task}.md", self.project))
    }

    /// 제목이 일감 글에 나오는 페이지의 파일 이름이다. 이름순이다.
    /// macOS의 Finder로 만든 파일은 이름의 자모가 풀려 있다(NFD). 양쪽을 조합형(NFC)으로 맞춰 견준다.
    fn pages(&self, t: &Task) -> Result<Vec<OsString>, RoleError> {
        let found = match entries(&self.dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            found => found.map_err(|e| failed("open", &self.dir, &e))?,
        };
        let text: String = t
            .title
            .chars()
            .chain(['\n'])
            .chain(t.body.chars())
            .nfc()
            .collect();
        let text = to_lower(&text);
        let named = |name: &OsString| {
            let name = name.to_string_lossy();
            let title: Option<String> = name.strip_suffix(".md").map(|t| t.nfc().collect());
            title.is_some_and(|title| {
                title.chars().count() >= MIN_TITLE_CHARS && text.contains(&to_lower(&title))
            })
        };
        let pages = found
            .into_iter()
            .filter(|(name, is_dir)| !is_dir && named(name));
        Ok(pages.map(|(name, _)| name).collect())
    }
}

impl roles::Memory for Memory {
    /// 일감과 관련된 페이지를 이름순으로 이어 붙인다. 대체된 페이지는 뺀다.
    /// 넣으면 상한을 넘는 페이지는 그것만 건너뛰고 뒤의 페이지를 계속 담는다.
    fn context(&self, t: &Task) -> Result<Context, RoleError> {
        let mut pages = self.pages(t)?;
        // 이름이 될 수 없는 ID에는 지난 기록도 없다
        let run = self.run_name(&t.id).ok().map(OsString::from);
        pages.extend(run.clone().filter(|run| self.dir.join(run).exists()));

        let mut out = Context::default();
        for page in pages {
            let raw = read_file(&self.dir.join(&page))?;
            let name = page.to_string_lossy().into_owned();
            let old = superseded(&raw)
                .map_err(|e| local(format!("{name}의 머리말을 읽지 못했습니다: {e}")))?;
            if old {
                continue;
            }
            let mut text = String::from_utf8_lossy(&raw).into_owned();
            if run.as_ref() == Some(&page) {
                text = without_run_notes(&text);
            }
            let section = format!("## {name}\n\n{}\n\n", text.trim());
            if self.max_bytes > 0 && out.memo.len() + section.len() > self.max_bytes {
                out.dropped.push(name);
                continue;
            }
            out.memo.push_str(&section);
            out.used.push(name);
        }
        out.memo = out.memo.trim().to_string();
        Ok(out)
    }

    /// 실행 결과를 그 일감의 기록 파일에 덧붙인다.
    fn record(&self, r: &RunRecord) -> Result<(), RoleError> {
        let path = self.dir.join(self.run_name(&r.task_id)?);
        make_dir(&self.dir.join(RUNS_DIR))?;
        let at = minute(&r.at.to_zoned(self.zone.clone()));
        let mut text = format!(
            "### {at} {}\n\n- 일감: {} {}\n- 시도: {}회\n",
            r.outcome.as_str(),
            r.task_id,
            r.title.as_str(),
            r.attempts
        );
        if !r.url.is_empty() {
            text.push_str(&format!("- 검토 요청: {}\n", r.url));
        }
        for note in &r.notes {
            text.push_str(&format!("\n{}\n", note.as_str().trim()));
        }
        text.push('\n');
        append_file(&path, &text)
    }
}

/// 사례(`testdata/gocompat/localmd.json`)로 만들 수 없는 파일 상태를 본다.
#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::roles::{Memory as _, Publisher as _, Tracker as _};

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Dir {
            let name = format!("factory-localmd-{}-{name}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            fs::create_dir(&dir).unwrap();
            Dir(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn tracker(dir: &Path) -> Tracker {
        Tracker {
            dir: dir.to_path_buf(),
            now: Zoned::now,
        }
    }

    #[test]
    fn a_missing_task_folder_is_an_error() {
        let dir = Dir::new("missing");
        let tasks = dir.0.join("tasks");
        let why = tracker(&tasks).list_ready(&Cancel::new()).unwrap_err();
        let want = format!("open {}: no such file or directory", tasks.display());
        assert_eq!(why.to_string(), want);
        // 기억 폴더는 없어도 된다
        let memory = Memory {
            dir: tasks,
            max_bytes: 0,
            project: String::new(),
            zone: TimeZone::UTC,
        };
        let task = Task {
            id: "1".into(),
            title: "제목".into(),
            body: String::new(),
            status: Status::Ready,
            priority: 3,
            milestone: String::new(),
            blocked_by: Vec::new(),
            url: String::new(),
            author: String::new(),
            bug: false,
        };
        assert_eq!(memory.context(&task), Ok(Context::default()));
    }

    /// 읽을 때는 바꿔 보여도 파일의 바이트는 고치지 않는다.
    #[test]
    fn a_body_that_is_not_utf8_survives_a_status_change() {
        let dir = Dir::new("bytes");
        let path = dir.0.join("T-1.md");
        fs::write(&path, b"---\ntitle: x\n---\n\xff\xfe\n").unwrap();
        let (tracker, cx) = (tracker(&dir.0), Cancel::new());
        let body = tracker.get(&cx, "T-1").unwrap().body;
        assert_eq!(body, "\u{fffd}\u{fffd}\n");
        tracker.set_status(&cx, "T-1", Status::Done).unwrap();
        let raw = fs::read(&path).unwrap();
        assert_eq!(raw, b"---\ntitle: x\nstatus: done\n---\n\xff\xfe\n");

        fs::write(&path, b"---\ntitle: \xff\n---\n").unwrap();
        assert!(tracker.get(&cx, "T-1").is_err());
    }

    /// YAML 문법 오류의 문구는 Go와 달라서 오류라는 것과 파일 이름만 본다.
    #[test]
    fn broken_yaml_names_the_file() {
        let dir = Dir::new("yaml");
        fs::write(dir.0.join("T-1.md"), "---\ntitle: @me\n---\n").unwrap();
        let why = tracker(&dir.0).get(&Cancel::new(), "T-1").unwrap_err();
        assert!(why.to_string().contains("T-1.md: yaml: "), "{why}");
    }

    /// Go `TestPublisher_ChangesRequestedReadsReviewFileNewerThanSince`.
    #[test]
    fn a_review_file_counts_only_when_newer() {
        let dir = Dir::new("review");
        let publisher = Publisher { dir: dir.0.clone() };
        let cx = Cancel::new();
        let written = SystemTime::UNIX_EPOCH + Duration::from_secs(1_796_724_000);
        let at = |offset: i64| Timestamp::from_second(1_796_724_000 + offset).unwrap();
        let ask = |since| publisher.changes_requested(&cx, "T-1", "", since);
        assert_eq!(ask(Timestamp::MIN), Ok(Vec::new()));
        let write = |text: &str| {
            let path = dir.0.join("T-1.review.md");
            fs::write(&path, text).unwrap();
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(written).unwrap();
        };
        write("이름을 바꿔 주세요\n");
        let got = ask(at(-1)).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].author.as_str(), got[0].body.as_str()),
            ("local", "이름을 바꿔 주세요")
        );
        assert_eq!(ask(at(0)), Ok(Vec::new()));
        write(" \n");
        assert_eq!(ask(at(-1)), Ok(Vec::new()));
        assert!(publisher.changes_requested(&cx, "a/b", "", at(0)).is_err());
    }
}
