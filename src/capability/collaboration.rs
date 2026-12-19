//! Runtime collaboration sources. RPC handlers stay owned by the Gateway.
use super::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
    CapabilityRevision, SchemaRef,
};
use super::event_audience::EventAudience;
use super::events::{CapabilityEvent, CapabilityEventEmitter, HandlerResult};
use super::facade::{BackendLease, BackendSourceEvidence, Reference, ResolveError, Zahir};
use super::ownership::{LifetimeScope, OwnerRef, RegistrationToken};
use super::policy_runtime::CapabilityCallContext;
use super::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderState, ProviderTransport,
};
use super::provider_registry::{ProviderEntry, ProviderRegistration, ProviderRegistryError};
use super::zahir_facade::ZahirFacade;
use crate::config::{live_apply, types::ExecutionConfig};
use crate::gateway::{
    caller_identity,
    handlers::{HandlerFn, HandlerRegistry},
    protocol::{JsonRpcRequest, JsonRpcResponse},
};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Weak};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
pub(crate) struct Contract {
    pub owns: fn(&str) -> bool,
    pub event: &'static str,
    pub dependencies: &'static [&'static str],
}

pub(crate) struct Operation {
    pub method: String,
    pub handler: Weak<crate::gateway::handlers::RpcHandler>,
}
impl Operation {
    fn dependencies(&self, contract: &Contract) -> &'static [&'static str] {
        match self.method.as_str() {
            method if method.starts_with("workflow.") => &["tasks"],
            "teams.delete" | "teams.get" => &["tasks"],
            _ => contract.dependencies,
        }
    }

    pub fn visible(&self) -> bool {
        self.handler.strong_count() > 0
            && match caller_identity::current_caller_role().as_deref() {
                None | Some("operator") => true,
                Some("member") => {
                    !crate::gateway::method_admin::method_requires_admin(&self.method)
                }
                _ => false,
            }
    }
}

/// Serialize replacement with live settings, never with the registry lock.
/// Only withdrawn entries awaiting cleanup are retained here.
#[derive(Default)]
pub(super) struct Lifecycle {
    pub change: tokio::sync::Mutex<()>,
    pending: std::sync::Mutex<Vec<ProviderEntry>>,
    runtime: std::sync::OnceLock<Weak<crate::tasks::coordination::runtime::CoordRuntime>>,
    roundtable:
        std::sync::OnceLock<Weak<tokio::sync::Mutex<crate::group_chat::GroupChatOrchestrator>>>,
}

pub(crate) struct Binding {
    pub contract: Contract,
    pub operations: Vec<Operation>,
    pub token: RegistrationToken,
    // Withdrawal rejects fresh calls immediately. Retirement waits for accepted commits.
    pub withdrawn: CancellationToken,
    pub retired: CancellationToken,
    pub roundtable:
        std::sync::OnceLock<Weak<tokio::sync::Mutex<crate::group_chat::GroupChatOrchestrator>>>,
    pub calls: tokio_util::task::TaskTracker,
    pub apply: tokio::sync::Mutex<()>,
    pub runtime: std::sync::OnceLock<Arc<crate::tasks::coordination::runtime::CoordRuntime>>,
    pub stop_error: std::sync::Mutex<Option<String>>,
}

pub(crate) fn id(name: &str) -> CapabilityId {
    CapabilityId {
        namespace: "aleph/agents".into(),
        name: name.into(),
    }
}

pub(crate) fn source_registration(
    name: &str,
    provider: ProviderHandle,
    owns: fn(&str) -> bool,
    event: &'static str,
    dependencies: &'static [&'static str],
) -> ProviderRegistration {
    let mut registration = ProviderRegistration::new(
        CapabilityDescriptor {
            id: id(name),
            kind: CapabilityKind::Agent,
            schema: SchemaRef {
                version: 1,
                fingerprint: Sha256::digest(format!("aleph.agents.{name}.v1")).into(),
            },
            revision: CapabilityRevision(0),
            lifetime: LifetimeScope::Runtime,
            visibility: Default::default(),
            owner: OwnerRef::Runtime,
            services: vec![],
            metadata: Default::default(),
            facets: CapabilityFacets::new()
                .with(CapabilityFacet::ProviderLifecycle)
                .with(CapabilityFacet::Callable)
                .with(CapabilityFacet::EventSource)
                .with(CapabilityFacet::Subscription),
        },
        provider,
    );
    registration.collaboration = Some(Contract {
        owns,
        event,
        dependencies,
    });
    registration
}

pub(crate) fn ingress(name: &str) -> ProviderHandle {
    ProviderHandle::new(ProviderLifecycle::ready(
        ProviderId::new(format!("aleph-{name}-ingress")).expect("native provider id"),
        ProviderTransport::InProcess,
    ))
}

// Only used for the in-process ingress, never for worker process state.
pub(crate) fn set_enabled(handle: &ProviderHandle, enabled: bool) {
    use ProviderState::*;
    let transitions: &[_] = match (handle.state(), enabled) {
        (Ready, false) => &[Stopping, Stopped, Disabled],
        (Disabled, true) => &[Starting, Ready],
        _ => return,
    };
    for state in transitions {
        if handle.transition(*state).is_err() {
            return;
        }
    }
}

impl ZahirFacade {
    pub(crate) fn publish_collaboration(
        &self,
        handlers: &HandlerRegistry,
        mut registration: ProviderRegistration,
    ) -> Result<(), ProviderRegistryError> {
        let contract = registration
            .collaboration
            .expect("native collaboration source");
        let operations = handlers.collaboration_operations(contract.owns);
        if operations.is_empty() {
            let id = &registration.descriptor.id;
            if let Some(binding) = self
                .provider_adapter
                .entry(id)
                .and_then(|entry| entry.collaboration)
            {
                // An empty replacement was already drained by prepare_replacement.
                if self.provider_adapter.registry.withdraw_collaboration(
                    &self.tree,
                    id,
                    &binding.token,
                ) {
                    binding.retired.cancel();
                }
            }
            return Ok(());
        }
        let mut fingerprint = Sha256::new();
        fingerprint.update(registration.descriptor.schema.fingerprint);
        for operation in &operations {
            fingerprint.update(operation.method.as_bytes());
            fingerprint.update([0]);
        }
        fingerprint.update(contract.event);
        for dependency in contract.dependencies {
            fingerprint.update(dependency);
        }
        registration.descriptor.schema.fingerprint = fingerprint.finalize().into();
        self.provider_adapter
            .registry
            .publish_collaboration(&self.tree, registration, operations)
    }

    pub(crate) fn collaboration_visible(&self, entry: &ProviderEntry) -> bool {
        entry.collaboration.as_ref().is_some_and(|binding| {
            super::provider_backend::ProviderBackendAdapter::source_available(entry)
                && self.tree.registration_generation(&binding.token).is_some()
        })
    }

    pub(crate) fn collaboration_enabled(&self, name: &str) -> Option<bool> {
        let entry = self.provider_adapter.entry(&id(name))?;
        let binding = entry.collaboration.as_ref()?;
        self.tree.registration_generation(&binding.token)?;
        if binding.withdrawn.is_cancelled()
            || !binding
                .operations
                .iter()
                .any(|op| op.handler.strong_count() > 0)
        {
            return None;
        }
        Some(entry.provider.is_ready())
    }

    pub fn attach_roundtable(
        &self,
        orchestrator: &crate::gateway::handlers::group_chat::SharedOrchestrator,
    ) {
        let _ = self
            .collaboration
            .roundtable
            .set(Arc::downgrade(orchestrator));
        if let Some(binding) = self
            .provider_adapter
            .entry(&id("group_chat"))
            .and_then(|entry| entry.collaboration)
        {
            let _ = binding.roundtable.set(Arc::downgrade(orchestrator));
        }
    }

    pub fn attach_coord_runtime(
        &self,
        runtime: Arc<crate::tasks::coordination::runtime::CoordRuntime>,
    ) -> crate::error::Result<()> {
        let _ = self.collaboration.runtime.set(Arc::downgrade(&runtime));
        for name in ["tasks", "teams", "workflow", "swarm"] {
            if let Some(entry) = self.provider_adapter.entry(&id(name)) {
                if let Some(binding) = entry.collaboration {
                    runtime.mount(
                        name,
                        crate::tasks::coordination::runtime::Source {
                            provider: entry.provider,
                            calls: binding.calls.clone(),
                            withdrawn: binding.withdrawn.clone(),
                            retired: binding.retired.clone(),
                        },
                    )?;
                    binding.runtime.set(runtime.clone()).map_err(|_| {
                        crate::error::AlephError::invalid_input("runtime already attached")
                    })?;
                }
            }
        }
        runtime.recover_existing();
        Ok(())
    }

    pub(crate) fn collaboration_stop_error(&self, name: &str) -> Option<String> {
        let entry = self.provider_adapter.entry(&id(name))?;
        let binding = entry.collaboration?;
        let reason = binding
            .stop_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        reason.or_else(|| {
            (entry.provider.state() == ProviderState::Stopping)
                .then(|| "Waiting for collaboration calls to stop".into())
        })
    }

    async fn reconcile_source(entry: &ProviderEntry, enabled: bool) -> Result<(), String> {
        let binding = entry.collaboration.as_ref().expect("collaboration source");
        let name = entry.descriptor.id.name.as_str();
        let provider = &entry.provider;
        let _apply = binding.apply.lock().await;
        if !enabled && (provider.is_ready() || binding.withdrawn.is_cancelled()) {
            // Closing admission is ordered after every accepted commit and
            // before every subsequent claim. No I/O under provider locks.
            let _gate = match binding.runtime.get() {
                Some(runtime) => Some(runtime.admission.write().await),
                None => None,
            };
            if binding.withdrawn.is_cancelled() {
                binding.retired.cancel();
            }
            if provider.is_ready() {
                provider
                    .transition(ProviderState::Stopping)
                    .map_err(|error| error.to_string())?;
            }
        }
        if provider.state() == ProviderState::Stopping {
            binding.calls.close();
            binding.calls.wait().await;
            if let Some(orch) = binding.roundtable.get().and_then(Weak::upgrade) {
                orch.lock().await.stop().await;
            }
            if let Some(runtime) = binding.runtime.get() {
                if let Err(error) = runtime.stop_source(name).await {
                    *binding
                        .stop_error
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(error.to_string());
                    return Err(error.to_string());
                }
            }
            provider
                .transition(ProviderState::Stopped)
                .map_err(|error| error.to_string())?;
            provider
                .transition(ProviderState::Disabled)
                .map_err(|error| error.to_string())?;
            *binding
                .stop_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
        if enabled && !binding.withdrawn.is_cancelled() {
            binding.calls.reopen();
            set_enabled(provider, true);
        }
        Ok(())
    }

    pub(super) async fn drain_withdrawn(&self) -> Result<(), ProviderRegistryError> {
        loop {
            let entry = self
                .collaboration
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .first()
                .cloned();
            let Some(entry) = entry else { return Ok(()) };
            Self::reconcile_source(&entry, false)
                .await
                .map_err(ProviderRegistryError::CollaborationDrain)?;
            self.collaboration
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(0);
        }
    }

    pub(super) async fn prepare_replacement(&self) -> Result<(), ProviderRegistryError> {
        self.drain_withdrawn().await?;
        for name in ["tasks", "teams", "workflow", "swarm", "group_chat"] {
            if let Some(entry) = self
                .provider_adapter
                .entry(&id(name))
                .filter(|e| e.collaboration.is_some())
            {
                Self::reconcile_source(&entry, false)
                    .await
                    .map_err(ProviderRegistryError::CollaborationDrain)?;
            }
        }
        Ok(())
    }

    pub(super) fn restore_collaboration(&self) -> Result<(), ProviderRegistryError> {
        if let Some(runtime) = self.collaboration.runtime.get().and_then(Weak::upgrade) {
            self.attach_coord_runtime(runtime)
                .map_err(|e| ProviderRegistryError::CollaborationDrain(e.to_string()))?;
        }
        if let Some(orch) = self.collaboration.roundtable.get().and_then(Weak::upgrade) {
            self.attach_roundtable(&orch);
        }
        Ok(())
    }

    pub(crate) async fn apply_collaboration(
        &self,
        config: &ExecutionConfig,
        applied: &mut Vec<&'static str>,
    ) {
        let _change = self.collaboration.change.lock().await;
        for (name, enabled, target) in [
            ("tasks", config.tasks_enabled, live_apply::TASKS_TARGET),
            (
                "group_chat",
                config.group_chat_enabled,
                live_apply::GROUP_CHAT_TARGET,
            ),
            ("teams", config.teams_enabled, live_apply::TEAMS_TARGET),
            ("swarm", config.swarm_enabled, live_apply::SWARM_TARGET),
            (
                "workflow",
                config.workflow_enabled,
                live_apply::WORKFLOW_TARGET,
            ),
        ] {
            let Some(entry) = self.provider_adapter.entry(&id(name)) else {
                continue;
            };
            let Some(binding) = entry.collaboration.as_ref() else {
                continue;
            };
            if binding.withdrawn.is_cancelled() {
                continue;
            }
            if Self::reconcile_source(&entry, enabled).await.is_ok()
                && !binding.withdrawn.is_cancelled()
                && entry.provider.is_ready() == enabled
            {
                applied.push(target);
            }
        }
    }

    fn withdraw_binding(&self, entry: &ProviderEntry, binding: &Binding) {
        if self.provider_adapter.registry.withdraw_collaboration(
            &self.tree,
            &entry.descriptor.id,
            &binding.token,
        ) && (binding.runtime.get().is_some() || binding.roundtable.get().is_some())
        {
            self.collaboration
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(entry.clone());
        }
    }

    pub(super) fn close_collaboration(&self) {
        for entry in self.provider_adapter.entries() {
            if let Some(binding) = entry.collaboration.as_ref() {
                self.withdraw_binding(&entry, binding);
            }
        }
    }

    pub(crate) fn withdraw_operation(self: &Arc<Self>, method: &str, handler: &HandlerFn) {
        for entry in self.provider_adapter.entries() {
            let Some(binding) = entry.collaboration.as_ref() else {
                continue;
            };
            if binding
                .operations
                .iter()
                .any(|op| op.method == method && op.handler.ptr_eq(&Arc::downgrade(handler)))
                && !binding
                    .operations
                    .iter()
                    .any(|op| op.method != method && op.handler.strong_count() > 0)
            {
                self.withdraw_binding(&entry, binding);
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    let facade = self.clone();
                    handle.spawn(async move {
                        let _change = facade.collaboration.change.lock().await;
                        if let Err(error) = facade.drain_withdrawn().await {
                            tracing::warn!(%error,"collaboration withdrawal pending");
                        }
                    });
                }
            }
        }
    }

    // Only a fresh Gateway snapshot may read history while execution is disabled.
    pub(crate) async fn disabled_subagent_tree(
        &self,
        request: &JsonRpcRequest,
        handler: &HandlerFn,
    ) -> Option<JsonRpcResponse> {
        if request.method != "subagent.tree" {
            return None;
        }
        let entry = self.provider_adapter.entry(&id("subagents"))?;
        let binding = entry.collaboration?;
        let snapshot = entry.provider.snapshot();
        if snapshot.0 != ProviderState::Disabled
            || !binding.operations.iter().any(|op| {
                op.method == request.method
                    && op.visible()
                    && op.handler.ptr_eq(&Arc::downgrade(handler))
            })
        {
            return None;
        }
        let generation = self.tree.registration_generation(&binding.token)?;
        let response = handler(request.clone()).await;
        (!binding.withdrawn.is_cancelled()
            && entry.provider.snapshot() == snapshot
            && self.tree.registration_generation(&binding.token) == Some(generation))
        .then_some(response)
    }

    pub(crate) fn bind_collaboration(
        &self,
        method: &str,
        handler: &HandlerFn,
    ) -> Result<BoundOperation, ResolveError> {
        let (entry, binding, index) = self
            .provider_adapter
            .entries()
            .into_iter()
            .find_map(|entry| {
                let binding = entry.collaboration.clone()?;
                let index = binding.operations.iter().position(|op| {
                    op.method == method && op.handler.ptr_eq(&Arc::downgrade(handler))
                })?;
                Some((entry, binding, index))
            })
            .ok_or(ResolveError::Unknown)?;
        if !binding.operations[index].visible() {
            return Err(ResolveError::NotVisible);
        }
        let lease = self.resolve(Reference {
            id: entry.descriptor.id,
            visibility: entry.visibility,
        })?;
        if self.tree.registration_generation(&binding.token) != Some(lease.owner_generation) {
            return Err(ResolveError::StaleOwner);
        }
        let dependencies = binding.operations[index]
            .dependencies(&binding.contract)
            .iter()
            .map(|name| {
                self.resolve(Reference {
                    id: id(name),
                    visibility: Default::default(),
                })
            })
            .collect::<Result<Vec<_>, _>>();
        // teams.get can omit task data. Capture its dependency at bind time so
        // an old handle cannot acquire a replacement source during invocation.
        let dependencies = match dependencies {
            Ok(leases) => Some(leases),
            Err(_) if method == "teams.get" => None,
            Err(error) => return Err(error),
        };
        Ok(BoundOperation {
            caller: (
                caller_identity::current_caller_role(),
                caller_identity::current_caller_user(),
                caller_identity::current_caller_conn_id(),
            ),
            lease,
            binding,
            index,
            provider: entry.provider,
            dependencies,
        })
    }
}

/// Keeps the exact source instances alive through an admitted call. Subscribe
/// before checking readiness so a stop cannot slip between the two operations.
pub(crate) struct CallGuard {
    _calls: Vec<tokio_util::task::task_tracker::TaskTrackerToken>,
    changes: Vec<futures::future::BoxFuture<'static, ()>>,
}
impl CallGuard {
    pub(crate) fn acquire<'a>(
        facade: &ZahirFacade,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, ResolveError> {
        let mut guard = Self {
            _calls: Vec::new(),
            changes: Vec::new(),
        };
        for name in names {
            let entry = facade
                .provider_adapter
                .entry(&id(name))
                .ok_or(ResolveError::Unknown)?;
            let binding = entry.collaboration.ok_or(ResolveError::Unknown)?;
            let mut receiver = entry.provider.subscribe_changes();
            guard._calls.push(binding.calls.token());
            if binding.withdrawn.is_cancelled()
                || !entry.provider.is_ready()
                || facade
                    .tree
                    .registration_generation(&binding.token)
                    .is_none()
            {
                return Err(ResolveError::NotVisible);
            }
            guard.changes.push(Box::pin(async move {
                tokio::select! { _ = receiver.recv() => {}, _ = binding.withdrawn.cancelled() => {} }
            }));
        }
        Ok(guard)
    }
    pub(crate) async fn run<F: std::future::Future>(
        self,
        work: F,
    ) -> Result<F::Output, ResolveError> {
        if self.changes.is_empty() {
            return Err(ResolveError::Unknown);
        }
        tokio::select! {
            biased;
            _ = futures::future::select_all(self.changes) => Err(ResolveError::NotVisible),
            response = work => Ok(response),
        }
    }
}

pub(crate) struct BoundOperation {
    caller: (Option<String>, Option<String>, Option<String>),
    lease: BackendLease,
    provider: ProviderHandle,
    binding: Arc<Binding>,
    index: usize,
    dependencies: Option<Vec<BackendLease>>,
}
impl BoundOperation {
    fn validate(&self, facade: &ZahirFacade) -> Result<(), ResolveError> {
        if self.caller
            != (
                caller_identity::current_caller_role(),
                caller_identity::current_caller_user(),
                caller_identity::current_caller_conn_id(),
            )
        {
            return Err(ResolveError::NotVisible);
        }
        facade.validate_lease(&self.lease)?;
        for dependency in self.dependencies.as_ref().ok_or(ResolveError::Unknown)? {
            facade.validate_lease(dependency)?;
        }
        if !self.binding.operations[self.index].visible() {
            return Err(ResolveError::NotVisible);
        }
        Ok(())
    }
    pub(crate) async fn invoke(
        mut self,
        facade: &Arc<ZahirFacade>,
        request: JsonRpcRequest,
    ) -> Result<JsonRpcResponse, ResolveError> {
        let operation = &self.binding.operations[self.index];
        if operation.method != request.method {
            return Err(ResolveError::NotVisible);
        }
        if request.method == "teams.get"
            && request
                .params
                .as_ref()
                .and_then(|p| p.get("include_tasks"))
                .and_then(|v| v.as_bool())
                == Some(false)
        {
            self.dependencies = Some(Vec::new());
        }
        let handler = operation.handler.upgrade().ok_or(ResolveError::Unknown)?;
        let call = CapabilityCallContext::from_trusted_parts(
            OwnerRef::Runtime,
            caller_identity::current_caller_user(),
            None,
            None,
            caller_identity::current_caller_conn_id(),
            uuid::Uuid::new_v4().to_string(),
        );
        let BackendSourceEvidence::Provider {
            provider_generation,
            ..
        } = self.lease.source
        else {
            return Err(ResolveError::Unknown);
        };
        self.validate(facade)?;
        let _running = facade
            .admit_provider_policy_for_call(&self.lease, &self.provider, provider_generation, &call)
            .map_err(|_| ResolveError::NotVisible)?;
        self.validate(facade)?;
        let source = ChangeSource {
            lease: self.lease.clone(),
            facade: Arc::downgrade(facade),
            operation: operation.method.clone(),
        };
        let sources = std::iter::once(&self.lease)
            .chain(self.dependencies.iter().flatten())
            .map(|lease| lease.descriptor.id.name.as_str());
        let guard = CallGuard::acquire(facade, sources)?;
        self.validate(facade)?;
        let response = guard
            .run(CHANGE_SOURCE.scope(source, handler(request)))
            .await?;
        self.validate(facade)?;
        let event = CapabilityEvent::CapabilityInvoked {
            id: self.lease.descriptor.id.clone(),
            operation: operation.method.clone(),
            handler_result: if response.error.is_none() {
                HandlerResult::Success
            } else {
                HandlerResult::ExecutionFailed
            },
        };
        CapabilityEventEmitter::new(facade.event_stream()).emit_scoped(
            call.actor().clone(),
            EventAudience::from_call(&call, None),
            event,
        );
        Ok(response)
    }
}

use super::events::EventError;

pub(crate) struct SubscriptionLease {
    pub retired: CancellationToken,
    pub changes: tokio::sync::broadcast::Receiver<super::provider::ProviderTransition>,
    provider: ProviderHandle,
    generation: u64,
    tree: Arc<super::ownership::OwnershipTree>,
    token: RegistrationToken,
    owner_generation: super::ownership::OwnerGeneration,
}
impl SubscriptionLease {
    pub fn validate(&self) -> Result<(), EventError> {
        if self.retired.is_cancelled()
            || self.provider.acquire_call(self.generation).is_err()
            || self.tree.registration_generation(&self.token) != Some(self.owner_generation)
        {
            return Err(EventError::Closed);
        }
        Ok(())
    }
}
impl ZahirFacade {
    pub(super) fn collaboration_subscription(
        &self,
        id: CapabilityId,
    ) -> Result<SubscriptionLease, EventError> {
        let entry = self.provider_adapter.entry(&id).ok_or(EventError::Closed)?;
        let binding = entry.collaboration.ok_or(EventError::Unsupported)?;
        let changes = entry.provider.subscribe_changes();
        let lease = self
            .resolve(Reference {
                id,
                visibility: entry.visibility,
            })
            .map_err(|_| EventError::Closed)?;
        let BackendSourceEvidence::Provider {
            provider_generation,
            ..
        } = lease.source
        else {
            return Err(EventError::Closed);
        };
        let guard = SubscriptionLease {
            retired: binding.withdrawn.clone(),
            changes,
            provider: entry.provider,
            generation: provider_generation,
            tree: self.tree.clone(),
            token: binding.token.clone(),
            owner_generation: lease.owner_generation,
        };
        guard.validate()?;
        Ok(guard)
    }

    pub(crate) fn describe_collaboration(
        &self,
        scope: &super::facade::Scope,
    ) -> Vec<(CapabilityDescriptor, serde_json::Value)> {
        use serde_json::json;
        if scope
            .namespace
            .as_deref()
            .is_some_and(|ns| ns != "aleph/agents")
        {
            return Vec::new();
        }
        let mut descriptions = Vec::new();
        for entry in self.provider_adapter.entries() {
            let Some(binding) = &entry.collaboration else {
                continue;
            };
            if entry.visibility != scope.visibility
                || !super::backend::ToolBackendAdapter::descriptor_in_scope(
                    &entry.descriptor,
                    scope,
                )
                || !self.collaboration_visible(&entry)
            {
                continue;
            }
            let mut operations = Vec::new();
            let mut events = vec![json!({"type":"invoked","subject":binding.contract.event})];
            for operation in binding.operations.iter().filter(|op| op.visible()) {
                let method = &operation.method;
                let depends = operation.dependencies(&binding.contract);
                let blocked: Vec<_> = depends
                    .iter()
                    .filter(|name| self.collaboration_enabled(name) != Some(true))
                    .collect();
                let permission = if crate::gateway::method_admin::method_requires_admin(method) {
                    "operator"
                } else {
                    "member"
                };
                let mut description = json!({
                    "method":method, "permission":permission, "params":{"type":"object"},
                    "returns":"JsonRpcResponse", "requires":depends, "blocked_by":blocked,
                });
                if method == "teams.get" {
                    description["without_dependencies"] = json!({"include_tasks":false});
                }
                operations.push(description);
                let change = match method.as_str() {
                    "group_chat.start" => "session_created",
                    "group_chat.end" => "session_ended",
                    "teams.workflow.approve_step" | "teams.workflow.reject_step" => "step_reviewed",
                    _ => continue,
                };
                events
                    .push(json!({"type":"collaboration_changed","change":change,"method":method}));
            }
            let schema = json!({"contract_version":1,"scope":"caller","operations":operations,"events":events});
            descriptions.push((entry.descriptor, schema));
        }
        descriptions.sort_by(|a, b| a.0.id.name.cmp(&b.0.id.name));
        descriptions
    }
}

// The operation captures its source before dispatch. A delayed commit must not
// obtain a fresh lease from a different provider with the same public name.
#[derive(Clone)]
struct ChangeSource {
    lease: BackendLease,
    facade: Weak<ZahirFacade>,
    operation: String,
}
tokio::task_local! { static CHANGE_SOURCE: ChangeSource; }

/// A fan-out can outlive its RPC, but cannot outlive that RPC's provider.
pub(crate) fn spawn_team_work(
    work: impl std::future::Future<Output = ()> + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    let Ok(source) = CHANGE_SOURCE.try_with(Clone::clone) else {
        return tokio::spawn(work);
    };
    let guard = source.facade.upgrade().and_then(|facade| {
        let guard = CallGuard::acquire(&facade, ["teams"]).ok()?;
        facade.validate_lease(&source.lease).ok()?;
        Some(guard)
    });
    tokio::spawn(async move {
        if let Some(guard) = guard {
            let _ = guard.run(CHANGE_SOURCE.scope(source, work)).await;
        }
    })
}

impl ChangeSource {
    fn committed(&self, name: &str, audience: EventAudience, change: &str) {
        let Some(facade) = self.facade.upgrade() else {
            return;
        };
        if self.lease.descriptor.id != id(name) || facade.validate_lease(&self.lease).is_err() {
            return;
        }
        CapabilityEventEmitter::new(facade.event_stream()).emit_scoped(
            OwnerRef::Runtime,
            audience,
            CapabilityEvent::CollaborationChanged {
                id: self.lease.descriptor.id.clone(),
                operation: self.operation.clone(),
                change: change.to_owned(),
            },
        );
    }
}

pub(crate) fn review_committed(team_id: String) {
    if team_id.trim().is_empty() {
        return;
    }
    let _ = CHANGE_SOURCE.try_with(|source| {
        source.committed("workflow", EventAudience::Team { team_id }, "step_reviewed")
    });
}

pub(crate) fn roundtable_committed(owner: Option<String>, change: &str) {
    let Some(owner) = owner.filter(|owner| !owner.trim().is_empty()) else {
        return;
    };
    let _ = CHANGE_SOURCE.try_with(|source| {
        let call = CapabilityCallContext::from_trusted_parts(
            OwnerRef::Runtime,
            Some(owner),
            None,
            None,
            None,
            source.operation.clone(),
        );
        source.committed("group_chat", EventAudience::from_call(&call, None), change);
    });
}

pub(crate) async fn with_workflow_review<F: std::future::Future>(work: F) -> F::Output {
    let Some(host) = super::projection_host::projection_host() else {
        return work.await;
    };
    let facade = host.facade();
    let Ok(lease) = facade.resolve(Reference {
        id: id("workflow"),
        visibility: Default::default(),
    }) else {
        return work.await;
    };
    CHANGE_SOURCE
        .scope(
            ChangeSource {
                lease,
                facade: Arc::downgrade(&facade),
                operation: "workflow_step_review".into(),
            },
            work,
        )
        .await
}
