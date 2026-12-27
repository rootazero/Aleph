//! Prepare the current canonical Tool for a durable recovery candidate.

use futures::future::BoxFuture;

use crate::capability::facade::{BackendLease, Reference, Zahir};
use crate::capability::ownership::VisibilityScope;
use crate::capability::zahir_facade::ZahirFacade;

use crate::session::events::{now_ms, SessionEvent, TurnId};
use crate::session::replay::{
    ReplayCandidate, ReplayContractLease, ReplayInvocation, ReplayInvoker, ReplayOutcome,
    ReplayPermit, ReplayPrepare, ReplayPreparer,
};
use crate::session::store::{ReplayClaim, SessionEventStore};
use crate::session::tool_execution::ToolExecutionKey;
use crate::session::{SessionError, SessionId};
use crate::sync_primitives::Arc;
use crate::tools::descriptor::{ReplayPolicy, ToolCallIdentity};
use crate::tools::handlers::ToolHandler;
use crate::tools::registry::{CanonicalEntryLease, ToolHandlerRegistry};

/// Sealed replay eligibility for one captured Safe handler generation.
/// No public constructor, mutable fields, Clone, Default or serde support.
pub(crate) struct ReplayAdmissionToken {
    call_id: String,
    tool_name: String,
    identity: ToolCallIdentity,
    input: serde_json::Value,
    actor: Option<String>,
}

impl ReplayAdmissionToken {
    fn new(
        call_id: String,
        tool_name: String,
        identity: ToolCallIdentity,
        input: serde_json::Value,
    ) -> Self {
        Self {
            call_id,
            tool_name,
            identity,
            input,
            actor: crate::identity::current_actor(),
        }
    }

    pub(crate) fn matches(
        &self,
        call_id: &str,
        name: &str,
        identity: &ToolCallIdentity,
        input: &serde_json::Value,
        actor: Option<&str>,
    ) -> bool {
        self.identity.replay_policy == ReplayPolicy::Safe
            && self.call_id == call_id
            && self.tool_name == name
            && self.identity == *identity
            && self.input == *input
            && self.actor.as_deref() == actor
    }
}

/// Concrete [`ReplayPreparer`] for the orchestrator bridge.
pub struct ReplayAdapter {
    registry: Arc<ToolHandlerRegistry>,
    facade: Option<Arc<ZahirFacade>>,
}

impl ReplayAdapter {
    #[must_use]
    pub fn new(registry: Arc<ToolHandlerRegistry>, facade: Arc<ZahirFacade>) -> Self {
        Self {
            registry,
            facade: Some(facade),
        }
    }

    #[cfg(test)]
    fn fixture(registry: Arc<ToolHandlerRegistry>) -> Self {
        Self {
            registry,
            facade: None,
        }
    }

    fn capture(&self, candidate: &ReplayCandidate) -> Option<CapturedReplay> {
        let lease = self.registry.capture_replay_entry(&candidate.tool_name)?;
        let entry = lease.entry();
        let stored = candidate.identity;
        let current = ToolCallIdentity::from_descriptor(&entry.descriptor);
        if entry.cold.is_some()
            || stored.replay_policy != ReplayPolicy::Safe
            || current.replay_policy != ReplayPolicy::Safe
            || stored.schema_version != current.schema_version
            || stored.replay_contract_fingerprint != current.replay_contract_fingerprint
            || stored.replay_contract_fingerprint.is_none()
        {
            return None;
        }
        let authority = if let Some(facade) = &self.facade {
            if !crate::builtin_tools::runtime_control::MemoryRuntimeStatusTool::owns_replay_contract(
                &entry.descriptor,
                &candidate.input,
            ) {
                return None;
            }
            let Ok(backend) = facade.resolve_with_capture(
                Reference {
                    id: crate::capability::descriptor::CapabilityId {
                        namespace: crate::capability::backend::TOOL_NAMESPACE.into(),
                        name: entry.descriptor.name.clone(),
                    },
                    visibility: VisibilityScope::default(),
                },
                lease.clone(),
            ) else {
                return None;
            };
            Some((facade.clone(), backend))
        } else {
            None
        };
        Some(CapturedReplay {
            authority,
            registry: self.registry.clone(),
            lease,
        })
    }
}

impl ReplayPreparer for ReplayAdapter {
    fn capture_contract(
        &self,
        candidate: &ReplayCandidate,
    ) -> Option<Box<dyn ReplayContractLease>> {
        Some(Box::new(self.capture(candidate)?))
    }

    fn prepare(&self, session: &SessionId, candidate: &ReplayCandidate) -> ReplayPrepare {
        let Some(capture) = self.capture(candidate) else {
            return ReplayPrepare::Refused;
        };
        let entry = capture.lease.entry();
        let current = ToolCallIdentity::from_descriptor(&entry.descriptor);
        let key = &candidate.dispatch.key;
        let invoker = PermitInvoker {
            handler: entry.handler.clone(),
            admission: ReplayAdmissionToken::new(
                key.call_id.clone(),
                candidate.tool_name.clone(),
                current,
                candidate.input.clone(),
            ),
            call_id: key.call_id.clone(),
            turn_id: key.turn_id,
            max_result_tokens: entry.max_result_tokens,
            effective_input: candidate.input.clone(),
            capture,
        };
        ReplayPrepare::Ready(ReplayPermit::new(
            session.clone(),
            candidate.clone(),
            Box::new(invoker),
        ))
    }
}

struct CapturedReplay {
    authority: Option<(Arc<ZahirFacade>, BackendLease)>,
    registry: Arc<ToolHandlerRegistry>,
    lease: CanonicalEntryLease,
}

struct PermitInvoker {
    capture: CapturedReplay,
    handler: Arc<dyn ToolHandler>,
    admission: ReplayAdmissionToken,
    call_id: String,
    turn_id: TurnId,
    max_result_tokens: Option<usize>,
    effective_input: serde_json::Value,
}

impl ReplayContractLease for CapturedReplay {
    fn is_current(&self) -> bool {
        self.registry
            .capture_replay_entry(&self.lease.entry().descriptor.name)
            .is_some_and(|current| self.lease.validate_capture(&current))
            && self
                .authority
                .as_ref()
                .is_none_or(|(facade, lease)| facade.validate_lease(lease).is_ok())
    }
}

impl ReplayInvoker for PermitInvoker {
    fn invoke<'a>(
        self: Box<Self>,
        store: &'a dyn SessionEventStore,
        claim: &'a ReplayClaim,
    ) -> BoxFuture<'a, Result<ReplayInvocation, SessionError>> {
        Box::pin(async move {
            if !store.validates_replay_claim(claim).await?
                || !self.capture.is_current()
                || !claim.effect_allows_entry()
            {
                return Ok(ReplayInvocation::Refused);
            }
            // Keep the exact captured lease available through outcome delivery.
            let PermitInvoker {
                capture,
                handler,
                admission,
                call_id,
                turn_id,
                max_result_tokens,
                effective_input,
            } = *self;
            let invocation = crate::tools::dispatch_verdict::with_replay_admission(
                admission,
                handler.invoke(effective_input),
            );
            let result = crate::approval::with_call_identity(
                Some(crate::approval::CallIdentity {
                    call_id: call_id.clone(),
                    turn_id,
                }),
                invocation,
            )
            .await;
            #[cfg(feature = "test-helpers")]
            if capture.authority.is_some() {
                crate::session::replay_qa::observe("replay-entry").await;
            }
            if !store.validates_replay_claim(claim).await? {
                return Ok(ReplayInvocation::Refused);
            }
            let at = now_ms();
            let name = &capture.lease.entry().descriptor.name;
            let result = match result {
                Ok(mut output) if capture.authority.is_some() => {
                    let budget = crate::tools::result_processing::resolve_result_budget(
                        name,
                        max_result_tokens,
                    );
                    let ingress = crate::tool_output::ingress::clean_for_ingress_of(
                        name,
                        &mut output.value,
                        budget,
                        Some(&call_id),
                    );
                    if budget.is_some_and(|limit| {
                        crate::context::budget::pressure::estimate_tokens_smart(
                            &ingress.model_facing,
                        ) > limit
                    }) {
                        None
                    } else {
                        output.value = serde_json::Value::String(ingress.model_facing);
                        Some(Ok(output))
                    }
                }
                result => Some(result),
            };
            let event = match result {
                Some(Ok(output)) => SessionEvent::ToolResult {
                    turn_id,
                    call_id,
                    output,
                    at,
                },
                Some(Err(error)) => SessionEvent::ToolError {
                    turn_id,
                    call_id,
                    error: crate::tools::ScopedToolService::sanitize_tool_error(name, error)
                        .to_string(),
                    delivery_unavailable: false,
                    at,
                },
                None => crate::session::replay::delivery_unavailable(&ToolExecutionKey {
                    turn_id,
                    call_id,
                }),
            };
            Ok(ReplayInvocation::Outcome(ReplayOutcome::new(
                event,
                move || capture.is_current(),
            )))
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::session::events::ToolOutput;
    use crate::tools::descriptor::{
        ImplementationContract, ToolCapabilityDescriptor, ToolDescriptorLookup, ToolKind,
        SCHEMA_VERSION,
    };
    use crate::tools::service::{ToolDefinition, ToolDefinitionMetadata, ToolError, ToolSource};
    use async_trait::async_trait;
    use serde_json::Value;
    use uuid::Uuid;

    struct FakeHandler {
        name: String,
        fail: bool,
        source: ToolSource,
    }

    #[async_trait]
    impl ToolHandler for FakeHandler {
        async fn invoke(&self, _input: Value) -> Result<ToolOutput, ToolError> {
            if self.fail {
                return Err(ToolError::Execution {
                    name: self.name.clone(),
                    cause: "boom".into(),
                });
            }
            Ok(ToolOutput {
                value: serde_json::json!({"tool": self.name}),
                metadata: Default::default(),
            })
        }
        fn definition(&self) -> ToolDefinition {
            ToolDefinition {
                name: self.name.clone(),
                description: String::new(),
                input_schema: serde_json::json!({}),
                source: self.source.clone(),
                metadata: ToolDefinitionMetadata {
                    idempotent: false,
                    ..Default::default()
                },
            }
        }
    }

    fn desc(name: &str) -> ToolCapabilityDescriptor {
        ToolCapabilityDescriptor {
            name: name.into(),
            kind: ToolKind::Tool,
            schema_version: SCHEMA_VERSION,
            description: String::new(),
            input_schema: serde_json::json!({}),
            source: ToolSource::Builtin,
            replay_policy: ReplayPolicy::Unsafe,
            requires_confirmation: false,
            idempotent: false,
            concurrent_safe: false,
            max_duration_ms: None,
            revision: 0,
            services: Vec::new(),
            implementation_contract: None,
        }
    }

    fn safe_desc(name: &str) -> ToolCapabilityDescriptor {
        let mut d = desc(name);
        d.replay_policy = ReplayPolicy::Safe;
        d.implementation_contract = Some(ImplementationContract {
            id: format!("test:{name}"),
            version: "1".into(),
        });
        d
    }

    fn handler(name: &str, fail: bool) -> Arc<dyn ToolHandler> {
        Arc::new(FakeHandler {
            name: name.into(),
            fail,
            source: ToolSource::Builtin,
        })
    }

    /// Register one Safe tool with an audited implementation contract and
    /// return the registry plus its current durable identity.
    fn register_safe(name: &str) -> (Arc<ToolHandlerRegistry>, ToolCallIdentity) {
        let registry = ToolHandlerRegistry::new();
        registry
            .register(safe_desc(name), handler(name, false))
            .expect("register safe tool");
        let identity =
            ToolDescriptorLookup::tool_call_identity(&registry, name).expect("safe identity");
        (Arc::new(registry), identity)
    }

    fn register_cold_safe(name: &str) -> (Arc<ToolHandlerRegistry>, ToolCallIdentity) {
        let registry = ToolHandlerRegistry::new();
        let plugin_id = "cold-plugin";
        let source = ToolSource::Extension {
            plugin_id: plugin_id.into(),
        };
        let mut descriptor = safe_desc(name);
        descriptor.source = source.clone();
        let handler: Arc<dyn ToolHandler> = Arc::new(FakeHandler {
            name: name.into(),
            fail: false,
            source,
        });
        registry
            .publish_plugin_cold_batch(crate::tools::registry::PluginColdBatch {
                plugin_id: plugin_id.into(),
                owner_generation: 1,
                entries: vec![crate::tools::registry::PluginColdBatchEntry {
                    identity: crate::extension::visibility::PluginToolIdentity {
                        instance: crate::extension::visibility::PluginInstanceKey::global(
                            plugin_id,
                        ),
                        logical_name: name.into(),
                    },
                    descriptor,
                    handler,
                    max_result_tokens: None,
                }],
            })
            .expect("publish cold tool");
        let identity =
            ToolDescriptorLookup::tool_call_identity(&registry, name).expect("cold identity");
        (Arc::new(registry), identity)
    }

    fn session() -> SessionId {
        SessionId::main("replay-adapter-test")
    }

    fn request(name: &str, identity: ToolCallIdentity, input: Option<Value>) -> ReplayCandidate {
        use crate::session::replay::{RecoveryCut, ReplayDispatch};
        use crate::session::tool_execution::{ReplayAttestation, ToolExecutionKey};
        ReplayCandidate {
            dispatch: ReplayDispatch {
                request_seq: 2,
                key: ToolExecutionKey {
                    turn_id: TurnId::nil(),
                    call_id: "call-1".into(),
                },
            },
            cut: RecoveryCut {
                head: 4,
                retirement_generation: 0,
            },
            attempt_id: Uuid::nil(),
            tool_name: name.into(),
            identity,
            input: input.unwrap(),
            attestation: ReplayAttestation::Unsupported,
        }
    }

    async fn admit(
        req: ReplayCandidate,
    ) -> (crate::session::store::SqliteEventStore, ReplayCandidate) {
        use crate::session::replay::fixtures::{append_candidate, replay_store};
        let session = session();
        let store = replay_store(&session).await;
        let req = append_candidate(
            &store,
            &session,
            req.dispatch.key,
            &req.tool_name,
            req.input,
            req.identity,
        )
        .await;
        (store, req)
    }

    async fn invoke(
        permit: ReplayPermit,
        store: &dyn SessionEventStore,
        req: &ReplayCandidate,
    ) -> Option<SessionEvent> {
        use crate::session::store::ReplayClaimResult;
        let ReplayClaimResult::Claimed(mut claim) =
            store.claim_replay_call(&session(), req).await.unwrap()
        else {
            panic!("durable fixture must reserve a claim");
        };
        match permit.invoke(store, &mut claim).await.unwrap() {
            ReplayInvocation::Outcome(outcome) => Some(outcome.deliver(&req.dispatch.key, true)),
            ReplayInvocation::Refused => None,
        }
    }

    #[test]
    fn cold_safe_tool_is_refused_before_replay_claim() {
        let (registry, identity) = register_cold_safe("cold_tool");
        let adapter = ReplayAdapter::fixture(registry);
        let req = request("cold_tool", identity, Some(serde_json::json!({})));
        assert!(matches!(
            adapter.prepare(&session(), &req),
            ReplayPrepare::Refused
        ));
    }
    #[tokio::test]
    async fn some_effective_input_on_safe_tool_is_ready_and_invokes() {
        let (registry, identity) = register_safe("safe_tool");
        let adapter = ReplayAdapter::fixture(registry);
        let req = request("safe_tool", identity, Some(serde_json::json!({"x": 1})));
        let (store, req) = admit(req).await;
        let turn_id = req.dispatch.key.turn_id;

        let permit = match adapter.prepare(&session(), &req) {
            ReplayPrepare::Ready(p) => p,
            ReplayPrepare::Refused => panic!("expected Ready for a Safe, matching tool"),
        };

        // The permit is single-use: it is consumed here exactly once.
        match invoke(permit, &store, &req).await {
            Some(SessionEvent::ToolResult {
                turn_id: t,
                call_id,
                output,
                ..
            }) => {
                assert_eq!(t, turn_id);
                assert_eq!(call_id, "call-1");
                assert_eq!(output.value, serde_json::json!({"tool": "safe_tool"}));
            }
            _ => panic!("expected ToolResult"),
        }
    }

    #[tokio::test]
    async fn closed_registry_is_refused() {
        let (registry, identity) = register_safe("safe_tool");
        let adapter = ReplayAdapter::fixture(registry.clone());
        let (store, req) = admit(request("safe_tool", identity, Some(serde_json::json!({})))).await;
        let ReplayPrepare::Ready(permit) = adapter.prepare(&session(), &req) else {
            panic!("the open registry must prepare this Safe replay");
        };
        registry.close();
        assert!(registry.capture_entry("safe_tool").is_some());
        assert!(matches!(
            adapter.prepare(&session(), &req),
            ReplayPrepare::Refused
        ));
        assert!(invoke(permit, &store, &req).await.is_none());
    }

    #[test]
    fn unknown_tool_name_is_refused() {
        let (registry, identity) = register_safe("safe_tool");
        let adapter = ReplayAdapter::fixture(registry);
        let req = request("missing", identity, Some(serde_json::json!({})));
        assert!(matches!(
            adapter.prepare(&session(), &req),
            ReplayPrepare::Refused
        ));
    }

    #[test]
    fn unsafe_stored_policy_is_refused() {
        let (registry, identity) = register_safe("safe_tool");
        let adapter = ReplayAdapter::fixture(registry);
        let mut stored = identity;
        stored.replay_policy = ReplayPolicy::Unsafe;
        let req = request("safe_tool", stored, Some(serde_json::json!({})));
        assert!(matches!(
            adapter.prepare(&session(), &req),
            ReplayPrepare::Refused
        ));
    }

    #[test]
    fn schema_version_mismatch_is_refused() {
        let (registry, identity) = register_safe("safe_tool");
        let adapter = ReplayAdapter::fixture(registry);
        let mut stored = identity;
        stored.schema_version += 1;
        let req = request("safe_tool", stored, Some(serde_json::json!({})));
        assert!(matches!(
            adapter.prepare(&session(), &req),
            ReplayPrepare::Refused
        ));
    }

    #[test]
    fn fingerprint_drift_is_refused() {
        let (registry, _identity) = register_safe("safe_tool");
        let adapter = ReplayAdapter::fixture(registry);
        // A different audited implementation contract yields a different
        // fingerprint, so the stored identity must refuse even though policy and
        // schema still match.
        let drifted = ToolCallIdentity::from_descriptor(&ToolCapabilityDescriptor {
            implementation_contract: Some(ImplementationContract {
                id: "test:other".into(),
                version: "2".into(),
            }),
            ..safe_desc("safe_tool")
        });
        let req = request("safe_tool", drifted, Some(serde_json::json!({})));
        assert!(matches!(
            adapter.prepare(&session(), &req),
            ReplayPrepare::Refused
        ));
    }

    struct ScopeProbe {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        canonical: Arc<std::sync::OnceLock<std::sync::Weak<dyn ToolHandler>>>,
    }

    #[async_trait]
    impl ToolHandler for ScopeProbe {
        fn definition(&self) -> ToolDefinition {
            handler("scope_probe", false).definition()
        }

        async fn invoke(&self, input: Value) -> Result<ToolOutput, ToolError> {
            use std::sync::atomic::Ordering;
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert!(
                crate::tools::current_dispatch_verdict().is_none(),
                "replay is not dispatch approval"
            );
            let canonical = self.canonical.get().unwrap().upgrade().unwrap();
            // Same task, token present, but each changed tuple must be refused.
            let changed_input = canonical.invoke(serde_json::json!({"changed": true})).await;
            let changed_call = crate::approval::with_call_identity(
                Some(crate::approval::CallIdentity {
                    turn_id: TurnId::nil(),
                    call_id: "other-call".into(),
                }),
                canonical.invoke(input.clone()),
            )
            .await;
            let changed_actor =
                crate::identity::as_actor("other-actor", canonical.invoke(input.clone())).await;
            let child = tokio::spawn(async move {
                let before = crate::tools::current_dispatch_verdict().is_none();
                // Republish even the SAME call identity: only the sealed replay
                // admission must be missing, not merely call correlation.
                let result = crate::approval::with_call_identity(
                    Some(crate::approval::CallIdentity {
                        turn_id: TurnId::nil(),
                        call_id: "call-1".into(),
                    }),
                    canonical.invoke(input),
                )
                .await;
                let after = crate::tools::current_dispatch_verdict().is_none();
                before && after && matches!(result, Err(ToolError::PermissionDenied { .. }))
            })
            .await
            .unwrap();
            assert!(
                crate::tools::current_dispatch_verdict().is_none(),
                "parent replay still has no dispatch proof after child"
            );
            assert_eq!(
                crate::approval::current_tool_call_id().as_deref(),
                Some("call-1")
            );
            Ok(ToolOutput {
                value: serde_json::json!({
                    "input_denied": matches!(changed_input, Err(ToolError::PermissionDenied { .. })),
                    "call_denied": matches!(changed_call, Err(ToolError::PermissionDenied { .. })),
                    "actor_denied": matches!(changed_actor, Err(ToolError::PermissionDenied { .. })),
                    "child_denied_without_dispatch_proof": child,
                }),
                metadata: Default::default(),
            })
        }
    }

    #[tokio::test]
    async fn prepared_safe_replay_has_no_dispatch_proof_and_child_cannot_borrow_admission() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let canonical = Arc::new(std::sync::OnceLock::new());
        let registry = Arc::new(ToolHandlerRegistry::new());
        registry
            .register(
                safe_desc("scope_probe"),
                Arc::new(ScopeProbe {
                    calls: calls.clone(),
                    canonical: canonical.clone(),
                }),
            )
            .unwrap();
        let entry = registry.resolve_entry("scope_probe").unwrap();
        assert!(canonical.set(Arc::downgrade(&entry.handler)).is_ok());
        let req = request(
            "scope_probe",
            ToolCallIdentity::from_descriptor(&entry.descriptor),
            Some(serde_json::json!({"original": true})),
        );
        let (store, req) = admit(req).await;
        assert!(crate::tools::current_dispatch_verdict().is_none());
        let adapter = ReplayAdapter::fixture(registry);
        let permit = match adapter.prepare(&session(), &req) {
            ReplayPrepare::Ready(p) => p,
            ReplayPrepare::Refused => panic!("valid Safe replay must prepare"),
        };
        assert!(
            crate::tools::current_dispatch_verdict().is_none(),
            "prepare never publishes authority"
        );
        let event = invoke(permit, &store, &req).await;
        assert!(
            crate::tools::current_dispatch_verdict().is_none(),
            "replay scope must end"
        );
        assert!(
            crate::approval::current_tool_call_id().is_none(),
            "call correlation must restore"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "only the prepared parent reaches the raw effect"
        );
        match event {
            Some(SessionEvent::ToolResult { output, .. }) => assert_eq!(
                output.value,
                serde_json::json!({
                    "input_denied": true, "call_denied": true, "actor_denied": true,
                    "child_denied_without_dispatch_proof": true,
                })
            ),
            _ => panic!("prepared parent must succeed"),
        }
        let after = crate::approval::with_call_identity(
            Some(crate::approval::CallIdentity {
                turn_id: TurnId::nil(),
                call_id: "call-1".into(),
            }),
            entry.handler.invoke(req.input),
        )
        .await;
        assert!(
            matches!(after, Err(ToolError::PermissionDenied { .. })),
            "same tuple after scope has no admission"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn prepared_replay_refuses_replaced_handler() {
        let registry = Arc::new(ToolHandlerRegistry::new());
        registry
            .register(safe_desc("safe_error"), handler("safe_error", true))
            .unwrap();
        let identity =
            ToolDescriptorLookup::tool_call_identity(registry.as_ref(), "safe_error").unwrap();
        let adapter = ReplayAdapter::fixture(registry.clone());
        let req = request("safe_error", identity, Some(serde_json::json!({})));
        let (store, req) = admit(req).await;
        let permit = match adapter.prepare(&session(), &req) {
            ReplayPrepare::Ready(p) => p,
            _ => panic!("matching Safe tool prepares"),
        };
        registry
            .replace(safe_desc("safe_error"), handler("safe_error", false))
            .unwrap();
        assert!(crate::tools::current_dispatch_verdict().is_none());
        let event = invoke(permit, &store, &req).await;
        assert!(event.is_none());
        assert!(crate::tools::current_dispatch_verdict().is_none());
        assert!(crate::approval::current_tool_call_id().is_none());
        let entry = registry.resolve_entry("safe_error").unwrap();
        let after = crate::approval::with_call_identity(
            Some(crate::approval::CallIdentity {
                turn_id: TurnId::nil(),
                call_id: "call-1".into(),
            }),
            entry.handler.invoke(serde_json::json!({})),
        )
        .await;
        assert!(matches!(after, Err(ToolError::PermissionDenied { .. })));
    }

    #[test]
    fn receipt_lease_rejects_replacement_even_with_an_identical_descriptor() {
        let (registry, identity) = register_safe("receipt");
        let adapter = ReplayAdapter::fixture(registry.clone());
        let req = request("receipt", identity, Some(serde_json::json!({})));
        let lease = adapter.capture_contract(&req).unwrap();
        assert!(lease.is_current());
        registry
            .replace(safe_desc("receipt"), handler("receipt", false))
            .unwrap();
        assert!(!lease.is_current());
        assert!(adapter.capture_contract(&req).unwrap().is_current());
        registry
            .replace(desc("receipt"), handler("receipt", false))
            .unwrap();
        assert!(adapter.capture_contract(&req).is_none());
        assert!(matches!(
            adapter.prepare(&session(), &req),
            ReplayPrepare::Refused
        ));
    }

    #[tokio::test]
    async fn idempotency_expiry_fences_entry_but_preserves_in_flight_result() {
        use crate::session::store::{ReplayClaimResult, ReplayOutcomeResult};
        use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

        struct SlowHandler {
            until: AtomicI64,
            entries: AtomicUsize,
        }
        #[async_trait]
        impl ToolHandler for SlowHandler {
            fn definition(&self) -> ToolDefinition {
                handler("slow", false).definition()
            }
            async fn invoke(&self, input: Value) -> Result<ToolOutput, ToolError> {
                self.entries.fetch_add(1, Ordering::SeqCst);
                let remaining = self.until.load(Ordering::SeqCst) - now_ms();
                if remaining > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(remaining as u64 + 5))
                        .await;
                }
                handler("slow", false).invoke(input).await
            }
        }
        for expired in [true, false] {
            let slow = Arc::new(SlowHandler {
                until: AtomicI64::new(0),
                entries: AtomicUsize::new(0),
            });
            let registry = Arc::new(ToolHandlerRegistry::new());
            registry.register(safe_desc("slow"), slow.clone()).unwrap();
            let identity =
                ToolDescriptorLookup::tool_call_identity(registry.as_ref(), "slow").unwrap();
            let (store, req) = admit(request("slow", identity, Some(serde_json::json!({})))).await;
            let adapter = ReplayAdapter::fixture(registry);
            let ReplayPrepare::Ready(permit) = adapter.prepare(&session(), &req) else {
                panic!("current contract")
            };
            let ReplayClaimResult::Claimed(mut claim) =
                store.claim_replay_call(&session(), &req).await.unwrap()
            else {
                panic!("live reservation")
            };
            let until = now_ms() + if expired { -1 } else { 500 };
            slow.until.store(until, Ordering::SeqCst);
            claim.effect_valid_until_ms = Some(until);
            let result = permit.invoke(&store, &mut claim).await.unwrap();
            assert!(now_ms() >= until);
            if expired {
                assert!(matches!(result, ReplayInvocation::Refused));
                assert_eq!(slow.entries.load(Ordering::SeqCst), 0);
                continue;
            }
            assert_eq!(slow.entries.load(Ordering::SeqCst), 1);
            let ReplayInvocation::Outcome(outcome) = result else {
                panic!("an admitted result must survive idempotency expiry")
            };
            let event = outcome.deliver(&req.dispatch.key, true);
            assert!(matches!(event, SessionEvent::ToolResult { .. }));
            assert_eq!(
                store.commit_replay_outcome(&claim, &event).await.unwrap(),
                ReplayOutcomeResult::Committed {
                    seq: req.cut.head + 1
                }
            );
        }
    }

    #[tokio::test]
    async fn replay_validates_current_authority_at_entry_and_delivery() {
        use crate::session::store::ReplayClaimResult;

        for fail in [false, true] {
            for (replace_owner, allowed) in [(true, true), (false, false)] {
                let name = "safe_tool";
                let registry = Arc::new(ToolHandlerRegistry::new());
                registry
                    .register(safe_desc(name), handler(name, fail))
                    .unwrap();
                let identity =
                    ToolDescriptorLookup::tool_call_identity(registry.as_ref(), name).unwrap();
                let (store, req) =
                    admit(request(name, identity, Some(serde_json::json!({})))).await;
                let adapter = ReplayAdapter::fixture(registry.clone());
                let ReplayPrepare::Ready(permit) = adapter.prepare(&session(), &req) else {
                    panic!("matching Safe tool must prepare");
                };
                let ReplayClaimResult::Claimed(mut claim) =
                    store.claim_replay_call(&session(), &req).await.unwrap()
                else {
                    panic!("durable fixture must reserve a claim");
                };
                let ReplayInvocation::Outcome(outcome) =
                    permit.invoke(&store, &mut claim).await.unwrap()
                else {
                    panic!("current lease must enter the handler");
                };
                if replace_owner {
                    registry
                        .replace(safe_desc(name), handler(name, false))
                        .unwrap();
                }
                // Replacing the owner and losing policy independently withhold
                // both successful and failed handler payloads.
                let event = outcome.deliver(&req.dispatch.key, allowed);
                assert!(matches!(
                    event,
                    SessionEvent::ToolError {
                        delivery_unavailable: true,
                        ..
                    }
                ));
            }
        }
    }

    #[test]
    fn current_unsafe_and_missing_contract_are_refused() {
        let (registry, identity) = register_safe("safe_tool");
        let adapter = ReplayAdapter::fixture(registry.clone());
        let mut req = request("safe_tool", identity, Some(serde_json::json!({})));
        req.identity = ToolCallIdentity {
            replay_contract_fingerprint: None,
            ..identity
        };
        assert!(matches!(
            adapter.prepare(&session(), &req),
            ReplayPrepare::Refused
        ));
        req.identity = identity;
        registry
            .replace(desc("safe_tool"), handler("safe_tool", false))
            .unwrap();
        assert!(matches!(
            adapter.prepare(&session(), &req),
            ReplayPrepare::Refused
        ));
    }

    pub(crate) async fn replay_registered_tool(
        registry: Arc<ToolHandlerRegistry>,
        name: &str,
        input: Value,
    ) -> Result<Value, String> {
        let identity = ToolDescriptorLookup::tool_call_identity(registry.as_ref(), name).unwrap();
        let (store, req) = admit(request(name, identity, Some(input))).await;
        let adapter = ReplayAdapter::fixture(registry);
        let ReplayPrepare::Ready(permit) = adapter.prepare(&session(), &req) else {
            panic!("registered Safe tool must prepare");
        };
        match invoke(permit, &store, &req).await {
            Some(SessionEvent::ToolResult { output, .. }) => Ok(output.value),
            Some(SessionEvent::ToolError {
                error,
                delivery_unavailable: false,
                ..
            }) => Err(error),
            _ => panic!("replay must deliver an outcome"),
        }
    }

    #[tokio::test]
    async fn admitted_handler_error_becomes_tool_error() {
        let registry = Arc::new(ToolHandlerRegistry::new());
        registry
            .register(safe_desc("safe_error"), handler("safe_error", true))
            .unwrap();
        let identity =
            ToolDescriptorLookup::tool_call_identity(registry.as_ref(), "safe_error").unwrap();
        let (store, req) =
            admit(request("safe_error", identity, Some(serde_json::json!({})))).await;
        let adapter = ReplayAdapter::fixture(registry);
        let ReplayPrepare::Ready(permit) = adapter.prepare(&session(), &req) else {
            panic!("matching Safe tool prepares");
        };
        assert!(matches!(invoke(permit, &store, &req).await,
            Some(SessionEvent::ToolError { error, delivery_unavailable: false, .. }) if error.contains("boom")
        ));
        assert!(crate::tools::current_dispatch_verdict().is_none());
        assert!(crate::approval::current_tool_call_id().is_none());
    }
}
