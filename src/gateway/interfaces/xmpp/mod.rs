//! XMPP Channel Implementation
//!
//! Integrates with XMPP servers using raw TCP and manual XML stanza handling
//! (RFC 6120/6121). Supports MUC (Multi-User Chat) group chat via XEP-0045.
//! No external XMPP library dependencies — uses `tokio::net::TcpStream` with
//! manual stanza building/parsing.
//!
//! # Protocol
//!
//! - **Connection:** Raw TCP to server:port, XML stream negotiation
//! - **Auth:** SASL PLAIN over the XML stream
//! - **Receiving:** Parse `<message>` stanzas from the stream
//! - **Sending:** Build and write `<message>` stanzas to the stream
//! - **MUC:** Join rooms via `<presence>` with MUC extension
//! - **Keepalive:** Respond to `<iq>` ping requests
//!
//! # Usage
//!
//! ```toml
//! [[channels]]
//! id = "xmpp"
//! channel_type = "xmpp"
//! enabled = true
//!
//! [channels.config]
//! jid = "bot@example.com"
//! password = "secret"
//! muc_rooms = ["room@conference.example.com"]
//! ```

pub mod config;
pub mod message_ops;

pub use config::XmppConfig;
pub use message_ops::XmppMessageOps;

use crate::gateway::channel::{
    Channel, ChannelCapabilities, ChannelError, ChannelFactory, ChannelId, ChannelInfo,
    ChannelResult, ChannelState, ChannelStatus, ConversationId, MessageId, OutboundMessage,
    SendOperation, SendResult,
};
use crate::sync_primitives::Arc;
use async_trait::async_trait;
use tokio::sync::{mpsc, watch, RwLock};

/// XMPP channel implementation using raw TCP (RFC 6120/6121 + XEP-0045 MUC).
pub struct XmppChannel {
    /// Channel information
    info: ChannelInfo,
    /// Configuration
    config: XmppConfig,
    /// Shared mutable state (status + inbound channel)
    channel_state: ChannelState,
    /// Shutdown signal sender
    shutdown_tx: Option<watch::Sender<bool>>,
    /// Write channel for sending raw XMPP stanzas
    write_tx: Arc<RwLock<Option<mpsc::Sender<message_ops::WriteCommand>>>>,
    /// Test mode: skip TCP connection, allow direct stanza injection
    test_mode: bool,
}

impl XmppChannel {
    /// Create a new XMPP channel
    pub fn new(id: impl Into<String>, config: XmppConfig) -> Self {
        Self::with_mode(id, config, false)
    }

    fn with_mode(id: impl Into<String>, config: XmppConfig, test_mode: bool) -> Self {
        let info = ChannelInfo {
            id: ChannelId::new(id),
            name: "XMPP".to_string(),
            channel_type: "xmpp".to_string(),
            status: ChannelStatus::Disconnected,
            capabilities: Self::capabilities(),
        };

        Self {
            info,
            config,
            channel_state: ChannelState::new(100),
            shutdown_tx: None,
            write_tx: Arc::new(RwLock::new(None)),
            test_mode,
        }
    }

    /// Create an XMPP channel for testing (test mode enabled).
    pub fn for_test(id: impl Into<String>, config: XmppConfig) -> Self {
        Self::with_mode(id, config, true)
    }

    /// Get XMPP-specific capabilities
    fn capabilities() -> ChannelCapabilities {
        ChannelCapabilities {
            attachments: false,
            images: false,
            audio: false,
            video: false,
            reactions: false,
            replies: false,
            editing: false,
            deletion: false,
            typing_indicator: true, // XEP-0085 Chat State Notifications
            // XEP-0184 receipts are not wired: no `mark_read` override exists.
            read_receipts: false,
            rich_text: false, // Using plain text for simplicity
            polls: false,
            group_icons: false,
            max_message_length: 65535,
            max_attachment_size: 0,
            stream_protocol: Default::default(),
        }
    }
}

#[async_trait]
impl Channel for XmppChannel {
    fn info(&self) -> &ChannelInfo {
        &self.info
    }

    fn state(&self) -> &ChannelState {
        &self.channel_state
    }

    async fn start(&mut self) -> ChannelResult<()> {
        // Validate configuration
        self.config.validate().map_err(ChannelError::ConfigError)?;
        if self.config.use_tls && !self.test_mode {
            return Err(ChannelError::UnsupportedFeature(
                "XMPP TLS is not implemented; refusing plaintext authentication".into(),
            ));
        }

        self.channel_state
            .set_status(ChannelStatus::Connecting)
            .await;
        tracing::info!(
            "Starting XMPP channel (jid={}, rooms={})...",
            self.config.jid,
            self.config.muc_rooms.len()
        );

        // Create shutdown channel
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        self.shutdown_tx = Some(shutdown_tx);

        // Create write channel for outbound stanzas
        let (write_cmd_tx, write_cmd_rx) = mpsc::channel::<message_ops::WriteCommand>(64);
        *self.write_tx.write().await = Some(write_cmd_tx);

        if self.test_mode {
            self.channel_state
                .set_status(ChannelStatus::Connected)
                .await;
            tracing::info!("XMPP channel started in test mode");
            return Ok(());
        }

        // Spawn XMPP connection loop
        let config = self.config.clone();
        let channel_id = self.info.id.clone();
        let inbound_tx = self.channel_state.sender();
        let status = self.channel_state.status_handle();

        tokio::spawn(async move {
            *status.write().await = ChannelStatus::Connected;

            // Inner spawn so a panic inside the loop surfaces as a JoinError
            // (see the irc/mod.rs note for the failure mode this prevents).
            let inner = tokio::spawn(XmppMessageOps::run_xmpp_loop(
                config,
                channel_id,
                inbound_tx,
                write_cmd_rx,
                shutdown_rx,
            ));
            let result = inner.await;

            let mut guard = status.write().await;
            if result.is_err() {
                *guard = ChannelStatus::Error;
            } else {
                *guard = ChannelStatus::Disconnected;
            }
        });

        self.channel_state
            .set_status(ChannelStatus::Connected)
            .await;
        Ok(())
    }

    async fn stop(&mut self) -> ChannelResult<()> {
        tracing::info!("Stopping XMPP channel...");

        if let Some(shutdown_tx) = self.shutdown_tx.take() {
            let _ = shutdown_tx.send(true);
        }

        // Clear write channel
        *self.write_tx.write().await = None;

        self.channel_state
            .set_status(ChannelStatus::Disconnected)
            .await;
        Ok(())
    }

    fn send(&self, message: OutboundMessage) -> SendOperation {
        let write_tx = self.write_tx.clone();
        let test_mode = self.test_mode;
        let muc_rooms = self.config.muc_rooms.clone();
        Box::pin(async move {
            let sender = {
                let write_tx = write_tx.read().await;
                write_tx
                    .as_ref()
                    .ok_or_else(|| {
                        ChannelError::NotConnected(
                            "XMPP adapter not started - call start() first".to_string(),
                        )
                    })?
                    .clone()
            };

            if test_mode {
                return Ok(SendResult {
                    message_id: MessageId::new(format!(
                        "xmpp-test-{}",
                        chrono::Utc::now().timestamp_millis()
                    )),
                    timestamp: chrono::Utc::now(),
                });
            }

            let conversation = message.conversation_id.as_str();
            let msg_type = if muc_rooms.iter().any(|r| r == conversation) {
                "groupchat"
            } else {
                "chat"
            };

            XmppMessageOps::send_message(&sender, conversation, &message.text, msg_type).await
        })
    }

    async fn send_typing(&self, conversation_id: &ConversationId) -> ChannelResult<()> {
        if self.test_mode {
            return Ok(());
        }

        let write_tx = self.write_tx.read().await;
        if let Some(write_tx) = write_tx.as_ref() {
            // Escape the JID before interpolating into a single-quoted XML
            // attribute — a crafted JID must not break out of the stanza.
            let to = conversation_id
                .as_str()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('\'', "&apos;");
            let stanza = format!(
                "<message to='{to}' type='chat'>\
                 <composing xmlns='http://jabber.org/protocol/chatstates'/>\
                 </message>"
            );
            let (ack, _result) = tokio::sync::oneshot::channel();
            let _ = write_tx
                .send((super::queued_write::QueuedWrite::new(stanza), ack))
                .await;
        }
        Ok(())
    }
}

/// Factory for creating XMPP channels
pub struct XmppChannelFactory;

#[async_trait]
impl ChannelFactory for XmppChannelFactory {
    fn channel_type(&self) -> &str {
        "xmpp"
    }

    async fn create(&self, config: serde_json::Value) -> ChannelResult<Box<dyn Channel>> {
        self.create_with_id("xmpp", config).await
    }

    async fn create_with_id(
        &self,
        id: &str,
        config: serde_json::Value,
    ) -> ChannelResult<Box<dyn Channel>> {
        let config: XmppConfig = serde_json::from_value(config)
            .map_err(|e| ChannelError::ConfigError(format!("Invalid XMPP config: {e}")))?;

        config.validate().map_err(ChannelError::ConfigError)?;

        Ok(Box::new(XmppChannel::new(id, config)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::channel::MessageId;

    #[test]
    fn test_channel_capabilities() {
        let caps = XmppChannel::capabilities();
        assert!(!caps.attachments);
        assert!(!caps.images);
        assert!(!caps.audio);
        assert!(!caps.video);
        assert!(!caps.reactions);
        assert!(!caps.replies);
        assert!(!caps.editing);
        assert!(!caps.deletion);
        assert!(caps.typing_indicator);
        // XEP-0184 is unimplemented (no `mark_read` override) — flip back only
        // together with the impl.
        assert!(!caps.read_receipts);
        assert!(!caps.rich_text);
        assert_eq!(caps.max_message_length, 65535);
        assert_eq!(caps.max_attachment_size, 0);
    }

    #[test]
    fn test_channel_creation() {
        let config = XmppConfig {
            jid: "bot@example.com".to_string(),
            password: "secret".to_string(),
            ..Default::default()
        };
        let channel = XmppChannel::new("xmpp-test", config);
        assert_eq!(channel.info().id.as_str(), "xmpp-test");
        assert_eq!(channel.info().channel_type, "xmpp");
        assert_eq!(channel.info().name, "XMPP");
    }

    #[test]
    fn test_channel_initial_status() {
        let config = XmppConfig::default();
        let channel = XmppChannel::new("xmpp", config);
        assert_eq!(channel.status(), ChannelStatus::Disconnected);
    }

    #[test]
    fn test_take_receiver() {
        let config = XmppConfig::default();
        let channel = XmppChannel::new("xmpp", config);

        // Broadcast semantics: every call subscribes a fresh receiver.
        assert!(channel.state().take_receiver().is_some());
        assert!(channel.state().take_receiver().is_some());
    }

    #[tokio::test]
    async fn test_factory_create_valid() {
        let factory = XmppChannelFactory;
        assert_eq!(factory.channel_type(), "xmpp");

        let config = serde_json::json!({
            "jid": "bot@example.com",
            "password": "secret"
        });

        let result = factory.create(config).await;
        assert!(result.is_ok());

        let channel = result.unwrap();
        assert_eq!(channel.info().channel_type, "xmpp");
    }

    #[tokio::test]
    async fn test_factory_create_invalid_config() {
        let factory = XmppChannelFactory;

        // Missing required fields
        let config = serde_json::json!({});
        let result = factory.create(config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_factory_create_missing_password() {
        let factory = XmppChannelFactory;

        let config = serde_json::json!({
            "jid": "bot@example.com"
        });
        let result = factory.create(config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_factory_create_invalid_jid() {
        let factory = XmppChannelFactory;

        let config = serde_json::json!({
            "jid": "no-at-sign",
            "password": "secret"
        });
        let result = factory.create(config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_factory_create_with_all_options() {
        let factory = XmppChannelFactory;

        let config = serde_json::json!({
            "jid": "bot@example.com",
            "password": "secret",
            "server": "xmpp.example.com",
            "port": 5223,
            "muc_rooms": ["room@conference.example.com"],
            "use_tls": false,
            "nick": "mybot"
        });

        let result = factory.create(config).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_factory_create_invalid_muc_room() {
        let factory = XmppChannelFactory;

        let config = serde_json::json!({
            "jid": "bot@example.com",
            "password": "secret",
            "muc_rooms": ["invalid-room"]
        });

        let result = factory.create(config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_start_rejects_unimplemented_tls() {
        let config = XmppConfig {
            jid: "bot@example.com".to_string(),
            password: "secret".to_string(),
            ..Default::default()
        };
        let mut channel = XmppChannel::new("xmpp", config);
        assert!(matches!(
            channel.start().await,
            Err(ChannelError::UnsupportedFeature(_))
        ));
        assert_eq!(channel.status(), ChannelStatus::Disconnected);
    }

    #[tokio::test]
    async fn test_edit_unsupported() {
        let config = XmppConfig::default();
        let channel = XmppChannel::new("xmpp", config);

        let msg_id = MessageId::new("test-msg");
        let conv_id = ConversationId::new("test-conv");
        let result = channel.edit(&conv_id, &msg_id, "new text").await;
        assert!(matches!(result, Err(ChannelError::UnsupportedFeature(_))));
    }

    #[tokio::test]
    async fn test_react_unsupported() {
        let config = XmppConfig::default();
        let channel = XmppChannel::new("xmpp", config);

        let conv_id = ConversationId::new("test-conv");
        let msg_id = MessageId::new("test-msg");
        let result = channel.react(&conv_id, &msg_id, "thumbsup").await;
        assert!(matches!(result, Err(ChannelError::UnsupportedFeature(_))));
    }

    #[tokio::test]
    async fn test_send_without_start() {
        let config = XmppConfig {
            jid: "bot@example.com".to_string(),
            password: "secret".to_string(),
            ..Default::default()
        };
        let channel = XmppChannel::new("xmpp", config);

        let msg = OutboundMessage::text("alice@example.com", "Hello!");

        // Send should fail because adapter is not started
        // (write_tx is None)
        let result = channel.send(msg).await;

        // When compiled without the xmpp feature, it returns UnsupportedFeature
        // When compiled with the xmpp feature, it returns NotConnected
        assert!(result.is_err());
    }
}
