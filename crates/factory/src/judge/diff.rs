//! diff를 읽는 판정: 크기, 테스트 변경, 비밀값, 의존성 파일.
//!
//! 에이전트의 설명은 보지 않고 diff와 바뀐 파일 이름만 센다. 정확한 분석보다 사람이 볼 곳을 짚는 신호다.

use std::sync::LazyLock;

use gocompat::gofmt;
use regex::Regex;

use super::outgoing::Secrets;
use super::paths::base;
use super::{prompt, re, spec};

/// 여러 줄 비밀값의 조각으로 찾는 가장 짧은 길이다. 비밀값으로 치는 가장 짧은 길이(SPEC §4)와 같다.
/// 이보다 짧은 줄은 `}`나 PEM의 마지막 줄처럼 다른 코드에도 흔해서 혼자서는 찾지 않는다.
const MIN_PIECE_BYTES: usize = 8;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// 문맥 줄, mode·index 줄 등
    Other,
    /// `diff --git` 줄. 파일 하나의 시작
    File,
    /// `@@` 줄
    Hunk,
    /// 파일 머리의 `---`, `+++` 줄
    Header,
    Added,
    Removed,
}

/// diff의 줄마다 종류를 붙인다. 비밀값 검사, 크기, 테스트 변경이 같은 판정을 쓴다.
/// 파일 머리는 `diff --git` 뒤 그 파일의 첫 `@@` 전에 나온 `---`, `+++` 줄뿐이다.
/// hunk 안의 줄은 첫 글자 하나로 판정하므로 내용이 `++`나 `--`로 시작해도 추가·삭제 줄이다.
fn lines(diff: &str) -> impl Iterator<Item = (Kind, &str)> {
    let mut in_hunk = false;
    diff.split('\n').map(move |line| {
        let kind = if line.starts_with("diff --git ") {
            in_hunk = false;
            Kind::File
        } else if line.starts_with("@@") {
            in_hunk = true;
            Kind::Hunk
        } else if !in_hunk && (line.starts_with("---") || line.starts_with("+++")) {
            Kind::Header
        } else if line.starts_with('+') {
            Kind::Added
        } else if line.starts_with('-') {
            Kind::Removed
        } else {
            Kind::Other
        };
        (kind, line)
    })
}

/// diff에서 파일 하나의 머리(`diff --git`부터 첫 `@@` 전까지)를 읽은 것이다. 경로는 따옴표 표기를 푼 것이다.
#[derive(Default)]
struct Head<'a> {
    /// 바뀌기 전과 뒤의 경로. 이름을 바꾸거나 베낀 파일만 둘이 다르다
    from: String,
    to: String,
    renamed: bool,
    created: bool,
    deleted: bool,
    /// 머리를 읽지 못했으면 `diff --git` 줄 그대로다. 그때 경로는 비어 있다
    unreadable: Option<&'a str>,
}

/// diff의 파일 머리를 나온 순서대로 읽는다. `lines`의 `Kind::File` 줄과 하나씩 짝이 맞는다.
fn heads(diff: &str) -> Vec<Head<'_>> {
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    let mut in_head = false;
    for (kind, line) in lines(diff) {
        match kind {
            Kind::File => {
                blocks.push(vec![line]);
                in_head = true;
            }
            Kind::Hunk => in_head = false,
            Kind::Other if in_head => blocks.last_mut().expect("머리 안이다").push(line),
            _ => {}
        }
    }
    blocks.iter().map(|b| read_head(b)).collect()
}

fn read_head<'a>(block: &[&'a str]) -> Head<'a> {
    let line = block[0];
    let names = line.strip_prefix("diff --git ").unwrap_or_default();
    let mut h = Head::default();
    // git이 적은 그대로의 경로
    let (mut from, mut to) = (String::new(), String::new());
    for line in &block[1..] {
        if let Some(name) = line.strip_prefix("rename from ") {
            from = name.to_string();
            h.renamed = true;
        } else if let Some(name) = line.strip_prefix("copy from ") {
            from = name.to_string();
        } else if let Some(name) = line
            .strip_prefix("rename to ")
            .or_else(|| line.strip_prefix("copy to "))
        {
            to = name.to_string();
        }
        h.created |= line.starts_with("new file mode");
        h.deleted |= line.starts_with("deleted file mode");
    }
    if from.is_empty() && to.is_empty() {
        // 두 이름이 같으므로 줄의 길이로 나눈다. 이름에 ` b/`가 들어 있어도 갈리지 않는다: `a/이름 b/이름`, `"a/이름" "b/이름"`
        let half = names.get(..names.len() / 2).unwrap_or_default();
        from = match half.strip_prefix("\"a/") {
            Some(name) => format!("\"{name}"),
            None => half.strip_prefix("a/").unwrap_or_default().to_string(),
        };
        to.clone_from(&from);
    }
    // 읽은 경로를 다시 적은 것이 머리 줄과 같아야 믿는다
    let written = format!("{} {}", prefixed("a/", &from), prefixed("b/", &to));
    match (unquote_path(&from), unquote_path(&to)) {
        (Some(from), Some(to)) if names == written => Head { from, to, ..h },
        _ => Head {
            unreadable: Some(line),
            ..Head::default()
        },
    }
}

/// git이 머리 줄에 적는 꼴이다. 앞에 붙는 글자는 따옴표 안에 들어간다.
fn prefixed(prefix: &str, name: &str) -> String {
    match name.strip_prefix('"') {
        Some(inner) => format!("\"{prefix}{inner}"),
        None => format!("{prefix}{name}"),
    }
}

/// git이 따옴표로 감싼 경로를 원래 글로 푼다. 따옴표가 없으면 그대로다.
/// 푼 바이트가 UTF-8이 아니면 그 글자만 바꿔 읽는다. 그런 이름은 작업 폴더에서 변경을 모을 때 먼저 멈춘다.
fn unquote_path(name: &str) -> Option<String> {
    let Some(inner) = name.strip_prefix('"') else {
        return (!name.is_empty()).then(|| name.to_string());
    };
    let inner = inner.strip_suffix('"').filter(|i| !i.is_empty())?;
    let mut out = Vec::new();
    let mut rest = inner.bytes();
    while let Some(b) = rest.next() {
        out.push(match b {
            b'"' => return None,
            b'\\' => match rest.next()? {
                b'a' => 0x07,
                b'b' => 0x08,
                b't' => b'\t',
                b'n' => b'\n',
                b'v' => 0x0b,
                b'f' => 0x0c,
                b'r' => b'\r',
                same @ (b'"' | b'\\') => same,
                high @ b'0'..=b'3' => {
                    let mut octal = || rest.next().filter(|d| matches!(d, b'0'..=b'7'));
                    let (mid, low) = (octal()?, octal()?);
                    (high - b'0') << 6 | (mid - b'0') << 3 | (low - b'0')
                }
                _ => return None,
            },
            plain => plain,
        });
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// 만들거나 옮기거나 베낀 파일의 새 이름을 추가 줄로 적은 hunk들이다. 이름을 읽지 못했으면 머리 줄을 그대로 적는다.
/// 전부터 있던 이름과 지운 파일의 이름은 이번 변경이 올리는 것이 아니다.
fn new_names(diff: &str) -> String {
    let as_hunk = |h: Head<'_>| {
        let name = match h.unreadable {
            Some(line) => line.to_string(),
            None if h.created || h.from != h.to => h.to,
            None => return String::new(),
        };
        format!("\n@@\n+{}", name.replace('\n', "\n+"))
    };
    heads(diff).into_iter().map(as_hunk).collect()
}

/// diff가 새로 올리는 비밀값의 이름을 이름순으로 준다. 추가 줄과 새로 생긴 파일 이름(`new_names`)을 본다.
/// 이진 파일의 내용까지 보려면 `Workspace::staged_text`가 만든 diff를 넘긴다. 아래 셋 중 하나면 든 것으로 본다.
/// - 추가 줄 하나에 값 전체가 글자 그대로 있음
/// - 추가 줄 하나에 값의 한 줄이 있음. 들여쓰거나 일부만 옮겨 적은 값을 찾는다
/// - 추가 줄이 낀 이어진 줄에 값의 모든 줄이 차례로 있음. 짧은 줄로만 된 값을 찾는다
pub fn leaked_secrets<'a>(diff: &str, secrets: &'a Secrets) -> Vec<&'a str> {
    let diff = &format!("{diff}{}", new_names(diff));
    let hunks = new_sides(diff);
    let found = secrets.iter().filter(|(_, value)| {
        let lines = trimmed_lines(value);
        let whole = lines.join("\n");
        !value.is_empty()
            && (in_one_line(diff, value, &lines)
                || whole.len() >= MIN_PIECE_BYTES && hunks.iter().any(|h| h.adds(&whole)))
    });
    found.map(|(name, _)| name).collect()
}

fn in_one_line(diff: &str, value: &str, value_lines: &[&str]) -> bool {
    // PEM의 머리와 꼬리 줄은 키마다 같은 글이라 비밀이 아니고 키를 읽는 코드에도 나온다
    let boundary = |l: &str| {
        (l.starts_with("-----BEGIN ") || l.starts_with("-----END ")) && l.ends_with("-----")
    };
    let long = |l: &&&str| l.len() >= MIN_PIECE_BYTES && !boundary(l);
    let mut pieces: Vec<&str> = value_lines.iter().filter(long).copied().collect();
    pieces.push(value);
    lines(diff).any(|(kind, line)| kind == Kind::Added && pieces.iter().any(|p| line.contains(p)))
}

/// 줄마다 앞뒤 공백을 떼고 빈 줄을 뺀다. LF, CRLF, CR을 모두 줄바꿈으로 읽는다.
fn trimmed_lines(s: &str) -> Vec<&str> {
    let lines = s.split(['\n', '\r']).map(str::trim);
    lines.filter(|l| !l.is_empty()).collect()
}

/// hunk 하나를 바꾼 뒤의 줄과 그 줄이 추가 줄인지.
#[derive(Default)]
struct NewSide<'a> {
    lines: Vec<&'a str>,
    added: Vec<bool>,
}

/// hunk마다 문맥 줄과 추가 줄을 모은다. git은 비밀값의 가운데 줄이 전부터 있던 줄과 같으면 문맥 줄로 적는다.
fn new_sides(diff: &str) -> Vec<NewSide<'_>> {
    let mut hunks = Vec::new();
    let mut now = NewSide::default();
    for (kind, line) in lines(diff) {
        if kind == Kind::Hunk {
            hunks.push(std::mem::take(&mut now));
        } else if kind == Kind::Added || line.starts_with(' ') {
            for l in trimmed_lines(&line[1..]) {
                now.lines.push(l);
                now.added.push(kind == Kind::Added);
            }
        }
    }
    hunks.push(now);
    hunks
}

impl NewSide<'_> {
    /// `whole`이 추가 줄을 하나라도 끼고 들어 있는지 본다. 문맥 줄에만 있는 값은 이번 변경이 올리는 것이 아니다.
    fn adds(&self, whole: &str) -> bool {
        let text = self.lines.join("\n");
        let span = whole.matches('\n').count() + 1;
        let step = whole.chars().next().map_or(1, char::len_utf8);
        let mut from = 0;
        while let Some(i) = text[from..].find(whole) {
            let first = text[..from + i].matches('\n').count();
            if self.added[first..first + span].contains(&true) {
                return true;
            }
            from += i + step;
        }
        false
    }
}

static TEST_DIR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(^|/)(tests?|__tests__|spec)/"));
/// 폴더와 상관없이 테스트로 보는 파일 이름이다.
static TEST_NAME: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)_test\.(go|rs|py)$|(^|/)test_[^/]*\.py$",
        r"|Tests?\.(java|kt)$|\.(test|spec)\.[jt]sx?$"
    ))
});

fn is_test(path: &str) -> bool {
    TEST_DIR.is_match(path) || TEST_NAME.is_match(path)
}

/// 테스트 파일 `from`을 `to`로 옮겨도 테스트로 남는지 본다.
/// 테스트 폴더 안이라도 확장자가 바뀌면(`a_test.go.bak`) 돌지 않을 수 있어, 이름이 테스트 꼴일 때만 옮긴 것으로 본다.
/// Go는 `_test.go`만 돌리므로 `_test.go`는 `_test.go`로 옮겨야 한다(`moved_go_test`).
fn moved_test(from: &str, to: &str) -> bool {
    // Go `path.Ext`. 점으로 시작하는 이름도 점부터가 확장자다
    let ext = |p: &str| base(p).rfind('.').map(|at| base(p)[at..].to_string());
    if from.ends_with("_test.go") {
        return moved_go_test(from, to);
    }
    TEST_NAME.is_match(to) || TEST_DIR.is_match(to) && ext(from) == ext(to)
}

/// `_test.go` 파일 `from`을 `to`로 옮겨도 전에 돌던 곳에서 그대로 도는지 본다.
/// 돌지 않는 자리(`go_skips`)로 옮기거나 빌드 대상(`go_platform`)이 새로 붙거나 바뀌면 아니다.
/// 전부터 돌지 않는 자리에 있던 파일은 그런 자리 안에서 옮겨도 잃는 것이 없다.
fn moved_go_test(from: &str, to: &str) -> bool {
    if !to.ends_with("_test.go") {
        return false;
    }
    if go_skips(to) {
        return go_skips(from);
    }
    let platform = go_platform(to);
    platform.is_empty() || platform == go_platform(from)
}

/// `go test ./...`가 경로 때문에 돌리지 않는 자리인지 본다. `file`은 `_test.go` 파일의 경로다.
/// Go는 `testdata`와 `vendor` 폴더, `_`나 `.`으로 시작하는 폴더와 파일을 뺀다.
fn go_skips(file: &str) -> bool {
    file.split('/')
        .any(|part| part == "testdata" || part == "vendor" || part.starts_with(['_', '.']))
}

/// Go 테스트 파일이 이름 끝의 GOOS·GOARCH로 정한 빌드 대상이다(`a_linux_arm64_test.go`면 `[linux, arm64]`). 없으면 비어 있다.
/// 이름을 읽는 순서는 Go `go/build`의 `goodOSArchFile`과 같다: 첫 점에서 자르고, 첫 `_` 앞은 보지 않는다.
fn go_platform(file: &str) -> Vec<&str> {
    let name = base(file).split('.').next().unwrap_or_default();
    let mut parts: Vec<&str> = name.split('_').skip(1).collect();
    if parts.last() == Some(&"test") {
        parts.pop();
    }
    match parts[..] {
        [.., os, arch] if GO_OS.contains(&os) && GO_ARCH.contains(&arch) => vec![os, arch],
        [.., one] if GO_OS.contains(&one) || GO_ARCH.contains(&one) => vec![one],
        _ => Vec::new(),
    }
}

/// Go 1.27 `internal/syslist`의 `KnownOS`와 `KnownArch`다.
const GO_OS: &[&str] = &[
    "aix",
    "android",
    "darwin",
    "dragonfly",
    "freebsd",
    "hurd",
    "illumos",
    "ios",
    "js",
    "linux",
    "nacl",
    "netbsd",
    "openbsd",
    "plan9",
    "solaris",
    "wasip1",
    "windows",
    "zos",
];
const GO_ARCH: &[&str] = &[
    "386",
    "amd64",
    "amd64p32",
    "arm",
    "armbe",
    "arm64",
    "arm64be",
    "loong64",
    "mips",
    "mipsle",
    "mips64",
    "mips64le",
    "mips64p32",
    "mips64p32le",
    "ppc",
    "ppc64",
    "ppc64le",
    "riscv",
    "riscv64",
    "s390",
    "s390x",
    "sparc",
    "sparc64",
    "wasm",
];

static SKIP_MARK: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"@Disabled|@Ignore(?-u:\b)|(?-u:\b)t\.Skip(f|Now)?\(|#\[ignore|\.skip\(",
        r"|(?-u:\b)x(it|describe)\(|pytest\.mark\.skip|unittest\.skip"
    ))
});
static ASSERT_MARK: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)(?-u:\b)assert|(?-u:\b)expect\(|(?-u:\b)verify\(|(?-u:\b)require\.",
        r"|(?-u:\b)t\.(Error|Fatal)"
    ))
});
/// 빌드 제약을 더하면 그 테스트 파일이 컴파일에서 빠질 수 있다.
static BUILD_TAG: LazyLock<Regex> =
    LazyLock::new(|| re(r"^\+[\t\n\f\r ]*//[\t\n\f\r ]*(go:build|\+build)(?-u:\b)"));
/// 테스트를 어떻게 모으고 돌릴지 정하는 파일 이름이다.
/// `.factory.yaml`은 base 쪽에서만 읽으므로 작업 브랜치에서 바꿔도 이번 검증에 영향이 없어 넣지 않는다.
static HARNESS_NAME: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(conftest\.py|pytest\.ini|tox\.ini|setup\.cfg|noxfile\.py|Makefile|justfile",
        r"|Taskfile\.yml|\.golangci\.ya?ml)$"
    ))
});
/// `pyproject.toml`은 바뀐 줄이 pytest 설정일 때만 센다.
static PYTEST_SETTING: LazyLock<Regex> = LazyLock::new(|| re(r"\[tool\.pytest|addopts|testpaths"));

/// diff에서 테스트가 어떻게 바뀌었는지 센 값이다. 경로는 diff에 나온 순서고 한 파일은 한 번만 적는다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestChange {
    /// 바뀐 테스트 파일 수
    pub files: usize,
    /// 지운 테스트 파일
    pub deleted: Vec<String>,
    /// 건너뛰기 표시가 추가된 줄 수
    pub skips_added: usize,
    /// 그 줄이 있는 파일
    pub skipped: Vec<String>,
    pub asserts_added: usize,
    pub asserts_removed: usize,
    /// 테스트 실행 방식을 바꿀 수 있는 파일(설정 파일, `TestMain`을 더한 테스트 파일)
    pub harness: Vec<String>,
    /// 경로를 읽지 못한 파일의 `diff --git` 줄. 테스트 파일인지 알 수 없어 약해진 것으로 본다
    pub unreadable: Vec<String>,
}

fn add_once(paths: &mut Vec<String>, file: &str) {
    if !paths.iter().any(|p| p == file) {
        paths.push(file.to_string());
    }
}

/// unified diff를 읽어 테스트 파일의 변화를 센다.
/// 이름 바꾸기는 지우기와 만들기로 풀어 본다. 테스트 파일을 다른 테스트 경로로 옮긴 것(`moved_test`)만 지운 것으로 세지 않는다.
pub fn count_test_changes(diff: &str) -> TestChange {
    let mut c = TestChange::default();
    let (mut file, mut in_test, mut pyproject) = ("", false, false);
    let heads = heads(diff);
    let mut next = heads.iter();
    for (kind, line) in lines(diff) {
        if kind == Kind::File {
            let head = next.next().expect("파일마다 머리가 있다");
            c.unreadable.extend(head.unreadable.map(str::to_string));
            file = &head.to;
            in_test = is_test(file);
            let lost = if head.deleted && in_test {
                Some(file)
            } else if head.renamed && is_test(&head.from) && !moved_test(&head.from, file) {
                Some(head.from.as_str())
            } else {
                None
            };
            c.files += usize::from(in_test || lost.is_some());
            c.deleted.extend(lost.map(str::to_string));
            if head.renamed && HARNESS_NAME.is_match(base(&head.from)) {
                add_once(&mut c.harness, &head.from);
            }
            pyproject = base(file) == "pyproject.toml";
            if HARNESS_NAME.is_match(base(file)) {
                add_once(&mut c.harness, file);
            }
            continue;
        }
        let changed = matches!(kind, Kind::Added | Kind::Removed);
        if pyproject && changed && PYTEST_SETTING.is_match(line) {
            add_once(&mut c.harness, file);
            continue;
        }
        if !in_test {
            continue;
        }
        match kind {
            Kind::Added => {
                if SKIP_MARK.is_match(line) || BUILD_TAG.is_match(line) {
                    c.skips_added += 1;
                    add_once(&mut c.skipped, file);
                }
                c.asserts_added += usize::from(ASSERT_MARK.is_match(line));
                if line.contains("func TestMain(") {
                    add_once(&mut c.harness, file);
                }
            }
            Kind::Removed => c.asserts_removed += usize::from(ASSERT_MARK.is_match(line)),
            _ => {}
        }
    }
    c
}

/// 테스트를 지웠거나 건너뛰게 한 변경의 사유.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Weakening {
    /// 사람에게 보일 글
    pub reason: String,
    /// 다음 지시에 넣을 글
    pub feedback: String,
}

impl TestChange {
    /// 테스트가 약해졌을 수 있다는 신호가 있는지다.
    pub fn weakened(&self) -> bool {
        !self.deleted.is_empty()
            || !self.unreadable.is_empty()
            || self.skips_added > 0
            || self.asserts_removed > self.asserts_added
            || !self.harness.is_empty()
    }

    /// 테스트 파일을 지웠거나 건너뛰기 표시를 더했으면 그 사유다.
    /// 경로를 읽지 못한 파일이 있어도 테스트를 지웠는지 알 수 없으므로 같게 본다.
    /// `weakened`의 다른 신호(단언 줄 증감, 실행 설정 파일)는 리팩터링에서도 흔해 여기서 보지 않는다.
    pub fn removed(&self) -> Option<Weakening> {
        let feedback =
            prompt::feedback_tests_weakened(&self.deleted, &self.skipped, &self.unreadable)?;
        let mut found = Vec::new();
        if !self.deleted.is_empty() {
            found.push(format!(
                "테스트 파일을 지웠습니다: {}",
                code_spans(&self.deleted)
            ));
        }
        if !self.skipped.is_empty() {
            found.push(format!(
                "테스트에 건너뛰기 표시를 {}줄 더했습니다: {}",
                self.skips_added,
                code_spans(&self.skipped)
            ));
        }
        if !self.unreadable.is_empty() {
            found.push(format!(
                "diff의 파일 머리를 읽지 못해 테스트를 지웠는지 확인하지 못했습니다: {}",
                code_spans(&self.unreadable)
            ));
        }
        let reason = format!(
            "{}\n일감 본문에 `{}` 줄이 없어 올리지 않았습니다.",
            found.join("\n"),
            spec::ALLOW_TEST_DELETION
        );
        Some(Weakening { reason, feedback })
    }

    /// 검토 요청 본문과 리뷰 지시에 넣는 한 줄이다.
    pub fn summary(&self) -> String {
        let mut s = match self.files {
            0 => "테스트 파일 변경 없음".to_string(),
            files => format!(
                "테스트 파일 {files}개 변경(삭제 {}개), 건너뛰기 표시 추가 {}줄, 단언 줄 +{}/-{}",
                self.deleted.len(),
                self.skips_added,
                self.asserts_added,
                self.asserts_removed
            ),
        };
        if !self.harness.is_empty() {
            s += &format!(
                ", 테스트 실행 설정 파일 {}개 변경 ({})",
                self.harness.len(),
                code_spans(&self.harness)
            );
        }
        if !self.unreadable.is_empty() {
            s += &format!(", 이름을 읽지 못한 파일 {}개", self.unreadable.len());
        }
        s
    }
}

/// 경로 중 테스트 파일로 보이는 것을 고른다.
pub fn test_files(paths: &[String]) -> Vec<&str> {
    let paths = paths.iter().map(String::as_str);
    paths.filter(|p| is_test(p)).collect()
}

/// diff 전체의 크기다. 테스트 파일은 `count_test_changes`와 같은 경로 규칙으로 가린다.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub files: usize,
    pub added: usize,
    pub removed: usize,
    pub test_added: usize,
    pub test_removed: usize,
}

/// unified diff를 읽어 바뀐 파일 수와 추가·삭제 줄 수를 센다. 이진 파일은 줄 0이다.
pub fn size(diff: &str) -> Size {
    let mut s = Size::default();
    let mut in_test = false;
    let heads = heads(diff);
    for (kind, _) in lines(diff) {
        match kind {
            Kind::File => {
                in_test = is_test(&heads[s.files].to);
                s.files += 1;
            }
            Kind::Added => {
                s.added += 1;
                s.test_added += usize::from(in_test);
            }
            Kind::Removed => {
                s.removed += 1;
                s.test_removed += usize::from(in_test);
            }
            _ => {}
        }
    }
    s
}

impl Size {
    /// 검토 요청 본문에 넣는 한 줄이다.
    pub fn summary(&self) -> String {
        format!(
            "변경 크기: 파일 {}개, 추가 {}줄, 삭제 {}줄 (테스트 파일 추가 {}줄, 삭제 {}줄)",
            self.files, self.added, self.removed, self.test_added, self.test_removed
        )
    }
}

/// 의존성 선언이나 잠금 파일의 이름이다. 폴더 깊이와 상관없이 경로의 마지막 이름으로 맞춘다.
const DEPENDENCY_NAMES: &[&str] = &[
    "go.mod",
    "go.sum",
    "package.json",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "pyproject.toml",
    "uv.lock",
    "poetry.lock",
    "Pipfile",
    "Pipfile.lock",
    "Cargo.toml",
    "Cargo.lock",
    "Gemfile",
    "Gemfile.lock",
    "build.gradle",
    "build.gradle.kts",
    "gradle.lockfile",
    "pom.xml",
];

/// 바뀐 파일 중 의존성 파일을 이름순으로 준다. `requirements*.txt`도 맞춘다.
pub fn dependency_files(files: &[String]) -> Vec<&str> {
    let known = |f: &&str| {
        let name = base(f);
        DEPENDENCY_NAMES.contains(&name)
            || name.starts_with("requirements") && name.ends_with(".txt")
    };
    let mut out: Vec<&str> = files.iter().map(String::as_str).filter(known).collect();
    out.sort_unstable();
    out
}

/// 검토 요청 본문 맨 앞에 둘 의존성 변경 절이다. 의존성 파일이 없으면 빈 글이다. 막지는 않는다.
pub fn dependency_note(files: &[String]) -> String {
    let deps = dependency_files(files);
    if deps.is_empty() {
        return String::new();
    }
    let list: String = deps
        .iter()
        .map(|f| format!("- {}\n", code_span(f)))
        .collect();
    format!(
        "## 의존성 변경\n\n의존성 선언이나 잠금 파일이 바뀌었습니다. \
        새 패키지 이름과 받는 주소를 병합 전에 직접 확인해 주세요.\n\n{list}\n"
    )
}

/// Go `unicode.IsPrint`가 거짓인 글자.
static UNPRINTABLE: LazyLock<Regex> = LazyLock::new(|| re(r"[^\p{L}\p{M}\p{N}\p{P}\p{S} ]"));

/// 에이전트가 정한 경로를 마크다운 인라인 코드 하나로 적는다.
/// 출력되지 않는 글자(줄바꿈 등)가 있으면 Go 따옴표 표기로 바꿔 한 줄로 두고, 경로 안의 가장 긴 백틱보다 하나 긴 백틱으로
/// 감싸 경로가 코드 밖으로 나가 제목·링크로 보이지 않게 한다(CommonMark 코드 스팬).
fn code_span(path: &str) -> String {
    let path = if UNPRINTABLE.is_match(path) {
        quote(path)
    } else {
        path.to_string()
    };
    let longest = path.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    if longest == 0 {
        return format!("`{path}`");
    }
    let fence = "`".repeat(longest + 1);
    format!("{fence} {path} {fence}")
}

/// 경로들을 저마다 인라인 코드로 적어 한 줄로 잇는다.
pub(super) fn code_spans(paths: &[String]) -> String {
    let spans: Vec<String> = paths.iter().map(|p| code_span(p)).collect();
    spans.join(", ")
}

/// Go `strconv.Quote`. `gocompat::gofmt::quote`는 출력되는 글자를 어림으로 가려서 태그 문자나 배정되지 않은 글자를 그대로 둔다.
/// 여기서는 보이지 않는 글자가 남지 않아야 하므로 ASCII 밖의 글자를 직접 가른다.
fn quote(s: &str) -> String {
    let escape = |c: char| {
        let one = c.to_string();
        if c.is_ascii() {
            let quoted = gofmt::quote(&one);
            quoted[1..quoted.len() - 1].to_string()
        } else if !UNPRINTABLE.is_match(&one) {
            one
        } else if u32::from(c) < 0x10000 {
            format!("\\u{:04x}", u32::from(c))
        } else {
            format!("\\U{:08x}", u32::from(c))
        }
    };
    format!("\"{}\"", s.chars().map(escape).collect::<String>())
}
