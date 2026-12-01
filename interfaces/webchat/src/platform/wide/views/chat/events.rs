//! Maps Gateway streaming events (run.*) to `ChatState` mutations.

// The peer-echo predicate lives in `aleph-protocol`, beside the frame it
// judges: the TUI has to answer the same question and cannot see this crate,
// and two copies of a delivery predicate is two answers — the wrong one
// renders a user their own message twice.
use super::state::{
    ChatState, ContextUsage, ModelInfo, ProviderRetryNotice, RunCost, RunHalt, ToolSettlement,
};
use crate::context::{DashboardState, GatewayEvent};
use crate::i18n::{td_string, I18nCtx, Locale};
use crate::state::canvas::CanvasState;
use crate::state::clarification::{EndOutcome, PushOutcome};
use crate::state::layout::{auto_reveal_decision, WorkspaceBody, WorkspaceState};
use crate::state::notifications::{AskOptionView, AskQuestionView, PendingAskView};
use crate::state::sessions::SessionMap;
use crate::state::user_directory::UserDirectoryState;
use aleph_protocol::peer_message_is_renderable;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

/// Parse one entry of the `AskUser` frame's structured `questions` array.
///
/// A question with no `prompt` is dropped rather than rendered blank: an empty
/// card is indistinguishable from a bug, and the flat `question` field is still
/// there to fall back on.
fn parse_ask_question(value: &serde_json::Value) -> Option<AskQuestionView> {
    let prompt = value.get("prompt")?.as_str()?.to_string();
    Some(AskQuestionView {
        id: value
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        header: value
            .get("header")
            .and_then(|v| v.as_str())
            .filter(|h| !h.trim().is_empty())
            .map(String::from),
        prompt,
        options: value
            .get("options")
            .and_then(serde_json::Value::as_array)
            .map(|opts| {
                opts.iter()
                    .filter_map(|o| {
                        Some(AskOptionView {
                            label: o.get("label")?.as_str()?.to_string(),
                            description: o
                                .get("description")
                                .and_then(|d| d.as_str())
                                .filter(|d| !d.trim().is_empty())
                                .map(String::from),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
        multi_select: value
            .get("multi_select")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        secret: value
            .get("secret")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}

/// Open `canvas_id` in the workspace pane's canvas body and show it.
///
/// The one path every "show me this canvas" affordance takes — the auto-reveal
/// below and the transcript tool card's button. It goes through
/// `views::canvas::open_canvas` (not a bare `open_canvas.set`) because that is
/// where the fetch lives: setting the id alone renders an editor with no
/// document.
pub(crate) fn reveal_canvas(
    dashboard: DashboardState,
    canvas: CanvasState,
    workspace: WorkspaceState,
    i18n: I18nCtx,
    canvas_id: String,
    switch_to_split: bool,
) {
    // Already open: show it, do not re-open it. `open_canvas` clears `doc`
    // before fetching, which unmounts the editor — so re-opening the canvas
    // the model is drawing on would tear down the camera, the undo stack and
    // any drag in progress once per tool call, and a model drawing a diagram
    // makes a lot of tool calls. The open document is kept current by the
    // `canvas.updated` reconciler instead; that is what those wires are for.
    let already_open =
        canvas.open_canvas.try_get_untracked().flatten().as_deref() == Some(canvas_id.as_str());
    if !already_open {
        crate::views::canvas::open_canvas(dashboard, canvas, i18n, canvas_id);
    }
    if switch_to_split {
        workspace.reveal(WorkspaceBody::Canvas);
    } else {
        // Already open: select the body without re-running `set_layout`,
        // which would rewrite `localStorage` and clear a badge for a pane the
        // user is already looking at.
        workspace.body.set(WorkspaceBody::Canvas);
    }
}

/// A `canvas` tool call just finished in the foreground run: reveal what it
/// touched, if the decision table says so.
///
/// Thin on purpose — the rule is `auto_reveal_decision` (pure, in
/// `state/layout.rs`) and the id extraction is
/// `views::canvas::canvas_id_from_tool_result` (pure, tested against both
/// wire shapes). This function only reads the event and calls them.
fn canvas_auto_reveal(
    dashboard: DashboardState,
    canvas: CanvasState,
    workspace: WorkspaceState,
    i18n: I18nCtx,
    run_id: &str,
    trace_event: &serde_json::Value,
) {
    let kind = trace_event
        .get("type")
        .or_else(|| trace_event.get("kind"))
        .and_then(|k| k.as_str())
        .unwrap_or("");
    if kind != "tool_call_completed" {
        return;
    }
    let tool_name = trace_event
        .get("call")
        .and_then(|c| c.get("tool_name"))
        .and_then(|t| t.as_str())
        .unwrap_or("");
    if tool_name != crate::views::canvas::CANVAS_TOOL {
        return;
    }
    let result = trace_event
        .get("result")
        .unwrap_or(&serde_json::Value::Null);
    let canvas_id = crate::views::canvas::canvas_id_from_tool_result(result);
    let decision = auto_reveal_decision(
        workspace.mode.get_untracked(),
        workspace.auto_reveal_muted_run.get_untracked().as_deref(),
        run_id,
        canvas_id.as_deref(),
    );
    let Some(action) = decision else { return };
    reveal_canvas(
        dashboard,
        canvas,
        workspace,
        i18n,
        action.open_canvas,
        action.switch_to_split,
    );
}

/// Project one persisted/live `AgentTraceEvent` (tagged `kind` or `type`)
/// onto `ChatState` (step bubbles, tool status, narration) + `WorkspaceState`
/// (tool args/result payloads, current iteration). The single projection
/// shared by the live WS stream and `trace.by_runs` replay so the two paths
/// can never drift.
pub(crate) fn apply_trace_event(
    chat: ChatState,
    workspace: WorkspaceState,
    run_id: &str,
    trace_event: &serde_json::Value,
    locale: Locale,
) -> Option<(usize, Option<u64>)> {
    // The harness serializes `LoopTraceEvent` with `#[serde(tag =
    // "type")]`, so the discriminator arrives as `type`. The
    // protocol `AgentTraceEvent` form tags it `kind`; accept either
    // so both wire shapes parse.
    let kind = trace_event
        .get("type")
        .or_else(|| trace_event.get("kind"))
        .and_then(|k| k.as_str())
        .unwrap_or("");

    match kind {
        "tool_call_started" => {
            let call = trace_event.get("call");
            let tool_id = call
                .and_then(|c| c.get("tool_id"))
                .and_then(|t| t.as_str())
                .unwrap_or("");
            let tool_name = call
                .and_then(|c| c.get("tool_name"))
                .and_then(|t| t.as_str())
                .unwrap_or("tool");
            chat.update_tool(run_id, tool_id, tool_name, "running", None);
            // No badge bump here. A tool starting is not something the right
            // pane shows — it shows what the session *produced* — and the
            // badge that used to fire from this line was inspector-era
            // residue: it advertised a pane whose contents had not changed,
            // and was silent when they had. `ArtifactsSurface` owns it now,
            // driven by the artifact listing.
            //
            // Capture args/input for the chat column's tool card. Schema
            // varies by tool kind — try the two known keys.
            if !tool_id.is_empty() {
                let args = call
                    .and_then(|c| c.get("input").or_else(|| c.get("args")))
                    .cloned();
                if let Some(args) = args {
                    workspace.record_tool_args(run_id, tool_id, args);
                }
            }
        }
        "tool_call_completed" => {
            let call = trace_event.get("call");
            let tool_id = call
                .and_then(|c| c.get("tool_id"))
                .and_then(|t| t.as_str())
                .unwrap_or("");
            let tool_name = call
                .and_then(|c| c.get("tool_name"))
                .and_then(|t| t.as_str())
                .unwrap_or("");
            let duration = call
                .and_then(|c| c.get("duration_ms"))
                .and_then(serde_json::Value::as_u64);
            let result = trace_event
                .get("result")
                .unwrap_or(&serde_json::Value::Null);
            let status = if result.get("Error").is_some() {
                "failed"
            } else {
                "completed"
            };
            chat.update_tool(run_id, tool_id, tool_name, status, duration);
            // Mirror the result into workspace state so the
            // tool-detail view can show actual output.
            if !tool_id.is_empty() {
                workspace.record_tool_result(run_id, tool_id, result.clone());
            }
            // Project scratchpad plan snapshots into the sticky Todo panel.
            if tool_name == "scratchpad" {
                let action = call
                    .and_then(|c| c.get("input"))
                    .and_then(|i| i.get("action"))
                    .and_then(|a| a.as_str())
                    .unwrap_or("");
                // The harness serializes a tool's structured output as a
                // JSON-encoded STRING inside `Success.output` (the same text the
                // model is shown), so `output` is a `Value::String`, not an
                // object — `o.get("snapshot")` on a string is always `None`.
                // The decode lives in `aleph_protocol::plan` now, shared with
                // the gateway's run-end latch and the TUI's live projection:
                // this view had the decode and its two twins did not (§16).
                let snapshot_value = result
                    .get("Success")
                    .and_then(|s| s.get("output"))
                    .and_then(aleph_protocol::plan::snapshot_value_from_tool_output);
                let snapshot = snapshot_value.as_ref();
                // Sink the prior plan before the new snapshot overwrites it.
                // Only a fresh decomposition (`set_plan`) or explicit teardown
                // (`clear`) supersedes — `start_item`/`complete_item`/
                // `set_objective` are in-place updates to the SAME plan and must
                // not archive. Gated on `has_activity` so a pristine refinement
                // is silently replaced.
                if action == "set_plan" || action == "clear" {
                    let completion_seq = call
                        .and_then(|c| c.get("scratchpad_completion_seq"))
                        .and_then(serde_json::Value::as_u64);
                    chat.archive_scratchpad_plan(run_id, completion_seq);
                }
                chat.apply_plan_update(super::plan::scratchpad_plan_update(action, snapshot));
            }
        }
        "tool_summary" => {
            if let Some(summary) = trace_event.get("summary").and_then(|s| s.as_str()) {
                append_reasoning(chat, summary);
            }
        }
        "turn_started" => {
            let Some(iteration) = trace_event
                .get("iteration")
                .and_then(serde_json::Value::as_u64)
                .map(|v| v as usize)
            else {
                return None;
            };
            chat.begin_step(run_id, iteration);
            // Turn boundary reached with prompts still queued → ask the composer
            // (which owns the send pipeline) to steer them into the live run.
            // Guarded so we only wake the flush Effect when there's something to
            // flush.
            if chat.active_run_id.get_untracked().is_some()
                && !chat.prompt_queue.get_untracked().is_empty()
            {
                chat.flush_pulse.update(|n| *n = n.wrapping_add(1));
            }
        }
        "text_emitted" => {
            let iteration = trace_event.get("iteration")?.as_u64()? as usize;
            let text = trace_event
                .get("text")
                .and_then(|t| t.as_str())
                .unwrap_or("");
            let row = chat.set_step_text(run_id, iteration, text)?;
            let source_seq = trace_event
                .get("assistant_source_seq")
                .and_then(serde_json::Value::as_u64);
            // A later or legacy text event may replace the text on this row.
            return Some((row, source_seq));
        }
        // Recovery: context overflowed → history compacted → retried. Surface
        // the "what problem / how handled / outcome" so a long run isn't a
        // silent pause.
        "reactive_compaction_attempted" => {
            let succeeded = trace_event
                .get("succeeded")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let note = if succeeded {
                td_string!(locale, narration.compaction_ok).to_string()
            } else {
                td_string!(locale, narration.compaction_failed).to_string()
            };
            append_reasoning(chat, &note);
        }
        // Watchdog: the model tried to finish but its scratchpad checklist
        // still has unchecked items, so the loop was forced to continue.
        // Surface the interception reason (R5 — no black box).
        "verifier_veto" => {
            let reason = trace_event
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            append_reasoning(
                chat,
                &format!(
                    "🔁 {}: {reason}",
                    td_string!(locale, narration.verifier_veto)
                ),
            );
        }
        // Historical replay compatibility only: the removed runtime no longer
        // emits any MoA events, and these are not live protocol behavior.
        // Keep all four branches so historical traces still render by design.
        "moa_advisor" => {
            let index = trace_event
                .get("index")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let count = trace_event
                .get("count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let label = trace_event
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let text = trace_event
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let error = trace_event.get("error").and_then(|v| v.as_str());
            let advisor = td_string!(locale, narration.moa_advisor);
            if count == 0 {
                // Activation failure (runner build error): MoA didn't engage.
                append_reasoning(
                    chat,
                    &format!(
                        "⚠ {}: {}",
                        td_string!(locale, narration.moa_inactive),
                        error.unwrap_or("unknown")
                    ),
                );
            } else if let Some(err) = error {
                append_reasoning(
                    chat,
                    &format!("◇ {advisor} {index}/{count} — {label}\n⚠ {err}"),
                );
            } else {
                append_reasoning(
                    chat,
                    &format!("◇ {advisor} {index}/{count} — {label}\n{text}"),
                );
            }
        }
        // Historical replay compatibility only; retained for rendering old
        // traces. The removed runtime no longer emits this event.
        "moa_aggregating" => {
            let aggregator = trace_event
                .get("aggregator")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let n = trace_event
                .get("advisor_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let cached = trace_event
                .get("cached")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let aggregating = td_string!(locale, narration.moa_aggregating);
            if cached {
                append_reasoning(
                    chat,
                    &format!(
                        "◆ {aggregating} ({aggregator}, {})",
                        td_string!(locale, narration.moa_cached_advisors)
                    ),
                );
            } else {
                append_reasoning(
                    chat,
                    &format!(
                        "◆ {aggregating} ({aggregator}, {n} {})",
                        td_string!(locale, narration.moa_advisors)
                    ),
                );
            }
        }
        // Historical replay compatibility only; retained for rendering old
        // traces. The removed runtime no longer emits this event.
        "moa_advisor_spend" => {
            let input = trace_event
                .get("input_tokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let output = trace_event
                .get("output_tokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let billed = trace_event
                .get("billed_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let n = trace_event
                .get("advisor_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let cost = trace_event
                .get("cost_usd")
                .and_then(serde_json::Value::as_f64);
            let cost_str = cost.map_or(String::new(), |c| format!(" ≈ ${c:.4}"));
            append_reasoning(
                chat,
                &format!(
                    "▫ {}: {input}+{output} tokens ({billed}/{n} {}){cost_str}",
                    td_string!(locale, narration.moa_spend),
                    td_string!(locale, narration.moa_billed)
                ),
            );
        }
        // Historical replay compatibility only; retained for rendering old
        // traces. The removed runtime no longer emits this event.
        "moa_turn_trace" => {
            let preset = trace_event
                .get("preset")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let payload = trace_event.get("payload").cloned().unwrap_or_default();
            let mut block = format!(
                "📋 {} {preset}",
                td_string!(locale, narration.moa_turn_trace_preset)
            );
            if let Some(advisors) = payload
                .get("advisors")
                .and_then(serde_json::Value::as_array)
            {
                let advisor = td_string!(locale, narration.moa_advisor);
                for (i, a) in advisors.iter().enumerate() {
                    let label = a.get("label").and_then(|v| v.as_str()).unwrap_or("");
                    let output = a.get("output").and_then(|v| v.as_str()).unwrap_or("");
                    block.push_str(&format!(
                        "\n─── {advisor} {} — {label} ───\n{output}",
                        i + 1
                    ));
                }
            }
            if let Some(out) = payload.get("aggregator_output").and_then(|v| v.as_str()) {
                let status = payload
                    .get("aggregator_status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("ok");
                block.push_str(&format!(
                    "\n─── {} ({status}) ───\n{out}",
                    td_string!(locale, narration.moa_aggregator)
                ));
            }
            append_reasoning(chat, &block);
        }
        // Live per-call cache telemetry → the composer's `cache N%` chip.
        // Fires once per LLM call (whitelisted onto the wire by
        // `AgentTraceEmitSink` for exactly this purpose). The percentage is
        // the canonical `read / (input + read)` — the same number the TUI
        // status bar and the core DB rollup show for the same call.
        "provider_usage" => {
            if let Some(pct) = provider_usage_pct(trace_event) {
                chat.live_cache_pct.set(Some(pct));
            }
        }
        _ => {}
    }
    None
}

/// The `cache N%` chip value from one live `provider_usage` trace event, or
/// `None` when the call reported no cache activity (a cache-less provider
/// must never surface a misleading 0%). The formula is the canonical
/// `aleph_protocol::cache_hit_ratio` — `read / (input + read)`, the same
/// number the TUI status bar and the core DB rollup show for the same call.
/// Pure so the wire-shape contract is host-testable.
fn provider_usage_pct(trace_event: &serde_json::Value) -> Option<u64> {
    let read = trace_event
        .get("cache_read_tokens")
        .and_then(serde_json::Value::as_u64);
    let creation = trace_event
        .get("cache_creation_tokens")
        .and_then(serde_json::Value::as_u64);
    if read.unwrap_or(0) == 0 && creation.unwrap_or(0) == 0 {
        return None;
    }
    let input = trace_event
        .get("input_tokens")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    // `unwrap_or(0.0)`: a pure cold write (creation reported, read not) is a
    // 0% call, not an unknown one.
    let ratio = aleph_protocol::cache_hit_ratio(input, read).unwrap_or(0.0);
    Some((ratio * 100.0).round() as u64)
}

/// Reconstruct one assistant run's chat bubbles + workspace tool payloads from
/// its persisted trace `events`, mirroring the live event order: open the
/// `assistant-{run}` placeholder, project every event through
/// `apply_trace_event`, finalize the turn, then overwrite the trailing answer
/// bubble's text with the history-authoritative `final_content`. Earlier turns
/// become `intermediate-{run}-{n}` bubbles; the trailing `assistant-{run}`
/// bubble is the final answer.
pub(crate) fn replay_run(
    chat: ChatState,
    workspace: WorkspaceState,
    run_id: &str,
    events: &[serde_json::Value],
    final_content: &str,
    failed_reply_source: Option<u64>,
    locale: Locale,
) -> Vec<(u64, String)> {
    let start = chat.messages.with_untracked(Vec::len);
    chat.start_assistant_message(run_id);
    let mut sources = std::collections::HashMap::new();
    for ev in events {
        // Replay always reconstructs the conversation being viewed — treat
        // it as foreground so live-follow behaves the same as it did live.
        if let Some((row, source_seq)) = apply_trace_event(chat, workspace, run_id, ev, locale) {
            sources.insert(row, source_seq);
        }
    }
    chat.complete_run(run_id);
    // A persisted trace that ends mid-tool (run killed / process died between
    // `ToolCallStarted` and `ToolCallCompleted`) would otherwise replay a row
    // that pulses `running` forever in a conversation that ended days ago.
    chat.settle_orphan_tools(run_id);
    // During a failed Think, the last durable message can belong to the prior
    // step. Its trace already renders it there, and the live tail can carry
    // a different step's preview and error.
    let earlier_think_is_visible = failed_reply_source.is_some_and(|expected| {
        chat.messages.with_untracked(|rows| {
            sources.iter().any(|(&index, &source)| {
                index >= start
                    && source == Some(expected)
                    && rows[index].is_intermediate
                    && !rows[index].content.trim().is_empty()
            })
        })
    });
    if !earlier_think_is_visible {
        // Mirror the live run_complete promotion of the trailing answer.
        chat.finalize_answer(run_id, final_content);
    }
    // Only text still on screen can stand in for a durable row. A final answer
    // promotes the current history row, replacing any trace text in its bubble.
    chat.messages.with_untracked(|rows| {
        rows.iter()
            .enumerate()
            .skip(start)
            .filter(|(_, row)| !row.is_final && !row.content.trim().is_empty())
            .filter_map(|(index, row)| Some(((*sources.get(&index)?)?, row.id.clone())))
            .collect()
    })
}

fn append_reasoning(chat: ChatState, summary: &str) {
    if summary.is_empty() {
        return;
    }

    chat.reasoning_text.update(|text: &mut String| {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(summary);
    });
}

/// Project the fields shared by live context events and terminal summaries.
/// Older terminal senders use zero for a run that made no LLM call.
fn apply_context_gauge(chat: ChatState, summary: &serde_json::Value, terminal: bool) {
    use shared_ui_logic::transcript::project_occupancy;

    let token_count = |key| {
        summary
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
    };
    let used = token_count("context_tokens").filter(|value| !terminal || *value > 0);
    let window = token_count("context_window");
    if used.is_none() && window.unwrap_or(0) == 0 {
        return;
    }
    let total = summary
        .get("total_tokens")
        .and_then(serde_json::Value::as_u64);
    let occupancy = project_occupancy(used, window, total);
    chat.context_usage.update(|prior| {
        *prior = Some(ContextUsage::with_latest(occupancy, *prior));
    });
}

/// T2.13: project one `StreamEvent::Reasoning` into the per-run
/// reasoning buffer that the existing `ReasoningPanel` renders.
///
/// Backend has always emitted these events — the structured alternative to
/// the flat `reasoning` events — but the panel's `match event_type`
/// dispatcher never had a `"reasoning_block"` arm, so the content never
/// reached `chat.reasoning_text` and the user never saw structured
/// reasoning. The TUI has always consumed these (`StreamEvent::Reasoning
/// { content, .. } => append_reasoning_entry`); the panel is the lone
/// straggler this closes.
///
/// `step_type` / `label` / `confidence` / `is_final` are decoded but not
/// projected: the panel's reasoning UI is a flat transcript pane, not a
/// structured step list, so those fields would not change anything visually.
/// If a future revision splits reasoning by step type, those fields become
/// the source.
///
/// No-op on missing/blank content so a malformed payload cannot append a
/// spurious newline to the transcript.
fn apply_reasoning_block(chat: ChatState, data: &serde_json::Value) {
    let content = data
        .get("content")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if content.is_empty() {
        return;
    }
    append_reasoning(chat, content);
}

/// T2.13: project one `StreamEvent::UncertaintySignal` into the per-run
/// `uncertainty_signals` map that the assistant bubble's chip reads.
///
/// Mirrors the TUI's `add_system_message` in spirit, but instead of a
/// system line the panel renders a small chip on the trailing assistant
/// bubble — same data, less screen real estate, doesn't disturb the
/// conversational rhythm. Field names follow `aleph_protocol`'s
/// `UncertaintySignal` exactly (`uncertainty`, `suggested_action`), so a
/// change to the wire shape on one side is picked up here.
///
/// No-op on either field missing — both must be present for the chip to
/// render something honest. `set_uncertainty` additionally drops the call
/// when `uncertainty` is whitespace, so a structured event with an empty
/// prose string cannot render an unexplained chip.
fn apply_uncertainty_signal(chat: ChatState, run_id: &str, data: &serde_json::Value) {
    let uncertainty = match data.get("uncertainty").and_then(serde_json::Value::as_str) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return,
    };
    let action = match data.get("suggested_action").and_then(|v| {
        serde_json::from_value::<aleph_protocol::events::UncertaintyAction>(v.clone()).ok()
    }) {
        Some(a) => a,
        None => return,
    };
    chat.set_uncertainty(
        run_id,
        crate::views::chat::state::UncertaintyNote {
            uncertainty,
            action,
        },
    );
}

/// Project the run's cost + token split from the `run_complete` summary onto
/// the assistant bubble's meta line. Core prices the run (`estimated_cost_usd`
/// / `cost_status`) and splits the tokens (`token_breakdown`); the panel only
/// renders (R4). No-op when the summary carries neither a price nor a token
/// total — a cost-less run must show nothing, not "$0.00".
fn apply_run_cost(chat: ChatState, run_id: &str, summary: &serde_json::Value) {
    let usd = summary
        .get("estimated_cost_usd")
        .and_then(serde_json::Value::as_f64);
    let status = summary
        .get("cost_status")
        .and_then(|v| v.as_str())
        .map(String::from);
    let total_tokens = summary
        .get("total_tokens")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let breakdown = summary.get("token_breakdown");
    let field = |k: &str| {
        breakdown
            .and_then(|b| b.get(k))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    if usd.is_none() && total_tokens == 0 {
        return;
    }
    chat.set_run_cost(
        run_id,
        RunCost {
            usd,
            status,
            total_tokens,
            input_tokens: field("input"),
            output_tokens: field("output"),
            // Same object, same wire shape — these two were simply not read,
            // which left the panel unable to say whether a session was
            // re-billing its history at `cache_creation`.
            cache_read_tokens: field("cache_read"),
            cache_creation_tokens: field("cache_creation"),
        },
    );
}

/// Project `run_complete`'s `summary.terminate_reason` into the panel's halt
/// shape. Pure, so the wire-shape contract is host-testable.
///
/// `None` for three distinct inputs that all mean "say nothing": a clean
/// `"completed"`, a core old enough not to send the field, and — the one worth
/// naming — a run that failed *before* the loop started, whose synthesized
/// summary clears the field on purpose rather than let
/// `FlowOutcome::default()` claim it completed (see
/// `execution_engine::helpers::pre_outcome_summary`). Rendering "unknown" for
/// that last one would be the panel inventing an answer core declined to give.
fn parse_run_halt(summary: &serde_json::Value) -> Option<RunHalt> {
    let reason = summary.get("terminate_reason")?.as_str()?;
    if reason.is_empty() || reason == "completed" {
        return None;
    }
    Some(RunHalt {
        reason: reason.to_string(),
        detail: summary
            .get("terminate_detail")
            .and_then(|v| v.as_str())
            .filter(|d| !d.is_empty())
            .map(String::from),
    })
}

/// Read `run_complete`'s authoritative `summary.plan`. `None` for a core that
/// predates the field or a run that never touched the scratchpad — both mean
/// "leave the live projection alone". Pure, so the wire-shape contract is
/// host-testable.
fn parse_summary_plan(summary: &serde_json::Value) -> Option<super::plan::PlanView> {
    serde_json::from_value(summary.get("plan")?.clone()).ok()
}

/// Project `run_complete`'s authoritative `summary.tool_summaries[]` into the
/// panel's settlement shape. Pure so the wire-shape contract is host-testable.
///
/// Entries without a `tool_id` are skipped: a settlement addresses a row by id,
/// and an id-less one could only ever create an unaddressable orphan.
fn parse_tool_settlements(summary: &serde_json::Value) -> Vec<ToolSettlement> {
    let Some(items) = summary
        .get("tool_summaries")
        .and_then(serde_json::Value::as_array)
    else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let tool_id = item.get("tool_id").and_then(|v| v.as_str())?;
            if tool_id.is_empty() {
                return None;
            }
            Some(ToolSettlement {
                tool_id: tool_id.to_string(),
                tool_name: item
                    .get("tool_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                duration_ms: item
                    .get("duration_ms")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
                success: item
                    .get("success")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true),
            })
        })
        .collect()
}

/// Back-fill tool *result* payloads for the run's failures from
/// `summary.errors[]`, so a failed call whose `tool_call_completed` mirror was
/// dropped still renders its error text in the card body / detail pane instead
/// of an empty "…".
///
/// Written in the same `{"Error":{"error":…}}` envelope the live path records,
/// so `tool_card::error_message` picks it up with no new branch. Never
/// overwrites a payload the live stream already captured — that one is richer.
fn backfill_tool_errors(workspace: WorkspaceState, run_id: &str, summary: &serde_json::Value) {
    let Some(items) = summary.get("errors").and_then(serde_json::Value::as_array) else {
        return;
    };
    for item in items {
        let (Some(tool_id), Some(error)) = (
            item.get("tool_id").and_then(|v| v.as_str()),
            item.get("error").and_then(|v| v.as_str()),
        ) else {
            continue;
        };
        if tool_id.is_empty() {
            continue;
        }
        let already_captured = workspace
            .get_tool_payload(run_id, tool_id)
            .is_some_and(|p| p.result.is_some());
        if already_captured {
            continue;
        }
        workspace.record_tool_result(
            run_id,
            tool_id,
            serde_json::json!({ "Error": { "error": error } }),
        );
    }
}

/// Adopt a queued run into `chat` only when nothing else is in flight there.
/// Extracted (like `resolve_target` below) so the guard is unit-testable
/// without a Leptos event dependency.
///
/// A `RunQueued` frame arrives BECAUSE the session is busy, so the run it
/// names is very often someone else's — a teammate, a second tab, a channel,
/// cron. Calling `start_assistant_message` unconditionally here (a run-START)
/// would sink the live run's plan capsule, add an empty bubble under it, and
/// re-point Stop at a run the user never sent. No bubble is needed anyway:
/// the queued indicator renders off `phase` alone (`messages.rs`'s queued
/// `<Show>` is a sibling of the Thinking one, not a bubble).
///
/// Why this is right in each case:
/// - **Own send:** the composer's `sessions.bind_run` never calls
///   `start_assistant_message`, so `active_run_id` is still `None` when this
///   frame lands → adopts → renders.
/// - **Foreign run while one is live:** `active_run_id` is `Some(other)` →
///   no adopt → `mark_queued` no-ops (it is already scoped to
///   `active_run_id`) → nothing is clobbered.
/// - **Idle conversation:** adopts. Coherent for a shared session — the
///   front of the lane is that conversation's next turn.
/// - It also removes the phantom-run risk from a steered send, since a steer
///   only happens while a run is live, which is exactly the no-adopt case.
fn apply_run_queued(chat: ChatState, run_id: &str, ahead: u16) {
    if chat.active_run_id.get_untracked().is_none() {
        chat.active_run_id.set(Some(run_id.to_string()));
    }
    chat.mark_queued(run_id, ahead);
}

/// The core folded the send `folded` into `joined`, the run already live on
/// the same session; `folded` gets no other frame.
///
/// Only a conversation following `folded` itself changes: that happens when
/// the send arrived while this client followed nothing, so `run_queued`
/// adopted it (`apply_run_queued`). Stop and the phase then follow `joined`,
/// and `joined` is routed here so its own frames, the terminal one included,
/// settle this conversation. A conversation following any other run is left
/// alone, and `complete_run` is never called: the work is still going.
fn apply_run_joined(
    sessions: &SessionMap,
    chat: ChatState,
    folded: &str,
    joined: &str,
    session_key: Option<&str>,
) {
    if chat.active_run_id.get_untracked().as_deref() != Some(folded) {
        return;
    }
    let Some(conv) = session_key.and_then(|key| sessions.conv_for_session_key(key)) else {
        // Nowhere to route `joined`, so its terminal frame could never
        // settle Stop; stand down instead of pointing at a run never heard.
        chat.complete_run(folded);
        return;
    };
    sessions.bind_run(joined, conv, session_key);
    chat.start_assistant_message(joined);
}

/// Resolve which conversation's `ChatState` one run event should land on, and
/// maintain running/route bookkeeping. Returns the target `ChatState` plus
/// whether the resolved conversation is the active (foreground) one. That flag
/// is what gates any side effect on the single global `WorkspaceState`, so a
/// background conversation can never hijack the pane the user is looking at.
/// `None` = drop. Extracted so it's unit-testable without a Leptos event
/// dependency.
fn resolve_target(
    sessions: &SessionMap,
    singleton: ChatState,
    event_type: &str,
    run_id: &str,
    session_key: Option<&str>,
) -> Option<(ChatState, bool)> {
    let conv = match event_type {
        // New run, resolved in three steps — and the ORDER is the whole point:
        //
        // 1. The send path binds `run_id` → the conversation active at *send*
        //    time (authoritative when the user switches tabs before the run is
        //    accepted, I1).
        // 2. Otherwise this is a run THIS client did not start — a second
        //    Panel tab, another member of a project room, the CLI/TUI, a
        //    channel, cron, a resumed run. Route it by the identity the frame
        //    itself carries. `RunAccepted` has always carried `session_key`
        //    and `SessionMap::conv_for_session_key` has always existed; they
        //    were simply never joined here.
        // 3. Last resort, the foreground conversation — but only when it
        //    cannot be shown to belong to a DIFFERENT session. A conversation
        //    with no key yet (opened but never sent in) still qualifies, which
        //    is what keeps a legacy core (whose frames carry no `session_key`)
        //    working exactly as before.
        //
        //    Note what step 3 does NOT do: there is no arm here for a surface
        //    that registers no conversation at all. It needs an `active_conv()`
        //    like every other step, so such a surface resolves `None` for
        //    EVERY frame and receives no live turn whatsoever — no assistant
        //    bubble, no tool rows, no final answer, nothing logged. This
        //    comment used to claim the opposite, and the phone was exactly that
        //    surface for as long as it existed; the claim was the only thing a
        //    grep for the defect found. Registration is now the surface's job
        //    (`SessionMap::ensure_active` / `adopt_session`), pinned by
        //    `a_surface_that_registers_no_conversation_receives_no_frame` below
        //    and by `PhoneChat`'s own `the_phone_chat_router_registers_a_conversation`.

        //
        // Step 3 used to be unconditional, and that was the "two terminals
        // stepping on each other" defect: a foreign run's whole turn —
        // reasoning, tool rows, final answer — rendered into whatever
        // conversation the viewer happened to be reading, `bind_run` then
        // pinned every later frame of that run to it, and the `run_accepted`
        // arm below overwrote that tab's `session_key`, so the user's *next
        // message* went to somebody else's session. Reachable from a second
        // Panel tab, another member of a project room, the CLI, any channel,
        // and every cron tick.
        //
        // A run whose session is open in no tab now resolves to `None` and is
        // dropped. Nothing is lost by that: the sidebar dot still lights for
        // it (`stream.running_set_changed` is keyed by session and never
        // consulted this route), and the transcript arrives when the user
        // opens that session — where `hydrate_and_follow` binds the run if it
        // is still going, and the terminal `run.session_updated` re-hydrates
        // if it is not.
        // `run_queued` joins this arm because it is now a run's FIRST frame:
        // it can arrive before this client has any route for the run, and it
        // carries the same `session_key`. Every LATER frame still routes by
        // `route_lookup` alone — only the first one has nothing to look up.
        "run_accepted" | "run_queued" => sessions
            .route_lookup(run_id)
            .or_else(|| session_key.and_then(|sk| sessions.conv_for_session_key(sk)))
            .or_else(|| {
                let conv = sessions.active_conv()?;
                let open = sessions.meta(conv).and_then(|m| m.session_key);
                // Refuse ONLY what can be positively proved to belong
                // elsewhere: both keys known and different. Everything else —
                // a conversation with no key yet (a new chat before its first
                // send response), a frame with no key at all (a core predating
                // the field) — leaves the foreground as the only answer
                // available, which is what step 3 has always been for.
                match (open.as_deref(), session_key) {
                    (Some(open), Some(incoming)) if open != incoming => None,
                    _ => Some(conv),
                }
            }),
        // `reasoning` without a run_id: route to the active conversation too;
        // with a run_id it must follow that run's owning conversation like
        // every other event, so it doesn't bleed into whichever conversation
        // happens to be in the foreground.
        "reasoning" if run_id.is_empty() => sessions.active_conv(),
        _ => sessions.route_lookup(run_id),
    }?;
    // Binding is idempotent and also fills the canonical identity when the
    // send response registered this run before its session key was known.
    if matches!(event_type, "run_accepted" | "run_queued") {
        sessions.bind_run(run_id, conv, session_key);
    }
    let target = sessions.chat_for(conv, singleton);
    let is_foreground = sessions.active_conv() == Some(conv);
    // `run_joined` is the last frame a send's id ever gets when the core
    // folded the message into a run already live on that conversation: the
    // id stops counting as running, while the live run keeps its own route.
    if matches!(event_type, "run_complete" | "run_error" | "run_joined") {
        sessions.settle_run(run_id);
    }
    target.map(|chat| (chat, is_foreground))
}

/// Subscribe to `run.*` events and dispatch to `ChatState`. Tool args/results
/// are mirrored into [`WorkspaceState::tool_payloads`] so the workspace
/// pane can render real invocation details without an extra round-trip.
/// Returns the subscription ID for cleanup.
#[must_use]
pub fn subscribe_run_events(
    dashboard: &DashboardState,
    sessions: SessionMap,
    singleton: ChatState,
    workspace: WorkspaceState,
    canvas: CanvasState,
    i18n: impl Fn() -> I18nCtx + Send + Sync + 'static,
) -> usize {
    let trace_runs = Arc::new(Mutex::new(HashSet::<String>::new()));
    // Owned Copy captured into the 'static event closure — used to drive
    // voice-loop TTS playback when a registered run completes.
    let dash = *dashboard;
    // Captured HERE rather than read inside the closure: that closure is
    // 'static and runs outside any reactive owner, where `use_context` has
    // nothing to read from. `UserDirectoryState` is `Copy` and its signals are
    // process-wide, so this handle keeps seeing later writes — including the
    // `users.me` fetch `MessageList` kicks off on first render. `use_context`
    // (not `expect_context`) because a mount without the directory must still
    // stream normally; it simply never renders a peer echo.
    let user_dir = use_context::<UserDirectoryState>();
    let project = Arc::new(move |event: GatewayEvent| {
        if !event.topic.starts_with("run.") {
            return;
        }

        let data = &event.data;
        let trace_runs = trace_runs.clone();

        // Extract event type: prefer data.type, fallback to topic suffix (e.g. "run.run_accepted" -> "run_accepted")
        let event_type = data
            .get("type")
            .and_then(|t| t.as_str())
            .or_else(|| event.topic.strip_prefix("run."))
            .unwrap_or("");
        let run_id = data.get("run_id").and_then(|r| r.as_str()).unwrap_or("");
        let trace_enabled = !run_id.is_empty()
            && trace_runs
                .lock()
                .map(|runs| runs.contains(run_id))
                .unwrap_or(false);

        // `clarification_ended`: the terminal twin of `ask_user`, and the only
        // signal that a question is over (answered, superseded, expired, run
        // cancelled). Dropping the entry removes the card — in every window,
        // including the ones that never saw the answer. Keyed by session and
        // carries no run_id, so it must be handled before the run_id guard
        // below.
        if event_type == "clarification_ended" {
            if let Some(session_key) = data.get("session_key").and_then(|s| s.as_str()) {
                // The ended frame carries the request identity. Removing by
                // session alone let a DELAYED ended frame of an older
                // generation remove the card of its successor — the card was
                // gone while the new request was still waiting.
                // (2026-11-20 severed-wire audit SD-CLAR-01.)
                let request_id = data
                    .get("request_id")
                    .and_then(|r| r.as_str())
                    .unwrap_or_default()
                    .to_string();
                let session_key = session_key.to_string();
                let mut outcome = EndOutcome::NotOwned;
                dash.clarifications.update(|board| {
                    outcome = board.apply_ended(&session_key, &request_id);
                });
                if outcome == EndOutcome::NeedsSnapshot {
                    // The frame named no request, so nothing can be removed
                    // by name. Reconcile with the authoritative snapshot
                    // instead of guessing — a read, never a mutation.
                    spawn_local(async move {
                        let _ = crate::api::ClarificationApi::refresh_pending(&dash).await;
                    });
                }
            }
            return;
        }

        // `session_user_message`: another human's message became a transcript
        // row. Like `clarification_ended` above it is keyed by session and
        // carries no run_id — necessarily so: the run it belongs to is somebody
        // else's, which is the entire reason this client cannot already see the
        // message. Hence handled before the run_id guard.
        //
        // This closes the gap where a room peer watched an answer stream in
        // with no question above it: `RunAccepted` starts the assistant bubble
        // for a foreign run, but the user row behind it only arrived when the
        // turn ended and `run.session_updated` re-hydrated (the sidebar's
        // re-hydrate is suppressed while the session is running).
        if event_type == "session_user_message" {
            let Some(session_key) = data.get("session_key").and_then(|s| s.as_str()) else {
                return;
            };
            let author = data
                .get("author_user_id")
                .and_then(|a| a.as_str())
                .unwrap_or_default();
            let me = user_dir.and_then(|d| d.my_user_id.get_untracked());
            if !peer_message_is_renderable(author, me.as_deref()) {
                return;
            }
            // Routed by the identity the frame carries, and dropped when no
            // conversation holds that session — the same rule `resolve_target`
            // applies to a foreign run, and for the same reason: the transcript
            // arrives whole when the viewer opens the session.
            let Some(chat) = sessions
                .conv_for_session_key(session_key)
                .and_then(|conv| sessions.chat_for(conv, singleton))
            else {
                return;
            };
            chat.push_peer_user_message(
                data.get("seq")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
                data.get("content")
                    .and_then(|c| c.as_str())
                    .unwrap_or_default(),
                author,
                // The same parser the history path feeds, so a live bubble and
                // its reloaded twin land on the same day separator.
                data.get("timestamp")
                    .and_then(|t| t.as_str())
                    .and_then(super::timeline::parse_wire_timestamp),
            );
            return;
        }

        // Guard: most events require a valid run_id to associate with a message
        if run_id.is_empty() && event_type != "reasoning" {
            return;
        }

        // `ask_user`: the agent is parked on a question. Handled before
        // `resolve_target` because the pending list is keyed by session, not by
        // conversation — the card must appear even for a run this client never
        // bound (a reconnect, another surface's run). The frame carries the
        // clarification key; the panel stores it and posts it straight back.
        if event_type == "ask_user" {
            let Some(session_key) = data.get("session_key").and_then(|s| s.as_str()) else {
                return;
            };
            let ask = PendingAskView {
                session_key: session_key.to_string(),
                // The frame carries the request identity; without it the card
                // cannot answer "which request am I?".
                // (2026-11-20 severed-wire audit SD-CLAR-01.)
                request_id: data
                    .get("request_id")
                    .and_then(|r| r.as_str())
                    .unwrap_or_default()
                    .to_string(),
                question: data
                    .get("question")
                    .and_then(|q| q.as_str())
                    .unwrap_or_default()
                    .to_string(),
                options: data
                    .get("options")
                    .and_then(serde_json::Value::as_array)
                    .map(|opts| {
                        opts.iter()
                            .filter_map(|o| o.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
                // Structured view. Absent on a core that predates it — the
                // card then renders from `question`/`options` above, exactly
                // as a plain-text channel does.
                questions: data
                    .get("questions")
                    .and_then(serde_json::Value::as_array)
                    .map(|qs| qs.iter().filter_map(parse_ask_question).collect())
                    .unwrap_or_default(),
                answered: data
                    .get("answered")
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(0),
            };
            if dash
                .clarifications
                .try_update(|board| board.apply_push(ask))
                == Some(PushOutcome::NeedsSnapshot)
            {
                spawn_local(async move {
                    let _ = crate::api::ClarificationApi::refresh_pending(&dash).await;
                });
            }
            return;
        }

        // Resolve the target conversation's ChatState (active = singleton
        // projection / background = live[conv]). `resolve_target` also reports
        // whether that conversation is the foreground one — the workspace pane
        // is a single global surface, so every write to it below is gated on
        // that flag: a background run must never pop the pane open over the
        // conversation the user is reading.
        let session_key = data.get("session_key").and_then(|s| s.as_str());
        let Some((chat, is_foreground)) =
            resolve_target(&sessions, singleton, event_type, run_id, session_key)
        else {
            return;
        };

        if matches!(event_type, "run_complete" | "run_error") {
            chat.record_live_terminal(run_id);
        }
        match event_type {
            "run_queued" => {
                // Backfill the key exactly like `run_accepted` does, for the
                // same reason: a brand-new conversation learns its
                // server-assigned key from whichever of the two arrives first,
                // and for a queued run that is this one.
                if let Some(sk) = data.get("session_key").and_then(|s| s.as_str()) {
                    if chat.session_key.get_untracked().is_none() {
                        chat.session_key.set(Some(sk.to_string()));
                    }
                }
                let ahead = data
                    .get("ahead")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                apply_run_queued(chat, run_id, u16::try_from(ahead).unwrap_or(u16::MAX));
            }
            "run_joined" => {
                if let Some(joined) = data.get("joined_run_id").and_then(|j| j.as_str()) {
                    apply_run_joined(&sessions, chat, run_id, joined, session_key);
                }
            }
            "run_accepted" => {
                // BACKFILL, not assignment. A brand-new conversation learns
                // its server-assigned key here (the send path routed the run
                // before any key existed). But once a conversation has a key,
                // this frame can never rename it: `resolve_target` now only
                // hands us a conversation that either has no key yet or whose
                // key IS this frame's, so a write over a different value could
                // only be a routing bug re-entering through the back door —
                // and its symptom (the user's next message silently addressed
                // to another session) is the worst one in this file.
                if let Some(sk) = data.get("session_key").and_then(|s| s.as_str()) {
                    if chat.session_key.get_untracked().is_none() {
                        chat.session_key.set(Some(sk.to_string()));
                    }
                }
                chat.start_assistant_message(run_id);
                // Admission is the edge that ends the wait, and it cannot ride
                // on `start_assistant_message`: that early-returns once the
                // run's bubble exists, and the queued frame has already
                // created it. Without this the phase reads "queued" until the
                // first `turn_started` or token — the whole of model latency.
                chat.mark_admitted(run_id);
            }
            "reasoning" => {
                if let Some(content) = data.get("content").and_then(|c| c.as_str()) {
                    chat.reasoning_text
                        .update(|t: &mut String| t.push_str(content));
                }
            }
            "agent_trace" => {
                if let Ok(mut runs) = trace_runs.lock() {
                    runs.insert(run_id.to_string());
                }
                let Some(trace_event) = data.get("event") else {
                    return;
                };
                // Resolve the live locale per event (untracked — this closure
                // is outside any reactive scope), so a mid-session language
                // switch is honoured by subsequent narration.
                apply_trace_event(
                    chat,
                    workspace,
                    run_id,
                    trace_event,
                    i18n().get_locale_untracked(),
                );
                // Auto-reveal lives HERE, not inside `apply_trace_event`:
                // that projection is shared with `replay_run`, and replaying
                // a conversation's history would pop the pane open on a
                // canvas from a run that finished days ago. Foreground only,
                // for the reason `resolve_target` is asked.
                if is_foreground {
                    canvas_auto_reveal(dash, canvas, workspace, i18n(), run_id, trace_event);
                }
            }
            "tool_start" => {
                if trace_enabled {
                    return;
                }
                let name = data
                    .get("tool_name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("tool");
                let tool_id = data.get("tool_id").and_then(|t| t.as_str()).unwrap_or("");
                chat.update_tool(run_id, tool_id, name, "running", None);
            }
            "tool_end" => {
                if trace_enabled {
                    return;
                }
                let tool_id = data.get("tool_id").and_then(|t| t.as_str()).unwrap_or("");
                let status = data
                    .get("result")
                    .and_then(|r| r.get("success"))
                    .and_then(serde_json::Value::as_bool)
                    .map(|ok| if ok { "completed" } else { "failed" })
                    .unwrap_or("completed");
                let duration = data.get("duration_ms").and_then(serde_json::Value::as_u64);
                chat.update_tool(run_id, tool_id, "", status, duration);
            }
            "response_chunk" => {
                // Live typewriter preview. When trace is active, authoritative
                // per-step text arrives via `agent_trace.text_emitted` (both
                // output modes) and overwrites this preview, so the `is_final`
                // chunk — in instant mode the whole-run buffered dump — is
                // dropped to avoid duplicating already-set step text. For
                // non-trace runs no text_emitted arrives, so the `is_final`
                // chunk is the only text source and must be kept.
                let is_final = data
                    .get("is_final")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                if is_final && trace_enabled {
                    return;
                }
                let chunk_text = data
                    .get("delta")
                    .or_else(|| data.get("content"))
                    .and_then(|c| c.as_str());
                if let Some(text) = chunk_text {
                    chat.append_chunk(run_id, text);
                }
            }
            "model_resolved" => {
                let model = data
                    .get("model_info")
                    .and_then(|m| serde_json::from_value::<ModelInfo>(m.clone()).ok());
                if let Some(info) = model {
                    chat.set_model_info(run_id, info);
                }
            }
            "run_retrying" => {
                // Provider chain failed transiently; surface the retry under
                // the thinking indicator instead of leaving minutes of
                // silence. Cleared on the next chunk / run settle.
                let provider = data
                    .get("provider")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let attempt = data
                    .get("attempt")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0) as u32;
                let max_attempts = data
                    .get("max_attempts")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0) as u32;
                chat.set_provider_retry(ProviderRetryNotice {
                    provider,
                    attempt,
                    max_attempts,
                });
            }
            "context_gauge" => {
                // Mid-run occupancy update, once per LLM call. Field names
                // match the run_complete summary, so the same projector
                // applies; the terminal summary still lands last and stays
                // authoritative.
                apply_context_gauge(chat, data, false);
            }
            "reasoning_block" => {
                // T2.13: structured reasoning chunks have always been emitted
                // by the gateway and consumed by the TUI; the panel dropped
                // them at the dispatcher for lack of an arm. Routed through
                // `apply_reasoning_block` (host-tested projector) rather than
                // inlined, so the arm's existence and its contract share one
                // source of truth — see the matching source-level guard.
                apply_reasoning_block(chat, data);
            }
            "uncertainty_signal" => {
                // T2.13: same story as `reasoning_block` — the wire event
                // exists, the TUI consumes it, the panel was the only
                // surface ignoring it. Per-project (host-tested), so the
                // arm's contract is pinned in `projection_tests`.
                apply_uncertainty_signal(chat, run_id, data);
            }
            "run_complete" => {
                // The run is over: its trace-mode membership is no longer
                // needed. Without this prune the set grew by one entry per
                // run for the lifetime of the view.
                if let Ok(mut runs) = trace_runs.lock() {
                    runs.remove(run_id);
                }
                chat.complete_run(run_id);
                // Promote the harness-authoritative final answer into the
                // trailing bubble so it renders as the conversational reply —
                // even when the terminating turn also issued a tool call (which
                // would otherwise keep `is_final_answer` false and trap the
                // answer in the step strip). Mirrors `replay_run`'s overwrite.
                if let Some(final_text) = data
                    .get("summary")
                    .and_then(|s| s.get("final_response"))
                    .and_then(|v| v.as_str())
                {
                    chat.finalize_answer(run_id, final_text);
                }
                // Context gauge: core now ships the authoritative current
                // occupancy (`context_tokens`) and the per-model window
                // (`context_window`); the panel is a pure renderer (R4). The
                // run-cumulative `total_tokens` rides along for the tooltip.
                if let Some(summary) = data.get("summary") {
                    apply_context_gauge(chat, summary, true);
                    // Why the run stopped, when it did not stop cleanly. The
                    // other four surfaces have rendered this since the field
                    // existed; the panel read neither it nor `hit_limit`, so a
                    // run that hit the iteration cap — or died on a provider
                    // error — looked exactly like a clean finish here.
                    chat.set_run_halt(run_id, parse_run_halt(summary));
                    // Cost + token split for the bubble's meta line, and the
                    // right pane's `RunMetaInspector` breakdown behind it.
                    apply_run_cost(chat, run_id, summary);
                    // Authoritative tool outcomes: repair whatever the lossy
                    // `agent_trace` mirror dropped (see `reconcile_tools`).
                    chat.reconcile_tools(run_id, &parse_tool_settlements(summary));
                    backfill_tool_errors(workspace, run_id, summary);
                    // Same contract for the Todo strip: `summary.plan` is the
                    // core-latched terminal execution list, so a dropped
                    // `complete_item` frame no longer strands it mid-plan.
                    chat.settle_plan(parse_summary_plan(summary).as_ref());
                } else {
                    // No summary at all (older core): still sink a finished
                    // plan so it does not stay mounted into the next turn.
                    chat.settle_plan(None);
                }
                // Anything the summary did not name (older core, a run with no
                // timeline) still has to leave `running` — the run is over.
                chat.settle_orphan_tools(run_id);
                // Voice loop: if the mic button registered this run, speak the
                // final reply via the core TTS path → endpoint playback.
                if chat.take_speak_run(run_id) {
                    let text = chat.assistant_text_for_run(run_id);
                    if !text.trim().is_empty() {
                        super::voice_playback::speak(&dash, &chat, text);
                    }
                }
            }
            "run_error" => {
                if let Ok(mut runs) = trace_runs.lock() {
                    runs.remove(run_id);
                }
                let error = data
                    .get("error")
                    .and_then(|e| e.as_str())
                    .unwrap_or("Unknown error");
                // The server already classified this failure and named the
                // bucket. Dropping the code here is what made Stop, a rejected
                // queued message, and an expired key all render as UNKNOWN.
                let error_code = data.get("error_code").and_then(|c| c.as_str());
                chat.fail_run(run_id, error, error_code);
                // `RunError` carries no summary, so there is nothing to
                // reconcile against — but the run is over, so any row still
                // `running` must stop pulsing (and stop ticking).
                chat.settle_orphan_tools(run_id);
                // A plan the failed run happened to finish still sinks; an
                // unfinished one stays mounted, which is what the user needs
                // to see after an error.
                chat.settle_plan(None);
            }
            _ => {} // Ignore unknown event types
        }
    });
    sessions.install_voice_run_projector(project.clone());
    dashboard.subscribe_events(move |event| {
        if !sessions.defer_voice_run_event(dash.current_connection_epoch(), &event) {
            project(event);
        }
    })
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    use crate::state::layout::WorkspaceState;
    use crate::views::chat::state::{ChatPhase, ChatState};
    use leptos::prelude::Owner;
    use serde_json::json;

    #[test]
    fn late_voice_receipt_preserves_conversation_and_terminal_projection() {
        use crate::state::sessions::VoiceRunEnd;
        let owner = Owner::new();
        owner.with(|| {
            let dash = DashboardState::new();
            dash.is_connected.set(true);
            dash.connection_epoch.set(7);
            let chat = ChatState::new();
            let sessions = SessionMap::new();
            let a = sessions.start_new(chat, "main", "A");
            let receipt = sessions.begin_voice_receipt(7, a, None).unwrap();
            let b = sessions.start_new(chat, "main", "B");
            let subscription = subscribe_run_events(
                &dash, sessions, chat, WorkspaceState::new(), CanvasState::new(),
                || panic!("no trace event in this fixture"),
            );
            let emit = |kind: &str, data| dash.dispatch_event(GatewayEvent {
                topic: format!("run.{kind}"), data,
            });
            emit("run_queued", json!({"run_id": "a-run", "session_key": "key-a"}));
            emit("run_error", json!({"run_id": "a-run", "session_key": "key-a", "error": "rejected", "error_code": "BUSY"}));
            assert!(chat.session_key.get_untracked().is_none());
            assert_eq!(sessions.running_count_for(b), 0);
            assert_eq!(sessions.route_lookup("a-run"), None);
            assert_eq!(sessions.finish_voice_receipt(Some(7), receipt, chat, "a-run", "key-a"), Ok(Some(VoiceRunEnd::Failed)));
            assert_eq!(sessions.route_lookup("a-run"), None);
            assert_eq!(sessions.running_count_for(a), 0);
            assert!(chat.session_key.get_untracked().is_none());
            let chat_a = sessions.chat_for(a, chat).unwrap();
            assert_eq!(chat_a.session_key.get_untracked().as_deref(), Some("key-a"));
            assert!(chat_a.error_message.get_untracked().is_some());
            chat_a.error_message.set(None);
            emit("run_error", json!({"run_id": "a-run", "session_key": "key-a", "error": "rejected"}));
            assert!(chat_a.error_message.get_untracked().is_none());

            let receipt = sessions.begin_voice_receipt(7, a, Some("key-a".into())).unwrap();
            emit("run_error", json!({"run_id": "first-error", "session_key": "key-a", "error": "pre-admission rejection"}));
            assert_eq!(sessions.finish_voice_receipt(Some(7), receipt, chat, "first-error", "key-a"), Ok(Some(VoiceRunEnd::Failed)));
            assert_eq!(sessions.running_count_for(a), 0);
            assert!(chat_a.error_message.get_untracked().is_some());

            let receipt = sessions.begin_voice_receipt(7, a, Some("key-a".into())).unwrap();
            emit("run_error", json!({"run_id": "old-epoch", "session_key": "key-a", "error": "stale"}));
            assert_eq!(sessions.finish_voice_receipt(Some(8), receipt, chat, "old-epoch", "key-a"), Err(()));
            assert_eq!(sessions.route_lookup("old-epoch"), None);
            dash.unsubscribe_events(subscription);
        });
        owner.cleanup();
    }

    /// The case the frame exists for: another member of the room typed, and
    /// this viewer is not them.
    #[test]
    fn a_room_peers_message_renders() {
        assert!(peer_message_is_renderable("u-alice", Some("u-bob")));
    }

    /// The sender's own echo, in every tab they have open. This is the whole
    /// duplicate-suppression story — note it does NOT consult the run id,
    /// because this frame can outrun the `chat.send` response that would
    /// register it (see the predicate's doc).
    #[test]
    fn my_own_message_never_renders() {
        assert!(!peer_message_is_renderable("u-alice", Some("u-alice")));
    }

    /// Either half unknown ⇒ the comparison is unanswerable, so decline. Costs
    /// nothing beyond the pre-existing behavior (the message still lands when
    /// the turn ends and `run.session_updated` re-hydrates), whereas guessing
    /// "render" duplicates the sender's own bubble with nothing to clean it up.
    #[test]
    fn an_unanswerable_comparison_declines() {
        // `users.me` still in flight, or a caller with no P1 identity at all.
        assert!(!peer_message_is_renderable("u-alice", None));
        assert!(!peer_message_is_renderable("u-alice", Some("")));
        // Server-side this cannot happen (the frame's author is not optional),
        // but a client must not treat an absent author as "somebody else".
        assert!(!peer_message_is_renderable("", Some("u-bob")));
    }

    #[test]
    fn replay_run_rebuilds_intermediates_then_final_answer() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        let ws = WorkspaceState::new();

        let events = vec![
            json!({ "kind": "turn_started", "iteration": 1 }),
            json!({ "kind": "text_emitted", "iteration": 1, "stream": "step", "text": "looking" }),
            json!({ "kind": "tool_call_started", "iteration": 1,
                    "call": { "tool_id": "t1", "tool_name": "search", "input": { "q": "x" } } }),
            json!({ "kind": "tool_call_completed", "iteration": 1,
                    "call": { "tool_id": "t1", "tool_name": "search", "duration_ms": 3 },
                    "result": { "ok": true } }),
            json!({ "kind": "turn_started", "iteration": 2 }),
            json!({ "kind": "text_emitted", "iteration": 2, "stream": "final", "text": "raw final" }),
        ];

        replay_run(
            chat,
            ws,
            "run-1",
            &events,
            "AUTHORITATIVE ANSWER",
            None,
            Locale::default(),
        );

        let msgs = chat.messages.get_untracked();
        assert!(
            msgs.iter()
                .any(|m| m.is_intermediate && m.id.starts_with("intermediate-run-1-")),
            "expected an intermediate step bubble"
        );
        let final_bubble = msgs
            .iter()
            .find(|m| m.id == "assistant-run-1")
            .expect("final answer bubble");
        assert!(!final_bubble.is_intermediate);
        assert!(!final_bubble.is_streaming);
        assert_eq!(final_bubble.content, "AUTHORITATIVE ANSWER");
        assert!(ws.get_tool_payload("run-1", "t1").is_some());
    }

    #[test]
    fn apply_trace_event_builds_steps_and_payloads() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        let ws = WorkspaceState::new();

        // Simulate run_accepted which creates the placeholder message bubble
        // that begin_step / set_step_text require to exist.
        chat.start_assistant_message("run-1");

        let events = vec![
            json!({ "kind": "turn_started", "iteration": 1 }),
            json!({ "kind": "tool_call_started", "iteration": 1,
                    "call": { "tool_id": "t1", "tool_name": "search", "input": { "q": "rust" } } }),
            json!({ "kind": "tool_call_completed", "iteration": 1,
                    "call": { "tool_id": "t1", "tool_name": "search", "duration_ms": 5 },
                    "result": { "ok": true } }),
            json!({ "kind": "turn_started", "iteration": 2 }),
            json!({ "kind": "text_emitted", "iteration": 2, "stream": "final", "text": "done" }),
        ];
        for ev in &events {
            apply_trace_event(chat, ws, "run-1", ev, Locale::default());
        }

        let payload = ws.get_tool_payload("run-1", "t1").expect("payload");
        assert!(payload.args.is_some());
        assert!(payload.result.is_some());

        let msgs = chat.messages.get_untracked();
        let tagged: Vec<usize> = msgs.iter().filter_map(|m| m.iteration).collect();
        assert_eq!(tagged, vec![1, 2]);
        assert!(msgs
            .iter()
            .any(|m| m.iteration == Some(2) && m.content.contains("done")));
    }

    #[test]
    fn scratchpad_string_encoded_output_projects_plan_to_panel() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        let ws = WorkspaceState::new();
        chat.start_assistant_message("run-1");

        // Real gateway wire shape: the harness serializes the scratchpad tool's
        // structured output as a JSON-encoded STRING inside `Success.output`,
        // so the snapshot is nested one JSON level deeper than a plain object.
        // The Todo-panel projection must decode the string before reading it.
        let output_str = concat!(
            "{\"content\":\"Plan:...\",\"message\":\"Plan set with 3 items\",",
            "\"snapshot\":{\"complete\":false,\"objective\":null,\"items\":[",
            "{\"status\":\"pending\",\"text\":\"step one\"},",
            "{\"status\":\"in_progress\",\"text\":\"step two\"},",
            "{\"status\":\"completed\",\"text\":\"step three\"}]},\"success\":true}"
        );
        let ev = json!({
            "kind": "tool_call_completed", "iteration": 1,
            "call": { "tool_id": "s1", "tool_name": "scratchpad", "duration_ms": 13,
                      "input": { "action": "set_plan" } },
            "result": { "Success": { "output": output_str } }
        });
        apply_trace_event(chat, ws, "run-1", &ev, Locale::default());

        let plan = chat
            .plan
            .get_untracked()
            .expect("plan must be Some after a string-encoded snapshot");
        assert_eq!(plan.total(), 3);
        assert_eq!(plan.done_count(), 1);
        assert!(plan.has_content());
    }

    fn scratchpad_event(action: &str, items: &[(&str, &str)]) -> serde_json::Value {
        // Build the real wire shape: Success.output is a JSON-encoded STRING
        // whose `snapshot` carries the plan.
        let items_json: Vec<serde_json::Value> = items
            .iter()
            .map(|(status, text)| json!({ "status": status, "text": text }))
            .collect();
        let complete = !items.is_empty() && items.iter().all(|(s, _)| *s == "completed");
        let snapshot = json!({ "complete": complete, "objective": "Obj", "items": items_json });
        let output = serde_json::to_string(&json!({
            "success": true, "message": "ok", "snapshot": snapshot
        }))
        .unwrap();
        json!({
            "kind": "tool_call_completed", "iteration": 1,
            "call": { "tool_id": "s1", "tool_name": "scratchpad", "duration_ms": 1,
                      "input": { "action": action } },
            "result": { "Success": { "output": output } }
        })
    }

    fn archive_count(chat: &ChatState) -> usize {
        chat.messages
            .with(|m| m.iter().filter(|x| x.plan_archive.is_some()).count())
    }

    #[test]
    fn set_plan_supersede_archives_worked_prior() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        let ws = WorkspaceState::new();
        chat.start_assistant_message("r1");
        // plan A, then start an item (activity), then a fresh set_plan B
        apply_trace_event(
            chat,
            ws,
            "r1",
            &scratchpad_event("set_plan", &[("in_progress", "a")]),
            Locale::default(),
        );
        apply_trace_event(
            chat,
            ws,
            "r1",
            &scratchpad_event("set_plan", &[("pending", "b")]),
            Locale::default(),
        );
        assert_eq!(archive_count(&chat), 1, "worked prior plan A sinks");
        let plan = chat.plan.get_untracked().expect("new plan B shown");
        assert_eq!(plan.items[0].text, "b");
    }

    #[test]
    fn set_plan_supersede_skips_pristine_prior() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        let ws = WorkspaceState::new();
        chat.start_assistant_message("r1");
        // plan A pristine (all pending), immediately replaced → silent
        apply_trace_event(
            chat,
            ws,
            "r1",
            &scratchpad_event("set_plan", &[("pending", "a")]),
            Locale::default(),
        );
        apply_trace_event(
            chat,
            ws,
            "r1",
            &scratchpad_event("set_plan", &[("pending", "b")]),
            Locale::default(),
        );
        assert_eq!(
            archive_count(&chat),
            0,
            "pristine prior A is silently replaced"
        );
        assert_eq!(chat.plan.get_untracked().unwrap().items[0].text, "b");
    }

    #[test]
    fn clear_archives_completed_then_hides() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        let ws = WorkspaceState::new();
        chat.start_assistant_message("r1");
        apply_trace_event(
            chat,
            ws,
            "r1",
            &scratchpad_event("set_plan", &[("completed", "a")]),
            Locale::default(),
        );
        apply_trace_event(
            chat,
            ws,
            "r1",
            &scratchpad_event("clear", &[]),
            Locale::default(),
        );
        assert_eq!(archive_count(&chat), 1, "completed plan sinks on clear");
        assert!(
            chat.plan.get_untracked().is_none(),
            "panel hidden after clear"
        );
    }

    #[test]
    fn start_item_update_does_not_archive() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        let ws = WorkspaceState::new();
        chat.start_assistant_message("r1");
        apply_trace_event(
            chat,
            ws,
            "r1",
            &scratchpad_event("set_plan", &[("pending", "a"), ("pending", "b")]),
            Locale::default(),
        );
        // a same-plan update (start_item) must NOT sink a capsule
        apply_trace_event(
            chat,
            ws,
            "r1",
            &scratchpad_event("start_item", &[("in_progress", "a"), ("pending", "b")]),
            Locale::default(),
        );
        assert_eq!(
            archive_count(&chat),
            0,
            "in-place update is not a supersede"
        );
    }

    #[test]
    fn replay_reconstructs_same_archive_capsules() {
        let owner = Owner::new();
        owner.set();
        // Live path
        let live = ChatState::new();
        let ws1 = WorkspaceState::new();
        live.start_assistant_message("r1");
        apply_trace_event(
            live,
            ws1,
            "r1",
            &scratchpad_event("set_plan", &[("completed", "a")]),
            Locale::default(),
        );
        live.start_assistant_message("r2"); // next-turn sink of completed A
        let live_caps = live.messages.with(|m| {
            m.iter()
                .filter_map(|x| x.plan_archive.clone())
                .collect::<Vec<_>>()
        });

        // Replay path: same two runs reconstructed via replay_run
        let rep = ChatState::new();
        let ws2 = WorkspaceState::new();
        replay_run(
            rep,
            ws2,
            "r1",
            &[scratchpad_event("set_plan", &[("completed", "a")])],
            "done",
            None,
            Locale::default(),
        );
        replay_run(rep, ws2, "r2", &[], "next", None, Locale::default());
        let rep_caps = rep.messages.with(|m| {
            m.iter()
                .filter_map(|x| x.plan_archive.clone())
                .collect::<Vec<_>>()
        });

        assert_eq!(live_caps.len(), 1, "live sinks one capsule");
        assert_eq!(rep_caps.len(), 1, "replay reconstructs the same one");
        assert_eq!(
            live_caps, rep_caps,
            "live and replay capsules are identical"
        );
    }

    #[test]
    fn run_complete_projects_core_context_occupancy_to_gauge() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();

        // Core ships authoritative occupancy + per-model window on the summary;
        // the panel must project them straight onto the gauge.
        let summary = json!({
            "context_tokens": 42_000,
            "context_window": 200_000,
            "total_tokens": 55_000,
        });
        super::apply_context_gauge(chat, &summary, true);

        assert_eq!(
            chat.context_usage.get_untracked(),
            Some(super::ContextUsage::Current(
                shared_ui_logic::transcript::project_occupancy(
                    Some(42_000),
                    Some(200_000),
                    Some(55_000),
                )
            ))
        );
    }

    #[test]
    fn context_gauge_updates_after_compaction_and_preserves_previous_on_unknown_window() {
        use shared_ui_logic::transcript::project_occupancy;
        let owner = Owner::new();
        let chat = owner.with(ChatState::new);
        for used in [410_000, 128_000] {
            super::apply_context_gauge(
                chat,
                &json!({
                    "context_tokens": used,
                    "context_window": 512_000,
                }),
                false,
            );
        }
        let expected = project_occupancy(Some(128_000), Some(512_000), None);
        assert_eq!(
            chat.context_usage.get_untracked(),
            Some(super::ContextUsage::Current(expected))
        );
        super::apply_context_gauge(
            chat,
            &json!({
                "context_tokens": 130_000,
                "context_window": 4_295_479_296_u64,
            }),
            false,
        );
        assert_eq!(
            chat.context_usage.get_untracked(),
            Some(super::ContextUsage::Previous(expected))
        );
    }

    /// A surface that registers no conversation receives no frame at all.
    ///
    /// This is the mechanism, stated so it cannot be "fixed" by a silent
    /// fallback: with nothing in `SessionMap`, all three of `resolve_target`'s
    /// steps come up empty and the dispatcher returns before touching
    /// `ChatState`. No assistant bubble, no tool rows, no final answer, nothing
    /// logged — which is precisely what the phone did for as long as it
    /// existed, because `ChatSidebar` (the only thing in the crate that opened
    /// a conversation) is mounted behind `not_phone`.
    ///
    /// The answer is registration at the surface — `SessionMap::ensure_active`
    /// at mount, `adopt_session` when a session is picked — NOT a fourth step
    /// here. A fallback that invents a target is the "foreground hijack"
    /// defect this function was rewritten to remove: it would render a foreign
    /// run's whole turn into whatever the viewer happens to be reading and send
    /// their next message to somebody else's session.
    #[test]
    fn a_surface_that_registers_no_conversation_receives_no_frame() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();

        for (kind, run, key) in [
            ("run_accepted", "run-a", Some("sk-a")),
            ("response_chunk", "run-a", None),
            ("agent_trace", "run-a", None),
            ("run_complete", "run-a", None),
        ] {
            assert!(
                resolve_target(&sessions, singleton, kind, run, key).is_none(),
                "{kind} resolved a target with no conversation registered"
            );
        }

        // One `ensure_active` is the whole difference.
        sessions.ensure_active(singleton, "agent-a", || "New chat".into());
        assert!(
            resolve_target(&sessions, singleton, "run_accepted", "run-a", Some("sk-a")).is_some(),
            "a registered surface must be able to route its own turn"
        );
    }

    #[test]
    fn resolve_target_routes_background_run_to_registry() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();
        let a = sessions.open_conversation("agent-a", "A");
        let b = sessions.open_conversation("agent-b", "B");

        // A active, accept run-a; switch to B.
        sessions.activate(singleton, a);
        let t = resolve_target(&sessions, singleton, "run_accepted", "run-a", Some("sk-a"));
        assert_eq!(
            t.as_ref().map(|(c, _)| c.agent_id.get_untracked()),
            Some(singleton.agent_id.get_untracked())
        );
        assert_eq!(
            t.map(|(_, is_fg)| is_fg),
            Some(true),
            "A is foreground at send time"
        );
        sessions.activate(singleton, b);

        // Background chunk should route to A's live state, not the singleton (B).
        let (bg, is_fg) = resolve_target(&sessions, singleton, "response_chunk", "run-a", None)
            .expect("routed to background A");
        assert!(!is_fg, "A is backgrounded once B is active");
        let a_bg = sessions.chat_for(a, singleton).expect("A background");
        // Same background A instance (Copy makes signal identity comparison
        // awkward — compare append effects instead).
        bg.start_assistant_message("run-a");
        bg.append_chunk("run-a", "x");
        assert_eq!(a_bg.assistant_text_for_run("run-a"), "x");
        assert!(singleton.assistant_text_for_run("run-a").is_empty());

        // settle clears running.
        resolve_target(&sessions, singleton, "run_complete", "run-a", None);
        assert!(!sessions.is_running(a));
    }

    #[test]
    fn accepted_backfills_a_send_bound_run_before_idle_reconnect() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();
        let conv = sessions.start_new(singleton, "agent-a", "A");
        sessions.bind_run("run-a", conv, None);
        resolve_target(&sessions, singleton, "run_accepted", "run-a", Some("sk-a"))
            .expect("send-bound conversation accepts its canonical identity");
        assert_eq!(
            sessions.meta(conv).unwrap().session_key.as_deref(),
            Some("sk-a")
        );
        assert_eq!(sessions.running_count_for(conv), 1);
        resolve_target(&sessions, singleton, "run_complete", "run-a", None);
        assert_eq!(
            sessions.meta(conv).unwrap().session_key.as_deref(),
            Some("sk-a")
        );
    }

    #[test]
    fn run_accepted_honors_send_time_binding_after_tab_switch() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();
        let a = sessions.open_conversation("agent-a", "A");
        let b = sessions.open_conversation("agent-b", "B");

        // User sends in A (send path binds the run to A), then immediately
        // switches to B before `run_accepted` arrives.
        sessions.activate(singleton, a);
        sessions.bind_run("run-a", a, Some("sk-a"));
        sessions.activate(singleton, b);

        // run_accepted must resolve to A (send-time truth), not B (foreground),
        // and must NOT double-count A's running refcount.
        let (t, is_fg) =
            resolve_target(&sessions, singleton, "run_accepted", "run-a", Some("sk-a"))
                .expect("resolved to A's background state");
        assert!(!is_fg, "A is not foreground — B is active");
        let a_bg = sessions.chat_for(a, singleton).expect("A background");
        t.start_assistant_message("run-a");
        t.append_chunk("run-a", "hi");
        assert_eq!(a_bg.assistant_text_for_run("run-a"), "hi");
        assert!(
            singleton.assistant_text_for_run("run-a").is_empty(),
            "B untouched"
        );

        // A single settle clears running → no phantom dot from a double bind.
        assert!(sessions.is_running(a));
        resolve_target(&sessions, singleton, "run_complete", "run-a", None);
        assert!(
            !sessions.is_running(a),
            "one settle clears it → bound exactly once"
        );
    }

    // ---- end-of-run tool reconciliation ---------------------------------
    //
    // Live `agent_trace` frames are best-effort (a lagging receiver of the
    // run's bounded broadcast flow channel drops them — `Lagged`), so
    // these cover what the panel must repair from the authoritative
    // `run_complete` summary.

    fn status_of(chat: &ChatState, tool_id: &str) -> Option<(String, Option<u64>)> {
        chat.messages.with_untracked(|msgs| {
            msgs.iter()
                .flat_map(|m| m.tool_calls.iter())
                .find(|t| t.tool_id == tool_id)
                .map(|t| (t.status.clone(), t.duration_ms))
        })
    }

    fn tool_rows(chat: &ChatState) -> usize {
        chat.messages
            .with_untracked(|msgs| msgs.iter().map(|m| m.tool_calls.len()).sum())
    }

    #[test]
    fn parse_tool_settlements_reads_the_wire_shape_and_skips_idless() {
        let summary = json!({ "tool_summaries": [
            { "tool_id": "t1", "tool_name": "bash", "emoji": "❯", "duration_ms": 120, "success": true },
            { "tool_id": "t2", "tool_name": "web_search", "emoji": "🔍", "duration_ms": 7, "success": false },
            { "tool_id": "", "tool_name": "ghost", "duration_ms": 1, "success": true },
            { "tool_name": "no_id_at_all", "duration_ms": 1, "success": true },
        ]});
        let out = parse_tool_settlements(&summary);
        assert_eq!(out.len(), 2, "id-less entries are unaddressable → skipped");
        assert_eq!(out[0].tool_id, "t1");
        assert_eq!(out[0].duration_ms, 120);
        assert!(out[0].success);
        assert!(!out[1].success);
        // No summary / wrong shape degrades to empty rather than panicking.
        assert!(parse_tool_settlements(&json!({})).is_empty());
        assert!(parse_tool_settlements(&json!({ "tool_summaries": 3 })).is_empty());
    }

    /// The whole point of the field: a run that stopped for a reason gets one.
    ///
    /// The panel read neither `terminate_reason` nor `terminate_detail` for as
    /// long as they have been on the wire, so an iteration-capped run — or one
    /// that died on a provider error — rendered here identically to a clean
    /// finish, while the TUI, `aleph exec`, `aleph watch` and every chat
    /// channel all said so plainly.
    #[test]
    fn a_run_that_stopped_for_a_reason_carries_one() {
        let halt = parse_run_halt(&json!({ "terminate_reason": "hit_max_iterations" }))
            .expect("a cap is worth saying out loud");
        assert_eq!(halt.reason, "hit_max_iterations");
        assert_eq!(halt.label(Locale::en), "hit max iterations");

        let failed = parse_run_halt(&json!({ "terminate_reason": "failed" }))
            .expect("a crashed run is not a clean one");
        assert_eq!(failed.label(Locale::en), "failed");
        assert_eq!(failed.label(Locale::zh), "\u{8fd0}\u{884c}\u{5931}\u{8d25}");
    }

    /// Three inputs, one meaning: say nothing.
    ///
    /// The third is the one worth naming — `pre_outcome_summary` clears the
    /// field on purpose for a run that died before producing any outcome,
    /// precisely so no surface claims it completed. A panel that rendered
    /// "unknown" there would be inventing an answer core declined to give.
    #[test]
    fn a_clean_or_uncharacterised_run_carries_no_halt() {
        assert!(parse_run_halt(&json!({ "terminate_reason": "completed" })).is_none());
        assert!(parse_run_halt(&json!({})).is_none());
        assert!(parse_run_halt(&json!({ "terminate_reason": "" })).is_none());
        assert!(parse_run_halt(&json!({ "terminate_reason": 7 })).is_none());
    }

    /// `terminate_detail` is the granular cap under the
    /// `budget_exhausted_partial_result` umbrella. Same precedence the TUI
    /// applies — the umbrella alone tells the user nothing actionable.
    #[test]
    fn the_granular_cap_outranks_the_umbrella() {
        let halt = parse_run_halt(&json!({
            "terminate_reason": "budget_exhausted_partial_result",
            "terminate_detail": "max_output_tokens_exhausted",
        }))
        .expect("an umbrella is still a halt");
        assert_eq!(halt.label(Locale::en), "max output tokens reached");

        // An empty detail is not a detail.
        let bare = parse_run_halt(&json!({
            "terminate_reason": "budget_exhausted_partial_result",
            "terminate_detail": "",
        }))
        .expect("halt");
        assert_eq!(bare.label(Locale::en), "budget exhausted (partial result)");
    }

    /// A core newer than this panel must still be able to say something true.
    /// `TerminateReason` is `#[non_exhaustive]` and has grown three variants
    /// since it shipped; a label map that swallowed what it did not recognise
    /// would turn every future one back into silence.
    #[test]
    fn an_unrecognised_reason_is_shown_verbatim() {
        let halt = parse_run_halt(&json!({ "terminate_reason": "quota_exceeded_v9" }))
            .expect("unknown is still not clean");
        assert_eq!(
            halt.label(Locale::en),
            "quota_exceeded_v9",
            "an unknown token is the server's own string — untranslatable by construction"
        );
        assert_eq!(halt.label(Locale::zh), "quota_exceeded_v9");
    }

    /// A projector nobody calls is the same gap with more code in it.
    ///
    /// Source-level because the dispatcher needs a live `DashboardState` +
    /// `SessionMap` + reactive owner to run; the sibling projectors
    /// (`parse_tool_settlements`, `parse_summary_plan`) have the same untested
    /// seam. Comments are stripped first — this paragraph names the call.
    #[test]
    fn the_run_complete_arm_actually_projects_the_halt() {
        let code: String = crate::i18n_census::production_lines(include_str!("events.rs"))
            .into_iter()
            .map(|(_, l)| l)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            code.contains("chat.set_run_halt(run_id, parse_run_halt(summary));"),
            "the `run_complete` arm no longer projects the halt reason; \
             `parse_run_halt` would be a pure function with no caller"
        );
    }

    /// The headline repair: the tool's `tool_call_completed` mirror frame was
    /// dropped, so the row is stuck `running` with a live elapsed timer — until
    /// `run_complete`'s authoritative summary settles it.
    #[test]
    fn run_complete_summary_settles_a_dropped_completion() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        let ws = WorkspaceState::new();
        chat.start_assistant_message("r1");
        apply_trace_event(
            chat,
            ws,
            "r1",
            &json!({ "kind": "tool_call_started", "iteration": 1,
                     "call": { "tool_id": "t1", "tool_name": "bash", "input": { "cmd": "ls" } } }),
            Locale::default(),
        );
        assert_eq!(status_of(&chat, "t1").unwrap().0, "running");

        // ...`tool_call_completed` never arrives (dropped by the bounded mirror).
        let summary = json!({ "tool_summaries": [
            { "tool_id": "t1", "tool_name": "bash", "duration_ms": 4200, "success": true }
        ]});
        chat.reconcile_tools("r1", &parse_tool_settlements(&summary));
        chat.settle_orphan_tools("r1");

        assert_eq!(
            status_of(&chat, "t1"),
            Some(("completed".to_string(), Some(4200))),
            "authoritative summary settles the row and supplies its duration"
        );
        assert_eq!(tool_rows(&chat), 1, "repair must not duplicate the row");
    }

    /// The mirror can just as easily drop the *start* frame, in which case the
    /// call was never visible at all — the summary is the only evidence it ran.
    #[test]
    fn run_complete_summary_creates_a_row_whose_start_was_dropped() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        chat.start_assistant_message("r1");

        let summary = json!({ "tool_summaries": [
            { "tool_id": "ghost", "tool_name": "file_read", "duration_ms": 12, "success": false }
        ]});
        chat.reconcile_tools("r1", &parse_tool_settlements(&summary));

        assert_eq!(
            status_of(&chat, "ghost"),
            Some(("failed".to_string(), Some(12)))
        );
        assert_eq!(tool_rows(&chat), 1);
    }

    /// `run_error` carries no summary at all, so there is nothing to reconcile
    /// against — but the run is over, so the row must stop pulsing.
    #[test]
    fn a_run_that_errors_settles_survivors_to_unknown() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        let ws = WorkspaceState::new();
        chat.start_assistant_message("r1");
        apply_trace_event(
            chat,
            ws,
            "r1",
            &json!({ "kind": "tool_call_started", "iteration": 1,
                     "call": { "tool_id": "t1", "tool_name": "bash", "input": {} } }),
            Locale::default(),
        );
        chat.settle_orphan_tools("r1");
        assert_eq!(
            status_of(&chat, "t1").unwrap().0,
            crate::views::chat::state::TOOL_STATUS_UNKNOWN,
            "unknown, not a fabricated success"
        );
    }

    #[test]
    fn error_backfill_never_overwrites_a_captured_result() {
        let owner = Owner::new();
        owner.set();
        let ws = WorkspaceState::new();
        // t1's real result already landed live; t2's did not.
        ws.record_tool_result("r1", "t1", json!({ "Success": { "output": "fine" } }));
        let summary = json!({ "errors": [
            { "tool_id": "t1", "tool_name": "bash", "error": "late and wrong" },
            { "tool_id": "t2", "tool_name": "file_read", "error": "no such file" },
        ]});
        backfill_tool_errors(ws, "r1", &summary);

        assert_eq!(
            ws.get_tool_payload("r1", "t1").and_then(|p| p.result),
            Some(json!({ "Success": { "output": "fine" } })),
            "the live-captured payload is richer and must win"
        );
        assert_eq!(
            ws.get_tool_payload("r1", "t2")
                .and_then(|p| p.result)
                .and_then(|r| crate::components::tool_card::error_message(&r)),
            Some("no such file".to_string()),
            "the missing one is back-filled in the envelope the card already reads"
        );
    }

    /// Replay reconstructs from the *persisted* trace, which is complete — but a
    /// run killed between `ToolCallStarted` and `ToolCallCompleted` persists a
    /// half-open call that would otherwise replay as forever-running.
    #[test]
    fn replay_settles_a_trace_that_ends_mid_tool() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        let ws = WorkspaceState::new();
        let events = vec![
            json!({ "kind": "turn_started", "iteration": 1 }),
            json!({ "kind": "tool_call_started", "iteration": 1,
                    "call": { "tool_id": "t1", "tool_name": "bash", "input": {} } }),
        ];
        replay_run(chat, ws, "r1", &events, "killed", None, Locale::default());
        assert_eq!(
            status_of(&chat, "t1").unwrap().0,
            crate::views::chat::state::TOOL_STATUS_UNKNOWN
        );
    }

    // ── Multi-client routing (two terminals on one thread) ──────────────

    /// The defect the `run_accepted` fallback used to cause.
    ///
    /// A run this client did not start — a second Panel tab, another member of
    /// a project room, the CLI/TUI, a channel, every cron tick — arrives with
    /// a `run_id` no local route knows. The old fallback handed it the
    /// **foreground** conversation, so somebody else's turn rendered into
    /// whatever the viewer happened to be reading, and one arm later renamed
    /// that tab's `session_key`, sending the user's *next message* to the
    /// foreign session.
    ///
    /// Asserted on the resolved conversation and on the resulting route — not
    /// on the predicate having been consulted.
    #[test]
    fn a_foreign_run_routes_by_its_own_session_key_not_by_what_you_are_reading() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();

        let reading = sessions.open_conversation("agent-a", "reading");
        let other = sessions.open_conversation("agent-b", "other");
        // Both addressable AND both activated at least once — exactly what
        // `ChatSidebar::on_select_session` does (`open_conversation` →
        // `activate` → `set_session_key`). The activation matters: it is what
        // materialises a conversation's background `ChatState`, and without it
        // `chat_for` has nothing to hand back.
        sessions.activate(singleton, other);
        sessions.set_session_key(other, "sk-other");
        sessions.activate(singleton, reading);
        sessions.set_session_key(reading, "sk-reading");

        let (target, is_fg) = resolve_target(
            &sessions,
            singleton,
            "run_accepted",
            "run-foreign",
            Some("sk-other"),
        )
        .expect("a run on an open session resolves to that session's tab");
        assert!(!is_fg, "the other conversation is not the foreground one");
        target.start_assistant_message("run-foreign");
        target.append_chunk("run-foreign", "not yours");
        assert!(
            singleton.assistant_text_for_run("run-foreign").is_empty(),
            "the conversation being read must be untouched by a foreign run"
        );
        assert_eq!(
            sessions.route_lookup("run-foreign"),
            Some(other),
            "and the run must be pinned to the session it belongs to"
        );

        // A run on a session no tab is showing is dropped outright.
        assert!(
            resolve_target(
                &sessions,
                singleton,
                "run_accepted",
                "run-elsewhere",
                Some("sk-not-open"),
            )
            .is_none(),
            "a run whose session is open nowhere has no conversation to render \
             into — dropping it is the only answer that corrupts none"
        );
        assert!(
            sessions.route_lookup("run-elsewhere").is_none(),
            "and a dropped run must not be bound to anything"
        );
    }

    /// Joining a live turn and the live `run_accepted` frame can open the same
    /// bubble, in an order nobody controls: the `chat.history` response and the
    /// `RunAccepted` event travel one socket but are written by different arms
    /// of the dispatch `select!`. Whichever lands second must be a no-op.
    #[test]
    fn opening_one_runs_bubble_twice_leaves_one_bubble() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();

        // Order A: the joiner binds first, then the live frame arrives.
        chat.start_assistant_message("run-x");
        chat.append_chunk("run-x", "partial");
        chat.start_assistant_message("run-x");

        let bubbles = chat
            .messages
            .with_untracked(|msgs| msgs.iter().filter(|m| m.id == "assistant-run-x").count());
        assert_eq!(bubbles, 1, "a run has exactly one assistant bubble");
        assert_eq!(
            chat.assistant_text_for_run("run-x"),
            "partial",
            "and the second open must not blank the text already streamed \
             into it"
        );
    }

    /// The narrowed fallback still admits the two shapes that legitimately
    /// need it, so a brand-new conversation and a core predating `session_key`
    /// on this frame behave exactly as before.
    #[test]
    fn the_foreground_fallback_survives_for_an_unclaimed_conversation() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();
        let fresh = sessions.open_conversation("agent-a", "fresh");
        sessions.activate(singleton, fresh);

        // No key yet ⇒ nothing can prove the frame belongs elsewhere. This is
        // the first turn of a new chat, before any send response landed.
        assert!(
            resolve_target(
                &sessions,
                singleton,
                "run_accepted",
                "run-first",
                Some("sk-brand-new"),
            )
            .is_some(),
            "an unclaimed foreground conversation still accepts the frame"
        );
        assert_eq!(sessions.route_lookup("run-first"), Some(fresh));

        // A frame carrying no session key at all names no other session, so
        // the foreground remains the only available answer.
        let sessions2 = crate::state::sessions::SessionMap::new();
        let singleton2 = ChatState::new();
        let conv = sessions2.open_conversation("agent-a", "legacy");
        sessions2.set_session_key(conv, "sk-legacy");
        sessions2.activate(singleton2, conv);
        assert!(
            resolve_target(&sessions2, singleton2, "run_accepted", "run-legacy", None).is_some(),
        );
    }

    /// `run_queued` is now a run's FIRST frame, so it needs the same
    /// three-step resolution `run_accepted` has: route, then the session key
    /// the frame carries, then the foreground only when nothing proves it
    /// belongs elsewhere. Without this it falls through to `route_lookup`,
    /// finds nothing, and a queued run is invisible even in the tab that
    /// started it.
    #[test]
    fn run_queued_resolves_like_run_accepted() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();
        let a = sessions.open_conversation("agent-a", "A");
        sessions.activate(singleton, a);

        assert!(
            resolve_target(&sessions, singleton, "run_queued", "run-a", Some("sk-a")).is_some(),
            "a queued run must reach the conversation that started it"
        );
    }

    /// A queued frame for a session this client can prove belongs elsewhere is
    /// dropped, not painted into whatever the viewer happens to be reading —
    /// the same defect the unconditional `run_accepted` fallback caused.
    #[test]
    fn run_queued_for_a_foreign_session_is_dropped() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();

        let reading = sessions.open_conversation("agent-a", "reading");
        let other = sessions.open_conversation("agent-b", "other");
        // Both addressable AND both activated at least once — activation is
        // what materialises a conversation's background `ChatState`, and
        // without it `chat_for` has nothing to hand back.
        sessions.activate(singleton, other);
        sessions.set_session_key(other, "sk-other");
        sessions.activate(singleton, reading);
        sessions.set_session_key(reading, "sk-reading");

        assert!(
            resolve_target(
                &sessions,
                singleton,
                "run_queued",
                "run-x",
                Some("sk-somebody-else"),
            )
            .is_none(),
            "a queued run whose session is open in no tab must be dropped"
        );
    }

    /// The server already classified this failure and named the bucket.
    /// Passing only the prose is what left Stop rendering as an UNKNOWN error
    /// banner.
    #[test]
    fn run_error_forwards_the_servers_error_code() {
        use crate::views::chat::state::ChatSendErrorCode;

        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();
        chat.start_assistant_message("run-a");
        chat.fail_run("run-a", "task cancelled", Some("CANCELLED"));

        assert_eq!(
            chat.send_error.get_untracked().map(|e| e.code),
            Some(ChatSendErrorCode::Cancelled)
        );
    }

    /// The defect this guards: a `RunQueued` frame arrives BECAUSE the
    /// session is busy, so it usually names someone else's run. Adopting it
    /// unconditionally used to call `start_assistant_message` — a run-START —
    /// which sinks the live run's plan capsule, adds an empty bubble under
    /// it, and re-points Stop at a run the user never sent.
    ///
    /// Falsified: restoring the unconditional `chat.start_assistant_message`
    /// call inside `apply_run_queued` turns this RED — `active_run_id`
    /// flips to the foreign run and the message count grows by one — and the
    /// failing assertions name themselves.
    #[test]
    fn run_queued_for_a_foreign_run_leaves_the_live_run_untouched() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();
        let conv = sessions.open_conversation("agent-a", "A");
        sessions.activate(singleton, conv);

        // A run is already live in this conversation.
        singleton.start_assistant_message("run-1");
        let msgs_before = singleton.messages.get_untracked().len();

        let (chat, _is_fg) =
            resolve_target(&sessions, singleton, "run_queued", "run-2", Some("sk-a"))
                .expect("resolves to the same conversation — same session");
        apply_run_queued(chat, "run-2", 3);

        assert_eq!(
            chat.active_run_id.get_untracked(),
            Some("run-1".to_string()),
            "the foreign queued run must not steal active_run_id from the live one"
        );
        assert_eq!(
            chat.messages.get_untracked().len(),
            msgs_before,
            "no bubble may be added for a run this conversation did not adopt"
        );
        assert_eq!(
            chat.phase.get_untracked(),
            ChatPhase::Thinking,
            "the live run's phase must not be repainted as queued"
        );
    }

    /// The complementary case: nothing else is in flight, so the queued run
    /// IS this conversation's next turn and must be adopted and rendered.
    #[test]
    fn run_queued_on_an_idle_conversation_adopts_and_renders() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();
        let conv = sessions.open_conversation("agent-a", "A");
        sessions.activate(singleton, conv);

        let (chat, _is_fg) =
            resolve_target(&sessions, singleton, "run_queued", "run-1", Some("sk-a"))
                .expect("a new conversation with no key yet resolves to the foreground");
        apply_run_queued(chat, "run-1", 0);

        assert_eq!(
            chat.active_run_id.get_untracked(),
            Some("run-1".to_string())
        );
        assert_eq!(chat.phase.get_untracked(), ChatPhase::Queued { ahead: 0 });
    }

    /// A send waiting in the lane is folded into the run already live on its
    /// session. Stop must move to that run, and that run's frames must reach
    /// this conversation, or Stop stays on an id the core will never finish.
    #[test]
    fn a_queued_send_folded_into_the_live_run_moves_stop_to_that_run() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();
        let conv = sessions.open_conversation("agent-a", "A");
        sessions.set_session_key(conv, "sk-a");
        sessions.activate(singleton, conv);
        sessions.bind_run("run-folded", conv, Some("sk-a"));
        let (chat, _) = resolve_target(
            &sessions,
            singleton,
            "run_queued",
            "run-folded",
            Some("sk-a"),
        )
        .expect("the send's own conversation");
        apply_run_queued(chat, "run-folded", 0);

        let (chat, _) = resolve_target(
            &sessions,
            singleton,
            "run_joined",
            "run-folded",
            Some("sk-a"),
        )
        .expect("the handoff reaches the same conversation");
        apply_run_joined(&sessions, chat, "run-folded", "run-live", Some("sk-a"));

        assert_eq!(
            chat.active_run_id.get_untracked(),
            Some("run-live".to_string()),
            "Stop now targets the run the message joined"
        );
        assert_eq!(chat.phase.get_untracked(), ChatPhase::Thinking);
        assert_eq!(sessions.route_lookup("run-folded"), None);
        assert_eq!(
            sessions.route_lookup("run-live"),
            Some(conv),
            "the joined run's own frames, its terminal one included, land here"
        );
    }

    /// A conversation already following the live run keeps it: the handoff
    /// names that same run, so nothing moves and nothing settles it.
    #[test]
    fn a_handoff_leaves_a_conversation_following_another_run_alone() {
        let owner = Owner::new();
        owner.set();
        let sessions = crate::state::sessions::SessionMap::new();
        let singleton = ChatState::new();
        let conv = sessions.open_conversation("agent-a", "A");
        sessions.set_session_key(conv, "sk-a");
        sessions.activate(singleton, conv);
        sessions.bind_run("run-live", conv, Some("sk-a"));
        sessions.bind_run("run-folded", conv, Some("sk-a"));
        let chat = sessions.chat_for(conv, singleton).expect("chat");
        chat.start_assistant_message("run-live");
        chat.phase.set(ChatPhase::Streaming);

        let (chat, _) = resolve_target(
            &sessions,
            singleton,
            "run_joined",
            "run-folded",
            Some("sk-a"),
        )
        .expect("same conversation");
        apply_run_joined(&sessions, chat, "run-folded", "run-live", Some("sk-a"));

        assert_eq!(
            chat.active_run_id.get_untracked(),
            Some("run-live".to_string())
        );
        assert_eq!(chat.phase.get_untracked(), ChatPhase::Streaming);
    }

    /// T2.13: backend has always emitted `StreamEvent::Reasoning`, but the
    /// panel had no `reasoning_block` arm in its dispatcher, so the structured
    /// reasoning never reached `reasoning_text` and the ReasoningPanel never
    /// saw it. This test pins the projector: a `reasoning_block` event's
    /// `content` lands in the per-run reasoning buffer that the existing
    /// collapsible panel renders.
    ///
    /// Pure projector call — same host-testable seam as `apply_run_cost`,
    /// `apply_context_gauge`, `parse_run_halt`. The dispatcher that calls it
    /// is the `subscribe_run_events` `'static` closure, which needs a live
    /// `DashboardState` / `SessionMap` and would only ever be exercised here
    /// through a CSR-only end-to-end harness; the per-arm coverage of THAT
    /// closure is the source-level guard below.
    #[test]
    fn stream_event_reasoning_block_appends_to_reasoning_text() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();

        // Reasoning text is reset per-run; two `reasoning_block` events for
        // the same run should accumulate, separated by a newline (matches the
        // `append_reasoning` newline convention already used by the trace
        // path so the panel renders one continuous transcript).
        apply_reasoning_block(
            chat,
            &json!({ "run_id": "run-1", "seq": 1,
                     "step_type": "observation", "label": "Saw", "content": "first" }),
        );
        apply_reasoning_block(
            chat,
            &json!({ "run_id": "run-1", "seq": 2,
                     "step_type": "analysis", "label": "Thought", "content": "second" }),
        );

        assert_eq!(
            chat.reasoning_text.get_untracked(),
            "first\nsecond",
            "two reasoning_block chunks for one run must accumulate into the \
             per-run buffer the ReasoningPanel renders"
        );
    }

    /// T2.13: counterpart for `StreamEvent::UncertaintySignal`. The wire
    /// shape carries `uncertainty` (free-form) and `suggested_action`
    /// (`UncertaintyAction`); the panel needs to remember it per-run so the
    /// trailing assistant bubble can show a chip explaining why the model
    /// flagged itself. Multiple signals in one run should keep the latest —
    /// the chip is a "this answer had doubts" indicator, not a stack of them.
    ///
    /// Pure projector call, mirroring the other dispatch-side tests.
    #[test]
    fn stream_event_uncertainty_signal_attaches_to_run() {
        let owner = Owner::new();
        owner.set();
        let chat = ChatState::new();

        apply_uncertainty_signal(
            chat,
            "run-1",
            &json!({ "run_id": "run-1", "seq": 1,
                     "uncertainty": "model picked the wrong file",
                     "suggested_action": "ask_for_clarification" }),
        );
        let first = chat
            .uncertainty_signals
            .get_untracked()
            .get("run-1")
            .cloned()
            .expect("first signal registers");
        assert_eq!(first.uncertainty, "model picked the wrong file");
        assert_eq!(
            first.action,
            aleph_protocol::events::UncertaintyAction::AskForClarification
        );

        // A second signal within the same run overwrites — latest wins.
        apply_uncertainty_signal(
            chat,
            "run-1",
            &json!({ "run_id": "run-1", "seq": 2,
                     "uncertainty": "narrowed it down",
                     "suggested_action": "proceed_with_caution" }),
        );
        let second = chat
            .uncertainty_signals
            .get_untracked()
            .get("run-1")
            .cloned()
            .expect("second signal still scoped to run-1");
        assert_eq!(second.uncertainty, "narrowed it down");
        assert_eq!(
            second.action,
            aleph_protocol::events::UncertaintyAction::ProceedWithCaution
        );

        // And the projector must ignore malformed payloads rather than
        // silently stamp `Unknown`-flavored entries the chip would render.
        apply_uncertainty_signal(
            chat,
            "run-2",
            &json!({ "run_id": "run-2", "seq": 3 }), // missing both fields
        );
        assert!(
            !chat
                .uncertainty_signals
                .get_untracked()
                .contains_key("run-2"),
            "a signal with neither uncertainty nor suggested_action is no signal"
        );
    }

    /// Source-level guard, matching the `the_run_complete_arm_actually_projects_the_halt`
    /// precedent: the dispatcher's `match event_type` MUST carry a
    /// `"reasoning_block" =>` arm that drives `apply_reasoning_block`. Without
    /// that arm the projector is dead code — every test above passes but no
    /// live event ever reaches the projector, and the user sees no reasoning.
    ///
    /// `i18n_census::production_lines` (not a blind `split("#[cfg(test)]")`)
    /// so the scan walks gated items, the same one-trick this crate uses for
    /// every other "did the dispatcher keep its arm" guard.
    #[test]
    fn the_reasoning_block_arm_actually_appends() {
        let code: String = crate::i18n_census::production_lines(include_str!("events.rs"))
            .into_iter()
            .map(|(_, l)| l)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            code.contains("\"reasoning_block\" =>"),
            "the `run.*` dispatcher no longer has a `reasoning_block` arm; \
             `StreamEvent::Reasoning` will silently drop on the panel"
        );
        assert!(
            code.contains("apply_reasoning_block("),
            "the `reasoning_block` arm must call `apply_reasoning_block`; \
             an inline mirror would drift from the host-tested projector"
        );
    }

    /// Source-level guard for `uncertainty_signal` — the matching arm and its
    /// projector, mirroring `the_reasoning_block_arm_actually_appends` above.
    #[test]
    fn the_uncertainty_signal_arm_actually_attaches() {
        let code: String = crate::i18n_census::production_lines(include_str!("events.rs"))
            .into_iter()
            .map(|(_, l)| l)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            code.contains("\"uncertainty_signal\" =>"),
            "the `run.*` dispatcher no longer has an `uncertainty_signal` arm; \
             `StreamEvent::UncertaintySignal` will silently drop on the panel"
        );
        assert!(
            code.contains("apply_uncertainty_signal("),
            "the `uncertainty_signal` arm must call `apply_uncertainty_signal`; \
             an inline mirror would drift from the host-tested projector"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::provider_usage_pct;
    use serde_json::json;

    #[test]
    fn provider_usage_pct_uses_canonical_formula() {
        // 870 / (100 + 870) ≈ 89.7% → 90 — the same number the TUI status
        // bar and the core rollup show for this call.
        let ev = json!({
            "kind": "provider_usage",
            "agent_id": "root",
            "input_tokens": 100,
            "output_tokens": 10,
            "cache_read_tokens": 870,
            "cache_creation_tokens": 30,
            "thinking_tokens": null
        });
        assert_eq!(provider_usage_pct(&ev), Some(90));
    }

    #[test]
    fn provider_usage_pct_cold_write_is_zero_not_unknown() {
        let ev = json!({
            "kind": "provider_usage",
            "input_tokens": 500,
            "cache_read_tokens": 0,
            "cache_creation_tokens": 500
        });
        assert_eq!(provider_usage_pct(&ev), Some(0));
    }

    #[test]
    fn provider_usage_pct_none_without_cache_activity() {
        // Cache-less providers must not surface a misleading 0%.
        let ev = json!({
            "kind": "provider_usage",
            "input_tokens": 500,
            "cache_read_tokens": null,
            "cache_creation_tokens": null
        });
        assert_eq!(provider_usage_pct(&ev), None);
    }

    /// Every terminate token core already labels must reach `RunHalt::label`'s
    /// match as an arm — otherwise the panel renders the raw wire token
    /// (`hit_max_iterations` at a person, which `aleph watch` really did print
    /// before this round added the umbrella arm). The `other => other.to_string()`
    /// fall-through in `RunHalt::label` is for a *newer core*, not for this
    /// client's own list.
    ///
    /// Pinned on `aleph_protocol::terminate::labelled_tokens()` (the same
    /// source the core-side census walks) rather than a hand-written list, so
    /// a fourteenth token on the protocol side is picked up here on the commit
    /// that adds it.
    ///
    /// Source-level because the arms are the fact; a runtime call would need a
    /// `Locale` and only ever exercises the fall-through on a missing arm.
    #[test]
    fn every_terminate_token_has_a_run_halt_label_arm() {
        // `production_lines`, not `split("#[cfg(test)]")`: the blind cut stops
        // at the first marker rather than walking gated items, and it
        // under-scans silently — `no_guard_in_this_crate_hand_rolls_the_cfg_test_cut`
        // holds this crate to one implementation of that question.
        let code: String = crate::i18n_census::production_lines(include_str!("state/mod.rs"))
            .into_iter()
            .map(|(_, l)| l)
            .collect::<Vec<_>>()
            .join("\n");
        let mut covered = 0usize;
        for token in aleph_protocol::terminate::labelled_tokens() {
            // `RunHalt::label` deliberately has no `completed` arm: a clean run
            // is filtered upstream by `parse_run_halt`, so the label function
            // never sees it. Skipping here keeps the comparison sound without
            // inventing a fake arm.
            if token == aleph_protocol::terminate::CLEAN_TOKEN {
                continue;
            }
            covered += 1;
            assert!(
                code.contains(&format!("\"{token}\" =>")),
                "`RunHalt::label` has no arm for `{token}` — panel will render \
                 the raw wire token to the user. Add the arm (mirrors \
                 `aleph_protocol::terminate::LABELS`)."
            );
        }
        assert!(
            covered >= 13,
            "the scan covered {covered} terminate tokens (minus `completed`); \
             a small count means the protocol table shrank rather than that \
             this guard stopped scanning — check `labelled_tokens()`"
        );
    }
}
