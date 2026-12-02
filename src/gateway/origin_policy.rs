//! Cross-origin policy for the gateway's browser-facing surface.
//!
//! Browsers attach an `Origin` header to every WebSocket upgrade and every
//! cross-origin `fetch`/XHR, and a web page **cannot forge** this header. A
//! malicious site the user happens to visit can nonetheless *reach*
//! `ws://127.0.0.1:18790/ws` (loopback is not firewalled from the browser),
//! so without an origin check it could open a control channel to the local
//! daemon — the cross-origin-WebSocket confused-deputy. The classic
//! DNS-rebinding variant (a domain rebound to the gateway's own address so
//! `Origin == Host`) is defended by the Host gate on the same-origin branch:
//! same-origin is only auto-allowed when the `Host` is an IP literal or
//! loopback, never a domain name. Under LAN-trust this origin gate is the *only*
//! validation on the browser
//! surface (there is no authentication step), which is exactly why it must
//! stay: it is the guardrail against the public internet, not against LAN
//! neighbours. This type centralises the allow/deny decision so the WS upgrade
//! handler and the static-asset CORS layer share one implementation.
//!
//! Decision (`is_allowed`):
//!   * **No `Origin` header** → allow. Native clients (CLI, bots, bridges,
//!     `tokio-tungstenite`) send none; only browsers do. Absence therefore
//!     means a same-host non-browser caller (shell webview, curl, CLI).
//!   * **Exact allow-list match** → allow. Operator-configured extra origins
//!     (`[gateway] allowed_origins`) for split panel/API deployments.
//!   * **Same-origin with an IP-literal / loopback `Host`** (the `Origin`
//!     authority equals the request `Host`, *and* that `Host` is an IP literal
//!     or loopback) → allow. Keeps LAN deployments reached by IP
//!     (`http://10.10.10.6:18790`) working without configuration; an IP literal
//!     cannot be DNS-rebound. Same-origin with a *domain* `Host` is **not**
//!     auto-allowed — such a deployment must add its origin to `allowed_origins`
//!     (this is what closes the DNS-rebinding hole).
//!   * **Loopback origin** (`127.0.0.0/8`, `::1`, `localhost`, `*.localhost`)
//!     → allow **only when it is that same-origin case**. A loopback origin
//!     on a different authority (a dev server on `localhost:3000`, a notebook
//!     server) is a different origin: it is refused unless the operator
//!     allow-lists it. Loopback alone cannot vouch for the page, because the
//!     loopback *operator grant* on the WebSocket handshake is granted to any
//!     peer on the loopback interface — a locally served page would otherwise
//!     inherit it.
//!   * Anything else → deny.

use axum::http::{header, HeaderMap, Uri};

pub(crate) fn one_header(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

/// Resolve the request authority from HTTP/1 Host or HTTP/2 :authority.
/// Both representations, when present, must agree.
pub(crate) fn request_authority<'a>(headers: &'a HeaderMap, uri: &'a Uri) -> Option<&'a str> {
    let host = one_header(headers, header::HOST);
    if headers.contains_key(header::HOST) && host.is_none() {
        return None;
    }
    let authority = uri.authority().map(|authority| authority.as_str());
    if let (Some(host), Some(authority)) = (host, authority) {
        if !host.eq_ignore_ascii_case(authority) {
            return None;
        }
    }
    let authority = authority.or(host)?;
    if authority.contains(['@', '/', '\\', '?', '#']) {
        return None;
    }
    Some(authority)
}

/// Browser-origin allow/deny policy. Cheap to clone (one `Vec<String>`), and
/// `Send + Sync` so it can live inside a CORS predicate closure or
/// `GatewaySharedState`.
#[derive(Debug, Clone, Default)]
pub struct OriginPolicy {
    /// Operator-configured extra origins, compared verbatim (case-insensitive)
    /// against the raw `Origin` header. An empty list uses the same-origin rules.
    allowed: Vec<String>,
    /// Escape hatch: when true, every Origin passes unconditionally.
    /// Opt-in only via [`OriginPolicy::allow_any`]; all other constructors
    /// leave it false.
    allow_any: bool,
}

impl OriginPolicy {
    /// Build from the configured extra-origin allow-list.
    #[must_use]
    pub const fn new(allowed: Vec<String>) -> Self {
        Self {
            allowed,
            allow_any: false,
        }
    }

    /// Policy with no extra origins.
    #[must_use]
    pub const fn loopback_only() -> Self {
        Self {
            allowed: Vec::new(),
            allow_any: false,
        }
    }

    /// Escape hatch: trust every Origin. For users who front the gateway
    /// with their own reverse proxy / auth layer.
    #[must_use]
    pub const fn allow_any() -> Self {
        Self {
            allowed: Vec::new(),
            allow_any: true,
        }
    }

    /// Decide whether a request carrying `origin` (the raw `Origin` header) and
    /// `host` (the raw `Host` header) may proceed.
    ///
    /// `host` is `None` when the request carries no `Host` header. Same-origin
    /// cannot be established then, so a nonempty origin needs an allow-list match.
    #[must_use]
    pub fn is_allowed(&self, origin: Option<&str>, host: Option<&str>) -> bool {
        if self.allow_any {
            return true;
        }
        let Some(origin) = origin else {
            // Non-browser client: no Origin header. Browsers always send one.
            return true;
        };
        let origin = origin.trim();
        if origin.is_empty() {
            // Some agents send a literal empty Origin; treat as non-browser.
            return true;
        }

        // Operator allow-list: exact, case-insensitive match on the full origin.
        if self
            .allowed
            .iter()
            .any(|a| a.trim().eq_ignore_ascii_case(origin))
        {
            return true;
        }

        // Parse to inspect scheme/host robustly. A bare prefix match would
        // accept hostile origins like `http://127.0.0.1.evil.com`.
        let Ok(uri) = origin.parse::<Uri>() else {
            return false;
        };

        match uri.scheme_str() {
            Some("http") | Some("https") => {}
            _ => return false,
        }

        // Same-origin: the Origin's authority (host[:port]) equals the request
        // Host header. This blocks the cross-origin confused-deputy — a page at
        // evil.com carries `Origin: …evil.com`, which never matches the
        // gateway's own Host.
        //
        // Classic DNS-rebinding (evil.com rebound to the gateway's address so
        // Origin == Host == evil.com) is now defended: we only auto-allow
        // same-origin when the request `Host` is an IP literal or loopback. A
        // rebinding attack must use a *domain* name (the A record is what gets
        // rebound), so a domain Host falls through to deny. Legitimate access is
        // always loopback, an IP literal (LAN `host = "0.0.0.0"` deployments
        // reach the gateway by IP, which cannot be rebound), or an
        // operator-configured domain that is matched earlier by `allowed_origins`.
        //
        // A loopback *origin* gets no blanket allowance: the loopback interface
        // grants the WebSocket handshake an implicit operator credential, so a
        // page served from the machine (a dev server on `localhost:3000`, a
        // notebook) must not be able to claim it. Same-origin is the only
        // automatic way in; other origins go through `allowed_origins`.
        if let Some(host) = host {
            let host = host.trim();
            if let Some(authority) = uri.authority() {
                if authority.as_str().eq_ignore_ascii_case(host) && host_is_ip_or_loopback(host) {
                    return true;
                }
            }
        }

        false
    }
}

/// Whether the request `Host` header (a `host[:port]` authority) names an IP
/// literal or a loopback host — the only Hosts for which same-origin is
/// auto-allowed. Domain names are excluded because they are what a DNS-rebinding
/// attack rebinds; domain deployments must instead allow-list their origin.
fn host_is_ip_or_loopback(host_header: &str) -> bool {
    // Parse as an authority to strip the port and unbracket IPv6 robustly
    // (`[::1]:18790` → host `::1`, `1.2.3.4:18790` → host `1.2.3.4`).
    let Ok(authority) = host_header.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    let host = authority.host();
    if is_loopback_host(host) {
        return true;
    }
    // `Authority::host()` keeps IPv6 brackets (`[2001:db8::1]`); strip them
    // before parsing as an IP literal.
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    bare.parse::<std::net::IpAddr>().is_ok()
}

/// Whether `host` (a bare host, possibly bracketed IPv6) resolves to loopback.
/// `*.localhost` is reserved (RFC 6761) and always loopback, so it is accepted
/// without a DNS lookup.
fn is_loopback_host(host: &str) -> bool {
    let h = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let lower = h.to_ascii_lowercase();
    if lower.ends_with(".localhost") {
        return true;
    }
    h.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_origin_is_allowed() {
        let p = OriginPolicy::loopback_only();
        assert!(p.is_allowed(None, Some("aleph.example.com")));
        assert!(p.is_allowed(Some("  "), None));
    }

    #[test]
    fn loopback_origins_allowed_when_same_origin() {
        let p = OriginPolicy::loopback_only();
        // The gateway's own panel: the origin authority is the request's own
        // authority, and the Host is a loopback / IP literal.
        assert!(p.is_allowed(Some("http://127.0.0.1:18790"), Some("127.0.0.1:18790")));
        assert!(p.is_allowed(Some("http://localhost:18790"), Some("localhost:18790")));
        assert!(p.is_allowed(Some("http://[::1]:18790"), Some("[::1]:18790")));
        assert!(p.is_allowed(
            Some("http://panel.localhost:18790"),
            Some("panel.localhost:18790")
        ));
    }

    #[test]
    fn a_loopback_origin_on_another_port_is_refused() {
        let p = OriginPolicy::loopback_only();
        // A dev server / notebook on the same machine is a *different* origin
        // and must not inherit the loopback operator grant of the handshake.
        assert!(!p.is_allowed(Some("http://localhost:3000"), Some("127.0.0.1:18790")));
        assert!(!p.is_allowed(Some("http://127.0.0.1:3000"), Some("127.0.0.1:18790")));
        assert!(!p.is_allowed(Some("http://localhost:3000"), None));
        // …unless the operator allow-lists it.
        let configured = OriginPolicy::new(vec!["http://localhost:3000".to_string()]);
        assert!(configured.is_allowed(Some("http://localhost:3000"), Some("127.0.0.1:18790")));
    }

    #[test]
    fn retired_shell_origin_requires_an_explicit_allow_list_entry() {
        let p = OriginPolicy::loopback_only();
        assert!(!p.is_allowed(Some("tauri://localhost"), None));
        let configured = OriginPolicy::new(vec!["tauri://localhost".to_string()]);
        assert!(configured.is_allowed(Some("tauri://localhost"), None));
    }

    #[test]
    fn same_origin_domain_host_rejected_without_config() {
        let p = OriginPolicy::loopback_only();
        // Domain Host: same-origin is no longer auto-allowed (DNS-rebinding
        // hardening). A bare domain deployment must allow-list its own origin.
        assert!(!p.is_allowed(Some("https://aleph.example.com"), Some("aleph.example.com")));
        assert!(!p.is_allowed(
            Some("https://aleph.example.com:8443"),
            Some("aleph.example.com:8443")
        ));
        // Once the operator adds the origin to `allowed_origins`, it passes.
        let configured = OriginPolicy::new(vec!["https://aleph.example.com".to_string()]);
        assert!(configured.is_allowed(Some("https://aleph.example.com"), Some("aleph.example.com")));
    }

    #[test]
    fn dns_rebinding_same_origin_domain_host_rejected() {
        let p = OriginPolicy::loopback_only();
        // Classic DNS-rebinding: evil.com rebound to the gateway address, so the
        // page carries Origin == Host == evil.com:18790. The domain Host gate
        // rejects it because the Host is a name, not an IP literal / loopback.
        assert!(!p.is_allowed(Some("https://evil.com:18790"), Some("evil.com:18790")));
    }

    #[test]
    fn same_origin_lan_ip_host_allowed() {
        let p = OriginPolicy::loopback_only();
        // LAN browser served from the gateway's IP literal. The IP cannot be
        // DNS-rebound, so same-origin auto-allow is safe — this is the key
        // `host = "0.0.0.0"` LAN path.
        assert!(p.is_allowed(Some("http://10.10.10.6:18790"), Some("10.10.10.6:18790")));
    }

    #[test]
    fn same_origin_ipv6_host_allowed() {
        let p = OriginPolicy::loopback_only();
        // Same-origin over an IPv6 literal Host (bracketed, with port).
        assert!(p.is_allowed(
            Some("http://[2001:db8::1]:18790"),
            Some("[2001:db8::1]:18790")
        ));
    }

    #[test]
    fn cross_origin_browser_rejected() {
        let p = OriginPolicy::loopback_only();
        // Malicious page hitting the local daemon.
        assert!(!p.is_allowed(Some("https://evil.com"), Some("127.0.0.1:18790")));
        // DNS-rebinding lookalike must not pass the loopback test.
        assert!(!p.is_allowed(Some("http://127.0.0.1.evil.com"), None));
        // Origin host differs from request Host → not same-origin.
        assert!(!p.is_allowed(Some("https://evil.com"), Some("aleph.example.com")));
    }

    #[test]
    fn explicit_allowlist_match() {
        let p = OriginPolicy::new(vec!["https://panel.example.com".to_string()]);
        assert!(p.is_allowed(Some("https://panel.example.com"), Some("api.example.com")));
        assert!(p.is_allowed(Some("HTTPS://PANEL.EXAMPLE.COM"), None));
        assert!(!p.is_allowed(Some("https://other.example.com"), Some("api.example.com")));
    }

    #[test]
    fn malformed_origin_rejected() {
        let p = OriginPolicy::loopback_only();
        assert!(!p.is_allowed(Some("not a uri"), Some("127.0.0.1")));
        assert!(!p.is_allowed(Some("ftp://127.0.0.1"), None));
    }

    #[test]
    fn allow_any_origin_bypasses_all_checks() {
        let policy = OriginPolicy::allow_any();
        // A hostile public-web Origin with a mismatched Host passes when the
        // escape hatch is on (reverse-proxy deployments terminate trust
        // upstream of the gateway).
        assert!(policy.is_allowed(Some("https://evil.example.com"), Some("10.0.0.6:18790")));
        // Even malformed origins pass — the hatch short-circuits everything.
        assert!(policy.is_allowed(Some("not a uri"), None));
    }

    #[test]
    fn default_constructors_do_not_allow_any() {
        // Regression guard: the escape hatch must be opt-in only.
        assert!(!OriginPolicy::loopback_only()
            .is_allowed(Some("https://evil.example.com"), Some("10.0.0.6:18790")));
        assert!(!OriginPolicy::new(vec![])
            .is_allowed(Some("https://evil.example.com"), Some("10.0.0.6:18790")));
    }
}
