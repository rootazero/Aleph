//! Webhook Receiver — Shared HTTP Server for Channel Webhook Ingestion
//!
//! Provides a reusable HTTP server that social bot channels (`WhatsApp`, Generic Webhook, etc.)
//! can register webhook handlers on. Each handler gets its own URL path and performs
//! platform-specific signature verification and payload parsing.
//!
//! # Difference from `webhooks` Module
//!
//! The `webhooks` module handles external service webhooks (GitHub, Stripe, etc.) that
//! trigger agent actions. This module handles **channel-level** webhook ingestion —
//! converting incoming platform messages into `InboundMessage` for the channel system.
//!
//! # Architecture
//!
//! ```text
//! External Platform (WhatsApp, Generic, etc.)
//!        │ HTTP POST
//!        ▼
//! ┌──────────────────────┐
//! │   WebhookReceiver    │  ← Shared axum HTTP server
//! │  ┌────────────────┐  │
//! │  │ WhatsApp Handler│  │  ← /webhook/whatsapp
//! │  │ Generic Handler │  │  ← /webhook/generic
//! │  └────────────────┘  │
//! └──────────┬───────────┘
//!            │ InboundMessage
//!            ▼
//!      ChannelRegistry
//! ```
//!
//! # Security
//!
//! - HMAC-SHA256 signature verification with constant-time comparison
//! - Per-handler secret management
//! - Configurable signature header format (`sha256={hex}`)

use crate::sync_primitives::Arc;
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
    Router,
};
use hmac::{digest::KeyInit, Hmac, Mac};
use sha2::Sha256;
use std::collections::HashMap;
use tokio::sync::RwLock;
use tracing::{info, warn};

use super::channel::{ChannelId, ChannelResult, ChannelStatus, InboundMessageSender};

type HmacSha256 = Hmac<Sha256>;

pub use aleph_slot_api::webhook::{WebhookHandler, WEBHOOK_ROUTE_PREFIX};

/// One webhook handler mounted at its own path, paired with the inbound sink
/// of the channel that owns it.
///
/// The sink is the channel's own broadcast (`ChannelState::sender()`), not the
/// registry's — going direct would bypass `start_message_forwarder`, the only
/// place inbound traffic stamps channel health.
pub struct WebhookMount {
    pub handler: Arc<dyn WebhookHandler>,
    pub inbound: InboundMessageSender,
    /// The owning channel's shared status cell (`ChannelState::status_handle()`).
    ///
    /// Defence in depth, not the primary guard: `stop` / `delete` remove the
    /// mount outright (see [`WebhookMountTable::unmount_channel`]). This cell
    /// covers a channel that moved itself to `Error` / `Connecting` without any
    /// RPC, where the mount legitimately outlives `Connected`.
    pub status: Arc<tokio::sync::RwLock<ChannelStatus>>,
    /// The owning channel's id, so a skipped mount's warning names which
    /// config section is at fault instead of only the (possibly shared) path.
    ///
    /// Also the key `WebhookMountTable::unmount_channel` matches on — this
    /// field is what makes `channel.stop` / `channel.delete` actually remove
    /// the endpoint, not just log a warning.
    pub channel_id: ChannelId,
    /// The publication stamp of the Legacy registration that mounted this
    /// handler (`ChannelRegistration::Legacy::publication_revision`).
    ///
    /// Matching `channel_id` alone would accept a handler that outlived its
    /// registration: a retained mount survives `stop` / `delete`, a replaced
    /// registration reuses the id, and an id converted to Bound keeps the same
    /// path. Dispatch validates this stamp against the registry's *current*
    /// entry, so a mount that is no longer that publication is refused.
    pub source_revision: u64,
}

/// Dispatch-time check that a mount still denotes its channel's current Legacy
/// publication.
///
/// Implemented by the registry, which owns the canonical channel map; the
/// endpoint only ever holds the mount table. Keeping this a trait instead of a
/// registry back-reference is what avoids a construction cycle (a registry is a
/// plain value until its owner wraps it) and a second instance authority.
#[async_trait::async_trait]
pub(crate) trait LegacyWebhookGuard: Send + Sync {
    /// `Ok(())` only while `channel_id` is still the Legacy registration
    /// published with `source_revision`.
    async fn validate_legacy_webhook(
        &self,
        channel_id: &ChannelId,
        source_revision: u64,
    ) -> ChannelResult<()>;
}

/// Whether `path` can be reached behind `{WEBHOOK_ROUTE_PREFIX}/{{*rest}}`.
///
/// Requires a whole extra segment: `/webhook` and `/webhookx/y` are both out
/// (the wildcard needs at least one segment, and the prefix must end on a
/// segment boundary).
pub(crate) fn is_mountable_path(path: &str) -> bool {
    path.strip_prefix(WEBHOOK_ROUTE_PREFIX)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|sub| !sub.is_empty())
}

/// What a request needs, cloned out of the table's read guard.
///
/// Handler work is async; holding the table's `RwLock` across that await
/// would let one slow platform starve every other mount, plus block every
/// `channel.start` / `stop`.
#[derive(Clone)]
pub(crate) struct MountedHandler {
    pub(crate) handler: Arc<dyn WebhookHandler>,
    pub(crate) inbound: InboundMessageSender,
    pub(crate) status: Arc<RwLock<ChannelStatus>>,
    pub(crate) channel_id: ChannelId,
    pub(crate) source_revision: u64,
    pub(crate) bound: Option<Arc<super::channel_registry::binding::BoundWebhookIngress>>,
}

/// Live `path -> mount` map behind the single webhook route.
///
/// Owned by `ChannelRegistry`, which is the only thing allowed to mutate it —
/// mounting follows channel lifecycle instead of being a boot snapshot. A
/// route that `channel.stop` / `channel.delete` cannot remove is an
/// authenticated endpoint the operator believes is gone.
#[derive(Default)]
pub struct WebhookMountTable {
    mounts: RwLock<HashMap<String, MountedHandler>>,
    reservations: std::sync::Mutex<HashMap<String, ChannelId>>,
    /// Dispatch-time publication authority. `None` refuses every dispatch: a
    /// table that nobody bound to a registry's source cannot tell a current
    /// mount from a stale one, so it serves nothing instead of serving
    /// unchecked handlers.
    guard: Option<Arc<dyn LegacyWebhookGuard>>,
}

pub(crate) struct WebhookRouteReservation {
    table: Arc<WebhookMountTable>,
    path: String,
}

impl Drop for WebhookRouteReservation {
    fn drop(&mut self) {
        self.table.reservations.lock().unwrap().remove(&self.path);
    }
}

impl WebhookMountTable {
    pub(crate) async fn reserve(
        self: &Arc<Self>,
        path: &str,
        channel_id: &ChannelId,
    ) -> Result<WebhookRouteReservation, super::channel::ChannelError> {
        use super::channel::ChannelError;

        if !is_mountable_path(path) {
            return Err(ChannelError::ConfigError("Invalid webhook route".into()));
        }
        let mounts = self.mounts.read().await;
        let mut reservations = self.reservations.lock().unwrap();
        if mounts
            .get(path)
            .is_some_and(|mount| &mount.channel_id != channel_id)
            || reservations.contains_key(path)
            || reservations.values().any(|owner| owner == channel_id)
        {
            return Err(ChannelError::Busy(format!(
                "Webhook route {path} is in use"
            )));
        }
        reservations.insert(path.to_owned(), channel_id.clone());
        Ok(WebhookRouteReservation {
            table: self.clone(),
            path: path.to_owned(),
        })
    }
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A table whose mounts must still match `guard`'s current Legacy
    /// publication at dispatch. The registry builds its own table this way, so
    /// its mounts are validated; a bare [`Self::new`] table serves no mount.
    #[must_use]
    pub(crate) fn guarded_by(guard: Arc<dyn LegacyWebhookGuard>) -> Self {
        Self {
            guard: Some(guard),
            ..Self::default()
        }
    }

    /// Does `mount`'s publication identity still hold, per the bound guard?
    ///
    /// Deliberately separate from [`Self::lookup`]: the endpoint verifies the
    /// HMAC first, so an unauthenticated caller cannot turn this into a state
    /// oracle. The guard holds the registry's channel map for one read and
    /// nothing else — no lifecycle gate, and never across HMAC, handler
    /// parsing, or inbound I/O.
    async fn mount_is_current(&self, mount: &MountedHandler) -> bool {
        let Some(guard) = self.guard.as_ref() else {
            return false;
        };
        guard
            .validate_legacy_webhook(&mount.channel_id, mount.source_revision)
            .await
            .is_ok()
    }

    /// Mount `mount` at its handler's declared path.
    ///
    /// Returns `false` when the mount was refused; every refusal is warned
    /// with the offending channel id, never panicked — `path` is operator
    /// config.
    pub async fn mount(&self, mount: WebhookMount) -> bool {
        let Some(guard) = self.guard.as_ref() else {
            warn!(
                channel_id = %mount.channel_id,
                "webhook mount refused because no publication guard is bound"
            );
            return false;
        };
        if guard
            .validate_legacy_webhook(&mount.channel_id, mount.source_revision)
            .await
            .is_err()
        {
            warn!(
                channel_id = %mount.channel_id,
                "webhook mount refused because its Legacy publication is stale"
            );
            return false;
        }

        self.publish(mount, None).await
    }

    pub(crate) async fn mount_bound(
        &self,
        mount: WebhookMount,
        ingress: Arc<super::channel_registry::binding::BoundWebhookIngress>,
    ) -> bool {
        self.publish(mount, Some(ingress)).await
    }

    async fn publish(
        &self,
        mount: WebhookMount,
        bound: Option<Arc<super::channel_registry::binding::BoundWebhookIngress>>,
    ) -> bool {
        let path = mount.handler.path().to_string();

        if !is_mountable_path(&path) {
            warn!(
                channel_id = %mount.channel_id,
                path = %path,
                prefix = WEBHOOK_ROUTE_PREFIX,
                "webhook path must be \"{WEBHOOK_ROUTE_PREFIX}/<name>\" — handler not mounted"
            );
            return false;
        }

        let mut mounts = self.mounts.write().await;
        if self
            .reservations
            .lock()
            .unwrap()
            .get(&path)
            .is_some_and(|owner| owner != &mount.channel_id)
        {
            warn!(path = %path, channel_id = %mount.channel_id, "webhook route is reserved");
            return false;
        }
        if let Some(existing) = mounts.get(&path) {
            // Same channel restarting: always take the fresh handler. Keeping
            // the old clone is precisely the staleness this table prevents.
            if existing.channel_id != mount.channel_id {
                if existing.bound.is_some() || bound.is_some() {
                    warn!(path = %path, holder = %existing.channel_id, refused = %mount.channel_id,
                        "duplicate webhook path — keeping the serving channel");
                    return false;
                }
                // For two legacy channels, keep the lower ID to make the
                // result independent of HashMap iteration order at boot.
                if existing.channel_id.as_str() <= mount.channel_id.as_str() {
                    warn!(
                        path = %path,
                        holder = %existing.channel_id,
                        refused = %mount.channel_id,
                        "duplicate webhook path — keeping the lower channel id, handler not mounted"
                    );
                    return false;
                }
                warn!(
                    path = %path,
                    evicted = %existing.channel_id,
                    holder = %mount.channel_id,
                    "duplicate webhook path — lower channel id takes over the route"
                );
            }
        }

        let channel_id = mount.channel_id.clone();
        mounts.insert(
            path.clone(),
            MountedHandler {
                handler: mount.handler,
                inbound: mount.inbound,
                status: mount.status,
                channel_id: mount.channel_id,
                source_revision: mount.source_revision,
                bound,
            },
        );
        info!(path = %path, channel_id = %channel_id, "webhook handler mounted");
        true
    }

    /// Remove every mount owned by `channel_id`. Returns how many were removed.
    ///
    /// Called on stop / delete / re-register. Idempotent.
    pub async fn unmount_channel(&self, channel_id: &ChannelId) -> usize {
        let mut mounts = self.mounts.write().await;
        let before = mounts.len();
        mounts.retain(|_, mount| &mount.channel_id != channel_id);
        let removed = before - mounts.len();
        if removed > 0 {
            info!(
                channel_id = %channel_id,
                removed,
                "webhook handler(s) unmounted"
            );
        }
        removed
    }

    /// How many paths are live. Boot logging and diagnostics only.
    pub async fn mounted_count(&self) -> usize {
        self.mounts.read().await.len()
    }

    /// Exact-path lookup. The key is the configured path verbatim.
    pub(crate) async fn lookup(&self, path: &str) -> Option<MountedHandler> {
        self.mounts.read().await.get(path).cloned()
    }

    pub(crate) async fn with_current_bound<T>(
        &self,
        path: &str,
        ingress: &super::channel_registry::binding::BoundWebhookIngress,
        action: impl FnOnce() -> T,
    ) -> Option<T> {
        let mounts = self.mounts.read().await;
        let current = mounts.get(path)?.bound.as_deref()?;
        std::ptr::eq(current, ingress).then(action)
    }
}

/// Builds the single axum route that carries channel webhook ingestion.
///
/// This does **not** own a listener. The gateway's own server merges this
/// route into `build_router()`, so webhook traffic inherits the configured
/// bind address, TLS, and security headers. An earlier version bound
/// `0.0.0.0` itself, which silently opened a LAN port regardless of
/// `[gateway] host`.
///
/// The route pattern is a constant, and the *contents* live in the shared
/// [`WebhookMountTable`]. That split is what lets `channel.start` /
/// `channel.stop` / `channel.delete` change the served surface after
/// `serve()` has taken the router, and it keeps operator-writable paths out
/// of axum's route table entirely.
///
/// ⚠️ The caller **must** compose this with [`Router::merge`], never
/// [`Router::nest`]. `nest("/webhook", …)` strips the matched prefix from the
/// `Uri` extractor before `webhook_endpoint` ever sees it, so
/// `table.lookup(uri.path())` would look up `/probe` for a request at
/// `/webhook/probe` — every mount misses, every webhook 404s, and it fails
/// *silently*: this whole file's test suite still passes, because these
/// tests exercise `router()` directly and never nest it. There is no
/// in-process assertion that catches a `nest` regression; the only guard is
/// the router-level test in `server/mod.rs`
/// (`set_webhook_mounts_makes_a_mounted_path_reachable`), which POSTs through
/// the real `build_router()` and demands 200.
pub struct WebhookReceiver;

impl WebhookReceiver {
    /// Route all `{WEBHOOK_ROUTE_PREFIX}/…` POSTs at `table`.
    pub fn router(table: Arc<WebhookMountTable>) -> Router {
        // Cap the request body at 1 MiB BEFORE the handler runs. The handler
        // extracts `Bytes`, which means axum would otherwise buffer the
        // entire upload before the signature check — a 1 GiB POST could OOM
        // the gateway. 1 MiB is well above any legitimate webhook payload
        // (Telegram 64 KiB, Slack 1 MiB, Discord 25 MiB max but we cap
        // tighter since we only relay metadata, not media).
        const MAX_WEBHOOK_BODY_BYTES: usize = 1024 * 1024;
        Router::new().route(
            &format!("{WEBHOOK_ROUTE_PREFIX}/{{*rest}}"),
            post(webhook_endpoint)
                .with_state(table)
                .layer(axum::extract::DefaultBodyLimit::max(MAX_WEBHOOK_BODY_BYTES)),
        )
    }

    /// Compute HMAC-SHA256 signature of data with the given secret.
    ///
    /// Returns the signature in the format `"sha256={hex_digest}"`.
    #[must_use]
    pub fn compute_signature(secret: &str, data: &[u8]) -> String {
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
            .unwrap_or_else(|_| unreachable!("HMAC accepts any key size"));
        mac.update(data);
        let result = mac.finalize();
        let hex_str = hex::encode(result.into_bytes());
        format!("sha256={hex_str}")
    }

    /// Verify an HMAC-SHA256 signature using constant-time comparison.
    ///
    /// The `signature` parameter should be in `"sha256={hex_digest}"` format.
    /// Returns `true` if the signature matches.
    #[must_use]
    pub fn verify_signature(secret: &str, body: &[u8], signature: &str) -> bool {
        let expected = Self::compute_signature(secret, body);
        crate::security::secret_equal_bytes(expected.as_bytes(), signature.as_bytes())
    }
}

/// Axum endpoint for every mounted channel webhook.
///
/// Order matters and is deliberate:
///   1. table lookup  → 404. An unmounted path is simply not served.
///   2. signature     → 403. FIRST, so an unauthenticated caller cannot tell
///      "channel down" from "wrong secret" (a state oracle).
///   3. publication   → 404. The mount must still be the channel's current
///      Legacy registration; a retained clone, a replacement, or a conversion
///      to Bound leaves a live handler that must not keep serving.
///   4. channel status → 503. Depth only: `stop`/`delete` already removed the
///      mount, so this catches a channel that moved itself to
///      Error/Connecting without any RPC.
///   5. parse + forward.
async fn webhook_endpoint(
    State(table): State<Arc<WebhookMountTable>>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    // `uri.path()` rather than the extracted `{*rest}`: the table is keyed by
    // the configured path verbatim, and going through the wildcard would add a
    // percent-decoding step on one side only.
    //
    // ⚠️ This is only correct because `WebhookReceiver::router` is required to
    // be `.merge()`d, never `.nest()`d — see that function's doc comment.
    // `nest` would strip the prefix here first, so every lookup would miss.
    let Some(mounted) = table.lookup(uri.path()).await else {
        return (
            StatusCode::NOT_FOUND,
            String::from("Not Found: no webhook mounted at this path"),
        );
    };

    if !mounted.handler.verify(&headers, &body) {
        warn!(path = %uri.path(), "Webhook signature verification failed");
        return (
            StatusCode::FORBIDDEN,
            String::from("Forbidden: invalid signature"),
        );
    }

    let ticket = if let Some(ingress) = &mounted.bound {
        ingress.admit(&table, uri.path()).await
    } else {
        None
    };
    let current = if mounted.bound.is_some() {
        ticket.is_some()
    } else {
        table.mount_is_current(&mounted).await
    };
    if !current {
        warn!(
            path = %uri.path(),
            channel_id = %mounted.channel_id,
            "webhook mount no longer matches the channel's current publication — rejecting"
        );
        return (
            StatusCode::NOT_FOUND,
            String::from("Not Found: no webhook mounted at this path"),
        );
    }

    // `try_read` intentionally fails OPEN on contention: a momentary write-lock
    // holder (another request's status flip in flight) is not evidence the
    // channel is down, and dropping live traffic on a lock race would be worse
    // than the case this guards.
    if let Ok(status) = mounted.status.try_read() {
        if *status != ChannelStatus::Connected {
            warn!(
                path = %uri.path(),
                status = ?*status,
                "webhook received for a channel that is not connected — rejecting"
            );
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                String::from("Service Unavailable: channel is not connected"),
            );
        }
    }

    let parsed = mounted.handler.handle(&headers, body).await;
    match parsed {
        Ok(messages) => {
            let dropped = if let Some(ingress) = &mounted.bound {
                let Some(dropped) = ingress
                    .submit(&table, uri.path(), &mounted.inbound, messages)
                    .await
                else {
                    return (
                        StatusCode::NOT_FOUND,
                        String::from("Not Found: no webhook mounted at this path"),
                    );
                };
                dropped
            } else {
                let mut dropped = 0;
                for msg in messages {
                    if mounted.inbound.send(msg).is_err() {
                        dropped += 1;
                        warn!(path = %uri.path(), "Failed to forward inbound message (no subscriber on the channel)");
                    }
                }
                dropped
            };
            drop(ticket);
            if dropped > 0 {
                // 503 so the sender retries: silently returning 200 would let
                // messages vanish while the channel looks healthy.
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    format!("Dropped {dropped} messages: channel has no subscriber"),
                );
            }
            (StatusCode::OK, String::from("ok"))
        }
        Err(e) => {
            warn!(path = %uri.path(), error = %e, "Webhook handler error");
            (StatusCode::BAD_REQUEST, String::from("Bad request"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::channel::{
        ChannelError, ChannelId, ChannelResult, ChannelState, ConversationId, InboundMessage,
        MessageId, UserId,
    };
    use async_trait::async_trait;
    use chrono::Utc;

    // --- HMAC signature tests ---

    #[test]
    fn test_hmac_signature_verification() {
        let secret = "test-webhook-secret";
        let body = b"test body content for signature verification";
        let sig = WebhookReceiver::compute_signature(secret, body);

        assert!(sig.starts_with("sha256="));
        assert!(WebhookReceiver::verify_signature(secret, body, &sig));

        // Deterministic: same input produces same output
        let sig2 = WebhookReceiver::compute_signature(secret, body);
        assert_eq!(sig, sig2);
    }

    #[test]
    fn test_hmac_signature_rejects_invalid() {
        let secret = "my-secret";
        let body = b"some request body";
        let sig = WebhookReceiver::compute_signature(secret, body);

        // Wrong secret
        assert!(!WebhookReceiver::verify_signature(
            "wrong-secret",
            body,
            &sig
        ));
        // Wrong body
        assert!(!WebhookReceiver::verify_signature(
            secret,
            b"different body",
            &sig
        ));
        // Completely wrong signature
        assert!(!WebhookReceiver::verify_signature(
            secret,
            body,
            "sha256=0000000000000000000000000000000000000000000000000000000000000000"
        ));
        // Truncated signature
        assert!(!WebhookReceiver::verify_signature(
            secret,
            body,
            "sha256=bad"
        ));
    }

    #[test]
    fn test_hmac_constant_time_comparison() {
        let secret = "timing-attack-test";
        let body = b"sensitive payload";
        let sig = WebhookReceiver::compute_signature(secret, body);

        // Modify the last character — should still be rejected
        let mut tampered = sig.clone();
        let last_byte = tampered.pop().unwrap();
        let replacement = if last_byte == 'a' { 'b' } else { 'a' };
        tampered.push(replacement);

        assert_ne!(sig, tampered);
        assert!(!WebhookReceiver::verify_signature(secret, body, &tampered));
    }

    #[test]
    fn test_hmac_empty_body() {
        let secret = "secret-for-empty";
        let body = b"";
        let sig = WebhookReceiver::compute_signature(secret, body);

        assert!(sig.starts_with("sha256="));
        assert!(WebhookReceiver::verify_signature(secret, body, &sig));
    }

    #[test]
    fn test_hmac_empty_secret() {
        let secret = "";
        let body = b"body with empty secret";
        let sig = WebhookReceiver::compute_signature(secret, body);

        assert!(sig.starts_with("sha256="));
        assert!(WebhookReceiver::verify_signature(secret, body, &sig));
    }

    #[test]
    fn test_hmac_different_data_produces_different_signatures() {
        let secret = "same-secret";
        let sig1 = WebhookReceiver::compute_signature(secret, b"data1");
        let sig2 = WebhookReceiver::compute_signature(secret, b"data2");
        assert_ne!(sig1, sig2);
    }

    #[test]
    fn test_hmac_different_secrets_produce_different_signatures() {
        let body = b"same body";
        let sig1 = WebhookReceiver::compute_signature("secret1", body);
        let sig2 = WebhookReceiver::compute_signature("secret2", body);
        assert_ne!(sig1, sig2);
    }

    // --- WebhookHandler trait + integration test ---

    /// Mock handler for testing the webhook endpoint.
    struct MockWebhookHandler {
        secret: String,
        handler_path: String,
    }

    #[async_trait]
    impl WebhookHandler for MockWebhookHandler {
        fn verify(&self, headers: &HeaderMap, body: &[u8]) -> bool {
            let signature = headers
                .get("X-Webhook-Signature")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            WebhookReceiver::verify_signature(&self.secret, body, signature)
        }

        async fn handle(
            &self,
            _headers: &HeaderMap,
            body: Bytes,
        ) -> ChannelResult<Vec<InboundMessage>> {
            let json: serde_json::Value = serde_json::from_slice(&body)
                .map_err(|e| ChannelError::ReceiveFailed(format!("Invalid JSON: {e}")))?;

            let text = json["text"]
                .as_str()
                .ok_or_else(|| ChannelError::ReceiveFailed("Missing 'text' field".into()))?
                .to_string();

            Ok(vec![InboundMessage {
                id: MessageId::new("mock-msg-1"),
                channel_id: ChannelId::new("mock-channel"),
                conversation_id: ConversationId::new("mock-conv"),
                sender_id: UserId::new("mock-user"),
                sender_name: Some("Mock User".into()),
                text,
                attachments: vec![],
                timestamp: Utc::now(),
                reply_to: None,
                is_group: false,
                raw: None,
                metadata: vec![],
            }])
        }

        fn path(&self) -> &str {
            &self.handler_path
        }
    }

    #[tokio::test]
    async fn post_without_a_signature_header_is_rejected() {
        use crate::gateway::channel::ChannelState;
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let state = ChannelState::new(16);
        state.set_status(ChannelStatus::Connected).await;
        let table = Arc::new(open_table());
        table
            .mount(mount_for("a", "/webhook/mock", "s", &state))
            .await;
        let router = WebhookReceiver::router(table);

        let response = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/webhook/mock")
                    .body(Body::from(br#"{"text":"no sig"}"#.to_vec()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    // --- Dispatch through the shared table ---

    /// POST `body` signed with `secret` to `path`, through a router built over
    /// `table`. The router is built ONCE per test so that a mount added
    /// afterwards proves the table is live, not snapshotted.
    async fn signed_post(
        router: &Router,
        path: &str,
        secret: &str,
        body: &'static [u8],
    ) -> StatusCode {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let sig = WebhookReceiver::compute_signature(secret, body);
        router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header("x-webhook-signature", sig)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn signed_post_reaches_the_channel_broadcast() {
        use crate::gateway::channel::ChannelState;

        let state = ChannelState::new(16);
        state.set_status(ChannelStatus::Connected).await;
        // Subscribe FIRST: `InboundMessageSender::send` errors with no
        // subscribers (broadcast semantics); in production the subscriber is
        // `ChannelRegistry::start_message_forwarder`.
        let mut rx = state.inbound_subscribe();

        let table = Arc::new(open_table());
        table
            .mount(mount_for("a", "/webhook/mock", "s", &state))
            .await;
        let router = WebhookReceiver::router(Arc::clone(&table));

        let status = signed_post(&router, "/webhook/mock", "s", br#"{"text":"hi"}"#).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            rx.try_recv()
                .expect("must reach the channel broadcast")
                .text,
            "hi"
        );
    }

    #[tokio::test]
    async fn a_mount_added_after_the_router_was_built_is_reachable() {
        use crate::gateway::channel::ChannelState;

        // This is the whole point of the table: `channel.create` / `channel.start`
        // at runtime happen long after `build_router()`, and the router is
        // immutable once `serve()` owns it. Before this task the answer was
        // "restart the daemon".
        let state = ChannelState::new(16);
        state.set_status(ChannelStatus::Connected).await;
        let mut rx = state.inbound_subscribe();

        let table = Arc::new(open_table());
        let router = WebhookReceiver::router(Arc::clone(&table));

        assert_eq!(
            signed_post(&router, "/webhook/late", "s", br#"{"text":"hi"}"#).await,
            StatusCode::NOT_FOUND,
            "nothing is mounted yet"
        );

        table
            .mount(mount_for("a", "/webhook/late", "s", &state))
            .await;

        assert_eq!(
            signed_post(&router, "/webhook/late", "s", br#"{"text":"hi"}"#).await,
            StatusCode::OK,
            "the same router must now serve it — no rebuild, no restart"
        );
        assert!(rx.try_recv().is_ok());
    }

    #[tokio::test]
    async fn unmounting_makes_the_endpoint_disappear() {
        use crate::gateway::channel::ChannelState;

        // `channel.stop` / `channel.delete` used to return "stopped" while the
        // endpoint kept answering. 404 (not 503) is the fix: the route is gone.
        let state = ChannelState::new(16);
        state.set_status(ChannelStatus::Connected).await;
        let mut rx = state.inbound_subscribe();

        let table = Arc::new(open_table());
        table
            .mount(mount_for("a", "/webhook/mock", "s", &state))
            .await;
        let router = WebhookReceiver::router(Arc::clone(&table));

        assert_eq!(
            signed_post(&router, "/webhook/mock", "s", br#"{"text":"hi"}"#).await,
            StatusCode::OK
        );
        assert!(rx.try_recv().is_ok());

        table.unmount_channel(&ChannelId::new("a")).await;

        assert_eq!(
            signed_post(&router, "/webhook/mock", "s", br#"{"text":"hi"}"#).await,
            StatusCode::NOT_FOUND
        );
        assert!(
            rx.try_recv().is_err(),
            "an unmounted channel must publish nothing, even with a valid signature"
        );
    }

    #[tokio::test]
    async fn unsigned_post_is_rejected_and_publishes_nothing() {
        use crate::gateway::channel::ChannelState;
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let state = ChannelState::new(16);
        state.set_status(ChannelStatus::Connected).await;
        let mut rx = state.inbound_subscribe();

        let table = Arc::new(open_table());
        table
            .mount(mount_for("a", "/webhook/mock", "s", &state))
            .await;
        let router = WebhookReceiver::router(table);

        let response = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/webhook/mock")
                    .header("x-webhook-signature", "sha256=deadbeef")
                    .body(Body::from(br#"{"text":"forged"}"#.to_vec()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(
            rx.try_recv().is_err(),
            "rejected request must publish nothing"
        );
    }

    #[tokio::test]
    async fn signature_is_checked_before_channel_status() {
        use crate::gateway::channel::ChannelState;
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        // A fresh ChannelState is Disconnected. An unauthenticated caller must
        // not be able to tell "channel is down" (503) from "wrong secret" (403):
        // that difference is a state oracle on an unauthenticated surface.
        let state = ChannelState::new(16);
        let table = Arc::new(open_table());
        table
            .mount(mount_for("a", "/webhook/mock", "s", &state))
            .await;
        let router = WebhookReceiver::router(table);

        let response = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/webhook/mock")
                    .header("x-webhook-signature", "sha256=deadbeef")
                    .body(Body::from(br#"{"text":"probe"}"#.to_vec()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn disconnected_channel_returns_503_for_a_valid_signature() {
        use crate::gateway::channel::ChannelState;

        // Still needed as depth: a channel can move itself to Error /
        // Connecting without any RPC, so the mount outlives Connected.
        let state = ChannelState::new(16);
        let mut rx = state.inbound_subscribe();

        let table = Arc::new(open_table());
        table
            .mount(mount_for("a", "/webhook/mock", "s", &state))
            .await;
        let router = WebhookReceiver::router(table);

        assert_eq!(
            signed_post(&router, "/webhook/mock", "s", br#"{"text":"hi"}"#).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn unmounted_path_under_the_prefix_is_404() {
        let table = Arc::new(open_table());
        let router = WebhookReceiver::router(table);

        assert_eq!(
            signed_post(&router, "/webhook/nothing-here", "s", b"{}").await,
            StatusCode::NOT_FOUND
        );
    }

    // --- WebhookMountTable admission rules ---

    /// Table bound to a permissive publication guard. These tests own the HTTP
    /// mechanics; `channel_registry` tests own the guard's real semantics.
    fn open_table() -> WebhookMountTable {
        WebhookMountTable::guarded_by(Arc::new(OpenGuard))
    }

    struct OpenGuard;

    #[async_trait]
    impl LegacyWebhookGuard for OpenGuard {
        async fn validate_legacy_webhook(
            &self,
            _channel_id: &ChannelId,
            _source_revision: u64,
        ) -> ChannelResult<()> {
            Ok(())
        }
    }

    fn mount_for(channel: &str, path: &str, secret: &str, state: &ChannelState) -> WebhookMount {
        WebhookMount {
            handler: Arc::new(MockWebhookHandler {
                secret: secret.to_string(),
                handler_path: path.to_string(),
            }),
            inbound: state.sender(),
            status: state.status_handle(),
            channel_id: ChannelId::new(channel),
            source_revision: 0,
        }
    }

    #[tokio::test]
    async fn bare_mount_table_refuses_and_does_not_report_success() {
        let state = ChannelState::new(4);
        let table = WebhookMountTable::new();

        assert!(
            !table
                .mount(mount_for("bare", "/webhook/bare", "secret", &state))
                .await
        );
        assert_eq!(table.mounted_count().await, 0);
    }

    #[tokio::test]
    async fn mount_accepts_a_path_under_the_shared_prefix() {
        use crate::gateway::channel::ChannelState;
        let state = ChannelState::new(4);
        let table = open_table();

        assert!(
            table
                .mount(mount_for("a", "/webhook/one", "s", &state))
                .await
        );
        assert_eq!(table.mounted_count().await, 1);
        assert!(table.lookup("/webhook/one").await.is_some());
        // Exact match only — a sibling path is not a hit.
        assert!(table.lookup("/webhook/one/").await.is_none());
    }

    #[tokio::test]
    async fn mount_refuses_paths_outside_the_shared_prefix() {
        use crate::gateway::channel::ChannelState;
        let state = ChannelState::new(4);
        let table = open_table();

        // Every one of these is unreachable behind `/webhook/{*rest}`, so
        // accepting it would re-create the advertised-but-disabled shape this
        // work exists to remove: channel Connected, endpoint deaf.
        for path in [
            "/settings",        // would have shadowed a Panel SPA path
            "/",                // ditto, the SPA root
            "webhook/no-slash", // missing leading '/'
            "/webhook",         // no sub-path — `{*rest}` matches nothing
            "/webhook/",        // ditto
            "/webhookx/sneaky", // prefix look-alike, not a segment match
        ] {
            assert!(
                !table.mount(mount_for("a", path, "s", &state)).await,
                "path {path} must be refused"
            );
        }
        assert_eq!(table.mounted_count().await, 0);
    }

    /// Which handler is live at `path`, observed exactly the way production
    /// observes it: only the live secret verifies. Comparing `Arc` identity
    /// would not catch a table that kept the right *slot* with the wrong
    /// secret, which is the failure that matters.
    async fn live_secret_is(table: &WebhookMountTable, path: &str, secret: &str) -> bool {
        let live = table.lookup(path).await.expect("must still be mounted");
        let body = b"probe".as_slice();
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Webhook-Signature",
            WebhookReceiver::compute_signature(secret, body)
                .parse()
                .unwrap(),
        );
        live.handler.verify(&headers, body)
    }

    #[tokio::test]
    async fn duplicate_path_keeps_the_smaller_channel_id() {
        use crate::gateway::channel::ChannelState;
        let state = ChannelState::new(4);

        // Incumbent is the smaller id → newcomer is refused.
        let table = open_table();
        assert!(
            table
                .mount(mount_for("aaa", "/webhook/dup", "first", &state))
                .await
        );
        assert!(
            !table
                .mount(mount_for("zzz", "/webhook/dup", "second", &state))
                .await
        );
        assert!(
            live_secret_is(&table, "/webhook/dup", "first").await,
            "incumbent must survive"
        );

        // Incumbent is the larger id → newcomer evicts it. Same outcome
        // whichever order the registry happens to start channels in, which is
        // the whole point (D5): route ownership must not be a per-boot coin flip.
        let table = open_table();
        assert!(
            table
                .mount(mount_for("zzz", "/webhook/dup", "first", &state))
                .await
        );
        assert!(
            table
                .mount(mount_for("aaa", "/webhook/dup", "second", &state))
                .await
        );
        assert!(
            live_secret_is(&table, "/webhook/dup", "second").await,
            "the lower channel id must win regardless of arrival order"
        );
    }

    #[tokio::test]
    async fn remounting_the_same_channel_refreshes_the_handler() {
        use crate::gateway::channel::ChannelState;
        let state = ChannelState::new(4);
        let table = open_table();

        // `restart_channel` builds a fresh handler; keeping the old clone is
        // exactly the staleness this table exists to prevent (spec §2.E).
        assert!(
            table
                .mount(mount_for("a", "/webhook/one", "old", &state))
                .await
        );
        assert!(
            table
                .mount(mount_for("a", "/webhook/one", "new", &state))
                .await
        );
        assert_eq!(table.mounted_count().await, 1);
        assert!(live_secret_is(&table, "/webhook/one", "new").await);
    }

    #[tokio::test]
    async fn unmount_channel_removes_every_path_that_channel_owns() {
        use crate::gateway::channel::ChannelState;
        let state = ChannelState::new(4);
        let table = open_table();

        table
            .mount(mount_for("a", "/webhook/one", "s", &state))
            .await;
        table
            .mount(mount_for("a", "/webhook/two", "s", &state))
            .await;
        table
            .mount(mount_for("b", "/webhook/three", "s", &state))
            .await;

        assert_eq!(table.unmount_channel(&ChannelId::new("a")).await, 2);
        assert!(table.lookup("/webhook/one").await.is_none());
        assert!(table.lookup("/webhook/two").await.is_none());
        // A sibling channel's route must not be collateral damage.
        assert!(table.lookup("/webhook/three").await.is_some());

        // Unmounting an unknown channel is a no-op, not an error.
        assert_eq!(table.unmount_channel(&ChannelId::new("nope")).await, 0);
    }

    // --- Stage C source/registration validation before dispatch ---

    /// A mount retained past its registration must not dispatch.
    ///
    /// Pins the Stage C contract: the table is only the mount *collection*, and
    /// the order is lookup → HMAC → **source/registration validation** → status
    /// → `handler.handle` → inbound forward. A handler object that outlived its
    /// registration (retired, replaced, or converted to Bound) is therefore
    /// unusable even though it is still in the table, its signature still
    /// verifies, and its status cell still says `Connected`.
    ///
    /// The mount is retained by reading it back out of the shared table and
    /// re-publishing that same handler/inbound pair — exactly the object graph
    /// a stale mount has. The status cell is refreshed to `Connected` on
    /// purpose: status is defence in depth, not identity, so a pass here can
    /// only come from source validation.
    #[tokio::test]
    async fn bound_held_webhook_handler_denies_dispatch() {
        use crate::gateway::channel::ChannelState;
        use crate::gateway::channel_registry::ChannelRegistry;
        use crate::gateway::interfaces::webhook::{WebhookChannel, WebhookChannelConfig};
        use std::sync::atomic::{AtomicUsize, Ordering};

        /// Counts `handle` without replacing the real handler's verify/parse.
        struct CountingHandler {
            inner: Arc<dyn WebhookHandler>,
            handled: Arc<AtomicUsize>,
        }

        #[async_trait]
        impl WebhookHandler for CountingHandler {
            fn verify(&self, headers: &HeaderMap, body: &[u8]) -> bool {
                self.inner.verify(headers, body)
            }

            async fn handle(
                &self,
                headers: &HeaderMap,
                body: Bytes,
            ) -> ChannelResult<Vec<InboundMessage>> {
                self.handled.fetch_add(1, Ordering::SeqCst);
                self.inner.handle(headers, body).await
            }

            fn path(&self) -> &str {
                self.inner.path()
            }
        }

        let secret = "retire-secret";
        let path = "/webhook/held";
        let config = WebhookChannelConfig {
            secret: secret.into(),
            callback_url: "http://127.0.0.1:1/callback".into(),
            path: path.into(),
            ..Default::default()
        };

        let registry = Arc::new(ChannelRegistry::new());
        let id = registry
            .register(Box::new(WebhookChannel::new("held", config.clone())))
            .await;
        registry
            .start_channel(&id)
            .await
            .expect("Legacy start publishes the mount");

        // Retain the live handler behind a counter. Only `handle` is counted;
        // verify/parse stay production. The sink is a private cell whose
        // subscriber is held from the start, so a forwarded message is
        // observed deterministically instead of racing the registry forwarder.
        let table = registry.webhook_mounts();
        let live = table
            .lookup(path)
            .await
            .expect("Legacy start must mount the handler");
        let handled = Arc::new(AtomicUsize::new(0));
        let sink = ChannelState::new(8);
        sink.set_status(ChannelStatus::Connected).await;
        let mut inbound_rx = sink.inbound_subscribe();
        let retained = || WebhookMount {
            handler: Arc::new(CountingHandler {
                inner: Arc::clone(&live.handler),
                handled: Arc::clone(&handled),
            }),
            inbound: sink.sender(),
            status: sink.status_handle(),
            channel_id: id.clone(),
            source_revision: live.source_revision,
        };
        assert!(
            table.mount(retained()).await,
            "a same-channel refresh is accepted"
        );
        let router = WebhookReceiver::router(Arc::clone(&table));

        // Positive control: this mount IS the registration's publication, so a
        // correctly signed request dispatches and forwards.
        assert_eq!(
            signed_post(&router, path, secret, br#"{"message":"before retirement"}"#).await,
            StatusCode::OK
        );
        assert_eq!(handled.load(Ordering::SeqCst), 1);
        assert_eq!(
            inbound_rx
                .try_recv()
                .expect("inbound must forward while the registration is live")
                .text,
            "before retirement"
        );

        // Both directions of the gate (shape 14). `register` advances a
        // registry-global `source_revision`, so a guard that consumes that
        // scalar alone would refuse every live mount after any registration —
        // a fail-closed answer consumed as a value turns into a lockout.
        // Identity must be per channel: an unrelated registration cannot
        // invalidate this mount.
        let unrelated = registry
            .register(Box::new(WebhookChannel::new(
                "unrelated",
                WebhookChannelConfig {
                    secret: secret.into(),
                    callback_url: "http://127.0.0.1:1/callback".into(),
                    path: "/webhook/unrelated".into(),
                    ..Default::default()
                },
            )))
            .await;
        assert_ne!(
            unrelated, id,
            "the positive control needs a distinct registration"
        );
        assert_eq!(
            signed_post(
                &router,
                path,
                secret,
                br#"{"message":"after unrelated registration"}"#
            )
            .await,
            StatusCode::OK,
            "an unrelated registration must not invalidate a live mount"
        );
        assert_eq!(handled.load(Ordering::SeqCst), 2);
        assert_eq!(
            inbound_rx
                .try_recv()
                .expect("a live mount still forwards after an unrelated registration")
                .text,
            "after unrelated registration"
        );

        // Retire the publication: the same channel id now denotes a different
        // registration, one that never published this handler. The retained
        // mount may be refused at mount time; the endpoint dispatch denial is
        // the contract under test.
        registry
            .register(Box::new(WebhookChannel::new("held", config)))
            .await;
        let _ = table.mount(retained()).await;

        let body = br#"{"message":"after retirement"}"#;
        assert!(
            WebhookReceiver::verify_signature(
                secret,
                body,
                &WebhookReceiver::compute_signature(secret, body)
            ),
            "HMAC stays valid: the refusal must come from source validation"
        );
        assert_ne!(
            signed_post(&router, path, secret, body).await,
            StatusCode::OK,
            "a retained handler from a retired registration must not dispatch"
        );
        assert_eq!(
            handled.load(Ordering::SeqCst),
            2,
            "handler.handle must not run for a stale mount"
        );
        assert!(
            inbound_rx.try_recv().is_err(),
            "no inbound message may be forwarded for a stale mount"
        );
    }
}
