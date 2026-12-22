//! Acknowledged ingress custody. The registry source gate serializes each
//! admission with publication, lifecycle and ingress intent changes.
use crate::gateway::inbound_router::{BoundRouteAuthority, BoundRoutePermit};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Weak;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{BoundObservation, ChannelRegistry};
use crate::gateway::channel::{ChannelId, InboundMessage, OutboundMessage};
use crate::gateway::inbound_router::{BoundRoute, BoundRouteError, InboundMessageRouter};
use crate::sync_primitives::Arc;

const INBOX_CAPACITY: usize = 1000;
const DEDUP_CAPACITY: usize = 1000;
const DESTINATION_CAPACITY: usize = 128;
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
    id: uuid::Uuid,
    pub(crate) shell_scope: Arc<
        std::sync::OnceLock<
            Arc<crate::gateway::execution_engine::shell_authority::ShellReplyScope>,
        >,
    >,
    pub(crate) cancellation: Arc<CancellationToken>,
    pub(crate) route: Arc<BoundRoute>,
    pub(crate) policy: Arc<crate::gateway::inbound_router::ChannelConfig>,
    pub(crate) authority: BoundIngressAuthority,
    pub(crate) route_authority: BoundRouteAuthority,
}

impl IngressReceipt {
    pub(crate) fn shell_delivery(&self) -> Option<crate::event::global_bus::LiveDelivery> {
        let scope = self.shell_scope.get()?;
        Some(
            crate::gateway::execution_engine::shell_authority::ShellIngress::for_reply(
                self.clone(),
                scope.clone(),
            ),
        )
    }

    pub(in crate::gateway::channel_registry) fn run_origin(&self) -> super::BoundRunOrigin {
        let context = match self.route.as_ref() {
            BoundRoute::Authorized(context) | BoundRoute::Pairing(context) => context,
        };
        let route = &context.reply_route;
        super::BoundRunOrigin {
            lineage: self.lineage,
            receipt_id: Some(self.id),
            entry_revision: self.observation.capture.entry_revision,
            provider_generation: self.observation.capture.provider_generation,
            owner_generation: self.observation.owner_generation.0,
            observed_route: Some(super::BoundDeliveryRoute {
                conversation: route.conversation_id.as_str().to_owned(),
                reply_to: route.reply_to.as_ref().map(|id| id.as_str().to_owned()),
                tenant: None,
            }),
        }
    }

    pub(super) fn effect_permit(&self) -> Option<BoundRoutePermit<'_>> {
        let permit = self.route_authority.permit()?;
        (!self.cancellation.is_cancelled()).then_some(permit)
    }

    // The permit check is the dispatch admission point. User/pairing guards
    // leave this synchronous scope before any router or transport I/O.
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
        self.effect_permit().is_some()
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

#[derive(Clone)]
struct DestinationEvidence {
    token: uuid::Uuid,
    generation: (u64, u64, u64),
    route: super::BoundDeliveryRoute,
    subject: InboundMessage,
}

fn generation(observation: &BoundObservation) -> (u64, u64, u64) {
    (
        observation.capture.entry_revision,
        observation.capture.provider_generation,
        observation.owner_generation.0,
    )
}

impl DestinationEvidence {
    fn from_authorized(message: &InboundMessage, receipt: &IngressReceipt) -> Option<Self> {
        let BoundRoute::Authorized(context) = receipt.route.as_ref() else {
            return None;
        };
        let route = receipt.run_origin().observed_route?;
        if [
            message.sender_id.as_str(),
            message.channel_id.as_str(),
            message.conversation_id.as_str(),
            route.conversation.as_str(),
            route.reply_to.as_deref().unwrap_or(""),
        ]
        .iter()
        .any(|value| value.len() > 512)
        {
            return None;
        }
        let mut metadata = Vec::new();
        use crate::gateway::channel::MessageMeta;
        if message
            .metadata
            .iter()
            .any(|item| matches!(item, MessageMeta::AppMention))
        {
            metadata.push(MessageMeta::AppMention);
        }
        // Feishu route selection only needs these optional routing selectors from raw data.
        let mut selectors = serde_json::Map::new();
        for key in ["guild_id", "team_id"] {
            if let Some(value) = message
                .raw
                .as_ref()
                .and_then(|raw| raw.get(key))
                .and_then(|value| value.as_str())
            {
                if value.len() > 512 {
                    return None;
                }
                selectors.insert(key.into(), value.into());
            }
        }
        if context.reply_route.channel_id != message.channel_id {
            return None;
        }
        Some(Self {
            token: uuid::Uuid::new_v4(),
            generation: generation(&receipt.observation),
            route,
            subject: InboundMessage {
                id: crate::gateway::channel::MessageId::new(""),
                channel_id: message.channel_id.clone(),
                conversation_id: message.conversation_id.clone(),
                sender_id: message.sender_id.clone(),
                sender_name: None,
                text: String::new(),
                attachments: Vec::new(),
                timestamp: chrono::DateTime::UNIX_EPOCH,
                reply_to: None,
                is_group: message.is_group,
                raw: Some(selectors.into()),
                metadata,
            },
        })
    }

    fn matches(&self, observation: &BoundObservation, message: &OutboundMessage) -> bool {
        self.generation == generation(observation)
            && self.route.conversation == message.conversation_id.as_str()
            && self.route.reply_to.as_deref() == message.reply_to.as_ref().map(|id| id.as_str())
    }
}

struct AcceptedEvent {
    key: String,
    seen: Instant,
    receipt_id: uuid::Uuid,
    authority: BoundRouteAuthority,
}

struct Lineage {
    nonce: uuid::Uuid,
    authority: BoundIngressAuthority,
    cancellation: CancellationToken,
    dedup: VecDeque<AcceptedEvent>,
    destinations: VecDeque<DestinationEvidence>,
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
    pub(super) fn replay_authority(
        &self,
        channel: &ChannelId,
        origin: &super::BoundRunOrigin,
    ) -> Option<BoundRouteAuthority> {
        let receipt_id = origin.receipt_id?;
        let lineage = self.lineages.get(channel)?;
        if lineage.nonce != origin.lineage || lineage.cancellation.is_cancelled() {
            return None;
        }
        lineage.dedup.iter().find_map(|accepted| {
            (accepted.receipt_id == receipt_id && accepted.seen.elapsed() < DEDUP_WINDOW)
                .then(|| accepted.authority.clone())
        })
    }

    pub(super) fn is_current(&self, id: &ChannelId, nonce: uuid::Uuid) -> bool {
        self.lineages
            .get(id)
            .is_some_and(|lineage| lineage.nonce == nonce && !lineage.cancellation.is_cancelled())
    }

    pub(super) fn destination_is_current(&self, id: &ChannelId, token: uuid::Uuid) -> bool {
        self.lineages.get(id).is_some_and(|lineage| {
            !lineage.cancellation.is_cancelled()
                && lineage
                    .destinations
                    .iter()
                    .any(|evidence| evidence.token == token)
        })
    }

    fn invalidate(&mut self, id: &ChannelId) {
        if let Some(lineage) = self.lineages.remove(id) {
            lineage.cancellation.cancel();
        }
    }
}

impl ChannelRegistry {
    pub(super) async fn reauthorize_bound_destination(
        &self,
        observation: &BoundObservation,
        message: &OutboundMessage,
    ) -> Result<
        (uuid::Uuid, super::BoundDeliveryRoute, BoundRouteAuthority),
        super::ChannelBindingError,
    > {
        use super::ChannelBindingError;
        let id = ChannelId::new(&observation.capture.descriptor.id.name);
        let (evidence, router) = {
            let ingress = self.bound_ingress.lock().unwrap();
            let evidence = ingress
                .lineages
                .get(&id)
                .filter(|lineage| !lineage.cancellation.is_cancelled())
                .and_then(|lineage| {
                    lineage
                        .destinations
                        .iter()
                        .find(|entry| entry.matches(observation, message))
                })
                .cloned()
                .ok_or(ChannelBindingError::AwaitingDestinationEvidence)?;
            let router = ingress
                .inbox
                .as_ref()
                .and_then(|(router, _)| router.upgrade())
                .ok_or(ChannelBindingError::UnprovedDestination)?;
            (evidence, router)
        };
        let Ok((BoundRoute::Authorized(context), _, authority)) =
            router.capture_bound_route(&evidence.subject).await
        else {
            return Err(ChannelBindingError::UnprovedDestination);
        };
        let route = context.reply_route;
        if route.channel_id != id
            || route.conversation_id.as_str() != evidence.route.conversation
            || route.reply_to.as_ref().map(|id| id.as_str()) != evidence.route.reply_to.as_deref()
        {
            return Err(ChannelBindingError::UnprovedDestination);
        }
        Ok((evidence.token, evidence.route, authority))
    }

    pub(crate) async fn open_bound_inbox(
        &self,
        router: &Arc<InboundMessageRouter>,
    ) -> mpsc::Receiver<AcceptedBoundIngress> {
        let _publication = self.lifecycle_sync.lock().await;
        let (sender, receiver) = mpsc::channel(INBOX_CAPACITY);
        let mut ingress = self.bound_ingress.lock().unwrap();
        for lineage in ingress.lineages.values_mut() {
            lineage.destinations.clear();
        }
        ingress.inbox = Some((Arc::downgrade(router), sender));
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

    pub(in crate::gateway::channel_registry) fn block_bound_ingress_locked(&self, id: &ChannelId) {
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

    /// Shell dispatch cannot follow ordinary reply continuity across a replacement.
    /// Only synchronous admission or result publication may run inside this window.
    pub(crate) fn with_shell_ingress<T>(
        &self,
        receipt: &IngressReceipt,
        session: &crate::gateway::router::SessionKey,
        apply: impl FnOnce(&crate::gateway::inbound_router::InboundMessageRouter) -> T,
    ) -> Option<T> {
        let BoundRoute::Authorized(context) = receipt.route.as_ref() else {
            return None;
        };
        let observation = &receipt.observation;
        let id = &context.message.channel_id;
        if &context.session_key != session
            || !context.is_authorized
            || id.as_str() != observation.channel_id()
            || context.reply_route.channel_id != *id
            || context.sender_user_id.as_deref() != receipt.route_authority.linked_user_id()
        {
            return None;
        }
        let _source = self.lifecycle_sync.try_lock().ok()?;
        self.ensure_channel_admission_open().ok()?;
        let entry = self.channels.try_read().ok()?.get(id)?.clone();
        self.validate_bound_capture(&observation.capture, &entry)
            .ok()?;
        let super::super::ChannelRegistration::Bound(bound) = &entry.registration else {
            return None;
        };
        if bound.contract.ingress.as_ref()? != &receipt.authority
            || observation.visibility != bound.descriptor.visibility
        {
            return None;
        }
        let saved = match &self.feishu_source {
            Some((config, _, _)) if bound.feishu => Some(config.try_read().ok()?),
            _ => None,
        };
        self.with_current_feishu_policy(&entry, id, saved.as_deref(), || {
            bound
                .ownership
                .with_current_binding(
                    &bound.descriptor.id,
                    &observation.visibility,
                    observation.owner_generation,
                    &bound.contract.owner,
                    &bound.contract.lifetime,
                    || {
                        bound
                            .provider
                            .with_call_admission(observation.capture.provider_generation, || {
                                let state = self.bound_ingress.try_lock().ok()?;
                                if state.blocked.contains(id)
                                    || !state.is_current(id, receipt.lineage)
                                {
                                    return None;
                                }
                                let router = state.inbox.as_ref()?.0.upgrade()?;
                                let _permit = receipt.effect_permit()?;
                                router.channel_policy.with_current(
                                    id.as_str(),
                                    &receipt.policy,
                                    || apply(&router),
                                )
                            })
                            .ok()?
                    },
                )
                .ok()?
        })
        .ok()?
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
        let Some((router, sender)) = self.bound_ingress.lock().unwrap().inbox.clone() else {
            return IngressAdmission::Retryable;
        };
        let Some(router) = router.upgrade() else {
            return IngressAdmission::Retryable;
        };
        let route = router.capture_bound_route(&message).await;
        let _publication = self.lifecycle_sync.lock().await;
        if self.ensure_channel_admission_open().is_err() {
            return IngressAdmission::Stale;
        }
        let Some(entry) = self.channels.read().await.get(&id).cloned() else {
            return IngressAdmission::Stale;
        };
        let saved_policy = self.lock_feishu_saved_config(&entry).await;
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
        let mut changes = bound.ownership.subscribe_changes();
        self.with_current_feishu_policy(&entry, &id, saved_policy.as_deref(), || {
        bound.ownership.with_current_binding(
            &bound.descriptor.id,
            &observation.visibility,
            observation.owner_generation,
            &bound.contract.owner,
            &bound.contract.lifetime,
            || bound.provider.with_call_admission(observation.capture.provider_generation, || {
                let mut ingress = self.bound_ingress.lock().unwrap();
                if !ingress.inbox.as_ref().is_some_and(|(_, current)| current.same_channel(&sender)) {
                    return IngressAdmission::Retryable;
                }
                if ingress.blocked.contains(&id) {
                    return IngressAdmission::Stale;
                }
                let saved_token = saved_policy.as_ref().and_then(|saved| saved.feishu_intent_token(id.as_str()));
                if saved_token.is_some() && ingress.lineages.get(&id).is_some_and(|lineage| lineage.cancellation.is_cancelled()) {
                    ingress.invalidate(&id);
                }
                let lineage = ingress.lineages.entry(id.clone()).or_insert_with(|| {
                    let cancellation = saved_token.map_or_else(CancellationToken::new, CancellationToken::child_token);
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
                    Lineage { nonce: uuid::Uuid::new_v4(), authority: authority.clone(), cancellation, dedup: VecDeque::new(), destinations: VecDeque::new() }
                });
                if &lineage.authority != authority || lineage.cancellation.is_cancelled() {
                    return IngressAdmission::Stale;
                }
                let now = Instant::now();
                while lineage.dedup.front().is_some_and(|accepted| now.duration_since(accepted.seen) >= DEDUP_WINDOW) {
                    lineage.dedup.pop_front();
                }
                if lineage.dedup.iter().any(|accepted| accepted.key == key) {
                    return IngressAdmission::AlreadyAccepted;
                }
                let (route, policy, route_authority) = match route {
                    Ok(captured) => captured,
                    Err(BoundRouteError::Ignored) => return IngressAdmission::Ignored,
                    Err(BoundRouteError::ContextUnavailable) => return IngressAdmission::Retryable,
                };
                if saved_policy.is_some() && self.feishu_source.as_ref().and_then(|(_, _, live)| live.get(id.as_str())).as_ref() != Some(policy.as_ref()) {
                    return IngressAdmission::Retryable;
                }
                let Some(mut approval) = route_authority.permit() else {
                    return IngressAdmission::Retryable;
                };
                let mut observation = observation.clone();
                observation.capture.ingress_cancellation = Some(lineage.cancellation.clone());
                let receipt_id = uuid::Uuid::new_v4();
                let cancellation = Arc::new(lineage.cancellation.child_token());
                approval.bind_receipt(&cancellation);
                let receipt = IngressReceipt {
                    id: receipt_id,
                    shell_scope: Default::default(),
                    observation,
                    lineage: lineage.nonce,
                    cancellation,
                    route: Arc::new(route),
                    policy,
                    authority: authority.clone(),
                    route_authority: route_authority.clone(),
                };
                let destination = bound.contract.delivery.as_ref()
                    .and_then(|_| DestinationEvidence::from_authorized(&message, &receipt));
                let accepted = AcceptedBoundIngress { message, receipt };
                if sender.try_send(accepted).is_err() {
                    return IngressAdmission::Retryable;
                }
                if let Some(destination) = destination {
                    lineage.destinations.retain(|evidence| {
                        evidence.generation == destination.generation && evidence.route != destination.route
                    });
                    if lineage.destinations.len() == DESTINATION_CAPACITY {
                        lineage.destinations.pop_front();
                    }
                    lineage.destinations.push_back(destination);
                }
                if lineage.dedup.len() == DEDUP_CAPACITY {
                    lineage.dedup.pop_front();
                }
                lineage.dedup.push_back(AcceptedEvent {
                    key,
                    seen: now,
                    receipt_id,
                    authority: route_authority.clone(),
                });
                IngressAdmission::Accepted
            }),
        ).ok().and_then(Result::ok).unwrap_or(IngressAdmission::Stale)
        }).unwrap_or(IngressAdmission::Stale)
    }
}

#[cfg(test)]
mod tests;
