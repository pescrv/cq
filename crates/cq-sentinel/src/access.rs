//! Who may open the `serve` WebSocket: `Origin` allowlist, token, and `Host` check.
//! `mcp --http` uses the same rules, but checks `Host` even with a token (see [`crate::mcp_http`]).
//!
//! * A browser always sends `Origin` on a WebSocket, so a foreign page is refused by it.
//!   Native clients send none and are not affected.
//! * With a token configured every client must present it, as the subprotocol
//!   `cq.token.<token>` (browsers cannot set other headers) or as `Authorization: Bearer`.
//! * Without a token the listener is on loopback, and `Host` must name this machine, so that
//!   a DNS name rebound to `127.0.0.1` is not enough to reach it.

use std::fmt;
use std::net::IpAddr;

use crate::ws::{sha1_digest, Upgrade};

/// Environment variable holding the token. There is deliberately no command-line option.
pub const TOKEN_ENV_VAR: &str = "CQ_SERVE_TOKEN";

/// Subprotocol the server selects when the client offers it.
pub const SUBPROTOCOL: &str = "cq";

/// Prefix of the subprotocol that carries the token.
const TOKEN_PROTOCOL_PREFIX: &str = "cq.token.";

const MIN_TOKEN_LEN: usize = 16;

/// Origins of the Tauri v2 webview: macOS/Linux, then Windows.
const APP_ORIGINS: [&str; 3] = [
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
];

/// The configured token. Unset or empty means none.
pub fn token_from_env() -> Result<Option<Token>, String> {
    token_from_var(TOKEN_ENV_VAR)
}

/// The token in the environment variable `var`. Unset or empty means none.
pub fn token_from_var(var: &str) -> Result<Option<Token>, String> {
    match std::env::var_os(var) {
        None => Ok(None),
        Some(raw) if raw.is_empty() => Ok(None),
        // A value that is not UTF-8 parses as too short, without being quoted.
        Some(raw) => Token::parse_from(var, raw.to_str().unwrap_or_default()).map(Some),
    }
}

/// A token that cannot be printed by accident.
#[derive(Clone)]
pub struct Token(String);

impl Token {
    /// The value itself, only for presenting it to a daemon.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Accept a token that is long enough and legal inside `Sec-WebSocket-Protocol`.
    /// The error never quotes the value.
    #[cfg(test)]
    pub fn parse(raw: &str) -> Result<Self, String> {
        Self::parse_from(TOKEN_ENV_VAR, raw)
    }

    /// [`Self::parse`], naming `var` in the error.
    fn parse_from(var: &str, raw: &str) -> Result<Self, String> {
        let legal = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
        if raw.len() < MIN_TOKEN_LEN || !raw.bytes().all(legal) {
            return Err(format!(
                "{var} must be at least {MIN_TOKEN_LEN} characters of A-Z a-z 0-9 - . _ ~ \
                 (for example the output of `openssl rand -hex 32`)"
            ));
        }
        Ok(Self(raw.to_string()))
    }

    /// Compare digests, so that neither the contents nor the length show in the timing.
    fn matches(&self, offered: &str) -> bool {
        let expected = sha1_digest(self.0.as_bytes());
        let got = sha1_digest(offered.as_bytes());
        let diff = expected.iter().zip(got).fold(0u8, |d, (a, b)| d | (a ^ b));
        std::hint::black_box(diff) == 0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

/// Why an upgrade was refused.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    /// HTTP status line, after `HTTP/1.1 `.
    pub status: &'static str,
    /// For the log. Quotes `Origin` or `Host`, never a credential.
    pub reason: String,
}

fn forbidden(reason: String) -> Refusal {
    Refusal {
        status: "403 Forbidden",
        reason,
    }
}

/// The credential of an `Authorization: Bearer` value.
pub fn bearer(authorization: Option<&str>) -> Option<&str> {
    let (scheme, credential) = authorization?.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| credential.trim())
}

/// Access rules for one listener (`serve`, or `mcp --http`).
#[derive(Debug, Clone, Default)]
pub struct AccessPolicy {
    token: Option<Token>,
    origins: Vec<String>,
    hosts: Vec<String>,
}

impl AccessPolicy {
    pub fn new(
        token: Option<Token>,
        allow_origins: &[String],
        allow_hosts: &[String],
    ) -> Result<Self, String> {
        let origins = allow_origins
            .iter()
            .map(|o| {
                normalize_origin(o).ok_or_else(|| {
                    format!("--allow-origin {o:?} is not an origin (expected scheme://host[:port])")
                })
            })
            .collect::<Result<_, _>>()?;
        let hosts = allow_hosts
            .iter()
            .map(|h| {
                host_name(h).ok_or_else(|| {
                    format!("--allow-host {h:?} is not a host name (expected name[:port])")
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            token,
            origins,
            hosts,
        })
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    pub fn check(&self, upgrade: &Upgrade) -> Result<(), Refusal> {
        self.check_origin(&upgrade.origins)?;
        if self.token.is_none() {
            return match upgrade.hosts.as_slice() {
                [] => Ok(()),
                hosts => self.check_host(hosts),
            };
        }
        let subprotocol = upgrade
            .protocols
            .iter()
            .find_map(|p| p.strip_prefix(TOKEN_PROTOCOL_PREFIX));
        self.check_token(subprotocol.or_else(|| bearer(upgrade.authorization.as_deref())))
    }

    /// No `Origin` (a native client), or exactly one that is allowed.
    pub fn check_origin(&self, origins: &[String]) -> Result<(), Refusal> {
        match origins {
            [] => Ok(()),
            [origin] if self.origin_allowed(origin) => Ok(()),
            [origin] => Err(forbidden(format!(
                "origin {} is not allowed (see --allow-origin)",
                quoted(origin)
            ))),
            _ => Err(forbidden("more than one Origin header".to_string())),
        }
    }

    /// Exactly one `Host`, naming this machine or an `--allow-host` name.
    pub fn check_host(&self, hosts: &[String]) -> Result<(), Refusal> {
        match hosts {
            [host] if self.host_allowed(host) => Ok(()),
            [host] => Err(forbidden(format!(
                "host {} is not this machine (see --allow-host)",
                quoted(host)
            ))),
            [] => Err(forbidden("no Host header".to_string())),
            _ => Err(forbidden("more than one Host header".to_string())),
        }
    }

    /// The offered credential must be the configured token. Refuses all without one.
    pub fn check_token(&self, offered: Option<&str>) -> Result<(), Refusal> {
        match (&self.token, offered) {
            (Some(token), Some(offered)) if token.matches(offered) => Ok(()),
            (_, offered) => Err(Refusal {
                status: "401 Unauthorized",
                reason: if offered.is_some() {
                    "wrong token".to_string()
                } else {
                    "missing token".to_string()
                },
            }),
        }
    }

    fn origin_allowed(&self, raw: &str) -> bool {
        let Some(origin) = normalize_origin(raw) else {
            return false;
        };
        let loopback_page = origin.split_once("://").is_some_and(|(scheme, authority)| {
            matches!(scheme, "http" | "https")
                && host_name(authority).is_some_and(|h| is_loopback_name(&h))
        });
        loopback_page || APP_ORIGINS.contains(&origin.as_str()) || self.origins.contains(&origin)
    }

    fn host_allowed(&self, raw: &str) -> bool {
        host_name(raw).is_some_and(|h| is_loopback_name(&h) || self.hosts.contains(&h))
    }
}

/// A header value made safe for one log line.
fn quoted(value: &str) -> String {
    format!("{:?}", value.chars().take(200).collect::<String>())
}

fn is_loopback_name(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// The lowercase host of `name`, `name:port`, `[v6]` or `[v6]:port`.
fn host_name(raw: &str) -> Option<String> {
    let raw = raw.trim().to_ascii_lowercase();
    let (host, port) = if let Some(rest) = raw.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        match after.strip_prefix(':') {
            Some(port) => (host, Some(port)),
            None if after.is_empty() => (host, None),
            None => return None,
        }
    } else {
        match raw.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (raw.as_str(), None),
        }
    };
    if port.is_some_and(|p| p.parse::<u16>().is_err()) {
        return None;
    }
    let legal = |c: char| c.is_ascii_alphanumeric() || "-._:".contains(c);
    (!host.is_empty() && host.chars().all(legal)).then(|| host.to_string())
}

/// `scheme://host[:port]` in lowercase without the default port or a trailing slash.
fn normalize_origin(raw: &str) -> Option<String> {
    let raw = raw.trim().to_ascii_lowercase();
    let (scheme, authority) = raw.split_once("://")?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return None;
    }
    host_name(authority)?;
    let default_port = match scheme {
        "http" => ":80",
        "https" => ":443",
        _ => "",
    };
    let authority = match authority.strip_suffix(default_port) {
        Some(short) if !default_port.is_empty() => short,
        _ => authority,
    };
    Some(format!("{scheme}://{authority}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upgrade(origin: Option<&str>, host: &str) -> Upgrade {
        Upgrade {
            origins: origin.map(str::to_string).into_iter().collect(),
            hosts: vec![host.to_string()],
            ..Upgrade::default()
        }
    }

    #[test]
    fn lookalike_origins_and_hosts_are_refused() {
        let policy = AccessPolicy::new(None, &["https://studio.example:443/".to_string()], &[])
            .expect("policy");
        for origin in [
            "http://localhost",
            "http://127.0.0.1:1420",
            "http://[::1]:5173",
            "tauri://localhost",
            "HTTPS://Studio.Example",
        ] {
            assert!(
                policy
                    .check(&upgrade(Some(origin), "127.0.0.1:5259"))
                    .is_ok(),
                "{origin}"
            );
        }
        for origin in [
            "null",
            "",
            "file://",
            "http://localhost.evil.example",
            "http://127.0.0.1.evil.example",
            "http://localhost@evil.example",
            "http://studio.example",
            "https://studio.example.evil.example",
            "https://studio.example:8443",
        ] {
            assert!(
                policy
                    .check(&upgrade(Some(origin), "127.0.0.1:5259"))
                    .is_err(),
                "{origin}"
            );
        }
        for host in [
            "evil.example:5259",
            "localhost.evil.example",
            "192.168.1.2",
            "[::1]x",
        ] {
            assert!(policy.check(&upgrade(None, host)).is_err(), "{host}");
        }
        for host in ["localhost:5259", "127.0.0.1", "[::1]:5259"] {
            assert!(policy.check(&upgrade(None, host)).is_ok(), "{host}");
        }
    }

    #[test]
    fn bad_configuration_is_rejected_and_tokens_stay_out_of_output() {
        for bad in ["*", "example.com", "https://a.example/path", "null"] {
            assert!(AccessPolicy::new(None, &[bad.to_string()], &[]).is_err());
        }
        assert!(AccessPolicy::new(None, &[], &["https://a.example".to_string()]).is_err());
        for bad in [
            "",
            "short",
            "has a space 0123456789",
            "slash/0123456789abcdef",
        ] {
            let err = Token::parse(bad).expect_err("rejected");
            assert!(bad.is_empty() || !err.contains(bad));
        }
        let token = Token::parse("0123456789abcdef").expect("valid");
        assert!(!format!("{token:?}").contains("0123"));
    }
}
