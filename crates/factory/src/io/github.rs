//! GitHub 이슈와 마일스톤을 일감 창구로, PR을 결과물 창구로 쓴다. Go `internal/github`.
//!
//! 이슈의 상태는 열림과 닫힘뿐이라 레이블로 잇는다: 레이블이 없으면 draft, 접수 레이블(보통 ready)만 있으면 ready,
//! `status:in-progress`, `status:review`, 닫힘은 done. 선행 일감은 본문의 "Blocked by #12" 줄에서 읽는다.

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use gocompat::gofmt::quote;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use regex::Regex;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use super::http::{self, decode, query, segment, Auth, Method, Request, Url};
use super::re;
use crate::core::{priority_rank, Feedback, Status, Task};
use crate::judge::outgoing::{Masked, Masker};
use crate::roles::{
    self, Cancel, ChangeRequest, Created, FailedChecks, MergeCommit, ReviewEnd, ReviewedChange,
    RoleError, Settled,
};

const API: &str = "https://api.github.com";
const LABEL_IN_PROGRESS: &str = "status:in-progress";
const LABEL_REVIEW: &str = "status:review";
/// 점검이 만든 이슈
const LABEL_CHECK: &str = "factory-check";
const LABEL_BUG: &str = "bug";
const PRIORITY_PREFIX: &str = "priority:";
const PER_PAGE: usize = 100;
/// 질의에 적는 `PER_PAGE`다.
const PER_PAGE_TEXT: &str = "100";

/// PR 병합(`PUT /pulls/{번호}/merge`)과 브랜치 병합(`POST /merges`) 경로다.
/// 병합을 부르는 글자는 소스 전체에서 이 줄에만 있다(`tests/boundary.rs`의 `source_has_no_merge_call`).
const MERGE_ENDPOINT: &str = r"^/(pulls/[^/]+/merge|merges)/?$";

static MERGES: LazyLock<Regex> = LazyLock::new(|| re(MERGE_ENDPOINT));
static BLOCKED_BY: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?im)^[\t\n\f\r ]*(?:[-*][\t\n\f\r ]*)?blocked by:?[\t\n\f\r ]*(.+)$"));
static ISSUE_REF: LazyLock<Regex> = LazyLock::new(|| re(r"#([0-9]+)"));

/// 레포 하나에 대한 REST 호출. 토큰을 들고 있으므로 `Debug`를 구현하지 않는다.
#[derive(Clone)]
pub struct Client {
    http: http::Client,
    base: String,
    token: String,
    owner: String,
    repo: String,
}

impl Client {
    /// `token`이 비면 인증 헤더를 보내지 않는다.
    pub fn new(token: &str, owner: &str, repo: &str) -> Result<Client, RoleError> {
        Ok(Client {
            http: http::Client::new(http::TIMEOUT)?,
            base: API.into(),
            token: token.into(),
            owner: owner.into(),
            repo: repo.into(),
        })
    }

    /// API의 주소를 바꾼다.
    pub fn at(mut self, base: &str) -> Client {
        self.base = base.trim_end_matches('/').into();
        self
    }

    /// 모든 GitHub 요청이 지나는 곳이다. 답의 본문을 돌려준다.
    /// 병합은 사람만 하므로 병합 경로로 가는 GET 아닌 요청은 보내지 않는다.
    pub fn call(
        &self,
        cx: &Cancel,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Vec<u8>, RoleError> {
        let route = path.split('?').next().unwrap_or_default();
        if method != Method::GET && MERGES.is_match(route) {
            return Err(RoleError::MergeRefused(format!("GitHub {method} {path}")));
        }
        let url = format!("{}/repos/{}/{}{path}", self.base, self.owner, self.repo);
        let url =
            Url::parse(&url).map_err(|_| RoleError::Local("GitHub 주소를 읽지 못함".into()))?;
        let at = at(&method, path);
        let mut request = Request::new(method, url);
        request.accept = "application/vnd.github+json";
        if !self.token.is_empty() {
            request.auth = Auth::Bearer(&self.token);
        }
        request.json = body.map(|b| http::encode(&b)).transpose()?;
        self.http.call(cx, request, &at)
    }

    fn get<T: DeserializeOwned + Default>(&self, cx: &Cancel, path: &str) -> Result<T, RoleError> {
        decode(
            &self.call(cx, Method::GET, path, None)?,
            &at(&Method::GET, path),
        )
    }

    fn post<T: DeserializeOwned + Default>(
        &self,
        cx: &Cancel,
        path: &str,
        body: Value,
    ) -> Result<T, RoleError> {
        decode(
            &self.call(cx, Method::POST, path, Some(body))?,
            &at(&Method::POST, path),
        )
    }

    /// 끝 쪽까지 넘기며 하나씩 `see`에 준다. `see`가 값을 돌려주면 거기서 멈춘다.
    /// 덜 찬 쪽이 끝 쪽이다.
    fn pages<T: DeserializeOwned, R>(
        &self,
        cx: &Cancel,
        path: impl Fn(&str) -> String,
        mut see: impl FnMut(T) -> Option<R>,
    ) -> Result<Option<R>, RoleError> {
        for page in 1.. {
            let list: Vec<T> = self.get(cx, &path(&page.to_string()))?;
            let last = list.len() < PER_PAGE;
            if let Some(found) = list.into_iter().find_map(&mut see) {
                return Ok(Some(found));
            }
            if last {
                break;
            }
        }
        Ok(None)
    }

    /// 열린 마일스톤을 제목으로 찾는다.
    fn milestone(&self, cx: &Cancel, title: &str) -> Result<i64, RoleError> {
        let path = |page: &str| {
            let all = [
                ("state", "open"),
                ("per_page", PER_PAGE_TEXT),
                ("page", page),
            ];
            format!("/milestones?{}", query(&all))
        };
        let same = |m: Milestone| (m.title == title).then_some(m.number);
        self.pages(cx, path, same)?
            .ok_or_else(|| RoleError::Local(format!("열린 마일스톤 {}가 없습니다", quote(title))))
    }

    /// 그 레이블이 붙은 열린 이슈를 하나씩 `see`에 준다. 이슈 목록 API가 함께 주는 PR은 뺀다.
    fn open_issues<R>(
        &self,
        cx: &Cancel,
        label: &str,
        milestone: Option<i64>,
        mut see: impl FnMut(Issue) -> Option<R>,
    ) -> Result<Option<R>, RoleError> {
        let milestone = milestone.map(|n| n.to_string());
        let path = |page: &str| {
            let mut all = vec![
                ("state", "open"),
                ("labels", label),
                ("per_page", PER_PAGE_TEXT),
                ("page", page),
            ];
            all.extend(milestone.as_deref().map(|n| ("milestone", n)));
            format!("/issues?{}", query(&all))
        };
        self.pages(cx, path, |i: Issue| match i.pull_request {
            Some(_) => None,
            None => see(i),
        })
    }
}

/// 오류 글의 머리말이다.
fn at(method: &Method, path: &str) -> String {
    format!("GitHub {method} {path}:")
}

// --- 일감 ---

#[derive(Default, Deserialize)]
#[serde(default)]
struct Milestone {
    number: i64,
    title: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct User {
    login: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Label {
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Issue {
    number: i64,
    title: String,
    body: String,
    state: String,
    html_url: String,
    labels: Vec<Label>,
    milestone: Option<Milestone>,
    pull_request: Option<Value>,
    user: User,
}

impl Issue {
    /// 접수 레이블도 상태 레이블도 없는 열린 이슈는 draft다.
    fn task(self, ready_label: &str) -> Task {
        let (mut ready, mut in_progress, mut review, mut bug) = (false, false, false, false);
        let mut priority = priority_rank("");
        for label in &self.labels {
            match label.name.as_str() {
                name if name == ready_label => ready = true,
                LABEL_IN_PROGRESS => in_progress = true,
                LABEL_REVIEW => review = true,
                LABEL_BUG => bug = true,
                name => {
                    if let Some(name) = name.strip_prefix(PRIORITY_PREFIX) {
                        priority = priority_rank(name);
                    }
                }
            }
        }
        let status = if self.state == "closed" {
            Status::Done
        } else if review {
            Status::Review
        } else if in_progress {
            Status::InProgress
        } else if ready {
            Status::Ready
        } else {
            Status::Draft
        };
        let lines = BLOCKED_BY.captures_iter(&self.body);
        let blocked_by = lines.flat_map(|line| {
            let refs = line.get(1).map_or("", |m| m.as_str());
            ISSUE_REF.captures_iter(refs).map(|r| r[1].to_string())
        });
        Task {
            id: self.number.to_string(),
            blocked_by: blocked_by.collect(),
            title: self.title,
            body: self.body,
            status,
            priority,
            milestone: self.milestone.map(|m| m.title).unwrap_or_default(),
            url: self.html_url,
            author: self.user.login,
            bug,
        }
    }
}

/// 이슈를 일감으로 쓴다.
pub struct Tracker {
    pub client: Client,
    pub ready_label: String,
    /// 비어 있지 않으면 그 마일스톤의 이슈만 가져온다
    pub milestone: String,
}

impl Tracker {
    fn list(&self, cx: &Cancel, label: &str, want: Status) -> Result<Vec<Task>, RoleError> {
        let milestone = match self.milestone.as_str() {
            "" => None,
            title => Some(self.client.milestone(cx, title)?),
        };
        let mut tasks = Vec::new();
        self.client.open_issues(cx, label, milestone, |issue| {
            let task = issue.task(&self.ready_label);
            if task.status == want {
                tasks.push(task);
            }
            None::<()>
        })?;
        Ok(tasks)
    }
}

impl roles::Tracker for Tracker {
    /// 접수 레이블이 붙은 열린 이슈 중 아직 접수하지 않은 것이다.
    fn list_ready(&self, cx: &Cancel) -> Result<Vec<Task>, RoleError> {
        self.list(cx, &self.ready_label, Status::Ready)
    }

    fn list_review(&self, cx: &Cancel) -> Result<Vec<Task>, RoleError> {
        self.list(cx, LABEL_REVIEW, Status::Review)
    }

    fn get(&self, cx: &Cancel, id: &str) -> Result<Task, RoleError> {
        let path = format!("/issues/{}", segment(id)?);
        let issue: Issue = self.client.get(cx, &path)?;
        Ok(issue.task(&self.ready_label))
    }

    /// 점검 레이블만 붙인 이슈를 연다. 접수 레이블은 사람이 붙인다.
    /// 같은 제목의 열린 점검 이슈가 있으면 만들지 않는다.
    fn create(&self, cx: &Cancel, title: &Masked, body: &Masked) -> Result<Created, RoleError> {
        let same = |i: Issue| (i.title == title.as_str()).then_some(i.number);
        if let Some(open) = self.client.open_issues(cx, LABEL_CHECK, None, same)? {
            return Ok(Created {
                id: open.to_string(),
                created: false,
            });
        }
        let issue =
            json!({"title": title.as_str(), "body": body.as_str(), "labels": [LABEL_CHECK]});
        let made: Issue = self.client.post(cx, "/issues", issue)?;
        Ok(Created {
            id: made.number.to_string(),
            created: true,
        })
    }

    /// 상태 레이블을 바꾼다. done은 이슈를 닫는다.
    fn set_status(&self, cx: &Cancel, id: &str, s: Status) -> Result<(), RoleError> {
        let path = format!("/issues/{}", segment(id)?);
        let labels = format!("{path}/labels");
        for name in [LABEL_IN_PROGRESS, LABEL_REVIEW] {
            let one = format!("{labels}/{}", segment(name)?);
            match self.client.call(cx, Method::DELETE, &one, None) {
                // 없는 레이블은 404다
                Ok(_) | Err(RoleError::Http { status: 404, .. }) => {}
                Err(e) => return Err(e),
            }
        }
        let (method, path, body) = match s {
            Status::Ready => return Ok(()),
            Status::InProgress => (Method::POST, labels, json!({"labels": [LABEL_IN_PROGRESS]})),
            Status::Review => (Method::POST, labels, json!({"labels": [LABEL_REVIEW]})),
            Status::Done => (Method::PATCH, path, json!({"state": "closed"})),
            Status::Draft => {
                let s = quote(s.as_str());
                return Err(RoleError::Local(format!("상태 {s}를 모릅니다")));
            }
        };
        self.client.call(cx, method, &path, Some(body))?;
        Ok(())
    }

    fn comment(&self, cx: &Cancel, id: &str, body: &Masked) -> Result<(), RoleError> {
        let path = format!("/issues/{}/comments", segment(id)?);
        let body = json!({"body": body.as_str()});
        self.client.call(cx, Method::POST, &path, Some(body))?;
        Ok(())
    }
}

// --- 결과물 ---

/// 이 글로 시작하는 일반 리뷰(Comment)도 수정 요청으로 받는다.
/// GitHub는 자기 PR에 "Request changes"를 내지 못하게 해서, 토큰의 주인과 검토하는 사람이 같으면 이 방법뿐이다.
pub const REWORK_MARKER: &str = "/rework";

/// `git revert`가 커밋 메시지에 넣는 기본 문구다. 뒤에 되돌린 커밋의 전체 SHA가 온다.
const REVERT_NOTE: &str = "This reverts commit ";

/// 실패한 check 하나의 글(제목과 요약)을 지적으로 넘길 때의 글자 수 상한이다. 가린 글에 건다.
const CHECK_BODY_MAX: usize = 2000;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Head {
    sha: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Pull {
    number: i64,
    /// 목록 API에는 없고 PR 하나를 읽을 때만 있다. 계산 중이면 `null`이다
    mergeable: Option<bool>,
    html_url: String,
    state: String,
    merged_at: Option<Timestamp>,
    /// 병합 커밋(squash, rebase 병합이면 base에 생긴 마지막 커밋). 병합되지 않았으면 의미가 없다
    merge_commit_sha: String,
    head: Head,
}

impl Pull {
    fn end(&self) -> Option<ReviewEnd> {
        match self.merged_at {
            Some(_) => Some(ReviewEnd::Merged),
            None => (self.state == "closed").then_some(ReviewEnd::Closed),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Review {
    id: i64,
    state: String,
    body: String,
    /// 아직 내지 않은 리뷰에는 없다
    submitted_at: Option<Timestamp>,
    user: User,
}

impl Review {
    /// 수정 요청이면 그 글이다.
    fn requested(&self) -> Option<&str> {
        match self.state.as_str() {
            "CHANGES_REQUESTED" => Some(&self.body),
            "COMMENTED" => Some(self.body.trim().strip_prefix(REWORK_MARKER)?.trim()),
            _ => None,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ReviewComment {
    body: String,
    path: String,
    line: i64,
    pull_request_review_id: i64,
    user: User,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CheckRuns {
    check_runs: Vec<CheckRun>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CheckRun {
    name: String,
    status: String,
    conclusion: String,
    output: CheckOutput,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CheckOutput {
    title: String,
    summary: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Commit {
    commit: CommitText,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CommitText {
    message: String,
}

/// 올라간 브랜치로 PR을 연다.
pub struct Publisher {
    pub client: Client,
    /// 이 계정들이 남긴 수정 요청만 재작업의 근거로 쓴다. PR에는 누구나 글을 쓸 수 있다
    pub reviewers: Vec<String>,
    /// 참이면 일감 ID가 이 레포의 이슈 번호다. PR 본문에 `Closes #<번호>`를 넣는다
    pub closes_issue: bool,
    /// 실패한 check의 글은 이것으로 가린 뒤에 자른다. 뒤에서 가리면 자르는 자리에 걸린 값의 조각이 남는다
    pub masker: Arc<Masker>,
}

impl Publisher {
    /// 그 브랜치의 열린 PR이다.
    fn open_pull(&self, cx: &Cancel, branch: &str) -> Result<Option<Pull>, RoleError> {
        let head = format!("{}:{branch}", self.client.owner);
        let path = format!("/pulls?{}", query(&[("state", "open"), ("head", &head)]));
        let open: Vec<Pull> = self.client.get(cx, &path)?;
        Ok(open.into_iter().next())
    }

    /// 그 브랜치로 연 가장 최근 PR이다. 닫히거나 병합된 것도 본다.
    fn latest_pull(&self, cx: &Cancel, branch: &str) -> Result<Option<Pull>, RoleError> {
        let head = format!("{}:{branch}", self.client.owner);
        let all = [
            ("state", "all"),
            ("head", &head),
            ("sort", "created"),
            ("direction", "desc"),
            ("per_page", "1"),
        ];
        let pulls: Vec<Pull> = self.client.get(cx, &format!("/pulls?{}", query(&all)))?;
        Ok(pulls.into_iter().next())
    }

    /// PR 하나에서 `reviewers`가 `since` 뒤로 낸 수정 요청 리뷰의 글(오래된 것부터)과
    /// 그 리뷰에 딸린 줄 코멘트(최근 것부터, 100개까지)다. 수정 요청이 없으면 둘 다 비어 있다.
    fn feedback_of(
        &self,
        cx: &Cancel,
        number: i64,
        since: Option<Timestamp>,
    ) -> Result<(Vec<Feedback>, Vec<Feedback>), RoleError> {
        let base = format!("/pulls/{number}");
        let mut accepted = BTreeSet::new();
        let mut bodies = Vec::new();
        // 리뷰는 오래된 것부터 온다. 새 리뷰를 놓치지 않게 끝 쪽까지 넘겨 본다
        let path = |page: &str| format!("{base}/reviews?per_page={PER_PAGE_TEXT}&page={page}");
        self.client.pages(cx, path, |r: Review| {
            let body = r.requested()?.to_string();
            let new = r.submitted_at.is_some_and(|at| Some(at) > since);
            if new && self.reviewers.contains(&r.user.login) {
                accepted.insert(r.id);
                bodies.push(Feedback {
                    author: r.user.login,
                    body,
                    ..Feedback::default()
                });
            }
            None::<()>
        })?;
        if bodies.is_empty() {
            return Ok((bodies, Vec::new()));
        }
        let path = format!("{base}/comments?per_page={PER_PAGE_TEXT}&sort=created&direction=desc");
        let comments: Vec<ReviewComment> = self.client.get(cx, &path)?;
        // 줄 코멘트는 리뷰를 내기 전에 써 둘 수 있어서 쓴 시각 대신 딸린 리뷰로 고른다
        let mine = |c: &ReviewComment| accepted.contains(&c.pull_request_review_id);
        let lines = comments.into_iter().filter(mine).map(|c| Feedback {
            author: c.user.login,
            body: c.body,
            path: c.path,
            line: c.line,
        });
        Ok((bodies, lines.collect()))
    }
}

impl roles::Publisher for Publisher {
    /// 같은 브랜치의 열린 PR이 이미 있으면 그 PR을 쓴다. 일감의 마일스톤을 PR에도 건다.
    fn open(&self, cx: &Cancel, cr: &ChangeRequest) -> Result<String, RoleError> {
        let mut body = cr.body.as_str().to_string();
        if self.closes_issue {
            body.push_str(&format!("\n\nCloses #{}", cr.task_id));
        }
        let new =
            json!({"title": cr.title.as_str(), "head": cr.branch, "base": cr.base, "body": body});
        let pull: Pull = match self.client.post(cx, "/pulls", new) {
            Err(e @ RoleError::Http { status: 422, .. }) => {
                self.open_pull(cx, &cr.branch)?.ok_or(e)?
            }
            pull => pull?,
        };
        if !cr.milestone.is_empty() {
            let number = self.client.milestone(cx, &cr.milestone)?;
            // PR의 마일스톤은 이슈 API로 건다
            let path = format!("/issues/{}", pull.number);
            let body = json!({"milestone": number});
            self.client.call(cx, Method::PATCH, &path, Some(body))?;
        }
        Ok(pull.html_url)
    }

    fn changes_requested(
        &self,
        cx: &Cancel,
        _task: &str,
        branch: &str,
        since: Timestamp,
    ) -> Result<Vec<Feedback>, RoleError> {
        let Some(pull) = self.open_pull(cx, branch)? else {
            return Ok(Vec::new());
        };
        let (mut all, lines) = self.feedback_of(cx, pull.number, Some(since))?;
        all.extend(lines);
        Ok(all)
    }

    fn settler(&self) -> Option<&dyn roles::Settler> {
        Some(self)
    }
    fn checks(&self) -> Option<&dyn roles::CheckReader> {
        Some(self)
    }
    fn conflicts(&self) -> Option<&dyn roles::ConflictChecker> {
        Some(self)
    }
    fn reverts(&self) -> Option<&dyn roles::RevertWatcher> {
        Some(self)
    }
    fn reviews(&self) -> Option<&dyn roles::ReviewReader> {
        Some(self)
    }
}

impl roles::Settler for Publisher {
    fn settled(&self, cx: &Cancel, branch: &str) -> Result<Option<Settled>, RoleError> {
        let settled = |pull: Pull| {
            let end = pull.end()?;
            let head = match end {
                ReviewEnd::Merged => pull.head.sha,
                ReviewEnd::Closed => String::new(),
            };
            Some(Settled { end, head })
        };
        Ok(self.latest_pull(cx, branch)?.and_then(settled))
    }
}

impl roles::CheckReader for Publisher {
    /// 머리 커밋의 check-runs 첫 쪽에서 failure나 timed_out으로 끝난 것이다.
    fn failed_checks(&self, cx: &Cancel, branch: &str) -> Result<Option<FailedChecks>, RoleError> {
        let Some(pull) = self.open_pull(cx, branch)? else {
            return Ok(None);
        };
        let head = pull.head.sha;
        let path = format!(
            "/commits/{}/check-runs?per_page={PER_PAGE_TEXT}",
            segment(&head)?
        );
        let runs = self.client.get::<CheckRuns>(cx, &path)?.check_runs;
        if runs.iter().any(|r| r.status != "completed") {
            let failed = Vec::new();
            return Ok(Some(FailedChecks { head, failed }));
        }
        let failed = runs
            .into_iter()
            .filter(|r| matches!(r.conclusion.as_str(), "failure" | "timed_out"));
        let failed = failed.map(|r| {
            let body = format!("{}\n{}", r.output.title, r.output.summary);
            let body = self.masker.text(&body);
            Feedback {
                author: format!("CI {}", r.name),
                body: body.as_str().trim().chars().take(CHECK_BODY_MAX).collect(),
                ..Feedback::default()
            }
        });
        let failed = failed.collect();
        Ok(Some(FailedChecks { head, failed }))
    }
}

impl roles::ConflictChecker for Publisher {
    fn conflicted(&self, cx: &Cancel, branch: &str) -> Result<Option<String>, RoleError> {
        let Some(open) = self.open_pull(cx, branch)? else {
            return Ok(None);
        };
        let pull: Pull = self.client.get(cx, &format!("/pulls/{}", open.number))?;
        Ok((pull.mergeable == Some(false)).then_some(pull.head.sha))
    }
}

impl roles::RevertWatcher for Publisher {
    fn merge_commit(&self, cx: &Cancel, branch: &str) -> Result<Option<MergeCommit>, RoleError> {
        let commit = |pull: Pull| {
            let merged_at = pull.merged_at?;
            let sha = pull.merge_commit_sha;
            // 빈 SHA로 되돌림을 찾으면 아무 되돌림에나 걸린다
            (!sha.is_empty()).then_some(MergeCommit { sha, merged_at })
        };
        Ok(self.latest_pull(cx, branch)?.and_then(commit))
    }

    /// `since` 뒤의 커밋 첫 쪽에서 `git revert`의 기본 문구를 찾는다.
    fn reverted(
        &self,
        cx: &Cancel,
        base: &str,
        merge_sha: &str,
        since: Timestamp,
    ) -> Result<bool, RoleError> {
        let since = since.to_zoned(TimeZone::UTC).strftime("%Y-%m-%dT%H:%M:%SZ");
        let since = since.to_string();
        let all = [
            ("sha", base),
            ("since", &since),
            ("per_page", PER_PAGE_TEXT),
        ];
        let commits: Vec<Commit> = self.client.get(cx, &format!("/commits?{}", query(&all)))?;
        let note = format!("{REVERT_NOTE}{merge_sha}");
        Ok(commits.iter().any(|c| c.commit.message.contains(&note)))
    }
}

impl roles::ReviewReader for Publisher {
    fn reviewed(&self, cx: &Cancel, branch: &str) -> Result<Option<ReviewedChange>, RoleError> {
        let Some(pull) = self.latest_pull(cx, branch)? else {
            return Ok(None);
        };
        let (mut feedback, lines) = self.feedback_of(cx, pull.number, None)?;
        feedback.extend(lines.into_iter().rev());
        Ok(Some(ReviewedChange {
            number: pull.number,
            end: pull.end(),
            url: pull.html_url,
            feedback,
        }))
    }
}
