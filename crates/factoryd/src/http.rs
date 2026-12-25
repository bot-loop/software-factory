//! 여는 주소와 요청 거르기. 한 층이 모든 경로에 걸리고 없는 경로도 거른 뒤에 404다.

use std::net::Ipv6Addr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header::{HeaderMap, HeaderName, AUTHORIZATION, HOST, ORIGIN, WWW_AUTHENTICATE};
use axum::http::{Method, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use http_body_util::{BodyExt, LengthLimitError, Limited};
use subtle::ConstantTimeEq;

use crate::hooks::{self, Hooks};
use crate::mcp;
use crate::tools::ReadState;

const HEALTH: &str = "/healthz";
const MCP: &str = "/mcp";
const HOOKS: &str = "/hooks";
const MIB: usize = 1024 * 1024;

pub fn router(token: &str, state: ReadState, hooks: Hooks) -> Router {
    let token: Arc<[u8]> = token.as_bytes().into();
    Router::new()
        .route(HEALTH, get(|| async { "ok" }))
        .route_service(MCP, mcp::service(state))
        .route(
            HOOKS,
            // 상한은 filter가 본다. axum의 기본 상한은 2MiB다
            post(hooks::receive)
                .layer(DefaultBodyLimit::disable())
                .with_state(Arc::new(hooks)),
        )
        .fallback(|| async { StatusCode::NOT_FOUND })
        // 앞에 더한 경로에만 걸리므로 맨 끝에 둔다
        .layer(from_fn_with_state(token, filter))
}

/// `Host`, `Origin`, 토큰, 본문 크기 순서로 거른다.
async fn filter(State(token): State<Arc<[u8]>>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    if !only(headers, HOST).is_some_and(is_local_host) || headers.contains_key(ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if req.method() == Method::GET && req.uri().path() == HEALTH {
        return next.run(req).await;
    }
    if !only(headers, AUTHORIZATION).is_some_and(|v| has_token(v, &token)) {
        return (StatusCode::UNAUTHORIZED, [(WWW_AUTHENTICATE, "Bearer")]).into_response();
    }
    let limit = body_limit(req.uri().path());
    let (parts, body) = req.into_parts();
    match Limited::new(body, limit).collect().await {
        Ok(body) => {
            let req = Request::from_parts(parts, Body::from(body.to_bytes()));
            next.run(req).await
        }
        Err(e) if e.is::<LengthLimitError>() => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

/// 훅의 `PostToolUse`에는 도구 결과가 통째로 실린다.
fn body_limit(path: &str) -> usize {
    match path {
        HOOKS => 8 * MIB,
        _ => MIB,
    }
}

/// 한 번만 온 헤더의 값. 두 번 오면 어느 것을 볼지 정할 수 없어 없는 것으로 친다.
fn only(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (Some(v), None) => v.to_str().ok(),
        _ => None,
    }
}

/// 브라우저가 바깥 이름을 루프백으로 풀게 하는 공격(DNS rebinding)은 `Host`에 그 이름이 남는다.
fn is_local_host(host: &str) -> bool {
    let (name, port) = match host.rfind(':') {
        // `[::1]`의 마지막 쌍점은 포트 앞이 아니다
        Some(at) if !host.ends_with(']') => (&host[..at], &host[at + 1..]),
        _ => (host, "0"),
    };
    if port.parse::<u16>().is_err() {
        return false;
    }
    let bracketed = name.strip_prefix('[').and_then(|n| n.strip_suffix(']'));
    match bracketed {
        Some(ip) => ip.parse() == Ok(Ipv6Addr::LOCALHOST),
        None => name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost"),
    }
}

fn has_token(header: &str, token: &[u8]) -> bool {
    header.split_once(' ').is_some_and(|(scheme, value)| {
        scheme.eq_ignore_ascii_case("bearer") && bool::from(value.as_bytes().ct_eq(token))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_hosts() {
        for host in [
            "127.0.0.1",
            "127.0.0.1:7410",
            "localhost",
            "LOCALHOST:1",
            "[::1]",
            "[::1]:7410",
        ] {
            assert!(is_local_host(host), "{host}");
        }
        for host in [
            "",
            "example.com",
            "localhost.example.com",
            "127.0.0.1.example.com:80",
            "127.0.0.1:",
            "127.0.0.1:x",
            "example.com:127.0.0.1",
            "0.0.0.0",
            "::1",
            "[::]",
            "[127.0.0.1]",
            "[::1",
            "user@localhost",
            "localhost:80:80",
        ] {
            assert!(!is_local_host(host), "{host}");
        }
    }

    #[test]
    fn token_must_match_whole() {
        for good in ["Bearer abc", "bearer abc"] {
            assert!(has_token(good, b"abc"), "{good}");
        }
        for bad in [
            "",
            "abc",
            "Bearer",
            "Bearer ",
            "Bearer ab",
            "Bearer abcd",
            "Bearer  abc",
            "Basic abc",
        ] {
            assert!(!has_token(bad, b"abc"), "{bad}");
        }
    }
}
