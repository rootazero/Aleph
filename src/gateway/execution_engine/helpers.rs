//! Public helpers exposed for the `gateway_chat_*` integration tests.
//!
//! `run_dispatch_and_drain` is the minimum viable surface that Task 4c's
//! 6 integration tests exercise. It composes:
//!   1. `Orchestrator::dispatch` with a caller-built `FlowRequest`.
//!   2. A drain task that forwards `FlowStreamEvent`s through
//!      `event_drain::emit_flow_event` to the Gateway emitter.
//!   3. Await of the completion oneshot + mapping of `FlowOutcome` to the
//!      user-visible response string (loop-halt branches go through
//!      `i18n::render_loop_halt`, which dispatches on `terminate_reason`).
//!
//! The production `run_agent_loop` wraps this helper inside the provider
//! fallback retry loop; this module is the inner per-attempt dispatch body.

use crate::sync_primitives::Arc;

use std::time::Duration;

use tokio::sync::{broadcast, Mutex};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use super::event_drain::{
    emit_flow_event, emit_held_complete, hold_complete, DrainState, HeldComplete,
};
use super::ExecutionError;
use crate::gateway::event_emitter::EventEmitter;
use crate::gateway::i18n::{self, Locale};
use crate::orchestrator::{
    FlowError, FlowHistoryTurn, FlowInput, FlowOutcome, FlowRequest, FlowStreamEvent, Orchestrator,
};
use crate::providers::message::{ContentBlock, UnifiedMessage};
use crate::session::events::MessageContent;

/// Bound terminal delivery when a dropped completion or interrupted slash
/// command leaves a sender alive. Normal loop completion joins its drain
/// after the flow task has finished and its channel is closing.
pub(super) const TERMINAL_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// What a completed run is worth remembering, captured from the authoritative
/// [`FlowOutcome`] so the gateway can persist it onto the assistant message and
/// the session row. The Panel re-projects the occupancy onto its gauge when a
/// session is reloaded from history — the gauge no longer depends on a live
/// `run_complete` event surviving in memory.
///
/// No token counters: the session's `input_tokens` / `output_tokens` are folded
/// from the run's own `AssistantMessage.usage` (`session::usage_fold`) when the
/// projector lands the stamp this becomes. What rides here is only what that
/// fold cannot give — the occupancy snapshot, the priced cost, the model.
#[derive(Debug, Clone)]
pub struct RunContextOccupancy {
    /// Current window occupancy (provider-reported prompt tokens of the last
    /// call) — a SNAPSHOT of the last call, not a sum.
    pub context_tokens: u32,
    /// The model's authoritative context window (core's lookup, honoring overrides).
    pub context_window: u32,
    /// Run-cumulative token total — rides along for the gauge tooltip.
    pub total_tokens: u64,
    /// This run's cost in USD, or `None` when the price table could not produce
    /// one (unknown provider/model). `None` is NOT zero: the session's cumulative
    /// total accumulates only what it can actually price, so an unpriced run
    /// leaves the total honest-but-incomplete rather than silently understated by
    /// a fabricated $0.00.
    pub cost_usd: Option<f64>,
    pub cost_coverage: Option<aleph_protocol::team_usage::UsageCostTotal>,
    /// Model that served this run, and the provider that served it — the same
    /// pair the cost estimate is keyed on. Recorded onto `sessions.model` /
    /// `sessions.model_provider`, whose only writer was the dead
    /// `LlmCallStarted` event and which therefore read back NULL forever.
    pub model: Option<String>,
    /// Provider id behind [`model`](Self::model).
    pub model_provider: Option<String>,
}

impl RunContextOccupancy {
    // Keep the latest window and route, but account for every completed phase.
    fn include_previous_phase(&mut self, previous: Self) {
        self.total_tokens = self.total_tokens.saturating_add(previous.total_tokens);
        if let Some(cost) = previous.cost_usd {
            self.cost_usd = Some(self.cost_usd.unwrap_or_default() + cost);
        }
        if let Some(coverage) = previous.cost_coverage {
            self.cost_coverage.get_or_insert_default().merge(&coverage);
        }
    }
}

/// Values produced inside the run and consumed after the session slot is released.
#[derive(Default)]
pub(crate) struct RunOutput {
    pub occupancy: std::sync::Mutex<Option<RunContextOccupancy>>,
    pub(super) cancellation_complete_sent: std::sync::OnceLock<()>,
    pub(super) mode: std::sync::OnceLock<super::turn_mode::ResolvedMode>,
    pub(super) compaction: std::sync::OnceLock<CompactionTarget>,
    pub(super) directory_turn:
        std::sync::OnceLock<Arc<crate::tools::directory_transition::DirectoryTurn>>,
    switched_request: std::sync::OnceLock<super::RunRequest>,
}

impl RunOutput {
    /// Only a verified model transition changes this run. A manual selection
    /// in the session store belongs to a later turn.
    pub(super) fn start_directory_phase(
        &self,
        active: &mut super::ActiveRun,
        initial: &super::RunRequest,
        binding: &crate::projects::DirectoryBinding,
        remaining_iterations: Option<u32>,
    ) -> Result<&super::RunRequest, ExecutionError> {
        let invalid = || ExecutionError::Failed("invalid session directory transition".into());
        let cwd = &binding.selection.as_ref().ok_or_else(invalid)?.cwd;
        if active.owned_worktree || active.request.session_key != initial.session_key {
            return Err(invalid());
        }
        let mut next = initial.clone();
        next.attachments.clear();
        next.max_iterations_override = remaining_iterations;
        next.workspace_override = Some(crate::sandbox::context::ExecWorkspace::Directory(
            cwd.clone(),
        ));
        next.metadata
            .insert("project_root".into(), cwd.display().to_string());
        next.metadata.insert(
            crate::projects::DIRECTORY_KEY.into(),
            serde_json::to_string(binding).map_err(|_| invalid())?,
        );
        self.switched_request.set(next).map_err(|_| invalid())?;
        let next = self.switched_request.get().ok_or_else(invalid)?;
        active.request = next.clone();
        Ok(next)
    }

    pub(super) fn final_request<'a>(
        &'a self,
        initial: &'a super::RunRequest,
    ) -> &'a super::RunRequest {
        self.switched_request.get().unwrap_or(initial)
    }
}

#[cfg(test)]
pub(crate) async fn assert_selected_run(
    request: &super::RunRequest,
    expected: &crate::projects::DirectoryBinding,
) {
    use crate::memory::project_scope::{project_memory_id, session_write_id};
    let selected = expected.selection.as_ref().unwrap();
    let directory = crate::gateway::busy_queue::validated_directory(request).unwrap();
    assert_eq!(directory.as_ref(), Some(expected));
    super::run_loop::with_workspace_context(
        request,
        request.workspace_path().unwrap().to_owned(),
        directory,
        async {
            assert_eq!(
                crate::sandbox::context::current_exec_workspace().as_ref(),
                Some(&selected.cwd)
            );
            assert_eq!(
                crate::tools::fs_scope::current().unwrap().base,
                selected.cwd
            );
            assert_eq!(crate::projects::current_binding().as_ref(), Some(expected));
            assert_eq!(
                session_write_id("main", false, None),
                project_memory_id("main", None, &selected.project_root)
            );
        },
    )
    .await
    .unwrap();
}

#[derive(Clone)]
pub(super) struct CompactionTarget {
    pub partition: String,
    pub scope: Option<crate::scope::ScopeAttribution>,
}

impl CompactionTarget {
    pub(super) fn capture(agent: &str, project_scoped: bool) -> Self {
        Self {
            partition: crate::memory::project_scope::session_write_id(
                agent,
                project_scoped,
                crate::projects::current_project_root().as_deref(),
            ),
            scope: crate::scope::current_scope(),
        }
    }
}

pub(super) fn run_meta_event(
    run_id: &str,
    occupancy: Option<RunContextOccupancy>,
    at: crate::session::events::Timestamp,
) -> crate::session::events::SessionEvent {
    let (gauge, cost_usd, cost_coverage, model, model_provider) = match occupancy {
        Some(occ) => (
            (
                Some(occ.context_tokens),
                Some(occ.context_window),
                Some(occ.total_tokens),
            ),
            occ.cost_usd,
            occ.cost_coverage,
            occ.model,
            occ.model_provider,
        ),
        None => ((None, None, None), None, None, None, None),
    };
    crate::session::events::SessionEvent::AssistantRunMeta {
        answer: None,
        turn_id: uuid::Uuid::new_v4(),
        run_id: run_id.to_string(),
        author_agent_id: crate::gateway::handoff::AdmittedTurn::author(run_id),
        context_tokens: gauge.0,
        context_window: gauge.1,
        total_tokens: gauge.2,
        cost_usd,
        cost_coverage,
        model,
        model_provider,
        at,
    }
}

/// Emit the post-run `AssistantRunMeta` for `run_id` — the stamp the projector
/// lands on the run's last assistant row (run_id join, context gauge, priced
/// cost, serving model) and bills the session from. Best-effort, returns `()`:
/// the harness already emitted the `AssistantMessage` row, so a lost stamp
/// costs this run its gauge on reload and its bill on the session row, never
/// the reply. A refused append is `warn!`ed, not swallowed: a meta that never
/// landed is a run the session row under-counts, and that has to be visible
/// somewhere.
///
/// Emitted for EVERY completed run. `None` occupancy means the run resolved
/// no gauge: no usage was reported and no window was known — a provider that
/// reports no usage, a hook that stopped the run before its first Think, a
/// loop that returned before it. The assistant row may well exist (the
/// usage-less provider wrote one), so the meta still goes out with the three
/// gauge fields `None` and the run_id join lands on whatever row the run
/// produced; the projector stamps the gauge only when it is there, and a
/// meta for a run with no row at all is finalised there, not retried. The
/// all-zeros meta that used to stand in for `None` is gone: a fabricated 0
/// read as a measurement on the Panel gauge.
pub(super) async fn stamp_run_meta(
    svc: Option<&dyn crate::session::service::SessionService>,
    session_key: &crate::routing::session_key::SessionKey,
    run_id: &str,
    occupancy: Option<RunContextOccupancy>,
    answer: Option<crate::session::service::AnswerStamp>,
) {
    let Some(svc) = svc else {
        // Degraded, not missing: the harness holds its own service handle and
        // already emitted the AssistantMessage row, so no content is lost —
        // only this stamp (Panel context gauge + workspace trace + this run's
        // bill) is. Same condition, same level as the hook-stop journal
        // (`run_loop::journal_hook_stop_with`).
        warn!(
            session_key = %session_key.to_key_string(),
            run_id,
            "session/service capability absent; skipped run_id/occupancy stamp — see `al doctor`"
        );
        return;
    };
    let event = run_meta_event(run_id, occupancy, crate::session::events::now_ms());
    let result = match answer {
        Some(stamp) => svc.emit_answer_stamp(session_key, event, stamp).await,
        None => svc.emit_event(session_key, event).await,
    };
    if let Err(e) = result {
        warn!(
            session_key = %session_key.to_key_string(),
            run_id,
            error = %e,
            "run meta append failed; session not billed for this run"
        );
    }
}

/// Convert a `Vec<UnifiedMessage>` loop-history into an `orchestrator::FlowInput::History`.
///
/// The harness's `seed_session` replays each turn as the corresponding session
/// event before emitting the trailing user prompt. Only text content survives
/// this conversion — a turn carrying attachments goes through
/// `FlowInput::Multimodal` instead, which seeds the new user message with its
/// image blocks (see `run_loop::inner`).
///
/// `prompt` is the fresh user message that triggered this run.
#[must_use]
pub fn history_to_flow_input(history: Vec<UnifiedMessage>, prompt: String) -> FlowInput {
    let turns: Vec<FlowHistoryTurn> = history
        .into_iter()
        .filter_map(|msg| match msg {
            UnifiedMessage::User { content } => Some(FlowHistoryTurn::User(MessageContent {
                text: extract_text(&content),
                blocks: Vec::new(),
                thinking: None,
                thinking_signature: None,
            })),
            UnifiedMessage::Assistant { content } => {
                Some(FlowHistoryTurn::Assistant(MessageContent {
                    text: extract_text(&content),
                    blocks: Vec::new(),
                    thinking: None,
                    thinking_signature: None,
                }))
            }
            // ToolResult messages are part of the Think→Act cadence; the
            // harness re-emits them from its own session log on replay so we
            // do not reproject them into history turns here.
            _ => None,
        })
        .collect();
    FlowInput::History { turns, prompt }
}

fn extract_text(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// Outcome classification for the dispatch path. Lets the outer `run_agent_loop`
/// retry loop distinguish transient provider failures (eligible for fallback
/// retry) from terminal errors.
#[derive(Debug)]
pub enum DispatchFailure {
    /// Transient provider failure. Caller may retry with a different provider.
    Transient { provider: String, message: String },
    /// Flow-level cancellation (caller or deadline).
    Cancelled,
    /// Any non-transient dispatch failure.
    Fatal(String),
}

impl std::fmt::Display for DispatchFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transient { provider, message } => {
                write!(f, "transient harness error ({provider}): {message}")
            }
            Self::Cancelled => write!(f, "flow dispatch cancelled"),
            Self::Fatal(msg) => write!(f, "{msg}"),
        }
    }
}

/// The `ExecutionError` a dispatch failure presents as.
///
/// Split out from the `From` impl below because the pre-outcome receipt path
/// (`emit_error_run_complete`) only holds a borrow, and a second `match` there
/// would be a second answer to "which receipt does this failure earn" — free to
/// drift from this one.
fn execution_error_for(err: &DispatchFailure) -> ExecutionError {
    match err {
        DispatchFailure::Cancelled => ExecutionError::Cancelled,
        other => ExecutionError::Orchestrator(other.to_string()),
    }
}

impl From<DispatchFailure> for ExecutionError {
    fn from(err: DispatchFailure) -> Self {
        execution_error_for(&err)
    }
}

/// Dispatch one chat turn through the Orchestrator and drain events to the
/// supplied emitter. Returns the final user-visible response string.
///
/// # Behaviour
/// * Calls `orchestrator.dispatch(req)` and spawns a drain task consuming
///   the event stream.
/// * Awaits the completion oneshot; maps `FlowError` to `ExecutionError::Orchestrator`
///   (callers classify `FlowError::Transient` vs `Internal` separately for
///   the outer retry loop).
/// * Maps `FlowOutcome.hit_limit` + empty `final_text` through
///   `i18n::render_loop_halt(terminate_reason, ...)`; otherwise returns
///   `final_text`.
///
/// # Cancellation
/// `cancel_token.cancel()` is forwarded to the orchestrator by the caller via
/// the `FlowHandle.cancel` token the dispatch returns. When the cancel arrives
/// the harness returns `FlowError::Cancelled`, which `map_flow_error` turns
/// into `DispatchFailure::Cancelled` and `execution_error_for` into
/// `ExecutionError::Cancelled` — NOT the `Orchestrator(..)` string this line
/// used to claim, which mattered because `Cancelled` is the one arm that earns
/// its own receipt (`ReceiptKind::Cancelled`) rather than the generic one.
pub async fn run_dispatch_and_drain(
    orchestrator: Arc<Orchestrator>,
    req: FlowRequest,
    emitter: Arc<dyn EventEmitter>,
    run_id: &str,
    cancel_token: CancellationToken,
    locale: Locale,
) -> Result<String, ExecutionError> {
    // Integration-test wrapper: occupancy persistence is the production loop's
    // concern, so discard it through a throwaway slot.
    let output = RunOutput::default();
    run_dispatch_and_drain_classified(
        orchestrator,
        req,
        emitter,
        run_id,
        cancel_token,
        locale,
        &output,
        // Never withholds the terminal frame: this wrapper has no retry loop
        // above it, so an attempt of its is always the run's last word.
        false,
        None,
    )
    .await
    .map_err(ExecutionError::from)
}

/// Same as `run_dispatch_and_drain` but returns a classified `DispatchFailure`
/// so the outer retry loop can distinguish retryable transient errors.
/// Used by `run_agent_loop` in production; integration tests use the simpler
/// `run_dispatch_and_drain` wrapper above.
pub(crate) async fn run_dispatch_and_drain_classified(
    orchestrator: Arc<Orchestrator>,
    req: FlowRequest,
    emitter: Arc<dyn EventEmitter>,
    run_id: &str,
    cancel_token: CancellationToken,
    locale: Locale,
    output: &RunOutput,
    may_retry: bool,
    chat_cancellation: Option<&crate::gateway::execution_adapter::ChatRunCancellation>,
) -> Result<String, DispatchFailure> {
    // Session this run's provider dials are witnessed under. Captured before
    // `req` moves into the dispatch; the drain below reads the witness at the
    // terminal frame, and the second copy serves the path where the drain never
    // saw that frame.
    // rust-doctor-disable-next-line excessive-clone
    let witness_session = req.session_hint.clone();
    // rust-doctor-disable-next-line excessive-clone
    let witness_session_for_fallback = witness_session.clone();

    let child_cancel = cancel_token.child_token();
    let handle = match chat_cancellation {
        Some(cancellation) => {
            orchestrator
                .dispatch_chat_attempt(req, cancellation, may_retry, child_cancel)
                .await
        }
        None => orchestrator.dispatch_with_cancel(req, child_cancel).await,
    }
    .map_err(map_flow_error)?;
    // 2. Drain task. Resolves to the *prepared but unsent* terminal frame
    //    (`Some`) when the harness broadcast `Complete`, and to `None` when it
    //    never did — so step 4 can emit a safety-net `RunComplete` in the rare
    //    case the broadcast channel lagged past that frame.
    //
    //    It stops short of sending because the decision is not the drain's to
    //    make: a failed attempt the outer loop is about to retry must not
    //    broadcast a terminal frame at all, and that classification does not
    //    exist until `handle.completion` has resolved below. See
    //    [`HeldComplete`].
    let drain_state = Arc::new(Mutex::new(DrainState::default()));
    let drain: tokio::task::JoinHandle<Option<HeldComplete>> = tokio::spawn({
        let emitter = emitter.clone();
        let run_id = run_id.to_string();
        let drain_state = drain_state.clone();
        let cancel = cancel_token.clone();
        let mut events = handle.events;
        async move {
            loop {
                if cancel.is_cancelled() {
                    return None;
                }
                match events.recv().await {
                    Ok(FlowStreamEvent::Complete(outcome)) => {
                        // The route correction has to precede the terminal
                        // frame, not follow the dispatch: channel replies append
                        // their fallback notice while flushing on `Complete`, so
                        // a `ModelResolved` emitted after this point sets
                        // `fallback_info` that nothing will ever read.
                        emit_route_correction(
                            &emitter,
                            &run_id,
                            witness_session.as_deref(),
                            &drain_state,
                        )
                        .await;
                        return match hold_complete(&emitter, &run_id, &drain_state, outcome).await {
                            Ok(held) => Some(held),
                            Err(e) => {
                                warn!(run_id = %run_id, error = %e, "terminal flush failed");
                                None
                            }
                        };
                    }
                    Ok(event) => {
                        if let Err(e) =
                            emit_flow_event(event, &emitter, &run_id, &drain_state).await
                        {
                            warn!(run_id = %run_id, error = %e, "emit_flow_event failed");
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => return None,
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        warn!(n, run_id = %run_id, "orchestrator stream lagged; dropping frames");
                    }
                }
            }
        }
    });

    // 3. Await the harness completion, not just the end of the event drain.
    let outcome: FlowOutcome = match handle.completion.await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(e)) => {
            // Two shapes reach here and only one of them needs a synthesized
            // terminal frame.
            //
            // A run that failed *inside* the harness loop has already settled:
            // `AgentHarnessRunner::run` reads the terminate reason / token
            // breakdown / cost / tool timeline on both arms and broadcasts
            // `FlowStreamEvent::Complete` before returning the error, so the
            // drain forwarded a `RunComplete` carrying the real numbers.
            // Synthesizing a second one here would overwrite that with zeros
            // for every consumer that takes the first terminal frame it sees
            // (`reply_emitter::streaming::run_complete_handled`).
            //
            // A run that failed *before* the loop started (unknown agent /
            // flow, cancelled at admission) never constructed a
            // `BroadcastCallback`, so the drain only exits when the channel
            // closes and no terminal event ever arrived. That one still needs
            // the safety net, or channel/Panel consumers hang on a run end
            // that never comes. `complete_forwarded` is the discriminator —
            // the drain reports whether it actually forwarded the frame.
            let held = drain.await.ok().flatten();
            emit_route_correction(
                &emitter,
                run_id,
                witness_session_for_fallback.as_deref(),
                &drain_state,
            )
            .await;
            // Both halves of this line were fixed independently and both are
            // load-bearing: the `held` guard stops a synthetic zeroed frame
            // from overwriting the real one the drain prepared, and the receipt
            // text stops the flattened internal chain from being pushed to a
            // bound channel as the assistant's answer. Dropping either one
            // restores a shipped defect.
            // The engine reports this as RunError. A synthetic RunComplete
            // would claim a terminal record the session store could not confirm.
            if matches!(e, FlowError::ReceiptUnavailable) {
                return Err(map_flow_error(e));
            }
            let failure = map_flow_error(e);
            // The third guard, and the newest: an attempt the caller is about
            // to retry says nothing terminal at all. Its numbers are real but
            // they are not the run's, and the next attempt's frame is — a
            // client keeping the last terminal frame it saw would otherwise
            // report the run as whatever the final, instant, zeroed retry did.
            let superseded_by_a_retry =
                may_retry && matches!(failure, DispatchFailure::Transient { .. });
            // Managed failures get their one scoped RunError from execute().
            if chat_cancellation.is_none() && !superseded_by_a_retry {
                output
                    .emit_failure_complete(&emitter, run_id, held, &failure, locale)
                    .await;
            }
            return Err(failure);
        }
        Err(e) => {
            // The flow task died without answering (panic / abort). The drain
            // may still have prepared a terminal frame; nothing else will send
            // it, and a client that never sees one waits forever. Not gated on
            // `may_retry`: a dropped completion is not something the outer loop
            // classifies as transient, so this attempt is the run's last word.
            // Why the settle below is bounded — and why only here — is in
            // `settle_dropped_completion`'s doc, next to the code that does it.

            let failure = DispatchFailure::Fatal(format!("completion dropped: {e}"));
            if chat_cancellation.is_some() {
                drain.abort();
            } else {
                settle_dropped_completion(
                    &emitter,
                    run_id,
                    drain,
                    &failure,
                    locale,
                    TERMINAL_DRAIN_GRACE,
                )
                .await;
            }
            return Err(failure);
        }
    };

    // Capture what this run is worth remembering: the authoritative
    // context-window occupancy (so the gauge survives a session reload) and the
    // USD it spent + the model that served it (so the session row's cost and
    // model are real). The session's TOKEN counters are not captured here —
    // the projector folds them from the run's own `AssistantMessage.usage`.
    //
    // The gauge fields require a real LLM call AND a resolved window; the cost
    // and model only require that tokens moved. A run that spent tokens without
    // a usable window still records its cost — otherwise the session cost would
    // quietly skip it. A run that did nothing at all leaves the slot untouched.
    // A completed directory phase can precede another successful phase.
    // Transient attempts return before reaching this slot.
    let spent = outcome.token_breakdown != crate::orchestrator::dispatch::TokenBreakdown::default();
    if (outcome.context_tokens > 0 && outcome.context_window > 0)
        || spent
        || outcome.cost_coverage.is_some()
    {
        if let Ok(mut slot) = output.occupancy.lock() {
            let mut latest = RunContextOccupancy {
                context_tokens: outcome.context_tokens,
                context_window: outcome.context_window,
                total_tokens: u64::from(outcome.total_tokens),
                // `CostStatus::Unknown` ⇒ no estimate exists. Record `None`, not
                // 0.0 — see the field doc.
                cost_usd: outcome
                    .estimated_cost
                    .as_ref()
                    .and_then(|c| match c.status {
                        crate::pricing::CostStatus::Complete
                        | crate::pricing::CostStatus::PartialMissingPrice => Some(c.usd),
                        crate::pricing::CostStatus::Unknown => None,
                    }),
                cost_coverage: outcome.cost_coverage.clone(),
                model: outcome.serving_model.clone(),
                model_provider: outcome.serving_provider.clone(),
            };
            if let Some(previous) = slot.take() {
                latest.include_previous_phase(previous);
            }
            *slot = Some(latest);
        }
    }

    // 4. Let the drain task finish forwarding any in-flight events. The
    //    drain is the single source of the terminal `RunComplete` (the
    //    degenerate duplicate previously emitted by `ExecutionEngine::
    //    execute` is gone); if the drain missed the `Complete` frame,
    //    re-emit it here from the authoritative `FlowOutcome` so channel
    //    and Panel consumers still observe the run end — with the full
    //    enriched summary instead of an all-zeros placeholder.
    let held = drain.await.ok().flatten();
    // The same run continues in the newly committed directory. Drain this
    // phase's tool events, but keep cancellation and terminal emission open.
    if crate::tools::directory_transition::ready() {
        return Ok(String::new());
    }
    // The real harness settles before its durable marker. This also fences
    // runners that produce only a FlowOutcome, with no durable marker.
    if let Some(cancellation) = chat_cancellation {
        cancellation
            .begin_terminal_commit()
            .map_err(|_| DispatchFailure::Cancelled)?;
    }
    if let Some(held) = held {
        // A successful attempt always speaks: `may_retry` is irrelevant here
        // because there is nothing left to supersede it.
        if let Err(err) = emit_held_complete(&emitter, run_id, &held).await {
            warn!(run_id, error = %err, "failed to emit the held RunComplete");
        }
    } else {
        // The drain never reached its correction either, so make it here — still
        // ahead of the terminal frame, which is the ordering channel replies
        // depend on. A no-op if the drain already took the witness.
        emit_route_correction(
            &emitter,
            run_id,
            witness_session_for_fallback.as_deref(),
            &drain_state,
        )
        .await;
        // No plan: this fallback fires precisely when the drain never saw the
        // `Complete` frame, so its latched execution list is unavailable here.
        let summary = super::event_drain::build_run_summary(&outcome, None);
        let seq = emitter.next_seq();
        // Run-skeleton event → `warn` on send failure, matching the emit-tier
        // policy the trait's default methods apply (decorative events stay at
        // `debug`). This second `RunComplete` producer used to discard the
        // error, so the one path where the terminal frame is *most* likely to
        // be missed failed invisibly.
        if let Err(e) = emitter
            .emit(crate::gateway::event_emitter::StreamEvent::RunComplete {
                run_id: run_id.to_string(),
                seq,
                summary,
                total_duration_ms: outcome.duration_ms,
            })
            .await
        {
            tracing::warn!(
                run_id,
                error = %e,
                "failed to emit the drain-fallback RunComplete stream event"
            );
        }
    }

    // 5. Map `hit_limit` → i18n loop-halt message, dispatched on the rich
    //    `terminate_reason` so the user gets root-cause-specific advice
    //    instead of a one-size-fits-all "raise max_iterations" blob.
    let response = if outcome.hit_limit && outcome.final_text.is_empty() {
        i18n::render_loop_halt(
            &outcome.terminate_reason,
            outcome.iterations as usize,
            outcome.tool_calls_made as usize,
            locale,
        )
    } else {
        outcome.final_text
    };
    Ok(response)
}

/// Say the run's last word after the flow task died without answering.
///
/// Split out of the arm that calls it because the arm itself is unreachable
/// from a test: `run_dispatch_and_drain_classified` takes a concrete
/// `Arc<Orchestrator>`, and reaching `handle.completion.await == Err(_)`
/// requires a flow task that panics or is aborted after dispatch — so the
/// grace window below shipped on source reasoning alone, with no test that had
/// ever entered this branch. As a function over the drain handle it is
/// directly answerable: hand it a join that never returns and assert a
/// terminal frame comes out anyway.
///
/// **Why bounded, and only here.** The two ordinary arms join the drain
/// knowing the flow task finished, so its event channel is on its way closed.
/// This one runs precisely when it did *not* finish, and nothing proves the
/// broadcast sender went with it — an unbounded join would park the run's last
/// word forever. On expiry the drain task stays detached, which is what this
/// arm did before the frame was withheld at all.
///
/// `grace` is a parameter rather than a read of [`TERMINAL_DRAIN_GRACE`] so a
/// test can state the boundary it is asserting instead of inheriting it.
async fn settle_dropped_completion(
    emitter: &Arc<dyn EventEmitter>,
    run_id: &str,
    drain: tokio::task::JoinHandle<Option<HeldComplete>>,
    failure: &DispatchFailure,
    locale: Locale,
    grace: Duration,
) {
    let held = match tokio::time::timeout(grace, drain).await {
        Ok(joined) => joined.ok().flatten(),
        Err(_) => None,
    };
    if let Err(err) = emit_error_run_complete(emitter, run_id, held, failure, locale).await {
        warn!(run_id, error = %err, "failed to emit the dropped-completion RunComplete");
    }
}

/// Emit the `ModelResolved` correction, if this run's provider dials ended up
/// somewhere other than where the walk set out for.
///
/// The runner's `ModelResolved` states which initial binding it acquired,
/// before any dial. The failover walk records what actually answered
/// ([`route_witness`](crate::providers::route_witness)) and this turns that into
/// the `is_fallback` flag every user-visible fallback notice gates on — Panel,
/// TUI, CLI and the channel reply line.
///
/// Silent when nothing deviated, which is the overwhelmingly common case: all
/// four surfaces render nothing on the happy path, and announcing the model on
/// every run would be noise.
///
/// Taking (not reading) the witness is deliberate — it keeps the map bounded and
/// stops one run's migration from being re-announced by the next.
async fn emit_route_correction(
    emitter: &Arc<dyn EventEmitter>,
    run_id: &str,
    session: Option<&str>,
    state: &Arc<Mutex<DrainState>>,
) {
    let Some(session) = session else {
        return;
    };
    let Some(witness) = crate::providers::route_witness::take(session) else {
        return;
    };
    let initial_model = state.lock().await.initial_model.clone();
    let Some(model_info) = correction_for(&witness, initial_model.as_ref()) else {
        return;
    };
    tracing::info!(
        run_id,
        original = %witness.first.label(),
        served_provider = %witness.served.provider,
        served_model = %witness.served.label(),
        reason = ?witness.reason,
        "run serving model differs from initial route attribution"
    );
    if let Err(e) = emitter
        .emit(crate::gateway::event_emitter::StreamEvent::ModelResolved {
            run_id: run_id.to_string(),
            model_info,
        })
        .await
    {
        tracing::warn!(
            run_id,
            error = %e,
            "failed to emit the fallback ModelResolved correction"
        );
    }
}

/// Turn a route witness into the `ModelInfo` the correction carries, or `None`
/// when the run was served by what it set out for.
///
/// Split out of [`emit_route_correction`] so the decision is testable without an
/// emitter: this is the sole producer of `is_fallback: true` in the whole
/// system, and every user-visible fallback notice hangs off it.
fn correction_for(
    witness: &crate::providers::route_witness::RouteWitness,
    initial: Option<&crate::providers::health::ModelInfo>,
) -> Option<crate::providers::health::ModelInfo> {
    if !witness.answered {
        return None;
    }
    let model = witness.served.label();
    let provider = &witness.served.provider;
    let deviated = witness.deviated();
    let changed =
        initial.is_some_and(|initial| initial.provider != *provider || initial.model != model);
    if !deviated && !changed {
        return None;
    }
    let ignored_pin = initial
        .filter(|info| info.is_fallback)
        .and_then(|info| info.original_model.clone());
    Some(crate::providers::health::ModelInfo {
        model,
        provider: provider.clone(),
        is_fallback: deviated || ignored_pin.is_some(),
        original_model: ignored_pin.or_else(|| deviated.then(|| witness.first.label())),
        fallback_reason: witness.reason,
    })
}

impl RunOutput {
    async fn emit_failure_complete(
        &self,
        emitter: &Arc<dyn EventEmitter>,
        run_id: &str,
        held: Option<HeldComplete>,
        failure: &DispatchFailure,
        locale: Locale,
    ) {
        match emit_error_run_complete(emitter, run_id, held, failure, locale).await {
            Ok(()) if matches!(failure, DispatchFailure::Cancelled) => {
                self.cancellation_complete_sent.get_or_init(|| ());
            }
            Err(err) => warn!(run_id, error = %err, "failed to emit the error-path RunComplete"),
            Ok(()) => {}
        }
    }
}

/// # Why the text comes from `user_receipt` and not from `{err}`
///
/// `summary.final_response` is not a log line — `OriginFanoutEmitter` reads it
/// off this very event and pushes it to the bound channel as the run's answer,
/// with only `sanitize_final_response` (a `<think>` stripper) in the way. This
/// used to format the error directly, so a channel-bound `goal`/`loop`
/// continuation that failed pre-outcome received
/// `"Run failed before completion: flow: internal dispatch error: …"` as the
/// assistant's reply — precisely the flattened internal chain
/// [`ExecutionError::user_receipt`] calls itself the single source of truth for
/// suppressing, and `mod.rs` claims never reaches a user surface. Reaching it
/// is not exotic either: `FlowError::Cancelled` resolves here, so every
/// cancelled channel-bound run took that path. It was also hardcoded English on
/// a path that already carries a `Locale`.
///
/// The synthetic `RunComplete` itself stays: `OriginFanoutEmitter` mirrors only
/// `RunComplete` (`_ => None` for everything else), so dropping the text would
/// leave channel-bound runs silent instead of merely terse.
async fn emit_error_run_complete(
    emitter: &Arc<dyn EventEmitter>,
    run_id: &str,
    held: Option<HeldComplete>,
    failure: &DispatchFailure,
    locale: Locale,
) -> Result<(), crate::gateway::event_emitter::EventEmitError> {
    if let Some(held) = held {
        return emit_held_complete(emitter, run_id, &held).await;
    }
    let summary = pre_outcome_summary(failure, locale);
    let seq = emitter.next_seq();
    emitter
        .emit(crate::gateway::event_emitter::StreamEvent::RunComplete {
            run_id: run_id.to_string(),
            seq,
            summary,
            total_duration_ms: 0,
        })
        .await
}

/// The summary a run that died before producing any outcome reports.
///
/// Split out of [`emit_error_run_complete`] so the one field that must not be
/// guessed is testable without an emitter.
///
/// `terminate_reason` is deliberately cleared. `build_run_summary` derives it
/// from the `FlowOutcome`, and `FlowOutcome::default()` carries
/// `TerminateReason::Completed` — so the synthesized frame used to tell four
/// live renderers (`reply_emitter::streaming::cap_notice_for`, the TUI run
/// footer, `aleph exec`, `aleph watch`) that a run which never started had
/// *completed*. All four treat a missing reason as "say nothing", which is the
/// only honest answer here: this path knows the run failed and knows nothing
/// about how it terminated.
/// The summary a pre-outcome failure reports, and the two things it must not
/// get wrong.
///
/// **`terminate_reason` must be `None`.** `build_run_summary` derives it from
/// the `FlowOutcome`, and `FlowOutcome::default()` carries
/// `TerminateReason::Completed` — so the synthesized frame used to tell four
/// live renderers that a run which never started had *completed*, and all four
/// read `"completed"` as "nothing worth saying".
///
/// **`final_response` must be the localized receipt, not `{err}`.** This field
/// is not a log line: `OriginFanoutEmitter` reads it off this very event and
/// pushes it to the bound channel as the run's ANSWER, with only a `<think>`
/// stripper in the way. Formatting the error directly sent a channel-bound
/// `goal`/`loop` continuation `"Run failed before completion: flow: internal
/// dispatch error: …"` as the assistant's reply — the flattened internal chain
/// [`ExecutionError::user_receipt`] calls itself the single source of truth for
/// suppressing. `FlowError::Cancelled` resolves here, so every cancelled
/// channel-bound run took that path, in hardcoded English on a path that
/// already carries a `Locale`.
///
/// The two were fixed on separate branches within days of each other and the
/// merge kept both; either one alone leaves a shipped defect.
fn pre_outcome_summary(
    failure: &DispatchFailure,
    locale: Locale,
) -> crate::gateway::event_emitter::RunSummary {
    let outcome = crate::orchestrator::dispatch::FlowOutcome::default();
    let mut summary = super::event_drain::build_run_summary(&outcome, None);
    summary.terminate_reason = None;
    summary.final_response = Some(execution_error_for(failure).user_receipt(locale).1);
    summary
}

fn map_flow_error(err: FlowError) -> DispatchFailure {
    match err {
        FlowError::Cancelled => DispatchFailure::Cancelled,
        FlowError::Transient { provider, message } => {
            DispatchFailure::Transient { provider, message }
        }
        other => DispatchFailure::Fatal(format!("flow: {other}")),
    }
}

#[cfg(test)]
mod route_correction_tests {
    fn correction_for(witness: &RouteWitness) -> Option<crate::providers::health::ModelInfo> {
        super::correction_for(witness, None)
    }
    use crate::providers::route_witness::{Dialed, RouteWitness};

    fn witness(first: Dialed, served: Dialed) -> RouteWitness {
        RouteWitness {
            first,
            served,
            answered: true,
            reason: None,
        }
    }

    #[test]
    fn model_policy_correction_carries_only_the_closed_failure_reason() {
        let mut route = witness(Dialed::endpoint("primary"), Dialed::endpoint("fallback"));
        route.reason = Some(crate::providers::route_witness::FailoverReason::RateLimited);
        let info = serde_json::to_value(correction_for(&route).unwrap()).unwrap();
        assert_eq!(info["fallback_reason"], "rate_limited");
        assert_eq!(info["provider"], "fallback");
    }

    #[test]
    fn a_run_served_by_its_first_choice_produces_no_correction() {
        // The happy path, and the overwhelmingly common one. Emitting here
        // would announce the model on every single run across four surfaces.
        let w = witness(
            Dialed::new("openai", Some("gpt-5".into())),
            Dialed::new("openai", Some("gpt-5".into())),
        );
        assert!(correction_for(&w).is_none());
    }

    #[test]
    fn a_promotion_before_the_first_dial_corrects_the_banner_and_keeps_the_ignored_pin() {
        let dial = Dialed::new("new-primary", Some("new-model".into()));
        let mut w = witness(dial.clone(), dial);
        let mut initial = crate::providers::health::ModelInfo {
            model: "old-model".into(),
            provider: "old-primary".into(),
            is_fallback: true,
            original_model: Some("ignored-pin".into()),
            fallback_reason: None,
        };
        assert!(!w.deviated());
        let corrected = super::correction_for(&w, Some(&initial)).unwrap();
        assert_eq!(corrected.provider, "new-primary");
        assert_eq!(corrected.model, "new-model");
        assert!(corrected.is_fallback);
        assert_eq!(corrected.original_model.as_deref(), Some("ignored-pin"));
        initial.is_fallback = false;
        initial.original_model = None;
        assert!(
            !super::correction_for(&w, Some(&initial))
                .unwrap()
                .is_fallback
        );
        w.answered = false;
        assert!(super::correction_for(&w, Some(&initial)).is_none());
    }

    #[test]
    fn a_provider_migration_names_both_ends() {
        let w = witness(
            Dialed::new("openai", Some("gpt-5".into())),
            Dialed::new("anthropic", Some("claude-sonnet-5".into())),
        );
        let info = correction_for(&w).expect("a migration must produce a correction");
        assert!(info.is_fallback, "this is the only producer of the flag");
        assert_eq!(info.provider, "anthropic");
        assert_eq!(info.model, "claude-sonnet-5");
        assert_eq!(info.original_model.as_deref(), Some("gpt-5"));
    }

    #[test]
    fn a_sibling_model_migration_keeps_the_provider_and_still_reports() {
        // Same endpoint, different model — the user still did not get what the
        // walk set out for, so the notice is warranted.
        let w = witness(
            Dialed::new("openai", Some("gpt-5".into())),
            Dialed::new("openai", Some("gpt-5-mini".into())),
        );
        let info = correction_for(&w).expect("a sibling-model migration is a deviation");
        assert_eq!(info.provider, "openai");
        assert_eq!(info.model, "gpt-5-mini");
        assert_eq!(info.original_model.as_deref(), Some("gpt-5"));
    }

    #[test]
    fn a_default_model_endpoint_is_labelled_not_left_blank() {
        // An empty model list on a slot means "let the provider choose". There
        // is no model id to name, and naming the requested one would be a lie —
        // so the label says what actually happened instead of rendering an
        // empty string into the notice.
        let w = witness(
            Dialed::new("openai", Some("gpt-5".into())),
            Dialed::new("ollama", None),
        );
        let info = correction_for(&w).expect("deviation");
        assert_eq!(info.model, "ollama's default model");
        assert_eq!(info.original_model.as_deref(), Some("gpt-5"));
    }

    #[test]
    fn a_head_that_was_never_dialed_names_its_kind_in_the_notice() {
        // The HEADLINE case, not an edge one: a primary passed over pre-dial by
        // an open breaker, a rate ceiling or a 429 pacing park is anchored with
        // no model at all, so this label is what the four surfaces actually
        // print in `original_model` from the second run of an outage onward.
        // Three of them render that field as `"{original} → {model}"`, i.e.
        // where a model id belongs — hence the explicit "provider" kind. This
        // test pins the exact user-visible string, which the failover tests
        // (they stop at the witness store) cannot.
        let w = witness(
            Dialed::endpoint("primary"),
            Dialed::new("fallback", Some("gpt-4o".into())),
        );
        let info = correction_for(&w).expect("a skipped primary is a migration");
        assert!(info.is_fallback);
        assert_eq!(info.model, "gpt-4o");
        assert_eq!(
            info.original_model.as_deref(),
            Some("provider primary (never dialed)"),
            "reads as `model fallback: provider primary (never dialed) → gpt-4o`"
        );
    }

    #[test]
    fn an_anchored_run_that_never_got_an_answer_announces_nothing() {
        // `record_attempt` mirrors the anchor into `served` until a real answer
        // lands, so a run that failed outright must not render its own anchor
        // as both halves of a notice.
        let anchor = Dialed::endpoint("primary");
        // rust-doctor-disable-next-line excessive-clone
        let w = witness(anchor.clone(), anchor);
        assert!(correction_for(&w).is_none());
    }

    #[test]
    fn the_same_model_on_another_provider_still_reports() {
        // Two providers serving the same model id (e.g. openai + azure). The
        // model labels match, so the three renderers that guard on
        // `original != model` drop the arrow — but the notice must still fire,
        // because the endpoint changed.
        let w = witness(
            Dialed::new("openai", Some("gpt-4o".into())),
            Dialed::new("azure", Some("gpt-4o".into())),
        );
        let info = correction_for(&w).expect("a provider change is a deviation");
        assert_eq!(info.provider, "azure");
        assert_eq!(info.original_model.as_deref(), Some("gpt-4o"));
    }
}

#[cfg(test)]
mod pre_outcome_receipt_tests {
    use super::{emit_error_run_complete, execution_error_for, DispatchFailure};
    use crate::gateway::event_emitter::{CollectingEventEmitter, EventEmitter, StreamEvent};
    use crate::gateway::i18n::Locale;
    use std::sync::Arc;

    async fn final_response_for(failure: &DispatchFailure, locale: Locale) -> String {
        let inner = Arc::new(CollectingEventEmitter::new());
        let emitter: Arc<dyn EventEmitter> = Arc::clone(&inner) as Arc<dyn EventEmitter>;
        emit_error_run_complete(&emitter, "run-1", None, failure, locale)
            .await
            .unwrap();
        let events = inner.events().await;
        let StreamEvent::RunComplete { summary, .. } = &events[0] else {
            panic!("expected a synthetic RunComplete, got {:?}", events[0]);
        };
        summary.final_response.clone().expect(
            "the synthetic RunComplete must carry text — OriginFanoutEmitter \
                     mirrors only this variant, so an empty one leaves the channel silent",
        )
    }

    /// `summary.final_response` on this path is what a bound channel receives as
    /// the assistant's answer, so it must be the localized receipt — not the
    /// flattened internal chain.
    ///
    /// The expectation is DERIVED from `ExecutionError::user_receipt`, the
    /// method whose own doc calls itself the single source of truth for
    /// user-facing failure text, rather than restating a string here.
    #[tokio::test]
    async fn a_pre_outcome_failure_delivers_the_localized_receipt() {
        let failure = DispatchFailure::Fatal(
            "flow: internal dispatch error: harness: llm error: boom".to_string(),
        );
        for locale in [Locale::En, Locale::Zh] {
            let text = final_response_for(&failure, locale).await;
            assert_eq!(
                text,
                execution_error_for(&failure).user_receipt(locale).1,
                "the pre-outcome RunComplete must carry the same receipt every other \
                 failure surface renders"
            );
            assert!(
                !text.contains("flow: "),
                "the flattened internal chain reached a channel as the run's answer: {text}"
            );
            assert!(
                !text.contains("Run failed before completion"),
                "hardcoded English on a path that carries a Locale: {text}"
            );
        }
    }

    /// Cancellation is the cheap, common way onto this path — `FlowError::Cancelled`
    /// resolves as `Ok(Err(..))` — so it gets its own assertion that the user is
    /// told they cancelled rather than shown `"flow dispatch cancelled"`.
    #[tokio::test]
    async fn a_cancelled_dispatch_reads_as_cancelled_not_as_an_internal_string() {
        let text = final_response_for(&DispatchFailure::Cancelled, Locale::En).await;
        assert_eq!(
            text,
            execution_error_for(&DispatchFailure::Cancelled)
                .user_receipt(Locale::En)
                .1
        );
        assert!(
            !text.contains("dispatch"),
            "internal wording leaked: {text}"
        );
    }
}

/// main's half of the same function, kept verbatim in intent: the frame must
/// not claim a `terminate_reason` it cannot know, and clearing it must not also
/// silence the error. Rewritten only where the signature moved from
/// `&FlowError` to `(&DispatchFailure, Locale)`.
#[cfg(test)]
mod pre_outcome_summary_tests {
    use super::{execution_error_for, pre_outcome_summary, DispatchFailure};
    use crate::gateway::i18n::Locale;

    /// The one field this path must not guess.
    ///
    /// `build_run_summary` derives `terminate_reason` from the `FlowOutcome`,
    /// and `FlowOutcome::default()` carries `TerminateReason::Completed` — so
    /// the synthesized frame used to report a run that never started as having
    /// *completed*, to four live renderers that all treat `"completed"` as
    /// "nothing worth saying". Drop the `= None` line and this goes red here.
    #[test]
    fn a_run_that_never_started_claims_no_terminate_reason() {
        let s = pre_outcome_summary(
            &DispatchFailure::Fatal("flow: unknown agent: ghost".into()),
            Locale::En,
        );
        assert!(
            s.terminate_reason.is_none(),
            "a pre-outcome failure knows the run failed and nothing about how \
             it terminated; got {:?}",
            s.terminate_reason
        );
        assert!(
            s.terminate_detail.is_none(),
            "the granular cap label has no meaning without a reason"
        );
    }

    /// The other half: clearing the reason must not also silence the frame.
    /// Without this, "make the frame honest" and "make the frame empty" look
    /// identical in the suite.
    ///
    /// ⚠️ **This assertion was `text.contains("ghost")` on `main` and is
    /// deliberately weaker now — the merge of two branches that each fixed a
    /// different defect in this one function had to decide who
    /// `final_response` is FOR, and it is not the operator.**
    ///
    /// `OriginFanoutEmitter` mirrors `RunComplete` and pushes this exact string
    /// to the bound channel as the assistant's ANSWER, with only a `<think>`
    /// stripper in the way. Naming the specific cause there means a Telegram
    /// user reading `"Run failed before completion: flow: internal dispatch
    /// error: …"` in the voice of the assistant — the flattened internal chain
    /// `ExecutionError::user_receipt` exists to suppress. So the specific cause
    /// leaves this field and the frame keeps a localized receipt.
    ///
    /// **The cause is not lost, it moved to the surfaces that are for it**: the
    /// `Err(DispatchFailure::Fatal("flow: unknown agent: ghost"))` this function
    /// runs alongside is what the caller returns, what `tracing` records and
    /// what the trace store persists. What this test now pins is main's actual
    /// concern — the frame is not EMPTY — plus the property that replaced the
    /// stronger one: it is not the internal chain either.
    #[test]
    fn the_synthesized_frame_is_neither_empty_nor_the_internal_chain() {
        let s = pre_outcome_summary(
            &DispatchFailure::Fatal("flow: unknown agent: ghost".into()),
            Locale::En,
        );
        let text = s.final_response.expect(
            "the fallback frame must carry text — OriginFanoutEmitter \
                     mirrors only this variant, so an empty one leaves the \
                     channel silent",
        );
        assert!(
            !text.trim().is_empty(),
            "clearing terminate_reason must not also empty the frame"
        );
        assert!(
            !text.contains("ghost") && !text.contains("flow:"),
            "the internal chain reached a field that is rendered to the user as \
             the assistant's reply: {text}"
        );
        assert_eq!(
            text,
            execution_error_for(&DispatchFailure::Fatal("flow: unknown agent: ghost".into()))
                .user_receipt(Locale::En)
                .1,
            "the frame must carry the SAME receipt every other user-facing \
             failure path renders, not a second wording of it"
        );
    }
}

#[cfg(test)]
mod dropped_completion_tests {
    use super::{settle_dropped_completion, DispatchFailure, HeldComplete};
    use crate::gateway::event_emitter::{CollectingEventEmitter, EventEmitter, StreamEvent};
    use crate::gateway::i18n::Locale;
    use std::sync::Arc;
    use std::time::Duration;

    const GRACE: Duration = Duration::from_secs(2);

    /// A real `HeldComplete`, built through the production path rather than a
    /// test-only constructor, so what these tests emit is what the drain emits.
    async fn prepared_frame(iterations: u32) -> HeldComplete {
        let sink = Arc::new(CollectingEventEmitter::new());
        let emitter: Arc<dyn EventEmitter> = Arc::clone(&sink) as Arc<dyn EventEmitter>;
        let state = Arc::new(tokio::sync::Mutex::new(
            crate::gateway::execution_engine::event_drain::DrainState::default(),
        ));
        let outcome = crate::orchestrator::FlowOutcome {
            iterations,
            ..Default::default()
        };
        crate::gateway::execution_engine::event_drain::hold_complete(
            &emitter, "run-1", &state, outcome,
        )
        .await
        .expect("hold_complete")
    }

    fn failure() -> DispatchFailure {
        DispatchFailure::Fatal("completion dropped: channel closed".to_string())
    }

    #[tokio::test]
    async fn clear_records_both_prepared_and_synthetic_cancellation_frames() {
        for held in [None, Some(prepared_frame(7).await)] {
            let sink = Arc::new(CollectingEventEmitter::new());
            let emitter: Arc<dyn EventEmitter> = sink.clone();
            let output = super::RunOutput::default();
            output
                .emit_failure_complete(
                    &emitter,
                    "run-1",
                    held,
                    &DispatchFailure::Cancelled,
                    Locale::En,
                )
                .await;
            assert!(output.cancellation_complete_sent.get().is_some());
            assert!(
                matches!(sink.events().await.as_slice(), [StreamEvent::RunComplete { run_id, .. }] if run_id == "run-1")
            );
        }
    }

    #[tokio::test]
    async fn failed_cancellation_frame_keeps_the_error_receipt_available() {
        use crate::gateway::event_emitter::EventEmitError;

        struct Closed;
        #[async_trait::async_trait]
        impl EventEmitter for Closed {
            async fn emit(&self, _: StreamEvent) -> Result<(), EventEmitError> {
                Err(EventEmitError::ChannelClosed)
            }

            fn next_seq(&self) -> u64 {
                1
            }
        }

        let emitter: Arc<dyn EventEmitter> = Arc::new(Closed);
        let output = super::RunOutput::default();
        output
            .emit_failure_complete(
                &emitter,
                "run-1",
                None,
                &DispatchFailure::Cancelled,
                Locale::En,
            )
            .await;
        assert!(output.cancellation_complete_sent.get().is_none());
    }

    /// The frame the drain prepared is the one the client gets — the numbers a
    /// run really spent, not a synthesized zero.
    #[tokio::test]
    async fn a_prepared_frame_is_what_reaches_the_client() {
        let sink = Arc::new(CollectingEventEmitter::new());
        let emitter: Arc<dyn EventEmitter> = Arc::clone(&sink) as Arc<dyn EventEmitter>;
        let held = prepared_frame(7).await;
        let drain = tokio::spawn(async move { Some(held) });

        settle_dropped_completion(&emitter, "run-1", drain, &failure(), Locale::En, GRACE).await;

        let events = sink.events().await;
        let completes: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::RunComplete { summary, .. } => Some(summary),
                _ => None,
            })
            .collect();
        assert_eq!(completes.len(), 1, "exactly one terminal frame");
        assert_eq!(
            completes[0].loops, 7,
            "the prepared frame's real numbers must survive, not be replaced by \
             the synthesized pre-outcome receipt, which reports zero"
        );
    }

    /// The property the grace window exists for, asserted as an effect.
    ///
    /// The drain here never returns — the shape a live broadcast sender
    /// outliving a dead flow task produces. Before the bound, this parked the
    /// run's last word forever and the client waited for a terminal frame that
    /// never came. Time is paused, so the two seconds are virtual and the
    /// elapsed assertion below is what separates "the timeout fired" from "the
    /// join happened to return immediately" — without it this test would pass
    /// against a `settle` that ignored `grace` entirely.
    #[tokio::test(start_paused = true)]
    async fn a_drain_that_never_returns_still_produces_a_terminal_frame() {
        let sink = Arc::new(CollectingEventEmitter::new());
        let emitter: Arc<dyn EventEmitter> = Arc::clone(&sink) as Arc<dyn EventEmitter>;
        let drain = tokio::spawn(std::future::pending::<Option<HeldComplete>>());

        let started = tokio::time::Instant::now();
        // Bounded by the test as well as by the code under test. The mutation
        // this test exists to catch is "the grace window is gone", and an
        // unbounded `settle` under a `pending` drain would hang the whole
        // suite rather than fail — the one failure mode a test run cannot
        // report. Paused time makes the outer budget virtual, so the mutant
        // fails here in milliseconds instead of parking 17k tests.
        let settled = tokio::time::timeout(
            GRACE * 10,
            settle_dropped_completion(&emitter, "run-1", drain, &failure(), Locale::En, GRACE),
        )
        .await;
        assert!(
            settled.is_ok(),
            "settle parked on a drain that never returns — the grace window is \
             not doing anything"
        );
        let waited = started.elapsed();

        assert!(
            waited >= GRACE,
            "the join must be given the full grace window before giving up, waited {waited:?}"
        );
        let events = sink.events().await;
        let summary = events
            .iter()
            .find_map(|e| match e {
                StreamEvent::RunComplete { summary, .. } => Some(summary),
                _ => None,
            })
            .expect("a run whose completion was dropped still owes the client a terminal frame");
        assert!(
            summary.terminate_reason.is_none(),
            "the synthesized receipt must not claim a terminate reason it cannot know; \
             `FlowOutcome::default()` carries `Completed` and four renderers read that \
             as 'nothing worth saying'"
        );
    }
}

#[cfg(test)]
mod stamp_run_meta_tests {
    use super::*;
    use crate::routing::session_key::SessionKey;
    use crate::session::service::SessionService;
    use crate::session::store::event_type_tag;

    fn occupancy() -> RunContextOccupancy {
        RunContextOccupancy {
            context_tokens: 10,
            context_window: 20,
            total_tokens: 30,
            cost_usd: Some(0.5),
            cost_coverage: None,
            model: Some("claude".into()),
            model_provider: Some("anthropic".into()),
        }
    }

    #[tokio::test]
    async fn directory_memory_compaction_keeps_final_project_and_owner_across_spawn() {
        use crate::projects::{with_run_directory, RunDirectory, SelectedDirectory};
        use crate::scope::{with_scope, ScopeAttribution};

        let owner = ScopeAttribution::personal("u-alice");
        let selected = RunDirectory {
            revision: 2,
            selection: SelectedDirectory {
                cwd: "/b/frontend".into(),
                project_root: "/b".into(),
            },
        };
        let target = with_scope(
            Some(owner.clone()),
            with_run_directory(
                Some(selected.selection.cwd.clone()),
                Some(selected),
                async { CompactionTarget::capture("main", false) },
            ),
        )
        .await;
        let observed = tokio::spawn(with_scope(target.scope, async move {
            assert!(crate::projects::current_directory().is_none());
            (target.partition, crate::scope::current_scope())
        }))
        .await
        .unwrap();
        let expected = crate::memory::project_scope::project_memory_id(
            "main",
            Some("u-alice"),
            std::path::Path::new("/b"),
        );
        assert_eq!(observed, (expected, Some(owner)));
    }

    #[test]
    fn directory_transition_usage_spans_both_phases_with_last_window() {
        let mut first = occupancy();
        first.context_tokens = 7;
        first.cost_coverage = Some(aleph_protocol::team_usage::UsageCostTotal {
            usd: Some(0.5),
            complete_calls: 1,
            ..Default::default()
        });
        let mut last = occupancy();
        last.cost_coverage = first.cost_coverage.clone();
        last.include_previous_phase(first);
        assert_eq!(last.context_tokens, 10);
        assert_eq!(last.total_tokens, 60);
        assert_eq!(last.cost_usd, Some(1.0));
        assert_eq!(last.cost_coverage.unwrap().complete_calls, 2);
    }

    /// The effect, read back from the log: a run that produced an assistant
    /// message emits exactly one meta naming the run. `SessionKey::ephemeral`
    /// mints a fresh id: the shared test service is one store, and tests keep
    /// to their own keys.
    #[tokio::test]
    async fn a_run_with_occupancy_emits_one_meta_naming_the_run() {
        let svc = crate::session::in_process::install_test_session_service();
        let key = SessionKey::ephemeral("stamp-some");
        stamp_run_meta(Some(&*svc), &key, "run-7", Some(occupancy()), None).await;

        let records = svc
            .get_events(&key, None, None)
            .await
            .expect("the log reads back");
        let tags: Vec<&'static str> = records.iter().map(|r| event_type_tag(&r.event)).collect();
        assert_eq!(tags, ["assistant_run_meta"]);
        match &records[0].event {
            crate::session::events::SessionEvent::AssistantRunMeta {
                run_id,
                context_tokens,
                cost_usd,
                model,
                ..
            } => {
                assert_eq!(run_id, "run-7");
                assert_eq!(*context_tokens, Some(10));
                assert_eq!(*cost_usd, Some(0.5));
                assert_eq!(model.as_deref(), Some("claude"));
            }
            other => panic!("expected the run meta, got {other:?}"),
        }
    }

    /// A run that resolved no gauge (no usage reported, no window known) still
    /// emits its meta — the run_id join must reach whatever row the run wrote
    /// — but with the three gauge fields ABSENT, not 0: a fabricated 0 reads
    /// as a measurement on the Panel gauge. The log is read back, so both an
    /// all-zeros emit and no emit at all are red.
    #[tokio::test]
    async fn a_run_without_occupancy_emits_a_meta_with_no_gauge() {
        let svc = crate::session::in_process::install_test_session_service();
        let key = SessionKey::ephemeral("stamp-none");
        stamp_run_meta(Some(&*svc), &key, "run-8", None, None).await;

        let records = svc
            .get_events(&key, None, None)
            .await
            .expect("the log reads back");
        let tags: Vec<&'static str> = records.iter().map(|r| event_type_tag(&r.event)).collect();
        assert_eq!(tags, ["assistant_run_meta"], "one meta, gauge or not");
        match &records[0].event {
            crate::session::events::SessionEvent::AssistantRunMeta {
                run_id,
                context_tokens,
                context_window,
                total_tokens,
                cost_usd,
                model,
                model_provider,
                ..
            } => {
                assert_eq!(run_id, "run-8");
                assert_eq!(
                    (*context_tokens, *context_window, *total_tokens),
                    (None, None, None),
                    "no gauge was resolved, so none may be stamped — not even 0"
                );
                assert_eq!(
                    (*cost_usd, model.as_deref(), model_provider.as_deref()),
                    (None, None, None)
                );
            }
            other => panic!("expected the run meta, got {other:?}"),
        }
    }

    /// Best-effort as behaviour: a refused append and an absent service both
    /// come back normally — the caller's post-run sequence continues either
    /// way. This goes red the day someone `expect`s the append result inside.
    #[tokio::test]
    async fn a_refused_or_absent_service_returns_normally() {
        let refusing = super::super::tests::RefusingSessionService;
        let key = SessionKey::ephemeral("stamp-refused");
        stamp_run_meta(Some(&refusing), &key, "run-9", Some(occupancy()), None).await;
        stamp_run_meta(None, &key, "run-9", Some(occupancy()), None).await;
    }
}
