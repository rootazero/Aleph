//! IRC Channel Implementation
//!
//! Integrates with IRC servers using raw TCP and the RFC 2812 text protocol.
//! No external IRC library dependencies — uses `tokio::net::TcpStream` with
//! `tokio::io` buffered I/O directly.
//!
//! # Protocol
//!
//! - **Receiving:** Reads `\r\n`-terminated lines from the TCP stream
//! - **Sending:** `PRIVMSG <target> :<message>\r\n`
//! - **Auth:** NICK/USER registration, optional `NickServ` IDENTIFY
//! - **Keepalive:** PING/PONG automatic response
//!
//! The connection is plaintext: the adapter has no TLS support, so a config
//! that sets `use_tls` is rejected. Run the connection through a TLS tunnel
//! when the transport must be encrypted.
//!
//! Attachments are not part of the protocol and are neither sent nor extracted;
//! an inbound line carries text only.
//!
//! # Usage
//!
//! `Config.channels` is a MAP keyed by instance id, so the table header carries
//! the id and the keys are flat. The `[[channels]]` array-of-tables form this
//! example used until 2026-11-22 does not parse at all — the server refuses to
//! boot with `invalid type: sequence, expected a map`.
//!
//! ```toml
//! [channels.irc]
//! type = "irc"
//! enabled = true
//! server = "irc.libera.chat"
//! port = 6667
//! nick = "alephbot"
//! channels = ["#aleph", "#test"]
//! allowed_users = ["alice"]   # empty = every sender is allowed
//! require_mention = false     # only accept channel messages addressing the bot
//! ```

pub mod config;
pub mod message_ops;

pub use config::IrcConfig;
pub use message_ops::IrcMessageOps;

use crate::gateway::channel::{
    Channel, ChannelCapabilities, ChannelError, ChannelFactory, ChannelId, ChannelInfo,
    ChannelResult, ChannelState, ChannelStatus, MessageId, OutboundMessage, SendOperation,
    SendResult,
};
use crate::sync_primitives::Arc;
use async_trait::async_trait;
use tokio::sync::{mpsc, watch, RwLock};

/// IRC channel implementation using raw TCP (RFC 2812).
pub struct IrcChannel {
    /// Channel information
    info: ChannelInfo,
    /// Configuration
    config: IrcConfig,
    /// Shared mutable state (status + inbound channel)
    channel_state: ChannelState,
    /// Shutdown signal sender
    shutdown_tx: Option<watch::Sender<bool>>,
    /// Write channel for sending raw IRC commands
    write_tx: Arc<RwLock<Option<mpsc::Sender<message_ops::WriteCommand>>>>,
    /// Test mode: skip real TCP connection
    test_mode: bool,
}

impl IrcChannel {
    /// Create a new IRC channel
    pub fn new(id: impl Into<String>, config: IrcConfig) -> Self {
        let info = ChannelInfo {
            id: ChannelId::new(id),
            name: "IRC".to_string(),
            channel_type: "irc".to_string(),
            status: ChannelStatus::Disconnected,
            capabilities: Self::capabilities(),
        };

        Self {
            info,
            config,
            channel_state: ChannelState::new(100),
            shutdown_tx: None,
            write_tx: Arc::new(RwLock::new(None)),
            test_mode: false,
        }
    }

    /// Create an IRC channel for testing (no real TCP connection).
    pub fn for_test(id: impl Into<String>, config: IrcConfig) -> Self {
        let mut channel = Self::new(id, config);
        channel.test_mode = true;
        channel
    }

    /// Get IRC-specific capabilities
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
            typing_indicator: false,
            read_receipts: false,
            rich_text: false, // IRC has minimal formatting (mIRC codes)
            polls: false,
            group_icons: false,
            max_message_length: 400, // Conservative PRIVMSG limit
            max_attachment_size: 0,
            stream_protocol: Default::default(),
        }
    }
}

#[async_trait]
impl Channel for IrcChannel {
    fn info(&self) -> &ChannelInfo {
        &self.info
    }

    fn state(&self) -> &ChannelState {
        &self.channel_state
    }

    async fn start(&mut self) -> ChannelResult<()> {
        // Validate configuration
        self.config.validate().map_err(ChannelError::ConfigError)?;

        if self.config.password.is_some() {
            tracing::warn!(
                "IRC NickServ password will be sent in cleartext: this adapter connects in \
                 plaintext (run the connection through a TLS tunnel to protect it)"
            );
        }

        self.channel_state
            .set_status(ChannelStatus::Connecting)
            .await;
        tracing::info!(
            "Starting IRC channel (server={}, nick={})...",
            self.config.server,
            self.config.nick
        );

        // Create shutdown channel
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        self.shutdown_tx = Some(shutdown_tx);

        // Create write channel for outbound messages
        let (write_cmd_tx, write_cmd_rx) = mpsc::channel::<message_ops::WriteCommand>(64);
        *self.write_tx.write().await = Some(write_cmd_tx);

        if self.test_mode {
            // Test mode: skip TCP connection, mark as connected
            self.channel_state
                .set_status(ChannelStatus::Connected)
                .await;
            return Ok(());
        }

        // Spawn IRC connection loop
        let config = self.config.clone();
        let channel_id = self.info.id.clone();
        let inbound_tx = self.channel_state.sender();
        let status = self.channel_state.status_handle();

        tokio::spawn(async move {
            *status.write().await = ChannelStatus::Connected;

            // Run the loop in an INNER spawn so a panic inside the message ops
            // surfaces as a JoinError here instead of silently leaving the
            // status at Connected forever — previously a panic in the loop
            // aborted this closure before the Disconnected write, and
            // `channels.list` kept reporting the dead channel as up until
            // the stale monitor noticed (5-minute detection window).
            let inner = tokio::spawn(IrcMessageOps::run_irc_loop(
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
        tracing::info!("Stopping IRC channel...");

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
        Box::pin(async move {
            // Fail closed: an IRC line carries text only, so an attachment or
            // button request must error out instead of being dropped.
            if !message.attachments.is_empty() {
                return Err(ChannelError::UnsupportedFeature(
                    "IRC does not support attachments".to_string(),
                ));
            }
            if message.inline_keyboard.is_some() {
                return Err(ChannelError::UnsupportedFeature(
                    "IRC does not support buttons".to_string(),
                ));
            }

            let write_tx = write_tx.read().await;
            let write_tx = write_tx.as_ref().ok_or_else(|| {
                ChannelError::NotConnected(
                    "IRC adapter not started - call start() first".to_string(),
                )
            })?;

            if test_mode {
                // In test mode, verify the channel exists but don't actually send
                let _ = write_tx;
                return Ok(SendResult {
                    message_id: MessageId::new(format!(
                        "irc-sent-{}",
                        chrono::Utc::now().timestamp_millis()
                    )),
                    timestamp: chrono::Utc::now(),
                });
            }

            IrcMessageOps::send_message(write_tx, message.conversation_id.as_str(), &message.text)
                .await
        })
    }
}

/// Factory for creating IRC channels
pub struct IrcChannelFactory;

#[async_trait]
impl ChannelFactory for IrcChannelFactory {
    fn channel_type(&self) -> &str {
        "irc"
    }

    async fn create(&self, config: serde_json::Value) -> ChannelResult<Box<dyn Channel>> {
        self.create_with_id("irc", config).await
    }

    async fn create_with_id(
        &self,
        id: &str,
        config: serde_json::Value,
    ) -> ChannelResult<Box<dyn Channel>> {
        let config: IrcConfig = serde_json::from_value(config)
            .map_err(|e| ChannelError::ConfigError(format!("Invalid IRC config: {e}")))?;

        config.validate().map_err(ChannelError::ConfigError)?;

        Ok(Box::new(IrcChannel::new(id, config)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::channel::{ConversationId, MessageId};

    #[test]
    fn test_channel_capabilities() {
        let caps = IrcChannel::capabilities();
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
        assert!(!caps.rich_text);
        assert_eq!(caps.max_message_length, 400);
        assert_eq!(caps.max_attachment_size, 0);
    }

    #[test]
    fn test_channel_creation() {
        let config = IrcConfig {
            server: "irc.libera.chat".to_string(),
            nick: "alephbot".to_string(),
            channels: vec!["#test".to_string()],
            ..Default::default()
        };
        let channel = IrcChannel::new("irc-test", config);
        assert_eq!(channel.info().id.as_str(), "irc-test");
        assert_eq!(channel.info().channel_type, "irc");
        assert_eq!(channel.info().name, "IRC");
    }

    #[test]
    fn test_channel_initial_status() {
        let config = IrcConfig::default();
        let channel = IrcChannel::new("irc", config);
        assert_eq!(channel.status(), ChannelStatus::Disconnected);
    }

    #[test]
    fn test_take_receiver() {
        let config = IrcConfig::default();
        let channel = IrcChannel::new("irc", config);

        // Broadcast semantics: every call subscribes a fresh receiver.
        assert!(channel.state().take_receiver().is_some());
        assert!(channel.state().take_receiver().is_some());
    }

    #[tokio::test]
    async fn test_factory_create_valid() {
        let factory = IrcChannelFactory;
        assert_eq!(factory.channel_type(), "irc");

        let config = serde_json::json!({
            "server": "irc.libera.chat",
            "nick": "alephbot",
            "channels": ["#test"]
        });

        let result = factory.create(config).await;
        assert!(result.is_ok());

        let channel = result.unwrap();
        assert_eq!(channel.info().channel_type, "irc");
    }

    #[tokio::test]
    async fn test_factory_create_invalid_config() {
        let factory = IrcChannelFactory;

        // Missing required fields
        let config = serde_json::json!({});
        let result = factory.create(config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_factory_create_missing_server() {
        let factory = IrcChannelFactory;

        let config = serde_json::json!({
            "nick": "alephbot",
            "channels": ["#test"]
        });
        let result = factory.create(config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_factory_create_invalid_channel() {
        let factory = IrcChannelFactory;

        let config = serde_json::json!({
            "server": "irc.libera.chat",
            "nick": "alephbot",
            "channels": ["nochanprefix"]
        });
        let result = factory.create(config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_factory_create_with_all_options() {
        let factory = IrcChannelFactory;

        let config = serde_json::json!({
            "server": "irc.libera.chat",
            "port": 6667,
            "nick": "alephbot",
            "password": "secret",
            "channels": ["#aleph", "#test"],
            "use_tls": false,
            "realname": "Aleph IRC Bot"
        });

        let result = factory.create(config).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_factory_create_rejects_tls() {
        let factory = IrcChannelFactory;

        let config = serde_json::json!({
            "server": "irc.libera.chat",
            "nick": "alephbot",
            "channels": ["#aleph"],
            "use_tls": true
        });

        let result = factory.create(config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_start_without_feature() {
        let config = IrcConfig {
            server: "irc.libera.chat".to_string(),
            nick: "alephbot".to_string(),
            channels: vec!["#test".to_string()],
            ..Default::default()
        };
        let _channel = IrcChannel::new("irc", config);

        // Without the irc feature, start should return UnsupportedFeature.
        // When the irc feature IS enabled, start() requires a live IRC server
        // which cannot be tested in unit tests, so this test only validates
        // construction succeeds.
    }

    #[tokio::test]
    async fn test_send_typing_unsupported() {
        let config = IrcConfig::default();
        let channel = IrcChannel::new("irc", config);

        let conv_id = ConversationId::new("#test");
        let result = channel.send_typing(&conv_id).await;
        assert!(matches!(result, Err(ChannelError::UnsupportedFeature(_))));
    }

    #[tokio::test]
    async fn test_edit_unsupported() {
        let config = IrcConfig::default();
        let channel = IrcChannel::new("irc", config);

        let msg_id = MessageId::new("test-msg");
        let conv_id = ConversationId::new("test-conv");
        let result = channel.edit(&conv_id, &msg_id, "new text").await;
        assert!(matches!(result, Err(ChannelError::UnsupportedFeature(_))));
    }

    #[tokio::test]
    async fn test_react_unsupported() {
        let config = IrcConfig::default();
        let channel = IrcChannel::new("irc", config);

        let conv_id = ConversationId::new("test-conv");
        let msg_id = MessageId::new("test-msg");
        let result = channel.react(&conv_id, &msg_id, "thumbsup").await;
        assert!(matches!(result, Err(ChannelError::UnsupportedFeature(_))));
    }
}
