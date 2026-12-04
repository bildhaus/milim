//! DNS-rebinding and cross-site request protection for every embedded
//! listener.
//!
//! A hostile web page can point its own DNS name at `127.0.0.1` (or a LAN
//! address) and then talk to milim with the browser treating the responses as
//! same-origin. The browser still sends the attacker's name in `Host`, so each
//! router rejects requests whose `Host` names something the listener was never
//! meant to serve. IP literals are always safe: a page addressed by IP cannot
//! rebind to a different server.
//!
//! A page on any other site can also aim a form post, a `no-cors` fetch, or a
//! WebSocket at `http://127.0.0.1:<port>` directly. CORS only stops it from
//! reading the response, not from causing the side effect. The browser names
//! the page in `Origin`, so each router also rejects requests whose `Origin`
//! is neither local, the listener itself, nor explicitly allowed. Clients
//! that are not browsers send no `Origin` and are unaffected.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock};

use axum::extract::{Request, State};
use axum::http::uri::Authority;
use axum::http::{
    header::{HOST, ORIGIN},
    StatusCode, Uri,
};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use milim_core::api::openai::ErrorEnvelope;

/// Comma-separated extra host names accepted by every listener, for setups
/// such as a reverse proxy with its own DNS name in front of `milim serve`.
pub const ALLOWED_HOSTS_ENV: &str = "MILIM_ALLOWED_HOSTS";

/// Which `Host` names a listener accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostPolicy {
    /// Loopback listener: `localhost` and loopback IP literals such as
    /// `127.0.0.1` and `[::1]`, on any port.
    Loopback,
    /// LAN or Tailscale listener: any IP literal, `localhost`, `*.local`,
    /// `*.ts.net`, and this machine's host name.
    Network,
}

impl HostPolicy {
    /// Choose the policy for a listener from the address it is bound to.
    pub fn for_bound_address(addr: SocketAddr) -> Self {
        if addr.ip().is_loopback() {
            Self::Loopback
        } else {
            Self::Network
        }
    }

    /// Whether a raw `Host` header value (`name`, `name:port`, `[v6]:port`)
    /// is acceptable for this listener.
    pub fn allows(self, host_header: &str) -> bool {
        let Some(host) = normalized_host(host_header) else {
            return false;
        };
        if host == "localhost" || extra_allowed_hosts().contains(&host) {
            return true;
        }
        if let Ok(ip) = host.parse::<IpAddr>() {
            return match self {
                Self::Loopback => ip.is_loopback(),
                Self::Network => true,
            };
        }
        match self {
            Self::Loopback => false,
            Self::Network => {
                host.ends_with(".local")
                    || host.ends_with(".ts.net")
                    || machine_host_names().contains(&host)
            }
        }
    }

    /// Resolve lazily computed host names before the first request.
    pub(crate) fn warm(self) {
        let _ = extra_allowed_hosts();
        if self == Self::Network {
            let _ = machine_host_names();
        }
    }
}

/// What one listener accepts: its [`HostPolicy`] plus the browser origins
/// allowed to call it.
#[derive(Clone, Debug)]
pub struct HostGuard {
    policy: HostPolicy,
    allowed_origins: Arc<[String]>,
}

impl HostGuard {
    /// `allowed_origins` is the listener's CORS allow-list
    /// (`scheme://host[:port]` entries). Local origins and the listener's own
    /// origin never need listing.
    pub fn new(policy: HostPolicy, allowed_origins: &[String]) -> Self {
        Self {
            policy,
            allowed_origins: allowed_origins
                .iter()
                .map(|origin| normalized_origin(origin))
                .filter(|origin| !origin.is_empty())
                .collect(),
        }
    }

    /// Whether a browser page with this `Origin` may call the listener: an
    /// allow-listed origin, a page served from this machine (`localhost`,
    /// `*.localhost`, a loopback address — which covers the desktop webview's
    /// `tauri://localhost` and `http://tauri.localhost`), a page served under
    /// a `MILIM_ALLOWED_HOSTS` name, or the listener's own origin (the host
    /// the request itself was addressed to, which is what native WebSocket
    /// clients send). `Origin: null` (sandboxed frames, `file:` pages) is
    /// refused.
    pub fn allows_origin(&self, origin: &str, request_host: Option<&str>) -> bool {
        let origin = normalized_origin(origin);
        if origin.is_empty() || origin == "null" {
            return false;
        }
        if self.allowed_origins.contains(&origin) {
            return true;
        }
        let Some(host) = origin_host(&origin) else {
            return false;
        };
        if host == "localhost" || host.ends_with(".localhost") {
            return true;
        }
        if host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
            return true;
        }
        extra_allowed_hosts().contains(&host)
            || request_host
                .and_then(normalized_host)
                .is_some_and(|served| served == host)
    }
}

/// Axum middleware that rejects requests whose `Host` (or absolute-form
/// request authority) is not allowed by the listener's [`HostPolicy`], and
/// browser requests whose `Origin` the listener does not accept.
pub(crate) async fn validate_host(
    State(guard): State<HostGuard>,
    request: Request,
    next: Next,
) -> Response {
    let policy = guard.policy;
    let header = request.headers().get(HOST).map(|value| value.to_str());
    let authority = request.uri().authority().map(Authority::as_str);
    let allowed = match header {
        Some(Err(_)) => false,
        Some(Ok(host)) => {
            policy.allows(host) && authority.is_none_or(|authority| policy.allows(authority))
        }
        None => authority.is_some_and(|authority| policy.allows(authority)),
    };
    if !allowed {
        tracing::warn!(
            target: "milim_server::host_guard",
            ?policy,
            "rejected request with a disallowed Host header"
        );
        return forbidden("request Host is not allowed for this listener");
    }
    let request_host = header.and_then(|host| host.ok()).or(authority);
    let mut origins = request.headers().get_all(ORIGIN).iter();
    let origin_allowed = match (origins.next(), origins.next()) {
        (None, _) => true,
        (Some(origin), None) => origin
            .to_str()
            .is_ok_and(|origin| guard.allows_origin(origin, request_host)),
        // More than one `Origin` is malformed; refuse rather than pick one.
        (Some(_), Some(_)) => false,
    };
    if !origin_allowed {
        tracing::warn!(
            target: "milim_server::host_guard",
            ?policy,
            "rejected browser request from a disallowed Origin"
        );
        return forbidden("request Origin is not allowed for this listener");
    }
    next.run(request).await
}

fn forbidden(message: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(ErrorEnvelope::new(message, "invalid_request_error")),
    )
        .into_response()
}

/// An origin as browsers serialize it: trimmed, lower-case, no trailing slash.
fn normalized_origin(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// The host of a serialized origin (`scheme://host[:port]`), normalized like
/// a `Host` header. Anything that is not exactly an origin has no host.
fn origin_host(origin: &str) -> Option<String> {
    let uri = origin.parse::<Uri>().ok()?;
    uri.scheme()?;
    if !matches!(uri.path(), "" | "/") || uri.query().is_some() {
        return None;
    }
    normalized_host(uri.authority()?.as_str())
}

/// Lower-case host without port, IPv6 brackets, or a trailing root dot.
fn normalized_host(raw: &str) -> Option<String> {
    let authority = raw.trim().parse::<Authority>().ok()?;
    if authority.as_str().contains('@') {
        return None;
    }
    let host = authority.host();
    let host = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host);
    let host = host.strip_suffix('.').unwrap_or(host);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

fn normalized_names(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut names = Vec::new();
    for value in values {
        let Some(name) = normalized_host(&value) else {
            continue;
        };
        if name.parse::<IpAddr>().is_ok() {
            continue;
        }
        // Also accept the short name (`desk` for `desk.example.lan`), which is
        // how MagicDNS and NetBIOS usually address the machine.
        let short = name.split('.').next().unwrap_or_default().to_string();
        for candidate in [name, short] {
            if !candidate.is_empty() && !names.contains(&candidate) {
                names.push(candidate);
            }
        }
    }
    names
}

fn extra_allowed_hosts() -> &'static [String] {
    static HOSTS: OnceLock<Vec<String>> = OnceLock::new();
    HOSTS.get_or_init(|| {
        let raw = std::env::var(ALLOWED_HOSTS_ENV).unwrap_or_default();
        let mut hosts = Vec::new();
        for entry in raw.split(',') {
            if let Some(host) = normalized_host(entry) {
                if !hosts.contains(&host) {
                    hosts.push(host);
                }
            }
        }
        hosts
    })
}

fn machine_host_names() -> &'static [String] {
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let values = ["COMPUTERNAME", "HOSTNAME"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok())
            .collect::<Vec<_>>();
        #[cfg(unix)]
        let values = {
            let mut values = values;
            if let Ok(name) = std::fs::read_to_string("/etc/hostname") {
                values.push(name);
            }
            if values.iter().all(|value| value.trim().is_empty()) {
                if let Ok(output) = std::process::Command::new("hostname").output() {
                    values.push(String::from_utf8_lossy(&output.stdout).into_owned());
                }
            }
            values
        };
        normalized_names(values)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_policy_accepts_only_loopback_names() {
        for host in [
            "localhost",
            "LOCALHOST:7377",
            "localhost.",
            "127.0.0.1",
            "127.0.0.1:7377",
            "[::1]",
            "[::1]:7377",
        ] {
            assert!(HostPolicy::Loopback.allows(host), "{host}");
        }
        for host in [
            "evil.example",
            "evil.example:7377",
            "localhost.evil.example",
            "192.168.1.20:7377",
            "desk.local",
            "desk.tailnet.ts.net",
            "user@localhost",
            "",
            "   ",
        ] {
            assert!(!HostPolicy::Loopback.allows(host), "{host}");
        }
    }

    #[test]
    fn network_policy_accepts_ip_literals_and_private_names() {
        for host in [
            "localhost:49152",
            "192.168.1.20:49152",
            "100.101.102.103",
            "[fd7a:115c:a1e0::1]:443",
            "milim-abc123.local.",
            "desk.tailnet-1234.ts.net",
            "DESK.TAILNET-1234.TS.NET:443",
        ] {
            assert!(HostPolicy::Network.allows(host), "{host}");
        }
        for host in [
            "evil.example",
            "attacker.ts.net.evil.example",
            "local",
            "ts.net",
        ] {
            assert!(!HostPolicy::Network.allows(host), "{host}");
        }
    }

    #[test]
    fn origin_guard_accepts_local_self_and_listed_origins_only() {
        let guard = HostGuard::new(
            HostPolicy::Loopback,
            &["https://app.example.com".to_string()],
        );
        let served = Some("127.0.0.1:7377");
        for origin in [
            // The desktop webview on macOS/Linux, Windows, and in dev.
            "tauri://localhost",
            "http://tauri.localhost",
            "https://tauri.localhost",
            "http://localhost:5180",
            "http://127.0.0.1:5180",
            "http://[::1]:3000",
            // The listener's own origin.
            "http://127.0.0.1:7377",
            // The configured CORS allow-list, however it is cased.
            "https://app.example.com",
            "HTTPS://APP.EXAMPLE.COM/",
        ] {
            assert!(guard.allows_origin(origin, served), "{origin}");
        }
        for origin in [
            "https://evil.example",
            "http://evil.example:7377",
            "https://app.example.com.evil.example",
            "http://app.example.com",
            "https://localhost.evil.example",
            "https://evil.example/?localhost",
            "https://evil.example/localhost",
            "http://user@localhost",
            "http://192.168.1.66",
            "chrome-extension://abcdefghijklmnop",
            "null",
            "",
            "localhost",
        ] {
            assert!(!guard.allows_origin(origin, served), "{origin}");
        }
    }

    #[test]
    fn origin_guard_treats_the_addressed_host_as_its_own_origin() {
        // A native client's WebSocket sends the endpoint it dialled as Origin.
        let guard = HostGuard::new(HostPolicy::Network, &[]);
        assert!(guard.allows_origin("http://192.168.1.20:49152", Some("192.168.1.20:49152")));
        assert!(guard.allows_origin(
            "https://desk.tailnet-1234.ts.net",
            Some("desk.tailnet-1234.ts.net")
        ));
        assert!(guard.allows_origin("http://DESK.local:7378", Some("desk.local.:7378")));
        // Another machine on the network is not this listener.
        assert!(!guard.allows_origin("http://192.168.1.66:8000", Some("192.168.1.20:49152")));
        assert!(!guard.allows_origin(
            "https://other.tailnet-1234.ts.net",
            Some("desk.tailnet-1234.ts.net")
        ));
        assert!(!guard.allows_origin("https://evil.example", None));
    }

    #[test]
    fn machine_names_include_short_names() {
        assert_eq!(
            normalized_names(["Desk.Example.Lan.\n".to_string(), "desk".to_string()]),
            vec!["desk.example.lan".to_string(), "desk".to_string()]
        );
        assert!(normalized_names(["10.0.0.2".to_string()]).is_empty());
    }

    #[test]
    fn policy_follows_the_bound_address() {
        assert_eq!(
            HostPolicy::for_bound_address("127.0.0.1:7377".parse().unwrap()),
            HostPolicy::Loopback
        );
        assert_eq!(
            HostPolicy::for_bound_address("[::1]:7377".parse().unwrap()),
            HostPolicy::Loopback
        );
        assert_eq!(
            HostPolicy::for_bound_address("0.0.0.0:7377".parse().unwrap()),
            HostPolicy::Network
        );
    }
}
