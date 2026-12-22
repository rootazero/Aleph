//! Wire types for the Core session-wakeup task capability.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Actions on a conversation wakeup, subject to the caller's scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum LoopAction {
    Start,
    Stop,
    Status,
    Update,
    List,
    Pause,
    Resume,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        team_id: Option<String>,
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
#[schemars(inline)]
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
#[schemars(inline)]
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
    /// First delay on a model-paced start, or the next delay when updated by
    /// the currently admitted wakeup turn. Accepts durations such as "8m".
    pub next_wake: Option<String>,
    /// Target session key. Omit in the model tool to use its current session.
    /// A Panel caller supplies an explicit session. Mutations require current
    /// session ownership, with scoped operator access for status and stop.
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
#[allow(
    clippy::large_enum_variant,
    reason = "Boxing Row.row would break the public Rust API"
)]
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workflow_trigger_omits_absent_team_for_all_selections() {
        for selection in [
            json!({"mode":"attach", "run_id":"run"}),
            json!({"mode":"registered", "name":"pipeline", "input":"topic"}),
            json!({"mode":"stages", "objective":"topic", "stages":[{"agent":"writer", "prompt":"write"}]}),
        ] {
            let wire = json!({"kind":"workflow", "selection":selection});
            let trigger: LoopTrigger = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(trigger).unwrap(), wire);
        }
    }

    #[test]
    fn workflow_trigger_round_trips_legacy_team() {
        let wire = json!({"kind":"workflow", "team_id":"legacy", "selection":{"mode":"attach", "run_id":"run"}});
        let trigger: LoopTrigger = serde_json::from_value(wire.clone()).unwrap();
        assert!(
            matches!(&trigger, LoopTrigger::Workflow { team_id: Some(id), .. } if id == "legacy")
        );
        assert_eq!(serde_json::to_value(trigger).unwrap(), wire);
    }
}
