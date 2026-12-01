use std::net::SocketAddr;

use url::Url;

#[path = "../../../src/security/ssrf/dns.rs"]
pub(crate) mod dns;
#[path = "../../../src/security/ssrf/hostname.rs"]
mod hostname;
#[path = "../../../src/security/ssrf/ip.rs"]
mod ip;
#[path = "../../../src/security/ssrf/policy.rs"]
mod policy;
#[path = "../../../src/security/ssrf/validation.rs"]
mod validation;

pub use policy::SsrfPolicy;
pub use validation::SsrfError;

pub async fn validate_url_with_pinned(
    url: &str,
    policy: &SsrfPolicy,
) -> Result<(Url, Option<SocketAddr>), SsrfError> {
    let result = validation::validate_url_with_pinned_inner(url, policy).await;
    if let Err(SsrfError::BlockedAddress(_)) = &result {
        tracing::warn!("Browser provider denied an outbound URL under SSRF policy");
    }
    result
}
