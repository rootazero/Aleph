//! Full-turn tests for authorized request retries, measured input reduction,
//! and the per-run overflow cap, including silent provider truncation.

use crate::sync_primitives::Arc;
use std::future::Future;
use std::pin::Pin;

use async_trait::async_trait;
use tokio::sync::{broadcast, Mutex};

use crate::context::budget::{ContextBudget, ContextBudgetConfig};
use crate::context::compact::compactor::{CompactorConfig, ContextCompactor};
use crate::context::compact::rescue::MAX_REACTIVE_COMPACT_ATTEMPTS;
use crate::error::{AlephError, Result as AlephResult};
use crate::harness::tests::harness_ext::AgentHarnessTestExt;
use crate::harness::{AgentHarness, HarnessDeps, NoopHarnessCallback, TurnState};
use crate::orchestrator::dispatch::TerminateReason;
use crate::providers::adapter::{ProviderResponse, RequestPayload};
use crate::providers::AiProvider;
use crate::session::events::{
    now_ms, EventSeq, MessageContent, SessionEvent, SessionEventRecord, TurnTrigger,
};
use crate::session::service::{SessionError, SessionHandle, SessionId, SessionService};
use crate::sync_primitives::{AtomicUsize, Ordering};
use crate::tools::service::{ToolDefinition, ToolError, ToolService};

// ---------------------------------------------------------------------------
// Local fixtures (kept independent of `think.rs` so refactors to that file
// can't accidentally remove tests' scaffolding).
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MockSessionInner {
    events: Vec<SessionEventRecord>,
    next_seq: EventSeq,
}

struct MockSession {
    inner: Mutex<MockSessionInner>,
}

impl MockSession {
    fn new(initial: Vec<SessionEvent>) -> Arc<Self> {
        // Match the real store: seqs are assigned from 1 (0 = empty head).
        let mut inner = MockSessionInner {
            next_seq: 1,
            ..MockSessionInner::default()
        };
        for event in initial {
            let seq = inner.next_seq;
            inner.next_seq += 1;
            inner.events.push(SessionEventRecord {
                seq,
                event,
                created_at_ms: now_ms(),
            });
        }
        Arc::new(Self {
            inner: Mutex::new(inner),
        })
    }
}

#[async_trait]
impl SessionService for MockSession {
    async fn attach(&self, id: SessionId) -> Result<SessionHandle, SessionError> {
        let head_seq = self.inner.lock().await.next_seq.saturating_sub(1);
        Ok(SessionHandle { id, head_seq })
    }
    async fn get_events(
        &self,
        _id: &SessionId,
        from: Option<EventSeq>,
        to: Option<EventSeq>,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        // Honor the seq range like the real store (`seq >= from && seq <= to`)
        // so range-based production reads (watermark tails) stay testable.
        let from = from.unwrap_or(0);
        let to = to.unwrap_or(EventSeq::MAX);
        Ok(self
            .inner
            .lock()
            .await
            .events
            .iter()
            .filter(|r| r.seq >= from && r.seq <= to)
            .cloned()
            .collect())
    }
    async fn emit_event(
        &self,
        _id: &SessionId,
        event: SessionEvent,
    ) -> Result<EventSeq, SessionError> {
        let mut inner = self.inner.lock().await;
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.events.push(SessionEventRecord {
            seq,
            event,
            created_at_ms: now_ms(),
        });
        Ok(seq)
    }
    async fn subscribe(
        &self,
        _id: &SessionId,
    ) -> Result<broadcast::Receiver<SessionEventRecord>, SessionError> {
        let (_tx, rx) = broadcast::channel(1);
        Ok(rx)
    }
    async fn wake(&self, id: &SessionId) -> Result<SessionHandle, SessionError> {
        self.attach(id.clone()).await
    }
    async fn detach(&self, _id: &SessionId) -> Result<(), SessionError> {
        Ok(())
    }
}

struct EmptyTools;

#[async_trait]
impl ToolService for EmptyTools {
    async fn execute(
        &self,
        name: &str,
        _input: serde_json::Value,
    ) -> Result<crate::session::events::ToolOutput, ToolError> {
        Err(ToolError::NotFound {
            name: name.to_string(),
        })
    }
    async fn list(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }
    async fn describe(&self, _name: &str) -> Option<ToolDefinition> {
        None
    }
    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        std::sync::Arc::from([])
    }
}

/// Provider that returns `prompt_too_long` on the first call, then a
/// happy-path text response. Used to verify the rescue path retries the
/// LLM call exactly once and surfaces a clean completion.
struct RecoverableOverflowProvider {
    calls: AtomicUsize,
    success_text: String,
}

impl RecoverableOverflowProvider {
    fn new(success_text: &str) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            success_text: success_text.to_string(),
        })
    }
    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl AiProvider for RecoverableOverflowProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        let success = self.success_text.clone();
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // String shape that `providers::llm_retry::classify` recognises
                // as `CompactAndRetry` (matches Anthropic's wire text).
                Err(AlephError::provider(
                    "prompt is too long: 250000 tokens > 200000 maximum",
                ))
            } else {
                Ok(ProviderResponse::text_only(success))
            }
        })
    }
    fn name(&self) -> &str {
        "recoverable_overflow"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

/// Provider that ALWAYS returns `prompt_too_long`. Used to verify the
/// rescue cap holds at the value defined in
/// `MAX_REACTIVE_COMPACT_ATTEMPTS` (currently 2).
struct PersistentOverflowProvider {
    calls: AtomicUsize,
}

impl PersistentOverflowProvider {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
        })
    }
    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl AiProvider for PersistentOverflowProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(AlephError::provider(
                "prompt is too long: 250000 tokens > 200000 maximum",
            ))
        })
    }
    fn name(&self) -> &str {
        "persistent_overflow"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

/// Provider that returns a non-overflow error. Verifies that the rescue
/// helper is a pure pass-through for any verdict that isn't
/// `CompactAndRetry`.
struct UnrelatedFailureProvider {
    calls: AtomicUsize,
}

impl UnrelatedFailureProvider {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
        })
    }
    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl AiProvider for UnrelatedFailureProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(AlephError::provider("400 bad request"))
        })
    }
    fn name(&self) -> &str {
        "unrelated_failure"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

/// Stub compactor backend. The real `ContextCompactor` falls back to
/// deterministic truncation when its LLM call errors, so a failing
/// provider is enough to exercise the compactor path without standing up
/// a happy-path summariser. Mirrors `task10_wiring::FailingProvider`.
struct StubCompactorProvider;

impl AiProvider for StubCompactorProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move { Err(AlephError::provider("stub summariser")) })
    }
    fn name(&self) -> &str {
        "stub_compactor"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

/// Returns `prompt_too_long` on the first two calls, then clean text. Drives
/// two independent reductions of the authorized history.
struct OverflowTwiceThenTextProvider {
    calls: AtomicUsize,
    success_text: String,
}

impl OverflowTwiceThenTextProvider {
    fn new(success_text: &str) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            success_text: success_text.to_string(),
        })
    }
    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl AiProvider for OverflowTwiceThenTextProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        let success = self.success_text.clone();
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                Err(AlephError::provider(
                    "prompt is too long: 250000 tokens > 200000 maximum",
                ))
            } else {
                Ok(ProviderResponse::text_only(success))
            }
        })
    }
    fn name(&self) -> &str {
        "overflow_twice_then_text"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

/// Errors with `prompt_too_long` on the first call, then returns a BILLED
/// response that is *still* `ContextWindowExceeded`. Drives
/// `reactive_fit_and_retry`'s still-overflow discard: that response never
/// becomes an `AssistantMessage`, but the provider billed it (Anthropic carries
/// usage in the same `message_delta` frame as the stop reason), so the harness
/// must fold its tokens into the run totals before dropping it.
struct BilledStillOverflowProvider {
    calls: AtomicUsize,
}

impl BilledStillOverflowProvider {
    /// Tokens the still-overflow response reports: 900 + 100 = 1000 billed.
    const BILLED_TOKENS: u64 = 1_000;

    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
        })
    }
    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl AiProvider for BilledStillOverflowProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return Err(AlephError::provider(
                    "prompt is too long: 250000 tokens > 200000 maximum",
                ));
            }
            Ok(ProviderResponse {
                stop_reason: crate::providers::adapter::StopReason::ContextWindowExceeded,
                usage: Some(crate::providers::adapter::TokenUsage {
                    input_tokens: 900,
                    output_tokens: 100,
                    ..Default::default()
                }),
                ..Default::default()
            })
        })
    }
    fn name(&self) -> &str {
        "billed_still_overflow"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

/// Provider that always returns clean text (no overflow). The seeded history is
/// compacted proactively *before* this call, so the call itself succeeds — the
/// whole point of the never-break regression: a reloaded near-full session must
/// reach a normal completion, not a hard-stop.
struct PlainTextProvider {
    calls: AtomicUsize,
    text: String,
}

impl PlainTextProvider {
    fn new(text: &str) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            text: text.to_string(),
        })
    }
    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl AiProvider for PlainTextProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        let text = self.text.clone();
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ProviderResponse::text_only(text))
        })
    }
    fn name(&self) -> &str {
        "plain_text"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn sample_session_id() -> SessionId {
    SessionId::main("test")
}

fn user_message_event(text: &str) -> SessionEvent {
    SessionEvent::UserMessage {
        turn_id: uuid::Uuid::new_v4(),
        content: MessageContent {
            text: text.to_string(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        },
        at: now_ms(),
        synthetic: false,
        author_user_id: None,
    }
}

fn turn_started_event() -> SessionEvent {
    SessionEvent::TurnStarted {
        turn_id: uuid::Uuid::new_v4(),
        trigger: TurnTrigger::UserMessage,
        at: now_ms(),
    }
}

fn build_deps(
    session: Arc<dyn SessionService>,
    llm: Arc<dyn AiProvider>,
    context_compactor: Option<Arc<ContextCompactor>>,
) -> HarnessDeps {
    let context_fabric = context_compactor.clone().map(|compactor| {
        Arc::new(
            crate::context::fabric::ContextFabric::builder(Arc::new(tokio::sync::RwLock::new(
                crate::extension::registry::PluginRegistry::new(),
            )))
            .compactor(compactor)
            .build(),
        )
    });
    HarnessDeps {
        tool_descriptor_lookup: None,
        session,
        tools: Arc::new(EmptyTools),
        llm,
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor,
        context_fabric,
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

fn stub_compactor() -> Arc<ContextCompactor> {
    Arc::new(ContextCompactor::new(
        Arc::new(StubCompactorProvider),
        CompactorConfig::default(),
    ))
}

/// Keep the initial request below proactive pressure to isolate provider retries.
fn budget_config() -> ContextBudgetConfig {
    ContextBudgetConfig {
        token_budget: 200_000,
        warning_threshold: 0.70,
        critical_threshold: 0.85,
        token_estimate_ratio: 4.0,
        fresh_tail_count: 2,
        summarizer_input_budget: 48_000,
        circuit_breaker_max: 10,
        max_splits: 3,
        fold_nudge_growth_tokens: 50_000,
    }
}

/// A near-full budget with space for a paging notice: `token_budget` small and 1 char ≈ 1 token, so the seeded
/// history is critically over budget on turn 0 — exactly what reloading a
/// near-full conversation looks like to `before_turn`.
fn near_full_budget_config() -> ContextBudgetConfig {
    ContextBudgetConfig {
        token_budget: 400,
        warning_threshold: 0.40,
        critical_threshold: 0.85,
        token_estimate_ratio: 1.0,
        fresh_tail_count: 2,
        summarizer_input_budget: 48_000,
        circuit_breaker_max: 10,
        max_splits: 3,
        fold_nudge_growth_tokens: 50_000,
    }
}

fn assistant_message_event(text: &str) -> SessionEvent {
    SessionEvent::AssistantMessage {
        turn_id: uuid::Uuid::new_v4(),
        content: MessageContent {
            text: text.to_string(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        },
        usage: None,
        at: now_ms(),
        model: None,
        model_provider: None,
        model_generation: None,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unchanged_think_reuses_one_full_measurement() {
    let session = MockSession::new(vec![
        turn_started_event(),
        user_message_event("steady prompt"),
    ]);
    let llm = PlainTextProvider::new("answer");
    let mut deps = build_deps(session, llm.clone(), None);
    let config = budget_config();
    let budget = Arc::new(Mutex::new(ContextBudget::new(&config)));
    deps.context_budget = Some(budget.clone());
    deps.context_fabric = Some(Arc::new(
        crate::context::fabric::ContextFabric::builder(Arc::new(tokio::sync::RwLock::new(
            crate::extension::registry::PluginRegistry::new(),
        )))
        .native_pipeline(crate::context::budget::preflight::default_pipeline(
            &config,
            llm.as_ref(),
        ))
        .build(),
    ));

    let state = AgentHarness::new(deps)
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("calm turn should send a request");
    assert_eq!(state, TurnState::Done);
    assert_eq!(llm.call_count(), 1);
    assert_eq!(budget.lock().await.measurement_count(), 1);
}

#[tokio::test]
async fn cancelling_from_after_preflight_skips_the_provider_and_budget_publication() {
    use crate::context::fabric::runtime_task3_tests::{descriptor, handler, registry_for};
    use crate::context::fabric::{
        AuthenticatedCaller, ContextCapabilityMode, ContextFabric, ContextLifecycleEvent,
        ContextPhase,
    };
    use crate::harness::HarnessError;
    use tokio_util::sync::CancellationToken;

    let session_id = sample_session_id();
    let caller = AuthenticatedCaller::from_host_boundary(session_id.to_key_string()).unwrap();
    let mut observer = descriptor(
        "cancel",
        ContextPhase::Lifecycle,
        ContextCapabilityMode::Observer,
    );
    observer.lifecycle = vec![ContextLifecycleEvent::AfterPreflight];
    let cancel = CancellationToken::new();
    let observer_token = cancel.clone();
    let fabric = ContextFabric::builder(registry_for(&caller, vec![("probe", observer)]))
        .handler(
            "probe:cancel",
            handler(move |_| {
                observer_token.cancel();
                Err("cancelled at end of preflight".into())
            }),
        )
        .build();
    let session = MockSession::new(vec![turn_started_event(), user_message_event("cancel")]);
    let llm = PlainTextProvider::new("answer");
    let mut deps = build_deps(session, llm.clone(), None);
    let budget = Arc::new(Mutex::new(ContextBudget::new(&budget_config())));
    deps.context_budget = Some(budget.clone());
    deps.context_fabric = Some(Arc::new(fabric));

    let result = AgentHarness::new(deps)
        .run_turn_internal(
            &session_id,
            &mut NoopHarnessCallback,
            0,
            0,
            &mut std::collections::VecDeque::new(),
            &cancel,
        )
        .await;
    assert!(cancel.is_cancelled());
    assert!(matches!(result, Err(HarnessError::Cancelled)));
    assert_eq!(llm.call_count(), 0);
    assert!(budget.lock().await.last_pressure().is_none());
}

// Use an actual event store. Each old exchange can be omitted independently.
async fn overflow_session(groups: usize) -> (Arc<dyn SessionService>, SessionId) {
    let (session, id) = super::stability::fresh_session("overflow").await;
    for n in 0..groups {
        session
            .emit_event(
                &id,
                user_message_event(&format!("old-{n} {}", "detail ".repeat(500))),
            )
            .await
            .unwrap();
    }
    session
        .emit_event(&id, user_message_event("latest input"))
        .await
        .unwrap();
    (session, id)
}

async fn overflow_deps(llm: Arc<dyn AiProvider>, groups: usize) -> (HarnessDeps, SessionId) {
    let (session, id) = overflow_session(groups).await;
    let mut deps = build_deps(session, llm, None);
    deps.context_budget = Some(Arc::new(Mutex::new(ContextBudget::new(&budget_config()))));
    (deps, id)
}

enum Interruption {
    Answer(Arc<dyn SessionService>, SessionId),
    UnresolvedTool,
    Cancel(tokio_util::sync::CancellationToken),
}

struct InterruptedOverflow {
    action: Interruption,
    calls: AtomicUsize,
}

impl AiProvider for InterruptedOverflow {
    fn process<'a>(
        &'a self,
        _: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move {
            assert_eq!(self.calls.fetch_add(1, Ordering::SeqCst), 0);
            match &self.action {
                Interruption::Answer(session, id) => {
                    session
                        .emit_event(id, assistant_message_event("already answered"))
                        .await
                        .unwrap();
                }
                Interruption::UnresolvedTool => {
                    return Ok(ProviderResponse {
                        stop_reason: crate::providers::adapter::StopReason::ContextWindowExceeded,
                        tool_calls: vec![crate::providers::adapter::NativeToolCall {
                            name: "unresolved".into(),
                            id: "tool-1".into(),
                            arguments: serde_json::json!({}),
                            thought_signature: None,
                        }],
                        ..Default::default()
                    });
                }
                Interruption::Cancel(cancel) => cancel.cancel(),
            }
            Err(AlephError::provider(
                "prompt is too long: 20001 tokens > 20000 maximum",
            ))
        })
    }
    fn name(&self) -> &str {
        "interrupted-overflow"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

#[tokio::test]
async fn overflow_does_not_reissue_completed_cancelled_or_unresolved_work() {
    use crate::harness::HarnessError;
    use tokio_util::sync::CancellationToken;
    let (session, id) = overflow_session(2).await;
    let cancel = CancellationToken::new();
    for action in [
        Interruption::UnresolvedTool,
        Interruption::Answer(session.clone(), id.clone()),
        Interruption::Cancel(cancel.clone()),
    ] {
        let llm = Arc::new(InterruptedOverflow {
            action,
            calls: AtomicUsize::new(0),
        });
        let mut deps = build_deps(session.clone(), llm.clone(), None);
        deps.context_budget = Some(Arc::new(Mutex::new(ContextBudget::new(&budget_config()))));
        let harness = AgentHarness::new(deps);
        let result = harness
            .run_turn_internal(
                &id,
                &mut NoopHarnessCallback,
                0,
                0,
                &mut Default::default(),
                &cancel,
            )
            .await;
        assert!(result.is_err());
        assert_eq!(
            matches!(result, Err(HarnessError::Cancelled)),
            cancel.is_cancelled()
        );
        assert_eq!(llm.calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn rescue_retries_only_a_smaller_window_without_a_compactor() {
    let llm = RecoverableOverflowProvider::new("rescued response");
    let (deps, id) = overflow_deps(llm.clone(), 1).await;
    let harness = AgentHarness::new(deps);
    assert_eq!(
        harness
            .run_turn(&id, &mut NoopHarnessCallback)
            .await
            .unwrap(),
        TurnState::Done
    );
    assert_eq!(llm.call_count(), 2);
    assert_eq!(harness.reactive_compact_attempts_for_tests(), 1);
    assert_eq!(harness.terminate_reason(), TerminateReason::Completed);
}

#[tokio::test]
async fn rescue_cannot_reissue_revoked_turn_input() {
    use crate::harness::HarnessError;
    let llm = RecoverableOverflowProvider::new("must not be called again");
    let (deps, id) = overflow_deps(llm.clone(), 1).await;
    let harness = AgentHarness::new(deps);
    let provider = llm.clone();
    let input: crate::context::turn_input::TurnInput = Arc::new(move || {
        let live = provider.call_count() == 0;
        Box::pin(async move { live.then(|| "private-A1".to_owned()) })
    });
    let result = crate::context::turn_input::scope(
        Some(input),
        harness.run_turn(&id, &mut NoopHarnessCallback),
    )
    .await;
    assert!(
        matches!(result, Err(HarnessError::Llm(error)) if error.to_string().contains("Turn input unavailable"))
    );
    assert_eq!(llm.call_count(), 1);
    assert_eq!(harness.reactive_compact_attempts_for_tests(), 1);
}

/// The cap lives in the Context layer (it is the rescue *policy*); the slot
/// lives in the harness (it is per-run *state*). The seam only means something
/// if the slot actually reads the cap — a `compare_exchange(0, 1)` hardcoding
/// the same number would pass every behavioural test above while making
/// `MAX_REACTIVE_COMPACT_ATTEMPTS` decorative: raise it and nothing happens.
#[test]
fn the_rescue_slot_is_bounded_by_the_context_layers_cap_not_a_hardcoded_one() {
    // The provider is never called — this exercises the slot, not a turn.
    let deps = build_deps(
        MockSession::new(vec![]),
        PlainTextProvider::new("unused"),
        Some(stub_compactor()),
    );
    let harness = AgentHarness::new(deps);

    for reserved in 0..MAX_REACTIVE_COMPACT_ATTEMPTS {
        assert!(
            harness.try_reserve_reactive_compact(),
            "slot {reserved} of {MAX_REACTIVE_COMPACT_ATTEMPTS} must be claimable",
        );
    }
    assert!(
        !harness.try_reserve_reactive_compact(),
        "the run has no remaining overflow retries",
    );
    assert_eq!(
        harness.reactive_compact_attempts_for_tests(),
        MAX_REACTIVE_COMPACT_ATTEMPTS,
    );
}

#[tokio::test]
async fn rescue_exhausts_when_retry_still_overflows() {
    let llm = PersistentOverflowProvider::new();
    let (deps, id) = overflow_deps(llm.clone(), 5).await;
    let harness = AgentHarness::new(deps);
    assert!(harness
        .run_turn(&id, &mut NoopHarnessCallback)
        .await
        .is_err());
    assert_eq!(llm.call_count(), 1 + MAX_REACTIVE_COMPACT_ATTEMPTS as usize);
    assert_eq!(
        harness.reactive_compact_attempts_for_tests(),
        MAX_REACTIVE_COMPACT_ATTEMPTS
    );
    assert_eq!(
        harness.terminate_reason(),
        TerminateReason::ReactiveCompactExhausted
    );
}

#[tokio::test]
async fn second_overflow_needs_a_second_reduction_and_slot() {
    let llm = OverflowTwiceThenTextProvider::new("recovered");
    let (deps, id) = overflow_deps(llm.clone(), 3).await;
    let harness = AgentHarness::new(deps);
    assert_eq!(
        harness
            .run_turn(&id, &mut NoopHarnessCallback)
            .await
            .unwrap(),
        TurnState::Done
    );
    assert_eq!(llm.call_count(), 3);
    assert_eq!(harness.reactive_compact_attempts_for_tests(), 2);
    assert_eq!(harness.terminate_reason(), TerminateReason::Completed);
}

#[tokio::test]
async fn no_budget_or_no_reduction_never_resends_the_same_request() {
    for budget in [true, false] {
        let llm = RecoverableOverflowProvider::new("must not be called again");
        let (mut deps, id) = overflow_deps(llm.clone(), usize::from(!budget)).await;
        if !budget {
            deps.context_budget = None;
        }
        let harness = AgentHarness::new(deps);
        assert!(harness
            .run_turn(&id, &mut NoopHarnessCallback)
            .await
            .is_err());
        assert_eq!(llm.call_count(), 1);
        assert_eq!(
            harness.terminate_reason(),
            TerminateReason::ReactiveCompactExhausted
        );
    }
}

#[tokio::test]
async fn still_overflow_response_is_accounted_before_being_discarded() {
    let llm = BilledStillOverflowProvider::new();
    let (deps, id) = overflow_deps(llm.clone(), 1).await;
    let harness = AgentHarness::new(deps);
    assert!(harness
        .run_turn(&id, &mut NoopHarnessCallback)
        .await
        .is_err());
    assert_eq!(llm.call_count(), 2);
    assert_eq!(
        harness.terminate_reason(),
        TerminateReason::ReactiveCompactExhausted,
    );
    assert_eq!(
        harness.total_tokens(),
        BilledStillOverflowProvider::BILLED_TOKENS,
        "the discarded still-overflow response was billed; its tokens must be in the run total",
    );
    assert_eq!(
        harness.token_breakdown().total(),
        BilledStillOverflowProvider::BILLED_TOKENS,
        "the per-component breakdown must agree with total_tokens()",
    );
}

/// Unrelated provider errors (anything classifier does not tag as
/// `CompactAndRetry`) must bypass the rescue helper entirely: no
/// compactor invocation, no counter advance, no terminate-reason
/// stamping. The error propagates as `HarnessError::Llm` exactly as
/// before this Phase A wiring existed.
#[tokio::test]
async fn non_overflow_errors_bypass_rescue() {
    let session = MockSession::new(vec![turn_started_event(), user_message_event("hi")]);
    let llm = UnrelatedFailureProvider::new();
    let deps = build_deps(session.clone(), llm.clone(), Some(stub_compactor()));
    let harness = AgentHarness::new(deps);

    let result = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await;

    assert!(result.is_err());
    assert_eq!(llm.call_count(), 1, "no retry for non-overflow errors");
    assert_eq!(
        harness.reactive_compact_attempts_for_tests(),
        0,
        "non-CompactAndRetry verdict must NOT consume a rescue slot",
    );
    // Terminate reason stays at default `Completed` — the rescue helper
    // doesn't touch it on the pass-through path.
    assert_eq!(harness.terminate_reason(), TerminateReason::Completed);
}

// ---------------------------------------------------------------------------
// End-to-end never-break regression (the user's original bug). Distinct from
// the reactive rescue tests above: this exercises the PROACTIVE path — a
// reloaded near-full session that is critical on turn 0 must compact-to-fit and
// continue, never hard-stopping on ContextBudgetExhausted / ReactiveCompactExhausted.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn required_rows_and_paging_notice_must_fit_before_calling_the_provider() {
    let llm = PlainTextProvider::new("must not be issued");
    let (mut deps, id) = overflow_deps(llm.clone(), 1).await;
    let config = ContextBudgetConfig {
        token_budget: 100,
        ..near_full_budget_config()
    };
    deps.context_budget = Some(Arc::new(Mutex::new(ContextBudget::new(&config))));
    let harness = AgentHarness::new(deps);
    let result = harness.run_turn(&id, &mut NoopHarnessCallback).await;
    assert!(matches!(result, Err(e) if e.to_string().contains("session_decompress")));
    assert_eq!(llm.call_count(), 0);
}

/// Reloading a near-full conversation and typing one more message must CONTINUE
/// to a normal answer, not brick the session. A large seeded history + a small
/// budget makes turn 0 critically over budget → `before_turn` returns
/// `CompactToFit` → the harness selects a whole-exchange window for the LLM,
/// which answers cleanly. Neither the proactive (`ContextBudgetExhausted`) nor
/// the reactive (`ReactiveCompactExhausted`) hard-stop may fire.
#[tokio::test]
async fn reloaded_near_full_session_continues_not_bricked() {
    // Seed a realistic near-full history: alternating user/assistant turns whose
    // combined length (~850 chars ≈ 850 tokens at ratio 1.0) dwarfs the 400-token
    // budget, so turn 0 is critical.
    let mut events = vec![turn_started_event()];
    for i in 0..6 {
        events.push(user_message_event(&format!(
            "earlier user turn {i}: a chunk of prior conversation text padding the window"
        )));
        events.push(assistant_message_event(&format!(
            "earlier assistant turn {i}: a chunk of prior reply text padding the window"
        )));
    }
    // The freshly-typed message on the reloaded session.
    events.push(user_message_event("open the html"));
    let (session, id) = super::stability::fresh_session("near-full").await;
    for event in events {
        session.emit_event(&id, event).await.unwrap();
    }

    let llm = PlainTextProvider::new("here is the opened html");
    let mut deps = build_deps(session.clone(), llm.clone(), None);
    // Budget wired so turn 0 is critical and the proactive window runs.
    deps.context_budget = Some(Arc::new(Mutex::new(ContextBudget::new(
        &near_full_budget_config(),
    ))));
    let harness = AgentHarness::new(deps);

    let state = harness
        .run_turn(&id, &mut NoopHarnessCallback)
        .await
        .expect("a reloaded near-full session must continue, not error out");

    assert_eq!(state, TurnState::Done);
    // Never-break: neither hard-stop reason may be stamped.
    let reason = harness.terminate_reason();
    assert_ne!(
        reason,
        TerminateReason::ContextBudgetExhausted,
        "a full context window must not hard-stop the run (proactive P1)",
    );
    assert_ne!(
        reason,
        TerminateReason::ReactiveCompactExhausted,
        "a full context window must not hard-stop the run (reactive P2)",
    );
    assert!(
        llm.call_count() >= 1,
        "the harness must compact and still issue the LLM request",
    );
    // The user gets a real, non-empty answer.
    let recorded = session
        .get_events(&id, None, None)
        .await
        .expect("get_events");
    let answered = recorded.iter().any(|r| {
        matches!(&r.event,
            SessionEvent::AssistantMessage { content, .. } if content.text == "here is the opened html")
    });
    assert!(
        answered,
        "the run must persist the model's non-empty final text; got: {recorded:#?}",
    );
}

#[tokio::test]
async fn repeated_silent_overflow_cannot_escape_into_empty_or_resume_retries() {
    let llm = SilentTruncatedOverflowProvider::new(250_000, usize::MAX, "unused");
    let (deps, id) = overflow_deps(llm.clone(), 5).await;
    let harness = AgentHarness::new(deps);
    assert!(harness
        .run_turn(&id, &mut NoopHarnessCallback)
        .await
        .is_err());
    assert_eq!(llm.call_count(), 1 + MAX_REACTIVE_COMPACT_ATTEMPTS as usize);
    assert_eq!(harness.total_tokens(), 250_000 * llm.call_count() as u64);
    assert_eq!(
        harness.terminate_reason(),
        TerminateReason::ReactiveCompactExhausted
    );
}

/// Provider emulating the z.ai / MiMo silent-overflow shape: the first
/// `silent_calls` calls return `stop_reason == MaxTokens` with no content and
/// a usage report whose prompt alone is `prompt_tokens`; after that, clean
/// text. `usize::MAX` = never recovers on its own.
struct SilentTruncatedOverflowProvider {
    calls: AtomicUsize,
    prompt_tokens: u32,
    silent_calls: usize,
    success_text: String,
}

impl SilentTruncatedOverflowProvider {
    fn new(prompt_tokens: u32, silent_calls: usize, success_text: &str) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            prompt_tokens,
            silent_calls,
            success_text: success_text.to_string(),
        })
    }
    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl AiProvider for SilentTruncatedOverflowProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        let success = self.success_text.clone();
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n < self.silent_calls {
                Ok(ProviderResponse {
                    stop_reason: crate::providers::adapter::StopReason::MaxTokens,
                    usage: Some(crate::providers::adapter::TokenUsage {
                        input_tokens: self.prompt_tokens,
                        ..Default::default()
                    }),
                    ..Default::default()
                })
            } else {
                Ok(ProviderResponse::text_only(success))
            }
        })
    }
    fn name(&self) -> &str {
        "silent_truncated_overflow"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

/// Provider returning `MaxTokens` WITH partial text and a full-window prompt:
/// the genuine output-cap shape 3b exists for. The guard must NOT fire on it.
struct GenuineOutputCapProvider {
    calls: AtomicUsize,
    prompt_tokens: u32,
}

impl GenuineOutputCapProvider {
    fn new(prompt_tokens: u32) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            prompt_tokens,
        })
    }
    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl AiProvider for GenuineOutputCapProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ProviderResponse {
                stop_reason: crate::providers::adapter::StopReason::MaxTokens,
                usage: Some(crate::providers::adapter::TokenUsage {
                    input_tokens: self.prompt_tokens,
                    output_tokens: 500,
                    ..Default::default()
                }),
                ..ProviderResponse::text_only("partial answer chunk".to_string())
            })
        })
    }
    fn name(&self) -> &str {
        "genuine_output_cap"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

#[tokio::test]
async fn silent_truncated_overflow_routes_to_reactive_compaction() {
    let llm = SilentTruncatedOverflowProvider::new(250_000, 1, "rescued from silent overflow");
    let (deps, id) = overflow_deps(llm.clone(), 1).await;
    let harness = AgentHarness::new(deps);
    assert_eq!(
        harness
            .run_turn(&id, &mut NoopHarnessCallback)
            .await
            .unwrap(),
        TurnState::Done
    );
    assert_eq!(llm.call_count(), 2);
    assert_eq!(harness.reactive_compact_attempts_for_tests(), 1);
    // The truncated first call billed the full 250k prompt; it was discarded
    // by the rescue, so its tokens must be in the run total.
    assert!(
        harness.total_tokens() >= 250_000,
        "the discarded silent-overflow call was billed; got {}",
        harness.total_tokens(),
    );
}

/// Negative control: the same MaxTokens + zero-output shape with a prompt
/// BELOW the budget is not a context overflow — the guard stays silent, no
/// rescue slot is consumed, and the legacy empty/nudge retry cadence runs
/// unchanged (1 primary + 2 empty retries + 3 resume-nudge retries = 6).
#[tokio::test]
async fn guard_stays_silent_when_prompt_is_below_budget() {
    let session = MockSession::new(vec![turn_started_event(), user_message_event("hi")]);
    let llm = SilentTruncatedOverflowProvider::new(1_000, usize::MAX, "never");
    let mut deps = build_deps(session.clone(), llm.clone(), Some(stub_compactor()));
    deps.context_budget = Some(Arc::new(Mutex::new(ContextBudget::new(&budget_config()))));
    let harness = AgentHarness::new(deps);

    let _ = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await;

    assert_eq!(
        harness.reactive_compact_attempts_for_tests(),
        0,
        "a sub-budget prompt must NOT consume a rescue slot",
    );
    assert_eq!(
        llm.call_count(),
        6,
        "legacy cadence untouched: 1 primary + 2 empty retries + 3 resume nudges",
    );
}

/// Negative control: `MaxTokens` WITH partial text is the genuine output-cap
/// case — even with a full-window prompt, the resume-nudge loop (not
/// compaction) is the right recovery. The guard must not fire.
#[tokio::test]
async fn guard_stays_silent_for_genuine_output_cap_with_partial_text() {
    let session = MockSession::new(vec![
        turn_started_event(),
        user_message_event("write a very long essay"),
    ]);
    let llm = GenuineOutputCapProvider::new(250_000);
    let mut deps = build_deps(session.clone(), llm.clone(), Some(stub_compactor()));
    deps.context_budget = Some(Arc::new(Mutex::new(ContextBudget::new(&budget_config()))));
    let harness = AgentHarness::new(deps);

    let _ = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await;

    assert_eq!(
        harness.reactive_compact_attempts_for_tests(),
        0,
        "partial text = genuine output cap; compaction must NOT fire",
    );
    assert_eq!(
        llm.call_count(),
        4,
        "1 primary + 3 resume-nudge retries, no empty retries (text is non-empty)",
    );
}
