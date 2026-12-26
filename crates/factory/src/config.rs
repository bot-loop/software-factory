//! 설정 글을 자료형으로 풀고 검사한다. 파일과 환경변수는 부르는 쪽이 읽어서 준다.
//!
//! 오류 글은 Go와 같다. YAML 문법 오류의 문구만 해석기가 달라 다를 수 있다.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use gocompat::gofmt::{quote, round_half_away};
use gocompat::yaml::{self, Decoder, Doc, Node};
use jiff::civil::Date;
use regex::Regex;

use crate::judge::address::credentials;
use crate::judge::answer::{DEFAULT_LIMIT_PATTERNS, DEFAULT_TRANSIENT_PATTERNS};
use crate::judge::paths::{check_rule, CONFIG_PATH};

/// `checks_full_every`를 적지 않았을 때의 날수다.
const DEFAULT_FULL_EVERY: i64 = 7;
const MAX_CHECK_DAYS: i64 = 365;

/// 설정이 없거나 잘못됐다. 다시 시도해도 소용없다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError(String);

impl ConfigError {
    /// 대상 레포의 설정 파일이 틀렸다. `why`는 파일 이름부터 적는다.
    pub(crate) fn repo(why: impl fmt::Display) -> ConfigError {
        ConfigError(format!("대상 레포 설정 오류: {why}"))
    }

    pub(crate) fn add_note(&mut self, note: &str) {
        self.0.push_str("; ");
        self.0.push_str(note);
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

/// 대상 레포의 `.factory.yaml`. 준비·검증 방법은 팩토리가 아니라 레포가 정한다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoConfig {
    pub setup: Vec<String>,
    pub verify: Vec<String>,
    /// `DEFAULT_PROTECTED`에 더하는 보호 경로
    pub protected_paths: Vec<String>,
    /// 의존성 선언 파일의 규칙. 올릴 내용이 이것을 바꾸면 준비 명령을 다시 돌린다
    pub refresh_setup_on: Vec<String>,
    pub checks: Vec<Check>,
    /// 이 날수마다 `paths`와 지난 결과를 보지 않고 점검을 모두 돌린다. 0이면 기본값이고 `full_every`가 푼다
    pub checks_full_every: i64,
    /// 일감 설명에 있어야 하는 절 제목
    pub required_sections: Vec<String>,
    /// 에이전트를 부르기 전에 base 그대로 검증을 한 번 돌린다
    pub verify_baseline: bool,
    /// 검증이 실패했을 때 같은 시도에서 한 번 더 돌린다
    pub verify_rerun: bool,
    /// 0보다 크면 에이전트가 바꾼 파일이 이보다 많을 때 다시 시키지 않고 멈춘다
    pub max_changed_files: i64,
    /// 이 규칙에 맞는 파일을 바꾸면 테스트 파일도 함께 바꿔야 한다
    pub require_tests_for: Vec<String>,
    /// 저장소 주인이 쓴 위협 모델 파일의 상대 경로. 자동으로 보호 경로가 된다. 적지 않았으면 빈 값
    pub threat_model: String,
}

/// 레포가 주기적으로 돌려 보라고 정한 점검이다. 실패하면 일감이 된다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub run: String,
    /// 바깥 접속이 필요한 점검 (의존성 새 버전 확인 등)
    pub network: bool,
    /// 점검이 만드는 일감의 완료 조건에 더할 항목. "명령이 0으로 끝난다"만으로는 기준을 낮춰 통과시키는 것을 가르지 못하는 점검에 쓴다
    pub done: Vec<String>,
    /// 그 일감이 고쳐도 되는 경로. 일감 본문의 범위 절이 되어 밖을 고친 시도는 올라가지 않는다
    pub scope: Vec<String>,
    /// 이 점검을 돌리는 최소 간격(날수). 0이면 `scout`마다 돌린다
    pub every: i64,
    /// 있으면 지난 점검 뒤 이 규칙에 맞는 파일이 바뀌었을 때만 돌린다. 적지 않은 것과 빈 목록은 기준선의 해시가 다르다
    pub paths: Option<Vec<String>>,
}

impl RepoConfig {
    pub fn parse(text: &str) -> Result<RepoConfig, ConfigError> {
        let wrong = |why: String| ConfigError::repo(format!("{CONFIG_PATH}: {why}"));
        let root = match yaml::parse(text).map_err(wrong)? {
            Doc::Root(root) => root,
            Doc::Empty => return Err(wrong("EOF".into())),
        };
        let mut d = Decoder::default();
        let config = RepoConfig::decode(&mut d, &root);
        match d.finish() {
            Some(why) => Err(wrong(why)),
            None => config.checked(),
        }
    }

    fn decode(d: &mut Decoder, root: &Node) -> RepoConfig {
        let mut c = RepoConfig::default();
        let fields = [
            "setup",
            "verify",
            "protected_paths",
            "refresh_setup_on",
            "checks",
            "checks_full_every",
            "required_sections",
            "verify_baseline",
            "verify_rerun",
            "max_changed_files",
            "require_tests_for",
            "threat_model",
        ];
        d.structure(root, "workspace.repoConfig", &fields, |d, key, v| {
            let list = match key {
                "setup" => &mut c.setup,
                "verify" => &mut c.verify,
                "protected_paths" => &mut c.protected_paths,
                "refresh_setup_on" => &mut c.refresh_setup_on,
                "required_sections" => &mut c.required_sections,
                "require_tests_for" => &mut c.require_tests_for,
                "checks" => {
                    let checks = d.struct_list(v, "[]workspace.Check", Check::decode);
                    c.checks = checks.unwrap_or_default();
                    return;
                }
                "checks_full_every" => {
                    c.checks_full_every = d.int(v).unwrap_or_default();
                    return;
                }
                "max_changed_files" => {
                    c.max_changed_files = d.int(v).unwrap_or_default();
                    return;
                }
                "verify_baseline" => {
                    c.verify_baseline = d.boolean(v).unwrap_or_default();
                    return;
                }
                "verify_rerun" => {
                    c.verify_rerun = d.boolean(v).unwrap_or_default();
                    return;
                }
                _ => {
                    c.threat_model = d.string(v).unwrap_or_default();
                    return;
                }
            };
            *list = d.strings(v).unwrap_or_default();
        });
        c
    }

    fn checked(self) -> Result<RepoConfig, ConfigError> {
        let wrong = |why: String| Err(ConfigError::repo(format!("{CONFIG_PATH}의 {why}")));
        if self.verify.is_empty() {
            return wrong("verify가 비어 있습니다".into());
        }
        if self.max_changed_files < 0 {
            return wrong("max_changed_files는 0 이상이어야 합니다 (0이면 세지 않음)".into());
        }
        if !(0..=MAX_CHECK_DAYS).contains(&self.checks_full_every) {
            return wrong(format!(
                "checks_full_every는 1에서 {MAX_CHECK_DAYS} 사이여야 합니다 (0이면 {DEFAULT_FULL_EVERY})"
            ));
        }
        for (key, rules) in [
            ("protected_paths", &self.protected_paths),
            ("require_tests_for", &self.require_tests_for),
            ("refresh_setup_on", &self.refresh_setup_on),
        ] {
            for rule in rules {
                if let Err(e) = check_rule(rule) {
                    let rule = quote(rule);
                    return wrong(format!("{key} 규칙 {rule}를 읽을 수 없습니다: {e}"));
                }
            }
        }
        // threat_model 경로는 그대로 보호 경로 규칙이 된다. git이 읽는 파일과 규칙이 맞추는 파일이 같아야 하므로
        // glob 글자, ./.. 단계, 끝의 /, git의 rev:path 꼴을 받지 않는다. 다르면 위협 모델을 고친 변경이 멈추지 않는다.
        let t = &self.threat_model;
        let odd = ['\n', ':', '*', '?', '[', ']', '\\'];
        if !t.is_empty() && (t.contains(odd) || t.ends_with('/') || check_rule(t).is_err()) {
            return wrong(format!(
                "threat_model {}는 저장소 안 파일 하나의 상대 경로여야 합니다 (glob 글자, . .. 단계 없이)",
                quote(t)
            ));
        }
        for c in &self.checks {
            if let Err(why) = c.checked() {
                return wrong(why);
            }
        }
        Ok(self)
    }

    /// 점검을 전체로 돌리는 주기(날수)다.
    pub fn full_every(&self) -> i64 {
        match self.checks_full_every {
            0 => DEFAULT_FULL_EVERY,
            days => days,
        }
    }
}

impl Check {
    fn decode(d: &mut Decoder, n: &Node) -> Option<Check> {
        let mut c = Check::default();
        let fields = ["name", "run", "network", "done", "scope", "every", "paths"];
        let read = d.structure(n, "workspace.Check", &fields, |d, key, v| match key {
            "name" => c.name = d.string(v).unwrap_or_default(),
            "run" => c.run = d.string(v).unwrap_or_default(),
            "network" => c.network = d.boolean(v).unwrap_or_default(),
            "done" => c.done = d.strings(v).unwrap_or_default(),
            "scope" => c.scope = d.strings(v).unwrap_or_default(),
            "every" => c.every = d.int(v).unwrap_or_default(),
            _ => c.paths = d.strings(v),
        });
        read.then_some(c)
    }

    fn checked(&self) -> Result<(), String> {
        if self.name.is_empty() || self.run.is_empty() {
            return Err("checks 항목에는 name과 run이 있어야 합니다".into());
        }
        let name = quote(&self.name);
        if !(0..=MAX_CHECK_DAYS).contains(&self.every) {
            return Err(format!(
                "점검 {name}의 every는 0에서 {MAX_CHECK_DAYS} 사이여야 합니다"
            ));
        }
        for rule in self.paths.iter().flatten() {
            if let Err(e) = check_rule(rule) {
                let rule = quote(rule);
                return Err(format!(
                    "점검 {name}의 paths 규칙 {rule}를 읽을 수 없습니다: {e}"
                ));
            }
        }
        if (self.done.iter()).any(|item| item.trim().is_empty() || item.contains('\n')) {
            return Err(format!(
                "점검 {name}의 done 항목은 비어 있지 않은 한 줄이어야 합니다"
            ));
        }
        for rule in &self.scope {
            // 백틱은 범위 절이 경로를 가르는 글자라 경로 안에 있으면 다른 경로로 읽힌다. 그때 Go가 적는 까닭은 `<nil>`이다
            let why = match check_rule(rule) {
                Err(e) => e.to_string(),
                Ok(()) if rule.contains('`') => "<nil>".into(),
                Ok(()) => continue,
            };
            let rule = quote(rule);
            return Err(format!(
                "점검 {name}의 scope 규칙 {rule}를 읽을 수 없습니다: {why}"
            ));
        }
        Ok(())
    }
}

/// 설정에 적는 값 하나. `go_type`은 형이 틀렸을 때의 오류 글에 드는 Go의 형 이름이다.
trait Setting: Default {
    fn go_type() -> String;
    fn read(d: &mut Decoder, n: &Node) -> Option<Self>;
}

macro_rules! plain_setting {
    ($($ty:ty, $go:literal, $read:ident;)+) => {$(
        impl Setting for $ty {
            fn go_type() -> String {
                $go.into()
            }
            fn read(d: &mut Decoder, n: &Node) -> Option<$ty> {
                d.$read(n)
            }
        }
    )+};
}

plain_setting! {
    String, "string", string;
    Vec<String>, "[]string", strings;
    i64, "int", int;
    f64, "float64", float;
    bool, "bool", boolean;
}

/// 설정의 한 묶음이다. 필드 이름이 YAML의 열쇠이고, 옆의 글은 Go 구조체의 필드 이름이다.
/// Go가 이름을 준 형이면 묶음 이름 뒤에 적는다. 이름 없는 형은 `yaml.v3`가 필드를 모두 늘어놓는다.
/// Go에 없는 필드는 빈 글을 적는다. 오류 글의 형에서 빠져 Go와 같은 글이 된다.
macro_rules! section {
    ($(#[$doc:meta])* $name:ident $(($go_name:literal))? {
        $($(#[$field_doc:meta])* $field:ident: $ty:ty = $go:literal,)+
    }) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Default, PartialEq)]
        pub struct $name { $($(#[$field_doc])* pub $field: $ty,)+ }

        impl Setting for $name {
            fn go_type() -> String {
                let named: Option<&str> = None$(.or(Some($go_name)))?;
                if let Some(name) = named {
                    return name.into();
                }
                let fields = [$((stringify!($field), $go, <$ty>::go_type()),)+];
                let fields = fields.iter().filter(|(_, name, _)| !name.is_empty());
                let fields = fields.map(|(key, name, ty)| {
                    format!("{name} {ty} {}", quote(&format!("yaml:{}", quote(key))))
                });
                format!("struct {{ {} }}", fields.collect::<Vec<_>>().join("; "))
            }

            fn read(d: &mut Decoder, n: &Node) -> Option<$name> {
                let mut c = $name::default();
                let fields = [$(stringify!($field),)+];
                let read = d.structure(n, &$name::go_type(), &fields, |d, key, v| match key {
                    $(stringify!($field) => c.$field = <$ty>::read(d, v).unwrap_or_default(),)+
                    _ => {}
                });
                read.then_some(c)
            }
        }
    };
}

section! {
    /// 프로젝트 설정 파일(`factory.yaml`). 비밀값은 여기 적지 않고 환경변수로 준다.
    ProjectConfig("main.config") {
        repo: Repo = "Repo",
        tracker: Tracker = "Tracker",
        publisher: Publisher = "Publisher",
        notifier: Notifier = "Notifier",
        heartbeat: Heartbeat = "Heartbeat",
        sandbox: Sandbox = "Sandbox",
        agent: Agent = "Agent",
        reviewer: Reviewer = "Reviewer",
        /// 첫 리뷰어가 승인한 시도를 완료 조건 밖의 결함만 보는 지시로 다시 리뷰한다
        second_reviewer: SecondReviewer = "SecondReviewer",
        /// 구현 전에 별도 세션이 일감과 코드를 대조해 빈칸을 질문으로 남긴다. 명령이 비면 검사하지 않는다
        spec_check: SpecCheck = "SpecCheck",
        /// 참이면 처음 올릴 때 「자동 병합했다면」 판정을 저널에 적는다. 병합은 하지 않는다
        shadow_merge: bool = "ShadowMerge",
        memory: Memory = "Memory",
        limits: Limits = "Limits",
        record: Record = "Record",
        /// 상태 폴더. 비면 설정 파일 옆의 `.factory`다
        work_dir: String = "WorkDir",
    }
}

section! {
    Repo {
        url: String = "URL",
        base: String = "Base",
    }
}

section! {
    /// 일감 창구.
    Tracker {
        /// `localmd`, `github`, `jira`
        kind: String = "Kind",
        dir: String = "Dir",
        owner: String = "Owner",
        repo: String = "Repo",
        ready_label: String = "ReadyLabel",
        milestone: String = "Milestone",
        /// Jira 사이트 주소
        site: String = "Site",
        /// Jira 프로젝트 키
        project: String = "Project",
        statuses: Statuses = "Statuses",
        /// 점검 일감을 만들 때의 Jira 이슈 유형
        issue_type: String = "IssueType",
        /// 이 사람들이 쓴 일감만 받는다. 공개 레포는 누구나 이슈를 쓸 수 있어 github에서는 꼭 적어야 한다
        allowed_authors: Vec<String> = "AllowedAuthors",
    }
}

section! {
    /// 세 단계에 해당하는 Jira 상태 이름.
    Statuses {
        ready: String = "Ready",
        in_progress: String = "InProgress",
        review: String = "Review",
    }
}

section! {
    /// 결과물 창구.
    Publisher {
        /// `local`, `github`
        kind: String = "Kind",
        dir: String = "Dir",
        /// 수정 요청을 낼 수 있는 GitHub 계정. 일감 창구도 github면 비워 두고 `allowed_authors`로 갈음한다
        reviewers: Vec<String> = "Reviewers",
        /// 참이면 `poll`이 검토 요청이 base와 충돌할 때 알린다
        notify_conflicts: bool = "NotifyConflicts",
    }
}

section! {
    /// `-C` 폴더의 `digest.yaml`. 요약을 보낼 한 곳을 적는다.
    DigestConfig("main.digestConfig") {
        notifier: Notifier = "Notifier",
    }
}

section! {
    /// 알림을 보낼 곳.
    Notifier("main.notifierConfig") {
        /// `log`, `webhook`
        kind: String = "Kind",
        path: String = "Path",
        /// 웹훅 주소가 든 환경변수의 이름
        url_env: String = "URLEnv",
        /// `slack`, `discord`
        format: String = "Format",
    }
}

section! {
    /// `poll` 한 바퀴가 끝날 때마다 성공이나 실패를 알리는 주소.
    Heartbeat {
        url_env: String = "URLEnv",
    }
}

section! {
    /// 준비, 에이전트, 검증 명령을 돌릴 곳.
    Sandbox {
        /// `docker`, `host`. host는 격리가 없다
        kind: String = "Kind",
        image: String = "Image",
        memory: String = "Memory",
        cpus: String = "CPUs",
        /// 에이전트 단계에 네트워크를 전부 연다
        agent_network: bool = "AgentNetwork",
        /// 에이전트 단계에서 나갈 수 있는 호스트. `proxy_image`가 있어야 한다
        agent_allow: Vec<String> = "AgentAllow",
        proxy_image: String = "ProxyImage",
        /// 에이전트 컨테이너에 넘기는 환경변수의 이름
        agent_env: Vec<String> = "AgentEnv",
        /// host 방식의 검증에 언어 도구의 오프라인 환경변수를 넣는다. docker 방식은 늘 넣는다
        verify_offline: bool = "VerifyOffline",
    }
}

section! {
    Agent {
        command: Vec<String> = "Command",
        /// 실패한 출력의 한 줄이 이 정규식에 맞으면 사용량 한도로 본다
        limit_patterns: Vec<String> = "LimitPatterns",
        /// 일시 오류로 끝난 명령을 다시 부르는 수
        retries: i64 = "Retries",
        /// 다시 부르기 전에 기다리는 초. 0이면 60이다
        retry_delay_seconds: i64 = "RetryDelaySeconds",
        transient_patterns: Vec<String> = "TransientPatterns",
        /// 참이면 에이전트가 완료 조건만으로 정할 수 없는 선택을 묻고 멈출 수 있다
        ask_questions: bool = "AskQuestions",
        /// `subscription`이면 `claude`와 `codex`가 구독으로만 인증하게 한다. 비면 셸의 인증을 그대로 쓴다
        auth: String = "Auth",
    }
}

section! {
    Reviewer {
        command: Vec<String> = "Command",
        /// 참이면 리뷰어가 완료 조건 항목마다 충족 여부를 답한다
        criteria: bool = "Criteria",
        /// 참이면 사람이 기각한 지문과 사유를 리뷰 지시에 자료로 넣는다
        rejected_keys: bool = "",
    }
}

section! {
    SecondReviewer {
        command: Vec<String> = "Command",
        /// 이 날(YYYY-MM-DD, 이 컴퓨터 시간대 0시) 전에는 보안 지적을 기록만 하고 막지 않는다
        observe_until: String = "ObserveUntil",
    }
}

section! {
    SpecCheck {
        command: Vec<String> = "Command",
    }
}

section! {
    Memory {
        dir: String = "Dir",
        max_bytes: i64 = "MaxBytes",
    }
}

section! {
    /// 상한. 0의 뜻은 항목마다 `checked`의 오류 글에 있다.
    Limits {
        max_attempts: i64 = "MaxAttempts",
        max_minutes: i64 = "MaxMinutes",
        max_tasks_per_poll: i64 = "MaxTasksPerPoll",
        max_in_review: i64 = "MaxInReview",
        max_runs_per_day: i64 = "MaxRunsPerDay",
        /// 실행 하나의 에이전트 비용 상한(미국 달러)
        max_cost_usd: f64 = "MaxCostUSD",
        max_ci_reworks: i64 = "MaxCIReworks",
        revert_watch_days: i64 = "RevertWatchDays",
        review_reminder_days: i64 = "ReviewReminderDays",
        scout_merged_days: i64 = "ScoutMergedDays",
        min_free_mb: i64 = "MinFreeMB",
    }
}

section! {
    Record {
        /// 0보다 크면 에이전트 단계마다 지시 글을 상태 폴더의 `prompts`에 이 바이트까지 남긴다
        prompt_max_bytes: i64 = "PromptMaxBytes",
    }
}

pub const TOKEN_ENV: &str = "GITHUB_TOKEN";
pub const JIRA_EMAIL_ENV: &str = "JIRA_EMAIL";
pub const JIRA_TOKEN_ENV: &str = "JIRA_API_TOKEN";
/// Claude Code의 인증 환경변수. `claude -p`는 API 키가 있으면 구독 토큰을 쓰지 않는다.
pub const API_KEY_ENV: &str = "ANTHROPIC_API_KEY";
const AUTH_TOKEN_ENV: &str = "ANTHROPIC_AUTH_TOKEN";
pub const OAUTH_TOKEN_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";
/// 에이전트의 인증. host 방식의 에이전트 단계에만 남긴다.
pub const AGENT_AUTH_ENVS: &[&str] = &[
    API_KEY_ENV,
    AUTH_TOKEN_ENV,
    OAUTH_TOKEN_ENV,
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
];
/// `codex`의 API 키. `doctor`가 있는지를 알린다.
pub const OPENAI_KEY_ENVS: &[&str] = &["OPENAI_API_KEY", "CODEX_API_KEY"];
/// `agent.auth`의 값.
const SUBSCRIPTION: &str = "subscription";

/// `claude`와 `codex`가 구독을 두고 다른 인증이나 주소로 가게 하는 환경변수다. 앞 일곱이 `claude`의 것이다.
/// 인증 우선순위는 <https://code.claude.com/docs/en/authentication>과 <https://learn.chatgpt.com/docs/auth>.
pub const ROUTE_ENVS: &[&str] = &[
    API_KEY_ENV,
    AUTH_TOKEN_ENV,
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_PROFILE",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "OPENAI_BASE_URL",
];

/// `repo.url`에 든 비밀번호를 부르는 이름이다: 적힌 그대로의 값, `%` 인코딩을 푼 값.
const REPO_SECRET_NAMES: [&str; 2] = [
    "repo.url의 비밀번호",
    "repo.url의 비밀번호(% 인코딩을 푼 값)",
];

/// 이보다 짧은 값은 비밀값으로 치지 않는다. `1`, `true` 같은 값이 모든 글에 걸리기 때문이다.
const MIN_SECRET_BYTES: usize = 8;

const DEFAULT_ATTEMPTS: i64 = 3;
const DEFAULT_MINUTES: u64 = 60;
const DEFAULT_RETRY_SECONDS: u64 = 60;
const DEFAULT_MEMORY: &str = "4g";
const DEFAULT_CPUS: &str = "2";

/// 읽은 환경변수. 없거나 빈 것은 빈 글이다.
pub type Env = BTreeMap<String, String>;

/// `ProjectConfig::checked`가 설정의 글과 수를 바꾼 값이다.
#[derive(Clone, Debug)]
pub struct Checked {
    pub max_attempts: i64,
    /// 구현 한 번의 시간 상한
    pub max_duration: Duration,
    /// 실행 하나의 에이전트 비용 상한(미국 달러 × 1,000,000). 0이면 없음
    pub max_cost_micros: i64,
    pub limit_patterns: Vec<Regex>,
    pub transient_patterns: Vec<Regex>,
    pub retries: u32,
    pub retry_delay: Duration,
    /// 수정 요청을 낼 수 있는 GitHub 계정
    pub reviewers: Vec<String>,
    /// 이 날 0시 전에는 두 번째 리뷰의 보안 지적을 막지 않는다
    pub observe_until: Option<Date>,
}

/// 설정 파일 하나의 글을 푼다. 모르는 항목이 있으면 오류다.
fn parse<T: Setting>(path: &str, text: &str) -> Result<T, ConfigError> {
    let wrong = |why: String| ConfigError(format!("{path}: {why}"));
    let root = match yaml::parse(text).map_err(wrong)? {
        Doc::Root(root) => root,
        Doc::Empty => return Err(wrong("EOF".into())),
    };
    let mut d = Decoder::default();
    let config = T::read(&mut d, &root).unwrap_or_default();
    d.finish().map_or(Ok(config), |why| Err(wrong(why)))
}

impl Notifier {
    /// 알림을 보낼 수 있는 설정인지 본다. Go `buildNotifier`.
    pub fn checked(&self, env: &Env) -> Result<(), ConfigError> {
        match self.kind.as_str() {
            "log" => {}
            "webhook" if !has(env, &self.url_env) => {
                return wrong(
                    "webhook 알림은 notifier.url_env에 적은 환경변수에 주소가 있어야 합니다",
                );
            }
            "webhook" if !["slack", "discord"].contains(&self.format.as_str()) => {
                let format = quote(&self.format);
                return wrong(format!(
                    "notifier.format {format}를 모릅니다 (slack, discord)"
                ));
            }
            "webhook" => {}
            kind => {
                let kind = quote(kind);
                return wrong(format!("notifier.kind {kind}를 모릅니다 (log, webhook)"));
            }
        }
        Ok(())
    }
}

impl DigestConfig {
    /// `path`는 오류 글에 적을 파일 이름이다.
    pub fn parse(path: &str, text: &str) -> Result<DigestConfig, ConfigError> {
        parse(path, text)
    }
}

impl ProjectConfig {
    /// `path`는 오류 글에 적을 파일 이름이다.
    pub fn parse(path: &str, text: &str) -> Result<ProjectConfig, ConfigError> {
        parse(path, text)
    }

    /// 비밀값으로 다루는 환경변수의 이름이다. 가림, 올릴 내용 검사, host 방식이 자식에게서 지우는 이름이 이 목록 하나를 쓴다.
    pub fn secret_names(&self) -> Vec<String> {
        let urls = [&self.notifier.url_env, &self.heartbeat.url_env];
        let urls = urls.into_iter().filter(|name| !name.is_empty());
        redact::base_env_names()
            .map(str::to_string)
            .chain(self.sandbox.agent_env.iter().cloned())
            .chain(urls.cloned())
            .collect()
    }

    /// `checked`와 창구를 채우는 쪽이 읽는 환경변수의 이름이다.
    pub fn env_names(&self) -> Vec<String> {
        let mut names = self.secret_names();
        names.push(JIRA_EMAIL_ENV.into());
        names
    }

    /// 팩토리가 아는 비밀값이다: `secret_names`의 환경변수와 `repo.url`에 든 비밀번호. 비었거나 8바이트보다 짧은 값은 넣지 않는다.
    pub fn secrets(&self, env: &Env) -> impl Iterator<Item = (String, String)> {
        let found = self.secret_names().into_iter().filter_map(|name| {
            let value = env.get(&name)?.clone();
            Some((name, value))
        });
        let names = REPO_SECRET_NAMES.map(String::from);
        let in_url = names.into_iter().zip(credentials(&self.repo.url));
        let found = found.chain(in_url);
        let found = found.filter(|(_, value)| value.len() >= MIN_SECRET_BYTES);
        found.collect::<Vec<_>>().into_iter()
    }

    pub fn subscription(&self) -> bool {
        self.agent.auth == SUBSCRIPTION
    }

    /// 에이전트, 명세 검사, 리뷰어, 두 번째 리뷰어의 프로그램이다. 겹치지 않는다.
    pub fn programs(&self) -> Vec<&str> {
        let mut found: Vec<&str> = Vec::new();
        for argv in [
            &self.agent.command,
            &self.spec_check.command,
            &self.reviewer.command,
            &self.second_reviewer.command,
        ] {
            if let Some(program) = argv.first() {
                if !found.contains(&program.as_str()) {
                    found.push(program);
                }
            }
        }
        found
    }

    /// `programs` 가운데 프로그램 이름이 `name`인 것이다.
    pub fn commands_named(&self, name: &str) -> Vec<&str> {
        let named = |program: &&str| program_name(program) == name;
        self.programs().into_iter().filter(named).collect()
    }

    /// 저널만 읽는 명령(`status`, `stats`)의 검사다. 창구를 부르지 않으므로 GitHub 토큰을 요구하지 않는다.
    pub fn checked_to_read(&self, env: &Env) -> Result<(), ConfigError> {
        let mut env = env.clone();
        let token = env.entry(TOKEN_ENV.to_string()).or_default();
        if token.is_empty() {
            *token = "쓰지 않음".into();
        }
        self.checked(&env).map(drop)
    }

    /// 서로 맞물린 항목과 있어야 할 환경변수를 본다. 검사의 차례와 글은 Go `build`와 같다.
    pub fn checked(&self, env: &Env) -> Result<Checked, ConfigError> {
        let limits = self.checked_limits()?;
        self.checked_auth()?;
        self.checked_sandbox()?;
        self.checked_tracker(env)?;
        let reviewers = self.checked_publisher(env)?;
        self.checked_notifier(env)?;
        let (limit_patterns, transient_patterns) = self.checked_agent()?;
        let observe_until = self.checked_reviewers()?;
        let positive = |v: i64, default: u64| match u64::try_from(v) {
            Ok(0) | Err(_) => default,
            Ok(v) => v,
        };
        Ok(Checked {
            max_attempts: match limits.max_attempts {
                0 => DEFAULT_ATTEMPTS,
                n => n,
            },
            max_duration: Duration::from_secs(
                positive(limits.max_minutes, DEFAULT_MINUTES).saturating_mul(60),
            ),
            // 넘치는 수는 가장 큰 값이 된다
            max_cost_micros: round_half_away(limits.max_cost_usd * 1e6) as i64,
            limit_patterns,
            transient_patterns,
            retries: u32::try_from(self.agent.retries).unwrap_or(u32::MAX),
            retry_delay: Duration::from_secs(positive(
                self.agent.retry_delay_seconds,
                DEFAULT_RETRY_SECONDS,
            )),
            reviewers,
            observe_until,
        })
    }

    fn checked_limits(&self) -> Result<&Limits, ConfigError> {
        let l = &self.limits;
        if self.repo.url.is_empty() || self.repo.base.is_empty() {
            return wrong("repo.url과 repo.base가 필요합니다");
        }
        if l.max_runs_per_day < 0 {
            return wrong("limits.max_runs_per_day는 0 이상이어야 합니다 (0이면 제한 없음)");
        }
        if l.max_cost_usd < 0.0 {
            return wrong("limits.max_cost_usd는 0 이상이어야 합니다 (0이면 상한 없음)");
        }
        if l.max_ci_reworks < 0 {
            return wrong("limits.max_ci_reworks는 0 이상이어야 합니다 (0이면 check를 보지 않음)");
        }
        if l.revert_watch_days < 0 {
            return wrong(
                "limits.revert_watch_days는 0 이상이어야 합니다 (0이면 되돌림을 보지 않음)",
            );
        }
        if l.scout_merged_days < 0 {
            return wrong("limits.scout_merged_days는 0 이상이어야 합니다 (0이면 붙이지 않음)");
        }
        if l.min_free_mb < 0 {
            return wrong(
                "limits.min_free_mb는 0 이상이어야 합니다 (0이면 남은 디스크를 보지 않음)",
            );
        }
        if l.min_free_mb.unsigned_abs() > u64::MAX >> 20 {
            return wrong("limits.min_free_mb가 너무 큽니다 (바이트로 바꾸면 넘칩니다)");
        }
        if self.record.prompt_max_bytes < 0 {
            return wrong(
                "record.prompt_max_bytes는 0 이상이어야 합니다 (0이면 지시 글을 남기지 않음)",
            );
        }
        if l.review_reminder_days < 0 {
            return wrong("limits.review_reminder_days는 0보다 커야 합니다");
        }
        if l.max_minutes < 0 {
            return wrong("limits.max_minutes는 0보다 커야 합니다");
        }
        Ok(l)
    }

    fn checked_auth(&self) -> Result<(), ConfigError> {
        if self.agent.auth.is_empty() {
            return Ok(());
        }
        if !self.subscription() {
            let auth = quote(&self.agent.auth);
            return wrong(format!(
                "agent.auth {auth}를 모릅니다 (비우거나 {SUBSCRIPTION})"
            ));
        }
        if self.commands_named("claude").is_empty() && self.commands_named("codex").is_empty() {
            return wrong("agent.auth subscription은 에이전트나 리뷰어 명령이 claude나 codex일 때만 씁니다 (claude 명령도 codex 명령도 없습니다)");
        }
        Ok(())
    }

    fn checked_sandbox(&self) -> Result<(), ConfigError> {
        let s = &self.sandbox;
        let passes = |name: &str| s.agent_env.iter().any(|n| n == name);
        match s.kind.as_str() {
            "docker" => {}
            "host" if s.agent_network || !s.agent_allow.is_empty() || !s.agent_env.is_empty() => {
                return wrong("sandbox.kind가 host면 agent_network, agent_allow, agent_env는 쓸 수 없습니다 (격리가 없어 적용되지 않습니다)");
            }
            "host" => return Ok(()),
            kind => {
                return wrong(format!("sandbox.kind {}를 모릅니다 (docker, host). host는 에이전트와 검증 명령을 격리 없이 이 컴퓨터에서 돌립니다", quote(kind)));
            }
        }
        if s.image.is_empty() {
            return wrong("sandbox.kind가 docker면 sandbox.image가 필요합니다");
        }
        if !s.agent_allow.is_empty() && (s.agent_network || s.proxy_image.is_empty()) {
            return wrong("sandbox.agent_allow를 쓰려면 sandbox.proxy_image가 있어야 하고 agent_network는 꺼야 합니다");
        }
        for secret in [TOKEN_ENV, JIRA_TOKEN_ENV] {
            if passes(secret) {
                return wrong(format!("sandbox.agent_env에 {secret}를 넣을 수 없습니다 (에이전트가 레포나 일감 창구에 직접 쓸 수 있게 됩니다)"));
            }
        }
        if passes(API_KEY_ENV) && passes(OAUTH_TOKEN_ENV) {
            return wrong(format!("sandbox.agent_env에 {API_KEY_ENV}와 {OAUTH_TOKEN_ENV}을 함께 넣을 수 없습니다 (claude -p는 API 키가 있으면 구독 토큰을 두고 API 키로 과금합니다)"));
        }
        if !self.subscription() {
            return Ok(());
        }
        if !self.commands_named("codex").is_empty() {
            return wrong("agent.auth가 subscription이면 docker 방식에서 codex를 쓸 수 없습니다 (컨테이너는 이 컴퓨터의 ChatGPT 로그인을 읽지 못합니다)");
        }
        if let Some(name) = ROUTE_ENVS.iter().find(|name| passes(name)) {
            return wrong(format!("agent.auth가 subscription이면 sandbox.agent_env에 {name}를 넣을 수 없습니다 (claude가 구독을 두고 다른 인증이나 주소를 씁니다)"));
        }
        if !passes(OAUTH_TOKEN_ENV) {
            return wrong(format!("agent.auth가 subscription이고 sandbox.kind가 docker면 sandbox.agent_env에 {OAUTH_TOKEN_ENV}가 있어야 합니다 (컨테이너는 이 컴퓨터의 로그인을 읽지 못합니다)"));
        }
        Ok(())
    }

    fn checked_github(&self, env: &Env) -> Result<(), ConfigError> {
        if self.tracker.owner.is_empty() || self.tracker.repo.is_empty() {
            return wrong("github를 쓰려면 tracker.owner와 tracker.repo가 필요합니다");
        }
        if !has(env, TOKEN_ENV) {
            return wrong(format!("github를 쓰려면 환경변수 {TOKEN_ENV}가 필요합니다"));
        }
        Ok(())
    }

    fn checked_tracker(&self, env: &Env) -> Result<(), ConfigError> {
        let t = &self.tracker;
        match t.kind.as_str() {
            "localmd" => {}
            "github" => {
                self.checked_github(env)?;
                if t.allowed_authors.is_empty() {
                    return wrong("github 일감을 받으려면 tracker.allowed_authors가 필요합니다 (이슈 글이 에이전트에게 그대로 들어갑니다)");
                }
            }
            "jira" => {
                let st = &t.statuses;
                let needed = [&t.site, &t.project, &st.ready, &st.in_progress, &st.review];
                if needed.iter().any(|v| v.is_empty()) {
                    return wrong("jira를 쓰려면 tracker.site, tracker.project, tracker.statuses의 ready·in_progress·review가 필요합니다");
                }
                if !has(env, JIRA_EMAIL_ENV) || !has(env, JIRA_TOKEN_ENV) {
                    return wrong(format!(
                        "jira를 쓰려면 환경변수 {JIRA_EMAIL_ENV}와 {JIRA_TOKEN_ENV}가 필요합니다"
                    ));
                }
                if t.allowed_authors.is_empty() {
                    return wrong("jira 일감을 받으려면 tracker.allowed_authors에 보고자의 accountId가 필요합니다 (이슈 글이 에이전트에게 그대로 들어갑니다)");
                }
            }
            kind => {
                let kind = quote(kind);
                return wrong(format!(
                    "tracker.kind {kind}를 모릅니다 (localmd, github, jira)"
                ));
            }
        }
        Ok(())
    }

    /// 수정 요청을 받아들일 GitHub 계정을 돌려준다.
    fn checked_publisher(&self, env: &Env) -> Result<Vec<String>, ConfigError> {
        match self.publisher.kind.as_str() {
            "local" => return Ok(Vec::new()),
            "github" => self.checked_github(env)?,
            kind => {
                let kind = quote(kind);
                return wrong(format!("publisher.kind {kind}를 모릅니다 (local, github)"));
            }
        }
        // allowed_authors는 일감 창구의 이름이다. Jira면 accountId라서 GitHub 계정과 견줄 수 없다
        let own = &self.publisher.reviewers;
        let reviewers = match self.tracker.kind.as_str() {
            "github" if own.is_empty() => &self.tracker.allowed_authors,
            _ => own,
        };
        if reviewers.is_empty() {
            return wrong("publisher.kind가 github면 publisher.reviewers가 필요합니다 (이 GitHub 계정들의 수정 요청만 반영합니다. 일감 창구도 github면 tracker.allowed_authors로 갈음합니다)");
        }
        Ok(reviewers.clone())
    }

    fn checked_notifier(&self, env: &Env) -> Result<(), ConfigError> {
        self.notifier.checked(env)?;
        let beat = &self.heartbeat.url_env;
        if !beat.is_empty() && !has(env, beat) {
            return wrong(format!(
                "heartbeat.url_env에 적은 환경변수 {beat}가 비어 있습니다"
            ));
        }
        Ok(())
    }

    fn checked_agent(&self) -> Result<(Vec<Regex>, Vec<Regex>), ConfigError> {
        let a = &self.agent;
        if a.command.is_empty() {
            return wrong("agent.command가 필요합니다");
        }
        let limit = patterns(
            "agent.limit_patterns",
            &a.limit_patterns,
            DEFAULT_LIMIT_PATTERNS,
        )?;
        let transient = patterns(
            "agent.transient_patterns",
            &a.transient_patterns,
            DEFAULT_TRANSIENT_PATTERNS,
        )?;
        if a.retries < 0 || a.retry_delay_seconds < 0 {
            return wrong("agent.retries와 agent.retry_delay_seconds는 0 이상이어야 합니다");
        }
        Ok((limit, transient))
    }

    /// 두 번째 리뷰의 관찰이 끝나는 날을 돌려준다.
    fn checked_reviewers(&self) -> Result<Option<Date>, ConfigError> {
        let (first, second) = (&self.reviewer, &self.second_reviewer);
        codex_trust_check("reviewer.command", &first.command)?;
        if first.command.is_empty() && first.criteria {
            return wrong("reviewer.criteria를 쓰려면 reviewer.command가 필요합니다");
        }
        if first.command.is_empty() && first.rejected_keys {
            return wrong("reviewer.rejected_keys를 쓰려면 reviewer.command가 필요합니다");
        }
        if !second.command.is_empty() && first.command.is_empty() {
            return wrong("second_reviewer를 쓰려면 reviewer.command가 필요합니다 (첫 리뷰어가 승인한 뒤에 돕니다)");
        }
        codex_trust_check("second_reviewer.command", &second.command)?;
        let mut observe_until = None;
        if !second.observe_until.is_empty() {
            if second.command.is_empty() {
                return wrong(
                    "second_reviewer.observe_until을 쓰려면 second_reviewer.command가 필요합니다",
                );
            }
            observe_until = day(&second.observe_until);
            if observe_until.is_none() {
                let until = quote(&second.observe_until);
                return wrong(format!(
                    "second_reviewer.observe_until {until}는 YYYY-MM-DD 꼴이어야 합니다"
                ));
            }
        }
        codex_trust_check("spec_check.command", &self.spec_check.command)?;
        Ok(observe_until)
    }
}

impl Sandbox {
    /// 컨테이너의 메모리 상한. `0`을 적으면 걸지 않는다(빈 글).
    pub fn memory_limit(&self) -> &str {
        limit(&self.memory, DEFAULT_MEMORY)
    }

    pub fn cpu_limit(&self) -> &str {
        limit(&self.cpus, DEFAULT_CPUS)
    }
}

fn limit<'a>(value: &'a str, default: &'a str) -> &'a str {
    match value {
        "" => default,
        "0" => "",
        value => value,
    }
}

fn wrong<T>(why: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError(why.into()))
}

fn has(env: &Env, name: &str) -> bool {
    env.get(name).is_some_and(|v| !v.is_empty())
}

/// 경로를 뗀 프로그램 이름이다. Go `filepath.Base`.
fn program_name(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// 리뷰어나 명세 검사에 적은 `codex exec`에 `--skip-git-repo-check`가 있는지 본다. `key`는 오류에 적을 설정 열쇠다.
/// 이 단계들은 Git 저장소가 아닌 폴더에서 돌아 이 옵션이 없으면 codex가 신뢰 확인에서 끝나므로, 구현과 검증을 돌리기 전에 막는다.
/// `exec`가 없는 대화형 명령은 여기에 쓸 수 없어 다른 오류로 드러나므로 판단하지 않는다.
fn codex_trust_check(key: &str, argv: &[String]) -> Result<(), ConfigError> {
    let Some((program, args)) = argv.split_first() else {
        return Ok(());
    };
    let given = |arg: &str| args.iter().any(|a| a == arg);
    if program_name(program) != "codex" || !given("exec") || given("--skip-git-repo-check") {
        return Ok(());
    }
    wrong(format!("{key}의 codex exec에 --skip-git-repo-check가 필요합니다 (이 단계는 Git 저장소가 아닌 폴더에서 돌아 이 옵션이 없으면 codex가 신뢰 확인에서 끝납니다)"))
}

/// `YYYY-MM-DD` 꼴만 받는다. 자리 수가 다른 꼴은 Go도 받지 않는다.
fn day(s: &str) -> Option<Date> {
    let shaped = s.len() == 10
        && s.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        });
    s.parse().ok().filter(|_| shaped)
}

/// 설정의 정규식 목록을 읽는다. 비어 있으면 `default`를 쓴다. `key`는 오류에 적을 설정 열쇠다.
fn patterns(key: &str, sources: &[String], default: &[&str]) -> Result<Vec<Regex>, ConfigError> {
    let mut out = Vec::new();
    let own = sources.iter().map(String::as_str);
    let default = default.iter().copied().filter(|_| sources.is_empty());
    for source in own.chain(default) {
        match Regex::new(&ascii_classes(source)) {
            Ok(re) => out.push(re),
            Err(e) => {
                let source = quote(source);
                return wrong(format!(
                    "{key}의 {source}를 정규식으로 읽지 못했습니다: {e}"
                ));
            }
        }
    }
    Ok(out)
}

/// Go의 `\d`, `\s`, `\w`, `\b`는 ASCII만 본다. `regex`는 유니코드를 보므로 같은 뜻의 글로 바꾼다.
/// 묶음은 `[…]` 안에서도 뜻이 같은 꼴이다.
fn ascii_classes(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('d') => out.push_str("[0-9]"),
            Some('D') => out.push_str("[^0-9]"),
            Some('s') => out.push_str(r"[\t\n\f\r ]"),
            Some('S') => out.push_str(r"[^\t\n\f\r ]"),
            Some('w') => out.push_str("[0-9A-Za-z_]"),
            Some('W') => out.push_str("[^0-9A-Za-z_]"),
            Some('b') => out.push_str(r"(?-u:\b)"),
            other => {
                out.push('\\');
                out.extend(other);
            }
        }
    }
    out
}
