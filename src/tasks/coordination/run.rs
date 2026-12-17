//! Launch bindings live outside mutable task metadata.
use super::{CoordTaskId, NewCoordTask};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    Workflow,
    Swarm,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunTarget {
    Personal {
        parent_agent: String,
    },
    Team {
        team_id: String,
        members: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunOrigin {
    pub user: String,
    pub session: String,
    pub project: Option<String>,
    pub reply_to: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSpec {
    pub kind: RunKind,
    pub target: RunTarget,
    pub origin: RunOrigin,
    pub request_id: String,
    pub authorization_digest: String,
    pub snapshot: serde_json::Value,
    pub parent_run: Option<String>,
    pub parent_step: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepDraft {
    pub step_id: String,
    pub task: NewCoordTask,
    pub depends_on: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchAction {
    Prepare,
    Schedule,
    Decline,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RunReceipt {
    pub run_id: String,
    /// In draft order, independent of insertion order.
    pub task_ids: Vec<CoordTaskId>,
}
