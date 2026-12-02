//! Core SSRF audit adapter for the shared HTTP client.

pub use aleph_ssrf_connect::fetch::{SafeFetchRequest, SafeFetchResponse, DEFAULT_MAX_BODY_BYTES};
use aleph_ssrf_connect::{SsrfError, SsrfPolicy};

pub async fn safe_fetch(
    url: &str,
    policy: &SsrfPolicy,
    request: SafeFetchRequest,
) -> Result<SafeFetchResponse, SsrfError> {
    aleph_ssrf_connect::fetch::safe_fetch_with_audit(
        url,
        policy,
        request,
        |url, reason| async move {
            crate::security::audit::emit_ssrf_blocked(&url, &reason).await;
        },
    )
    .await
}
