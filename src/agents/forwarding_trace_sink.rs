//! `ForwardingTraceSink` — decorator over a background child's harness sink
//! that translates select child `LoopTraceEvent` emissions into
//! `SubagentProgress` entries on a `BackgroundAgentTracker` (plus the live
//! `SubagentTreeEvent::Progress`), while always forwarding the original event
//! to the inner sink.
//!
//! Per P2 Stage F design (§3.3): installed ONLY on the background subagent
//! spawn path. Sync subagents get the same inner sink directly, with no
//! wrapper.
//!
//! The inner sink is the CHILD chain that
//! `gateway/execution_engine/run_trace_sinks.rs` builds, and it ends at the
//! subagent boundary: `[unattended redaction] → [scratchpad push] → nothing`.
//! The forward therefore never reaches the parent run's `agent_trace` frames
//! or the parent's persisted trace — this decorator's tracker/tree
//! side-channel is the only way a child's activity reaches a client. The
//! child's accounting events (`ProviderUsage` / `CacheHealthDegraded`) do not
//! pass through here at all: its `MeteringProvider`s emit straight into the
//! parent run's own chain.

use crate::sync_primitives::Arc;

use crate::agents::background_tracker::{progress_activity, BackgroundAgentTracker};
use crate::agents::progress::{ProgressKind, SubagentProgress};
use crate::agents::subagent_tree_events::emit_tree_event;
use crate::harness::trace::{LoopTraceEvent, LoopTraceSessionOutcome, LoopTraceState};
use crate::harness::TraceSink;
use aleph_protocol::subagent_tree::SubagentTreeEvent;

/// Decorator over a background child's harness sink that translates select
/// child events into `SubagentProgress` entries on a `BackgroundAgentTracker`,
/// while always forwarding the original event through to the inner sink.
///
/// Installed only on background subagent paths (see `SubagentTool`'s background
/// branch). Sync subagents get the same inner sink directly. That inner sink
/// is the child chain, not the parent run's — see the module doc.
pub struct ForwardingTraceSink {
    inner: Arc<dyn TraceSink>,
    tracker: Arc<BackgroundAgentTracker>,
    request_id: String,
    /// Owning agent id — scope for the live `Progress` tree event.
    agent_id: String,
    /// Owning top-level session — the tree this node belongs to. Empty disables
    /// live tree emission (CLI / tests with no panel).
    root_session: String,
}

impl ForwardingTraceSink {
    pub fn new(
        inner: Arc<dyn TraceSink>,
        tracker: Arc<BackgroundAgentTracker>,
        request_id: String,
        agent_id: String,
        root_session: String,
    ) -> Self {
        Self {
            inner,
            tracker,
            request_id,
            agent_id,
            root_session,
        }
    }

    fn translate(&self, event: &LoopTraceEvent) -> Option<SubagentProgress> {
        use std::time::SystemTime;

        match event {
            LoopTraceEvent::ToolCallStarted { iteration, call } => Some(SubagentProgress {
                step: *iteration,
                timestamp: SystemTime::now(),
                kind: ProgressKind::ToolCalled,
                tool_name: Some(call.tool_name.clone()),
                latency_ms: None,
                preview: None,
            }),
            LoopTraceEvent::ToolCallCompleted {
                iteration,
                call,
                result,
            } => {
                let preview = render_tool_result_preview(result);
                Some(SubagentProgress {
                    step: *iteration,
                    timestamp: SystemTime::now(),
                    kind: ProgressKind::ToolReturned,
                    tool_name: Some(call.tool_name.clone()),
                    latency_ms: Some(call.duration_ms),
                    preview,
                })
            }
            LoopTraceEvent::TurnStateEntered {
                iteration,
                state: LoopTraceState::Think,
            } => Some(SubagentProgress {
                step: *iteration,
                timestamp: std::time::SystemTime::now(),
                kind: ProgressKind::LlmThinking,
                tool_name: None,
                latency_ms: None,
                preview: None,
            }),
            LoopTraceEvent::SessionCompleted {
                outcome: LoopTraceSessionOutcome::Cancelled,
                iterations,
                ..
            } => Some(SubagentProgress {
                step: *iterations,
                timestamp: std::time::SystemTime::now(),
                kind: ProgressKind::Cancelled,
                tool_name: None,
                latency_ms: None,
                preview: None,
            }),
            _ => None,
        }
    }
}

/// Render a 200-char preview of a tool result for SubagentProgress.preview.
fn render_tool_result_preview(result: &crate::tools::runtime::ToolResult) -> Option<String> {
    let raw = match result {
        crate::tools::runtime::ToolResult::Success { output } => {
            serde_json::to_string(output).ok()?
        }
        crate::tools::runtime::ToolResult::Error { error, .. } => error.clone(),
    };
    let mut s: String = raw.chars().take(200).collect();
    if raw.chars().count() > 200 {
        s.push('\u{2026}');
    }
    Some(s)
}

impl TraceSink for ForwardingTraceSink {
    fn on_trace(&self, event: &LoopTraceEvent) {
        if let Some(progress) = self.translate(event) {
            // Capture the Copy/cloneable fields before the progress moves into
            // the tracker; emit a live `Progress` tree event using the updated
            // tool_count the tracker returns (no second lock).
            let kind = progress.kind;
            let step = progress.step;
            let tool_name = progress.tool_name.clone();
            if let Some(tool_count) = self.tracker.push_progress(&self.request_id, progress) {
                emit_tree_event(
                    self.agent_id.clone(),
                    self.root_session.clone(),
                    SubagentTreeEvent::Progress {
                        node_id: self.request_id.clone(),
                        root_session: self.root_session.clone(),
                        step,
                        activity: progress_activity(kind).to_string(),
                        tool_name,
                        tool_count,
                    },
                );
            }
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
    use crate::agents::background_tracker::BackgroundAgentTracker;
    use crate::agents::progress::ProgressKind;
    use crate::harness::trace::{
        LoopTraceEvent, LoopTraceSessionOutcome, LoopTraceState, ToolCallEndEvent,
        ToolCallStartEvent,
    };
    use crate::harness::TraceSink;
    use std::sync::{Arc, Mutex};
    use tokio_util::sync::CancellationToken;

    /// Test sink that records all events it receives.
    #[derive(Default)]
    struct CapturingSink {
        events: Mutex<Vec<LoopTraceEvent>>,
    }
    impl TraceSink for CapturingSink {
        fn on_trace(&self, event: &LoopTraceEvent) {
            self.events
                .lock()
                .expect("test sink lock")
                .push(event.clone());
        }
        fn flush(&self) {}
    }

    fn setup() -> (
        Arc<CapturingSink>,
        Arc<BackgroundAgentTracker>,
        ForwardingTraceSink,
    ) {
        let inner: Arc<CapturingSink> = Arc::new(CapturingSink::default());
        let tracker = Arc::new(BackgroundAgentTracker::new());
        tracker.register("rid".into(), CancellationToken::new(), "task".into());
        let inner_dyn: Arc<dyn TraceSink> = inner.clone();
        // Empty root_session → `emit_tree_event` no-ops, so these sync `#[test]`s
        // need no Tokio runtime; the tracker-side behaviour is what's asserted.
        let wrapper = ForwardingTraceSink::new(
            inner_dyn,
            tracker.clone(),
            "rid".into(),
            "agent".into(),
            String::new(),
        );
        (inner, tracker, wrapper)
    }

    #[test]
    fn forwarding_translates_tool_call_started_to_tool_called() {
        let (_inner, tracker, wrapper) = setup();
        wrapper.on_trace(&LoopTraceEvent::ToolCallStarted {
            iteration: 3,
            call: ToolCallStartEvent {
                tool_id: "id".into(),
                tool_name: "read_file".into(),
                input: serde_json::json!({}),
            },
        });
        let snap = tracker.progress_snapshot("rid", 10);
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].step, 3);
        assert_eq!(snap[0].kind, ProgressKind::ToolCalled);
        assert_eq!(snap[0].tool_name.as_deref(), Some("read_file"));
        assert!(snap[0].latency_ms.is_none());
    }

    #[test]
    fn forwarding_pairs_started_completed_for_latency() {
        let (_inner, tracker, wrapper) = setup();
        wrapper.on_trace(&LoopTraceEvent::ToolCallStarted {
            iteration: 1,
            call: ToolCallStartEvent {
                tool_id: "id".into(),
                tool_name: "grep".into(),
                input: serde_json::json!({}),
            },
        });
        wrapper.on_trace(&LoopTraceEvent::ToolCallCompleted {
            iteration: 1,
            call: ToolCallEndEvent {
                tool_id: "id".into(),
                tool_name: "grep".into(),
                input: serde_json::json!({}),
                duration_ms: 42,
                scratchpad_completion_seq: None,
            },
            result: crate::tools::runtime::ToolResult::Success {
                output: serde_json::json!({"hits": 3}),
            },
        });
        let snap = tracker.progress_snapshot("rid", 10);
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[1].kind, ProgressKind::ToolReturned);
        assert_eq!(snap[1].latency_ms, Some(42));
        assert!(snap[1].preview.is_some());
    }

    #[test]
    fn forwarding_forwards_unrelated_events_unchanged() {
        let (inner, tracker, wrapper) = setup();
        wrapper.on_trace(&LoopTraceEvent::TextEmitted {
            iteration: 1,
            stream: crate::harness::trace::LoopTraceTextKind::Final,
            text: "hello".into(),
            assistant_source_seq: None,
        });
        // Inner sink received the event…
        assert_eq!(inner.events.lock().expect("test sink lock").len(), 1);
        // …but tracker.progress unchanged (TextEmitted is not translated).
        assert!(tracker.progress_snapshot("rid", 10).is_empty());
    }

    #[test]
    fn forwarding_translates_think_state_to_llm_thinking() {
        let (_inner, tracker, wrapper) = setup();
        wrapper.on_trace(&LoopTraceEvent::TurnStateEntered {
            iteration: 5,
            state: LoopTraceState::Think,
        });
        let snap = tracker.progress_snapshot("rid", 10);
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].kind, ProgressKind::LlmThinking);
    }

    #[test]
    fn forwarding_translates_cancelled_session_to_cancelled() {
        let (_inner, tracker, wrapper) = setup();
        wrapper.on_trace(&LoopTraceEvent::SessionCompleted {
            outcome: LoopTraceSessionOutcome::Cancelled,
            iterations: 7,
            tool_calls_made: 2,
            total_tokens: 1000,
            hit_limit: false,
            final_text: None,
            terminate_reason: None,
            duration_ms: None,
            token_breakdown: None,
            tool_timeline: Vec::new(),
        });
        let snap = tracker.progress_snapshot("rid", 10);
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].kind, ProgressKind::Cancelled);
        assert_eq!(snap[0].step, 7);
    }

    #[test]
    fn forwarding_other_turn_states_not_translated() {
        let (_inner, tracker, wrapper) = setup();
        wrapper.on_trace(&LoopTraceEvent::TurnStateEntered {
            iteration: 1,
            state: LoopTraceState::Act,
        });
        // Only Think translates; Act is forwarded but not stored.
        assert!(tracker.progress_snapshot("rid", 10).is_empty());
    }
}
