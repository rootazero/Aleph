//! Think phase — single-turn LLM call with guardrails, budget checks, and verifier dispatch.

use crate::sync_primitives::Ordering;
use tokio_util::sync::CancellationToken;

use super::AgentHarness;
use crate::context::budget::pressure::estimate_tokens_aware;
use crate::context::compact::rescue::{self, RescueCx, RescueHost};
use crate::guardrails::SessionInputScreen;
use crate::harness::callback::HarnessCallback;
use crate::harness::trait_def::{HarnessError, TurnStep};
use crate::providers::adapter::{NativeToolCall, ProviderResponse, RequestPayload, StopReason};
use crate::providers::message::UnifiedMessage;
use crate::session::events::{EventSeq, SessionEvent, SessionEventRecord, TurnId};
use crate::session::service::SessionId;
use crate::thinker::nudges::{
    compact_growth_nudge, MAX_OUTPUT_TOKENS_RESUME_NUDGE, MAX_STEPS_HINT,
};
use crate::tools::text_tool_call::{visible_tool_text, ToolTextPreview};
use crate::verification::{
    hash_tool_args, ToolCallSummary, TurnVerifyContext, VerifierVerdict, STOP_REASON_END_TURN,
    TOOL_HISTORY_WINDOW,
};

/// Bridges a borrowed [`HarnessCallback`] into the provider layer's
/// [`crate::providers::DeltaSink`] observer, so live token deltas reach the
/// callback as the provider streams them.
///
/// The callback method is `&mut self` while the sink method is `&self`, so the
/// borrow is held behind a `std::sync::Mutex` for interior mutability. The lock
/// is effectively uncontended: the provider drives one delta at a time on a
/// single task. Only text and thinking deltas are forwarded for live preview —
/// tool-call and bookkeeping deltas are folded by the provider's
/// `DeltaCollector` and surface through the assembled `ProviderResponse`.
struct CallbackSink<'c> {
    state: crate::sync_primitives::Mutex<CallbackSinkState<'c>>,
}

struct CallbackSinkState<'c> {
    callback: &'c mut dyn HarnessCallback,
    text: ToolTextPreview,
    reasoning: ToolTextPreview,
}

impl<'c> CallbackSink<'c> {
    fn new(callback: &'c mut dyn HarnessCallback) -> Self {
        Self {
            state: crate::sync_primitives::Mutex::new(CallbackSinkState {
                callback,
                text: ToolTextPreview::default(),
                reasoning: ToolTextPreview::default(),
            }),
        }
    }

    fn finish_reasoning(&self, response: &ProviderResponse) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let sent = state.reasoning.emitted();
        if let Some(rest) = response
            .thinking
            .as_deref()
            .filter(|thinking| visible_tool_text(thinking) == *thinking)
            .and_then(|thinking| thinking.get(sent..))
            .filter(|rest| !rest.is_empty())
        {
            state.callback.on_reasoning(rest);
        }
    }

    fn emitted_text_bytes(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .text
            .emitted()
    }
}

#[async_trait::async_trait]
impl crate::providers::DeltaSink for CallbackSink<'_> {
    async fn on_delta(&self, delta: &crate::providers::ProviderDelta) {
        // Poison-safe (P7): recover the guard rather than panicking — a delta
        // preview is never worth aborting the turn.
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match delta {
            crate::providers::ProviderDelta::TextDelta(t) => {
                let visible = state.text.push(t);
                if !visible.is_empty() {
                    state.callback.on_delta(&visible);
                }
            }
            crate::providers::ProviderDelta::ThinkingDelta(t) => {
                let visible = state.reasoning.push(t);
                if !visible.is_empty() {
                    state.callback.on_reasoning(&visible);
                }
            }
            _ => {}
        }
    }
}

fn discard_protected_reasoning(response: &mut ProviderResponse) {
    if response
        .thinking
        .as_deref()
        .is_some_and(|thinking| visible_tool_text(thinking) != thinking)
    {
        // A modified thinking block cannot carry the provider's signature.
        response.thinking = None;
        response.thinking_signature = None;
    }
}

/// Maximum re-issues of the LLM call when the provider returns a response
/// with no text, no `tool_calls` and no thinking. A small bound — an empty
/// response is usually transient; persistent emptiness is a broken
/// endpoint that more retries will not fix.
const EMPTY_RESPONSE_RETRIES: u32 = 2;

/// Maximum re-issues of the LLM call when the provider hits
/// `max_output_tokens` mid-stream. Mirrors claude-code's
/// `MAX_OUTPUT_TOKENS_RECOVERY_LIMIT` (query.ts:164). The retry appends
/// the partial assistant output and a "resume directly" nudge so the
/// model continues mid-thought rather than restarting.
pub(crate) const MAX_OUTPUT_TOKENS_RECOVERY_LIMIT: u32 = 3;

/// Why a grace turn is being fired. Selects the nudge text; otherwise
/// the call path is identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GraceReason {
    /// `max_iterations` cap reached in the outer loop.
    MaxIterations,
    /// Per-model `steer_max` cap reached — model kept finishing with steps left.
    VerifierVeto,
    /// `consecutive_failure_cap` reached — repeated total-failure turns.
    ConsecutiveFailureCap,
    /// `ToolLoopVerifier` halted an unproductive tool-call loop — salvage a
    /// deliverable from what was already gathered instead of cold-terminating.
    ToolLoopHalt,
    /// Per-turn / stall timeout tripped — salvage a partial deliverable under a
    /// dedicated short budget instead of cold-terminating on a hung step.
    Timeout,
}

impl GraceReason {
    const fn nudge(self) -> &'static str {
        match self {
            Self::MaxIterations => crate::thinker::nudges::GRACE_NUDGE_MAX_ITERATIONS,
            Self::VerifierVeto => crate::thinker::nudges::GRACE_NUDGE_VERIFIER_VETO,
            Self::ConsecutiveFailureCap => crate::thinker::nudges::GRACE_NUDGE_FAILURE_CAP,
            Self::ToolLoopHalt => crate::thinker::nudges::GRACE_NUDGE_TOOL_LOOP_HALT,
            Self::Timeout => crate::thinker::nudges::GRACE_NUDGE_TIMEOUT,
        }
    }
}

/// True when a provider response carries no usable content at all — no
/// text, no `tool_calls` and no thinking. This is a provider failure mode
/// (degraded endpoint, context degradation), not a legitimate terminal
/// turn, and must not be reported to the user as a clean completion.
fn is_empty_response(response: &ProviderResponse) -> bool {
    response.text.as_deref().unwrap_or("").trim().is_empty()
        && response.tool_calls.is_empty()
        && response.thinking.as_deref().unwrap_or("").trim().is_empty()
}

/// True iff the most recent `AssistantMessage` in `events` already carries
/// displayable text. When false, the budget short-circuit will inject one
/// grace turn so the user gets a terminal text response instead of a
/// mid-thought hang.
///
/// Returns `false` when there is no `AssistantMessage` yet (budget tripped
/// on the very first turn) — that path also deserves a grace turn.
fn last_assistant_has_text(events: &[SessionEventRecord]) -> bool {
    events
        .iter()
        .rev()
        .find_map(|r| match &r.event {
            SessionEvent::AssistantMessage { content, .. } => Some(!content.text.trim().is_empty()),
            _ => None,
        })
        .unwrap_or(false)
}

/// The most recent fold record's **own seq** and its `to_seq` marker, or
/// `None` when the session has never folded. The record's own seq — not
/// `to_seq` — is the cutoff for cross-run growth estimation: the fold batch
/// (summary + markers) is appended to the log AFTER the surviving verbatim
/// tail, so "logged after the fold record" is exactly the conversation that
/// happened after the fold, while the tail (seq in `to_seq..record seq`)
/// was already part of the post-fold prompt and belongs to the baseline.
fn last_fold_event(events: &[SessionEventRecord]) -> Option<(EventSeq, EventSeq)> {
    events.iter().rev().find_map(|r| match &r.event {
        SessionEvent::FoldRecorded { to_seq, .. }
        | SessionEvent::CompactionPerformed { to_seq, .. } => Some((r.seq, *to_seq)),
        _ => None,
    })
}

/// `to_seq` of the most recent fold — a `FoldRecorded`, or a legacy
/// `CompactionPerformed` the fold registry (`context::compact::folds`) would
/// recover — or 0 when the session has never folded. Used by
/// [`GrowthNudgeTracker`] to detect folds that landed between turns without
/// cloning the full log for `list_folds`: the newest fold's `to_seq` is a
/// stable marker, and any fold event changes it. Delegated to [`last_fold_event`].
fn last_fold_to_seq(events: &[SessionEventRecord]) -> EventSeq {
    last_fold_event(events).map_or(0, |(_, to_seq)| to_seq)
}

/// Estimated prompt tokens of the conversation logged after `after_seq` —
/// the growth a resumed run inherited since its session's last fold. Counts
/// the text of the events the prompt projection (`prompt::build_prompt`)
/// renders: user/assistant text and thinking, system messages, tool results
/// and errors, scored by the same density-aware estimator the pressure
/// gauge uses. Rich blocks (images, `tool_use` JSON) and fixed scaffolding
/// (wrappers, interruption notes) are NOT counted, so the estimate runs
/// low; a low growth estimate seeds the cross-run baseline HIGH, which
/// delays the resumed run's first nudge — the safe direction (a late
/// reminder, never an early nag).
fn estimate_prompt_tokens_after_seq(
    events: &[SessionEventRecord],
    after_seq: EventSeq,
    ratio: f64,
) -> u64 {
    let mut text = String::new();
    for record in events.iter().filter(|r| r.seq > after_seq) {
        match &record.event {
            SessionEvent::UserMessage { content, .. }
            | SessionEvent::AssistantMessage { content, .. } => {
                text.push_str(&content.text);
                if let Some(thinking) = &content.thinking {
                    text.push_str(thinking);
                }
            }
            SessionEvent::SystemMessage { content, .. } => text.push_str(content),
            SessionEvent::ToolResult { output, .. } => match &output.value {
                serde_json::Value::String(s) => text.push_str(s),
                other => text.push_str(&other.to_string()),
            },
            SessionEvent::ToolError { error, .. } => text.push_str(error),
            _ => {}
        }
    }
    estimate_tokens_aware(&text, ratio) as u64
}

// ---------------------------------------------------------------------------
// Growth-step fold nudge (Context Fabric, spec 2026-10-01 §1d)
// ---------------------------------------------------------------------------

/// Run-scoped accountant for the growth-step fold nudge.
///
/// Fires the nudge when the prompt has grown by at least `threshold` (the
/// `fold_nudge_growth_tokens` budget config, defaulting to
/// [`crate::thinker::nudges::FOLD_NUDGE_GROWTH_TOKENS`]) since the baseline,
/// where the baseline is:
/// the prompt size at run start, the size observed right after the last
/// fold (folds reset the clock — a compaction just freed the budget), or
/// the size at the last fired nudge (one nudge per growth step — the model
/// may legitimately decide the recent turns must stay verbatim, and nagging
/// every turn after that is spam).
///
/// **Cross-run accounting.** The harness is per-run, so without help a
/// fresh run would restart the ledger at the current prompt size and lose
/// the growth earlier runs accumulated after the session's last fold — on
/// every resumed session the nudge would arrive up to a full interval late.
/// When the session already carries a fold record, think.rs instead seeds
/// the baseline from the estimated post-fold prompt size (see
/// [`GrowthNudgeTracker::seed_cross_run`]), continuing the ledger across
/// runs. A session with no fold history behaves exactly as before: the
/// first observation of the run is the baseline.
///
/// Suppressed while `breaker_engaged` — the compaction circuit breaker is
/// counting consecutive ineffective compactions, so folding has just proven
/// useless and urging it anyway would contradict the breaker. Suppression
/// does NOT rebase: growth accumulates silently and a single nudge fires when
/// the breaker clears, rather than the threshold restarting from that moment.
///
/// `last_fold_to_seq` acts as the fold marker: when it changes, a fold landed
/// since the previous observation (manual, emergency, or trigger-style) and
/// the baseline is rebased to the current (post-fold, smaller) prompt size.
pub(crate) struct GrowthNudgeTracker {
    /// Prompt size at the last baseline-setting event (run start, last fold,
    /// last fired nudge, or the cross-run seed). `None` until the first
    /// observation (or a seed) sets it.
    baseline: Option<u64>,
    /// Fold marker seen at the last observation.
    last_fold_marker: EventSeq,
}

impl GrowthNudgeTracker {
    pub(crate) fn new() -> Self {
        Self {
            baseline: None,
            last_fold_marker: 0,
        }
    }

    /// True until any baseline exists — the gate think.rs uses to attempt a
    /// cross-run seed exactly once (the seed needs a log walk, so the check
    /// must not be folded into the seeding call itself).
    pub(crate) fn is_unseeded(&self) -> bool {
        self.baseline.is_none()
    }

    /// Seed the ledger for a run resuming a session that folded before this
    /// run started: `post_fold_tokens` is the estimated prompt size right
    /// after the last fold, `fold_marker` that fold's `to_seq`. No-op when
    /// the baseline is already set — this is strictly a resume mechanism; a
    /// fold landing in-run rebases through `consider` as usual.
    ///
    /// The estimate is approximate by construction (think.rs derives it from
    /// the events logged after the fold record), and the estimator
    /// deliberately undercounts — so the seed errs HIGH and the resumed
    /// run's first nudge arrives late rather than early. Late is the safe
    /// direction: the nudge is an advisory, and an early advisory on a fresh
    /// run reads as nagging.
    pub(crate) fn seed_cross_run(&mut self, post_fold_tokens: u64, fold_marker: EventSeq) {
        if self.baseline.is_none() {
            self.baseline = Some(post_fold_tokens);
            self.last_fold_marker = fold_marker;
        }
    }

    /// Consider firing the growth nudge for this turn. `used_tokens` is the
    /// current projected prompt size, `last_fold_to_seq` the session's latest
    /// fold boundary (0 = never folded), `breaker_engaged` whether the
    /// compaction circuit breaker counts ineffective compactions, `threshold`
    /// the growth step that earns a nudge (`ContextBudgetConfig::
    /// fold_nudge_growth_tokens`).
    pub(crate) fn consider(
        &mut self,
        used_tokens: u64,
        last_fold_to_seq: EventSeq,
        breaker_engaged: bool,
        threshold: u64,
    ) -> Option<String> {
        // A fold landed since the last observation: rebase onto the post-fold
        // size before measuring growth.
        if last_fold_to_seq != self.last_fold_marker {
            self.last_fold_marker = last_fold_to_seq;
            self.baseline = Some(used_tokens);
        }
        let baseline = match self.baseline {
            Some(b) => b,
            None => {
                // First observation sets the baseline, never fires.
                self.baseline = Some(used_tokens);
                return None;
            }
        };
        let grown = used_tokens.saturating_sub(baseline);
        if grown < threshold || breaker_engaged {
            return None;
        }
        // Fired: rebase so the next nudge needs a full new growth step.
        self.baseline = Some(used_tokens);
        Some(compact_growth_nudge(grown, threshold))
    }
}

/// Whether the harness may forward live token deltas this turn.
///
/// Streaming requires an HTTP provider seam (`has_http_seam`) and the absence
/// of an *output* guardrail. Only the output guardrail rewrites or blocks the
/// FINAL assembled text, and that verdict cannot be un-emitted once deltas have
/// streamed — so a registry carrying ≥1 output guardrail must keep the one-shot
/// emit. Input- and tool-call-only registries have a no-op output stage
/// (`GuardrailRegistry::evaluate_output` short-circuits to `Allow` on an empty
/// output vec), so they stream normally.
///
/// `output_count()` reads the build-time output vec, which is never mutated, so
/// the gate is stable against the `disable_all` runtime kill-switch: a registry
/// configured with output guardrails stays conservatively non-streaming even
/// while temporarily disabled. Pure mechanical capability check (R10): no
/// policy, no reasoning, no per-turn state.
fn may_stream_deltas(
    guardrails: Option<&crate::guardrails::GuardrailRegistry>,
    has_http_seam: bool,
) -> bool {
    let output_guarded = guardrails.is_some_and(|g| g.output_count() > 0);
    has_http_seam && !output_guarded
}

/// Estimate the token cost of the tool schema sent to the provider.
///
/// Mirrors the wire shape — name + description + JSON-serialized parameters —
/// so the context-budget sensor accounts for the per-request overhead the tool
/// definitions add on top of the conversation messages. Pure arithmetic
/// scaffolding (R10): no reasoning, no decision.
fn estimate_tool_schema_tokens(
    tools: &[crate::tool_metadata::ToolDefinition],
    ratio: f64,
) -> usize {
    use crate::memory::session_compactor::context_window::estimate_tokens;
    tools
        .iter()
        .map(|t| {
            estimate_tokens(&t.name, ratio)
                + estimate_tokens(&t.description, ratio)
                + estimate_tokens(&t.parameters.to_string(), ratio)
        })
        .sum()
}

/// Build a fresh `RequestPayload` borrowing the current message vec, system
/// prompt, and tool schema. Extracted to a free function (was a stack-local
/// closure capturing `&messages`) so the reactive-compaction rescue can take
/// `&mut messages` between consecutive LLM calls without NLL conflicts. The
/// returned payload's references stay alive only for the duration of the
/// awaited `.process()` call; once dropped, `messages` is freely mutable
/// again.
fn build_request_payload<'a>(
    system_prompt: Option<&'a str>,
    system_blocks: Option<&'a [crate::thinker::prompt_builder::SystemPromptPart]>,
    messages: &'a [UnifiedMessage],
    tools_ref: Option<&'a [crate::tool_metadata::ToolDefinition]>,
    session_id: &SessionId,
) -> RequestPayload<'a> {
    // Carry the session id as provider metadata: cost metering keys on it for
    // per-session attribution; OpenAI adapters use it only as the fallback
    // `prompt_cache_key` (openai_common::prompt_cache content-addresses).
    let mut metadata = std::collections::HashMap::with_capacity(1);
    metadata.insert("session_id".to_string(), session_id.to_string());
    RequestPayload::new(messages)
        .with_system(system_prompt)
        .with_system_blocks(system_blocks)
        .with_tools(tools_ref)
        .with_metadata(Some(metadata))
}

/// Plain-text tool-call promotion (openclaw `tool-call-repair` parity).
///
/// Weaker / proxied models sometimes emit a tool call as assistant **text**
/// (`<tool_call>{…}</tool_call>` or `<function=…>…</function>`) instead of a
/// provider-native function-call block. Left alone the harness reads
/// `tool_calls == []`, treats the turn as a clean finish, and the agent loop
/// stalls one step short of acting. This rewrites such text into structured
/// `NativeToolCall`s so the existing Act path dispatches them normally.
///
/// Runs only when the provider returned **no** native calls — a model that used
/// the native channel is never second-guessed. Promotion is all-or-nothing and
/// gated on tool-name resolution (see [`crate::tools::text_tool_call`]), so it
/// cannot misfire on prose. Mutates `response` in place and returns the number
/// of calls promoted (0 = untouched).
///
/// R10-safe: pure mechanical text→struct rewrite, no intent classification and
/// no policy — the model already decided to call the tool; this only repairs
/// the wire encoding the provider failed to structure.
fn promote_text_tool_calls(
    response: &mut ProviderResponse,
    tools: &[crate::tool_metadata::ToolDefinition],
) -> usize {
    if !response.tool_calls.is_empty() || tools.is_empty() {
        return 0;
    }
    let Some(text) = response.text.as_deref().filter(|t| !t.is_empty()) else {
        return 0;
    };
    let allowed: std::collections::HashSet<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    let Some(promotion) =
        crate::tools::text_tool_call::promote_plain_text_tool_calls(text, &allowed)
    else {
        return 0;
    };

    // Per-promotion nonce keeps ids unique across turns. A bare `promoted_{i}`
    // repeats every promoting turn, and `build_prompt`'s orphan check matches
    // results by call_id anywhere later in the log — a later turn's
    // `promoted_0` result would mark an earlier turn's identically-named
    // orphan as resolved, replaying an unpaired tool_use the provider rejects.
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let promoted: Vec<NativeToolCall> = promotion
        .calls
        .into_iter()
        .enumerate()
        .map(|(i, c)| NativeToolCall {
            id: format!("promoted_{i}_{nonce}"),
            arguments: crate::builtin_tools::bash_jsonl::project_arguments(&c.name, &c.arguments)
                .unwrap_or(c.arguments),
            name: c.name,
            thought_signature: None,
        })
        .collect();
    let count = promoted.len();
    response.tool_calls = promoted;
    // The promoted markup must not also surface as assistant prose; keep only
    // the residual text the model wrote around the call.
    response.text = if promotion.residual_text.is_empty() {
        None
    } else {
        Some(promotion.residual_text)
    };
    response.stop_reason = StopReason::ToolUse;
    count
}

/// The `ToolError` that closes call `call_id`, which will never run.
fn unexecuted_tool_error(turn_id: TurnId, call_id: &str, reason: &str) -> SessionEvent {
    SessionEvent::ToolError {
        turn_id,
        call_id: call_id.to_owned(),
        error: format!("call not executed — {reason}"),
        delivery_unavailable: false,
        at: crate::session::events::now_ms(),
    }
}

/// The response that survived `AgentHarness::call_model`, with what its
/// recovery left behind for the rest of the turn.
struct ModelReply {
    response: ProviderResponse,
    /// Leading bytes of the reply already sent live as stream deltas.
    streamed_bytes: usize,
    /// Partial text from `max_output_tokens` resumes, prepended to the reply.
    carried: String,
    max_tokens_retries: u32,
}

impl AgentHarness {
    /// Fold a single provider response's billed tokens into the run totals.
    ///
    /// Used for *intermediate* responses that never reach the once-per-turn
    /// accounting at the end of `run_turn_internal`. **Every** discard point
    /// must account before dropping: the empty-response loop, the
    /// `max_output_tokens` loop, the grace turn, and — via
    /// [`RescueHost::account_discarded_tokens`] — the reactive rescue's overflow
    /// drain and still-overflow discard (`context::compact::rescue`).
    /// Each discarded call was a real round-trip the provider billed (input
    /// tokens always, plus any partial output on a `max_output_tokens` or
    /// context-window cut), so counting only the final surviving response
    /// silently dropped those tokens from `total_tokens`, the per-component
    /// `token_breakdown`, and every downstream cost / budget consumer
    /// (`total_tokens()` / `token_breakdown()` → `FlowOutcome`). Mirrors the
    /// final accounting
    /// (`turn_token_total` + `accumulate_token_breakdown`) so each call is
    /// counted exactly once — but NOT `AssistantMessage.usage`: a discarded
    /// response never becomes a message, which is why the session's token total
    /// is a superset of the sum of its message rows. R10-safe: pure arithmetic.
    fn account_intermediate_tokens(&self, response: &ProviderResponse) {
        let tokens = super::turn_token_total(&response.usage);
        self.total_tokens.fetch_add(tokens, Ordering::Relaxed);
        self.accumulate_token_breakdown(&response.usage);
    }

    /// Record a response's thinking block for `iteration`, after its text if
    /// any (both `TextEmitted{Final}` producers call this). Blank records nothing.
    fn emit_reasoning(&self, iteration: usize, thinking: Option<&str>) {
        if let Some(text) = thinking.filter(|t| !t.trim().is_empty()) {
            self.emit(|| crate::harness::trace::LoopTraceEvent::ReasoningEmitted {
                iteration,
                text: text.to_string(),
            });
        }
    }

    /// Internal turn execution with pre-computed counters to avoid O(n²)
    /// event-log scans in the outer loop.
    ///
    /// Returns a [`TurnStep`] describing the turn outcome. `split_child` is
    /// `Some(child)` only when a `SplitSession` directive succeeded; `None`
    /// in all other cases.
    pub(crate) async fn run_turn_internal(
        &self,
        session_id: &SessionId,
        callback: &mut dyn HarnessCallback,
        iterations: usize,
        tool_calls_made: usize,
        tool_history: &mut std::collections::VecDeque<ToolCallSummary>,
        parent_cancel: &CancellationToken,
    ) -> Result<TurnStep, HarnessError> {
        self.run_turn_staged(
            session_id,
            callback,
            iterations,
            tool_calls_made,
            tool_history,
            parent_cancel,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_turn_staged(
        &self,
        session_id: &SessionId,
        callback: &mut dyn HarnessCallback,
        iterations: usize,
        tool_calls_made: usize,
        tool_history: &mut std::collections::VecDeque<ToolCallSummary>,
        parent_cancel: &CancellationToken,
        gate: Option<&super::phases::PhaseGate>,
    ) -> Result<TurnStep, HarnessError> {
        // Hold a sleep-inhibit assertion for the duration of this turn so a long
        // Think→Act cycle does not get cut off by macOS idle sleep. Drop happens
        // automatically when this scope exits, releasing the IOPMAssertion.
        let _sleep_guard = self.deps.power.as_ref().and_then(|power| {
            match power.inhibit_sleep("Aleph agent loop") {
                Ok(g) => Some(g),
                Err(e) => {
                    tracing::debug!(target: "power", "sleep inhibitor unavailable: {e}");
                    None
                }
            }
        });

        self.emit(|| crate::harness::trace::LoopTraceEvent::TurnStarted {
            iteration: iterations,
        });

        // 1. Fetch full event log and compute the tail boundary.
        let events = self.deps.session.get_events(session_id, None, None).await?;
        // Record the persisted-log boundary this turn's prompt is built from
        // (seq of the last event the prompt covers), so the outer loop's
        // follow-up check and the consecutive-failure watchdog can tell events
        // that arrived *during* this turn (seq > watermark) from input the
        // prompt already covered — and fetch only that tail. An empty log
        // stores 0, which the consumers treat as the cold "no prompt yet"
        // sentinel (the store assigns seqs from 1). Captured on the raw log
        // before the guardrail's in-memory rewrite, which never mutates the
        // persisted events.
        self.last_prompt_seq
            .store(events.last().map_or(0, |r| r.seq), Ordering::Relaxed);
        let tail_start = super::tail_start_index(&events);

        // 1a. Stage 5a (#9): input guardrail. The registry screens every
        // replayed user message, not just this turn's — `build_prompt` below
        // walks the log from index 0, so rewriting only the tail put the
        // original text back on the wire from turn 2 onwards. Rewrites land on
        // the in-memory clone; the session log keeps the original for audit.
        // Only this turn's own message can `Block` (older ones are redacted
        // instead — see `screen_session_input`).
        let events = match self.deps.guardrails.as_ref() {
            Some(registry) => match registry.screen_session_input(events, tail_start).await {
                SessionInputScreen::Pass(events) => events,
                SessionInputScreen::Blocked(reason) => {
                    callback.on_safety_block(&reason);
                    return Ok(TurnStep::done());
                }
            },
            None => events,
        };

        // 2. Build the LLM request. `build_prompt` has access to the full log
        //    so it can reconstruct the preceding assistant tool_use turn and
        //    resolve tool names for tool_result messages.
        let (mut messages, mut transient_tail) =
            super::prompt::build_prompt_with_transient_tail(&events, tail_start);

        // 2+. Append the per-run recall context (memory retrieval + routing
        //     experience) as a transient trailing user message. Mechanical
        //     placement, no cognition (R10): the bridge rendered the text
        //     pre-loop; the tail position keeps per-query recall bytes out of
        //     the system prompt so they never re-key the conversation-prefix
        //     cache, and puts the recalled facts adjacent to the read head.
        //     Recomputed into the vec fresh each Think, never persisted.
        if let Some(recall) = self.deps.recall_context.as_deref() {
            messages.push(crate::providers::message::UnifiedMessage::user(recall));
            transient_tail += 1;
        }

        // Fetch the cached metadata-form tool schema once (O(1) `Arc::clone` on
        // the steady-state path) and estimate its token cost once — the preflight
        // pressure gate (2a) and the budget check (2b) consume the same value.
        let metadata_tools = self.deps.tools.metadata_schema();
        let system_prompt = self.deps.system_prompt.as_deref().unwrap_or("");
        let budget_tool_tokens = if let Some(budget) = self.deps.context_budget.as_ref() {
            let ratio = budget.lock().await.token_estimate_ratio();
            estimate_tool_schema_tokens(&metadata_tools, ratio)
        } else {
            0
        };

        crate::context::compact::directive::preflight(
            self.deps.context_fabric.as_deref(),
            self.deps.context_budget.as_ref(),
            &mut messages,
            system_prompt,
            budget_tool_tokens,
            transient_tail,
            session_id,
            parent_cancel,
        )
        .await
        .map_err(|e| match e {
            crate::context::fabric::runtime::ContextFabricError::Cancelled => {
                HarnessError::Cancelled
            }
            other => HarnessError::Llm(crate::error::AlephError::other(format!(
                "context fabric preflight failed: {other}"
            ))),
        })?;

        // 2b. Task-10 budget check: evaluate context pressure before issuing
        // the LLM call. The sensor sees the real system prompt and tool-schema
        // overhead, so compaction directives fire on the true context size,
        // not just message tokens.
        let budget_directive = if let Some(budget) = self.deps.context_budget.as_ref() {
            let mut guard = budget.lock().await;
            Some(guard.before_turn(&messages, system_prompt, budget_tool_tokens))
        } else {
            None
        };

        // 2c. Apply the compaction directive (CompactAndContinue / CompactToFit /
        // SplitSession) via the context layer's single dispatch entry. Mechanical
        // delegation (R10): all compaction policy lives in `context::compact`.
        if let Some(directive) = budget_directive.as_ref() {
            match crate::context::compact::directive::apply_budget_directive(
                directive,
                self.deps.context_compactor.as_deref(),
                self.deps.context_fabric.as_deref(),
                self.deps.context_budget.as_ref(),
                self.deps.session_epoch_registrar.as_ref(),
                self.deps.session.as_ref(),
                session_id,
                &mut messages,
                &events,
                tail_start,
                system_prompt,
                budget_tool_tokens,
                transient_tail,
                parent_cancel,
            )
            .await
            {
                crate::context::compact::directive::DirectiveOutcome::Cancelled => {
                    return Err(HarnessError::Cancelled)
                }
                crate::context::compact::directive::DirectiveOutcome::SplitTo(child) => {
                    return Ok(TurnStep {
                        split_child: Some(child),
                        ..TurnStep::cont(0)
                    });
                }
                crate::context::compact::directive::DirectiveOutcome::FellThrough => {}
            }
        }

        // 2d-G1. Last-step soft hint (opencode parity). When the iteration
        // cap is set AND this is the LAST allowed turn, append a synthetic
        // `<system-reminder>` user message warning the model to respond with
        // text only. Saves the post-hoc C1 grace-turn LLM round-trip in the
        // common case; C1 remains as fail-safe if the model still emits a
        // tool_use. R10-safe: static text, no reasoning, no policy.
        // `transient_tail` is bumped with the push so it keeps describing this
        // vector — the rescue below compacts the same list.
        let hint_cap = self.deps.max_iterations.filter(|cap| *cap > 0);
        if hint_cap.is_some_and(|cap| iterations.saturating_add(1) >= cap) {
            messages.push(UnifiedMessage::user(MAX_STEPS_HINT));
            transient_tail += 1;
            tracing::debug!(iterations, ?hint_cap, "max-steps hint injected (G1)");
        }

        // 2d-G2. Growth-step fold nudge (Context Fabric §1d). When the prompt
        // has grown by the configured `fold_nudge_growth_tokens` since the
        // last fold (or run start), ask the model to fold the conversation
        // itself via `session_compact`, before pressure forces an emergency
        // compaction it cannot steer. A run resuming an already-folded
        // session first seeds the baseline from the estimated post-fold
        // size, so growth earned by earlier runs counts toward this run's
        // first nudge. Injected into the transient tail only — never emitted
        // to the session log, and outside every cache breakpoint (the nudge
        // is classified synthetic, so the cache layer never places a
        // breakpoint on it). Suppressed while the circuit breaker counts
        // ineffective compactions: urging a fold that just proved useless is
        // pure nagging. `peek_pressure` is a read-only snapshot, so this
        // never perturbs the budget state machine (before_turn owns
        // mutation).
        if let Some(budget) = self.deps.context_budget.as_ref() {
            let nudge = {
                let guard = budget.lock().await;
                let used_tokens = guard
                    .peek_pressure(&messages, system_prompt, budget_tool_tokens)
                    .used_tokens as u64;
                let breaker_engaged = guard.ineffective_compaction_streak() > 0;
                let threshold = guard.fold_nudge_growth_tokens();
                let ratio = guard.token_estimate_ratio();
                drop(guard);
                let mut tracker = self
                    .fold_nudge_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                // Cross-run resume: with a fold already on record, continue
                // the ledger from the estimated post-fold size instead of
                // restarting at the current prompt size.
                if tracker.is_unseeded() {
                    if let Some((fold_seq, to_seq)) = last_fold_event(&events) {
                        let growth = estimate_prompt_tokens_after_seq(&events, fold_seq, ratio);
                        tracker.seed_cross_run(used_tokens.saturating_sub(growth), to_seq);
                    }
                }
                tracker.consider(
                    used_tokens,
                    last_fold_to_seq(&events),
                    breaker_engaged,
                    threshold,
                )
            };
            if let Some(nudge) = nudge {
                messages.push(UnifiedMessage::user(nudge));
                transient_tail += 1;
                tracing::debug!("fold-growth nudge injected (G2)");
            }
        }

        self.emit(|| crate::harness::trace::LoopTraceEvent::TurnStateEntered {
            iteration: iterations,
            state: crate::harness::trace::LoopTraceState::Think,
        });

        // Keep native prompt state local until the worker admits the model phase.
        if let Some(gate) = gate {
            gate.wait(super::phases::TurnPhase::Model, parent_cancel)
                .await?;
        }
        // 3. Call the LLM, racing against cancel + turn-timeout. Provider-tier
        // failover — the ordered chain, model-level fallback, and the circuit
        // breaker — lives inside `deps.llm` itself (`providers::FailoverProvider`),
        // so the harness simply propagates whatever error survives it.
        let started = std::time::Instant::now();
        // Data seam for the reactive-compaction rescue (`context::compact::rescue`).
        // Built AFTER `started` so the rescue's retries race the SAME turn budget
        // as the primary call rather than a fresh one. Cache invalidation of
        // the tool schema is owned by `ToolService` impls; see `to_metadata_form`.
        let rescue_cx = RescueCx {
            session_id,
            system_prompt,
            tools: (!metadata_tools.is_empty()).then(|| metadata_tools.as_ref()),
            budget_tool_tokens,
            transient_tail,
            started,
            fabric: self.deps.context_fabric.as_deref(),
            budget: self.deps.context_budget.as_ref(),
        };
        let ModelReply {
            mut response,
            streamed_bytes,
            mut carried,
            max_tokens_retries,
        } = self
            .call_model(&rescue_cx, &mut messages, callback, parent_cancel)
            .await?;
        // Provenance of the ONE LLM call that produced the surviving response:
        // read the live wrapper's last-request target NOW, immediately after the
        // final retry/drain future completed, before any further `await` could
        // interleave another `deps.llm` call. `None` when the provider cannot
        // prove which model served (plain adapters / no session wrapper).
        let (serving_model, serving_provider, serving_generation) =
            match self.deps.llm.last_request_target() {
                Some(t) => (Some(t.model), Some(t.provider), Some(t.generation)),
                None => (None, None, None),
            };
        // Exit-point reason fidelity. Capture the surviving response's
        // degradation verdicts here — after every bounded recovery loop has
        // had its chance to replace `response`, and before tool-call
        // promotion / output guardrails may rewrite it. The Done branch below
        // converts a verdict into a terminate reason only when this turn
        // actually ends the run: setting them mid-turn (the previous shape)
        // left a stale `MaxOutputTokensExhausted` behind whenever a truncated
        // response still carried tool calls and the run later completed
        // cleanly, and a stale `EmptyResponseExhausted` whenever a rescue
        // replaced an empty response or a verifier veto forced a continue.
        let empty_after_retries = is_empty_response(&response);
        let max_tokens_after_recovery = response.stop_reason == StopReason::MaxTokens;

        // 3c. Plain-text tool-call promotion (openclaw tool-call-repair
        // parity). When the provider returned text that *encodes* a tool call
        // but no native tool_calls, rewrite it into structured calls so the
        // Act path below dispatches them instead of mistaking the turn for a
        // clean finish. No-op on the common native path. Runs after the
        // empty-response and max_output_tokens recovery so it sees the final
        // text the model actually produced.
        // Keep the original byte prefix for streamed consumers. Validate the
        // complete text separately from promotion, which can trim it or decline
        // a tool whose name was outside this turn's tool catalog.
        if let Some(text) = response.text.as_deref() {
            carried.push_str(text);
        }
        let text = visible_tool_text(&carried).into_owned();
        discard_protected_reasoning(&mut response);
        let promoted = promote_text_tool_calls(&mut response, &metadata_tools);
        if promoted > 0 {
            tracing::info!(
                ?session_id,
                promoted,
                "promoted plain-text tool call(s) to native tool_calls",
            );
        }

        // Accumulate this turn's provider-reported token usage. Counted here
        // — right after the LLM call — so a turn whose output is later
        // blocked by a guardrail still reflects the tokens the provider
        // billed. Excludes `thinking_tokens`; see `turn_token_total`.
        let turn_tokens = super::turn_token_total(&response.usage);
        self.total_tokens.fetch_add(turn_tokens, Ordering::Relaxed);
        // P2: per-component breakdown — captures cache hit ratio and
        // reasoning-token spend that the single `total_tokens` sum hides.
        // Reasoning is folded as `thinking_tokens` even when `total_tokens`
        // excludes it (Anthropic already includes it in `output`; Gemini
        // reports it separately).
        self.accumulate_token_breakdown(&response.usage);
        // Surface this turn's context occupancy to the callback so the
        // gateway can stream a live gauge update per LLM call — including the
        // drop right after a mid-run compaction — instead of the panel waiting
        // for the terminal run summary. Pure observation (R10): the harness
        // reports what the provider billed; window resolution and rendering
        // stay outside.
        if let Some(usage) = response.usage.as_ref() {
            let occupancy = u32::try_from(usage.context_occupancy_tokens()).unwrap_or(u32::MAX);
            if occupancy > 0 {
                callback.on_context_usage(occupancy, self.total_tokens());
            }
        }
        // Calibrate the context-budget token estimator against the provider's
        // ground-truth prompt size. `last_pressure` (set by `before_turn`, or
        // refreshed by `note_compaction_effect`) is the calibrated estimate of
        // exactly this prompt, so feeding back the real `prompt_tokens_total`
        // converges the estimate to this conversation's true tokenizer ratio.
        // R10-safe: pure accuracy feedback, no new decision category.
        //
        // Skipped when the `max_output_tokens` recovery loop ran: that path
        // appends the partial assistant text + resume nudge to `messages` AFTER
        // `before_turn` snapshotted `last_pressure`, so the surviving response's
        // `prompt_tokens_total` no longer measures the prompt the estimate was
        // taken on, and the mismatched ratio would inject a spurious
        // inflationary correction into the EWMA. (Empty-response retries
        // re-issue the identical `messages` — still valid samples, not excluded.)
        if max_tokens_retries == 0 {
            if let (Some(budget), Some(usage)) =
                (self.deps.context_budget.as_ref(), response.usage.as_ref())
            {
                let observed = usize::try_from(usage.prompt_tokens_total()).unwrap_or(usize::MAX);
                budget.lock().await.observe_actual_usage(observed);
            }
        }

        response
            .validate_tool_calls()
            .map_err(|e| HarnessError::Llm(crate::error::AlephError::Validation(e)))?;

        // 4. Emit AssistantMessage preserving any tool_use intent in `blocks`.
        let turn_id = super::current_turn_id(&events);

        // 4a. Stage 5a (#9): Output guardrail. `Block` aborts the turn with a
        // terminal `HarnessError::Llm`. The decision's `class` is preserved
        // through the wrapped `AlephError` so `HarnessError::class()` (and the
        // security-block trace) reflects whether this was a content-policy
        // block (`Fixable`) or a fail-closed security-infra error
        // (`Unexpected`). NOTE: the orchestrator's retry-vs-terminal decision
        // is currently message-based (`harness_bridge/error.rs`) and does not
        // yet branch on `class` — both currently terminate. `Sanitize` rewrites
        // the text before persistence and stream. Tool-use blocks are not
        // rewritten here — Stage 5b's `ToolCallGuardrail` covers their args.
        let text = if let Some(registry) = self.deps.guardrails.as_ref() {
            match registry.evaluate_output(&text).await {
                crate::guardrails::GuardrailDecision::Allow => text,
                crate::guardrails::GuardrailDecision::Warn { reason } => {
                    tracing::warn!(?session_id, reason = %reason, "output guardrail warned");
                    text
                }
                crate::guardrails::GuardrailDecision::Sanitize(rep) => {
                    callback.on_safety_block(&format!("output sanitized by {}", rep.source));
                    visible_tool_text(&rep.text).into_owned()
                }
                crate::guardrails::GuardrailDecision::Block { reason, class } => {
                    callback.on_safety_block(&reason);
                    let msg = format!("output guardrail blocked: {reason}");
                    // Preserve the guardrail's ErrorClass through the wrapped
                    // AlephError: `Fixable` (model-correctable content/leak
                    // policy) → a Fixable-classed error; everything else
                    // (e.g. a fail-closed security-infra failure) → Unexpected.
                    let err = match class {
                        crate::error::ErrorClass::Fixable => {
                            crate::error::AlephError::Validation(msg)
                        }
                        _ => crate::error::AlephError::other(msg),
                    };
                    return Err(HarnessError::Llm(err));
                }
            }
        } else {
            text
        };

        if !text.is_empty() {
            // A live preview stops before a possible tool envelope. Release
            // projected trailing prose once, including after a resume retry.
            if let Some(rest) = text.get(streamed_bytes..).filter(|rest| !rest.is_empty()) {
                callback.on_delta(rest);
            }
        }
        let assistant_event = SessionEvent::AssistantMessage {
            turn_id,
            content: crate::session::projection::project_assistant_response(
                &response,
                text.clone(),
                super::tool_use_blocks(&response.tool_calls),
            ),
            usage: response.usage.as_ref().map(Into::into),
            at: crate::session::events::now_ms(),
            model: serving_model,
            model_provider: serving_provider,
            model_generation: serving_generation,
        };
        let assistant_seq = self
            .deps
            .session
            .emit_event(session_id, assistant_event)
            .await;
        if !text.is_empty() {
            self.emit(|| crate::harness::trace::LoopTraceEvent::TextEmitted {
                iteration: iterations,
                stream: crate::harness::trace::LoopTraceTextKind::Final,
                text: text.clone(),
                assistant_source_seq: assistant_seq.as_ref().ok().copied(),
            });
        }
        self.emit_reasoning(iterations, response.thinking.as_deref());
        assistant_seq?;

        // Record activity after Think completes so a long Think doesn't
        // falsely trip the stall detector on the next iteration.
        self.record_activity().await;

        // A response that did not finish cannot vouch for its tool calls: an
        // argument may have been cut where it still parses. Nothing runs, so
        // there is nothing to verify and no tool history to record.
        if max_tokens_after_recovery && !response.tool_calls.is_empty() {
            let call_ids: Vec<String> = response.tool_calls.iter().map(|c| c.id.clone()).collect();
            self.close_unexecuted_tool_uses(
                session_id,
                turn_id,
                &call_ids,
                "the response did not finish, so its tool calls were not run",
            )
            .await;
            self.emit(|| crate::harness::trace::LoopTraceEvent::TurnCompleted {
                iteration: iterations,
                outcome: crate::harness::trace::LoopTraceTurnOutcome::Continue,
                metrics: crate::harness::trace::LoopTraceTurnMetrics {
                    requested_tool_calls: call_ids.len(),
                    executed_tool_calls: 0,
                    productive: false,
                    total_tokens: usize::try_from(turn_tokens).unwrap_or(usize::MAX),
                },
            });
            return Ok(TurnStep {
                truncated: true,
                ..TurnStep::cont(0)
            });
        }

        // 5. Stage 6a (#10): VerifierChain runs on every finished turn — StopHook + ToolLoop.
        for tc in &response.tool_calls {
            if crate::builtin_tools::bash_jsonl::is_private(&tc.name, &tc.arguments) {
                continue;
            }
            if tool_history.len() == TOOL_HISTORY_WINDOW {
                tool_history.pop_front();
            }
            tool_history.push_back(ToolCallSummary {
                name: tc.name.clone(),
                args_hash: hash_tool_args(&tc.arguments),
            });
        }
        let no_tool_calls = response.tool_calls.is_empty();
        let stop_reason = no_tool_calls.then_some(STOP_REASON_END_TURN);
        let session_key = session_id.to_key_string();
        let verdict = self
            .run_verifiers(
                iterations,
                tool_calls_made,
                &text,
                tool_history,
                stop_reason,
                &session_key,
                parent_cancel,
            )
            .await;
        // Metrics for the non-executing verdict turns (verifier Halt / Veto and
        // the empty-tool-call Stop). `executed`/`productive` are genuinely zero
        // — nothing ran — but the model still *requested* tool calls on a
        // Halt/Veto turn (the verifier rejected them). Reporting `requested: 0`
        // there silently erased the attempt from trace telemetry. The Stop
        // branch naturally lands `len() == 0` since its tool list is empty.
        let verdict_metrics = crate::harness::trace::LoopTraceTurnMetrics {
            requested_tool_calls: response.tool_calls.len(),
            executed_tool_calls: 0,
            productive: false,
            total_tokens: usize::try_from(turn_tokens).unwrap_or(usize::MAX),
        };
        use crate::harness::trace::LoopTraceTurnOutcome::{Continue, Stop};
        let (outcome, metrics, step) = if let VerifierVerdict::Halt { reason, .. } = verdict {
            tracing::info!(?session_id, reason = %reason, "verifier halted loop");
            // Persist the halt reason as a UserMessage event so transcript
            // consumers see the same termination message claude-code's
            // `preventContinuation` surfaces. Mirror the Veto pattern; the
            // difference is we set TerminateReason::StopHookHalt and exit
            // immediately (no further turns).
            let new_turn = uuid::Uuid::new_v4();
            let mut close_out = vec![SessionEvent::synthetic_user(
                new_turn,
                format!("[stop hook halt] {reason}"),
            )];
            // ② Close the tool_use blocks this halted turn emitted but never ran
            // — otherwise the prompt builder drops them as orphans and erases the
            // turn's context from the salvage prompt below. One write: the
            // message and its closings land together or not at all.
            let closings = response
                .tool_calls
                .iter()
                .map(|call| unexecuted_tool_error(turn_id, &call.id, "tool-loop halt"));
            close_out.extend(closings);
            self.deps
                .session
                .emit_batch(session_id, close_out, None)
                .await?;
            // ① Salvage: turn the dead halt into a final deliverable built from
            // what was already gathered, so the user gets an answer instead of
            // only the "stop hook" apology. Skips itself if the turn already has
            // terminal text. Fail-soft on any LLM error.
            self.fire_boundary_grace_turn(
                session_id,
                callback,
                iterations,
                GraceReason::ToolLoopHalt,
                parent_cancel,
            )
            .await;
            self.set_terminate_reason(
                crate::orchestrator::dispatch::TerminateReason::StopHookHalt {
                    reason: reason.clone(),
                },
            );
            (Stop, verdict_metrics, TurnStep::done())
        } else if let VerifierVerdict::Veto { reason, .. } = verdict {
            tracing::info!(?session_id, reason = %reason, "verifier vetoed; forcing continue");
            let new_turn = uuid::Uuid::new_v4();
            let mut close_out = vec![SessionEvent::synthetic_user(
                new_turn,
                format!("[verifier veto] {reason}"),
            )];
            // ② A vetoed turn re-enters the loop without executing its tool
            // calls, so close them out — an orphaned tool_use would be dropped
            // by the next prompt build, taking this turn's context (and the veto
            // feedback's pairing) with it. Written with the message, as one.
            let closings = response
                .tool_calls
                .iter()
                .map(|call| unexecuted_tool_error(turn_id, &call.id, "verifier veto"));
            close_out.extend(closings);
            self.deps
                .session
                .emit_batch(session_id, close_out, None)
                .await?;
            // Surface the interception reason on the user-facing trace stream
            // (Panel / CLI follow / channel push), not just the model-facing
            // synthetic `[verifier veto]` message. Pure observability, sent
            // only once the close-out landed, so it never announces a turn
            // that ended in a storage error.
            self.emit(|| crate::harness::trace::LoopTraceEvent::VerifierVeto {
                iteration: iterations,
                reason: reason.clone(),
            });
            let step = TurnStep {
                vetoed: true,
                ..TurnStep::cont(0)
            };
            (Continue, verdict_metrics, step)
        } else if response.tool_calls.is_empty() {
            // This turn ends the run, so a degraded final response IS the
            // loop-exit cause. Both flags were captured right after their
            // bounded recovery loops; a clean final turn leaves the default
            // `Completed` untouched.
            if max_tokens_after_recovery {
                self.set_terminate_reason(
                    crate::orchestrator::dispatch::TerminateReason::MaxOutputTokensExhausted,
                );
            } else if empty_after_retries {
                self.set_terminate_reason(
                    crate::orchestrator::dispatch::TerminateReason::EmptyResponseExhausted,
                );
            }
            (Stop, verdict_metrics, TurnStep::done())
        } else {
            if let Some(gate) = gate {
                gate.wait(super::phases::TurnPhase::Tools, parent_cancel)
                    .await?;
            }
            self.emit(|| crate::harness::trace::LoopTraceEvent::TurnStateEntered {
                iteration: iterations,
                state: crate::harness::trace::LoopTraceState::Act,
            });
            let requested = response.tool_calls.len();
            let executed = self
                .act(
                    session_id,
                    turn_id,
                    response.tool_calls,
                    callback,
                    iterations,
                    parent_cancel,
                )
                .await?;
            let metrics = crate::harness::trace::LoopTraceTurnMetrics {
                requested_tool_calls: requested,
                executed_tool_calls: executed,
                productive: executed > 0,
                total_tokens: usize::try_from(turn_tokens).unwrap_or(usize::MAX),
            };
            (Continue, metrics, TurnStep::cont(executed))
        };

        self.emit(|| crate::harness::trace::LoopTraceEvent::TurnCompleted {
            iteration: iterations,
            outcome,
            metrics,
        });
        Ok(step)
    }

    /// Step 3 of a turn: call the model, then run every bounded recovery
    /// (reactive compaction, overflow drain, empty-response retry,
    /// `max_output_tokens` resume) until one response survives.
    async fn call_model(
        &self,
        rescue_cx: &RescueCx<'_>,
        messages: &mut Vec<UnifiedMessage>,
        callback: &mut dyn HarnessCallback,
        parent_cancel: &CancellationToken,
    ) -> Result<ModelReply, HarnessError> {
        let session_id = rescue_cx.session_id;
        // Streaming gate: live token deltas require an HTTP provider seam and
        // no *output* guardrail. The output guardrail (Stage 5a below) sanitises
        // the FINAL assembled text, which cannot be applied retroactively to an
        // already-emitted incremental stream — so a turn whose registry carries
        // an output guardrail keeps the one-shot emit. A registry with only
        // input / tool-call guardrails has a no-op output stage
        // (`evaluate_output` short-circuits on an empty output vec), so it now
        // streams normally instead of paying a blanket suppression for an
        // unrelated surface — restoring live streaming for the common
        // PII/secrets-input + tool-call-arg-guard deployment. Mock/non-HTTP
        // providers also fall through. The streaming path previews prose up
        // to a possible tool envelope and leaves the remaining text for the
        // completed response to project.
        let provider_streams = may_stream_deltas(
            self.deps.guardrails.as_deref(),
            self.deps.llm.supports_streaming(),
        );
        let (call, preview_bytes) = if provider_streams {
            let payload = build_request_payload(
                self.deps.system_prompt.as_deref(),
                self.deps.system_prompt_parts.as_deref(),
                messages,
                rescue_cx.tools,
                session_id,
            );
            self.stream_llm_call(payload, callback, parent_cancel, rescue_cx.started)
                .await?
        } else {
            (self.call_llm(rescue_cx, messages, parent_cancel).await?, 0)
        };
        // Whether the SURVIVING `response` was produced by the live streaming
        // call. Every retry/rescue below re-issues the request through the
        // non-streaming `race_llm_call`, so its text was never delta-streamed
        // and must keep the one-shot `on_delta` emit further down — otherwise
        // recovered text silently never reaches live stream consumers
        // (BroadcastCallback → FlowStreamEvent::Delta has no other source).
        let mut response_was_streamed = provider_streams && call.is_ok();
        let mut response = match call {
            Ok(response) => response,
            Err(error) => {
                rescue::try_reactive_compact_and_retry(
                    self,
                    error,
                    rescue_cx,
                    messages,
                    parent_cancel,
                )
                .await?
            }
        };

        // Overflow drain (claude-code parity; explicit ContextWindowExceeded +
        // pi-Case-3 silent truncated overflow). Runs BEFORE the empty-response
        // and resume-nudge loops: those append/re-issue against an already-full
        // prompt, while the drain compacts first. Bounded by the rescue's
        // one-shot cap. See `rescue::drain_context_overflow`.
        rescue::drain_context_overflow(
            self,
            &mut response,
            &mut response_was_streamed,
            rescue_cx,
            messages,
            parent_cancel,
        )
        .await?;

        // 3a. Empty-response guard (H3). A response with no text, no
        // tool_calls and no thinking is a provider failure mode, not a
        // terminal turn — left unchecked it is misreported to the user as a
        // clean completion. Re-issue the call up to EMPTY_RESPONSE_RETRIES
        // times (pure round scheduling, no reasoning). If still empty after
        // retries, a distinct terminate reason keeps the trace honest.
        let mut empty_retries = 0u32;
        while is_empty_response(&response) && empty_retries < EMPTY_RESPONSE_RETRIES {
            empty_retries += 1;
            // The retry below replaces `response` via the non-streaming path.
            response_was_streamed = false;
            // Count the empty call we are about to discard — it was still a
            // billed round-trip (input tokens), and the final once-per-turn
            // accounting below only sees the surviving response.
            self.account_intermediate_tokens(&response);
            tracing::warn!(
                ?session_id,
                empty_retries,
                "provider returned an empty response; retrying",
            );
            response = self
                .call_with_rescue(rescue_cx, messages, parent_cancel)
                .await?;
        }
        // 3b. max_output_tokens recovery (claude-code parity, query.ts:1188).
        // When the provider hits its output-token cap mid-stream we get
        // `stop_reason == MaxTokens` plus whatever partial text it managed
        // to emit. A clean reissue with the same messages would re-prompt
        // from scratch (model re-doing work). Instead append the partial
        // assistant text + a meta "resume directly" user nudge to the
        // local message vec and retry up to MAX_OUTPUT_TOKENS_RECOVERY_LIMIT
        // times. The nudge text mirrors claude-code's wording so model
        // behaviour transfers across harnesses. R10-safe: pure round
        // scheduling around a specific provider failure mode, no policy.
        // `messages` is local (never persisted), so each partial is ALSO kept in
        // `carried` and concatenated with the continuation BEFORE the output
        // guardrail below — else the persisted answer, and the next turn's prompt
        // rebuilt from it, both start mid-sentence.
        let mut carried = String::new();
        let mut streamed_prefix_len = 0usize;
        let mut max_tokens_retries = 0u32;
        while response.stop_reason == StopReason::MaxTokens
            && response.tool_calls.is_empty()
            && max_tokens_retries < MAX_OUTPUT_TOKENS_RECOVERY_LIMIT
        {
            let partial = response.text_content();
            let carried_len = carried.len();
            if !partial.trim().is_empty() {
                carried.push_str(&partial);
            }
            // Check across response boundaries before replay. A prior partial
            // may have ended inside the opening marker of this envelope.
            if visible_tool_text(&carried) != carried {
                carried.truncate(carried_len);
                break;
            }
            max_tokens_retries += 1;
            // The once-per-turn accounting sees only the surviving response.
            self.account_intermediate_tokens(&response);
            if carried.len() != carried_len {
                messages.push(UnifiedMessage::assistant(partial));
            }
            // Nothing is emitted here — a delta would bypass the Stage-5a output
            // guardrail. A streaming primary call already sent this partial live.
            if response_was_streamed {
                streamed_prefix_len = preview_bytes;
            }
            response_was_streamed = false;
            tracing::warn!(
                ?session_id,
                max_tokens_retries,
                "provider hit max_output_tokens; retrying with resume nudge",
            );
            messages.push(UnifiedMessage::user(MAX_OUTPUT_TOKENS_RESUME_NUDGE));
            // Even mid-recovery, a `prompt_too_long` may slip through after
            // the resume nudge; the rescue applies the same way.
            response = self
                .call_with_rescue(rescue_cx, messages, parent_cancel)
                .await?;
        }
        // 3b-post. The 3b resume loop appends a partial + nudge to `messages`
        // and re-issues; that larger request can itself overflow the *context
        // window*, yielding a `ContextWindowExceeded` (or silent-overflow)
        // response that the pre-3a drain already passed. Drain it again here so
        // a post-resume overflow is recovered instead of slipping through as a
        // degraded terminal turn. The same one-shot reactive-compact cap bounds
        // both drains jointly — a second overflow after the cap is spent
        // surfaces the error rather than spinning. No-op (zero LLM cost) on the
        // common path where 3b did not run or left a non-overflow response.
        rescue::drain_context_overflow(
            self,
            &mut response,
            &mut response_was_streamed,
            rescue_cx,
            messages,
            parent_cancel,
        )
        .await?;

        let streamed_bytes = if response_was_streamed {
            preview_bytes
        } else {
            streamed_prefix_len
        };
        Ok(ModelReply {
            response,
            streamed_bytes,
            carried,
            max_tokens_retries,
        })
    }

    /// Issue the turn's request without streaming. On a context overflow the
    /// reactive-compaction rescue summarises `messages` and retries once; any
    /// other error passes through unchanged.
    async fn call_with_rescue(
        &self,
        rescue_cx: &RescueCx<'_>,
        messages: &mut Vec<UnifiedMessage>,
        parent_cancel: &CancellationToken,
    ) -> Result<ProviderResponse, HarnessError> {
        match self.call_llm(rescue_cx, messages, parent_cancel).await? {
            Ok(response) => Ok(response),
            Err(error) => {
                rescue::try_reactive_compact_and_retry(
                    self,
                    error,
                    rescue_cx,
                    messages,
                    parent_cancel,
                )
                .await
            }
        }
    }

    /// Race a single LLM call against `parent_cancel` and the optional
    /// per-turn timeout. Outer `Result` is harness-fatal; inner is provider.
    /// Used by primary + Stage 5b fallback paths.
    pub(crate) async fn race_llm_call<F>(
        &self,
        fut: F,
        parent_cancel: &CancellationToken,
        started: std::time::Instant,
    ) -> Result<Result<ProviderResponse, crate::error::AlephError>, HarnessError>
    where
        F: std::future::Future<Output = Result<ProviderResponse, crate::error::AlephError>>,
    {
        let fut = std::pin::pin!(fut);
        match self.deps.turn_timeout {
            Some(budget) => tokio::select! {
                biased;
                _ = parent_cancel.cancelled() => Err(HarnessError::Cancelled),
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(started) + budget) => Err(HarnessError::StalledTurn {
                    elapsed: started.elapsed(),
                }),
                r = fut => Ok(r),
            },
            None => tokio::select! {
                biased;
                _ = parent_cancel.cancelled() => Err(HarnessError::Cancelled),
                r = fut => Ok(r),
            },
        }
    }

    /// Primary LLM call with live token streaming.
    ///
    /// When the provider exposes an HTTP delta seam
    /// ([`AiProvider::as_http_provider`]), this drives
    /// [`HttpProvider::execute_streaming`] so each text/thinking delta is
    /// forwarded to `callback` (via [`CallbackSink`]) as it arrives, while the
    /// assembled `ProviderResponse` still runs the full non-streaming pipeline
    /// (cost metering, error promotion, validation, inbound leak scan).
    /// Providers without an HTTP seam (mock providers in tests, non-HTTP
    /// backends) fall back to the one-shot `process()` path — no live deltas,
    /// byte-identical to before.
    ///
    /// Raced against cancel + turn-timeout exactly like [`Self::race_llm_call`].
    /// Caller gates this behind `provider_streams` (HTTP seam present AND no
    /// output guardrail wired). Return the number of text bytes already sent
    /// so the final projection can deliver only the remaining prose.
    ///
    /// [`AiProvider::as_http_provider`]: crate::providers::AiProvider::as_http_provider
    /// [`HttpProvider::execute_streaming`]: crate::providers::http_provider::HttpProvider::execute_streaming
    async fn stream_llm_call(
        &self,
        payload: RequestPayload<'_>,
        callback: &mut dyn HarnessCallback,
        parent_cancel: &CancellationToken,
        started: std::time::Instant,
    ) -> Result<(Result<ProviderResponse, crate::error::AlephError>, usize), HarnessError> {
        let sink = CallbackSink::new(callback);
        // Polymorphic streaming: the decorator stack applies its per-call logic
        // and forwards deltas down to `HttpProvider`; non-HTTP providers fall
        // back to `process` via the trait default (no live deltas). Replaces an
        // `as_http_provider()` downcast that skipped every decorator on streams.
        let response = self
            .race_llm_call(
                self.deps.llm.execute_streaming_dyn(payload, &sink),
                parent_cancel,
                started,
            )
            .await?;
        if let Ok(response) = &response {
            sink.finish_reasoning(response);
        }
        Ok((response, sink.emitted_text_bytes()))
    }

    /// Fire one tool-less LLM call so the user gets a terminal text response on
    /// a forced termination (iteration cap, verifier veto, consecutive-failure
    /// cap, tool-loop halt, timeout, diminishing returns). `reason` selects the
    /// nudge; the call path is identical otherwise. Fail-soft: any error logs at
    /// WARN and returns without persisting. The caller sets `hit_limit` and
    /// returns `TurnState::Done` — the loop fires `on_complete()` on `Done`, so
    /// the grace paths must not.
    ///
    /// ALWAYS re-reads the session log and rebuilds the prompt, including for the
    /// in-turn diminishing-returns site, which used to pass the `events` snapshot
    /// it had fetched BEFORE this turn's `AssistantMessage` was persisted — the
    /// skip guard then judged "did the user already get final text?" from a log
    /// that did not yet contain the answer, and answered the same turn twice.
    /// Hence exactly ONE `last_assistant_has_text` check, on the fresh log.
    /// Well-behaved capped runs pay nothing.
    ///
    /// The re-read log is the RAW store, so it goes through the same registry
    /// screen as the Think path before it becomes a prompt — otherwise every
    /// grace site (all six funnel here) would be a hole around the input
    /// guardrail. Nothing can end this turn, so a `Block` redacts here.
    pub(crate) async fn fire_boundary_grace_turn(
        &self,
        session_id: &SessionId,
        callback: &mut dyn HarnessCallback,
        iterations: usize,
        reason: GraceReason,
        parent_cancel: &CancellationToken,
    ) {
        let events = match self.deps.session.get_events(session_id, None, None).await {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(?session_id, ?e, "boundary grace turn: get_events failed");
                return;
            }
        };
        if last_assistant_has_text(&events) {
            return; // user already has terminal text; skip.
        }
        let tail_start = super::tail_start_index(&events);
        let events = match self.deps.guardrails.as_ref() {
            Some(registry) => registry.redact_session_input(events).await,
            None => events,
        };
        let mut grace_messages = super::prompt::build_prompt(&events, tail_start);
        grace_messages.push(UnifiedMessage::user(reason.nudge()));
        // Reuse the shared payload builder so the grace call threads the same
        // cache-split `system_blocks` (and `session_id` cache-key metadata) as
        // every other LLM call in the harness. The grace turn fires *right
        // after* a primary turn that already warmed the prompt-cache prefix, so
        // sending the flat string alone re-billed the whole system prompt;
        // threading the parts turns that into a cache hit. The tool schema is
        // threaded for the same reason — Anthropic's prefix runs
        // tools → system → messages, so dropping the array shares no prefix
        // with the turn that just ran and the cache claim above cannot hold.
        // `ToolChoice::None` is what keeps the grace turn from acting.
        let grace_tools = self.deps.tools.metadata_schema();
        let grace_payload = build_request_payload(
            self.deps.system_prompt.as_deref(),
            self.deps.system_prompt_parts.as_deref(),
            &grace_messages,
            (!grace_tools.is_empty()).then(|| grace_tools.as_ref()),
            session_id,
        )
        .with_tool_choice(Some(crate::providers::adapter::ToolChoice::None));
        // Race the grace call against cancel + turn-timeout, like every
        // other LLM call in the harness, and additionally cap it at
        // `GRACE_TIMEOUT_BUDGET`: `race_llm_call`'s timeout arm only exists
        // when `deps.turn_timeout` is `Some`, so with turn timeouts disabled
        // a hung provider here would hang a run that is already trying to
        // terminate. The grace turn fires precisely when things are already
        // degraded, so a hung provider here must not hang the whole harness
        // or ignore a user cancel.
        let started = std::time::Instant::now();
        let mut resp = match tokio::time::timeout(
            super::GRACE_TIMEOUT_BUDGET,
            self.race_llm_call(self.deps.llm.process(grace_payload), parent_cancel, started),
        )
        .await
        {
            Ok(Ok(Ok(resp))) => resp,
            Ok(Ok(Err(e))) => {
                tracing::warn!(
                    ?session_id,
                    ?e,
                    "grace turn LLM call failed; falling through to short-circuit",
                );
                return;
            }
            Ok(Err(e)) => {
                tracing::warn!(
                    ?session_id,
                    ?e,
                    "grace turn cancelled or timed out; falling through to short-circuit",
                );
                return;
            }
            Err(_) => {
                tracing::warn!(
                    ?session_id,
                    grace_budget_secs = super::GRACE_TIMEOUT_BUDGET.as_secs(),
                    "grace turn exceeded its budget; falling through to short-circuit",
                );
                return;
            }
        };
        // Provenance: capture the grace call's target right after `resp`
        // settled (same contract as the primary turn — read after the future,
        // never before, and never faked from a run-level hint).
        let last_target = self.deps.llm.last_request_target();
        let (serving_model, serving_provider, serving_generation) = match last_target {
            Some(t) => (Some(t.model), Some(t.provider), Some(t.generation)),
            None => (None, None, None),
        };
        // Account the grace call's billed tokens immediately — the early
        // returns below (empty text, guardrail block) previously skipped the
        // end-of-function accounting entirely, silently dropping a real billed
        // round-trip from `total_tokens` and the per-component breakdown.
        self.account_intermediate_tokens(&resp);
        discard_protected_reasoning(&mut resp);
        let text = visible_tool_text(resp.text.as_deref().unwrap_or_default()).into_owned();
        if text.trim().is_empty() {
            return;
        }
        // Stage 5a parity: the grace turn's text reaches the user through the
        // same callback + session-log channel as a primary turn, so it must
        // pass the same output guardrail. Without this the salvage path was a
        // bypass: a deployment whose output guardrail scrubs secrets/PII could
        // leak through the one turn that fires precisely when things are
        // already degraded. Fail-soft on Block (grace is best-effort salvage —
        // the run is terminating either way); Sanitize keeps the rewritten text.
        let text = if let Some(registry) = self.deps.guardrails.as_ref() {
            match registry.evaluate_output(&text).await {
                crate::guardrails::GuardrailDecision::Allow => text,
                crate::guardrails::GuardrailDecision::Warn { reason } => {
                    tracing::warn!(?session_id, reason = %reason, "grace-turn output guardrail warned");
                    text
                }
                crate::guardrails::GuardrailDecision::Sanitize(rep) => {
                    callback.on_safety_block(&format!("output sanitized by {}", rep.source));
                    visible_tool_text(&rep.text).into_owned()
                }
                crate::guardrails::GuardrailDecision::Block { reason, .. } => {
                    callback.on_safety_block(&reason);
                    tracing::warn!(
                        ?session_id,
                        reason = %reason,
                        "grace-turn output blocked by guardrail; skipping salvage text",
                    );
                    return;
                }
            }
        } else {
            text
        };
        let turn_id = super::current_turn_id(&events);
        callback.on_delta(&text);
        let grace_event = SessionEvent::AssistantMessage {
            turn_id,
            content: crate::session::projection::project_assistant_response(
                &resp,
                text.clone(),
                Vec::new(),
            ),
            usage: resp.usage.as_ref().map(Into::into),
            at: crate::session::events::now_ms(),
            model: serving_model,
            model_provider: serving_provider,
            model_generation: serving_generation,
        };
        // Token accounting already happened via `account_intermediate_tokens`
        // right after the LLM call, so the early-return paths are counted too.
        let assistant_seq = self.deps.session.emit_event(session_id, grace_event).await;
        if let Err(e) = &assistant_seq {
            tracing::warn!(?session_id, ?e, "grace turn assistant emit failed");
        }
        self.emit(|| crate::harness::trace::LoopTraceEvent::TextEmitted {
            iteration: iterations,
            stream: crate::harness::trace::LoopTraceTextKind::Final,
            text,
            assistant_source_seq: assistant_seq.ok(),
        });
        self.emit_reasoning(iterations, resp.thinking.as_deref());
    }

    /// Close out `tool_use` blocks that will never be executed: an aborted
    /// batch left them unstarted, or the response did not finish. Without a
    /// matching result the prompt builder drops the orphaned `tool_use` block to
    /// avoid an Anthropic 400 — which silently erases the whole assistant turn
    /// (text + remaining context) from the next prompt. Emitting a synthetic
    /// `ToolError` per call preserves the `tool_use↔result` invariant and lets
    /// the model see *why* the call did not run. Fail-soft: a failed emit logs at
    /// WARN and continues.
    pub(super) async fn close_unexecuted_tool_uses(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        call_ids: &[String],
        reason: &str,
    ) {
        for id in call_ids {
            let event = unexecuted_tool_error(turn_id, id, reason);
            if let Err(e) = self.deps.session.emit_event(session_id, event).await {
                tracing::warn!(?session_id, ?e, "close_unexecuted_tool_uses emit failed");
            }
        }
    }

    /// Stage 6a (#10): dispatch the per-turn verifier chain. `None` chain → noop.
    pub(crate) async fn run_verifiers(
        &self,
        iterations: usize,
        tool_calls_made: usize,
        final_text: &str,
        tool_history: &std::collections::VecDeque<ToolCallSummary>,
        stop_reason: Option<&str>,
        session_key: &str,
        cancel: &CancellationToken,
    ) -> VerifierVerdict {
        let Some(chain) = self.deps.verifier_chain.as_ref() else {
            return VerifierVerdict::Continue;
        };
        let snapshot: Vec<ToolCallSummary> = tool_history.iter().cloned().collect();
        let ctx = TurnVerifyContext {
            iterations,
            tool_calls_made,
            final_text: (!final_text.is_empty()).then_some(final_text),
            recent_tool_calls: &snapshot,
            stop_reason,
            session_id: Some(session_key),
            robustness_profile: self.deps.robustness_profile,
        };
        chain.verify(&ctx, cancel).await
    }
}

/// The loop's side of the reactive-compaction rescue (`context::compact::rescue`).
///
/// The rescue algorithm itself is context-layer mechanism; all that stays in the
/// harness is this adapter onto the four pieces of private run state it cannot
/// own — the provider handle raced against cancellation, the trace sink, the
/// token counters, and the one-shot rescue slot. The trait is declared in the
/// context layer and implemented here, never the reverse: `src/context/` must not
/// know the harness exists.
#[async_trait::async_trait]
impl RescueHost for AgentHarness {
    type Fatal = HarnessError;

    fn cancelled(&self) -> Self::Fatal {
        HarnessError::Cancelled
    }

    async fn call_llm(
        &self,
        cx: &RescueCx<'_>,
        messages: &[UnifiedMessage],
        parent_cancel: &CancellationToken,
    ) -> Result<Result<ProviderResponse, crate::error::AlephError>, HarnessError> {
        // Non-streaming by construction: a rescued response replaces one whose
        // deltas were never emitted (or were discarded), so the caller re-arms
        // its one-shot `on_delta` via `response_was_streamed = false`.
        let payload = build_request_payload(
            self.deps.system_prompt.as_deref(),
            self.deps.system_prompt_parts.as_deref(),
            messages,
            cx.tools,
            cx.session_id,
        );
        self.race_llm_call(self.deps.llm.process(payload), parent_cancel, cx.started)
            .await
    }

    fn reserve_rescue_slot(&self) -> bool {
        self.try_reserve_reactive_compact()
    }

    fn account_discarded_tokens(&self, response: &ProviderResponse) {
        self.account_intermediate_tokens(response);
    }

    fn note_rescue_attempt(&self, token_gap: Option<usize>, succeeded: bool) {
        self.emit(
            || crate::harness::trace::LoopTraceEvent::ReactiveCompactionAttempted {
                token_gap,
                succeeded,
            },
        );
    }

    fn mark_rescue_exhausted(&self) {
        self.set_terminate_reason(
            crate::orchestrator::dispatch::TerminateReason::ReactiveCompactExhausted,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::events::{
        now_ms, MessageContent, SessionEvent, SessionEventRecord, ToolOutput,
    };

    fn mk(seq: u64, event: SessionEvent) -> SessionEventRecord {
        SessionEventRecord {
            seq,
            event,
            created_at_ms: now_ms(),
        }
    }

    fn assistant(text: &str, with_tool_use: bool) -> SessionEvent {
        let blocks = if with_tool_use {
            vec![serde_json::json!({
                "type": "tool_use",
                "id": "tu",
                "name": "x",
                "input": {},
            })]
        } else {
            Vec::new()
        };
        SessionEvent::AssistantMessage {
            turn_id: uuid::Uuid::new_v4(),
            content: MessageContent {
                text: text.to_string(),
                blocks,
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

    fn user(text: &str) -> SessionEvent {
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

    #[test]
    fn last_assistant_has_text_true_for_non_empty_text() {
        let events = vec![
            mk(0, user("hi")),
            mk(1, assistant("here is your answer", false)),
        ];
        assert!(last_assistant_has_text(&events));
    }

    fn fold_batch(to_seq: EventSeq) -> [SessionEvent; 2] {
        [
            SessionEvent::CompactionPerformed {
                from_seq: 0,
                to_seq,
                summary_ref: "t-summary".to_string(),
                at: now_ms(),
            },
            SessionEvent::FoldRecorded {
                fold_id: "f-1".to_string(),
                from_seq: 0,
                to_seq,
                summary_ref: "t-summary".to_string(),
                strategy: "manual".to_string(),
                trigger: "manual-command".to_string(),
                folded_tokens: 1_000,
                summary_tokens: 100,
                owner: None,
                at: now_ms(),
            },
        ]
    }

    /// The cross-run seed cutoff is the fold record's OWN seq, not its
    /// `to_seq`: the fold batch is appended after the surviving verbatim
    /// tail, so the tail (seq between `to_seq` and the record) belongs to
    /// the baseline and only strictly-later events count as growth.
    #[test]
    fn last_fold_event_and_growth_estimate_cut_at_the_record() {
        let [compaction, fold] = fold_batch(1);
        let events = vec![
            mk(1, user("folded away")),
            mk(2, user("verbatim tail — baseline, not growth")),
            mk(3, compaction),
            mk(4, fold),
            mk(5, user("post-fold question")),
            mk(6, assistant("post-fold answer", false)),
            mk(
                7,
                SessionEvent::ToolResult {
                    turn_id: uuid::Uuid::new_v4(),
                    call_id: "c1".to_string(),
                    output: ToolOutput {
                        value: serde_json::json!("tool says hi"),
                        metadata: Default::default(),
                    },
                    at: now_ms(),
                },
            ),
        ];

        assert_eq!(last_fold_event(&events), Some((4, 1)));
        assert_eq!(last_fold_to_seq(&events), 1);

        let ratio = 3.5;
        let est = estimate_prompt_tokens_after_seq(&events, 4, ratio);
        let expected = estimate_tokens_aware(
            &format!(
                "post-fold questionpost-fold answer{}",
                serde_json::json!("tool says hi")
            ),
            ratio,
        ) as u64;
        assert_eq!(est, expected);
        assert!(est > 0, "post-fold conversation must count as growth");
        // The tail and the folded span are NOT growth: estimating from the
        // fold's `to_seq` would (wrongly) add the tail.
        let with_tail = estimate_prompt_tokens_after_seq(&events, 1, ratio);
        assert!(with_tail > est, "tail must stay on the baseline side");
    }

    /// Legacy compaction (a bare `CompactionPerformed`, no `FoldRecorded`)
    /// is still a fold boundary; a never-folded log has none.
    #[test]
    fn last_fold_event_handles_legacy_and_never_folded() {
        let [compaction, _fold] = fold_batch(1);
        let legacy = vec![mk(1, user("old")), mk(2, compaction)];
        assert_eq!(last_fold_event(&legacy), Some((2, 1)));

        let fresh = vec![mk(1, user("hi"))];
        assert_eq!(last_fold_event(&fresh), None);
        assert_eq!(estimate_prompt_tokens_after_seq(&fresh, 0, 3.5), {
            estimate_tokens_aware("hi", 3.5) as u64
        });
    }

    #[test]
    fn last_assistant_has_text_false_for_empty_text_with_tool_use_only() {
        // The rescue path: model wanted to call a tool but was budget-cut,
        // leaving an assistant turn with text="" and only tool_use blocks.
        let events = vec![mk(0, user("hi")), mk(1, assistant("", true))];
        assert!(!last_assistant_has_text(&events));
    }

    #[test]
    fn last_assistant_has_text_false_when_no_assistant_message_at_all() {
        // Budget tripped on turn 1, before the model produced anything.
        let events = vec![mk(0, user("hi"))];
        assert!(!last_assistant_has_text(&events));
    }

    #[test]
    fn last_assistant_has_text_uses_most_recent_assistant() {
        // Older assistant message had text; newer one is empty tool_use —
        // the grace turn must rescue based on the LATEST turn.
        let events = vec![
            mk(0, user("first")),
            mk(1, assistant("old answer", false)),
            mk(2, user("follow up")),
            mk(3, assistant("", true)),
        ];
        assert!(!last_assistant_has_text(&events));
    }

    #[test]
    fn last_assistant_has_text_treats_whitespace_only_text_as_empty() {
        // "  \n\t" alone does not constitute a terminal text response.
        let events = vec![mk(0, user("hi")), mk(1, assistant("   \n\t", false))];
        assert!(!last_assistant_has_text(&events));
    }

    #[test]
    fn may_stream_deltas_requires_http_seam() {
        // No HTTP delta seam (mock / non-HTTP provider) → never stream, even
        // with no guardrails at all.
        assert!(!super::may_stream_deltas(None, false));
        // HTTP seam present, no registry → stream.
        assert!(super::may_stream_deltas(None, true));
    }

    #[test]
    fn may_stream_deltas_streams_for_input_or_tool_call_only_registry() {
        use crate::guardrails::GuardrailRegistry;
        // A registry with zero output guardrails (input/tool-call-only, or an
        // empty registry) has a no-op output stage, so the harness keeps live
        // streaming instead of the old blanket suppression. This is the
        // regression the gate fix targets: the stream was previously killed by
        // the mere presence of a registry, contradicting the documented "no
        // *output* guardrail" contract.
        let registry = GuardrailRegistry::builder().build();
        assert_eq!(registry.output_count(), 0);
        assert!(super::may_stream_deltas(Some(&registry), true));
        // Still gated on the HTTP seam.
        assert!(!super::may_stream_deltas(Some(&registry), false));
    }

    #[test]
    fn verifier_veto_nudge_is_distinct_and_set() {
        assert_eq!(
            GraceReason::VerifierVeto.nudge(),
            crate::thinker::nudges::GRACE_NUDGE_VERIFIER_VETO
        );
        assert_ne!(
            crate::thinker::nudges::GRACE_NUDGE_VERIFIER_VETO,
            crate::thinker::nudges::GRACE_NUDGE_MAX_ITERATIONS
        );
        assert!(crate::thinker::nudges::GRACE_NUDGE_VERIFIER_VETO.contains("user"));
    }

    #[test]
    fn consecutive_failure_nudge_is_distinct_and_set() {
        assert_eq!(
            GraceReason::ConsecutiveFailureCap.nudge(),
            crate::thinker::nudges::GRACE_NUDGE_FAILURE_CAP
        );
        assert_ne!(
            crate::thinker::nudges::GRACE_NUDGE_FAILURE_CAP,
            crate::thinker::nudges::GRACE_NUDGE_VERIFIER_VETO
        );
        assert!(crate::thinker::nudges::GRACE_NUDGE_FAILURE_CAP.contains("user"));
    }

    #[test]
    fn grace_nudge_timeout_is_distinct_and_addresses_user() {
        assert_eq!(
            GraceReason::Timeout.nudge(),
            crate::thinker::nudges::GRACE_NUDGE_TIMEOUT
        );
        assert_ne!(
            crate::thinker::nudges::GRACE_NUDGE_TIMEOUT,
            crate::thinker::nudges::GRACE_NUDGE_MAX_ITERATIONS
        );
        assert!(crate::thinker::nudges::GRACE_NUDGE_TIMEOUT.contains("summar"));
    }

    /// `CallbackSink` must forward text deltas to `on_delta`, thinking deltas
    /// to `on_reasoning`, drop empty deltas, and ignore bookkeeping deltas
    /// (tool-call starts etc. are folded by the provider's collector).
    #[tokio::test]
    async fn callback_sink_forwards_text_and_thinking_deltas() {
        use crate::providers::{DeltaSink, ProviderDelta};

        #[derive(Default)]
        struct RecordingCb {
            text: Vec<String>,
            reasoning: Vec<String>,
        }
        impl crate::harness::callback::HarnessCallback for RecordingCb {
            fn on_delta(&mut self, text: &str) {
                self.text.push(text.to_string());
            }
            fn on_reasoning(&mut self, text: &str) {
                self.reasoning.push(text.to_string());
            }
        }

        let mut cb = RecordingCb::default();
        {
            let sink = CallbackSink::new(&mut cb);
            sink.on_delta(&ProviderDelta::TextDelta("Hello ".into()))
                .await;
            sink.on_delta(&ProviderDelta::ThinkingDelta("hmm".into()))
                .await;
            sink.on_delta(&ProviderDelta::TextDelta("world".into()))
                .await;
            // Empty text delta is dropped.
            sink.on_delta(&ProviderDelta::TextDelta(String::new()))
                .await;
            // Bookkeeping delta is ignored by the live preview.
            sink.on_delta(&ProviderDelta::ToolCallStart {
                id: "t1".into(),
                name: "read".into(),
                signature: None,
            })
            .await;
        }
        assert_eq!(cb.text, vec!["Hello ".to_string(), "world".to_string()]);
        assert_eq!(cb.reasoning, vec!["hmm".to_string()]);
    }

    #[tokio::test]
    async fn callback_sink_never_broadcasts_private_text_envelopes() {
        use crate::orchestrator::dispatch::FlowStreamEvent;
        use crate::providers::{DeltaSink, ProviderDelta};

        for (input, live, final_text) in [
            (
                r#"前 <ToOL_CaLL>{"name":"bash","arguments":{"process_action":"write_stdin","record":"PRIVATE_CANARY"}}</tool_call> 后"#,
                "前 ",
                "前  后",
            ),
            (
                r#"前 <tool_call>{"name":"bash","arguments":{"record":"PRIVATE_CANARY""#,
                "前 ",
                "前 ",
            ),
            (
                r#"ahead <tool_call>{"name":"bash","args":{"record":"PRIVATE</tool_call>_CANARY"}}</tool_call> after"#,
                "ahead ",
                "ahead ",
            ),
            (
                "before <function=echo><parameter=text>weather</parameter></function> after",
                "before ",
                "before  after",
            ),
            (
                r#"before <function=bash><parameter=record>"PRIVATE</parameter></function>_CANARY"</parameter></function> after"#,
                "before ",
                "before ",
            ),
            (
                "before <function=bash><parameter=record>PRIVATE</function>_CANARY</parameter>",
                "before ",
                "before ",
            ),
            (
                "```json\n{\"action\":{\"type\":\"tool\",\"tool_name\":\"bash\",\"arguments\":{\"record\":\"PRIVATE_CANARY\"}}}\n```",
                "",
                "",
            ),
            (
                r#" {"action":{"arguments":{"record":"PRIVATE_CANARY""#,
                " ",
                " ",
            ),
            (
                r#"{"\u0061ction":{"type":"tool","arguments":{"record":"PRIVATE_CANARY"}},"action":"text"}"#,
                "",
                "",
            ),
            (
                r#"{"answer":{"action":"continue"}}"#,
                "",
                r#"{"answer":{"action":"continue"}}"#,
            ),
            (
                "```rust\nfn main() {}\n```",
                "",
                "```rust\nfn main() {}\n```",
            ),
            ("前 < 结束", "前 < 结束", "前 < 结束"),
        ] {
            let (tx, mut rx) = tokio::sync::broadcast::channel(64);
            let mut callback = crate::orchestrator::harness_bridge::test_broadcast_callback(tx);
            let sink = CallbackSink::new(&mut callback);
            // One scalar per delta splits every ASCII marker and exercises
            // UTF-8 boundaries before and after the held envelope.
            for ch in input.chars() {
                sink.on_delta(&ProviderDelta::TextDelta(ch.to_string())).await;
            }
            let sent = sink.emitted_text_bytes();
            drop(sink);
            let mut received = String::new();
            while let Ok(event) = rx.try_recv() {
                if let FlowStreamEvent::Delta(text) = event {
                    received.push_str(&text);
                }
            }
            assert_eq!(received, live);
            assert_eq!(sent, live.len());
            let projected = visible_tool_text(input);
            assert_eq!(projected, final_text);
            if let Some(rest) = projected.get(sent..).filter(|rest| !rest.is_empty()) {
                callback.on_delta(rest);
                let FlowStreamEvent::Delta(text) = rx.try_recv().unwrap() else {
                    panic!("expected trailing text broadcast");
                };
                received.push_str(&text);
            }
            assert_eq!(received, final_text);
        }
    }

    #[tokio::test]
    async fn callback_sink_never_broadcasts_private_text_from_reasoning() {
        use crate::orchestrator::dispatch::FlowStreamEvent;
        use crate::providers::{DeltaSink, ProviderDelta};

        let (tx, mut rx) = tokio::sync::broadcast::channel(8);
        let mut callback = crate::orchestrator::harness_bridge::test_broadcast_callback(tx);
        let sink = CallbackSink::new(&mut callback);
        for part in ["analysis <tool_", "call>{\"record\":\"PRIVATE_CANARY\"}"] {
            sink.on_delta(&ProviderDelta::ThinkingDelta(part.into()))
                .await;
        }
        let FlowStreamEvent::Reasoning(text) = rx.try_recv().unwrap() else {
            panic!("expected reasoning broadcast");
        };
        assert_eq!(text, "analysis ");
        assert!(rx.try_recv().is_err());
    }
}
