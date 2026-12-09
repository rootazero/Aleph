//! Event-level cut-boundary guards for compaction drain sites that operate on
//! the persisted event log (`SessionEventRecord`) rather than on the rebuilt
//! prompt (`UnifiedMessage`).
//!
//! The in-place compactor's message-level twin is
//! [`crate::context::compact::compactor`]'s `snap_boundary_forward`; the two
//! levels share one invariant — a kept region must never *begin* on a tool
//! result whose originating `tool_use` was just summarized/retired away — but
//! operate on different types, so they are parallel implementations of one
//! rule rather than one function.
//!
//! Direction rule for every guard here: a snap may only move the cut so that
//! **less** is compacted / **more** is kept verbatim — never the other way.

use crate::session::events::{SessionEvent, SessionEventRecord};

/// Advance `cut` past any contiguous run of `ToolResult` / `ToolError` so the
/// kept region never *begins* on a result whose `tool_use` was just retired.
///
/// `build_prompt` already downgrades an orphan result to plain text rather
/// than letting the provider reject it (Anthropic: `tool_result` without a
/// preceding `tool_use`), but producing the orphan in the first place turns a
/// structured result into prose for the rest of the session.
pub(crate) fn snap_past_tool_results(events: &[SessionEventRecord], cut: usize) -> usize {
    let mut c = cut;
    while c < events.len()
        && matches!(
            events[c].event,
            SessionEvent::ToolResult { .. } | SessionEvent::ToolError { .. }
        )
    {
        c += 1;
    }
    c
}

/// Pull `cut` back so it never falls between a `RunStarted` and the
/// `RunFinished` that closes it.
///
/// `load_run_markers` skips retired events, so retiring a `RunStarted` while
/// keeping its `RunFinished` leaves a dangling close that `ResumeCoordinator`
/// reads as a run it never saw start. Both markers must land on the same side
/// of the cut. Pulling back (rather than pushing forward) is the safe
/// direction: it compacts less, never more.
///
/// Consumed by the manual `/compact` cut selection. The session-split path
/// deliberately does **not** apply this guard: its `tail_start` falls inside
/// the currently-open run by construction (that run has no `RunFinished` in
/// the log yet), so the guard could only fire on a historical run whose close
/// was already lost — and pulling the split boundary back over it would
/// re-seed the child with a run the parent already finished.
pub(crate) fn snap_out_of_open_run(events: &[SessionEventRecord], cut: usize) -> usize {
    // One pass pairs every closer with the last opener under its id that is
    // still unmatched: one engine run can leave several brackets under one id
    // (the fallback retry loop), and only the last opener is the bracket this
    // closer ends.
    let mut openers: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
    let mut crossing: Option<usize> = None;
    for (idx, record) in events.iter().enumerate() {
        match &record.event {
            SessionEvent::RunStarted { run_id, .. } => {
                openers.entry(run_id.as_str()).or_default().push(idx);
            }
            SessionEvent::RunFinished { run_id, .. } => {
                let Some(opener) = openers
                    .get_mut(run_id.as_str())
                    .and_then(|stack| stack.pop())
                else {
                    continue;
                };
                // The bracket is split by the cut when its opener is retired
                // into the prefix while its closer stays in the kept tail.
                // Only such a bracket pulls the cut back — a bracket that was
                // already closed before the cut has both markers on the same
                // side, and pulling back over it would compact MORE than the
                // guard is allowed to.
                if opener < cut && idx >= cut {
                    crossing = Some(crossing.map_or(opener, |c| c.min(opener)));
                }
            }
            _ => {}
        }
    }
    // Any opener still unclosed (e.g. open run currently executing) whose
    // opener is before the cut must also pull the cut back to keep RunStarted in the tail
    for stack in openers.values() {
        for &opener in stack {
            if opener < cut {
                crossing = Some(crossing.map_or(opener, |c| c.min(opener)));
            }
        }
    }
    crossing.unwrap_or(cut)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::events::{now_ms, MessageContent, RunOutcome, ToolOutput};

    fn rec(seq: u64, event: SessionEvent) -> SessionEventRecord {
        SessionEventRecord {
            seq,
            event,
            created_at_ms: now_ms(),
        }
    }

    fn user(seq: u64) -> SessionEventRecord {
        rec(
            seq,
            SessionEvent::UserMessage {
                turn_id: uuid::Uuid::new_v4(),
                content: MessageContent {
                    text: format!("u{seq}"),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                synthetic: false,
                author_user_id: None,
                at: now_ms(),
            },
        )
    }

    fn tool_result(seq: u64) -> SessionEventRecord {
        rec(
            seq,
            SessionEvent::ToolResult {
                turn_id: uuid::Uuid::new_v4(),
                call_id: format!("c{seq}"),
                output: ToolOutput {
                    value: serde_json::json!({"ok": true}),
                    metadata: Default::default(),
                },
                at: now_ms(),
            },
        )
    }

    fn run(seq: u64, id: &str, finished: bool) -> SessionEventRecord {
        if finished {
            rec(
                seq,
                SessionEvent::RunFinished {
                    run_id: id.into(),
                    outcome: RunOutcome::Completed,
                    at: now_ms(),
                },
            )
        } else {
            rec(
                seq,
                SessionEvent::RunStarted {
                    workspace_evidence: None,
                    run_id: id.into(),
                    at: now_ms(),
                    project_root: None,
                    envelope: None,
                    telecom_provenance:
                        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
                },
            )
        }
    }

    #[test]
    fn tool_result_run_is_snapped_past() {
        let events = vec![user(1), user(2), tool_result(3), tool_result(4), user(5)];
        assert_eq!(snap_past_tool_results(&events, 2), 4);
        // No leading tool-result run: the cut stands.
        assert_eq!(snap_past_tool_results(&events, 1), 1);
        // A cut at the end is left alone (clamping is the caller's job).
        assert_eq!(snap_past_tool_results(&events, 5), 5);
    }

    #[test]
    fn cut_pulls_back_out_of_an_open_run() {
        // Run "r" starts at idx 1 and closes at idx 4. A cut inside it must
        // pull back to the RunStarted so both markers stay on the kept side.
        let events = vec![
            user(1),
            run(2, "r", false),
            user(3),
            user(4),
            run(5, "r", true),
            user(6),
        ];
        assert_eq!(snap_out_of_open_run(&events, 3), 1);
        // A cut before the run starts is untouched.
        assert_eq!(snap_out_of_open_run(&events, 1), 1);
        // An unfinished run also keeps its opener, so a later finish cannot
        // outlive the RunStarted retired by this compaction.
        assert_eq!(snap_out_of_open_run(&events[..4], 3), 1);
    }

    /// One engine run can leave several brackets under ONE id (the fallback
    /// retry loop re-dispatches under the same run). The closer after the cut
    /// pairs with the LAST opener before it — index 3 — not the first one: the
    /// first-match scan pulled the cut back to 0 and compacted nothing.
    #[test]
    fn a_reused_run_id_snaps_to_the_opener_its_closer_pairs_with() {
        let events = vec![
            run(1, "r", false),
            user(2),
            run(3, "r", true),
            run(4, "r", false),
            user(5),
            user(6),
            run(7, "r", true),
        ];
        assert_eq!(snap_out_of_open_run(&events, 5), 3);
    }

    /// Two runs close after the cut. Each closer pairs with its own id's last
    /// opener, and the cut goes back to the EARLIER of the two — "the nearest
    /// matching opener" (b's, index 2) would leave a's opener in the retired
    /// prefix while its closer stays live.
    #[test]
    fn two_runs_closed_after_the_cut_snap_to_the_earlier_opener() {
        let events = vec![
            run(1, "a", false),
            user(2),
            run(3, "b", false),
            user(4),
            run(5, "a", true),
            run(6, "b", true),
        ];
        assert_eq!(snap_out_of_open_run(&events, 4), 0);
    }

    /// A run id that was closed and REOPENED before the cut is not split by
    /// it: the closer in the kept tail pairs with the later opener, and that
    /// opener is in the kept tail too. Pulling the cut back over the earlier,
    /// already-closed bracket would compact more than the guard may.
    #[test]
    fn a_run_reopened_before_the_cut_does_not_pull_it_back() {
        let events = vec![
            run(1, "r", false),
            run(2, "r", true),
            user(3),
            run(4, "r", false),
            run(5, "r", true),
        ];
        assert_eq!(snap_out_of_open_run(&events, 2), 2);
    }
}
