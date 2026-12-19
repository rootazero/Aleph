//! Scope run discovery and decisions to the authenticated originator.
use crate::{
    error::{AlephError, Result},
    gateway::{
        protocol::{JsonRpcRequest, JsonRpcResponse, INVALID_PARAMS},
        visibility,
    },
    sync_primitives::Arc,
    tasks::coordination::{
        child_run::{Control, VerifiedControl},
        launch::RunCommand,
        run::{LaunchAction, RunControl, RunKind, RunQuery, RunRecord, RunSpec, RunTarget},
        CoordTaskStore,
    },
    teams::TeamStore,
    workflow::launch::RoomTurn,
};
use serde_json::{json, Value};

fn denied() -> AlephError {
    AlephError::invalid_input("Operation unavailable for this caller or run")
}

pub(crate) async fn admitted<T>(
    sources: &[&str],
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let Some(host) = crate::capability::projection_host::projection_host() else {
        #[cfg(test)]
        return work.await;
        #[cfg(not(test))]
        return Err(denied());
    };
    let guard = crate::capability::collaboration::CallGuard::acquire(
        &host.facade(),
        sources.iter().copied(),
    )
    .map_err(|_| denied())?;
    guard.run(work).await.map_err(|_| denied())?
}

pub(crate) async fn command(
    request: &JsonRpcRequest,
    params: &super::teams::ChatSendParams,
    teams: &dyn TeamStore,
    tasks: Option<&dyn CoordTaskStore>,
    sessions: &dyn crate::gateway::session_store::SessionStore,
) -> Result<Option<Value>> {
    let Some(command) = crate::tasks::coordination::launch::parse_run_command(&params.message)?
    else {
        return Ok(None);
    };
    let source = match command {
        RunCommand::Workflow { .. } => "workflow",
        _ => "swarm",
    };
    let message = params
        .request_id
        .clone()
        .or_else(|| {
            request
                .id
                .as_ref()
                .filter(|v| v.is_number() || v.is_string())
                .map(|id| format!("rpc:{id}"))
        })
        .ok_or_else(denied)?;
    let turn = RoomTurn {
        team: params.team_id.clone(),
        speaker: visibility::ambient_actor().ok_or_else(denied)?,
        message,
    };
    let tasks = tasks.ok_or_else(denied)?;
    let data = admitted(&[source, "tasks", "teams"], async {
        if let RunCommand::Control { id, team, action } = command {
            if team.as_ref().is_some_and(|other| other != &turn.team) {
                return Err(denied());
            }
            let mut params = json!({"team_id":turn.team,"run_id":id,"request_id":turn.message});
            let method = match action {
                Control::Status => "swarm.status",
                Control::Approve(token) => {
                    params["action"] = json!("approve");
                    params["token"] = json!(token);
                    "swarm.control"
                }
                Control::Decline(token) => {
                    params["action"] = json!("decline");
                    params["token"] = json!(token);
                    "swarm.control"
                }
                Control::Budget(decision) => {
                    params["action"] = json!("budget");
                    params["decision"] = json!(decision);
                    "swarm.control"
                }
            };
            let result = execute(method, &params, teams, tasks, sessions, None).await?;
            Ok(json!({"kind":"swarm","run_id":id,"request_id":turn.message,"result":result}))
        } else {
            turn.submit(tasks, teams, command, true, None).await
        }
    })
    .await?;
    Ok(Some(json!({"run_id":null,"orchestration":data})))
}

pub async fn handle(
    request: JsonRpcRequest,
    teams: Arc<dyn TeamStore>,
    tasks: Arc<dyn CoordTaskStore>,
    sessions: Arc<dyn crate::gateway::session_store::SessionStore>,
    roles: Arc<Option<Arc<crate::agents::AgentRegistry>>>,
) -> JsonRpcResponse {
    let params = request.params.unwrap_or_else(|| json!({}));
    match execute(
        &request.method,
        &params,
        teams.as_ref(),
        tasks.as_ref(),
        sessions.as_ref(),
        roles.as_ref().as_deref(),
    )
    .await
    {
        Ok(result) => JsonRpcResponse::success(request.id, result),
        Err(error) => JsonRpcResponse::error(request.id, INVALID_PARAMS, error.to_string()),
    }
}

fn root_spec<'a>(records: &'a [RunRecord], mut spec: &'a RunSpec) -> Option<&'a RunSpec> {
    for _ in 0..=records.len() {
        let Some(parent) = spec.parent_run.as_deref() else {
            return Some(spec);
        };
        let ancestor = &records
            .iter()
            .find(|r| r.run_id.as_deref() == Some(parent))?
            .spec;
        let same_target = match (&ancestor.target, &spec.target) {
            (RunTarget::Team { team_id: a, .. }, RunTarget::Team { team_id: b, .. }) => a == b,
            (RunTarget::Personal { parent_agent: a }, RunTarget::Personal { parent_agent: b }) => {
                a == b
            }
            _ => false,
        };
        if !same_target
            || ancestor.origin != spec.origin
            || ancestor.snapshot["access"] != spec.snapshot["access"]
        {
            return None;
        }
        spec = ancestor;
    }
    None
}

async fn execute(
    method: &str,
    p: &Value,
    teams: &dyn TeamStore,
    tasks: &dyn CoordTaskStore,
    sessions: &dyn crate::gateway::session_store::SessionStore,
    registry: Option<&crate::agents::AgentRegistry>,
) -> Result<Value> {
    let (source, op) = method.split_once('.').ok_or_else(denied)?;
    let kind = match source {
        "workflow" => RunKind::Workflow,
        "swarm" => RunKind::Swarm,
        _ => return Err(denied()),
    };
    let user = visibility::ambient_actor().ok_or_else(denied)?;
    let team = p["team_id"].as_str();
    let _team_lease = if team.is_some() {
        tasks.admit_template().await?
    } else {
        None
    };
    let query = match op {
        "pending" => RunQuery::Pending,
        "confirm" => RunQuery::Confirmation,
        _ => RunQuery::Runs,
    };
    let records = tasks.run_records(&user, query).await?;
    let mut rows = Vec::new();
    for r in &records {
        let spec = &r.spec;
        if spec.kind != kind || spec.origin.user != user {
            continue;
        }
        if spec.parent_run.is_some()
            && !(kind == RunKind::Swarm && matches!(op, "status" | "control" | "list_runs"))
        {
            continue;
        }
        let Some(root) = root_spec(&records, spec) else {
            continue;
        };
        match &spec.target {
            RunTarget::Team { team_id, .. } if Some(team_id.as_str()) == team => {
                if !admitted(&["teams"], async {
                    Ok(teams.get_team(team_id).await?.is_some_and(|t| {
                        (root.snapshot.get("room_command").is_none()
                            || t.scope_id == spec.origin.project)
                            && visibility::owner_and_scope_visible_to(
                                t.owner_user_id.as_deref(),
                                t.scope_id.as_deref(),
                                &user,
                            )
                    }))
                })
                .await?
                {
                    continue;
                }
            }
            RunTarget::Personal { .. } if team.is_none() => {}
            _ => continue,
        }
        if root.snapshot.get("room_command").is_none()
            && crate::workflow::launch::validate_panel_origin(root, sessions)
                .await
                .is_err()
        {
            continue;
        }
        if p["session"]
            .as_str()
            .is_some_and(|s| s != spec.origin.session)
        {
            continue;
        }
        let mut row = json!({"kind":kind,"parent_run":spec.parent_run,"parent_step":spec.parent_step,"run_id":r.run_id,"request_id":spec.request_id,"team_id":team,"session":spec.origin.session,"steps":r.steps,"swarm":r.swarm,"controls":r.controls,"name":spec.snapshot["definition"]["name"],"goal":spec.snapshot["goal"]});
        match op {
            "list_runs" => rows.push(row),
            "pending" => {
                row["pending_id"] = json!(spec.authorization_digest);
                row["request"] = spec.snapshot["request"].clone();
                row["budget"] = spec.snapshot["budget"].clone();
                rows.push(row)
            }
            "confirm"
                if p["pending_id"] == spec.authorization_digest
                    && spec.snapshot["direct"] == false =>
            {
                let accepted = p["accepted"].as_bool().ok_or_else(denied)?;
                if r.run_id.is_some() {
                    return if accepted { Ok(row) } else { Err(denied()) };
                }
                if !accepted {
                    tasks.record_launch(spec, LaunchAction::Decline).await?;
                    return Ok(json!({"declined":true,"request_id":spec.request_id}));
                }
                if spec.snapshot.get("panel_command").is_some() {
                    return crate::workflow::launch::confirm_panel(tasks, teams, spec, registry)
                        .await;
                }
                let command = serde_json::from_value(spec.snapshot["room_command"].clone())
                    .map_err(|_| denied())?;
                let turn = RoomTurn {
                    team: team.ok_or_else(denied)?.into(),
                    speaker: user,
                    message: spec.request_id.clone(),
                };
                return admitted(
                    &["teams"],
                    turn.submit(tasks, teams, command, false, Some(spec)),
                )
                .await;
            }
            "status"
                if p["run_id"] == r.run_id.as_deref().unwrap_or_default()
                    || (p["run_id"].is_null() && p["request_id"] == spec.request_id) =>
            {
                return Ok(row)
            }
            "control" if p["run_id"] == r.run_id.as_deref().unwrap_or_default() => {
                let id = r.run_id.as_deref().ok_or_else(denied)?;
                let request = p["request_id"]
                    .as_str()
                    .filter(|v| !v.trim().is_empty())
                    .ok_or_else(denied)?;
                if kind == RunKind::Swarm
                    && matches!(p["action"].as_str(), Some("approve" | "decline"))
                {
                    let token = p["token"].as_str().ok_or_else(denied)?.to_owned();
                    let action = if p["action"] == "approve" {
                        Control::Approve(token)
                    } else {
                        Control::Decline(token)
                    };
                    return tasks
                        .control_swarm(&VerifiedControl {
                            origin: spec.origin.clone(),
                            access: spec.snapshot["access"].clone(),
                            request: request.into(),
                            id: id.into(),
                            action,
                        })
                        .await;
                }
                let action: RunControl = serde_json::from_value(p.clone()).map_err(|_| denied())?;
                if spec.parent_run.is_some() && !matches!(action, RunControl::Budget(_)) {
                    return Err(denied());
                }
                tasks.control_run(&user, id, request, action).await?;
                return Ok(json!({"run_id":id,"request_id":request,"action":p["action"]}));
            }
            _ => {}
        }
    }
    match op {
        "pending" => Ok(json!({"pending":rows})),
        "list_runs" => Ok(json!({"runs":rows})),
        _ => Err(denied()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::{
        caller_identity::CALLER_USER,
        session_store::{
            file_backend::{FileSessionStore, FileSessionStoreConfig},
            SessionStore,
        },
    };
    use crate::tasks::coordination::store::SqliteCoordTaskStore;
    use crate::teams::store::SqliteTeamStore;
    use crate::workflow::launch::{self, PARENT};

    #[tokio::test]
    async fn private_swarm_reconnect_confirm_and_budget_receipt() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = std::sync::Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: tmp.path().to_owned(),
                ..Default::default()
            })
            .unwrap(),
        );
        let (turn, mut parent) = launch::tests::parent("please plan", false);
        sessions.get_or_create(&turn.session_key).await.unwrap();
        let roles = parent.registry.clone().unwrap();
        parent.sessions = Some(sessions.clone());
        let user = visibility::owner_or_legacy(None).to_owned();
        let tasks = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
        tasks.migrate().await.unwrap();
        let teams = SqliteTeamStore::new(rusqlite::Connection::open_in_memory().unwrap());
        let command = RunCommand::Swarm {
            goal: "plan".into(),
            team: None,
        };
        let receipt = crate::tools::turn_context::TURN_CONTEXT
            .scope(
                turn,
                PARENT.scope(Some(parent), launch::preview_swarm(&tasks, None, &command)),
            )
            .await
            .unwrap();
        assert_eq!(receipt["status"], "pending");
        CALLER_USER.scope(Some(user),async{
            let rpc=|method:&'static str,params:Value|{let sessions=sessions.clone();let roles=roles.clone();let teams=&teams;let tasks=&tasks;async move{execute(method,&params,teams,tasks,sessions.as_ref(),Some(&roles)).await.unwrap()}};
            let list=rpc("swarm.pending",json!({})).await;
            let pending=&list["pending"][0];
            assert_eq!(pending["request_id"],receipt["request_id"]);
            let confirmed=rpc("swarm.confirm",json!({"pending_id":pending["pending_id"],"accepted":true})).await;
            let id=confirmed["run_id"].as_str().unwrap();
            tasks.wait_for_budget(id,None).await.unwrap();
            let status=rpc("swarm.status",json!({"request_id":receipt["request_id"]})).await;
            let before=status["swarm"]["rounds_left"].as_u64().unwrap();
            for _ in 0..2 {
                rpc("swarm.control",json!({"run_id":id,"request_id":"increase","action":"budget","decision":{"Increase":{"rounds":1,"dispatches":0}}})).await;
            }
            let status=rpc("swarm.status",json!({"run_id":id})).await;
            assert_eq!(status["swarm"]["rounds_left"],before+1);
            assert_eq!(status["controls"].as_array().unwrap().len(),1);
        }).await;
    }
}
