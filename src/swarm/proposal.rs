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
    Wait,
    Summarize {
        summary: String,
        evidence: Vec<String>,
    },
}
#[derive(Debug)]
pub struct Snapshot {
    pub run_id: String,
    pub spec: RunSpec,
    pub version: u64,
    pub budget: Budget,
    pub tasks: Vec<CoordTask>,
    pub state: String,
    pub feedback: Option<String>,
}
