use tokio::sync::Mutex;
use tracing::warn;

use super::super::sanitize::sanitize_llm_output;
use super::ReplyEmitter;
use crate::gateway::channel::{ChannelError, OutboundMessage};
#[cfg(test)]
use crate::gateway::channel_registry::QueueDisposition;
use crate::gateway::channel_registry::binding::ingress::IngressReceipt;
use crate::gateway::channel_registry::binding::reply_stream::{
    BoundReplyStream, StreamCleanupOutcome, StreamSettlement, StreamTextOutcome,
};
#[cfg(test)]
use crate::gateway::channel_registry::binding::{BoundObservation, reply_stream::BoundReplyTarget};
use crate::gateway::channel_registry::{BoundSendMode, SendReport};
use crate::gateway::event_emitter::EventEmitError;
use crate::sync_primitives::Ordering;

pub(in crate::gateway::reply_emitter) struct BoundReplyDelivery {
    source: BoundReplySource,
    stream: Mutex<StreamState>,
}

enum BoundReplySource {
    Receipt(IngressReceipt),
    #[cfg(test)]
    Observation(BoundObservation),
}

#[derive(Default)]
enum StreamState {
    #[default]
    Pending,
    Active(BoundReplyStream),
    Ordinary,
    Rejected(ChannelError),
    Uncertain,
}

impl ReplyEmitter {
    fn with_bound_reply(mut self, source: BoundReplySource) -> Self {
        let observation = match &source {
            BoundReplySource::Receipt(receipt) => &receipt.observation,
            #[cfg(test)]
            BoundReplySource::Observation(observation) => observation,
        };
        self.config.stream_enabled &= observation.supports_reply_stream();
        self.bound_reply = Some(BoundReplyDelivery {
            source,
            stream: Mutex::new(StreamState::Pending),
        });
        self
    }

    #[cfg(test)]
    pub(crate) fn with_bound_observation(self, observation: BoundObservation) -> Self {
        self.with_bound_reply(BoundReplySource::Observation(observation))
    }

    pub(crate) fn with_ingress_receipt(self, receipt: IngressReceipt) -> Self {
        self.with_bound_reply(BoundReplySource::Receipt(receipt))
    }

    pub(super) async fn send_reply_reported(&self, message: OutboundMessage) -> SendReport {
        let Some(bound) = &self.bound_reply else {
            return self
                .channel_registry
                .send_reported(&self.route.channel_id, message)
                .await;
        };
        match &bound.source {
            BoundReplySource::Receipt(receipt) => {
                let mode = if self.bound_stream_selected() {
                    BoundSendMode::Settlement
                } else {
                    BoundSendMode::Ordinary
                };
                self.channel_registry
                    .send_receipt_reported(&self.route.channel_id, message, receipt.clone(), mode)
                    .await
            }
            #[cfg(test)]
            BoundReplySource::Observation(observation) => {
                let result = self
                    .channel_registry
                    .send_bound_reply_once(&self.route.channel_id, observation, message)
                    .await;
                let queue = if result.is_ok() {
                    QueueDisposition::Delivered
                } else {
                    QueueDisposition::NotQueueable
                };
                SendReport {
                    result,
                    queue,
                    policy: None,
                }
            }
        }
    }

    pub(super) fn bound_stream_selected(&self) -> bool {
        self.bound_reply.is_some() && self.config.stream_enabled
    }

    pub(super) async fn push_bound_snapshot(&self, delta: &str) {
        let Some(bound) = &self.bound_reply else {
            return;
        };
        if delta.is_empty() || self.run_complete_handled.load(Ordering::SeqCst) {
            return;
        }
        let mut stream = bound.stream.lock().await;
        let text = {
            let mut buffer = self.buffer.lock().await;
            if self.run_complete_handled.load(Ordering::SeqCst) {
                return;
            }
            buffer.push_str(delta);
            sanitize_llm_output(&buffer).into_owned()
        };
        if text.is_empty() || self.should_voice().await {
            return;
        }
        if matches!(*stream, StreamState::Pending) {
            let opened = match &bound.source {
                BoundReplySource::Receipt(receipt) => {
                    self.channel_registry
                        .open_receipt_reply_stream(receipt.clone())
                        .await
                }
                #[cfg(test)]
                BoundReplySource::Observation(observation) => {
                    self.channel_registry
                        .open_bound_reply_stream(
                            observation.clone(),
                            BoundReplyTarget::from(&self.route),
                        )
                        .await
                }
            };
            *stream = match opened {
                Ok(Some(handle)) => StreamState::Active(handle),
                Ok(None) => StreamState::Ordinary,
                Err(error) => {
                    warn!(run_id = %self.run_id, %error, "Bound reply stream open failed");
                    match error {
                        ChannelError::DeliveryIndeterminate => StreamState::Uncertain,
                        ChannelError::ConfigError(_) | ChannelError::UnsupportedFeature(_) => {
                            StreamState::Rejected(error)
                        }
                        _ => StreamState::Ordinary,
                    }
                }
            };
        }
        if let StreamState::Active(handle) = &*stream {
            if let Err(error) = handle.snapshot(text).await {
                // The transport holds the write outcome. Settlement must decide custody.
                warn!(run_id = %self.run_id, %error, "Bound reply snapshot failed");
            }
        }
    }

    pub(super) async fn settle_bound_reply(
        &self,
        text: &str,
        reasoning: Option<&str>,
    ) -> Result<(), EventEmitError> {
        let bound = self
            .bound_reply
            .as_ref()
            .expect("selected bound stream has its receipt");
        let stream = std::mem::replace(&mut *bound.stream.lock().await, StreamState::Ordinary);
        let clean_text = sanitize_llm_output(text);
        let settlement = match stream {
            StreamState::Pending | StreamState::Ordinary => {
                if !clean_text.is_empty() && self.should_voice().await {
                    let voice_delivery = self.send_as_voice(&clean_text).await;
                    self.deliver_run_media().await;
                    return voice_delivery.map_err(EventEmitError::from);
                }
                StreamSettlement {
                    text: StreamTextOutcome::CardAbsent,
                    cleanup: StreamCleanupOutcome::NotRequired,
                }
            }
            StreamState::Active(handle) => {
                handle
                    .settle(self.mark_side_answer(&clean_text).into_owned())
                    .await
            }
            StreamState::Rejected(error) => {
                self.deliver_run_media().await;
                return Err(error.into());
            }
            StreamState::Uncertain => StreamSettlement {
                text: StreamTextOutcome::UnknownOutcome,
                cleanup: StreamCleanupOutcome::NotRequired,
            },
        };
        if settlement.cleanup == StreamCleanupOutcome::Failed {
            warn!(run_id = %self.run_id, outcome = ?settlement.text, "Bound reply card cleanup failed");
        }
        let result = match settlement.text {
            StreamTextOutcome::CardAbsent | StreamTextOutcome::CardIncomplete
                if !clean_text.is_empty() =>
            {
                let mut message = OutboundMessage::text(
                    self.route.conversation_id.as_str(),
                    self.mark_side_answer(&clean_text).as_ref(),
                );
                message.reply_to = self.route.reply_to.clone();
                if let Some(reasoning) = reasoning.filter(|reasoning| !reasoning.is_empty()) {
                    message
                        .metadata
                        .insert("reasoning".into(), reasoning.into());
                }
                self.send_reply_reported(message).await.result.map(|_| ())
            }
            StreamTextOutcome::CardAbsent
            | StreamTextOutcome::CardIncomplete
            | StreamTextOutcome::CardConfirmed => Ok(()),
            StreamTextOutcome::UnknownOutcome => Err(ChannelError::DeliveryIndeterminate),
            StreamTextOutcome::Stale => Err(ChannelError::NotConnected(
                "bound reply stream generation retired".into(),
            )),
        };
        if result.is_ok() && !clean_text.is_empty() {
            self.has_sent.store(true, Ordering::SeqCst);
        }
        // Independent media has the original receipt, including when card text is uncertain.
        self.deliver_run_media().await;
        if let Err(error) = &result {
            warn!(run_id = %self.run_id, channel = %self.route.channel_id, %error, "Bound reply settlement delivery failed");
        }
        result.map_err(EventEmitError::from)
    }
}
