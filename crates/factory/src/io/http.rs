//! HTTP 요청이 나가는 유일한 곳(`tests/boundary.rs`의 `only_http_reaches_the_network`).
//!
//! 도는 요청은 도중에 끊지 못한다. 신호를 받으면 그 요청이 끝난 뒤 다음 요청부터 보내지 않는다.
//! 다시 보내지 않는다. 다시 보낼지는 부르는 쪽이 정한다.

use std::error::Error;
use std::io::{self, Read};
use std::sync::LazyLock;
use std::time::Duration;

use gocompat::gofmt::quote;
use regex::{Captures, Regex};
use reqwest::blocking::{self, Response};
use reqwest::header::HeaderMap;
use reqwest::redirect::Policy;
pub use reqwest::{Method, Url};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::re;
use crate::roles::{Cancel, RoleError, Stop};

/// 요청 하나(리다이렉트와 본문 읽기까지)의 상한이다. 웹훅과 살아 있음 신호는 더 짧다.
pub const TIMEOUT: Duration = Duration::from_secs(60);
/// 연결 하나의 상한이다.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// 리다이렉트를 따라가며 보내는 요청의 상한이다. Go처럼 첫 요청을 함께 세므로 열 번째 리다이렉트에서 멈춘다.
pub const MAX_REQUESTS: usize = 10;
/// 오류에 넣는 본문의 바이트 상한이다.
pub const SNIPPET: usize = 300;

/// 일감 창구와 결과물 창구의 답에서 읽는 본문의 바이트 상한이다. Go와 같은 값이다.
const BODY: usize = 4 << 20;
/// 오류에 넣을 본문을 읽는 상한이다. `SNIPPET`에 걸친 토큰을 알아보려고 더 읽는다.
const ERROR_READ: usize = 8 << 10;
/// 이보다 짧은 조각은 토큰으로 보지 않는다. Go `minSecretBytes`와 같은 값이다.
const MIN_SECRET: usize = 8;

/// 인증 방법. 값을 들고 있으므로 `Debug`를 구현하지 않는다.
#[derive(Clone, Copy, Default)]
pub enum Auth<'a> {
    #[default]
    None,
    Bearer(&'a str),
    Basic {
        user: &'a str,
        token: &'a str,
    },
}

/// 요청 하나. 주소와 토큰을 들고 있으므로 `Debug`를 구현하지 않는다.
#[derive(Clone)]
pub struct Request<'a> {
    pub method: Method,
    pub url: Url,
    /// 주소 자체가 비밀값인지(웹훅, 살아 있음 신호). 참이면 경로와 질의의 조각도 오류에서 지운다
    pub secret_url: bool,
    pub auth: Auth<'a>,
    /// `Accept` 헤더. 비면 `*/*`이다
    pub accept: &'a str,
    /// JSON 본문
    pub json: Option<String>,
}

impl<'a> Request<'a> {
    pub fn new(method: Method, url: Url) -> Request<'a> {
        Request {
            method,
            url,
            secret_url: false,
            auth: Auth::None,
            accept: "",
            json: None,
        }
    }
}

/// 오류 글에서 지울 글이다. 긴 것부터라 주소의 일부만 지워지지 않는다.
fn hidden(url: &Url, secret_url: bool, auth: Auth, headers: &HeaderMap) -> Vec<String> {
    let path = url.path();
    let target = url.query().map_or(path.into(), |q| format!("{path}?{q}"));
    // 받는 쪽이 아는 주소에는 사용자 이름과 암호가 없다
    let origin = url.origin().ascii_serialization();
    let mut out = vec![url.to_string(), format!("{origin}{target}")];
    out.extend(url.password().map(str::to_string));
    // `Bearer`나 `Basic` 뒤의 값이다. Basic이면 토큰이 base64 안에 있다
    let sent = headers.get_all("Authorization").iter();
    let values = sent.filter_map(|v| v.to_str().ok()?.split_once(' '));
    out.extend(values.map(|(_, value)| value.to_string()));
    if let Auth::Basic { token, .. } = auth {
        out.push(token.to_string());
    }
    if secret_url {
        out.extend(path.split('/').map(str::to_string));
        out.extend(url.query_pairs().map(|(_, value)| value.into_owned()));
        out.extend([path.to_string(), target]);
    }
    out.retain(|s| s.len() >= MIN_SECRET);
    out.sort_by_key(|s| std::cmp::Reverse(s.len()));
    out
}

/// 연결을 나눠 쓰는 클라이언트. 요청마다 상한이 같다.
#[derive(Clone)]
pub struct Client {
    http: blocking::Client,
    limit: Duration,
}

impl Client {
    pub fn new(limit: Duration) -> Result<Client, RoleError> {
        let http = blocking::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(None) // 상한은 요청마다 건다
            .redirect(Policy::custom(|next| {
                if next.previous().len() >= MAX_REQUESTS {
                    return next.error("리다이렉트가 너무 많음");
                }
                next.follow()
            }))
            // 켜 두면 리다이렉트한 곳에 앞 주소(웹훅이면 비밀값)를 알린다
            .referer(false)
            // GitHub API는 User-Agent가 없으면 거절한다
            .user_agent("software-factory")
            .build()
            .map_err(|e| RoleError::Transport(why(&e)))?;
        Ok(Client { http, limit })
    }

    /// 요청 하나를 보내고 답의 머리까지 받는다. 2xx가 아닌 답도 `Ok`다.
    /// 이미 멈춰야 하면 보내지 않는다. 남은 실행 시간이 상한보다 짧으면 그만큼만 기다린다.
    pub fn send(&self, cx: &Cancel, req: Request) -> Result<Answer, RoleError> {
        if let Some(why) = cx.reason() {
            return Err(RoleError::Stopped(why));
        }
        let url = req.url.clone();
        let left = cx.left().filter(|left| *left < self.limit);
        let mut out = self
            .http
            .request(req.method, req.url)
            .timeout(left.unwrap_or(self.limit));
        out = match req.auth {
            Auth::None => out,
            Auth::Bearer(token) => out.bearer_auth(token),
            Auth::Basic { user, token } => out.basic_auth(user, Some(token)),
        };
        if !req.accept.is_empty() {
            out = out.header("Accept", req.accept);
        }
        if let Some(json) = req.json {
            out = out.header("Content-Type", "application/json").body(json);
        }
        let run = left.map(|_| cx.clone());
        let sent = out.build().and_then(|built| {
            let hidden = hidden(&url, req.secret_url, req.auth, built.headers());
            Ok((self.http.execute(built)?, hidden))
        });
        let (response, hidden) = sent.map_err(|e| failed(&e, run.as_ref()))?;
        Ok(Answer {
            response,
            hidden,
            run,
        })
    }

    /// 요청 하나를 보내고 2xx 답의 본문을 받는다. 다시 보내지 않는다.
    /// `at`은 오류 글의 머리말이고 주소와 토큰을 넣지 않는다.
    pub fn call(&self, cx: &Cancel, req: Request, at: &str) -> Result<Vec<u8>, RoleError> {
        let named = |e| match e {
            RoleError::Transport(why) => RoleError::Transport(format!("{at} {why}")),
            e => e,
        };
        let mut answer = self.send(cx, req).map_err(named)?;
        if !answer.ok() {
            return Err(answer.refuse(at).0);
        }
        answer.body(BODY).map_err(named)
    }
}

/// 경로의 조각 하나로 적는다. Go `url.PathEscape`.
/// 빈 조각, `.`, `..`은 이스케이프되지 않아 다른 경로를 가리키므로 거절한다.
pub fn segment(s: &str) -> Result<String, RoleError> {
    if matches!(s, "" | "." | "..") {
        let s = quote(s);
        return Err(RoleError::Local(format!("주소의 경로에 {s}는 쓸 수 없음")));
    }
    Ok(escape(s, b"$&+=:@"))
}

/// 질의를 이름순으로 적는다. Go `url.Values.Encode`.
pub fn query(pairs: &[(&str, &str)]) -> String {
    let mut pairs = pairs.to_vec();
    pairs.sort_by_key(|(name, _)| *name);
    let one = |s: &str| escape(s, b" ").replace(' ', "+");
    let pairs = pairs.iter().map(|(k, v)| format!("{}={}", one(k), one(v)));
    pairs.collect::<Vec<_>>().join("&")
}

/// 글자, 숫자, `-_.~`와 `keep`을 뺀 바이트를 `%XX`로 적는다.
fn escape(s: &str, keep: &[u8]) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || keep.contains(&b) {
            out.push(b.into());
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 요청의 본문을 Go `json.Marshal`처럼 적는다.
pub fn encode(body: &Value) -> Result<String, RoleError> {
    let bad = |e| RoleError::Local(format!("요청의 본문을 만들지 못함: {e}"));
    gocompat::json::marshal(body).map_err(bad)
}

/// JSON 글 안의 이스케이프 하나다. 짝이 맞는 서로게이트는 둘을 함께 읽고, 짝이 없는 것은 묶음 1에 걸린다.
static ESCAPE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?s)\\(?:u[dD][89abAB][0-9a-fA-F]{2}\\u[dD][c-fC-F][0-9a-fA-F]{2}",
        r"|(u[dD][89a-fA-F][0-9a-fA-F]{2})|.)"
    ))
});

/// 답의 본문을 Go `encoding/json`처럼 읽는다. 본문이 비면 기본값이다.
///
/// - `null`인 필드는 없는 필드와 같음. 같은 열쇠가 또 나오면 뒤의 것을 씀
/// - 짝이 없는 서로게이트(`\ud83d`)와 UTF-8이 아닌 바이트는 U+FFFD가 됨. `serde_json`은 오류로 쳐서 이슈 하나가 목록 전체를 막음
pub fn decode<T: DeserializeOwned + Default>(raw: &[u8], at: &str) -> Result<T, RoleError> {
    if raw.is_empty() {
        return Ok(T::default());
    }
    let bad = |e| RoleError::Transport(format!("{at} 답의 JSON을 읽지 못함: {e}"));
    let text = String::from_utf8_lossy(raw);
    let text = ESCAPE.replace_all(&text, |m: &Captures| match m.get(1) {
        Some(_) => "\\ufffd".to_string(),
        None => m[0].to_string(),
    });
    let mut value: Value = serde_json::from_str(&text).map_err(bad)?;
    drop_nulls(&mut value);
    let read: Option<T> = serde_json::from_value(value).map_err(bad)?;
    Ok(read.unwrap_or_default())
}

/// 객체에서 값이 `null`인 필드를 지운다.
fn drop_nulls(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|_, v| !v.is_null());
            fields.values_mut().for_each(drop_nulls);
        }
        Value::Array(items) => items.iter_mut().for_each(drop_nulls),
        _ => {}
    }
}

/// 받는 중인 답. 본문은 달라고 할 때 읽는다.
pub struct Answer {
    response: Response,
    hidden: Vec<String>,
    /// 남은 실행 시간이 이 요청의 상한이면 그 실행의 상한이다
    run: Option<Cancel>,
}

impl Answer {
    pub fn status(&self) -> u16 {
        self.response.status().as_u16()
    }

    pub fn ok(&self) -> bool {
        self.response.status().is_success()
    }

    /// 없거나 글로 읽을 수 없으면 빈 글이다.
    pub fn header(&self, name: &str) -> &str {
        let value = self.response.headers().get(name);
        value.and_then(|v| v.to_str().ok()).unwrap_or_default()
    }

    /// 본문을 `max`바이트까지 읽는다. 토큰을 지우지 않은 글이다.
    pub fn body(&mut self, max: usize) -> Result<Vec<u8>, RoleError> {
        let mut raw = Vec::new();
        let mut body = (&mut self.response).take(max as u64);
        match body.read_to_end(&mut raw) {
            Ok(_) => Ok(raw),
            Err(e) => Err(match inner(&e) {
                Some(e) => failed(e, self.run.as_ref()),
                None => RoleError::Transport("본문을 읽다가 끊김".into()),
            }),
        }
    }

    /// 2xx가 아닌 답을 오류로 바꾼다. `at`은 어느 요청인지이고 주소와 토큰을 넣지 않는다.
    /// 돌려주는 바이트는 지우기 전 본문의 앞부분이다. 읽다가 끊기면 읽은 데까지만 쓴다. 상태만으로도 실패는 정해져 있다.
    pub fn refuse(mut self, at: &str) -> (RoleError, Vec<u8>) {
        let mut raw = Vec::new();
        let mut body = (&mut self.response).take(ERROR_READ as u64);
        // 읽은 데까지는 raw에 남는다
        let _ = body.read_to_end(&mut raw);
        let mut text = String::from_utf8_lossy(&raw).into_owned();
        for secret in &self.hidden {
            text = text.replace(secret.as_str(), "***");
        }
        while text.len() > SNIPPET {
            text.pop();
        }
        raw.truncate(SNIPPET);
        let error = RoleError::Http {
            at: at.to_string(),
            status: self.status(),
            body: text,
        };
        (error, raw)
    }
}

/// 주소가 든 `reqwest`의 글을 쓰지 않고 정해진 글로 바꾼다.
/// `run`이 있으면 시간 초과는 실행의 상한에 닿은 것이다.
fn failed(e: &reqwest::Error, run: Option<&Cancel>) -> RoleError {
    match run {
        Some(cx) if e.is_timeout() => RoleError::Stopped(cx.reason().unwrap_or(Stop::Deadline)),
        _ => RoleError::Transport(why(e)),
    }
}

fn why(e: &reqwest::Error) -> String {
    let what = if e.is_timeout() {
        "시간 초과"
    } else if e.is_redirect() {
        "리다이렉트가 너무 많음"
    } else if e.is_connect() {
        "연결 실패"
    } else {
        "요청 실패"
    };
    // 운영체제가 준 오류의 종류에는 주소가 없다
    let mut cause: Option<&(dyn Error + 'static)> = e.source();
    while let Some(e) = cause {
        let os = e.downcast_ref::<io::Error>();
        if let Some(os) = os.filter(|e| e.raw_os_error().is_some()) {
            return format!("{what} ({})", os.kind());
        }
        cause = e.source();
    }
    what.to_string()
}

/// 본문을 읽다가 난 오류 안의 `reqwest` 오류다.
fn inner(e: &io::Error) -> Option<&reqwest::Error> {
    e.get_ref()?.downcast_ref()
}
