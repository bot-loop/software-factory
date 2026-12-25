//! 일감을 돌리기 전에 갖춰야 할 것을 하나씩 확인한다. 대상 레포와 일감을 바꾸지 않는다. Go `cmd/factory/doctor.go`.
//!
//! 셸 글을 읽는 일은 `shellnames`가 한다. 여기에는 셸 해석을 두지 않는다.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use shellnames::Dialect;

use super::status::read_journal;
use super::{print, Ended, Failure, Project, LOGINS};
use crate::config::{API_KEY_ENV, OPENAI_KEY_ENVS};
use crate::io::host;
use crate::io::proc::{self, Program};
use crate::io::runner::Docker;
use crate::io::workspace::Peek;
use crate::judge::paths::CONFIG_PATH;
use crate::roles::{Cancel, Phase, Ran, Runner};

const NOT_THERE: &str = "실행 환경에 없습니다";

/// 확인한 것을 한 줄씩 찍고 실패를 센다.
struct Report<'a> {
    project: &'a Project,
    out: &'a mut dyn Write,
    failed: usize,
}

impl Report<'_> {
    fn say(&mut self, line: &str) -> Result<(), Failure> {
        print(self.out, line, &self.project.masker)
    }

    /// 통과했는지를 돌려준다.
    fn add(&mut self, name: &str, checked: Result<(), String>) -> Result<bool, Failure> {
        match checked {
            Ok(()) => self.say(&format!("통과\t{name}"))?,
            Err(why) => {
                self.failed += 1;
                self.say(&format!("실패\t{name}\t{why}"))?;
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// 에이전트와 검증 명령이 돌 곳(컨테이너나 이 컴퓨터)이다.
struct Place<'a> {
    cx: &'a Cancel,
    runner: Arc<dyn Runner>,
    state: &'a Path,
}

impl Place<'_> {
    /// 소스에 적힌 셸 글을 빈 폴더에서 돌린다. 이름은 글에 이어 붙이지 않고 인자로만 준다.
    fn run(&self, script: &'static str, args: &[&str]) -> Result<Ran, String> {
        let argv = ["sh", "-c", script].into_iter().chain(args.iter().copied());
        let argv: Vec<String> = argv.map(String::from).collect();
        host::in_fresh_dir(self.state, "doctor-", |dir| {
            let ran = self.runner.run(self.cx, dir, Phase::Verify, &argv, "");
            ran.map_err(|e| e.to_string())
        })
    }

    fn has(&self, program: &str) -> Result<(), String> {
        match self.run(r#"command -v "$0""#, &[program])?.code {
            0 => Ok(()),
            _ => Err(NOT_THERE.into()),
        }
    }

    /// 상태 폴더 아래의 작업 폴더에 파일을 쓸 수 있는지 본다.
    /// Docker 엔진이 VM 안에 있으면 공유 폴더마다 소유자를 다르게 보여 주기도 해서, 에이전트가 파일을 하나도 못 쓸 수 있다.
    fn writable(&self) -> Result<(), String> {
        let ran = self.run("touch .factory-doctor && rm .factory-doctor", &[])?;
        if ran.code == 0 {
            return Ok(());
        }
        let (state, output) = (self.state.display(), ran.output.trim());
        Err(format!("실행 환경이 {state} 아래에 파일을 쓰지 못합니다 ({output}). Docker가 이 폴더를 이 사용자 소유로 공유하는지 봅니다. 홈 폴더 아래로 옮기면 되는 경우가 많습니다"))
    }

    /// `names`가 모두 있는지 본다. 컨테이너를 한 번만 띄운다.
    fn has_all(&self, names: &[String]) -> Result<(), String> {
        let script = r#"for c do command -v "$c" >/dev/null 2>&1 || echo "$c"; done"#;
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let args: Vec<&str> = ["doctor"].iter().chain(&names).copied().collect();
        let ran = self.run(script, &args)?;
        let output = ran.output.trim();
        if ran.code != 0 {
            let code = ran.code;
            return Err(format!("확인 명령이 {code}로 끝났습니다: {output}"));
        }
        let lines = output.lines().map(str::trim);
        let missing: Vec<&str> = lines.filter(|line| names.contains(line)).collect();
        if missing.is_empty() {
            return Ok(());
        }
        Err(format!("{NOT_THERE}: {}", missing.join(", ")))
    }
}

impl Project {
    /// API 키와 host 방식의 알림은 실패로 세지 않는다. 키로 돌리는 것도 정상 쓰임이고, 로그인된 구독이 있는지는 여기서 알 수 없다.
    pub(super) fn doctor(&self, cx: &Cancel, out: &mut dyn Write) -> Result<(), Ended> {
        self.checked()?;
        let state = self.state_dir();
        host::make_state_dir(&state).map_err(|e| e.to_string())?;
        // Go는 저널을 연 뒤에 점검한다. 여기서는 있는 저널이 열리는지만 보고 새로 만들지 않는다
        read_journal(&self.journal(), |_| Ok(()))?;
        // 잠금 없이 돈다. 임자 표를 붙이면 같은 프로젝트의 poll이 시작하며 이 컨테이너를 지운다
        let runner: Arc<dyn Runner> = match self.docker(&state) {
            Some(docker) => Arc::new(Docker {
                owner: String::new(),
                ..docker
            }),
            None => self.host(),
        };
        let place = Place {
            cx,
            runner,
            state: &state,
        };
        let mut report = Report {
            project: self,
            out,
            failed: 0,
        };

        let can_run = self.check_docker(cx, &mut report)?;
        let commands = self.check_repo(cx, &state, &mut report)?;
        let listed = self.tracker()?.list_ready(cx);
        report.add("일감 창구", listed.map(drop).map_err(|e| e.to_string()))?;
        if can_run {
            for program in self.config.programs() {
                report.add(&format!("명령 {program}"), place.has(program))?;
            }
            report.add("작업 폴더 쓰기", place.writable())?;
        }
        check_tools(&commands, can_run.then_some(&place), &mut report)?;
        if can_run && self.asks_login() {
            for login in &LOGINS {
                if let Some(checked) = self.login(cx, place.runner.as_ref(), &state, login) {
                    report.add(login.title, checked)?;
                }
            }
        }
        for notice in self.notices() {
            report.say(&notice)?;
        }
        match report.failed {
            0 => Ok(()),
            n => Err(format!("점검 {n}개가 실패했습니다").into()),
        }
    }

    /// 컨테이너를 띄울 수 있는지다. host 방식이면 볼 것이 없다.
    fn check_docker(&self, cx: &Cancel, report: &mut Report) -> Result<bool, Failure> {
        let sandbox = &self.config.sandbox;
        if sandbox.kind != "docker" {
            return Ok(true);
        }
        let docker = |args: &[&str]| proc::check(cx, Program::Docker, args);
        let version = ["version", "--format", "{{.Server.Version}}"];
        let mut can_run = report.add("docker 데몬", docker(&version))?;
        let proxy = (!sandbox.agent_allow.is_empty()).then_some(&sandbox.proxy_image);
        for image in std::iter::once(&sandbox.image).chain(proxy) {
            if can_run {
                let found = docker(&["image", "inspect", "--format", "{{.Id}}", image]);
                can_run = report.add(&format!("이미지 {image}"), found)?;
            }
        }
        for name in &sandbox.agent_env {
            let given = match self.var(name) {
                "" => Err("비어 있습니다".to_string()),
                _ => Ok(()),
            };
            report.add(&format!("환경변수 {name}"), given)?;
        }
        Ok(can_run)
    }

    /// 대상 레포의 base 브랜치와 설정을 보고, 그 설정이 돌리는 셸 명령 글을 돌려준다.
    fn check_repo(
        &self,
        cx: &Cancel,
        state: &Path,
        report: &mut Report,
    ) -> Result<Vec<String>, Failure> {
        let (url, base) = (&self.config.repo.url, &self.config.repo.base);
        let heads = ["ls-remote", "--exit-code", "--heads", "--", url, base];
        let found = proc::check(cx, Program::Git, &heads);
        if !report.add(&format!("대상 레포의 {base} 브랜치"), found)? {
            return Ok(Vec::new());
        }
        let commands = host::in_fresh_dir(state, "doctor-", |dir| {
            let peek = Peek::look(cx, url, Some(base), &dir.join("repo"));
            let commands = peek.and_then(|peek| peek.commands(cx));
            commands.map_err(|e| e.to_string())
        });
        let (commands, checked) = match commands {
            Ok(commands) => (commands, Ok(())),
            Err(why) => (Vec::new(), Err(why)),
        };
        report.add(&format!("대상 레포의 {CONFIG_PATH}"), checked)?;
        Ok(commands)
    }

    /// 격리 없는 방식에서 사람이 알아야 할 것이다. 환경변수는 있는지만 보고 값은 적지 않는다.
    fn notices(&self) -> Vec<String> {
        let c = &self.config;
        if c.sandbox.kind != "host" {
            return Vec::new();
        }
        let mut out = vec!["알림\tsandbox.kind host\t에이전트와 검증 명령이 이 컴퓨터 사용자의 토큰과 로그인 정보를 읽을 수 있습니다. 믿지 못하는 일감 글이 들어오는 저장소는 docker 방식으로 돌립니다".to_string()];
        if !c.sandbox.verify_offline {
            out.push("알림\tsandbox.verify_offline\t꺼져 있어 검증 명령이 빠진 의존성이나 툴체인을 네트워크로 받아 통과할 수 있습니다. 의존성을 준비 단계에서 받는 저장소면 켭니다".into());
        }
        // 구독으로만 인증하면 키가 에이전트에 넘어가지 않는다
        if c.subscription() {
            return out;
        }
        let given = |name: &str| !self.var(name).is_empty();
        if given(API_KEY_ENV) && !c.commands_named("claude").is_empty() {
            out.push(format!("알림\t환경변수 {API_KEY_ENV}\t값이 있습니다. claude는 이 컴퓨터에 로그인된 구독을 두고 이 키로 과금합니다 (구독으로 돌리려면 이 변수를 지운 셸에서 돌리거나 agent.auth: subscription을 적습니다)"));
        }
        if !c.commands_named("codex").is_empty() {
            let names = OPENAI_KEY_ENVS.iter().filter(|name| given(name));
            out.extend(names.map(|name| format!("알림\t환경변수 {name}\t값이 있습니다. codex가 ChatGPT 로그인을 두고 이 키로 과금할 수 있습니다 (ChatGPT로 돌리려면 이 변수를 지운 셸에서 돌리거나 agent.auth: subscription을 적습니다)")));
        }
        out
    }
}

/// 대상 레포의 명령이 부르는 도구가 실행 환경에 있는지 본다. 없으면 에이전트가 시도를 다 쓰고서야 드러난다.
/// `place`가 없으면 돌려 볼 수 없는 것이라 셸 글의 알림만 낸다.
fn check_tools(
    commands: &[String],
    place: Option<&Place>,
    report: &mut Report,
) -> Result<(), Failure> {
    let mut names: Vec<String> = Vec::new();
    for command in commands {
        let first = command.trim().split('\n').next().unwrap_or_default();
        let note = match shellnames::dialect(command) {
            Dialect::Posix => None,
            Dialect::Bash => {
                Some("bash 문법이라 sh가 dash인 곳(리눅스, Docker 이미지)에서 실패할 수 있습니다")
            }
            Dialect::Unreadable => Some("셸 글을 읽지 못해 부르는 도구를 확인하지 않았습니다"),
        };
        if let Some(note) = note {
            report.say(&format!("알림\t대상 레포 명령\t{note}: {first}"))?;
        }
        for name in shellnames::command_names(command) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    match place {
        Some(place) if !names.is_empty() => {
            let title = format!("대상 레포 명령 {}", names.join(", "));
            report.add(&title, place.has_all(&names)).map(drop)
        }
        _ => Ok(()),
    }
}
