//! 설정 글을 자료형으로 풀고 검사한다. 파일과 환경변수는 부르는 쪽이 읽어서 준다.
//!
//! 오류 글은 Go와 같다. YAML 문법 오류의 문구만 해석기가 달라 다를 수 있다.

use std::fmt;

use gocompat::gofmt::quote;
use gocompat::yaml::{self, Decoder, Doc, Node};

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
