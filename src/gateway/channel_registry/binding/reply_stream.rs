use async_trait::async_trait;

use super::super::ChannelRegistration;
use super::ingress::IngressReceipt;
use super::{
    lock_runtime, ActiveWorkRelease, BoundObservation, ChannelBindingError, ChannelRegistry,
};
use crate::gateway::channel::{ChannelError, ChannelId};
use crate::sync_primitives::Arc;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BoundReplyTarget {
    pub channel_id: ChannelId,
    pub conversation_id: String,
    pub reply_to: Option<String>,
    pub inbound_message_id: Option<String>,
}

impl From<&crate::gateway::inbound_context::ReplyRoute> for BoundReplyTarget {
    fn from(route: &crate::gateway::inbound_context::ReplyRoute) -> Self {
        Self {
            channel_id: route.channel_id.clone(),
            conversation_id: route.conversation_id.as_str().to_owned(),
            reply_to: route.reply_to.as_ref().map(|id| id.as_str().to_owned()),
            inbound_message_id: route
                .inbound_message_id
                .as_ref()
                .map(|id| id.as_str().to_owned()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamTextOutcome {
    CardAbsent,
    CardConfirmed,
    CardIncomplete,
    UnknownOutcome,
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamCleanupOutcome {
    Complete,
    Failed,
    NotRequired,
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamSettlement {
    pub text: StreamTextOutcome,
    pub cleanup: StreamCleanupOutcome,
}

/// Provider-facing transport port; IDs remain opaque to Gateway Core.
#[async_trait]
pub(crate) trait ReplyStreamTransport: Send + Sync {
    /// Reserve a stream. Platform writes begin with snapshots or settlement.
    async fn open(&self, id: &str, target: BoundReplyTarget) -> Result<(), ChannelError>;
    async fn snapshot(&self, id: &str, text: String) -> Result<(), ChannelError>;
    async fn settle(&self, id: &str, text: String) -> StreamSettlement;
}

pub(crate) struct BoundReplyStream {
    id: String,
    source: std::sync::Weak<ChannelRegistry>,
    observation: BoundObservation,
    receipt: Option<IngressReceipt>,
    target: BoundReplyTarget,
}

impl BoundObservation {
    pub(crate) fn supports_reply_stream(&self) -> bool {
        matches!(
            &self.capture.entry.registration,
            ChannelRegistration::Bound(bound) if bound.contract.reply_stream.is_some()
        )
    }
}

// A stream may have opened before the first Shell call. Resolve the
// restriction on every update, including final settlement.
async fn submit_reply<T>(
    receipt: Option<&IngressReceipt>,
    operation: impl std::future::Future<Output = T>,
) -> Option<T> {
    match receipt.and_then(IngressReceipt::shell_delivery) {
        Some(delivery) => delivery.run(operation).await,
        None => Some(operation.await),
    }
}

impl BoundReplyStream {
    async fn admit(
        &self,
    ) -> Result<Option<(Arc<dyn ReplyStreamTransport>, ActiveWorkRelease)>, ChannelError> {
        let source = self
            .source
            .upgrade()
            .ok_or_else(|| ChannelError::NotConnected("channel registry was dropped".into()))?;
        source
            .admit_reply_stream(&self.observation, self.receipt.as_ref(), &self.target)
            .await
    }

    pub(crate) async fn snapshot(&self, text: String) -> Result<(), ChannelError> {
        let (transport, _work) = self
            .admit()
            .await?
            .ok_or_else(|| ChannelError::UnsupportedFeature("bound reply stream".into()))?;
        submit_reply(self.receipt.as_ref(), transport.snapshot(&self.id, text))
            .await
            .unwrap_or(Err(ChannelError::DeliveryIndeterminate))
    }

    pub(crate) async fn settle(self, final_text: String) -> StreamSettlement {
        let (transport, _work) = match self.admit().await {
            Ok(Some(admission)) => admission,
            Err(ChannelError::Busy(_)) => {
                return StreamSettlement {
                    text: StreamTextOutcome::UnknownOutcome,
                    cleanup: StreamCleanupOutcome::Failed,
                };
            }
            _ => {
                return StreamSettlement {
                    text: StreamTextOutcome::Stale,
                    cleanup: StreamCleanupOutcome::Stale,
                };
            }
        };
        submit_reply(
            self.receipt.as_ref(),
            transport.settle(&self.id, final_text),
        )
        .await
        .unwrap_or(StreamSettlement {
            text: StreamTextOutcome::UnknownOutcome,
            cleanup: StreamCleanupOutcome::Failed,
        })
    }
}

fn admission_error(error: ChannelBindingError) -> ChannelError {
    match error {
        ChannelBindingError::Busy => ChannelError::Busy(error.to_string()),
        _ => ChannelError::NotConnected(error.to_string()),
    }
}

impl ChannelRegistry {
    async fn admit_reply_stream(
        &self,
        observation: &BoundObservation,
        receipt: Option<&IngressReceipt>,
        target: &BoundReplyTarget,
    ) -> Result<Option<(Arc<dyn ReplyStreamTransport>, ActiveWorkRelease)>, ChannelError> {
        let _lifecycle = self.lifecycle_sync.lock().await;
        self.ensure_channel_admission_open()
            .map_err(admission_error)?;
        if target.channel_id.as_str() != observation.capture.descriptor.id.name {
            return Err(ChannelError::ConfigError(
                "bound reply channel does not match capture".into(),
            ));
        }
        let entry = self
            .channels
            .read()
            .await
            .get(&target.channel_id)
            .cloned()
            .ok_or_else(|| admission_error(ChannelBindingError::NotFound))?;
        let saved = self.lock_feishu_saved_config(&entry).await;
        self.validate_bound_capture(&observation.capture, &entry)
            .map_err(admission_error)?;
        let ChannelRegistration::Bound(bound) = &entry.registration else {
            unreachable!();
        };
        if observation.visibility != bound.descriptor.visibility {
            return Err(admission_error(ChannelBindingError::WrongVisibility));
        }
        let Some(transport) = &bound.contract.reply_stream else {
            return Ok(None);
        };
        if target.conversation_id.trim().is_empty()
            || target
                .reply_to
                .as_deref()
                .is_some_and(|id| id.trim().is_empty())
            || target
                .inbound_message_id
                .as_deref()
                .is_some_and(|id| id.trim().is_empty())
        {
            return Err(ChannelError::ConfigError(
                "invalid bound reply route".into(),
            ));
        }
        if target.reply_to.is_some() && !bound.capabilities.replies {
            return Err(ChannelError::UnsupportedFeature("threaded replies".into()));
        }
        let work = self
            .with_current_feishu_policy(&entry, &target.channel_id, saved.as_deref(), || {
                bound
                    .ownership
                    .with_current_binding(
                        &bound.descriptor.id,
                        &observation.visibility,
                        observation.owner_generation,
                        &bound.contract.owner,
                        &bound.contract.lifetime,
                        || {
                            bound.provider.with_call_admission(
                                observation.capture.provider_generation,
                                || {
                                    let (mut runtime, poisoned) = lock_runtime(&entry);
                                    if poisoned || runtime.active_work >= 32 {
                                        return Err(ChannelBindingError::Busy);
                                    }
                                    if runtime.retiring {
                                        return Err(ChannelBindingError::Retiring);
                                    }
                                    let _approval = receipt
                                        .map(|receipt| {
                                            receipt
                                                .effect_permit()
                                                .ok_or(ChannelBindingError::UnprovedDestination)
                                        })
                                        .transpose()?;
                                    runtime.active_work += 1;
                                    Ok(ActiveWorkRelease::new(entry.clone()))
                                },
                            )
                        },
                    )
                    .map_err(|error| admission_error(error.into()))?
                    .map_err(|error| admission_error(error.into()))?
                    .map_err(admission_error)
            })
            .map_err(admission_error)??;
        Ok(Some((transport.clone(), work)))
    }

    pub(crate) async fn open_receipt_reply_stream(
        self: &Arc<Self>,
        receipt: IngressReceipt,
    ) -> Result<Option<BoundReplyStream>, ChannelError> {
        use crate::gateway::inbound_router::BoundRoute;
        let (BoundRoute::Authorized(context) | BoundRoute::Pairing(context)) =
            receipt.route.as_ref();
        let target = BoundReplyTarget::from(&context.reply_route);
        self.open_reply_stream(receipt.observation.clone(), Some(receipt), target)
            .await
    }

    #[cfg(test)]
    pub(crate) async fn open_bound_reply_stream(
        self: &Arc<Self>,
        observation: BoundObservation,
        target: BoundReplyTarget,
    ) -> Result<Option<BoundReplyStream>, ChannelError> {
        self.open_reply_stream(observation, None, target).await
    }

    async fn open_reply_stream(
        self: &Arc<Self>,
        observation: BoundObservation,
        receipt: Option<IngressReceipt>,
        target: BoundReplyTarget,
    ) -> Result<Option<BoundReplyStream>, ChannelError> {
        let Some((transport, _work)) = self
            .admit_reply_stream(&observation, receipt.as_ref(), &target)
            .await?
        else {
            return Ok(None);
        };
        let id = uuid::Uuid::new_v4().to_string();
        submit_reply(receipt.as_ref(), transport.open(&id, target.clone()))
            .await
            .ok_or(ChannelError::DeliveryIndeterminate)??;
        Ok(Some(BoundReplyStream {
            id,
            source: Arc::downgrade(self),
            observation,
            receipt,
            target,
        }))
    }
}
