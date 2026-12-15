//! Immutable provenance. Neither the execution role nor task metadata grants access.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskScope {
    Session {
        root: String,
    },
    Workflow {
        root: String,
        run: String,
        step: String,
    },
    Team {
        team: String,
    },
    /// Legacy records without a trusted session key remain diagnostic only.
    #[default]
    Unattributed,
}

impl TaskScope {
    pub(super) fn legacy(team_id: Option<&str>) -> Self {
        match team_id.filter(|id| !id.trim().is_empty()) {
            Some(team) => Self::Team { team: team.into() },
            None => Self::Unattributed,
        }
    }

    pub(super) fn valid_for(&self, team_id: Option<&str>) -> bool {
        let present = |s: &String| !s.trim().is_empty();
        match self {
            Self::Team { team } => present(team) && team_id == Some(team.as_str()),
            Self::Session { root } => team_id.is_none() && present(root),
            Self::Workflow { root, run, step } => {
                team_id.is_none() && present(root) && present(run) && present(step)
            }
            Self::Unattributed => team_id.is_none(),
        }
    }

    pub(super) fn columns(&self) -> (Option<&str>, Option<&str>, Option<&str>) {
        match self {
            Self::Session { root } => (Some(root), None, None),
            Self::Workflow { root, run, step } => (Some(root), Some(run), Some(step)),
            Self::Team { .. } | Self::Unattributed => (None, None, None),
        }
    }
}
