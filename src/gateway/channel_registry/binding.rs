//! Source-private cold channel declarations; no executable provider admission.

pub(crate) mod ingress;
pub(crate) mod reply_stream;

use super::{ChannelError, ChannelHandle, ChannelRegistrationEntry, ChannelRegistry};
use crate::acp::manager::SessionKey;
use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityKind, ProjectionMetadata, SchemaRef,
    ServiceRelation,
};
pub(crate) use crate::capability::owned_resource::canonical_schema_fingerprint;
use crate::capability::ownership::{
    BindingValidationError, LifetimeScope, OwnerGeneration, OwnerRef, OwnershipTree,
    VisibilityScope,
};
use crate::capability::provider::{ProviderCallError, ProviderHandle, ProviderLifecycleError};
use crate::sync_primitives::{Arc, AtomicBool, MutexGuard, Ordering};
use crate::tools::descriptor::canonicalize_json;
use serde_json::{json, Value};
use std::time::Duration;
use tracing::warn;

#[allow(dead_code)] // Cold declaration schema is not mounted in production yet.
pub(crate) struct ChannelLifecycleDeclarationV1;

impl ChannelLifecycleDeclarationV1 {
    #[allow(dead_code)] // Used by the contract constructor pending production opt-in.
    pub(crate) fn schema() -> Value {
        Self::schema_for("in_process")
    }

    pub(super) fn bridge_schema() -> Value {
        Self::schema_for("bridge")
    }

    fn schema_for(transport: &str) -> Value {
        json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$id": "aleph:gateway:channel-lifecycle-declaration:v1",
            "type": "object",
            "additionalProperties": false,
            "required": ["declaration_kind", "channel_id", "provider_transport", "lifecycle_model_version"],
            "properties": {
                "declaration_kind": {"const": "channel-provider-lifecycle"},
                "channel_id": {"type": "string", "minLength": 1},
                "provider_transport": {"const": transport},
                "lifecycle_model_version": {"const": 1}
            }
        })
    }
}

/// Non-secret Feishu account identity resolved by the host at publication.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct BoundDeliveryAccount {
    pub(crate) selected_account: String,
    pub(crate) region: String,
    pub(crate) app_id: String,
}

impl BoundDeliveryAccount {
    fn normalize_region(&mut self) -> Option<()> {
        let input = match self.region.as_str() {
            "feishu" => "https://open.feishu.cn",
            "lark" => "https://open.larksuite.com",
            base_url => base_url,
        };
        self.region =
            aleph_feishu_provider_ipc::config::FeishuConfigShape::canonical_endpoint(input)?;
        Some(())
    }
}

/// The logical conversation, concrete thread and tenant authorized by the host.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct BoundDeliveryRoute {
    pub(crate) conversation: String,
    pub(crate) reply_to: Option<String>,
    pub(crate) tenant: Option<String>,
}

#[derive(Clone)]
pub(crate) struct BoundDeliveryAuthority {
    pub(super) account: BoundDeliveryAccount,
    routes: std::collections::HashMap<(String, Option<String>), BoundDeliveryRoute>,
}

impl BoundDeliveryAuthority {
    #[allow(dead_code)] // Populated by the configured Feishu publication.
    pub(crate) fn from_resolved(
        mut account: BoundDeliveryAccount,
        routes: impl IntoIterator<Item = BoundDeliveryRoute>,
    ) -> Option<Self> {
        account.normalize_region()?;
        let mut authorized_routes = std::collections::HashMap::new();
        for route in routes {
            let key = (route.conversation.clone(), route.reply_to.clone());
            if authorized_routes.insert(key, route).is_some() {
                return None;
            }
        }
        Some(Self {
            account,
            routes: authorized_routes,
        })
    }

    fn route(&self, message: &super::OutboundMessage) -> Option<&BoundDeliveryRoute> {
        let thread = message.reply_to.as_ref().map(|id| id.as_str().to_owned());
        self.routes
            .get(&(message.conversation_id.as_str().to_owned(), thread))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct BoundRunOrigin {
    pub(super) lineage: uuid::Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) receipt_id: Option<uuid::Uuid>,
    pub(super) entry_revision: u64,
    pub(super) provider_generation: u64,
    pub(super) owner_generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) observed_route: Option<BoundDeliveryRoute>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct BoundDeliveryIdentity {
    pub(crate) account: BoundDeliveryAccount,
    pub(crate) route: BoundDeliveryRoute,
    pub(crate) run_origin: Option<BoundRunOrigin>,
}

#[derive(Clone)]
pub(crate) struct ChannelLifecycleContract {
    pub(super) owner: OwnerRef,
    pub(super) lifetime: LifetimeScope,
    pub(super) visibility: VisibilityScope,
    pub(super) schema: SchemaRef,
    pub(super) metadata: ProjectionMetadata,
    pub(super) transport: crate::capability::provider::ProviderTransport,
    pub(super) ingress: Option<ingress::BoundIngressAuthority>,
    pub(super) delivery: Option<BoundDeliveryAuthority>,
    pub(super) reply_stream: Option<Arc<dyn reply_stream::ReplyStreamTransport>>,
}

impl ChannelLifecycleContract {
    pub(crate) fn new(
        owner: OwnerRef,
        lifetime: LifetimeScope,
        visibility: VisibilityScope,
        lifecycle_schema: Value,
        metadata: ProjectionMetadata,
    ) -> Result<Self, ChannelBindingError> {
        let mut canonical = Vec::new();
        canonicalize_json(&lifecycle_schema, &mut canonical);
        let mut expected = Vec::new();
        canonicalize_json(&ChannelLifecycleDeclarationV1::schema(), &mut expected);
        let transport = if canonical == expected {
            crate::capability::provider::ProviderTransport::InProcess
        } else {
            expected.clear();
            canonicalize_json(
                &ChannelLifecycleDeclarationV1::bridge_schema(),
                &mut expected,
            );
            if canonical != expected {
                return Err(ChannelBindingError::InvalidContract);
            }
            crate::capability::provider::ProviderTransport::Bridge
        };
        Ok(Self {
            owner,
            lifetime,
            visibility,
            schema: SchemaRef {
                version: 1,
                fingerprint: canonical_schema_fingerprint(&lifecycle_schema),
            },
            metadata,
            transport,
            ingress: None,
            delivery: None,
            reply_stream: None,
        })
    }

    pub(crate) fn with_ingress_authority(
        mut self,
        authority: ingress::BoundIngressAuthority,
    ) -> Self {
        self.ingress = Some(authority);
        self
    }

    #[allow(dead_code)] // Populated by the configured Feishu publication.
    pub(crate) fn with_delivery_authority(mut self, authority: BoundDeliveryAuthority) -> Self {
        self.delivery = Some(authority);
        self
    }

    pub(crate) fn with_reply_stream(
        mut self,
        transport: Arc<dyn reply_stream::ReplyStreamTransport>,
    ) -> Self {
        self.reply_stream = Some(transport);
        self
    }
}

#[derive(Clone, Copy)]
#[allow(dead_code)] // Cold registration callers arrive with later lifecycle tasks.
pub(crate) enum ChannelInitialState {
    Discovered,
    Cold,
    Disabled,
}

#[derive(Clone)]
#[allow(dead_code)] // Capture fields are consumed by later source admission validation.
pub(crate) struct BoundChannelCapture {
    pub(super) source: Arc<()>,
    pub(super) entry: Arc<ChannelRegistrationEntry>,
    pub(super) channel: ChannelHandle,
    pub(super) source_revision: u64,
    pub(super) entry_revision: u64,
    pub(super) descriptor_revision: u64,
    pub(super) descriptor: CapabilityDescriptor,
    pub(super) descriptor_fingerprint: [u8; 32],
    pub(super) provider: ProviderHandle,
    pub(super) provider_generation: u64,
    pub(super) ingress_cancellation: Option<tokio_util::sync::CancellationToken>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Runtime start/stop error reporting arrives with lifecycle execution.
pub(crate) enum ChannelRuntimePhase {
    Start,
    Stop,
}

/// Diagnostic only, never authority to admit work or dispose a transport.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ChannelCleanupResidual {
    pub(super) active_work: usize,
    pub(super) unjoined_forwarder: bool,
    pub(super) transport_may_be_live: bool,
    pub(super) mount_retained: bool,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ChannelBindingError {
    #[error("channel not found")]
    NotFound,
    #[error("legacy channel has no provider binding")]
    UnboundLegacy,
    #[error("unsupported channel lifecycle declaration")]
    InvalidContract,
    #[allow(dead_code)] // Emitted by later source provenance validation.
    #[error("wrong channel source")]
    WrongSource,
    #[allow(dead_code)] // Emitted by later provider identity validation.
    #[error("wrong channel provider")]
    WrongProvider,
    #[allow(dead_code)] // Emitted by later scope validation.
    #[error("wrong channel visibility")]
    WrongVisibility,
    #[allow(dead_code)] // Emitted by later entry identity validation.
    #[error("stale channel entry")]
    StaleEntry,
    #[allow(dead_code)] // Emitted by later descriptor validation.
    #[error("stale channel descriptor")]
    StaleDescriptor,
    #[allow(dead_code)] // Emitted by later lifecycle retirement admission.
    #[error("channel is retiring")]
    Retiring,
    #[error("outbound destination has no current proof")]
    UnprovedDestination,
    #[error("outbound destination awaits a current authorized observation")]
    AwaitingDestinationEvidence,
    #[error("delivery policy or destination retirement could not be persisted")]
    DeliveryStore,
    #[error("delivery row is unavailable for replay")]
    ReplayRefused,
    #[error("channel publication is busy")]
    Busy,
    #[error("channel source publication revision exhausted")]
    PublicationExhausted,
    #[error("channel descriptor publication revision exhausted")]
    DescriptorPublicationExhausted,
    #[error(transparent)]
    Provider(#[from] ProviderCallError),
    #[error(transparent)]
    ProviderLifecycle(#[from] ProviderLifecycleError),
    #[error(transparent)]
    Owner(#[from] BindingValidationError),
    #[error("channel ownership registration failed: {0:?}")]
    OwnershipRegistration(crate::capability::ownership::RegisterError),
    #[allow(dead_code)] // Emitted by later start/stop execution and cleanup.
    #[error("channel runtime {phase:?}: {error}; residual: {residual:?}")]
    Runtime {
        phase: ChannelRuntimePhase,
        error: String,
        residual: ChannelCleanupResidual,
    },
}

/// Explicit wire tags, arrays and nulls preserve all descriptor distinctions.
pub(crate) fn canonical_descriptor_fingerprint(descriptor: &CapabilityDescriptor) -> [u8; 32] {
    let kind = match descriptor.kind {
        CapabilityKind::Tool => "tool",
        CapabilityKind::Ambient => "ambient",
        CapabilityKind::Terminal => "terminal",
        CapabilityKind::Ui => "ui",
        CapabilityKind::Skill => "skill",
        CapabilityKind::Agent => "agent",
        CapabilityKind::Task => "task",
        CapabilityKind::Resource => "resource",
        CapabilityKind::EventSource => "event_source",
        CapabilityKind::Subscription => "subscription",
        CapabilityKind::Plugin => "plugin",
        CapabilityKind::Hook => "hook",
    };
    let lifetime = match descriptor.lifetime {
        LifetimeScope::Runtime => "runtime",
        LifetimeScope::Session => "session",
        LifetimeScope::Run => "run",
        LifetimeScope::Task => "task",
        LifetimeScope::External => "external",
    };
    let owner = match &descriptor.owner {
        OwnerRef::Runtime => json!(["runtime"]),
        OwnerRef::Session(session) => json!(["session", session_value(session)]),
        OwnerRef::Run(run) => json!(["run", run.0]),
        OwnerRef::Task(task) => json!(["task", task.0]),
    };
    let services: Vec<_> = descriptor.services.iter().map(|service| {
        let relation = match service.relation {
            ServiceRelation::Requires => "requires",
            ServiceRelation::Provides => "provides",
            ServiceRelation::Conflicts => "conflicts",
        };
        json!({"relation": relation, "target": {"namespace": service.target.namespace, "name": service.target.name}})
    }).collect();
    let facets: Vec<_> = [
        (CapabilityFacet::Callable, "callable"),
        (CapabilityFacet::EventSource, "event_source"),
        (CapabilityFacet::Subscription, "subscription"),
        (CapabilityFacet::ProviderLifecycle, "provider_lifecycle"),
        (CapabilityFacet::ExternalEffect, "external_effect"),
    ]
    .into_iter()
    .filter_map(|(facet, tag)| descriptor.supports(facet).then_some(tag))
    .collect();
    canonical_schema_fingerprint(&json!({
        "id": {"namespace": descriptor.id.namespace, "name": descriptor.id.name},
        "kind": kind,
        "schema": {"version": descriptor.schema.version, "fingerprint": descriptor.schema.fingerprint},
        "revision": descriptor.revision.0,
        "owner": owner,
        "lifetime": lifetime,
        "visibility": {
            "principal": descriptor.visibility.principal,
            "workspace": descriptor.visibility.workspace,
            "session": descriptor.visibility.session.as_ref().map(session_value),
            "allowed_kinds": descriptor.visibility.allowed_kinds,
            "allowed_ids": descriptor.visibility.allowed_ids,
            "approval": descriptor.visibility.approval,
        },
        "services": services,
        "metadata": {"surface": descriptor.metadata.surface},
        "facets": facets,
    }))
}

fn session_value(session: &SessionKey) -> Value {
    // Preserve path identity without lossy display strings or filesystem I/O.
    json!({"harness_id": session.harness_id(), "cwd": session.cwd().as_os_str().as_encoded_bytes(), "name": session.name()})
}

/// Source-owned, bounded in-process bookkeeping, not a discovery catalog.
#[derive(Default)]
pub(super) struct EntryRuntime {
    pub(super) feishu_ready: Option<(u64, [u8; 32])>,
    #[cfg(test)]
    pub(super) feishu_ready_barrier: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify)>>,
    pub(super) operation: Option<Arc<()>>,
    pub(super) retiring: bool,
    pub(super) driver: Option<LifecycleDriver>,
    pub(super) active_work: usize,
    pub(super) executions: Vec<tokio::task::JoinHandle<()>>,
    pub(super) forwarder: Option<OwnedForwarder>,
    pub(super) residual: ChannelCleanupResidual,
}

/// Lock a channel's runtime, recovering from a poisoned mutex instead of
/// panicking the caller, and report whether it was poisoned.
///
/// A poisoned runtime means a previous holder panicked *while holding it*, so
/// the lifecycle state inside may be half-updated — most importantly the "one
/// lifecycle operation at a time" marker may be stale. Callers that decide
/// whether to admit new work fail closed on `poisoned` (the previous lifecycle
/// operation may not have finished); callers that only read state may proceed.
///
/// The crate recovers poisoned mutexes elsewhere rather than propagating the
/// panic (see `mcp_face::session`): a panic in a channel lifecycle path takes
/// down the caller's task over a state problem that is recoverable.
pub(super) fn lock_runtime(
    entry: &ChannelRegistrationEntry,
) -> (MutexGuard<'_, EntryRuntime>, bool) {
    match entry.runtime.lock() {
        Ok(guard) => (guard, false),
        Err(poisoned) => {
            warn!(
                "channel runtime mutex poisoned; a previous lifecycle operation may not have finished"
            );
            (poisoned.into_inner(), true)
        }
    }
}

/// Upper bound on how long a channel retirement waits for in-flight work.
///
/// The drain is a backstop: an admission ticket leaked by a panic used to leave
/// it waiting forever. The bound is generous because a live send can sit in a
/// rate-limit backoff for longer than a minute.
const BOUND_DRAIN_TIMEOUT: Duration = Duration::from_secs(300);

/// The admission ticket for one unit of bound work.
///
/// `active_work` is the count the retirement drain waits on. The release used
/// to happen only on the completion path, so a panic between admission and
/// completion leaked the ticket and the drain then waited forever. The drop
/// fallback releases the ticket when the completion path never ran.
pub(crate) struct ActiveWorkRelease {
    entry: Arc<ChannelRegistrationEntry>,
    released: AtomicBool,
}

impl ActiveWorkRelease {
    fn new(entry: Arc<ChannelRegistrationEntry>) -> Self {
        Self {
            entry,
            released: AtomicBool::new(false),
        }
    }

    /// Mark the ticket as released by the completion path.
    ///
    /// Called before the decrement so that a panic in the decrement cannot make
    /// the drop fallback release the same ticket twice.
    fn mark_released(&self) {
        self.released.store(true, Ordering::Release);
    }

    /// Release the ticket if the completion path did not release it.
    fn release_once(&self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        let (mut runtime, _poisoned) = lock_runtime(&self.entry);
        runtime.active_work = runtime.active_work.saturating_sub(1);
        drop(runtime);
        self.entry.drained.notify_waiters();
    }
}

/// An HTTP mount refers to one activation of one source-owned entry.
pub(crate) struct BoundWebhookIngress {
    entry: std::sync::Weak<ChannelRegistrationEntry>,
    source: std::sync::Weak<ChannelRegistry>,
    generation: u64,
    owner_generation: crate::capability::ownership::OwnerGeneration,
    health: Arc<tokio::sync::RwLock<super::super::channel::ChannelHealth>>,
}

impl BoundWebhookIngress {
    fn with_ready<T>(
        &self,
        action: impl FnOnce(&Arc<ChannelRegistrationEntry>, &mut EntryRuntime) -> Option<T>,
    ) -> Option<T> {
        let entry = self.entry.upgrade()?;
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            return None;
        };
        bound
            .ownership
            .with_current_binding(
                &bound.descriptor.id,
                &bound.descriptor.visibility,
                self.owner_generation,
                &bound.contract.owner,
                &bound.contract.lifetime,
                || {
                    bound.provider.with_call_admission(self.generation, || {
                        let (mut runtime, poisoned) = lock_runtime(&entry);
                        if poisoned || runtime.retiring {
                            return None;
                        }
                        action(&entry, &mut runtime)
                    })
                },
            )
            .ok()?
            .ok()?
    }

    pub(crate) async fn admit(
        &self,
        table: &super::super::webhook_receiver::WebhookMountTable,
        path: &str,
    ) -> Option<ActiveWorkRelease> {
        let source = self.source.upgrade()?;
        let _publication = source.lifecycle_sync.lock().await;
        source.ensure_channel_admission_open().ok()?;
        table
            .with_current_bound(path, self, || {
                self.with_ready(|entry, runtime| {
                    if runtime.active_work >= 32 {
                        return None;
                    }
                    runtime.active_work += 1;
                    Some(ActiveWorkRelease::new(entry.clone()))
                })
            })
            .await
            .flatten()
    }

    pub(crate) async fn submit(
        &self,
        table: &super::super::webhook_receiver::WebhookMountTable,
        path: &str,
        inbound: &super::super::channel::InboundMessageSender,
        messages: Vec<super::InboundMessage>,
    ) -> Option<usize> {
        let source = self.source.upgrade()?;
        let _publication = source.lifecycle_sync.lock().await;
        source.ensure_channel_admission_open().ok()?;
        let acknowledged = table
            .with_current_bound(path, self, || {
                self.with_ready(|entry, _| {
                    let super::ChannelRegistration::Bound(bound) = &entry.registration else {
                        return None;
                    };
                    Some(bound.contract.ingress.is_some())
                })
            })
            .await
            .flatten()?;
        if acknowledged {
            let original = self.entry.upgrade()?;
            let observation = BoundObservation::from_activation(
                &original,
                self.generation,
                self.owner_generation,
            )?;
            let id = super::ChannelId::new(observation.channel_id());
            drop(_publication);
            let mut retryable = 0;
            for mut message in messages {
                message.channel_id = id.clone();
                let disposition = source.admit_bound_ingress(&observation, message).await;
                match disposition {
                    ingress::IngressAdmission::Accepted
                    | ingress::IngressAdmission::AlreadyAccepted => {
                        self.health.write().await.record_event();
                    }
                    ingress::IngressAdmission::Ignored => {}
                    ingress::IngressAdmission::Retryable => retryable += 1,
                    ingress::IngressAdmission::Stale => return None,
                }
            }
            return Some(retryable);
        }
        let mut health = self.health.write().await;
        table
            .with_current_bound(path, self, || {
                self.with_ready(|entry, _| {
                    let super::ChannelRegistration::Bound(bound) = &entry.registration else {
                        return None;
                    };
                    let id = super::ChannelId::new(&bound.descriptor.id.name);
                    let mut dropped = 0;
                    for mut message in messages {
                        health.record_event();
                        message.channel_id = id.clone();
                        if inbound.send(message).is_err() {
                            dropped += 1;
                        }
                    }
                    Some(dropped)
                })
            })
            .await
            .flatten()
    }
}

impl Drop for ActiveWorkRelease {
    fn drop(&mut self) {
        self.release_once();
    }
}

pub(super) struct OwnedForwarder {
    pub(super) cancel: tokio_util::sync::CancellationToken,
    pub(super) task: tokio::task::JoinHandle<()>,
}

#[derive(Clone)]
pub(crate) struct BoundObservation {
    pub(super) capture: BoundChannelCapture,
    pub(super) owner_generation: OwnerGeneration,
    pub(super) visibility: VisibilityScope,
}

impl BoundObservation {
    fn from_activation(
        entry: &Arc<ChannelRegistrationEntry>,
        provider_generation: u64,
        owner_generation: OwnerGeneration,
    ) -> Option<Self> {
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            return None;
        };
        Some(Self {
            capture: BoundChannelCapture {
                source: bound.source.clone(),
                entry: entry.clone(),
                channel: entry.channel.clone(),
                source_revision: bound.entry_revision,
                entry_revision: bound.entry_revision,
                descriptor_revision: bound.descriptor_revision,
                descriptor: bound.descriptor.clone(),
                descriptor_fingerprint: bound.descriptor_fingerprint,
                provider: bound.provider.clone(),
                provider_generation,
                ingress_cancellation: None,
            },
            owner_generation,
            visibility: bound.descriptor.visibility.clone(),
        })
    }

    pub(crate) fn same_registration(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.capture.entry, &other.capture.entry)
            && self.capture.provider_generation == other.capture.provider_generation
            && self.owner_generation == other.owner_generation
            && self.visibility == other.visibility
    }

    pub(crate) fn channel_id(&self) -> &str {
        &self.capture.descriptor.id.name
    }
}

/// Only admission constructs this; Drop deliberately cannot report drain.
struct AdmittedWork {
    observation: BoundObservation,
}

#[derive(Debug)]
#[allow(dead_code)] // Completion payloads are consumed by later Gateway callers and tests.
pub(crate) enum BoundCompletion {
    Accepted(crate::gateway::channel::ChannelResult<crate::gateway::channel::SendResult>),
    #[allow(dead_code)] // The stale reason is consumed by diagnostics/tests in later slices.
    DiscardedStale(ChannelBindingError),
}

#[derive(Clone, Copy)]
pub(super) struct RetirementAuthority<'a> {
    config: Option<&'a serde_json::Value>,
    incumbent: Option<&'a Arc<ChannelRegistrationEntry>>,
    pub(super) provider: Option<(crate::capability::provider::ProviderState, u64)>,
}

impl<'a> RetirementAuthority<'a> {
    pub(super) fn capture(
        config: &'a serde_json::Value,
        incumbent: Option<&'a Arc<ChannelRegistrationEntry>>,
    ) -> Self {
        Self {
            config: Some(config),
            ..Self::for_entry(incumbent)
        }
    }

    pub(super) fn for_entry(incumbent: Option<&'a Arc<ChannelRegistrationEntry>>) -> Self {
        let provider = incumbent.and_then(|entry| match &entry.registration {
            super::ChannelRegistration::Bound(bound) => Some(bound.provider.snapshot()),
            super::ChannelRegistration::Legacy { .. } => None,
        });
        Self {
            config: None,
            incumbent,
            provider,
        }
    }
}

pub(super) type LifecycleDriver = futures::future::Shared<
    futures::future::BoxFuture<'static, Result<bool, Arc<tokio::task::JoinError>>>,
>;
pub(super) type LifecycleResult = futures::future::BoxFuture<
    'static,
    Result<Result<(), ChannelBindingError>, tokio::sync::oneshot::error::RecvError>,
>;

fn retain_lifecycle_driver(
    entry: &ChannelRegistrationEntry,
    handle: tokio::task::JoinHandle<bool>,
) -> LifecycleDriver {
    use futures::FutureExt;
    let driver = handle
        .map(|result| result.map_err(Arc::new))
        .boxed()
        .shared();
    entry.runtime.lock().unwrap().driver = Some(driver.clone());
    driver
}

#[cfg(test)]
tokio::task_local! {
    static BOUND_ROUTE_ADMISSION_BARRIER: (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
}

#[allow(dead_code)] // Source-private vertical slice; no production opt-in yet.
impl super::ChannelRegistry {
    pub(super) fn validate_bound_capture(
        &self,
        capture: &BoundChannelCapture,
        current: &Arc<ChannelRegistrationEntry>,
    ) -> Result<(), ChannelBindingError> {
        if capture
            .ingress_cancellation
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
        {
            return Err(ChannelBindingError::StaleEntry);
        }
        let super::ChannelRegistration::Bound(bound) = &current.registration else {
            return Err(ChannelBindingError::UnboundLegacy);
        };
        if !Arc::ptr_eq(&self.source, &capture.source) {
            return Err(ChannelBindingError::WrongSource);
        }
        if !Arc::ptr_eq(current, &capture.entry) || !Arc::ptr_eq(&current.channel, &capture.channel)
        {
            return Err(ChannelBindingError::StaleEntry);
        }
        if !bound.provider.same_instance(&capture.provider) {
            return Err(ChannelBindingError::WrongProvider);
        }
        if capture.source_revision
            > self
                .source_revision
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Err(ChannelBindingError::StaleEntry);
        }
        if bound.entry_revision != capture.entry_revision
            || bound.descriptor_revision != capture.descriptor_revision
            || bound.descriptor.revision.0 != capture.descriptor_revision
            || bound.descriptor_fingerprint != capture.descriptor_fingerprint
            || canonical_descriptor_fingerprint(&capture.descriptor) != bound.descriptor_fingerprint
        {
            return Err(ChannelBindingError::StaleDescriptor);
        }
        if current.runtime.lock().unwrap().retiring {
            return Err(ChannelBindingError::Retiring);
        }
        Ok(())
    }

    pub(crate) async fn resolve_bound_channel(
        &self,
        capture: BoundChannelCapture,
        visibility: &VisibilityScope,
    ) -> Result<BoundObservation, ChannelBindingError> {
        let _source = self.lifecycle_sync.lock().await;
        let entry = self
            .channels
            .read()
            .await
            .get(&super::ChannelId::new(&capture.descriptor.id.name))
            .cloned()
            .ok_or(ChannelBindingError::NotFound)?;
        self.validate_bound_capture(&capture, &entry)?;
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            unreachable!()
        };
        if visibility != &bound.descriptor.visibility {
            return Err(ChannelBindingError::WrongVisibility);
        }
        let owner_generation = bound
            .ownership
            .generation(&bound.descriptor.id, visibility)
            .ok_or(BindingValidationError::MissingBinding)?;
        bound.ownership.with_current_binding(
            &bound.descriptor.id,
            visibility,
            owner_generation,
            &bound.contract.owner,
            &bound.contract.lifetime,
            || {
                bound
                    .provider
                    .with_call_admission(capture.provider_generation, || ())
            },
        )??;
        Ok(BoundObservation {
            capture,
            owner_generation,
            visibility: visibility.clone(),
        })
    }

    /// The ticket and owned task are committed without an intervening await.
    pub(crate) async fn send_bound_once(
        &self,
        observation: BoundObservation,
        message: super::OutboundMessage,
    ) -> Result<tokio::sync::oneshot::Receiver<BoundCompletion>, ChannelBindingError> {
        self.admit_bound_send(observation, message, None, None, None, None)
            .await
            .map(|(receiver, _)| receiver)
    }

    pub(super) async fn admit_bound_send(
        &self,
        observation: BoundObservation,
        message: super::OutboundMessage,
        receipt: Option<&ingress::IngressReceipt>,
        expected: Option<&BoundDeliveryIdentity>,
        replay: Option<(&crate::gateway::delivery_queue::DeliveryStore, i64)>,
        delivery: Option<&crate::event::global_bus::LiveDelivery>,
    ) -> Result<
        (
            tokio::sync::oneshot::Receiver<BoundCompletion>,
            Option<BoundDeliveryIdentity>,
        ),
        ChannelBindingError,
    > {
        use futures::FutureExt;
        let super::ChannelRegistration::Bound(captured) = &observation.capture.entry.registration
        else {
            return Err(ChannelBindingError::UnboundLegacy);
        };
        let independent =
            receipt.is_none() && expected.is_none_or(|proof| proof.run_origin.is_none());
        let destination = if let Some(authority) = &captured.contract.delivery {
            if expected.is_some_and(|proof| {
                proof.account != authority.account
                    || proof.route.conversation != message.conversation_id.as_str()
                    || proof.route.reply_to.as_deref()
                        != message.reply_to.as_ref().map(|id| id.as_str())
            }) {
                return Err(ChannelBindingError::UnprovedDestination);
            }
            if independent && authority.route(&message).is_none() {
                Some(
                    self.reauthorize_bound_destination(&observation, &message)
                        .await,
                )
            } else {
                None
            }
        } else {
            None
        };
        #[cfg(test)]
        if receipt.is_some() || destination.as_ref().is_some_and(Result::is_ok) {
            if let Ok((captured, resume)) = BOUND_ROUTE_ADMISSION_BARRIER.try_with(Clone::clone) {
                captured.notify_one();
                resume.notified().await;
            }
        }
        let _source = self.lifecycle_sync.lock().await;
        self.ensure_channel_admission_open()?;
        let entry = self
            .channels
            .read()
            .await
            .get(&super::ChannelId::new(
                &observation.capture.descriptor.id.name,
            ))
            .cloned()
            .ok_or(ChannelBindingError::NotFound)?;
        let saved = self.lock_feishu_saved_config(&entry).await;
        let channel_id = super::ChannelId::new(observation.channel_id());
        self.validate_bound_capture(&observation.capture, &entry)?;
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            unreachable!()
        };
        if observation.visibility != bound.descriptor.visibility {
            return Err(ChannelBindingError::WrongVisibility);
        }
        self.with_current_feishu_policy(&entry, &channel_id, saved.as_deref(), || {
            bound.ownership.with_current_binding(
                &bound.descriptor.id,
                &observation.visibility,
                observation.owner_generation,
                &bound.contract.owner,
                &bound.contract.lifetime,
                || {
                    bound.provider.with_call_admission(
                        observation.capture.provider_generation,
                        || {
                            let destination = destination.transpose()?;
                            let (mut runtime, poisoned) = lock_runtime(&entry);
                            if poisoned {
                                // The lifecycle state may be half-updated: refuse
                                // new work rather than admit it against an unknown
                                // state.
                                return Err(ChannelBindingError::Busy);
                            }
                            // Join completed tasks before reusing bounded execution slots.
                            runtime.executions.retain_mut(|task| {
                                match (&mut *task).now_or_never() {
                                    Some(Ok(())) => false,
                                    Some(Err(_)) => true,
                                    None => true,
                                }
                            });
                            if runtime.executions.len() >= 32 {
                                return Err(ChannelBindingError::Busy);
                            }
                            let id = &bound.descriptor.id.name;
                            let identity = if let Some(authority) = &bound.contract.delivery {
                                let run_origin = expected
                                    .and_then(|proof| proof.run_origin.clone())
                                    .or_else(|| receipt.map(ingress::IngressReceipt::run_origin));
                                let route = match &destination {
                                    Some(proof) => {
                                        let (token, route, _) = proof;
                                        if !self
                                            .bound_ingress
                                            .lock()
                                            .unwrap()
                                            .destination_is_current(
                                                &super::ChannelId::new(id),
                                                *token,
                                            )
                                        {
                                            return Err(ChannelBindingError::UnprovedDestination);
                                        }
                                        route
                                    }
                                    None => authority
                                        .route(&message)
                                        .or_else(|| {
                                            run_origin.as_ref()?.observed_route.as_ref().filter(
                                                |route| {
                                                    route.conversation
                                                        == message.conversation_id.as_str()
                                                        && route.reply_to.as_deref()
                                                            == message
                                                                .reply_to
                                                                .as_ref()
                                                                .map(|id| id.as_str())
                                                },
                                            )
                                        })
                                        .ok_or(ChannelBindingError::UnprovedDestination)?,
                                };
                                if let Some(run) = &run_origin {
                                    if run.entry_revision != observation.capture.entry_revision
                                        || run.provider_generation
                                            != observation.capture.provider_generation
                                        || run.owner_generation != observation.owner_generation.0
                                        || !self
                                            .bound_ingress
                                            .lock()
                                            .unwrap()
                                            .is_current(&super::ChannelId::new(id), run.lineage)
                                    {
                                        return Err(ChannelBindingError::UnprovedDestination);
                                    }
                                }
                                Some(BoundDeliveryIdentity {
                                    account: authority.account.clone(),
                                    route: route.clone(),
                                    run_origin,
                                })
                            } else {
                                None
                            };
                            let replay_authority = expected
                                .and_then(|proof| proof.run_origin.as_ref())
                                .map(|origin| {
                                    self.bound_ingress
                                        .lock()
                                        .unwrap()
                                        .replay_authority(&super::ChannelId::new(id), origin)
                                        .ok_or(ChannelBindingError::UnprovedDestination)
                                })
                                .transpose()?;
                            // Hold the original authorization through the claim and admission.
                            // The transport task owns no policy guards.
                            let _approval = if let Some(receipt) = receipt {
                                Some(
                                    receipt
                                        .effect_permit()
                                        .ok_or(ChannelBindingError::UnprovedDestination)?,
                                )
                            } else {
                                replay_authority
                                    .as_ref()
                                    .or_else(|| {
                                        destination.as_ref().map(|(_, _, authority)| authority)
                                    })
                                    .map(|authority| {
                                        authority
                                            .permit()
                                            .ok_or(ChannelBindingError::UnprovedDestination)
                                    })
                                    .transpose()?
                            };
                            if let Some((store, row)) = replay {
                                if expected.is_none() || identity.as_ref() != expected {
                                    return Err(ChannelBindingError::UnprovedDestination);
                                }
                                if !matches!(store.begin_replay(row, id), Ok(true)) {
                                    return Err(ChannelBindingError::ReplayRefused);
                                }
                            }
                            let (sender, receiver) = tokio::sync::oneshot::channel();
                            let ticket = AdmittedWork {
                                observation: observation.clone(),
                            };
                            runtime.active_work += 1;
                            let channels = self.channels.clone();
                            let lifecycle = self.lifecycle_sync.clone();
                            let release = ActiveWorkRelease::new(entry.clone());
                            let delivery = delivery.cloned();
                            runtime.executions.push(tokio::spawn(async move {
                                let mut sender = sender;
                                let channel = &ticket.observation.capture.channel;
                                let result = if let Some(delivery) = delivery {
                                    let send = async {
                                        // Admission spawned this task while holding the lifecycle lock.
                                        drop(lifecycle.lock().await);
                                        let channel = channel.read().await;
                                        let operation = delivery.commit(|| {
                                            use crate::gateway::interfaces::feishu::bound::FeishuBoundChannel;
                                            if let Some(feishu) = channel.as_any().and_then(|adapter| adapter.downcast_ref::<FeishuBoundChannel>()) {
                                                (feishu.send_guarded(message, delivery.clone()), true)
                                            } else {
                                                (channel.send(message), false)
                                            }
                                        });
                                        drop(channel);
                                        match operation {
                                            // The Feishu IPC writer owns the check after enqueue.
                                            Some((operation, true)) => Some(operation.await),
                                            Some((operation, false)) => delivery.run(operation).await,
                                            None => None,
                                        }
                                    };
                                    tokio::select! {
                                        biased;
                                        _ = sender.closed() => return,
                                        result = send => result.unwrap_or(Err(ChannelError::DeliveryIndeterminate)),
                                    }
                                } else {
                                    let operation = {
                                        let channel = channel.read().await;
                                        channel.send(message)
                                    };
                                    operation.await
                                };
                                let _source = lifecycle.lock().await;
                                let id = super::ChannelId::new(
                                    &ticket.observation.capture.descriptor.id.name,
                                );
                                let current = channels.read().await.get(&id).cloned();
                                Self::complete_bound_work(
                                    ticket, current, result, sender, &release,
                                );
                            }));
                            Ok((receiver, identity))
                        },
                    )?
                },
            )?
        })?
    }

    fn complete_bound_work(
        ticket: AdmittedWork,
        current: Option<Arc<ChannelRegistrationEntry>>,
        result: super::ChannelResult<super::SendResult>,
        sender: tokio::sync::oneshot::Sender<BoundCompletion>,
        release: &ActiveWorkRelease,
    ) {
        let observation = &ticket.observation;
        let original = &observation.capture.entry;
        let mut handoff = Some((result, sender));
        let accepted = {
            let super::ChannelRegistration::Bound(bound) = &original.registration else {
                unreachable!()
            };
            let ownership_result = bound.ownership.with_current_binding(
                &bound.descriptor.id,
                &observation.visibility,
                observation.owner_generation,
                &bound.contract.owner,
                &bound.contract.lifetime,
                || {
                    bound
                        .provider
                        .with_admitted_completion(observation.capture.provider_generation, || {
                            let Some(current) = current.as_ref() else {
                                return Err(ChannelBindingError::NotFound);
                            };
                            if !Arc::ptr_eq(current, original) {
                                return Err(ChannelBindingError::StaleEntry);
                            }
                            let (mut runtime, _poisoned) = lock_runtime(original);
                            if runtime.retiring {
                                return Err(ChannelBindingError::Retiring);
                            }
                            release.mark_released();
                            runtime.active_work = runtime
                                .active_work
                                .checked_sub(1)
                                .expect("live original ticket");
                            let (result, sender) = handoff.take().expect("one completion handoff");
                            let _ = sender.send(BoundCompletion::Accepted(result));
                            Ok(())
                        })
                        .map_err(ChannelBindingError::from)
                        .and_then(|result| result)
                },
            );
            ownership_result
                .map_err(ChannelBindingError::from)
                .and_then(|result| result)
        };
        if let Err(error) = accepted {
            let (mut runtime, _poisoned) = lock_runtime(original);
            release.mark_released();
            runtime.active_work = runtime
                .active_work
                .checked_sub(1)
                .expect("live original ticket");
            let (_, sender) = handoff
                .take()
                .expect("stale completion has not been accepted");
            let _ = sender.send(BoundCompletion::DiscardedStale(error));
        }
        original.drained.notify_waiters();
    }

    pub(crate) async fn replace_bound_channel(
        self: &Arc<Self>,
        channel_id: &super::ChannelId,
        channel: Box<dyn super::Channel>,
        contract: ChannelLifecycleContract,
        ownership: Arc<OwnershipTree>,
        initial: ChannelInitialState,
    ) -> Result<super::ChannelId, ChannelBindingError> {
        self.replace_bound_channel_at_intent(
            channel_id, channel, contract, ownership, initial, None, None,
        )
        .await
        .map(|_| channel_id.clone())
    }

    pub(super) async fn replace_bound_channel_at_intent(
        self: &Arc<Self>,
        channel_id: &super::ChannelId,
        channel: Box<dyn super::Channel>,
        contract: ChannelLifecycleContract,
        ownership: Arc<OwnershipTree>,
        initial: ChannelInitialState,
        revision: Option<u64>,
        authority: Option<RetirementAuthority<'_>>,
    ) -> Result<Arc<ChannelRegistrationEntry>, ChannelBindingError> {
        let candidate_id = channel.id().clone();
        if candidate_id != *channel_id {
            return Err(ChannelBindingError::InvalidContract);
        }
        let _source_publication = self.source_publication_sync.lock().await;
        self.ensure_channel_admission_open()?;
        let _reserved = self.reserve_installation()?;
        let preflight_revision = self.next_bound_revision()?;
        let preflight_descriptor_revision = self.next_bound_descriptor_revision()?;
        let candidate = self.prepare_bound_entry(
            channel,
            contract,
            ownership,
            initial,
            preflight_revision,
            preflight_descriptor_revision,
        )?;
        let (incumbent, receiver, marker) = {
            let _publication = self.lifecycle_sync.lock().await;
            let intent = self.lock_feishu_revision(channel_id, revision).await?;
            let incumbent = self
                .begin_bound_retirement_at_intent(
                    channel_id,
                    intent.as_deref(),
                    authority.as_ref(),
                    Some(&candidate),
                )
                .await?;
            let (receiver, marker) = self.spawn_bound_retirement(&incumbent)?;
            (incumbent, receiver, marker)
        };
        self.await_bound_retirement(&incumbent, receiver).await?;
        self.commit_bound_replacement(channel_id, incumbent, marker, candidate, revision)
            .await
    }

    pub(crate) async fn unregister_bound_channel(
        self: &Arc<Self>,
        channel_id: &super::ChannelId,
    ) -> Result<(), ChannelBindingError> {
        self.unregister_bound_channel_at_intent(channel_id, None)
            .await
    }

    pub(super) async fn unregister_bound_channel_at_intent(
        self: &Arc<Self>,
        channel_id: &super::ChannelId,
        revision: Option<u64>,
    ) -> Result<(), ChannelBindingError> {
        let _source_publication = self.source_publication_sync.lock().await;
        let _ = self.next_bound_revision()?;
        let _ = self.next_bound_descriptor_revision()?;
        let (incumbent, receiver, marker) = {
            let _publication = self.lifecycle_sync.lock().await;
            let _intent = self.lock_feishu_revision(channel_id, revision).await?;
            let incumbent = self
                .begin_bound_retirement_at_intent(channel_id, None, None, None)
                .await?;
            self.invalidate_bound_ingress_locked(channel_id);
            let (receiver, marker) = self.spawn_bound_retirement(&incumbent)?;
            (incumbent, receiver, marker)
        };
        self.await_bound_retirement(&incumbent, receiver).await?;
        self.commit_bound_unregistration(channel_id, incumbent, marker, revision)
            .await
    }

    pub(super) fn next_bound_revision(&self) -> Result<u64, ChannelBindingError> {
        self.source_revision
            .load(std::sync::atomic::Ordering::Relaxed)
            .checked_add(1)
            .ok_or(ChannelBindingError::PublicationExhausted)
    }

    fn next_bound_descriptor_revision(&self) -> Result<u64, ChannelBindingError> {
        self.descriptor_revision
            .load(std::sync::atomic::Ordering::Relaxed)
            .checked_add(1)
            .ok_or(ChannelBindingError::DescriptorPublicationExhausted)
    }

    fn advance_bound_revision(&self) -> Result<u64, ChannelBindingError> {
        self.try_advance_source_revision()
    }

    fn advance_bound_descriptor_revision(&self) -> Result<u64, ChannelBindingError> {
        self.try_advance_descriptor_revision()
    }

    pub(super) async fn lock_feishu_revision(
        &self,
        id: &super::ChannelId,
        revision: Option<u64>,
    ) -> Result<Option<tokio::sync::RwLockReadGuard<'_, crate::Config>>, ChannelBindingError> {
        let Some(revision) = revision else {
            return Ok(None);
        };
        let (config, _, _) = self
            .feishu_source
            .as_ref()
            .ok_or(ChannelBindingError::StaleEntry)?;
        let saved = config.read().await;
        if saved.feishu_intent_revision(id.as_str()) != revision {
            return Err(ChannelBindingError::StaleEntry);
        }
        Ok(Some(saved))
    }

    #[cfg(not(test))]
    async fn begin_bound_retirement_locked(
        &self,
        id: &super::ChannelId,
    ) -> Result<Arc<ChannelRegistrationEntry>, ChannelBindingError> {
        self.begin_bound_retirement_at_intent(id, None, None, None)
            .await
    }

    fn with_retirement_authority<T>(
        &self,
        id: &super::ChannelId,
        entry: &Arc<ChannelRegistrationEntry>,
        saved: Option<&crate::Config>,
        authority: Option<&RetirementAuthority<'_>>,
        admit: impl FnOnce() -> Result<T, ChannelBindingError>,
    ) -> Result<T, ChannelBindingError> {
        let Some(authority) = authority else {
            return admit();
        };
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            return Err(ChannelBindingError::StaleEntry);
        };
        if !authority
            .incumbent
            .is_some_and(|observed| Arc::ptr_eq(observed, entry))
            || authority.provider != Some(bound.provider.snapshot())
        {
            return Err(ChannelBindingError::StaleEntry);
        }
        let Some(config) = authority.config else {
            return admit();
        };
        let Some((_, vault, _)) = self.feishu_source.as_ref() else {
            return Err(ChannelBindingError::StaleEntry);
        };
        let saved = saved.ok_or(ChannelBindingError::StaleEntry)?;
        vault.with_secret_reader(|read| {
            let current = Self::resolve_saved_feishu_with(saved, id, read)
                .ok_or(ChannelBindingError::StaleEntry)?;
            if &current.1 != config {
                return Err(ChannelBindingError::StaleEntry);
            }
            admit()
        })
    }

    async fn begin_bound_retirement_at_intent(
        &self,
        id: &super::ChannelId,
        saved: Option<&crate::Config>,
        authority: Option<&RetirementAuthority<'_>>,
        replacement: Option<&ChannelRegistrationEntry>,
    ) -> Result<Arc<ChannelRegistrationEntry>, ChannelBindingError> {
        use crate::capability::provider::ProviderState;
        use futures::FutureExt;
        let entry = self
            .channels
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or(ChannelBindingError::NotFound)?;
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            return Err(ChannelBindingError::UnboundLegacy);
        };
        let _ = self.next_bound_revision()?;
        let mut desired = self.desired_state.write().await;
        self.with_retirement_authority(id, &entry, saved, authority, || {
            let (mut runtime, _poisoned) = lock_runtime(&entry);
            if let Some(driver) = &mut runtime.driver {
                match driver.now_or_never() {
                    Some(Ok(true)) => {
                        runtime.driver = None;
                        if runtime.retiring {
                            runtime.operation = None;
                            runtime.retiring = false;
                            runtime.residual = ChannelCleanupResidual::default();
                        }
                    }
                    Some(Ok(false)) if bound.provider.state() == ProviderState::Failed => {
                        runtime.driver = None;
                    }
                    Some(Ok(false)) => return Err(ChannelBindingError::Busy),
                    Some(Err(_)) => return Err(ChannelBindingError::Busy),
                    None => return Err(ChannelBindingError::Busy),
                }
            }
            let state = bound.provider.state();
            if runtime.operation.is_some() && state != ProviderState::Failed {
                return Err(ChannelBindingError::Busy);
            }
            if matches!(state, ProviderState::Ready | ProviderState::Starting) {
                bound.provider.transition(ProviderState::Stopping)?;
                self.notify_channel_instances();
            }
            runtime.operation = Some(Arc::new(()));
            runtime.retiring = true;
            runtime.residual.transport_may_be_live |= matches!(
                state,
                ProviderState::Ready | ProviderState::Starting | ProviderState::Stopping
            ) || runtime.forwarder.is_some();
            if let Some(super::ChannelRegistration::Bound(next)) =
                replacement.map(|entry| &entry.registration)
            {
                if bound.contract.ingress.is_some()
                    && (bound.contract.ingress != next.contract.ingress
                        || bound.contract.visibility != next.contract.visibility
                        || bound.contract.owner != next.contract.owner
                        || bound.contract.lifetime != next.contract.lifetime
                        || !Arc::ptr_eq(&bound.ownership, &next.ownership))
                {
                    self.block_bound_ingress_locked(id);
                }
            }
            desired.insert(id.clone(), super::DesiredChannelState::Stopped);
            Ok(())
        })?;
        Ok(entry)
    }

    fn spawn_bound_retirement(
        self: &Arc<Self>,
        entry: &Arc<ChannelRegistrationEntry>,
    ) -> Result<
        (
            tokio::sync::oneshot::Receiver<Result<(), ChannelBindingError>>,
            Arc<()>,
        ),
        ChannelBindingError,
    > {
        let marker = {
            let (runtime, poisoned) = lock_runtime(entry);
            if poisoned {
                // A previous lifecycle operation may not have finished, so the
                // marker it left behind cannot be trusted.
                return Err(ChannelBindingError::Busy);
            }
            runtime.operation.clone().ok_or(ChannelBindingError::Busy)?
        };
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let source = self.clone();
        let original = entry.clone();
        let driver_marker = marker.clone();
        let driver = tokio::spawn(async move {
            let result = source.drain_bound(&original, &driver_marker, true).await;
            let succeeded = result.is_ok();
            let _ = sender.send(result);
            succeeded
        });
        let _ = retain_lifecycle_driver(entry, driver);
        Ok((receiver, marker))
    }

    async fn await_bound_retirement(
        &self,
        entry: &Arc<ChannelRegistrationEntry>,
        receiver: tokio::sync::oneshot::Receiver<Result<(), ChannelBindingError>>,
    ) -> Result<(), ChannelBindingError> {
        let result = receiver.await.map_err(|_| ChannelBindingError::Runtime {
            phase: ChannelRuntimePhase::Stop,
            error: "retirement driver dropped before reporting cleanup".into(),
            residual: entry.runtime.lock().unwrap().residual.clone(),
        })?;
        // Keep the completion attached until the marker is committed. A
        // cancelled waiter leaves the entry recoverable by the next operation.
        let driver = entry.runtime.lock().unwrap().driver.clone();
        if let Some(driver) = driver {
            if let Err(error) = driver.await {
                return Err(self.bound_cleanup_error(entry, error.to_string()));
            }
        }
        result
    }

    async fn commit_bound_replacement(
        &self,
        id: &super::ChannelId,
        incumbent: Arc<ChannelRegistrationEntry>,
        marker: Arc<()>,
        candidate: Arc<ChannelRegistrationEntry>,
        revision: Option<u64>,
    ) -> Result<Arc<ChannelRegistrationEntry>, ChannelBindingError> {
        let _source = self.lifecycle_sync.lock().await;
        let _intent = self
            .retirement_commit_intent(id, &incumbent, &marker, revision)
            .await?;
        self.commit_bound_replacement_locked(id, incumbent, marker, candidate)
            .await
    }

    async fn retirement_commit_intent(
        &self,
        id: &super::ChannelId,
        incumbent: &ChannelRegistrationEntry,
        marker: &Arc<()>,
        revision: Option<u64>,
    ) -> Result<Option<tokio::sync::RwLockReadGuard<'_, crate::Config>>, ChannelBindingError> {
        let result = self.lock_feishu_revision(id, revision).await;
        if result.is_err() {
            let (mut runtime, poisoned) = lock_runtime(incumbent);
            if !poisoned
                && runtime
                    .operation
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, marker))
            {
                runtime.operation = None;
                runtime.retiring = false;
                runtime.feishu_ready = None;
            }
        }
        result
    }

    async fn commit_bound_replacement_locked(
        &self,
        id: &super::ChannelId,
        incumbent: Arc<ChannelRegistrationEntry>,
        marker: Arc<()>,
        mut candidate: Arc<ChannelRegistrationEntry>,
    ) -> Result<Arc<ChannelRegistrationEntry>, ChannelBindingError> {
        let mut channels = self.channels.write().await;
        let current = channels
            .get(id)
            .cloned()
            .ok_or(ChannelBindingError::NotFound)?;
        if !Arc::ptr_eq(&current, &incumbent)
            || !incumbent
                .runtime
                .lock()
                .unwrap()
                .operation
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &marker))
        {
            return Err(ChannelBindingError::StaleEntry);
        }
        if incumbent.runtime.lock().unwrap().active_work != 0 {
            return Err(ChannelBindingError::Busy);
        }
        let bound = match &mut Arc::get_mut(&mut candidate)
            .ok_or(ChannelBindingError::Busy)?
            .registration
        {
            super::ChannelRegistration::Bound(bound) => bound,
            _ => return Err(ChannelBindingError::InvalidContract),
        };
        let mut desired = self.desired_state.write().await;
        let _ = self.next_bound_revision()?;
        let _ = self.next_bound_descriptor_revision()?;
        let mut installation = self.instance_installation()?;
        let source_revision = self.advance_bound_revision()?;
        let descriptor_revision = self.advance_bound_descriptor_revision()?;
        if let super::ChannelRegistration::Bound(previous) = &incumbent.registration {
            bound.owner_registration = previous.owner_registration.clone();
        }
        bound.entry_revision = source_revision;
        bound.descriptor_revision = descriptor_revision;
        bound.descriptor.revision =
            crate::capability::descriptor::CapabilityRevision(descriptor_revision);
        bound.descriptor_fingerprint = canonical_descriptor_fingerprint(&bound.descriptor);
        installation.publish_channel_instance(&mut channels, id, candidate.clone())?;
        self.allow_bound_ingress_publication_locked(id);
        desired.insert(id.clone(), super::DesiredChannelState::Stopped);
        self.notify_channel_instances();
        Ok(candidate)
    }

    async fn commit_bound_unregistration(
        &self,
        id: &super::ChannelId,
        incumbent: Arc<ChannelRegistrationEntry>,
        marker: Arc<()>,
        revision: Option<u64>,
    ) -> Result<(), ChannelBindingError> {
        let _source = self.lifecycle_sync.lock().await;
        let _intent = self
            .retirement_commit_intent(id, &incumbent, &marker, revision)
            .await?;
        let mut channels = self.channels.write().await;
        let current = channels
            .get(id)
            .cloned()
            .ok_or(ChannelBindingError::NotFound)?;
        if !Arc::ptr_eq(&current, &incumbent)
            || !incumbent
                .runtime
                .lock()
                .unwrap()
                .operation
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &marker))
        {
            return Err(ChannelBindingError::StaleEntry);
        }
        if incumbent.runtime.lock().unwrap().active_work != 0 {
            return Err(ChannelBindingError::Busy);
        }
        let mut desired = self.desired_state.write().await;
        self.advance_bound_revision()?;
        self.advance_bound_descriptor_revision()?;
        if let super::ChannelRegistration::Bound(bound) = &incumbent.registration {
            if let Some(token) = &bound.owner_registration {
                bound.ownership.rollback_if_matches(token);
            }
        }
        channels.remove(id);
        desired.remove(id);
        self.notify_channel_instance_unregistered(id, &incumbent);
        Ok(())
    }

    async fn admit_bound_start(
        &self,
        id: &super::ChannelId,
        expected: Option<&Arc<ChannelRegistrationEntry>>,
    ) -> Result<(Arc<ChannelRegistrationEntry>, Arc<()>, u64), ChannelBindingError> {
        use crate::capability::provider::ProviderState;
        use futures::FutureExt;
        self.ensure_channel_admission_open()?;
        let entry = self
            .channels
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or(ChannelBindingError::NotFound)?;
        if expected.is_some_and(|expected| !Arc::ptr_eq(expected, &entry)) {
            return Err(ChannelBindingError::StaleEntry);
        }
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            return Err(ChannelBindingError::UnboundLegacy);
        };
        self.ensure_feishu_unpublished_reaped(id)
            .map_err(|_| ChannelBindingError::Busy)?;
        let (mut runtime, _poisoned) = lock_runtime(&entry);
        if runtime.retiring {
            return Err(ChannelBindingError::Busy);
        }
        if let Some(driver) = &mut runtime.driver {
            match driver.now_or_never() {
                Some(Ok(true)) => runtime.driver = None,
                Some(Ok(false)) if bound.provider.state() == ProviderState::Failed => {
                    runtime.driver = None;
                }
                Some(Ok(false)) => return Err(ChannelBindingError::Busy),
                Some(Err(_)) => return Err(ChannelBindingError::Busy),
                None => return Err(ChannelBindingError::Busy),
            }
        }
        if runtime.operation.is_some()
            || runtime.driver.is_some()
            || runtime.active_work != 0
            || runtime.forwarder.is_some()
        {
            return Err(ChannelBindingError::Busy);
        }
        let generation = bound
            .provider
            .transition(crate::capability::provider::ProviderState::Starting)?
            .generation;
        let marker = Arc::new(());
        runtime.operation = Some(marker.clone());
        runtime.residual.transport_may_be_live = true;
        drop(runtime);
        self.notify_channel_instances();
        Ok((entry, marker, generation))
    }

    #[cfg(test)]
    pub(crate) async fn start_bound_channel_compat(
        self: &Arc<Self>,
        id: &super::ChannelId,
    ) -> Result<(), ChannelBindingError> {
        let (entry, marker, generation) = {
            let _source = self.lifecycle_sync.lock().await;
            self.admit_bound_start(id, None).await?
        };
        let result = self.activate_bound(id, &entry, &marker, generation).await;
        self.notify_channel_instances();
        result
    }

    pub(crate) async fn start_bound_channel(
        self: &Arc<Self>,
        id: &super::ChannelId,
    ) -> Result<LifecycleResult, ChannelBindingError> {
        self.start_published_bound_channel(id, None)
            .await
            .map(|(result, _)| result)
    }

    pub(super) async fn start_published_bound_channel(
        self: &Arc<Self>,
        id: &super::ChannelId,
        expected: Option<&Arc<ChannelRegistrationEntry>>,
    ) -> Result<(LifecycleResult, u64), ChannelBindingError> {
        let _source = self.lifecycle_sync.lock().await;
        let (entry, marker, generation) = self.admit_bound_start(id, expected).await?;
        Ok((
            self.spawn_bound_start(id, &entry, marker, generation),
            generation,
        ))
    }

    fn spawn_bound_start(
        self: &Arc<Self>,
        id: &super::ChannelId,
        entry: &Arc<ChannelRegistrationEntry>,
        marker: Arc<()>,
        generation: u64,
    ) -> LifecycleResult {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let source = self.clone();
        let id = id.clone();
        let original = entry.clone();
        let driver = tokio::spawn(async move {
            let result = source
                .activate_bound(&id, &original, &marker, generation)
                .await;
            source.notify_channel_instances();
            let succeeded = result.is_ok();
            let _ = sender.send(result);
            succeeded
        });
        let driver = retain_lifecycle_driver(entry, driver);
        Box::pin(async move {
            let _ = driver.await;
            receiver.await
        })
    }

    pub(super) async fn wait_for_bound_driver(&self, id: &super::ChannelId) {
        let driver = self
            .channels
            .read()
            .await
            .get(id)
            .and_then(|entry| entry.runtime.lock().unwrap().driver.clone());
        if let Some(driver) = driver {
            let _ = driver.await;
        }
    }

    async fn activate_bound(
        self: &Arc<Self>,
        id: &super::ChannelId,
        entry: &Arc<ChannelRegistrationEntry>,
        marker: &Arc<()>,
        generation: u64,
    ) -> Result<(), ChannelBindingError> {
        use crate::capability::provider::ProviderState;
        use crate::gateway::interfaces::feishu::bound::FeishuBoundChannel;
        use aleph_feishu_provider_ipc::Admission;
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            unreachable!()
        };
        let mut saved_activation = None;
        let mut saved_channel_policy = None;
        let mut is_feishu = false;
        let setup = {
            let mut channel = entry.channel.write().await;
            let inbound = channel.inbound_subscribe();
            let started = if let Some(feishu) = channel
                .as_any_mut()
                .and_then(|adapter| adapter.downcast_mut::<FeishuBoundChannel>())
            {
                is_feishu = true;
                if let Some((config, vault, _)) = &self.feishu_source {
                    saved_activation = Self::resolve_saved_feishu(&*config.read().await, vault, id)
                        .filter(|(_, resolved, revision)| {
                            feishu
                                .intent_revision
                                .is_none_or(|expected| expected == *revision)
                                && feishu.matches_saved_activation(resolved.clone())
                        });
                    saved_channel_policy =
                        saved_activation
                            .as_ref()
                            .and_then(|(declared, resolved, _)| {
                                super::super::channel_policy::parse_channel_activation_policy(
                                    "feishu", resolved, declared,
                                )
                                .ok()
                            });
                }
                if self.feishu_source.is_some() && saved_channel_policy.is_none() {
                    Err(super::ChannelError::Busy(
                        "Feishu saved authorization changed before activation".into(),
                    ))
                } else {
                    let owner_generation = bound
                        .ownership
                        .generation(&bound.descriptor.id, &bound.descriptor.visibility);
                    let source = Arc::downgrade(self);
                    let entry = Arc::downgrade(entry);
                    feishu
                        .start_bound(generation, move |message| {
                            let source = source.clone();
                            let entry = entry.clone();
                            async move {
                                let (Some(source), Some(entry), Some(owner_generation)) =
                                    (source.upgrade(), entry.upgrade(), owner_generation)
                                else {
                                    return Admission::Retry;
                                };
                                let Some(observation) = BoundObservation::from_activation(
                                    &entry,
                                    generation,
                                    owner_generation,
                                ) else {
                                    return Admission::Retry;
                                };
                                match source.admit_bound_ingress(&observation, message).await {
                                    ingress::IngressAdmission::Accepted
                                    | ingress::IngressAdmission::Ignored => Admission::Accepted,
                                    ingress::IngressAdmission::AlreadyAccepted => {
                                        Admission::Duplicate
                                    }
                                    ingress::IngressAdmission::Retryable
                                    | ingress::IngressAdmission::Stale => Admission::Retry,
                                }
                            }
                        })
                        .await
                }
            } else {
                channel.start().await
            };
            match started {
                Ok(()) => Ok((
                    inbound,
                    channel
                        .transport_exit()
                        .map(|exit| (exit, channel.state().status_handle())),
                    channel.webhook_handler().map(|handler| {
                        (
                            handler,
                            channel.state().status_handle(),
                            channel.state().health_handle(),
                        )
                    }),
                )),
                Err(error) => Err(error.to_string()),
            }
        };
        let (mut inbound, exit, webhook) = match setup {
            Ok(setup) => setup,
            Err(error) => {
                if is_feishu {
                    return Err(self.fail_feishu_start(entry, error).await?);
                }
                let _source = self.lifecycle_sync.lock().await;
                bound.provider.transition(ProviderState::Failed)?;
                return Err(ChannelBindingError::Runtime {
                    phase: ChannelRuntimePhase::Start,
                    error,
                    residual: entry.runtime.lock().unwrap().residual.clone(),
                });
            }
        };
        #[cfg(test)]
        if is_feishu {
            let barrier = entry.runtime.lock().unwrap().feishu_ready_barrier.take();
            if let Some(barrier) = barrier {
                barrier.0.notify_one();
                barrier.1.notified().await;
            }
        }
        let _source = self.lifecycle_sync.lock().await;
        let saved_config = if let (Some((config, _, _)), Some((_, _, revision))) =
            (&self.feishu_source, &saved_activation)
        {
            let saved = config.read().await;
            if saved.feishu_intent_revision(id.as_str()) != *revision {
                drop(saved);
                drop(_source);
                return Err(self
                    .fail_feishu_start(entry, "Feishu saved intent superseded activation".into())
                    .await?);
            }
            Some(saved)
        } else {
            None
        };
        if let Some((handler, status, health)) = webhook {
            let mounted = if let Some(owner_generation) = bound
                .ownership
                .generation(&bound.descriptor.id, &bound.descriptor.visibility)
            {
                let ingress = Arc::new(BoundWebhookIngress {
                    entry: Arc::downgrade(entry),
                    source: Arc::downgrade(self),
                    generation,
                    owner_generation,
                    health,
                });
                self.webhook_mounts
                    .mount_bound(
                        super::super::webhook_receiver::WebhookMount {
                            handler,
                            inbound: self.inbound_tx.clone(),
                            status,
                            channel_id: id.clone(),
                            source_revision: bound.entry_revision,
                        },
                        ingress,
                    )
                    .await
            } else {
                false
            };
            if !mounted {
                if is_feishu {
                    drop(saved_config);
                    drop(_source);
                    return Err(self
                        .fail_feishu_start(
                            entry,
                            "could not publish the bound webhook route".into(),
                        )
                        .await?);
                }
                if exit.is_some() {
                    drop(_source);
                    let stop = entry.channel.write().await.stop().await;
                    let _source = self.lifecycle_sync.lock().await;
                    bound.provider.transition(ProviderState::Failed)?;
                    let mut runtime = entry.runtime.lock().unwrap();
                    runtime.residual.transport_may_be_live = stop.is_err();
                    return Err(ChannelBindingError::Runtime {
                        phase: ChannelRuntimePhase::Start,
                        error: stop.err().map_or_else(
                            || "could not publish the bound webhook route".into(),
                            |error| error.to_string(),
                        ),
                        residual: runtime.residual.clone(),
                    });
                }
                bound.provider.transition(ProviderState::Failed)?;
                return Err(ChannelBindingError::Runtime {
                    phase: ChannelRuntimePhase::Start,
                    error: "could not publish the bound webhook route".into(),
                    residual: entry.runtime.lock().unwrap().residual.clone(),
                });
            }
        }
        let cancel = tokio_util::sync::CancellationToken::new();
        let cancelled = cancel.clone();
        let cancel_uncommitted = cancel.clone();
        let source = Arc::downgrade(self);
        let watched_entry = Arc::downgrade(entry);
        let watched_id = id.clone();
        let ingress_owner = bound.contract.ingress.as_ref().and_then(|_| {
            bound
                .ownership
                .generation(&bound.descriptor.id, &bound.descriptor.visibility)
        });
        let task = tokio::spawn(async move {
            let watch_exit = async {
                let Some((mut exit, status)) = exit else {
                    return std::future::pending().await;
                };
                let _ = exit.wait_for(|lost| *lost).await;
                if let (Some(source), Some(entry)) = (source.upgrade(), watched_entry.upgrade()) {
                    source
                        .fail_bound_transport(&watched_id, &entry, generation, status)
                        .await;
                }
            };
            let receive_push = async {
                loop {
                    let message = match inbound.recv().await {
                        Ok(message) => message,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(channel = %watched_id, skipped, "Bound provider push stream lagged");
                            continue;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            return std::future::pending().await;
                        }
                    };
                    let Some(owner_generation) = ingress_owner else {
                        continue;
                    };
                    loop {
                        let (Some(source), Some(entry)) =
                            (source.upgrade(), watched_entry.upgrade())
                        else {
                            return;
                        };
                        let Some(observation) =
                            BoundObservation::from_activation(&entry, generation, owner_generation)
                        else {
                            return;
                        };
                        let disposition = source
                            .admit_bound_ingress(&observation, message.clone())
                            .await;
                        drop(source);
                        drop(entry);
                        drop(observation);
                        if disposition != ingress::IngressAdmission::Retryable {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                }
            };
            tokio::select! {
                biased;
                _ = cancelled.cancelled() => {},
                _ = watch_exit => {},
                _ = receive_push => {},
            }
        });
        let current = self
            .channels
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or(ChannelBindingError::NotFound)?;
        let mut desired = self.desired_state.write().await;
        let commit = || {
            bound.provider.with_ready_commit(generation, |_| {
                let (mut runtime, poisoned) = lock_runtime(entry);
                if poisoned {
                    return Err(ChannelBindingError::Busy);
                }
                if !Arc::ptr_eq(&current, entry)
                    || !runtime
                        .operation
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, marker))
                {
                    return Err(ChannelBindingError::StaleEntry);
                }
                runtime.forwarder = Some(OwnedForwarder { cancel, task });
                runtime.feishu_ready =
                    saved_activation
                        .as_ref()
                        .and_then(|(_, resolved, revision)| {
                            super::super::interfaces::feishu::bound::saved_activation_signature(
                                id,
                                resolved.clone(),
                            )
                            .map(|signature| (*revision, signature))
                        });
                runtime.residual.unjoined_forwarder = true;
                runtime.operation = None;
                // The current driver ends without any more I/O; retain its handle
                // until stop joins it (or a later management call observes it).
                desired.insert(id.clone(), super::DesiredChannelState::Running);
                Ok(())
            })
        };
        let committed = match (
            &self.feishu_source,
            saved_config.as_deref(),
            &saved_activation,
        ) {
            (Some((_, vault, policy)), Some(saved), Some(expected)) => {
                vault.with_secret_reader(|read| {
                    if Self::resolve_saved_feishu_with(saved, id, read).as_ref() != Some(expected) {
                        Err(ChannelBindingError::StaleEntry)
                    } else {
                        commit()?;
                        if let Some((activation, pair_loop)) = saved_channel_policy {
                            policy.set_activation(id.as_str(), activation, pair_loop);
                        }
                        Ok(())
                    }
                })
            }
            _ => commit(),
        };
        if let Err(error) = committed {
            cancel_uncommitted.cancel();
            if !is_feishu {
                return Err(error);
            }
            self.webhook_mounts.unmount_channel(id).await;
            drop(desired);
            drop(saved_config);
            drop(_source);
            return Err(self.fail_feishu_start(entry, error.to_string()).await?);
        }
        Ok(())
    }

    async fn fail_feishu_start(
        &self,
        entry: &ChannelRegistrationEntry,
        error: String,
    ) -> Result<ChannelBindingError, ChannelBindingError> {
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            unreachable!()
        };
        let stop = entry.channel.write().await.stop().await;
        let _source = self.lifecycle_sync.lock().await;
        bound
            .provider
            .transition(crate::capability::provider::ProviderState::Failed)?;
        let mut runtime = entry.runtime.lock().unwrap();
        runtime.residual.transport_may_be_live = stop.is_err();
        Ok(ChannelBindingError::Runtime {
            phase: ChannelRuntimePhase::Start,
            error: stop
                .err()
                .map_or(error.clone(), |stop| format!("{error}; cleanup: {stop}")),
            residual: runtime.residual.clone(),
        })
    }

    async fn fail_bound_transport(
        &self,
        id: &super::ChannelId,
        entry: &Arc<ChannelRegistrationEntry>,
        generation: u64,
        status: Arc<tokio::sync::RwLock<super::ChannelStatus>>,
    ) {
        use crate::capability::provider::ProviderState;
        let _source = self.lifecycle_sync.lock().await;
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            return;
        };
        let current = self
            .channels
            .read()
            .await
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, entry));
        if !current || bound.provider.snapshot() != (ProviderState::Ready, generation) {
            return;
        }
        if bound.provider.transition(ProviderState::Failed).is_err() {
            return;
        }
        self.desired_state
            .write()
            .await
            .insert(id.clone(), super::DesiredChannelState::Stopped);
        self.invalidate_bound_ingress_locked(id);
        self.webhook_mounts.unmount_channel(id).await;
        *status.write().await = super::ChannelStatus::Error;
        self.notify_channel_instances();
    }

    async fn admit_bound_stop(
        &self,
        id: &super::ChannelId,
        saved: Option<&crate::Config>,
        authority: Option<&RetirementAuthority<'_>>,
    ) -> Result<(Arc<ChannelRegistrationEntry>, Arc<()>), ChannelBindingError> {
        use crate::capability::provider::ProviderState;
        use futures::FutureExt;
        let entry = self
            .channels
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or(ChannelBindingError::NotFound)?;
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            return Err(ChannelBindingError::UnboundLegacy);
        };
        let mut desired = self.desired_state.write().await;
        let marker = self.with_retirement_authority(id, &entry, saved, authority, || {
            let (mut runtime, _poisoned) = lock_runtime(&entry);
            if let Some(driver) = &mut runtime.driver {
                match driver.now_or_never() {
                    Some(Ok(true)) => {
                        runtime.driver = None;
                        if runtime.retiring {
                            runtime.operation = None;
                            runtime.retiring = false;
                        }
                    }
                    Some(Ok(false)) if bound.provider.state() == ProviderState::Failed => {
                        runtime.driver = None;
                    }
                    _ => return Err(ChannelBindingError::Busy),
                }
            }
            // A live driver must finish before another operation is admitted.
            if runtime.operation.is_some() && bound.provider.state() != ProviderState::Failed {
                return Err(ChannelBindingError::Busy);
            }
            let state = bound.provider.state();
            if matches!(state, ProviderState::Ready | ProviderState::Starting) {
                bound.provider.transition(ProviderState::Stopping)?;
                self.notify_channel_instances();
            }
            let marker = Arc::new(());
            runtime.operation = Some(marker.clone());
            desired.insert(id.clone(), super::DesiredChannelState::Stopped);
            self.invalidate_bound_ingress_locked(id);
            Ok(marker)
        })?;
        Ok((entry, marker))
    }

    #[cfg(test)]
    pub(crate) async fn stop_bound_channel_compat(
        &self,
        id: &super::ChannelId,
    ) -> Result<(), ChannelBindingError> {
        let (entry, marker) = {
            let _source = self.lifecycle_sync.lock().await;
            self.admit_bound_stop(id, None, None).await?
        };
        self.drain_bound(&entry, &marker, false).await
    }

    pub(crate) async fn stop_bound_channel(
        self: &Arc<Self>,
        id: &super::ChannelId,
    ) -> Result<LifecycleResult, ChannelBindingError> {
        self.stop_bound_channel_at_intent(id, None, None).await
    }

    pub(super) async fn stop_bound_channel_at_intent(
        self: &Arc<Self>,
        id: &super::ChannelId,
        revision: Option<u64>,
        authority: Option<RetirementAuthority<'_>>,
    ) -> Result<LifecycleResult, ChannelBindingError> {
        let _source = self.lifecycle_sync.lock().await;
        let intent = self.lock_feishu_revision(id, revision).await?;
        let (entry, marker) = self
            .admit_bound_stop(id, intent.as_deref(), authority.as_ref())
            .await?;
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let source = self.clone();
        let original = entry.clone();
        let driver = tokio::spawn(async move {
            let result = source.drain_bound(&original, &marker, false).await;
            let succeeded = result.is_ok();
            let _ = sender.send(result);
            succeeded
        });
        // Admission and driver publication share the source gate.
        // The driver itself performs no channel I/O under that gate.
        let driver = retain_lifecycle_driver(&entry, driver);
        Ok(Box::pin(async move {
            let _ = driver.await;
            receiver.await
        }))
    }

    async fn drain_bound(
        &self,
        entry: &Arc<ChannelRegistrationEntry>,
        marker: &Arc<()>,
        retiring: bool,
    ) -> Result<(), ChannelBindingError> {
        use crate::capability::provider::ProviderState;
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            unreachable!();
        };
        self.webhook_mounts
            .unmount_channel(&super::ChannelId::new(&bound.descriptor.id.name))
            .await;
        loop {
            let notified = entry.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let (drained, outstanding) = {
                let (runtime, _poisoned) = lock_runtime(entry);
                (runtime.active_work == 0, runtime.active_work)
            };
            if drained {
                break;
            }
            if tokio::time::timeout(BOUND_DRAIN_TIMEOUT, notified)
                .await
                .is_err()
            {
                return Err(self.bound_cleanup_error(
                    entry,
                    format!(
                        "timed out after {}s waiting for {outstanding} admitted work items to drain",
                        BOUND_DRAIN_TIMEOUT.as_secs()
                    ),
                ));
            }
        }
        let (executions, forwarder) = {
            let (mut runtime, _poisoned) = lock_runtime(entry);
            (
                std::mem::take(&mut runtime.executions),
                runtime.forwarder.take(),
            )
        };
        for task in executions {
            if let Err(error) = task.await {
                return Err(self.bound_cleanup_error(entry, error.to_string()));
            }
        }
        if let Some(forwarder) = forwarder {
            forwarder.cancel.cancel();
            if let Err(error) = forwarder.task.await {
                return Err(self.bound_cleanup_error(entry, error.to_string()));
            }
            entry.runtime.lock().unwrap().residual.unjoined_forwarder = false;
        }
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            unreachable!()
        };
        let transport_may_be_live = entry.runtime.lock().unwrap().residual.transport_may_be_live;
        if transport_may_be_live
            || !matches!(
                bound.provider.state(),
                ProviderState::Cold | ProviderState::Discovered | ProviderState::Disabled
            )
        {
            if let Err(error) = entry.channel.write().await.stop().await {
                return Err(self.bound_cleanup_error(entry, error.to_string()));
            }
        }
        let _source = self.lifecycle_sync.lock().await;
        self.complete_bound_retirement(entry, marker, retiring)
    }

    fn complete_bound_retirement(
        &self,
        entry: &Arc<ChannelRegistrationEntry>,
        marker: &Arc<()>,
        retiring: bool,
    ) -> Result<(), ChannelBindingError> {
        use crate::capability::provider::ProviderState;
        let super::ChannelRegistration::Bound(bound) = &entry.registration else {
            unreachable!()
        };
        let (mut runtime, poisoned) = lock_runtime(entry);
        if poisoned {
            return Err(ChannelBindingError::Busy);
        }
        if !runtime
            .operation
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, marker))
        {
            return Err(ChannelBindingError::Busy);
        }
        match bound.provider.state() {
            ProviderState::Stopping | ProviderState::Failed => {
                bound.provider.transition(ProviderState::Stopped)?;
                self.notify_channel_instances();
            }
            _ => {}
        }
        runtime.residual = ChannelCleanupResidual::default();
        if !retiring {
            runtime.operation = None;
            runtime.retiring = false;
        }
        Ok(())
    }

    fn bound_cleanup_error(
        &self,
        entry: &ChannelRegistrationEntry,
        error: String,
    ) -> ChannelBindingError {
        ChannelBindingError::Runtime {
            phase: ChannelRuntimePhase::Stop,
            error,
            residual: {
                let (runtime, _poisoned) = lock_runtime(entry);
                runtime.residual.clone()
            },
        }
    }
}

#[cfg(not(test))]
mod webhook_reconcile;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::manager::SessionKey;
    use crate::capability::descriptor::{
        CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
        CapabilityRevision, ProjectionMetadata, SchemaRef, Service, ServiceRelation,
    };
    use crate::capability::ownership::{LifetimeScope, OwnerRef, RunId, TaskId, VisibilityScope};
    use serde_json::json;

    fn contract(
        schema: serde_json::Value,
    ) -> Result<ChannelLifecycleContract, ChannelBindingError> {
        ChannelLifecycleContract::new(
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            VisibilityScope::default(),
            schema,
            ProjectionMetadata::default(),
        )
    }

    #[tokio::test]
    #[ignore = "requires ALEPH_FEISHU_7A_SERVER pointing to a trusted installed companion"]
    async fn feishu_cold_prepared_child_reaps_and_abandoned_retirement_recovers() {
        use std::sync::atomic::Ordering;

        let server = std::env::var_os("ALEPH_FEISHU_7A_SERVER").unwrap();
        let registry =
            Arc::new(ChannelRegistry::new().with_webhook_ownership(Arc::new(OwnershipTree::new())));
        let id = super::super::ChannelId::new("feishu");
        let config = json!({"app_id":"cli_fixture", "app_secret":"fixture-secret"});
        let (mut channel, contract, ownership) = registry.configured_feishu(&id, config).unwrap();
        let adapter = channel
            .as_any_mut()
            .unwrap()
            .downcast_mut::<crate::gateway::interfaces::feishu::bound::FeishuBoundChannel>()
            .unwrap();
        adapter.set_test_server(server.into());
        registry.preflight_feishu(&id, adapter).await.unwrap();
        let proof = registry.feishu_unpublished.lock().unwrap()[&id].clone();
        assert!(proof.load(Ordering::Acquire));
        registry
            .publish_bound_channel(
                channel,
                contract,
                ownership,
                ChannelInitialState::Cold,
                true,
            )
            .await
            .unwrap();
        registry.feishu_unpublished.lock().unwrap().remove(&id);

        let (entry, receiver) = {
            let _lifecycle = registry.lifecycle_sync.lock().await;
            let entry = registry
                .begin_bound_retirement_at_intent(&id, None, None, None)
                .await
                .unwrap();
            let (receiver, _) = registry.spawn_bound_retirement(&entry).unwrap();
            (entry, receiver)
        };
        registry
            .await_bound_retirement(&entry, receiver)
            .await
            .unwrap();
        assert!(!proof.load(Ordering::Acquire));
        assert!(entry.runtime.lock().unwrap().retiring);
        assert!(registry.start_channel(&id).await.is_err());
        assert!(entry.runtime.lock().unwrap().driver.is_some());

        // A new request recovers the successful drain even when the previous
        // caller left before committing the descriptor removal.
        registry.unregister_bound_channel(&id).await.unwrap();
        assert!(!registry.contains(&id).await);
    }

    #[tokio::test]
    async fn feishu_same_reference_vault_write_fences_retirement() {
        let id = super::super::ChannelId::new("feishu");
        let mut config = crate::Config::default();
        config
            .channels
            .insert(id.as_str().into(), json!({"app_id":"cli_fixture"}));
        let config = Arc::new(tokio::sync::RwLock::new(config));
        let home = tempfile::tempdir().unwrap();
        let vault = Arc::new(crate::gateway::security::SharedTokenManager::new(
            Arc::new(crate::gateway::security::SecurityStore::in_memory().unwrap()),
            home.path().join("fixture.vault"),
        ));
        vault.generate_token().unwrap();
        let key = "channel:feishu:app_secret";
        vault.store_secret(key, "original").unwrap();
        let registry = Arc::new(
            ChannelRegistry::new()
                .with_webhook_ownership(Arc::new(OwnershipTree::new()))
                .with_feishu_source(config.clone(), vault.clone(), Default::default()),
        );
        let (_, captured, revision) =
            ChannelRegistry::resolve_saved_feishu(&*config.read().await, &vault, &id).unwrap();
        let (channel, contract, ownership) =
            registry.configured_feishu(&id, captured.clone()).unwrap();
        registry
            .publish_bound_channel(
                channel,
                contract,
                ownership,
                ChannelInitialState::Cold,
                true,
            )
            .await
            .unwrap();
        let entry = registry.channels.read().await[&id].clone();
        let authority = RetirementAuthority::capture(&captured, Some(&entry));
        // The vault commit is visible before the config revision advances.
        vault.store_secret(key, "replacement").unwrap();
        assert_eq!(
            config.read().await.feishu_intent_revision(id.as_str()),
            revision
        );
        assert!(matches!(
            registry
                .stop_bound_channel_at_intent(&id, Some(revision), Some(authority))
                .await,
            Err(ChannelBindingError::StaleEntry)
        ));
        let (next, contract, ownership) =
            registry.configured_feishu(&id, captured.clone()).unwrap();
        assert!(matches!(
            registry
                .replace_bound_channel_at_intent(
                    &id,
                    next,
                    contract,
                    ownership,
                    ChannelInitialState::Cold,
                    Some(revision),
                    Some(authority),
                )
                .await,
            Err(ChannelBindingError::StaleEntry)
        ));
        assert!(Arc::ptr_eq(&entry, &registry.channels.read().await[&id]));
        assert!(entry.runtime.lock().unwrap().operation.is_none());
    }

    #[test]
    fn lifecycle_contract_rejects_placeholder_and_operation_schema() {
        for schema in [
            json!({}),
            json!(true),
            json!({"type":"object"}),
            json!({"type":"object", "properties":{"message":{"type":"string"}}, "required":["message"]}),
            json!({"input":{"type":"object"},"output":{"type":"string"}}),
        ] {
            assert!(matches!(
                contract(schema),
                Err(ChannelBindingError::InvalidContract)
            ));
        }
        let valid = ChannelLifecycleDeclarationV1::schema();
        for field in [
            "$schema",
            "$id",
            "additionalProperties",
            "required",
            "properties",
        ] {
            let mut missing = valid.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(matches!(
                contract(missing),
                Err(ChannelBindingError::InvalidContract)
            ));
        }
        for field in [
            "declaration_kind",
            "channel_id",
            "provider_transport",
            "lifecycle_model_version",
        ] {
            let mut missing = valid.clone();
            missing["properties"].as_object_mut().unwrap().remove(field);
            assert!(matches!(
                contract(missing),
                Err(ChannelBindingError::InvalidContract)
            ));
        }
        let mut empty = valid.clone();
        empty["required"] = json!([]);
        assert!(matches!(
            contract(empty),
            Err(ChannelBindingError::InvalidContract)
        ));
        assert!(contract(valid).is_ok());
    }

    #[test]
    fn lifecycle_schema_fingerprint_is_canonical() {
        let ordered_a: serde_json::Value =
            serde_json::from_str(r#"{"z":{"b":2,"a":1},"a":["x","y"]}"#).unwrap();
        let ordered_b: serde_json::Value =
            serde_json::from_str(r#"{"a":["x","y"],"z":{"a":1,"b":2}}"#).unwrap();
        assert_eq!(
            canonical_schema_fingerprint(&ordered_a),
            canonical_schema_fingerprint(&ordered_b)
        );
        let mut changed = ordered_a.clone();
        changed["a"] = json!(["y", "x"]);
        assert_ne!(
            canonical_schema_fingerprint(&ordered_a),
            canonical_schema_fingerprint(&changed)
        );
        changed["z"]["a"] = json!(3);
        assert_ne!(
            canonical_schema_fingerprint(&ordered_a),
            canonical_schema_fingerprint(&changed)
        );
        assert_ne!(
            canonical_schema_fingerprint(&ChannelLifecycleDeclarationV1::schema()),
            [0; 32]
        );
        let reordered = serde_json::from_str(r#"{
            "properties": {
                "lifecycle_model_version":{"const":1}, "provider_transport":{"const":"in_process"},
                "channel_id":{"minLength":1,"type":"string"}, "declaration_kind":{"const":"channel-provider-lifecycle"}
            },
            "required":["declaration_kind","channel_id","provider_transport","lifecycle_model_version"],
            "additionalProperties":false,"type":"object",
            "$id":"aleph:gateway:channel-lifecycle-declaration:v1",
            "$schema":"https://json-schema.org/draft/2020-12/schema"
        }"#).unwrap();
        assert!(contract(reordered).is_ok());
    }

    fn descriptor() -> CapabilityDescriptor {
        CapabilityDescriptor {
            id: CapabilityId {
                namespace: "aleph/gateway/channels".into(),
                name: "team/a/b".into(),
            },
            kind: CapabilityKind::Resource,
            schema: SchemaRef {
                version: 1,
                fingerprint: canonical_schema_fingerprint(&ChannelLifecycleDeclarationV1::schema()),
            },
            revision: CapabilityRevision(1),
            lifetime: LifetimeScope::Runtime,
            visibility: VisibilityScope::default(),
            owner: OwnerRef::Runtime,
            services: vec![],
            metadata: ProjectionMetadata::default(),
            facets: CapabilityFacets::new().with(CapabilityFacet::ProviderLifecycle),
        }
    }

    #[test]
    fn descriptor_only_change_changes_full_fingerprint() {
        let before = descriptor();
        let session = SessionKey::with_name("test", "/tmp/channel-binding", Some("named"));
        let mutations: Vec<Box<dyn Fn(&mut CapabilityDescriptor)>> = vec![
            Box::new(|d| d.id.namespace.push('x')),
            Box::new(|d| d.id.name.push('x')),
            Box::new(|d| d.kind = CapabilityKind::Tool),
            Box::new(|d| d.revision.0 += 1),
            Box::new(|d| d.owner = OwnerRef::Run(RunId("run".into()))),
            Box::new(|d| d.owner = OwnerRef::Task(TaskId("task".into()))),
            Box::new({
                let session = session.clone();
                move |d| d.owner = OwnerRef::Session(session.clone())
            }),
            Box::new(|d| d.lifetime = LifetimeScope::External),
            Box::new(|d| d.visibility.principal = Some("principal".into())),
            Box::new(|d| d.visibility.workspace = Some("workspace".into())),
            Box::new(move |d| d.visibility.session = Some(session.clone())),
            Box::new(|d| d.visibility.allowed_kinds = Some(vec!["Resource".into()])),
            Box::new(|d| d.visibility.allowed_ids = Some(vec!["team/a/b".into()])),
            Box::new(|d| d.visibility.approval = Some("approval".into())),
            Box::new(|d| d.metadata.surface = Some("internal".into())),
            Box::new(|d| d.facets = d.facets.with(CapabilityFacet::Callable)),
            Box::new(|d| {
                d.services.push(Service {
                    relation: ServiceRelation::Requires,
                    target: CapabilityId {
                        namespace: "dep".into(),
                        name: "one".into(),
                    },
                })
            }),
        ];
        for mutate in mutations {
            let mut changed = before.clone();
            mutate(&mut changed);
            assert_ne!(
                canonical_descriptor_fingerprint(&before),
                canonical_descriptor_fingerprint(&changed)
            );
            assert_eq!(before.schema.fingerprint, changed.schema.fingerprint);
        }
        for change_version in [false, true] {
            let mut changed = before.clone();
            if change_version {
                changed.schema.version += 1;
            } else {
                changed.schema.fingerprint[0] ^= 1;
            }
            assert_ne!(
                canonical_descriptor_fingerprint(&before),
                canonical_descriptor_fingerprint(&changed)
            );
        }
        let mut services = before.clone();
        services.services = vec![
            Service {
                relation: ServiceRelation::Requires,
                target: CapabilityId {
                    namespace: "dep".into(),
                    name: "one".into(),
                },
            },
            Service {
                relation: ServiceRelation::Provides,
                target: CapabilityId {
                    namespace: "dep".into(),
                    name: "two".into(),
                },
            },
        ];
        let mut changed = services.clone();
        changed.services.reverse();
        assert_ne!(
            canonical_descriptor_fingerprint(&services),
            canonical_descriptor_fingerprint(&changed)
        );
        changed = services.clone();
        changed.services[0].relation = ServiceRelation::Conflicts;
        assert_ne!(
            canonical_descriptor_fingerprint(&services),
            canonical_descriptor_fingerprint(&changed)
        );
        changed = services.clone();
        changed.services[0].target.name.push('x');
        assert_ne!(
            canonical_descriptor_fingerprint(&services),
            canonical_descriptor_fingerprint(&changed)
        );
        changed = services.clone();
        changed.services[0].target.namespace.push('x');
        assert_ne!(
            canonical_descriptor_fingerprint(&services),
            canonical_descriptor_fingerprint(&changed)
        );
        let mut scope = before.clone();
        scope.visibility.allowed_ids = Some(vec!["a".into(), "b".into()]);
        changed = scope.clone();
        changed.visibility.allowed_ids.as_mut().unwrap().reverse();
        assert_ne!(
            canonical_descriptor_fingerprint(&scope),
            canonical_descriptor_fingerprint(&changed)
        );
        changed = before.clone();
        changed.visibility.allowed_ids = Some(vec![]);
        assert_ne!(
            canonical_descriptor_fingerprint(&before),
            canonical_descriptor_fingerprint(&changed)
        );
    }
}
