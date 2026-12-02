//! Stability rescue test suite — covers TraceSink wiring, act() error
//! rescue, per-turn timeout, and StallTracker dispersion.

use std::future::Future;
use std::pin::Pin;

use crate::sync_primitives::{Arc, Mutex};

use crate::error::Result as AlephResult;
use crate::harness::callback::NoopHarnessCallback;
use crate::harness::deps::HarnessDeps;
use crate::harness::trace::{LoopTraceEvent, LoopTraceSessionOutcome};
use crate::harness::trace_sink::TraceSink;
use crate::providers::adapter::{NativeToolCall, ProviderResponse, RequestPayload, StopReason};
use crate::providers::AiProvider;
use crate::routing::session_key::SessionKey;
use crate::session::events::{
    now_ms, MessageContent, SessionEvent, ToolOutput, ToolOutputMetadata, TurnTrigger,
};
use crate::session::in_process::InProcessActorSessionService;
use crate::session::store::{migrate_add_session_events, SessionEventStore, SqliteEventStore};

/// Captures every `LoopTraceEvent` for assertion.
pub(super) struct RecordingTraceSink {
    pub(super) events: Arc<Mutex<Vec<LoopTraceEvent>>>,
}

impl RecordingTraceSink {
    pub(super) fn new() -> (Arc<Self>, Arc<Mutex<Vec<LoopTraceEvent>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::new(Self {
            events: events.clone(),
        });
        (sink, events)
    }
}

impl TraceSink for RecordingTraceSink {
    fn on_trace(&self, event: &LoopTraceEvent) {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(event.clone());
    }
    fn flush(&self) {}
}

/// Provider whose `process` future never resolves. Used for timeout tests.
pub(super) struct HangingProvider;

impl AiProvider for HangingProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        Box::pin(std::future::pending())
    }
    fn name(&self) -> &str {
        "hanging"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

/// Provider that returns one text-only response carrying a fixed token
/// `usage` — the Think loop sees no tool_calls and terminates in one turn.
pub(super) struct UsageTextProvider {
    pub(super) usage: crate::providers::adapter::TokenUsage,
}

impl AiProvider for UsageTextProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        let usage = self.usage.clone();
        Box::pin(async move {
            Ok(ProviderResponse {
                text: Some("done".to_string()),
                stop_reason: crate::providers::adapter::StopReason::EndTurn,
                truncated_tool_call: None,
                provider_error: None,
                usage: Some(usage),
                ..Default::default()
            })
        })
    }
    fn name(&self) -> &str {
        "usage-text"
    }
    fn color(&self) -> &str {
        "#00ff00"
    }
}

/// Provider that returns one tool_call (`name`) once, then text-only "done".
pub(super) struct OneShotToolProvider {
    pub(super) name: String,
    pub(super) calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl AiProvider for OneShotToolProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        let calls = self.calls.clone();
        let tool = self.name.clone();
        Box::pin(async move {
            let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                Ok(ProviderResponse {
                    text: None,
                    tool_calls: vec![NativeToolCall {
                        thought_signature: None,
                        id: format!("c-{n}"),
                        name: tool,
                        arguments: serde_json::json!({}),
                    }],
                    thinking: None,
                    thinking_signature: None,
                    stop_reason: StopReason::ToolUse,
                    truncated_tool_call: None,
                    provider_error: None,
                    usage: None,
                    reasoning_replay: None,
                })
            } else {
                Ok(ProviderResponse::text_only("done".into()))
            }
        })
    }
    fn name(&self) -> &str {
        "oneshot"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

/// Tool service that succeeds for tools whose name starts with "ok_" and
/// fails for tools whose name starts with "fail_".
pub(super) struct MixedTools;

#[async_trait::async_trait]
impl crate::tools::service::ToolService for MixedTools {
    async fn execute(
        &self,
        name: &str,
        _input: serde_json::Value,
    ) -> Result<ToolOutput, crate::tools::service::ToolError> {
        if name.starts_with("fail_") {
            Err(crate::tools::service::ToolError::Other(format!(
                "mixed tool {name} forced fail"
            )))
        } else {
            Ok(ToolOutput {
                value: serde_json::json!({"name": name}),
                metadata: ToolOutputMetadata::default(),
            })
        }
    }
    async fn list(&self) -> Vec<crate::tools::service::ToolDefinition> {
        Vec::new()
    }
    async fn describe(&self, _name: &str) -> Option<crate::tools::service::ToolDefinition> {
        None
    }
    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        std::sync::Arc::from([])
    }
}

/// A `LoopTool` that never returns, declaring a 150ms budget for itself.
///
/// Behind the production `ScopedToolService` (see [`hanging_tool_service`]) —
/// the tool layer is where a call's wall clock lives now, so a hang is bounded
/// there, not by the harness.
pub(super) struct HangingLoopTool;

#[async_trait::async_trait]
impl crate::tools::runtime::LoopTool for HangingLoopTool {
    fn name(&self) -> &str {
        "slow_tool"
    }
    fn description(&self) -> &str {
        "never returns"
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }
    async fn execute(
        &self,
        _input: serde_json::Value,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> crate::tools::runtime::ToolResult {
        std::future::pending().await
    }
    fn max_duration_ms(&self) -> Option<u64> {
        Some(150)
    }
}

pub(super) fn hanging_tool_service() -> Arc<dyn crate::tools::service::ToolService> {
    let mut registry = crate::tools::runtime::LoopToolRegistry::new();
    registry.register(Box::new(HangingLoopTool));
    Arc::new(crate::tools::ScopedToolService::new(
        Arc::new(registry),
        std::collections::BTreeSet::new(),
    ))
}

/// Build a fresh attached session with one `TurnStarted` + `UserMessage`
/// pair so `harness.run` has work on first call.
pub(super) async fn fresh_session(
    tag: &str,
) -> (
    Arc<dyn crate::session::service::SessionService>,
    crate::session::service::SessionId,
) {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    let store: Arc<dyn SessionEventStore> = Arc::new(SqliteEventStore::new(conn));
    let session: Arc<dyn crate::session::service::SessionService> =
        Arc::new(InProcessActorSessionService::new(store));

    let sid = SessionKey::ephemeral(tag);
    session.attach(sid.clone()).await.unwrap();
    let turn = uuid::Uuid::new_v4();
    session
        .emit_event(
            &sid,
            SessionEvent::TurnStarted {
                turn_id: turn,
                trigger: TurnTrigger::UserMessage,
                at: now_ms(),
            },
        )
        .await
        .unwrap();
    session
        .emit_event(
            &sid,
            SessionEvent::UserMessage {
                turn_id: turn,
                content: MessageContent {
                    text: "go".into(),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                at: now_ms(),
                synthetic: false,
                author_user_id: None,
            },
        )
        .await
        .unwrap();
    (session, sid)
}

/// Minimal `HarnessDeps` builder used by stability tests. All `Option` fields
/// default to `None`. Trace sink is `None` unless the test injects one.
///
/// Tests that need a different LLM/tool/sandbox set construct deps directly.
pub(super) fn minimal_deps(
    session: Arc<dyn crate::session::service::SessionService>,
    tools: Arc<dyn crate::tools::service::ToolService>,
    llm: Arc<dyn AiProvider>,
) -> HarnessDeps {
    HarnessDeps {
        tool_descriptor_lookup: None,
        session,
        tools,
        llm,
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    }
}

use crate::harness::agent::AgentHarness;
use crate::harness::trait_def::HarnessError;

#[tokio::test]
async fn recording_sink_captures_full_lifecycle() {
    let (sink, events) = RecordingTraceSink::new();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider: Arc<dyn AiProvider> = Arc::new(OneShotToolProvider {
        name: "ok_tool".into(),
        calls,
    });
    let (session, sid) = fresh_session("trace-lifecycle").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let mut deps = minimal_deps(session, tools, provider);
    deps.trace_sink = Some(sink);
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    harness.run(&sid, &mut cb, &cancel).await.expect("run ok");

    let captured = events.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let names: Vec<&str> = captured
        .iter()
        .map(|e| match e {
            LoopTraceEvent::TurnStarted { .. } => "TurnStarted",
            LoopTraceEvent::TurnStateEntered { .. } => "TurnStateEntered",
            LoopTraceEvent::TextEmitted { .. } => "TextEmitted",
            LoopTraceEvent::ReasoningEmitted { .. } => "ReasoningEmitted",
            LoopTraceEvent::ToolCallStarted { .. } => "ToolCallStarted",
            LoopTraceEvent::ToolCallCompleted { .. } => "ToolCallCompleted",
            LoopTraceEvent::TurnCompleted { .. } => "TurnCompleted",
            LoopTraceEvent::SessionCompleted { .. } => "SessionCompleted",
            LoopTraceEvent::WorktreeCreated { .. } => "WorktreeCreated",
            LoopTraceEvent::WorktreeCleanedUp { .. } => "WorktreeCleanedUp",
            LoopTraceEvent::McpScopeAttached { .. } => "McpScopeAttached",
            LoopTraceEvent::McpScopeCleaned { .. } => "McpScopeCleaned",
            LoopTraceEvent::ProviderUsage { .. } => "ProviderUsage",
            LoopTraceEvent::ReactiveCompactionAttempted { .. } => "ReactiveCompactionAttempted",
            LoopTraceEvent::VerifierVeto { .. } => "VerifierVeto",
            LoopTraceEvent::MoaAdvisor { .. } => "MoaAdvisor",
            LoopTraceEvent::MoaAggregating { .. } => "MoaAggregating",
            LoopTraceEvent::MoaAdvisorSpend { .. } => "MoaAdvisorSpend",
            LoopTraceEvent::MoaTurnTrace { .. } => "MoaTurnTrace",
            LoopTraceEvent::CacheHealthDegraded { .. } => "CacheHealthDegraded",
        })
        .collect();
    // 2 turns: tool turn + final text turn. Then SessionCompleted.
    assert!(
        names.contains(&"TurnStarted"),
        "missing TurnStarted: {names:?}"
    );
    assert!(
        names.iter().filter(|n| **n == "TurnStateEntered").count() >= 2,
        "expected at least 2 TurnStateEntered events: {names:?}",
    );
    assert!(
        names.contains(&"ToolCallStarted") && names.contains(&"ToolCallCompleted"),
        "missing tool lifecycle events: {names:?}",
    );
    assert!(
        names.last().copied() == Some("SessionCompleted"),
        "SessionCompleted should be last: {names:?}",
    );
}

#[tokio::test]
async fn noop_sink_zero_overhead() {
    // No sink wired — the harness must complete without ever building events.
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider: Arc<dyn AiProvider> = Arc::new(OneShotToolProvider {
        name: "ok_tool".into(),
        calls,
    });
    let (session, sid) = fresh_session("trace-zero").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    // trace_sink stays None — the helper sets it that way.
    let deps = minimal_deps(session, tools, provider);
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    harness.run(&sid, &mut cb, &cancel).await.expect("ok");
}

/// After Task 2 lands, a tool failure becomes a tool_result(is_error=true) in
/// the session log and the model gets a chance to recover on the next Think.
/// Currently (pre-Task 2), the harness aborts via `HarnessError::Tool`.
#[tokio::test]
async fn tool_failure_recovers_in_next_think() {
    struct RecoveryProvider {
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl AiProvider for RecoveryProvider {
        fn process<'a>(
            &'a self,
            _payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
            let calls = self.calls.clone();
            Box::pin(async move {
                let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 0 {
                    Ok(ProviderResponse {
                        text: None,
                        tool_calls: vec![NativeToolCall {
                            thought_signature: None,
                            id: "c-0".into(),
                            name: "fail_one".into(),
                            arguments: serde_json::json!({}),
                        }],
                        thinking: None,
                        thinking_signature: None,
                        stop_reason: StopReason::ToolUse,
                        truncated_tool_call: None,
                        provider_error: None,
                        usage: None,
                        reasoning_replay: None,
                    })
                } else {
                    Ok(ProviderResponse::text_only("recovered".into()))
                }
            })
        }
        fn name(&self) -> &str {
            "recovery"
        }
        fn color(&self) -> &str {
            "#000000"
        }
    }

    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider: Arc<dyn AiProvider> = Arc::new(RecoveryProvider {
        calls: calls.clone(),
    });
    let (session, sid) = fresh_session("recover-tool-fail").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let deps = minimal_deps(session.clone(), tools, provider);
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    let outcome = harness.run(&sid, &mut cb, &cancel).await;

    assert!(
        outcome.is_ok(),
        "harness must not abort on tool error: {outcome:?}"
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "model should be called twice (tool turn + recovery turn)",
    );
    let events = session.get_events(&sid, None, None).await.unwrap();
    let has_tool_error = events
        .iter()
        .any(|r| matches!(r.event, SessionEvent::ToolError { .. }));
    assert!(has_tool_error, "session log must contain ToolError event");
}

#[tokio::test]
async fn partial_batch_failure_continues() {
    struct BatchProvider {
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl AiProvider for BatchProvider {
        fn process<'a>(
            &'a self,
            _payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
            let calls = self.calls.clone();
            Box::pin(async move {
                let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 0 {
                    Ok(ProviderResponse {
                        text: None,
                        tool_calls: vec![
                            NativeToolCall {
                                thought_signature: None,
                                id: "a".into(),
                                name: "ok_a".into(),
                                arguments: serde_json::json!({}),
                            },
                            NativeToolCall {
                                thought_signature: None,
                                id: "b".into(),
                                name: "fail_b".into(),
                                arguments: serde_json::json!({}),
                            },
                            NativeToolCall {
                                thought_signature: None,
                                id: "c".into(),
                                name: "ok_c".into(),
                                arguments: serde_json::json!({}),
                            },
                        ],
                        thinking: None,
                        thinking_signature: None,
                        stop_reason: StopReason::ToolUse,
                        truncated_tool_call: None,
                        provider_error: None,
                        usage: None,
                        reasoning_replay: None,
                    })
                } else {
                    Ok(ProviderResponse::text_only("done".into()))
                }
            })
        }
        fn name(&self) -> &str {
            "batch"
        }
        fn color(&self) -> &str {
            "#000000"
        }
    }

    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider: Arc<dyn AiProvider> = Arc::new(BatchProvider { calls });
    let (session, sid) = fresh_session("partial-batch").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let deps = minimal_deps(session.clone(), tools, provider);
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    harness.run(&sid, &mut cb, &cancel).await.expect("ok");

    let events = session.get_events(&sid, None, None).await.unwrap();
    let n_results = events
        .iter()
        .filter(|r| matches!(r.event, SessionEvent::ToolResult { .. }))
        .count();
    let n_errors = events
        .iter()
        .filter(|r| matches!(r.event, SessionEvent::ToolError { .. }))
        .count();
    assert_eq!(
        n_results, 2,
        "expected 2 ToolResult (ok_a, ok_c): events={events:#?}"
    );
    assert_eq!(
        n_errors, 1,
        "expected 1 ToolError (fail_b): events={events:#?}"
    );
}

#[tokio::test]
async fn consecutive_total_failure_caps_loop() {
    struct AlwaysFailProvider;
    impl AiProvider for AlwaysFailProvider {
        fn process<'a>(
            &'a self,
            _payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
            Box::pin(async move {
                Ok(ProviderResponse {
                    text: None,
                    tool_calls: vec![NativeToolCall {
                        thought_signature: None,
                        id: format!("c-{}", uuid::Uuid::new_v4()),
                        name: "fail_x".into(),
                        arguments: serde_json::json!({}),
                    }],
                    thinking: None,
                    thinking_signature: None,
                    stop_reason: StopReason::ToolUse,
                    truncated_tool_call: None,
                    provider_error: None,
                    usage: None,
                    reasoning_replay: None,
                })
            })
        }
        fn name(&self) -> &str {
            "always-fail"
        }
        fn color(&self) -> &str {
            "#000000"
        }
    }

    let provider: Arc<dyn AiProvider> = Arc::new(AlwaysFailProvider);
    let (session, sid) = fresh_session("cap-loop").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let mut deps = minimal_deps(session, tools, provider);
    deps.consecutive_failure_cap = Some(3);
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();

    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        harness.run(&sid, &mut cb, &cancel),
    )
    .await;
    outcome.expect("must terminate within 2s").expect("Ok exit");
    assert!(harness.hit_limit(), "hit_limit should be true after cap");
}

// Phase-2: per-turn timeouts (Think + Act) and the cross-turn stall watchdog
// route through Ok(HitLimit) instead of Err(HarnessError::StalledTurn|Stalled)
// so the gateway maps them to a friendly i18n ErrLoopExhausted reply rather
// than a FlowError::Internal red banner. Phase + tool_name detail is now
// emitted via tracing::warn! at the watchdog trip site, not the public API.

#[tokio::test]
async fn think_phase_timeout_terminates_via_hit_limit() {
    let provider: Arc<dyn AiProvider> = Arc::new(HangingProvider);
    let (session, sid) = fresh_session("think-timeout").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let mut deps = minimal_deps(session, tools, provider);
    deps.turn_timeout = Some(std::time::Duration::from_millis(200));
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        harness.run(&sid, &mut cb, &cancel),
    )
    .await
    .expect("must return within 2s");

    result
        .expect("Phase-2: Think-phase timeout must surface as Ok(HitLimit), not Err(StalledTurn)");
    assert!(
        harness.hit_limit(),
        "hit_limit must be true after Think turn timeout",
    );
    assert!(
        started.elapsed() < std::time::Duration::from_millis(800),
        "harness must abort within ~3× timeout, took {:?}",
        started.elapsed(),
    );
}

/// The Act phase is no longer judged by `turn_timeout`. That clock's one
/// remaining home is `think.rs::race_llm_call` — an LLM call has no human gate
/// in front of it, a tool call does. The harness used to wrap `turn_timeout`
/// around the whole Act future, which put the operator's approval wait *inside*
/// the tool's execution budget; production `turn_timeout` (120s) is the same
/// order as the approval timeout, so a slow human aborted the entire run.
///
/// A hung tool is now bounded where it should be — by its own budget, in
/// `ScopedToolService::execute_inner`, below the approval gate — and the overrun
/// comes back as a recoverable `ToolError`, so the run finishes normally instead
/// of dying with `hit_limit`.
#[tokio::test]
async fn hung_tool_is_bounded_by_its_own_budget_not_the_turn_timeout() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider: Arc<dyn AiProvider> = Arc::new(OneShotToolProvider {
        name: "slow_tool".into(),
        calls,
    });
    let (session, sid) = fresh_session("act-timeout").await;

    let mut deps = minimal_deps(session, hanging_tool_service(), provider);
    // Ten seconds: long enough that if `turn_timeout` were still the Act clock,
    // the outer 2s guard below would fire first and fail the test.
    deps.turn_timeout = Some(std::time::Duration::from_secs(10));
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        harness.run(&sid, &mut cb, &cancel),
    )
    .await
    .expect("the tool's own 150ms budget must bound the hang");

    result.expect("a tool budget overrun is recoverable, not a run abort");
    assert!(
        !harness.hit_limit(),
        "a recoverable tool timeout must not exhaust the run",
    );
}

#[tokio::test]
async fn parent_cancel_takes_precedence_over_timeout() {
    let provider: Arc<dyn AiProvider> = Arc::new(HangingProvider);
    let (session, sid) = fresh_session("cancel-vs-timeout").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let mut deps = minimal_deps(session, tools, provider);
    deps.turn_timeout = Some(std::time::Duration::from_secs(1));
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    let cancel_clone = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        cancel_clone.cancel();
    });

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        harness.run(&sid, &mut cb, &cancel),
    )
    .await
    .expect("must return within 2s");

    assert!(
        matches!(result, Err(HarnessError::Cancelled)),
        "expected Cancelled, got {result:?}"
    );
}

#[tokio::test]
async fn outcome_mapping_for_stalled_turn() {
    let (sink, events) = RecordingTraceSink::new();
    let provider: Arc<dyn AiProvider> = Arc::new(HangingProvider);
    let (session, sid) = fresh_session("trace-stalled").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let mut deps = minimal_deps(session, tools, provider);
    deps.turn_timeout = Some(std::time::Duration::from_millis(150));
    deps.trace_sink = Some(sink);
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        harness.run(&sid, &mut cb, &cancel),
    )
    .await
    .expect("must return within 2s");

    let captured = events.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let session_completed = captured
        .iter()
        .rev()
        .find_map(|e| match e {
            LoopTraceEvent::SessionCompleted { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .expect("SessionCompleted must be emitted");
    // Phase-2: StalledTurn now maps to HitLimit (not Cancelled) so the
    // gateway can render the friendly i18n ErrLoopExhausted reply.
    assert_eq!(
        session_completed,
        crate::harness::trace::LoopTraceSessionOutcome::HitLimit,
        "Phase-2: StalledTurn must map to HitLimit outcome",
    );
}

use crate::harness::StallConfig;

#[tokio::test]
async fn cross_turn_stall_still_works() {
    struct SlowTextProvider;
    impl AiProvider for SlowTextProvider {
        fn process<'a>(
            &'a self,
            _payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
            Box::pin(async move {
                // 100ms per LLM call; nothing happens between calls.
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                Ok(ProviderResponse::text_only("...".into()))
            })
        }
        fn name(&self) -> &str {
            "slow-text"
        }
        fn color(&self) -> &str {
            "#000000"
        }
    }

    let provider: Arc<dyn AiProvider> = Arc::new(SlowTextProvider);
    let (session, sid) = fresh_session("cross-turn-stall").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let mut deps = minimal_deps(session, tools, provider);
    // After Task 4, record_activity also fires inside the Think completion
    // path, so this test specifically exercises the "no Think completion at all"
    // case. We force that by pre-stalling the tracker via a 50ms budget.
    deps.stall_config =
        Some(StallConfig::default().with_timeout(std::time::Duration::from_millis(50)));
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();

    // Sleep first to age the tracker past its budget BEFORE first turn.
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        harness.run(&sid, &mut cb, &cancel),
    )
    .await
    .expect("must return within 2s");

    // Phase-2: cross-turn stall now routes through Ok(HitLimit) so the
    // gateway maps it to friendly i18n ErrLoopExhausted, not a fatal banner.
    result.expect("Phase-2: stall must surface as Ok(HitLimit), not Err(Stalled)");
    assert!(
        harness.hit_limit(),
        "hit_limit must be true after cross-turn stall trip",
    );
}

#[tokio::test]
async fn long_think_does_not_falsely_trip_stall() {
    // Provider takes 80ms per Think. Stall budget is 200ms. Model produces
    // text-only after first turn → Done. Without Task 4 dispersion, the
    // tracker would be aged 80ms+ at top of next iteration check, but with
    // dispersion it's reset right after Think.
    struct EightyMsThinkProvider {
        n: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl AiProvider for EightyMsThinkProvider {
        fn process<'a>(
            &'a self,
            _payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
            let n = self.n.clone();
            Box::pin(async move {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                let v = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if v == 0 {
                    Ok(ProviderResponse {
                        text: None,
                        tool_calls: vec![NativeToolCall {
                            thought_signature: None,
                            id: "c".into(),
                            name: "ok_x".into(),
                            arguments: serde_json::json!({}),
                        }],
                        thinking: None,
                        thinking_signature: None,
                        stop_reason: StopReason::ToolUse,
                        truncated_tool_call: None,
                        provider_error: None,
                        usage: None,
                        reasoning_replay: None,
                    })
                } else {
                    Ok(ProviderResponse::text_only("done".into()))
                }
            })
        }
        fn name(&self) -> &str {
            "80ms"
        }
        fn color(&self) -> &str {
            "#000000"
        }
    }

    let provider: Arc<dyn AiProvider> = Arc::new(EightyMsThinkProvider {
        n: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    });
    let (session, sid) = fresh_session("no-false-stall").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let mut deps = minimal_deps(session, tools, provider);
    deps.stall_config =
        Some(StallConfig::default().with_timeout(std::time::Duration::from_millis(200)));
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        harness.run(&sid, &mut cb, &cancel),
    )
    .await
    .expect("must finish within 3s");

    result.expect("legitimate two-turn run must succeed without stalling");
}

#[tokio::test]
async fn session_error_path_carries_error_class_in_tracing() {
    // Regression test for Stage 1: pin the class mapping that the
    // Err(e) branch in agent.rs now dispatches on. Pure unit-level
    // contract test — proves the seam is wired correctly without
    // having to spin up a full Harness session.
    use crate::error::{AlephError, ErrorClass};
    use crate::harness::trait_def::HarnessError;
    use crate::tools::service::ToolError;

    assert_eq!(
        HarnessError::Llm(AlephError::network("net blip")).class(),
        ErrorClass::Transient,
    );
    assert_eq!(HarnessError::Cancelled.class(), ErrorClass::Recoverable);
    assert_eq!(
        HarnessError::Tool(ToolError::NotFound {
            name: "ghost".into()
        })
        .class(),
        ErrorClass::Fixable,
    );
}

#[tokio::test]
async fn session_completed_and_turn_metrics_carry_total_tokens() {
    use crate::providers::adapter::TokenUsage;
    let (sink, events) = RecordingTraceSink::new();
    let provider: Arc<dyn AiProvider> = Arc::new(UsageTextProvider {
        usage: TokenUsage {
            input_tokens: 8,
            output_tokens: 14,
            cache_read_tokens: Some(2),
            cache_creation_tokens: None,
            thinking_tokens: None,
            cost: None,
        },
    });
    let (session, sid) = fresh_session("trace-tokens").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let mut deps = minimal_deps(session, tools, provider);
    deps.trace_sink = Some(sink);
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    harness.run(&sid, &mut cb, &cancel).await.expect("run ok");

    let captured = events.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // Single text-only turn: 8 + 14 + 2 = 24.
    let session_completed = captured.iter().find_map(|e| match e {
        LoopTraceEvent::SessionCompleted { total_tokens, .. } => Some(*total_tokens),
        _ => None,
    });
    assert_eq!(
        session_completed,
        Some(24),
        "SessionCompleted.total_tokens should be the cumulative sum",
    );
    let turn_metrics = captured.iter().find_map(|e| match e {
        LoopTraceEvent::TurnCompleted { metrics, .. } => Some(metrics.total_tokens),
        _ => None,
    });
    assert_eq!(
        turn_metrics,
        Some(24),
        "TurnCompleted metrics.total_tokens should be the turn's usage sum",
    );
}

// ---------------------------------------------------------------------------
// A harness error is not a cancellation
// ---------------------------------------------------------------------------

/// Provider whose every call fails with a non-cancel error.
struct FailingProvider;
impl AiProvider for FailingProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move {
            Err(crate::error::AlephError::authentication(
                "test-provider",
                "bad key",
            ))
        })
    }
    fn name(&self) -> &str {
        "failing"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

async fn seed_prior_reply(
    session: &Arc<dyn crate::session::service::SessionService>,
    sid: &crate::session::service::SessionId,
) {
    session
        .emit_event(
            sid,
            SessionEvent::AssistantMessage {
                turn_id: uuid::Uuid::new_v4(),
                content: MessageContent {
                    text: "earlier run answer".into(),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                usage: None,
                at: now_ms(),
                model: None,
                model_provider: None,
                model_generation: None,
            },
        )
        .await
        .unwrap();
}

/// A provider failure is a failure, not a user cancellation.
///
/// The exit arm used to compute `HarnessError::class()` and then fan all four
/// `ErrorClass` variants into `LoopTraceSessionOutcome::Cancelled`, so an auth
/// failure, a session-store write error and an exhausted reactive compaction
/// all reached every trace surface as
/// `AgentTracePresentationStatus::Info` labelled "cancelled" — softer than the
/// `Failed` a mere `HitLimit` cap renders as, and indistinguishable from the
/// user pressing stop. The session log has always told them apart
/// (`RunOutcome::Errored`); this pins the trace projection to agree with it.
#[tokio::test]
async fn a_provider_failure_is_traced_as_failed_not_cancelled() {
    let (sink, events) = RecordingTraceSink::new();
    let provider: Arc<dyn AiProvider> = Arc::new(FailingProvider);
    let (session, sid) = fresh_session("trace-failed").await;
    seed_prior_reply(&session, &sid).await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let mut deps = minimal_deps(session, tools, provider);
    deps.trace_sink = Some(sink);
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    let result = harness.run(&sid, &mut cb, &cancel).await;
    assert!(result.is_err(), "the run must surface the provider error");

    let captured = events.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(
        captured.iter().any(|event| matches!(
            event,
            LoopTraceEvent::SessionCompleted {
                final_text: None,
                ..
            }
        )),
        "a failed run must not replay the preceding run's answer"
    );
    let outcome = captured
        .iter()
        .rev()
        .find_map(|e| match e {
            LoopTraceEvent::SessionCompleted { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .expect("SessionCompleted must be emitted");
    assert_eq!(
        outcome,
        crate::harness::trace::LoopTraceSessionOutcome::Failed,
        "a provider error must trace as Failed, never as Cancelled",
    );
}

/// The other half of the same predicate: a genuine cooperative cancel must
/// still read as `Cancelled`. Without this the fix above could have been
/// "rename Cancelled to Failed", which is the same lie pointing the other way.
#[tokio::test]
async fn a_real_cancel_is_still_traced_as_cancelled() {
    let (sink, events) = RecordingTraceSink::new();
    let provider: Arc<dyn AiProvider> = Arc::new(HangingProvider);
    let (session, sid) = fresh_session("trace-cancelled").await;
    seed_prior_reply(&session, &sid).await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let mut deps = minimal_deps(session, tools, provider);
    deps.trace_sink = Some(sink);
    let harness = AgentHarness::new(deps);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel();
    let result = harness.run(&sid, &mut cb, &cancel).await;
    assert!(
        matches!(result, Err(HarnessError::Cancelled)),
        "expected Cancelled, got {result:?}"
    );

    let captured = events.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(
        captured.iter().any(|event| matches!(
            event,
            LoopTraceEvent::SessionCompleted {
                final_text: None,
                ..
            }
        )),
        "a cancelled run must not replay the preceding run's answer"
    );
    let outcome = captured
        .iter()
        .rev()
        .find_map(|e| match e {
            LoopTraceEvent::SessionCompleted { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .expect("SessionCompleted must be emitted");
    assert_eq!(
        outcome,
        crate::harness::trace::LoopTraceSessionOutcome::Cancelled,
        "a cancel token firing must still trace as Cancelled",
    );
}

/// The error arm must not clobber a cause the loop already recorded.
///
/// Production sequence: `rescue::try_reactive_compact_and_retry` exhausts its
/// one-shot slot, calls `RescueHost::mark_rescue_exhausted` (which records
/// `TerminateReason::ReactiveCompactExhausted`) and returns the wrapped error —
/// which lands in exactly the arm this test drives. The blanket
/// `set_terminate_reason(Cancelled)` that used to sit there overwrote the
/// reason three frames after it was set, so the variant whose own doc says it
/// exists "so the `CompactAndRetry` path stops leaking into
/// `HarnessError::Llm`" never survived to a reader. The test records the
/// reason the same way the rescue host does, then makes the turn fail.
#[tokio::test]
async fn the_error_arm_preserves_a_terminate_reason_the_loop_already_recorded() {
    let (sink, events) = RecordingTraceSink::new();
    let provider: Arc<dyn AiProvider> = Arc::new(FailingProvider);
    let (session, sid) = fresh_session("trace-keeps-reason").await;
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);

    let mut deps = minimal_deps(session, tools, provider);
    deps.trace_sink = Some(sink);
    let harness = AgentHarness::new(deps);

    // Same call the rescue host makes on exhaustion.
    crate::context::compact::rescue::RescueHost::mark_rescue_exhausted(&harness);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    let _ = harness.run(&sid, &mut cb, &cancel).await;

    assert_eq!(
        harness.terminate_reason(),
        crate::orchestrator::dispatch::TerminateReason::ReactiveCompactExhausted,
        "the recorded cause must survive the error exit",
    );
    let captured = events.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let reason = captured
        .iter()
        .rev()
        .find_map(|e| match e {
            LoopTraceEvent::SessionCompleted {
                terminate_reason, ..
            } => terminate_reason.clone(),
            _ => None,
        })
        .expect("SessionCompleted must carry a terminate_reason");
    assert_eq!(
        reason,
        crate::orchestrator::dispatch::TerminateReason::ReactiveCompactExhausted,
        "the trace payload must carry the real cause, not `cancelled`",
    );
}

// ---------------------------------------------------------------------------
// A policy Halt is final — a late user message must not resume it
// ---------------------------------------------------------------------------

/// Verifier that halts every turn. `VerifierVerdict::Halt`'s own doc: "the
/// harness MUST exit immediately with `TerminateReason::StopHookHalt`".
struct AlwaysHaltVerifier;
#[async_trait::async_trait]
impl crate::verification::TurnVerifier for AlwaysHaltVerifier {
    async fn verify(
        &self,
        _ctx: &crate::verification::TurnVerifyContext<'_>,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> crate::verification::VerifierVerdict {
        crate::verification::VerifierVerdict::Halt {
            reason: "policy stop".into(),
        }
    }
}

/// Provider that appends a genuine (non-synthetic) user message to the session
/// while its own call is "in flight", then answers. That is the exact race
/// `has_unanswered_user_message` exists to catch: the message lands at a seq
/// past the turn's prompt watermark, so the model never saw it.
struct InjectsSteeringProvider {
    session: Arc<dyn crate::session::service::SessionService>,
    sid: crate::session::service::SessionId,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl AiProvider for InjectsSteeringProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = self
                .session
                .emit_event(
                    &self.sid,
                    SessionEvent::UserMessage {
                        turn_id: uuid::Uuid::new_v4(),
                        content: MessageContent {
                            text: "actually, also do this".into(),
                            blocks: vec![],
                            thinking: None,
                            thinking_signature: None,
                        },
                        at: now_ms(),
                        synthetic: false,
                        author_user_id: None,
                    },
                )
                .await;
            Ok(ProviderResponse::text_only("ok".into()))
        })
    }
    fn name(&self) -> &str {
        "injects-steering"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

fn halt_harness(
    session: Arc<dyn crate::session::service::SessionService>,
    sid: &crate::session::service::SessionId,
    calls: Arc<std::sync::atomic::AtomicUsize>,
    halting: bool,
) -> AgentHarness {
    let provider: Arc<dyn AiProvider> = Arc::new(InjectsSteeringProvider {
        session: session.clone(),
        sid: sid.clone(),
        calls,
    });
    let tools: Arc<dyn crate::tools::service::ToolService> = Arc::new(MixedTools);
    let mut deps = minimal_deps(session, tools, provider);
    if halting {
        deps.verifier_chain = Some(Arc::new(
            crate::verification::VerifierChain::builder()
                .with(Arc::new(AlwaysHaltVerifier))
                .build(),
        ));
    }
    // Bound the control case: without the halt the follow-up continuation is
    // supposed to keep going, and this test must not depend on
    // MAX_FOLLOWUP_CONTINUATIONS to stop it.
    deps.max_iterations = Some(4);
    AgentHarness::new(deps)
}

/// Control: the mechanism really does produce a follow-up continuation.
///
/// Without this the Halt assertion below could pass for the wrong reason (no
/// unanswered message was ever detected), which is the failure mode a
/// prose-only ruling has and a test is supposed to remove.
#[tokio::test]
async fn a_late_user_message_does_resume_a_model_chosen_stop() {
    let (session, sid) = fresh_session("halt-control").await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let harness = halt_harness(session, &sid, calls.clone(), false);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    let _ = harness.run(&sid, &mut cb, &cancel).await;

    assert!(
        calls.load(std::sync::atomic::Ordering::SeqCst) > 1,
        "a model-chosen Done with a late user message must continue the loop; \
         got {} LLM call(s)",
        calls.load(std::sync::atomic::Ordering::SeqCst),
    );
}

/// A verifier `Halt` is a policy stop, and policy does not depend on whether a
/// steering message happened to land during the halted turn.
///
/// The `Done` the Halt path returns carries `hit_limit`, but the follow-up
/// continuation used to test only "is there an unanswered user message?" — so
/// the same run either honoured `StopHookHalt` or resumed straight through it
/// depending purely on message timing, while `terminate_reason` kept saying
/// `StopHookHalt` for however many turns followed.
#[tokio::test]
async fn a_policy_halt_is_not_resumed_by_a_late_user_message() {
    let (session, sid) = fresh_session("halt-final").await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let harness = halt_harness(session, &sid, calls.clone(), true);

    let mut cb = NoopHarnessCallback;
    let cancel = tokio_util::sync::CancellationToken::new();
    let _ = harness.run(&sid, &mut cb, &cancel).await;

    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the halted turn is the only turn; a late user message must not \
         resume a policy stop",
    );
    assert!(
        matches!(
            harness.terminate_reason(),
            crate::orchestrator::dispatch::TerminateReason::StopHookHalt { .. }
        ),
        "the run must end on StopHookHalt, got {:?}",
        harness.terminate_reason(),
    );
}

// ---------------------------------------------------------------------------
// One terminate reason — the trace and the harness must not disagree
// ---------------------------------------------------------------------------

/// Replays `responses` in order, then `"answered"`. Appends a genuine user
/// message while call number `inject_on` (zero-based) is in flight.
struct ScriptedSteeringProvider {
    session: Arc<dyn crate::session::service::SessionService>,
    sid: crate::session::service::SessionId,
    responses: Vec<ProviderResponse>,
    inject_on: Option<usize>,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl AiProvider for ScriptedSteeringProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move {
            let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.inject_on == Some(call) {
                self.session
                    .emit_event(
                        &self.sid,
                        SessionEvent::UserMessage {
                            turn_id: uuid::Uuid::new_v4(),
                            content: MessageContent {
                                text: "one more thing".into(),
                                blocks: vec![],
                                thinking: None,
                                thinking_signature: None,
                            },
                            at: now_ms(),
                            synthetic: false,
                            author_user_id: None,
                        },
                    )
                    .await
                    .expect("inject steering message");
            }
            Ok(self
                .responses
                .get(call)
                .cloned()
                .unwrap_or_else(|| ProviderResponse::text_only("answered".into())))
        })
    }
    fn name(&self) -> &str {
        "scripted-steering"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

fn truncated_text(text: &str) -> ProviderResponse {
    ProviderResponse {
        stop_reason: StopReason::MaxTokens,
        ..ProviderResponse::text_only(text.into())
    }
}

struct TracedRun {
    harness: AgentHarness,
    outcome: crate::harness::trace::LoopTraceSessionOutcome,
    hit_limit: bool,
    calls: usize,
}

async fn traced_run(
    tag: &str,
    responses: Vec<ProviderResponse>,
    inject_on: Option<usize>,
    halting: bool,
) -> TracedRun {
    let (sink, events) = RecordingTraceSink::new();
    let (session, sid) = fresh_session(tag).await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider: Arc<dyn AiProvider> = Arc::new(ScriptedSteeringProvider {
        session: session.clone(),
        sid: sid.clone(),
        responses,
        inject_on,
        calls: calls.clone(),
    });
    let mut deps = minimal_deps(session, Arc::new(MixedTools), provider);
    deps.trace_sink = Some(sink);
    if halting {
        deps.verifier_chain = Some(Arc::new(
            crate::verification::VerifierChain::builder()
                .with(Arc::new(AlwaysHaltVerifier))
                .build(),
        ));
    }
    let harness = AgentHarness::new(deps);
    harness
        .run(
            &sid,
            &mut NoopHarnessCallback,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("run should end without an error");

    let captured = events.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let (outcome, hit_limit) = captured
        .iter()
        .find_map(|event| match event {
            LoopTraceEvent::SessionCompleted {
                outcome, hit_limit, ..
            } => Some((*outcome, *hit_limit)),
            _ => None,
        })
        .expect("SessionCompleted must be emitted");
    TracedRun {
        harness,
        outcome,
        hit_limit,
        calls: calls.load(std::sync::atomic::Ordering::SeqCst),
    }
}

#[tokio::test]
async fn halt_trace_matches_the_terminate_reason() {
    let run = traced_run("halt-trace", vec![], None, true).await;

    assert!(matches!(
        run.harness.terminate_reason(),
        crate::orchestrator::dispatch::TerminateReason::StopHookHalt { .. }
    ));
    assert!(run.harness.hit_limit());
    assert_eq!(
        (run.outcome, run.hit_limit),
        (
            crate::harness::trace::LoopTraceSessionOutcome::HitLimit,
            true
        ),
    );
}

/// An exhausted recovery is a limit for the trace, but the harness was not
/// forced to stop: the model produced its last answer by itself.
#[tokio::test]
async fn exhausted_output_trace_matches_the_terminate_reason() {
    let responses = vec![truncated_text("partial"); 4];
    let run = traced_run("exhausted-trace", responses, None, false).await;

    assert_eq!(
        run.harness.terminate_reason(),
        crate::orchestrator::dispatch::TerminateReason::MaxOutputTokensExhausted,
    );
    assert!(!run.harness.hit_limit());
    assert_eq!(
        (run.outcome, run.hit_limit),
        (
            crate::harness::trace::LoopTraceSessionOutcome::HitLimit,
            true
        ),
    );
}

/// A degraded turn that a follow-up message reopened is not how the run ended.
#[tokio::test]
async fn followup_clears_a_degraded_reason() {
    // Initial call plus EMPTY_RESPONSE_RETRIES (2); the message lands on the last.
    let responses = vec![ProviderResponse::text_only(String::new()); 3];
    let run = traced_run("followup-clears", responses, Some(2), false).await;

    assert_eq!(run.calls, 4, "the follow-up message must get its own turn");
    assert_eq!(
        run.harness.terminate_reason(),
        crate::orchestrator::dispatch::TerminateReason::Completed,
    );
    assert_eq!(
        (run.outcome, run.hit_limit),
        (
            crate::harness::trace::LoopTraceSessionOutcome::Completed,
            false
        ),
    );
}

/// `is_hit_limit` is true for an exhausted recovery, so using it as the
/// follow-up gate would drop the user's message.
#[tokio::test]
async fn degraded_reason_still_admits_a_followup() {
    let responses = vec![truncated_text("partial"); 4];
    let run = traced_run("followup-admitted", responses, Some(3), false).await;

    assert_eq!(run.calls, 5, "the late message must be answered");
}

// ---------------------------------------------------------------------------
// A response that did not finish never runs its tool calls
// ---------------------------------------------------------------------------

/// Succeeds for every call and counts them. Lists `noop_tool`, so that text
/// promotion accepts it.
#[derive(Default)]
struct CountingTools {
    executed: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl crate::tools::service::ToolService for CountingTools {
    async fn execute(
        &self,
        name: &str,
        _input: serde_json::Value,
    ) -> Result<ToolOutput, crate::tools::service::ToolError> {
        self.executed
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(ToolOutput {
            value: serde_json::json!({ "name": name }),
            metadata: ToolOutputMetadata::default(),
        })
    }
    async fn list(&self) -> Vec<crate::tools::service::ToolDefinition> {
        Vec::new()
    }
    async fn describe(&self, _name: &str) -> Option<crate::tools::service::ToolDefinition> {
        None
    }
    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        std::sync::Arc::from(vec![crate::tool_metadata::ToolDefinition::new(
            "noop_tool",
            "does nothing",
            serde_json::json!({ "type": "object" }),
            crate::ToolCategory::Builtin,
        )])
    }
}

/// Approves every turn and counts how often it was asked.
#[derive(Default)]
struct CountingVerifier {
    asked: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl crate::verification::TurnVerifier for CountingVerifier {
    async fn verify(
        &self,
        _ctx: &crate::verification::TurnVerifyContext<'_>,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> crate::verification::VerifierVerdict {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        crate::verification::VerifierVerdict::Continue
    }
}

/// One response carrying a complete call for every id in `ids`.
fn tool_response(ids: &[&str], stop_reason: StopReason) -> ProviderResponse {
    ProviderResponse {
        tool_calls: ids
            .iter()
            .map(|id| NativeToolCall {
                thought_signature: None,
                id: (*id).to_string(),
                name: "noop_tool".to_string(),
                // Distinct arguments, so no memo can stand in for a run.
                arguments: serde_json::json!({ "id": id }),
            })
            .collect(),
        stop_reason,
        ..ProviderResponse::text_only("working on it".into())
    }
}

#[tokio::test]
async fn companion_cancel_before_execute_tools_closes_the_unstarted_calls() {
    assert_eq!(
        settle_parked_companion_turn(false).await,
        LoopTraceSessionOutcome::Cancelled
    );
}

#[tokio::test]
async fn companion_failed_finalize_before_execute_tools_stays_failed() {
    assert_eq!(
        settle_parked_companion_turn(true).await,
        LoopTraceSessionOutcome::Failed
    );
}

async fn settle_parked_companion_turn(worker_failed: bool) -> LoopTraceSessionOutcome {
    use aleph_protocol::subagents_provider::{
        HarnessOperation, HarnessReply, HostOperation, HostResult, ProviderFault, TurnPhase,
    };
    use tokio::sync::{mpsc, oneshot};
    use tokio_util::sync::CancellationToken;

    use crate::harness::agent::remote::HarnessCall;

    let (session, sid) = fresh_session("companion-tools-boundary").await;
    let provider = Arc::new(ScriptedSteeringProvider {
        session: session.clone(),
        sid: sid.clone(),
        responses: vec![tool_response(&["one", "two"], StopReason::ToolUse)],
        inject_on: None,
        calls: Arc::default(),
    });
    let tools = Arc::new(CountingTools::default());
    let (sink, trace) = RecordingTraceSink::new();
    let mut deps = minimal_deps(session.clone(), tools.clone(), provider);
    deps.trace_sink = Some(sink);
    let harness = AgentHarness::new(deps);
    let owner = CancellationToken::new();
    let (send, mut receive) = mpsc::channel(1);
    let mut callback = NoopHarnessCallback;
    let core = harness.serve_child_harness(sid.clone(), &mut callback, &mut receive, &owner);
    let worker = async {
        let call = |operation| async {
            let (reply, answer) = oneshot::channel();
            assert!(send
                .send(HarnessCall {
                    operation,
                    cancel: owner.child_token(),
                    reply,
                })
                .await
                .is_ok());
            answer
                .await
                .expect("host reply")
                .expect("host operation succeeds")
        };
        assert!(matches!(
            call(HostOperation::OpenScope).await,
            HostResult::Opened { .. }
        ));
        let key = sid.to_key_string();
        let attachment = call(HostOperation::Attach {
            session: key.clone(),
        })
        .await;
        let HostResult::Attached { head_seq, .. } = attachment else {
            panic!("expected child attachment, got {attachment:?}");
        };
        assert!(matches!(
            call(HostOperation::Harness(HarnessOperation::BeginTurn {
                session: key.clone(),
                iterations: 0,
                tools: 0,
            }))
            .await,
            HostResult::Harness(HarnessReply::Turn(TurnPhase::Model { turn: 1 }))
        ));
        assert!(matches!(
            call(HostOperation::Harness(HarnessOperation::InvokeModel {
                turn: 1
            }))
            .await,
            HostResult::Harness(HarnessReply::Turn(TurnPhase::Tools { turn: 1 }))
        ));
        if worker_failed {
            assert!(matches!(
                call(HostOperation::Harness(HarnessOperation::Finalize {
                    session: key,
                    reply_boundary: Some(head_seq),
                    iterations: 0,
                    tools: 0,
                    outcome: Err(ProviderFault::Unavailable("worker failed".into())),
                }))
                .await,
                HostResult::Harness(HarnessReply::Finalized { .. })
            ));
            assert_eq!(call(HostOperation::CloseScope).await, HostResult::Ack);
        } else {
            owner.cancel();
        }
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(core, worker)
    })
    .await
    .expect("parked Core phase must settle");
    let expected = if worker_failed {
        Ok(())
    } else {
        Err(ProviderFault::Cancelled)
    };
    assert_eq!(result, expected);
    assert_eq!(tools.executed.load(std::sync::atomic::Ordering::SeqCst), 0);
    let records = session.get_events(&sid, None, None).await.unwrap();
    assert!(!records
        .iter()
        .any(|record| matches!(record.event, SessionEvent::ToolCallRequested { .. })));
    let settled: Vec<_> = records
        .iter()
        .filter_map(|record| match &record.event {
            SessionEvent::ToolError { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(settled, ["one", "two"]);
    let trace = trace.lock().unwrap();
    let outcomes: Vec<_> = trace
        .iter()
        .filter_map(|event| match event {
            LoopTraceEvent::SessionCompleted { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .collect();
    assert_eq!(outcomes.len(), 1);
    outcomes[0]
}

struct TruncatedRun {
    reason: crate::orchestrator::dispatch::TerminateReason,
    events: Vec<SessionEvent>,
    executed: usize,
    verifier_asked: usize,
    provider_calls: usize,
}

impl TruncatedRun {
    /// `(call_id, error)` of every `ToolError` in the log, in order.
    fn tool_errors(&self) -> Vec<(String, String)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::ToolError { call_id, error, .. } => {
                    Some((call_id.clone(), error.clone()))
                }
                _ => None,
            })
            .collect()
    }

    fn requested(&self) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event, SessionEvent::ToolCallRequested { .. }))
            .count()
    }
}

async fn truncated_run(
    tag: &str,
    responses: Vec<ProviderResponse>,
    consecutive_failure_cap: Option<usize>,
) -> TruncatedRun {
    let (session, sid) = fresh_session(tag).await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider: Arc<dyn AiProvider> = Arc::new(ScriptedSteeringProvider {
        session: session.clone(),
        sid: sid.clone(),
        responses,
        inject_on: None,
        calls: calls.clone(),
    });
    let tools = Arc::new(CountingTools::default());
    let verifier = Arc::new(CountingVerifier::default());
    let mut deps = minimal_deps(session.clone(), tools.clone(), provider);
    deps.consecutive_failure_cap = consecutive_failure_cap;
    // A loop that never ends must fail the test instead of hanging it.
    deps.max_iterations = Some(20);
    deps.verifier_chain = Some(Arc::new(
        crate::verification::VerifierChain::builder()
            .with(verifier.clone())
            .build(),
    ));
    let harness = AgentHarness::new(deps);
    harness
        .run(
            &sid,
            &mut NoopHarnessCallback,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("run should end without an error");
    let events = session
        .get_events(&sid, None, None)
        .await
        .expect("read the log")
        .into_iter()
        .map(|record| record.event)
        .collect();
    TruncatedRun {
        reason: harness.terminate_reason(),
        events,
        executed: tools.executed.load(std::sync::atomic::Ordering::SeqCst),
        verifier_asked: verifier.asked.load(std::sync::atomic::Ordering::SeqCst),
        provider_calls: calls.load(std::sync::atomic::Ordering::SeqCst),
    }
}

#[tokio::test]
async fn truncated_tool_calls_are_closed_not_executed() {
    let responses = vec![tool_response(&["a", "b"], StopReason::MaxTokens)];
    let run = truncated_run("truncated-closed", responses, None).await;

    assert_eq!(run.executed, 0);
    assert_eq!(
        run.requested(),
        0,
        "a call that never ran was not requested"
    );
    let errors = run.tool_errors();
    let ids: Vec<&str> = errors.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["a", "b"], "every call is closed exactly once");
    for (_, error) in &errors {
        assert!(error.contains("call not executed"), "{error}");
        // `MaxTokens` also covers a content filter, so length is not claimed.
        assert!(!error.contains("too long"), "{error}");
    }
    assert_eq!(run.provider_calls, 2, "no resume retry for a tool response");
    assert_eq!(
        run.reason,
        crate::orchestrator::dispatch::TerminateReason::Completed,
    );
}

#[tokio::test]
async fn truncated_text_promoted_calls_are_closed_not_executed() {
    let envelope = r#"<tool_call>{"name":"noop_tool","arguments":{}}</tool_call>"#;
    let run = truncated_run("truncated-promoted", vec![truncated_text(envelope)], None).await;

    assert_eq!(run.executed, 0);
    assert_eq!(run.requested(), 0);
    let errors = run.tool_errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].1.contains("call not executed"), "{}", errors[0].1);
    assert_eq!(run.provider_calls, 2);
}

/// Review focus: a model that is cut off every time must not loop for ever.
/// The failure watchdog has its own budget and must not answer for this one.
#[tokio::test]
async fn repeated_truncated_tool_turns_end_the_run() {
    let responses = (0..10)
        .map(|n| tool_response(&[&format!("call-{n}")], StopReason::MaxTokens))
        .collect();
    let run = truncated_run("truncated-repeated", responses, Some(3)).await;

    assert_eq!(run.executed, 0);
    assert_eq!(run.provider_calls, 4, "one turn plus three more chances");
    assert_eq!(run.tool_errors().len(), 4);
    assert_eq!(
        run.reason,
        crate::orchestrator::dispatch::TerminateReason::MaxOutputTokensExhausted,
    );
}

#[tokio::test]
async fn a_normal_turn_resets_the_truncated_count() {
    let mut responses: Vec<ProviderResponse> = Vec::new();
    for n in 0..7 {
        let stop_reason = if n == 3 {
            StopReason::ToolUse
        } else {
            StopReason::MaxTokens
        };
        responses.push(tool_response(&[&format!("call-{n}")], stop_reason));
    }
    let run = truncated_run("truncated-reset", responses, None).await;

    assert_eq!(run.executed, 1);
    assert_eq!(run.provider_calls, 8);
    assert_eq!(
        run.reason,
        crate::orchestrator::dispatch::TerminateReason::Completed,
    );
}

/// A final answer is a normal turn too, also when a late message continues the
/// run after it.
#[tokio::test]
async fn a_final_answer_resets_the_truncated_count() {
    let truncated = |id: &str| tool_response(&[id], StopReason::MaxTokens);
    let responses = vec![
        truncated("a"),
        truncated("b"),
        truncated("c"),
        ProviderResponse::text_only("done".into()),
        truncated("d"),
    ];
    let run = traced_run("truncated-followup", responses, Some(3), false).await;

    assert_eq!(run.calls, 6, "the run goes on after the late message");
    assert_eq!(
        run.harness.terminate_reason(),
        crate::orchestrator::dispatch::TerminateReason::Completed,
    );
}

#[tokio::test]
async fn truncated_turn_skips_the_verifier() {
    let responses = vec![tool_response(&["a"], StopReason::MaxTokens); 4];
    let run = truncated_run("truncated-verifier", responses, None).await;

    assert_eq!(run.verifier_asked, 0, "no truncated turn is verified");
}

// ---------------------------------------------------------------------------
// A backend withdrawn mid-run ends the call, not the loop
// ---------------------------------------------------------------------------

/// Lists `noop_tool` until it is first called, then reports it gone.
#[derive(Default)]
struct WithdrawnTools {
    gone: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl crate::tools::service::ToolService for WithdrawnTools {
    async fn execute(
        &self,
        name: &str,
        _input: serde_json::Value,
    ) -> Result<ToolOutput, crate::tools::service::ToolError> {
        self.gone.store(true, std::sync::atomic::Ordering::SeqCst);
        Err(crate::tools::service::ToolError::NotFound { name: name.into() })
    }
    async fn list(&self) -> Vec<crate::tools::service::ToolDefinition> {
        Vec::new()
    }
    async fn describe(&self, _name: &str) -> Option<crate::tools::service::ToolDefinition> {
        None
    }
    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        if self.gone.load(std::sync::atomic::Ordering::SeqCst) {
            return std::sync::Arc::from([]);
        }
        std::sync::Arc::from(vec![crate::tool_metadata::ToolDefinition::new(
            "noop_tool",
            "does nothing",
            serde_json::json!({ "type": "object" }),
            crate::ToolCategory::Builtin,
        )])
    }
}

/// Calls `noop_tool` once, then answers. Records the tool names each request
/// offered.
#[derive(Default)]
struct OfferedToolsProvider {
    offered: Mutex<Vec<Vec<String>>>,
}

impl AiProvider for OfferedToolsProvider {
    fn process<'a>(
        &'a self,
        payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        let names = payload
            .tools
            .unwrap_or_default()
            .iter()
            .map(|tool| tool.name.clone())
            .collect();
        let call = {
            let mut offered = self.offered.lock().unwrap_or_else(|e| e.into_inner());
            offered.push(names);
            offered.len()
        };
        Box::pin(async move {
            Ok(if call == 1 {
                tool_response(&["a"], StopReason::ToolUse)
            } else {
                ProviderResponse::text_only("answered".into())
            })
        })
    }
    fn name(&self) -> &str {
        "offered-tools"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

#[tokio::test]
async fn a_withdrawn_backend_ends_the_call_not_the_loop() {
    let (session, sid) = fresh_session("withdrawn-backend").await;
    let provider = Arc::new(OfferedToolsProvider::default());
    let deps = minimal_deps(
        session.clone(),
        Arc::new(WithdrawnTools::default()),
        provider.clone(),
    );
    AgentHarness::new(deps)
        .run(
            &sid,
            &mut NoopHarnessCallback,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("a withdrawn backend must not end the run");

    let answers = session
        .get_events(&sid, None, None)
        .await
        .expect("read the log")
        .into_iter()
        .filter(|record| {
            matches!(&record.event, SessionEvent::ToolError { call_id, .. } if call_id == "a")
        })
        .count();
    assert_eq!(answers, 1);
    let offered = provider.offered.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(*offered, [vec!["noop_tool".to_string()], vec![]]);
}
