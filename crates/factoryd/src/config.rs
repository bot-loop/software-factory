//! 설정 파일과 환경변수의 판정. 파일과 소켓을 모른다. 폴더가 있는지는 `projects`가 본다.

use std::collections::BTreeMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

pub const TOKEN_ENV: &str = "FACTORYD_TOKEN";
const DEFAULT_LISTEN: &str = "127.0.0.1:7410";
const MIN_TOKEN: usize = 32;

/// 이보다 짧은 값은 가리지 않는다(SPEC §4).
const MIN_SECRET: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub listen: SocketAddr,
    pub projects_dir: PathBuf,
    /// 데몬 표본을 적을 프로젝트
    pub home: String,
    pub schema: PathBuf,
    pub wiki: PathBuf,
    /// 기본 이름 말고 더 가릴 환경변수
    pub secret_env: Vec<String>,
    /// 프로젝트마다 사람이 쓰는 체크아웃
    pub checkouts: BTreeMap<String, Vec<PathBuf>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    listen: Option<String>,
    projects_dir: PathBuf,
    home: String,
    schema: PathBuf,
    wiki: PathBuf,
    #[serde(default)]
    secret_env: Vec<String>,
    #[serde(default)]
    checkouts: BTreeMap<String, Vec<PathBuf>>,
}

/// 데몬이 시작하지 않는 까닭. 비밀값은 담지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Syntax(String),
    /// `listen`이 IP와 포트가 아니다.
    Listen(String),
    NotLoopback(IpAddr),
    NotAbsolute {
        key: &'static str,
        path: PathBuf,
    },
    /// 프로젝트 이름이 폴더 이름 하나가 아니다.
    ProjectName {
        key: &'static str,
        name: String,
    },
    /// 설정에 적은 폴더나 파일이 없다.
    NotFound {
        key: &'static str,
        path: PathBuf,
    },
    Token,
    SecretEnv(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Syntax(e) => write!(f, "설정을 읽지 못함: {e}"),
            ConfigError::Listen(v) => write!(
                f,
                "listen은 IP와 포트로 적음(예: {DEFAULT_LISTEN}). 호스트 이름은 받지 않음: {v}"
            ),
            ConfigError::NotLoopback(ip) => write!(f, "listen의 {ip}가 루프백 주소가 아님"),
            ConfigError::NotAbsolute { key, path } => {
                write!(f, "{key}는 절대 경로로 적음: {}", path.display())
            }
            ConfigError::ProjectName { key, name } => write!(
                f,
                "{key}의 {name:?}은 projects_dir 바로 아래의 폴더 이름이 아님"
            ),
            ConfigError::NotFound { key, path } => {
                write!(f, "{key}의 {}이 없음", path.display())
            }
            ConfigError::Token => write!(
                f,
                "환경변수 {TOKEN_ENV}은 {MIN_TOKEN}자 이상이고 A-Z, a-z, 0-9, _, -만 씀(openssl rand -hex 32)"
            ),
            ConfigError::SecretEnv(name) => write!(
                f,
                "secret_env의 환경변수 {name}이 없거나 {MIN_SECRET}바이트보다 짧음"
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

pub fn parse(text: &str) -> Result<Config, ConfigError> {
    let raw: Raw = toml::from_str(text).map_err(|e| ConfigError::Syntax(e.to_string()))?;
    let listen = raw.listen.as_deref().unwrap_or(DEFAULT_LISTEN);
    let listen: SocketAddr = listen
        .parse()
        .map_err(|_| ConfigError::Listen(listen.to_string()))?;
    require_loopback(listen)?;

    let paths = [
        ("projects_dir", &raw.projects_dir),
        ("schema", &raw.schema),
        ("wiki", &raw.wiki),
    ];
    let checkouts = raw.checkouts.values().flatten().map(|p| ("checkouts", p));
    for (key, path) in paths.into_iter().chain(checkouts) {
        if !path.is_absolute() {
            return Err(ConfigError::NotAbsolute {
                key,
                path: path.clone(),
            });
        }
    }
    let names = raw.checkouts.keys().map(|n| ("checkouts", n));
    for (key, name) in std::iter::once(("home", &raw.home)).chain(names) {
        if !is_folder_name(name) {
            return Err(ConfigError::ProjectName {
                key,
                name: name.clone(),
            });
        }
    }
    Ok(Config {
        listen,
        projects_dir: raw.projects_dir,
        home: raw.home,
        schema: raw.schema,
        wiki: raw.wiki,
        secret_env: raw.secret_env,
        checkouts: raw.checkouts,
    })
}

pub fn require_loopback(addr: SocketAddr) -> Result<(), ConfigError> {
    if addr.ip().is_loopback() {
        Ok(())
    } else {
        Err(ConfigError::NotLoopback(addr.ip()))
    }
}

/// 경로 구분자, `.`, `..`이 없는 이름 하나인지 본다.
fn is_folder_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(only)), None) if only == name
    )
}

pub fn token(value: Option<String>) -> Result<String, ConfigError> {
    let allowed = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    value
        .filter(|v| v.len() >= MIN_TOKEN && v.bytes().all(allowed))
        .ok_or(ConfigError::Token)
}

/// 가릴 값과 기본 이름 가운데 값을 몰라 가리지 못하는 이름.
#[derive(Default)]
pub struct Secrets {
    pub values: Vec<String>,
    pub unknown: Vec<&'static str>,
}

/// 기본 이름의 값을 모은다. 비었거나 짧은 것은 오류가 아니라 이름으로 남긴다.
pub fn base_secrets(env: impl Fn(&str) -> Option<String>) -> Secrets {
    let mut out = Secrets::default();
    for name in redact::base_env_names() {
        match env(name).filter(|v| v.len() >= MIN_SECRET) {
            Some(v) => out.values.push(v),
            None => out.unknown.push(name),
        }
    }
    out
}

/// `secret_env`에 적은 이름의 값을 모은다. 값을 모르면 가릴 수 없으므로 하나라도 없으면 오류다.
pub fn extra_secrets(
    names: &[String],
    env: impl Fn(&str) -> Option<String>,
) -> Result<Vec<String>, ConfigError> {
    names
        .iter()
        .map(|name| {
            env(name)
                .filter(|v| v.len() >= MIN_SECRET)
                .ok_or_else(|| ConfigError::SecretEnv(name.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const REST: &str = "projects_dir = '/p'\nhome = 'app'\nschema = '/s.yaml'\nwiki = '/w'\n";

    #[test]
    fn listen_defaults_to_loopback() {
        let cfg = parse(REST).unwrap();
        assert_eq!(cfg.listen.to_string(), "127.0.0.1:7410");
        assert!(cfg.secret_env.is_empty() && cfg.checkouts.is_empty());
    }

    #[test]
    fn reads_every_key() {
        let cfg = parse(&format!(
            "listen = '[::1]:9'\n{REST}secret_env = ['HOOK']\n[checkouts]\napp = ['/src/app', '/src/b']\n"
        ))
        .unwrap();
        assert_eq!(cfg.listen.to_string(), "[::1]:9");
        assert_eq!(cfg.home, "app");
        assert_eq!(cfg.secret_env, ["HOOK"]);
        assert_eq!(
            cfg.checkouts["app"],
            [PathBuf::from("/src/app"), PathBuf::from("/src/b")]
        );
    }

    #[test]
    fn refuses_addresses_outside_the_host() {
        for listen in [
            "0.0.0.0:7410",
            "[::]:7410",
            "192.168.0.2:7410",
            "[::ffff:10.0.0.1]:1",
        ] {
            let got = parse(&format!("listen = '{listen}'\n{REST}"));
            assert!(
                matches!(got, Err(ConfigError::NotLoopback(_))),
                "{listen}: {got:?}"
            );
        }
        for listen in ["localhost:7410", "127.0.0.1", "7410", ""] {
            let got = parse(&format!("listen = '{listen}'\n{REST}"));
            assert!(
                matches!(got, Err(ConfigError::Listen(_))),
                "{listen}: {got:?}"
            );
        }
    }

    #[test]
    fn refuses_unknown_and_missing_keys() {
        for text in [
            format!("{REST}lisen = '127.0.0.1:1'\n"),
            REST.replace("home = 'app'\n", ""),
            REST.replace("wiki = '/w'\n", ""),
            "home =".to_string(),
        ] {
            assert!(
                matches!(parse(&text), Err(ConfigError::Syntax(_))),
                "{text}"
            );
        }
    }

    #[test]
    fn refuses_relative_paths() {
        for (from, to) in [("'/p'", "'p'"), ("'/s.yaml'", "'./s'"), ("'/w'", "'~/w'")] {
            let got = parse(&REST.replace(from, to));
            assert!(
                matches!(got, Err(ConfigError::NotAbsolute { .. })),
                "{to}: {got:?}"
            );
        }
        let got = parse(&format!("{REST}[checkouts]\napp = ['src/app']\n"));
        assert!(
            matches!(
                got,
                Err(ConfigError::NotAbsolute {
                    key: "checkouts",
                    ..
                })
            ),
            "{got:?}"
        );
    }

    #[test]
    fn project_names_are_single_folders() {
        for name in ["", ".", "..", "../app", "a/b", "app/", "/app"] {
            for text in [
                REST.replace("'app'", &format!("'{name}'")),
                format!("{REST}[checkouts]\n'{name}' = ['/src']\n"),
            ] {
                let got = parse(&text);
                assert!(
                    matches!(got, Err(ConfigError::ProjectName { .. })),
                    "{text}: {got:?}"
                );
            }
        }
    }

    #[test]
    fn token_is_long_and_plain() {
        let good = "aZ0_-".repeat(7);
        assert_eq!(token(Some(good.clone())), Ok(good));
        assert!(token(Some("a".repeat(32))).is_ok());
        for bad in [
            None,
            Some(String::new()),
            Some("a".repeat(31)),
            Some(format!("{} ", "a".repeat(32))),
            Some("가".repeat(32)),
        ] {
            assert_eq!(token(bad), Err(ConfigError::Token));
        }
    }

    #[test]
    fn secrets_come_from_base_names_and_config() {
        let env = |name: &str| match name {
            "GH_TOKEN" | "ANTHROPIC_AUTH_TOKEN" | "HOOK" => Some(format!("{name}-fake-value")),
            "GITHUB_TOKEN" | "TINY" => Some("short".to_string()),
            _ => None,
        };
        let base = base_secrets(env);
        assert_eq!(
            base.values,
            ["GH_TOKEN-fake-value", "ANTHROPIC_AUTH_TOKEN-fake-value"]
        );
        assert!(base.unknown.contains(&"GITHUB_TOKEN") && base.unknown.contains(&TOKEN_ENV));
        assert!(!base.unknown.contains(&"GH_TOKEN"));

        assert_eq!(
            extra_secrets(&["HOOK".to_string()], env).unwrap(),
            ["HOOK-fake-value"]
        );
        for name in ["TINY", "MISSING"] {
            assert_eq!(
                extra_secrets(&["HOOK".to_string(), name.to_string()], env),
                Err(ConfigError::SecretEnv(name.to_string()))
            );
        }
    }
}
