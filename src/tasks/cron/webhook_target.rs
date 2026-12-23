//! Webhook delivery target for cron job results.
//!
//! Sends job results to external HTTP endpoints with SSRF protection.

use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::Method;

use crate::security::ssrf::{safe_fetch, SafeFetchRequest, SsrfPolicy};
use crate::tasks::shared::delivery::{
    DeliveryError, DeliveryOutcome, DeliveryPayload, DeliveryTarget, DeliveryTargetConfig,
};

pub struct WebhookTarget {
    /// The user-configured SSRF policy (`[ssrf]`) — the same one the `WebFetch`
    /// tool uses — so webhook delivery honors `allowed_hosts` / `enabled` /
    /// `allow_private_network` instead of silently enforcing hardcoded defaults.
    policy: SsrfPolicy,
}

impl Default for WebhookTarget {
    fn default() -> Self {
        Self::new(SsrfPolicy::default())
    }
}

impl WebhookTarget {
    #[must_use]
    pub const fn new(policy: SsrfPolicy) -> Self {
        Self { policy }
    }
}

#[async_trait]
impl DeliveryTarget for WebhookTarget {
    fn kind(&self) -> &str {
        "webhook"
    }

    async fn deliver(
        &self,
        payload: &DeliveryPayload,
        config: &DeliveryTargetConfig,
    ) -> Result<DeliveryOutcome, DeliveryError> {
        let (url, method, headers) = match config {
            DeliveryTargetConfig::Webhook {
                url,
                method,
                headers,
            } => (url, method, headers),
            _ => {
                return Err(DeliveryError::InvalidConfig(
                    "Expected Webhook config".into(),
                ))
            }
        };

        let body_bytes = webhook_body(payload)?;

        // Build headers
        let mut header_map = HeaderMap::new();
        header_map.insert("content-type", HeaderValue::from_static("application/json"));
        if let Some(hdrs) = headers {
            for (key, value) in hdrs {
                if let (Ok(name), Ok(val)) = (
                    key.parse::<reqwest::header::HeaderName>(),
                    HeaderValue::from_str(value),
                ) {
                    header_map.insert(name, val);
                }
            }
        }

        // Determine HTTP method
        let http_method = match method.as_deref().unwrap_or("POST") {
            "GET" => Method::GET,
            "PUT" => Method::PUT,
            "PATCH" => Method::PATCH,
            "DELETE" => Method::DELETE,
            "HEAD" => Method::HEAD,
            "OPTIONS" => Method::OPTIONS,
            _ => Method::POST,
        };

        let fetch_request = SafeFetchRequest::post(body_bytes, Duration::from_secs(30))
            .with_method(http_method)
            .with_headers(header_map);

        match safe_fetch(url, &self.policy, fetch_request).await {
            Ok(resp) if resp.status.is_success() => Ok(DeliveryOutcome {
                target_kind: "webhook".to_string(),
                success: true,
                message: Some(format!("HTTP {}", resp.status)),
            }),
            Ok(resp) => Err(DeliveryError::Failed(format!(
                "HTTP {} from {}",
                resp.status, url
            ))),
            Err(e) => Err(DeliveryError::Failed(format!("Request failed: {e}"))),
        }
    }
}

fn webhook_body(payload: &DeliveryPayload) -> Result<Vec<u8>, DeliveryError> {
    serde_json::to_vec(payload).map_err(|e| DeliveryError::Failed(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::shared::alert::failure_alert_payload;

    #[test]
    fn i18n_cron_webhook_omits_missing_locale() {
        let mut payload = failure_alert_payload("cron", "daily", "job", "timeout", None);
        let body = |payload: &DeliveryPayload| {
            serde_json::from_slice::<serde_json::Value>(&webhook_body(payload).unwrap()).unwrap()
        };
        let mut expected = body(&payload);
        assert!(expected.get("locale").is_none());
        assert_eq!(expected.as_object().unwrap().len(), 6);
        expected["locale"] = "zh-Hans".into();
        payload.locale = Some("zh-Hans".into());
        assert_eq!(body(&payload), expected);
    }
}
