//! The one live [`Zahir`] host.
//!
//! [`ZahirFacade`] composes the existing [`ToolBackendAdapter`] (whose inner
//! [`crate::tools::registry::ToolHandlerRegistry`] is the single callable-Tool
//! source of truth) with an [`Arc`]`<`[`OwnershipTree`]`>` (the single owner /
//! revoke / dispose source). It holds NO second descriptor map, handler map, or
//! owner counter: every read goes through one of those two sources.
//!
//! The registry broadcast is a live *notification* tap (256 slots, lag can
//! drop), never a durable recovery source. `subscribe` drains it synchronously
//! into a pure [`CapabilityChangeStream`]; a lagged receiver resyncs from a
//! fresh snapshot and emits [`CapabilityChange::Invalidated`] rather than
//! pretending it delivered every event.

use crate::capability::backend::{
    project_tool_entry, CapabilityBackend, ToolBackendAdapter, TOOL_NAMESPACE,
};
use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityId, CapabilityKind, CapabilityRevision, ProjectionMetadata,
    ServiceRelation,
};
use crate::capability::facade::{
    BackendLease, BackendSourceEvidence, CapabilityChange, CapabilityChangeStream,
    CapabilitySnapshot, Cursor, Reference, ResolveError, Scope, Zahir,
};
use crate::capability::owned_resource::{OwnedDelta, OwnedResource, ResourceSource};
use crate::capability::ownership::{
    BindingValidationError, CapturedBinding, LifetimeScope, OwnerGeneration, OwnerRef,
    OwnershipTree, RegisterError, RegistrationToken, VisibilityScope,
};
use crate::capability::policy_runtime::{
    CapabilityCallContext, ConstraintFactsSource, PolicyFactSourceKey, ResourceUse,
};
use crate::capability::provider::{ProviderHandle, ProviderState};
use crate::capability::provider_backend::ProviderBackendAdapter;
use crate::capability::provider_registry::{
    ProviderRegistry, SkillCatalogError, SkillPublication, SKILL_NAMESPACE,
};
use crate::capability::special::{
    AdmittedSpecialCall, CapabilityHandlerCall, CapabilityHandlerRegistry, CapturedSpecialEntry,
};
use crate::capability::special_dispatch::{CapabilityInvocationError, CapabilityInvocationOrigin};
use crate::extension::plugin_target::PluginAccess;
use crate::memory::runtime::{MemoryHandle, MemoryOperation, MemoryRuntime};
use crate::sandbox::community::CommunityRegistry;
use crate::sandbox::provider::{SandboxProvider, SandboxProviderStatus};
use crate::sync_primitives::{Arc, Weak};
use crate::tools::registry::{
    CanonicalEntryLease, RegistryChange, RegistryEntry, RegistryPublication, RegistrySnapshot,
    ToolHandlerRegistry,
};
use serde_json::Value;
use std::sync::OnceLock;
use tokio_util::sync::CancellationToken;
#[cfg(test)]
#[path = "zahir_facade_memory_tests.rs"]
mod memory_tests;
#[cfg(test)]
#[path = "zahir_facade_skill_tests.rs"]
mod skill_tests;

use std::collections::HashMap;
use tokio::sync::broadcast::{self, error::TryRecvError};

#[cfg(test)]
std::thread_local! {
    static AFTER_SANDBOX_SAMPLE: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

/// Fold a bare tool name into the tool-namespaced [`CapabilityId`].
fn tool_id(name: &str) -> CapabilityId {
    CapabilityId {
        namespace: TOOL_NAMESPACE.to_string(),
        name: name.to_string(),
    }
}

/// The capability a change names, or `None` for a change that carries none.
///
/// [`CapabilityChange::Invalidated`] is scope-wide: it reports that the
/// subscriber must rebuild, not which capability moved.
fn change_id(change: &CapabilityChange) -> Option<&CapabilityId> {
    match change {
        CapabilityChange::Registered { id, .. }
        | CapabilityChange::Replaced { id, .. }
        | CapabilityChange::Unregistered { id, .. } => Some(id),
        CapabilityChange::Invalidated => None,
    }
}

/// Collapse the terminal refusal classes that would otherwise reveal whether
/// a session id exists.
///
/// `NotVisible` means "the caller's principal has no binding for this id" and
/// `Unknown` means "there is no such session" — for a terminal session the
/// only difference between them is whether the guessed id is real. A caller
/// that can tell the two apart can enumerate the sessions on the host, so
/// both refuse as `Unknown`. The resolve observation still records the true
/// variant for the audit trail; only the refusal the caller sees is folded.
fn terminal_journal_failure(error: crate::session::SessionError) -> CapabilityInvocationError {
    tracing::error!(%error, "terminal execution journal failed");
    CapabilityInvocationError::Handler(
        crate::capability::special::CapabilityDispatchError::Execution(
            "terminal execution journal failed".into(),
        ),
    )
}

fn terminal_denial(error: ResolveError) -> ResolveError {
    match error {
        ResolveError::NotVisible => ResolveError::Unknown,
        error => error,
    }
}

/// One projection of the live registry entries, owner generations, and
/// registry state. It is TWO internally coherent cuts, NOT one atomic
/// generation:
///
/// * the **registry cut** (`entries` + `registry_cursor` + `registry_closed`)
///   comes from a SINGLE [`RegistrySnapshot`] load, so those three can never
///   disagree about the registry generation;
/// * the **owner cut** (`owner_generations`) comes from a SINGLE
///   [`OwnershipTree`] mutex acquisition, so it can never mix owner
///   generations across ids.
///
/// The two cuts are independent authority domains: a registry mutation landing
/// between the registry load and the owner read is NOT excluded. Callers that
/// need cross-authority ordering must use the subscribe-before-snapshot path,
/// not this type.
///
/// `entries` and `owner_generations` share identical id membership: an entry is
/// exposed iff its id still has a live ownership binding under `scope`'s
/// visibility (a revoked/disposed id has no binding and is therefore absent from
/// both).
#[derive(Clone)]
pub(crate) struct FacadeEntriesSnapshot {
    /// Registry entries in scope, keyed by tool name, SHARED behind an [`Arc`]
    /// so cloning a snapshot is cheap. Each entry's `handler` and `descriptor`
    /// `Arc`s are frozen at the registry snapshot generation.
    pub(crate) entries: Arc<HashMap<String, RegistryEntry>>,
    pub(crate) plugin_packages: Arc<crate::extension::visibility::PluginPackageVisibility>,
    /// The registry revision the `entries` were frozen from (registry cut).
    pub(crate) registry_cursor: Cursor,
    /// The registry close flag captured from the same frozen state (registry cut).
    pub(crate) registry_closed: bool,
    /// Owner generation for every id in `entries` (identical membership), read
    /// under ONE mutex so a concurrent `bump` cannot mix generations (owner
    /// cut). Per-binding generations, NOT a registry revision.
    pub(crate) owner_generations: HashMap<CapabilityId, OwnerGeneration>,
    /// Special records are projected separately from ordinary Tool entries and
    /// resources, while remaining in this same authoritative facade cut.
    pub(crate) specials: Vec<CapabilityDescriptor>,
    pub(crate) resources: Vec<CapabilityDescriptor>,
}

/// Live readiness and concurrency facts of the captured provider.
struct ToolPolicyFacts {
    provider: ProviderHandle,
    generation: u64,
    key: crate::capability::policy_runtime::PolicyFactSourceKey,
}
impl crate::capability::policy_runtime::ConstraintFactsSource for ToolPolicyFacts {
    fn source_key(&self) -> crate::capability::policy_runtime::PolicyFactSourceKey {
        self.key.clone()
    }
    fn supported_conditions(&self) -> &'static [&'static str] {
        &["provider_ready"]
    }
    fn supported_units(
        &self,
    ) -> &'static [crate::config::types::policies::capability_constraints::ResourceUnit] {
        &[crate::config::types::policies::capability_constraints::ResourceUnit::ActiveCalls]
    }
    fn snapshot(
        &self,
        _call: &crate::capability::policy_runtime::CapabilityCallContext,
        _unit: Option<crate::config::types::policies::capability_constraints::ResourceUnit>,
        other_active_calls: usize,
    ) -> Result<
        crate::capability::constraints::ConstraintContext,
        crate::capability::constraints::ConstraintViolation,
    > {
        let (state, generation) = self.provider.snapshot();
        Ok(
            crate::capability::constraints::ConstraintContext::now(other_active_calls)?
                .with_condition(
                    "provider_ready",
                    state == crate::capability::provider::ProviderState::Ready
                        && generation == self.generation,
                ),
        )
    }
}

/// Facts remain owned by the real mounted domain, not the catalog adapter.
enum SpecialFactOwner {
    Terminal(Weak<super::tool_adapters::TerminalCapabilitySource>),
    Ui(Weak<super::ui_surface::UiSurface>),
    Provider,
}
struct SpecialPolicyFacts {
    provider: ProviderHandle,
    generation: u64,
    key: PolicyFactSourceKey,
    owner: SpecialFactOwner,
}
impl ConstraintFactsSource for SpecialPolicyFacts {
    fn source_key(&self) -> PolicyFactSourceKey {
        self.key.clone()
    }
    fn supported_conditions(&self) -> &'static [&'static str] {
        match &self.owner {
            SpecialFactOwner::Ui(_) => &["provider_ready", "attachment_ready"],
            _ => &["provider_ready"],
        }
    }
    fn supported_units(
        &self,
    ) -> &'static [crate::config::types::policies::capability_constraints::ResourceUnit] {
        use crate::config::types::policies::capability_constraints::ResourceUnit;
        match &self.owner {
            SpecialFactOwner::Terminal(_) => {
                &[ResourceUnit::ActiveCalls, ResourceUnit::PtySessions]
            }
            _ => &[ResourceUnit::ActiveCalls],
        }
    }
    fn snapshot(
        &self,
        call: &CapabilityCallContext,
        unit: Option<crate::config::types::policies::capability_constraints::ResourceUnit>,
        other_active_calls: usize,
    ) -> Result<
        crate::capability::constraints::ConstraintContext,
        crate::capability::constraints::ConstraintViolation,
    > {
        use crate::capability::constraints::{ConstraintContext, ConstraintViolation};
        use crate::config::types::policies::capability_constraints::ResourceUnit;
        let unknown = || ConstraintViolation::ConditionNotMet {
            name: "provider_ready".into(),
            expected: true,
            actual: None,
        };
        let (state, generation) = self.provider.snapshot();
        let ready = state == crate::capability::provider::ProviderState::Ready
            && generation == self.generation;
        let occupied = match &self.owner {
            SpecialFactOwner::Terminal(source) => {
                let source = source.upgrade().ok_or_else(unknown)?;
                let (provider, generation, occupied) =
                    source.policy_snapshot().map_err(|_| unknown())?;
                if !provider.same_instance(&self.provider) || generation != self.generation {
                    return Err(unknown());
                }
                if unit == Some(ResourceUnit::PtySessions) {
                    occupied
                } else {
                    other_active_calls
                }
            }
            _ => other_active_calls,
        };
        let facts = ConstraintContext::now(occupied)?.with_condition("provider_ready", ready);
        match &self.owner {
            SpecialFactOwner::Ui(surface) => {
                let surface = surface.upgrade().ok_or_else(unknown)?;
                Ok(facts.with_condition(
                    "attachment_ready",
                    !surface.is_closed()
                        && call.connection_id() == Some(surface.owner_connection())
                        && call.principal() == surface.owner_context().principal(),
                ))
            }
            _ => Ok(facts),
        }
    }
}

/// The one live [`Zahir`] implementation.
pub struct ZahirFacade {
    pub(super) collaboration: super::collaboration::Lifecycle,
    adapter: ToolBackendAdapter,
    pub(super) provider_adapter: ProviderBackendAdapter,
    browser: Option<crate::capability::browser_source::BrowserCapabilitySource>,
    voice: Option<std::sync::Weak<crate::gateway::voice::provider::VoiceProviderSupervisor>>,
    pub(super) tree: Arc<OwnershipTree>,
    memory: Option<Arc<MemoryRuntime>>,
    policy: Arc<crate::capability::policy::PolicyEngine>,
    specials: CapabilityHandlerRegistry,
    events: Arc<crate::capability::events::InMemoryEventStream>,
    terminal_source: OnceLock<Weak<crate::capability::tool_adapters::TerminalCapabilitySource>>,
    mcp_source: OnceLock<crate::mcp::McpManagerHandle>,
}

impl ZahirFacade {
    /// Ownership bindings are reconciled from the relevant registry snapshot
    /// when a caller reads or resolves a tool.
    #[must_use]
    pub fn new(registry: ToolHandlerRegistry, tree: Arc<OwnershipTree>) -> Arc<Self> {
        Self::new_with_providers(registry, tree, ProviderRegistry::new())
    }

    /// Compose the callable Tool backend with the generic provider backend.
    #[must_use]
    pub fn new_with_providers(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        providers: ProviderRegistry,
    ) -> Arc<Self> {
        let facade = Arc::new(Self {
            adapter: ToolBackendAdapter { registry },
            collaboration: Default::default(),
            provider_adapter: ProviderBackendAdapter::new(providers),
            browser: None,
            voice: None,
            policy: Arc::new(
                crate::capability::policy::PolicyEngine::with_shared_tree(
                    tree.clone(),
                    Default::default(),
                )
                .expect("empty capability rules are valid"),
            ),
            tree,
            memory: None,
            specials: CapabilityHandlerRegistry::new(),
            mcp_source: OnceLock::new(),
            events: Arc::new(crate::capability::events::InMemoryEventStream::default()),
            terminal_source: OnceLock::new(),
        });
        facade.install_source_events();
        facade
    }

    /// Compose the special handler source without a second registry.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn new_with_specials(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        specials: CapabilityHandlerRegistry,
    ) -> Arc<Self> {
        let policy = Arc::new(
            crate::capability::policy::PolicyEngine::with_shared_tree(
                tree.clone(),
                Default::default(),
            )
            .expect("empty capability rules are valid"),
        );
        Self::new_with_specials_and_policy(registry, tree, specials, policy)
    }

    pub(crate) fn new_with_specials_and_policy(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        specials: CapabilityHandlerRegistry,
        policy: Arc<crate::capability::policy::PolicyEngine>,
    ) -> Arc<Self> {
        let facade = Arc::new(Self {
            adapter: ToolBackendAdapter { registry },
            collaboration: Default::default(),
            provider_adapter: ProviderBackendAdapter::new(ProviderRegistry::new()),
            browser: None,
            voice: None,
            tree,
            memory: None,
            policy,
            specials,
            mcp_source: OnceLock::new(),
            events: Arc::new(crate::capability::events::InMemoryEventStream::default()),
            terminal_source: OnceLock::new(),
        });
        facade.install_source_events();
        facade
    }

    /// Compose the concrete Memory source without a second registry.
    #[must_use]
    pub fn new_with_memory(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        memory: Arc<MemoryRuntime>,
    ) -> Arc<Self> {
        let policy = Arc::new(
            crate::capability::policy::PolicyEngine::with_shared_tree(
                tree.clone(),
                Default::default(),
            )
            .expect("empty capability rules are valid"),
        );
        Self::new_with_memory_and_policy(registry, tree, memory, policy)
    }

    /// Compose the same bounded event source used by startup and audit.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn new_with_memory_and_policy_and_specials_and_events(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        memory: Arc<MemoryRuntime>,
        policy: Arc<crate::capability::policy::PolicyEngine>,
        specials: CapabilityHandlerRegistry,
        events: Arc<crate::capability::events::InMemoryEventStream>,
    ) -> Arc<Self> {
        Self::new_with_runtime_sources(registry, tree, memory, policy, specials, events, None, None)
    }

    pub(crate) fn new_with_runtime_sources(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        memory: Arc<MemoryRuntime>,
        policy: Arc<crate::capability::policy::PolicyEngine>,
        specials: CapabilityHandlerRegistry,
        events: Arc<crate::capability::events::InMemoryEventStream>,
        browser: Option<&crate::capability::browser_source::BrowserCapabilitySource>,
        voice: Option<&Arc<crate::gateway::voice::provider::VoiceProviderSupervisor>>,
    ) -> Arc<Self> {
        let providers = ProviderRegistry::new();
        providers
            .register(memory.provider_registration())
            .expect("memory provider must be registered once");
        if let Some(browser) = browser {
            providers
                .register(browser.provider_registration())
                .expect("browser provider must be registered once");
        }
        if let Some(voice) = voice {
            providers
                .register(voice.provider_registration())
                .expect("voice provider must be registered once");
        }
        let facade = Arc::new(Self {
            adapter: ToolBackendAdapter { registry },
            collaboration: Default::default(),
            provider_adapter: ProviderBackendAdapter::new(providers),
            browser: browser.cloned(),
            mcp_source: OnceLock::new(),
            voice: voice.map(Arc::downgrade),
            tree,
            memory: Some(memory),
            policy,
            specials,
            events,
            terminal_source: OnceLock::new(),
        });
        if let Some(voice) = voice {
            let entry = facade
                .provider_adapter
                .entry(&voice.capability_id())
                .expect("voice provider was registered at startup");
            facade.reconcile_provider_entry(&entry);
        }
        facade.install_source_events();
        facade
    }

    /// Compose Memory and the startup Policy without replacing their authorities.
    #[must_use]
    pub fn new_with_memory_and_policy(
        registry: ToolHandlerRegistry,
        tree: Arc<OwnershipTree>,
        memory: Arc<MemoryRuntime>,
        policy: Arc<crate::capability::policy::PolicyEngine>,
    ) -> Arc<Self> {
        let providers = ProviderRegistry::new();
        providers
            .register(memory.provider_registration())
            .expect("memory provider must be registered once");
        let facade = Arc::new(Self {
            adapter: ToolBackendAdapter { registry },
            collaboration: Default::default(),
            provider_adapter: ProviderBackendAdapter::new(providers),
            browser: None,
            voice: None,
            tree,
            memory: Some(memory),
            policy,
            mcp_source: OnceLock::new(),
            specials: CapabilityHandlerRegistry::new(),
            events: Arc::new(crate::capability::events::InMemoryEventStream::default()),
            terminal_source: OnceLock::new(),
        });
        facade.install_source_events();
        facade
    }

    /// The special source used by this facade's resolution and observation.
    pub(crate) fn special_registry(&self) -> CapabilityHandlerRegistry {
        self.specials.clone()
    }

    fn install_source_events(&self) {
        let emitter = crate::capability::events::CapabilityEventEmitter::new(self.events.clone());
        self.policy.install_event_observer(emitter.clone());
        let factory = Arc::new(crate::capability::events::SourceEventFactory {
            policy: self.policy.clone(),
            emitter,
        });
        self.adapter
            .registry
            .install_source_observer(factory.clone());
        self.specials.install_source_observer(factory.clone());
        if let Some(memory) = &self.memory {
            memory.install_source_observer(factory);
        }
    }

    /// Stable source records are held through the Tree mutation. No observer is
    /// called under a source or ownership lock (Tool → Special → Memory → Tree).
    fn mutate_source_bindings<R>(
        &self,
        mutate: impl FnOnce() -> (R, Vec<crate::capability::ownership::CapturedBinding>),
    ) -> R {
        let (result, observations) =
            self.adapter
                .registry
                .with_source_observations(|mut observations| {
                    self.specials.with_source_observations(|specials| {
                        observations.extend(specials);
                        let finish =
                            |memory: Option<Arc<crate::capability::events::SourceObservation>>| {
                                observations.extend(memory);
                                let (result, removed) = mutate();
                                observations.retain(|observation| {
                                    removed.iter().any(|binding| observation.matches(binding))
                                });
                                for observation in &observations {
                                    observation.mark_withdrawn();
                                }
                                (result, observations)
                            };
                        match &self.memory {
                            Some(memory) => memory.with_source_observation(finish),
                            None => finish(None),
                        }
                    })
                });
        for observation in observations {
            observation.flush();
        }
        result
    }

    pub(crate) fn revoke_observed_bound(
        &self,
        id: &CapabilityId,
    ) -> crate::capability::ownership::BoundRevoke {
        self.mutate_source_bindings(|| self.tree.revoke_bound_with_receipt(id))
    }

    pub(crate) fn dispose_observed_scope(&self, scope: LifetimeScope) {
        self.mutate_source_bindings(|| ((), self.tree.dispose_with_receipt(scope)));
    }

    /// Shared event source; its bounded records are also the audit source.
    pub fn event_stream(&self) -> Arc<crate::capability::events::InMemoryEventStream> {
        Arc::clone(&self.events)
    }

    /// The same startup Policy consumed by every controlled Tool ingress.
    #[must_use]
    pub fn policy(&self) -> Arc<crate::capability::policy::PolicyEngine> {
        Arc::clone(&self.policy)
    }

    /// Bind the one late source slot used by the pre-catalog terminal adapter.
    pub fn bind_terminal_source(
        &self,
        source: Weak<crate::capability::tool_adapters::TerminalCapabilitySource>,
    ) -> Result<(), CapabilityInvocationError> {
        if let Some(existing) = self.terminal_source.get() {
            return if Weak::ptr_eq(existing, &source) {
                Ok(())
            } else {
                Err(CapabilityInvocationError::Unavailable)
            };
        }
        match self.terminal_source.set(source.clone()) {
            Ok(()) => Ok(()),
            Err(_) => self
                .terminal_source
                .get()
                .filter(|existing| Weak::ptr_eq(existing, &source))
                .map(|_| ())
                .ok_or(CapabilityInvocationError::Unavailable),
        }
    }

    #[must_use]
    pub fn terminal_source(
        &self,
    ) -> Option<Arc<crate::capability::tool_adapters::TerminalCapabilitySource>> {
        self.terminal_source.get().and_then(Weak::upgrade)
    }

    /// Invoke a source-owned terminal session from the authenticated gateway face.
    ///
    /// The handler supplies only wire parameters; caller identity and policy facts
    /// are rebuilt from the gateway task-local scope here before resolving the
    /// exact session capability. This keeps untrusted JSON from minting a call.
    pub(crate) async fn invoke_terminal_gateway(
        &self,
        params: aleph_protocol::capability::PtyInvokeParams,
        call_id: String,
        cancel: CancellationToken,
        captured: Option<crate::gateway::handlers::pty::OwnedPtySession>,
    ) -> Result<Value, CapabilityInvocationError> {
        let session_id = params.session_id.clone();
        if let Some(captured) = &captured {
            let (provider, current_generation) = self
                .terminal_source()
                .and_then(|source| source.native_provider_generation())
                .ok_or(CapabilityInvocationError::Unavailable)?;
            if !captured.provider_matches(&provider, current_generation) {
                return Err(CapabilityInvocationError::Resolve(
                    ResolveError::StaleProvider,
                ));
            }
            if let Some(captured_source) = captured.source() {
                let current_source = self
                    .terminal_source()
                    .ok_or(CapabilityInvocationError::Unavailable)?;
                if !Arc::ptr_eq(&captured_source, &current_source) {
                    return Err(CapabilityInvocationError::Unavailable);
                }
            }
        }
        let context = Self::terminal_call_context(call_id);
        let reference = Reference {
            id: CapabilityId {
                namespace: "aleph/terminal".into(),
                name: format!("session-{session_id}"),
            },
            visibility: VisibilityScope {
                principal: context.principal().map(str::to_owned),
                ..VisibilityScope::default()
            },
        };
        let lease = self
            .resolve_special_for_call(&reference, &context)
            .map_err(|error| CapabilityInvocationError::Resolve(terminal_denial(error)))?;
        if let Some(captured) = &captured {
            let BackendSourceEvidence::Special {
                capture: lease_capture,
                provider_generation,
            } = &lease.source
            else {
                return Err(CapabilityInvocationError::Unavailable);
            };
            if !captured.provider_matches(&lease_capture.provider_handle(), *provider_generation) {
                return Err(CapabilityInvocationError::Resolve(
                    ResolveError::StaleProvider,
                ));
            }
            if let Some(captured_source) = captured.source() {
                let current_source = self
                    .terminal_source()
                    .ok_or(CapabilityInvocationError::Unavailable)?;
                if !Arc::ptr_eq(&captured_source, &current_source) {
                    return Err(CapabilityInvocationError::Unavailable);
                }
            }
        }
        let resource_use = if matches!(
            &params.operation,
            aleph_protocol::capability::PtyOperation::Close
        ) {
            ResourceUse::Release
        } else {
            ResourceUse::Existing
        };
        let call = CapabilityHandlerCall::new(context, Vec::new());
        let input = serde_json::to_value(params).map_err(|error| {
            CapabilityInvocationError::Handler(
                crate::capability::special::CapabilityDispatchError::InvalidInput(
                    error.to_string(),
                ),
            )
        })?;
        self.invoke_special(
            &lease,
            input,
            call,
            CapabilityInvocationOrigin::GatewayDomain,
            resource_use,
            cancel,
        )
        .await
    }

    fn terminal_call_context(call_id: String) -> CapabilityCallContext {
        super::special_dispatch::DOMAIN_TOOL_CALL
            .try_with(|call| call.context.clone())
            .unwrap_or_else(|_| {
                CapabilityCallContext::from_trusted_parts(
                    OwnerRef::Runtime,
                    crate::gateway::caller_identity::current_caller_user(),
                    None,
                    None,
                    crate::gateway::caller_identity::current_caller_conn_id(),
                    call_id,
                )
            })
    }

    /// Invoke the shared terminal Tool contract through the same policy and lease
    /// admission used by the capability RPC.
    pub(crate) async fn invoke_terminal_tool_gateway(
        &self,
        params: aleph_protocol::capability::PtyToolParams,
        call_id: String,
        cancel: CancellationToken,
        captured: Option<crate::gateway::handlers::pty::OwnedPtySession>,
    ) -> Result<Value, CapabilityInvocationError> {
        use aleph_protocol::capability::{PtyInvokeParams, PtyOperation, PtyToolParams};
        let (session_id, operation) = match params {
            PtyToolParams::Input {
                session_id,
                data,
                base64,
            } => (session_id, PtyOperation::Input { data, base64 }),
            PtyToolParams::History {
                session_id,
                before,
                limit,
            } => (session_id, PtyOperation::History { before, limit }),
            PtyToolParams::Attach { session_id } => (session_id, PtyOperation::Attach),
            PtyToolParams::Resize {
                session_id,
                rows,
                cols,
            } => (session_id, PtyOperation::Resize { rows, cols }),
            PtyToolParams::Close { session_id } => (session_id, PtyOperation::Close),
            params @ (PtyToolParams::Spawn { .. } | PtyToolParams::List { .. }) => {
                let context = Self::terminal_call_context(call_id);
                let reference = Reference {
                    id: CapabilityId {
                        namespace: TOOL_NAMESPACE.into(),
                        name: "terminal_capability".into(),
                    },
                    visibility: VisibilityScope::default(),
                };
                let lease = self
                    .resolve_special_for_call(&reference, &context)
                    .map_err(CapabilityInvocationError::Resolve)?;
                let call = CapabilityHandlerCall::new(context, Vec::new());
                let resource_use = if matches!(params, PtyToolParams::Spawn { .. }) {
                    ResourceUse::Allocate
                } else {
                    ResourceUse::Existing
                };
                let input = serde_json::to_value(params).map_err(|error| {
                    CapabilityInvocationError::Handler(
                        crate::capability::special::CapabilityDispatchError::InvalidInput(
                            error.to_string(),
                        ),
                    )
                })?;
                return Box::pin(self.invoke_special(
                    &lease,
                    input,
                    call,
                    CapabilityInvocationOrigin::GatewayDomain,
                    resource_use,
                    cancel,
                ))
                .await;
            }
        };
        Box::pin(
            self.invoke_terminal_gateway(
                PtyInvokeParams {
                    worktree_id: captured
                        .as_ref()
                        .and_then(|owned| owned.worktree_id())
                        .cloned(),
                    session_id,
                    operation,
                },
                call_id,
                cancel,
                captured,
            ),
        )
        .await
    }

    /// Resolve the real attached surface for both authenticated RPC and canonical Tool.
    pub(crate) async fn invoke_ui_gateway(
        &self,
        params: aleph_protocol::capability::UiInvokeParams,
        context: CapabilityCallContext,
        origin: CapabilityInvocationOrigin,
        cancel: CancellationToken,
    ) -> Result<Value, CapabilityInvocationError> {
        params.validate().map_err(|error| {
            CapabilityInvocationError::Handler(
                crate::capability::special::CapabilityDispatchError::InvalidInput(error.into()),
            )
        })?;
        let connection = context
            .connection_id()
            .ok_or(CapabilityInvocationError::Unavailable)?;
        let principal = context
            .principal()
            .ok_or(CapabilityInvocationError::Unavailable)?;
        let id = CapabilityId {
            namespace: "aleph/ui".into(),
            name: params.surface_id.clone(),
        };
        let surface = self
            .specials
            .capture(&id)
            .and_then(|capture| capture.ui_surface())
            .ok_or(CapabilityInvocationError::Unavailable)?;
        surface
            .validate_attachment(connection, &params.surface_id, params.mount_generation)
            .map_err(|_| CapabilityInvocationError::Unavailable)?;
        if surface.owner_context().principal() != Some(principal)
            || context
                .session_key()
                .is_some_and(|session| surface.owner_context().session_key() != Some(session))
        {
            return Err(CapabilityInvocationError::Unavailable);
        }
        let reference = Reference {
            id,
            visibility: VisibilityScope {
                principal: Some(principal.to_owned()),
                ..Default::default()
            },
        };
        let context = CapabilityCallContext::from_trusted_parts(
            context.actor().clone(),
            Some(principal.to_owned()),
            surface.owner_context().session_key().map(str::to_owned),
            surface.owner_context().workspace().map(str::to_owned),
            Some(connection.to_owned()),
            context.call_id().to_owned(),
        );
        let lease = self
            .resolve_special_for_call(&reference, &context)
            .map_err(CapabilityInvocationError::Resolve)?;
        let input = serde_json::to_value(params.operation).map_err(|error| {
            CapabilityInvocationError::Handler(
                crate::capability::special::CapabilityDispatchError::InvalidInput(
                    error.to_string(),
                ),
            )
        })?;
        self.invoke_special(
            &lease,
            input,
            CapabilityHandlerCall::new(context, Vec::new()),
            origin,
            ResourceUse::Existing,
            cancel,
        )
        .await
    }

    /// Register one source-owned session in the shared ownership tree.
    pub(crate) fn bind_terminal_session(
        &self,
        id: CapabilityId,
        visibility: VisibilityScope,
    ) -> Result<Option<crate::capability::ownership::RegistrationToken>, ResolveError> {
        self.tree
            .register_if_absent_with_token(
                id,
                OwnerRef::Runtime,
                LifetimeScope::Session,
                visibility,
            )
            .map_err(|_error| ResolveError::Unknown)
    }

    pub(crate) fn commit_terminal_session<R>(
        &self,
        id: &CapabilityId,
        commit: impl FnOnce() -> Result<R, ResolveError>,
    ) -> Result<(R, crate::capability::events::SourceObservationReceipt), ResolveError> {
        self.specials.commit_source(id, &self.tree, commit)
    }

    /// Revoke one published terminal session without tombstoning an unbound id.
    pub(crate) fn withdraw_terminal_session(&self, id: &CapabilityId) {
        let _ = self.tree.revoke_bound(id);
    }

    fn special_policy_facts(
        &self,
        capture: &crate::capability::special::CapturedSpecialEntry,
    ) -> Result<Arc<SpecialPolicyFacts>, CapabilityInvocationError> {
        let (provider, generation, owner) = match capture.descriptor().kind {
            CapabilityKind::Terminal => {
                let source = self
                    .terminal_source()
                    .ok_or(CapabilityInvocationError::Unavailable)?;
                let (provider, generation, _) = source
                    .policy_snapshot()
                    .map_err(CapabilityInvocationError::from)?;
                (
                    provider,
                    generation,
                    SpecialFactOwner::Terminal(Arc::downgrade(&source)),
                )
            }
            CapabilityKind::Ui => {
                let surface = capture
                    .ui_surface()
                    .ok_or(CapabilityInvocationError::Unavailable)?;
                (
                    capture.provider_handle(),
                    capture.provider_generation(),
                    SpecialFactOwner::Ui(Arc::downgrade(&surface)),
                )
            }
            _ => (
                capture.provider_handle(),
                capture.provider_generation(),
                SpecialFactOwner::Provider,
            ),
        };
        // Both policy targets share the actual source identity, but retain their
        // own per-CapabilityId counters. Surface retirement withdraws both.
        let key = PolicyFactSourceKey::for_source(
            &provider,
            &capture.descriptor().id,
            capture.descriptor().revision.0,
        );
        if let SpecialFactOwner::Ui(surface) = &owner {
            surface
                .upgrade()
                .ok_or(CapabilityInvocationError::Unavailable)?
                .bind_policy_source(&self.policy, key.clone())
                .map_err(|_| CapabilityInvocationError::Unavailable)?;
        }
        Ok(Arc::new(SpecialPolicyFacts {
            provider,
            generation,
            key,
            owner,
        }))
    }

    fn prepare_special_policy(
        &self,
        lease: &BackendLease,
        facts: Arc<SpecialPolicyFacts>,
        call: &CapabilityCallContext,
    ) -> Result<crate::capability::policy_runtime::PolicyAttachment, CapabilityInvocationError>
    {
        self.policy
            .prepare_attachment(lease, facts)
            .map_err(|denial| {
                self.policy.observe_refusal(lease, call, &denial);
                CapabilityInvocationError::Policy(denial)
            })
    }

    fn admit_special_policy(
        &self,
        lease: &BackendLease,
        attachment: &crate::capability::policy_runtime::PolicyAttachment,
        call: &CapabilityCallContext,
        requested: ResourceUse,
    ) -> Result<crate::capability::policy_runtime::RunningCapabilityCall, CapabilityInvocationError>
    {
        use crate::config::types::policies::capability_constraints::ResourceUnit;
        let resource_use = match (self.policy.resource_unit(&lease.descriptor.id), requested) {
            (_, ResourceUse::Release) => ResourceUse::Release,
            (Some(ResourceUnit::ActiveCalls), _) => ResourceUse::Allocate,
            _ => requested,
        };
        self.policy
            .admit_runtime(lease, Some(attachment), call, resource_use)
            .map_err(CapabilityInvocationError::Policy)
    }

    /// Admit and invoke a captured special capability through the sole mounted
    /// registry. No caller can construct the admitted call or bypass these
    /// current lease/provider/capture checks.
    pub(crate) async fn invoke_special(
        &self,
        lease: &BackendLease,
        input: Value,
        call: CapabilityHandlerCall,
        origin: CapabilityInvocationOrigin,
        resource_use: ResourceUse,
        cancel: CancellationToken,
    ) -> Result<Value, CapabilityInvocationError> {
        let BackendSourceEvidence::Special {
            capture,
            provider_generation,
        } = &lease.source
        else {
            return Err(CapabilityInvocationError::Unavailable);
        };
        match origin {
            CapabilityInvocationOrigin::CanonicalIngress
            | CapabilityInvocationOrigin::GatewayDomain => {}
        }
        self.validate_lease(lease)
            .map_err(CapabilityInvocationError::Resolve)?;
        let mut expected_descriptor = capture.descriptor().clone();
        expected_descriptor.visibility = lease.descriptor.visibility.clone();
        if lease.descriptor != expected_descriptor
            || *provider_generation != capture.provider_generation()
        {
            return Err(CapabilityInvocationError::Resolve(
                ResolveError::StaleProvider,
            ));
        }
        let current = self
            .specials
            .capture(&lease.descriptor.id)
            .ok_or(CapabilityInvocationError::Unavailable)?;
        if current != *capture || !capture.validate_provider() {
            return Err(CapabilityInvocationError::Unavailable);
        }
        let provider = capture.provider_handle();
        provider
            .acquire_call(capture.provider_generation())
            .map_err(|_| CapabilityInvocationError::Unavailable)?;
        let facts = self.special_policy_facts(capture)?;
        let ingress = match lease.descriptor.kind {
            CapabilityKind::Terminal => Some("terminal_capability"),
            CapabilityKind::Ui => Some("ui_capability"),
            _ => None,
        };
        let stable = if let Some(name) = ingress.filter(|name| {
            lease.descriptor.id.namespace != TOOL_NAMESPACE || lease.descriptor.id.name != *name
        }) {
            // The stable adapter has one runtime-owned public binding. Identity
            // stays in the call; the exact target retains its private binding.
            let stable = self
                .resolve_special_for_call(
                    &Reference {
                        id: CapabilityId {
                            namespace: TOOL_NAMESPACE.into(),
                            name: name.into(),
                        },
                        visibility: VisibilityScope::default(),
                    },
                    call.context(),
                )
                .map_err(CapabilityInvocationError::Resolve)?;
            self.validate_lease(&stable)
                .map_err(CapabilityInvocationError::Resolve)?;
            Some(stable)
        } else {
            None
        };
        let key = facts.key.clone();
        let prepare = || {
            let stable_attachment = stable
                .as_ref()
                .map(|stable| self.prepare_special_policy(stable, facts.clone(), call.context()))
                .transpose()?;
            let attachment = self.prepare_special_policy(lease, facts, call.context())?;
            Ok((stable_attachment, attachment))
        };
        let (stable_attachment, attachment) = if lease.descriptor.kind == CapabilityKind::Terminal
            && lease.descriptor.lifetime == LifetimeScope::Session
        {
            capture.with_terminal_policy_source(&self.policy, key, prepare)?
        } else {
            prepare()?
        };
        // Runtime facts may acquire the real manager admission lock. Never hold
        // the registration retirement lock while reading those owning facts.
        // A concurrent withdrawal revokes these captured attachments instead.
        let call =
            if let Some((stable, attachment)) = stable.as_ref().zip(stable_attachment.as_ref()) {
                let running =
                    self.admit_special_policy(stable, attachment, call.context(), resource_use)?;
                call.with_running_call(running)
            } else {
                call
            };
        let running =
            self.admit_special_policy(lease, &attachment, call.context(), resource_use)?;
        let observation = self
            .policy
            .invocation_observation(lease, call.context(), &running);
        let call = call
            .with_observation(observation)
            .with_running_call(running);
        let dispatch = async {
            self.specials
                .dispatch_admitted(AdmittedSpecialCall {
                    capture: capture.clone(),
                    input,
                    call,
                    cancel: cancel.clone(),
                })
                .await
                .map_err(Into::into)
        };
        if lease.descriptor.kind != CapabilityKind::Terminal {
            return dispatch.await;
        }

        use crate::session::tool_execution::ToolExecutionInputEvidence;
        use crate::tools::execution_journal::ExecutionJournal;
        let storage_failure = |error: crate::tools::service::ToolError| {
            CapabilityInvocationError::Handler(
                crate::capability::special::CapabilityDispatchError::Execution(error.to_string()),
            )
        };
        let invoke = Box::pin(async {
            ExecutionJournal::invoke_typed(
                ExecutionJournal::current(),
                lease.descriptor.id.clone(),
                ToolExecutionInputEvidence::Withheld,
                Some(lease.owner_generation.0),
                || {
                    if cancel.is_cancelled() {
                        return Err(CapabilityInvocationError::Cancelled);
                    }
                    self.validate_lease(lease)
                        .map_err(CapabilityInvocationError::Resolve)
                },
                dispatch,
                storage_failure,
                |result| match result {
                    Ok(_) => crate::session::tool_execution::ToolExecutionSettlement::Succeeded,
                    Err(CapabilityInvocationError::Cancelled) => {
                        crate::session::tool_execution::ToolExecutionSettlement::Cancelled
                    }
                    Err(_) => crate::session::tool_execution::ToolExecutionSettlement::Failed,
                },
            )
            .await
        });
        if let Some(parent) = ExecutionJournal::in_handler() {
            return parent
                .dispatch_child_typed("terminal_capability", invoke, storage_failure)
                .await;
        }
        if origin != CapabilityInvocationOrigin::GatewayDomain {
            return invoke.await;
        }
        let journal = ExecutionJournal::start_operation(
            "terminal_capability",
            crate::gateway::caller_identity::current_caller_verified_user(),
        )
        .await
        .map_err(terminal_journal_failure)?;
        let result = ExecutionJournal::scope(Some(journal.clone()), invoke)
            .await
            .map_err(terminal_journal_failure)?;
        journal
            .finish_operation(result.is_ok())
            .await
            .map_err(terminal_journal_failure)?;
        result
    }

    /// Prepare restrictions for an exact captured Tool source. Admission later
    /// re-reads these facts after all human approval waits.
    pub(crate) fn prepare_tool_policy(
        &self,
        policy: &crate::capability::policy::PolicyEngine,
        lease: &BackendLease,
    ) -> Result<
        crate::capability::policy_runtime::PolicyAttachment,
        crate::capability::policy::PolicyDenial,
    > {
        let provider = self.provider();
        let facts = Arc::new(ToolPolicyFacts {
            generation: lease
                .tool_provider_generation()
                .expect("canonical Tool capture has a provider generation"),
            key: crate::capability::policy_runtime::PolicyFactSourceKey::for_source(
                &provider,
                &lease.descriptor.id,
                lease.descriptor.revision.0,
            ),
            provider,
        });
        policy.prepare_attachment(lease, facts)
    }

    pub(crate) fn prepare_tool_policy_for_call(
        &self,
        policy: &crate::capability::policy::PolicyEngine,
        lease: &BackendLease,
        call: &crate::capability::policy_runtime::CapabilityCallContext,
    ) -> Result<
        crate::capability::policy_runtime::PolicyAttachment,
        crate::capability::policy::PolicyDenial,
    > {
        let result = self.prepare_tool_policy(policy, lease);
        if let Err(denial) = &result {
            policy.observe_refusal(lease, call, denial);
        }
        result
    }

    /// Prepare constraints from the captured provider lifecycle for a Resource call.
    pub(crate) fn admit_provider_policy_for_call(
        &self,
        lease: &BackendLease,
        provider: &ProviderHandle,
        generation: u64,
        call: &CapabilityCallContext,
    ) -> Result<
        crate::capability::policy_runtime::RunningCapabilityCall,
        crate::capability::policy::PolicyDenial,
    > {
        let policy = &self.policy;
        let facts = Arc::new(ToolPolicyFacts {
            generation,
            // Configuration replacement keeps the same provider quota and counts in-flight calls.
            key: PolicyFactSourceKey::for_source(provider, &lease.descriptor.id, 0),
            provider: provider.clone(),
        });
        let attachment = policy.prepare_attachment(lease, facts).map_err(|error| {
            policy.observe_refusal(lease, call, &error);
            error
        })?;
        policy.admit_runtime(
            lease,
            Some(&attachment),
            call,
            crate::capability::policy_runtime::ResourceUse::Allocate,
        )
    }

    /// The shared provider lifecycle gate for this facade's Tool surface.
    #[must_use]
    pub fn provider(&self) -> ProviderHandle {
        self.adapter.registry.provider()
    }

    /// Compare the mounted facade's canonical registry identity without
    /// exposing registry state or callable authority.
    #[must_use]
    pub(crate) fn is_backed_by_registry(&self, registry: &ToolHandlerRegistry) -> bool {
        self.adapter.registry.same_instance(registry)
    }

    /// Idempotently register an ownership binding for every registry tool that
    /// has none (and is not revoked/disposed). Full projections reconcile all
    /// entries; single-entry `resolve` reconciles only the captured target.
    ///
    /// Registration is atomic insert-if-absent: the observe and the insert
    /// happen under one lock, so a binding or claim minted by another caller
    /// between observe and insert is preserved (its owner, generation, and
    /// active claims survive). `unregister` does NOT revoke a binding, so a
    /// later re-register of the same name resolves again. A revoked/disposed
    /// id makes `tree.register_if_absent` return `Err` — treated as a no-op.
    /// Generation exhaustion also leaves the binding absent, so the capability
    /// remains unavailable because this reconciliation API has no error channel.
    #[cfg(test)]
    pub(crate) fn reconcile_registry_bindings(&self) {
        let snap = self.adapter.registry.snapshot_state();
        self.reconcile_snapshot(&snap);
    }

    /// Reconcile ownership bindings from one frozen registry snapshot.
    /// The projection filters entries from that same snapshot.
    ///
    /// The bindings are created under the DEFAULT (unrestricted) visibility
    /// envelope: the facade owns the registry tools, and the tree's binding for
    /// a tool is the authority for that tool. A scope's visibility SELECTS
    /// which binding applies — creating a binding per requested scope would
    /// make every scope its own authority and the ACL meaningless.
    fn reconcile_snapshot(&self, snap: &RegistrySnapshot) {
        for name in snap.entries().keys() {
            self.reconcile_entry_binding(name);
        }
    }

    fn reconcile_entry_binding(&self, name: &str) {
        match self.tree.register_if_absent(
            tool_id(name),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            VisibilityScope::default(),
        ) {
            Ok(()) | Err(RegisterError::Revoked) | Err(RegisterError::Disposed) => {}
            Err(RegisterError::GenerationExhausted) => {
                // The public reconciliation API has no error channel. Leaving
                // the binding absent keeps this capability unavailable.
            }
        }
    }

    /// Discover Special records with their descriptors and source revision.
    pub(crate) fn describe_special(
        &self,
        scope: &Scope,
    ) -> (Cursor, Vec<(CapabilityDescriptor, CapturedSpecialEntry)>) {
        let source_snapshot = self.adapter.registry.snapshot_state();
        let (revision, captures) = self.specials.describe_with_revision(scope);
        if source_snapshot.is_closed() {
            return (Cursor(revision), Vec::new());
        }
        self.reconcile_snapshot(&source_snapshot);
        let entries = captures
            .into_iter()
            .filter_map(|capture| {
                let descriptor = self.project_special_descriptor(scope, &capture)?;
                Some((descriptor, capture))
            })
            .collect();
        (Cursor(revision), entries)
    }

    fn project_special_descriptor(
        &self,
        scope: &Scope,
        capture: &CapturedSpecialEntry,
    ) -> Option<CapabilityDescriptor> {
        let mut descriptor = capture.projected_descriptor()?;
        if descriptor.id.namespace == SKILL_NAMESPACE {
            return None;
        }
        descriptor.visibility = scope.visibility.clone();
        if !ToolBackendAdapter::descriptor_in_scope(&descriptor, scope) {
            return None;
        }
        self.tree.generation(&descriptor.id, &scope.visibility)?;
        Some(descriptor)
    }

    /// Project the live registry entries, owner generations, and registry state
    /// into one [`FacadeEntriesSnapshot`], reconciling ownership bindings from
    /// the SAME frozen entries.
    ///
    /// Exactly ONE [`RegistrySnapshot`] is loaded (yielding the internally
    /// coherent registry cut: `entries` + `registry_cursor` + `registry_closed`)
    /// and exactly ONE bulk owner observation is taken under ONE mutex (yielding
    /// the internally coherent owner cut: `owner_generations`). The two cuts are
    /// separate authority domains and are NOT jointly atomic; see
    /// [`FacadeEntriesSnapshot`].
    ///
    /// `entries` membership equals `owner_generations` membership: an entry is
    /// exposed iff its id has a live ownership binding under `scope.visibility`
    /// (revoked/disposed ids are therefore absent) and the tool matches
    /// [`ToolBackendAdapter::tool_in_scope`].
    #[must_use]
    pub(crate) fn snapshot_entries_in_scope(&self, scope: &Scope) -> FacadeEntriesSnapshot {
        let snap = self.adapter.registry.snapshot_state();
        self.snapshot_entries_in_scope_from(scope, &snap)
    }

    /// Project one already-captured registry cut. Every caller deriving
    /// multiple scope views from one publication boundary must pass the same
    /// `RegistrySnapshot` here, so entries, revision, and closed state cannot
    /// be paired across generations.
    pub(crate) fn snapshot_entries_in_scope_from(
        &self,
        scope: &Scope,
        snap: &RegistrySnapshot,
    ) -> FacadeEntriesSnapshot {
        self.reconcile_snapshot(snap);

        let registry_cursor = Cursor(snap.revision());
        let registry_closed = snap.is_closed();

        // Special records are part of the same facade publication cut, but are
        // kept out of ordinary Tool entries and Resource descriptors. Their
        // ownership/visibility binding remains the sole authority for exposure.
        let specials = if self.specials.is_closed() {
            Vec::new()
        } else {
            self.specials
                .describe(scope)
                .into_iter()
                .filter_map(|capture| {
                    let mut descriptor = capture.projected_descriptor()?;
                    self.tree.generation(&descriptor.id, &scope.visibility)?;
                    descriptor.visibility = scope.visibility.clone();
                    Some(descriptor)
                })
                .collect()
        };

        let in_scope_ids: Vec<_> = snap
            .entries()
            .iter()
            .filter(|(_, entry)| ToolBackendAdapter::tool_in_scope(&entry.descriptor, scope))
            .map(|(name, _)| tool_id(name))
            .collect();
        let owner_generations = self.tree.generations_for(in_scope_ids, &scope.visibility);

        // Every observed ID came from this registry cut. Use the same keys
        // for the entries so the two maps always have identical membership.
        let entries = Arc::new(
            owner_generations
                .keys()
                .map(|id| (id.name.clone(), snap.entries()[&id.name].clone()))
                .collect(),
        );

        FacadeEntriesSnapshot {
            entries,
            plugin_packages: Arc::clone(&snap.plugin_packages),
            registry_cursor,
            registry_closed,
            owner_generations,
            specials,
            resources: if registry_closed {
                Vec::new()
            } else {
                self.resources_in_scope(scope)
            },
        }
    }

    /// Map a registry mutation event onto the facade's capability change
    /// vocabulary. The `source` field is deliberately dropped — the capability
    /// change carries only `(id, revision)`.
    pub(super) fn map_registry_change(&self, change: RegistryChange) -> (Cursor, CapabilityChange) {
        match change {
            RegistryChange::Registered { name, revision, .. } => (
                Cursor(revision),
                CapabilityChange::Registered {
                    id: tool_id(&name),
                    revision: CapabilityRevision(revision),
                },
            ),
            RegistryChange::Replaced { name, revision, .. } => (
                Cursor(revision),
                CapabilityChange::Replaced {
                    id: tool_id(&name),
                    revision: CapabilityRevision(revision),
                },
            ),
            RegistryChange::Unregistered { name, revision, .. } => (
                Cursor(revision),
                CapabilityChange::Unregistered {
                    id: tool_id(&name),
                    revision: CapabilityRevision(revision),
                },
            ),
        }
    }

    /// Whether a registry-sourced capability change is visible under `scope`.
    ///
    /// Applies the SAME kind / namespace predicate the backend uses for
    /// `enumerate` / `snapshot_capabilities` (`ToolBackendAdapter::in_scope`)
    /// BEFORE the `OwnershipTree` visibility binding, so a change for a
    /// non-Tool kind or a foreign namespace is invisible everywhere.
    /// `Invalidated` is scope-wide (carries no id) and always passes, though
    /// `map_registry_change` never produces it — the drain only ever asks
    /// about per-tool changes.
    pub(super) fn change_in_scope(&self, change: &CapabilityChange, scope: &Scope) -> bool {
        let id = match change_id(change) {
            Some(id) => id,
            None => return true,
        };
        if !ToolBackendAdapter::in_scope(id, scope) {
            return false;
        }
        // An unregistration describes a capability that is ALREADY gone from
        // the registry, so the "is the current entry in scope" lookup below
        // can never answer for it: filtering on the lookup dropped every
        // removal from the scoped streams, and a consumer that waits for an
        // unregistration to drain its own entry never sees it.
        // (2026-11-20 severed-wire audit ZF-01.)
        if matches!(change, CapabilityChange::Unregistered { .. }) {
            return ToolBackendAdapter::in_scope(id, scope);
        }
        let Some(descriptor) = self.adapter.lookup(id) else {
            return false;
        };
        ToolBackendAdapter::descriptor_in_scope(&descriptor, scope)
            && self.tree.generation(id, &scope.visibility).is_some()
    }

    /// Map one primary publication into a same-cursor capability cohort.
    pub(super) fn map_registry_publication(
        &self,
        publication: RegistryPublication,
    ) -> (Cursor, Vec<CapabilityChange>) {
        let cursor = Cursor(publication.revision);
        let changes = publication
            .tool_changes
            .into_iter()
            .map(|change| {
                let (member_cursor, change) = self.map_registry_change(change);
                debug_assert_eq!(member_cursor, cursor);
                change
            })
            .collect();
        (cursor, changes)
    }

    /// Drain a live registry broadcast into a pure [`CapabilityChangeStream`],
    /// applying the same scope predicate as `describe`.
    ///
    /// Shared by `subscribe` (fresh receiver) and the lag test (a receiver
    /// taken BEFORE the snapshot so its 256-slot ring overflows). The receiver
    /// is the actual [`tokio::sync::broadcast::Receiver`]`<`[`RegistryChange`]`>`
    /// — never a test double — so the `Lagged` branch is exercised against the
    /// real registry broadcast.
    fn drain_registry(
        &self,
        scope: &Scope,
        snapshot: CapabilitySnapshot,
        mut receiver: broadcast::Receiver<RegistryPublication>,
    ) -> CapabilityChangeStream {
        let mut stream = CapabilityChangeStream::from_snapshot(snapshot);
        loop {
            match receiver.try_recv() {
                Ok(mut publication) => {
                    let publication_cursor = Cursor(publication.revision);
                    // Already-reflected notifications are harmless replay, not
                    // evidence of a gap. Reject them before checking the live
                    // head, otherwise a newer head would cause an unnecessary
                    // invalidation for an event already represented by the
                    // caller's snapshot/cursor.
                    if publication_cursor <= stream.committed_cursor {
                        continue;
                    }
                    // A later registry cut cannot be labeled as this
                    // publication's historical delta. Recover from a truthful
                    // current snapshot instead.
                    if self.adapter.registry.snapshot_state().revision() > publication.revision {
                        let fresh = self.describe(scope.clone());
                        if !stream.invalidate_and_resync(fresh, Vec::new()) {
                            stream.changes.push(CapabilityChange::Invalidated);
                        }
                        break;
                    }
                    let visibility =
                        crate::extension::visibility::VisibilityCtx::for_authorized_run();
                    publication.tool_changes.retain(|change| {
                        let source = match change {
                            RegistryChange::Registered { source, .. }
                            | RegistryChange::Replaced { source, .. }
                            | RegistryChange::Unregistered { source, .. } => source,
                        };
                        ToolBackendAdapter::source_allowed(source, &visibility)
                    });
                    let (cursor, changes) = self.map_registry_publication(publication);
                    for change in &changes {
                        if let Some(id) = change_id(change) {
                            self.reconcile_entry_binding(&id.name);
                        }
                    }
                    let visible = changes
                        .into_iter()
                        .filter(|change| self.change_in_scope(change, scope))
                        .collect();
                    let _ = stream.append_cohort(cursor, visible);
                }
                Err(TryRecvError::Lagged(_)) => {
                    // Lag: rebuild from a fresh snapshot and mark the stream
                    // invalidated — never fake per-event delivery.
                    let fresh = self.describe(scope.clone());
                    if !stream.invalidate_and_resync(fresh, Vec::new()) {
                        stream.changes.push(CapabilityChange::Invalidated);
                    }
                    break;
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Closed) => break,
            }
        }
        stream
    }
    /// Only the real call ingress supplies caller facts; metadata resolve stays silent.
    pub(crate) fn resolve_with_capture_for_call(
        &self,
        reference: Reference,
        canonical_entry: CanonicalEntryLease,
        call: &crate::capability::policy_runtime::CapabilityCallContext,
    ) -> Result<BackendLease, ResolveError> {
        let id = reference.id.clone();
        let private = reference.visibility.principal.is_some();
        let incarnation = canonical_entry
            .entry()
            .observation
            .as_ref()
            .map(|observation| observation.incarnation().to_owned());
        let result = self.resolve_with_capture(reference, canonical_entry);
        if let Err(error) = &result {
            self.observe_resolve_failure(&id, private, incarnation, call, error);
        }
        result
    }

    fn observe_resolve_failure(
        &self,
        id: &CapabilityId,
        private: bool,
        incarnation: Option<String>,
        call: &CapabilityCallContext,
        error: &ResolveError,
    ) {
        if private
            && !call
                .principal()
                .is_some_and(|principal| !principal.trim().is_empty())
        {
            return;
        }
        let reason = match error {
            ResolveError::Revoked => "source_withdrawn",
            ResolveError::StaleOwner => "stale_owner",
            ResolveError::StaleProvider => "stale_provider",
            ResolveError::NotVisible => "not_visible",
            ResolveError::DependencyUnavailable { .. } => "dependency_unavailable",
            ResolveError::Unknown => "source_unavailable",
        };
        crate::capability::events::CapabilityEventEmitter::new(self.events.clone()).emit_scoped(
            call.actor().clone(),
            crate::capability::event_audience::EventAudience::from_call(call, incarnation),
            crate::capability::events::CapabilityEvent::ExecutionFailed {
                id: id.clone(),
                operation: "resolve".into(),
                reason: reason.into(),
            },
        );
    }

    pub(crate) fn resolve_with_capture(
        &self,
        reference: Reference,
        canonical_entry: CanonicalEntryLease,
    ) -> Result<BackendLease, ResolveError> {
        let provider = self.adapter.registry.provider();
        if reference.id.namespace != crate::capability::backend::TOOL_NAMESPACE {
            return Err(ResolveError::Unknown);
        }
        if canonical_entry.entry().descriptor.name != reference.id.name {
            return Err(ResolveError::Unknown);
        }
        if !ToolBackendAdapter::source_allowed(
            &canonical_entry.entry().descriptor.source,
            &crate::extension::visibility::VisibilityCtx::for_authorized_run(),
        ) {
            return Err(ResolveError::NotVisible);
        }
        self.reconcile_entry_binding(&reference.id.name);
        let provider_generation = canonical_entry.provider_generation();
        let mut descriptor = project_tool_entry(canonical_entry.entry());
        // The registry descriptor is identity-level; the facade binds the
        // resolved descriptor to the reference's visibility so `validate_lease`
        // checks against the same binding key (custom visibility never falls
        // back to the default binding).
        descriptor.visibility = reference.visibility.clone();
        // Never stamp a descriptor read before restart with the new generation.
        provider
            .acquire_call(provider_generation)
            .map_err(|_| ResolveError::StaleProvider)?;
        match self.tree.generation(&reference.id, &reference.visibility) {
            Some(owner_generation) => {
                // The owner is captured with the lease: the generation alone
                // cannot tell an ownership transfer apart from an unchanged
                // binding, and a lease must fail closed across a transfer.
                let owner = self
                    .tree
                    .owner_of(&reference.id, &reference.visibility)
                    .ok_or(ResolveError::NotVisible)?;
                Ok(BackendLease {
                    source: BackendSourceEvidence::Tool {
                        provider_generation,
                        canonical_entry,
                    },
                    required_resources: descriptor
                        .services
                        .iter()
                        .filter(|service| service.relation == ServiceRelation::Requires)
                        .map(|service| {
                            self.resolve_resource(&Reference {
                                id: service.target.clone(),
                                visibility: reference.visibility.clone(),
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                    descriptor,
                    owner_generation,
                    owner,
                })
            }
            None if self.tree.is_revoked(&reference.id) => Err(ResolveError::Revoked),
            None => Err(ResolveError::NotVisible),
        }
    }

    /// Register the lifecycle handle once in the mounted provider registry.
    /// Diagnostic and discovery calls remain passive while the handle is cold.
    pub fn register_mcp_source(
        &self,
        handle: crate::mcp::McpManagerHandle,
    ) -> crate::error::Result<()> {
        self.mcp_source
            .set(handle)
            .map_err(|_| crate::error::AlephError::other("MCP capability source already mounted"))
    }

    pub fn register_runtime_provider(
        &self,
        registration: crate::capability::provider_registry::ProviderRegistration,
    ) -> Result<(), crate::capability::provider_registry::ProviderRegistryError> {
        self.provider_adapter.registry.register(registration)
    }

    pub fn register_skills_provider(
        &self,
        provider: ProviderHandle,
    ) -> Result<(), SkillCatalogError> {
        if self.adapter.registry.is_closed() {
            return Err(SkillCatalogError::Unavailable);
        }
        self.provider_adapter
            .registry
            .register_skills_provider(&self.tree, provider)
    }

    /// Publish a complete authorized catalog for one exact visibility scope.
    /// Every member receives the same provider registry revision.
    pub fn publish_skill_catalog(
        &self,
        visibility: &VisibilityScope,
        provider_generation: u64,
        descriptors: Vec<CapabilityDescriptor>,
    ) -> Result<u64, SkillCatalogError> {
        if self.adapter.registry.is_closed() {
            return Err(SkillCatalogError::Unavailable);
        }
        self.provider_adapter.registry.publish_skill_catalog(
            &self.tree,
            visibility,
            provider_generation,
            descriptors,
        )
    }

    /// Withdraw one scope or retire all scopes for this generation. A stale
    /// retirement request cannot affect rows published by a newer generation.
    pub fn withdraw_skill_catalogs(
        &self,
        provider_generation: u64,
        visibility: Option<&VisibilityScope>,
    ) -> Result<u64, SkillCatalogError> {
        self.provider_adapter.registry.withdraw_skill_catalogs(
            &self.tree,
            provider_generation,
            visibility,
        )
    }

    pub(crate) fn subscribe_skill_changes(&self) -> broadcast::Receiver<SkillPublication> {
        self.provider_adapter.registry.subscribe_skill_changes()
    }

    fn reconcile_provider_entry(
        &self,
        entry: &crate::capability::provider_registry::ProviderEntry,
    ) {
        match self.tree.register_if_absent(
            entry.descriptor.id.clone(),
            entry.owner.clone(),
            entry.descriptor.lifetime,
            entry.visibility.clone(),
        ) {
            Ok(()) | Err(RegisterError::Revoked) | Err(RegisterError::Disposed) => {}
            Err(RegisterError::GenerationExhausted) => {}
        }
    }

    fn resolve_provider(&self, reference: &Reference) -> Result<BackendLease, ResolveError> {
        if reference.id.namespace == SKILL_NAMESPACE {
            if self.adapter.registry.is_closed() {
                return Err(ResolveError::Unknown);
            }
            let entry = self
                .provider_adapter
                .skill_entry(&reference.id, &reference.visibility)?;
            let (owner_generation, provider_generation) = self
                .provider_adapter
                .admit_skill_entry(&entry, &self.tree, None)?;
            return Ok(BackendLease {
                descriptor: entry.descriptor,
                owner_generation,
                owner: entry.owner,
                source: BackendSourceEvidence::Provider {
                    provider_id: entry.provider_id,
                    provider_generation,
                },
                required_resources: Vec::new(),
            });
        }
        let resolved = self
            .provider_adapter
            .registry
            .with_entry(&reference.id, |entry| {
                self.resolve_provider_entry(reference, entry.ok_or(ResolveError::Unknown)?)
            })?;
        self.check_live_resource(resolved)
    }

    /// Resolve a global Resource under the caller's restrictions while retaining
    /// its actual binding scope in the lease.
    pub(crate) fn resolve_public_resource_for_call(
        &self,
        id: &CapabilityId,
        visibility: &VisibilityScope,
    ) -> Result<BackendLease, ResolveError> {
        let resolved = self.provider_adapter.registry.with_entry(id, |entry| {
            let entry = entry.ok_or(ResolveError::Unknown)?;
            if entry.resource_binding.is_none()
                || entry.visibility != VisibilityScope::default()
                || !visibility.permits("Resource", &id.name)
            {
                return Err(ResolveError::NotVisible);
            }
            self.resolve_provider_entry(
                &Reference {
                    id: id.clone(),
                    visibility: entry.visibility.clone(),
                },
                entry,
            )
        })?;
        self.check_live_resource(resolved)
    }

    // The registry lock must be released before sampling cross-process state.
    fn check_live_resource(
        &self,
        (lease, community): (BackendLease, bool),
    ) -> Result<BackendLease, ResolveError> {
        if community {
            self.validate_provider_lease(&lease)?;
        }
        Ok(lease)
    }

    fn resolve_provider_entry(
        &self,
        reference: &Reference,
        entry: &crate::capability::provider_registry::ProviderEntry,
    ) -> Result<(BackendLease, bool), ResolveError> {
        if entry.collaboration.is_some()
            && (self.adapter.registry.is_closed()
                || entry.visibility != reference.visibility
                || !self.collaboration_visible(entry))
        {
            return Err(ResolveError::NotVisible);
        }
        if self.adapter.registry.is_closed() && entry.resource_binding.is_some() {
            return Err(ResolveError::Unknown);
        }
        let owner_generation = self
            .tree
            .generation(&reference.id, &reference.visibility)
            .filter(|generation| {
                entry.resource_binding.as_ref().is_none_or(|binding| {
                    entry.visibility == reference.visibility
                        && self.tree.registration_generation(&binding.token) == Some(*generation)
                })
            })
            .ok_or_else(|| {
                if self.tree.is_revoked(&reference.id) {
                    ResolveError::Revoked
                } else {
                    ResolveError::NotVisible
                }
            })?;
        let provider_generation = entry.provider.generation();
        entry
            .provider
            .acquire_call(provider_generation)
            .map_err(|_| ResolveError::StaleProvider)?;
        let owner = self
            .tree
            .owner_of(&reference.id, &reference.visibility)
            .ok_or(ResolveError::NotVisible)?;
        if entry.owned_resource_expired() {
            return Err(ResolveError::StaleProvider);
        }
        let mut descriptor = entry.descriptor.clone();
        descriptor.visibility = reference.visibility.clone();
        let community = entry
            .resource_binding
            .as_ref()
            .is_some_and(|binding| matches!(binding.source, ResourceSource::Community(_)));
        Ok((
            BackendLease {
                descriptor,
                owner_generation,
                owner,
                source: BackendSourceEvidence::Provider {
                    provider_id: entry.provider_id.clone(),
                    provider_generation,
                },
                required_resources: Vec::new(),
            },
            community,
        ))
    }

    fn provider_entry_for_lease(
        &self,
        lease: &BackendLease,
    ) -> Result<crate::capability::provider_registry::ProviderEntry, ResolveError> {
        let BackendSourceEvidence::Provider { provider_id, .. } = &lease.source else {
            return Err(ResolveError::Unknown);
        };
        let entry = self
            .provider_adapter
            .entry(&lease.descriptor.id)
            .ok_or(ResolveError::Unknown)?;
        if &entry.provider_id != provider_id {
            return Err(ResolveError::StaleProvider);
        }
        Ok(entry)
    }

    fn validate_provider_lease(&self, lease: &BackendLease) -> Result<(), ResolveError> {
        if lease.descriptor.id.namespace == SKILL_NAMESPACE {
            if self.adapter.registry.is_closed() {
                return Err(ResolveError::Unknown);
            }
            let BackendSourceEvidence::Provider {
                provider_id,
                provider_generation,
            } = &lease.source
            else {
                return Err(ResolveError::Unknown);
            };
            let entry = self
                .provider_adapter
                .skill_entry(&lease.descriptor.id, &lease.descriptor.visibility)?;
            if provider_id != &entry.provider_id {
                return Err(ResolveError::StaleProvider);
            }
            let (owner_generation, _) = self.provider_adapter.admit_skill_entry(
                &entry,
                &self.tree,
                Some(*provider_generation),
            )?;
            if owner_generation != lease.owner_generation || entry.owner != lease.owner {
                return Err(ResolveError::StaleOwner);
            }
            return if entry.descriptor == lease.descriptor {
                Ok(())
            } else {
                Err(ResolveError::Unknown)
            };
        }
        let entry = self.provider_entry_for_lease(lease)?;
        if entry.collaboration.is_some()
            && (self.adapter.registry.is_closed() || !self.collaboration_visible(&entry))
        {
            return Err(ResolveError::StaleProvider);
        }
        if entry.resource_binding.as_ref().is_some_and(|binding| {
            self.adapter.registry.is_closed()
                || entry.visibility != lease.descriptor.visibility
                || self.tree.registration_generation(&binding.token) != Some(lease.owner_generation)
        }) {
            return Err(ResolveError::StaleOwner);
        }
        let BackendSourceEvidence::Provider {
            provider_generation,
            ..
        } = lease.source
        else {
            return Err(ResolveError::Unknown);
        };
        entry
            .provider
            .acquire_call(provider_generation)
            .map_err(|_| ResolveError::StaleProvider)?;
        if entry.owned_resource_expired() {
            return Err(ResolveError::StaleProvider);
        }
        if let Some(ResourceSource::Community(owner)) = entry
            .resource_binding
            .as_ref()
            .map(|binding| &binding.source)
        {
            if !entry.provider.same_instance(&owner.handle)
                || !owner.current(provider_generation)
                || self.adapter.registry.is_closed()
            {
                return Err(ResolveError::StaleProvider);
            }
        }
        let mut descriptor = entry.descriptor;
        descriptor.visibility = lease.descriptor.visibility.clone();
        if descriptor != lease.descriptor {
            return Err(ResolveError::Unknown);
        }
        self.tree
            .with_current_bindings(std::slice::from_ref(&Self::binding(lease)), || ())
            .map_err(|error| match error {
                BindingValidationError::Revoked => ResolveError::Revoked,
                BindingValidationError::MissingBinding | BindingValidationError::Disposed => {
                    ResolveError::Unknown
                }
                BindingValidationError::GenerationMismatch
                | BindingValidationError::BindingMismatch => ResolveError::StaleOwner,
            })
    }

    fn memory_source(&self) -> Result<&Arc<MemoryRuntime>, ResolveError> {
        self.memory
            .as_ref()
            .filter(|memory| memory.is_backed_by_tree(&self.tree))
            .ok_or(ResolveError::Unknown)
    }

    pub(crate) fn describe_graph_recompute(
        &self,
        scope: &Scope,
    ) -> Option<(
        CapabilityDescriptor,
        aleph_protocol::capability::ProviderStatus,
    )> {
        if self.adapter.registry.is_closed() {
            return None;
        }
        let (descriptor, status) = self
            .memory_source()
            .ok()?
            .describe_graph_recompute(&scope.visibility)?;
        ToolBackendAdapter::descriptor_in_scope(&descriptor, scope).then_some((descriptor, status))
    }

    pub(crate) fn describe_browser_provider(
        &self,
        scope: &Scope,
    ) -> Option<(
        CapabilityDescriptor,
        crate::gateway::browser_provider::BrowserProviderSnapshot,
    )> {
        if self.adapter.registry.is_closed() {
            return None;
        }
        let entry = self
            .provider_adapter
            .entry(&crate::capability::browser_source::browser_provider_id())?;
        let source = self.browser.as_ref()?;
        ToolBackendAdapter::descriptor_in_scope(&entry.descriptor, scope)
            .then(|| (entry.descriptor, source.snapshot()))
    }

    pub(crate) fn describe_voice_provider(
        &self,
        scope: &Scope,
    ) -> Option<(
        CapabilityDescriptor,
        crate::gateway::voice::provider::VoiceProviderStatus,
    )> {
        if self.adapter.registry.is_closed() {
            return None;
        }
        let source = self.voice.as_ref()?.upgrade()?;
        let entry = self.provider_adapter.entry(&source.capability_id())?;
        ToolBackendAdapter::descriptor_in_scope(&entry.descriptor, scope)
            .then(|| (entry.descriptor, source.status()))
    }

    #[cfg(test)]
    pub(crate) fn provider_revision_for_test(&self) -> u64 {
        self.provider_adapter.registry.revision()
    }

    pub(crate) fn describe_owned_resources(
        &self,
        scope: &Scope,
        audience: crate::capability::owned_resource::ResourceAudience,
    ) -> Vec<crate::capability::owned_resource::ResourceDescription> {
        use crate::capability::owned_resource::ResourceDescription;
        if self.adapter.registry.is_closed() {
            return Vec::new();
        }
        let mut rows = self.provider_adapter.registry.map_entries(|entry| {
            let binding = entry.resource_binding.as_ref()?;
            if (binding.contract.audience != audience
                && binding.contract.audience
                    != crate::capability::owned_resource::ResourceAudience::MemberAndOperator)
                || !self.owned_resource_visible(entry, scope)
            {
                return None;
            }
            Some(ResourceDescription {
                token: match &binding.source {
                    ResourceSource::Sandbox(_) | ResourceSource::Community(_) => {
                        Some(Box::new(binding.token.clone()))
                    }
                    ResourceSource::Static
                    | ResourceSource::Status(_)
                    | ResourceSource::Channel(_) => None,
                },
                descriptor: entry.descriptor.clone(),
                contract: binding.contract.clone(),
                source: binding.source.clone(),
                status: None,
            })
        });
        rows.sort_unstable_by(|a, b| {
            a.contract
                .order
                .cmp(&b.contract.order)
                .then_with(|| a.descriptor.id.name.cmp(&b.descriptor.id.name))
                .then_with(|| a.descriptor.id.namespace.cmp(&b.descriptor.id.namespace))
        });
        rows
    }

    fn owned_resource_visible(
        &self,
        entry: &crate::capability::provider_registry::ProviderEntry,
        scope: &Scope,
    ) -> bool {
        entry.visibility == scope.visibility
            && ToolBackendAdapter::descriptor_in_scope(&entry.descriptor, scope)
            && entry
                .resource_binding
                .as_ref()
                .is_some_and(|binding| self.tree.registration_generation(&binding.token).is_some())
            && !entry.owned_resource_expired()
    }

    /// Skip identical snapshots at the source. A retained-only delta publishes
    /// routing changes without advancing the catalog. Do not re-enter either
    /// registry from `publish`; the tree handle is for the new snapshot only.
    pub(crate) fn replace_owned_resources(
        &self,
        delta: OwnedDelta<'_>,
        publish: impl FnOnce(&Arc<OwnershipTree>, &[RegistrationToken]),
    ) -> Result<Vec<RegistrationToken>, String> {
        if self.adapter.registry.is_closed()
            && (!delta.installing.is_empty() || !delta.retained.is_empty())
        {
            return Err("Capability registry is closed".into());
        }
        self.provider_adapter
            .registry
            .replace_owned_resources(&self.tree, delta, |bindings| publish(&self.tree, bindings))
    }

    pub(crate) fn mount_sandbox(&self, sandbox: Arc<SandboxProvider>) {
        self.replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &[],
                installing: vec![OwnedResource::sandbox(sandbox)],
            },
            |_, _| {},
        )
        .expect("startup Sandbox binding");
    }

    fn sandbox_binding(&self) -> Option<(RegistrationToken, Arc<SandboxProvider>)> {
        if self.adapter.registry.is_closed() {
            return None;
        }
        let entry = self
            .provider_adapter
            .entry(&crate::sandbox::provider::capability_id())?;
        if !self.owned_resource_visible(&entry, &Scope::default()) {
            return None;
        }
        let binding = entry.resource_binding?;
        let ResourceSource::Sandbox(owner) = binding.source else {
            return None;
        };
        entry
            .provider
            .same_instance(owner.handle())
            .then_some((binding.token, owner))
    }

    // Serialize the passive read and delta so a slower reader cannot republish
    // an older registry image. The native token fences a concurrent remount.
    pub(crate) fn refresh_community(
        &self,
    ) -> Result<std::collections::HashMap<CapabilityId, (RegistrationToken, Value)>, String> {
        let Some((token, provider)) = self.sandbox_binding() else {
            return Ok(Default::default());
        };
        let _publication = provider
            .community
            .publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut current: std::collections::HashMap<_, _> = self
            .provider_adapter
            .registry
            .map_entries(|entry| {
                let binding = entry.resource_binding.as_ref()?;
                let ResourceSource::Community(owner) = &binding.source else {
                    return None;
                };
                Some((
                    owner.id().to_owned(),
                    (binding.token.clone(), owner.clone()),
                ))
            })
            .into_iter()
            .collect();
        let sampled = CommunityRegistry::open()
            .and_then(|store| {
                provider
                    .community
                    .sample(&store, provider.community_enabled())
            })
            .map_err(|_| "community sandbox catalog unavailable".to_string())?;
        let mut statuses = std::collections::HashMap::new();
        let mut retained = vec![token];
        let mut retiring = Vec::new();
        let mut installing = Vec::new();
        let mut pending = Vec::new();
        for (owner, status) in sampled {
            if let Some((token, previous)) = current.remove(owner.id()) {
                if Arc::ptr_eq(&owner, &previous) {
                    statuses.insert(
                        token.capability().clone(),
                        (token.clone(), serde_json::json!(status)),
                    );
                    retained.push(token);
                    continue;
                }
                retiring.push(token);
            }
            installing.push(OwnedResource::community(owner));
            pending.push(serde_json::json!(status));
        }
        retiring.extend(current.into_values().map(|(token, _)| token));
        if !installing.is_empty() || !retiring.is_empty() {
            let installed = self.replace_owned_resources(
                OwnedDelta {
                    retained: &retained,
                    retiring: &retiring,
                    installing,
                },
                |_, _| {},
            )?;
            for (token, status) in installed.into_iter().zip(pending) {
                statuses.insert(token.capability().clone(), (token, status));
            }
        }
        Ok(statuses)
    }

    pub(crate) fn sandbox_owner(&self) -> Option<Arc<SandboxProvider>> {
        self.sandbox_binding().map(|(_, owner)| owner)
    }

    pub(crate) fn sandbox_status(&self) -> Option<SandboxProviderStatus> {
        let (token, owner) = self.sandbox_binding()?;
        self.sample_sandbox_status(&token, &owner)
    }

    pub(crate) fn sample_sandbox_status(
        &self,
        token: &RegistrationToken,
        owner: &Arc<SandboxProvider>,
    ) -> Option<SandboxProviderStatus> {
        // Never enter the provider while holding the catalog lock. A same-ID
        // replacement or withdrawal during sampling must invalidate this read.
        let status = owner.status();
        #[cfg(test)]
        if let Some(hook) = AFTER_SANDBOX_SAMPLE.take() {
            hook();
        }
        self.provider_adapter
            .registry
            .with_entry(token.capability(), |entry| {
                let entry = entry?;
                let binding = entry.resource_binding.as_ref()?;
                let ResourceSource::Sandbox(current) = &binding.source else {
                    return None;
                };
                (!self.adapter.registry.is_closed()
                    && &binding.token == token
                    && Arc::ptr_eq(current, owner)
                    && entry.provider.same_instance(owner.handle())
                    && self.tree.registration_generation(token).is_some()
                    && !entry.owned_resource_expired())
                .then_some(status)
            })
    }

    fn resources_in_scope(&self, scope: &Scope) -> Vec<CapabilityDescriptor> {
        let open = !self.adapter.registry.is_closed();
        let mut capabilities = self.provider_adapter.registry.map_entries(|entry| {
            let visible = if entry.collaboration.is_some() {
                open && entry.visibility == scope.visibility
                    && self.collaboration_visible(entry)
                    && ToolBackendAdapter::descriptor_in_scope(&entry.descriptor, scope)
            } else if entry.resource_binding.is_some() {
                open && self.owned_resource_visible(entry, scope)
            } else {
                ToolBackendAdapter::descriptor_in_scope(&entry.descriptor, scope)
            };
            visible.then(|| entry.descriptor.clone())
        });
        capabilities.extend(self.provider_adapter.describe_skills(scope, &self.tree));
        if self
            .provider_adapter
            .entry(&crate::memory::runtime::resource_id())
            .is_none()
        {
            capabilities.extend(
                self.memory_source()
                    .and_then(|memory| memory.descriptor(&scope.visibility))
                    .into_iter()
                    .filter(|descriptor| {
                        ToolBackendAdapter::descriptor_in_scope(descriptor, scope)
                    }),
            );
        }
        if let Some((descriptor, _)) = self.describe_graph_recompute(scope) {
            capabilities.push(descriptor);
        }
        if let Some(source) = self.mcp_source() {
            capabilities.extend(source.resource_descriptors(
                &PluginAccess::for_run(),
                |descriptor| {
                    Self::mcp_resource_visible(descriptor, &scope.visibility)
                        && ToolBackendAdapter::descriptor_in_scope(descriptor, scope)
                },
            ));
        }
        capabilities
    }

    fn mcp_source(&self) -> Option<&crate::mcp::McpManagerHandle> {
        self.mcp_source
            .get()
            .filter(|_| !self.adapter.registry.is_closed())
    }

    fn mcp_resource_visible(
        descriptor: &CapabilityDescriptor,
        visibility: &VisibilityScope,
    ) -> bool {
        visibility
            .allowed_kinds
            .as_ref()
            .is_none_or(|kinds| kinds.iter().any(|kind| kind == "Resource"))
            && visibility
                .allowed_ids
                .as_ref()
                .is_none_or(|ids| ids.contains(&descriptor.id.name))
            && visibility.workspace.as_ref().is_none_or(|workspace| {
                descriptor
                    .visibility
                    .workspace
                    .as_ref()
                    .is_none_or(|owner| owner == workspace)
            })
    }

    fn resolve_resource(&self, reference: &Reference) -> Result<BackendLease, ResolveError> {
        if reference.id != crate::memory::runtime::resource_id()
            || self.adapter.registry.is_closed()
        {
            return Err(ResolveError::Unknown);
        }
        let memory = self.memory_source()?;
        // Visibility first: a caller without a binding learns nothing about
        // the dependency's state.
        let descriptor = memory.descriptor(&reference.visibility)?;
        let state = self
            .provider_adapter
            .entry(&reference.id)
            .ok_or(ResolveError::Unknown)?
            .provider
            .state();
        if state != ProviderState::Ready {
            return Err(ResolveError::DependencyUnavailable {
                target: reference.id.clone(),
                state,
            });
        }
        // The runtime's own Running check stays as the second fence for a
        // stop that lands between the state read and the capture.
        let handle = memory.capture(reference)?;
        Ok(BackendLease {
            descriptor,
            owner_generation: handle.binding.generation,
            owner: handle.binding.owner,
            source: BackendSourceEvidence::MemoryResource(Arc::downgrade(memory)),
            required_resources: Vec::new(),
        })
    }

    fn resource_handle(&self, lease: &BackendLease) -> Result<MemoryHandle, ResolveError> {
        let runtime = self.memory_source()?;
        match &lease.source {
            BackendSourceEvidence::Provider { .. } => Ok(MemoryHandle {
                runtime: Arc::downgrade(runtime),
                binding: Self::binding(lease),
            }),
            BackendSourceEvidence::MemoryResource(source) => {
                if !Weak::ptr_eq(source, &Arc::downgrade(runtime)) {
                    return Err(ResolveError::Unknown);
                }
                Ok(MemoryHandle {
                    runtime: source.clone(),
                    binding: Self::binding(lease),
                })
            }
            _ => Err(ResolveError::Unknown),
        }
    }

    fn binding(lease: &BackendLease) -> CapturedBinding {
        CapturedBinding {
            capability: lease.descriptor.id.clone(),
            visibility: lease.descriptor.visibility.clone(),
            generation: lease.owner_generation,
            owner: lease.owner.clone(),
            lifetime: lease.descriptor.lifetime,
        }
    }

    /// Commit one Shell pipe operation without calling a handler under the
    /// provider, registry, or ownership guards.
    #[cfg(target_os = "linux")]
    pub(crate) fn commit_shell_pipe_attempt(
        &self,
        lease: &BackendLease,
        attempt: crate::sandbox::shell_input::ShellPipeAttempt,
    ) -> Result<
        crate::sandbox::shell_input::ShellEffectResult,
        crate::sandbox::shell_input::ShellEffectDenied,
    > {
        self.commit_shell_effect(lease, || attempt.consume())
    }

    /// Hold the exact built-in lease through one prepared, nonblocking Shell effect.
    pub(crate) fn commit_shell_effect<T>(
        &self,
        lease: &BackendLease,
        commit: impl FnOnce() -> Result<T, crate::sandbox::shell_lifecycle::ShellEffectDenied>,
    ) -> Result<T, crate::sandbox::shell_lifecycle::ShellEffectDenied> {
        use crate::sandbox::shell_lifecycle::ShellEffectDenied;
        let BackendSourceEvidence::Tool {
            canonical_entry,
            provider_generation,
        } = &lease.source
        else {
            return Err(ShellEffectDenied::Stale);
        };
        let descriptor = &canonical_entry.entry().descriptor;
        if lease.descriptor.id != tool_id("bash")
            || descriptor.source != crate::tools::service::ToolSource::Builtin
            || !lease.required_resources.is_empty()
            || canonical_entry.provider_generation() != *provider_generation
            || project_tool_entry(canonical_entry.entry()) != lease.descriptor
        {
            return Err(ShellEffectDenied::Stale);
        }
        // This private profile does not consume a domain policy attachment.
        // Do not treat the absence of an attachment as permission to bypass it.
        if self.policy.is_configured(&lease.descriptor.id)
            || canonical_entry.entry().domain_policy.is_some()
        {
            return Err(ShellEffectDenied::UnverifiedPolicy);
        }
        self.adapter.registry.commit_shell_effect(
            canonical_entry,
            &self.tree,
            &Self::binding(lease),
            commit,
        )
    }

    /// Commit one admission with both captured bindings under the same tree gate.
    pub(crate) fn admit_memory(
        &self,
        lease: &BackendLease,
    ) -> Result<Option<MemoryOperation>, ResolveError> {
        if lease.required_resources.is_empty() {
            self.validate_completion(lease)?;
            return Ok(None);
        }
        let [resource] = lease.required_resources.as_slice() else {
            return Err(ResolveError::Unknown);
        };
        let BackendSourceEvidence::Tool {
            canonical_entry, ..
        } = &lease.source
        else {
            return Err(ResolveError::Unknown);
        };
        let handle = self.resource_handle(resource)?;
        handle.with_admission(|admission| {
            self.adapter
                .registry
                .with_current_capture(canonical_entry, || {
                    self.tree
                        .with_current_bindings(
                            &[Self::binding(lease), handle.binding.clone()],
                            || admission.commit(),
                        )
                        .map(Some)
                        .map_err(|_| ResolveError::StaleOwner)
                })?
        })
    }
    pub(crate) fn validate_completion(&self, lease: &BackendLease) -> Result<(), ResolveError> {
        let BackendSourceEvidence::Tool {
            canonical_entry,
            provider_generation,
        } = &lease.source
        else {
            return Err(ResolveError::Unknown);
        };
        if !ToolBackendAdapter::source_allowed(
            &canonical_entry.entry().descriptor.source,
            &crate::extension::visibility::VisibilityCtx::for_authorized_run(),
        ) {
            return Err(ResolveError::NotVisible);
        }
        if canonical_entry.provider_generation() != *provider_generation {
            return Err(ResolveError::StaleProvider);
        }
        let descriptor = project_tool_entry(canonical_entry.entry());
        if descriptor.id != lease.descriptor.id
            || descriptor.revision != lease.descriptor.revision
            || descriptor.schema.fingerprint != lease.descriptor.schema.fingerprint
        {
            return Err(ResolveError::Unknown);
        }
        // The same publication gate used at admission excludes registry close
        // and replacement through the Tool-only completion check. Resource
        // rotation is deliberately absent: this work was already admitted.
        self.adapter
            .registry
            .with_current_capture(canonical_entry, || {
                self.tree
                    .with_current_bindings(std::slice::from_ref(&Self::binding(lease)), || ())
                    .map_err(|error| match error {
                        BindingValidationError::Revoked => ResolveError::Revoked,
                        BindingValidationError::MissingBinding
                        | BindingValidationError::Disposed => ResolveError::Unknown,
                        BindingValidationError::GenerationMismatch
                        | BindingValidationError::BindingMismatch => ResolveError::StaleOwner,
                    })
            })?
    }
}

impl ZahirFacade {
    pub(crate) fn resolve_special(
        &self,
        reference: &Reference,
    ) -> Result<BackendLease, ResolveError> {
        let capture = self
            .specials
            .capture(&reference.id)
            .ok_or(ResolveError::Unknown)?;
        self.resolve_captured_special(reference, capture)
    }

    /// Observe only a real contextual attempt against this same immutable record.
    pub(crate) fn resolve_special_for_call(
        &self,
        reference: &Reference,
        call: &CapabilityCallContext,
    ) -> Result<BackendLease, ResolveError> {
        let capture = self
            .specials
            .capture(&reference.id)
            .ok_or(ResolveError::Unknown)?;
        let private = reference.visibility.principal.is_some()
            || matches!(
                capture.descriptor().kind,
                CapabilityKind::Terminal | CapabilityKind::Ui
            );
        let incarnation = capture
            .source_observation()
            .map(|observation| observation.incarnation().to_owned());
        let result = self.resolve_captured_special(reference, capture);
        if let Err(error) = &result {
            self.observe_resolve_failure(&reference.id, private, incarnation, call, error);
        }
        result
    }

    fn resolve_captured_special(
        &self,
        reference: &Reference,
        capture: crate::capability::special::CapturedSpecialEntry,
    ) -> Result<BackendLease, ResolveError> {
        if reference.id.namespace == SKILL_NAMESPACE {
            return Err(ResolveError::Unknown);
        }
        if !capture.validate_provider() {
            return Err(ResolveError::StaleProvider);
        }
        let owner_generation = self
            .tree
            .generation(&reference.id, &reference.visibility)
            .ok_or_else(|| {
                if self.tree.is_revoked(&reference.id) {
                    ResolveError::Revoked
                } else {
                    ResolveError::NotVisible
                }
            })?;
        let owner = self
            .tree
            .owner_of(&reference.id, &reference.visibility)
            .ok_or(ResolveError::NotVisible)?;
        let mut descriptor = capture.descriptor().clone();
        descriptor.visibility = reference.visibility.clone();
        Ok(BackendLease {
            descriptor,
            owner_generation,
            owner,
            source: BackendSourceEvidence::Special {
                provider_generation: capture.provider_generation(),
                capture,
            },
            required_resources: Vec::new(),
        })
    }

    pub(crate) fn admit_subscription_notification(
        &self,
        lease: &BackendLease,
    ) -> Result<(), ResolveError> {
        self.specials
            .admit_subscription_notification(lease, &self.tree)
    }

    fn validate_special_lease(&self, lease: &BackendLease) -> Result<(), ResolveError> {
        let BackendSourceEvidence::Special {
            capture,
            provider_generation,
        } = &lease.source
        else {
            return Err(ResolveError::Unknown);
        };
        let current = self
            .specials
            .capture(&lease.descriptor.id)
            .ok_or(ResolveError::StaleProvider)?;
        let mut expected_descriptor = capture.descriptor().clone();
        expected_descriptor.visibility = lease.descriptor.visibility.clone();
        if current != *capture
            || *provider_generation != capture.provider_generation()
            || !capture.validate_provider()
            || lease.descriptor != expected_descriptor
        {
            return Err(ResolveError::StaleProvider);
        }
        self.tree
            .with_current_bindings(std::slice::from_ref(&Self::binding(lease)), || ())
            .map_err(|_| ResolveError::StaleOwner)
    }
}

impl Zahir for ZahirFacade {
    fn subscribe_events(
        &self,
        scope: crate::capability::event_audience::TrustedEventScope,
        filter: crate::capability::events::EventFilter,
    ) -> Result<
        crate::capability::events::ScopedEventSubscription,
        crate::capability::events::EventError,
    > {
        let source = filter
            .resource
            .as_ref()
            .filter(|id| {
                id.namespace == "aleph/agents"
                    && matches!(
                        id.name.as_str(),
                        "tasks" | "teams" | "group_chat" | "workflow" | "swarm" | "subagents"
                    )
            })
            .map(|id| self.collaboration_subscription(id.clone()))
            .transpose()?;
        let mut subscription = self.events.subscribe_scoped(scope, filter);
        subscription.source = source;
        Ok(subscription)
    }

    fn descriptor_revision(&self, reference: &Reference) -> Option<CapabilityRevision> {
        if reference.id.namespace == SKILL_NAMESPACE {
            return None;
        }
        // A special record owns the identity whenever its ID is present. An
        // ordinary Tool with the same name must never provide a cache revision
        // for that identity, even when the special source is not visible.
        if let Some(capture) = self.specials.capture(&reference.id) {
            self.tree.generation(&reference.id, &reference.visibility)?;
            return Some(capture.descriptor().revision);
        }
        // Only the Tool source currently guarantees non-reused per-descriptor
        // revisions. Provider/Memory metadata remains conservatively uncached.
        if reference.id.namespace != TOOL_NAMESPACE || self.adapter.registry.is_closed() {
            return None;
        }
        let entry = self.adapter.registry.capture_entry(&reference.id.name)?;
        if !ToolBackendAdapter::source_allowed(
            &entry.entry().descriptor.source,
            &crate::extension::visibility::VisibilityCtx::for_authorized_run(),
        ) {
            return None;
        }
        self.reconcile_entry_binding(&reference.id.name);
        self.tree.generation(&reference.id, &reference.visibility)?;
        Some(CapabilityRevision(entry.entry().descriptor.revision))
    }

    fn lookup_descriptor(&self, reference: &Reference) -> Option<CapabilityDescriptor> {
        self.lookup_descriptor_for_cache(reference)
            .map(|(descriptor, _)| descriptor)
    }

    fn lookup_descriptor_for_cache(
        &self,
        reference: &Reference,
    ) -> Option<(CapabilityDescriptor, bool)> {
        if self.adapter.registry.is_closed() {
            return None;
        }
        // Scoped Skills require a live source binding even for passive lookup.
        if reference.id.namespace == SKILL_NAMESPACE {
            return self
                .provider_adapter
                .lookup_skill_descriptor(&reference.id, &reference.visibility, &self.tree)
                .map(|descriptor| (descriptor, false));
        }
        // A special record owns the identity whenever its ID is present. An
        // ordinary Tool or provider metadata entry with the same ID cannot
        // shadow its descriptor or mint a cacheable admission.
        if let Some(capture) = self.specials.capture(&reference.id) {
            self.tree.generation(&reference.id, &reference.visibility)?;
            let mut descriptor = capture.descriptor().clone();
            descriptor.visibility = reference.visibility.clone();
            return Some((descriptor, true));
        }
        // Match describe's ordinary Tool metadata order only after the special
        // identity check above.
        let tool_entry = if reference.id.namespace == TOOL_NAMESPACE {
            self.adapter
                .registry
                .capture_entry(&reference.id.name)
                .filter(|entry| {
                    if !ToolBackendAdapter::source_allowed(
                        &entry.entry().descriptor.source,
                        &crate::extension::visibility::VisibilityCtx::for_authorized_run(),
                    ) {
                        return false;
                    }
                    self.reconcile_entry_binding(&reference.id.name);
                    self.tree
                        .generation(&reference.id, &reference.visibility)
                        .is_some()
                })
        } else {
            None
        };
        // Only this selected canonical capture owns the strong revision domain.
        // A generic fallback cannot inherit an earlier Tool probe's evidence.
        let cacheable = tool_entry.is_some();
        let mut descriptor = if let Some(entry) = tool_entry {
            project_tool_entry(entry.entry())
        } else if let Some(entry) = self.provider_adapter.entry(&reference.id) {
            if entry.collaboration.is_some()
                && (self.adapter.registry.is_closed()
                    || entry.visibility != reference.visibility
                    || !self.collaboration_visible(&entry))
            {
                return None;
            }
            if let Some(binding) = entry.resource_binding.as_ref() {
                if entry.visibility != reference.visibility || self.adapter.registry.is_closed() {
                    return None;
                }
                self.tree.registration_generation(&binding.token)?;
                if entry.owned_resource_expired() {
                    return None;
                }
            }
            // Preserve describe's metadata-only provider view. This does not
            // mint a lease or bypass resolve_provider's live binding checks.
            entry.descriptor
        } else if reference.id == crate::memory::runtime::resource_id() {
            self.memory_source()
                .ok()?
                .descriptor(&reference.visibility)
                .ok()?
        } else {
            return None;
        };
        descriptor.visibility = reference.visibility.clone();
        Some((descriptor, cacheable))
    }

    fn describe(&self, scope: Scope) -> CapabilitySnapshot {
        let source_snapshot = self.adapter.registry.snapshot_state();
        if source_snapshot.is_closed() {
            return CapabilitySnapshot {
                capabilities: Vec::new(),
                committed_cursor: Cursor(source_snapshot.revision()),
            };
        }
        self.reconcile_snapshot(&source_snapshot);
        let special_descriptors: Vec<_> = self
            .specials
            .describe(&scope)
            .into_iter()
            .filter_map(|capture| self.project_special_descriptor(&scope, &capture))
            .collect();
        let special_ids: std::collections::HashSet<_> = special_descriptors
            .iter()
            .map(|descriptor| descriptor.id.clone())
            .collect();
        let visibility = crate::extension::visibility::VisibilityCtx::for_authorized_run();
        let mut capabilities: Vec<_> = source_snapshot
            .entries()
            .values()
            .filter(|entry| {
                ToolBackendAdapter::source_allowed(&entry.descriptor.source, &visibility)
            })
            .filter(|entry| ToolBackendAdapter::tool_in_scope(&entry.descriptor, &scope))
            .filter_map(|entry| {
                let id = tool_id(&entry.descriptor.name);
                if special_ids.contains(&id) {
                    return None;
                }
                self.tree.generation(&id, &scope.visibility)?;
                let mut descriptor = project_tool_entry(entry);
                descriptor.visibility = scope.visibility.clone();
                Some(descriptor)
            })
            .collect();
        capabilities.extend(special_descriptors);
        capabilities.extend(self.resources_in_scope(&scope));
        CapabilitySnapshot {
            capabilities,
            committed_cursor: Cursor(source_snapshot.revision()),
        }
    }

    fn resolve(&self, reference: Reference) -> Result<BackendLease, ResolveError> {
        if matches!(
            reference.id.namespace.as_str(),
            "mcp.resource" | "mcp.resource-template" | "mcp.prompt"
        ) {
            return self
                .mcp_source()
                .and_then(|source| {
                    source.resource_lease(
                        &PluginAccess::for_run(),
                        &reference.id,
                        None,
                        |descriptor| Self::mcp_resource_visible(descriptor, &reference.visibility),
                    )
                })
                .ok_or(ResolveError::Unknown);
        }
        if reference.id.namespace == SKILL_NAMESPACE {
            return self.resolve_provider(&reference);
        }
        if self.specials.capture(&reference.id).is_some() {
            return self.resolve_special(&reference);
        }
        if reference.id == crate::memory::runtime::resource_id() {
            if self
                .provider_adapter
                .entry(&crate::memory::runtime::resource_id())
                .is_some()
            {
                return self.resolve_provider(&reference);
            }
            return self.resolve_resource(&reference);
        }
        if reference.id.namespace != crate::capability::backend::TOOL_NAMESPACE {
            return self.resolve_provider(&reference);
        }
        if self.adapter.registry.is_closed() {
            return Err(ResolveError::Unknown);
        }
        let canonical_entry = self
            .adapter
            .registry
            .capture_entry(&reference.id.name)
            .ok_or(ResolveError::Unknown)?;
        self.resolve_with_capture(reference, canonical_entry)
    }

    fn validate_lease(&self, lease: &BackendLease) -> Result<(), ResolveError> {
        if let BackendSourceEvidence::McpResource(key) = &lease.source {
            let current = self.mcp_source().and_then(|source| {
                source.resource_lease(
                    &PluginAccess::for_run(),
                    &lease.descriptor.id,
                    Some(key),
                    |descriptor| {
                        Self::mcp_resource_visible(descriptor, &lease.descriptor.visibility)
                    },
                )
            });
            return (current.as_ref() == Some(lease))
                .then_some(())
                .ok_or(ResolveError::StaleOwner);
        }
        if lease.descriptor.id.namespace == SKILL_NAMESPACE
            || matches!(&lease.source, BackendSourceEvidence::Provider { .. })
        {
            self.validate_provider_lease(lease)?;
            for resource in &lease.required_resources {
                self.validate_lease(resource)?;
            }
            return Ok(());
        }
        if matches!(&lease.source, BackendSourceEvidence::Special { .. }) {
            self.validate_special_lease(lease)?;
            for resource in &lease.required_resources {
                self.validate_lease(resource)?;
            }
            return Ok(());
        }
        if matches!(&lease.source, BackendSourceEvidence::MemoryResource(_)) {
            let handle = self.resource_handle(lease)?;
            return handle.with_admission(|_| {
                self.tree
                    .with_current_bindings(std::slice::from_ref(&handle.binding), || ())
                    .map_err(|_| ResolveError::StaleOwner)
            });
        }
        self.validate_completion(lease)?;
        for resource in &lease.required_resources {
            self.validate_lease(resource)?;
        }
        Ok(())
    }

    fn subscribe(&self, scope: Scope, _cursor: Cursor) -> CapabilityChangeStream {
        // ① subscribe BEFORE snapshot: the receiver exists before the snapshot
        // is read, so the synchronous drain never misses an event that lands in
        // the window between snapshot load and drain.
        let receiver = self.adapter.registry.subscribe_publications();
        let mut skill_changes = self.subscribe_skill_changes();
        let snapshot = self.describe(scope.clone());
        // The caller `cursor` is IGNORED: this synchronous snapshot-anchored
        // API has no replay, so there is nothing to resume from. `from_snapshot`
        // anchors `committed_cursor` at the snapshot revision and `append`
        // rejects cursors <= committed_cursor, so events already reflected in
        // the snapshot are dropped, and a caller cursor ahead of the snapshot
        // fails closed to the snapshot cursor — events after the snapshot are
        // never silently dropped.
        let mut stream = self.drain_registry(&scope, snapshot, receiver);
        if SkillPublication::scope_includes_skills(&scope) {
            loop {
                match skill_changes.try_recv() {
                    Ok(change) if !change.affects(&scope) => continue,
                    Ok(_) | Err(TryRecvError::Lagged(_)) => {
                        // Rebase the view without treating a Skill revision as a Tool cursor.
                        stream.invalidate_and_resync(self.describe(scope), Vec::new());
                        break;
                    }
                    Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                }
            }
        }
        stream
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::descriptor::{
        CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
        CapabilityRevision, ProjectionMetadata, SchemaRef,
    };
    use crate::capability::ownership::{
        ClaimState, LifetimeScope, OwnerGeneration, OwnerRef, TaskId, VisibilityScope,
    };
    use crate::capability::provider::{
        ProviderHandle, ProviderId, ProviderLifecycle, ProviderState, ProviderTransport,
    };
    use crate::capability::provider_registry::{ProviderRegistration, ProviderRegistry};
    use crate::capability::tool_adapters::register_canonical_adapters;
    use crate::session::events::ToolOutput;
    use crate::sync_primitives::Mutex;
    use crate::tools::descriptor::ToolCapabilityDescriptor;
    use crate::tools::handlers::ToolHandler;
    use crate::tools::service::{ToolDefinition, ToolDefinitionMetadata, ToolError, ToolSource};
    use async_trait::async_trait;
    use serde_json::{json, Value};

    fn fake_def(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.to_string(),
            description: format!("desc {name}"),
            input_schema: json!({"type": "object", "properties": {}}),
            source: ToolSource::Builtin,
            metadata: ToolDefinitionMetadata::default(),
        }
    }

    struct FakeHandler {
        definition: ToolDefinition,
    }

    #[async_trait]
    impl ToolHandler for FakeHandler {
        async fn invoke(&self, _input: Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput {
                value: json!({"tool": self.definition.name}),
                metadata: Default::default(),
            })
        }
        fn definition(&self) -> ToolDefinition {
            self.definition.clone()
        }
    }

    fn fake_handler(name: &str) -> FakeHandler {
        FakeHandler {
            definition: fake_def(name),
        }
    }

    /// Build a facade plus its registry and tree, so tests can mutate the
    /// registry (`register` / `unregister` / `replace`) and the tree
    /// (`register` / `bump` / `revoke`) after construction.
    fn host_parts(tools: &[&str]) -> (Arc<ZahirFacade>, ToolHandlerRegistry, Arc<OwnershipTree>) {
        let registry = ToolHandlerRegistry::new();
        for name in tools {
            registry
                .register(
                    ToolCapabilityDescriptor::from_definition(&fake_def(name), 0),
                    Arc::new(fake_handler(name)),
                )
                .expect("register test tool");
        }
        let tree = Arc::new(OwnershipTree::new());
        let facade = ZahirFacade::new(registry.clone(), tree.clone());
        (facade, registry, tree)
    }

    fn cold_host() -> (Arc<ZahirFacade>, ProviderHandle) {
        let provider = ProviderHandle::new(ProviderLifecycle::new(
            ProviderId::new("test/cold-tools").unwrap(),
            ProviderTransport::InProcess,
        ));
        provider.transition(ProviderState::Cold).unwrap();
        let registry = ToolHandlerRegistry::new_with_provider(provider.clone());
        registry
            .register(
                ToolCapabilityDescriptor::from_definition(&fake_def("cold"), 0),
                Arc::new(fake_handler("cold")),
            )
            .unwrap();
        let tree = Arc::new(OwnershipTree::new());
        (ZahirFacade::new(registry, tree), provider)
    }

    fn ref_for(id: &CapabilityId) -> Reference {
        Reference {
            id: id.clone(),
            visibility: VisibilityScope::default(),
        }
    }

    fn scope_all() -> Scope {
        Scope {
            kind: None,
            namespace: None,
            facet: None,
            visibility: VisibilityScope::default(),
        }
    }

    #[test]
    fn describe_uses_backend_snapshot_contract() {
        let (host, registry, _tree) = host_parts(&["snapshot"]);
        let scope = scope_all();
        let (capabilities, revision) = host.adapter.snapshot_capabilities(&scope);
        let source_snapshot = CapabilitySnapshot {
            capabilities,
            committed_cursor: Cursor(revision),
        };
        let facade_snapshot = host.describe(scope);

        assert_eq!(facade_snapshot, source_snapshot);
        assert_eq!(facade_snapshot.committed_cursor.0, registry.revision());
    }

    #[test]
    fn registered_provider_is_visible_and_resolvable_through_generic_backend() {
        let provider = ProviderHandle::new(ProviderLifecycle::ready(
            ProviderId::new("test/resource").unwrap(),
            ProviderTransport::InProcess,
        ));
        let provider_id = CapabilityId {
            namespace: "aleph/resources".into(),
            name: "test.resource".into(),
        };
        let descriptor = CapabilityDescriptor {
            id: provider_id.clone(),
            kind: CapabilityKind::Resource,
            schema: SchemaRef {
                version: 1,
                fingerprint: [7; 32],
            },
            revision: CapabilityRevision(1),
            lifetime: LifetimeScope::Runtime,
            visibility: VisibilityScope::default(),
            owner: OwnerRef::Runtime,
            services: Vec::new(),
            metadata: ProjectionMetadata::default(),
            facets: CapabilityFacets::new().with(CapabilityFacet::ProviderLifecycle),
        };
        let providers = ProviderRegistry::new();
        providers
            .register(ProviderRegistration::new(descriptor, provider))
            .expect("register provider");
        let tree = Arc::new(OwnershipTree::new());
        tree.register(
            provider_id.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            VisibilityScope::default(),
        )
        .expect("register provider in tree");
        let host = ZahirFacade::new_with_providers(ToolHandlerRegistry::new(), tree, providers);

        let snapshot = host.describe(Scope {
            kind: Some(CapabilityKind::Resource),
            ..Default::default()
        });
        assert!(snapshot
            .capabilities
            .iter()
            .any(|entry| entry.id == provider_id));

        let lease = host
            .resolve(ref_for(&provider_id))
            .expect("resolve provider");
        assert!(matches!(
            lease.source,
            BackendSourceEvidence::Provider { .. }
        ));
        assert_eq!(
            host.resolve(ref_for(&CapabilityId {
                namespace: "aleph/resources".into(),
                name: "missing".into(),
            })),
            Err(ResolveError::Unknown)
        );

        let tool_id = tool_id("missing-tool");
        assert_eq!(host.resolve(ref_for(&tool_id)), Err(ResolveError::Unknown));
    }

    #[test]
    fn describe_does_not_start_a_cold_provider() {
        let (host, provider) = cold_host();

        let snapshot = host.describe(scope_all());

        assert!(snapshot.capabilities.is_empty());
        assert_eq!(provider.snapshot(), (ProviderState::Cold, 0));
    }

    #[test]
    fn resolve_fails_closed_without_starting_a_cold_provider() {
        let (host, provider) = cold_host();
        let id = tool_id("cold");

        assert_eq!(host.resolve(ref_for(&id)), Err(ResolveError::Unknown));
        assert_eq!(provider.snapshot(), (ProviderState::Cold, 0));
    }

    #[test]
    fn provider_restart_invalidates_old_tool_leases_and_hides_projection() {
        let provider = ProviderHandle::new(ProviderLifecycle::ready(
            ProviderId::new("test/tools").unwrap(),
            ProviderTransport::Bridge,
        ));
        let registry = ToolHandlerRegistry::new_with_provider(provider.clone());
        registry
            .register(
                ToolCapabilityDescriptor::from_definition(&fake_def("a"), 0),
                Arc::new(fake_handler("a")),
            )
            .unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let facade = ZahirFacade::new(registry, tree);
        let id = tool_id("a");
        let lease = facade
            .resolve(ref_for(&id))
            .expect("initial provider is ready");
        assert_eq!(lease.tool_provider_generation().unwrap(), 1);

        provider.transition(ProviderState::Stopping).unwrap();
        assert!(facade.describe(scope_all()).capabilities.is_empty());
        assert_eq!(
            facade.validate_lease(&lease),
            Err(ResolveError::StaleProvider)
        );

        provider.transition(ProviderState::Stopped).unwrap();
        assert_eq!(
            facade.validate_lease(&lease),
            Err(ResolveError::StaleProvider)
        );
        provider.transition(ProviderState::Disabled).unwrap();
        assert!(facade.describe(scope_all()).capabilities.is_empty());
        assert_eq!(
            facade.validate_lease(&lease),
            Err(ResolveError::StaleProvider)
        );
        provider.transition(ProviderState::Starting).unwrap();
        assert_eq!(
            facade.validate_lease(&lease),
            Err(ResolveError::StaleProvider)
        );
        provider.transition(ProviderState::Ready).unwrap();
        assert_eq!(
            facade.validate_lease(&lease),
            Err(ResolveError::StaleProvider)
        );
        let fresh = facade.resolve(ref_for(&id)).unwrap();
        assert_eq!(fresh.tool_provider_generation().unwrap(), 2);
        assert_eq!(facade.validate_lease(&fresh), Ok(()));
        provider.transition(ProviderState::Failed).unwrap();
        assert!(facade.describe(scope_all()).capabilities.is_empty());
        assert_eq!(
            facade.validate_lease(&fresh),
            Err(ResolveError::StaleProvider)
        );
    }

    #[test]
    fn provider_restart_rejects_old_generation_without_owner_mutation() {
        let (host, registry, tree) = host_parts(&["a"]);
        let provider = host.provider();
        let id = tool_id("a");
        let lease = host.resolve(ref_for(&id)).expect("resolve succeeds");
        let owner_generation = tree.generation(&id, &VisibilityScope::default());
        let source_revision = registry.revision();

        provider.transition(ProviderState::Stopping).unwrap();
        provider.transition(ProviderState::Stopped).unwrap();
        provider.transition(ProviderState::Starting).unwrap();
        provider.transition(ProviderState::Ready).unwrap();

        assert_eq!(
            provider.generation(),
            lease.tool_provider_generation().unwrap() + 1
        );
        assert_eq!(
            tree.generation(&id, &VisibilityScope::default()),
            owner_generation
        );
        assert_eq!(registry.revision(), source_revision);
        assert_eq!(
            host.validate_lease(&lease),
            Err(ResolveError::StaleProvider)
        );
    }

    #[test]
    fn stale_lease_after_owner_bump_fails_and_fresh_resolve_succeeds() {
        let (host, _registry, tree) = host_parts(&["a"]);
        let id = tool_id("a");
        let lease = host.resolve(ref_for(&id)).expect("resolve succeeds");

        tree.bump(LifetimeScope::Runtime)
            .expect("runtime bump succeeds");

        assert_eq!(host.validate_lease(&lease), Err(ResolveError::StaleOwner));
        let fresh = host
            .resolve(ref_for(&id))
            .expect("fresh resolve succeeds after owner bump");
        assert_eq!(fresh.owner_generation, OwnerGeneration(1));
    }

    #[test]
    fn late_completion_from_replaced_generation_is_rejected() {
        let (host, _registry, _tree) = host_parts(&["a"]);
        let provider = host.provider();
        let id = tool_id("a");
        let lease = host.resolve(ref_for(&id)).expect("resolve succeeds");
        let receipt = Mutex::new(None);

        provider.transition(ProviderState::Stopping).unwrap();
        provider.transition(ProviderState::Stopped).unwrap();
        provider.transition(ProviderState::Starting).unwrap();
        provider.transition(ProviderState::Ready).unwrap();

        if provider
            .acquire_call(lease.tool_provider_generation().unwrap())
            .is_ok()
        {
            *receipt.lock().unwrap() = Some(lease.tool_provider_generation().unwrap());
        }
        assert_eq!(*receipt.lock().unwrap(), None);

        let fresh = host.resolve(ref_for(&id)).expect("fresh resolve succeeds");
        if provider
            .acquire_call(fresh.tool_provider_generation().unwrap())
            .is_ok()
        {
            *receipt.lock().unwrap() = Some(fresh.tool_provider_generation().unwrap());
        }
        assert_eq!(
            *receipt.lock().unwrap(),
            Some(fresh.tool_provider_generation().unwrap())
        );
    }

    #[test]
    fn resolve_mints_a_fresh_lease_with_current_generation() {
        let (host, _reg, _tree) = host_parts(&["a"]);
        let id = tool_id("a");
        let lease = host.resolve(ref_for(&id)).expect("resolve succeeds");
        // A freshly minted lease carries the generation read at resolve time;
        // it can never be `StaleOwner` at construction.
        assert_eq!(lease.owner_generation, OwnerGeneration(0));
        assert_eq!(host.validate_lease(&lease), Ok(()));
    }

    #[test]
    fn resolve_with_capture_uses_supplied_canonical_entry() {
        let (host, registry, _tree) = host_parts(&["a"]);
        let id = tool_id("a");
        let captured = registry
            .capture_entry("a")
            .expect("capture initial canonical entry");

        let mut replacement = fake_def("a");
        replacement.input_schema = json!({
            "type": "object",
            "properties": {"changed": {"type": "boolean"}}
        });
        registry
            .replace(
                ToolCapabilityDescriptor::from_definition(&replacement, 0),
                Arc::new(FakeHandler {
                    definition: replacement,
                }),
            )
            .expect("replace test tool");
        let current = registry
            .capture_entry("a")
            .expect("capture replacement canonical entry");
        assert_ne!(captured, current);

        let lease = host
            .resolve_with_capture(ref_for(&id), captured.clone())
            .expect("resolve supplied canonical entry");

        assert!(
            matches!(&lease.source, BackendSourceEvidence::Tool { canonical_entry, .. } if canonical_entry == &captured)
        );
        assert_eq!(
            lease.descriptor.revision.0,
            captured.entry().descriptor.revision
        );
        assert_ne!(
            lease.descriptor.revision.0,
            current.entry().descriptor.revision
        );
        assert_eq!(
            lease.descriptor.schema.fingerprint,
            crate::capability::backend::to_descriptor(&captured.entry().descriptor)
                .schema
                .fingerprint,
        );
    }

    #[test]
    fn resolve_fails_closed_for_unknown_not_visible_revoked() {
        // Lookup miss → Unknown.
        let (host, _reg, _tree) = host_parts(&["a"]);
        let missing = tool_id("missing");
        assert_eq!(host.resolve(ref_for(&missing)), Err(ResolveError::Unknown));

        // No binding under a custom visibility → NotVisible.
        let ws = VisibilityScope {
            workspace: Some("w".to_string()),
            ..VisibilityScope::default()
        };
        let id = tool_id("a");
        assert_eq!(
            host.resolve(Reference {
                id: id.clone(),
                visibility: ws,
            }),
            Err(ResolveError::NotVisible)
        );

        // Revoked binding → Revoked.
        let (host, _reg, tree) = host_parts(&["a"]);
        assert!(host.resolve(ref_for(&id)).is_ok());
        tree.revoke(&id);
        assert_eq!(host.resolve(ref_for(&id)), Err(ResolveError::Revoked));
    }

    #[test]
    fn validate_lease_detects_stale_owner_after_bump() {
        let (host, _reg, tree) = host_parts(&["a"]);
        let id = tool_id("a");
        let lease = host.resolve(ref_for(&id)).expect("resolve succeeds");
        tree.bump(LifetimeScope::Runtime)
            .expect("runtime bump succeeds");
        assert_eq!(host.validate_lease(&lease), Err(ResolveError::StaleOwner));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shell_effect_rejects_same_descriptor_replacement() {
        use crate::sandbox::shell_input::{
            nonblocking_test_pipe, JsonlFrame, ShellEffectDenied, ShellEffectResult,
            ShellInputAction, ShellPipeAttempt,
        };
        use crate::sandbox::shell_lifecycle::ShellLifecycle;
        use std::io::{ErrorKind, Read};
        use std::time::{Duration, Instant};

        let (host, registry, tree) = host_parts(&["bash", "other"]);
        let id = tool_id("bash");
        let original = host.resolve(ref_for(&id)).unwrap();
        let unrelated = host.resolve(ref_for(&tool_id("other"))).unwrap();
        let (mut reader, writer) = nonblocking_test_pipe();
        let job = Arc::new(ShellLifecycle::default());
        job.spawn(|| Ok(())).unwrap();
        job.ready_with_input(writer).unwrap();
        let attempt = || {
            ShellPipeAttempt::new_for_test(
                job.clone(),
                0,
                Instant::now() + Duration::from_secs(10),
                ShellInputAction::Write(JsonlFrame::from_record(&Value::Null).unwrap()),
            )
        };
        let mut bytes = [0; 5];
        assert_eq!(
            host.commit_shell_pipe_attempt(&unrelated, attempt()),
            Err(ShellEffectDenied::Stale)
        );
        assert_eq!(
            reader.read(&mut bytes).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        registry
            .replace(
                ToolCapabilityDescriptor::from_definition(&fake_def("bash"), 0),
                Arc::new(fake_handler("bash")),
            )
            .unwrap();
        assert_eq!(
            host.commit_shell_pipe_attempt(&original, attempt()),
            Err(ShellEffectDenied::Stale)
        );
        assert_eq!(
            reader.read(&mut bytes).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        let current = host.resolve(ref_for(&id)).unwrap();
        tree.bump(LifetimeScope::Runtime).unwrap();
        assert_eq!(
            host.commit_shell_pipe_attempt(&current, attempt()),
            Err(ShellEffectDenied::Stale)
        );
        assert_eq!(
            reader.read(&mut bytes).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        let current = host.resolve(ref_for(&id)).unwrap();
        assert_eq!(
            host.commit_shell_pipe_attempt(&current, attempt()),
            Ok(ShellEffectResult::Written(5))
        );
        reader.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"null\n");
    }

    #[test]
    fn validate_lease_detects_descriptor_freshness_after_replace() {
        let (host, reg, _tree) = host_parts(&["a"]);
        let id = tool_id("a");
        let lease = host.resolve(ref_for(&id)).expect("resolve succeeds");

        // Replace with a changed schema (different fingerprint) and matching
        // handler definition.
        let mut def = fake_def("a");
        def.input_schema = json!({"type": "object", "properties": {"x": {"type": "string"}}});
        let handler = FakeHandler {
            definition: def.clone(),
        };
        reg.replace(
            ToolCapabilityDescriptor::from_definition(&def, 0),
            Arc::new(handler),
        )
        .expect("replace succeeds");

        // Same owner generation, but the descriptor moved on → Unknown (not
        // StaleOwner).
        assert_eq!(host.validate_lease(&lease), Err(ResolveError::Unknown));
    }

    #[test]
    fn describe_and_resolve_share_one_registry_source() {
        let (host, _reg, _tree) = host_parts(&["a", "b"]);
        let snapshot = host.describe(scope_all());
        assert_eq!(snapshot.committed_cursor, Cursor(2));
        assert_eq!(snapshot.capabilities.len(), 2);
        assert!(snapshot
            .capabilities
            .iter()
            .all(|d| d.kind == crate::capability::descriptor::CapabilityKind::Tool));
    }

    #[test]
    fn subscribe_returns_pure_stream_starting_at_snapshot() {
        let (host, _reg, _tree) = host_parts(&["a"]);
        let stream = host.subscribe(scope_all(), Cursor(0));
        assert_eq!(stream.committed_cursor, Cursor(1));
        assert!(stream.changes.is_empty());
    }

    #[test]
    fn tool_stream_cursor_ignores_special_revision() {
        let registry = ToolHandlerRegistry::new();
        registry
            .register(
                ToolCapabilityDescriptor::from_definition(&fake_def("a"), 0),
                Arc::new(fake_handler("a")),
            )
            .expect("register initial tool");
        let receiver = registry.subscribe_publications();
        let tool_revision = registry.revision();
        let specials = CapabilityHandlerRegistry::new();
        let ids = register_canonical_adapters(&specials).expect("canonical special adapters");
        assert!(specials.unregister(&ids[0]).expect("withdraw special"));
        assert!(specials.revision() > tool_revision + 1);
        let tree = Arc::new(OwnershipTree::new());
        tree.register(
            ids[1].clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            VisibilityScope::default(),
        )
        .expect("special owner binding");
        let host = ZahirFacade::new_with_specials(registry.clone(), tree, specials);
        let scope = scope_all();
        let snapshot = host.describe(scope.clone());
        assert!(snapshot.capabilities.iter().any(|d| d.id == tool_id("a")));
        assert!(snapshot.capabilities.iter().any(|d| d.id == ids[1]));
        let baseline = snapshot.committed_cursor;

        registry
            .register(
                ToolCapabilityDescriptor::from_definition(&fake_def("b"), 0),
                Arc::new(fake_handler("b")),
            )
            .expect("publish next tool");
        let stream = host.drain_registry(&scope, snapshot, receiver);

        assert_eq!(baseline, Cursor(tool_revision));
        assert_eq!(stream.committed_cursor, Cursor(tool_revision + 1));
        assert_eq!(
            stream.changes,
            vec![CapabilityChange::Registered {
                id: tool_id("b"),
                revision: CapabilityRevision(tool_revision + 1),
            }]
        );
    }

    #[test]
    fn primary_two_member_publication_projects_as_one_facade_cohort() {
        let registry = ToolHandlerRegistry::new();
        let receiver = registry.subscribe_publications();
        let tree = Arc::new(OwnershipTree::new());
        let host = ZahirFacade::new(registry.clone(), Arc::clone(&tree));
        let initial = host.describe(scope_all());
        let (_first, _second) = registry
            .register_pair_for_test(
                (
                    ToolCapabilityDescriptor::from_definition(&fake_def("first"), 0),
                    Arc::new(fake_handler("first")),
                ),
                (
                    ToolCapabilityDescriptor::from_definition(&fake_def("second"), 0),
                    Arc::new(fake_handler("second")),
                ),
            )
            .expect("real shared pair transaction");
        host.reconcile_registry_bindings();

        let stream = host.drain_registry(&scope_all(), initial, receiver);
        assert_eq!(stream.committed_cursor, Cursor(1));
        assert_eq!(stream.changes.len(), 2);
        assert!(stream.changes.iter().all(|change| {
            matches!(
                change,
                CapabilityChange::Registered {
                    revision: CapabilityRevision(1),
                    ..
                }
            )
        }));
        assert_eq!(host.describe(scope_all()).capabilities.len(), 2);
    }

    #[test]
    fn register_after_construction_is_visible_on_next_describe() {
        let (host, reg, _tree) = host_parts(&["a"]);
        let id_b = tool_id("b");
        assert_eq!(host.resolve(ref_for(&id_b)), Err(ResolveError::Unknown));
        reg.register(
            ToolCapabilityDescriptor::from_definition(&fake_def("b"), 0),
            Arc::new(fake_handler("b")),
        )
        .expect("register b");
        assert_eq!(host.describe(scope_all()).capabilities.len(), 2);
        assert!(host.resolve(ref_for(&id_b)).is_ok());
    }

    #[test]
    fn unregister_then_reregister_resolves() {
        let (host, reg, _tree) = host_parts(&["a"]);
        let id_a = tool_id("a");
        assert!(host.resolve(ref_for(&id_a)).is_ok());

        // Unregister does NOT revoke the ownership binding.
        assert!(reg.unregister("a").is_some());
        assert_eq!(host.resolve(ref_for(&id_a)), Err(ResolveError::Unknown));

        // Re-register succeeds: the preserved binding still resolves.
        reg.register(
            ToolCapabilityDescriptor::from_definition(&fake_def("a"), 0),
            Arc::new(fake_handler("a")),
        )
        .expect("reregister a");
        assert!(host.resolve(ref_for(&id_a)).is_ok());
    }

    #[test]
    fn describe_filters_by_visibility_binding() {
        let (host, _reg, tree) = host_parts(&["a", "b"]);
        let ws = VisibilityScope {
            workspace: Some("w".to_string()),
            ..VisibilityScope::default()
        };
        let ws_scope = Scope {
            kind: None,
            namespace: None,
            facet: None,
            visibility: ws.clone(),
        };
        let id_b = tool_id("b");

        // Default visibility sees both.
        assert_eq!(host.describe(scope_all()).capabilities.len(), 2);
        // Workspace visibility has no binding yet → empty.
        assert_eq!(host.describe(ws_scope.clone()).capabilities.len(), 0);

        // Bind `b` under the workspace visibility.
        tree.register(
            id_b.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            ws.clone(),
        )
        .expect("register b under ws");

        let snapshot = host.describe(ws_scope);
        assert_eq!(snapshot.capabilities.len(), 1);
        assert_eq!(snapshot.capabilities[0].id, id_b);
        assert_eq!(snapshot.capabilities[0].visibility, ws);

        let lease = host
            .resolve(Reference {
                id: id_b.clone(),
                visibility: ws.clone(),
            })
            .expect("resolve b under ws");
        assert_eq!(lease.descriptor.visibility, ws);
        assert_eq!(host.validate_lease(&lease), Ok(()));
    }

    #[test]
    fn subscribe_cursor_ahead_of_snapshot_fails_closed_to_snapshot() {
        let (host, _reg, _tree) = host_parts(&["a"]);
        let stream = host.subscribe(scope_all(), Cursor(99));
        // Fail-closed: clamped to the snapshot cursor (1), never fakes 99.
        assert_eq!(stream.committed_cursor, Cursor(1));
        assert!(stream.changes.is_empty());
    }

    #[test]
    fn subscribe_change_filter_honors_visibility_binding() {
        let (host, _reg, tree) = host_parts(&["a"]);
        let id_a = tool_id("a");
        let id_b = tool_id("b");
        let ws = VisibilityScope {
            workspace: Some("w".to_string()),
            ..VisibilityScope::default()
        };
        let ws_scope = Scope {
            kind: None,
            namespace: None,
            facet: None,
            visibility: ws.clone(),
        };

        // Reconcile creates the DEFAULT binding for "a" only ("b" is not in
        // the registry), so under default visibility "a" is visible and "b" is
        // not.
        host.reconcile_registry_bindings();
        let reg_a = CapabilityChange::Registered {
            id: id_a.clone(),
            revision: CapabilityRevision(1),
        };
        let reg_b = CapabilityChange::Registered {
            id: id_b.clone(),
            revision: CapabilityRevision(1),
        };
        assert!(host.change_in_scope(&reg_a, &scope_all()));
        assert!(!host.change_in_scope(&reg_b, &scope_all()));

        // A custom visibility with no binding sees neither tool.
        assert!(!host.change_in_scope(&reg_a, &ws_scope));

        // Bind "a" under the workspace visibility → visible; "b" stays hidden.
        tree.register(
            id_a.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            ws.clone(),
        )
        .expect("register a under ws");
        assert!(host.change_in_scope(&reg_a, &ws_scope));
        assert!(!host.change_in_scope(&reg_b, &ws_scope));

        // Scope-wide `Invalidated` carries no id and always passes.
        assert!(host.change_in_scope(&CapabilityChange::Invalidated, &ws_scope));
    }

    #[test]
    fn change_in_scope_filters_wrong_kind_and_wrong_namespace() {
        let (host, _reg, _tree) = host_parts(&["a"]);
        host.reconcile_registry_bindings();
        let change = CapabilityChange::Registered {
            id: tool_id("a"),
            revision: CapabilityRevision(1),
        };

        // A non-Tool kind scope never admits a Tool change.
        let skill_scope = Scope {
            kind: Some(crate::capability::descriptor::CapabilityKind::Skill),
            namespace: None,
            facet: None,
            visibility: VisibilityScope::default(),
        };
        assert!(!host.change_in_scope(&change, &skill_scope));

        // A foreign namespace scope never admits a Tool change.
        let foreign_ns_scope = Scope {
            kind: None,
            namespace: Some("aleph/skills".to_string()),
            facet: None,
            visibility: VisibilityScope::default(),
        };
        assert!(!host.change_in_scope(&change, &foreign_ns_scope));

        // Control: the unfiltered scope still admits it.
        assert!(host.change_in_scope(&change, &scope_all()));
    }

    #[test]
    fn facet_scope_filters_tool_snapshots_and_changes() {
        let (host, _reg, _tree) = host_parts(&["a"]);
        let callable = Scope {
            facet: Some(crate::capability::descriptor::CapabilityFacet::Callable),
            ..scope_all()
        };
        let events = Scope {
            facet: Some(crate::capability::descriptor::CapabilityFacet::EventSource),
            ..scope_all()
        };
        let change = CapabilityChange::Registered {
            id: tool_id("a"),
            revision: CapabilityRevision(1),
        };

        assert_eq!(host.describe(callable.clone()).capabilities.len(), 1);
        assert!(host.describe(events.clone()).capabilities.is_empty());
        assert!(host.change_in_scope(&change, &callable));
        assert!(!host.change_in_scope(&change, &events));
    }

    #[test]
    fn projection_lag_requires_snapshot_before_reconnect_resolve() {
        let (host, reg, _tree) = host_parts(&["a"]);
        // ① Receiver BEFORE snapshot, exactly like `subscribe`. The receiver is
        // never drained, so the 256-slot ring overflows during the mutation
        // storm below and the next `try_recv` observes `Lagged`.
        let receiver = reg.subscribe_publications();
        let snapshot = host.describe(scope_all());

        // ② >256 valid registry mutations: each `register` sends one broadcast
        // event (revision increments), overflowing the undrained receiver.
        for i in 0..300 {
            let name = format!("overflow_{i}");
            reg.register(
                ToolCapabilityDescriptor::from_definition(&fake_def(&name), 0),
                Arc::new(fake_handler(&name)),
            )
            .expect("register overflow tool");
        }

        // ③ Drain through the SAME production helper the subscribe path uses.
        let stream = host.drain_registry(&scope_all(), snapshot, receiver);

        // ④ Exactly one scope-wide invalidation, never a fake per-event replay.
        assert_eq!(stream.changes.len(), 1);
        assert!(matches!(&stream.changes[0], CapabilityChange::Invalidated));

        // ⑤ Fresh snapshot cursor and contents reflect the ACTUAL latest
        // registry: 1 original + 300 overflow tools = 301, cursor = revision.
        let latest_revision = reg.snapshot_state().revision();
        assert_eq!(stream.committed_cursor, Cursor(latest_revision));
        assert_eq!(host.describe(scope_all()).capabilities.len(), 301);
        let fresh = host
            .resolve(ref_for(&tool_id("a")))
            .expect("new consumer resolves against the replacement snapshot");
        assert_eq!(fresh.owner_generation, OwnerGeneration(0));
    }

    #[test]
    fn reconcile_preserves_incumbent_task_owner_and_claim() {
        let (host, _reg, tree) = host_parts(&["a"]);
        let id = tool_id("a");
        let vis = VisibilityScope::default();

        // An incumbent Task owner holds the binding with a live claim before
        // any facade reconcile runs.
        let incumbent = OwnerRef::Task(TaskId("worker".into()));
        tree.register(
            id.clone(),
            incumbent.clone(),
            LifetimeScope::Task,
            vis.clone(),
        )
        .expect("register incumbent");
        let claim = tree
            .claim(&id, &vis, incumbent.clone(), "r1".to_string())
            .expect("claim incumbent");

        // Reconcile is insert-if-absent: it must not clobber the Task owner,
        // its generation, or its live claim — even when called repeatedly.
        host.reconcile_registry_bindings();
        host.reconcile_registry_bindings();

        assert_eq!(tree.generation(&id, &vis), Some(OwnerGeneration(0)));
        assert_eq!(tree.claim_state(&claim, &id, &vis), ClaimState::Active);
        // The incumbent can still claim; the Runtime reconcile owner cannot.
        assert!(tree.claim(&id, &vis, incumbent, "r2".to_string()).is_some());
        assert!(tree
            .claim(&id, &vis, OwnerRef::Runtime, "r3".to_string())
            .is_none());
    }

    #[test]
    fn snapshot_entry_handler_and_descriptor_share_revision() {
        let (host, reg, _tree) = host_parts(&["a", "b"]);
        let snap = host.snapshot_entries_in_scope(&scope_all());
        // Two registered tools → registry revision 2.
        assert_eq!(snap.registry_cursor, Cursor(2));
        assert_eq!(snap.entries.len(), 2);
        assert_eq!(snap.owner_generations.len(), 2);
        for (name, entry) in snap.entries.iter() {
            // The frozen descriptor is never ahead of the snapshot cursor.
            assert!(entry.descriptor.revision <= snap.registry_cursor.0);
            // The handler definition matches the frozen descriptor it shares
            // a registry generation with.
            assert_eq!(entry.handler.definition().name, entry.descriptor.name);
            assert_eq!(
                entry.handler.definition().input_schema,
                entry.descriptor.input_schema
            );
            // Entries and owner map share identical id membership.
            assert!(snap.owner_generations.contains_key(&tool_id(name)));
        }

        // Replace "a" with a changed schema: a freshly obtained snapshot
        // changes atomically (cursor advances, handler + descriptor move on).
        let mut def = fake_def("a");
        def.input_schema = json!({"type": "object", "properties": {"x": {"type": "string"}}});
        reg.replace(
            ToolCapabilityDescriptor::from_definition(&def, 0),
            Arc::new(FakeHandler {
                definition: def.clone(),
            }),
        )
        .expect("replace a");
        let snap2 = host.snapshot_entries_in_scope(&scope_all());
        assert_eq!(snap2.registry_cursor, Cursor(3));
        let a = snap2.entries.get("a").expect("a present");
        assert_eq!(a.handler.definition().input_schema, def.input_schema);
        assert_eq!(a.descriptor.input_schema, def.input_schema);

        // Unregister "b": a freshly obtained snapshot drops it atomically.
        assert!(reg.unregister("b").is_some());
        let snap3 = host.snapshot_entries_in_scope(&scope_all());
        assert_eq!(snap3.registry_cursor, Cursor(4));
        assert!(snap3.entries.contains_key("a"));
        assert!(!snap3.entries.contains_key("b"));
        assert_eq!(snap3.owner_generations.len(), 1);
    }

    #[test]
    fn snapshot_entries_in_scope_filters_revoked_without_second_predicate() {
        let (host, _reg, tree) = host_parts(&["a", "b"]);
        host.reconcile_registry_bindings();
        let id_a = tool_id("a");
        let id_b = tool_id("b");
        // Revoke only "a"; the reconcile must not resurrect the tombstone.
        assert!(tree.revoke(&id_a));

        let snap = host.snapshot_entries_in_scope(&scope_all());
        assert!(!snap.entries.contains_key("a"), "revoked id is excluded");
        assert!(snap.entries.contains_key("b"), "live id is preserved");
        assert!(!snap.owner_generations.contains_key(&id_a));
        assert!(snap.owner_generations.contains_key(&id_b));
    }

    #[test]
    fn snapshot_entries_in_scope_keeps_registry_and_owner_domains_separate() {
        let (host, _reg, tree) = host_parts(&["a", "b"]);
        let before = host.snapshot_entries_in_scope(&scope_all());
        assert_eq!(before.registry_cursor, Cursor(2));
        assert_eq!(
            before.owner_generations.get(&tool_id("a")),
            Some(&OwnerGeneration(0))
        );
        assert_eq!(
            before.owner_generations.get(&tool_id("b")),
            Some(&OwnerGeneration(0))
        );

        // Bump ownership WITHOUT any registry mutation.
        tree.bump(LifetimeScope::Runtime)
            .expect("runtime bump succeeds");
        let after = host.snapshot_entries_in_scope(&scope_all());

        // Registry cursor unchanged: no registry mutation happened.
        assert_eq!(after.registry_cursor, Cursor(2));
        // Owner generations were recomputed and advanced.
        assert_eq!(
            after.owner_generations.get(&tool_id("a")),
            Some(&OwnerGeneration(1))
        );
        assert_eq!(
            after.owner_generations.get(&tool_id("b")),
            Some(&OwnerGeneration(1))
        );
        assert_eq!(after.entries.len(), 2);
    }

    #[test]
    fn sandbox_owned_binding_is_passive() {
        use crate::capability::owned_resource::ResourceAudience;
        use crate::sandbox::provider::capability_id;
        use crate::sandbox::SandboxConfig;

        let id = capability_id();
        let scope = Scope::default();
        for enabled in [true, false] {
            let (facade, registry, _) = host_parts(&[]);
            assert!(facade
                .describe_owned_resources(&scope, ResourceAudience::Operator)
                .is_empty());
            let owner = SandboxProvider::new(SandboxConfig {
                enabled,
                ..Default::default()
            });
            let before = owner.status();
            facade.mount_sandbox(owner.clone());
            let owned = facade.describe_owned_resources(&scope, ResourceAudience::Operator);
            assert_eq!(owned.len(), 1);
            assert_eq!(owned[0].descriptor.id, id);
            assert_eq!(owned[0].descriptor.owner, OwnerRef::Runtime);
            assert!(facade
                .describe_owned_resources(&scope, ResourceAudience::Member)
                .is_empty());
            let entry = facade.provider_adapter.entry(&id).unwrap();
            assert!(entry.provider.same_instance(owner.handle()));
            let cold_lease = facade.resolve(ref_for(&id));
            assert!(cold_lease.is_err());
            assert_eq!(owner.status().generation, before.generation);
            assert_eq!(
                owner.status().state,
                if enabled {
                    ProviderState::Cold
                } else {
                    ProviderState::Disabled
                }
            );
            assert!(owner.status().active_revision.is_none());
            assert_eq!(
                facade.describe(scope.clone()).committed_cursor.0,
                registry.revision()
            );
            registry.close();
            assert!(facade
                .describe_owned_resources(&scope, ResourceAudience::Operator)
                .is_empty());
        }
    }

    #[test]
    fn sandbox_catalog_publication_count() {
        use crate::capability::owned_resource::ResourceAudience;
        use crate::sandbox::provider::capability_id;

        let (facade, _, tree) = host_parts(&[]);
        let mut changes = tree.subscribe_changes();
        let owner = SandboxProvider::new(Default::default());
        let before = facade.provider_revision_for_test();
        facade.mount_sandbox(owner.clone());
        let published_revision = facade.provider_revision_for_test();
        assert_eq!(published_revision, before + 1);
        let id = capability_id();
        let reference = ref_for(&id);
        let original = facade
            .provider_adapter
            .entry(&id)
            .unwrap()
            .resource_binding
            .unwrap();
        let duplicate = SandboxProvider::new(Default::default());
        assert!(facade
            .replace_owned_resources(
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![OwnedResource::sandbox(duplicate)],
                },
                |_, _| {}
            )
            .is_err());
        let entry = facade.provider_adapter.entry(&id).unwrap();
        assert!(entry.provider.same_instance(owner.handle()));
        assert_eq!(entry.resource_binding.unwrap().token, original.token);
        for _ in 0..2 {
            assert_eq!(
                facade
                    .describe_owned_resources(&Scope::default(), ResourceAudience::Operator)
                    .len(),
                1
            );
            assert_eq!(facade.sandbox_status().unwrap().state, ProviderState::Cold);
            assert_eq!(facade.lookup_descriptor(&reference).unwrap().id, id);
        }
        let mut missing = reference.clone();
        missing.id.name.push_str(".missing");
        assert!(facade.lookup_descriptor(&missing).is_none());
        let ready = || {
            owner.handle().transition(ProviderState::Starting).unwrap();
            owner.handle().transition(ProviderState::Ready).unwrap();
            facade.resolve(reference.clone()).unwrap()
        };
        let first = ready();
        owner.handle().transition(ProviderState::Stopping).unwrap();
        owner.handle().transition(ProviderState::Stopped).unwrap();
        let second = ready();
        assert!(facade.validate_lease(&first).is_err());
        facade.validate_lease(&second).unwrap();
        assert_eq!(
            facade.sandbox_status().unwrap().generation,
            owner.handle().generation()
        );
        let revision_after_reads = facade.provider_revision_for_test();
        assert_eq!(revision_after_reads, published_revision);
        let mut notifications = 0;
        while changes.try_recv().is_ok() {
            notifications += 1;
        }
        assert_eq!(notifications, 1);
        facade
            .replace_owned_resources(OwnedDelta::withdraw(&[original.token]), |_, _| {})
            .unwrap();
        assert!(facade.sandbox_status().is_none());
        assert!(facade.lookup_descriptor(&reference).is_none());
        assert!(facade.validate_lease(&second).is_err());
    }

    #[tokio::test]
    async fn sandbox_replaced_during_projection() {
        use crate::capability::owned_resource::ResourceAudience;
        use crate::capability::projection_host::ProjectionHost;
        use crate::sandbox::provider::capability_id;
        use std::sync::Barrier;

        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(Default::default(), tree.clone());
        assert!(host.wait_until_ready().await);
        assert!(host.diagnostic_status().sandbox_provider.is_none());
        let facade = host.facade();
        let owner = SandboxProvider::new(Default::default());
        facade.mount_sandbox(owner.clone());
        owner.handle().transition(ProviderState::Starting).unwrap();
        owner.handle().transition(ProviderState::Ready).unwrap();
        let id = capability_id();
        let old_lease = facade.resolve(ref_for(&id)).unwrap();
        let token = facade
            .provider_adapter
            .entry(&id)
            .unwrap()
            .resource_binding
            .unwrap()
            .token;
        let mut changes = tree.subscribe_changes();
        let revision = facade.provider_revision_for_test();
        let replacement = SandboxProvider::new(crate::sandbox::SandboxConfig {
            enabled: false,
            ..Default::default()
        });
        let writer = facade.clone();
        AFTER_SANDBOX_SAMPLE.set(Some(Box::new(move || {
            let barrier = Arc::new(Barrier::new(2));
            let committed = barrier.clone();
            let thread = std::thread::spawn(move || {
                let result = writer.replace_owned_resources(
                    OwnedDelta {
                        retained: &[],
                        retiring: &[token],
                        installing: vec![OwnedResource::sandbox(replacement)],
                    },
                    |_, _| {},
                );
                committed.wait();
                result.unwrap();
            });
            barrier.wait();
            thread.join().unwrap();
        })));
        let rows = host
            .describe_owned_resources(&Scope::default(), ResourceAudience::Operator)
            .await;
        let published_old_status = rows.iter().any(|row| row.descriptor.id == id);
        assert!(!published_old_status);
        assert!(facade.validate_lease(&old_lease).is_err());
        assert_eq!(facade.provider_revision_for_test(), revision + 1);
        assert!(changes.try_recv().is_ok());
        assert!(changes.try_recv().is_err());
        assert_eq!(
            host.diagnostic_status().sandbox_provider.unwrap().state,
            ProviderState::Disabled
        );
        let rows = host
            .describe_owned_resources(&Scope::default(), ResourceAudience::Operator)
            .await;
        let row = rows.iter().find(|row| row.descriptor.id == id).unwrap();
        let ResourceSource::Status(status) = &row.source else {
            panic!("expected live status")
        };
        assert_eq!(status["selected_enabled"], false);
        host.close_and_await().await;
    }

    #[test]
    fn closed_registry_allows_only_owned_withdrawal() {
        use crate::gateway::network_access::registration;
        let (host, registry, tree) = host_parts(&[]);
        let old = host
            .replace_owned_resources(
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![registration()],
                },
                |_, _| {},
            )
            .unwrap();
        registry.close();
        let mut callbacks = 0;
        let error = host
            .replace_owned_resources(
                OwnedDelta {
                    retained: &[],
                    retiring: &old,
                    installing: vec![registration(), registration()],
                },
                |_, _| callbacks += 1,
            )
            .unwrap_err();
        assert_eq!(error, "Capability registry is closed");
        assert!(tree.registration_generation(&old[0]).is_some());
        host.replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &old,
                installing: vec![],
            },
            |_, _| callbacks += 1,
        )
        .unwrap();
        assert_eq!(callbacks, 1);
        assert_eq!(tree.registration_generation(&old[0]), None);
    }

    #[test]
    fn snapshot_captures_registry_closed() {
        let (host, reg, _tree) = host_parts(&["a"]);
        assert!(!host.snapshot_entries_in_scope(&scope_all()).registry_closed);
        reg.close();
        assert!(host.snapshot_entries_in_scope(&scope_all()).registry_closed);
    }

    #[test]
    fn snapshot_entries_in_scope_honors_kind_namespace_visibility() {
        use crate::capability::descriptor::CapabilityKind;
        let (host, _reg, _tree) = host_parts(&["a", "b"]);

        // Non-Tool kind → no entries.
        let skill_scope = Scope {
            kind: Some(CapabilityKind::Skill),
            namespace: None,
            facet: None,
            visibility: VisibilityScope::default(),
        };
        assert!(host
            .snapshot_entries_in_scope(&skill_scope)
            .entries
            .is_empty());

        // Foreign namespace → no entries.
        let foreign = Scope {
            kind: None,
            namespace: Some("aleph/skills".to_string()),
            facet: None,
            visibility: VisibilityScope::default(),
        };
        assert!(host.snapshot_entries_in_scope(&foreign).entries.is_empty());

        // Custom visibility with no bindings → owner map empty, so entries
        // empty (identical membership).
        let ws = VisibilityScope {
            workspace: Some("w".to_string()),
            ..VisibilityScope::default()
        };
        let ws_scope = Scope {
            kind: None,
            namespace: None,
            facet: None,
            visibility: ws,
        };
        assert!(host.snapshot_entries_in_scope(&ws_scope).entries.is_empty());

        // Default visibility → both present.
        assert_eq!(
            host.snapshot_entries_in_scope(&scope_all()).entries.len(),
            2
        );
    }

    #[test]
    fn held_snapshot_is_immutable_across_replace_and_unregister() {
        let (host, reg, _tree) = host_parts(&["a", "b"]);
        let old = host.snapshot_entries_in_scope(&scope_all());
        let old_cursor = old.registry_cursor;
        let old_schema = old.entries["a"].descriptor.input_schema.clone();
        let old_gen = old.owner_generations.get(&tool_id("a")).copied();

        // Replace "a" with a changed schema and unregister "b": the OLD
        // snapshot must stay frozen (its `Arc`s point at the old generation).
        let mut def = fake_def("a");
        def.input_schema = json!({"type": "object", "properties": {"y": {"type": "number"}}});
        reg.replace(
            ToolCapabilityDescriptor::from_definition(&def, 0),
            Arc::new(FakeHandler {
                definition: def.clone(),
            }),
        )
        .expect("replace a");
        assert!(reg.unregister("b").is_some());

        assert_eq!(old.registry_cursor, old_cursor);
        assert_eq!(old.entries["a"].descriptor.input_schema, old_schema);
        assert_eq!(old.owner_generations.get(&tool_id("a")).copied(), old_gen);
        assert!(old.entries.contains_key("b"), "old snapshot still has b");

        // The new snapshot reflects the replacement + unregister.
        let new = host.snapshot_entries_in_scope(&scope_all());
        assert_eq!(new.entries["a"].descriptor.input_schema, def.input_schema);
        assert!(!new.entries.contains_key("b"));
    }

    #[test]
    fn snapshot_entries_field_is_shared_arc_and_clone_shares() {
        let (host, _reg, _tree) = host_parts(&["a", "b"]);
        let snap = host.snapshot_entries_in_scope(&scope_all());

        // Compile-time contract: `entries` is a SHARED map
        // (`Arc<HashMap<..>>`), not an owned `HashMap`. If the field ever
        // reverts to an owned map, this binding fails to type-check (semantic
        // API RED) before any runtime assertion runs — the crate contract is
        // the `Arc` type itself.
        let entries_ref: &Arc<HashMap<String, RegistryEntry>> = &snap.entries;
        assert_eq!(entries_ref.len(), 2);

        // Runtime contract: `Clone` shares the SAME allocation
        // (pointer-equal `Arc`), not a deep copy of the entries map.
        let cloned = snap.clone();
        assert!(Arc::ptr_eq(&snap.entries, &cloned.entries));
        assert_eq!(snap.registry_cursor, cloned.registry_cursor);
        assert_eq!(snap.registry_closed, cloned.registry_closed);
        assert_eq!(snap.owner_generations, cloned.owner_generations);
    }
}
