//! `ScratchpadProgressSink` — the R5 "AI comes to you" progress side-channel.
//!
//! `progress_parts` (`builtin_tools/scratchpad.rs`) renders the task checklist
//! into the *tool result*, which is **model-facing** only. When Aleph runs a
//! long multi-step task headless (background / daemon-triggered), the user
//! sees nothing until the final reply — a black box.
//!
//! This sink closes that gap without touching the laze loop: it is a thin
//! decorator over the inner [`TraceSink`] that recognises the scratchpad
//! progress + boundary events *already flowing* through the trace stream and
//! mirrors them to the user's active channel (Telegram / Panel / …) via the
//! existing [`ChannelRegistry`] push primitive — the same path
//! `GatewayDeliveryTarget` uses for task results.
//!
//! ## Why this is a pure I/O bypass (R4 / R10)
//!
//! * It adds **zero** new `LoopTraceEvent` variants and **zero** harness emit
//!   points — it only reads `ToolCallCompleted { scratchpad }` (carrying the
//!   `render_progress` echo) and `SessionCompleted { terminate_reason }`
//!   (carrying the watchdog boundary). No loop cognition is touched.
//! * It never blocks: `on_trace` only does a non-blocking `mpsc` send (per the
//!   `TraceSink` contract); the actual async channel push drains on a spawned
//!   task. A failed push is logged at `debug` and dropped (best-effort).
//! * It always forwards the original event to the inner sink, so trace
//!   persistence / Panel streaming are unaffected.
//!
//! Gated behind `[execution] progress_push` (default off) and only installed
//! when the run is bound to a user channel — see `run_loop.rs`.

use crate::sync_primitives::Arc;
use tokio::sync::mpsc;

use crate::gateway::channel::{ChannelId, OutboundMessage};
use crate::gateway::channel_registry::ChannelRegistry;
use crate::gateway::i18n::Locale;
use crate::harness::trace::LoopTraceEvent;
use crate::harness::TraceSink;

/// Translate a trace event into a human-readable progress line for the user's
/// channel, or `None` when the event carries no surfaceable progress.
///
/// Pure (no I/O) so it is trivially unit-testable — mirrors the `translate`
/// pattern in [`crate::agents::forwarding_trace_sink`].
pub(crate) fn scratchpad_progress_line(event: &LoopTraceEvent, locale: Locale) -> Option<String> {
    use crate::orchestrator::dispatch::TerminateReason;
    use crate::tools::runtime::ToolResult;

    match event {
        // Objective set / plan laid out / step ticked — `ScratchpadOutput`
        // carries the `render_progress` checklist in `progress`.
        //
        // This used to be gated on a `PROGRESS_ACTIONS` whitelist of four
        // action names, because the echo shared the `content` field with the
        // raw markdown that `read` / `initialize` return and there was no other
        // way to tell them apart (`initialize` was once on the list, and did
        // push the whole file under a 任务进度 header). A name list only
        // describes the actions that existed the day it was written: a fifth
        // mutating action would have stopped reaching the user's channel with
        // nothing failing anywhere. The tool now says which of the two it is,
        // so the shape is the criterion and there is no list to forget.
        LoopTraceEvent::ToolCallCompleted { call, result, .. }
            if call.tool_name == "scratchpad" =>
        {
            let output = match result {
                ToolResult::Success { output } => output,
                ToolResult::Error { .. } => return None,
            };
            let content = output.get("progress")?.as_str()?.trim();
            if content.is_empty() {
                return None;
            }
            // Wrap-up: a finished goal-loop echoes a completion summary (the
            // model checked its last box). Surface it directly as the closing
            // push instead of the in-progress "Task progress" header.
            if content.starts_with(crate::memory::scratchpad::COMPLETION_BANNER) {
                return Some(content.to_string());
            }
            Some(aleph_i18n::notifications::progress(locale.0, content))
        }

        // Watchdog boundary — surface the circuit-breaker so the user can intervene
        // (Dim 3a "abnormal circuit-break + proactive feedback"). The verifier keeps
        // forcing continues until this cap, so reaching it means the model could not
        // work the list down on its own.
        LoopTraceEvent::SessionCompleted {
            terminate_reason: Some(reason),
            ..
        } => match reason {
            TerminateReason::VerifierVeto { vetos } => Some(
                aleph_i18n::notifications::progress_veto(locale.0, &vetos.to_string()),
            ),
            TerminateReason::ConsecutiveFailureCap { consecutive } => Some(
                aleph_i18n::notifications::progress_failures(locale.0, &consecutive.to_string()),
            ),
            _ => None,
        },

        _ => None,
    }
}

/// Decorator over a parent [`TraceSink`] that mirrors scratchpad progress +
/// boundary events to a user channel, while always forwarding the original
/// event to the inner sink.
pub struct ScratchpadProgressSink {
    inner: Arc<dyn TraceSink>,
    tx: mpsc::Sender<String>,
    locale: Locale,
}

impl ScratchpadProgressSink {
    /// Wrap `inner`, spawning a background drain task that pushes each progress
    /// line to `channel_id` / `chat_id` via `registry`. The task ends when this
    /// sink (and its sender) drops.
    pub fn new(
        inner: Arc<dyn TraceSink>,
        registry: Arc<ChannelRegistry>,
        channel_id: String,
        chat_id: String,
        locale: Locale,
    ) -> Self {
        // Bounded queue: a chatty agent loop must not grow memory without
        // bound behind a network-bound consumer. Overflow drops the progress
        // line (best-effort mirror), same as a closed receiver.
        let (tx, mut rx) = mpsc::channel::<String>(256);
        tokio::spawn(async move {
            let channel = ChannelId::new(channel_id);
            while let Some(line) = rx.recv().await {
                let message = OutboundMessage::text(chat_id.clone(), line);
                if let Err(e) = registry.send(&channel, message).await {
                    tracing::debug!(error = %e, "scratchpad progress push failed (soft)");
                }
            }
        });
        Self { inner, tx, locale }
    }

    /// A second sink over `inner` that pushes into THIS sink's queue, drained
    /// by the one task `new` spawned. A run's spawned subagents get one of
    /// these (`run_trace_sinks.rs`): their progress lines reach the same
    /// channel in one FIFO with the parent's, instead of racing it from a
    /// second drain. The drain ends once every sharer has dropped.
    #[must_use]
    pub(crate) fn sharing_queue(&self, inner: Arc<dyn TraceSink>) -> Self {
        Self {
            inner,
            tx: self.tx.clone(),
            locale: self.locale,
        }
    }
}

impl TraceSink for ScratchpadProgressSink {
    fn on_trace(&self, event: &LoopTraceEvent) {
        if let Some(line) = scratchpad_progress_line(event, self.locale) {
            // Non-blocking; drop when the queue is full (slow consumer) or the
            // receiver is closed (drain task gone) — progress is best-effort.
            let _ = self.tx.try_send(line);
        }
        self.inner.on_trace(event);
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::trace::{LoopTraceSessionOutcome, ToolCallEndEvent};
    use crate::orchestrator::dispatch::TerminateReason;
    use crate::tools::runtime::ToolResult;

    fn scratchpad_completed(action: &str, progress: Option<&str>) -> LoopTraceEvent {
        let output = match progress {
            Some(c) => serde_json::json!({ "success": true, "progress": c }),
            None => serde_json::json!({ "success": true }),
        };
        LoopTraceEvent::ToolCallCompleted {
            iteration: 1,
            call: ToolCallEndEvent {
                tool_id: "id".into(),
                tool_name: "scratchpad".into(),
                input: serde_json::json!({ "action": action, "project_id": "p" }),
                duration_ms: 5,
                scratchpad_completion_seq: None,
            },
            result: ToolResult::Success { output },
        }
    }

    #[test]
    fn complete_item_with_content_surfaces_progress() {
        let ev = scratchpad_completed("complete_item", Some("[x] A\n[~] B\n[ ] C"));
        let line = scratchpad_progress_line(&ev, Locale::Zh).expect("should surface");
        assert!(line.contains("任务进度"));
        assert!(line.contains("[~] B"));
    }

    #[test]
    fn completion_banner_surfaces_as_closing_push_not_progress() {
        // The final complete_item echoes a wrap-up summary (banner-prefixed).
        let content = format!(
            "{}：Ship auth\n全部 2 个步骤已完成：\n- [x] Design API\n- [x] Implement",
            crate::memory::scratchpad::COMPLETION_BANNER
        );
        let ev = scratchpad_completed("complete_item", Some(&content));
        let line = scratchpad_progress_line(&ev, Locale::Zh).expect("completion should surface");
        // Surfaced verbatim — NOT wrapped with the in-progress "Task progress" header.
        assert!(line.starts_with(crate::memory::scratchpad::COMPLETION_BANNER));
        assert!(!line.contains("任务进度"));
        assert!(line.contains("Ship auth"));
    }

    /// `read` returns the raw markdown in `content` and never sets `progress`,
    /// so the pull is not mistaken for a push. Before, this was true only
    /// because "read" was absent from a hand-kept action list.
    #[test]
    fn a_raw_markdown_read_is_not_surfaced_as_progress() {
        let ev = LoopTraceEvent::ToolCallCompleted {
            iteration: 1,
            call: ToolCallEndEvent {
                tool_id: "id".into(),
                tool_name: "scratchpad".into(),
                input: serde_json::json!({ "action": "read" }),
                duration_ms: 5,
                scratchpad_completion_seq: None,
            },
            result: ToolResult::Success {
                output: serde_json::json!({
                    "success": true,
                    "content": "# Current Task\n\n## Objective\nShip\n"
                }),
            },
        };
        assert!(scratchpad_progress_line(&ev, Locale::Zh).is_none());
    }

    /// The real contract this replaced a whitelist with: whether a line is
    /// pushed is decided by the OUTPUT shape, not by the action's name. A
    /// mutating action nobody remembered to register still surfaces.
    #[test]
    fn an_unregistered_action_name_still_surfaces_when_it_carries_progress() {
        let ev = scratchpad_completed("some_future_mutation", Some("[x] A\n[ ] B"));
        let line = scratchpad_progress_line(&ev, Locale::Zh).expect("shape decides, not the name");
        assert!(line.contains("任务进度"));
    }

    #[test]
    fn mutation_without_progress_is_skipped() {
        let ev = scratchpad_completed("set_plan", None);
        assert!(scratchpad_progress_line(&ev, Locale::Zh).is_none());
    }

    #[test]
    fn non_scratchpad_tool_is_ignored() {
        let ev = LoopTraceEvent::ToolCallCompleted {
            iteration: 1,
            call: ToolCallEndEvent {
                tool_id: "id".into(),
                tool_name: "read_file".into(),
                input: serde_json::json!({ "action": "complete_item" }),
                duration_ms: 5,
                scratchpad_completion_seq: None,
            },
            result: ToolResult::Success {
                output: serde_json::json!({ "progress": "x" }),
            },
        };
        assert!(scratchpad_progress_line(&ev, Locale::Zh).is_none());
    }

    fn session_with_reason(reason: Option<TerminateReason>) -> LoopTraceEvent {
        LoopTraceEvent::SessionCompleted {
            outcome: LoopTraceSessionOutcome::Completed,
            iterations: 3,
            tool_calls_made: 1,
            total_tokens: 10,
            hit_limit: false,
            final_text: None,
            terminate_reason: reason,
            duration_ms: None,
            token_breakdown: None,
            tool_timeline: Vec::new(),
        }
    }

    #[test]
    fn verifier_veto_boundary_surfaces() {
        let ev = session_with_reason(Some(TerminateReason::VerifierVeto { vetos: 10 }));
        let line = scratchpad_progress_line(&ev, Locale::Zh).expect("veto should surface");
        assert!(line.contains("10"));
        assert!(line.contains("目标未达成"));
    }

    #[test]
    fn failure_cap_boundary_surfaces() {
        let ev = session_with_reason(Some(TerminateReason::ConsecutiveFailureCap {
            consecutive: 5,
        }));
        let line = scratchpad_progress_line(&ev, Locale::Zh).expect("failure cap should surface");
        assert!(line.contains("5"));
        assert!(line.contains("熔断"));
    }

    /// Counts the events forwarded to it.
    struct CountingSink(std::sync::atomic::AtomicUsize);

    impl TraceSink for CountingSink {
        fn on_trace(&self, _event: &LoopTraceEvent) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        fn flush(&self) {}
    }

    #[test]
    fn progress_and_pause_notices_follow_the_run_snapshot_in_parent_and_child() {
        use crate::gateway::i18n::delivery_locale;
        let metadata = [("locale".into(), "en".into())].into_iter().collect();
        let locale = Locale::from_run_metadata(&metadata);
        assert_ne!(locale.0, delivery_locale());
        let (tx, mut rx) = mpsc::channel::<String>(3);
        let parent = ScratchpadProgressSink {
            inner: Arc::new(crate::harness::NoopTraceSink),
            tx,
            locale,
        };
        let child = parent.sharing_queue(Arc::new(crate::harness::NoopTraceSink));
        parent.on_trace(&scratchpad_completed("complete_item", Some("[x] 原文")));
        child.on_trace(&session_with_reason(Some(TerminateReason::VerifierVeto {
            vetos: 3,
        })));
        child.on_trace(&session_with_reason(Some(
            TerminateReason::ConsecutiveFailureCap { consecutive: 5 },
        )));
        assert_eq!(rx.try_recv().unwrap(), "📋 Task progress\n[x] 原文");
        assert!(rx.try_recv().unwrap().contains("Goal not reached"));
        assert!(rx.try_recv().unwrap().contains("Task blocked after 5"));
    }

    /// A sharer pushes into the SAME queue as the sink it was made from, so a
    /// parent's line and a child's line keep the order they were emitted in,
    /// and it forwards every event to its OWN inner. Red if `sharing_queue`
    /// builds its own queue (the child's line never reaches this receiver),
    /// or if the sharer drops its `inner` (the child's counter stays at 0).
    #[test]
    fn a_sharer_pushes_into_the_same_queue_in_emission_order() {
        let (tx, mut rx) = mpsc::channel::<String>(8);
        let parent = ScratchpadProgressSink {
            inner: Arc::new(crate::harness::NoopTraceSink),
            tx,
            locale: Locale::Zh,
        };
        let child_inner = Arc::new(CountingSink(std::sync::atomic::AtomicUsize::new(0)));
        let child = parent.sharing_queue(child_inner.clone());

        parent.on_trace(&scratchpad_completed("complete_item", Some("[x] parent")));
        child.on_trace(&scratchpad_completed("complete_item", Some("[x] child")));

        let first = rx.try_recv().expect("the parent's line is queued");
        let second = rx.try_recv().expect("the child's line is queued behind it");
        assert!(first.contains("[x] parent"), "got {first}");
        assert!(second.contains("[x] child"), "got {second}");
        assert!(rx.try_recv().is_err(), "exactly two lines");
        assert_eq!(
            child_inner.0.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the sharer forwards the child's event to its own inner"
        );
    }

    #[test]
    fn clean_completion_is_silent() {
        let ev = session_with_reason(Some(TerminateReason::Completed));
        assert!(scratchpad_progress_line(&ev, Locale::Zh).is_none());
        // No terminate_reason at all → also silent.
        assert!(scratchpad_progress_line(&session_with_reason(None), Locale::Zh).is_none());
    }
}
