//! Per-turn prompt assembly — sync helper for `think.rs`.
//!
//! Round-2 inlining of the former `PromptBuilder` trait + `DefaultPromptBuilder`
//! struct (deleted from `src/harness/prompt.rs`). The trait had exactly one
//! impl with one production consumer (`subagent_spawner`); per R10 retraction mode
//! a zero-real-consumer abstraction is deleted, not preserved.
//!
//! The body never returned an error (the old `Result<_, HarnessError>` was
//! always `Ok`), so this is now an infallible sync fn.

use std::collections::{HashMap, HashSet};

use crate::providers::message::{ContentBlock, UnifiedMessage};
use crate::providers::reasoning_replay::ThinkingOrigin;
use crate::session::events::{RunOutcome, SessionEvent, SessionEventRecord, TurnId};
use crate::session::projection::{model_tool_reply, resolve_tool_name};
use crate::thinker::nudges::{orphan_tool_result_note, user_turn_text, INTERRUPTION_NOTE};

/// Build the per-turn message vector handed to the provider. Walks the
/// session log slice and:
///   * Reconstructs the preceding assistant turn (reasoning as facts)
///     when `tail_start > 0`, dropping orphan `tool_use` blocks whose
///     matching `ToolResult` / `ToolError` is missing — Anthropic-compatible
///     backends reject orphans with HTTP 400.
///   * Walks the tail emitting `UserMessage` / `ToolResult` / `ToolError`.
///
/// G2 (opencode parity): wraps real mid-loop user messages in
/// `<system-reminder>` so the model recognises them as genuine user
/// interjections rather than synthetic harness chatter. Synthetic user
/// messages (verifier vetoes, `MAX_STEPS` hints) pass through unwrapped, and
/// the conversation-opening user message (`tail_start == 0`) is never
/// wrapped.
pub(crate) fn build_prompt(
    events: &[SessionEventRecord],
    tail_start: usize,
) -> Vec<UnifiedMessage> {
    build_prompt_with_transient_tail(events, tail_start).0
}

/// As [`build_prompt`], plus how many of the trailing messages are **transient**
/// — the `<system-reminder>` nudges below, recomputed every Think and never
/// persisted. Consumed by the preflight protected-tail boundary (see the
/// `transient_tail` comment in `think.rs`).
///
/// Derived here rather than recomputed by the caller: each nudge fires on its
/// own condition, so a second evaluation would be a second source of truth for
/// "did this one speak" and the two would drift.
pub(crate) fn build_prompt_with_transient_tail(
    events: &[SessionEventRecord],
    tail_start: usize,
) -> (Vec<UnifiedMessage>, usize) {
    let mut messages = Vec::new();
    // Whether an assistant turn has already been emitted. Drives the G2
    // wrap decision: the conversation-opening user message (before any
    // assistant turn) is never wrapped; later real user messages are.
    let mut assistant_emitted = false;

    // Tool replies can be committed in completion order, with a steering event
    // between them. Pair them by turn and call ID and emit them immediately
    // after their assistant message in the assistant's original call order.
    let mut consumed_replies = HashSet::new();
    let child_calls: HashSet<_> = events
        .iter()
        .filter_map(|record| match &record.event {
            SessionEvent::ToolExecutionTracked {
                key,
                parent: Some(_),
                ..
            } => Some((key.turn_id, key.call_id.as_str())),
            _ => None,
        })
        .collect();
    let current_turn = super::latest_turn_id(events);

    // Walk the FULL conversation in order, emitting one message per event.
    //
    // History must be complete: in an autonomous tool loop (cron / subagent),
    // the turn after a tool round has NO new user message — the loop continues
    // on tool results alone. Emitting only a window from the last assistant
    // turn would drop the original user task, so the model would see only its
    // own tool_use + results with no instruction (Claude replies "you didn't
    // send anything"; weaker models loop and re-invent inputs). Token pressure
    // on long histories is handled downstream by the context compactor, not by
    // truncating the prompt here.
    for (idx, record) in events.iter().enumerate() {
        match &record.event {
            SessionEvent::AssistantMessage {
                turn_id, content, ..
            } => {
                let mut replies = HashMap::new();
                for (reply_idx, record) in events.iter().enumerate().skip(idx + 1) {
                    if matches!(&record.event, SessionEvent::AssistantMessage { .. }) {
                        break;
                    }
                    if let Some(call_id) = result_call_id_of_turn(&record.event, *turn_id) {
                        if !child_calls.contains(&(*turn_id, call_id)) {
                            replies.entry(call_id).or_insert((reply_idx, &record.event));
                        }
                    }
                }
                let resolved = replies.keys().copied().collect();
                let earlier = current_turn.is_some_and(|t| t != *turn_id);
                if let Some(blocks) = reconstruct_assistant_blocks(content, &resolved, earlier) {
                    let mut ordered_replies = Vec::new();
                    for block in &blocks {
                        if let ContentBlock::ToolCall { id, name, .. } = block {
                            if let Some((reply_idx, event)) = replies.remove(id.as_str()) {
                                consumed_replies.insert(reply_idx);
                                ordered_replies.extend(model_tool_reply(event, name, events));
                            }
                        }
                    }
                    messages.push(UnifiedMessage::Assistant { content: blocks });
                    messages.extend(ordered_replies);
                    assistant_emitted = true;
                }
            }
            SessionEvent::UserMessage {
                content,
                synthetic,
                author_user_id,
                ..
            } => {
                let text = user_turn_text(
                    &content.text,
                    *synthetic,
                    assistant_emitted,
                    author_user_id.as_deref(),
                );
                messages.push(UnifiedMessage::user_with_attachments(text, &content.blocks));
            }
            SessionEvent::SystemMessage { content, .. } => {
                messages.push(UnifiedMessage::user(content.clone()));
            }
            SessionEvent::ToolResult {
                turn_id,
                call_id,
                output,
                ..
            } if !consumed_replies.contains(&idx)
                && !child_calls.contains(&(*turn_id, call_id.as_str())) =>
            {
                let tool_name =
                    resolve_tool_name(events, idx, *turn_id, call_id).unwrap_or("unknown");
                let rendered = match &output.value {
                    serde_json::Value::String(s) => std::borrow::Cow::Borrowed(s.as_str()),
                    other => std::borrow::Cow::Owned(other.to_string()),
                };
                messages.push(orphan_result_note(call_id, tool_name, &rendered));
            }
            SessionEvent::ToolError {
                turn_id,
                call_id,
                error,
                ..
            } if !consumed_replies.contains(&idx)
                && !child_calls.contains(&(*turn_id, call_id.as_str())) =>
            {
                let tool_name =
                    resolve_tool_name(events, idx, *turn_id, call_id).unwrap_or("unknown");
                messages.push(orphan_result_note(call_id, tool_name, error));
            }
            SessionEvent::RunFinished {
                outcome: RunOutcome::Cancelled,
                ..
            } => {
                // User interruption marker — see `INTERRUPTION_NOTE`. Other
                // outcomes stay invisible: Completed is the normal seam
                // between turns, and Errored already left its error in the
                // visible tool/assistant trail.
                messages.push(UnifiedMessage::user(INTERRUPTION_NOTE));
            }
            // No prompt relevance — bookkeeping only.
            _ => {}
        }
    }

    // Everything emitted from here down is transient: recomputed each Think from
    // the visible window, never written back to the log. The boundary is taken
    // before the first of them so the count cannot miss one that is added later.
    let persisted_len = messages.len();

    // P2: run-level tool-failure aggregator. Returns `Some(text)` only
    // when ≥ SUMMARY_THRESHOLD failures have accumulated in the tail
    // window — below that, each error's own persistence_hint is enough
    // and the aggregate would be noise. Wrapped in `<system-reminder>`
    // by the renderer, so this looks like a synthetic harness signal to
    // the model rather than a fresh user turn.
    //
    // Computed from `events[tail_start..]` so it stays scoped to what
    // the model already sees in this turn's context — never persisted,
    // recomputed fresh every Think.
    if let Some(summary) = crate::tools::attempt_summary::render_run_summary(&events[tail_start..])
    {
        messages.push(UnifiedMessage::user(&summary));
    }

    // P2 (sibling of the failure summary above): idempotent-tool no-progress
    // loop detector. Fires only when a pure-read tool returned the identical
    // result on the same args ≥ NO_PROGRESS_THRESHOLD times in the visible
    // window — the success-loop blind spot the failure summary cannot see.
    // Same `<system-reminder>` channel; a nudge, never a control-flow branch
    // (R7/R10). Scoped to `events[tail_start..]`, recomputed fresh every Think.
    if let Some(notice) =
        crate::tools::no_progress::render_no_progress_notice(&events[tail_start..])
    {
        messages.push(UnifiedMessage::user(&notice));
    }

    // P2 (sibling of the two above): gather-volume budget. The failure summary
    // sees only errors and no_progress sees only byte-identical idempotent
    // repeats; neither catches a model making 150+ *successful* varied-query
    // search/web_fetch calls that never converge on the deliverable (the runaway
    // the interactive max_iterations cap force-summarises). Fires when gather
    // calls in the visible window cross GATHER_BUDGET_THRESHOLD, surfacing the
    // live count so the convergence nudge is harder to tune out than the static
    // guideline #15. Same `<system-reminder>` channel; a soft nudge, never a
    // control-flow branch (R7/R10). Scoped to the tail, recomputed every Think.
    if let Some(notice) = crate::tools::gather_budget::render_gather_notice(&events[tail_start..]) {
        messages.push(UnifiedMessage::user(&notice));
    }

    // P2 (4th sibling): redundant side-effecting call loop. no_progress catches
    // identical-result loops only on *idempotent* reads; this is its complement,
    // covering non-idempotent tools (bash/code_exec/writes/sends/MCP) when the
    // exact same (tool, args) call keeps returning the byte-identical result.
    // Order-independent, so it catches the interleaved code_exec↔bash alternation
    // that defeats the consecutive-run tool_loop_verifier and slips past
    // attempt_summary (those failures are Ok results, not ToolError). Same
    // `<system-reminder>` channel; a soft nudge, never a control-flow branch
    // (R7/R10). Scoped to the tail, recomputed every Think.
    if let Some(notice) =
        crate::tools::redundant_calls::render_redundant_call_notice(&events[tail_start..])
    {
        messages.push(UnifiedMessage::user(&notice));
    }

    let transient_tail = messages.len() - persisted_len;
    (messages, transient_tail)
}

/// `call_id` of a `ToolResult` / `ToolError` that belongs to `turn`.
///
/// The orphan scan walks *forward* from an assistant message, and it must stop
/// at that turn's boundary. Unbounded, a later turn's result — a late arrival,
/// or a call id a weaker model reused — retroactively un-orphans a `tool_use`
/// block in an assistant message the provider has already cached: the same
/// history renders differently on a later turn, so the whole prefix is re-billed
/// at `cache_creation`. Narrowing cannot drop a legitimate pair, because every
/// synthetic closure (`act::emit_deferred_tool_results`,
/// `think::close_unexecuted_tool_uses`) is emitted with its *original* turn id.
fn result_call_id_of_turn(event: &SessionEvent, turn: TurnId) -> Option<&str> {
    match event {
        SessionEvent::ToolResult {
            call_id, turn_id, ..
        }
        | SessionEvent::ToolError {
            call_id, turn_id, ..
        } if *turn_id == turn => Some(call_id),
        _ => None,
    }
}

/// Downgrade an orphaned / duplicate tool result to a plain user text note
/// (copy: `crate::thinker::nudges::orphan_tool_result_note`).
fn orphan_result_note(call_id: &str, tool_name: &str, rendered: &str) -> UnifiedMessage {
    tracing::warn!(
        call_id,
        tool_name,
        "downgrading orphaned/duplicate tool result to plain text \
         (no matching tool_use in the rebuilt prompt)",
    );
    UnifiedMessage::user(orphan_tool_result_note(call_id, tool_name, rendered))
}

/// Reconstruct one persisted assistant turn into provider content blocks.
///
/// `resolved` is the set of tool-call ids whose `ToolResult`/`ToolError`
/// appears later in the log; `tool_use` blocks without one are orphans (an
/// interrupted turn) and are dropped — Anthropic-compatible backends reject
/// orphan `tool_use` with HTTP 400. Reasoning is emitted as facts (signature,
/// `earlier_turn`); which target is sent it is `ReasoningReplay`'s call.
/// Returns `None` when there is no text and no surviving `tool_use`, so the
/// caller emits no empty assistant placeholder.
fn reconstruct_assistant_blocks(
    content: &crate::session::events::MessageContent,
    resolved: &std::collections::HashSet<&str>,
    earlier_turn: bool,
) -> Option<Vec<ContentBlock>> {
    let mut tool_blocks: Vec<ContentBlock> = Vec::new();
    let mut dropped_orphans: Vec<String> = Vec::new();
    for raw in &content.blocks {
        if let Some(tc) = parse_tool_use_block(raw) {
            if let ContentBlock::ToolCall { id, .. } = &tc {
                if !resolved.contains(id.as_str()) {
                    dropped_orphans.push(id.clone());
                    continue;
                }
            }
            tool_blocks.push(tc);
        }
    }
    if !dropped_orphans.is_empty() {
        tracing::warn!(
            orphans = ?dropped_orphans,
            "dropping orphan tool_use blocks from replayed assistant message \
             (no matching tool_result/tool_error in session log)",
        );
    }

    if tool_blocks.is_empty() && content.text.is_empty() {
        return None;
    }
    let mut blocks: Vec<ContentBlock> = Vec::new();
    let signature_only = !tool_blocks.is_empty()
        && ThinkingOrigin::of(content.thinking_signature.as_deref())
            == ThinkingOrigin::ResponsesEncrypted;
    if content.thinking.as_ref().is_some_and(|t| !t.is_empty()) || signature_only {
        blocks.push(ContentBlock::Thinking {
            thinking: content.thinking.clone().unwrap_or_default(),
            signature: content.thinking_signature.clone(),
            earlier_turn,
        });
    }
    if !content.text.is_empty() {
        blocks.push(ContentBlock::Text {
            text: content.text.clone(),
            cache_control: None,
        });
    }
    blocks.extend(tool_blocks);
    Some(blocks)
}

/// Parse a previously persisted `tool_use` JSON block back into a
/// `ContentBlock::ToolCall`. Returns `None` for blocks that don't match
/// the shape written by `tool_use_blocks`.
///
/// `pub(crate)` so the round-trip test in `harness::tests::act` can exercise
/// the writer/reader pair through `crate::harness::agent::prompt::parse_tool_use_block`.
pub(crate) fn parse_tool_use_block(
    block: &serde_json::Value,
) -> Option<crate::providers::message::ContentBlock> {
    let obj = block.as_object()?;
    if obj.get("type").and_then(serde_json::Value::as_str) != Some("tool_use") {
        return None;
    }
    let id = obj
        .get("id")
        .and_then(serde_json::Value::as_str)?
        .to_string();
    let name = obj
        .get("name")
        .and_then(serde_json::Value::as_str)?
        .to_string();
    let arguments = obj.get("input").cloned().unwrap_or(serde_json::Value::Null);
    // Gemini 3 `thoughtSignature`, persisted by `tool_use_blocks`. Absent for
    // other providers and for sessions logged before this field existed.
    let thought_signature = obj
        .get("thought_signature")
        .and_then(serde_json::Value::as_str)
        .map(|s| s.to_string());
    Some(ContentBlock::ToolCall {
        id,
        name,
        arguments,
        thought_signature,
    })
}

#[cfg(test)]
#[path = "../tests/inline_prompt.rs"]
mod tests;
