//! Lifecycle callback for `AgentHarness` turn execution.
//!
//! The Phase 6a runtime flip
//! (see `docs/superpowers/plans/2026-04-20-managed-agents-phase-6a-runtime-flip.md`)
//! threads implementations of this trait from the Gateway stream sink through
//! the Orchestrator bridge down to the harness, so user-visible delta
//! streaming survives the legacy `AgentLoop` → `AgentHarness` swap.
//!
//! When the active provider exposes an HTTP delta seam and no output guardrail
//! is wired, the harness streams live: [`HarnessCallback::on_delta`] /
//! [`HarnessCallback::on_reasoning`] fire incrementally as tokens arrive (see
//! `AgentHarness::stream_llm_call`). For non-HTTP providers (mocks, non-streaming
//! backends) and guardrailed turns — where the output guardrail must sanitise
//! the final text before any emission — `on_delta` instead fires once per turn
//! with the complete text. Consumers must therefore tolerate either cadence.

use crate::orchestrator::dispatch::FlowOutcome;

pub trait HarnessCallback: Send {
    /// Invoked when the harness produces (or forwards) a chunk of assistant
    /// text. May be called multiple times per turn if the upstream LLM layer
    /// streams partial output.
    fn on_delta(&mut self, _text: &str) {}

    /// Invoked when the harness produces a reasoning/thinking fragment.
    fn on_reasoning(&mut self, _text: &str) {}

    /// Invoked when a tool call begins. `id` pairs with `on_tool_call_done`.
    fn on_tool_call_start(&mut self, _id: &str, _name: &str, _args: &serde_json::Value) {}

    /// Invoked when a tool call finishes. `result` (the whole `ToolOutput`, so a consumer
    /// can forward `metadata.presentation` out of band) and `error` are mutually exclusive.
    /// `duration_ms` is measured wall-clock time (0 for a memo hit, which re-executes nothing).
    fn on_tool_call_done(
        &mut self,
        _id: &str,
        _result: Option<&crate::session::events::ToolOutput>,
        _error: Option<&str>,
        _duration_ms: u64,
    ) {
    }

    /// Invoked once per LLM call, right after the provider-billed token usage
    /// is folded into the run totals. `context_tokens` is the call's
    /// context-window occupancy (prompt + generated; see
    /// `TokenUsage::context_occupancy_tokens`), `total_tokens` the run's
    /// cumulative billed total so far. Lets consumers stream a live
    /// occupancy gauge — the value drops on the call right after a mid-run
    /// compaction. Default no-op.
    fn on_context_usage(&mut self, _context_tokens: u32, _total_tokens: u64) {}

    /// Invoked when a safety gate blocks the current turn.
    fn on_safety_block(&mut self, _reason: &str) {}

    /// Invoked by `AgentHarnessRunner` after the inner Think→Act loop
    /// finishes and the full [`FlowOutcome`] has been synthesised from the
    /// harness accessors. This is the single terminal hook.
    ///
    /// Implementations that need the final terminate reason, token
    /// breakdown, tool timeline, or cost estimate (e.g. the gateway's
    /// `BroadcastCallback`, which fires the terminal
    /// `FlowStreamEvent::Complete(outcome)` from this method) override it.
    ///
    /// Its argument-free twin `on_complete` was deleted: the harness loop
    /// fired it from eight places, the one production impl overrode it with an
    /// explicitly empty body, and everything terminal already rides the
    /// outcome payload.
    fn on_complete_with_outcome(&mut self, _outcome: &FlowOutcome) {}
}

/// Drop-in `HarnessCallback` that ignores every event. Used by call sites
/// that don't need streaming (e.g. unit tests that only assert session-event
/// shape).
#[derive(Default, Debug)]
pub struct NoopHarnessCallback;

impl HarnessCallback for NoopHarnessCallback {}

#[cfg(test)]
#[path = "tests/callback.rs"]
mod tests;
