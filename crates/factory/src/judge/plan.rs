//! 무엇을 할지 고르는 판정: 점검의 주기와 지문, 그림자 병합, 재작업과 다시 볼 일감, 요약 글, `init`의 제안.
//!
//! 저널과 창구에서 읽은 값과 지금 시각은 부르는 쪽이 준다.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use gocompat::{gofmt, json};
use jiff::civil::Date;
use jiff::{SignedDuration, Span, Timestamp, Zoned};
use regex::{Captures, Regex};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};

use super::diff::{dependency_files, test_files, Size, TestChange};
use super::paths::{base, inside, Rules, CONFIG_PATH};
use super::re;
use crate::core::Task;

/// 간격을 잴 때 빼 주는 시간이다. 매주 같은 시각에 도는 cron이 몇 초 일찍 시작해도 한 주를 건너뛰지 않는다.
const CHECK_SLACK: SignedDuration = SignedDuration::from_hours(1);

/// 대상 레포가 정한 점검에서 결과에 닿는 설정이다. 완료 조건과 범위는 결과에 닿지 않는다.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct CheckCommand<'a> {
    pub run: &'a str,
    pub network: bool,
    /// 설정에 적지 않았으면 `None`. Go는 빈 목록과 다르게 해시한다
    pub paths: Option<&'a [String]>,
}

impl CheckCommand<'_> {
    /// 기준선에 적는 해시. 점검의 설정이 바뀌었는지 본다.
    pub fn sha(&self) -> serde_json::Result<String> {
        Ok(sha256(&json::marshal(self)?))
    }
}

fn sha256(s: &str) -> String {
    format!("{:x}", Sha256::digest(s))
}

/// 점검 하나의 지난 기록이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastCheck {
    pub command_sha: String,
    pub base_sha: String,
    pub ran_at: Timestamp,
    /// 지난 결과를 보지 않고 전체로 돌린 때
    pub full_at: Timestamp,
}

/// 점검 하나를 어떻게 돌릴지다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckPlan {
    /// 돌리지 않는다. 글은 그 까닭이다
    Skip(&'static str),
    /// 돌리고 지난 결과와 같은 실패면 일감 창구에 묻지 않는다
    Run,
    /// 지난 결과와 `paths`를 보지 않고 돌려 일감까지 만든다
    Full,
}

/// 기록을 보고 이번에 점검을 돌릴지 정한다. `every`와 `full_every`는 날수이고 `every`가 0이면 늘 돌린다.
/// `changed`는 받은 커밋 뒤로 base에서 바뀐 파일이다. 그 커밋을 모르면 `None`이고 점검을 돌린다. 필요할 때만 부른다.
pub fn plan_check<E>(
    command: &CheckCommand,
    sha: &str,
    every: i64,
    full_every: i64,
    last: Option<&LastCheck>,
    now: Timestamp,
    changed: impl FnOnce(&str) -> Result<Option<Vec<String>>, E>,
) -> Result<CheckPlan, E> {
    let due = |at: Timestamp, days: i64| {
        now.duration_since(at) >= SignedDuration::from_hours(days * 24) - CHECK_SLACK
    };
    let Some(last) = last.filter(|l| l.command_sha == sha) else {
        return Ok(CheckPlan::Full);
    };
    if every > 0 && !due(last.ran_at, every) {
        return Ok(CheckPlan::Skip("주기 전"));
    }
    if due(last.full_at, full_every) {
        return Ok(CheckPlan::Full);
    }
    if let Some(paths) = command.paths.filter(|p| !p.is_empty()) {
        let files = changed(&last.base_sha)?;
        if files.is_some_and(|f| inside(&Rules::new(paths), &f).is_empty()) {
            return Ok(CheckPlan::Skip("바뀐 파일 없음"));
        }
    }
    Ok(CheckPlan::Run)
}

static ANSI_CODE: LazyLock<Regex> = LazyLock::new(|| re(r"\x1b\[[0-9;?]*[ -/]*[@-~]"));
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?",
        r"(Z|[+-][0-9]{2}:[0-9]{2})"
    ))
});
static DURATION: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?-u:\b)([0-9]+h)?([0-9]+m)?[0-9]+(\.[0-9]+)?(ns|µs|us|ms|s)(?-u:\b)"));
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)0x[0-9a-fA-F]+(?-u:\b)"));
static FILE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(\.[A-Za-z][A-Za-z0-9]*|(?-u:\b)Makefile|(?-u:\b)Dockerfile):[0-9]+(:[0-9]+)?")
});

/// 점검 출력에서 실행마다 달라지는 것(색, 작업 폴더, 시각, 걸린 시간, 주소, 줄 번호, 줄 순서)을 지운 뒤의 해시다.
/// 그 밖의 숫자와 이름은 그대로라 바뀌면 다른 결과다.
/// macOS의 임시 폴더처럼 링크를 따라간 경로로 찍는 도구가 있어 그 경로가 다르면 `resolved`로 준다.
pub fn check_fingerprint(output: &str, work_dir: &str, resolved: Option<&str>) -> String {
    let mut out = ANSI_CODE.replace_all(output, "").into_owned();
    for dir in resolved.into_iter().chain([work_dir]) {
        out = out.replace(dir, "<work>");
    }
    let out = TIMESTAMP.replace_all(&out, "<time>");
    let out = DURATION.replace_all(&out, "<dur>");
    let out = ADDRESS.replace_all(&out, "<addr>");
    let out = FILE_LINE.replace_all(&out, |c: &Captures| {
        let numbers = if c.get(2).is_some() { 2 } else { 1 };
        format!("{}{}", &c[1], ":<n>".repeat(numbers))
    });
    let lines: BTreeSet<&str> = out
        .split('\n')
        .map(|line| line.trim_end_matches([' ', '\t', '\r']))
        .filter(|line| !line.is_empty())
        .collect();
    sha256(&lines.into_iter().collect::<Vec<_>>().join("\n"))
}

/// 통과한 점검 하나에서 보이는 경고 줄의 상한이다.
const WARNINGS_MAX: usize = 20;
const WARNING: &str = "경고";

/// 가린 점검 출력에서 `경고`로 시작하는 줄이다. 상한을 넘으면 마지막에 남은 개수를 적는다.
pub fn check_warnings(output: &str) -> Vec<String> {
    let lines = output.split('\n').filter(|line| line.starts_with(WARNING));
    let mut out: Vec<String> = lines
        .map(|line| line.trim_end_matches('\r').to_string())
        .collect();
    let more = out.len().saturating_sub(WARNINGS_MAX);
    if more > 0 {
        out.truncate(WARNINGS_MAX);
        out.push(format!("{WARNING}\t그 밖 {more}개"));
    }
    out
}

/// 출력을 본문의 코드 블록 안에 가둔다. 코드 블록을 닫을 수 있는 글자의 줄과,
/// 숨은 글로 지워지면서 뒤의 완료 조건과 범위 절까지 가져갈 주석의 머리를 빈칸으로 끊는다.
/// 울타리의 글자를 둘 다 끊는다. Jira로 옮길 때는 두 가지 모두 `{noformat}`이 된다.
fn inside_block(output: &str) -> String {
    static FENCE_RUN: LazyLock<Regex> = LazyLock::new(|| re("`{3,}|~{3,}"));
    let apart = |run: &Captures| vec![&run[0][..1]; run[0].len()].join(" ");
    FENCE_RUN
        .replace_all(output, apart)
        .replace("<!--", "<! --")
}

/// 실패한 점검의 일감 본문이다. `output`은 가린 출력의 끝이고, `done`과 `scope`는 점검이 정한 추가 완료 조건과 범위다.
pub fn check_body(
    base: &str,
    run: &str,
    output: &str,
    done: &[String],
    scope: &[String],
) -> String {
    let output = inside_block(output);
    let mut body = format!("{base} 브랜치에서 점검 `{run}`이 실패했습니다.\n\n```\n{output}\n```\n\n## 완료 조건\n\n- `{run}`이 0으로 끝난다\n");
    for item in done {
        body += &format!("- {}\n", item.trim());
    }
    if !scope.is_empty() {
        let scope = scope.join("`, `");
        body += &format!("\n## 범위\n\n- 고쳐도 되는 경로: `{scope}`\n");
    }
    body
}

/// 점검 일감의 끝에 붙일 최근 병합 목록이다. 병합마다 일감 ID, 제목, 주소이고 없으면 빈 글이다.
/// 원인을 판정하지 않고 사람이 볼 후보만 늘어놓는다.
pub fn merged_list(days: i64, merged: &[[String; 3]]) -> String {
    if merged.is_empty() {
        return String::new();
    }
    let lines: String = merged
        .iter()
        .map(|parts| format!("- {}\n", parts.join(" ")))
        .collect();
    format!("\n## 최근 병합한 팩토리 검토 요청\n\n최근 {days}일 안에 병합을 확인한 것입니다. 이 실패의 원인인지는 확인하지 않았습니다.\n\n{lines}")
}

/// `-since`의 값을 읽는다. `7d`는 `now`에서 7일 전이고 `2026-12-01`은 그날 0시다.
/// `4w`는 28일 전이 든 주의 월요일 0시다. 그때부터 지금까지가 온 주 넷과 이번 주다. `0w`는 이번 주 월요일 0시다.
/// 읽을 수 없으면 `None`이다.
pub fn parse_since(value: &str, now: &Zoned) -> Option<Zoned> {
    if let Some(days) = value.strip_suffix('d').and_then(|n| n.parse::<i64>().ok()) {
        let span = Span::new().try_days(days).ok().filter(|_| days > 0);
        if let Some(at) = span.and_then(|span| now.checked_sub(span).ok()) {
            return Some(at);
        }
    }
    let digits = |n: &&str| n.bytes().all(|b| b.is_ascii_digit());
    if let Some(weeks) = value.strip_suffix('w').filter(digits) {
        // 16비트로 읽어 날짜 계산이 넘치는 큰 수를 거른다
        if let Ok(weeks) = weeks.parse::<u16>() {
            let past = i64::from(now.weekday().to_monday_zero_offset());
            let monday = Span::new().days(i64::from(weeks) * 7 + past);
            return midnight(now.date().checked_sub(monday).ok()?, now);
        }
    }
    let shaped = value.len() == 10 && value.bytes().all(|b| b.is_ascii_digit() || b == b'-');
    midnight(value.parse().ok().filter(|_| shaped)?, now)
}

fn midnight(day: Date, now: &Zoned) -> Option<Zoned> {
    day.to_zoned(now.time_zone().clone()).ok()
}

/// 지난 시간을 가장 큰 단위 하나로 적는다.
pub fn age(from: Timestamp, now: Timestamp) -> String {
    let past = now.duration_since(from);
    if past >= SignedDuration::from_hours(24) {
        format!("{}일", past.as_hours() / 24)
    } else if past >= SignedDuration::from_hours(1) {
        format!("{}시간", past.as_hours())
    } else {
        format!("{}분", past.as_mins().max(0))
    }
}

/// 그림자 병합의 위험 등급.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    Low,
    Medium,
    High,
}

impl Risk {
    /// 저널에 적는 글자.
    pub fn as_str(self) -> &'static str {
        match self {
            Risk::Low => "low",
            Risk::Medium => "medium",
            Risk::High => "high",
        }
    }
}

// 등급의 경계값이다. 근거 자료 없이 정한 값이라 판정 자료가 쌓이면 사람이 고친다(docs/결정.md).
/// 바뀐 파일이 이보다 많으면 high
const HIGH_RISK_FILES: usize = 20;
/// 추가와 삭제의 합이 이보다 많으면 high
const HIGH_RISK_LINES: usize = 400;
/// 테스트가 함께 바뀐 작은 변경의 파일 수
const LOW_RISK_FILES: usize = 3;
/// 그 변경의 추가와 삭제의 합
const LOW_RISK_LINES: usize = 50;

/// 올릴 변경에서 기계로 센 값이다. 에이전트의 설명은 넣지 않는다.
#[derive(Clone, Copy)]
pub struct ShadowInput<'a> {
    pub files: &'a [String],
    pub size: Size,
    pub tests: &'a TestChange,
    pub attempt: i64,
    /// 검증이 다시 돌려서 통과함
    pub flaky: bool,
    /// 첫 리뷰어가 승인함
    pub reviewed: bool,
    /// 두 번째 리뷰어가 승인함
    pub second_reviewed: bool,
}

/// 「자동 병합했다면」의 판정이다. 저널에 적기만 한다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowVerdict {
    pub risk: Risk,
    pub merge: bool,
    /// 병합하지 않는다고 본 까닭. 쉼표로 나누고 `merge`면 빈 값
    pub reason: String,
}

/// 위험 등급을 매기고 그 등급의 조건을 채웠는지 본다. high는 늘 병합하지 않는다.
pub fn judge_shadow(i: &ShadowInput) -> ShadowVerdict {
    let risk = shadow_risk(i);
    let mut reasons = Vec::new();
    if risk == Risk::High {
        reasons.push("high_risk");
    } else {
        let checks = [
            (!i.reviewed, "no_review"),
            (
                risk == Risk::Medium && !i.second_reviewed,
                "no_second_review",
            ),
            (i.attempt > 1, "retried"),
            (i.flaky, "flaky"),
        ];
        reasons.extend(checks.iter().filter(|(hit, _)| *hit).map(|(_, why)| *why));
    }
    ShadowVerdict {
        risk,
        merge: reasons.is_empty(),
        reason: reasons.join(","),
    }
}

/// 위에서부터 처음 맞는 등급이다.
fn shadow_risk(i: &ShadowInput) -> Risk {
    let files = i.files.len();
    let lines = i.size.added + i.size.removed;
    if !dependency_files(i.files).is_empty()
        || i.tests.weakened()
        || i.files.iter().any(|f| risky_path(f))
        || files > HIGH_RISK_FILES
        || lines > HIGH_RISK_LINES
    {
        return Risk::High;
    }
    let docs = i.files.iter().all(|f| f.ends_with(".md"));
    let tests = test_files(i.files).len();
    let small = files <= LOW_RISK_FILES && lines <= LOW_RISK_LINES && tests > 0;
    if docs || tests == files || small {
        return Risk::Low;
    }
    Risk::Medium
}

/// SQL 파일, `migrations` 폴더 아래, Dockerfile이다.
fn risky_path(file: &str) -> bool {
    let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
    file.ends_with(".sql")
        || base(file).starts_with("Dockerfile")
        || folder.split('/').any(|part| part == "migrations")
}

/// 준비된 일감을 처리할 순서로 놓는다. 우선순위가 먼저고 같으면 ID순이다.
pub fn sort_ready(tasks: &mut [Task]) {
    tasks.sort_by(|a, b| (a.priority, &a.id).cmp(&(b.priority, &b.id)));
}

/// 검토 중인 일감 가운데 재작업할지 볼 것이다.
/// 닫히지 않은 실행이 있는 일감(`unfinished`)은 그 실행이 다루던 요청이 아직 처리 중이라 뺀다.
pub fn rework_candidates<'a>(in_review: &'a [Task], unfinished: &[String]) -> Vec<&'a Task> {
    let free = |t: &&Task| !unfinished.contains(&t.id);
    in_review.iter().filter(free).collect()
}

/// 실패한 check로 재작업을 열지다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CiRework {
    Start,
    /// 이 커밋의 실패로 이미 재작업을 열었거나 볼 실패가 없음
    Nothing,
    /// 상한에 닿음. 커밋마다 한 번 알린다
    LimitReached,
}

/// `failed`는 실패한 check 수, `handled`는 그 커밋으로 이미 재작업을 열었는지, `total`은 일감의 CI 재작업 수다.
/// `max`가 0 이하면 CI 재작업을 하지 않는다.
pub fn ci_rework(failed: usize, handled: bool, total: i64, max: i64) -> CiRework {
    if max <= 0 || failed == 0 || handled {
        CiRework::Nothing
    } else if total >= max {
        CiRework::LimitReached
    } else {
        CiRework::Start
    }
}

/// 검토를 오래 기다린 일감을 지금 알려야 하면 기다린 날수다. 올린 때와 마지막으로 알린 때 가운데 늦은 쪽부터 `every`가 지나야 한다.
/// 날수는 올린 때부터 센다. `every`가 0 이하면 알리지 않는다.
pub fn review_reminder(
    published: Timestamp,
    reminded: Option<Timestamp>,
    every: SignedDuration,
    now: Timestamp,
) -> Option<i64> {
    let last = reminded.map_or(published, |r| r.max(published));
    let due = every > SignedDuration::ZERO && now.duration_since(last) >= every;
    due.then(|| whole_days(published, now))
}

fn whole_days(from: Timestamp, to: Timestamp) -> i64 {
    to.duration_since(from).as_hours() / 24
}

/// 요약에 나오는 일감 하나와 그 근거인 실행이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewsEntry {
    pub task_id: String,
    pub title: String,
    pub outcome: String,
    pub url: String,
    /// 그 실행이 끝난 때
    pub ended: Timestamp,
    /// 그 실행이 멈춘 원인. 모르면 빈 값
    pub cause: String,
    /// 병합 시점 head가 올린 커밋 그대로인지. 모르면 `None`
    pub merged_as_pushed: Option<bool>,
}

/// 한 기간의 소식이다. 목록마다 일감은 한 번만 나온다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct News {
    pub published: Vec<NewsEntry>,
    pub handed: Vec<NewsEntry>,
    pub waiting: Vec<NewsEntry>,
    pub merged: Vec<NewsEntry>,
    pub closed: Vec<NewsEntry>,
}

/// 프로젝트 하나의 소식이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectNews {
    pub name: String,
    /// 읽지 못했으면 오류 글
    pub news: Result<News, String>,
    /// 결과물 창구가 검토 요청의 결말을 아는지. 모르면 검토 대기, 병합, 닫힘을 적지 않는다
    pub settles: bool,
    /// 이 프로젝트의 비밀값 목록을 만들지 못했다. 하나라도 있으면 글에서 일감 목록과 오류 내용을 뺀다
    pub unlisted: bool,
}

/// 일감 목록을 뺀 요약의 끝에 적는 안내다. 오류 내용은 명령의 오류 글에만 남는다.
const WITHHELD_NOTE: &str = "비밀값 목록을 만들지 못한 프로젝트가 있어 일감 제목과 주소, 오류 내용을 뺐습니다 (digest를 돌린 곳의 오류를 확인합니다)";

/// 요약 글을 만든다. 어느 프로젝트에도 소식이 없고 읽지 못한 프로젝트도 없으면 `None`이다.
/// 비밀값 목록을 만들지 못한 프로젝트가 있으면 무엇을 가려야 할지 다 알 수 없어 건수와 읽지 못했다는 안내만 남긴다.
/// 프로젝트별 건수 줄을 모두 앞에 두고 일감 목록을 뒤에 둔다. 긴 글을 나누거나 자르는 창구에서도 건수는 첫 메시지에 남는다.
pub fn digest_message(since: &Zoned, now: Timestamp, projects: &[ProjectNews]) -> Option<String> {
    let (mut counts, mut lists) = (Vec::new(), Vec::new());
    let withhold = projects.iter().any(|p| p.unlisted);
    for p in projects {
        match &p.news {
            Err(_) if withhold => counts.push(format!("{}: 읽지 못함", p.name)),
            Err(e) => counts.push(format!("{}: 읽지 못함 ({e})", p.name)),
            Ok(news) => {
                if let Some((count, list)) = project_news(news, p.settles, now) {
                    counts.push(format!("{}: {count}", p.name));
                    lists.push(format!("== {}\n{list}", p.name));
                }
            }
        }
    }
    if counts.is_empty() {
        return None;
    }
    let head = format!(
        "[요약] {} 이후 (프로젝트 {}개)",
        since.strftime("%Y-%m-%d %H:%M"),
        projects.len()
    );
    if withhold {
        lists = vec![WITHHELD_NOTE.to_string()];
    }
    let mut parts = vec![head, counts.join("\n")];
    parts.append(&mut lists);
    Some(parts.join("\n\n"))
}

/// 프로젝트의 건수 줄과 일감 목록. 소식이 없으면 `None`이다.
fn project_news(news: &News, settles: bool, now: Timestamp) -> Option<(String, String)> {
    type Line = fn(&NewsEntry, Timestamp) -> String;
    let url: Line = |e, _| e.url.clone();
    let handed: Line = |e, _| match e.cause.as_str() {
        "" => format!("({})", e.outcome),
        cause => format!("({}, {cause})", e.outcome),
    };
    let waiting: Line = |e, now| format!("{}일째 {}", whole_days(e.ended, now), e.url);
    let mut sections = vec![
        ("올라감", &news.published, url, String::new()),
        (
            "사람에게 넘어감",
            &news.handed,
            handed,
            cause_note(&news.handed),
        ),
    ];
    if settles {
        sections.extend([
            ("검토 대기", &news.waiting, waiting, String::new()),
            ("병합", &news.merged, url, merged_note(&news.merged)),
            ("닫힘", &news.closed, url, String::new()),
        ]);
    }
    let (mut counts, mut list) = (Vec::new(), Vec::new());
    for (head, entries, line, note) in sections {
        counts.push(format!("{head} {}{note}", entries.len()));
        if entries.is_empty() {
            continue;
        }
        list.push(head.to_string());
        let lines = entries.iter();
        list.extend(lines.map(|e| format!("- {} {} {}", e.task_id, e.title, line(e, now))));
    }
    (!list.is_empty()).then(|| (counts.join(", "), list.join("\n")))
}

/// 병합 수 옆에 붙일 말. 병합 시점 head를 아는 병합 중 올린 커밋 그대로인 것의 수다. 아는 병합이 없으면 붙이지 않는다.
fn merged_note(merged: &[NewsEntry]) -> String {
    let known: Vec<bool> = merged.iter().filter_map(|e| e.merged_as_pushed).collect();
    if known.is_empty() {
        return String::new();
    }
    let same = known.iter().filter(|same| **same).count();
    format!(" (손대지 않음 {same})")
}

/// 사람에게 넘어간 수 옆에 붙일 원인별 수다. 많은 순, 같으면 이름순이다. 원인을 아는 일감이 없으면 빈 글이다.
fn cause_note(entries: &[NewsEntry]) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for e in entries.iter().filter(|e| !e.cause.is_empty()) {
        *counts.entry(&e.cause).or_default() += 1;
    }
    let mut counts: Vec<(&str, usize)> = counts.into_iter().collect();
    if counts.is_empty() {
        return String::new();
    }
    counts.sort_by_key(|(_, n)| Reverse(*n));
    let parts: Vec<String> = counts.iter().map(|(c, n)| format!("{c} {n}")).collect();
    format!(" ({})", parts.join(", "))
}

/// 레포 맨 위의 파일을 보고 짐작한 준비·검증 명령이다. 아는 것이 없으면 모두 비어 있다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Suggestion {
    /// 빌드 도구의 이름
    pub stack: String,
    pub setup: Vec<String>,
    pub verify: Vec<String>,
}

/// 빌드 도구의 표시 파일로 준비·검증 명령을 짐작한다. `scripts`는 `package.json`의 scripts에 있는 이름이다.
pub fn suggest(files: &[String], scripts: &[String]) -> Suggestion {
    let has = |name: &str| files.iter().any(|f| f == name);
    let known = |stack: &str, setup: &[&str], verify: &[&str]| Suggestion {
        stack: stack.to_string(),
        setup: setup.iter().map(|c| c.to_string()).collect(),
        verify: verify.iter().map(|c| c.to_string()).collect(),
    };
    if has("go.mod") {
        let gofmt = r#"test -z "$("$(go env GOROOT)/bin/gofmt" -l . | tee /dev/stderr)""#;
        let verify = [gofmt, "go vet ./...", "go test ./..."];
        return known("Go", &["go mod download"], &verify);
    }
    if has("Cargo.toml") {
        let verify = ["cargo fmt --check", "cargo test --offline"];
        return known("Rust", &["cargo fetch"], &verify);
    }
    if has("gradlew") {
        let setup = ["./gradlew --no-daemon testClasses"];
        return known("Gradle", &setup, &["./gradlew --no-daemon --offline test"]);
    }
    if has("pom.xml") {
        let setup = ["mvn -q dependency:go-offline"];
        return known("Maven", &setup, &["mvn -q -o test"]);
    }
    if has("package.json") {
        let (tool, install) = if has("pnpm-lock.yaml") {
            ("pnpm", "pnpm install --frozen-lockfile")
        } else if has("yarn.lock") {
            ("yarn", "yarn install --frozen-lockfile")
        } else {
            ("npm", "npm ci")
        };
        let names = ["lint", "typecheck", "test", "build"];
        let verify = names.iter().filter(|n| scripts.iter().any(|s| s == *n));
        return Suggestion {
            stack: format!("Node ({tool})"),
            setup: vec![install.to_string()],
            verify: verify.map(|n| format!("{tool} run {n}")).collect(),
        };
    }
    if has("pyproject.toml") || has("requirements.txt") || has("setup.py") {
        return known("Python", &[], &["python3 -m unittest discover -q"]);
    }
    Suggestion::default()
}

/// `package.json`의 scripts에 있는 이름이다. Go처럼 필드 이름의 대소문자를 가리지 않고 `null`은 없는 것으로 본다.
pub fn package_scripts(text: &str) -> Result<Vec<String>, String> {
    let wrong = |why: &str| format!("package.json: {why}");
    let package: Option<Map<String, Value>> =
        serde_json::from_str(text).map_err(|e| wrong(&e.to_string()))?;
    let mut names = Vec::new();
    for (key, value) in package.unwrap_or_default() {
        if !key.eq_ignore_ascii_case("scripts") || value.is_null() {
            continue;
        }
        let Value::Object(scripts) = value else {
            return Err(wrong("scripts가 이름과 명령의 묶음이 아닙니다"));
        };
        if !scripts.values().all(|v| v.is_string() || v.is_null()) {
            return Err(wrong("scripts에 글이 아닌 명령이 있습니다"));
        }
        names.extend(scripts.into_iter().map(|(name, _)| name));
    }
    Ok(names)
}

static GITHUB_REPO: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:https://github\.com/|git@github\.com:)([^/]+)/([^/]+?)(?:\.git)?/?$")
});

/// 프로젝트 설정 파일의 초안이다. 일감 창구는 주소가 GitHub면 그 레포의 이슈, 아니면 로컬 폴더다.
pub fn project_config(repo_url: &str, base: &str) -> String {
    let tracker = match GITHUB_REPO.captures(repo_url) {
        Some(m) => format!(
            r#"tracker:
  kind: github
  owner: {}
  repo: {}
  ready_label: ready
  allowed_authors: []           # 꼭 채운다: 일감을 맡기고 수정 요청을 낼 수 있는 GitHub 계정
publisher: {{kind: github}}       # 환경변수 GITHUB_TOKEN 필요"#,
            gofmt::quote(&m[1]),
            gofmt::quote(&m[2])
        ),
        None => "\
tracker: {kind: localmd}        # tasks/ 폴더의 md 파일이 일감
publisher: {kind: local}        # 검토 요청은 changes/ 폴더에 기록"
            .to_string(),
    };
    format!(
        r#"repo: {{url: {}, base: {}}}
{tracker}
notifier: {{kind: log}}
sandbox:
  kind: docker
  image: factory-agent            # images/agent로 만든다. 빌드 도구가 든 이미지로 바꾼다
  agent_allow: [api.anthropic.com]
  proxy_image: factory-proxy      # images/proxy로 만든다
  agent_env: [ANTHROPIC_API_KEY]
  memory: 4g
  cpus: "2"
agent: {{command: [claude, -p, --permission-mode, acceptEdits]}}
reviewer: {{command: [claude, -p]}}
limits: {{max_attempts: 3, max_minutes: 30, max_tasks_per_poll: 1}}
"#,
        gofmt::quote(repo_url),
        gofmt::quote(base)
    )
}

impl Suggestion {
    /// 대상 레포에 둘 설정 파일의 초안이다.
    pub fn target_config(&self) -> serde_json::Result<String> {
        let list = |key: &str, commands: &[String]| -> serde_json::Result<String> {
            if commands.is_empty() {
                return Ok(String::new());
            }
            let mut out = format!("{key}:\n");
            for command in commands {
                // JSON 문자열은 YAML 문자열이다
                out += &format!("  - {}\n", json::marshal(command)?);
            }
            Ok(out)
        };
        let verify = if self.verify.is_empty() {
            "verify: []   # 꼭 채운다: 통과해야 올려도 되는 명령 (테스트, 린트)\n".to_string()
        } else {
            list("verify", &self.verify)?
        };
        Ok(format!(
            "# factory init이 만든 초안이다. 명령을 이 레포에서 직접 돌려 보고 고친 뒤 기본 브랜치에 {CONFIG_PATH}로 둔다.\n{}{verify}",
            list("setup", &self.setup)?
        ))
    }
}
