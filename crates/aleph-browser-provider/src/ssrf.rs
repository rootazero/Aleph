use std::net::SocketAddr;

use url::Url;

#[cfg(test)]
pub(crate) use aleph_ssrf_connect::dns;
pub use aleph_ssrf_connect::{SsrfError, policy::SsrfPolicy};

pub async fn validate_url_with_pinned(
    url: &str,
    policy: &SsrfPolicy,
) -> Result<(Url, Option<SocketAddr>), SsrfError> {
    let result = aleph_ssrf_connect::validate_url_with_pinned(url, policy).await;
    if let Err(SsrfError::BlockedAddress(_)) = &result {
        tracing::warn!("Browser provider denied an outbound URL under SSRF policy");
    }
    result
}
