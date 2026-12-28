//! Atomic orchestration receipts and logical task graphs.
use super::crud::{insert_run_task, workflow_task_id};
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

// Older schedulers treat every dispatcher task as a team assignment. Keep this
// marker on disk only, outside logical requests, receipts and public metadata.
pub(super) const PERSONAL_DISPATCHER: &str = "personal_dispatcher";

pub(super) fn dispatcher_for(target: &RunTarget) -> &'static str {
    match target {
        RunTarget::Personal { .. } => PERSONAL_DISPATCHER,
        RunTarget::Team { .. } => super::super::MANAGED_BY_DISPATCHER,
    }
}

pub(super) fn is_personal_step(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM coord_run_steps s JOIN coord_runs r USING(run_id)
         WHERE s.task_id=?1 AND json_type(r.spec,'$.target.personal')='object')",
    )?
    .query_row([id], |row| row.get(0))
}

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
            let changed = tx
                .execute(
                    "UPDATE coord_launch_requests SET state='declined'
                 WHERE principal=?1 AND session=?2 AND request_id=?3 AND authorization_digest=?4
                   AND state='pending' AND confirmed_at IS NULL",
                    key,
                )
                .map_err(db_err)?;
            if changed==0 && !tx.query_row("SELECT EXISTS(SELECT 1 FROM coord_launch_requests WHERE principal=?1 AND session=?2 AND request_id=?3 AND authorization_digest=?4 AND state='declined')",key,|row|row.get::<_,bool>(0)).map_err(db_err)? {
                return Err(AlephError::invalid_input("Conflicting or stale launch decision"));
            }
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
                 (principal, session, request_id, authorization_digest, expires_at, state, preview)
                 VALUES (?1,?2,?3,?4,?5,'pending',?6)",
                params![
                    spec.origin.user,
                    spec.origin.session,
                    spec.request_id,
                    spec.authorization_digest,
                    expires,
                    spec.snapshot
                        .get("room_command")
                        .or_else(|| spec.snapshot.get("panel_command"))
                        .map(|_| json!(spec).to_string())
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
            Some(RunReceipt {
                request_id: spec.request_id.clone(),
                run_id,
                task_ids,
            })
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
            if spec.kind == RunKind::Workflow && team_id.is_none() {
                if let Some(archive) = spec.snapshot.get("archive") {
                    let (write_id, enabled): (String, bool) =
                        serde_json::from_value(archive.clone()).map_err(db_err)?;
                    super::archive::ArchiveTarget::admit(
                        &tx,
                        &run_id,
                        &spec.origin.session,
                        &write_id,
                        enabled,
                    )?;
                }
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
                if super::super::managed_by_dispatcher(&step.task.metadata) {
                    step.task.metadata[super::super::MANAGED_BY_KEY] =
                        json!(dispatcher_for(&spec.target));
                }
                stamp_task_author(&mut step.task.metadata);
                insert_run_task(&tx, &task_ids[index], &step.task, now)?;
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
        (
            RunReceipt {
                request_id: spec.request_id.clone(),
                run_id,
                task_ids,
            },
            created,
        )
    };
    for task in created {
        store.emit_task_topic(&task, None, "created").await;
    }
    Ok(receipt)
}

fn bind_request(tx: &Connection, spec: &RunSpec, digest: &[u8]) -> Result<(String, bool)> {
    let existing: Option<(String,Vec<u8>)> = tx.query_row(
        "SELECT r.run_id, w.request_digest FROM coord_runs r JOIN coord_workflow_runs w USING(run_id)
         WHERE r.principal=?1 AND r.session=?2 AND r.request_id=?3",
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

pub(super) fn personal_workflow_history(
    conn: &Connection,
    root: &str,
    principal: &str,
    scope: &str,
) -> Result<Vec<super::CoordTask>> {
    if !crate::scope::current_scope().is_some_and(|current| current.scope.render() == scope) {
        return Ok(Vec::new());
    }
    let mut runs = conn.prepare(
        "SELECT run_id, spec FROM coord_runs WHERE principal=?1 AND session=?2
         AND json_extract(spec, '$.kind')='workflow' AND json_type(spec, '$.target.personal')='object'",
    ).map_err(db_err)?;
    let mut steps = conn
        .prepare("SELECT task_id FROM coord_run_steps WHERE run_id=?1 ORDER BY position")
        .map_err(db_err)?;
    let mut tasks = Vec::new();
    let mut rows = runs.query(params![principal, root]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        let spec: RunSpec =
            serde_json::from_str(&row.get::<_, String>(1).map_err(db_err)?).map_err(db_err)?;
        if spec.origin.session != root || spec.origin.user != principal || !spec.personal_access() {
            continue;
        }
        let run: String = row.get(0).map_err(db_err)?;
        let ids = steps
            .query_map([&run], |row| row.get::<_, String>(0))
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        let group = super::launch::load_all(conn, &ids)?;
        if group
            .iter()
            .any(|task| task.team_id.is_some() || task.metadata[WORKFLOW_RUN_ID_KEY] != run)
        {
            return Err(db_err("inconsistent workflow history binding"));
        }
        tasks.extend(group);
    }
    Ok(tasks)
}

pub(super) fn task_run(conn: &Connection, id: &str) -> Result<Option<RunSpec>> {
    let spec: Option<String> = conn.query_row(
        "SELECT r.spec FROM coord_run_steps s LEFT JOIN coord_runs r USING(run_id) WHERE s.task_id=?1",
        [id], |row| row.get(0)).optional().map_err(db_err)?;
    spec.map(|json| serde_json::from_str(&json).map_err(db_err))
        .transpose()
}

pub(super) async fn workflow_questions(
    store: &SqliteCoordTaskStore,
    user: &str,
    session: &str,
    receipt: Option<&str>,
) -> Result<Vec<(RunSpec, crate::tasks::coordination::CoordTask)>> {
    let db = store.conn.lock().await;
    let mut stmt = db
        .prepare(
            "SELECT r.spec,t.id FROM coord_runs r JOIN coord_run_steps s USING(run_id)
         JOIN coord_tasks t ON t.id=s.task_id
         WHERE r.principal=?1 AND r.session=?2 AND json_extract(r.spec,'$.kind')='workflow'
         AND (t.status='paused' OR json_extract(t.metadata,'$.workflow_answer.request')=?3)
         AND json_extract(t.metadata,'$.workflow_run_id')=r.run_id
         AND EXISTS (SELECT 1 FROM coord_notices n WHERE n.run_id=r.run_id AND n.task_id=t.id
                     AND n.kind='clarify' AND n.published=1)",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![user, session, receipt], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(db_err)?;
    let mut questions = Vec::new();
    for row in rows {
        let (spec, id) = row.map_err(db_err)?;
        if let Some(task) = load_task(&db, &id).map_err(db_err)? {
            questions.push((serde_json::from_str(&spec).map_err(db_err)?, task));
        }
    }
    Ok(questions)
}

impl SqliteCoordTaskStore {
    /// Capture the same resumable steps as run control, before draining executors.
    /// A process restart may retry a decision. A source stop requires explicit consent.
    pub(crate) async fn pause_source(&self, source: &str) -> Result<()> {
        let mut db = self.conn.lock().await;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        // Child runs are controlled through their parent task and coord_child_control.
        tx.execute(
            "INSERT OR IGNORE INTO coord_run_pauses(run_id,task_id,prior,source)
             SELECT run_id,'',state,?1 FROM coord_swarm JOIN coord_runs USING(run_id)
             WHERE state IN ('ready','deciding','waiting','budget','approved')
               AND json_extract(spec,'$.parent_run') IS NULL
               AND (?1 IN ('tasks','swarm') OR (?1='teams' AND json_type(spec,'$.target.team')='object')
                 OR (?1='workflow' AND EXISTS (SELECT 1 FROM coord_children c
                     WHERE c.parent=coord_runs.run_id AND (c.state='running'
                       OR (c.state='approved' AND c.child IS NULL)))))", [source]).map_err(db_err)?;
        tx.execute(
            "UPDATE coord_swarm SET state='paused',version=version+1
             WHERE state IN ('ready','deciding','waiting','budget','approved') AND run_id IN
             (SELECT run_id FROM coord_run_pauses WHERE task_id='' AND source=?1)",
            [source],
        )
        .map_err(db_err)?;
        // Process unknown attempts before a parent pause can put them into its resume set.
        // Blocked steps are stored as pending. Dependencies remain authoritative on read.
        let active = {
            let mut query=tx.prepare(
                "SELECT t.id,s.run_id,t.status='pending' AND t.claim_id IS NULL AS safe
                 FROM coord_tasks t LEFT JOIN coord_run_steps s ON s.task_id=t.id
                 LEFT JOIN coord_runs r ON r.run_id=s.run_id
                 WHERE t.status IN ('pending','in_progress') AND (
                   ?1='tasks' OR (?1='teams' AND t.team_id IS NOT NULL)
                   OR (?1 IN ('workflow','swarm') AND (
                     json_extract(r.spec,'$.kind')=?1 OR json_extract(r.spec,'$.parent_run') IS NOT NULL
                     OR t.id IN (SELECT task_id FROM coord_child_tree)
                     OR (s.run_id IS NULL AND CASE WHEN json_valid(t.metadata)
                         THEN json_type(t.metadata,'$.'||?1||'_run_id') IS NOT NULL ELSE 0 END))))
                 ORDER BY safe, json_extract(r.spec,'$.parent_run') IS NOT NULL").map_err(db_err)?;
            let rows = query
                .query_map([source], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, bool>(2)?,
                    ))
                })
                .map_err(db_err)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)?
        };
        for (task, run, safe) in active {
            // Standalone tasks expose the stop reason in their result. Run-owned
            // steps keep their output and store the reason with the pause instead.
            let changed = tx.prepare_cached(
                "UPDATE coord_tasks SET status='paused',locked_by=NULL,locked_at=NULL,
                    result=CASE WHEN ?3 AND ?4 THEN result
                        WHEN ?3 THEN ?2||' disabled; verify any previous attempt before resuming'
                        ELSE ?2||' disabled; verify dispatch '||coalesce(claim_id,'(unknown)')||' before resuming' END
                 WHERE id=?1 AND status IN ('pending','in_progress')",
            ).map_err(db_err)?
                .execute(params![task, source, safe, run.is_some()])
                .map_err(db_err)?;
            if safe && changed == 1 {
                if let Some(run) = run {
                    tx.prepare_cached("INSERT OR IGNORE INTO coord_run_pauses(run_id,task_id,prior,source) VALUES(?1,?2,'pending',?3)").map_err(db_err)?
                        .execute(params![run,task,source]).map_err(db_err)?;
                }
            }
        }
        tx.commit().map_err(db_err)
    }
}

pub(super) async fn records(
    store: &SqliteCoordTaskStore,
    user: &str,
    query: RunQuery,
) -> Result<Vec<RunRecord>> {
    let db = store.conn.lock().await;
    // A scoped read still needs every ancestor for origin and grant checks.
    let mut args = vec![user];
    let sql = match &query {
        RunQuery::SessionRuns(session) => {
            args.push(session);
            // Parent runs share the same origin, even across Workflow and Swarm.
            "SELECT run_id,spec FROM coord_runs WHERE principal=?1 AND session=?2 ORDER BY rowid DESC"
        }
        RunQuery::SessionPending(session) => {
            args.push(session);
            "SELECT NULL,preview FROM coord_launch_requests WHERE principal=?1 AND session=?2
            AND state='pending' AND confirmed_at IS NULL AND expires_at>unixepoch()
            AND preview IS NOT NULL ORDER BY rowid DESC"
        }
        RunQuery::Pending => {
            "SELECT NULL,preview FROM coord_launch_requests WHERE principal=?1
            AND state='pending' AND confirmed_at IS NULL AND expires_at>unixepoch()
            AND preview IS NOT NULL ORDER BY rowid DESC"
        }
        RunQuery::Confirmation(digest) => {
            args.push(digest);
            "SELECT r.run_id,l.preview FROM coord_launch_requests l LEFT JOIN coord_runs r
                USING(principal,session,request_id) WHERE l.principal=?1 AND l.authorization_digest=?2
                AND l.preview IS NOT NULL AND (l.state IN ('consumed','declined')
                    OR (l.state='pending' AND l.expires_at>unixepoch()))"
        }
        RunQuery::Runs => {
            "SELECT run_id,spec FROM coord_runs WHERE principal=?1 ORDER BY rowid DESC"
        }
        RunQuery::Run(key) | RunQuery::Request(key) => {
            args.push(key);
            args.push(if matches!(&query, RunQuery::Run(_)) {
                "run"
            } else {
                "request"
            });
            "WITH RECURSIVE selected(run_id,spec,position) AS (
                SELECT run_id,spec,rowid FROM coord_runs WHERE ?3='run' AND run_id=?2 AND principal=?1
                UNION SELECT run_id,spec,rowid FROM coord_runs WHERE ?3='request' AND request_id=?2 AND principal=?1
                UNION SELECT r.run_id,r.spec,r.rowid FROM coord_runs r JOIN selected s
                    ON r.run_id=json_extract(s.spec,'$.parent_run') WHERE r.principal=?1
             ) SELECT run_id,spec FROM selected ORDER BY position DESC"
        }
    };
    let mut stmt = db.prepare(sql).map_err(db_err)?;
    let mut records = Vec::new();
    let rows = stmt
        .query_map(rusqlite::params_from_iter(args), |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(db_err)?;
    for row in rows {
        let (run_id, raw) = row.map_err(db_err)?;
        let spec: RunSpec = serde_json::from_str(&raw).map_err(db_err)?;
        let values = |sql: &str| -> Result<Vec<serde_json::Value>> {
            let mut q = db.prepare(sql).map_err(db_err)?;
            let rows = q
                .query_map([&run_id], |r| r.get::<_, String>(0))
                .map_err(db_err)?;
            rows.map(|r| serde_json::from_str(&r.map_err(db_err)?).map_err(db_err))
                .collect()
        };
        let steps=values("SELECT json_object('step_id',s.step_id,'task_id',s.task_id,'status',t.status,'owner',t.owner,'subject',t.subject,'result',t.result) FROM coord_run_steps s JOIN coord_tasks t ON t.id=s.task_id WHERE s.run_id=?1 ORDER BY s.position")?;
        let mut swarm=values("SELECT json_object('state',state,'version',version,'rounds_left',rounds-rounds_used,'dispatches_left',dispatches-dispatches_used,'summary',summary,'feedback',feedback,'reason',(SELECT reason FROM coord_swarm_proposals WHERE run_id=?1 ORDER BY version DESC LIMIT 1)) FROM coord_swarm WHERE run_id=?1")?.pop();
        if let Some(snapshot) = &mut swarm {
            // Cancellation may leave the original approval notice in feedback.
            if snapshot["state"] == "approval"
                || snapshot["feedback"]
                    .as_str()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
                    .is_some_and(|feedback| feedback.get("authorization").is_some())
            {
                snapshot["feedback"] = serde_json::Value::Null;
            }
            if snapshot["state"] == "approval" {
                snapshot["proposal"] = values(
                    "SELECT json_object('step', step, 'token', json_extract(spec,'$.authorization_digest'),
                     'name', json_extract(spec,'$.snapshot.manifest.name'),
                     'input', json_extract(spec,'$.snapshot.input'),
                     'budget', json_extract(spec,'$.snapshot.budget'))
                     FROM coord_children WHERE parent=?1 AND state='approval' AND child IS NULL",
                )?.pop().unwrap_or_default();
            }
        }
        let controls=values("SELECT json_object('request_id',request_id,'action',json(action)) FROM coord_control_receipts WHERE run_id=?1")?;
        let root = run_id.is_some() && spec.parent_run.is_none();
        let can_resume = match run_id.as_deref() {
            Some(id) if root => can_resume_run(&db, id)?,
            _ => false,
        };
        let can_pause = root
            && !can_resume
            && (steps.iter().any(|step| step["status"] == "pending")
                || matches!(
                    swarm.as_ref().and_then(|s| s["state"].as_str()),
                    Some("ready" | "waiting" | "deciding" | "budget")
                ));
        records.push(RunRecord {
            can_pause,
            can_resume,
            run_id,
            spec,
            steps,
            swarm,
            controls,
        });
    }
    Ok(records)
}

// A pause records the parent state, not a second grant. Never restore a
// withdrawn approval, even if other steps in the same run could resume.
fn can_resume_run(db: &Connection, id: &str) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM coord_run_pauses p WHERE p.run_id=?1 AND (
            (p.task_id='' AND EXISTS(SELECT 1 FROM coord_swarm WHERE run_id=?1 AND state='paused'))
            OR (p.prior='pending' AND EXISTS(SELECT 1 FROM coord_tasks t WHERE t.id=p.task_id
                AND t.status='paused' AND t.claim_id IS NULL))))
         AND NOT EXISTS(SELECT 1 FROM coord_run_pauses p WHERE p.run_id=?1 AND p.task_id=''
            AND p.prior='approved' AND NOT EXISTS(SELECT 1 FROM coord_children c
                WHERE c.parent=?1 AND c.state='approved' AND c.child IS NULL))",
        [id],
        |row| row.get(0),
    )
    .map_err(db_err)
}

pub(super) async fn control(
    store: &SqliteCoordTaskStore,
    user: &str,
    id: &str,
    request: &str,
    action: RunControl,
) -> Result<()> {
    let invalid = || AlephError::invalid_input("Invalid or stale run control");
    if request.trim().is_empty() {
        return Err(invalid());
    }
    if let RunControl::Budget(decision) = action {
        use crate::tasks::coordination::child_run::{Control, VerifiedControl};
        let spec = {
            let conn = store.conn.lock().await;
            super::swarm::run_spec(&conn, id)?
        };
        if spec.origin.user != user || spec.kind != RunKind::Swarm {
            return Err(invalid());
        }
        store
            .apply_control(&VerifiedControl {
                origin: spec.origin,
                access: spec.snapshot["access"].clone(),
                request: request.into(),
                id: id.into(),
                action: Control::Budget(decision),
            })
            .await?;
        return Ok(());
    }
    let mut db = store.conn.lock().await;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_err)?;
    let body = json!(action)["action"].to_string();
    let key = params![id, request, body, user];
    if tx.execute("INSERT OR IGNORE INTO coord_run_controls SELECT ?1,?2,?3 FROM coord_runs WHERE run_id=?1 AND principal=?4",key).map_err(db_err)?==0 {
        let same:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM coord_run_controls JOIN coord_runs USING(run_id) WHERE run_id=?1 AND coord_run_controls.request_id=?2 AND action=?3 AND principal=?4)",key,|r|r.get(0)).map_err(db_err)?;
        return if same{Ok(())}else{Err(invalid())};
    }
    let exec = |sql: &str| tx.execute(sql, [id]).map_err(db_err);
    let changed = match action {
        RunControl::Pause => {
            exec("INSERT OR IGNORE INTO coord_run_pauses(run_id,task_id,prior) SELECT run_id,'',state FROM coord_swarm WHERE run_id=?1 AND state IN ('ready','waiting','deciding','budget')")?;
            exec("INSERT OR IGNORE INTO coord_run_pauses(run_id,task_id,prior) SELECT ?1,id,status FROM coord_tasks WHERE id IN (SELECT task_id FROM coord_run_steps WHERE run_id=?1) AND status='pending'")?;
            exec("UPDATE coord_swarm SET state='paused',version=version+1 WHERE run_id=?1 AND state IN ('ready','waiting','deciding','budget')")? + exec("UPDATE coord_tasks SET status='paused' WHERE status='pending' AND id IN (SELECT task_id FROM coord_run_pauses WHERE run_id=?1)")?
        }
        RunControl::Resume => {
            if !can_resume_run(&tx, id)? {
                return Err(invalid());
            }
            let tasks = exec(
                "UPDATE coord_tasks SET status='pending' WHERE status='paused'
                AND claim_id IS NULL AND id IN (SELECT task_id FROM coord_run_pauses
                WHERE run_id=?1 AND prior='pending')",
            )?;
            let decisions = exec("UPDATE coord_swarm SET state=CASE
                WHEN p.prior='approved' THEN 'approved'
                WHEN rounds_used>=rounds OR p.prior='budget' THEN 'budget'
                WHEN p.prior='waiting' AND EXISTS (SELECT 1 FROM coord_run_steps s
                     JOIN coord_tasks t ON t.id=s.task_id WHERE s.run_id=?1
                     AND t.status IN ('pending','in_progress','waiting_review','paused')) THEN 'waiting'
                ELSE 'ready' END, version=version+1
                FROM coord_run_pauses p WHERE p.run_id=?1 AND p.task_id=''
                AND coord_swarm.run_id=?1 AND state='paused'")?;
            exec("DELETE FROM coord_run_pauses WHERE run_id=?1")?;
            tasks + decisions
        }
        RunControl::Cancel => {
            exec("DELETE FROM coord_run_pauses WHERE run_id=?1")?;
            exec("UPDATE coord_swarm SET state='cancelled',version=version+1 WHERE run_id=?1 AND state NOT IN ('failed','completed','partial','cancelled')")?+exec("UPDATE coord_tasks SET status='cancelled',claim_id=NULL,locked_by=NULL,locked_at=NULL WHERE status IN ('pending','paused','waiting_review','in_progress') AND id IN (SELECT task_id FROM coord_run_steps WHERE run_id=?1)")?
        }
        RunControl::Budget(_) => unreachable!(),
        RunControl::RetryFailed => {
            let blocked:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM coord_run_controls WHERE run_id=?1 AND action='\"cancel\"')
                OR EXISTS(SELECT 1 FROM coord_run_pauses WHERE run_id=?1)
                OR EXISTS(SELECT 1 FROM coord_swarm WHERE run_id=?1 AND state NOT IN ('ready','waiting','failed'))",
                [id],|row|row.get(0)).map_err(db_err)?;
            if blocked {
                return Err(invalid());
            }
            let count=exec("UPDATE coord_tasks SET status='pending',result=NULL,claim_id=NULL,locked_by=NULL,locked_at=NULL,started_at=NULL,completed_at=NULL
                WHERE status='failed' AND id IN (SELECT task_id FROM coord_run_steps WHERE run_id=?1)")?;
            exec("UPDATE coord_swarm SET state='ready',version=version+1,summary=NULL,feedback=NULL WHERE run_id=?1 AND state='failed'")?;
            count
        }
    };
    if changed == 0 {
        return Err(invalid());
    }
    tx.commit().map_err(db_err)
}
#[cfg(test)]
mod task14_round1 {
    use super::*;
    use crate::tasks::coordination::{
        child_run::{BudgetDecision, Control, VerifiedControl},
        CoordTaskStore,
    };
    async fn start(db: &SqliteCoordTaskStore, user: &str) -> (RunSpec, String) {
        let spec = RunSpec {
            origin: RunOrigin {
                user: user.into(),
                session: "s".into(),
                project: None,
                reply_to: None,
            },
            kind: RunKind::Swarm,
            target: RunTarget::Personal {
                parent_agent: "main".into(),
            },
            snapshot: json!({"launch_version":1,"budget":crate::swarm::Budget::default(),"access":{},"goal":"test"}),
            authorization_digest: "digest".into(),
            request_id: "launch".into(),
            parent_run: None,
            parent_step: None,
        };
        db.record_launch(&spec, LaunchAction::Prepare)
            .await
            .unwrap();
        let id = db.commit_run(&spec, vec![]).await.unwrap().run_id;
        (spec, id)
    }
    #[tokio::test]
    async fn run_lookup_reads_only_the_principals_matching_chain() {
        let db = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        db.migrate().await.unwrap();
        let (spec, id) = start(&db, "alice").await;
        let (_, other) = start(&db, "bob").await;
        db.connection_handle()
            .lock()
            .await
            .execute(
                "UPDATE coord_launch_requests SET preview=?1 WHERE principal='alice'",
                [json!(spec).to_string()],
            )
            .unwrap();
        let mut unrelated = spec.clone();
        unrelated.origin.session = "another".into();
        unrelated.request_id = "unrelated".into();
        unrelated.authorization_digest = "other".into();
        unrelated.snapshot["panel_command"] = json!(true);
        db.record_launch(&unrelated, LaunchAction::Prepare)
            .await
            .unwrap();
        assert!(db
            .run_records(
                "alice",
                RunQuery::SessionPending(spec.origin.session.clone())
            )
            .await
            .unwrap()
            .is_empty());
        let pending = db
            .run_records(
                "alice",
                RunQuery::SessionPending(unrelated.origin.session.clone()),
            )
            .await
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].spec.request_id, unrelated.request_id);
        db.commit_run(&unrelated, vec![]).await.unwrap();
        for query in [
            RunQuery::SessionRuns(spec.origin.session.clone()),
            RunQuery::Run(id.clone()),
            RunQuery::Request(spec.request_id.clone()),
            RunQuery::Confirmation(spec.authorization_digest),
        ] {
            let rows = db.run_records("alice", query).await.unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].run_id.as_ref(), Some(&id));
        }
        assert!(db
            .run_records("alice", RunQuery::Run(other))
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn legacy_same_key_control_receipts_survive_migration_and_replay() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("legacy.sqlite");
        let open = || SqliteCoordTaskStore::new(Connection::open(&file).unwrap());
        let increase = |rounds| {
            RunControl::Budget(BudgetDecision::Increase {
                rounds,
                dispatches: 0,
            })
        };
        let db = open();
        db.migrate().await.unwrap();
        let (_, id) = start(&db, "alice").await;
        let (_, other) = start(&db, "bob").await;
        db.wait_for_budget(&id, None).await.unwrap();
        db.control_run("alice", &id, "shared", increase(1))
            .await
            .unwrap();
        let budget = db.swarm_snapshot(&id).await.unwrap().budget.rounds;
        db.wait_for_budget(&other, None).await.unwrap();
        db.control_run("bob", &other, "legacy", increase(1))
            .await
            .unwrap();
        // Recreate the old split schema with the actual serialized budget receipt.
        {
            let conn = db.conn.lock().await;
            conn.execute_batch("DROP VIEW IF EXISTS coord_control_receipts;
                DROP TABLE coord_swarm_controls;
                CREATE TABLE coord_swarm_controls(request TEXT PRIMARY KEY,run_id TEXT NOT NULL,body TEXT NOT NULL);
                INSERT INTO coord_swarm_controls SELECT request_id,run_id,action FROM coord_run_controls;
                DELETE FROM coord_run_controls;").unwrap();
        }
        db.control_run("alice", &id, "shared", RunControl::Pause)
            .await
            .unwrap();
        drop(db);
        for previous_migration in [false, true] {
            if previous_migration {
                // Reopen a database whose previous migration copied only non-conflicting rows.
                let conn = Connection::open(&file).unwrap();
                conn.execute_batch("DROP VIEW IF EXISTS coord_control_receipts;
                    INSERT OR IGNORE INTO coord_run_controls(run_id,request_id,action)
                    SELECT s.run_id,s.request,s.body FROM coord_swarm_controls s JOIN coord_runs USING(run_id);").unwrap();
            }
            let db = open();
            db.migrate().await.unwrap();
            let records = db.run_records("alice", RunQuery::Runs).await.unwrap();
            let receipts = &records[0].controls;
            let ordinary = json!({"request_id":"shared","action":"pause"});
            let original = json!({"request_id":"shared","action":Control::Budget(BudgetDecision::Increase { rounds:1,dispatches:0 })});
            db.control_run("alice", &id, "shared", RunControl::Pause)
                .await
                .unwrap();
            let replay = db.control_run("alice", &id, "shared", increase(1)).await;
            assert!(
                receipts.len() == 2
                    && receipts.contains(&ordinary)
                    && receipts.contains(&original)
                    && replay.is_ok(),
                "receipts={receipts:?}, replay={replay:?}"
            );
            assert!(db
                .control_run("alice", &id, "shared", increase(2))
                .await
                .is_err());
            assert!(db
                .control_run("alice", &id, "shared", RunControl::Resume)
                .await
                .is_err());
            let snapshot = db.swarm_snapshot(&id).await.unwrap();
            assert_eq!(snapshot.state, "paused");
            assert_eq!(snapshot.budget.rounds, budget);
        }
        let db = open();
        db.migrate().await.unwrap();
        db.wait_for_budget(&other, None).await.unwrap();
        let before = db.swarm_snapshot(&other).await.unwrap().budget.rounds;
        db.control_run("bob", &other, "shared", increase(1))
            .await
            .unwrap();
        assert_eq!(
            db.swarm_snapshot(&other).await.unwrap().budget.rounds,
            before + 1
        );
        assert!(db
            .control_run("bob", &other, "shared", RunControl::Pause)
            .await
            .is_err());
        db.control_run("bob", &other, "new", RunControl::Pause)
            .await
            .unwrap();
        assert!(db
            .control_run("bob", &other, "new", increase(1))
            .await
            .is_err());
        assert_eq!(
            db.run_records("bob", RunQuery::Runs).await.unwrap()[0]
                .controls
                .len(),
            3
        );
    }

    #[tokio::test]
    async fn budget_request_is_per_user_run() {
        let db = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        db.migrate().await.unwrap();
        for user in ["alice", "bob"] {
            let (spec, id) = start(&db, user).await;
            db.wait_for_budget(&id, None).await.unwrap();
            let before = db.swarm_snapshot(&id).await.unwrap().budget.rounds;
            let control = VerifiedControl {
                origin: spec.origin,
                access: json!({}),
                request: "same".into(),
                id: id.clone(),
                action: Control::Budget(BudgetDecision::Increase {
                    rounds: 1,
                    dispatches: 0,
                }),
            };
            for _ in 0..2 {
                db.apply_control(&control).await.unwrap();
            }
            assert_eq!(
                db.swarm_snapshot(&id).await.unwrap().budget.rounds,
                before + 1
            );
        }
    }
    #[tokio::test]
    async fn failed_swarm_recovers_but_cancel_is_final() {
        let db = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        db.migrate().await.unwrap();
        for state in ["failed", "cancelled"] {
            let (_, id) = start(&db, state).await;
            {
                let sql = db.conn.lock().await;
                sql.execute("INSERT INTO coord_tasks(id,subject,status,created_at) VALUES(?1,'test','failed',1)",[state]).unwrap();
                sql.execute("INSERT INTO coord_run_steps(run_id,step_id,position,task_id) VALUES(?1,'one',0,?2)",params![id,state]).unwrap();
                sql.execute(
                    "UPDATE coord_swarm SET state=?2 WHERE run_id=?1",
                    params![id, state],
                )
                .unwrap();
            }
            let result = db
                .control_run(state, &id, "retry", RunControl::RetryFailed)
                .await;
            if state == "failed" {
                result.unwrap();
                assert_eq!(db.swarm_snapshot(&id).await.unwrap().state, "ready");
            } else {
                assert!(result.is_err());
                assert_eq!(
                    db.get_task(state).await.unwrap().unwrap().status.as_str(),
                    "failed"
                );
            }
        }
    }
    #[tokio::test]
    async fn opposite_launch_decisions_have_only_one_winner() {
        let db = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        db.migrate().await.unwrap();
        let (mut spec, _) = start(&db, "bob").await;
        for i in 0..8 {
            spec.request_id = format!("choice-{i}");
            db.record_launch(&spec, LaunchAction::Prepare)
                .await
                .unwrap();
            let accept = db.commit_run(&spec, vec![]);
            let decline = db.record_launch(&spec, LaunchAction::Decline);
            let (a, d) = if i % 2 == 0 {
                tokio::join!(biased;accept,decline)
            } else {
                let (d, a) = tokio::join!(biased;decline,accept);
                (a, d)
            };
            assert_ne!(a.is_ok(), d.is_ok());
            assert_eq!(
                db.record_launch(&spec, LaunchAction::Decline).await.is_ok(),
                d.is_ok()
            );
        }
    }
}

pub(super) fn guided_step(
    conn: &Connection,
    event: &crate::approval::guided::recovery::ResumeEvent,
) -> rusqlite::Result<Option<String>> {
    if !conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM coord_runs WHERE run_id=?1)",
        [&event.task],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(None);
    }
    conn.query_row("SELECT s.task_id FROM coord_runs r JOIN coord_run_steps s USING(run_id) WHERE r.run_id=?1 AND s.step_id=?2 AND r.principal=?3 AND r.session=?4",params![event.task,event.step,event.requester,event.session],|r|r.get(0)).map(Some)
}
