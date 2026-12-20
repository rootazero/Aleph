//! A tool call can propose a launch. Only the authenticated parent can authorize it.
use crate::{
    error::{AlephError, Result},
    tasks::coordination::{launch::RunCommand, CoordTaskStore},
    teams::TeamStore,
};
use serde::Deserialize;
use serde_json::{json, Value};
pub const DESCRIPTION:&str="Propose dynamic collaboration for an explicit user goal. The original human must confirm. Use team_id only for a selected team.";
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    goal: String,
    team_id: Option<String>,
}
pub(crate) async fn launch(
    tasks: &dyn CoordTaskStore,
    teams: Option<&dyn TeamStore>,
    args: Value,
) -> Result<Value> {
    if args.get("control").is_some() {
        return crate::workflow::launch::control_swarm(tasks, teams, args).await;
    }
    let Arguments { goal, team_id } = serde_json::from_value(args)
        .map_err(|_| AlephError::invalid_input("Expected a Swarm goal and optional team_id"))?;
    if goal.trim().is_empty() || team_id.as_ref().is_some_and(|s| s.trim().is_empty()) {
        return Err(AlephError::invalid_input(
            "Expected a nonempty goal and team",
        ));
    }
    let command = RunCommand::Swarm {
        goal,
        team: team_id,
    };
    if let Some(room) = crate::workflow::launch::RoomTurn::current() {
        room.submit(
            tasks,
            teams.ok_or_else(|| AlephError::invalid_input("Team unavailable"))?,
            command,
            crate::workflow::launch::RoomSubmission::Preview,
        )
        .await?;
        return Ok(json!({"status":"pending"}));
    }
    if crate::workflow::launch::panel_preview() {
        return crate::workflow::launch::preview_swarm(tasks, teams, &command).await;
    }
    let receipt = crate::workflow::launch::launch_swarm(tasks, teams, command).await?;
    Ok(json!({"request_id":receipt.request_id,"run_id":receipt.run_id,"status":"started"}))
}
pub(crate) struct SwarmTool {
    pub tasks: std::sync::Arc<dyn CoordTaskStore>,
    pub teams: Option<std::sync::Arc<dyn TeamStore>>,
}
