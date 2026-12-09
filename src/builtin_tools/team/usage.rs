//! `team_usage` adapts the shared team report to the callable team tool.

use async_trait::async_trait;
use tracing::info;

use crate::builtin_tools::acting_agent::acting_agent_id;
use crate::error::Result;
use crate::resilience::StateDatabase;
use crate::sync_primitives::Arc;
use crate::teams::usage::{report_team_usage, TeamUsageVisibility};
use crate::teams::TeamStore;
use crate::tools::AlephTool;

pub use aleph_protocol::team_usage::{
    TeamUsageQuery as TeamUsageArgs, TeamUsageReport as TeamUsageOutput, UsageTotal,
};

#[derive(Clone)]
pub struct TeamUsageTool {
    team_store: Arc<dyn TeamStore>,
    state_db: Arc<StateDatabase>,
    visibility: Option<TeamUsageVisibility>,
    /// Injected by `ExecutionEngine` before each call.
    pub current_agent_id: String,
}

impl TeamUsageTool {
    pub fn new(
        team_store: Arc<dyn TeamStore>,
        state_db: Arc<StateDatabase>,
        current_agent_id: impl Into<String>,
    ) -> Self {
        Self {
            team_store,
            state_db,
            visibility: None,
            current_agent_id: current_agent_id.into(),
        }
    }

    pub(crate) fn with_visibility(mut self, visibility: Option<TeamUsageVisibility>) -> Self {
        self.visibility = visibility;
        self
    }
}

#[async_trait]
impl AlephTool for TeamUsageTool {
    const NAME: &'static str = "team_usage";
    const DESCRIPTION: &'static str = "Get provider token usage for a team. The default \
        member_history mode summarizes the current roster's historical usage. Use team_runs \
        to report authorized team runs by provider and model, with known USD subtotals and \
        pricing coverage. since and until are inclusive Unix seconds. Omit them for all retained history.";

    type Args = TeamUsageArgs;
    type Output = TeamUsageOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        let actor = acting_agent_id(&self.current_agent_id);
        info!(team_id = %args.team_id, mode = ?args.mode, caller = %actor, "team_usage: dispatch");
        super::require_team_auth(&*self.team_store, &args.team_id, &actor).await?;
        report_team_usage(
            &args,
            &*self.team_store,
            &self.state_db,
            self.visibility.as_ref(),
        )
        .await
    }
}
