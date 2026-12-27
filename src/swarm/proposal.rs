use super::Budget;
use crate::tasks::coordination::{run::RunSpec, CoordTask};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub id: String,
    pub version: u64,
    pub changes: Vec<Change>,
    pub reason: String,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Add {
        step: String,
        owner: String,
        task: String,
        deliverable: String,
        #[serde(default)]
        depends_on: Vec<String>,
    },
    Modify {
        step: String,
        owner: String,
        task: String,
        deliverable: String,
        #[serde(default)]
        depends_on: Vec<String>,
    },
    Withdraw {
        step: String,
    },
    Clarify {
        step: String,
        question: String,
    },
    Workflow {
        step: String,
        name: String,
        input: String,
    },
    Wait,
    Resolve {
        step: String,
        replacement: String,
    },
    Finish {
        outcome: Outcome,
        summary: String,
        gaps: Vec<String>,
    },
    Summarize {
        summary: String,
        evidence: Vec<String>,
    },
}
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Partial,
    Failed,
    Cancelled,
}
impl Outcome {
    pub(crate) fn state(self) -> &'static str {
        match self {
            Self::Partial => "partial",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}
impl Proposal {
    pub(crate) fn delivery(&self) -> Option<String> {
        self.changes.iter().find_map(|change| match change {
            Change::Summarize { summary, .. } => Some(summary.clone()),
            Change::Finish {
                outcome,
                summary,
                gaps,
            } => Some(format!(
                "{} · {} · 缺项 {}",
                outcome.state(),
                summary,
                gaps.join("、")
            )),
            _ => None,
        })
    }
}
#[derive(Debug)]
pub struct Snapshot {
    pub(crate) model_binding: Option<(String, String)>,
    pub(crate) interruptions: u32,
    pub(crate) decision_started_at: Option<u64>,
    pub run_id: String,
    pub spec: RunSpec,
    pub version: u64,
    pub budget: Budget,
    pub tasks: Vec<CoordTask>,
    pub state: String,
    pub feedback: Option<String>,
}
