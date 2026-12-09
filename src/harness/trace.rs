//! Trace events for the agent loop
//!
//! Provides structured tracing events emitted during agent loop execution
//! for debugging, logging, and event bus distribution.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Event emitted during agent loop execution.
///
/// `#[non_exhaustive]`: trace events grow over time as new observability
/// hooks are added (e.g. round 2 didn't add any but historically the enum
/// has grown from 6 variants, one concern at a time). Downstream sinks in
/// other crates must therefore include a wildcard arm; this annotation
/// makes that requirement compile-time enforced.
///
/// Rust advantage over TypeScript: claude-code's equivalent event shapes are
/// open-ended structural records that silently accept new fields. The
/// `#[non_exhaustive]` annotation gives Aleph compile-time forward-compat
/// on the trace ABI without paying any runtime cost.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum LoopTraceEvent {
    /// Text was emitted by the model
    TextEmitted {
        iteration: usize,
        stream: LoopTraceTextKind,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assistant_source_seq: Option<crate::session::events::EventSeq>,
    },
    /// A response's whole non-blank thinking block, keyed by iteration; one
    /// iteration may hold two (see the protocol twin's doc for the contract).
    ReasoningEmitted { iteration: usize, text: String },
    /// Tool call started
    ToolCallStarted {
        iteration: usize,
        call: ToolCallStartEvent,
    },
    /// Tool call completed
    ToolCallCompleted {
        iteration: usize,
        call: ToolCallEndEvent,
        result: crate::tools::runtime::ToolResult,
    },
    /// Turn started
    TurnStarted { iteration: usize },
    /// Turn state entered
    TurnStateEntered {
        iteration: usize,
        state: LoopTraceState,
    },
    /// Turn completed
    TurnCompleted {
        iteration: usize,
        outcome: LoopTraceTurnOutcome,
        metrics: LoopTraceTurnMetrics,
    },
    /// Session completed
    SessionCompleted {
        outcome: LoopTraceSessionOutcome,
        iterations: usize,
        tool_calls_made: usize,
        total_tokens: usize,
        hit_limit: bool,
        final_text: Option<String>,
        /// Precise loop-exit cause. `None` for trace blobs written by older
        /// Aleph versions; current emitter always populates it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminate_reason: Option<crate::orchestrator::dispatch::TerminateReason>,
        /// Wall-clock harness duration. `None` on legacy trace blobs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        /// Per-component token breakdown. `None` on legacy trace blobs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_breakdown: Option<crate::orchestrator::dispatch::TokenBreakdown>,
        /// Tool invocation timeline. Empty by default so the JSON shape is
        /// stable across producer versions.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_timeline: Vec<crate::orchestrator::dispatch::ToolInvocation>,
    },
    /// Subagent worktree isolation primitive created (P3 Stage H).
    WorktreeCreated { path: std::path::PathBuf },
    /// Subagent worktree cleaned up; `leaked = true` means cleanup was via
    /// Drop safety-net rather than explicit `cleanup()` (P3 Stage H).
    WorktreeCleanedUp {
        path: std::path::PathBuf,
        leaked: bool,
    },
    /// Per-agent MCP scope attached (P3 Stage I).
    McpScopeAttached {
        agent_id: String,
        references: Vec<String>,
        inline_count: usize,
    },
    /// Per-agent MCP scope cleaned up; `leaked = true` means cleanup was via
    /// Drop safety-net rather than explicit `shutdown()` (P3 Stage I).
    McpScopeCleaned { agent_id: String, leaked: bool },
    /// Per-call provider usage (Stage J-pre cache observability). `agent_id` is
    /// whoever spent the tokens: the run's `spec.agent`, or the `subagent_id`
    /// from within a spawned subagent — never the literal "root".
    ProviderUsage {
        agent_id: String,
        input_tokens: u32,
        output_tokens: u32,
        cache_read_tokens: Option<u32>,
        cache_creation_tokens: Option<u32>,
        thinking_tokens: Option<u32>,
        #[serde(skip)]
        attempt_id: Option<uuid::Uuid>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        facts: Option<aleph_protocol::provider_usage::ProviderUsageFacts>,
    },
    /// Harness attempted reactive compaction in response to a provider
    /// `prompt_too_long` / 413 error and retried the LLM call once with a
    /// summarised history. `token_gap` is the reported overflow when the
    /// provider error string carried one (often `None` for non-Anthropic
    /// providers). `succeeded` is `true` when the retry produced a usable
    /// response; `false` when the compactor was not wired, the rescue
    /// attempt cap was hit, or the retried call still errored. Pairs with
    /// [`crate::orchestrator::dispatch::TerminateReason::ReactiveCompactExhausted`].
    ReactiveCompactionAttempted {
        token_gap: Option<usize>,
        succeeded: bool,
    },
    /// Structural goal-loop watchdog vetoed the model's attempt to stop because
    /// its scratchpad still lists unchecked `- [ ]` items; the harness forced
    /// another iteration. `reason` is the pending-item list the verifier built.
    /// Pure structural signal — no LLM judgment (R7/R10). Mirrors the synthetic
    /// `[verifier veto]` message injected for the model, but surfaced to the
    /// user stream so the interception reason is not a black box.
    VerifierVeto { iteration: usize, reason: String },
    /// Legacy typed MoA advisor event retained solely so historical trace blobs
    /// decode. The removed MoA runtime no longer emits this event.
    MoaAdvisor {
        index: usize,
        count: usize,
        /// `provider:model` of the advisor slot.
        label: String,
        text: String,
        /// Structural failure reason (timeout / provider error); `None` on
        /// success. The guidance-block `[failed:]` note is the display twin.
        error: Option<String>,
    },
    /// Legacy typed MoA aggregation event retained solely for historical trace
    /// decoding; the removed runtime no longer emits it.
    MoaAggregating {
        aggregator: String,
        advisor_count: usize,
        cached: bool,
    },
    /// Summed advisor spend for one fan-out. Priced per-advisor at each
    /// advisor's OWN model rate; kept out of `ProviderResponse.usage` so the
    /// Legacy MoA spend event retained solely for historical trace decoding;
    /// current spend accounting has no MoA advisor producer.
    MoaAdvisorSpend {
        advisor_count: usize,
        billed_count: usize,
        input_tokens: u32,
        output_tokens: u32,
        cost_usd: Option<f64>,
    },
    /// Legacy typed MoA trace payload retained solely for historical decoding.
    /// It was persisted-only and is no longer produced by the runtime.
    MoaTurnTrace { preset: String, payload: Value },
    /// Prompt-cache watchdog alarm, fired once per miss-streak (rising edge)
    /// by `MeteringProvider`. Field docs live on the protocol twin
    /// (`aleph_protocol::AgentTraceEvent::CacheHealthDegraded`); rationale in
    /// [`crate::thinker::prompt_builder::cache_monitor`].
    CacheHealthDegraded {
        scope: String,
        streak: u32,
        reads: u64,
        writes: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix_changed: Option<bool>,
    },
}

/// Kind of text stream. Live incremental text travels through the
/// `HarnessCallback::on_delta` seam, not the trace — so the loop only ever
/// emits authoritative `Final` text here. (The protocol-side
/// `AgentTraceTextKind::Intermediate` survives for stored legacy blobs.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopTraceTextKind {
    /// Final text (no more coming)
    Final,
}

/// State entered during turn execution. Only the two phases the loop
/// actually has — Think → Act (R10 dumb loop). The protocol-side
/// `AgentTraceState` keeps its wider set for stored legacy blobs.
///
/// `#[non_exhaustive]`: pre-emptive forward-compat for new turn states
/// (e.g. future `Compact`, `Verify`, `Recover` sub-phases). External
/// trace consumers must add wildcard arms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LoopTraceState {
    Think,
    Act,
}

/// Outcome of a turn — the only two a turn can end in. Caps and cancellation
/// are SESSION-level exits ([`LoopTraceSessionOutcome`]); the former turn-level
/// `HitLimit` / `Cancelled` had zero producers (protocol side keeps them for
/// legacy blobs, like `AgentTraceTextKind::Intermediate`).
///
/// `#[non_exhaustive]`: see [`LoopTraceState`] for rationale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LoopTraceTurnOutcome {
    Continue,
    Stop,
}

/// Outcome of a session.
///
/// `#[non_exhaustive]`: see [`LoopTraceState`] for rationale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LoopTraceSessionOutcome {
    Completed,
    HitLimit,
    Cancelled,
    /// The loop exited on a [`crate::harness::trait_def::HarnessError`] that
    /// was NOT the cooperative cancel token: a provider failure, a
    /// session-store write error, an output-guardrail block, an exhausted
    /// reactive compaction. Distinct from [`Self::Cancelled`], which means the
    /// user (or the run's owner) asked it to stop, and from
    /// [`Self::HitLimit`], which means a cap fired on a run that was otherwise
    /// healthy. Mirrors `RunOutcome::Errored`, the value the session log has
    /// always recorded for exactly this case.
    Failed,
}

/// Metrics captured at the end of a turn
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopTraceTurnMetrics {
    pub requested_tool_calls: usize,
    pub executed_tool_calls: usize,
    pub productive: bool,
    pub total_tokens: usize,
}

/// Tool call start event data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallStartEvent {
    pub tool_id: String,
    pub tool_name: String,
    pub input: Value,
}

/// Tool call end event data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallEndEvent {
    pub tool_id: String,
    pub tool_name: String,
    pub input: Value,
    pub duration_ms: u64,
    /// Assigned by the gateway before sending the completion to both trace legs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scratchpad_completion_seq: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_usage_serializes_with_agent_id_and_token_split() {
        let event = LoopTraceEvent::ProviderUsage {
            agent_id: "subagent-foo".into(),
            input_tokens: 250,
            output_tokens: 75,
            cache_read_tokens: Some(100),
            cache_creation_tokens: Some(30),
            thinking_tokens: None,
            attempt_id: None,
            facts: None,
        };
        let json = serde_json::to_string(&event).expect("serialize");
        assert!(json.contains(r#""type":"provider_usage""#));
        assert!(json.contains(r#""agent_id":"subagent-foo""#));
        assert!(json.contains(r#""cache_creation_tokens":30"#));
        assert!(json.contains(r#""cache_read_tokens":100"#));
    }

    #[test]
    fn cache_health_degraded_serializes_with_scope_and_streak() {
        let event = LoopTraceEvent::CacheHealthDegraded {
            scope: "writer\u{1f}agent:writer:main".into(),
            streak: 3,
            reads: 10,
            writes: 50_000,
            prefix_changed: Some(false),
        };
        let json = serde_json::to_string(&event).expect("serialize");
        assert!(json.contains(r#""type":"cache_health_degraded""#));
        assert!(json.contains(r#""streak":3"#));
        assert!(json.contains(r#""writes":50000"#));
        // Round-trips — task_traces stores these blobs and the doctor check
        // re-reads them.
        let back: LoopTraceEvent = serde_json::from_str(&json).expect("deserialize");
        assert!(matches!(
            back,
            LoopTraceEvent::CacheHealthDegraded { streak: 3, .. }
        ));
    }

    #[test]
    fn mcp_scope_attached_serializes_with_agent_id_and_counts() {
        let event = LoopTraceEvent::McpScopeAttached {
            agent_id: "git-research".into(),
            references: vec!["github".into()],
            inline_count: 2,
        };
        let json = serde_json::to_string(&event).expect("serialize");
        assert!(json.contains(r#""type":"mcp_scope_attached""#));
        assert!(json.contains(r#""agent_id":"git-research""#));
        assert!(json.contains(r#""inline_count":2"#));
    }

    #[test]
    fn mcp_scope_cleaned_serializes_with_leaked_flag() {
        let event = LoopTraceEvent::McpScopeCleaned {
            agent_id: "git-research".into(),
            leaked: true,
        };
        let json = serde_json::to_string(&event).expect("serialize");
        assert!(json.contains(r#""type":"mcp_scope_cleaned""#));
        assert!(json.contains(r#""leaked":true"#));
    }
}

#[cfg(test)]
mod p3_stage_h_tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn worktree_created_serializes_with_path() {
        let event = LoopTraceEvent::WorktreeCreated {
            path: PathBuf::from("/tmp/aleph-subagent-x"),
        };
        let json = serde_json::to_string(&event).expect("serialize");
        assert!(json.contains(r#""type":"worktree_created""#));
        assert!(json.contains(r#""path":"/tmp/aleph-subagent-x""#));
    }

    #[test]
    fn worktree_cleaned_up_serializes_with_leaked_flag() {
        let event = LoopTraceEvent::WorktreeCleanedUp {
            path: PathBuf::from("/tmp/aleph-subagent-y"),
            leaked: true,
        };
        let json = serde_json::to_string(&event).expect("serialize");
        assert!(json.contains(r#""type":"worktree_cleaned_up""#));
        assert!(json.contains(r#""leaked":true"#));
    }
}
