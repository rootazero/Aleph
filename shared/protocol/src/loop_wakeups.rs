//! Wire types for the Core session-wakeup task capability.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LoopAction {
    /// Begin a timer loop in this session. Replaces any loop already here,
    /// INCLUDING a paused one (whose tick count and caps are then lost) —
    /// check `status` first if a held watch might exist.
    Start,
    /// Stop the session's loop (the only way it ends, absent a safety cap).
    Stop,
    /// Read the current loop: cadence, ticks used, caps, next wake.
    Status,
    /// Re-pace a model-paced loop (`next_wake`) or adjust caps.
    Update,
    /// List every timer loop across ALL sessions (not just this one), so the
    /// model can answer "what loops are running?" from any channel — `status`
    /// only sees the current session (R6 one-core-many-shells / R8).
    List,
    /// Suspend the loop without losing it: caps, tick count, prompt and cadence
    /// all survive, and no tick fires until `resume`. Use when the user wants
    /// the watch held rather than ended.
    Pause,
    /// Resume a paused loop in THIS session. The next tick is claimed when this
    /// turn completes.
    Resume,
    /// Kill switch: stop EVERY timer loop in every session at once. For "stop
    /// all the loops" / incident response. Operator only.
    StopAll,
}

/// Trigger accepted by the session wakeup capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LoopTrigger {
    Fixed {
        interval_ms: u64,
    },
    Adaptive,
    Calendar {
        cron: String,
        tz: String,
    },
    Event {
        source: LoopEventSource,
        id: String,
    },
    ClockAndTask {
        clock: Box<LoopTrigger>,
        task: TaskSettlementSelector,
    },
    Process {
        id: u64,
        idle_ms: Option<u64>,
    },
    Workflow {
        team_id: String,
        selection: WorkflowSelection,
    },
    Batch {
        items: Vec<BatchItem>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WorkflowSelection {
    Attach {
        run_id: String,
    },
    Registered {
        name: String,
        input: String,
    },
    Stages {
        objective: String,
        stages: Vec<OrderedStage>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OrderedStage {
    pub agent: String,
    pub prompt: String,
}

/// A scoped task settlement selector. An empty list accepts every terminal outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskSettlementSelector {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outcomes: Vec<TaskOutcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcome {
    Completed,
    Failed,
    Cancelled,
    Skipped,
}

/// A native subagent request with no dependency on another item in the batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BatchItem {
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LoopEventSource {
    TaskSettlement,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LoopOperation {
    pub action: LoopAction,
    /// Fixed cadence, human form: "30s" / "5m" / "2h". Omit on `start` to use
    /// model-paced cadence (you set the next wake each tick via `update`).
    pub interval: Option<String>,
    /// Explicit trigger. Use either trigger or the legacy interval field.
    pub trigger: Option<LoopTrigger>,
    /// The prompt re-run each tick — required for `start`.
    pub prompt: Option<String>,
    /// Optional safety cap: stop after this many ticks.
    pub max_iterations: Option<u32>,
    /// Optional safety cap: wall-clock minutes from now.
    pub timeout_minutes: Option<u32>,
    /// Optional soft token budget.
    pub token_budget: Option<u64>,
    /// For `update` on a model-paced loop: when to wake next, human form
    /// ("8m"). Stored as an absolute deadline (now + delta).
    pub next_wake: Option<String>,
    /// Target ANOTHER session's loop — the session key exactly as
    /// `action='list'` prints it. Omit for this session (the normal case).
    ///
    /// Honored by the read verb (`status`) and the QUIETING verbs (`stop`,
    /// `pause`) only. `start` / `resume` / `update` refuse it: arming a loop in
    /// a session that is not currently running a turn would leave it `Active`
    /// with nothing to claim its next tick — a dormant loop that `status`
    /// misreports as running. Requires operator authorization.
    pub session: Option<String>,
}

/// Persistent identity of a single incarnation in a conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LoopKey {
    pub session_id: String,
    pub instance_id: u64,
}

/// Read model returned by the Core task capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LoopView {
    pub key: LoopKey,
    pub revision: u64,
    pub prompt: String,
    pub status: String,
    pub cadence: String,
    pub trigger: LoopTrigger,
    pub allowed_actions: Vec<LoopAction>,
    pub cleanup_pending: bool,
    pub last_wake_ms: Option<u64>,
    pub observed_status: Option<String>,
    pub next_wake_ms: Option<u64>,
    pub iterations_used: u32,
    pub max_iterations: Option<u32>,
    pub deadline_ms: Option<u64>,
    pub token_budget: Option<u64>,
    pub stop_reason: Option<String>,
    pub scope_id: Option<String>,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LoopOperationResult {
    Row {
        row: Option<LoopView>,
        success: bool,
        message: String,
    },
    Rows {
        rows: Vec<LoopView>,
        success: bool,
        message: String,
    },
}

impl LoopOperationResult {
    #[must_use]
    pub fn outcome(self) -> (bool, String) {
        match self {
            Self::Row {
                success, message, ..
            }
            | Self::Rows {
                success, message, ..
            } => (success, message),
        }
    }
}
