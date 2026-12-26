use super::stability::{fresh_session, minimal_deps, HangingProvider};
use crate::context::fabric::ContextTransformResult;
use crate::harness::agent::act::control_groups;
use crate::harness::{AgentHarness, HarnessCallback};
use crate::providers::adapter::NativeToolCall;
use crate::session::events::{
    now_ms, MessageContent, SessionEvent, ToolOutput, ToolResultSource, ToolSourceGap,
};
use crate::session::tool_execution::ToolExecutionSettlement;
use crate::session::{SessionId, SessionService};
use crate::tools::result_store::ToolResultStore;
use crate::tools::runtime::{LoopTool, LoopToolRegistry, ToolResult};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

const COMPACT: &str = "session_compact";

async fn with_fold_progress<F: std::future::Future>(
    id: &SessionId,
    execution: F,
) -> (F::Output, Vec<aleph_protocol::events::ContextProgress>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let output = crate::context::compact::progress::scope(
        id.to_key_string(),
        "run".to_owned(),
        move |progress| tx.send(progress).unwrap(),
        execution,
    )
    .await;
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    (output, events)
}

#[test]
fn view_continue_same_run_control_groups() {
    assert!(control_groups(&[]).is_empty());
    assert_eq!(
        control_groups(&["first", COMPACT, "last"]),
        [0..1, 1..2, 2..3]
    );
    assert_eq!(
        control_groups(&[COMPACT, COMPACT, "a", "b", COMPACT]),
        [0..1, 1..2, 2..4, 4..5]
    );
}

struct ReceiptCallback(Option<CancellationToken>);
impl HarnessCallback for ReceiptCallback {
    fn on_tool_call_done(&mut self, id: &str, _: Option<&ToolOutput>, _: Option<&str>, _: u64) {
        if id == "1" {
            if let Some(cancel) = &self.0 {
                cancel.cancel();
            }
        }
    }
}

struct Effect {
    name: &'static str,
    executed: Arc<Mutex<Vec<&'static str>>>,
    steer: Option<(Arc<dyn SessionService>, SessionId)>,
}

#[async_trait::async_trait]
impl LoopTool for Effect {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        "Record execution"
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({"type":"object"})
    }
    fn is_concurrent_safe(&self, _: &serde_json::Value) -> bool {
        true
    }
    fn max_duration_ms(&self) -> Option<u64> {
        (self.name == "slow").then_some(50)
    }
    async fn execute(&self, _: serde_json::Value, _: CancellationToken) -> ToolResult {
        self.executed.lock().unwrap().push(self.name);
        if self.name == "slow" {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
        if let Some((session, id)) = &self.steer {
            session
                .emit_event(
                    id,
                    SessionEvent::UserMessage {
                        turn_id: uuid::Uuid::new_v4(),
                        content: MessageContent {
                            text: "correction".into(),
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
        }
        ToolResult::Success {
            output: serde_json::json!(self.name),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Normal,
    Cancel,
    Steer,
    ArchiveFailure,
}

async fn run_act(
    names: &[&'static str],
    parallel: Option<usize>,
    scenario: Scenario,
) -> (Vec<&'static str>, Vec<SessionEvent>) {
    let (session, id) = fresh_session("control").await;
    let executed = Arc::new(Mutex::new(Vec::new()));
    let mut registry = LoopToolRegistry::new();
    for name in names
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
    {
        registry.register(Box::new(Effect {
            name,
            executed: executed.clone(),
            steer: (scenario == Scenario::Steer && name == COMPACT)
                .then(|| (session.clone(), id.clone())),
        }));
    }
    let tools = Arc::new(crate::tools::ScopedToolService::new(
        Arc::new(registry),
        Default::default(),
    ));
    let mut deps = minimal_deps(session.clone(), tools, Arc::new(HangingProvider));
    deps.parallel_tool_concurrency = parallel;
    let tmp = tempfile::tempdir().unwrap();
    if scenario == Scenario::ArchiveFailure {
        let base = tmp.path().join("results");
        std::fs::create_dir(&base).unwrap();
        std::fs::write(base.with_extension("tool_sources"), "blocked").unwrap();
        deps.result_store = Some(ToolResultStore::for_session(
            &Arc::new(ToolResultStore::with_dir_for_tests(base)),
            id.to_key_string(),
        ));
    }
    let harness = AgentHarness::new(deps);
    harness
        .last_prompt_seq
        .store(2, std::sync::atomic::Ordering::Relaxed);
    let turn = uuid::Uuid::new_v4();
    let cancel = CancellationToken::new();
    let mut callback = ReceiptCallback((scenario == Scenario::Cancel).then(|| cancel.clone()));
    let calls: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| NativeToolCall {
            id: i.to_string(),
            name: (*name).into(),
            arguments: serde_json::json!({}),
            thought_signature: None,
        })
        .collect();
    let ids: Vec<_> = calls.iter().map(|call| call.id.clone()).collect();
    harness
        .act(&id, turn, calls, &mut callback, 0, &cancel)
        .await
        .unwrap();
    assert_eq!(session.repair_tool_calls(&id, turn, &ids).await.unwrap(), 0);
    let events = session
        .get_events(&id, None, None)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.event)
        .collect();
    let executed = executed.lock().unwrap().clone();
    (executed, events)
}

#[tokio::test]
async fn view_continue_same_run_orders_journal_and_receipts() {
    for parallel in [None, Some(4)] {
        let (executed, events) =
            run_act(&["first", COMPACT, "last"], parallel, Scenario::Normal).await;
        assert_eq!(executed, ["first", COMPACT, "last"]);
        let order: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::ToolCallRequested { call_id, .. } => {
                    Some(("request", call_id.as_str()))
                }
                SessionEvent::ToolExecutionSettled { key, .. } => {
                    Some(("settled", key.call_id.as_str()))
                }
                SessionEvent::ToolResult { call_id, .. } => Some(("receipt", call_id.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            order,
            ["0", "1", "2"]
                .map(|id| [("request", id), ("settled", id), ("receipt", id)])
                .concat()
        );
    }
}

#[tokio::test]
async fn view_continue_same_run_parallel_groups_finish_before_next_admission() {
    let (_, events) = run_act(
        &["first", "second", COMPACT, "third", "last"],
        Some(4),
        Scenario::Normal,
    )
    .await;
    // Parallel admission records both requests before either receipt. Completion
    // order within each pair is deliberately unconstrained.
    let order: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolCallRequested { call_id, .. } => Some(call_id.as_str()),
            SessionEvent::ToolResult { .. } => Some("done"),
            _ => None,
        })
        .collect();
    assert_eq!(
        order,
        ["0", "1", "done", "done", "2", "done", "3", "4", "done", "done"]
    );
}

#[tokio::test]
async fn view_continue_same_run_interrupts_after_control() {
    for scenario in [Scenario::Cancel, Scenario::Steer] {
        let (executed, events) = run_act(&["first", COMPACT, "last"], None, scenario).await;
        assert_eq!(executed, ["first", COMPACT]);
        assert!(events.iter().any(|event| match event {
            SessionEvent::ToolError { call_id, error, .. } =>
                scenario == Scenario::Cancel && call_id == "2" && error.contains("cancelled"),
            SessionEvent::ToolResult {
                call_id, output, ..
            } => scenario == Scenario::Steer && call_id == "2" && output.value["deferred"] == true,
            _ => false,
        }));
    }
}

#[tokio::test(start_paused = true)]
async fn view_continue_same_run_does_not_repeat_unknown_effect() {
    let (executed, events) = run_act(&["slow", COMPACT, "slow"], Some(4), Scenario::Normal).await;
    assert_eq!(executed, ["slow", COMPACT]);
    assert!(events.iter().any(|e| matches!(e, SessionEvent::ToolError { call_id, delivery_unavailable: true, .. } if call_id == "0")));
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::ToolError { call_id, .. } if call_id == "2")));
}

#[tokio::test]
async fn view_continue_same_run_archive_failure_preserves_receipt_and_dedup() {
    let (executed, events) = run_act(
        &["first", COMPACT, "first"],
        Some(4),
        Scenario::ArchiveFailure,
    )
    .await;
    assert_eq!(executed, ["first", COMPACT]);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, SessionEvent::ToolExecutionAdmitted { .. }))
            .count(),
        2
    );
    assert!(events.iter().any(|event| matches!(event,
        SessionEvent::ToolExecutionSettled { key, settlement: ToolExecutionSettlement::Succeeded, .. }
            if key.call_id == "0"
    )));
    for (id, gap) in [
        ("0", ToolSourceGap::Unavailable),
        ("2", ToolSourceGap::Duplicate),
    ] {
        let output = events
            .iter()
            .find_map(|event| match event {
                SessionEvent::ToolResult {
                    call_id, output, ..
                } if call_id == id => Some(output),
                _ => None,
            })
            .expect("missing durable receipt");
        if id == "0" {
            assert_eq!(output.value, "first");
        } else {
            assert_eq!(output.value, serde_json::json!({"duplicate_of": "0"}));
            assert!(output.metadata.presentation.is_none());
        }
        assert_eq!(output.metadata.source, Some(ToolResultSource::Gap(gap)));
    }
}

#[tokio::test]
async fn view_continue_same_run_request_window_preserves_tail_and_detects_new_input() {
    use crate::context::budget::{ContextBudget, ContextBudgetConfig};
    use crate::context::compact::request::RequestHistory;
    use crate::context::fabric::{AuthenticatedCaller, ContextFabric, ContextMode};
    use crate::extension::registry::PluginRegistry;
    use crate::providers::message::UnifiedMessage;
    use crate::session::{
        in_process::InProcessActorSessionService,
        store::{migrate_add_session_events, SessionEventStore, SqliteEventStore},
    };

    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    let store = Arc::new(SqliteEventStore::new(conn));
    let session = InProcessActorSessionService::new(store.clone());
    let fabric = ContextFabric::builder(Arc::new(tokio::sync::RwLock::new(PluginRegistry::new())))
        .policy_store(store.clone())
        .build();
    let id = SessionId::main(uuid::Uuid::new_v4().to_string());
    let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
    let user = |text: &str| SessionEvent::UserMessage {
        turn_id: uuid::Uuid::new_v4(),
        content: MessageContent {
            text: text.into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        },
        synthetic: false,
        author_user_id: None,
        at: now_ms(),
    };
    for text in [
        "original-goal",
        &"old detail ".repeat(800),
        "latest-correction",
    ] {
        session.emit_event(&id, user(text)).await.unwrap();
    }
    session
        .emit_event(
            &id,
            SessionEvent::RunFinished {
                run_id: "cancelled".into(),
                outcome: crate::session::events::RunOutcome::Cancelled,
                at: now_ms(),
            },
        )
        .await
        .unwrap();
    let budget = ContextBudget::new(&ContextBudgetConfig {
        token_budget: 400,
        warning_threshold: 0.7,
        critical_threshold: 0.85,
        token_estimate_ratio: 3.5,
        fresh_tail_count: 1,
        summarizer_input_budget: 48000,
        circuit_breaker_max: 2,
        max_splits: 3,
        fold_nudge_growth_tokens: 50000,
    });
    for mode in [ContextMode::Off, ContextMode::PluginOnly] {
        store.set_context_mode(&caller, mode).await.unwrap();
        let history = RequestHistory::load(&session, Some(&fabric), &id)
            .await
            .unwrap();
        assert!(!history.can_fold());
        let (mut messages, tail) = history.render();
        messages.push(UnifiedMessage::user("recall-marker"));
        let tail = &messages[messages.len() - tail - 1..];
        let fitted = history.window(&budget, "system", 40, tail, 400).unwrap();
        assert!(!fitted.omitted.is_empty());
        let fitted = fitted.messages;
        let payload = fitted
            .iter()
            .map(|m| m.transcript_text())
            .collect::<Vec<_>>()
            .join("\n");
        for marker in [
            "original-goal",
            "latest-correction",
            "recall-marker",
            crate::thinker::nudges::INTERRUPTION_NOTE,
            "session_decompress",
        ] {
            assert_eq!(payload.matches(marker).count(), 1, "{payload}");
        }
        assert!(!payload.contains("old detail"));
        assert!(budget.peek_pressure(&fitted, "system", 40).used_tokens <= 400);
        assert!(history.window(&budget, "system", 40, tail, 40).is_err());
        assert!(history.current(&session, &id).await.unwrap());
        session.emit_event(&id, user("new-input")).await.unwrap();
        assert!(!history.current(&session, &id).await.unwrap());
    }
}

#[tokio::test]
async fn view_continue_same_run_ephemeral_uses_own_store_without_fabric() {
    use crate::context::compact::request::RequestHistory;
    use crate::context::fabric::ContextFabric;
    use crate::extension::registry::PluginRegistry;
    let (session, id) = fresh_session("projection").await;
    let history = RequestHistory::load(session.as_ref(), None, &id)
        .await
        .unwrap();
    assert!(!history.can_fold());
    assert_eq!(history.render().0[0].transcript_text(), "go");
    let other =
        ContextFabric::builder(Arc::new(tokio::sync::RwLock::new(PluginRegistry::new()))).build();
    assert!(RequestHistory::load(session.as_ref(), Some(&other), &id)
        .await
        .is_err());
}

#[derive(Clone, Copy, PartialEq)]
enum RetryProbe {
    First,
    OrderedTools,
    Delivery,
    CorrectDuringSummary,
    Empty,
    Resume,
    Overflow,
    EmptyAfterOverflow,
    EmptyAfterFailure,
}

struct RetryRedaction;

#[async_trait::async_trait]
impl crate::guardrails::traits::InputGuardrail for RetryRedaction {
    fn name(&self) -> &str {
        "retry-redaction"
    }
    async fn evaluate_input(&self, text: &str) -> crate::guardrails::GuardrailDecision {
        use crate::guardrails::decision::{GuardrailDecision, Replacement};
        if text.contains("late-secret") {
            GuardrailDecision::Sanitize(Replacement {
                text: text.replace("late-secret", "late-correction"),
                source: "test".into(),
            })
        } else {
            GuardrailDecision::Allow
        }
    }
}

struct RequestProbe {
    retry: RetryProbe,
    append: (Arc<dyn SessionService>, SessionId),
    reply: &'static str,
    payloads: Mutex<Vec<String>>,
}

impl crate::providers::AiProvider for RequestProbe {
    fn process<'a>(
        &'a self,
        payload: crate::providers::adapter::RequestPayload<'a>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = crate::error::Result<crate::providers::adapter::ProviderResponse>,
                > + Send
                + 'a,
        >,
    > {
        let mut payloads = self.payloads.lock().unwrap();
        let attempt = payloads.len();
        if self.retry == RetryProbe::OrderedTools && attempt == 1 {
            use crate::providers::message::{ContentBlock, UnifiedMessage};
            let requested = payload
                .messages
                .iter()
                .flat_map(|msg| msg.content_blocks())
                .filter_map(|block| match block {
                    ContentBlock::ToolCall { id, .. } => Some(id.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let answered = payload
                .messages
                .iter()
                .filter_map(|msg| match msg {
                    UnifiedMessage::ToolResult { tool_call_id, .. } => Some(tool_call_id.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                requested,
                ["call-first", "call-session_compact", "call-last"]
            );
            assert_eq!(answered, requested);
        }
        payloads.push(
            payload
                .messages
                .iter()
                .map(|msg| msg.transcript_text())
                .collect::<Vec<_>>()
                .join("\n"),
        );
        drop(payloads);
        Box::pin(async move {
            use crate::providers::adapter::{ProviderResponse, StopReason};
            if attempt == 0 && self.retry == RetryProbe::Delivery {
                return Ok(ProviderResponse {
                    stop_reason: StopReason::ToolUse,
                    tool_calls: vec![NativeToolCall {
                        id: "call-delivery".into(),
                        name: "delivery_probe".into(),
                        arguments: serde_json::json!({}),
                        thought_signature: None,
                    }],
                    ..Default::default()
                });
            }
            if attempt == 0 && self.retry == RetryProbe::OrderedTools {
                return Ok(ProviderResponse {
                    stop_reason: StopReason::ToolUse,
                    tool_calls: ["first", COMPACT, "last"]
                        .into_iter()
                        .map(|name| NativeToolCall {
                            id: format!("call-{name}"),
                            name: name.into(),
                            arguments: serde_json::json!({}),
                            thought_signature: None,
                        })
                        .collect(),
                    ..Default::default()
                });
            }
            if attempt == 0 && self.retry == RetryProbe::EmptyAfterFailure {
                return Ok(ProviderResponse::default());
            }
            if attempt == 0 && self.retry != RetryProbe::First {
                let (session, id) = &self.append;
                session
                    .emit_event(
                        id,
                        SessionEvent::UserMessage {
                            turn_id: uuid::Uuid::new_v4(),
                            content: MessageContent {
                                text: if self.retry == RetryProbe::Empty {
                                    "late-secret"
                                } else {
                                    "late-correction"
                                }
                                .into(),
                                blocks: vec![],
                                thinking: None,
                                thinking_signature: None,
                            },
                            synthetic: false,
                            author_user_id: None,
                            at: now_ms(),
                        },
                    )
                    .await
                    .unwrap();
                match self.retry {
                    RetryProbe::Empty => return Ok(ProviderResponse::default()),
                    RetryProbe::Resume => {
                        return Ok(ProviderResponse {
                            stop_reason: StopReason::MaxTokens,
                            ..ProviderResponse::text_only("partial-marker".to_owned())
                        })
                    }
                    _ => (),
                }
            }
            if self.retry == RetryProbe::EmptyAfterOverflow && attempt == 1 {
                return Ok(ProviderResponse::default());
            }
            if matches!(
                (self.retry, attempt),
                (RetryProbe::Overflow | RetryProbe::EmptyAfterOverflow, 0)
                    | (RetryProbe::Resume, 1)
                    | (RetryProbe::Empty, 1)
            ) {
                return Err(crate::error::AlephError::provider(
                    "prompt is too long: 20001 tokens > 20000 maximum",
                ));
            }
            let mut response = ProviderResponse::text_only(self.reply.to_string());
            if self.retry == RetryProbe::Overflow {
                response.usage = Some(Default::default());
            }
            Ok(response)
        })
    }
    fn name(&self) -> &str {
        "request-probe"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

#[tokio::test]
async fn view_continue_same_run_pressure_commits_and_rebuilds_the_first_payload() {
    check_projection(RetryProbe::First).await;
}

#[tokio::test]
async fn view_continue_same_run_reprojects_overflow_after_empty_and_resume() {
    for retry in [
        RetryProbe::Overflow,
        RetryProbe::Empty,
        RetryProbe::Resume,
        RetryProbe::EmptyAfterOverflow,
    ] {
        check_projection(retry).await;
    }
}

fn plugin_result(output: serde_json::Value) -> ContextTransformResult {
    use crate::context::fabric::ContextQuality;
    let encoded = output.to_string();
    ContextTransformResult {
        input_fingerprint: String::new(),
        output,
        output_bytes: encoded.len() as u64,
        output_tokens: crate::context::budget::pressure::estimate_tokens_smart(&encoded) as u64,
        strategy: "test".into(),
        continuation: None,
        quality: ContextQuality::Exact,
        degraded: None,
    }
}

fn assert_window_matches(progress: &[aleph_protocol::events::ContextProgress], payload: &str) {
    use aleph_protocol::events::ContextProgressPhase::Window;
    let windows = progress
        .iter()
        .filter(|p| p.phase == Window)
        .collect::<Vec<_>>();
    let markers = payload.matches("History omitted: original rows ").count();
    assert_eq!(windows.len(), usize::from(markers > 0));
    if let Some(window) = windows.first() {
        assert_eq!(window.omitted.len(), markers);
        for (start, end) in &window.omitted {
            assert_eq!(
                payload
                    .matches(&format!("History omitted: original rows {start}–{end}."))
                    .count(),
                1
            );
        }
        assert!(!window.continued && window.version.is_none() && window.saved_tokens.is_none());
    }
}

async fn check_projection(retry: RetryProbe) {
    use crate::context::budget::{ContextBudget, ContextBudgetConfig};
    use crate::context::compact::compactor::ContextCompactor;
    use crate::context::fabric::{
        runtime_task3_tests::{descriptor, handler, registry_for},
        AuthenticatedCaller, ContextCapabilityMode, ContextFabric, ContextMode, ContextPhase,
    };
    use crate::providers::message::UnifiedMessage;
    const PLUGIN_SUMMARY: &str = "plugin-work-marker";
    for (mode, replace) in [
        (ContextMode::BuiltinAllowed, false),
        (ContextMode::Off, false),
        (ContextMode::PluginOnly, false),
        (ContextMode::PluginOnly, true),
    ] {
        if replace && !matches!(retry, RetryProbe::First | RetryProbe::Overflow) {
            continue;
        }
        let (session, id) = fresh_session("pressure").await;
        let store = session
            .raw_store(crate::session::service::RawStoreAccess(()))
            .unwrap();
        let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
        store.set_context_mode(&caller, mode).await.unwrap();
        let old = "old-only-detail ".repeat(2000);
        for text in [old.clone(), "corrected-target".to_string()] {
            session
                .emit_event(
                    &id,
                    SessionEvent::UserMessage {
                        turn_id: uuid::Uuid::new_v4(),
                        content: MessageContent {
                            text,
                            blocks: vec![],
                            thinking: None,
                            thinking_signature: None,
                        },
                        synthetic: false,
                        author_user_id: None,
                        at: now_ms(),
                    },
                )
                .await
                .unwrap();
        }
        let probe = |reply: &'static str, retry| {
            Arc::new(RequestProbe {
                reply,
                retry,
                append: (session.clone(), id.clone()),
                payloads: Mutex::new(vec![]),
            })
        };
        let llm = probe("done", retry);
        let plugin_calls = Arc::new(Mutex::new(Vec::new()));
        let fabric = if replace {
            let mut compaction = descriptor(
                "summary",
                ContextPhase::Compaction,
                ContextCapabilityMode::Replace,
            );
            compaction.input_budget = crate::context::fabric::ContextBudget::new(48_000, 100_000);
            let registry = registry_for(&caller, vec![("fold", compaction)]);
            let calls = plugin_calls.clone();
            let provider = llm.clone();
            ContextFabric::builder(registry).handler(
                "fold:summary",
                handler(move |request| {
                    let prior_requests = provider.payloads.lock().unwrap().len();
                    let response = plugin_result(serde_json::json!(PLUGIN_SUMMARY));
                    calls.lock().unwrap().push((
                        prior_requests,
                        request.phase,
                        request.snapshot.unwrap().payload,
                        response.output.clone(),
                    ));
                    Ok(response)
                }),
            )
        } else {
            ContextFabric::builder(registry_for(&caller, vec![]))
        }
        .policy_store(store)
        .build();
        let summary = probe(
            "<summary>completed-work-marker</summary>",
            RetryProbe::First,
        );
        let mut deps = minimal_deps(
            session.clone(),
            super::stability::hanging_tool_service(),
            llm.clone(),
        );
        deps.context_budget = Some(Arc::new(tokio::sync::Mutex::new(ContextBudget::new(
            &ContextBudgetConfig {
                token_budget: if retry == RetryProbe::First {
                    2000
                } else {
                    20000
                },
                warning_threshold: 0.7,
                critical_threshold: 0.85,
                token_estimate_ratio: 3.5,
                fresh_tail_count: 1,
                summarizer_input_budget: 48000,
                circuit_breaker_max: 2,
                max_splits: 3,
                fold_nudge_growth_tokens: 50000,
            },
        ))));
        if retry == RetryProbe::Empty {
            deps.guardrails = Some(Arc::new(
                crate::guardrails::GuardrailRegistry::builder()
                    .with_input(Arc::new(RetryRedaction))
                    .build(),
            ));
        }
        deps.recall_context = Some("run-recall-marker".into());
        deps.context_fabric = Some(Arc::new(fabric));
        deps.context_compactor = Some(Arc::new(ContextCompactor::new(
            summary.clone(),
            Default::default(),
        )));
        let harness = AgentHarness::new(deps);
        let (result, progress) = with_fold_progress(
            &id,
            harness.run_turn_internal(
                &id,
                &mut ReceiptCallback(None),
                0,
                0,
                &mut Default::default(),
                &CancellationToken::new(),
            ),
        )
        .await;
        assert_eq!(result.unwrap().executed, 0);
        assert!(!harness.has_unanswered_user_message(&id).await);
        let builtin = mode == ContextMode::BuiltinAllowed && retry != RetryProbe::Empty;
        let automatic = builtin || replace;
        assert_eq!(
            progress
                .iter()
                .filter(|p| !p.continued
                    && p.phase == aleph_protocol::events::ContextProgressPhase::Committed)
                .count(),
            usize::from(automatic)
        );
        assert_eq!(
            progress.iter().filter(|p| p.continued).count(),
            usize::from(automatic)
        );
        let live = session.get_events(&id, None, None).await.unwrap();
        assert_eq!(
            live.iter()
                .filter(|r| matches!(r.event, SessionEvent::ViewFoldsCommitted { .. }))
                .count(),
            usize::from(automatic)
        );
        assert_eq!(summary.payloads.lock().unwrap().len(), usize::from(builtin));
        if replace {
            let plugin_calls = plugin_calls.lock().unwrap();
            assert_eq!(plugin_calls.len(), 1);
            let (prior_requests, phase, payload, output) = &plugin_calls[0];
            let overflow = retry == RetryProbe::Overflow;
            assert_eq!(*prior_requests, usize::from(overflow));
            assert_eq!(*phase, ContextPhase::Compaction);
            let mut messages = vec![UnifiedMessage::user(old)];
            if overflow {
                messages.push(UnifiedMessage::user("corrected-target"));
            }
            assert_eq!(
                payload,
                &serde_json::json!({
                    "messages": messages,
                    "focus": if overflow { "late-correction" } else { "corrected-target" },
                    "instructions": null,
                    "summary": null,
                })
            );
            assert_eq!(output.as_str(), Some(PLUGIN_SUMMARY));
        }
        let calls = llm.payloads.lock().unwrap();
        assert_eq!(
            calls.len(),
            match retry {
                RetryProbe::First => 1,
                RetryProbe::Overflow => 2,
                _ => 3,
            }
        );
        let sent = calls.last().unwrap();
        assert_window_matches(&progress, sent);
        assert_eq!(sent.matches(PLUGIN_SUMMARY).count(), usize::from(replace));
        if replace && retry == RetryProbe::Overflow {
            assert!(!calls[0].contains(PLUGIN_SUMMARY));
            assert!(calls[0].contains("corrected-target"));
            assert!(!sent.contains("corrected-target"));
        }
        if retry != RetryProbe::First {
            assert!(calls[0].contains("old-only-detail"));
            if retry == RetryProbe::EmptyAfterOverflow {
                assert!(calls[1].len() < calls[0].len());
                assert_eq!(calls[1], calls[2]);
            } else {
                assert!(sent.len() < calls[calls.len() - 2].len());
            }
            for payload in &calls[1..] {
                assert!(!payload.contains("late-secret"));
                assert_eq!(payload.matches("late-correction").count(), 1);
                assert_eq!(
                    payload.matches("partial-marker").count(),
                    usize::from(retry == RetryProbe::Resume)
                );
                assert_eq!(
                    payload
                        .matches(crate::thinker::nudges::MAX_OUTPUT_TOKENS_RESUME_NUDGE)
                        .count(),
                    usize::from(retry == RetryProbe::Resume)
                );
                assert_eq!(payload.matches("run-recall-marker").count(), 1);
            }
        }
        assert_eq!(
            sent.matches("completed-work-marker").count(),
            usize::from(builtin)
        );
        assert_eq!(
            sent.matches("session_decompress").count(),
            usize::from(!automatic)
        );
        assert!(!sent.contains("old-only-detail"));
        assert!(!sent.contains("at the user's request"));
        if retry == RetryProbe::First {
            assert_eq!(sent.matches("corrected-target").count(), 1);
        }
        assert_eq!(sent.matches("run-recall-marker").count(), 1);
    }
}

#[tokio::test]
async fn view_preflight_transforms_provider_payloads_without_compaction_grants() {
    use crate::context::budget::{preflight::default_pipeline, ContextBudget, ContextBudgetConfig};
    use crate::context::fabric::{
        runtime_task3_tests::{descriptor, handler, registry_for},
        AuthenticatedCaller,
        ContextCapabilityMode::{Compose, Interceptor, Observer, Replace},
        ContextFabric, ContextLifecycleEvent,
        ContextMode::{BuiltinAllowed, Off, PluginOnly},
        ContextPhase,
    };
    use crate::providers::message::UnifiedMessage;
    use crate::thinker::nudges::GRACE_NUDGE_MAX_ITERATIONS;

    for (mode, owner, retry, grace, fail) in [
        (PluginOnly, Replace, RetryProbe::Overflow, false, false),
        (PluginOnly, Compose, RetryProbe::First, true, false),
        (BuiltinAllowed, Interceptor, RetryProbe::First, false, false),
        (PluginOnly, Replace, RetryProbe::First, false, true),
        (Off, Replace, RetryProbe::First, false, false),
    ] {
        let (session, id) = fresh_session("preflight-only").await;
        let store = session
            .raw_store(crate::session::service::RawStoreAccess(()))
            .unwrap();
        let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
        store.set_context_mode(&caller, mode).await.unwrap();
        let mut observer = descriptor("events", ContextPhase::Lifecycle, Observer);
        observer.lifecycle = vec![
            ContextLifecycleEvent::BeforePreflight,
            ContextLifecycleEvent::AfterPreflight,
        ];
        let lifecycle = Arc::new(Mutex::new(Vec::new()));
        let notifications = lifecycle.clone();
        let registry = registry_for(
            &caller,
            vec![
                ("view", descriptor("edit", ContextPhase::Preflight, owner)),
                ("observer", observer),
            ],
        );
        let llm = Arc::new(RequestProbe {
            retry,
            append: (session.clone(), id.clone()),
            reply: "finished",
            payloads: Mutex::new(vec![]),
        });
        let config = ContextBudgetConfig {
            token_budget: 4300,
            warning_threshold: 0.7,
            critical_threshold: 0.85,
            token_estimate_ratio: 3.5,
            fresh_tail_count: 1,
            summarizer_input_budget: 48000,
            circuit_breaker_max: 3,
            max_splits: 3,
            fold_nudge_growth_tokens: 50000,
        };
        let inputs = Arc::new(Mutex::new(Vec::new()));
        let seen = inputs.clone();
        let fabric = ContextFabric::builder(registry)
            .policy_store(store)
            .native_pipeline(default_pipeline(&config, llm.as_ref()))
            .handler(
                "observer:events",
                handler(move |request| {
                    notifications
                        .lock()
                        .unwrap()
                        .push(request.snapshot.unwrap().payload);
                    Ok(plugin_result(serde_json::Value::Null))
                }),
            )
            .handler(
                "view:edit",
                handler(move |request| {
                    let mut calls = seen.lock().unwrap();
                    calls.push(request.snapshot.unwrap().payload.to_string());
                    if fail {
                        return Err("preflight unavailable".into());
                    }
                    // The overflow retry must shrink even after the new steering input.
                    let text = if calls.len() == 1 {
                        format!("edited-first {}", "short ".repeat(120))
                    } else {
                        "edited-retry".into()
                    };
                    let output = serde_json::json!([UnifiedMessage::user(text)]);
                    Ok(plugin_result(output))
                }),
            )
            .build();
        session
            .emit_event(
                &id,
                user_event(format!("old-marker late-secret {}", "detail ".repeat(1750))),
            )
            .await
            .unwrap();
        session
            .emit_event(&id, user_event("current-target"))
            .await
            .unwrap();
        let mut synthetic = user_event("current-followup");
        if let SessionEvent::UserMessage { synthetic, .. } = &mut synthetic {
            *synthetic = true;
        }
        session.emit_event(&id, synthetic).await.unwrap();
        let mut deps = minimal_deps(
            session.clone(),
            super::stability::hanging_tool_service(),
            llm.clone(),
        );
        deps.recall_context = Some("transient-recall".into());
        deps.guardrails = Some(Arc::new(
            crate::guardrails::GuardrailRegistry::builder()
                .with_input(Arc::new(RetryRedaction))
                .build(),
        ));
        let budget = Arc::new(tokio::sync::Mutex::new(ContextBudget::new(&config)));
        deps.context_budget = Some(budget.clone());
        deps.context_fabric = Some(Arc::new(fabric));
        let harness = AgentHarness::new(deps);
        let cancel = CancellationToken::new();
        if grace {
            harness
                .fire_boundary_grace_turn(
                    &id,
                    &mut ReceiptCallback(None),
                    2,
                    crate::harness::agent::think::GraceReason::MaxIterations,
                    &cancel,
                )
                .await;
        } else {
            harness
                .run(&id, &mut ReceiptCallback(None), &cancel)
                .await
                .unwrap();
        }
        if owner == Interceptor {
            assert!(budget.lock().await.last_pressure().unwrap().ratio < config.preventive_floor());
        }
        let payloads = llm.payloads.lock().unwrap();
        let inputs = inputs.lock().unwrap();
        assert_eq!(
            payloads.len(),
            1 + usize::from(retry == RetryProbe::Overflow)
        );
        assert_eq!(inputs.len(), if mode == Off { 0 } else { payloads.len() });
        let events = lifecycle.lock().unwrap();
        assert_eq!(events.len(), 2 * inputs.len());
        for pair in events.chunks_exact(2) {
            assert_eq!(pair[0], serde_json::json!({"event": "before_preflight"}));
            assert_eq!(pair[1], serde_json::json!({"event": "after_preflight"}));
        }
        for input in inputs.iter() {
            assert!(input.contains("old-marker late-correction"));
            assert!(!input.contains("late-secret"));
            assert!(!input.contains("transient-recall"));
            assert!(!input.contains(GRACE_NUDGE_MAX_ITERATIONS));
        }
        if let Some(first) = inputs.first() {
            assert!(!first.contains("current-target"));
            assert!(!first.contains("current-followup"));
        }
        let first = &payloads[0];
        assert!(first.contains("current-target") && first.contains("current-followup"));
        assert!(first.contains(if grace {
            GRACE_NUDGE_MAX_ITERATIONS
        } else {
            "transient-recall"
        }));
        assert!(!first.contains("late-secret"));
        assert_eq!(first.contains("edited-first"), mode != Off && !fail);
        assert_eq!(
            first.contains("old-marker late-correction"),
            mode == Off || fail
        );
        if retry == RetryProbe::Overflow {
            let second = &payloads[1];
            assert!(second.contains("edited-retry") && second.contains("late-correction"));
            assert!(second.contains("transient-recall"));
            assert!(!second.contains("edited-first") && !second.contains("old-marker"));
        }
    }
}

struct AppendAfterPreflight {
    session: Arc<dyn SessionService>,
    id: SessionId,
    append_on: usize,
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl crate::context::fabric::ContextHandler for AppendAfterPreflight {
    async fn invoke(
        &self,
        request: crate::context::fabric::ContextCapabilityRequest,
    ) -> Result<crate::context::fabric::ContextTransformResult, String> {
        use crate::context::fabric::{ContextPhase, ContextQuality, ContextTransformResult};
        assert_eq!(request.phase, ContextPhase::Lifecycle);
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        assert!(call <= self.append_on + 2, "unbounded snapshot reload");
        if call == self.append_on {
            self.session
                .emit_event(&self.id, user_event("latest-after-preflight"))
                .await
                .unwrap();
        }
        Ok(ContextTransformResult {
            input_fingerprint: request.input_fingerprint.unwrap(),
            output: serde_json::json!(null),
            output_bytes: 4,
            output_tokens: 4,
            strategy: "observe".into(),
            continuation: None,
            quality: ContextQuality::Exact,
            degraded: None,
        })
    }
}

#[tokio::test]
async fn view_continue_same_run_stale_fold_after_preflight_recomputes_first_and_overflow() {
    use crate::context::budget::{ContextBudget, ContextBudgetConfig};
    use crate::context::compact::{compactor::ContextCompactor, request::RequestHistory};
    use crate::context::fabric::{
        runtime_task3_tests::{descriptor, registry_for},
        AuthenticatedCaller, ContextCapabilityMode, ContextFabric, ContextLifecycleEvent,
        ContextPhase,
    };
    for overflow in [false, true] {
        let (session, id) = fresh_session("stale-fold").await;
        let store = session
            .raw_store(crate::session::service::RawStoreAccess(()))
            .unwrap();
        let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
        let mut observer = descriptor(
            "append",
            ContextPhase::Lifecycle,
            ContextCapabilityMode::Observer,
        );
        observer.lifecycle = vec![ContextLifecycleEvent::AfterPreflight];
        let hook = Arc::new(AppendAfterPreflight {
            session: session.clone(),
            id: id.clone(),
            append_on: if overflow { 2 } else { 1 },
            calls: Default::default(),
        });
        let fabric = Arc::new(
            ContextFabric::builder(registry_for(&caller, vec![("race", observer)]))
                .policy_store(store)
                .handler("race:append", hook.clone())
                .build(),
        );
        let probe = |reply, retry| {
            Arc::new(RequestProbe {
                reply,
                retry,
                append: (session.clone(), id.clone()),
                payloads: Mutex::new(vec![]),
            })
        };
        let cancel = CancellationToken::new();
        session
            .emit_event(&id, user_event("earlier-original ".repeat(350)))
            .await
            .unwrap();
        session
            .emit_event(&id, user_event("prior-target"))
            .await
            .unwrap();
        let seed = ContextCompactor::new(
            probe("<summary>earlier-fold</summary>", RetryProbe::First),
            Default::default(),
        );
        let history = RequestHistory::load(session.as_ref(), Some(&fabric), &id)
            .await
            .unwrap();
        assert!(history
            .compact(session.as_ref(), &id, Some(&seed), &cancel)
            .await
            .unwrap());
        session
            .emit_event(&id, user_event("recent-original ".repeat(850)))
            .await
            .unwrap();
        session
            .emit_event(&id, user_event("current-target"))
            .await
            .unwrap();
        let llm = probe(
            "finished",
            if overflow {
                RetryProbe::Overflow
            } else {
                RetryProbe::First
            },
        );
        let summary = probe("<summary>recomputed-fold</summary>", RetryProbe::First);
        let mut deps = minimal_deps(
            session.clone(),
            super::stability::hanging_tool_service(),
            llm.clone(),
        );
        deps.context_budget = Some(Arc::new(tokio::sync::Mutex::new(ContextBudget::new(
            &ContextBudgetConfig {
                token_budget: if overflow { 20000 } else { 1200 },
                warning_threshold: 0.7,
                critical_threshold: 0.85,
                token_estimate_ratio: 3.5,
                fresh_tail_count: 1,
                summarizer_input_budget: 48000,
                circuit_breaker_max: 3,
                max_splits: 3,
                fold_nudge_growth_tokens: 50000,
            },
        ))));
        deps.context_compactor = Some(Arc::new(ContextCompactor::new(
            summary.clone(),
            Default::default(),
        )));
        deps.context_fabric = Some(fabric);
        let harness = AgentHarness::new(deps);
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            harness.run(&id, &mut ReceiptCallback(None), &cancel),
        )
        .await
        .expect("bounded snapshot reload")
        .unwrap();
        assert_eq!(harness.final_session_id(), Some(id.clone()));
        assert!(!harness.has_unanswered_user_message(&id).await);
        let events = session.get_events(&id, None, None).await.unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|r| matches!(r.event, SessionEvent::ViewFoldsCommitted { .. }))
                .count(),
            2
        );
        assert_eq!(
            hook.calls.load(std::sync::atomic::Ordering::SeqCst),
            hook.append_on + 2
        );
        let summaries = summary.payloads.lock().unwrap();
        assert_eq!(summaries.len(), 1);
        assert!(summaries[0].contains("recent-original"));
        assert!(summaries[0].contains("current-target"));
        let calls = llm.payloads.lock().unwrap();
        assert_eq!(calls.len(), 1 + usize::from(overflow));
        if overflow {
            assert!(calls[0].contains("earlier-fold"));
            assert!(calls[0].contains("recent-original"));
            assert!(!calls[0].contains("latest-after-preflight"));
        }
        let sent = calls.last().unwrap();
        for marker in ["earlier-fold", "recomputed-fold", "latest-after-preflight"] {
            assert_eq!(sent.matches(marker).count(), 1, "{marker}");
        }
        assert!(!sent.contains("earlier-original"));
        assert!(!sent.contains("recent-original"));
    }
}

#[tokio::test]
async fn view_continue_same_run_failed_plugin_uses_authorized_fallback() {
    use crate::context::fabric::ContextMode;
    check_failed_plugin(ContextMode::BuiltinAllowed, false).await;
    check_failed_plugin(ContextMode::PluginOnly, false).await;
    check_failed_plugin(ContextMode::PluginOnly, true).await;
}

async fn check_failed_plugin(mode: crate::context::fabric::ContextMode, prior: bool) {
    use crate::context::budget::{ContextBudget, ContextBudgetConfig};
    use crate::context::compact::{compactor::ContextCompactor, request::RequestHistory};
    use crate::context::fabric::{
        runtime_task3_tests::{descriptor, handler, registry_for},
        AuthenticatedCaller, ContextCapabilityMode, ContextFabric, ContextMode, ContextPhase,
        ContextQuality, ContextTransformResult,
    };
    let (session, id) = fresh_session("failed-plugin").await;
    let other = SessionId::main("other-session");
    session
        .emit_event(&other, user_event("other-private"))
        .await
        .unwrap();
    let store = session
        .raw_store(crate::session::service::RawStoreAccess(()))
        .unwrap();
    let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
    store.set_context_mode(&caller, mode).await.unwrap();
    let registration = descriptor(
        "replace",
        ContextPhase::Compaction,
        ContextCapabilityMode::Replace,
    );
    let registry = registry_for(&caller, vec![("fault", registration)]);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let fabric = Arc::new(
        ContextFabric::builder(registry)
            .policy_store(store)
            .handler(
                "fault:replace",
                handler(move |request| {
                    let snapshot = request.snapshot.unwrap();
                    let mut log = seen.lock().unwrap();
                    log.push((
                        request.phase,
                        snapshot.session_id,
                        snapshot.payload.to_string(),
                    ));
                    if prior && log.len() == 1 {
                        let output = serde_json::json!("prior-plugin-summary");
                        let encoded = output.to_string();
                        return Ok(ContextTransformResult {
                            input_fingerprint: String::new(),
                            output,
                            output_bytes: encoded.len() as u64,
                            output_tokens: crate::context::budget::pressure::estimate_tokens_smart(
                                &encoded,
                            ) as u64,
                            strategy: "test".into(),
                            continuation: None,
                            quality: ContextQuality::Exact,
                            degraded: None,
                        });
                    }
                    Err("registered plugin failed".into())
                }),
            )
            .build(),
    );
    let probe = |reply, retry| {
        Arc::new(RequestProbe {
            reply,
            retry,
            append: (session.clone(), id.clone()),
            payloads: Mutex::new(vec![]),
        })
    };
    let native = probe("<summary>native-fallback</summary>", RetryProbe::First);
    let compactor = Arc::new(ContextCompactor::new(native.clone(), Default::default()));
    let cancel = CancellationToken::new();
    if prior {
        session
            .emit_event(
                &id,
                user_event(format!(
                    "prior-original late-secret {}",
                    "before ".repeat(350)
                )),
            )
            .await
            .unwrap();
        session
            .emit_event(&id, user_event("old-target"))
            .await
            .unwrap();
        let history = RequestHistory::load(session.as_ref(), Some(&fabric), &id)
            .await
            .unwrap();
        assert!(history
            .compact(session.as_ref(), &id, Some(&compactor), &cancel)
            .await
            .unwrap());
    }
    let run_id = uuid::Uuid::new_v4().to_string();
    session
        .emit_event(
            &id,
            SessionEvent::RunStarted {
                run_id: run_id.clone(),
                at: now_ms(),
                workspace_evidence: None,
                project_root: None,
                envelope: None,
                telecom_provenance:
                    crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
            },
        )
        .await
        .unwrap();
    session
        .emit_event(
            &id,
            user_event(format!("fresh-original {}", "detail ".repeat(850))),
        )
        .await
        .unwrap();
    session
        .emit_event(&id, user_event("active-target"))
        .await
        .unwrap();
    let llm = probe(
        "finished",
        if prior {
            RetryProbe::EmptyAfterFailure
        } else {
            RetryProbe::First
        },
    );
    let mut deps = minimal_deps(
        session.clone(),
        super::stability::hanging_tool_service(),
        llm.clone(),
    );
    deps.context_budget = Some(Arc::new(tokio::sync::Mutex::new(ContextBudget::new(
        &ContextBudgetConfig {
            token_budget: if prior { 10000 } else { 750 },
            warning_threshold: if prior { 0.05 } else { 0.7 },
            critical_threshold: 0.85,
            token_estimate_ratio: 3.5,
            fresh_tail_count: 1,
            summarizer_input_budget: 48000,
            circuit_breaker_max: 2,
            max_splits: 3,
            fold_nudge_growth_tokens: 50000,
        },
    ))));
    // The fallback must screen rows that were hidden under the prior summary.
    deps.guardrails = Some(Arc::new(
        crate::guardrails::GuardrailRegistry::builder()
            .with_input(Arc::new(RetryRedaction))
            .build(),
    ));
    deps.context_fabric = Some(fabric.clone());
    deps.context_compactor = Some(compactor);
    let harness = AgentHarness::new(deps);
    let (result, progress) =
        with_fold_progress(&id, harness.run(&id, &mut ReceiptCallback(None), &cancel)).await;
    result.unwrap();
    assert_eq!(harness.final_session_id(), Some(id.clone()));
    let live = session.get_events(&id, None, None).await.unwrap();
    let builtin = mode == ContextMode::BuiltinAllowed;
    assert_eq!(
        live.iter()
            .filter(|r| matches!(r.event, SessionEvent::ViewFoldsCommitted { .. }))
            .count(),
        usize::from(prior || builtin)
    );
    assert_eq!(
        live.iter()
            .filter_map(|r| match &r.event {
                SessionEvent::RunStarted { run_id, .. } => Some(run_id),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [&run_id]
    );
    assert!(!live.iter().any(|r| matches!(
        r.event,
        SessionEvent::RunFinished { .. } | SessionEvent::SessionForked { .. }
    )));
    assert_eq!(
        session.get_events(&other, None, None).await.unwrap().len(),
        1
    );
    if prior {
        let reloaded = RequestHistory::load(session.as_ref(), Some(&fabric), &id)
            .await
            .unwrap();
        assert!(reloaded
            .render()
            .0
            .iter()
            .any(|m| m.transcript_text().contains("prior-plugin-summary")));
    }
    let log = calls.lock().unwrap();
    assert_eq!(log.len(), 1 + usize::from(prior));
    for (phase, key, payload) in log.iter() {
        assert_eq!(*phase, ContextPhase::Compaction);
        assert_eq!(key, &id.to_key_string());
        assert!(!payload.contains("other-private"));
    }
    assert!(log.last().unwrap().2.contains("fresh-original"));
    assert_eq!(native.payloads.lock().unwrap().len(), usize::from(builtin));
    let sent = llm.payloads.lock().unwrap();
    assert_eq!(sent.len(), 1 + usize::from(prior));
    assert_window_matches(&progress, sent.last().unwrap());
    for payload in sent.iter() {
        assert_eq!(payload.matches("active-target").count(), 1);
        assert_eq!(
            payload.matches("prior-original").count(),
            usize::from(prior)
        );
        assert_eq!(
            payload.matches("fresh-original").count(),
            usize::from(prior)
        );
        assert_eq!(
            payload.matches("session_decompress").count(),
            usize::from(!prior && !builtin)
        );
        assert_eq!(
            payload.matches("native-fallback").count(),
            usize::from(builtin)
        );
        assert_eq!(
            payload.matches("late-correction").count(),
            usize::from(prior)
        );
        assert!(!payload.contains("late-secret"));
        assert!(!payload.contains("prior-plugin-summary"));
        assert!(!payload.contains("other-private"));
        assert!(!payload.contains("registered plugin failed"));
    }
}

// The built-in's test factory is a function pointer. Bind only the provider
// locally so parallel harnesses can exercise the real admission and tool path.
tokio::task_local! { static SUMMARY: Arc<RequestProbe>; }

struct CompactControl {
    service: Arc<dyn SessionService>,
    fabric: Arc<crate::context::fabric::ContextFabric>,
    summary: Arc<RequestProbe>,
}

#[async_trait::async_trait]
impl LoopTool for CompactControl {
    fn name(&self) -> &str {
        COMPACT
    }
    fn description(&self) -> &str {
        "Compact this session"
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({"type":"object"})
    }
    async fn execute(&self, input: serde_json::Value, _: CancellationToken) -> ToolResult {
        use crate::builtin_tools::sessions::compact_tool::{SessionCompactTool, FIXTURE};
        use crate::context::compact::compactor::ContextCompactor;
        use crate::tools::AlephTool;
        fn make() -> ContextCompactor {
            let provider = SUMMARY.with(Arc::clone);
            ContextCompactor::new(provider, Default::default())
        }
        let tool = SessionCompactTool::new();
        let call = tool.call(serde_json::from_value(input).unwrap());
        let result = SUMMARY
            .scope(
                self.summary.clone(),
                FIXTURE.scope((self.service.clone(), self.fabric.clone(), make), call),
            )
            .await
            .unwrap();
        ToolResult::Success {
            output: serde_json::to_value(result).unwrap(),
        }
    }
}

fn user_event(text: impl Into<String>) -> SessionEvent {
    SessionEvent::UserMessage {
        turn_id: uuid::Uuid::new_v4(),
        content: MessageContent {
            text: text.into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        },
        synthetic: false,
        author_user_id: None,
        at: now_ms(),
    }
}

struct BlockSteering;

#[async_trait::async_trait]
impl crate::guardrails::traits::InputGuardrail for BlockSteering {
    fn name(&self) -> &str {
        "block-steering"
    }
    async fn evaluate_input(&self, text: &str) -> crate::guardrails::GuardrailDecision {
        use crate::guardrails::GuardrailDecision;
        if text == "correction" {
            GuardrailDecision::Block {
                reason: "blocked steering".into(),
                class: crate::error::ErrorClass::Fixable,
            }
        } else {
            GuardrailDecision::Allow
        }
    }
}

#[derive(Default)]
struct SafetyBlocks(Vec<String>);
impl HarnessCallback for SafetyBlocks {
    fn on_safety_block(&mut self, reason: &str) {
        self.0.push(reason.to_owned());
    }
}

#[tokio::test]
async fn view_continue_same_run_blocked_steering_settles_only_the_screened_snapshot() {
    use super::stability::OneShotToolProvider;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (session, id) = fresh_session("blocked-steering").await;
    let mut registry = LoopToolRegistry::new();
    let executed = Arc::new(Mutex::new(vec![]));
    registry.register(Box::new(Effect {
        name: "first",
        executed: executed.clone(),
        steer: Some((session.clone(), id.clone())),
    }));
    let tools = Arc::new(crate::tools::ScopedToolService::new(
        Arc::new(registry),
        Default::default(),
    ));
    let calls = Arc::new(AtomicUsize::new(0));
    let llm = Arc::new(OneShotToolProvider {
        name: "first".into(),
        calls: calls.clone(),
    });
    let mut deps = minimal_deps(session.clone(), tools, llm);
    deps.guardrails = Some(Arc::new(
        crate::guardrails::GuardrailRegistry::builder()
            .with_input(Arc::new(BlockSteering))
            .build(),
    ));
    let harness = AgentHarness::new(deps);
    let mut blocks = SafetyBlocks::default();
    harness
        .run(&id, &mut blocks, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(blocks.0, ["blocked steering"]);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(*executed.lock().unwrap(), ["first"]);
    assert!(!harness.has_unanswered_user_message(&id).await);
    session
        .emit_event(&id, user_event("new allowed steering"))
        .await
        .unwrap();
    assert!(harness.has_unanswered_user_message(&id).await);
}

struct WindowGuard(Mutex<Option<(Arc<dyn SessionService>, SessionId)>>);

#[async_trait::async_trait]
impl crate::guardrails::traits::InputGuardrail for WindowGuard {
    fn name(&self) -> &str {
        "window-guard"
    }
    async fn evaluate_input(&self, text: &str) -> crate::guardrails::GuardrailDecision {
        use crate::guardrails::decision::{GuardrailDecision, Replacement};
        if text.starts_with("sensitive-") {
            return GuardrailDecision::Sanitize(Replacement {
                text: "screened-target".into(),
                source: "test".into(),
            });
        }
        if text.starts_with("previous-target-") {
            // At the old revision this row is required. The new correction makes it pageable.
            let pending = self.0.lock().unwrap().take();
            if let Some((session, id)) = pending {
                session
                    .emit_event(&id, user_event("new-target"))
                    .await
                    .unwrap();
            }
        }
        GuardrailDecision::Allow
    }
}

#[tokio::test]
async fn attachment_notice_survives_budget_window_without_guardrails() {
    check_attachment_window(RetryProbe::First, false).await;
}

#[tokio::test]
async fn attachment_notice_survives_boundary_grace_window_without_guardrails() {
    check_attachment_window(RetryProbe::First, true).await;
}

#[tokio::test]
async fn attachment_notice_survives_overflow_retry_after_guardrail_allows() {
    check_attachment_window(RetryProbe::Overflow, false).await;
}

async fn check_attachment_window(retry: RetryProbe, grace: bool) {
    use crate::context::budget::{ContextBudget, ContextBudgetConfig};
    use crate::media::processor::{MediaProcessor, PendingMedia};
    let (session, id) = fresh_session("attachment-window").await;
    session
        .emit_event(&id, user_event("old-only-detail ".repeat(2000)))
        .await
        .unwrap();
    let question = user_event("describe this photo");
    let SessionEvent::UserMessage { turn_id, .. } = &question else {
        unreachable!()
    };
    let media = Arc::new(PendingMedia::new(
        Arc::new(MediaProcessor::new(None, None)),
        vec![crate::gateway::channel::Attachment {
            id: "photo".into(),
            mime_type: "image/png".into(),
            filename: None,
            size: None,
            url: None,
            path: None,
            data: Some(b"pixels".to_vec()),
            is_voice_note: false,
            is_video_note: false,
        }],
    ));
    let cancel = CancellationToken::new();
    let notice = media
        .image_instructions(
            &aleph_protocol::providers::ModelTarget {
                provider: "relay".into(),
                model: "text".into(),
            },
            &id.to_key_string(),
            "parent-run",
            &cancel,
            None,
        )
        .unwrap();
    assert!(notice.contains("attachment_refs="));
    media.bind_notice(*turn_id, notice.clone());
    session.emit_event(&id, question).await.unwrap();
    let llm = Arc::new(RequestProbe {
        retry,
        append: (session.clone(), id.clone()),
        reply: "done",
        payloads: Mutex::new(vec![]),
    });
    let mut deps = minimal_deps(
        session,
        super::stability::hanging_tool_service(),
        llm.clone(),
    );
    let overflow = retry == RetryProbe::Overflow;
    if overflow {
        deps.guardrails = Some(Arc::new(
            crate::guardrails::GuardrailRegistry::builder()
                .with_input(Arc::new(WindowGuard(Mutex::new(None))))
                .build(),
        ));
    }
    deps.context_budget = Some(Arc::new(tokio::sync::Mutex::new(ContextBudget::new(
        &ContextBudgetConfig {
            token_budget: if overflow { 20000 } else { 2000 },
            warning_threshold: 0.7,
            critical_threshold: 0.85,
            token_estimate_ratio: 3.5,
            fresh_tail_count: 1,
            summarizer_input_budget: 48000,
            circuit_breaker_max: 2,
            max_splits: 3,
            fold_nudge_growth_tokens: 50000,
        },
    ))));
    let harness = AgentHarness::for_run(deps, Some(media), false);
    if grace {
        harness
            .fire_boundary_grace_turn(
                &id,
                &mut ReceiptCallback(None),
                2,
                crate::harness::agent::think::GraceReason::MaxIterations,
                &cancel,
            )
            .await;
    } else {
        let _ = harness
            .run_turn_internal(
                &id,
                &mut ReceiptCallback(None),
                0,
                0,
                &mut Default::default(),
                &cancel,
            )
            .await
            .unwrap();
    }
    let calls = llm.payloads.lock().unwrap();
    assert_eq!(calls.len(), if overflow { 2 } else { 1 });
    for call in calls.iter() {
        assert_eq!(call.matches(notice.as_str()).count(), 1);
    }
    let sent = calls.last().unwrap();
    assert!(!sent.contains("old-only-detail"));
    assert!(sent.contains("session_decompress"));
    assert!(sent.contains("describe this photo"));
}

#[tokio::test]
async fn view_continue_same_run_window_charges_screened_rows_and_keeps_paging_notice() {
    for grace in [false, true] {
        check_screened_window(grace, false).await;
    }
}

#[tokio::test]
async fn view_continue_same_run_stale_capacity_error_reloads_for_first_and_grace() {
    for grace in [false, true] {
        check_screened_window(grace, true).await;
    }
}

async fn check_screened_window(grace: bool, stale: bool) {
    use crate::context::budget::{ContextBudget, ContextBudgetConfig};
    let (session, id) = fresh_session("screened-window").await;
    session
        .emit_event(&id, user_event("omitted-original-".repeat(1500)))
        .await
        .unwrap();
    let text = if stale {
        "previous-target-"
    } else {
        "sensitive-"
    };
    session
        .emit_event(&id, user_event(text.repeat(1500)))
        .await
        .unwrap();
    let llm = Arc::new(RequestProbe {
        retry: RetryProbe::First,
        append: (session.clone(), id.clone()),
        reply: "done",
        payloads: Mutex::new(vec![]),
    });
    let mut deps = minimal_deps(
        session.clone(),
        super::stability::hanging_tool_service(),
        llm.clone(),
    );
    let guard = WindowGuard(Mutex::new(stale.then(|| (session.clone(), id.clone()))));
    deps.guardrails = Some(Arc::new(
        crate::guardrails::GuardrailRegistry::builder()
            .with_input(Arc::new(guard))
            .build(),
    ));
    deps.context_budget = Some(Arc::new(tokio::sync::Mutex::new(ContextBudget::new(
        &ContextBudgetConfig {
            token_budget: 600,
            warning_threshold: 0.7,
            critical_threshold: 0.85,
            token_estimate_ratio: 3.5,
            fresh_tail_count: 1,
            summarizer_input_budget: 48000,
            circuit_breaker_max: 2,
            max_splits: 3,
            fold_nudge_growth_tokens: 50000,
        },
    ))));
    let harness = AgentHarness::new(deps);
    let cancel = CancellationToken::new();
    let (_, progress) = with_fold_progress(&id, async {
        if grace {
            harness
                .fire_boundary_grace_turn(
                    &id,
                    &mut ReceiptCallback(None),
                    2,
                    crate::harness::agent::think::GraceReason::MaxIterations,
                    &cancel,
                )
                .await;
        } else {
            let step = harness
                .run_turn_internal(
                    &id,
                    &mut ReceiptCallback(None),
                    0,
                    0,
                    &mut Default::default(),
                    &cancel,
                )
                .await
                .unwrap();
            assert_eq!(step.executed, 0);
        }
    })
    .await;
    let calls = llm.payloads.lock().unwrap();
    assert_eq!(calls.len(), 1);
    let payload = &calls[0];
    let target = if stale {
        "new-target"
    } else {
        "screened-target"
    };
    assert_eq!(payload.matches(target).count(), 1);
    assert_eq!(payload.matches("session_decompress").count(), 1);
    assert_eq!(progress.len(), 1);
    assert_window_matches(&progress, payload);
    assert!(!payload.contains("omitted-original-"));
    assert!(!payload.contains(text));
}

#[tokio::test]
async fn view_continue_same_run_real_control_and_boundary_grace() {
    for (steer, grace) in [(false, false), (true, false), (false, true)] {
        use crate::context::fabric::ContextFabric;
        use crate::extension::registry::PluginRegistry;
        use crate::harness::trace::LoopTraceEvent;
        let (session, id) = fresh_session("ordered-control").await;
        let store = session
            .raw_store(crate::session::service::RawStoreAccess(()))
            .unwrap();
        let fabric = Arc::new(
            ContextFabric::builder(Arc::new(tokio::sync::RwLock::new(PluginRegistry::new())))
                .policy_store(store)
                .build(),
        );
        let old = "old-only-detail ".repeat(6000);
        let tokens = crate::context::budget::pressure::estimate_tokens_smart(&old);
        assert!((20001..48000).contains(&tokens), "{tokens}");
        session.emit_event(&id, user_event(old)).await.unwrap();
        session
            .emit_event(&id, user_event("keep-current-target"))
            .await
            .unwrap();
        let run_before = uuid::Uuid::new_v4().to_string();
        session
            .emit_event(
                &id,
                SessionEvent::RunStarted {
                    run_id: run_before.clone(),
                    at: now_ms(),
                    workspace_evidence: None,
                    project_root: None,
                    envelope: None,
                    telecom_provenance:
                        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
                },
            )
            .await
            .unwrap();
        let probe = |reply, retry| {
            Arc::new(RequestProbe {
                reply,
                retry,
                append: (session.clone(), id.clone()),
                payloads: Mutex::new(vec![]),
            })
        };
        let llm = probe("finished-once", RetryProbe::OrderedTools);
        let summary = probe(
            "<summary>folded-work</summary>",
            if steer {
                RetryProbe::CorrectDuringSummary
            } else {
                RetryProbe::First
            },
        );
        let executed = Arc::new(Mutex::new(Vec::new()));
        let mut registry = LoopToolRegistry::new();
        for name in ["first", "last"] {
            registry.register(Box::new(Effect {
                name,
                executed: executed.clone(),
                steer: None,
            }));
        }
        registry.register(Box::new(CompactControl {
            service: session.clone(),
            fabric: fabric.clone(),
            summary: summary.clone(),
        }));
        let tools = Arc::new(crate::tools::ScopedToolService::new(
            Arc::new(registry),
            Default::default(),
        ));
        let (sink, trace) = super::stability::RecordingTraceSink::new();
        let mut deps = minimal_deps(session.clone(), tools, llm.clone());
        deps.context_fabric = Some(fabric);
        deps.trace_sink = Some(sink);
        deps.parallel_tool_concurrency = Some(4);
        deps.max_iterations = grace.then_some(1);
        let harness = AgentHarness::new(deps);
        let (result, progress) = with_fold_progress(
            &id,
            harness.run(&id, &mut ReceiptCallback(None), &CancellationToken::new()),
        )
        .await;
        result.unwrap();
        use aleph_protocol::events::ContextProgressPhase as Phase;
        assert_eq!(
            progress
                .iter()
                .filter(|p| !p.continued)
                .map(|p| p.phase)
                .collect::<Vec<_>>(),
            [
                Phase::Queued,
                Phase::Running,
                if steer {
                    Phase::Skipped
                } else {
                    Phase::Committed
                }
            ]
        );
        assert!(progress
            .iter()
            .all(|p| p.request_id == progress[0].request_id));
        assert_eq!(
            progress.iter().filter(|p| p.continued).count(),
            usize::from(!steer)
        );
        assert_eq!(progress[2].version.is_some(), !steer);
        assert_eq!(
            progress[2].reason,
            steer.then_some(aleph_protocol::events::ContextProgressReason::Changed)
        );
        assert_eq!(harness.final_session_id(), Some(id.clone()));
        assert_eq!(summary.payloads.lock().unwrap().len(), 1);
        let events = session.get_events(&id, None, None).await.unwrap();
        let mut run_ids = vec![];
        let mut receipts = vec![];
        for row in &events {
            match &row.event {
                SessionEvent::RunStarted { run_id, .. } => run_ids.push(run_id),
                SessionEvent::RunFinished { .. } | SessionEvent::SessionForked { .. } => {
                    panic!("unexpected run boundary")
                }
                SessionEvent::ViewFoldsCommitted { .. } => receipts.push("fold"),
                SessionEvent::ToolResult {
                    call_id, output, ..
                } => {
                    receipts.push(call_id.as_str());
                    if call_id == "call-last" {
                        assert_eq!(output.value["deferred"] == true, steer);
                    }
                    if call_id == "call-session_compact" {
                        let receipt: serde_json::Value = serde_json::from_str(
                            output.value.as_str().expect("model-facing compact result"),
                        )
                        .expect("valid compact receipt");
                        assert_eq!(receipt["tokens_saved"].as_u64().unwrap() > 0, !steer);
                    }
                }
                _ => {}
            }
        }
        assert_eq!(run_ids, [&run_before]);
        let turn = events
            .iter()
            .find_map(|row| match row.event {
                SessionEvent::ToolCallRequested { turn_id, .. } => Some(turn_id),
                _ => None,
            })
            .unwrap();
        let ids = ["call-first", "call-session_compact", "call-last"].map(String::from);
        assert_eq!(session.repair_tool_calls(&id, turn, &ids).await.unwrap(), 0);
        assert_eq!(
            events
                .iter()
                .filter(|row| matches!(&row.event,
            SessionEvent::AssistantMessage { content, .. } if content.text == "finished-once"))
                .count(),
            1
        );
        // A late boundary after a completed answer must not resend the turn.
        harness
            .fire_boundary_grace_turn(
                &id,
                &mut ReceiptCallback(None),
                2,
                crate::harness::agent::think::GraceReason::MaxIterations,
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(
            trace
                .lock()
                .unwrap()
                .iter()
                .filter(|e| matches!(e, LoopTraceEvent::SessionCompleted { .. }))
                .count(),
            1
        );
        if steer {
            assert_eq!(*executed.lock().unwrap(), ["first"]);
            assert_eq!(
                receipts,
                ["call-first", "call-session_compact", "call-last"]
            );
        } else {
            assert_eq!(*executed.lock().unwrap(), ["first", "last"]);
            assert_eq!(
                receipts,
                ["call-first", "fold", "call-session_compact", "call-last"]
            );
        }
        let calls = llm.payloads.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].contains("old-only-detail"));
        let next = &calls[1];
        assert_eq!(next.contains("old-only-detail"), steer);
        assert_eq!(next.matches("folded-work").count(), usize::from(!steer));
        assert_eq!(next.matches("late-correction").count(), usize::from(steer));
        assert_eq!(next.matches("keep-current-target").count(), 1);
        assert_eq!(
            next.contains(crate::thinker::nudges::GRACE_NUDGE_MAX_ITERATIONS),
            grace
        );
    }
}

#[tokio::test]
async fn view_continue_same_run_preserves_cancel_marker_in_projection() {
    use crate::context::compact::request::RequestHistory;
    use crate::session::events::RunOutcome;
    use crate::thinker::nudges::INTERRUPTION_NOTE;
    let (session, id) = fresh_session("cancel-marker").await;
    for (run_id, outcome) in [
        ("stopped", RunOutcome::Cancelled),
        ("done", RunOutcome::Completed),
    ] {
        session
            .emit_event(
                &id,
                SessionEvent::RunFinished {
                    run_id: run_id.into(),
                    outcome,
                    at: now_ms(),
                },
            )
            .await
            .unwrap();
        session
            .emit_event(&id, user_event(format!("after-{run_id}")))
            .await
            .unwrap();
    }
    let history = RequestHistory::load(session.as_ref(), None, &id)
        .await
        .unwrap();
    let text = history
        .render()
        .0
        .iter()
        .map(|m| m.transcript_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(text.matches(INTERRUPTION_NOTE).count(), 1);
    assert!(text.find(INTERRUPTION_NOTE).unwrap() < text.find("after-stopped").unwrap());
}

#[tokio::test]
async fn view_continue_same_run_owned_dispatch_preserves_denial_and_cancellation() {
    use crate::context::fabric::tool_admission::{context_access, with_tool_admission};
    use crate::tools::result_processing::carry_result_capture;
    // Capture synchronously, then poll after the caller's dynamic scope ends.
    let denied = with_tool_admission(None, String::new(), CancellationToken::new(), async {
        carry_result_capture(async { context_access().is_err() })
    })
    .await;
    assert!(tokio::spawn(denied).await.unwrap());
    let cancel = CancellationToken::new();
    let owned = with_tool_admission(None, "child-session".into(), cancel.clone(), async {
        carry_result_capture(async {
            let frame = context_access().unwrap().unwrap();
            assert_eq!(frame.caller.session_id(), "child-session");
            assert!(frame.cancel.is_cancelled());
        })
    })
    .await;
    cancel.cancel();
    tokio::spawn(owned).await.unwrap();
    assert!(context_access().unwrap().is_none());
}

struct DeliveryProbe(String);

#[async_trait::async_trait]
impl LoopTool for DeliveryProbe {
    fn name(&self) -> &str {
        "delivery_probe"
    }
    fn description(&self) -> &str {
        "Return a fixture"
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({"type":"object"})
    }
    fn max_result_tokens(&self) -> Option<usize> {
        Some(128)
    }
    async fn execute(&self, _: serde_json::Value, _: CancellationToken) -> ToolResult {
        ToolResult::Success {
            output: serde_json::Value::String(self.0.clone()),
        }
    }
}

#[tokio::test]
async fn view_model_delivery_rechecks_admission_at_provider() {
    use crate::context::fabric::ContextCapabilityMode::{Compose, Interceptor, Replace};
    for owner in [Some(Replace), Some(Compose), Some(Interceptor), None] {
        check_model_delivery(owner, None).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn view_model_delivery_preserves_hooks_without_restoring_discarded_output() {
    for hook in ["before", "after", "replace"] {
        check_model_delivery(None, Some(hook)).await;
    }
    check_model_delivery(
        Some(crate::context::fabric::ContextCapabilityMode::Replace),
        Some("after"),
    )
    .await;
}

async fn check_model_delivery(
    owner: Option<crate::context::fabric::ContextCapabilityMode>,
    hook: Option<&str>,
) {
    use crate::context::fabric::{
        runtime_task3_tests::{descriptor, handler, registry_for},
        AuthenticatedCaller, ContextFabric, ContextMode, ContextPhase,
    };
    use crate::extension::{
        hooks::HookExecutor, HookAction, HookConfig, HookEvent, HookKind, HookPriority,
    };
    let (session, id) = fresh_session("delivery").await;
    let store = session
        .raw_store(crate::session::service::RawStoreAccess(()))
        .unwrap();
    let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
    let plugins = registry_for(
        &caller,
        owner
            .into_iter()
            .map(|mode| ("view", descriptor("edit", ContextPhase::Admission, mode)))
            .collect(),
    );
    let fabric = Arc::new(
        ContextFabric::builder(plugins.clone())
            .policy_store(store.clone())
            .handler(
                "view:edit",
                handler(|_| Ok(plugin_result(serde_json::json!("admitted-marker")))),
            )
            .build(),
    );
    let raw = if owner.is_none() && hook.is_none() {
        format!(
            "{}original-marker{}",
            "begin ".repeat(1200),
            " end".repeat(1200)
        )
    } else {
        "original-marker".to_owned()
    };
    let archive = ToolResultStore::for_session(
        &crate::tools::result_store::install_test_tool_result_store(),
        id.to_key_string(),
    );
    let mut registry = LoopToolRegistry::new();
    registry.register(Box::new(DeliveryProbe(raw.clone())));
    let mut tools = crate::tools::ScopedToolService::new(Arc::new(registry), Default::default())
        .with_result_store(archive.clone());
    if let Some(kind) = hook {
        let command = if kind == "replace" {
            "echo 'update_output: safe-marker'"
        } else {
            "echo 'context: hook-marker'"
        };
        let config = HookConfig {
            event: if kind == "before" {
                HookEvent::BeforeToolCall
            } else {
                HookEvent::AfterToolCall
            },
            kind: HookKind::Interceptor,
            priority: HookPriority::Normal,
            matcher: None,
            actions: vec![HookAction::Command {
                command: command.into(),
            }],
            plugin_name: "test".into(),
            plugin_root: std::env::temp_dir(),
            handler: None,
            timeout_secs: None,
            declared_event: None,
            scope_key: crate::extension::visibility::ScopeKey::Global,
        };
        tools = tools.with_hook_executor(
            Arc::new(HookExecutor::new(vec![config])),
            id.to_key_string(),
        );
    }
    let tools = Arc::new(tools);
    let llm = Arc::new(RequestProbe {
        retry: RetryProbe::Delivery,
        append: (session.clone(), id.clone()),
        reply: "finished",
        payloads: Mutex::default(),
    });
    let run = || {
        let mut deps = minimal_deps(session.clone(), tools.clone(), llm.clone());
        deps.result_store = Some(archive.clone());
        deps.context_fabric = Some(fabric.clone());
        AgentHarness::new(deps)
    };
    run()
        .run(&id, &mut ReceiptCallback(None), &CancellationToken::new())
        .await
        .unwrap();
    let events = session.get_events(&id, None, None).await.unwrap();
    let output = events
        .iter()
        .find_map(|r| match &r.event {
            SessionEvent::ToolResult { output, .. } => Some(output),
            _ => None,
        })
        .unwrap();
    let visible = output.value.as_str().unwrap();
    assert!(output.metadata.model_delivery.is_some());
    if hook == Some("replace") {
        assert_eq!(
            output.metadata.source,
            Some(ToolResultSource::Gap(ToolSourceGap::Protected))
        );
        assert_eq!(visible, "safe-marker");
    } else {
        let Some(ToolResultSource::Archived(source)) = &output.metadata.source else {
            panic!("missing L0")
        };
        assert_eq!(archive.read_raw(source).unwrap(), raw);
        if owner.is_some() {
            // The native budget can append a recovery note to admitted text.
            assert_eq!(
                visible
                    .lines()
                    .filter(|line| *line == "admitted-marker")
                    .count(),
                1
            );
        }
        if hook.is_some() {
            assert!(visible.contains("<system-reminder>") && visible.contains("hook-marker"));
        } else {
            assert!(visible.len() < raw.len() || owner.is_some());
        }
    }
    let first = llm.payloads.lock().unwrap()[1].clone();
    assert!(first.contains(visible), "{first}");
    if owner.is_some() || hook == Some("replace") {
        assert!(!first.contains("original-marker"));
    }
    if owner.is_some() {
        plugins.write().await.unregister_plugin("view");
    } else {
        store
            .set_context_mode(&caller, ContextMode::Off)
            .await
            .unwrap();
    }
    session
        .emit_event(&id, user_event("check again"))
        .await
        .unwrap();
    run()
        .run(&id, &mut ReceiptCallback(None), &CancellationToken::new())
        .await
        .unwrap();
    let second = llm.payloads.lock().unwrap()[2].clone();
    assert!(!second.contains("admitted-marker"));
    if hook == Some("replace") {
        assert!(second.contains("safe-marker") && !second.contains("original-marker"));
    } else {
        assert!(second.contains(&raw));
        if hook.is_some() {
            assert!(second.contains("hook-marker"));
        }
    }
}
