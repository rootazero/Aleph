//! Atomic orchestration receipts and logical task graphs.
use super::crud::{insert_task, workflow_task_id};
use super::helpers::{db_err, now_epoch};
use super::row_decode::load_task;
use super::SqliteCoordTaskStore;
use crate::error::{AlephError, Result};
use crate::tasks::coordination::{run::*, stamp_task_author, task_execution_mode};
use crate::workflow::compile::{WORKFLOW_RUN_ID_KEY, WORKFLOW_STEP_KEY, WORKFLOW_STRATEGY_KEY};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};

pub(super) async fn record_launch(
    store: &SqliteCoordTaskStore,
    spec: &RunSpec,
    action: LaunchAction,
) -> Result<Option<RunReceipt>> {
    let mut conn = store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_err)?;
    let key = params![
        spec.origin.user,
        spec.origin.session,
        spec.request_id,
        spec.authorization_digest
    ];
    let now = now_epoch();
    match action {
        LaunchAction::Decline => {
            tx.execute(
                "UPDATE coord_launch_requests SET state='declined'
                 WHERE principal=?1 AND session=?2 AND request_id=?3 AND authorization_digest=?4
                   AND state='pending' AND confirmed_at IS NULL",
                key,
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            return Ok(None);
        }
        LaunchAction::Prepare => {
            let expires = now + crate::clarification::DEFAULT_CLARIFY_TIMEOUT.as_secs();
            // A paused parent can outlive the short prepare window. Only an
            // unchanged, still-approved child may renew an expired reservation.
            if let (Some(parent), Some(step)) = (&spec.parent_run, &spec.parent_step) {
                tx.execute(
                    "UPDATE coord_launch_requests SET expires_at=?5
                     WHERE principal=?1 AND session=?2 AND request_id=?3 AND authorization_digest=?4
                       AND state='pending' AND confirmed_at IS NULL AND expires_at<=?6
                       AND EXISTS(SELECT 1 FROM coord_children WHERE parent=?7 AND step=?8
                           AND state='approved' AND child IS NULL AND json_extract(spec,'$.authorization_digest')=?4)",
                    params![spec.origin.user,spec.origin.session,spec.request_id,spec.authorization_digest,expires,now,parent,step],
                ).map_err(db_err)?;
            }
            tx.execute(
                "INSERT OR IGNORE INTO coord_launch_requests
                 (principal, session, request_id, authorization_digest, expires_at, state)
                 VALUES (?1,?2,?3,?4,?5,'pending')",
                params![
                    spec.origin.user,
                    spec.origin.session,
                    spec.request_id,
                    spec.authorization_digest,
                    expires
                ],
            )
            .map_err(db_err)?;
        }
        LaunchAction::Schedule => {
            if spec.snapshot["ordered"] != true || spec.kind != RunKind::Workflow {
                return Err(AlephError::invalid_input(
                    "Only ordered workflows can be scheduled",
                ));
            }
            // Confirmation ends the preview timeout. The graph transaction consumes the grant later.
            tx.execute(
                "UPDATE coord_launch_requests SET confirmed_at=?5
                 WHERE principal=?1 AND session=?2 AND request_id=?3 AND authorization_digest=?4
                   AND state='pending' AND confirmed_at IS NULL AND expires_at>?5",
                params![
                    spec.origin.user,
                    spec.origin.session,
                    spec.request_id,
                    spec.authorization_digest,
                    now
                ],
            )
            .map_err(db_err)?;
        }
    }
    let state: Option<(String, u64, Option<u64>)> = tx
        .query_row(
            "SELECT state,expires_at,confirmed_at FROM coord_launch_requests
         WHERE principal=?1 AND session=?2 AND request_id=?3 AND authorization_digest=?4",
            key,
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(db_err)?;
    let receipt = match state.as_ref().map(|(s, t, c)| (s.as_str(), *t, *c)) {
        Some(("pending", _, Some(_))) if spec.snapshot["ordered"] == true => None,
        Some(("pending", deadline, None)) if action == LaunchAction::Prepare && deadline > now => {
            None
        }
        Some(("consumed", _, _)) => {
            let run_id:String=tx.query_row("SELECT run_id FROM coord_runs WHERE principal=?1 AND session=?2 AND request_id=?3", params![spec.origin.user,spec.origin.session,spec.request_id],|r|r.get(0)).map_err(db_err)?;
            let mut stmt = tx
                .prepare("SELECT task_id FROM coord_run_steps WHERE run_id=?1 ORDER BY position")
                .map_err(db_err)?;
            let task_ids = stmt
                .query_map([&run_id], |r| r.get::<_, String>(0))
                .map_err(db_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(db_err)?;
            for id in &task_ids {
                if load_task(&tx, id).map_err(db_err)?.is_none() {
                    return Err(db_err("Launch receipt refers to a deleted task"));
                }
            }
            Some(RunReceipt { run_id, task_ids })
        }
        _ => {
            return Err(AlephError::invalid_input(
                "Workflow request changed, expired or declined. Submit a new request.",
            ))
        }
    };
    tx.commit().map_err(db_err)?;
    Ok(receipt)
}

pub(super) async fn commit_run(
    store: &SqliteCoordTaskStore,
    spec: &RunSpec,
    mut steps: Vec<StepDraft>,
) -> Result<RunReceipt> {
    let team_id = match &spec.target {
        RunTarget::Team { team_id, .. } => Some(team_id.as_str()),
        RunTarget::Personal { parent_agent }
            if (spec.kind == RunKind::Workflow || spec.snapshot["launch_version"] == 1)
                && !parent_agent.trim().is_empty()
                && !spec.origin.user.trim().is_empty()
                && !spec.origin.session.trim().is_empty() =>
        {
            None
        }
        _ => return Err(AlephError::invalid_input("Unsupported run target")),
    };
    if team_id.is_some_and(|id| id.trim().is_empty())
        || spec.request_id.trim().is_empty()
        || (steps.is_empty() && spec.kind == RunKind::Workflow)
    {
        return Err(AlephError::invalid_input(
            "expected a team, request ID and nonempty workflow",
        ));
    }
    // Hash the original logical request, before generated IDs and ambient author stamps.
    let mut request = json!(["aleph.run.v1", spec, steps]);
    let launch = spec.snapshot["launch_version"] == 1;
    if launch {
        // The planner runs independently on retries. Preserve the winning frame on disk,
        // but compare only the authorized inputs and graph, not this derived output.
        for step in request[2].as_array_mut().expect("serialized step drafts") {
            if let Some(metadata) = step["task"]["metadata"].as_object_mut() {
                metadata.remove(WORKFLOW_STRATEGY_KEY);
            }
        }
    }
    request.sort_all_objects();
    let digest = Sha256::digest(request.to_string());
    let (receipt, created) = {
        let mut conn = store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let (run_id, fresh) = bind_request(&tx, spec, &digest)?;
        let task_ids: Vec<_> = steps
            .iter()
            .map(|step| workflow_task_id(&run_id, &step.step_id))
            .collect();
        if fresh {
            if launch {
                let consumed = tx
                    .execute(
                        "UPDATE coord_launch_requests SET state='consumed'
                     WHERE principal=?1 AND session=?2 AND request_id=?3 AND authorization_digest=?4
                       AND state='pending' AND ((?6 AND confirmed_at IS NOT NULL)
                         OR (NOT ?6 AND confirmed_at IS NULL AND expires_at>?5))",
                        params![
                            spec.origin.user,
                            spec.origin.session,
                            spec.request_id,
                            spec.authorization_digest,
                            now_epoch(),
                            spec.snapshot["ordered"] == true
                        ],
                    )
                    .map_err(db_err)?;
                if consumed != 1 {
                    return Err(AlephError::invalid_input(
                        "Launch request unavailable, expired or already consumed",
                    ));
                }
            }
            super::swarm::bind_child(&tx, &run_id, spec)?;
            if launch && spec.kind == RunKind::Swarm {
                if !steps.is_empty() {
                    return Err(AlephError::invalid_input(
                        "Swarm starts without a fixed graph",
                    ));
                }
                super::swarm::initialize(&tx, &run_id, spec)?;
            }
            let order = resolve_graph(&mut steps, &task_ids, team_id)?;
            let now = now_epoch();
            for index in order {
                let step = &mut steps[index];
                if spec.kind == RunKind::Workflow {
                    step.task.metadata[WORKFLOW_RUN_ID_KEY] = json!(run_id);
                    step.task.metadata[WORKFLOW_STEP_KEY] = json!(step.step_id);
                }
                if spec.parent_run.is_some() {
                    step.task.metadata[crate::gateway::execution_engine::AUTHOR_USER_KEY] =
                        json!(spec.origin.user);
                }
                stamp_task_author(&mut step.task.metadata);
                insert_task(&tx, &task_ids[index], &step.task, now)?;
                tx.execute(
                    "INSERT INTO coord_run_steps(run_id, step_id, position, task_id)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![run_id, step.step_id, index, task_ids[index]],
                )
                .map_err(db_err)?;
            }
        }
        let mut created = Vec::new();
        let mut lookup = tx.prepare(
            "SELECT task_id FROM coord_run_steps WHERE run_id=?1 AND position=?2 AND step_id=?3",
        ).map_err(db_err)?;
        for (index, id) in task_ids.iter().enumerate() {
            let bound: String = lookup
                .query_row(params![run_id, index, steps[index].step_id], |row| {
                    row.get(0)
                })
                .map_err(db_err)?;
            let task = load_task(&tx, id)
                .map_err(db_err)?
                .ok_or_else(|| db_err(format!("run '{run_id}' is missing task '{id}'")))?;
            if bound != *id || task.team_id.as_deref() != team_id {
                return Err(db_err("inconsistent run binding"));
            }
            if fresh {
                created.push(task);
            }
        }
        drop(lookup);
        tx.commit().map_err(db_err)?;
        (RunReceipt { run_id, task_ids }, created)
    };
    for task in created {
        store.emit_task_topic(&task, None, "created").await;
    }
    Ok(receipt)
}

fn bind_request(tx: &Connection, spec: &RunSpec, digest: &[u8]) -> Result<(String, bool)> {
    let existing: Option<(String,Vec<u8>)> = tx.query_row(
        "SELECT r.run_id, w.request_digest FROM coord_runs r JOIN coord_workflow_runs w USING(run_id)
         WHERE principal=?1 AND session=?2 AND request_id=?3",
        params![spec.origin.user, spec.origin.session, spec.request_id],
        |row| Ok((row.get(0)?,row.get(1)?)),
    ).optional().map_err(db_err)?;
    if let Some((id, previous)) = existing {
        if previous != digest {
            return Err(AlephError::invalid_input(
                "request ID already bound to a different run specification or graph",
            ));
        }
        return Ok((id, false));
    }
    let id = if spec.snapshot["ordered"] == true && !spec.authorization_digest.is_empty() {
        spec.request_id.clone()
    } else {
        uuid::Uuid::new_v4().to_string()
    };
    tx.execute(
        "INSERT INTO coord_workflow_runs(run_id, request_digest) VALUES (?1,?2)",
        params![id, digest],
    )
    .map_err(db_err)?;
    tx.execute(
        "INSERT INTO coord_runs(run_id,principal,session,request_id,spec) VALUES (?1,?2,?3,?4,?5)",
        params![
            id,
            spec.origin.user,
            spec.origin.session,
            spec.request_id,
            serde_json::to_string(spec).map_err(db_err)?
        ],
    )
    .map_err(db_err)?;
    Ok((id, true))
}

// Resolve forward references as well as backward ones. Insert dependencies first
// to satisfy immediate foreign keys without changing the receipt's order.
fn resolve_graph(
    steps: &mut [StepDraft],
    ids: &[String],
    team_id: Option<&str>,
) -> Result<Vec<usize>> {
    let mut indices = HashMap::new();
    for (i, step) in steps.iter().enumerate() {
        if step.step_id.trim().is_empty()
            || indices.insert(step.step_id.clone(), i).is_some()
            || step.task.team_id.as_deref() != team_id
            || !step.task.blocked_by.is_empty()
            || !(step.task.metadata.is_object() || step.task.metadata.is_null())
        {
            return Err(AlephError::invalid_input(format!(
                "invalid or duplicate run step '{}'",
                step.step_id
            )));
        }
        task_execution_mode(&step.task.metadata)?;
    }
    let mut successors = vec![Vec::new(); steps.len()];
    let mut remaining = Vec::new();
    let mut ready = VecDeque::new();
    for (i, step) in steps.iter_mut().enumerate() {
        let mut seen = HashSet::new();
        for dep in &step.depends_on {
            let &source = indices
                .get(dep)
                .ok_or_else(|| AlephError::invalid_input(format!("unknown dependency '{dep}'")))?;
            if seen.insert(source) {
                step.task.blocked_by.push(ids[source].clone());
                successors[source].push(i);
            }
        }
        remaining.push(seen.len());
        if seen.is_empty() {
            ready.push_back(i);
        }
    }
    let mut order = Vec::new();
    while let Some(i) = ready.pop_front() {
        order.push(i);
        for &next in &successors[i] {
            remaining[next] -= 1;
            if remaining[next] == 0 {
                ready.push_back(next);
            }
        }
    }
    if order.len() != steps.len() {
        return Err(AlephError::invalid_input("cyclic run dependencies"));
    }
    Ok(order)
}

pub(super) fn task_run(conn: &Connection, id: &str) -> Result<Option<RunSpec>> {
    let spec: Option<String> = conn.query_row(
        "SELECT r.spec FROM coord_run_steps s LEFT JOIN coord_runs r USING(run_id) WHERE s.task_id=?1",
        [id], |row| row.get(0)).optional().map_err(db_err)?;
    spec.map(|json| serde_json::from_str(&json).map_err(db_err))
        .transpose()
}
