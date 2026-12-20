//! Launch bindings live outside mutable task metadata.
pub use super::child_run::BudgetDecision;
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
    pub request_id: String,
    pub run_id: String,
    /// In draft order, independent of insertion order.
    pub task_ids: Vec<CoordTaskId>,
}

/// Private scheduler selection and user-visible queries have separate access rules.
pub enum TaskSelection {
    Scheduler,
    Visible {
        teams: Option<Vec<String>>,
        legacy_unowned: bool,
    },
}

impl RunSpec {
    pub(crate) fn personal_access(&self) -> bool {
        use crate::scope::{current_scope, ScopeId};
        use crate::tools::turn_context::{current_agent_id, current_session_key};
        let RunTarget::Personal { parent_agent } = &self.target else {
            return false;
        };
        let Some(scope) = current_scope() else {
            return false;
        };
        crate::gateway::visibility::ambient_principal().as_ref() == Some(&self.origin.user)
            && current_session_key().as_ref() == Some(&self.origin.session)
            && current_agent_id().as_ref() == Some(parent_agent)
            && match (&scope.scope, &self.origin.project) {
                (ScopeId::Project(id), Some(project)) => {
                    id == project && crate::projects::roster::is_member(id, &self.origin.user)
                }
                (ScopeId::Personal(id), None) => id == &self.origin.user,
                _ => false,
            }
    }
}

/// Only graph materialization can supply workflow identity and routing.
pub(crate) fn reserves_run_fields(metadata: &serde_json::Value) -> bool {
    metadata.as_object().is_some_and(|object| {
        object.keys().any(|key| {
            key == "workflow"
                || key.starts_with("workflow_")
                || key == "swarm"
                || key.starts_with("swarm_")
        })
    })
}

#[derive(Debug, Clone)]
pub enum RunQuery {
    SessionRuns(String),
    SessionPending(String),
    Runs,
    Run(String),
    Request(String),
    Pending,
    Confirmation(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", tag = "action", content = "decision")]
pub enum RunControl {
    Pause,
    Resume,
    Cancel,
    RetryFailed,
    Budget(BudgetDecision),
}

pub struct RunRecord {
    pub can_pause: bool,
    pub can_resume: bool,
    pub run_id: Option<String>,
    pub spec: RunSpec,
    pub steps: Vec<serde_json::Value>,
    pub swarm: Option<serde_json::Value>,
    pub controls: Vec<serde_json::Value>,
}
