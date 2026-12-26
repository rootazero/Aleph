//! CRUD methods for `SqliteCoordTaskStore` (create/get/update/list/delete).
//! Free functions delegated to by the thin `impl CoordTaskStore` in `mod.rs`.

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::helpers::{db_err, not_found_err, now_epoch};
use super::row_decode::{load_task, read_task_row};
use super::SqliteCoordTaskStore;
use crate::error::{AlephError, Result};
use crate::tasks::coordination::{
    managed_by_dispatcher, merge_boundary_metadata_patch, merge_metadata_patch, paused_from,
    task_execution_mode, ClaimId, ClaimedTask, CoordTask, CoordTaskFilter, CoordTaskStatus,
    CoordTaskUpdate, NewCoordTask, ReviewDisposition, ReviewTarget, ReviewVerdict, ScheduledClaim,
    ScheduledRunOutcome, SettlementDisposition, TaskControl, TaskMetadataUpdate,
    TaskReviewDecision, TaskReviewVerdict, TaskScope, EXECUTION_MODE_KEY, PAUSED_FROM_IN_PROGRESS,
    PAUSED_FROM_KEY, PAUSED_FROM_WAITING_REVIEW,
};
use crate::workflow::clarify::{
    CLARIFY_DELIVERED_AT_KEY, CLARIFY_DELIVERY_PENDING_KEY, CLARIFY_META_KEY, CLARIFY_OWNER,
};
use crate::workflow::compile::{
    WORKFLOW_DEFINITION_REVISION_KEY, WORKFLOW_RUN_ID_KEY, WORKFLOW_STEP_KEY,
};

/// Maximum number of task rows a single `list_tasks` call may materialise.
///
/// `coord_tasks` is only pruned by an explicit team deletion, so a
/// long-lived team grows without bound. Without a cap, one call decoded
/// EVERY matching row — each carrying the full description/result/metadata
/// JSON plus a `GROUP_CONCAT` of its dependency ids — while holding the
/// single connection mutex, so one large team blocked every other writer.
///
/// The cap is applied IN SQL (`LIMIT ?N`, the value is bound, never
/// interpolated), so the driver never decodes more rows than the caller
/// receives. The ordering stays deterministic (priority, then oldest-first,
/// then rowid), so a truncated listing is always the same prefix of the same
/// order, and truncation is never silent: the call logs a warning whenever
/// the window comes back full.
///
/// Known trade-off (deferred): consumers that need the COMPLETE task set
/// see a truncated list once a team holds more than `TASK_LIST_ROW_CAP`
/// tasks. The dispatcher settle sweep
/// (`teams/dispatcher/schedule/settle.rs`) groups the unfiltered listing by
/// workflow run id and needs every task of a run to decide "all settled";
/// with a truncated listing it can miss a run entirely or judge a partial
/// run settled. Fixing that needs pagination (a cursor on the filter), i.e.
/// a change to the `CoordTaskStore` trait that this module does not own.
///
/// The cap is therefore deliberately high: it exists to bound the memory a
/// single call can take (the defect being fixed), not to truncate a real
/// team's task set. The truncation is never silent - the call warns - but
/// the correct fix is the cursor above, which is a follow-up.
const TASK_LIST_ROW_CAP: usize = 10_000;

fn encode_updated_metadata(
    conn: &Connection,
    task: &CoordTask,
    mut metadata: serde_json::Value,
) -> crate::error::Result<String> {
    if task.team_id.is_none()
        && managed_by_dispatcher(&metadata)
        && super::runs_graph::is_personal_step(conn, &task.id).map_err(db_err)?
    {
        metadata[super::super::MANAGED_BY_KEY] = json!(super::runs_graph::PERSONAL_DISPATCHER);
    }
    serde_json::to_string(&metadata).map_err(db_err)
}

fn validate_dependencies(conn: &Connection, input: &NewCoordTask) -> Result<()> {
    for dependency in &input.blocked_by {
        let same_scope: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM coord_tasks t WHERE t.id=?1 AND t.team_id IS ?2
                    AND NOT EXISTS (SELECT 1 FROM coord_run_steps s WHERE s.task_id=t.id))",
                params![dependency, input.team_id],
                |row| row.get(0),
            )
            .map_err(db_err)?;
        if !same_scope {
            return Err(not_found_err(dependency));
        }
    }
    Ok(())
}

// Team scope has no root column. The server-stamped origin must agree with
// the active durable run and its actor. Metadata alone is never a binding.
fn recovery_root(scope: &TaskScope, input: &NewCoordTask) -> Option<String> {
    if let TaskScope::Team { .. } = scope {
        let root = crate::gateway::goal_budget::origin_session_from_metadata(&input.metadata)?;
        let bound = crate::session::continuity::export::bound_scope(&root)?;
        let actor = crate::scope::current_scope()?;
        if actor.owner_user_id != bound.scope.owner || actor.scope.render() != bound.scope.workspace
        {
            return None;
        }
        return Some(root);
    }
    scope.columns().0.map(str::to_owned)
}

pub(super) async fn create_task(
    store: &SqliteCoordTaskStore,
    scope: &TaskScope,
    mut input: NewCoordTask,
) -> crate::error::Result<CoordTask> {
    task_execution_mode(&input.metadata)?;
    // Round 11 (N1): the author the dispatcher later resolves fire-time
    // authority for. Stamped before the lock — it reads task-locals only.
    crate::tasks::coordination::stamp_task_author(&mut input.metadata);
    // Generate the id before cycle-check so we can pass it as the new node.
    if let Some(root) = recovery_root(scope, &input)
        .as_deref()
        .filter(|root| crate::session::continuity::export::bound_scope(root).is_some())
    {
        // Deterministic refusals must not leave evidence of a source that never
        // committed. Release the task lock before marking the session database,
        // then check mutable dependencies again in the insert transaction.
        if !scope.valid_for(input.team_id.as_deref()) {
            return Err(AlephError::invalid_input("Invalid coordination task scope"));
        }
        if !input.blocked_by.is_empty() {
            let mut seen = HashSet::new();
            if input.blocked_by.iter().any(|id| !seen.insert(id)) {
                return Err(AlephError::invalid_input("Duplicate task dependency"));
            }
            let conn = store.conn.lock().await;
            validate_dependencies(&conn, &input)?;
        }
        crate::session::continuity::export::mark_source(
            root,
            crate::session::continuity::Source::Task,
        )
        .map_err(db_err)?;
    }
    let id = uuid::Uuid::new_v4().to_string();

    // Acquire the lock FIRST. B6-04 (vacuous predicate CUT): the previous
    // call to `check_no_cycle_sync` here was structurally constant-true —
    // the new id is a fresh UUID minted three lines earlier and not yet
    // present in `coord_tasks`, so no `coord_task_dependencies` row can
    // reference it and the BFS can never hit `current == new_task_id`.
    // Cost was real (one prepare_cached per visited ancestor node, inside
    // the connection mutex, on every create), benefit was zero. The DAG is
    // acyclic by construction (edges are immutable after creation;
    // dag.rs:3-5). The structural invariant belongs in a doc comment on
    // `NewCoordTask::blocked_by` and a source-level guard that no other
    // INSERT site exists in `coord_task_dependencies`. If a future path
    // mutates edges on existing tasks, wire `check_no_cycle_sync` THERE —
    // that is where it stops being vacuous.
    let conn = store.conn.lock().await;

    let now = now_epoch();

    // Wrap task + dependency inserts in a transaction so partial
    // failure (e.g. FK violation on a dependency) doesn't leave an
    // orphaned task row. B6-01: use `unchecked_transaction()` instead of
    // hand-rolled BEGIN/COMMIT — the RAII guard rolls back on any early
    // return, INCLUDING a failed `tx.commit()`, which the literal form
    // returned `Err` from without rolling back. The connection is shared
    // process-wide with `SqliteSnapshotStore`, so a dangling transaction
    // poisoned every later write until restart.
    //
    // The transaction is scoped to its own block so the non-`Send` guard
    // cannot live past the `.await` on `emit_task_topic` below —
    // `Transaction` borrows the `Connection` via `RefCell` (rusqlite's
    // own safety net) and so is `!Send`, but `CoordTaskStore` requires
    // `dyn Future + Send`. `Transaction::commit` consumes `self`, so
    // Scoped block ensures `tx` is committed and dropped before subsequent operations.
    {
        let tx = conn.unchecked_transaction().map_err(db_err)?;

        validate_dependencies(&tx, &input)?;
        insert_task(&tx, &id, scope, &input, now)?;
        tx.commit().map_err(db_err)?;
    }

    // Return the fully loaded task (with derived status)
    let task = load_task(&conn, &id)
        .map_err(db_err)?
        .ok_or_else(|| db_err("task disappeared after insert"))?;
    drop(conn); // release lock before emit so subscribers aren't blocked
    store.emit_task_topic(&task, None, "created").await;
    Ok(task)
}

pub(super) async fn create_workflow_tasks(
    store: &SqliteCoordTaskStore,
    run_id: &str,
    mut inputs: Vec<NewCoordTask>,
) -> Result<Vec<CoordTask>> {
    let ids = workflow_task_ids(run_id, &inputs)?;
    let digest = workflow_request_digest(&inputs);
    for input in &mut inputs {
        task_execution_mode(&input.metadata)?;
        crate::tasks::coordination::stamp_task_author(&mut input.metadata);
    }

    let (created, tasks) = {
        let mut conn = store.conn.lock().await;
        // Serialize the receipt check and inserts with other database writers,
        // including another store connected to the same file.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let existing: Option<Vec<u8>> = tx
            .query_row(
                "SELECT request_digest FROM coord_workflow_runs WHERE run_id = ?1",
                [run_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let created = match existing {
            Some(existing) if existing.as_slice() == digest => false,
            Some(_) => {
                return Err(AlephError::invalid_input(format!(
                    "ordered workflow run '{run_id}' already has a different launch request"
                )));
            }
            None => {
                tx.execute(
                    "INSERT INTO coord_workflow_runs (run_id, request_digest) VALUES (?1, ?2)",
                    params![run_id, digest.as_slice()],
                )
                .map_err(db_err)?;
                let now = now_epoch();
                for (index, (id, input)) in ids.iter().zip(&mut inputs).enumerate() {
                    input.blocked_by = index
                        .checked_sub(1)
                        .map(|i| ids[i].clone())
                        .into_iter()
                        .collect();
                    let scope = TaskScope::legacy(input.team_id.as_deref());
                    insert_task(&tx, id, &scope, input, now)?;
                }
                true
            }
        };
        // Decode the task rows before commit: decoding failure also aborts
        // creation, and replay reads one consistent canonical snapshot.
        let mut tasks = Vec::with_capacity(ids.len());
        for id in ids {
            let task = load_task(&tx, &id).map_err(db_err)?.ok_or_else(|| {
                db_err(format!(
                    "ordered workflow run '{run_id}' is missing task '{id}'"
                ))
            })?;
            tasks.push(task);
        }
        tx.commit().map_err(db_err)?;
        (created, tasks)
    };
    if created {
        for task in &tasks {
            store.emit_task_topic(task, None, "created").await;
        }
    }
    Ok(tasks)
}

fn workflow_task_ids(run_id: &str, inputs: &[NewCoordTask]) -> Result<Vec<String>> {
    let nonempty = |value: &str| !value.trim().is_empty();
    let first = inputs.first().filter(|_| nonempty(run_id)).ok_or_else(|| {
        AlephError::invalid_input("ordered workflow requires a run ID and at least one step")
    })?;
    let team_id = first
        .team_id
        .as_deref()
        .filter(|value| nonempty(value))
        .ok_or_else(|| AlephError::invalid_input("ordered workflow requires a team ID"))?;
    let revision = first.metadata[WORKFLOW_DEFINITION_REVISION_KEY]
        .as_str()
        .filter(|value| nonempty(value))
        .ok_or_else(|| {
            AlephError::invalid_input("ordered workflow requires a definition revision")
        })?;
    let mut ids = Vec::with_capacity(inputs.len());
    let mut seen_steps = HashSet::with_capacity(inputs.len());
    let mut predecessor = None;
    for input in inputs {
        let step = input.metadata[WORKFLOW_STEP_KEY]
            .as_str()
            .filter(|value| nonempty(value))
            .ok_or_else(|| {
                AlephError::invalid_input("ordered workflow requires a logical step ID")
            })?;
        if !seen_steps.insert(step) {
            return Err(AlephError::invalid_input(format!(
                "ordered workflow repeats logical step '{step}'"
            )));
        }
        if input.team_id.as_deref() != Some(team_id)
            || input.metadata[WORKFLOW_RUN_ID_KEY].as_str() != Some(run_id)
            || input.metadata[WORKFLOW_DEFINITION_REVISION_KEY].as_str() != Some(revision)
        {
            return Err(AlephError::invalid_input(format!(
                "ordered workflow step '{step}' has a mismatched team, run ID, or definition revision"
            )));
        }
        if !input.blocked_by.iter().map(String::as_str).eq(predecessor)
            || super::super::acceptance::tolerate_failed_deps(&input.metadata)
        {
            return Err(AlephError::invalid_input(format!(
                "ordered workflow step '{step}' must require success of its preceding logical step (the first step has none)"
            )));
        }
        ids.push(super::launch::step_id(run_id, step));
        predecessor = Some(step);
    }
    Ok(ids)
}

pub(crate) use super::launch::step_id as workflow_task_id;
pub(super) fn workflow_request_digest(inputs: &[NewCoordTask]) -> [u8; 32] {
    let mut payload = serde_json::Value::Array(
        inputs
            .iter()
            .map(|task| {
                json!([
                    task.team_id,
                    task.subject,
                    task.description,
                    task.owner,
                    task.priority.as_str(),
                    task.blocked_by,
                    task.metadata,
                ])
            })
            .collect(),
    );
    // Canonicalize object keys recursively so metadata insertion order has
    // no effect even when serde_json uses its preserve_order feature.
    payload.sort_all_objects();
    Sha256::digest(payload.to_string()).into()
}

pub(super) fn insert_run_task(
    conn: &Connection,
    id: &str,
    input: &NewCoordTask,
    now: u64,
) -> Result<()> {
    insert_task(
        conn,
        id,
        &TaskScope::legacy(input.team_id.as_deref()),
        input,
        now,
    )
}

pub(super) fn insert_task(
    conn: &Connection,
    id: &str,
    scope: &TaskScope,
    input: &NewCoordTask,
    now: u64,
) -> Result<()> {
    if !scope.valid_for(input.team_id.as_deref()) {
        return Err(AlephError::invalid_input("Invalid coordination task scope"));
    }
    let (root, run, step) = scope.columns();
    let metadata_json = serde_json::to_string(&input.metadata).unwrap_or_else(|_| "{}".into());
    // Always store as 'pending' — Blocked is derived
    conn.execute(
        r#"
        INSERT INTO coord_tasks (id, team_id, subject, description, status, owner, priority, metadata, created_at, scope_root, scope_run, scope_step, recovery_scope)
        VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
        "#,
        params![
            id,
            input.team_id,
            input.subject,
            input.description,
            input.owner,
            input.priority.as_str(),
            metadata_json,
            now,
            root, run, step,
            recovery_root(scope,input).as_deref().and_then(crate::session::continuity::export::bound_scope)
                .map(|scope|serde_json::to_string(&scope)).transpose().map_err(db_err)?,
        ],
    )
    .map_err(db_err)?;

    // Insert dependency edges
    for dep_id in &input.blocked_by {
        conn.execute(
            "INSERT INTO coord_task_dependencies (task_id, depends_on) VALUES (?1, ?2)",
            params![id, dep_id],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

pub(super) async fn get_task(
    store: &SqliteCoordTaskStore,
    id: &str,
) -> crate::error::Result<Option<CoordTask>> {
    let conn = store.conn.lock().await;
    load_task(&conn, id).map_err(db_err)
}

pub(super) enum TaskWrite<'a> {
    Internal,
    Boundary,
    IfCurrent(&'a CoordTask),
    CompleteClaim(&'a CoordTask),
    Retry(&'a CoordTask),
    Settle(&'a ClaimedTask, RunRecord),
    Review(
        ReviewTarget,
        ReviewVerdict,
        super::super::ReviewerKind,
        Option<String>,
    ),
}

pub(super) struct RunRecord {
    checkpoint: String,
    status: super::super::TaskRunStatus,
    summary: Option<String>,
    error: Option<String>,
}

impl RunRecord {
    fn close(&self, tx: &Connection, claim: &ClaimedTask, stale: bool) -> Result<bool> {
        let status = if stale {
            super::super::TaskRunStatus::Abandoned
        } else {
            self.status
        };
        tx.execute(
            "UPDATE coord_task_runs SET status = ?1, ended_at = ?2, summary = COALESCE(?3, summary), error = ?4 \
             WHERE id = ?5 AND task_id = ?6 AND status = 'running' \
             AND (?7 OR dispatch_result IS NULL OR dispatch_result = ?8)",
            params![
                status.as_str(),
                now_epoch(),
                self.summary,
                self.error,
                claim.claim_id().as_str(),
                claim.task.id,
                stale,
                self.checkpoint
            ],
        )
        .map(|rows| rows != 0)
        .map_err(db_err)
    }
}

pub(super) async fn settle_scheduled_run(
    store: &SqliteCoordTaskStore,
    claim: &ClaimedTask,
    outcome: ScheduledRunOutcome,
) -> Result<SettlementDisposition> {
    if claim.task.claim_id.as_ref() != Some(claim.claim_id()) {
        return Ok(SettlementDisposition::Stale);
    }
    let record = RunRecord {
        checkpoint: serde_json::to_string(&outcome).map_err(db_err)?,
        status: outcome.status,
        summary: outcome.summary,
        error: outcome.error,
    };
    Ok(
        match update_task(
            store,
            &claim.id,
            outcome.update,
            TaskWrite::Settle(claim, record),
        )
        .await?
        {
            Some(_) => SettlementDisposition::Applied,
            None => SettlementDisposition::Stale,
        },
    )
}

pub(super) async fn review_task_attempt(
    store: &SqliteCoordTaskStore,
    target: ReviewTarget,
    decision: TaskReviewDecision,
) -> Result<ReviewDisposition> {
    let (verdict, status, result) = match decision.verdict {
        TaskReviewVerdict::Approve => (ReviewVerdict::Approved, CoordTaskStatus::Completed, None),
        TaskReviewVerdict::Fail { replacement_result } => (
            ReviewVerdict::Rejected,
            CoordTaskStatus::Failed,
            replacement_result,
        ),
        TaskReviewVerdict::Requeue => (ReviewVerdict::Rejected, CoordTaskStatus::Pending, None),
    };
    let update = CoordTaskUpdate {
        status: Some(status),
        result,
        ..Default::default()
    };
    let id = target.task.id.clone();
    let write = TaskWrite::Review(
        target,
        verdict,
        decision.reviewer_kind,
        decision.reviewer_id,
    );
    Ok(match update_task(store, &id, update, write).await? {
        Some(task) => {
            if let Some(team_id) = task.team_id {
                crate::capability::collaboration::review_committed(team_id);
            }
            ReviewDisposition::Applied
        }
        None => ReviewDisposition::Stale,
    })
}

pub(super) async fn update_task(
    store: &SqliteCoordTaskStore,
    id: &str,
    mut update: CoordTaskUpdate,
    write: TaskWrite<'_>,
) -> Result<Option<CoordTask>> {
    use crate::workflow::control::{authorize_step, require_direction, WorkflowAction, UNKNOWN};
    if let TaskWrite::Retry(observed) = &write {
        if let super::super::TaskScope::Workflow { run, .. } = &observed.scope {
            let Some(current) = get_task(store, id).await? else {
                return Ok(None);
            };
            if current.scope != observed.scope || current.claim_id != observed.claim_id {
                return Ok(None);
            }
            authorize_step(store, &current).await?;
            let observed = &current;
            let unknown = !observed.metadata[UNKNOWN].is_null();
            require_direction(run, WorkflowAction::Retry, unknown)?;
            if unknown
                && !observed.claim_id.as_ref().is_some_and(|claim| {
                    observed.metadata[UNKNOWN].as_str() == Some(claim.as_str())
                })
            {
                return Err(AlephError::invalid_input(
                    "Workflow dispatch receipt does not match the paused attempt",
                ));
            }
            if observed.status != CoordTaskStatus::Failed
                && !(unknown && observed.status == CoordTaskStatus::Paused)
            {
                return Err(AlephError::invalid_input("Workflow step is not retryable"));
            }
        }
    }
    let (previous, task) = {
        let mut conn = store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let Some(previous) = load_task(&tx, id).map_err(db_err)? else {
            return match write {
                TaskWrite::IfCurrent(_)
                | TaskWrite::CompleteClaim(_)
                | TaskWrite::Retry(_)
                | TaskWrite::Settle(..)
                | TaskWrite::Review(..) => Ok(None),
                _ => Err(not_found_err(id)),
            };
        };
        let retry = matches!(write, TaskWrite::Retry(_));
        let boundary = matches!(write, TaskWrite::Boundary);
        let workflow = matches!(previous.scope, super::super::TaskScope::Workflow { .. });
        if workflow && (boundary || matches!(write, TaskWrite::Internal)) {
            return Err(AlephError::invalid_input(
                "Use workflow controls for workflow steps",
            ));
        }
        // A user pause allows a running attempt to finish. Any subsequent
        // retry (including a withdrawn intent) must wait for explicit resume.
        if matches!(write, TaskWrite::Settle(..))
            && update.status == Some(CoordTaskStatus::Pending)
            && paused_from(&previous.metadata) == Some(super::super::PAUSED_FROM_IN_PROGRESS)
        {
            update.status = Some(CoordTaskStatus::Paused);
        }
        let complete_claim = matches!(write, TaskWrite::CompleteClaim(_) | TaskWrite::Settle(..));
        let observed = match &write {
            TaskWrite::IfCurrent(task)
            | TaskWrite::CompleteClaim(task)
            | TaskWrite::Retry(task) => Some(*task),
            TaskWrite::Settle(claim, _) => Some(&claim.task),
            TaskWrite::Review(target, ..) => Some(&target.task),
            _ => None,
        };
        if let Some(observed) = observed {
            if previous.scope != observed.scope {
                return Ok(None);
            }
            // Cancelling an upstream changes Blocked to Unsatisfiable without
            // changing the downstream row. Both still denote stored pending.
            let queue_status = |status| {
                matches!(status, CoordTaskStatus::Pending | CoordTaskStatus::Blocked)
                    || (update.status == Some(CoordTaskStatus::Cancelled)
                        && status == CoordTaskStatus::Unsatisfiable)
            };
            let status_matches = previous.status == observed.status
                || (!retry && queue_status(previous.status) && queue_status(observed.status));
            let lock_matches = previous.locked_by == observed.locked_by
                && previous.locked_at == observed.locked_at;
            let expired_claim_lock = !retry
                && (observed.claim_id.is_some() || observed.status == CoordTaskStatus::InProgress)
                && observed.locked_by.is_some()
                && previous.locked_by.is_none()
                && previous.locked_at.is_none();
            let orphan_pause_changed = matches!(write, TaskWrite::CompleteClaim(_))
                && matches!(
                    update.status,
                    Some(CoordTaskStatus::Pending | CoordTaskStatus::Paused)
                )
                && previous.metadata.get(PAUSED_FROM_KEY) != observed.metadata.get(PAUSED_FROM_KEY);
            let same_attempt = previous.team_id == observed.team_id
                && previous.created_at == observed.created_at
                && previous.owner == observed.owner
                && previous.claim_id == observed.claim_id;
            if !same_attempt
                || !status_matches
                || !(lock_matches || expired_claim_lock)
                || orphan_pause_changed
                || (workflow
                    && (previous.metadata[UNKNOWN] != observed.metadata[UNKNOWN]
                        || previous.metadata["human_approval_required"]
                            != observed.metadata["human_approval_required"]))
                || previous.started_at != observed.started_at
                || [
                    CLARIFY_META_KEY,
                    CLARIFY_DELIVERY_PENDING_KEY,
                    CLARIFY_DELIVERED_AT_KEY,
                ]
                .iter()
                .any(|key| previous.metadata.get(*key) != observed.metadata.get(*key))
            {
                if let TaskWrite::Settle(claim, record) = &write {
                    let member_submitted = same_attempt
                        && (previous.status == CoordTaskStatus::WaitingReview
                            || (previous.status == CoordTaskStatus::Paused
                                && paused_from(&previous.metadata)
                                    == Some(PAUSED_FROM_WAITING_REVIEW)));
                    record.close(
                        &tx,
                        claim,
                        !(member_submitted || super::runs::has_review(&tx, claim)?),
                    )?;
                    tx.commit().map_err(db_err)?;
                }
                return Ok(None);
            }
        }
        if let TaskWrite::Settle(claim, record) = &write {
            if !record.close(&tx, claim, false)? {
                return Ok(None);
            }
            // A confirmed pre-start failure has no child transcript. Drop its
            // placeholder atomically with settlement, including queue timeouts.
            if workflow
                && record.status != super::super::TaskRunStatus::Completed
                && !update
                    .metadata
                    .as_ref()
                    .is_some_and(|patch| !patch.0[UNKNOWN].is_null())
            {
                super::dispatch::forget_unstarted(&tx, claim.claim_id().as_str())?;
            }
            // The claim snapshot can predate either Pause or Resume. Persist the
            // actual failure and its backoff, but park any retry while paused.
            if workflow
                && update.status == Some(CoordTaskStatus::Pending)
                && paused_from(&previous.metadata) == Some(PAUSED_FROM_IN_PROGRESS)
            {
                update.status = Some(CoordTaskStatus::Paused);
            }
        }
        if workflow && matches!(write, TaskWrite::IfCurrent(_)) {
            match update.status {
                Some(CoordTaskStatus::Cancelled) => {
                    super::runs::abandon_current(&tx, &previous, "Workflow step cancelled")?;
                }
                Some(CoordTaskStatus::Paused) if previous.status == CoordTaskStatus::InProgress => {
                    if super::dispatch::has_reservation(&tx, &previous)? {
                        // Keep the current claim eligible for reconciliation and settlement.
                        update.status = None;
                    } else {
                        super::runs::abandon_current(
                            &tx,
                            &previous,
                            "Workflow paused before dispatch",
                        )?;
                    }
                }
                _ => {}
            }
        }

        if let TaskWrite::Review(target, verdict, kind, reviewer_id) = &write {
            if super::super::acceptance::require_grounding(&previous.metadata)
                != super::super::acceptance::require_grounding(&target.task.metadata)
                || !super::runs::apply_review(&tx, target, *verdict, *kind, reviewer_id.as_deref())?
            {
                return Ok(None);
            }
        }

        // A concurrent retry can target a different question. Check the receipt inside
        // the same immediate transaction that writes the answer and releases Collect.
        if let Some(request) = update
            .metadata
            .as_ref()
            .and_then(|patch| patch.0["workflow_answer"]["request"].as_str())
        {
            let used: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM coord_runs r JOIN coord_run_steps s USING(run_id)
                 JOIN coord_tasks t ON t.id=s.task_id WHERE r.principal=?1 AND r.session=?2
                 AND json_extract(t.metadata,'$.workflow_answer.request')=?3)",
                    rusqlite::params![
                        previous.metadata["author_user_id"].as_str(),
                        previous.metadata["origin_session"].as_str(),
                        request
                    ],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            if used {
                return Ok(None);
            }
        }
        if retry && previous.status == CoordTaskStatus::InProgress {
            return Err(AlephError::invalid_input(
                "Cannot retry an in-progress task",
            ));
        }
        if boundary
            && (super::runs_graph::task_run(&tx, id)?.is_some()
                || update
                    .metadata
                    .as_ref()
                    .is_some_and(|edit| super::super::run::reserves_run_fields(&edit.0)))
        {
            return Err(AlephError::invalid_input("Use the run's task operations"));
        }
        if let Some(TaskMetadataUpdate(patch)) = &update.metadata {
            // A null value deletes the declaration under merge-patch semantics.
            if !patch[EXECUTION_MODE_KEY].is_null() {
                task_execution_mode(patch)?;
            }
        }
        let now = now_epoch();
        let metadata = if retry {
            update.status = Some(CoordTaskStatus::Pending);
            update.result = Some(String::new());
            let mut metadata =
                super::super::retry::with_retry_budget_reset_at(previous.metadata.clone(), now);
            if workflow {
                if let Some(map) = metadata.as_object_mut() {
                    map.remove(UNKNOWN);
                    map.remove(PAUSED_FROM_KEY);
                }
            }
            Some(metadata)
        } else {
            update.metadata.take().map(|edit| {
                if boundary {
                    merge_boundary_metadata_patch(&previous.metadata, edit.0)
                } else {
                    merge_metadata_patch(&previous.metadata, edit.0)
                }
            })
        };
        if boundary {
            let managed = managed_by_dispatcher(&previous.metadata);
            if update.status == Some(CoordTaskStatus::InProgress) && managed {
                return Err(AlephError::invalid_input(
                    "Dispatcher-managed tasks are started by the scheduler",
                ));
            }
            if metadata
                .as_ref()
                .is_some_and(|value| managed_by_dispatcher(value) != managed)
            {
                return Err(AlephError::invalid_input(
                    "Task updates cannot change dispatcher ownership",
                ));
            }
        }
        let mut sets: Vec<String> = Vec::new();
        let mut values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
        let mut idx = 1usize;
        let exits_claim = previous.claim_id.is_some()
            && update.status.is_some_and(|status| {
                status != previous.status && status != CoordTaskStatus::InProgress
            });
        if retry || complete_claim || exits_claim {
            sets.push("locked_by = NULL, locked_at = NULL".to_string());
        }
        if update
            .status
            .is_some_and(|status| status == CoordTaskStatus::Pending || status.is_blocked_like())
        {
            sets.push("claim_id = NULL".to_string());
        }

        if let Some(ref status) = update.status {
            // Never store 'blocked' or 'unsatisfiable' (both derived at
            // query time; from_stored rejects them) — map to pending so
            // the row stays readable.
            let store_status = if status.is_blocked_like() {
                "pending"
            } else {
                status.as_str()
            };
            sets.push(format!("status = ?{idx}"));
            values.push(Box::new(store_status.to_string()));
            idx += 1;

            if *status == CoordTaskStatus::InProgress {
                sets.push(format!("started_at = ?{idx}"));
                values.push(Box::new(now));
                idx += 1;
            }
            if *status == CoordTaskStatus::Completed {
                sets.push(format!("completed_at = ?{idx}"));
                values.push(Box::new(now));
                idx += 1;
            }
        }

        if let Some(ref owner) = update.owner {
            sets.push(format!("owner = ?{idx}"));
            values.push(Box::new(owner.clone()));
            idx += 1;
        }

        if let Some(ref result) = update.result {
            sets.push(format!("result = ?{idx}"));
            values.push(Box::new(result.clone()));
            idx += 1;
        }

        if let Some(metadata) = metadata.filter(|value| value != &previous.metadata) {
            sets.push(format!("metadata = ?{idx}"));
            values.push(Box::new(encode_updated_metadata(&tx, &previous, metadata)?));
            idx += 1;
        }

        if sets.is_empty() {
            return Ok(Some(previous));
        }

        let sql = format!(
            "UPDATE coord_tasks SET {} WHERE id = ?{idx}",
            sets.join(", ")
        );
        values.push(Box::new(id.to_string()));
        let params_ref: Vec<&dyn rusqlite::types::ToSql> =
            values.iter().map(|v| v.as_ref()).collect();
        tx.execute(&sql, params_ref.as_slice()).map_err(db_err)?;
        let task = load_task(&tx, id)
            .map_err(db_err)?
            .ok_or_else(|| not_found_err(id))?;
        tx.commit().map_err(db_err)?;
        (previous, task)
    };
    // The broadcast verb reflects the TRANSITION, not the row's resting state:
    // a metadata/owner/result-only write on an already-terminal task must not
    // re-broadcast TeamTaskCompleted/TeamTaskFailed. Downstream listeners
    // treat those verbs as fresh terminal transitions — TeamNotifier's
    // completion claim would re-fire "Team work complete" (even after a
    // FAILED run) and duplicate failure alerts whenever a marker stamp (e.g.
    // `workflow_notified`, clarify delivery markers) lands on a settled task.
    let verb = if update.status.is_some() {
        match task.status {
            CoordTaskStatus::Completed => "completed",
            CoordTaskStatus::Failed => "failed",
            CoordTaskStatus::Cancelled => "cancelled",
            CoordTaskStatus::WaitingReview => "waiting_review",
            CoordTaskStatus::Skipped => "skipped",
            CoordTaskStatus::Paused => "paused",
            _ => "updated",
        }
    } else {
        "updated"
    };
    store.emit_task_topic(&task, Some(&previous), verb).await;
    Ok(Some(task))
}

pub(super) async fn control_task(
    store: &SqliteCoordTaskStore,
    id: &str,
    control: TaskControl,
) -> Result<CoordTaskStatus> {
    use CoordTaskStatus::{Paused, Pending, WaitingReview};

    let (previous, task, target) = {
        let mut conn = store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let previous = load_task(&tx, id)
            .map_err(db_err)?
            .ok_or_else(|| not_found_err(&format!("task {id}")))?;
        if matches!(previous.scope, super::super::TaskScope::Workflow { .. }) {
            return Err(AlephError::invalid_input(
                "Use workflow controls for workflow steps",
            ));
        }
        let target = match (control, previous.status) {
            (TaskControl::Pause, Paused) => return Ok(Paused),
            (TaskControl::Pause, status) if status == Pending || status.is_blocked_like() => Paused,
            (TaskControl::Resume, Paused) => match paused_from(&previous.metadata) {
                Some(PAUSED_FROM_WAITING_REVIEW) => WaitingReview,
                _ => Pending,
            },
            (TaskControl::Pause, status) => return Err(AlephError::invalid_input(format!(
                "Cannot pause task in status '{status}' — only pending/blocked/unsatisfiable may be paused"
            ))),
            (TaskControl::Resume, status) => return Err(AlephError::invalid_input(format!(
                "Cannot resume task in status '{status}' — only paused tasks may be resumed"
            ))),
        };
        let metadata = merge_metadata_patch(&previous.metadata, json!({ PAUSED_FROM_KEY: null }));
        let metadata = encode_updated_metadata(&tx, &previous, metadata)?;
        tx.execute(
            "UPDATE coord_tasks SET status = ?1, metadata = ?2, \
             claim_id = CASE WHEN ?1 = 'pending' THEN NULL ELSE claim_id END WHERE id = ?3",
            params![target.as_str(), metadata, id],
        )
        .map_err(db_err)?;
        let task = load_task(&tx, id)
            .map_err(db_err)?
            .ok_or_else(|| not_found_err(&format!("task {id}")))?;
        tx.commit().map_err(db_err)?;
        (previous, task, target)
    };
    let verb = match target {
        Paused => "paused",
        WaitingReview => "waiting_review",
        _ => "updated",
    };
    store.emit_task_topic(&task, Some(&previous), verb).await;
    Ok(target)
}

const PERSONAL_STEP_SQL: &str = "EXISTS (
    SELECT 1 FROM coord_run_steps s JOIN coord_runs r ON s.run_id=r.run_id
    WHERE s.task_id=t.id AND json_extract(r.spec, '$.snapshot.launch_version')=1
    AND json_type(r.spec, '$.target.personal')='object')";

fn scheduled_personal_step(conn: &Connection, id: &str) -> Result<bool> {
    conn.query_row(
        &format!("SELECT {PERSONAL_STEP_SQL} FROM coord_tasks t WHERE t.id=?1"),
        [id],
        |row| row.get(0),
    )
    .map_err(db_err)
}

pub(super) async fn claim_scheduled_task(
    store: &SqliteCoordTaskStore,
    selected: &CoordTask,
    claim: ScheduledClaim,
) -> Result<Option<ClaimedTask>> {
    claim_scheduled_task_at(store, selected, claim, now_epoch()).await
}

pub(super) async fn claim_scheduled_task_at(
    store: &SqliteCoordTaskStore,
    selected: &CoordTask,
    claim: ScheduledClaim,
    now: u64,
) -> Result<Option<ClaimedTask>> {
    if selected.scope.columns().0.is_some() {
        return Ok(None);
    }
    claim_with_admission(store, selected, claim, Some(now), || Ok(())).await
}

pub(super) async fn claim_scoped_at(
    store: &SqliteCoordTaskStore,
    scope: &TaskScope,
    selected: &CoordTask,
    claim: ScheduledClaim,
    now: u64,
) -> Result<Option<ClaimedTask>> {
    if !matches!(scope, TaskScope::Team { .. } | TaskScope::Workflow { .. })
        || scope != &selected.scope
    {
        return Ok(None);
    }
    claim_with_admission(store, selected, claim, Some(now), || Ok(())).await
}

pub(in crate::tasks::coordination) async fn claim_with_admission<G: Send>(
    store: &SqliteCoordTaskStore,
    selected: &CoordTask,
    claim: ScheduledClaim,
    now: Option<u64>,
    admit: impl FnOnce() -> Result<G> + Send,
) -> Result<Option<ClaimedTask>> {
    let now = now.unwrap_or_else(now_epoch);
    let scope = &selected.scope;
    let Some(owner) = selected.owner.as_deref() else {
        return Ok(None);
    };
    let claim_id = ClaimId(uuid::Uuid::new_v4().to_string());
    let (previous, task) = {
        let mut conn = store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let Some(previous) = load_task(&tx, &selected.id).map_err(db_err)? else {
            return Ok(None);
        };
        if matches!(scope, TaskScope::Unattributed) && !scheduled_personal_step(&tx, &selected.id)?
        {
            return Ok(None);
        }
        if &previous.scope != scope
            || previous.status != CoordTaskStatus::Pending
            || previous.locked_by.is_some()
            || previous.owner.as_deref() != Some(owner)
            || previous.team_id != selected.team_id
            || previous.created_at != selected.created_at
            || previous.subject != selected.subject
            || previous.description != selected.description
            || previous.dependencies != selected.dependencies
            || previous.metadata != selected.metadata
        {
            return Ok(None);
        }
        if let TaskScope::Workflow { root, run, .. } = scope {
            // Earlier builds could leave the pause stamp on a pending retry.
            if paused_from(&previous.metadata).is_some() {
                return Ok(None);
            }
            let waiting = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM coord_workflow_runs WHERE root=?1 AND run_id=?2 AND awaiting_loop=1)",
                params![root, run], |row| row.get::<_, bool>(0),
            ).map_err(db_err)?;
            if waiting {
                return Ok(None);
            }
        }
        let (target, started_at, lock_owner, metadata) = match claim {
            ScheduledClaim::Run => (CoordTaskStatus::InProgress, Some(now), owner, None),
            ScheduledClaim::Clarification => {
                let metadata = merge_metadata_patch(
                    &previous.metadata,
                    json!({ CLARIFY_DELIVERY_PENDING_KEY: now }),
                );
                let metadata = encode_updated_metadata(&tx, &previous, metadata)?;
                (
                    CoordTaskStatus::Paused,
                    previous.started_at,
                    CLARIFY_OWNER,
                    Some(metadata),
                )
            }
        };
        if !super::guided_dispatch_allowed(&tx, &selected.id)? {
            return Ok(None);
        }
        if !super::swarm::charge_claim(&tx, &selected.id)? {
            tx.commit().map_err(db_err)?;
            return Ok(None);
        }
        if matches!(claim, ScheduledClaim::Run) {
            tx.execute(
                "INSERT INTO coord_task_runs (id, task_id, agent_id, started_at, status, dispatch_phase) \
                 VALUES (?1, ?2, ?3, ?4, 'running', 'intent')",
                params![claim_id.as_str(), selected.id, owner, now],
            )
            .map_err(db_err)?;
            if matches!(scope, TaskScope::Unattributed) {
                tx.execute("INSERT INTO workflow_archive_dispatches(dispatch,run,step,attempt)
                SELECT ?1,s.run_id,s.step_id,(SELECT count(*) FROM coord_task_runs WHERE task_id=?2)
                FROM coord_run_steps s JOIN workflow_archive_targets a ON s.run_id=a.run WHERE s.task_id=?2",
                params![claim_id.as_str(),selected.id]).map_err(db_err)?;
            }
        }
        tx.execute(
            "UPDATE coord_tasks SET status = ?1, started_at = ?2, locked_by = ?3, \
             locked_at = ?4, metadata = COALESCE(?5, metadata), claim_id = ?6 WHERE id = ?7",
            params![
                target.as_str(),
                started_at,
                lock_owner,
                now,
                metadata,
                claim_id.as_str(),
                selected.id
            ],
        )
        .map_err(db_err)?;
        let task = load_task(&tx, &selected.id)
            .map_err(db_err)?
            .ok_or_else(|| not_found_err(&format!("task {}", selected.id)))?;
        // Admission may have closed while this claim waited for SQLite.
        // Roll the task and attempt back together if its source has stopped.
        // Retain the lifecycle read permit through commit. The database lock
        // was acquired first, so a queued SQLite waiter has no admission yet.
        let _permit = admit()?;
        #[cfg(test)]
        let _ = super::super::runtime::BEFORE_COMMIT.try_with(|hook| hook());
        tx.commit().map_err(db_err)?;
        (previous, task)
    };
    let verb = match claim {
        ScheduledClaim::Run => "updated",
        ScheduledClaim::Clarification => "paused",
    };
    store.emit_task_topic(&task, Some(&previous), verb).await;
    Ok(Some(ClaimedTask {
        task,
        claim: claim_id,
    }))
}

pub(super) async fn list_tasks(
    store: &SqliteCoordTaskStore,
    filter: CoordTaskFilter,
) -> crate::error::Result<Vec<CoordTask>> {
    let conn = store.conn.lock().await;
    let (tasks, _) = list_tasks_at(&conn, filter, TASK_LIST_ROW_CAP)?;
    Ok(tasks)
}

pub(super) fn list_tasks_at(
    conn: &Connection,
    filter: CoordTaskFilter,
    row_cap: usize,
) -> crate::error::Result<(Vec<CoordTask>, bool)> {
    list_tasks_in_window(conn, filter, TaskListWindow::General(row_cap))
}

pub(super) fn list_workflow_tasks_at(
    conn: &Connection,
    run_id: &str,
) -> crate::error::Result<Vec<CoordTask>> {
    list_tasks_in_window(
        conn,
        CoordTaskFilter::default(),
        TaskListWindow::Workflow(run_id),
    )
    .map(|(tasks, _)| tasks)
}

pub(super) async fn list_scoped(
    store: &SqliteCoordTaskStore,
    filter: CoordTaskFilter,
    window: TaskListWindow<'_>,
) -> Result<Vec<CoordTask>> {
    let conn = store.conn.lock().await;
    list_tasks_in_window(&conn, filter, window).map(|(tasks, _)| tasks)
}
pub(super) fn select_tasks(
    conn: &Connection,
    filter: CoordTaskFilter,
    selection: &crate::tasks::coordination::run::TaskSelection,
) -> Result<Vec<CoordTask>> {
    list_tasks_in_window(conn, filter, TaskListWindow::Selected(selection)).map(|(tasks, _)| tasks)
}

#[derive(Clone, Copy)]
pub(super) enum TaskListWindow<'a> {
    Exact(&'a TaskScope),
    Teams,
    Run(&'a str, &'a str),
    General(usize),
    Selected(&'a crate::tasks::coordination::run::TaskSelection),
    Workflow(&'a str),
}

fn list_tasks_in_window(
    conn: &Connection,
    filter: CoordTaskFilter,
    window: TaskListWindow<'_>,
) -> crate::error::Result<(Vec<CoordTask>, bool)> {
    let mut where_clauses: Vec<String> = Vec::new();
    let mut values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
    let mut idx = 1usize;

    let filter_blocked = filter.status == Some(CoordTaskStatus::Blocked);
    let filter_pending = filter.status == Some(CoordTaskStatus::Pending);
    let filter_unsatisfiable = filter.status == Some(CoordTaskStatus::Unsatisfiable);

    if let Some(ref status) = filter.status {
        // Blocked, Unsatisfiable and Pending are all stored as 'pending';
        // they are separated in the post-query pass below.
        if status.is_blocked_like() || *status == CoordTaskStatus::Pending {
            where_clauses.push(format!("t.status = ?{idx}"));
            values.push(Box::new("pending".to_string()));
            idx += 1;
        } else {
            where_clauses.push(format!("t.status = ?{idx}"));
            values.push(Box::new(status.as_str().to_string()));
            idx += 1;
        }
    }

    if let Some(ref team_id) = filter.team_id {
        where_clauses.push(format!("t.team_id = ?{idx}"));
        values.push(Box::new(team_id.clone()));
        idx += 1;
    }

    let mut restrict = |field: &str, value: &str| {
        where_clauses.push(format!("t.{field} = ?{idx}"));
        values.push(Box::new(value.to_owned()));
        idx += 1;
    };
    let row_cap = match window {
        TaskListWindow::Exact(scope) => {
            match scope {
                TaskScope::Session { root } => {
                    restrict("scope_root", root);
                    where_clauses.push("t.scope_run IS NULL".into());
                }
                TaskScope::Workflow { root, run, step } => {
                    restrict("scope_root", root);
                    restrict("scope_run", run);
                    restrict("scope_step", step);
                }
                TaskScope::Team { team } => restrict("team_id", team),
                TaskScope::Unattributed => return Ok((Vec::new(), false)),
            }
            TASK_LIST_ROW_CAP as i64
        }
        TaskListWindow::Run(root, run) => {
            restrict("scope_root", root);
            restrict("scope_run", run);
            -1
        }
        TaskListWindow::Teams => {
            where_clauses.push("t.team_id IS NOT NULL AND trim(t.team_id) <> ''".into());
            TASK_LIST_ROW_CAP as i64
        }
        TaskListWindow::General(cap) => cap as i64,
        TaskListWindow::Selected(selection) => {
            use crate::tasks::coordination::run::{RunSpec, TaskSelection};
            let legacy = "NOT EXISTS (SELECT 1 FROM coord_run_steps s WHERE s.task_id=t.id)";
            match selection {
                TaskSelection::Scheduler => where_clauses.push(format!(
                    "t.scope_root IS NULL AND (t.team_id IS NOT NULL OR {PERSONAL_STEP_SQL})"
                )),
                TaskSelection::Visible { teams } => {
                    let mut allowed = Vec::new();
                    let mut stmt = conn
                        .prepare(
                            "SELECT run_id, spec FROM coord_runs WHERE principal=?1 AND session=?2",
                        )
                        .map_err(db_err)?;
                    let mut rows = stmt
                        .query(params![
                            crate::gateway::visibility::ambient_principal(),
                            crate::tools::turn_context::current_session_key()
                        ])
                        .map_err(db_err)?;
                    while let Some(row) = rows.next().map_err(db_err)? {
                        let spec: RunSpec =
                            serde_json::from_str(&row.get::<_, String>(1).map_err(db_err)?)
                                .map_err(db_err)?;
                        if spec.personal_access() {
                            allowed.push(row.get::<_, String>(0).map_err(db_err)?);
                        }
                    }
                    let team = if let Some(ids) = teams {
                        values.push(Box::new(serde_json::to_string(ids).map_err(db_err)?));
                        idx += 1;
                        format!("t.team_id IN (SELECT value FROM json_each(?{}))", idx - 1)
                    } else {
                        format!("t.team_id IS NOT NULL AND {legacy}")
                    };
                    where_clauses.push(format!("(({team}) OR (t.team_id IS NULL AND t.scope_root IS NULL AND t.id IN
                        (SELECT task_id FROM coord_run_steps WHERE run_id IN (SELECT value FROM json_each(?{idx})))))"));
                    values.push(Box::new(serde_json::to_string(&allowed).map_err(db_err)?));
                    idx += 1;
                }
            }
            TASK_LIST_ROW_CAP as i64
        }
        TaskListWindow::Workflow(run_id) => {
            // Explicit status/control lookups must still see personal workflows.
            // Keep the legacy settlement index and its background scan unchanged.
            let personal: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM coord_runs WHERE run_id=?1
                 AND json_extract(spec,'$.kind')='workflow'
                 AND json_type(spec,'$.target.personal')='object')",
                    [run_id],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            if personal {
                where_clauses.push(format!(
                    "t.team_id IS NULL AND t.id IN
                    (SELECT task_id FROM coord_run_steps WHERE run_id=?{idx})"
                ));
            } else {
                where_clauses.push("t.team_id IS NOT NULL AND trim(t.team_id) <> ''".into());
                let run_id_sql = super::workflow_settlement::run_id_sql("t.metadata");
                where_clauses.push(format!("({run_id_sql}) = ?{idx}"));
            }
            values.push(Box::new(run_id.to_string()));
            idx += 1;
            -1 // SQLite imposes no row limit.
        }
    };
    let where_sql = if where_clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", where_clauses.join(" AND "))
    };

    // SQL side of the derived-status rule. `Blocked`, `Unsatisfiable` and
    // `Pending` are all stored as 'pending' and separated AFTER the query,
    // so a raw `LIMIT` would spend its window on rows the caller then
    // discards (the dispatcher's pending scan would starve on blocked
    // rows). These HAVING clauses pre-filter with a deliberately LOOSE
    // superset of the Rust rule in `row_decode::derive_status`:
    //
    //   pending       -> unresolved == 0 OR the tolerate flag is set
    //   blocked       -> unresolved > 0
    //   unsatisfiable -> dead > 0
    //
    // A loose superset is the safe direction: SQL may return a row the
    // Rust pass then drops, but it can never hide a row the Rust rule
    // would keep. The Rust pass stays authoritative.
    //
    // The tolerate flag mirrors `acceptance::tolerate_failed_deps`: only a
    // JSON boolean `true` counts (`json_type`, not `json_extract`, so the
    // number 1 reads as false exactly like `serde_json::Value::as_bool`).
    let tolerate_expr = format!(
        "(CASE WHEN json_valid(t.metadata) \
         THEN COALESCE(json_type(t.metadata, '$.{key}') = 'true', 0) \
         ELSE 0 END)",
        key = crate::tasks::coordination::acceptance::TOLERATE_FAILED_DEPS_METADATA_KEY
    );
    let having_sql = if filter_blocked {
        "HAVING unresolved_parents > 0".to_string()
    } else if filter_unsatisfiable {
        "HAVING dead_parents > 0 OR (t.scope_run IS NOT NULL AND unresolved_parents > 0)"
            .to_string()
    } else if filter_pending {
        format!("HAVING (unresolved_parents = 0 OR {tolerate_expr})")
    } else {
        String::new()
    };

    // Row cap, bound as a parameter (never interpolated into the SQL).
    values.push(Box::new(row_cap));
    let limit_idx = idx;

    // Single pass: tasks + unresolved-parent count + a CSV of dependency ids.
    // GROUP_CONCAT keeps the dependency list inline so we avoid the per-task
    // load_dependencies() round-trip used previously.
    //
    // Ordering: highest priority first so a kanban column surfaces the most
    // urgent work at the top, then oldest-created first as a stable
    // tiebreaker, then `rowid` so tasks created within the same second
    // (the timestamps have whole-second granularity) still have ONE
    // deterministic order instead of SQLite's scan order. Priority is
    // stored as text, so a CASE maps it to a rank.
    let sql = format!(
        r#"
        SELECT
            t.id, t.team_id, t.subject, t.description, t.status, t.owner,
            t.priority, t.result, t.metadata, t.created_at, t.started_at,
            t.completed_at, t.locked_by, t.locked_at, t.claim_id, t.scope_root, t.scope_run, t.scope_step,
            COALESCE(SUM(CASE WHEN d.task_id IS NOT NULL AND (dep.id IS NULL OR dep.status NOT IN ('completed', 'skipped')) THEN 1 ELSE 0 END), 0) AS unresolved_parents,
            COALESCE(SUM(CASE WHEN dep.status IN ('failed', 'cancelled') THEN 1 ELSE 0 END), 0) AS dead_parents,
            -- Ordered by insertion, which IS the declared order: `create_task`
            -- inserts `blocked_by` in the order the template listed it, and the
            -- table is a rowid table. Without the ORDER BY, SQLite returned the
            -- covering index's order — dependency-id (uuid) order — so a
            -- three-way fan-in presented its inputs to the synthesis node in an
            -- order that changed every time the same template was
            -- re-materialised. (`GROUP_CONCAT(x ORDER BY y)` needs SQLite
            -- >= 3.44; rusqlite is `bundled`, so the version is ours.)
            GROUP_CONCAT(d.depends_on ORDER BY d.edge_order) AS dep_ids
        FROM coord_tasks t
        LEFT JOIN coord_scoped_edges d ON d.task_id = t.id
        LEFT JOIN coord_tasks dep ON dep.id = d.depends_on
        {where_sql}
        GROUP BY t.id
        {having_sql}
        ORDER BY
            CASE t.priority
                WHEN 'critical' THEN 0
                WHEN 'high' THEN 1
                WHEN 'normal' THEN 2
                WHEN 'low' THEN 3
                ELSE 2
            END ASC,
            t.created_at ASC,
            t.rowid ASC
        LIMIT ?{limit_idx}
        "#
    );

    let params_ref: Vec<&dyn rusqlite::types::ToSql> = values.iter().map(|v| v.as_ref()).collect();
    let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;

    let rows = stmt
        .query_map(params_ref.as_slice(), |row| {
            let mut task = read_task_row(conn, row)?;
            let unresolved: i64 = row.get("unresolved_parents")?;
            let dead: i64 = row.get("dead_parents")?;
            let dep_csv: Option<String> = row.get("dep_ids")?;
            task.dependencies = dep_csv
                .map(|s| {
                    s.split(',')
                        .filter(|x| !x.is_empty())
                        .map(|x| x.to_string())
                        .collect()
                })
                .unwrap_or_default();
            task.status = if task.status == CoordTaskStatus::Pending && unresolved > 0 {
                if crate::tasks::coordination::acceptance::tolerate_failed_deps(&task.metadata) {
                    // Opted out of the dead-dependency rule: a failed/cancelled
                    // upstream will never deliver, so it stops blocking rather
                    // than killing the branch. `unresolved - dead` is what is
                    // still capable of arriving — the same partition
                    // `row_decode::has_live_unresolved_deps` expresses as a
                    // query, kept as arithmetic here because this pass already
                    // counts both sets in one scan.
                    if unresolved - dead > 0 {
                        CoordTaskStatus::Blocked
                    } else {
                        CoordTaskStatus::Pending
                    }
                } else if dead > 0 {
                    // A terminally-failed dependency makes the task permanently
                    // stuck (Unsatisfiable); otherwise it is merely Blocked.
                    CoordTaskStatus::Unsatisfiable
                } else {
                    CoordTaskStatus::Blocked
                }
            } else {
                task.status
            };
            super::row_decode::refine_blocked(conn, &mut task)?;
            Ok(task)
        })
        .map_err(db_err)?;

    let mut tasks = Vec::new();
    let mut window_rows = 0usize;
    for row in rows {
        let task = row.map_err(db_err)?;
        window_rows += 1;
        if filter_blocked && task.status != CoordTaskStatus::Blocked {
            continue;
        }
        if filter_unsatisfiable && task.status != CoordTaskStatus::Unsatisfiable {
            continue;
        }
        if filter_pending && task.status != CoordTaskStatus::Pending {
            continue;
        }
        tasks.push(task);
    }

    // Truncation is never silent: a full window means the SQL LIMIT cut
    // the result set, so callers that need every task must be told.
    let capped = matches!(window, TaskListWindow::General(cap) if window_rows >= cap);
    if capped && matches!(window, TaskListWindow::General(TASK_LIST_ROW_CAP)) {
        tracing::warn!(
            cap = row_cap,
            team_id = filter.team_id.as_deref().unwrap_or("<all teams>"),
            status = filter.status.as_ref().map(|s| s.as_str()),
            returned = tasks.len(),
            "list_tasks: row cap reached, the task list is TRUNCATED"
        );
    }

    Ok((tasks, capped))
}

pub(super) async fn delete_team_tasks(
    store: &SqliteCoordTaskStore,
    team_id: &str,
) -> crate::error::Result<usize> {
    let conn = store.conn.lock().await;
    let n = conn
        .execute(
            "DELETE FROM coord_tasks WHERE team_id = ?1",
            params![team_id],
        )
        .map_err(db_err)?;
    Ok(n)
}
