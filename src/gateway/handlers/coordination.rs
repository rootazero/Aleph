//! Scope run discovery and decisions to the authenticated originator.
mod answer;
pub use answer::{workflow_answer, ChatOrigin};

use crate::{
    error::{AlephError, Result},
    gateway::{
        protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS},
        visibility,
    },
    sync_primitives::Arc,
    tasks::coordination::{
        child_run::{Control, VerifiedControl},
        launch::RunCommand,
        run::{LaunchAction, RunControl, RunKind, RunQuery, RunRecord, RunSpec, RunTarget},
        CoordTaskStatus, CoordTaskStore, ReviewerKind, TaskReviewDecision, TaskReviewVerdict,
    },
    teams::TeamStore,
    workflow::launch::{RoomSubmission, RoomTurn},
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
                .map(|id| {
                    let scope = crate::gateway::caller_identity::ROOM_REQUEST_SCOPE
                        .try_with(|scope| *scope)
                        .unwrap_or_else(|_| uuid::Uuid::new_v4());
                    format!("rpc:{scope}:{id}")
                })
        })
        .ok_or_else(denied)?;
    let turn = RoomTurn {
        team: params.team_id.clone(),
        speaker: visibility::ambient_principal().ok_or_else(denied)?,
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
            turn.submit(tasks, teams, command, RoomSubmission::Direct(sessions))
                .await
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
        // A failed snapshot read cannot establish that a pending answer was revoked.
        Err(AlephError::ConfigError { .. }) if request.method == "workflow.list_runs" => {
            JsonRpcResponse::error(request.id, INTERNAL_ERROR, "Workflow snapshot unavailable")
        }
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

fn preview(spec: &RunSpec) -> Value {
    let mut actors = Vec::new();
    let mut reviews = Vec::new();
    let mut composition = Vec::new();
    if spec.kind == RunKind::Swarm {
        composition.push("Workflow".to_owned());
        reviews.push("workflow_proposal".to_owned());
        match &spec.target {
            RunTarget::Team { members, .. } => actors.extend(members.keys().cloned()),
            RunTarget::Personal { .. } => {
                if let Some(roles) = spec.snapshot["roles"].as_object() {
                    actors.extend(roles.keys().cloned());
                }
            }
        }
    }
    for step in spec.snapshot["definition"]["steps"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let Some(id) = step["id"].as_str() else {
            continue;
        };
        if let Some(budget) = step["kind"].get("swarm") {
            composition.push(format!(
                "{id} → Swarm ({}/{})",
                budget["rounds"], budget["dispatches"]
            ));
        } else if let Some(agent) = step["agent"].as_str().filter(|agent| !agent.is_empty()) {
            actors.push(format!("{id} → {agent}"));
        }
        if step["kind"] == "clarify" || step["review"] == true || step["require_grounding"] == true
        {
            reviews.push(id.to_owned());
        }
    }
    json!({"destination": if spec.snapshot.get("room_command").is_some() { "team_chat" } else { "origin_session" },
           "completion": if spec.kind == RunKind::Swarm { "summary" } else { "steps" },
           "actors":actors,"reviews":reviews,"composition":composition})
}

async fn personal_review(
    tasks: &dyn CoordTaskStore,
    row: &mut Value,
    p: &Value,
    user: &str,
    decide: bool,
) -> Result<bool> {
    use crate::builtin_tools::team::task_review::GroundingEvidence;
    let Some(steps) = row["steps"].as_array_mut() else {
        return Ok(false);
    };
    for step in steps {
        if step["status"] != "waiting_review" || (decide && step["task_id"] != p["task_id"]) {
            continue;
        }
        let id = step["task_id"].as_str().ok_or_else(denied)?.to_owned();
        let Some(task) = tasks.get_task(&id).await? else {
            continue;
        };
        if task.team_id.is_some()
            || task.status != CoordTaskStatus::WaitingReview
            || step["result"] != json!(task.result)
        {
            continue;
        }
        let Some(target) = tasks.read_review_target(&task).await? else {
            continue;
        };
        let grounded = crate::tasks::coordination::acceptance::require_grounding(&task.metadata);
        if !decide {
            step["review_id"] = json!(target.attempt_id());
            step["require_grounding"] = json!(grounded);
            continue;
        }
        if p["review_id"] != target.attempt_id() {
            return Err(denied());
        }
        let approve = p["action"] == "approve_step";
        let evidence = if approve && (grounded || !p["grounding"].is_null()) {
            let evidence: GroundingEvidence =
                serde_json::from_value(p["grounding"].clone()).map_err(|_| denied())?;
            evidence.validate().map_err(AlephError::invalid_input)?;
            Some(evidence.audit_comment())
        } else {
            None
        };
        let verdict = if approve {
            TaskReviewVerdict::Approve
        } else {
            TaskReviewVerdict::Fail {
                replacement_result: None,
            }
        };
        tasks
            .review_task_attempt(
                target,
                TaskReviewDecision {
                    verdict,
                    reviewer_kind: ReviewerKind::User,
                    reviewer_id: Some(user.to_owned()),
                },
            )
            .await?
            .require_applied()?;
        if let Some(comment) = evidence {
            tasks.add_task_comment(&id, user, &comment).await?;
        }
        return Ok(true);
    }
    Ok(false)
}

async fn execute(
    method: &str,
    p: &Value,
    teams: &dyn TeamStore,
    tasks: &dyn CoordTaskStore,
    sessions: &dyn crate::gateway::session_store::SessionStore,
    registry: Option<&crate::agents::AgentRegistry>,
) -> Result<Value> {
    let mut result = execute_one(method, p, teams, tasks, sessions, registry).await?;
    if p["include_pending"] == true
        && p["session"].as_str().is_some_and(|s| !s.is_empty())
        && p["team_id"].is_null()
        && p["include_teams"] != true
    {
        let pending_method = match method {
            "workflow.list_runs" => "workflow.pending",
            "swarm.list_runs" => "swarm.pending",
            _ => return Ok(result),
        };
        // Use the same visibility checks as a standalone read. Omission lets
        // the client retry pending independently without losing a valid list.
        if let Ok(mut pending) =
            execute_one(pending_method, p, teams, tasks, sessions, registry).await
        {
            result["pending"] = pending["pending"].take();
        }
    }
    Ok(result)
}

async fn execute_one(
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
    let user = visibility::ambient_principal().ok_or_else(denied)?;
    let team = p["team_id"].as_str();
    let session = p["session"].as_str();
    let include_teams = p["include_teams"] == true && matches!(op, "pending" | "list_runs");
    if include_teams && (team.is_some() || session.is_none_or(str::is_empty)) {
        return Err(denied());
    }
    let _team_lease = if team.is_some() || include_teams {
        tasks.admit_template().await?
    } else {
        None
    };
    let query = match op {
        "pending" => session.map_or(RunQuery::Pending, |s| RunQuery::SessionPending(s.into())),
        "list_runs" => session.map_or(RunQuery::Runs, |s| RunQuery::SessionRuns(s.into())),
        "confirm" => RunQuery::Confirmation(p["pending_id"].as_str().ok_or_else(denied)?.into()),
        "status" if p["run_id"].is_null() => {
            RunQuery::Request(p["request_id"].as_str().ok_or_else(denied)?.into())
        }
        "status" | "control" => RunQuery::Run(p["run_id"].as_str().ok_or_else(denied)?.into()),
        _ => RunQuery::Runs,
    };
    let records = tasks.run_records(&user, query).await?;
    let mut rows = Vec::new();
    let mut questions = std::collections::HashMap::new();
    for r in &records {
        let spec = &r.spec;
        if spec.kind != kind || spec.origin.user != user {
            continue;
        }
        if spec.parent_run.is_some() && !matches!(op, "status" | "control" | "list_runs") {
            continue;
        }
        let Some(root) = root_spec(&records, spec) else {
            continue;
        };
        let team = if include_teams {
            // The aggregate is private-session only. Reuse the single-target checks below.
            if root.snapshot.get("room_command").is_some() {
                continue;
            }
            match &spec.target {
                RunTarget::Team { team_id, .. } => Some(team_id.as_str()),
                RunTarget::Personal { .. } => None,
            }
        } else {
            team
        };
        match &spec.target {
            RunTarget::Team { team_id, .. } if Some(team_id.as_str()) == team => {
                if !admitted(&["teams"], async {
                    Ok(teams.get_team(team_id).await?.is_some_and(|t| {
                        t.status == crate::teams::TeamStatus::Active
                            && (root.snapshot.get("room_command").is_none()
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
        let mut row = json!({"kind":kind,"can_pause":r.can_pause,"can_resume":r.can_resume,"parent_run":spec.parent_run,"parent_step":spec.parent_step,"run_id":r.run_id,"request_id":spec.request_id,"team_id":team,"session":spec.origin.session,"steps":r.steps,"swarm":r.swarm,"controls":r.controls,"name":spec.snapshot["definition"]["name"],"goal":spec.snapshot["goal"]});
        // A control receipt identifies the decision, never its authorization material.
        if let Some(controls) = row["controls"].as_array_mut() {
            for receipt in controls {
                for action in ["Approve", "Decline"] {
                    if receipt["action"].get(action).is_some() {
                        receipt["action"] = json!(action.to_ascii_lowercase());
                    }
                }
            }
        }
        let room = root.snapshot.get("room_command").is_some();
        let mut scoped = (room || p["session"] == spec.origin.session)
            && root.snapshot["access"]["role"]
                == json!(crate::gateway::caller_identity::current_caller_role());
        // bind_child requires the approved Swarm grant. Only its original personal
        // session can inspect and review the resulting Workflow attempts.
        let child_workflow = kind == RunKind::Workflow && spec.parent_run.is_some();
        if child_workflow && (!scoped || team.is_some() || room) {
            continue;
        }
        if let Some(team_id) = team.filter(|_| scoped && row["swarm"]["state"] == "approval") {
            scoped = admitted(&["teams"], async {
                let team = teams.get_team(team_id).await?.ok_or_else(denied)?;
                let mut members = teams.get_members(team_id).await?;
                members.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
                Ok(root.snapshot["access"]["roster"]
                    == crate::tasks::coordination::launch::digest(json!([team, members])))
            })
            .await?;
        }
        if let Some(swarm) = row["swarm"].as_object_mut() {
            let proposal = swarm.remove("proposal");
            if scoped {
                row["proposal"] = proposal.unwrap_or_default();
            }
        }
        if scoped
            && kind == RunKind::Workflow
            && !child_workflow
            && matches!(op, "list_runs" | "status")
        {
            for step in row["steps"].as_array_mut().into_iter().flatten() {
                if step["status"] != "paused"
                    || step["owner"] != crate::workflow::clarify::CLARIFY_OWNER
                {
                    continue;
                }
                // The answer route also requires a published notice for this exact run and task.
                let session = spec.origin.session.as_str();
                if !questions.contains_key(session) {
                    questions.insert(
                        session,
                        tasks.workflow_questions(&user, session, None).await?,
                    );
                }
                let Some((_, task)) = questions[session].iter().find(|(_, task)| {
                    step["task_id"] == task.id
                        && task.metadata["workflow_run_id"].as_str() == r.run_id.as_deref()
                }) else {
                    continue;
                };
                if let Some(meta) = answer::delivered_question(task, &user, session) {
                    if answer::authorized(spec, task, team.filter(|_| room), teams, sessions)
                        .await
                        .is_ok()
                    {
                        step["clarification"] =
                            json!({"question":meta.question,"choices":meta.choices,"room":room});
                    }
                }
            }
        }
        if scoped && team.is_none() && matches!(op, "list_runs" | "status") {
            personal_review(tasks, &mut row, p, &user, false).await?;
        }
        match op {
            "list_runs" => rows.push(row),
            "pending" => {
                row["preview"] = preview(spec);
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
                    turn.submit(
                        tasks,
                        teams,
                        command,
                        RoomSubmission::Confirm(sessions, spec),
                    ),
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
                if matches!(p["action"].as_str(), Some("approve_step" | "reject_step")) {
                    if !scoped
                        || team.is_some()
                        || !personal_review(tasks, &mut row, p, &user, true).await?
                    {
                        return Err(denied());
                    }
                    return Ok(json!({"run_id":id,"request_id":request,"action":p["action"]}));
                }
                if kind == RunKind::Swarm
                    && matches!(p["action"].as_str(), Some("approve" | "decline"))
                {
                    if !scoped {
                        return Err(denied());
                    }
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
                if spec.parent_run.is_some()
                    && !(kind == RunKind::Swarm && matches!(action, RunControl::Budget(_)))
                {
                    return Err(denied());
                }
                tasks.control_run(&user, id, request, action).await?;
                return Ok(json!({"run_id":id,"request_id":request,"action":p["action"]}));
            }
            _ => {}
        }
    }
    match op {
        "pending" if include_teams => Ok(json!({"pending":rows,"includes_teams":true})),
        "list_runs" if include_teams => Ok(json!({"runs":rows,"includes_teams":true})),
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
    async fn coordination_cannot_use_a_turn_agent_as_a_person() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: tmp.path().to_owned(),
            ..Default::default()
        })
        .unwrap();
        let teams = SqliteTeamStore::new(rusqlite::Connection::open_in_memory().unwrap());
        let tasks = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
        tasks.migrate().await.unwrap();
        let (turn, _) = launch::tests::parent("list", false);
        crate::tools::turn_context::TURN_CONTEXT
            .scope(turn, async {
                assert!(visibility::ambient_principal().is_none());
                assert!(execute(
                    "workflow.list_runs",
                    &json!({}),
                    &teams,
                    &tasks,
                    &sessions,
                    None
                )
                .await
                .is_err());
            })
            .await;
    }

    #[tokio::test]
    async fn only_unaddressed_chat_can_fall_through_when_no_question_matches() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: tmp.path().to_owned(),
            ..Default::default()
        })
        .unwrap();
        let teams = SqliteTeamStore::new(rusqlite::Connection::open_in_memory().unwrap());
        let tasks = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
        tasks.migrate().await.unwrap();
        CALLER_USER
            .scope(Some("u-test".into()), async {
                for text in ["/swarm compare", "keep going"] {
                    let send = async |params: Value| {
                        workflow_answer(false, &params, text, "s1", None, &teams, &tasks, &sessions)
                            .await
                    };
                    assert!(send(json!({})).await.unwrap().is_none());
                    assert!(send(json!({"reply_to_task_id":"missing"})).await.is_err());
                }
            })
            .await;
    }

    #[tokio::test]
    async fn workflow_list_runs_distinguishes_storage_failure_from_denial() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: tmp.path().to_owned(),
                ..Default::default()
            })
            .unwrap(),
        );
        let teams = Arc::new(SqliteTeamStore::new(
            rusqlite::Connection::open_in_memory().unwrap(),
        ));
        // Without migrations the actual run_records query cannot prepare its SELECT.
        let tasks = Arc::new(SqliteCoordTaskStore::new(
            rusqlite::Connection::open_in_memory().unwrap(),
        ));
        let rpc = |method: &str| {
            handle(
                JsonRpcRequest::new(method, None, Some(json!(1))),
                teams.clone(),
                tasks.clone(),
                sessions.clone(),
                Arc::new(None),
            )
        };
        CALLER_USER
            .scope(Some(visibility::owner_or_legacy(None).to_owned()), async {
                assert_eq!(
                    rpc("workflow.list_runs").await.error.unwrap().code,
                    INTERNAL_ERROR
                );
                assert_eq!(
                    rpc("workflow.control").await.error.unwrap().code,
                    INVALID_PARAMS
                );
                tasks.migrate().await.unwrap();
                for kind in ["workflow", "swarm"] {
                    let response = handle(
                        JsonRpcRequest::new(
                            &format!("{kind}.list_runs"),
                            Some(json!({"session":"s1","include_pending":true})),
                            Some(json!(2)),
                        ),
                        teams.clone(),
                        tasks.clone(),
                        sessions.clone(),
                        Arc::new(None),
                    )
                    .await;
                    assert_eq!(response.result.unwrap(), json!({"runs":[],"pending":[]}));
                }
                assert_eq!(
                    rpc("workflow.list_runs").await.result.unwrap(),
                    json!({"runs":[]})
                );
                assert_eq!(
                    rpc("workflow.control").await.error.unwrap().code,
                    INVALID_PARAMS
                );
            })
            .await;
    }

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
            let combined = rpc("swarm.list_runs", json!({"session":pending["session"],"include_pending":true})).await;
            assert_eq!(combined["pending"], list["pending"]);
            let other = rpc("swarm.list_runs", json!({"session":"other","include_pending":true})).await;
            assert_eq!(other["pending"], json!([]));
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
    #[tokio::test]
    async fn panel_review_requires_live_origin_and_pinned_attempt() {
        use crate::tasks::coordination::{CoordTaskStatus, NewCoordTask, Priority, TaskRunStatus};
        let tmp = tempfile::tempdir().unwrap();
        let sessions = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: tmp.path().to_owned(),
                ..Default::default()
            })
            .unwrap(),
        );
        let (turn, mut parent) = launch::tests::parent("please plan", false);
        let key = turn.session_key.clone();
        sessions.get_or_create(&key).await.unwrap();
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
        crate::tools::turn_context::TURN_CONTEXT
            .scope(
                turn,
                PARENT.scope(Some(parent), launch::preview_swarm(&tasks, None, &command)),
            )
            .await
            .unwrap();
        CALLER_USER.scope(Some(user),async {
            let rpc = |method: &'static str, params: Value| {
                let (teams, tasks, sessions, roles) = (&teams, &tasks, sessions.clone(), roles.clone());
                async move { execute(method,&params,teams,tasks,sessions.as_ref(),Some(&roles)).await }
            };
            let session = key.to_key_string();
            let list = rpc("swarm.pending",json!({"session":session})).await.unwrap();
            let pending = &list["pending"][0];
            let confirmed = rpc("swarm.confirm",json!({"session":session,"pending_id":pending["pending_id"],"accepted":true})).await.unwrap();
            let id = confirmed["run_id"].as_str().unwrap();
            let task = tasks.create_task(NewCoordTask { team_id:None,subject:"review".into(),description:String::new(),owner:Some("worker".into()),priority:Priority::Normal,blocked_by:vec![],metadata:json!({}) }).await.unwrap();
            let attempt = tasks.start_task_run(&task.id,"worker").await.unwrap();
            tasks.finish_task_run(&attempt,TaskRunStatus::Completed,Some("verified".into()),None).await.unwrap();
            let db = tasks.connection_handle();
            {
                let sql = db.lock().await;
                sql.execute("UPDATE coord_tasks SET status='waiting_review',result='verified' WHERE id=?1",[&task.id]).unwrap();
                sql.execute("INSERT INTO coord_run_steps(run_id,step_id,position,task_id) VALUES(?1,'draft',0,?2)",rusqlite::params![id,task.id]).unwrap();
                sql.execute("INSERT INTO coord_children(parent,step,spec,state) VALUES(?1,'next',?2,'approval')",rusqlite::params![id,json!({"authorization_digest":"issued","snapshot":{"manifest":{"name":"weekly"},"input":"notes"}}).to_string()]).unwrap();
                sql.execute("UPDATE coord_swarm SET state='approval',feedback='{}' WHERE run_id=?1",[id]).unwrap();
            }
            let scope = json!({"session":session,"run_id":id});
            let row = rpc("swarm.status",scope.clone()).await.unwrap();
            assert_eq!(row["steps"][0]["review_id"],attempt);
            assert_eq!(row["proposal"]["token"],"issued");
            let unscoped = rpc("swarm.status", json!({"run_id":id})).await.unwrap();
            assert!(unscoped["proposal"].is_null() && unscoped["steps"][0]["review_id"].is_null());
            assert!(unscoped["swarm"]["feedback"].is_null());
            assert_eq!(pending["preview"]["destination"],"origin_session");
            assert!(pending["preview"]["completion"].is_string());
            let mut review=json!({"run_id":id,"request_id":"decision","action":"approve_step","session":session,"task_id":task.id,"review_id":"stale"});
            assert!(rpc("swarm.control",review.clone()).await.is_err());
            review["review_id"]=json!(attempt);
            assert!(CALLER_USER.scope(Some("other".into()),rpc("swarm.control",review.clone())).await.is_err());
            rpc("swarm.control",review).await.unwrap();
            assert_eq!(tasks.get_task(&task.id).await.unwrap().unwrap().status,CoordTaskStatus::Completed);
            let mut action=json!({"run_id":id,"request_id":"approve","action":"approve","session":"wrong","token":"issued"});
            assert!(rpc("swarm.control",action.clone()).await.is_err());
            action["session"]=json!(session);
            rpc("swarm.control",action.clone()).await.unwrap();
            let approved = rpc("swarm.status",scope.clone()).await.unwrap();
            assert_eq!(approved["swarm"]["state"],"approved");
            assert!(!approved.to_string().contains("issued"));
            sessions.delete_session(&key).await.unwrap();
            assert!(rpc("swarm.status",scope).await.is_err());
            assert!(rpc("swarm.control",action).await.is_err());
        }).await;
    }

    #[tokio::test]
    async fn panel_reviews_approved_personal_swarm_child_workflow() {
        use crate::swarm::{Change, Proposal};
        use crate::tasks::coordination::{
            CoordTaskUpdate, ScheduledClaim, ScheduledRunOutcome, SettlementDisposition,
            TaskRunStatus,
        };
        use crate::workflow::{store::save_at, WorkflowDef, WorkflowManifest};
        let tmp = tempfile::tempdir().unwrap();
        let sessions = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: tmp.path().to_owned(),
                ..Default::default()
            })
            .unwrap(),
        );
        let (turn, mut parent) = launch::tests::parent("please plan", false);
        let key = turn.session_key.clone();
        sessions.get_or_create(&key).await.unwrap();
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
        crate::tools::turn_context::TURN_CONTEXT
            .scope(
                turn,
                PARENT.scope(Some(parent), launch::preview_swarm(&tasks, None, &command)),
            )
            .await
            .unwrap();
        CALLER_USER
            .scope(Some(user), async {
                let rpc = |method: &'static str, params: Value| {
                    let (teams, tasks, sessions, roles) =
                        (&teams, &tasks, sessions.clone(), roles.clone());
                    async move {
                        execute(
                            method,
                            &params,
                            teams,
                            tasks,
                            sessions.as_ref(),
                            Some(&roles),
                        )
                        .await
                    }
                };
                let session = key.to_key_string();
                let list = rpc("swarm.pending", json!({"session":session}))
                    .await
                    .unwrap();
                let pending = &list["pending"][0];
                let confirmed = rpc(
                    "swarm.confirm",
                    json!({"session":session,"pending_id":pending["pending_id"],"accepted":true}),
                )
                .await
                .unwrap();
                let id = confirmed["run_id"].as_str().unwrap();
                let snapshot = tasks.next_decision().await.unwrap().unwrap();
                let role = snapshot.spec.snapshot["roles"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .next()
                    .unwrap();
                let definition: WorkflowDef = serde_json::from_value(json!({
                    "name":"nested", "binding":"roles", "steps":[{
                        "id":"draft", "agent":role, "prompt":"draft {input}", "review":true
                    }]
                }))
                .unwrap();
                save_at(tmp.path(), &WorkflowManifest::from_def(&definition)).unwrap();
                tasks
                    .apply_proposal_at(
                        id,
                        Proposal {
                            id: "propose".into(),
                            version: snapshot.version,
                            reason: "review a draft".into(),
                            changes: vec![Change::Workflow {
                                step: "write".into(),
                                name: "nested".into(),
                                input: "notes".into(),
                            }],
                        },
                        tmp.path(),
                    )
                    .await
                    .unwrap();
                let parent = rpc("swarm.status", json!({"session":session,"run_id":id}))
                    .await
                    .unwrap();
                rpc(
                    "swarm.control",
                    json!({"session":session,"run_id":id,"request_id":"accept",
                "action":"approve","token":parent["proposal"]["token"]}),
                )
                .await
                .unwrap();
                tasks.advance_children(true).await.unwrap();
                let child = tasks
                    .run_records(&snapshot.spec.origin.user, RunQuery::Runs)
                    .await
                    .unwrap()
                    .into_iter()
                    .find(|record| record.spec.parent_run.as_deref() == Some(id))
                    .unwrap();
                let child_id = child.run_id.unwrap();
                let task = tasks
                    .get_task(child.steps[0]["task_id"].as_str().unwrap())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = tasks
                    .claim_scheduled_task(&task, ScheduledClaim::Run)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    tasks
                        .settle_scheduled_run(
                            &claim,
                            ScheduledRunOutcome {
                                status: TaskRunStatus::Completed,
                                summary: Some("draft output".into()),
                                error: None,
                                update: CoordTaskUpdate {
                                    status: Some(CoordTaskStatus::WaitingReview),
                                    result: Some("draft output".into()),
                                    ..Default::default()
                                },
                            }
                        )
                        .await
                        .unwrap(),
                    SettlementDisposition::Applied
                );
                let list = rpc("workflow.list_runs", json!({"session":session}))
                    .await
                    .unwrap();
                let all = rpc(
                    "workflow.list_runs",
                    json!({"session":session,"include_teams":true}),
                )
                .await
                .unwrap();
                assert_eq!(all["includes_teams"], true);
                assert_eq!(all["runs"], list["runs"]);
                assert_eq!(
                    rpc(
                        "workflow.list_runs",
                        json!({"session":"other","include_teams":true})
                    )
                    .await
                    .unwrap()["runs"],
                    json!([])
                );
                assert!(rpc("workflow.pending", json!({"include_teams":true}))
                    .await
                    .is_err());
                let row = &list["runs"][0];
                assert_eq!(row["run_id"], child_id);
                assert_eq!(row["parent_run"], id);
                let step = &row["steps"][0];
                assert_eq!(step["result"], "draft output");
                let attempt = step["review_id"].as_str().unwrap();
                let scope = json!({"session":session,"run_id":child_id});
                assert_eq!(
                    rpc("workflow.status", scope.clone()).await.unwrap()["steps"][0]["review_id"],
                    attempt
                );
                assert!(rpc("workflow.status", json!({"run_id":child_id}))
                    .await
                    .is_err());
                let mut review = json!({"session":session,"run_id":child_id,"request_id":"review",
                "task_id":task.id,"action":"approve_step","review_id":attempt});
                for (field, value) in [
                    ("session", "other"),
                    ("review_id", "stale"),
                    ("action", "pause"),
                    ("action", "cancel"),
                    ("action", "resume"),
                    ("action", "retry_failed"),
                    ("action", "budget"),
                ] {
                    let mut invalid = review.clone();
                    invalid[field] = json!(value);
                    invalid["decision"] = json!("Finish");
                    assert!(
                        rpc("workflow.control", invalid).await.is_err(),
                        "{field} {value}"
                    );
                }
                assert!(CALLER_USER
                    .scope(
                        Some("other".into()),
                        rpc("workflow.control", review.clone())
                    )
                    .await
                    .is_err());
                rpc("workflow.control", review.clone()).await.unwrap();
                assert_eq!(
                    tasks.get_task(&task.id).await.unwrap().unwrap().status,
                    CoordTaskStatus::Completed
                );
                review["action"] = json!("reject_step");
                assert!(rpc("workflow.control", review).await.is_err());
            })
            .await;
    }
}
