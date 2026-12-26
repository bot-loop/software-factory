//! 에이전트 역할을 바깥 명령으로 채운다. 출력을 읽는 판정은 `judge::answer`에 있다. Go `internal/agent`의 `Command`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gocompat::gofmt::duration;
use regex::Regex;

use super::Log;
use crate::judge::answer::{limit_line, parse_agent_output, transient_line, with_earlier};
use crate::judge::answer::{SUBTYPE_MAX_BUDGET, SUBTYPE_MAX_TURNS};
use crate::judge::outgoing::Masker;
use crate::roles::{Agent, AgentAnswer, AgentError, Cancel, Phase, Ran, Runner, RunnerError};

/// 오류에 싣는 출력의 끝. 바이트
const ERROR_TAIL: usize = 2000;

/// 정해 둔 명령을 작업 폴더에서 돌리고 지시를 표준 입력으로 넘긴다.
/// 예: `claude -p --permission-mode acceptEdits`. 어디서 돌릴지는 `runner`가 정한다.
#[derive(Clone)]
pub struct AgentCommand {
    pub argv: Vec<String>,
    pub runner: Arc<dyn Runner>,
    /// 실패한 명령의 출력이 여기에 맞으면 사용량 한도로 본다(`limit_line`)
    pub limit_patterns: Vec<Regex>,
    /// 일시 오류로 끝난 명령을 다시 부르는 가장 많은 수
    pub retries: u32,
    /// 다시 부르기 전에 기다리는 시간
    pub retry_delay: Duration,
    /// 실패한 명령의 출력이 여기에 맞으면 일시 오류로 본다(`transient_line`)
    pub transient_patterns: Vec<Regex>,
    /// 다시 부를 때 남길 진행 로그
    pub log: Option<Log>,
    /// 오류에 싣는 출력은 이것으로 가린 뒤에 자른다. 뒤에서 가리면 자르는 자리에 걸린 값의 조각이 남는다
    pub masker: Arc<Masker>,
}

impl Agent for AgentCommand {
    /// 일시 오류로 다시 불렀으면 앞 호출들의 비용과 턴 수를 답과 오류에 더한다.
    fn run(&self, cx: &Cancel, dir: &Path, prompt: &str) -> Result<AgentAnswer, AgentError> {
        let (mut cost, mut turns) = (0_i64, 0_i64);
        let mut retried = 0;
        loop {
            let ended = self.runner.run(cx, dir, Phase::Agent, &self.argv, prompt);
            let raw = match &ended {
                Ok(ran) => &ran.output,
                Err(e) => e.output(),
            };
            let this = parse_agent_output(raw);
            let out = with_earlier(raw, cost, turns);
            let answer = parse_agent_output(&out);
            let code = match ended {
                Ok(Ran { code: 0, .. }) => return Ok(answer),
                Ok(Ran { code, .. }) => code,
                // 치우지 못한 것이 있으면 멈춘 까닭과 함께 남긴다
                Err(RunnerError::Stopped { why, leftover, .. }) => {
                    if let (Some(log), false) = (&self.log, leftover.is_empty()) {
                        log(&format!("멈춘 에이전트를 다 치우지 못함: {leftover}"));
                    }
                    return Err(AgentError::Stopped { why, answer });
                }
                Err(e) => {
                    let message = e.to_string();
                    return Err(AgentError::Failed { message, answer });
                }
            };
            if let Some(line) = limit_line(&out, &self.limit_patterns) {
                return Err(AgentError::UsageLimit { line, answer });
            }
            if [SUBTYPE_MAX_BUDGET, SUBTYPE_MAX_TURNS].contains(&answer.subtype.as_str()) {
                let subtype = answer.subtype.clone();
                return Err(AgentError::Budget { subtype, answer });
            }
            let transient = transient_line(&out, &self.transient_patterns);
            let Some(line) = transient.filter(|_| retried < self.retries) else {
                let note = match retried {
                    0 => String::new(),
                    n => format!(" (일시 오류로 {n}번 다시 불렀음)"),
                };
                let masked = self.masker.text(&out);
                let tail = tail(masked.as_str());
                let message = format!("에이전트 명령이 코드 {code}로 끝났습니다{note}: {tail}");
                return Err(AgentError::Failed { message, answer });
            };
            cost = cost.saturating_add(this.cost_micros);
            turns = turns.saturating_add(this.turns);
            retried += 1;
            if let Some(log) = &self.log {
                let delay = duration(self.retry_delay.as_nanos().try_into().unwrap_or(i64::MAX));
                let of = self.retries;
                log(&format!(
                    "에이전트 명령이 일시 오류로 끝나 {delay} 뒤 다시 부릅니다 ({retried}/{of}): {line}"
                ));
            }
            if let Err(why) = cx.sleep(self.retry_delay) {
                return Err(AgentError::Stopped { why, answer });
            }
        }
    }
}

/// 앞뒤 공백을 뺀 글의 끝 `ERROR_TAIL`바이트. 글자 중간이면 다음 글자부터다.
fn tail(out: &str) -> &str {
    let out = out.trim();
    let from = out.len().saturating_sub(ERROR_TAIL);
    let from = (from..=out.len()).find(|i| out.is_char_boundary(*i));
    &out[from.unwrap_or(out.len())..]
}
