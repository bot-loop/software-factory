//! Jira Cloud의 이슈를 일감 창구로 쓴다. REST API v2를 쓴다(설명과 댓글이 글이다). Go `internal/jira`.
//!
//! 상태: 설정에 적은 이름이 ready, in_progress, review다. 상태 범주가 done이면 done, 그 밖은 draft다.
//! 선행 일감은 "is blocked by" 링크에서, 마일스톤은 첫 번째 수정 버전에서 읽는다. 작성자는 보고자의 accountId다.

use gocompat::gofmt::quote;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use super::http::{self, decode, query, segment, Auth, Method, Request, Url};
use super::re;
use crate::core::{priority_rank, Status, Task};
use crate::judge::markup::{to_markdown, to_wiki};
use crate::judge::outgoing::Masked;
use crate::roles::{self, Cancel, Created, RoleError};

const LABEL_CHECK: &str = "factory-check";
/// 이 레이블이 붙은 이슈는 준비 상태여도 받지 않는다. 사람이 떼는 것이 확인이다.
const LABEL_HOLD: &str = "factory-hold";
const FIELDS: &str =
    "summary,description,status,priority,reporter,issuelinks,fixVersions,labels,issuetype";
const BLOCKED_BY: &str = "is blocked by";
const PAGE_SIZE: &str = "50";

/// Jira 사이트 하나에 대한 REST 호출. 토큰을 들고 있으므로 `Debug`를 구현하지 않는다.
#[derive(Clone)]
pub struct Client {
    http: http::Client,
    site: String,
    email: String,
    token: String,
}

impl Client {
    /// `site`는 `https://example.atlassian.net` 꼴이다.
    pub fn new(site: &str, email: &str, token: &str) -> Result<Client, RoleError> {
        Ok(Client {
            http: http::Client::new(http::TIMEOUT)?,
            site: site.trim_end_matches('/').into(),
            email: email.into(),
            token: token.into(),
        })
    }

    /// 모든 Jira 요청이 지나는 곳이다. 답의 본문을 돌려준다.
    fn call(
        &self,
        cx: &Cancel,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Vec<u8>, RoleError> {
        let url = Url::parse(&format!("{}/rest/api/2{path}", self.site));
        let url = url.map_err(|_| RoleError::Local("Jira 주소를 읽지 못함".into()))?;
        let at = at(&method, path);
        let mut request = Request::new(method, url);
        request.accept = "application/json";
        request.auth = Auth::Basic {
            user: &self.email,
            token: &self.token,
        };
        request.json = body.map(|b| http::encode(&b)).transpose()?;
        self.http.call(cx, request, &at)
    }

    fn get<T: DeserializeOwned + Default>(&self, cx: &Cancel, path: &str) -> Result<T, RoleError> {
        decode(
            &self.call(cx, Method::GET, path, None)?,
            &at(&Method::GET, path),
        )
    }
}

/// 오류 글의 머리말이다.
fn at(method: &Method, path: &str) -> String {
    format!("Jira {method} {path}:")
}

/// 이 프로젝트의 워크플로에서 세 단계에 해당하는 상태 이름이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statuses {
    pub ready: String,
    pub in_progress: String,
    pub review: String,
}

/// Jira 프로젝트 하나의 이슈를 일감으로 쓴다.
pub struct Tracker {
    pub client: Client,
    /// 프로젝트 키
    pub project: String,
    pub statuses: Statuses,
    /// 점검 일감을 만들 때의 이슈 유형. 비면 Task다
    pub issue_type: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Page {
    issues: Vec<Issue>,
    #[serde(rename = "nextPageToken")]
    next: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Issue {
    key: String,
    fields: Fields,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Fields {
    summary: String,
    description: String,
    status: State,
    priority: Option<Named>,
    reporter: Reporter,
    issuelinks: Vec<Link>,
    #[serde(rename = "fixVersions")]
    fix_versions: Vec<Named>,
    labels: Vec<String>,
    issuetype: Named,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct State {
    name: String,
    #[serde(rename = "statusCategory")]
    category: Key,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Named {
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Key {
    key: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Reporter {
    #[serde(rename = "accountId")]
    id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Link {
    #[serde(rename = "type")]
    kind: LinkType,
    #[serde(rename = "inwardIssue")]
    inward: Option<Key>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LinkType {
    inward: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Transitions {
    transitions: Vec<Transition>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Transition {
    id: String,
    to: Named,
}

/// 대소문자를 가리지 않고 같은지다. Go `strings.EqualFold`처럼 글자마다 단순 접기로 견준다.
fn same(a: &str, b: &str) -> bool {
    a == b || re(&format!("(?i)^(?:{})$", regex::escape(a))).is_match(b)
}

/// JQL 글 값이다.
fn jql(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn issue_path(id: &str) -> Result<String, RoleError> {
    Ok(format!("/issue/{}", segment(id)?))
}

impl State {
    fn done(&self) -> bool {
        self.category.key == "done"
    }
}

impl Tracker {
    fn status(&self, fields: &Fields) -> Status {
        let is = |name: &str| same(&fields.status.name, name);
        if fields.status.done() {
            Status::Done
        } else if is(&self.statuses.ready) {
            match fields.labels.iter().any(|l| l == LABEL_HOLD) {
                true => Status::Draft,
                false => Status::Ready,
            }
        } else if is(&self.statuses.in_progress) {
            Status::InProgress
        } else if is(&self.statuses.review) {
            Status::Review
        } else {
            Status::Draft
        }
    }

    fn task(&self, issue: Issue) -> Task {
        let f = issue.fields;
        let priority = f.priority.as_ref().map_or("", |p| &p.name);
        let status = self.status(&f);
        let blocking = |l: Link| l.inward.filter(|_| same(&l.kind.inward, BLOCKED_BY));
        let blocked_by = f.issuelinks.into_iter().filter_map(blocking);
        Task {
            url: format!("{}/browse/{}", self.client.site, issue.key),
            id: issue.key,
            title: f.summary,
            body: to_markdown(&f.description),
            status,
            priority: priority_rank(priority),
            milestone: f.fix_versions.into_iter().next().unwrap_or_default().name,
            blocked_by: blocked_by.map(|i| i.key).collect(),
            author: f.reporter.id,
            bug: same(&f.issuetype.name, "Bug"),
        }
    }

    /// JQL에 맞는 이슈를 끝 쪽까지 읽는다. 예전 `/search`는 없어지는 중이라 `/search/jql`을 쓴다.
    fn search(&self, cx: &Cancel, jql: &str) -> Result<Vec<Issue>, RoleError> {
        let mut all = Vec::new();
        let mut next = String::new();
        loop {
            let mut q = vec![("jql", jql), ("fields", FIELDS), ("maxResults", PAGE_SIZE)];
            if !next.is_empty() {
                q.push(("nextPageToken", &next));
            }
            let path = format!("/search/jql?{}", query(&q));
            let page: Page = self.client.get(cx, &path)?;
            all.extend(page.issues);
            if page.next.is_empty() {
                return Ok(all);
            }
            next = page.next;
        }
    }

    fn list(&self, cx: &Cancel, name: &str, want: Status) -> Result<Vec<Task>, RoleError> {
        let (project, name) = (jql(&self.project), jql(name));
        let jql = format!("project = {project} AND status = {name} ORDER BY key");
        let issues = self.search(cx, &jql)?.into_iter();
        let tasks = issues.map(|i| self.task(i));
        Ok(tasks.filter(|t| t.status == want).collect())
    }
}

impl roles::Tracker for Tracker {
    fn list_ready(&self, cx: &Cancel) -> Result<Vec<Task>, RoleError> {
        self.list(cx, &self.statuses.ready, Status::Ready)
    }

    fn list_review(&self, cx: &Cancel) -> Result<Vec<Task>, RoleError> {
        self.list(cx, &self.statuses.review, Status::Review)
    }

    fn get(&self, cx: &Cancel, id: &str) -> Result<Task, RoleError> {
        let path = format!("{}?fields={FIELDS}", issue_path(id)?);
        Ok(self.task(self.client.get(cx, &path)?))
    }

    /// 점검 레이블을 붙인 이슈를 만든다. 끝나지 않은 같은 제목의 점검 이슈가 있으면 만들지 않는다.
    /// 새 이슈의 상태는 워크플로의 첫 상태다. 그 상태가 준비 상태면 사람의 확인 없이 접수되므로 보류 레이블을 붙인다.
    fn create(&self, cx: &Cancel, title: &Masked, body: &Masked) -> Result<Created, RoleError> {
        let (project, label) = (jql(&self.project), jql(LABEL_CHECK));
        let jql = format!(
            "project = {project} AND labels = {label} AND statusCategory != Done ORDER BY key"
        );
        let open = self.search(cx, &jql)?.into_iter();
        if let Some(open) = open
            .into_iter()
            .find(|i| i.fields.summary == title.as_str())
        {
            return Ok(Created {
                id: open.key,
                created: false,
            });
        }
        let kind = match self.issue_type.as_str() {
            "" => "Task",
            kind => kind,
        };
        let issue = json!({"fields": {
            "project": {"key": self.project},
            "summary": title.as_str(),
            "description": to_wiki(body.as_str()),
            "issuetype": {"name": kind},
            "labels": [LABEL_CHECK],
        }});
        let raw = self.client.call(cx, Method::POST, "/issue", Some(issue))?;
        let id = decode::<Key>(&raw, &at(&Method::POST, "/issue"))?.key;
        if roles::Tracker::get(self, cx, &id)?.status == Status::Ready {
            let hold = json!({"update": {"labels": [{"add": LABEL_HOLD}]}});
            let held = self
                .client
                .call(cx, Method::PUT, &issue_path(&id)?, Some(hold));
            held.map_err(|e| not_held(&id, e))?;
        }
        Ok(Created { id, created: true })
    }

    /// 그 상태로 가는 전이를 찾아 실행한다. 워크플로에 그런 전이가 없으면 오류다.
    /// 이미 그 상태거나 사람이 끝낸 이슈는 그대로 둔다(재작업은 review인 일감을 다시 review로 둔다).
    fn set_status(&self, cx: &Cancel, id: &str, s: Status) -> Result<(), RoleError> {
        let target = match s {
            Status::Ready => &self.statuses.ready,
            Status::InProgress => &self.statuses.in_progress,
            Status::Review => &self.statuses.review,
            Status::Draft | Status::Done => {
                return Err(RoleError::Local(format!(
                    "이슈를 {} 상태로 바꾸는 것은 jira 일감 창구에서 지원하지 않습니다",
                    s.as_str()
                )))
            }
        };
        let path = issue_path(id)?;
        let now: Issue = self.client.get(cx, &format!("{path}?fields=status"))?;
        let now = now.fields.status;
        if same(&now.name, target) || now.done() {
            return Ok(());
        }
        let path = format!("{path}/transitions");
        let list = self.client.get::<Transitions>(cx, &path)?.transitions;
        if let Some(found) = list.iter().find(|t| same(&t.to.name, target)) {
            let go = json!({"transition": {"id": found.id}});
            self.client.call(cx, Method::POST, &path, Some(go))?;
            return Ok(());
        }
        let reachable: Vec<&str> = list.iter().map(|t| t.to.name.as_str()).collect();
        Err(RoleError::Local(format!(
            "이슈 {id}에서 {} 상태로 가는 전이가 없습니다 (갈 수 있는 상태: {})",
            quote(target),
            reachable.join(", ")
        )))
    }

    fn comment(&self, cx: &Cancel, id: &str, body: &Masked) -> Result<(), RoleError> {
        let path = format!("{}/comment", issue_path(id)?);
        let body = json!({"body": to_wiki(body.as_str())});
        self.client.call(cx, Method::POST, &path, Some(body))?;
        Ok(())
    }
}

/// 준비 상태로 만들어진 이슈가 사람의 확인 없이 접수될 수 있다고 알린다.
fn not_held(id: &str, e: RoleError) -> RoleError {
    let head =
        format!("준비 상태로 만들어진 이슈 {id}에 {LABEL_HOLD} 레이블을 붙이지 못했습니다: ");
    match e {
        RoleError::Http { at, status, body } => RoleError::Http {
            at: head + &at,
            status,
            body,
        },
        RoleError::Transport(why) => RoleError::Transport(head + &why),
        e => e,
    }
}
