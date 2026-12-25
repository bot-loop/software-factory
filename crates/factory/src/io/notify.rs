//! 알림 창구: 로컬 로그 파일, Slack·Discord 웹훅. Go `internal/notify`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gocompat::gofmt;
use serde::Serialize;
use serde_json::Value;

use super::host::Clock;
use super::http::{Client, Method, Request, Url};
use super::{append_file, make_dir};
use crate::judge::outgoing::{self, Masked};
use crate::roles::{Cancel, Notifier, RoleError, Stop};

/// 알림을 파일에 한 덩어리씩 덧붙인다.
pub struct LogFile {
    pub path: PathBuf,
    pub now: Clock,
}

impl Notifier for LogFile {
    fn notify(&self, _: &Cancel, msg: &Masked) -> Result<(), RoleError> {
        make_dir(self.path.parent().unwrap_or(Path::new(".")))?;
        let now = (self.now)();
        // Go RFC3339는 오프셋이 0이면 Z로 적는다
        let zone = if now.offset().is_zero() { "Z" } else { "%:z" };
        let at = now
            .strftime(&format!("%Y-%m-%dT%H:%M:%S{zone}"))
            .to_string();
        append_file(&self.path, &format!("[{at}] {}\n", msg.as_str().trim()))
    }
}

/// 웹훅 본문 형식.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Slack,
    Discord,
}

impl Format {
    /// 설정(`notifier.format`)에 적는 이름으로 찾는다.
    pub fn from_name(name: &str) -> Option<Format> {
        match name {
            "slack" => Some(Format::Slack),
            "discord" => Some(Format::Discord),
            _ => None,
        }
    }
}

/// 웹훅 요청 하나의 상한이다. 응답하지 않는 서버가 `poll`을 붙잡지 않게 한다.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// Discord 메시지 글자 수 상한(2000)보다 조금 작게 둔 값이다.
const DISCORD_LIMIT: usize = 1900;
/// 긴 글 하나를 나눠 보낼 때의 메시지 수 상한이다. 넘는 뒤쪽은 자른다.
/// 검증 출력이 긴 알림 하나가 채널을 메시지 수십 개로 채우지 않게 한다.
const DISCORD_MAX_MESSAGES: usize = 5;
/// Discord에 여러 메시지를 보낼 때 둘째 메시지부터 앞에 두는 간격이다.
/// Discord는 웹훅별 속도 제한 수치를 공개하지 않는다. 알려진 비공식 수치(2초에 5건)를 넘지 않는 값이다.
const DISCORD_GAP: Duration = Duration::from_secs(1);
/// 서버가 기다릴 시간을 알려 주지 않을 때 다시 보내기 전에 기다리는 시간이다.
const RETRY_DEFAULT: Duration = Duration::from_secs(1);
/// 이보다 오래 기다리라고 하면 다시 보내지 않는다. `poll`이 10분마다 도는 전제에서 알림 하나가 잡아 둘 수 있는 시간이다.
const RETRY_MAX: Duration = Duration::from_secs(60);

/// 기다리는 함수. 테스트가 기다림을 적는 것으로 바꿔 끼운다.
pub type Sleep = Arc<dyn Fn(&Cancel, Duration) -> Result<(), Stop> + Send + Sync>;

/// Slack incoming webhook이나 Discord webhook 주소로 글을 올린다.
/// 주소가 비밀값이라 `Debug`를 구현하지 않는다.
pub struct Webhook {
    url: Url,
    format: Format,
    client: Client,
    pub sleep: Sleep,
}

impl Webhook {
    pub fn new(url: &str, format: Format) -> Result<Webhook, RoleError> {
        let bad = |_| RoleError::Local("웹훅 주소를 읽지 못함".into());
        let mut url = Url::parse(url).map_err(bad)?;
        if format == Format::Discord {
            wait_for_storage(&mut url);
        }
        Ok(Webhook {
            url,
            format,
            client: Client::new(TIMEOUT)?,
            sleep: Arc::new(Cancel::sleep),
        })
    }

    /// 본문을 JSON으로 보낸다. 2xx면 응답 본문(Discord의 메시지 JSON, Slack의 ok)은 쓰지 않는다.
    /// 429, 502, 503, 504면 서버가 알려 준 시간만큼 기다렸다 한 번만 다시 보낸다.
    /// 연결 오류와 시간 초과는 서버가 받았는지 알 수 없어 다시 보내지 않는다. 같은 알림이 두 번 갈 수 있다.
    fn post(&self, cx: &Cancel, payload: &impl Serialize) -> Result<(), RoleError> {
        let json = gocompat::json::marshal(payload)
            .map_err(|e| RoleError::Local(format!("웹훅 본문을 만들지 못함: {e}")))?;
        let Sent::Busy { wait, .. } = self.send(cx, &json)? else {
            return Ok(());
        };
        (self.sleep)(cx, wait).map_err(RoleError::Stopped)?;
        match self.send(cx, &json)? {
            Sent::Done => Ok(()),
            Sent::Busy { error, .. } => Err(error),
        }
    }

    /// 요청 한 번을 보낸다.
    fn send(&self, cx: &Cancel, json: &str) -> Result<Sent, RoleError> {
        let mut request = Request::new(Method::POST, self.url.clone());
        request.secret_url = true;
        request.json = Some(json.to_string());
        let answer = self.client.send(cx, request).map_err(|e| match e {
            RoleError::Stopped(_) => e,
            _ => RoleError::Transport("웹훅 호출 실패".into()),
        })?;
        if answer.ok() {
            return Ok(Sent::Done);
        }
        let status = answer.status();
        let header = answer.header("Retry-After").to_string();
        let (mut error, body) = answer.refuse("웹훅");
        if !matches!(status, 429 | 502 | 503 | 504) {
            return Err(error);
        }
        let wait = retry_after(&header, &body);
        if wait > RETRY_MAX {
            if let RoleError::Http { body, .. } = &mut error {
                let wait = gofmt::duration(i64::try_from(wait.as_nanos()).unwrap_or(i64::MAX));
                body.push_str(&format!(" (다시 보내려면 {wait}를 기다려야 해서 그만둠)"));
            }
            return Err(error);
        }
        Ok(Sent::Busy { wait, error })
    }

    /// 글이 메시지 하나의 상한을 넘으면 여러 메시지로 차례로 보낸다.
    /// 도중에 실패하면 남은 것을 보내지 않고 몇 번째에서 멈췄는지 알린다.
    fn discord(&self, cx: &Cancel, msg: &Masked) -> Result<(), RoleError> {
        let parts = outgoing::split(msg, DISCORD_LIMIT, DISCORD_MAX_MESSAGES);
        for (i, content) in parts.iter().enumerate() {
            if i > 0 {
                (self.sleep)(cx, DISCORD_GAP).map_err(RoleError::Stopped)?;
            }
            let payload = DiscordPayload {
                content,
                allowed_mentions: AllowedMentions { parse: [] },
            };
            self.post(cx, &payload).map_err(|e| match parts.len() {
                1 => e,
                n => at_message(e, i + 1, n),
            })?;
        }
        Ok(())
    }
}

impl Notifier for Webhook {
    fn notify(&self, cx: &Cancel, msg: &Masked) -> Result<(), RoleError> {
        match self.format {
            Format::Slack => {
                let text = slack_text(msg.as_str());
                self.post(cx, &SlackPayload { text: &text })
            }
            Format::Discord => self.discord(cx, msg),
        }
    }
}

enum Sent {
    Done,
    /// 잠시 뒤 다시 보내도 되는 실패
    Busy {
        wait: Duration,
        error: RoleError,
    },
}

#[derive(Serialize)]
struct SlackPayload<'a> {
    text: &'a str,
}

/// `parse`의 빈 목록은 본문의 멘션(@everyone, 사용자, 역할)을 아무도 부르지 않게 한다.
#[derive(Serialize)]
struct DiscordPayload<'a> {
    content: &'a str,
    allowed_mentions: AllowedMentions,
}

#[derive(Serialize)]
struct AllowedMentions {
    parse: [&'static str; 0],
}

/// Slack mrkdwn이 제어 문자로 읽는 세 글자를 엔터티로 바꾼다. `&`를 먼저 바꿔야 바꿔 넣은 `&`가 다시 바뀌지 않는다.
fn slack_text(msg: &str) -> String {
    let text = msg.replace('&', "&amp;");
    text.replace('<', "&lt;").replace('>', "&gt;")
}

/// 주소에 `wait=true`를 덧붙인다. 있으면 Discord가 저장을 마친 뒤 200으로 답하고, 없으면 저장 실패를 204 뒤에 숨긴다.
/// 주소에 이미 있는 질의(`thread_id` 등)는 그대로 둔다. Go처럼 이름순으로 적는다.
fn wait_for_storage(url: &mut Url) {
    let own = url.query_pairs().into_owned();
    let mut pairs: Vec<(String, String)> = own.filter(|(name, _)| name != "wait").collect();
    pairs.push(("wait".into(), "true".into()));
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    url.query_pairs_mut().clear().extend_pairs(pairs);
}

fn at_message(e: RoleError, i: usize, n: usize) -> RoleError {
    let head = format!("메시지 {i}/{n}에서 멈춤: ");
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

/// 기다릴 시간을 읽는다. `Retry-After` 헤더(초, Slack), 없으면 JSON 본문의 `retry_after`(초, 실수, Discord), 둘 다 없으면 `RETRY_DEFAULT`다.
fn retry_after(header: &str, body: &[u8]) -> Duration {
    let from_body = || serde_json::from_slice::<Value>(body).ok()?["retry_after"].as_f64();
    let wait = |sec: &f64| *sec >= 0.0;
    let sec = header.trim().parse().ok().filter(wait);
    match sec.or_else(|| from_body().filter(wait)) {
        // 넘치는 수는 가장 큰 값이 되어 `RETRY_MAX`에 걸린다
        Some(sec) => Duration::from_nanos((sec * 1e9) as u64),
        None => RETRY_DEFAULT,
    }
}

#[cfg(test)]
mod tests {
    use jiff::{Timestamp, Zoned};

    use super::*;
    use crate::judge::outgoing::{Masker, Secrets};

    fn at(zone: &str) -> Zoned {
        let at: Timestamp = "2026-12-08T09:00:00.5Z".parse().unwrap();
        at.in_tz(zone).unwrap()
    }

    /// Go `TestLog_Appends`와 같은 줄이다. 오프셋이 0이 아니면 숫자로 적는다.
    #[test]
    fn log_lines_match_go() {
        let name = format!("factory-notify-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let path = dir.join("sub").join("notify.log");
        let clocks: [Clock; 2] = [|| at("UTC"), || at("Asia/Seoul")];
        for (now, msg) in clocks.into_iter().zip([" 첫 알림\n", "둘째\n알림"]) {
            let log = LogFile {
                path: path.clone(),
                now,
            };
            let msg = Masker::new(&Secrets::default()).text(msg);
            log.notify(&Cancel::new(), &msg).unwrap();
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            raw,
            "[2026-12-08T09:00:00Z] 첫 알림\n[2026-12-08T18:00:00+09:00] 둘째\n알림\n"
        );
    }
}
