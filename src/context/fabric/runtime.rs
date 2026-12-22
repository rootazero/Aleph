//! Runtime facade for the context capability fabric.
//!
//! This module is the host policy seam: it admits a capability through the
//! registry, invokes the transport handler, revalidates the grant, and only
//! then commits a staged result. Native cheap passes, ingress, and compaction
//! remain the fallback paths owned by Core.

use super::{
    canonical_fingerprint, AuthenticatedCaller, ContextCapabilityDescriptor, ContextCapabilityMode,
    ContextCapabilityRequest, ContextContractError, ContextLifecycleEvent, ContextMode,
    ContextNamespace, ContextOperation, ContextPhase, ContextScope, ContextSnapshot,
    ContextTransformResult, DegradedReason, PolicySnapshot, SessionContextPolicy,
    CONTEXT_CAPABILITY_API_VERSION,
};
use crate::context::budget::preflight::{NativePreflightRegistry, PreflightPipeline};
use crate::context::budget::pressure::estimate_tokens_smart;
use crate::context::budget::ContextPressure;
use crate::context::compact::compactor::{
    CompactResult, CompactStrategy, CompactorConfig, ContextCompactor, SummarizerOutcome,
};
use crate::context::compact::request::HandoffCheck;
use crate::extension::registry::{ContextRegistryError, PluginRegistry};
use crate::providers::message::{ContentBlock, UnifiedMessage};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

/// Host-only proof for a queued invocation. Never part of the plugin request.
pub struct ContextDelivery {
    session: String,
    epoch: u64,
    handoff: Option<tokio::sync::watch::Receiver<()>>,
    policy: Arc<CancellationToken>,
    cancel: CancellationToken,
}

impl ContextDelivery {
    pub(crate) fn allows(&self, caller: &AuthenticatedCaller) -> bool {
        self.session == caller.session_id()
            && self.epoch == caller.session_epoch
            && self
                .handoff
                .as_ref()
                .is_none_or(|lease| matches!(lease.has_changed(), Ok(false)))
            && !self.policy.is_cancelled()
            && !self.cancel.is_cancelled()
    }
}

/// A transport or in-process plugin implementation of a context capability.
#[async_trait]
pub trait ContextHandler: Send + Sync {
    async fn invoke(
        &self,
        request: ContextCapabilityRequest,
    ) -> Result<ContextTransformResult, String>;

    /// The caller is supplied by the authenticated host, outside the wire DTO.
    /// Native handlers keep their existing API; transports may require this seam.
    async fn invoke_authenticated(
        &self,
        request: ContextCapabilityRequest,
        _caller: &AuthenticatedCaller,
    ) -> Result<ContextTransformResult, String> {
        self.invoke(request).await
    }
    /// Queued transports must recheck both tokens at the delivery boundary.
    async fn invoke_guarded(
        &self,
        request: ContextCapabilityRequest,
        caller: &AuthenticatedCaller,
        delivery: ContextDelivery,
    ) -> Result<ContextTransformResult, String> {
        if !delivery.allows(caller) {
            return Err("context invocation expired".into());
        }
        self.invoke_authenticated(request, caller).await
    }
}

/// Who supplied the committed result. Task 5 can persist this owner beside
/// its fold/event without inspecting transport internals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextOwner {
    Raw,
    Builtin,
    Plugin(String),
    BuiltinFallback {
        plugin: String,
        reason: DegradedReason,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightOutcome {
    /// True when no stage was allowed to rewrite the prompt.
    pub(crate) prompt_unchanged: bool,
    pub tokens_freed: usize,
    pub owner: ContextOwner,
    pub degraded: Option<DegradedReason>,
    pub skipped_observers: Vec<String>,
}

#[derive(Debug)]
pub struct CompactionOutcome {
    pub result: CompactResult,
    pub owner: ContextOwner,
    pub degraded: Option<DegradedReason>,
    pub skipped_observers: Vec<String>,
}

#[derive(Debug)]
pub struct AdmissionOutcome {
    pub result: crate::tools::result_processing::ProcessedResult,
    pub owner: ContextOwner,
    pub degraded: Option<DegradedReason>,
}

type HandlerResolver = Arc<dyn Fn(&str) -> Option<Arc<dyn ContextHandler>> + Send + Sync>;

/// The host-side context facade.
pub struct ContextFabric {
    registry: Arc<RwLock<PluginRegistry>>,
    policy_store: Option<Arc<dyn crate::session::SessionEventStore>>,
    preflight: PreflightPipeline,
    compactor: Option<Arc<ContextCompactor>>,
    handlers: HashMap<String, Arc<dyn ContextHandler>>,
    handler_resolver: Option<HandlerResolver>,
    timeout: Duration,
}

/// Builder for one run's context facade. The registry remains the only source
/// of descriptors and grants; handlers are implementations keyed by the
/// registry's namespaced component key.
pub struct ContextFabricBuilder {
    registry: Arc<RwLock<PluginRegistry>>,
    policy_store: Option<Arc<dyn crate::session::SessionEventStore>>,
    native_preflight: NativePreflightRegistry,
    native_pipeline: Option<PreflightPipeline>,
    compactor: Option<Arc<ContextCompactor>>,
    handlers: HashMap<String, Arc<dyn ContextHandler>>,
    handler_resolver: Option<HandlerResolver>,
    timeout: Duration,
}

impl ContextFabricBuilder {
    #[must_use]
    pub fn new(registry: Arc<RwLock<PluginRegistry>>) -> Self {
        Self {
            registry,
            #[cfg(not(test))]
            policy_store: None,
            #[cfg(test)]
            policy_store: Some(super::runtime_task3_tests::policy_store(
                rusqlite::Connection::open_in_memory().unwrap(),
            )),
            native_preflight: NativePreflightRegistry::new(),
            native_pipeline: None,
            compactor: None,
            handlers: HashMap::new(),
            handler_resolver: None,
            timeout: Duration::from_secs(15),
        }
    }

    #[must_use]
    pub fn policy_store(mut self, store: Arc<dyn crate::session::SessionEventStore>) -> Self {
        self.policy_store = Some(store);
        self
    }

    /// Register one native preflight stage.
    ///
    /// Test-only: production wires the whole pipeline through
    /// [`Self::native_pipeline`] so the pressure floor and cache-stability
    /// policy of [`crate::context::budget::preflight::default_pipeline`]
    /// survive. A single-stage injection point has no production caller.
    #[must_use]
    #[cfg(test)]
    pub fn native_preflight_stage(
        mut self,
        stage: impl crate::context::budget::preflight::PreflightStage + 'static,
    ) -> Self {
        self.native_preflight.register(stage);
        self
    }

    /// Supply the already-configured native pipeline, for example the output
    /// of `default_pipeline`. This preserves its pressure floor and cache
    /// stability policy instead of rebuilding an unconfigured registry.
    #[must_use]
    pub fn native_pipeline(mut self, pipeline: PreflightPipeline) -> Self {
        self.native_pipeline = Some(pipeline);
        self
    }

    #[must_use]
    pub fn compactor(mut self, compactor: Arc<ContextCompactor>) -> Self {
        self.compactor = Some(compactor);
        self
    }

    #[must_use]
    pub fn handler(mut self, key: impl Into<String>, handler: Arc<dyn ContextHandler>) -> Self {
        self.handlers.insert(key.into(), handler);
        self
    }

    /// Resolve handlers at invocation time so plugin unload/remount is visible
    /// without rebuilding this facade. The registry grant is still checked
    /// independently before and after every await.
    #[must_use]
    pub fn handler_resolver(mut self, resolver: HandlerResolver) -> Self {
        self.handler_resolver = Some(resolver);
        self
    }

    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub fn build(self) -> ContextFabric {
        ContextFabric {
            registry: self.registry,
            policy_store: self.policy_store,
            preflight: self
                .native_pipeline
                .unwrap_or_else(|| self.native_preflight.into_pipeline()),
            compactor: self.compactor,
            handlers: self.handlers,
            handler_resolver: self.handler_resolver,
            timeout: self.timeout,
        }
    }
}

impl ContextFabric {
    #[must_use]
    pub fn builder(registry: Arc<RwLock<PluginRegistry>>) -> ContextFabricBuilder {
        ContextFabricBuilder::new(registry)
    }

    pub(crate) fn session_store(&self) -> Option<Arc<dyn crate::session::SessionEventStore>> {
        self.policy_store
            .clone()
            .or_else(crate::session::store::global_session_event_store)
    }

    pub async fn policy_for(
        &self,
        caller: &AuthenticatedCaller,
    ) -> Result<PolicySnapshot, ContextFabricError> {
        let settings = self
            .session_store()
            .ok_or_else(|| ContextFabricError::Policy("session store unavailable".into()))?
            .context_policy(caller)
            .await
            .map_err(|error| ContextFabricError::Policy(error.to_string()))?;
        let registry = self.registry.read().await;
        Ok(Self::snapshot(&registry, caller, settings))
    }

    /// Pin registry grants until the fold transaction completes. The writer
    /// must also compare the persistent policy and source in that transaction.
    pub async fn pin_authorization<'a>(
        &'a self,
        caller: &AuthenticatedCaller,
        expected: &PolicySnapshot,
    ) -> Result<tokio::sync::RwLockReadGuard<'a, PluginRegistry>, ContextFabricError> {
        let registry = self.registry.read().await;
        let settings = SessionContextPolicy {
            mode: expected.mode,
            version: expected.policy_version,
            session_epoch: expected.session_epoch,
        };
        if Self::snapshot(&registry, caller, settings) != *expected {
            return Err(ContextFabricError::PolicyChanged);
        }
        Ok(registry)
    }

    pub(crate) fn fold_registry(&self) -> Arc<RwLock<PluginRegistry>> {
        self.registry.clone()
    }

    pub(crate) fn snapshot(
        registry: &PluginRegistry,
        caller: &AuthenticatedCaller,
        settings: SessionContextPolicy,
    ) -> PolicySnapshot {
        let session = caller.session_id();
        let mut owners = Vec::new();
        let mut grants = Vec::new();
        if settings.mode != ContextMode::Off {
            for key in registry.eligible_context_keys(session, now_seconds()) {
                let Some(registration) = registry.resolve_context(&key) else {
                    continue;
                };
                let Some(grant) = registration.grant_for_session(session) else {
                    continue;
                };
                if grant.session_epoch != settings.session_epoch {
                    continue;
                }
                grants.push(grant.issuance.to_string());
                owners.push((
                    key,
                    registration.owner_mode,
                    registration.descriptor.phases.clone(),
                ));
            }
        }
        PolicySnapshot {
            mode: settings.mode,
            session_id: session.into(),
            session_epoch: settings.session_epoch,
            policy_version: settings.version,
            authorization_version: canonical_fingerprint(&serde_json::json!(grants)),
            owners,
        }
    }

    pub async fn revalidate_policy(
        &self,
        caller: &AuthenticatedCaller,
        expected: &PolicySnapshot,
    ) -> Result<(), ContextFabricError> {
        if self.policy_for(caller).await? != *expected {
            return Err(ContextFabricError::PolicyChanged);
        }
        Ok(())
    }

    /// Deliver bounded, read-only notifications through the existing transport.
    /// A notification carries only its event tag. Observer output is validated
    /// and discarded; delivery failure cannot change committed Core state.
    pub async fn notify_lifecycle(
        &self,
        event: ContextLifecycleEvent,
        caller: &AuthenticatedCaller,
        cancel: Option<&CancellationToken>,
    ) {
        self.notify_lifecycle_selected(event, caller, cancel, None)
            .await;
    }

    pub(crate) async fn notify_lifecycle_selected(
        &self,
        event: ContextLifecycleEvent,
        caller: &AuthenticatedCaller,
        cancel: Option<&CancellationToken>,
        selected_keys: Option<&[String]>,
    ) {
        if check_cancel(cancel).is_err() {
            return;
        }
        let Ok(policy) = self.policy_for(caller).await else {
            return;
        };
        let policy = &policy;
        let Ok(entries) = self.phase_entries(ContextPhase::Lifecycle, policy).await else {
            return;
        };
        let deliveries =
            futures::stream::iter(entries.into_iter().filter(|(key, descriptor, _)| {
                descriptor.lifecycle.contains(&event)
                    && selected_keys.is_none_or(|keys| keys.contains(key))
            }))
            .for_each_concurrent(4, |(key, descriptor, _)| async move {
                let Some(handler) = self.resolve_handler(&key) else {
                    return;
                };
                let payload = serde_json::json!({"event": event});
                let Ok(request) = make_payload_request(
                    &key,
                    &descriptor,
                    &payload,
                    ContextPhase::Lifecycle,
                    caller,
                ) else {
                    return;
                };
                let _ = self
                    .invoke_request(
                        &key,
                        &descriptor,
                        request,
                        caller,
                        handler,
                        cancel,
                        policy,
                        None,
                    )
                    .await;
            });
        // One deadline bounds the whole observer batch, including a slow guest.
        let _ = tokio::time::timeout(self.timeout, deliveries).await;
    }

    /// Run one native candidate and the eligible external preflight owners.
    /// Replace/bundle owners get the first chance; Core runs native work only
    /// when no usable owner exists or a bounded external call falls back.
    pub async fn preflight(
        &self,
        messages: &mut Vec<UnifiedMessage>,
        pressure: &ContextPressure,
        fresh_tail: usize,
        caller: &AuthenticatedCaller,
        cancel: Option<&CancellationToken>,
    ) -> Result<PreflightOutcome, ContextFabricError> {
        self.preflight_for_policy(messages, pressure, fresh_tail, caller, cancel, None, None)
            .await
    }

    /// A projected request may only be processed under its original policy.
    pub(crate) async fn preflight_for_policy(
        &self,
        messages: &mut Vec<UnifiedMessage>,
        pressure: &ContextPressure,
        fresh_tail: usize,
        caller: &AuthenticatedCaller,
        cancel: Option<&CancellationToken>,
        expected: Option<&PolicySnapshot>,
        check: Option<&HandoffCheck<'_>>,
    ) -> Result<PreflightOutcome, ContextFabricError> {
        check_cancel(cancel)?;
        let policy = &self.policy_for(caller).await?;
        if expected.is_some_and(|p| p != policy) {
            return Err(ContextFabricError::PolicyChanged);
        }
        if policy.mode == ContextMode::Off {
            return Ok(PreflightOutcome {
                prompt_unchanged: true,
                tokens_freed: 0,
                owner: ContextOwner::Raw,
                degraded: None,
                skipped_observers: vec![],
            });
        }
        self.notify_lifecycle(ContextLifecycleEvent::BeforePreflight, caller, cancel)
            .await;
        check_cancel(cancel)?;
        let entries = self.phase_entries(ContextPhase::Preflight, policy).await?;
        let skipped_observers = entries
            .iter()
            .filter(|(_, _, mode)| *mode == ContextCapabilityMode::Observer)
            .map(|(key, _, _)| key.clone())
            .collect::<Vec<_>>();
        let prompt_unchanged = self.preflight.below_preventive_band(pressure);
        if prompt_unchanged {
            self.notify_lifecycle(ContextLifecycleEvent::AfterPreflight, caller, cancel)
                .await;
            check_cancel(cancel)?;
            self.revalidate_policy(caller, policy).await?;
            return Ok(PreflightOutcome {
                prompt_unchanged: true,
                tokens_freed: 0,
                owner: ContextOwner::Raw,
                degraded: None,
                skipped_observers,
            });
        }
        let mut degraded = None;
        let original = messages.clone();
        let mut current = original.clone();
        let mut committed_owner = None;

        let entries = if self.preflight.external_cut(messages, pressure, fresh_tail) == 0 {
            Vec::new()
        } else {
            entries
        };
        let replace_owner = entries.iter().find_map(|(key, descriptor, mode)| {
            if matches!(
                mode,
                ContextCapabilityMode::Replace | ContextCapabilityMode::Bundle
            ) {
                self.resolve_handler(key)
                    .map(|handler| (key.clone(), descriptor.clone(), handler))
            } else {
                None
            }
        });
        if let Some((key, descriptor, handler)) = replace_owner.as_ref() {
            match self
                .invoke_messages(
                    policy,
                    key,
                    descriptor,
                    &current,
                    fresh_tail,
                    0,
                    ContextPhase::Preflight,
                    caller,
                    handler.clone(),
                    cancel,
                    Some(pressure),
                    check,
                )
                .await
            {
                Ok(candidate) => {
                    current = candidate;
                    committed_owner = Some(ContextOwner::Plugin(key.clone()));
                }
                Err(error) if error.prevents_fallback() => return Err(error),
                Err(error) => degraded = Some(error.degraded_reason()),
            }
        }

        check_cancel(cancel)?;
        if committed_owner.is_none() && policy.mode == ContextMode::BuiltinAllowed {
            self.revalidate_policy(caller, policy).await?;
            self.run_native(
                cancel,
                self.preflight.run(&mut current, pressure, fresh_tail),
            )
            .await?;
        }
        let mut owner = committed_owner.unwrap_or_else(|| {
            if policy.mode != ContextMode::BuiltinAllowed {
                return ContextOwner::Raw;
            }
            replace_owner
                .as_ref()
                .map(|(key, _, _)| ContextOwner::BuiltinFallback {
                    plugin: key.clone(),
                    reason: degraded.unwrap_or(DegradedReason::Unavailable),
                })
                .unwrap_or(ContextOwner::Builtin)
        });

        for (key, descriptor, _) in entries.iter().filter(|(_, _, mode)| {
            matches!(
                mode,
                ContextCapabilityMode::Compose | ContextCapabilityMode::Interceptor
            )
        }) {
            let Some(handler) = self.resolve_handler(key) else {
                degraded = Some(DegradedReason::Unavailable);
                continue;
            };
            match self
                .invoke_messages(
                    policy,
                    key,
                    descriptor,
                    &current,
                    fresh_tail,
                    0,
                    ContextPhase::Preflight,
                    caller,
                    handler,
                    cancel,
                    Some(pressure),
                    check,
                )
                .await
            {
                Ok(candidate) => {
                    current = candidate;
                    owner = ContextOwner::Plugin(key.clone());
                }
                Err(error) if error.prevents_fallback() => return Err(error),
                Err(error) => degraded = Some(error.degraded_reason()),
            }
        }
        check_cancel(cancel)?;
        let tokens_freed = freed_tokens(&original, &current);
        self.notify_lifecycle(ContextLifecycleEvent::AfterPreflight, caller, cancel)
            .await;
        self.revalidate_policy(caller, policy).await?;
        check_cancel(cancel)?;
        *messages = current;
        Ok(PreflightOutcome {
            prompt_unchanged: owner == ContextOwner::Raw,
            tokens_freed,
            owner,
            degraded,
            skipped_observers,
        })
    }

    /// Keep the blocking ingress offload only for a permitted native-only pass.
    pub(super) fn needs_scoped_admission(policy: &PolicySnapshot) -> bool {
        policy.mode != ContextMode::BuiltinAllowed
            || policy.owners.iter().any(|(_, mode, phases)| {
                phases.contains(&ContextPhase::Admission)
                    && !matches!(
                        mode,
                        ContextCapabilityMode::Builtin | ContextCapabilityMode::Observer
                    )
            })
    }

    /// Existing synchronous native admission path. It performs no registry
    /// lookup, projection, serialization, or plugin hash work.
    fn admit_tool_output(
        &self,
        tool_name: &str,
        tool_call_id: &str,
        value: &mut Value,
        budget: Option<usize>,
        store: Option<&crate::tools::result_store::ToolResultStore>,
        recovery: crate::tools::result_processing::RecoveryTools,
    ) -> crate::tools::result_processing::ProcessedResult {
        let outcome = crate::tool_output::ingress::clean_for_ingress_of(
            tool_name,
            value,
            budget,
            Some(tool_call_id),
        );
        crate::tools::result_processing::apply_result_budget(
            tool_call_id,
            tool_name,
            &outcome.model_facing,
            store,
            budget,
            outcome.reduced_from.as_deref(),
            recovery,
        )
    }

    /// Context-aware admission. The native path is selected immediately when
    /// no eligible external admission handler exists, preserving the hot path.
    pub async fn admit_tool_output_with_context(
        &self,
        capability_key: &str,
        tool_name: &str,
        tool_call_id: &str,
        value: &mut Value,
        budget: Option<usize>,
        store: Option<&crate::tools::result_store::ToolResultStore>,
        recovery: crate::tools::result_processing::RecoveryTools,
        caller: &AuthenticatedCaller,
        cancel: Option<&CancellationToken>,
    ) -> Result<AdmissionOutcome, ContextFabricError> {
        check_cancel(cancel)?;
        let policy = &self.policy_for(caller).await?;
        self.admit_tool_output_for_policy(
            capability_key,
            tool_name,
            tool_call_id,
            value,
            budget,
            store,
            recovery,
            caller,
            cancel,
            policy,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn admit_tool_output_for_policy(
        &self,
        capability_key: &str,
        tool_name: &str,
        tool_call_id: &str,
        value: &mut Value,
        budget: Option<usize>,
        store: Option<&crate::tools::result_store::ToolResultStore>,
        recovery: crate::tools::result_processing::RecoveryTools,
        caller: &AuthenticatedCaller,
        cancel: Option<&CancellationToken>,
        policy: &PolicySnapshot,
    ) -> Result<AdmissionOutcome, ContextFabricError> {
        check_cancel(cancel)?;
        let entries = self.phase_entries(ContextPhase::Admission, policy).await?;
        let replace = entries.iter().find(|(_, _, mode)| {
            matches!(
                mode,
                ContextCapabilityMode::Replace | ContextCapabilityMode::Bundle
            )
        });
        let compose = entries.iter().filter(|(_, _, mode)| {
            matches!(
                mode,
                ContextCapabilityMode::Compose | ContextCapabilityMode::Interceptor
            )
        });
        let selected = replace.or_else(|| compose.clone().next());
        let mut candidate = value.clone();
        let mut committed = None;
        let mut degraded = None;
        let selected_key = selected.map(|(key, _, _)| key.as_str());
        let allowed = budget.is_some()
            && selected_key.is_some_and(|key| capability_key.is_empty() || key == capability_key);
        let mut native_input = None;
        if allowed && super::privacy::contains_recognised_credential(value) {
            degraded = Some(DegradedReason::InvalidContract);
        } else if allowed {
            for (key, descriptor, mode) in replace.into_iter().chain(compose) {
                check_cancel(cancel)?;
                self.revalidate_policy(caller, policy).await?;
                check_cancel(cancel)?;
                if committed.is_none()
                    && native_input.is_none()
                    && policy.mode == ContextMode::BuiltinAllowed
                    && matches!(
                        mode,
                        ContextCapabilityMode::Compose | ContextCapabilityMode::Interceptor
                    )
                {
                    let mut native = value.clone();
                    check_cancel(cancel)?;
                    let ingress = crate::tool_output::ingress::clean_for_ingress_of(
                        tool_name,
                        &mut native,
                        budget,
                        Some(tool_call_id),
                    );
                    candidate = Value::String(ingress.model_facing.clone());
                    native_input = Some((native, ingress));
                }
                let Some(handler) = self.resolve_handler(key) else {
                    degraded = Some(DegradedReason::Unavailable);
                    continue;
                };
                let response = match make_payload_request(
                    key,
                    descriptor,
                    &candidate,
                    ContextPhase::Admission,
                    caller,
                ) {
                    Ok(request) => {
                        self.invoke_request(
                            key, descriptor, request, caller, handler, cancel, policy, None,
                        )
                        .await
                    }
                    Err(error) => Err(error),
                };
                match response {
                    Ok(response) => {
                        candidate = response.output;
                        committed = Some(key.clone());
                    }
                    Err(error) if error.prevents_fallback() => return Err(error),
                    Err(error) => degraded = Some(error.degraded_reason()),
                }
            }
        }
        self.revalidate_policy(caller, policy).await?;
        check_cancel(cancel)?;
        if let Some(key) = committed {
            let original = crate::providers::message::value_as_model_text(value);
            let text = crate::providers::message::value_as_model_text(&candidate);
            let result = crate::tools::result_processing::apply_result_budget(
                tool_call_id,
                tool_name,
                &text,
                store,
                budget,
                (candidate != *value).then_some(original.as_ref()),
                recovery,
            );
            *value = candidate;
            return Ok(AdmissionOutcome {
                result,
                owner: ContextOwner::Plugin(key),
                degraded,
            });
        }
        if policy.mode != ContextMode::BuiltinAllowed {
            return Ok(AdmissionOutcome {
                result: Self::raw_tool_output(value),
                owner: ContextOwner::Raw,
                degraded,
            });
        }
        let result = if let Some((native, ingress)) = native_input {
            *value = native;
            crate::tools::result_processing::apply_result_budget(
                tool_call_id,
                tool_name,
                &ingress.model_facing,
                store,
                budget,
                ingress.reduced_from.as_deref(),
                recovery,
            )
        } else {
            self.admit_tool_output(tool_name, tool_call_id, value, budget, store, recovery)
        };
        Ok(AdmissionOutcome {
            result,
            owner: degraded.map_or(ContextOwner::Builtin, |reason| {
                ContextOwner::BuiltinFallback {
                    plugin: selected_key.unwrap_or(capability_key).into(),
                    reason,
                }
            }),
            degraded,
        })
    }

    pub(crate) fn raw_tool_output(
        value: &Value,
    ) -> crate::tools::result_processing::ProcessedResult {
        let text = crate::providers::message::value_as_model_text(value).into_owned();
        crate::tools::result_processing::ProcessedResult {
            tokens_in_context: estimate_tokens_smart(&text),
            text,
            persisted_path: None,
        }
    }

    /// Alias kept explicit for adapters that model this as an async admission.
    pub async fn admit_tool_output_async(
        &self,
        capability_key: &str,
        tool_name: &str,
        tool_call_id: &str,
        value: &mut Value,
        budget: Option<usize>,
        store: Option<&crate::tools::result_store::ToolResultStore>,
        recovery: crate::tools::result_processing::RecoveryTools,
        caller: &AuthenticatedCaller,
        cancel: Option<&CancellationToken>,
    ) -> Result<AdmissionOutcome, ContextFabricError> {
        self.admit_tool_output_with_context(
            capability_key,
            tool_name,
            tool_call_id,
            value,
            budget,
            store,
            recovery,
            caller,
            cancel,
        )
        .await
    }

    /// Run the existing compactor only when no external replace/bundle owner
    /// can commit. Compose owners then run in stable registry order.
    pub async fn compact(
        &self,
        messages: &mut Vec<UnifiedMessage>,
        fresh_tail: usize,
        transient_tail: usize,
        session_id: Option<&str>,
        caller: &AuthenticatedCaller,
        cancel: Option<&CancellationToken>,
    ) -> Result<CompactionOutcome, ContextFabricError> {
        check_cancel(cancel)?;
        if session_id.is_some_and(|session| session != caller.session_id()) {
            return Err(ContextFabricError::PolicyChanged);
        }
        let policy = &self.policy_for(caller).await?;
        if policy.mode == ContextMode::Off {
            return Ok(CompactionOutcome {
                result: CompactResult {
                    tokens_before: 0,
                    tokens_after: 0,
                    strategy_used: CompactStrategy::Skipped {
                        reason: "context processing disabled".into(),
                    },
                },
                owner: ContextOwner::Raw,
                degraded: None,
                skipped_observers: vec![],
            });
        }
        self.notify_lifecycle(ContextLifecycleEvent::BeforeCompaction, caller, cancel)
            .await;
        check_cancel(cancel)?;
        let original = messages.clone();
        let entries = self.phase_entries(ContextPhase::Compaction, policy).await?;
        let skipped_observers = entries
            .iter()
            .filter(|(_, _, mode)| *mode == ContextCapabilityMode::Observer)
            .map(|(key, _, _)| key.clone())
            .collect::<Vec<_>>();
        let mut degraded = None;
        let mut current = original.clone();
        let mut strategy = None;
        let mut selected_owner = None;

        for (key, descriptor, _) in entries.iter().filter(|(_, _, mode)| {
            matches!(
                mode,
                ContextCapabilityMode::Replace | ContextCapabilityMode::Bundle
            )
        }) {
            let Some(handler) = self.resolve_handler(key) else {
                degraded = Some(DegradedReason::Unavailable);
                continue;
            };
            match self
                .invoke_messages(
                    policy,
                    key,
                    descriptor,
                    &original,
                    fresh_tail,
                    transient_tail,
                    ContextPhase::Compaction,
                    caller,
                    handler,
                    cancel,
                    None,
                    None,
                )
                .await
            {
                Ok(candidate) => {
                    current = candidate;
                    strategy = Some(CompactStrategy::Plugin {
                        capability: key.clone(),
                    });
                    selected_owner = Some(ContextOwner::Plugin(key.clone()));
                    break;
                }
                Err(error) if error.prevents_fallback() => return Err(error),
                Err(error) => degraded = Some(error.degraded_reason()),
            }
        }

        check_cancel(cancel)?;
        if strategy.is_none() && policy.mode == ContextMode::BuiltinAllowed {
            self.revalidate_policy(caller, policy).await?;
            if let Some(compactor) = &self.compactor {
                match self
                    .run_native(
                        cancel,
                        compactor.compact_uncached(&mut current, fresh_tail, transient_tail),
                    )
                    .await??
                {
                    SummarizerOutcome::Summary(_) => strategy = Some(CompactStrategy::LlmSummary),
                    SummarizerOutcome::Failed => degraded = Some(DegradedReason::Unavailable),
                    SummarizerOutcome::Cancelled => return Err(ContextFabricError::Cancelled),
                }
            }
        }
        let mut owner = selected_owner.unwrap_or_else(|| {
            if strategy.is_none() {
                return ContextOwner::Raw;
            }
            if degraded.is_some() {
                ContextOwner::BuiltinFallback {
                    plugin: entries
                        .iter()
                        .find(|(_, _, mode)| {
                            matches!(
                                mode,
                                ContextCapabilityMode::Replace | ContextCapabilityMode::Bundle
                            )
                        })
                        .map(|(key, _, _)| key.clone())
                        .unwrap_or_default(),
                    reason: degraded.unwrap_or(DegradedReason::Unavailable),
                }
            } else {
                ContextOwner::Builtin
            }
        });
        for (key, descriptor, _) in entries.iter().filter(|(_, _, mode)| {
            matches!(
                mode,
                ContextCapabilityMode::Compose | ContextCapabilityMode::Interceptor
            )
        }) {
            let Some(handler) = self.resolve_handler(key) else {
                degraded = Some(DegradedReason::Unavailable);
                continue;
            };
            match self
                .invoke_messages(
                    policy,
                    key,
                    descriptor,
                    &current,
                    fresh_tail,
                    transient_tail,
                    ContextPhase::Compaction,
                    caller,
                    handler,
                    cancel,
                    None,
                    None,
                )
                .await
            {
                Ok(candidate) => {
                    current = candidate;
                    owner = ContextOwner::Plugin(key.clone());
                }
                Err(error) if error.prevents_fallback() => return Err(error),
                Err(error) => degraded = Some(error.degraded_reason()),
            }
        }
        check_cancel(cancel)?;
        let strategy = if let ContextOwner::Plugin(capability) = &owner {
            CompactStrategy::Plugin {
                capability: capability.clone(),
            }
        } else {
            strategy.unwrap_or_else(|| CompactStrategy::Skipped {
                reason: "no authorized summary available".into(),
            })
        };
        self.notify_lifecycle(ContextLifecycleEvent::AfterCompaction, caller, cancel)
            .await;
        self.revalidate_policy(caller, policy).await?;
        check_cancel(cancel)?;
        *messages = current;
        Ok(CompactionOutcome {
            result: measured_compact_result(&original, messages, strategy),
            owner,
            degraded,
            skipped_observers,
        })
    }

    /// Summarize an event-log slice without changing manual compaction's cut,
    /// focus, user instructions, savings gate or atomic store transaction.
    #[allow(clippy::too_many_arguments)]
    pub async fn summarize_slice(
        &self,
        messages: &[UnifiedMessage],
        focus: Option<&str>,
        instructions: Option<&str>,
        native: Option<&ContextCompactor>,
        caller: &AuthenticatedCaller,
        cancel: Option<&CancellationToken>,
    ) -> Result<(String, ContextOwner), ContextFabricError> {
        self.summarize_slice_checked(messages, focus, instructions, native, caller, cancel, None)
            .await
    }

    pub(crate) async fn summarize_slice_checked(
        &self,
        messages: &[UnifiedMessage],
        focus: Option<&str>,
        instructions: Option<&str>,
        native: Option<&ContextCompactor>,
        caller: &AuthenticatedCaller,
        cancel: Option<&CancellationToken>,
        check: Option<&HandoffCheck<'_>>,
    ) -> Result<(String, ContextOwner), ContextFabricError> {
        check_cancel(cancel)?;
        let policy = &self.policy_for(caller).await?;
        if policy.mode == ContextMode::Off {
            return Err(ContextFabricError::NoSummary);
        }
        self.notify_lifecycle(ContextLifecycleEvent::BeforeCompaction, caller, cancel)
            .await;
        check_cancel(cancel)?;
        let entries = self.phase_entries(ContextPhase::Compaction, policy).await?;
        let mut summary: Option<String> = None;
        let mut owner = ContextOwner::Builtin;
        let mut failed_owner = None;
        for (key, descriptor, mode) in &entries {
            if !matches!(
                mode,
                ContextCapabilityMode::Replace | ContextCapabilityMode::Bundle
            ) {
                continue;
            }
            let Some(handler) = self.resolve_handler(key) else {
                failed_owner = Some(key.clone());
                continue;
            };
            let payload = serde_json::json!({
                "messages": safe_project(messages), "focus": focus,
                "instructions": instructions, "summary": null,
            });
            let response = match make_payload_request(
                key,
                descriptor,
                &payload,
                ContextPhase::Compaction,
                caller,
            ) {
                Ok(request) => {
                    self.invoke_request(
                        key, descriptor, request, caller, handler, cancel, policy, check,
                    )
                    .await
                }
                Err(error) => Err(error),
            };
            match response {
                Ok(result)
                    if result
                        .output
                        .as_str()
                        .is_some_and(|body| !body.trim().is_empty()) =>
                {
                    summary = result.output.as_str().map(str::to_owned);
                    owner = ContextOwner::Plugin(key.clone());
                    break;
                }
                Err(error) if error.prevents_fallback() => return Err(error),
                _ => failed_owner = Some(key.clone()),
            }
        }
        if summary.is_none() && policy.mode == ContextMode::BuiltinAllowed {
            self.revalidate_policy(caller, policy).await?;
            if let Some(compactor) = native {
                match self
                    .run_native(
                        cancel,
                        compactor.summarize_slice_strict(messages, focus, instructions, check),
                    )
                    .await??
                {
                    SummarizerOutcome::Summary(body) => summary = Some(body),
                    SummarizerOutcome::Failed => (),
                    SummarizerOutcome::Cancelled => return Err(ContextFabricError::Cancelled),
                }
            }
            if let Some(plugin) = failed_owner {
                owner = ContextOwner::BuiltinFallback {
                    plugin,
                    reason: DegradedReason::Unavailable,
                };
            }
        }

        for (key, descriptor, mode) in &entries {
            if !matches!(
                mode,
                ContextCapabilityMode::Compose | ContextCapabilityMode::Interceptor
            ) {
                continue;
            }
            let Some(handler) = self.resolve_handler(key) else {
                continue;
            };
            let payload = serde_json::json!({
                "messages": safe_project(messages), "focus": focus,
                "instructions": instructions, "summary": summary,
            });
            let response = match make_payload_request(
                key,
                descriptor,
                &payload,
                ContextPhase::Compaction,
                caller,
            ) {
                Ok(request) => {
                    self.invoke_request(
                        key, descriptor, request, caller, handler, cancel, policy, check,
                    )
                    .await
                }
                Err(error) => Err(error),
            };
            match response {
                Ok(result) => {
                    if let Some(candidate) = result.output.as_str().filter(|s| !s.trim().is_empty())
                    {
                        summary = Some(candidate.to_owned());
                        owner = ContextOwner::Plugin(key.clone());
                    }
                }
                Err(error) if error.prevents_fallback() => return Err(error),
                Err(_) => {}
            }
        }
        check_cancel(cancel)?;
        self.notify_lifecycle(ContextLifecycleEvent::AfterCompaction, caller, cancel)
            .await;
        self.revalidate_policy(caller, policy).await?;
        check_cancel(cancel)?;
        Ok((summary.ok_or(ContextFabricError::NoSummary)?, owner))
    }

    fn resolve_handler(&self, key: &str) -> Option<Arc<dyn ContextHandler>> {
        self.handler_resolver
            .as_ref()
            .and_then(|resolver| resolver(key))
            .or_else(|| self.handlers.get(key).cloned())
    }

    async fn phase_entries(
        &self,
        phase: ContextPhase,
        policy: &PolicySnapshot,
    ) -> Result<Vec<(String, ContextCapabilityDescriptor, ContextCapabilityMode)>, ContextFabricError>
    {
        let registry = self.registry.read().await;
        let mut entries = Vec::new();
        for (key, mode, phases) in &policy.owners {
            if phases.contains(&phase) {
                let registration = registry
                    .resolve_context(key)
                    .ok_or(ContextFabricError::PolicyChanged)?;
                entries.push((key.clone(), registration.descriptor.clone(), *mode));
            }
        }
        Ok(entries)
    }

    async fn invoke_messages(
        &self,
        policy: &PolicySnapshot,
        key: &str,
        descriptor: &ContextCapabilityDescriptor,
        messages: &[UnifiedMessage],
        fresh_tail: usize,
        transient_tail: usize,
        phase: ContextPhase,
        caller: &AuthenticatedCaller,
        handler: Arc<dyn ContextHandler>,
        cancel: Option<&CancellationToken>,
        pressure: Option<&ContextPressure>,
        check: Option<&HandoffCheck<'_>>,
    ) -> Result<Vec<UnifiedMessage>, ContextFabricError> {
        // Keep source coordinates separate from projection: reasoning removal can
        // delete entire messages, so projected indices cannot address native data.
        let window = if phase == ContextPhase::Preflight {
            0..self.preflight.external_cut(
                messages,
                pressure.ok_or(ContextFabricError::PreflightGated)?,
                fresh_tail,
            )
        } else {
            self.compactor
                .as_ref()
                .map_or_else(
                    || {
                        ContextCompactor::window_for_config(
                            &CompactorConfig::default(),
                            messages,
                            fresh_tail,
                            transient_tail,
                        )
                    },
                    |compactor| compactor.compression_window(messages, fresh_tail, transient_tail),
                )
                .ok_or(ContextFabricError::PreflightGated)?
        };
        if window.is_empty() {
            return Err(ContextFabricError::PreflightGated);
        }
        let projected = safe_project(&messages[window.clone()]);
        let public_original = serde_json::to_value(&projected)
            .map_err(|e| ContextFabricError::Serialization(e.to_string()))?;
        let request = make_request_from_projected(key, descriptor, projected, phase, caller)?;
        let response = self
            .invoke_request(
                key, descriptor, request, caller, handler, cancel, policy, check,
            )
            .await?;
        let mut candidate: Vec<UnifiedMessage> = serde_json::from_value(response.output)
            .map_err(|e| ContextFabricError::MalformedOutput(e.to_string()))?;
        for message in &candidate {
            for block in message.content_blocks() {
                if matches!(
                    block,
                    ContentBlock::Thinking { .. }
                        | ContentBlock::ToolCall {
                            thought_signature: Some(_),
                            ..
                        }
                ) {
                    return Err(ContextFabricError::MalformedOutput(
                        "plugin inserted private protocol metadata".into(),
                    ));
                }
            }
        }
        let original_value = serde_json::to_value(&candidate)
            .map_err(|e| ContextFabricError::Serialization(e.to_string()))?;
        crate::providers::message::normalize_tool_pairs(&mut candidate);
        let normalized_candidate = serde_json::to_value(&candidate)
            .map_err(|e| ContextFabricError::Serialization(e.to_string()))?;
        if normalized_candidate != original_value {
            return Err(ContextFabricError::MalformedOutput(
                "tool-call/result pairing changed".into(),
            ));
        }
        if normalized_candidate == public_original {
            // Projection may have removed whole private-only messages. Preserve
            // the complete native frame when the plugin kept its public view.
            candidate = messages[window.clone()].to_vec();
        } else {
            super::protocol_frames::restore_private_frames(
                &messages[window.clone()],
                &mut candidate,
            )?;
        }
        let mut staged = messages[..window.start].to_vec();
        staged.extend(candidate);
        staged.extend_from_slice(&messages[window.end..]);
        let encoded = serde_json::to_value(&staged)
            .map_err(|e| ContextFabricError::Serialization(e.to_string()))?;
        let mut paired = staged.clone();
        crate::providers::message::normalize_tool_pairs(&mut paired);
        if serde_json::to_value(&paired)
            .map_err(|e| ContextFabricError::Serialization(e.to_string()))?
            != encoded
        {
            return Err(ContextFabricError::MalformedOutput(
                "stitched history contains orphaned tool messages".into(),
            ));
        }
        check_cancel(cancel)?;
        if let Some(pressure) = pressure {
            self.preflight
                .accept_external_candidate(messages, staged, pressure)
                .ok_or(ContextFabricError::PreflightGated)
        } else {
            Ok(staged)
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn invoke_request(
        &self,
        key: &str,
        descriptor: &ContextCapabilityDescriptor,
        request: ContextCapabilityRequest,
        caller: &AuthenticatedCaller,
        handler: Arc<dyn ContextHandler>,
        cancel: Option<&CancellationToken>,
        policy: &PolicySnapshot,
        check: Option<&HandoffCheck<'_>>,
    ) -> Result<ContextTransformResult, ContextFabricError> {
        self.revalidate_policy(caller, policy).await?;
        let mut bound = caller.clone();
        bound.session_epoch = policy.session_epoch;
        {
            let registry = self.pin_authorization(caller, policy).await?;
            let grant = registry
                .resolve_context(key)
                .and_then(|r| r.grant_for_session(caller.session_id()))
                .ok_or(ContextFabricError::PolicyChanged)?;
            bound.grant_issuance = Some(grant.issuance);
        }
        let caller = &bound;
        let admitted_descriptor = self
            .validate_grant(key, descriptor, &request, caller)
            .await?;
        if request.snapshot.as_ref().is_some_and(|snapshot| {
            super::privacy::contains_recognised_credential(&snapshot.payload)
        }) {
            return Err(ContextFabricError::SensitiveInput);
        }
        // Dropping a timed-out future cannot stop a queued blocking worker.
        let delivery = cancel
            .map(CancellationToken::child_token)
            .unwrap_or_default();
        let _cancel_on_drop = delivery.clone().drop_guard();
        let mut delivery = self.delivery(caller, policy, delivery).await?;
        if let Some(check) = check {
            delivery.handoff = Some(check.delivery_lease().await?);
        }
        let handoff = delivery.handoff.clone();
        let response = self
            .run_with_cancel(
                cancel,
                handler.invoke_guarded(request.clone(), caller, delivery),
            )
            .await?;
        if handoff.is_some_and(|lease| !matches!(lease.has_changed(), Ok(false))) {
            return Err(ContextFabricError::PolicyChanged);
        }
        let response = response.map_err(ContextFabricError::Handler)?;
        self.revalidate_policy(caller, policy).await?;
        let post_descriptor = self
            .validate_grant(key, descriptor, &request, caller)
            .await?;
        if post_descriptor != admitted_descriptor || post_descriptor != *descriptor {
            return Err(ContextFabricError::Registry(
                ContextRegistryError::DescriptorMismatch(key.to_string()),
            ));
        }
        response
            .validate_for(
                &request
                    .admit(&post_descriptor, caller)
                    .map_err(ContextFabricError::Contract)?,
            )
            .map_err(ContextFabricError::Contract)?;
        let serialized = serde_json::to_vec(&response.output)
            .map_err(|e| ContextFabricError::Serialization(e.to_string()))?;
        let measured_tokens =
            estimate_tokens_smart(std::str::from_utf8(&serialized).unwrap_or_default()) as u64;
        if response.output_bytes < serialized.len() as u64
            || response.output_tokens < measured_tokens
        {
            return Err(ContextFabricError::MalformedOutput(
                "result measurements underestimate serialized output".into(),
            ));
        }
        if response.output_bytes > post_descriptor.output_budget.max_bytes
            || response.output_tokens > post_descriptor.output_budget.max_tokens
        {
            return Err(ContextFabricError::OutputExceedsBudget);
        }
        Ok(response)
    }

    pub(crate) async fn delivery(
        &self,
        caller: &AuthenticatedCaller,
        policy: &PolicySnapshot,
        cancel: CancellationToken,
    ) -> Result<ContextDelivery, ContextFabricError> {
        let (settings, lease) = self
            .session_store()
            .ok_or_else(|| ContextFabricError::Policy("session store unavailable".into()))?
            .context_policy_lease(caller)
            .await
            .map_err(|e| ContextFabricError::Policy(e.to_string()))?;
        if settings.version != policy.policy_version
            || settings.session_epoch != policy.session_epoch
            || settings.mode != policy.mode
        {
            return Err(ContextFabricError::PolicyChanged);
        }
        if settings.mode == ContextMode::Off || caller.session_id() != policy.session_id {
            return Err(ContextFabricError::PolicyChanged);
        }
        Ok(ContextDelivery {
            handoff: None,
            session: caller.session_id().into(),
            epoch: settings.session_epoch,
            policy: lease,
            cancel,
        })
    }

    async fn validate_grant(
        &self,
        key: &str,
        descriptor: &ContextCapabilityDescriptor,
        request: &ContextCapabilityRequest,
        caller: &AuthenticatedCaller,
    ) -> Result<ContextCapabilityDescriptor, ContextFabricError> {
        let mut registry = self.registry.write().await;
        if registry
            .resolve_context(key)
            .and_then(|r| r.grant_for_session(caller.session_id()))
            .map(|g| g.issuance)
            != caller.grant_issuance
        {
            return Err(ContextFabricError::PolicyChanged);
        }
        let admitted = registry
            .validate_context_grant(key, request, caller, now_seconds())
            .map_err(|error| match error {
                // A contract refusal inside the registry is a contract
                // refusal, not a registry problem: the snapshot carried
                // something the call may not contain (a credential, a
                // budget the grant does not cover). Reporting it as
                // `Registry` would call it "the plugin is unavailable" and
                // tell the operator the wrong thing.
                ContextRegistryError::Contract(contract) => ContextFabricError::Contract(contract),
                other => ContextFabricError::Registry(other),
            })?;
        if admitted.descriptor() != descriptor {
            return Err(ContextFabricError::Registry(
                ContextRegistryError::DescriptorMismatch(key.to_string()),
            ));
        }
        Ok(admitted.descriptor().clone())
    }

    async fn run_native<F, T>(
        &self,
        cancel: Option<&CancellationToken>,
        future: F,
    ) -> Result<T, ContextFabricError>
    where
        F: std::future::Future<Output = T>,
    {
        check_cancel(cancel)?;
        let result = match cancel {
            Some(token) => {
                tokio::select! { biased; _ = token.cancelled() => return Err(ContextFabricError::Cancelled), result = future => result }
            }
            None => future.await,
        };
        check_cancel(cancel)?;
        Ok(result)
    }

    async fn run_with_cancel<F, T>(
        &self,
        cancel: Option<&CancellationToken>,
        future: F,
    ) -> Result<T, ContextFabricError>
    where
        F: std::future::Future<Output = T>,
    {
        let timed = tokio::time::timeout(self.timeout, future);
        match cancel {
            Some(token) => {
                tokio::select! { biased; _ = token.cancelled() => Err(ContextFabricError::Cancelled), result = timed => result.map_err(|_| ContextFabricError::Timeout) }
            }
            None => timed.await.map_err(|_| ContextFabricError::Timeout),
        }
    }
}

fn safe_project(messages: &[UnifiedMessage]) -> Vec<UnifiedMessage> {
    let mut projected = super::protocol_frames::public_messages(messages);
    crate::providers::message::normalize_tool_pairs(&mut projected);
    projected
}

fn make_request_from_projected(
    key: &str,
    descriptor: &ContextCapabilityDescriptor,
    projected: Vec<UnifiedMessage>,
    phase: ContextPhase,
    caller: &AuthenticatedCaller,
) -> Result<ContextCapabilityRequest, ContextFabricError> {
    let payload = serde_json::to_value(projected)
        .map_err(|e| ContextFabricError::Serialization(e.to_string()))?;
    make_payload_request(key, descriptor, &payload, phase, caller)
}

fn make_payload_request(
    _key: &str,
    descriptor: &ContextCapabilityDescriptor,
    payload: &Value,
    phase: ContextPhase,
    caller: &AuthenticatedCaller,
) -> Result<ContextCapabilityRequest, ContextFabricError> {
    let encoded = serde_json::to_vec(payload)
        .map_err(|e| ContextFabricError::Serialization(e.to_string()))?;
    let fingerprint = canonical_fingerprint(payload);
    let snapshot = ContextSnapshot {
        snapshot_id: format!("context-fabric-{}", now_millis()),
        session_id: caller.session_id().to_string(),
        input_fingerprint: fingerprint.clone(),
        scope: ContextScope {
            namespace: ContextNamespace::Session,
            handles: Vec::new(),
        },
        token_count: estimate_tokens_smart(std::str::from_utf8(&encoded).unwrap_or_default())
            as u64,
        byte_count: encoded.len() as u64,
        payload: payload.clone(),
    };
    let operation = match phase {
        ContextPhase::Admission => ContextOperation::Admit,
        ContextPhase::Preflight => ContextOperation::Preflight,
        ContextPhase::Compaction => ContextOperation::Compact,
        ContextPhase::Recovery => ContextOperation::Restore,
        ContextPhase::Search => ContextOperation::Search,
        ContextPhase::Status => ContextOperation::Status,
        ContextPhase::Lifecycle => ContextOperation::Notify,
    };
    Ok(ContextCapabilityRequest {
        request_id: format!("context-fabric-{}", now_millis()),
        capability_id: descriptor.id.clone(),
        api_version: CONTEXT_CAPABILITY_API_VERSION.to_string(),
        phase,
        operation,
        budget: None,
        input_budget: Some(descriptor.input_budget),
        output_budget: Some(descriptor.output_budget),
        input_fingerprint: Some(fingerprint),
        snapshot: Some(snapshot),
    })
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

fn message_tokens(messages: &[UnifiedMessage]) -> usize {
    estimate_tokens_smart(&serde_json::to_string(messages).unwrap_or_default())
}

fn freed_tokens(before: &[UnifiedMessage], after: &[UnifiedMessage]) -> usize {
    message_tokens(before).saturating_sub(message_tokens(after))
}

fn measured_compact_result(
    before: &[UnifiedMessage],
    after: &[UnifiedMessage],
    strategy: CompactStrategy,
) -> CompactResult {
    CompactResult {
        tokens_before: estimate_tokens_smart(&serde_json::to_string(before).unwrap_or_default()),
        tokens_after: estimate_tokens_smart(&serde_json::to_string(after).unwrap_or_default()),
        strategy_used: strategy,
    }
}

fn check_cancel(cancel: Option<&CancellationToken>) -> Result<(), ContextFabricError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        Err(ContextFabricError::Cancelled)
    } else {
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum ContextFabricError {
    #[error("context policy unavailable: {0}")]
    Policy(String),
    #[error("context policy or grant changed")]
    PolicyChanged,
    #[error("no authorized summary available")]
    NoSummary,
    #[error("context registry rejected call: {0}")]
    Registry(#[from] ContextRegistryError),
    #[error("context contract rejected call: {0}")]
    Contract(#[from] ContextContractError),
    #[error("context handler failed: {0}")]
    Handler(String),
    #[error("context handler timed out")]
    Timeout,
    #[error("context operation was cancelled")]
    Cancelled,
    #[error("context output is malformed: {0}")]
    MalformedOutput(String),
    #[error("protected context tail changed")]
    ProtectedTailChanged,
    #[error("context output serialization failed: {0}")]
    Serialization(String),
    #[error("builtin {0} is unavailable")]
    BuiltinUnavailable(&'static str),
    #[error("builtin compaction failed: {0}")]
    Compaction(String),
    #[error("external preflight candidate did not pass pressure/cache gates")]
    PreflightGated,
    #[error("context snapshot contains a recognised credential")]
    SensitiveInput,
    #[error("context result exceeds the descriptor output budget")]
    OutputExceedsBudget,
}

impl ContextFabricError {
    fn prevents_fallback(&self) -> bool {
        matches!(
            self,
            Self::Cancelled | Self::Policy(_) | Self::PolicyChanged
        )
    }
    fn degraded_reason(&self) -> DegradedReason {
        match self {
            Self::Timeout => DegradedReason::Timeout,
            Self::Cancelled => DegradedReason::Timeout,
            Self::Contract(_)
            | Self::MalformedOutput(_)
            | Self::ProtectedTailChanged
            | Self::Serialization(_)
            | Self::PreflightGated
            | Self::SensitiveInput
            | Self::OutputExceedsBudget => DegradedReason::InvalidContract,
            Self::Policy(_)
            | Self::PolicyChanged
            | Self::NoSummary
            | Self::BuiltinUnavailable(_)
            | Self::Registry(_)
            | Self::Handler(_)
            | Self::Compaction(_) => DegradedReason::Unavailable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_projection_drops_thinking_and_tool_signatures() {
        let messages = vec![UnifiedMessage::Assistant {
            content: vec![
                ContentBlock::Thinking {
                    thinking: "secret".into(),
                    signature: Some("sig".into()),
                    earlier_turn: false,
                },
                ContentBlock::ToolCall {
                    id: "c".into(),
                    name: "x".into(),
                    arguments: serde_json::json!({}),
                    thought_signature: Some("tool-sig".into()),
                },
            ],
        }];
        let projected = safe_project(&messages);
        let encoded = serde_json::to_string(&projected).unwrap();
        assert!(!encoded.contains("secret"));
        assert!(!encoded.contains("tool-sig"));
    }
}
