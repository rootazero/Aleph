//! Background spawn + `AgentRuntime` construction for `SubagentTool`.
//!
//! Background children transfer cancellation to the tracker when dispatch is committed.
//! Foreground children stay attached to the tool call.

use std::panic::AssertUnwindSafe;

use futures::FutureExt;
use tokio_util::sync::CancellationToken;

use super::types::{RunArgs, SubagentAction};
use super::SubagentTool;
use crate::agents::background_tracker::{ChildFailure, CompletedOutcome, SpawnMeta};
use crate::agents::runtime::{
    AgentIdentity, AgentRuntime, AgentRuntimeConfig, Lifecycle, SpawnOverride,
};
use crate::agents::subagent_tree_events::now_ms;
use crate::agents::AgentDef;
use crate::media::processor::delegation::{AttachmentError, AttachmentRef, DelegatedAttachments};
use crate::providers::capability_gate::RequestRequirements;
use crate::providers::message::UnifiedMessage;
use crate::providers::model_policy::{DelegationFailure, Purpose};
use crate::providers::session_model_handle::{
    selectable_models, ModelSelectionError, SelectableModelsSnapshot,
};
use crate::providers::{AiProvider, FailoverProvider};
use crate::sync_primitives::Arc;
use crate::tools::runtime::ToolResult;
use aleph_protocol::providers::ModelTarget;
use aleph_protocol::subagent_tree::{NodeLifecycle, SubagentNode, SubagentTreeEvent};

/// The carrier for the three task-locals a spawned unit of work must keep.
///
/// Moved to `crate::scope::carried` when the team fan-out became its third and
/// fourth user — `agents` and `teams` both depend on `scope` and neither
/// depends on the other, so that is where the single source belongs. Re-exported
/// here under its old name so this module reads the same as before.
use crate::scope::CarriedAttribution;

/// The three inputs that together answer "where does this child start from".
///
/// Bundled rather than passed as three more positional parameters: they are one
/// decision, they are always set together, and `spawn_background` was already
/// at seven arguments — a call site where two `Option<String>`s sit next to
/// each other is one refactor away from a silent swap the type checker cannot
/// see.
#[derive(Clone, Default)]
pub(super) struct StartingContext {
    /// The caller's hand-written summary of the parent's context, if any.
    pub(super) summary: Option<String>,
    /// Per-call override; `None` defers to the agent's `context_mode`.
    pub(super) mode: Option<crate::agents::SpawnContext>,
    /// Parent transcript for a fork, captured once per tool call.
    pub(super) source: Option<crate::agents::subagent_spawner::fork::ForkSource>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum BackgroundLaunchError {
    #[error("{0}")]
    BeforeDispatch(String),
    #[error("Could not persist interrupted child intent: {0}")]
    InterruptedIntent(std::io::Error),
    #[error("subagent dispatch intent already exists")]
    ExistingDispatch,
    #[error("subagent launch cancelled")]
    Cancelled,
}

fn parse_supervised_args(input: &serde_json::Value) -> Result<RunArgs, String> {
    const FIELDS: &[&str] = &[
        "task",
        "agent_type",
        "model",
        "timeout_secs",
        "context",
        "context_summary",
    ];
    let fields = input
        .as_object()
        .ok_or_else(|| "subagent batch item must be an object".to_owned())?;
    if let Some(field) = fields
        .keys()
        .find(|field| !FIELDS.contains(&field.as_str()))
    {
        return Err(format!("unsupported subagent batch item field '{field}'"));
    }
    match super::parse::parse_args(input)? {
        SubagentAction::Run(args) => Ok(args),
        _ => Err("subagent batch item must be a single run".to_owned()),
    }
}

#[test]
fn supervised_input_reuses_native_single_run_validation() {
    let args = parse_supervised_args(&serde_json::json!({
        "task": "check the integration",
        "agent_type": "reviewer",
        "model": "provider/model",
        "timeout_secs": 7,
        "context": "summary",
        "context_summary": "current findings",
    }))
    .unwrap();
    assert_eq!(args.task, "check the integration");
    assert_eq!(args.agent_type.as_deref(), Some("reviewer"));
    assert_eq!(args.model.as_deref(), Some("provider/model"));
    assert_eq!(args.timeout_secs, 7);
    assert_eq!(args.context_summary.as_deref(), Some("current findings"));
    assert!(matches!(
        args.spawn_context,
        Some(crate::agents::SpawnContext::Summary)
    ));
    assert!(parse_supervised_args(&serde_json::json!({"task": "work", "model": 42})).is_err());
    assert!(
        parse_supervised_args(&serde_json::json!({"task": "work", "context": "typo"})).is_err()
    );
    assert!(
        parse_supervised_args(&serde_json::json!({"task": "work", "action": "cancel"})).is_err()
    );
}

fn resolve_child_target(
    parent: &ModelTarget,
    requested: Option<&str>,
    snapshot: &SelectableModelsSnapshot,
) -> Result<ModelTarget, ModelSelectionError> {
    let resolved = match requested {
        Some(id) => snapshot.resolve(None, id)?,
        None => snapshot.resolve(Some(&parent.provider), &parent.model)?,
    };
    Ok(ModelTarget {
        provider: resolved.provider.ok_or(ModelSelectionError::Unavailable)?,
        model: resolved.model,
    })
}

pub(super) enum ChildModel {
    Bound {
        target: ModelTarget,
        route: Arc<FailoverProvider>,
    },
    Standalone(Option<String>),
}

impl ChildModel {
    pub(super) fn failure(&self, cancelled: bool) -> ChildFailure {
        if cancelled {
            return ChildFailure::Cancelled;
        }
        if let Self::Bound { target, route } = self {
            if let Some(kind) = route.delegation_failure() {
                return ChildFailure::Model {
                    kind,
                    target: target.clone(),
                };
            }
        }
        ChildFailure::Other
    }

    pub(super) fn name(&self) -> Option<String> {
        match self {
            Self::Bound { target, .. } => Some(format!("{}/{}", target.provider, target.model)),
            Self::Standalone(model) => model.clone(),
        }
    }
}

impl SubagentTool {
    pub(super) fn child_model(
        &self,
        requested: Option<&str>,
        task: &str,
        attachment_refs: &[AttachmentRef],
        args: &RunArgs,
        agent: &AgentDef,
    ) -> Result<ChildModel, ToolResult> {
        let unavailable = || ToolResult::Error {
            error: serde_json::json!({"kind":"unavailable"}).to_string(),
            retryable: true,
        };
        let served = self
            .memory
            .parent_session_id
            .as_deref()
            .and_then(crate::providers::route_witness::current_served);
        let Some(snapshot) = selectable_models() else {
            if !self.local_only
                && served.is_none()
                && attachment_refs.is_empty()
                && self.providers.provider.as_failover_provider().is_none()
                && self.providers.provider_overrides.is_empty()
            {
                return Ok(ChildModel::Standalone(requested.map(str::to_owned)));
            }
            return Err(unavailable());
        };
        let served = served.ok_or_else(unavailable)?;
        let parent = ModelTarget {
            model: served
                .model_id()
                .map(str::to_owned)
                .or_else(|| snapshot.ladder(&served.provider).first().cloned())
                .ok_or_else(unavailable)?,
            provider: served.provider,
        };
        let target = resolve_child_target(&parent, requested, &snapshot).map_err(|error| {
            ToolResult::Error {
                error: serde_json::json!(error).to_string(),
                retryable: matches!(error, ModelSelectionError::Unavailable),
            }
        })?;
        let mode = args
            .spawn_context
            .unwrap_or_else(|| crate::agents::SpawnContext::from_context_mode(&agent.context_mode));
        let prompt = crate::agents::subagent_spawner::build_effective_task(
            args.context_summary.as_deref(),
            mode,
            task,
        );
        let attachments = if attachment_refs.is_empty() {
            None
        } else {
            let bound = self
                .pending_media
                .clone()
                .ok_or(AttachmentError::Unauthorized)
                .and_then(|media| {
                    DelegatedAttachments::bind(
                        media,
                        self.memory.parent_session_id.as_deref().unwrap_or_default(),
                        self.parent_run_id.as_deref().unwrap_or_default(),
                        &parent,
                        &target,
                        attachment_refs,
                    )
                })
                .map_err(|error| match error {
                    AttachmentError::Model(kind) => ChildFailure::Model {
                        kind: DelegationFailure::Eligibility(kind),
                        target: target.clone(),
                    }
                    .tool_error(None),
                    _ => ToolResult::Error {
                        error: serde_json::json!({"kind":"attachment_denied", "reason":error.to_string()}).to_string(),
                        retryable: false,
                    },
                })?;
            Some(bound)
        };
        // Fork history and the scoped tool list are finalized by the spawner.
        let mut requirements =
            RequestRequirements::from_request(&[UnifiedMessage::user(prompt)], false);
        requirements.needs_vision = attachments.is_some();

        snapshot
            .eligible_for(
                &parent,
                &target,
                Purpose::Delegation,
                &requirements,
                self.local_only,
            )
            .map_err(|kind| {
                ChildFailure::Model {
                    kind: DelegationFailure::Eligibility(kind),
                    target: target.clone(),
                }
                .tool_error(None)
            })?;
        let route = self
            .providers
            .provider_overrides
            .get(&target.provider)
            .unwrap_or(&self.providers.provider);
        let route = route
            .as_failover_provider()
            .and_then(|chain| {
                chain.delegated_route(parent, &target, snapshot, attachments, self.local_only)
            })
            .ok_or_else(unavailable)?;
        Ok(ChildModel::Bound { target, route })
    }
}

fn background_request_id(mut generate: impl FnMut() -> String) -> String {
    // Hyphens are valid card separators. Resample before registration so a
    // protected receipt cannot hide the handle needed to wait for a child.
    loop {
        let id = generate();
        if !id
            .split(|c: char| c.is_ascii_hexdigit() && !c.is_ascii_digit())
            .any(|part| part.bytes().filter(u8::is_ascii_digit).count() >= 13)
        {
            return id;
        }
    }
}

#[test]
fn background_receipt_keeps_canonical_request_ids_without_card_matches() {
    let candidate = "41111111-1111-4115-abcd-aaaaaaaaaaaa";
    let safe = "abcdefab-cdef-4abc-aaaa-abcdefabcdef";
    let mut ids = [candidate, safe].into_iter();
    let id = background_request_id(|| ids.next().unwrap().to_owned());
    assert_eq!(id, safe);
    let pii = crate::pii::PiiEngine::new(Default::default());
    assert!(pii.filter(candidate).blocked_count > 0);
    assert_eq!(pii.filter(&id).blocked_count, 0);
    assert_eq!(uuid::Uuid::parse_str(&id).unwrap().to_string(), id);
}

impl SubagentTool {
    pub(crate) async fn acquire_worker(
        &self,
        cancel: &CancellationToken,
    ) -> Result<crate::gateway::subagents::Lease, BackgroundLaunchError> {
        use BackgroundLaunchError::{BeforeDispatch, Cancelled};

        let capability = self.capability.as_ref().ok_or_else(|| {
            BeforeDispatch("native Subagents capability is unavailable".to_owned())
        })?;
        capability
            .ensure_enabled()
            .await
            .map_err(|error| BeforeDispatch(format!("{error:?}")))?;
        let ready = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Cancelled),
            ready = capability.ensure_initialized() => ready,
        };
        if !ready {
            return Err(BeforeDispatch("Subagents is shutting down".to_owned()));
        }
        capability
            .acquire(cancel)
            .await
            .map_err(|error| {
                if cancel.is_cancelled() {
                    Cancelled
                } else {
                    BeforeDispatch(format!("{error:?}"))
                }
            })?
            .ok_or_else(|| BeforeDispatch("native Subagents worker is unavailable".to_owned()))
    }

    /// Dispatch an already-authorized single item through the native worker.
    /// Session supervision owns delivery; the native tracker owns the child.
    pub(crate) async fn launch_supervised(
        &self,
        dispatch_id: &str,
        input: &serde_json::Value,
        expected: Option<&crate::agents::RolePin>,
        cancel: &CancellationToken,
        acquire: impl std::future::Future<
            Output = Result<crate::gateway::subagents::Lease, BackgroundLaunchError>,
        >,
        admission: impl std::future::Future<
            Output = Result<Option<tokio::sync::OwnedMutexGuard<()>>, BackgroundLaunchError>,
        >,
    ) -> Result<(), BackgroundLaunchError> {
        use BackgroundLaunchError::BeforeDispatch;

        if !uuid::Uuid::parse_str(dispatch_id).is_ok_and(|id| id.to_string() == dispatch_id) {
            return Err(BeforeDispatch("invalid subagent dispatch ID".to_owned()));
        }
        if self
            .memory
            .parent_session_id
            .as_deref()
            .unwrap_or_default()
            .is_empty()
        {
            return Err(BeforeDispatch(
                "subagent dispatch has no owner session".to_owned(),
            ));
        }
        if crate::sandbox::context::current_exec_workspace_binding()
            .is_some_and(|binding| binding.is_owned_worktree())
        {
            return Err(BeforeDispatch(
                "a supervised subagent cannot outlive an owned worktree".to_owned(),
            ));
        }
        // Supervised dispatch has no serving parent to bind a verified local route.
        if self.local_only {
            return Err(BeforeDispatch(
                "local-only dispatch requires a verified local route".into(),
            ));
        }
        let args = parse_supervised_args(input).map_err(BeforeDispatch)?;
        let project = crate::projects::current_project_root();
        let agent_def = self
            .resolve_agent_or_error(
                args.agent_type.as_deref(),
                args.spawn_context,
                "",
                project.as_deref(),
            )
            .map_err(|result| match result {
                ToolResult::Error { error, .. } => BeforeDispatch(error),
                _ => BeforeDispatch("subagent role could not be resolved".to_owned()),
            })?;
        if expected.is_some_and(|pin| *pin != crate::agents::RolePin::new(&agent_def)) {
            return Err(BeforeDispatch(
                "Workflow role changed since confirmation".into(),
            ));
        }
        let mode = args.spawn_context.unwrap_or_else(|| {
            crate::agents::SpawnContext::from_context_mode(&agent_def.context_mode)
        });
        if mode.is_fork() {
            return Err(BeforeDispatch(
                "subagent batch items cannot fork without a parent turn".to_owned(),
            ));
        }
        let child_chain =
            self.tools.chain.child().ok_or_else(|| {
                BeforeDispatch("maximum subagent nesting depth exceeded".to_owned())
            })?;
        #[cfg(test)]
        if self.capability.is_none() && LOCAL_SUPERVISED.try_with(|_| ()).is_ok() {
            let _admission = admission.await?;
            self.spawn_background_with_dispatch(
                agent_def,
                args.task,
                StartingContext {
                    summary: args.context_summary,
                    mode: args.spawn_context,
                    source: None,
                },
                ChildModel::Standalone(args.model),
                args.timeout_secs,
                child_chain,
                cancel,
                None,
                Some((dispatch_id, None)),
            )?;
            return Ok(());
        }
        let lease = acquire.await?;
        let workflow = crate::gateway::subagents::check_workflow_dispatch(
            dispatch_id,
            self.memory.parent_session_id.as_deref(),
            &agent_def.id,
            lease.generation(),
        )
        .await
        .map_err(BeforeDispatch)?;
        let _admission = admission.await?;
        self.spawn_background_with_dispatch(
            agent_def,
            args.task,
            StartingContext {
                summary: args.context_summary,
                mode: args.spawn_context,
                source: None,
            },
            ChildModel::Standalone(args.model),
            args.timeout_secs,
            child_chain,
            cancel,
            Some(lease),
            Some((dispatch_id, workflow)),
        )?;
        Ok(())
    }

    /// A3 — a fresh child token derived from the parent run's token (cancelled
    /// when the parent is). Falls back to a standalone token for tests / direct
    /// callers with no parent token wired.
    pub(super) fn cancel_for_child(&self) -> CancellationToken {
        self.background
            .parent_cancel
            .as_ref()
            .map(|t| t.child_token())
            .unwrap_or_default()
    }

    /// Gap B follow-up — derive a subagent cancel token that ALSO honours the
    /// harness's per-call cancel signal. Returns a token that fires when EITHER:
    ///
    ///   1. The run-level `parent_cancel` fires (auto-cancel via `child_token`).
    ///   2. The per-call `harness` cancel fires (propagated via a watcher task).
    ///
    /// In production both descend from the same run cancel root, but the
    /// per-call token is more specific: the per-tool cancel RPC will only
    /// trigger `harness`, leaving the rest of the run untouched.
    ///
    /// The bridge watcher is lifetime-bounded: it exits as soon as EITHER the
    /// `harness` token fires (propagating the cancel onto the returned token)
    /// OR the returned token is itself cancelled — by run-level propagation
    /// from `parent_cancel`, or by the caller firing it once the child run has
    /// finished (every spawn site calls `.cancel()` on the returned token after
    /// the child run completes). Without that second arm the watcher would park
    /// on `harness.cancelled()` until process exit on the normal-completion
    /// path, leaking one task per subagent spawn (amplified by batch fan-out).
    pub(super) fn cancel_for_child_with(&self, harness: &CancellationToken) -> CancellationToken {
        let token = self.cancel_for_child();
        if harness.is_cancelled() {
            token.cancel();
            return token;
        }
        let token_clone = token.clone();
        let harness_clone = harness.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = harness_clone.cancelled() => token_clone.cancel(),
                _ = token_clone.cancelled() => {}
            }
        });
        token
    }

    pub(super) async fn acquire_lease(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<crate::gateway::subagents::Lease>, crate::tools::runtime::ToolResult> {
        match &self.capability {
            Some(capability) => capability.acquire(cancel).await.map_err(|fault| {
                crate::tools::runtime::ToolResult::Error {
                    error: format!("{fault:?}"),
                    retryable: false,
                }
            }),
            None => Ok(None),
        }
    }

    pub(super) fn spawn_background(
        &self,
        agent_def: AgentDef,
        task: String,
        starting: StartingContext,
        child_model: ChildModel,
        timeout_secs: u64,
        child_chain: crate::harness::chain_context::ChainContext,
        harness_cancel: &CancellationToken,
        lease: Option<crate::gateway::subagents::Lease>,
    ) -> Result<String, String> {
        self.spawn_background_with_dispatch(
            agent_def,
            task,
            starting,
            child_model,
            timeout_secs,
            child_chain,
            harness_cancel,
            lease,
            None,
        )
        .map_err(|error| error.to_string())
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_background_with_dispatch(
        &self,
        agent_def: AgentDef,
        task: String,
        starting: StartingContext,
        child_model: ChildModel,
        timeout_secs: u64,
        child_chain: crate::harness::chain_context::ChainContext,
        harness_cancel: &CancellationToken,
        lease: Option<crate::gateway::subagents::Lease>,
        supervised_dispatch: Option<(&str, Option<crate::workflow::scheduler::DispatchGuard>)>,
    ) -> Result<String, BackgroundLaunchError> {
        use BackgroundLaunchError::{BeforeDispatch, Cancelled, ExistingDispatch};

        let model = child_model.name();
        let supervised = supervised_dispatch.is_some();
        if harness_cancel.is_cancelled() {
            return Err(Cancelled);
        }
        let (request_id, workflow) = match supervised_dispatch {
            Some((id, guard)) => (id.to_owned(), guard),
            None => (
                background_request_id(|| uuid::Uuid::new_v4().to_string()),
                None,
            ),
        };
        let wake_workflow = workflow.as_ref().map(|guard| guard.completion_signal());

        // Phase 0/1 — capture tree identity before `child_chain` is moved into
        // `build_runtime`. `root_session` is the owning top-level session (the
        // `parent_session_id` invariant down the chain); `parent_id` is `None`
        // because the production tool is shared per top-level run, so every
        // background subagent attaches under the session root (see design doc).
        let depth = child_chain.depth;
        let root_session = self.memory.parent_session_id.clone().unwrap_or_default();
        // The child's persisted transcript address — same derivation the
        // spawner itself performs (`ephemeral_for(&req.agent_def.id,
        // req.request_id)`), exposed once so tree consumers can open the
        // transcript via `chat.history` without re-deriving the key shape.
        let child_session = crate::agents::subagent_spawner::background_child_session_key(
            &agent_def.id,
            &request_id,
        )
        .to_string();

        use crate::agents::background_persistence::{BackgroundDispatch, INTERRUPTED_DISPATCH};
        let prior = INTERRUPTED_DISPATCH
            .try_with(|(current, prior)| {
                (supervised && current == &request_id).then(|| prior.clone())
            })
            .ok()
            .flatten();
        let generation = lease
            .as_ref()
            .map(crate::gateway::subagents::Lease::generation);
        let record = || {
            self.background
                .background_tracker
                .store()
                .record_dispatch_intent(
                    &request_id,
                    &root_session,
                    &task,
                    &agent_def.id,
                    generation,
                    supervised,
                    prior.as_deref(),
                )
        };
        let restored = match &lease {
            Some(lease) => lease
                .commit_if_current(record)
                .ok_or_else(|| BeforeDispatch("Subagents generation was revoked".to_owned()))?,
            None => record(),
        }
        .map_err(|error| {
            if supervised && error.kind() == std::io::ErrorKind::AlreadyExists {
                ExistingDispatch
            } else if prior.is_some() {
                BackgroundLaunchError::InterruptedIntent(error)
            } else {
                BeforeDispatch(format!("Could not persist subagent intent: {error}"))
            }
        })?;

        // The normal tool dispatch cancels its call token as soon as it returns.
        // A committed background launch belongs to the session's tracker.
        let cancel_token = if supervised {
            harness_cancel.child_token()
        } else {
            CancellationToken::new()
        };
        self.background.background_tracker.register_with_meta(
            request_id.clone(),
            cancel_token.clone(),
            task.clone(),
            SpawnMeta {
                parent_id: None,
                depth,
                root_session: root_session.clone(),
                model: model.clone(),
                child_session: Some(child_session.clone()),
            },
        );
        // Observe cancellation that raced the durable intent and registration.
        if harness_cancel.is_cancelled() {
            cancel_token.cancel();
        }
        // Phase 1 — emit Spawned so the panel tree shows the node immediately.
        self.background
            .background_tracker
            .events
            .tree(SubagentTreeEvent::Spawned {
                node: SubagentNode {
                    node_id: request_id.clone(),
                    parent_id: None,
                    depth,
                    root_session: root_session.clone(),
                    task: task.clone(),
                    model: model.clone(),
                    lifecycle: NodeLifecycle::Running,
                    started_at_ms: now_ms(),
                    elapsed_ms: 0,
                    tool_count: 0,
                    last_tool: None,
                    last_activity: None,
                    // Running nodes have no terminal result yet; the
                    // Settled event + a follow-up `flat_nodes` rebuild
                    // surfaces `result_preview` once `mark_completed`
                    // folds the final text in.
                    result_preview: None,
                    child_session: Some(child_session.clone()),
                    total_tokens: None,
                },
            });

        let child_cancel = cancel_token.clone();
        let mut runtime =
            self.build_runtime(child_chain, cancel_token, true, lease.clone(), &child_model);
        runtime.workflow = workflow;
        runtime.dispatch = Some(BackgroundDispatch {
            tracker: self.background.background_tracker.clone(),
            parent_run_id: self.parent_run_id.clone(),
            restored,
        });
        if let Some(harness_sink) = self.trace.trace_sink.clone() {
            let wrapper: std::sync::Arc<dyn crate::harness::TraceSink> = std::sync::Arc::new(
                crate::agents::forwarding_trace_sink::ForwardingTraceSink::new(
                    harness_sink,
                    self.background.background_tracker.clone(),
                    request_id.clone(),
                    root_session.clone(),
                ),
            );
            runtime = runtime.with_trace_sink(wrapper);
        }

        // X1 C2: capture on_delegation inputs before the task/registry are
        // moved into the spawned future.
        let archive =
            crate::workflow::archive::WorkflowArchive::get(self.tools.session.as_ref()).cloned();
        let delegation_child = crate::agents::subagent_spawner::background_child_session_key(
            &agent_def.id,
            &request_id,
        );
        let workflow_owned =
            wake_workflow.is_some() || archive.as_ref().is_some_and(|a| a.caller().is_some());
        let deleg_registry = self
            .memory
            .capture_registry
            .clone()
            .filter(|_| !workflow_owned);
        let deleg_memory_runtime = self.memory.memory_runtime.clone();
        // Shared source for the delegation-ctx (`_deleg_*`) and announce
        // (`announce_*`) bindings — one clone per field instead of two.
        let parent_agent_id = self.agent_resolution.parent_agent_id.clone();
        let parent_session_id = self.memory.parent_session_id.clone();
        let deleg_parent_agent_id = parent_agent_id.clone();
        let deleg_parent_session_id = parent_session_id.clone();
        let deleg_task = task.clone();

        // R5 announce inputs — the gateway subscriber needs the parent's
        // agent id and session key to proactively deliver the result.
        let announce_agent_id = parent_agent_id;
        let announce_session_id = parent_session_id;

        let tracker = self.background.background_tracker.clone();
        let rid = request_id.clone();
        // Separate clone: `rid` is consumed by the delegation-ctx capture below,
        // and this one has to survive into the `AgentRuntimeConfig` literal.
        let rid_for_child = request_id.clone();
        // Phase 1 — Settled emit captures (moved into the run task).
        let settle_started = std::time::Instant::now();
        // P1 data isolation (also closes a pre-existing cross-project note
        // leak): captured BEFORE the spawn boundary — `tokio::spawn` does NOT
        // inherit task-locals, so without re-establishing these inside, a
        // background subagent's `memory.project_scoped` / retrieval /
        // compaction silently fell back to the unscoped base namespace
        // regardless of the parent run's project or owner. Mirrors
        // `run_loop`'s `with_request_scope` / `orchestrator::dispatch`'s
        // re-establishment at their own spawn boundaries.
        let carried = CarriedAttribution::capture();
        // Outer AssertUnwindSafe so a panic in `tracker.mark_completed`
        // / `record_settled` / the announce broadcast does not unwind
        // the whole tokio task. The inner AssertUnwindSafe +
        // catch_unwind only protects `runtime.run(...)` itself; the
        // bookkeeping around it can still panic on a poisoned mutex,
        // a record-store I/O error, or a future inside
        // `carried.reestablish`. Without this outer wrapper the spawned
        // task unwinds, `mark_completed` never runs, and durable
        // recovery has no record of why the child disappeared.
        //
        // We cannot `await` the JoinHandle here because `spawn_background`
        // is a sync function, so the panic recovery is delegated to
        // tokio's runtime-level panic handler (which logs and continues)
        // rather than a per-task recovery arm. The panic is therefore
        // observable in the daemon logs as a tokio task panic with the
        // `child_request_id` in scope; recovery operators rely on
        // `tracker.list_for_scope` to surface any child left in
        // `running` across restarts.
        tokio::spawn(AssertUnwindSafe(async move {
            let _cancel_guard = CancelGuard::new(child_cancel.clone());
            let runtime_config = AgentRuntimeConfig {
                identity: AgentIdentity {
                    agent_def,
                    task,
                    context_summary: starting.summary,
                },
                spawn_override: SpawnOverride {
                    spawn_context: starting.mode,
                    fork_source: starting.source,
                    model,
                    // The one path where the id outlives the call: `request_id`
                    // is the only handle the model gets back, and the tracker
                    // holding it is process-memory. Threading it here makes it
                    // the child's ephemeral session id, so the durable
                    // `SubagentSpawned` / `SubagentReturned` pair in the parent
                    // log stays addressable by that same id after a restart
                    // (see `subagent_tool::recovery`).
                    request_id: Some(rid_for_child),
                },
                lifecycle: Lifecycle { timeout_secs },
            };
            let (completion, deferred_effects) = if lease.is_some() {
                let (send, receive) = tokio::sync::oneshot::channel();
                (Some(send), Some(receive))
            } else {
                (None, None)
            };
            let result = carried
                .reestablish(async move {
                    AssertUnwindSafe(runtime.run_with_completion(runtime_config, completion))
                        .catch_unwind()
                        .await
                })
                .await;
            // A normal background batch can expose partial text. A Workflow
            // receipt must distinguish it from a clean final answer, including
            // after the live tracker has been evicted.
            let workflow_receipt = match &result {
                Ok(Ok(run)) if wake_workflow.is_some() => Some(run.workflow_receipt()),
                _ => None,
            };
            let mut outcome = match (result, workflow_receipt.as_deref()) {
                (Ok(Ok(_)), Some(label)) if label != "workflow_completed" => {
                    CompletedOutcome::Err(format!("Workflow has no trusted final answer ({label})"))
                }
                (Ok(Ok(r)), _) => {
                    let mut final_text = r.final_text.unwrap_or_else(|| "(no output)".to_string());
                    // R8 honesty: `CompletedOutcome` (background_tracker) has no
                    // structured hit_limit slot, so a capped run annotates its
                    // text — check_status / wait / list and the proactive
                    // announce all surface this field.
                    if r.hit_limit {
                        final_text.push_str(
                            "\n\n[note] Sub-agent hit its iteration limit before finishing; \
                             treat this as a partial result.",
                        );
                    }
                    CompletedOutcome::Ok {
                        final_text,
                        iterations: r.iterations,
                        tool_calls_made: r.tool_calls_made,
                        total_tokens: r.total_tokens,
                    }
                }
                (Ok(Err(e)), _) => CompletedOutcome::Err(e),
                (Err(_panic), _) => CompletedOutcome::Err("Sub-agent panicked".to_string()),
            };
            let store = tracker.store();
            const UNKNOWN: &str = "EffectOutcomeUnknown";
            let label = workflow_receipt
                .as_deref()
                .unwrap_or_else(|| match &outcome {
                    CompletedOutcome::Ok { .. } => "completed",
                    CompletedOutcome::Err(error) if error.starts_with(UNKNOWN) => {
                        "effect_outcome_unknown"
                    }
                    CompletedOutcome::Err(_) => {
                        match crate::agents::background_tracker::lifecycle_from_outcome(&outcome) {
                            NodeLifecycle::Cancelled => "cancelled",
                            NodeLifecycle::TimedOut => "timed_out",
                            _ => "failed",
                        }
                    }
                });
            let no_notice_outcome = matches!(label, "cancelled" | "effect_outcome_unknown");
            let persist = || {
                let text = match &outcome {
                    CompletedOutcome::Ok { final_text, .. } => final_text,
                    CompletedOutcome::Err(error) => error,
                };
                store.record_terminal(&rid, generation, label, text, supervised)
            };
            let committed = match &lease {
                Some(lease) => lease.commit_if_current(persist),
                None => Some(persist()),
            };
            let mut complete = match committed {
                Some(Ok(())) => !no_notice_outcome,
                Some(Err(error)) => {
                    tracing::warn!(%error, request_id = %rid, "Subagent terminal result could not be persisted");
                    outcome = CompletedOutcome::Err(format!(
                        "{UNKNOWN}: could not commit subagent result"
                    ));
                    false
                }
                None => {
                    let (label, text) = match &outcome {
                        CompletedOutcome::Err(error) if no_notice_outcome => (label, error.clone()),
                        _ => (
                            "effect_outcome_unknown",
                            format!("{UNKNOWN}: Subagents generation ended before commit"),
                        ),
                    };
                    if let Err(error) =
                        store.record_terminal(&rid, generation, label, &text, supervised)
                    {
                        tracing::warn!(%error, request_id = %rid, "Subagent revocation could not be persisted");
                    }
                    outcome = CompletedOutcome::Err(text);
                    false
                }
            };

            // The tracker's single-source classifier, so live + cold-start
            // lifecycles never diverge. Computed here rather than beside its
            // `Settled` emit below because the announce gate reads it too, and
            // the two must not disagree about what "cancelled" means.
            // The child's terminal record and the parent's receipt are separate commits.
            // A failed receipt must not publish a successful completion to the parent.
            if complete {
                if let Some(receive) = deferred_effects {
                    let receipt = match receive.await {
                        Ok(effects) => effects.await,
                        Err(_) if matches!(outcome, CompletedOutcome::Ok { .. }) => {
                            Err(format!("{UNKNOWN}: parent receipt channel closed"))
                        }
                        Err(_) => Ok(()),
                    };
                    if let Err(error) = receipt {
                        outcome = CompletedOutcome::Err(error);
                        complete = false;
                    }
                }
            }

            let tree_lifecycle =
                crate::agents::background_tracker::lifecycle_from_outcome(&outcome);

            // R5 announce: build the completion event before `outcome` moves
            // into the tracker. Broadcast AFTER `mark_completed` so an
            // announce-triggered parent turn already observes the completed
            // state through the subagent tool's `list`/`result` actions.
            // Skipped when no parent session is wired (CLI / direct callers)
            // — there is no session to announce into. Zero subscribers is
            // safe (library tests).
            //
            // Also skipped for a cancelled child, whichever authority fired the
            // token (user stop / `chat.abort` via `cancel_session`, the busy
            // lane's Interrupt mode, the model's own `subagent(cancel)`, or
            // plain run-token propagation): the parent asked for the stop, so
            // announcing would spend a fresh turn on the session that was just
            // stopped, telling it to "take any follow-up actions the original
            // task implies". This is the promise `loop_tool`'s cancel note
            let (settled_iters, settled_tools, settled_tokens, success, summary, error) =
                match &outcome {
                    CompletedOutcome::Ok {
                        final_text,
                        iterations,
                        tool_calls_made,
                        total_tokens,
                    } => (
                        *iterations,
                        *tool_calls_made,
                        *total_tokens,
                        true,
                        final_text.clone(),
                        None,
                    ),
                    CompletedOutcome::Err(msg) => {
                        (0, 0, 0, false, String::new(), Some(msg.clone()))
                    }
                };

            // already makes to the model ("you asked for it to stop, so its
            // outcome is not news") held for every producer, not just that one.
            // Suppression is exact-match only (`lifecycle_from_outcome`): a
            // timeout or a genuine failure is still news.
            let announce = announce_session_id
                .filter(|_| complete && !supervised)
                .map(|sid| {
                    let result = crate::event::SubAgentCompletionEvent {
                        agent_id: announce_agent_id.clone(),
                        child_session_id: rid.clone(),
                        summary,
                        success,
                        error,
                        request_id: Some(rid.clone()),
                        // One child, named explicitly rather than left to the
                        // reader's fallback: the field means "everyone this notice
                        // speaks for", and this notice speaks for exactly one.
                        request_ids: vec![rid.clone()],
                    };
                    (sid, result)
                });
            if complete {
                // The workflow observer owns capture even for disabled and cancelled children.
                if let Some(reg) = deleg_registry.filter(|_| {
                    !archive
                        .as_ref()
                        .is_some_and(|a| a.contains(&delegation_child))
                }) {
                    let result_summary = match &outcome {
                        CompletedOutcome::Ok { final_text, .. } => final_text.clone(),
                        CompletedOutcome::Err(e) => format!("(error) {e}"),
                    };
                    let ctx = crate::memory::extensions::types::DelegationCtx {
                        agent_id: deleg_parent_agent_id,
                        namespace: crate::memory::namespace::NamespaceScope::Owner,
                        parent_session_id: deleg_parent_session_id.unwrap_or_default(),
                        child_session_id: rid.clone(),
                        task: deleg_task,
                        result_summary,
                    };
                    reg.dispatch_owned_on_delegation(deleg_memory_runtime.as_ref(), ctx)
                        .await;
                }
            }
            let failure = match tree_lifecycle {
                NodeLifecycle::Cancelled => ChildFailure::Cancelled,
                NodeLifecycle::Failed if complete => child_model.failure(false),
                _ => ChildFailure::Other,
            };
            tracker.mark_completed_with_failure(&rid, outcome, failure);
            // Reconciliation must see the completed snapshot before the next tick.
            if let Some(wake) = wake_workflow {
                wake();
            }
            // Emit the Settled tree event AFTER mark_completed so a panel
            // observing Settled can immediately query the tracker for the
            // result without racing ahead of the completed-map insert. R4
            // audit AGENTS-R4-05.
            tracker.events.tree(SubagentTreeEvent::Settled {
                node_id: rid.clone(),
                root_session: root_session.clone(),
                lifecycle: tree_lifecycle,
                duration_ms: settle_started
                    .elapsed()
                    .as_millis()
                    .try_into()
                    .unwrap_or(u64::MAX),
                iterations: settled_iters,
                tool_calls_made: settled_tools,
                total_tokens: settled_tokens,
            });
            child_cancel.cancel();
            if let Some((session_id, result)) = announce {
                tracker
                    .events
                    .completed(&announce_agent_id, &session_id, result)
                    .await;
            }
        }));

        Ok(request_id)
    }

    /// Build an `AgentRuntime` with every inheritable field this tool carries
    /// applied. Single construction point for the foreground, sync-batch, and
    /// background spawn paths so new wiring lands in one place.
    pub(super) fn build_runtime(
        &self,
        child_chain: crate::harness::chain_context::ChainContext,
        cancel: CancellationToken,
        background: bool,
        lease: Option<crate::gateway::subagents::Lease>,
        child_model: &ChildModel,
    ) -> AgentRuntime {
        let (provider, routes) = match child_model {
            ChildModel::Bound { target, route } => {
                let route: Arc<dyn AiProvider> = route.clone();
                (route.clone(), [(target.provider.clone(), route)].into())
            }
            ChildModel::Standalone(_) => (
                self.providers.provider.clone(),
                self.providers.provider_overrides.clone(),
            ),
        };
        let mut runtime = AgentRuntime::new(
            provider,
            child_chain,
            cancel,
            self.tools.session.clone(),
            self.tools.parent_tools.clone(),
        )
        .with_parent_agent_id(self.agent_resolution.parent_agent_id.clone());
        if let Some(lease) = lease {
            use aleph_protocol::subagents_provider::ChildScope;
            let session = self.memory.parent_session_id.clone().unwrap_or_default();
            let scope = if background {
                ChildScope::Session { session }
            } else {
                ChildScope::Run {
                    session,
                    run_id: self.parent_run_id.clone().unwrap_or_default(),
                }
            };
            runtime = runtime.with_subagents(lease, scope);
        } else {
            runtime = runtime.with_subagent_semaphore(self.background.subagent_semaphore.clone());
        }
        runtime.sandbox_factory = self.sandbox_factory.clone();
        if let Some(w) = self.memory.raw_memory_writer.clone() {
            runtime = runtime.with_raw_memory_writer(w);
        }
        if let Some(reg) = self.memory.capture_registry.clone() {
            runtime = runtime.with_capture_registry(reg);
        }
        if let Some(owner) = self.memory.memory_runtime.clone() {
            runtime = runtime.with_memory_runtime(owner);
        }
        if let Some(sid) = self.memory.parent_session_id.clone() {
            runtime = runtime.with_parent_session_id(sid);
        }
        if let Some(reg) = self.agent_resolution.plugin_registry.clone() {
            runtime = runtime.with_plugin_registry(reg);
        }
        if let Some(sink) = self.trace.trace_sink.clone() {
            runtime = runtime.with_trace_sink(sink);
        }
        if let Some(sink) = self.trace.accounting_sink.clone() {
            runtime = runtime.with_accounting_sink(sink);
        }
        if let Some(sc) = self.policy_inheritance.stall_config.clone() {
            runtime = runtime.with_stall_config(sc);
        }
        if let Some(cap) = self.policy_inheritance.consecutive_failure_cap {
            runtime = runtime.with_consecutive_failure_cap(cap);
        }
        if let Some(tt) = self.policy_inheritance.turn_timeout {
            runtime = runtime.with_turn_timeout(tt);
        }
        if let Some(mi) = self.budget_inheritance.default_max_iterations {
            runtime = runtime.with_default_max_iterations(mi);
        }
        if let Some(cap) = self.budget_inheritance.parallel_tool_concurrency {
            runtime = runtime.with_parallel_tool_concurrency(cap);
        }
        if let Some(cfg) = self.budget_inheritance.context_budget_config.as_ref() {
            // rust-doctor-disable-next-line excessive-clone
            runtime = runtime.with_context_budget_config(cfg.clone());
        }
        if let Some(refiner) = self.budget_inheritance.context_budget_refiner.as_ref() {
            runtime = runtime.with_context_budget_refinement(
                refiner.clone(),
                self.budget_inheritance.primary_context_window,
            );
        }
        if let Some(cheap) = self.budget_inheritance.cheap_summary_provider.clone() {
            runtime = runtime.with_cheap_summary_provider(cheap);
        }
        // AGENTS-R4-01 — thread the parent runner's verifier chain so spawned
        // subagents get the same death-loop / stop-hook / goal-drift watchdogs
        // as the main run. Without this, every spawned child silently ran with
        // `verifier_chain: None` and the parent's `halt_threshold` (8 identical
        // calls) only protected the main run.
        if let Some(vc) = self.budget_inheritance.verifier_chain.clone() {
            runtime = runtime.with_verifier_chain(vc);
        }
        if !routes.is_empty() {
            runtime = runtime.with_provider_routes(routes);
        }
        // Stage 5a (#9) — thread the parent harness's guardrail registry so
        // the child's SpawnerBase → HarnessDeps inheritance chain (already
        // wired downstream) actually receives a registry to inherit.
        if let Some(g) = self.policy_inheritance.guardrails.clone() {
            runtime = runtime.with_guardrails(g);
        }
        if let Some(s) = self.policy_inheritance.strategy.clone() {
            runtime = runtime.with_strategy(s);
        }
        if let Some(m) = self.policy_inheritance.session_mode {
            runtime = runtime.with_session_mode(m);
        }
        runtime
    }
}

/// RAII guard that cancels its [`CancellationToken`] on `Drop` — including
/// during a panic unwind. The bridge watcher spawned by
/// [`SubagentTool::cancel_for_child_with`] parks on
/// `harness.cancelled() | token.cancelled()`, so without this guard the
/// foreground / aggregator panic path (where the explicit `.cancel()` after
/// `runtime.run(...)` is never reached) leaks the parked watcher until the
/// token happens to be cancelled by something else.
///
/// `CancellationToken::drop` does NOT auto-cancel, so the explicit
/// `.cancel()` in the destructor is the only thing that wakes the bridge
/// watcher's `token_clone.cancelled()` arm on scope exit.
#[derive(Debug)]
pub(super) struct CancelGuard(CancellationToken);

impl CancelGuard {
    #[must_use]
    pub(super) fn new(token: CancellationToken) -> Self {
        Self(token)
    }
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// Normal scope exit must cancel the held token. The bridge watcher
    /// exits via its `token_clone.cancelled()` arm as a result.
    #[tokio::test]
    async fn cancel_guard_cancels_on_scope_exit() {
        let token = CancellationToken::new();
        let probe = token.clone();
        {
            let _g = CancelGuard::new(token);
        }
        assert!(
            probe.is_cancelled(),
            "Drop must cancel the held CancellationToken"
        );
    }

    /// Panic unwind must also trigger the Drop — the panic path is the
    /// primary motivation for the guard, because the explicit
    /// `.cancel()` after `runtime.run(...)` is unreachable on panic.
    #[tokio::test]
    async fn cancel_guard_cancels_on_panic_unwind() {
        let token = CancellationToken::new();
        let probe = token.clone();
        let outcome = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(async move {
            let _g = CancelGuard::new(token);
            panic!("simulated panic in scope");
        }))
        .await;
        assert!(outcome.is_err(), "inner future must have panicked");
        assert!(
            probe.is_cancelled(),
            "Drop must fire during panic unwind and cancel the token"
        );
    }

    /// The guard's Drop must wake the bridge watcher pattern used by
    /// `cancel_for_child_with`. We mirror the watcher here (a clone of
    /// the same select! shape) and confirm it exits within the bounded
    /// window — without this, the watcher would park indefinitely.
    #[tokio::test]
    async fn cancel_guard_drop_wakes_bridge_watcher() {
        let token = CancellationToken::new();
        let harness = CancellationToken::new();
        let probe = Arc::new(AtomicBool::new(false));
        let token_for_watcher = token.clone();
        let harness_for_watcher = harness.clone();
        let watcher_flag = probe.clone();
        let watcher = tokio::spawn(async move {
            tokio::select! {
                _ = harness_for_watcher.cancelled() => {}
                _ = token_for_watcher.cancelled() => {}
            }
            watcher_flag.store(true, Ordering::SeqCst);
        });
        {
            let _g = CancelGuard::new(token);
        }
        let joined = tokio::time::timeout(std::time::Duration::from_millis(200), watcher)
            .await
            .expect("watcher must exit well before the timeout");
        joined.expect("watcher task must not panic");
        assert!(
            probe.load(Ordering::SeqCst),
            "bridge watcher must exit when guard drops"
        );
    }
}

#[cfg(test)]
tokio::task_local! {static LOCAL_SUPERVISED: ();}
#[cfg(test)]
impl SubagentTool {
    pub(crate) async fn launch_local_test_child(
        &self,
        id: &str,
        input: &serde_json::Value,
        pin: &crate::agents::RolePin,
        cancel: &CancellationToken,
    ) -> Result<(), BackgroundLaunchError> {
        LOCAL_SUPERVISED
            .scope(
                (),
                self.launch_supervised(
                    id,
                    input,
                    Some(pin),
                    cancel,
                    self.acquire_worker(cancel),
                    async { Ok(None) },
                ),
            )
            .await
    }
}
