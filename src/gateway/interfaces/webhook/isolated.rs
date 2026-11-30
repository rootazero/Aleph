use aleph_webhook_provider_ipc::{WebhookReply, WebhookRequest};
use async_trait::async_trait;
use axum::{body::Bytes, http::HeaderMap};
use tokio::sync::watch;

use crate::gateway::channel::{
    Channel, ChannelError, ChannelId, ChannelInfo, ChannelResult, ChannelState, ChannelStatus,
    InboundMessage, OutboundMessage, SendOperation,
};
use crate::gateway::webhook_receiver::{WebhookHandler, WebhookReceiver};
use crate::sync_primitives::Arc;

use super::process::{resolve_artifact, Connection, Process, WebhookArtifact};
use super::{delivery_hint, webhook_capabilities, WebhookChannelConfig};

/// Core proxy for one Generic Webhook instance. The HTTP listener, signature
/// admission and sender policy stay in Gateway. Transport runs in the child.
pub struct WebhookChannel {
    info: ChannelInfo,
    config: WebhookChannelConfig,
    state: ChannelState,
    process: Option<Process>,
    prepared: Option<Process>,
    handler: Option<Arc<Receiver>>,
}

impl WebhookChannel {
    pub fn new(id: impl Into<String>, config: WebhookChannelConfig) -> Self {
        Self {
            info: ChannelInfo {
                id: ChannelId::new(id),
                name: "Webhook".into(),
                channel_type: "webhook".into(),
                status: ChannelStatus::Disconnected,
                capabilities: webhook_capabilities(),
            },
            config,
            state: ChannelState::new(100),
            process: None,
            prepared: None,
            handler: None,
        }
    }

    pub(crate) fn running_artifact(&self) -> Option<WebhookArtifact> {
        self.process
            .as_ref()
            .map(|process| process.artifact.clone())
    }

    pub(crate) fn config(&self) -> &WebhookChannelConfig {
        &self.config
    }

    pub(crate) async fn prepare(
        id: &ChannelId,
        config: WebhookChannelConfig,
        incumbent: &WebhookArtifact,
        fallback: bool,
    ) -> ChannelResult<Option<Self>> {
        config.validate().map_err(ChannelError::ConfigError)?;
        let revision = fallback.then(|| incumbent.revision.clone());
        let artifact = resolve_artifact(revision).await?;
        let same_bytes =
            artifact.revision == incumbent.revision && artifact.digest == incumbent.digest;
        if fallback && !same_bytes {
            return Err(ChannelError::ConfigError(
                "Previous Webhook artifact no longer matches its verified revision and digest"
                    .into(),
            ));
        }
        if !fallback && same_bytes {
            return Ok(None);
        }
        let mut channel = Self::new(id.as_str(), config);
        channel.prepared = Some(Process::spawn(artifact).await?);
        Ok(Some(channel))
    }

    pub(crate) async fn discard_preflight(&mut self) -> ChannelResult<()> {
        if let Some(process) = &mut self.prepared {
            process.stop().await?;
        }
        self.prepared = None;
        Ok(())
    }
}

#[async_trait]
impl Channel for WebhookChannel {
    fn info(&self) -> &ChannelInfo {
        &self.info
    }

    fn state(&self) -> &ChannelState {
        &self.state
    }

    fn as_any(&self) -> Option<&(dyn std::any::Any + Send + Sync)> {
        Some(self)
    }

    async fn start(&mut self) -> ChannelResult<()> {
        self.config.validate().map_err(ChannelError::ConfigError)?;
        self.state.set_status(ChannelStatus::Connecting).await;
        if let Err(error) = self.activate().await {
            self.state.set_status(ChannelStatus::Error).await;
            return Err(error);
        }
        self.state.set_status(ChannelStatus::Connected).await;
        Ok(())
    }

    async fn stop(&mut self) -> ChannelResult<()> {
        self.handler = None;
        self.discard_preflight().await?;
        if let Some(process) = &mut self.process {
            process.stop().await?;
        }
        self.process = None;
        self.state.set_status(ChannelStatus::Disconnected).await;
        Ok(())
    }

    fn webhook_handler(&self) -> Option<Arc<dyn WebhookHandler>> {
        self.handler
            .clone()
            .map(|handler| handler as Arc<dyn WebhookHandler>)
    }

    fn transport_exit(&self) -> Option<watch::Receiver<bool>> {
        self.process
            .as_ref()
            .map(|process| process.connection.exited())
    }

    fn send(&self, message: OutboundMessage) -> SendOperation {
        let connection = self
            .process
            .as_ref()
            .map(|process| process.connection.clone());
        Box::pin(async move {
            if !message.attachments.is_empty() {
                return Err(ChannelError::UnsupportedFeature(
                    "Webhook does not support attachments".into(),
                ));
            }
            if message.inline_keyboard.is_some() {
                return Err(ChannelError::UnsupportedFeature(
                    "Webhook does not support buttons".into(),
                ));
            }
            let connection = connection
                .ok_or_else(|| ChannelError::NotConnected("Webhook is stopped".into()))?;
            match connection
                .request(WebhookRequest::Send {
                    message: Box::new(message),
                })
                .await?
            {
                WebhookReply::Delivery { result } => Ok(result),
                _ => Err(ChannelError::DeliveryIndeterminate),
            }
        })
    }
}

impl WebhookChannel {
    async fn activate(&mut self) -> ChannelResult<()> {
        if self.process.is_some() {
            return Err(ChannelError::Busy(
                "Previous Webhook process still belongs to this channel".into(),
            ));
        }
        self.process = Some(match self.prepared.take() {
            Some(process) => process,
            None => Process::spawn(resolve_artifact(None).await?).await?,
        });
        let process = self
            .process
            .as_ref()
            .expect("Webhook process installed above");
        let connection = process.connection.clone();
        let activated = connection
            .request(WebhookRequest::Activate {
                callback_url: self.config.callback_url.clone(),
                secret: self.config.secret.clone(),
            })
            .await;
        match activated {
            Ok(WebhookReply::Ready) => {}
            outcome => {
                self.stop().await?;
                return Err(outcome.err().unwrap_or_else(|| {
                    ChannelError::Internal("Invalid Webhook activation reply".into())
                }));
            }
        }
        self.handler = Some(Arc::new(Receiver {
            channel: self.info.id.clone(),
            path: self.config.path.clone(),
            secret: self.config.secret.clone(),
            allowed_senders: self.config.allowed_senders.clone(),
            connection,
        }));
        Ok(())
    }
}

struct Receiver {
    channel: ChannelId,
    path: String,
    secret: String,
    allowed_senders: Vec<String>,
    connection: Connection,
}

#[async_trait]
impl WebhookHandler for Receiver {
    fn path(&self) -> &str {
        &self.path
    }

    fn verify(&self, headers: &HeaderMap, body: &[u8]) -> bool {
        let signature = headers
            .get("x-webhook-signature")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        WebhookReceiver::verify_signature(&self.secret, body, signature)
    }

    async fn handle(&self, headers: &HeaderMap, body: Bytes) -> ChannelResult<Vec<InboundMessage>> {
        let reply = self
            .connection
            .request(WebhookRequest::ParseInbound {
                body: body.to_vec(),
                delivery_hint: delivery_hint(headers),
            })
            .await?;
        let WebhookReply::Parsed { mut messages } = reply else {
            return Err(ChannelError::ReceiveFailed(
                "Invalid Webhook inbound reply".into(),
            ));
        };
        messages.retain(|message| {
            self.allowed_senders.is_empty()
                || self
                    .allowed_senders
                    .iter()
                    .any(|sender| sender == message.sender_id.as_str())
        });
        for message in &mut messages {
            message.channel_id = self.channel.clone();
        }
        Ok(messages)
    }
}
