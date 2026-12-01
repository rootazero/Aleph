use super::{ChannelBindingError, ChannelInitialState, LifecycleResult};
use crate::capability::ownership::OwnerGeneration;
use crate::capability::provider::ProviderState;
use crate::gateway::channel::{ChannelError, ChannelId, ChannelResult};
use crate::gateway::channel_registry::{
    ChannelRegistration, ChannelRegistrationEntry, ChannelRegistry,
};
use crate::gateway::interfaces::webhook::WebhookChannel;
use crate::sync_primitives::Arc;

struct ExpectedGeneration {
    entry: Arc<ChannelRegistrationEntry>,
    provider: u64,
    owner: OwnerGeneration,
    state: ProviderState,
}

impl ChannelRegistry {
    pub(crate) async fn refresh_webhook_providers(self: &Arc<Self>) -> Vec<(ChannelId, String)> {
        // A disconnected config.reload caller does not cancel retirement or rollback.
        let registry = self.clone();
        match tokio::spawn(async move {
            let _publication = registry.source_publication_sync.lock().await;
            let mut ids: Vec<_> = registry.channels.read().await.keys().cloned().collect();
            ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            let mut failures = Vec::new();
            for id in ids {
                if let Err(error) = registry.refresh_webhook(&id).await {
                    failures.push((id, error.to_string()));
                }
            }
            failures
        })
        .await
        {
            Ok(failures) => failures,
            Err(error) => vec![(ChannelId::new("webhook"), error.to_string())],
        }
    }

    async fn refresh_webhook(self: &Arc<Self>, id: &ChannelId) -> ChannelResult<()> {
        let expected = {
            let _lifecycle = self.lifecycle_sync.lock().await;
            self.ensure_channel_admission_open()
                .map_err(lifecycle_error)?;
            let entries = self.channels.read().await;
            let Some(entry) = entries.get(id) else {
                return Ok(());
            };
            let ChannelRegistration::Bound(bound) = &entry.registration else {
                return Ok(());
            };
            let (state, provider) = bound.provider.snapshot();
            if state != ProviderState::Ready {
                return Ok(());
            }
            let Some(owner) = bound
                .ownership
                .generation(&bound.descriptor.id, &bound.descriptor.visibility)
            else {
                return Ok(());
            };
            ExpectedGeneration {
                entry: entry.clone(),
                provider,
                owner,
                state,
            }
        };
        let (config, artifact) = {
            let adapter = expected.entry.channel.read().await;
            let Some(webhook) = adapter
                .as_any()
                .and_then(|value| value.downcast_ref::<WebhookChannel>())
            else {
                return Ok(());
            };
            let Some(artifact) = webhook.running_artifact() else {
                return Ok(());
            };
            (webhook.config().clone(), artifact)
        };
        let Some(mut candidate) =
            WebhookChannel::prepare(id, config.clone(), &artifact, false).await?
        else {
            return Ok(());
        };
        let _route = match self.webhook_mounts.reserve(&config.path, id).await {
            Ok(route) => route,
            Err(error) => {
                candidate.discard_preflight().await?;
                return Err(error);
            }
        };
        let Some((generation, start)) = self.promote_webhook(id, expected, candidate).await? else {
            return Ok(());
        };
        let start_error = match start.await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => lifecycle_error(error),
            Err(error) => return Err(ChannelError::Internal(error.to_string())),
        };
        // The fallback may only replace this failed generation and receives the
        // exact configuration already authorized on the incumbent entry.
        let Some(fallback) = WebhookChannel::prepare(id, config, &artifact, true).await? else {
            return Err(start_error);
        };
        if let Some((_, start)) = self.promote_webhook(id, generation, fallback).await? {
            start
                .await
                .map_err(|error| ChannelError::Internal(error.to_string()))?
                .map_err(lifecycle_error)?;
        }
        Err(start_error)
    }

    async fn promote_webhook(
        self: &Arc<Self>,
        id: &ChannelId,
        expected: ExpectedGeneration,
        mut candidate: WebhookChannel,
    ) -> ChannelResult<Option<(ExpectedGeneration, LifecycleResult)>> {
        let retirement = async {
            let _lifecycle = self.lifecycle_sync.lock().await;
            let current = self.channels.read().await.get(id).cloned();
            // A manual stop, owner rotation, or crash during preflight wins.
            if self.ensure_channel_admission_open().is_ok()
                && current
                    .as_ref()
                    .is_some_and(|entry| Arc::ptr_eq(entry, &expected.entry))
                && self.matches_webhook_generation(&expected)
            {
                self.next_bound_revision()
                    .and_then(|_| self.next_bound_descriptor_revision())
                    .map_err(lifecycle_error)?;
                let incumbent = self
                    .begin_bound_retirement_locked(id)
                    .await
                    .map_err(lifecycle_error)?;
                self.spawn_bound_retirement(&incumbent)
                    .map_err(lifecycle_error)
                    .map(Some)
            } else {
                Ok(None)
            }
        }
        .await;
        let (receiver, marker) = match retirement {
            Ok(Some(retirement)) => retirement,
            outcome => {
                candidate.discard_preflight().await?;
                return outcome.map(|_| None);
            }
        };
        if let Err(error) = self.await_bound_retirement(&expected.entry, receiver).await {
            candidate.discard_preflight().await?;
            return Err(lifecycle_error(error));
        }
        let _lifecycle = self.lifecycle_sync.lock().await;
        let ChannelRegistration::Bound(previous) = &expected.entry.registration else {
            unreachable!()
        };
        if self.ensure_channel_admission_open().is_err()
            || previous
                .ownership
                .generation(&previous.descriptor.id, &previous.descriptor.visibility)
                != Some(expected.owner)
        {
            {
                let mut runtime = expected.entry.runtime.lock().unwrap();
                runtime.operation = None;
                runtime.retiring = false;
            }
            drop(_lifecycle);
            candidate.discard_preflight().await?;
            return Ok(None);
        }
        let entry = self
            .prepare_bound_entry(
                Box::new(candidate),
                previous.contract.clone(),
                previous.ownership.clone(),
                ChannelInitialState::Cold,
                self.next_bound_revision().map_err(lifecycle_error)?,
                self.next_bound_descriptor_revision()
                    .map_err(lifecycle_error)?,
            )
            .map_err(lifecycle_error)?;
        self.commit_bound_replacement_locked(id, expected.entry.clone(), marker, entry)
            .await
            .map_err(lifecycle_error)?;
        let (entry, marker, provider) = self
            .admit_bound_start(id, None)
            .await
            .map_err(lifecycle_error)?;
        let start = self.spawn_bound_start(id, &entry, marker, provider);
        let failed = ExpectedGeneration {
            entry,
            provider,
            owner: expected.owner,
            state: ProviderState::Failed,
        };
        Ok(Some((failed, start)))
    }

    fn matches_webhook_generation(&self, expected: &ExpectedGeneration) -> bool {
        let ChannelRegistration::Bound(bound) = &expected.entry.registration else {
            return false;
        };
        bound.provider.snapshot() == (expected.state, expected.provider)
            && bound
                .ownership
                .generation(&bound.descriptor.id, &bound.descriptor.visibility)
                == Some(expected.owner)
    }
}

fn lifecycle_error(error: ChannelBindingError) -> ChannelError {
    ChannelError::Internal(error.to_string())
}
