use std::net::IpAddr;
use url::Url;

use super::{dns, SsrfPolicy};
use super::hostname::{
    has_url_credentials, is_allowlisted, is_blocked_hostname, is_blocklisted, is_legacy_ip_literal,
};
use super::ip::is_ip_blocked_by_policy;

/// Errors returned by SSRF validation.
#[derive(Debug, thiserror::Error)]
pub enum SsrfError {
    #[error("invalid URL: {0}")]
    InvalidUrl(String),

    #[error("blocked address: {0}")]
    BlockedAddress(String),

    #[error("DNS resolution failed for {host}: {reason}")]
    DnsResolutionFailed { host: String, reason: String },

    #[error("URL has no host")]
    NoHost,

    #[error("too many redirects (limit: {0})")]
    TooManyRedirects(u8),

    #[error("fetch failed: {0}")]
    FetchFailed(String),
}

/// Validates the URL scheme (only http and https are allowed).
pub(crate) fn validate_scheme(url: &Url) -> Result<(), SsrfError> {
    match url.scheme() {
        "http" | "https" => Ok(()),
        other => Err(SsrfError::InvalidUrl(format!(
            "unsupported scheme: {other}"
        ))),
    }
}

pub(super) async fn validate_url_with_pinned_inner(
    url_str: &str,
    policy: &SsrfPolicy,
) -> Result<(Url, Option<std::net::SocketAddr>), SsrfError> {
    use std::net::SocketAddr;

    let url = Url::parse(url_str).map_err(|e| SsrfError::InvalidUrl(e.to_string()))?;

    validate_scheme(&url)?;

    if !policy.enabled {
        return Ok((url, None));
    }

    let host = url.host_str().ok_or(SsrfError::NoHost)?;

    if is_legacy_ip_literal(host) {
        return Err(SsrfError::BlockedAddress(format!(
            "legacy IP literal: {host}"
        )));
    }

    if has_url_credentials(url_str) {
        return Err(SsrfError::InvalidUrl(
            "URL contains embedded credentials".to_string(),
        ));
    }

    let allowlisted = is_allowlisted(host, &policy.allowed_hosts);

    if !allowlisted {
        if is_blocked_hostname(host) {
            return Err(SsrfError::BlockedAddress(host.to_string()));
        }
        if is_blocklisted(host, &policy.blocked_hosts) {
            return Err(SsrfError::BlockedAddress(format!(
                "host in blocklist: {host}"
            )));
        }
    }

    let host_ip = match url.host() {
        Some(url::Host::Ipv4(v4)) => Some(IpAddr::V4(v4)),
        Some(url::Host::Ipv6(v6)) => Some(IpAddr::V6(v6)),
        _ => None,
    };
    if let Some(ip) = host_ip {
        if is_ip_blocked_by_policy(ip, policy) {
            return Err(SsrfError::BlockedAddress(ip.to_string()));
        }
        return Ok((url, None));
    }

    // DNS resolution — validate all returned IPs via dns module.
    // For allowlisted hosts, classify the resolved IP with the relaxed
    // `for_allowlisted_host()` policy so DNS rebinding cannot reach
    // 127.0.0.1 / 169.254.169.254 even when the name is on the allowlist.
    // This matches `safe_fetch::validate_url_full` semantics.
    let port = url
        .port_or_known_default()
        .expect("validate_scheme already restricted to http/https with known defaults");
    let dns_policy = if allowlisted {
        &SsrfPolicy::for_allowlisted_host()
    } else {
        policy
    };
    let pinned: SocketAddr = dns::resolve_and_validate(host, port, dns_policy).await?;

    Ok((url, Some(pinned)))
}
