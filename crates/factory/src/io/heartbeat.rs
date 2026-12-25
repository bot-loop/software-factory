//! 살아 있음 신호. Go `cmd/factory/heartbeat.go`.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::http::{Client, Method, Request, Url};
use crate::roles::Cancel;

/// 신호 요청 하나의 상한이다. 응답하지 않는 수신기가 `poll`을 붙잡지 않게 한다.
pub const TIMEOUT: Duration = Duration::from_secs(10);

const BAD_URL: &str = "살아 있음 신호 주소(heartbeat.url_env)를 읽지 못했습니다";

/// `poll` 한 번(`-C`면 모든 프로젝트)이 보낼 신호를 주소별로 모은다. 같은 주소를 쓰는 프로젝트 중 하나라도 실패면 실패다.
/// 프로젝트마다 보내면 받는 쪽이 마지막 신호로 상태를 정해서 앞 프로젝트의 실패가 뒤 프로젝트의 성공에 덮인다.
#[derive(Default)]
pub struct Heartbeats {
    /// 주소 → 실패
    failed: Mutex<BTreeMap<String, bool>>,
}

impl Heartbeats {
    pub fn add(&self, url: &str, failed: bool) {
        *self.lock().entry(url.to_string()).or_default() |= failed;
    }

    /// 모은 주소마다 신호를 한 번 보낸다. 보내지 못한 것은 `log`로 남기고 `poll`의 결과는 바꾸지 않는다.
    pub fn send(&self, log: impl Fn(&str)) {
        for (url, failed) in self.lock().iter() {
            if let Err(why) = ping(url, *failed, TIMEOUT) {
                log(&why);
            }
        }
    }

    /// 주소마다 참으로만 바뀌는 값이라 쥔 스레드가 패닉했어도 그대로 읽는다.
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, bool>> {
        self.failed.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `poll`의 결과를 Healthchecks식 주소로 GET 한 번 알린다. `failed`면 경로 끝에 `/fail`을 붙인다(질의는 그대로).
/// 신호나 상한으로 멈춘 `poll`도 알려야 하므로 `Cancel`을 받지 않는다.
/// 다시 보내지 않는다. 놓친 신호는 다음 `poll`이 채운다. 오류 글에는 주소(비밀값)를 넣지 않는다.
pub fn ping(url: &str, failed: bool, limit: Duration) -> Result<(), String> {
    let mut url = Url::parse(url).map_err(|_| BAD_URL)?;
    if failed {
        let mut path = url.path_segments_mut().map_err(|()| BAD_URL)?;
        path.pop_if_empty().push("fail");
    }
    let mut request = Request::new(Method::GET, url);
    request.secret_url = true;
    let sent = Client::new(limit).and_then(|client| client.send(&Cancel::new(), request));
    let answer = sent.map_err(|_| "살아 있음 신호를 보내지 못했습니다 (연결 오류나 시간 초과)")?;
    if !answer.ok() {
        let status = answer.status();
        return Err(format!("살아 있음 신호에 HTTP {status}가 돌아왔습니다"));
    }
    Ok(())
}
