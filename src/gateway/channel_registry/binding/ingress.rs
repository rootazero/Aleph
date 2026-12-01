//! Acknowledged ingress custody. The registry source gate serializes each
//! admission with publication, lifecycle and ingress intent changes.
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Weak;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{BoundObservation, ChannelRegistry};
use crate::gateway::channel::{ChannelId, InboundMessage};
use crate::gateway::inbound_router::{BoundRoute, InboundMessageRouter};
use crate::sync_primitives::Arc;

const INBOX_CAPACITY: usize = 1000;
const DEDUP_CAPACITY: usize = 1000;
const DEDUP_WINDOW: Duration = Duration::from_secs(300);

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SelectedIngressAccount(pub(crate) String);

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct IngressRouteCompatibility(pub(crate) String);

/// Published by Core from resolved configuration. These values must never
/// contain credential material or be taken from a provider event.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct BoundIngressAuthority {
    pub(crate) account: SelectedIngressAccount,
    pub(crate) route: IngressRouteCompatibility,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IngressAdmission {
    Accepted,
    AlreadyAccepted,
    Ignored,
    Retryable,
    Stale,
}

#[derive(Clone)]
pub(crate) struct IngressReceipt {
    pub(crate) observation: BoundObservation,
    pub(super) lineage: uuid::Uuid,
    pub(crate) cancellation: CancellationToken,
    pub(crate) route: Arc<BoundRoute>,
    pub(crate) policy: Arc<crate::gateway::inbound_router::ChannelConfig>,
    pub(crate) authority: BoundIngressAuthority,
}

impl IngressReceipt {
    pub(in crate::gateway::channel_registry) fn run_origin(&self) -> super::BoundRunOrigin {
        super::BoundRunOrigin {
            lineage: self.lineage,
            entry_revision: self.observation.capture.entry_revision,
            provider_generation: self.observation.capture.provider_generation,
            owner_generation: self.observation.owner_generation.0,
        }
    }

    pub(crate) fn is_live(&self) -> bool {
        if self.cancellation.is_cancelled() {
            return false;
        }
        let super::super::ChannelRegistration::Bound(bound) =
            &self.observation.capture.entry.registration
        else {
            return false;
        };
        if bound
            .ownership
            .generation(&bound.descriptor.id, &self.observation.visibility)
            != Some(self.observation.owner_generation)
        {
            self.cancellation.cancel();
        }
        !self.cancellation.is_cancelled()
    }
}

impl std::fmt::Debug for IngressReceipt {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IngressReceipt")
            .finish_non_exhaustive()
    }
}

pub(crate) struct AcceptedBoundIngress {
    pub(crate) message: InboundMessage,
    pub(crate) receipt: IngressReceipt,
}

struct Lineage {
    nonce: uuid::Uuid,
    authority: BoundIngressAuthority,
    cancellation: CancellationToken,
    dedup: VecDeque<(String, Instant)>,
}

impl Drop for Lineage {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

#[derive(Default)]
pub(in crate::gateway::channel_registry) struct IngressState {
    inbox: Option<(
        Weak<InboundMessageRouter>,
        mpsc::Sender<AcceptedBoundIngress>,
    )>,
    lineages: HashMap<ChannelId, Lineage>,
    blocked: HashSet<ChannelId>,
}

impl IngressState {
    pub(super) fn is_current(&self, id: &ChannelId, nonce: uuid::Uuid) -> bool {
        self.lineages
            .get(id)
            .is_some_and(|lineage| lineage.nonce == nonce && !lineage.cancellation.is_cancelled())
    }

    fn invalidate(&mut self, id: &ChannelId) {
        if let Some(lineage) = self.lineages.remove(id) {
            lineage.cancellation.cancel();
        }
    }
}

impl ChannelRegistry {
    pub(crate) async fn open_bound_inbox(
        &self,
        router: &Arc<InboundMessageRouter>,
    ) -> mpsc::Receiver<AcceptedBoundIngress> {
        let _publication = self.lifecycle_sync.lock().await;
        let (sender, receiver) = mpsc::channel(INBOX_CAPACITY);
        self.bound_ingress.lock().unwrap().inbox = Some((Arc::downgrade(router), sender));
        receiver
    }

    /// Called under the source gate by lifecycle intent transitions.
    pub(super) fn invalidate_bound_ingress_locked(&self, id: &ChannelId) {
        self.bound_ingress.lock().unwrap().invalidate(id);
    }

    /// Call before preflighting an incompatible or revoked desired config.
    pub(crate) async fn invalidate_bound_ingress(&self, id: &ChannelId) {
        let _publication = self.lifecycle_sync.lock().await;
        self.block_bound_ingress_locked(id);
    }

    pub(super) fn block_bound_ingress_locked(&self, id: &ChannelId) {
        let mut ingress = self.bound_ingress.lock().unwrap();
        ingress.invalidate(id);
        ingress.blocked.insert(id.clone());
    }

    pub(in crate::gateway::channel_registry) fn allow_bound_ingress_publication_locked(
        &self,
        id: &ChannelId,
    ) {
        self.bound_ingress.lock().unwrap().blocked.remove(id);
    }

    pub(crate) async fn admit_bound_ingress(
        &self,
        observation: &BoundObservation,
        message: InboundMessage,
    ) -> IngressAdmission {
        let id = message.channel_id.clone();
        if id.as_str() != observation.capture.descriptor.id.name {
            return IngressAdmission::Stale;
        }
        let key = message.id.as_str().to_owned();
        if key.trim().is_empty() {
            return IngressAdmission::Ignored;
        }
        let _publication = self.lifecycle_sync.lock().await;
        if self.ensure_channel_admission_open().is_err() {
            return IngressAdmission::Stale;
        }
        let Some(entry) = self.channels.read().await.get(&id).cloned() else {
            return IngressAdmission::Stale;
        };
        if self
            .validate_bound_capture(&observation.capture, &entry)
            .is_err()
        {
            return IngressAdmission::Stale;
        }
        let super::super::ChannelRegistration::Bound(bound) = &entry.registration else {
            return IngressAdmission::Stale;
        };
        let Some(authority) = &bound.contract.ingress else {
            return IngressAdmission::Ignored;
        };
        if observation.visibility != bound.descriptor.visibility {
            return IngressAdmission::Stale;
        }
        let Some((router, sender)) = self.bound_ingress.lock().unwrap().inbox.clone() else {
            return IngressAdmission::Retryable;
        };
        let Some(router) = router.upgrade() else {
            return IngressAdmission::Retryable;
        };
        let route = router.capture_bound_route(&message).await;
        let mut changes = bound.ownership.subscribe_changes();
        bound.ownership.with_current_binding(
            &bound.descriptor.id,
            &observation.visibility,
            observation.owner_generation,
            &bound.contract.owner,
            &bound.contract.lifetime,
            || bound.provider.with_call_admission(observation.capture.provider_generation, || {
                let mut ingress = self.bound_ingress.lock().unwrap();
                if ingress.blocked.contains(&id) {
                    return IngressAdmission::Stale;
                }
                let lineage = ingress.lineages.entry(id.clone()).or_insert_with(|| {
                    let cancellation = CancellationToken::new();
                    let token = cancellation.clone();
                    let ownership = bound.ownership.clone();
                    let capability = bound.descriptor.id.clone();
                    let visibility = observation.visibility.clone();
                    let generation = observation.owner_generation;
                    tokio::spawn(async move {
                        loop {
                            tokio::select! {
                                _ = token.cancelled() => break,
                                change = changes.recv() => {
                                    if change.is_err() || ownership.generation(&capability, &visibility) != Some(generation) {
                                        token.cancel();
                                        break;
                                    }
                                }
                            }
                        }
                    });
                    Lineage { nonce: uuid::Uuid::new_v4(), authority: authority.clone(), cancellation, dedup: VecDeque::new() }
                });
                if &lineage.authority != authority || lineage.cancellation.is_cancelled() {
                    return IngressAdmission::Stale;
                }
                let now = Instant::now();
                while lineage.dedup.front().is_some_and(|(_, seen)| now.duration_since(*seen) >= DEDUP_WINDOW) {
                    lineage.dedup.pop_front();
                }
                if lineage.dedup.iter().any(|(accepted, _)| *accepted == key) {
                    return IngressAdmission::AlreadyAccepted;
                }
                let Some((route, policy)) = route else {
                    return IngressAdmission::Ignored;
                };
                let mut observation = observation.clone();
                observation.capture.ingress_cancellation = Some(lineage.cancellation.clone());
                let receipt = IngressReceipt {
                    observation,
                    lineage: lineage.nonce,
                    cancellation: lineage.cancellation.clone(),
                    route: Arc::new(route),
                    policy: Arc::new(policy),
                    authority: authority.clone(),
                };
                let accepted = AcceptedBoundIngress { message, receipt };
                if sender.try_send(accepted).is_err() {
                    return IngressAdmission::Retryable;
                }
                if lineage.dedup.len() == DEDUP_CAPACITY {
                    lineage.dedup.pop_front();
                }
                lineage.dedup.push_back((key, now));
                IngressAdmission::Accepted
            }),
        ).ok().and_then(Result::ok).unwrap_or(IngressAdmission::Stale)
    }
}

#[cfg(test)]
mod tests;
