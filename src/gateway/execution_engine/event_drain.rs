//! Event drain: maps `FlowStreamEvent` variants to `EventEmitter` calls.
//!
//! This is a pure, stateless-per-call helper extracted from the in-progress
//! `StreamCallback`. It holds drain-side state in `DrainState` (a single
//! `MessageAssembler` owning the visible-text accumulator, chunk counter, and
//! discard scrubber) so callers don't need to replicate that logic. Wired into
//! the live path by `helpers::run_dispatch_and_drain` (called from
//! `run_loop.rs`).

use crate::sync_primitives::Arc;

use tokio::sync::Mutex;

use crate::gateway::event_emitter::{
    EventEmitError, EventEmitter, RunSummary, StreamEvent, ToolErrorItem, ToolSummaryItem,
};
use crate::orchestrator::dispatch::{FlowOutcome, FlowStreamEvent};
use aleph_protocol::TokenBreakdownView;

/// Mutable drain state shared across calls for a single run.
///
/// Owns the single [`MessageAssembler`](crate::gateway::message_assembly::MessageAssembler)
/// reducer for this run: the visible-text accumulator that populates each
/// `ResponseChunk.full_text`, the monotonic `chunk_index`, and the
/// cross-delta discard scrubber that strips echoed `<memory-context>` framing
/// AND inline reasoning/completion tags (`<think>` etc.) before they reach the
/// user. Consolidated from the retired `StreamingDeltaSink` + inline
/// `StreamingContextScrubber`. The drain task processes events serially, so
/// the `Mutex<DrainState>` is effectively uncontended.
#[derive(Debug, Default)]
pub(crate) struct DrainState {
    assembler: crate::gateway::message_assembly::MessageAssembler,
    pub(super) initial_model: Option<crate::providers::health::ModelInfo>,
    /// `scratchpad` invocations seen this run: call id → "this call clears the
    /// plan". Populated on `ToolCallStart` because that is the only event
    /// carrying the tool name and its arguments.
    scratchpad_calls: std::collections::HashMap<String, bool>,
    /// Terminal execution list for this run, latched from the last
    /// `scratchpad` result. Stamped onto `RunSummary.plan` so renderers can
    /// reconcile a checklist whose live `agent_trace` frames a lagging WS
    /// forwarder dropped — the same authoritative-terminal-state contract
    /// `tool_summaries` already provides for tool rows. `Some(empty)` after a
    /// `clear`, so the panel hides rather than freezing on the last checklist.
    plan: Option<aleph_protocol::plan::PlanSnapshot>,
    plan_stamp: Option<aleph_protocol::plan::PlanStamp>,
}

/// Map one `FlowStreamEvent` to the appropriate `EventEmitter` call(s).
///
/// `run_id` is forwarded verbatim into every `StreamEvent` variant.
/// `state` accumulates cross-event bookkeeping (running text, chunk index).
///
/// This function is `async` because the `EventEmitter` trait is async.
pub(crate) async fn emit_flow_event(
    event: FlowStreamEvent,
    emitter: &Arc<dyn EventEmitter>,
    run_id: &str,
    state: &Arc<Mutex<DrainState>>,
) -> Result<(), EventEmitError> {
    match event {
        FlowStreamEvent::Delta(text) => {
            // Feed the raw delta through the run's assembler: strips echoed
            // `<memory-context>` framing AND inline reasoning/completion tags
            // across delta boundaries (G4), accumulates the running iteration
            // text (populates `full_text`), and stamps a monotonic chunk index.
            // A partial tag at the chunk tail is held inside the assembler and
            // surfaces on the next delta or the tool/run boundary flush.
            let emitted = {
                let mut s = state.lock().await;
                let visible = s.assembler.push_text_delta(&text);
                if visible.is_empty() {
                    None
                } else {
                    let full_text = s.assembler.snapshot().to_string();
                    let idx = s.assembler.next_chunk_index();
                    Some((visible, full_text, idx))
                }
            };
            if let Some((visible, full_text, idx)) = emitted {
                let seq = emitter.next_seq();
                emitter
                    .emit(StreamEvent::ResponseChunk {
                        run_id: run_id.to_string(),
                        seq,
                        delta: visible,
                        full_text,
                        chunk_index: idx,
                        is_final: false,
                        is_intermediate: false,
                    })
                    .await?;
            }
        }

        FlowStreamEvent::ModelResolved(model_info) => {
            state.lock().await.initial_model = Some(model_info.clone());
            emitter
                .emit(StreamEvent::ModelResolved {
                    run_id: run_id.to_string(),
                    model_info,
                })
                .await?;
        }

        FlowStreamEvent::Reasoning(text) => {
            // Map to the existing Reasoning stream event. Forwarding to clients
            // is exercised by the gateway emitter (GatewayEventEmitter →
            // event bus → WebSocket / channel consumers).
            let seq = emitter.next_seq();
            emitter
                .emit(StreamEvent::Reasoning {
                    run_id: run_id.to_string(),
                    seq,
                    content: text,
                    is_complete: false,
                })
                .await?;
        }

        FlowStreamEvent::ToolCallStart { id, name, args } => {
            // Text-iteration boundary: drain any held-back scrubber tail and
            // reset the running `full_text` so the next iteration starts fresh.
            // Idempotent across parallel tool calls in one response (the first
            // clears the assembler's visible accumulator; later calls see it
            // already empty).
            flush_text_boundary(emitter, run_id, state).await?;
            {
                let mut s = state.lock().await;
                s.assembler.reset_iteration();
                if name == SCRATCHPAD_TOOL
                    && args.get("action").and_then(serde_json::Value::as_str) != Some("read")
                {
                    let clears =
                        args.get("action").and_then(serde_json::Value::as_str) == Some("clear");
                    s.scratchpad_calls.insert(id.clone(), clears);
                }
            }
            let seq = emitter.next_seq();
            emitter
                .emit(StreamEvent::ToolStart {
                    run_id: run_id.to_string(),
                    seq,
                    params: crate::gateway::trace_protocol::visible_tool_input(&name, args),
                    tool_name: name,
                    tool_id: id,
                })
                .await?;
        }

        FlowStreamEvent::ToolCallDone {
            id,
            result,
            error,
            duration_ms,
            presentation,
        } => {
            {
                // Latch the terminal execution list. The drain sees each frame
                // before any per-connection WS forwarder can lag and drop it, so
                // this latch is at least as complete as any client's live view;
                // only a drain-side `Lagged` (logged in `helpers.rs`) costs it
                // the frame.
                let mut s = state.lock().await;
                // A failed call changed nothing on disk, so it must not move
                // the latch either — a rejected `clear` used to blank the strip.
                if let Some(clears) = s.scratchpad_calls.remove(&id) {
                    if error.is_none() {
                        let receipt = result.as_ref().and_then(plan_receipt).unwrap_or_default();
                        let plan = if clears {
                            Some(Default::default())
                        } else {
                            receipt.snapshot
                        };
                        if let Some(plan) = plan {
                            let stale = match (&s.plan_stamp, &receipt.plan_stamp) {
                                (Some(_), None) => true,
                                (Some(old), Some(new)) => {
                                    old.instance_id != new.instance_id
                                        || new.revision < old.revision
                                }
                                (None, _) => false,
                            };
                            if !stale {
                                s.plan = Some(plan);
                                s.plan_stamp = receipt.plan_stamp;
                            }
                        }
                    }
                }
            }
            let tool_result = if let Some(err) = error {
                crate::gateway::event_emitter::ToolResult::error(err)
            } else {
                // A tool's output reaches this drain as `Value::String` (its
                // text, JSON or prose). `to_string()` on that re-encodes it —
                // the wire carried `"\"{\\\"success\\\":…}\""`, one quoting
                // deeper than the trace mirror's `Success.output` for the
                // same call, so a client reading `tool_end` had to decode
                // twice where the trace needed once. Pass text through; only
                // a structured value needs encoding.
                let output = result
                    .map(|v| match v {
                        serde_json::Value::String(text) => text,
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                // The presentation rides beside `output`, never inside it.
                // Folding it back in would put the diff on the wire twice and
                // destroy the plain `output` a client renders — a display and
                // wire-shape cost. NOT an R9 one: this leg's only sinks are
                // `emitter.emit` and the in-process `DrainState`, and the
                // model's context is built from `session_events`
                // (`context::compact::session_split` reads `output.value`),
                // so nothing written here can reach the model's bytes. The R9
                // property lives UPSTREAM, at the hoist that took the
                // presentation out of the tool's JSON before the model-facing
                // text was built.
                crate::gateway::event_emitter::ToolResult::success(output)
                    .with_presentation(presentation)
            };
            let seq = emitter.next_seq();
            emitter
                .emit(StreamEvent::ToolEnd {
                    run_id: run_id.to_string(),
                    seq,
                    tool_id: id,
                    result: tool_result,
                    duration_ms,
                })
                .await?;
        }

        FlowStreamEvent::ContextGauge {
            context_tokens,
            context_window,
            total_tokens,
        } => {
            let seq = emitter.next_seq();
            emitter
                .emit(StreamEvent::ContextGauge {
                    run_id: run_id.to_string(),
                    seq,
                    context_tokens,
                    context_window,
                    total_tokens,
                })
                .await?;
        }

        FlowStreamEvent::SafetyBlock { reason } => {
            // Map safety blocks to a run error with a recognisable error code.
            let seq = emitter.next_seq();
            emitter
                .emit(StreamEvent::RunError {
                    run_id: run_id.to_string(),
                    seq,
                    error: reason,
                    receipt: Default::default(),
                    error_code: Some("safety_block".to_string()),
                    // Post-admission: `RunAccepted` already seeded the index.
                    session_key: None,
                })
                .await?;
        }

        FlowStreamEvent::Trace(event) => {
            // Same counter, same task as every other frame of this run: that
            // is the whole reason the trace mirror moved onto this channel.
            let seq = emitter.next_seq();
            emitter
                .emit(StreamEvent::AgentTrace {
                    run_id: run_id.to_string(),
                    seq,
                    event,
                })
                .await?;
        }

        FlowStreamEvent::Complete(outcome) => {
            // One implementation, two callers: the live drain in
            // `helpers.rs` takes the two halves separately so it can decide
            // *not* to send. See [`hold_complete`].
            let held = hold_complete(emitter, run_id, state, outcome).await?;
            emit_held_complete(emitter, run_id, &held).await?;
        }
    }
    Ok(())
}

/// Drain the scrubber's held-back partial-tag tail at a text-iteration or run
/// boundary. If the tail turned out not to be a real fence it is emitted as a
/// trailing chunk; a genuine unterminated span is discarded (never leaked).
/// `MessageAssembler::flush_boundary` resets the scrubber either way, so the
/// next iteration starts clean. No-op when the scrubber holds nothing.
async fn flush_text_boundary(
    emitter: &Arc<dyn EventEmitter>,
    run_id: &str,
    state: &Arc<Mutex<DrainState>>,
) -> Result<(), EventEmitError> {
    let emitted = {
        let mut s = state.lock().await;
        // Drain any held-back partial-tag tail; `flush_boundary` appends it to
        // the assembler's visible accumulator, so `snapshot()` includes it.
        let tail = s.assembler.flush_boundary();
        if tail.is_empty() {
            None
        } else {
            let full_text = s.assembler.snapshot().to_string();
            let idx = s.assembler.next_chunk_index();
            Some((tail, full_text, idx))
        }
    };
    if let Some((tail, full_text, idx)) = emitted {
        let seq = emitter.next_seq();
        emitter
            .emit(StreamEvent::ResponseChunk {
                run_id: run_id.to_string(),
                seq,
                delta: tail,
                full_text,
                chunk_index: idx,
                is_final: false,
                is_intermediate: false,
            })
            .await?;
    }
    Ok(())
}

/// Helper: emit the terminal `RunComplete` event from a `FlowOutcome`.
///
/// P3a: populates the enriched `RunSummary` fields that were previously
/// always empty. Channels that ignore the new fields keep working — the
/// schema additions are all `#[serde(default)]`.
/// A terminal frame that has been *prepared* but not sent.
///
/// The gateway's outer loop retries a transient dispatch failure, and until
/// this type existed each attempt broadcast its own `RunComplete` on its way
/// out: the harness settles and broadcasts `Complete` before returning the
/// error, so by the time anyone knew a retry was coming the frame was already
/// on every socket. Measured on a real server, a run that had spent two loops
/// and 356 tokens before its provider refused reported
/// `run_complete{failed, loops:2, tokens:356}` — then two more instant
/// `run_complete{failed, loops:0, tokens:0}` from the retried dispatches. Every
/// client keeps the last terminal frame it sees, so the receipt said the run
/// had done nothing.
///
/// Neither "first frame wins" nor "last frame wins" fixes that at the client:
/// first-wins reports a run that retried and then SUCCEEDED as failed. The
/// frame has to be withheld from an attempt that is about to be retried, which
/// means the layer that emits it has to wait for the layer that classifies the
/// failure. Splitting the terminal arm in two is how it waits.
pub(crate) struct HeldComplete {
    outcome: FlowOutcome,
    plan: Option<aleph_protocol::plan::PlanSnapshot>,
    plan_stamp: Option<aleph_protocol::plan::PlanStamp>,
}

/// Everything the `Complete` arm of [`emit_flow_event`] does *except* send the
/// terminal frame.
///
/// The flush is not deferred with it: the assembler's held-back tail belongs to
/// the text this attempt already streamed, and a retry restreams from scratch,
/// so holding it back would drop a fragment the user has already been shown the
/// front half of.
pub(crate) async fn hold_complete(
    emitter: &Arc<dyn EventEmitter>,
    run_id: &str,
    state: &Arc<Mutex<DrainState>>,
    outcome: FlowOutcome,
) -> Result<HeldComplete, EventEmitError> {
    // Drain any partial-tag tail the scrubber held back at end of run before
    // the terminal summary, so a trailing non-fence fragment isn't lost.
    flush_text_boundary(emitter, run_id, state).await?;
    let state = state.lock().await;
    Ok(HeldComplete {
        outcome,
        plan: state.plan.clone(),
        plan_stamp: state.plan_stamp.clone(),
    })
}

/// Send a frame captured by [`hold_complete`].
pub(crate) async fn emit_held_complete(
    emitter: &Arc<dyn EventEmitter>,
    run_id: &str,
    held: &HeldComplete,
) -> Result<(), EventEmitError> {
    let outcome = &held.outcome;
    let mut summary = build_run_summary(outcome, held.plan.clone());
    summary.plan_stamp = held.plan_stamp.clone();
    let seq = emitter.next_seq();
    emitter
        .emit(StreamEvent::RunComplete {
            run_id: run_id.to_string(),
            seq,
            summary,
            total_duration_ms: outcome.duration_ms,
        })
        .await
}

/// Build a wire-format [`RunSummary`] from a [`FlowOutcome`]. Extracted so
/// tests can assert mapping without spinning up an emitter.
pub(crate) fn build_run_summary(
    outcome: &FlowOutcome,
    plan: Option<aleph_protocol::plan::PlanSnapshot>,
) -> RunSummary {
    let tool_summaries: Vec<ToolSummaryItem> = outcome
        .tool_timeline
        .iter()
        .map(|inv| ToolSummaryItem {
            tool_id: inv.id.clone(),
            tool_name: inv.name.clone(),
            // Per-tool emoji resolved here once; renderers (runtime footer,
            // Panel) consume it as-is instead of re-walking the timeline.
            emoji: tool_emoji(&inv.name).to_string(),
            duration_ms: inv.duration_ms,
            success: inv.success,
        })
        .collect();

    let errors: Vec<ToolErrorItem> = outcome
        .tool_timeline
        .iter()
        .filter_map(|inv| {
            inv.error.as_ref().map(|err| ToolErrorItem {
                tool_name: inv.name.clone(),
                error: err.clone(),
                tool_id: inv.id.clone(),
            })
        })
        .collect();

    let token_breakdown = (outcome.cost_coverage.is_some()
        || outcome.token_breakdown != crate::orchestrator::dispatch::TokenBreakdown::default())
    .then(|| TokenBreakdownView {
        input: outcome.token_breakdown.input,
        output: outcome.token_breakdown.output,
        cache_read: outcome.token_breakdown.cache_read,
        cache_creation: outcome.token_breakdown.cache_creation,
        reasoning: outcome.token_breakdown.reasoning,
    });

    let (estimated_cost_usd, cost_status) = match outcome.estimated_cost.as_ref() {
        Some(c) => (
            (c.status != crate::pricing::CostStatus::Unknown).then_some(c.usd),
            Some(
                match c.status {
                    crate::pricing::CostStatus::Complete => "complete",
                    crate::pricing::CostStatus::PartialMissingPrice => "partial_missing_price",
                    crate::pricing::CostStatus::Unknown => "unknown",
                }
                .to_string(),
            ),
        ),
        None => (None, None),
    };

    // The umbrella `BudgetExhaustedPartialResult` variant collapses to
    // the static token `"budget_exhausted_partial_result"`. Surface the
    // inner cap label separately so cron carry-over + dashboards can
    // show which budget actually fired without re-deserialising the enum.
    let terminate_detail = match &outcome.terminate_reason {
        crate::orchestrator::dispatch::TerminateReason::BudgetExhaustedPartialResult {
            reason,
            ..
        } => Some(reason.clone()),
        _ => None,
    };

    RunSummary {
        total_tokens: u64::from(outcome.total_tokens),
        tool_calls: outcome.tool_calls_made,
        loops: outcome.iterations,
        final_response: if outcome.final_text.is_empty() {
            None
        } else {
            Some(outcome.final_text.clone())
        },
        duration_ms: if outcome.duration_ms == 0 {
            None
        } else {
            Some(outcome.duration_ms)
        },
        terminate_reason: Some(outcome.terminate_reason.as_static_str().to_string()),
        terminate_detail,
        token_breakdown,
        context_tokens: outcome.context_tokens,
        context_window: outcome.context_window,
        estimated_cost_usd,
        cost_status,
        tool_summaries,
        errors,
        plan,
        plan_stamp: None,
    }
}

/// Tool whose result carries the execution list.
const SCRATCHPAD_TOOL: &str = "scratchpad";

#[derive(Default, serde::Deserialize)]
struct PlanReceipt {
    snapshot: Option<aleph_protocol::plan::PlanSnapshot>,
    plan_stamp: Option<aleph_protocol::plan::PlanStamp>,
}

// Decode both fields together so a terminal frame cannot combine different commits.
fn plan_receipt(result: &serde_json::Value) -> Option<PlanReceipt> {
    use serde::Deserialize;
    match result {
        serde_json::Value::String(text) => serde_json::from_str(text),
        object => PlanReceipt::deserialize(object),
    }
    .inspect_err(|e| tracing::warn!(error=%e,"Invalid scratchpad receipt"))
    .ok()
}

/// Per-tool emoji used by [`build_run_summary`] when constructing
/// [`ToolSummaryItem`]. Mirrors the hermes-agent display table for the
/// common tool names; falls back to a generic wrench for anything else.
fn tool_emoji(name: &str) -> &'static str {
    match name {
        "bash" | "shell" => "\u{26a1}",                             // ⚡
        "read" | "read_file" | "fs_read" => "\u{1f4d6}",            // 📖
        "write" | "write_file" | "fs_write" => "\u{270d}\u{fe0f}",  // ✍️
        "edit" | "patch" => "\u{270f}\u{fe0f}",                     // ✏️
        "web_search" | "search" | "google" => "\u{1f50d}",          // 🔍
        "browser" | "web_fetch" | "fetch" => "\u{1f310}",           // 🌐
        "memory_recall" | "memory_store" | "memory" => "\u{1f9e0}", // 🧠
        "spawn_subagent" | "subagent" => "\u{1f916}",               // 🤖
        _ => "\u{1f527}",                                           // 🔧
    }
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::event_emitter::CollectingEventEmitter;

    fn make_state() -> Arc<Mutex<DrainState>> {
        Arc::new(Mutex::new(DrainState::default()))
    }

    /// Build a `CollectingEventEmitter` and an `Arc<dyn EventEmitter>` that
    /// points to the same allocation so we can inspect events after the call.
    fn make_emitter() -> (Arc<CollectingEventEmitter>, Arc<dyn EventEmitter>) {
        let inner = Arc::new(CollectingEventEmitter::new());
        let dyn_ref: Arc<dyn EventEmitter> = inner.clone();
        (inner, dyn_ref)
    }

    /// Preparing the terminal frame must not send it, or the split buys
    /// nothing: the whole reason [`hold_complete`] exists is that `helpers.rs`
    /// gets to decide, after `handle.completion` resolves, that this attempt is
    /// about to be retried and therefore says nothing terminal at all.
    ///
    /// Delete the `Ok(HeldComplete { .. })` and emit inline and the first
    /// assertion goes red — which is the only reason it is written as two
    /// observations of the same emitter rather than one.
    #[tokio::test]
    async fn preparing_the_terminal_frame_does_not_send_it() {
        let (inner, emitter) = make_emitter();
        let state = make_state();
        let outcome = FlowOutcome {
            iterations: 2,
            total_tokens: 356,
            ..FlowOutcome::default()
        };

        let held = hold_complete(&emitter, "run-hold", &state, outcome)
            .await
            .expect("hold ok");
        assert!(
            !inner
                .events()
                .await
                .iter()
                .any(|e| matches!(e, StreamEvent::RunComplete { .. })),
            "a frame already on the wire cannot be withheld"
        );

        emit_held_complete(&emitter, "run-hold", &held)
            .await
            .expect("emit ok");
        let completes: Vec<_> = inner
            .events()
            .await
            .into_iter()
            .filter_map(|e| match e {
                StreamEvent::RunComplete { summary, .. } => Some(summary),
                _ => None,
            })
            .collect();
        assert_eq!(completes.len(), 1, "exactly one, and only when asked");
        // The numbers survive the wait. A held frame that arrived zeroed would
        // reproduce the very symptom this machinery exists to remove.
        assert_eq!(completes[0].total_tokens, 356);
        assert_eq!(completes[0].loops, 2);
    }

    /// The `Complete` arm of [`emit_flow_event`] and the pair above must stay
    /// one implementation: a second `RunComplete` builder is how the two would
    /// drift, and the drift is invisible (both emit *a* terminal frame).
    #[tokio::test]
    async fn the_inline_arm_and_the_held_pair_produce_the_same_frame() {
        let outcome = FlowOutcome {
            iterations: 3,
            tool_calls_made: 1,
            total_tokens: 99,
            ..FlowOutcome::default()
        };

        let (inline_inner, inline_emitter) = make_emitter();
        emit_flow_event(
            FlowStreamEvent::Complete(outcome.clone()),
            &inline_emitter,
            "run-same",
            &make_state(),
        )
        .await
        .expect("inline ok");

        let (held_inner, held_emitter) = make_emitter();
        let state = make_state();
        let held = hold_complete(&held_emitter, "run-same", &state, outcome)
            .await
            .expect("hold ok");
        emit_held_complete(&held_emitter, "run-same", &held)
            .await
            .expect("emit ok");

        let pick = |events: Vec<StreamEvent>| {
            events
                .into_iter()
                .find_map(|e| match e {
                    StreamEvent::RunComplete { summary, .. } => {
                        Some(serde_json::to_value(summary).unwrap())
                    }
                    _ => None,
                })
                .expect("a terminal frame")
        };
        assert_eq!(
            pick(inline_inner.events().await),
            pick(held_inner.events().await)
        );
    }

    #[tokio::test]
    async fn delta_goes_to_emitter_text_delta() {
        let (inner, emitter) = make_emitter();
        let state = make_state();

        emit_flow_event(
            FlowStreamEvent::Delta("hello".to_string()),
            &emitter,
            "run-1",
            &state,
        )
        .await
        .expect("emit ok");

        let events = inner.events().await;

        assert_eq!(events.len(), 1, "exactly one event emitted");
        match &events[0] {
            StreamEvent::ResponseChunk { delta, run_id, .. } => {
                assert_eq!(delta, "hello");
                assert_eq!(run_id, "run-1");
            }
            other => panic!("expected ResponseChunk, got {other:?}"),
        }
    }

    /// A trace event on the flow channel becomes an `AgentTrace` frame with
    /// the run's NEXT seq — the same counter the surrounding text/tool frames
    /// draw from. Before this arm existed, trace frames took their seq on a
    /// separate task and could land after the text they logically preceded.
    #[tokio::test]
    async fn trace_goes_to_emitter_agent_trace_with_the_next_seq() {
        let (inner, emitter) = make_emitter();
        let state = make_state();

        emit_flow_event(
            FlowStreamEvent::Delta("before".to_string()),
            &emitter,
            "run-1",
            &state,
        )
        .await
        .expect("emit ok");
        emit_flow_event(
            FlowStreamEvent::Trace(aleph_protocol::AgentTraceEvent::TurnStarted { iteration: 3 }),
            &emitter,
            "run-1",
            &state,
        )
        .await
        .expect("emit ok");

        let events = inner.events().await;
        assert_eq!(events.len(), 2, "one chunk, one trace frame: {events:?}");
        let chunk_seq = match &events[0] {
            StreamEvent::ResponseChunk { seq, .. } => *seq,
            other => panic!("expected ResponseChunk first, got {other:?}"),
        };
        match &events[1] {
            StreamEvent::AgentTrace {
                run_id,
                seq,
                event: aleph_protocol::AgentTraceEvent::TurnStarted { iteration },
            } => {
                assert_eq!(run_id, "run-1");
                assert_eq!(*iteration, 3);
                assert!(
                    *seq > chunk_seq,
                    "trace seq {seq} must follow the chunk's {chunk_seq}"
                );
            }
            other => panic!("expected AgentTrace(TurnStarted), got {other:?}"),
        }
    }

    /// Concatenate the visible content of every emitted ResponseChunk.
    fn emitted_text(events: &[StreamEvent]) -> String {
        events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::ResponseChunk { delta, .. } => Some(delta.clone()),
                _ => None,
            })
            .collect()
    }

    /// full_text accumulates across deltas within an iteration and chunk_index
    /// is monotonic — the live path now populates both (previously always
    /// `""` / `0`).
    #[tokio::test]
    async fn full_text_accumulates_and_chunk_index_is_monotonic() {
        let (inner, emitter) = make_emitter();
        let state = make_state();

        for t in ["Hello", ", ", "world"] {
            emit_flow_event(
                FlowStreamEvent::Delta(t.to_string()),
                &emitter,
                "run-acc",
                &state,
            )
            .await
            .expect("emit ok");
        }

        let events = inner.events().await;
        let chunks: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::ResponseChunk {
                    full_text,
                    chunk_index,
                    ..
                } => Some((full_text.clone(), *chunk_index)),
                _ => None,
            })
            .collect();

        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0], ("Hello".to_string(), 0));
        assert_eq!(chunks[1], ("Hello, ".to_string(), 1));
        assert_eq!(chunks[2], ("Hello, world".to_string(), 2));
    }

    /// A model that echoes the injected `<memory-context>` framing must have
    /// the fenced span stripped before it reaches the user — the security
    /// guarantee migrated from the retired StreamingDeltaSink onto the live
    /// drain path.
    #[tokio::test]
    async fn memory_context_echo_is_scrubbed_on_live_path() {
        let (inner, emitter) = make_emitter();
        let state = make_state();

        let echo = "Sure. <memory-context>\nSECRET RECALL\n</memory-context> Done.";
        emit_flow_event(
            FlowStreamEvent::Delta(echo.to_string()),
            &emitter,
            "run-fence",
            &state,
        )
        .await
        .expect("emit ok");
        emit_flow_event(
            FlowStreamEvent::Complete(FlowOutcome::default()),
            &emitter,
            "run-fence",
            &state,
        )
        .await
        .expect("complete ok");

        let text = emitted_text(&inner.events().await);
        assert!(
            !text.contains("SECRET RECALL"),
            "fenced body must not leak: {text:?}"
        );
        assert!(!text.contains("memory-context"), "fence tag must not leak");
        assert!(text.contains("Sure."));
        assert!(text.contains("Done."));
    }

    /// The fence may be split across deltas (open in one, close in a later one);
    /// the scrubber's cross-delta state machine must still strip the whole span.
    #[tokio::test]
    async fn split_fence_across_deltas_is_scrubbed() {
        let (inner, emitter) = make_emitter();
        let state = make_state();

        for t in ["answer <memory-", "context>leaky</memory-", "context> tail"] {
            emit_flow_event(
                FlowStreamEvent::Delta(t.to_string()),
                &emitter,
                "run-split",
                &state,
            )
            .await
            .expect("emit ok");
        }
        emit_flow_event(
            FlowStreamEvent::Complete(FlowOutcome::default()),
            &emitter,
            "run-split",
            &state,
        )
        .await
        .expect("complete ok");

        let text = emitted_text(&inner.events().await);
        assert!(
            !text.contains("leaky"),
            "split fence body must not leak: {text:?}"
        );
        assert!(text.contains("answer"));
        assert!(text.contains("tail"));
    }

    #[tokio::test]
    async fn publication_start_only_sends_the_action_to_chat() {
        let (inner, emitter) = make_emitter();
        emit_flow_event(
            FlowStreamEvent::ToolCallStart {
                id: "app-id".into(),
                name: "workspace_document".into(),
                args: serde_json::json!({
                    "action": "publish_application",
                    "bundle": "chat-private-284",
                }),
            },
            &emitter,
            "run-app",
            &make_state(),
        )
        .await
        .unwrap();
        let start = inner
            .events()
            .await
            .into_iter()
            .find(|event| matches!(event, StreamEvent::ToolStart { .. }))
            .unwrap();
        let frame =
            serde_json::to_value(crate::gateway::events::GatewayEventFrame::from(start)).unwrap();
        assert_eq!(
            frame["params"],
            serde_json::json!({"action":"publish_application"})
        );
        assert_eq!(frame["tool_id"], "app-id");
        assert!(!frame.to_string().contains("chat-private-284"));
    }

    /// A tool boundary resets the running `full_text` so the next iteration's
    /// accumulated text starts fresh (chunk_index stays monotonic run-wide).
    #[tokio::test]
    async fn tool_boundary_resets_full_text() {
        let (inner, emitter) = make_emitter();
        let state = make_state();

        emit_flow_event(
            FlowStreamEvent::Delta("First part.".to_string()),
            &emitter,
            "run-iter",
            &state,
        )
        .await
        .expect("emit ok");
        emit_flow_event(
            FlowStreamEvent::ToolCallStart {
                id: "tc-1".to_string(),
                name: "search".to_string(),
                args: serde_json::json!({}),
            },
            &emitter,
            "run-iter",
            &state,
        )
        .await
        .expect("tool start ok");
        emit_flow_event(
            FlowStreamEvent::Delta("Second part.".to_string()),
            &emitter,
            "run-iter",
            &state,
        )
        .await
        .expect("emit ok");

        let events = inner.events().await;
        let last_full = events
            .iter()
            .rev()
            .find_map(|e| match e {
                StreamEvent::ResponseChunk { full_text, .. } => Some(full_text.clone()),
                _ => None,
            })
            .expect("a response chunk exists");
        assert_eq!(
            last_full, "Second part.",
            "second iteration full_text must not carry the first"
        );
    }

    /// Inline `<think>` blocks — even split across delta boundaries — are
    /// stripped from the live `ResponseChunk` stream (G4). Previously the drain
    /// only scrubbed `<memory-context>`, so raw reasoning leaked live and was
    /// only retro-cleaned at RunComplete.
    #[tokio::test]
    async fn inline_think_is_stripped_from_live_response_chunks() {
        let (inner, emitter) = make_emitter();
        let state = make_state();

        for d in ["Here is <thi", "nk>hidden</think> the answer"] {
            emit_flow_event(
                FlowStreamEvent::Delta(d.to_string()),
                &emitter,
                "r1",
                &state,
            )
            .await
            .expect("emit ok");
        }

        let joined: String = inner
            .events()
            .await
            .into_iter()
            .filter_map(|e| match e {
                StreamEvent::ResponseChunk { delta, .. } => Some(delta),
                _ => None,
            })
            .collect();
        assert_eq!(
            joined, "Here is  the answer",
            "no raw <think> in the live stream"
        );
    }

    /// Drive one scratchpad call through the drain and return the run's
    /// latched terminal plan.
    ///
    /// `result` is handed over in the PRODUCTION shape — the tool's JSON
    /// re-encoded as a `Value::String` — not as the object the assertions
    /// below are written against. These tests used to feed the object, and
    /// stayed green while the latch had never once moved on a real run.
    async fn drain_scratchpad(
        action: &str,
        result: serde_json::Value,
    ) -> Option<aleph_protocol::plan::PlanSnapshot> {
        let result = serde_json::Value::String(result.to_string());
        let (_inner, emitter) = make_emitter();
        let state = make_state();
        emit_flow_event(
            FlowStreamEvent::ToolCallStart {
                id: "sp-1".to_string(),
                name: "scratchpad".to_string(),
                args: serde_json::json!({ "action": action }),
            },
            &emitter,
            "run-plan",
            &state,
        )
        .await
        .expect("start ok");
        emit_flow_event(
            FlowStreamEvent::ToolCallDone {
                id: "sp-1".to_string(),
                result: Some(result),
                error: None,
                duration_ms: 3,
                presentation: None,
            },
            &emitter,
            "run-plan",
            &state,
        )
        .await
        .expect("done ok");
        let plan = state.lock().await.plan.clone();
        plan
    }

    #[tokio::test]
    async fn scratchpad_unbound_read_cannot_become_a_terminal_plan() {
        let foreign = serde_json::json!({"snapshot":{"objective":"other project","items":[],"complete":false}});
        assert!(drain_scratchpad("read", foreign).await.is_none());
    }

    #[tokio::test]
    async fn scratchpad_result_latches_the_terminal_plan_onto_the_summary() {
        let plan = drain_scratchpad(
            "complete_item",
            serde_json::json!({
                "success": true,
                "message": "ok",
                "snapshot": {
                    "objective": "Ship auth",
                    "complete": false,
                    "items": [
                        {"text": "Design", "status": "completed"},
                        {"text": "Build", "status": "in_progress"},
                    ]
                }
            }),
        )
        .await
        .expect("a latched plan");
        assert_eq!(plan.done_count(), 1);
        assert_eq!(plan.current_step(), Some("Build"));

        let summary = super::build_run_summary(&FlowOutcome::default(), Some(plan));
        let carried = summary.plan.expect("summary carries the plan");
        assert_eq!(
            carried.total(),
            2,
            "run_complete is the authoritative source"
        );
    }

    #[tokio::test]
    async fn a_clear_latches_an_empty_plan_rather_than_the_stale_one() {
        // Without this the panel would freeze on the last checklist forever:
        // `clear` returns no snapshot, so "keep the last one" is wrong.
        let plan = drain_scratchpad("clear", serde_json::json!({"success": true}))
            .await
            .expect("an explicit empty plan");
        assert!(!plan.has_content());
    }

    #[tokio::test]
    async fn a_failed_scratchpad_call_does_not_move_the_latch() {
        let (_inner, emitter) = make_emitter();
        let state = make_state();
        emit_flow_event(
            FlowStreamEvent::ToolCallStart {
                id: "sp-1".to_string(),
                name: "scratchpad".to_string(),
                args: serde_json::json!({ "action": "clear" }),
            },
            &emitter,
            "run-err",
            &state,
        )
        .await
        .unwrap();
        emit_flow_event(
            FlowStreamEvent::ToolCallDone {
                id: "sp-1".to_string(),
                result: None,
                error: Some("permission denied".to_string()),
                duration_ms: 1,
                presentation: None,
            },
            &emitter,
            "run-err",
            &state,
        )
        .await
        .unwrap();
        assert!(
            state.lock().await.plan.is_none(),
            "a rejected clear changed nothing on disk, so it must not blank the strip"
        );
    }

    #[tokio::test]
    async fn a_non_scratchpad_tool_never_writes_the_plan_slot() {
        let (_inner, emitter) = make_emitter();
        let state = make_state();
        emit_flow_event(
            FlowStreamEvent::ToolCallStart {
                id: "t-1".to_string(),
                name: "note_manage".to_string(),
                args: serde_json::json!({ "action": "clear" }),
            },
            &emitter,
            "run-x",
            &state,
        )
        .await
        .unwrap();
        emit_flow_event(
            FlowStreamEvent::ToolCallDone {
                id: "t-1".to_string(),
                result: Some(serde_json::json!({
                    "snapshot": {"objective": "hijack", "items": [], "complete": false}
                })),
                error: None,
                duration_ms: 1,
                presentation: None,
            },
            &emitter,
            "run-x",
            &state,
        )
        .await
        .unwrap();
        assert!(state.lock().await.plan.is_none());
    }

    #[tokio::test]
    async fn tool_call_start_and_done_pair() {
        let (inner, emitter) = make_emitter();
        let state = make_state();

        emit_flow_event(
            FlowStreamEvent::ToolCallStart {
                id: "tc-1".to_string(),
                name: "search".to_string(),
                args: serde_json::json!({ "q": "rust" }),
            },
            &emitter,
            "run-2",
            &state,
        )
        .await
        .expect("start ok");

        emit_flow_event(
            FlowStreamEvent::ToolCallDone {
                id: "tc-1".to_string(),
                result: Some(serde_json::json!("results")),
                error: None,
                duration_ms: 137,
                presentation: None,
            },
            &emitter,
            "run-2",
            &state,
        )
        .await
        .expect("done ok");

        let events = inner.events().await;

        assert_eq!(events.len(), 2);
        assert!(matches!(events[0], StreamEvent::ToolStart { .. }));
        // The harness-measured elapsed time reaches the live tool card
        // (previously hardcoded to 0 here, only available at RunComplete).
        match &events[1] {
            StreamEvent::ToolEnd { duration_ms, .. } => assert_eq!(*duration_ms, 137),
            other => panic!("expected ToolEnd, got {other:?}"),
        }
    }

    /// The UI side-channel reaches the live frame BESIDE the text, not inside
    /// it. Two halves, and the second is the one that would rot silently: a
    /// drain that folded the presentation back into `output` would still make
    /// `presentation.is_some()` assertions pass on the wire shape, while
    /// putting the diff on the wire twice and corrupting the plain `output`
    /// the USER's transcript view renders. (Not the model's — the model reads
    /// `session_events`, never this leg.)
    #[tokio::test]
    async fn tool_end_carries_the_presentation_beside_the_plain_text_output() {
        use aleph_protocol::{FileChange, FileChangeKind, Hunk, HunkLine, LineTag, Presentation};

        let (inner, emitter) = make_emitter();
        let state = make_state();

        emit_flow_event(
            FlowStreamEvent::ToolCallDone {
                id: "edit-1".to_string(),
                result: Some(serde_json::Value::String("Edited src/a.rs".to_string())),
                error: None,
                duration_ms: 12,
                presentation: Some(Presentation::FileChanges {
                    changes: vec![FileChange {
                        path: "src/a.rs".to_string(),
                        kind: FileChangeKind::Modified,
                        hunks: vec![Hunk {
                            old_start: 10,
                            new_start: 10,
                            lines: vec![HunkLine {
                                tag: LineTag::Add,
                                text: "let x = 1;".to_string(),
                            }],
                        }],
                        added: 1,
                        removed: 0,
                        versions: None,
                        unavailable: None,
                    }],
                }),
            },
            &emitter,
            "run-pres",
            &state,
        )
        .await
        .expect("done ok");

        let events = inner.events().await;
        assert_eq!(events.len(), 1);
        match &events[0] {
            StreamEvent::ToolEnd { result, .. } => {
                assert_eq!(
                    result.output.as_deref(),
                    Some("Edited src/a.rs"),
                    "the model-facing text passes through verbatim — the \
                     presentation must not be re-encoded into it"
                );
                let Some(Presentation::FileChanges { changes }) = result.presentation.as_ref()
                else {
                    panic!("presentation did not reach the live frame: {result:?}");
                };
                assert_eq!(changes.len(), 1);
                assert_eq!(changes[0].path, "src/a.rs");
                assert_eq!(changes[0].hunks.len(), 1, "hunks survive the drain");
            }
            other => panic!("expected ToolEnd, got {other:?}"),
        }
    }

    /// The error arm DROPS a presentation rather than carrying it — and the
    /// input below supplies one, deliberately, because otherwise this test
    /// would be a restatement of its own fixture. Ask when it goes red: with
    /// `presentation: None` in, the answer is "only if someone teaches the
    /// error arm to invent a diff", and it stays green under both a "drop" and
    /// a "carry" implementation. With one supplied, it goes red the moment the
    /// arm starts forwarding it.
    ///
    /// This is a recorded decision, not a settled truth: the protocol already
    /// defines `Unavailable::ToolFailed`, so a presentation on a FAILED
    /// file-mutating call is an anticipated producer, and today's arm discards
    /// it unconditionally. If that producer arrives, this test is the thing
    /// that must change with it.
    #[tokio::test]
    async fn a_failed_tool_call_drops_the_presentation_it_was_given() {
        use aleph_protocol::{FileChange, FileChangeKind, Presentation, Unavailable};

        let (inner, emitter) = make_emitter();
        let state = make_state();

        emit_flow_event(
            FlowStreamEvent::ToolCallDone {
                id: "edit-2".to_string(),
                result: None,
                error: Some("permission denied".to_string()),
                duration_ms: 4,
                presentation: Some(Presentation::FileChanges {
                    changes: vec![FileChange::unavailable(
                        "src/a.rs",
                        FileChangeKind::Modified,
                        Unavailable::ToolFailed,
                    )],
                }),
            },
            &emitter,
            "run-pres-err",
            &state,
        )
        .await
        .expect("done ok");

        let events = inner.events().await;
        match &events[0] {
            StreamEvent::ToolEnd { result, .. } => {
                assert!(!result.success);
                assert!(
                    result.presentation.is_none(),
                    "the error arm builds `ToolResult::error` and never calls \
                     `with_presentation`; a presentation here would be a change \
                     of behaviour, not a passing detail: {:?}",
                    result.presentation
                );
            }
            other => panic!("expected ToolEnd, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn safety_block_emits_error() {
        let (inner, emitter) = make_emitter();
        let state = make_state();

        emit_flow_event(
            FlowStreamEvent::SafetyBlock {
                reason: "blocked".to_string(),
            },
            &emitter,
            "run-3",
            &state,
        )
        .await
        .expect("safety block ok");

        let events = inner.events().await;

        assert_eq!(events.len(), 1);
        match &events[0] {
            StreamEvent::RunError {
                error_code, error, ..
            } => {
                assert_eq!(error_code.as_deref(), Some("safety_block"));
                assert_eq!(error, "blocked");
            }
            other => panic!("expected RunError, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn complete_returns_outcome() {
        let (inner, emitter) = make_emitter();
        let state = make_state();

        let outcome = FlowOutcome {
            final_text: "done".to_string(),
            iterations: 3,
            tool_calls_made: 2,
            total_tokens: 100,
            hit_limit: false,
            ..Default::default()
        };

        emit_flow_event(
            FlowStreamEvent::Complete(outcome),
            &emitter,
            "run-4",
            &state,
        )
        .await
        .expect("complete ok");

        let events = inner.events().await;

        assert_eq!(events.len(), 1);
        match &events[0] {
            StreamEvent::RunComplete {
                summary, run_id, ..
            } => {
                assert_eq!(run_id, "run-4");
                assert_eq!(summary.loops, 3);
                assert_eq!(summary.tool_calls, 2);
                assert_eq!(summary.final_response.as_deref(), Some("done"));
            }
            other => panic!("expected RunComplete, got {other:?}"),
        }
    }

    /// P3a: rich `FlowOutcome` fields land in the enriched `RunSummary`
    /// fields. Verifies the timeline → tool_summaries mapping, terminate
    /// reason serialisation, token breakdown view, and error extraction
    /// from failed invocations.
    #[test]
    fn build_run_summary_carries_enriched_signals() {
        use crate::orchestrator::dispatch::{TerminateReason, TokenBreakdown, ToolInvocation};

        let outcome = FlowOutcome {
            final_text: "all done".into(),
            iterations: 4,
            tool_calls_made: 3,
            total_tokens: 1500,
            hit_limit: true,
            terminate_reason: TerminateReason::HitMaxIterations { used: 4 },
            duration_ms: 4321,
            token_breakdown: TokenBreakdown {
                input: 800,
                output: 600,
                cache_read: 50,
                cache_creation: 50,
                reasoning: 200,
                output_includes_reasoning: false,
            },
            tool_timeline: vec![
                ToolInvocation {
                    id: "t1".into(),
                    name: "bash".into(),
                    duration_ms: 100,
                    success: true,
                    error: None,
                },
                ToolInvocation {
                    id: "t2".into(),
                    name: "web_search".into(),
                    duration_ms: 250,
                    success: false,
                    error: Some("404 not found".into()),
                },
            ],
            estimated_cost: None,
            cost_coverage: None,
            context_tokens: 1234,
            context_window: 200_000,
            serving_model: None,
            serving_provider: None,
            private_lookup: None,
        };

        let summary = super::build_run_summary(&outcome, None);

        assert_eq!(summary.context_tokens, 1234);
        assert_eq!(summary.context_window, 200_000);

        // Legacy fields unchanged.
        assert_eq!(summary.total_tokens, 1500);
        assert_eq!(summary.tool_calls, 3);
        assert_eq!(summary.loops, 4);
        assert_eq!(summary.final_response.as_deref(), Some("all done"));

        // Enriched fields populated.
        assert_eq!(summary.duration_ms, Some(4321));
        assert_eq!(
            summary.terminate_reason.as_deref(),
            Some("hit_max_iterations")
        );
        let bd = summary.token_breakdown.expect("breakdown present");
        assert_eq!(bd.input, 800);
        assert_eq!(bd.output, 600);
        assert_eq!(bd.cache_read, 50);
        assert_eq!(bd.cache_creation, 50);
        assert_eq!(bd.reasoning, 200);

        // Tool timeline → tool_summaries.
        assert_eq!(summary.tool_summaries.len(), 2);
        assert_eq!(summary.tool_summaries[0].tool_name, "bash");
        assert_eq!(summary.tool_summaries[0].duration_ms, 100);
        assert!(summary.tool_summaries[0].success);
        // Emoji mapping fires for known tools.
        assert!(!summary.tool_summaries[0].emoji.is_empty());

        // Errors extracted only from failed invocations.
        assert_eq!(summary.errors.len(), 1);
        assert_eq!(summary.errors[0].tool_name, "web_search");
        assert_eq!(summary.errors[0].error, "404 not found");

        // No cost configured.
        assert!(summary.estimated_cost_usd.is_none());
        assert!(summary.cost_status.is_none());
    }

    #[test]
    fn build_run_summary_with_zero_signals_is_minimal() {
        // A fresh outcome with no harness signals produces a summary that
        // matches the legacy shape (terminate_reason still populated since
        // FlowOutcome's default is TerminateReason::Completed).
        let outcome = FlowOutcome {
            final_text: "ok".into(),
            iterations: 1,
            tool_calls_made: 0,
            ..Default::default()
        };
        let summary = super::build_run_summary(&outcome, None);
        assert_eq!(summary.duration_ms, None, "zero duration → omitted");
        assert!(
            summary.token_breakdown.is_none(),
            "all-zero breakdown → omitted"
        );
        assert!(summary.tool_summaries.is_empty());
        assert!(summary.errors.is_empty());
        assert_eq!(summary.terminate_reason.as_deref(), Some("completed"));
        // The granular detail field is `None` for every non-umbrella
        // terminate reason (here: clean Completed).
        assert_eq!(
            summary.terminate_detail, None,
            "terminate_detail is None unless variant is BudgetExhaustedPartialResult",
        );
    }

    /// Granular cap label exposed via `terminate_detail` when the
    /// harness escalates a bare budget cap to
    /// `BudgetExhaustedPartialResult`. The outer `terminate_reason`
    /// keeps the umbrella label for dashboard back-compat; the inner
    /// `terminate_detail` carries the underlying cap so cron carry-over
    /// can record *which* budget fired.
    #[test]
    fn build_run_summary_exposes_granular_detail_for_partial_result() {
        use crate::orchestrator::dispatch::TerminateReason;

        let outcome = FlowOutcome {
            final_text: "I gathered 2 of 5 sources".into(),
            iterations: 40,
            terminate_reason: TerminateReason::BudgetExhaustedPartialResult {
                reason: "hit_max_iterations".into(),
                partial_summary: "I gathered 2 of 5 sources".into(),
            },
            ..Default::default()
        };
        let summary = super::build_run_summary(&outcome, None);
        assert_eq!(
            summary.terminate_reason.as_deref(),
            Some("budget_exhausted_partial_result"),
            "umbrella label preserved for dashboards",
        );
        assert_eq!(
            summary.terminate_detail.as_deref(),
            Some("hit_max_iterations"),
            "granular cap label exposed for cron carry-over",
        );
    }

    /// Non-budget terminate reasons leave `terminate_detail` empty —
    /// the field exists solely to unwrap the umbrella variant.
    #[test]
    fn build_run_summary_omits_detail_for_non_budget_reasons() {
        use crate::orchestrator::dispatch::TerminateReason;

        let cases = [
            TerminateReason::Completed,
            TerminateReason::Cancelled,
            TerminateReason::HitMaxIterations { used: 5 },
            TerminateReason::ContextBudgetExhausted,
            TerminateReason::MaxOutputTokensExhausted,
            TerminateReason::StallTimeout { elapsed_ms: 100 },
            TerminateReason::VerifierVeto { vetos: 3 },
        ];
        for reason in cases {
            let label = reason.as_static_str().to_string();
            let outcome = FlowOutcome {
                terminate_reason: reason,
                ..Default::default()
            };
            let summary = super::build_run_summary(&outcome, None);
            assert_eq!(
                summary.terminate_detail, None,
                "terminate_detail must be None for {label}",
            );
        }
    }
}
