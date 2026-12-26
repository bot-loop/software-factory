//! 주소에 든 사용자 이름과 비밀번호. Go `internal/gitx/address.go`.

/// 글 속에서 주소가 끝나는 글자다.
const TEXT_END: &[char] = &[' ', '\t', '\r', '\n', '\'', '"', '`', '<', '>'];

/// 글에 든 주소마다 사용자 이름과 비밀번호를 지운다. `://`가 없는 글은 그대로다.
/// 글 전체가 주소면 비밀번호에 빈칸이나 따옴표가 그대로 들어 있어도 지운다.
/// 비밀번호에 `/`나 `@`가 그대로 들어 있을 수 있어 마지막 `@`까지 지운다.
/// 그래서 사용자 정보가 있는 주소는 경로에 `@`가 있으면 그 앞이 함께 지워진다.
pub fn strip_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut whole = text.split_once("://").is_some_and(|(s, _)| is_scheme(s));
    let mut left = text;
    while let Some((before, rest)) = left.split_once("://") {
        out.push_str(before);
        out.push_str("://");
        let end = rest.find(TEXT_END).filter(|_| !whole);
        let addr = &rest[..end.unwrap_or(rest.len())];
        whole = false;
        left = match addr.rfind('@') {
            Some(at) if authority(addr).contains([':', '@']) => &rest[at + 1..],
            _ => rest,
        };
    }
    out.push_str(left);
    out
}

/// 주소에 든 비밀번호다. 적힌 그대로의 값과, 다르면 `%` 인코딩을 푼 값을 준다. 없으면 빈 목록이다.
/// 비밀번호 없이 사용자 자리만 있으면 토큰으로 보고 그 값을 준다. ssh의 사용자 이름은 계정 이름이라 뺀다.
pub fn credentials(repo: &str) -> Vec<String> {
    let Some((scheme, rest)) = repo.split_once("://") else {
        return Vec::new();
    };
    let info = userinfo(rest);
    let (user, password) = info.split_once(':').unwrap_or((info, ""));
    // x-oauth-basic은 토큰을 사용자 자리에 적을 때 비밀번호 자리를 채우는 고정 글이다
    let in_user = ["", "x-oauth-basic"].contains(&password);
    let value = if in_user && !scheme.to_ascii_lowercase().contains("ssh") {
        user
    } else {
        password
    };
    if value.is_empty() {
        return Vec::new();
    }
    let mut found = vec![value.to_string()];
    let plain = unescape(value);
    if plain != value {
        found.push(plain);
    }
    found
}

fn is_scheme(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
}

/// 스킴을 뗀 주소에서 경로 앞까지다.
fn authority(rest: &str) -> &str {
    &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())]
}

/// 스킴을 뗀 주소의 사용자 정보다. 비밀번호에 `/`, `?`, `#`가 그대로 들어 있으면 그 앞이 포트 자리에 온다.
/// 포트가 수가 아니면 마지막 `@`까지를 사용자 정보로 본다.
fn userinfo(rest: &str) -> &str {
    let head = authority(rest);
    if let Some((info, _)) = head.rsplit_once('@') {
        return info;
    }
    let port = head.split_once(':').map_or("", |(_, port)| port);
    let is_port = head.starts_with('[') || port.bytes().all(|b| b.is_ascii_digit());
    match rest.rsplit_once('@') {
        Some((info, _)) if !is_port => info,
        _ => "",
    }
}

/// `%` 인코딩을 푼다. git처럼 잘못된 자리는 그대로 둔다. UTF-8이 아닌 값은 명령의 출력처럼 U+FFFD로 바꾼다.
fn unescape(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let mut left = s.as_bytes();
    while let Some((&first, rest)) = left.split_first() {
        let hex = |b: &u8| char::from(*b).to_digit(16);
        let decoded = match rest {
            [a, b, ..] if first == b'%' => hex(a).zip(hex(b)),
            _ => None,
        };
        let byte = decoded.and_then(|(a, b)| u8::try_from(a * 16 + b).ok());
        out.push(byte.unwrap_or(first));
        left = if byte.is_some() { &rest[2..] } else { rest };
    }
    String::from_utf8_lossy(&out).into_owned()
}
