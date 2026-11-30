//! Generic Webhook Channel Implementation
//!
//! Provides a bidirectional HTTP webhook integration. Any system that can POST
//! JSON and receive POST JSON can integrate with Aleph through this channel.
//!
//! # Protocol
//!
//! - **Inbound**: Implements `WebhookHandler` trait from `webhook_receiver.rs`.
//!   Receives HTTP POST with `X-Webhook-Signature` HMAC-SHA256 header.
//! - **Outbound**: POSTs JSON to a configured `callback_url` with the same
//!   `X-Webhook-Signature` header.
//!
//! The outbound payload has no `attachments` or `inline_keyboard` field, so an
//! outbound request carrying either is rejected instead of silently losing it.
//!
//! # Usage
//!
//! `Config.channels` is a MAP keyed by instance id, so the table header carries
//! the id and the keys are flat. The `[[channels]]` array-of-tables form this
//! example used until 2026-08-11 does not parse at all — the server refuses to
//! boot with `invalid type: sequence, expected a map`.
//!
//! ```toml
//! [channels.webhook]
//! type = "webhook"
//! enabled = true
//! secret = "my-hmac-secret"
//! callback_url = "https://my-service.com/aleph/callback"
//! path = "/webhook/generic" # must live under /webhook/, the shared route prefix
//! allowed_senders = []
//! ```
//!
//! ⚠️ Name the instance `webhook` (i.e. after its type) unless you know why not.
//! [`WebhookChannelFactory::create`] hardcodes the runtime channel id to
//! `"webhook"` and never sees the configured instance id, while `subsystems.rs`
//! registers the per-channel policy block (`busy_input_mode`,
//! `permission_level`, `tool_permissions`, `default_workspace`, slash access)
//! under the *instance* id. Under any other name the two never meet and the
//! whole policy block silently does nothing. This is not webhook-specific:
//! `register_plain_channel!` discards the `ChannelConfig` it is handed, so every
//! channel registered through it behaves the same way.

pub mod config;
#[cfg(test)]
#[path = "../../../../crates/aleph-webhook-provider/src/message_ops.rs"]
mod message_ops;
#[cfg(not(test))]
mod process;

pub use config::WebhookChannelConfig;
#[cfg(not(test))]
pub use isolated::WebhookChannel;
#[cfg(test)]
use message_ops::WebhookMessageOps;
#[cfg(not(test))]
mod isolated;

#[cfg(test)]
use crate::gateway::channel::ChannelId;
use crate::gateway::channel::{
    Channel, ChannelCapabilities, ChannelError, ChannelFactory, ChannelResult,
};
#[cfg(test)]
use crate::gateway::channel::{
    ChannelInfo, ChannelState, ChannelStatus, InboundMessage, OutboundMessage, SendOperation,
};
#[cfg(test)]
use crate::gateway::webhook_receiver::{WebhookHandler, WebhookReceiver};
#[cfg(test)]
use crate::sync_primitives::Arc;
use async_trait::async_trait;
#[cfg(test)]
use axum::body::Bytes;
use axum::http::HeaderMap;

/// HTTP headers carrying a provider-supplied delivery/idempotency identifier,
/// in priority order. Mirrors the idempotency-key handling in openclaw
/// (`hooks.ts`) and hermes-agent (`_IdempotencyCache`).
const DELIVERY_ID_HEADERS: [&str; 3] = ["idempotency-key", "x-request-id", "x-github-delivery"];

/// Extract a delivery/idempotency hint from request headers, if any.
fn delivery_hint(headers: &HeaderMap) -> Option<String> {
    DELIVERY_ID_HEADERS.iter().find_map(|name| {
        headers
            .get(*name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

/// Generic webhook channel implementation.
///
/// Uses HTTP POST for both inbound (via `WebhookHandler` trait) and outbound
/// (via `reqwest` POST to `callback_url`) message delivery.
#[cfg(test)]
pub struct WebhookChannel {
    /// Channel information
    info: ChannelInfo,
    /// Configuration
    config: WebhookChannelConfig,
    /// Shared mutable state (status + inbound channel)
    channel_state: ChannelState,
    /// HTTP client for outbound requests
    client: Option<reqwest::Client>,
    injected_client: bool,
    #[cfg(test)]
    probe: Option<crate::gateway::channel_registry::test_support::ResourceProbe>,
    /// The webhook handler (created on start, shared with `WebhookReceiver`)
    handler: Option<Arc<GenericWebhookHandler>>,
}

#[cfg(test)]
impl WebhookChannel {
    /// Create a new generic webhook channel
    pub fn new(id: impl Into<String>, config: WebhookChannelConfig) -> Self {
        Self::construct(
            id.into(),
            config,
            #[cfg(test)]
            None,
        )
    }

    #[cfg(test)]
    pub(crate) fn observed(
        id: &str,
        config: WebhookChannelConfig,
        probe: crate::gateway::channel_registry::test_support::ResourceProbe,
    ) -> Self {
        Self::construct(id.into(), config, Some(probe))
    }

    fn construct(
        id: String,
        config: WebhookChannelConfig,
        #[cfg(test)] probe: Option<crate::gateway::channel_registry::test_support::ResourceProbe>,
    ) -> Self {
        let info = ChannelInfo {
            id: ChannelId::new(id),
            name: "Webhook".to_string(),
            channel_type: "webhook".to_string(),
            status: ChannelStatus::Disconnected,
            capabilities: webhook_capabilities(),
        };

        Self {
            info,
            config,
            channel_state: ChannelState::new(100),
            client: None,
            injected_client: false,
            #[cfg(test)]
            probe,
            handler: None,
        }
    }

    pub fn with_client(
        id: impl Into<String>,
        config: WebhookChannelConfig,
        client: reqwest::Client,
    ) -> Self {
        let mut channel = Self::new(id, config);
        channel.client = Some(client);
        channel.injected_client = true;
        channel
    }

    fn take_client(&mut self) -> bool {
        if self.injected_client {
            return false;
        }
        self.client.take().is_some()
    }

    /// Update internal status
    async fn set_status(&self, status: ChannelStatus) {
        self.channel_state.set_status(status).await;
    }
}

#[cfg(test)]
impl Drop for WebhookChannel {
    fn drop(&mut self) {
        if self.take_client() {
            if let Some(probe) = &self.probe {
                probe.record("client_drop");
            }
        }
    }
}

#[cfg(test)]
#[async_trait]
impl Channel for WebhookChannel {
    fn info(&self) -> &ChannelInfo {
        &self.info
    }

    fn state(&self) -> &ChannelState {
        &self.channel_state
    }

    async fn start(&mut self) -> ChannelResult<()> {
        // Validate configuration
        self.config.validate().map_err(ChannelError::ConfigError)?;

        if self.client.is_none() {
            #[cfg(test)]
            if let Some(probe) = &self.probe {
                probe.record("client_build_attempt");
            }
            self.client = Some(
                reqwest::Client::builder()
                    .build()
                    .map_err(|error| ChannelError::ConfigError(error.to_string()))?,
            );
            #[cfg(test)]
            if let Some(probe) = &self.probe {
                probe.record("client_built");
            }
        }
        self.set_status(ChannelStatus::Connecting).await;
        tracing::info!(
            "Starting Webhook channel (path={}, callback_url={})...",
            self.config.path,
            self.config.callback_url
        );

        // Create the webhook handler
        let handler = Arc::new(GenericWebhookHandler {
            secret: self.config.secret.clone(),
            channel_id: self.info.id.clone(),
            path: self.config.path.clone(),
            allowed_senders: self.config.allowed_senders.clone(),
        });
        self.handler = Some(handler);

        // Webhook channel is ready — inbound messages arrive via WebhookReceiver
        // when the handler is registered. No background poll loop needed.
        self.set_status(ChannelStatus::Connected).await;
        tracing::info!("Webhook channel started (inbound via WebhookReceiver)");
        Ok(())
    }

    async fn stop(&mut self) -> ChannelResult<()> {
        tracing::info!("Stopping Webhook channel...");
        self.handler = None;
        let existed = self.take_client();
        #[cfg(test)]
        if existed {
            if let Some(probe) = &self.probe {
                probe.record("client_drop");
            }
        }
        #[cfg(not(test))]
        let _ = existed;
        self.set_status(ChannelStatus::Disconnected).await;
        Ok(())
    }

    fn webhook_handler(&self) -> Option<Arc<dyn WebhookHandler>> {
        self.handler.clone().map(|h| h as Arc<dyn WebhookHandler>)
    }

    fn send(&self, message: OutboundMessage) -> SendOperation {
        let client = self.client.clone();
        #[cfg(test)]
        let probe = self.probe.clone();
        let callback_url = self.config.callback_url.clone();
        let secret = self.config.secret.clone();
        Box::pin(async move {
            // Fail closed: the outbound payload has no field for these, so
            // rejecting is the only way to keep the request honest.
            if !message.attachments.is_empty() {
                return Err(ChannelError::UnsupportedFeature(
                    "Webhook does not support attachments".to_string(),
                ));
            }
            if message.inline_keyboard.is_some() {
                return Err(ChannelError::UnsupportedFeature(
                    "Webhook does not support buttons".to_string(),
                ));
            }

            let client = client.ok_or_else(|| {
                ChannelError::NotConnected("Webhook channel has not been activated".into())
            })?;
            #[cfg(test)]
            if let Some(probe) = &probe {
                probe.record("request_attempt");
            }
            let result =
                WebhookMessageOps::send_outbound(&client, &callback_url, &secret, &message).await;
            #[cfg(test)]
            if let Some(probe) = &probe {
                probe.record("request_ended");
            }
            result
        })
    }
}

/// `WebhookHandler` implementation for the generic webhook channel.
///
/// This struct is registered with the shared `WebhookReceiver` HTTP server
/// to handle incoming POST requests on the configured path.
#[cfg(test)]
pub struct GenericWebhookHandler {
    /// HMAC-SHA256 secret for signature verification
    secret: String,
    /// Channel ID to tag inbound messages with
    channel_id: ChannelId,
    /// URL path this handler listens on
    path: String,
    /// Allowed sender IDs (empty = all allowed)
    allowed_senders: Vec<String>,
}

#[cfg(test)]
#[async_trait]
impl WebhookHandler for GenericWebhookHandler {
    fn verify(&self, headers: &HeaderMap, body: &[u8]) -> bool {
        let signature = headers
            .get("X-Webhook-Signature")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        WebhookReceiver::verify_signature(&self.secret, body, signature)
    }

    async fn handle(&self, headers: &HeaderMap, body: Bytes) -> ChannelResult<Vec<InboundMessage>> {
        let hint = delivery_hint(headers);
        let mut messages = WebhookMessageOps::parse_inbound_payload_with_hint(
            &body,
            &self.channel_id,
            hint.as_deref(),
        )?;

        // Filter by allowed senders if configured
        if !self.allowed_senders.is_empty() {
            messages.retain(|msg| {
                self.allowed_senders
                    .iter()
                    .any(|s| s == msg.sender_id.as_str())
            });
        }

        Ok(messages)
    }

    fn path(&self) -> &str {
        &self.path
    }
}

fn webhook_capabilities() -> ChannelCapabilities {
    ChannelCapabilities {
        attachments: false,
        images: false,
        audio: false,
        video: false,
        reactions: false,
        replies: false,
        editing: false,
        deletion: false,
        typing_indicator: false,
        read_receipts: false,
        rich_text: true,
        polls: false,
        group_icons: false,
        max_message_length: 1_048_576,
        max_attachment_size: 0,
        stream_protocol: Default::default(),
    }
}

/// Factory for creating generic webhook channels
pub struct WebhookChannelFactory;

#[async_trait]
impl ChannelFactory for WebhookChannelFactory {
    fn channel_type(&self) -> &str {
        "webhook"
    }

    async fn create(&self, config: serde_json::Value) -> ChannelResult<Box<dyn Channel>> {
        self.create_with_id("webhook", config).await
    }

    /// The webhook channel's runtime id IS the configured instance id —
    /// `subsystems.rs` registers per-instance policy (busy_input_mode,
    /// permission_level, tool_permissions, default_workspace, slash access)
    /// under the configured id, and hardcoding `"webhook"` silently dropped
    /// that policy for any instance named anything else (e.g.
    /// `webhook-prod`).
    async fn create_with_id(
        &self,
        id: &str,
        config: serde_json::Value,
    ) -> ChannelResult<Box<dyn Channel>> {
        let config: WebhookChannelConfig = serde_json::from_value(config)
            .map_err(|e| ChannelError::ConfigError(format!("Invalid Webhook config: {e}")))?;

        config.validate().map_err(ChannelError::ConfigError)?;

        Ok(Box::new(WebhookChannel::new(id, config)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::channel::ChannelId;

    // --- Capabilities ---

    #[test]
    fn test_channel_capabilities() {
        let caps = webhook_capabilities();
        assert!(!caps.attachments);
        assert!(!caps.images);
        assert!(!caps.audio);
        assert!(!caps.video);
        assert!(!caps.reactions);
        assert!(!caps.replies);
        assert!(!caps.editing);
        assert!(!caps.deletion);
        assert!(!caps.typing_indicator);
        assert!(!caps.read_receipts);
        assert!(caps.rich_text);
        assert_eq!(caps.max_message_length, 1_048_576);
        assert_eq!(caps.max_attachment_size, 0);
    }

    // --- Channel creation ---

    #[test]
    fn test_channel_creation() {
        let config = WebhookChannelConfig {
            secret: "test-secret".to_string(),
            callback_url: "https://example.com/cb".to_string(),
            ..Default::default()
        };
        let channel = WebhookChannel::new("webhook-test", config);
        assert_eq!(channel.info().id.as_str(), "webhook-test");
        assert_eq!(channel.info().channel_type, "webhook");
        assert_eq!(channel.info().name, "Webhook");
    }

    #[test]
    fn test_channel_initial_status() {
        let config = WebhookChannelConfig::default();
        let channel = WebhookChannel::new("webhook", config);
        assert_eq!(channel.status(), ChannelStatus::Disconnected);
    }

    #[test]
    fn test_inbound_subscribe() {
        let config = WebhookChannelConfig::default();
        let channel = WebhookChannel::new("webhook", config);

        let _rx1 = channel.inbound_subscribe();
        let _rx2 = channel.inbound_subscribe();
    }

    #[test]
    fn test_webhook_handler_not_available_before_start() {
        let config = WebhookChannelConfig::default();
        let channel = WebhookChannel::new("webhook", config);
        assert!(channel.webhook_handler().is_none());
    }

    // --- Factory ---

    #[tokio::test]
    async fn test_factory_create_valid() {
        let factory = WebhookChannelFactory;
        assert_eq!(factory.channel_type(), "webhook");

        let config = serde_json::json!({
            "secret": "my-secret",
            "callback_url": "https://example.com/cb"
        });

        let result = factory.create(config).await;
        assert!(result.is_ok());

        let channel = result.unwrap();
        assert_eq!(channel.info().channel_type, "webhook");
    }

    #[tokio::test]
    async fn test_factory_create_invalid_config() {
        let factory = WebhookChannelFactory;

        // Missing required fields
        let config = serde_json::json!({});
        let result = factory.create(config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_factory_create_empty_secret() {
        let factory = WebhookChannelFactory;

        let config = serde_json::json!({
            "secret": "",
            "callback_url": "https://example.com/cb"
        });
        let result = factory.create(config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_factory_create_with_all_options() {
        let factory = WebhookChannelFactory;

        let config = serde_json::json!({
            "secret": "my-secret",
            "callback_url": "https://example.com/cb",
            "path": "/webhook/custom",
            "allowed_senders": ["user-1", "user-2"]
        });

        let result = factory.create(config).await;
        assert!(result.is_ok());
    }

    // --- WebhookHandler trait ---

    #[test]
    fn test_webhook_handler_verify_valid() {
        let handler = GenericWebhookHandler {
            secret: "test-secret".to_string(),
            channel_id: ChannelId::new("webhook"),
            path: "/webhook/generic".to_string(),
            allowed_senders: Vec::new(),
        };

        let body = b"test body content";
        let sig = WebhookReceiver::compute_signature("test-secret", body);

        let mut headers = HeaderMap::new();
        headers.insert("X-Webhook-Signature", sig.parse().unwrap());

        assert!(handler.verify(&headers, body));
    }

    #[test]
    fn test_webhook_handler_verify_invalid() {
        let handler = GenericWebhookHandler {
            secret: "test-secret".to_string(),
            channel_id: ChannelId::new("webhook"),
            path: "/webhook/generic".to_string(),
            allowed_senders: Vec::new(),
        };

        let body = b"test body content";

        let mut headers = HeaderMap::new();
        headers.insert("X-Webhook-Signature", "sha256=invalid".parse().unwrap());

        assert!(!handler.verify(&headers, body));
    }

    #[test]
    fn test_webhook_handler_verify_missing_header() {
        let handler = GenericWebhookHandler {
            secret: "test-secret".to_string(),
            channel_id: ChannelId::new("webhook"),
            path: "/webhook/generic".to_string(),
            allowed_senders: Vec::new(),
        };

        let body = b"test body content";
        let headers = HeaderMap::new(); // No signature header

        assert!(!handler.verify(&headers, body));
    }

    #[test]
    fn test_webhook_handler_path() {
        let handler = GenericWebhookHandler {
            secret: "s".to_string(),
            channel_id: ChannelId::new("webhook"),
            path: "/webhook/custom".to_string(),
            allowed_senders: Vec::new(),
        };

        assert_eq!(handler.path(), "/webhook/custom");
    }

    #[tokio::test]
    async fn test_webhook_handler_handle_valid() {
        let handler = GenericWebhookHandler {
            secret: "s".to_string(),
            channel_id: ChannelId::new("webhook"),
            path: "/webhook/generic".to_string(),
            allowed_senders: Vec::new(),
        };

        let body = serde_json::to_vec(&serde_json::json!({
            "sender_id": "user-1",
            "sender_name": "Alice",
            "message": "Hello!"
        }))
        .unwrap();

        let headers = HeaderMap::new();
        let messages = handler.handle(&headers, Bytes::from(body)).await.unwrap();

        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text, "Hello!");
        assert_eq!(messages[0].sender_id.as_str(), "user-1");
        assert_eq!(messages[0].channel_id.as_str(), "webhook");
    }

    #[tokio::test]
    async fn test_webhook_handler_handle_filters_senders() {
        let handler = GenericWebhookHandler {
            secret: "s".to_string(),
            channel_id: ChannelId::new("webhook"),
            path: "/webhook/generic".to_string(),
            allowed_senders: vec!["allowed-user".to_string()],
        };

        let body = serde_json::to_vec(&serde_json::json!([
            {"sender_id": "allowed-user", "message": "Allowed"},
            {"sender_id": "blocked-user", "message": "Blocked"}
        ]))
        .unwrap();

        let headers = HeaderMap::new();
        let messages = handler.handle(&headers, Bytes::from(body)).await.unwrap();

        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].sender_id.as_str(), "allowed-user");
    }

    #[test]
    fn test_delivery_hint_priority_and_blank_skip() {
        let mut headers = HeaderMap::new();
        assert_eq!(delivery_hint(&headers), None);

        headers.insert("x-request-id", "req-1".parse().unwrap());
        assert_eq!(delivery_hint(&headers), Some("req-1".to_string()));

        // Idempotency-Key takes priority over X-Request-Id.
        headers.insert("idempotency-key", "idem-1".parse().unwrap());
        assert_eq!(delivery_hint(&headers), Some("idem-1".to_string()));

        // Blank header values are ignored.
        let mut blank = HeaderMap::new();
        blank.insert("idempotency-key", "   ".parse().unwrap());
        assert_eq!(delivery_hint(&blank), None);
    }

    #[tokio::test]
    async fn test_webhook_handler_dedups_retry_via_idempotency_header() {
        let handler = GenericWebhookHandler {
            secret: "s".to_string(),
            channel_id: ChannelId::new("webhook"),
            path: "/webhook/generic".to_string(),
            allowed_senders: Vec::new(),
        };

        let body = serde_json::to_vec(&serde_json::json!({
            "sender_id": "user-1",
            "message": "Hello!"
        }))
        .unwrap();

        let mut headers = HeaderMap::new();
        headers.insert("Idempotency-Key", "evt-7".parse().unwrap());

        // Simulate a provider retry: same header + body delivered twice.
        let first = handler
            .handle(&headers, Bytes::from(body.clone()))
            .await
            .unwrap();
        let second = handler.handle(&headers, Bytes::from(body)).await.unwrap();

        // Stable id → the downstream InboundDedupTracker can drop the retry.
        assert_eq!(first[0].id.as_str(), "evt-7#0");
        assert_eq!(first[0].id.as_str(), second[0].id.as_str());
    }

    #[tokio::test]
    async fn test_webhook_handler_handle_invalid_json() {
        let handler = GenericWebhookHandler {
            secret: "s".to_string(),
            channel_id: ChannelId::new("webhook"),
            path: "/webhook/generic".to_string(),
            allowed_senders: Vec::new(),
        };

        let headers = HeaderMap::new();
        let result = handler.handle(&headers, Bytes::from("not json")).await;

        assert!(result.is_err());
    }

    // --- Start/Stop lifecycle ---

    #[tokio::test]
    async fn test_start_creates_handler() {
        let config = WebhookChannelConfig {
            secret: "my-secret".to_string(),
            callback_url: "https://example.com/cb".to_string(),
            ..Default::default()
        };
        let mut channel = WebhookChannel::new("webhook", config);

        assert!(channel.webhook_handler().is_none());

        channel.start().await.unwrap();

        assert!(channel.webhook_handler().is_some());
        let handler = channel.webhook_handler().unwrap();
        assert_eq!(handler.path(), "/webhook/generic");
    }

    #[tokio::test]
    async fn test_start_with_invalid_config() {
        let config = WebhookChannelConfig::default(); // Empty secret
        let mut channel = WebhookChannel::new("webhook", config);

        let result = channel.start().await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_stop_clears_handler() {
        let config = WebhookChannelConfig {
            secret: "my-secret".to_string(),
            callback_url: "https://example.com/cb".to_string(),
            ..Default::default()
        };
        let mut channel = WebhookChannel::new("webhook", config);

        channel.start().await.unwrap();
        assert!(channel.webhook_handler().is_some());

        channel.stop().await.unwrap();
        assert!(channel.webhook_handler().is_none());
    }

    #[tokio::test]
    async fn webhook_handler_is_none_before_start_and_some_after() {
        let config = WebhookChannelConfig {
            secret: "test-secret".to_string(),
            callback_url: "http://127.0.0.1:9/sink".to_string(),
            path: "/webhook/generic".to_string(),
            allowed_senders: Vec::new(),
        };
        let mut channel = WebhookChannel::new("wh1", config);

        // Before start there is no handler to mount.
        assert!(
            crate::gateway::channel::Channel::webhook_handler(&channel).is_none(),
            "handler must not exist before start()"
        );

        channel.start().await.expect("start");

        let handler = crate::gateway::channel::Channel::webhook_handler(&channel)
            .expect("handler must exist after start()");
        assert_eq!(handler.path(), "/webhook/generic");
    }
}
