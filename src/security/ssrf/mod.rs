//! SSRF protection engine.
//!
//! Validates URLs before outbound HTTP requests to prevent Server-Side Request Forgery attacks.
//! Blocks private networks, loopback addresses, cloud metadata endpoints, legacy IP encodings,
//! and performs DNS rebinding defense by resolving and validating all returned IPs.
//!
//! # Architecture
//!
//! - `policy` — Configuration struct controlling SSRF behavior
//! - `ip` — IPv4/IPv6 classification against blocked ranges
//! - `hostname` — Hostname blocklist, allowlist, legacy IP literal detection
//! - `dns` — Async DNS resolution with address pinning
//! - `fetch` — Full `safe_fetch` with redirect chain validation

pub(crate) mod dns;
pub mod fetch;
pub(crate) mod hostname;
pub(crate) mod ip;
pub mod policy;

// Re-export public API for backward compatibility
pub use fetch::{safe_fetch, SafeFetchRequest, SafeFetchResponse};
pub use policy::SsrfPolicy;

use url::Url;

mod validation;
use self::validation::validate_url_with_pinned_inner;

pub use self::validation::SsrfError;
pub(crate) use self::validation::validate_scheme;

/// Validates a URL with DNS resolution and returns the pinned `SocketAddr`.
///
/// Performs full SSRF validation including DNS resolution to check IP addresses
/// against the policy. Returns `(Url, Option<SocketAddr>)` where the pinned
/// address MUST be used on the outbound HTTP client (via reqwest's
/// `.resolve(host, addr)`) to close the DNS rebinding TOCTOU window between
/// validation and fetch. Returns `None` for IP-literal URLs and when
/// `policy.enabled == false`.
///
/// Validates a URL and (when a hostname lookup was performed) returns the
/// `SocketAddr` that must be pinned on the outbound client to close the DNS
/// rebinding window between validation and `reqwest`'s own resolver. Returns
/// `(Url, None)` for IP-literal URLs and for `policy.enabled == false`;
/// hostname URLs return `(Url, Some(SocketAddr))` whose address has been
/// verified against the policy via `super::dns::resolve_and_validate`.
pub async fn validate_url_with_pinned(
    url_str: &str,
    policy: &SsrfPolicy,
) -> Result<(Url, Option<std::net::SocketAddr>), SsrfError> {
    let result = validate_url_with_pinned_inner(url_str, policy).await;
    // Audit chokepoint (audit I-3): every BlockedAddress this public entry
    // can return is funnelled through here, so the trail sees the refusal
    // regardless of which caller asked. See the sibling chokepoint on
    // `safe_fetch`'s `validate_url_full`.
    if let Err(SsrfError::BlockedAddress(reason)) = &result {
        crate::security::audit::emit_ssrf_blocked(url_str, reason).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_policy() -> SsrfPolicy {
        SsrfPolicy::default()
    }

    #[tokio::test]
    async fn async_allows_public_url() {
        let policy = default_policy();
        let result = validate_url_with_pinned("http://8.8.8.8/", &policy).await;
        assert!(result.is_ok(), "public IP should be allowed");
    }

    #[tokio::test]
    async fn async_blocks_localhost() {
        let policy = default_policy();
        let result = validate_url_with_pinned("http://localhost/admin", &policy).await;
        assert!(matches!(result, Err(SsrfError::BlockedAddress(_))));
    }

    #[tokio::test]
    async fn async_blocks_loopback_ip() {
        let policy = default_policy();
        let result = validate_url_with_pinned("http://127.0.0.1/admin", &policy).await;
        assert!(matches!(result, Err(SsrfError::BlockedAddress(_))));
    }

    #[tokio::test]
    async fn validate_url_with_pinned_returns_none_for_ip_literal() {
        let policy = default_policy();
        let mut map = std::collections::HashMap::new();
        map.insert(
            "api.example.com".to_string(),
            vec!["8.8.8.8".parse::<std::net::IpAddr>().unwrap()],
        );
        let _scope = crate::security::ssrf::dns::test_hook::ResolverScope::install(map);
        let (url, pinned) = validate_url_with_pinned("https://8.8.8.8/path", &policy)
            .await
            .expect("public IP literal must validate");
        assert_eq!(url.host_str(), Some("8.8.8.8"));
        assert!(
            pinned.is_none(),
            "IP literal needs no DNS pin — got {pinned:?}"
        );
    }

    #[tokio::test]
    async fn validate_url_with_pinned_returns_pinned_addr_for_hostname() {
        let policy = default_policy();
        let mut map = std::collections::HashMap::new();
        map.insert(
            "api.example.com".to_string(),
            vec!["8.8.8.8".parse::<std::net::IpAddr>().unwrap()],
        );
        let _scope = crate::security::ssrf::dns::test_hook::ResolverScope::install(map);
        let (url, pinned) = validate_url_with_pinned("https://api.example.com/v1/data", &policy)
            .await
            .expect("public hostname must validate");
        assert_eq!(url.host_str(), Some("api.example.com"));
        let addr = pinned.expect("hostname must produce a pinned SocketAddr");
        assert_eq!(addr.ip(), "8.8.8.8".parse::<std::net::IpAddr>().unwrap());
        assert_eq!(addr.port(), 443, "https default port must be used");
    }

    #[tokio::test]
    async fn validate_url_with_pinned_rejects_hostname_resolving_to_blocked_ip() {
        let policy = default_policy();
        let mut map = std::collections::HashMap::new();
        map.insert(
            "evil.example".to_string(),
            vec!["127.0.0.1".parse::<std::net::IpAddr>().unwrap()],
        );
        let _scope = crate::security::ssrf::dns::test_hook::ResolverScope::install(map);
        let result = validate_url_with_pinned("http://evil.example/admin", &policy).await;
        assert!(
            matches!(result, Err(SsrfError::BlockedAddress(_))),
            "hostname → loopback must fail-closed — got {result:?}"
        );
    }

    #[tokio::test]
    async fn validate_url_with_pinned_returns_none_when_policy_disabled() {
        let policy = SsrfPolicy::disabled();
        let mut map = std::collections::HashMap::new();
        map.insert(
            "anything.example".to_string(),
            vec!["127.0.0.1".parse::<std::net::IpAddr>().unwrap()],
        );
        let _scope = crate::security::ssrf::dns::test_hook::ResolverScope::install(map);
        let (url, pinned) = validate_url_with_pinned("http://anything.example/", &policy)
            .await
            .expect("disabled policy bypasses validation");
        assert_eq!(url.host_str(), Some("anything.example"));
        assert!(
            pinned.is_none(),
            "disabled policy yields no pin — caller uses normal client"
        );
    }

    #[tokio::test]
    async fn validate_url_with_pinned_blocks_benchmark_range() {
        let policy = default_policy();
        let mut map = std::collections::HashMap::new();
        map.insert(
            "bench.example".to_string(),
            vec!["198.18.0.5".parse::<std::net::IpAddr>().unwrap()],
        );
        let _scope = crate::security::ssrf::dns::test_hook::ResolverScope::install(map);
        let result = validate_url_with_pinned("http://bench.example/x", &policy).await;
        assert!(
            matches!(result, Err(SsrfError::BlockedAddress(_))),
            "198.18.0.0/15 resolution must remain blocked — got {result:?}"
        );
    }
}
