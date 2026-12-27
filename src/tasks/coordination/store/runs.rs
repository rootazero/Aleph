//! Run history and review queries for `SqliteCoordTaskStore`.
//! Free functions delegated to by the thin `impl CoordTaskStore` in `mod.rs`.

use rusqlite::{params, Connection, OptionalExtension};

use super::helpers::{db_err, now_epoch};
use super::SqliteCoordTaskStore;
use crate::tasks::coordination::{
    recovery::DispatchEvidence, verdict_admissible, ClaimId, ClaimedTask, CoordTask, CoordTaskRun,
    ReviewTarget, ReviewVerdict, ReviewerKind, ScheduledRunOutcome, TaskRunStatus,
};

/// Maximum number of run rows one `list_task_runs` call may materialise.
///
/// `coord_task_runs` grows one row per dispatch attempt and nothing prunes
/// it, so a single long-lived task could force an unbounded read (every row
/// with its summary and error text) while holding the connection mutex.
/// The window keeps the NEWEST attempts — the ones the recovery budget, the
/// retry ladder and the handoff recovery section reason about — and returns
/// them in ascending order, so `runs.last()` still is the latest attempt and
/// the failure counters still see the recent history.
const RUN_HISTORY_ROW_CAP: usize = 200;

/// Read an optional TEXT column while keeping the three failure shapes apart.
///
/// `row.get(idx).ok()` collapses "the column is NULL", "the column holds a
/// non-TEXT value" and "the column does not exist" into a single `None`, so
/// a verdict written by a newer build (or stored with another type) read
/// back as "never reviewed" — silently, on the very audit trail whose
/// purpose is to say what was reviewed. `get_ref` tells them apart: NULL is
/// a genuine "not set", a wrong value type is logged and treated as unset,
/// and a missing column is an error that propagates instead of quietly
/// blanking the record.
fn read_optional_text_column(
    row: &rusqlite::Row<'_>,
    index: usize,
    column: &str,
) -> rusqlite::Result<Option<String>> {
    match row.get_ref(index)? {
        rusqlite::types::ValueRef::Null => Ok(None),
        rusqlite::types::ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => Ok(Some(text.to_string())),
            Err(e) => {
                tracing::warn!(
                    column,
                    error = %e,
                    "coord_task_runs: review column is not valid UTF-8, treating as unset"
                );
                Ok(None)
            }
        },
        other => {
            tracing::warn!(
                column,
                value = ?other,
                "coord_task_runs: review column is not TEXT, treating as unset"
            );
            Ok(None)
        }
    }
}

#[cfg(test)]
pub(super) async fn start_task_run(
    store: &SqliteCoordTaskStore,
    task_id: &str,
    agent_id: &str,
) -> crate::error::Result<String> {
    let conn = store.conn.lock().await;
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_epoch();
    conn.execute(
        "INSERT INTO coord_task_runs (id, task_id, agent_id, started_at, status) \
         VALUES (?1, ?2, ?3, ?4, 'running')",
        params![id, task_id, agent_id, now],
    )
    .map_err(db_err)?;
    Ok(id)
}

#[cfg(test)]
pub(super) async fn finish_task_run(
    store: &SqliteCoordTaskStore,
    run_id: &str,
    status: TaskRunStatus,
    summary: Option<String>,
    error: Option<String>,
) -> crate::error::Result<()> {
    if run_id.is_empty() {
        return Ok(());
    }
    let conn = store.conn.lock().await;
    let now = now_epoch();
    let affected = conn
        .execute(
            "UPDATE coord_task_runs \
             SET ended_at = ?1, status = ?2, summary = ?3, error = ?4 \
             WHERE id = ?5",
            params![now, status.as_str(), summary, error, run_id],
        )
        .map_err(db_err)?;
    if affected == 0 {
        return Err(db_err(format!("task run not found: {run_id}")));
    }
    Ok(())
}

/// Close only the current attempt, leaving settled history and receipts intact.
pub(super) fn abandon_current(
    tx: &Connection,
    task: &CoordTask,
    reason: &str,
) -> crate::error::Result<()> {
    if let Some(claim) = &task.claim_id {
        tx.execute(
            "UPDATE coord_task_runs SET status = 'abandoned', ended_at = ?1, error = ?2
             WHERE id = ?3 AND task_id = ?4 AND status = 'running'",
            params![now_epoch(), reason, claim.as_str(), task.id],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

/// Older cancellations left a running attempt with no scheduler left to settle it.
/// Match both IDs so neither team history nor superseded claims are swept up.
pub(super) fn repair_cancelled_workflow_runs(conn: &Connection) -> crate::error::Result<()> {
    conn.execute(
        "UPDATE coord_task_runs AS r SET status = 'abandoned', ended_at = ?1,
             error = COALESCE(r.error, 'Workflow step cancelled')
         FROM coord_tasks AS t WHERE t.scope_run IS NOT NULL AND t.team_id IS NULL
         AND t.status = 'cancelled' AND r.id = t.claim_id AND r.task_id = t.id
         AND r.status = 'running'",
        [now_epoch()],
    )
    .map_err(db_err)?;
    Ok(())
}

pub(super) async fn abandon_orphaned_runs(
    store: &SqliteCoordTaskStore,
    live_run_ids: &[String],
) -> crate::error::Result<usize> {
    let conn = store.conn.lock().await;
    let now = now_epoch();
    // Only the exact registered attempts can still finish after this sweep.
    let placeholders = vec!["?"; live_run_ids.len()].join(", ");
    let sql = format!(
        "UPDATE coord_task_runs \
         SET status = 'abandoned', ended_at = ?1, error = ?2 \
         WHERE status = 'running' AND task_id IN (SELECT id FROM coord_tasks WHERE team_id IS NOT NULL AND trim(team_id) <> ''){}",
        if live_run_ids.is_empty() {
            String::new()
        } else {
            format!(" AND id NOT IN ({placeholders})")
        }
    );
    let janitor_error = crate::tasks::coordination::RUN_ABANDONED_BY_JANITOR_ERROR;
    let mut params: Vec<&dyn rusqlite::ToSql> = vec![&now, &janitor_error];
    for id in live_run_ids {
        params.push(id);
    }
    let affected = conn.execute(&sql, params.as_slice()).map_err(db_err)?;
    Ok(affected)
}

pub(super) async fn stamp_abandoned_run_summary(
    store: &SqliteCoordTaskStore,
    task: &CoordTask,
    summary: &str,
) -> crate::error::Result<bool> {
    if summary.trim().is_empty() {
        // An empty summary is not a partial output; writing it would turn the
        // "did this attempt leave anything behind" question into a permanent
        // yes-with-nothing-in-it.
        return Ok(false);
    }
    let conn = store.conn.lock().await;
    // The crashed attempt is the newest row that never reached
    // `finish_task_run` (`running`) or that the run-row janitor closed
    // (`abandoned`) — and only while it has no summary of its own, so a
    // re-stamp on a later tick cannot overwrite the first, fuller reading, and
    // a completed attempt's deliverable is never replaced by a fragment.
    let affected = conn
        .execute(
            r#"
            UPDATE coord_task_runs
            SET summary = ?1
            WHERE id = (
                SELECT id FROM coord_task_runs
                WHERE task_id = ?2
                  AND (id = ?3 OR (?3 IS NULL AND EXISTS (
                      SELECT 1 FROM coord_tasks WHERE id = ?2 AND claim_id IS NULL
                  )))
                  AND status IN ('running', 'abandoned')
                  AND (summary IS NULL OR summary = '')
                ORDER BY started_at DESC, rowid DESC
                LIMIT 1
            )
            "#,
            params![
                summary,
                task.id,
                task.claim_id.as_ref().map(|id| id.as_str())
            ],
        )
        .map_err(db_err)?;
    Ok(affected > 0)
}

pub(super) async fn list_task_runs(
    store: &SqliteCoordTaskStore,
    task_id: &str,
    before: Option<&ClaimId>,
) -> crate::error::Result<Vec<CoordTaskRun>> {
    let conn = store.conn.lock().await;
    // `started_at` has whole-second granularity, so two attempts of the same
    // task started in the same second tie — `rowid` (insertion order) is the
    // deterministic tiebreak that makes "the latest attempt" and the listing
    // order unambiguous instead of SQLite's scan order.
    //
    // For recovery context, apply the current attempt's insertion boundary
    // before the cap so its own row and successors never enter prior history.
    // The outer query emits the selected attempts oldest first.
    let cap = RUN_HISTORY_ROW_CAP as i64;
    let mut stmt = conn
        .prepare_cached(
            "SELECT id, task_id, agent_id, started_at, ended_at, status, summary, error, \
                    review_verdict, reviewer_kind, reviewer_id \
             FROM coord_task_runs \
             WHERE task_id = ?1 \
               AND rowid IN ( \
                   SELECT rowid FROM coord_task_runs \
                   WHERE task_id = ?1 \
                     AND (?3 IS NULL OR rowid < (SELECT rowid FROM coord_task_runs WHERE id = ?3)) \
                   ORDER BY started_at DESC, rowid DESC \
                   LIMIT ?2 \
               ) \
             ORDER BY started_at ASC, rowid ASC",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![task_id, cap, before.map(ClaimId::as_str)], |row| {
            let status_str: String = row.get(5)?;
            let status = TaskRunStatus::from_stored(&status_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("unknown task run status: {status_str}"),
                    )),
                )
            })?;
            let review_verdict_text = read_optional_text_column(row, 8, "review_verdict")?;
            let reviewer_kind_text = read_optional_text_column(row, 9, "reviewer_kind")?;
            let reviewer_id = read_optional_text_column(row, 10, "reviewer_id")?;
            Ok(CoordTaskRun {
                id: row.get(0)?,
                task_id: row.get(1)?,
                agent_id: row.get(2)?,
                started_at: row.get(3)?,
                ended_at: row.get(4)?,
                status,
                summary: row.get(6)?,
                error: row.get(7)?,
                review_verdict: match review_verdict_text {
                    Some(text) => match ReviewVerdict::from_stored(&text) {
                        Some(verdict) => Some(verdict),
                        None => {
                            tracing::warn!(
                                task_id,
                                verdict = %text,
                                "coord_task_runs: unknown review verdict, treating as unreviewed"
                            );
                            None
                        }
                    },
                    None => None,
                },
                reviewer_kind: match reviewer_kind_text {
                    Some(text) => match ReviewerKind::from_stored(&text) {
                        Some(kind) => Some(kind),
                        None => {
                            tracing::warn!(
                                task_id,
                                reviewer_kind = %text,
                                "coord_task_runs: unknown reviewer kind, treating as unset"
                            );
                            None
                        }
                    },
                    None => None,
                },
                reviewer_id,
            })
        })
        .map_err(db_err)?;
    let mut runs = Vec::new();
    for r in rows {
        runs.push(r.map_err(db_err)?);
    }
    Ok(runs)
}

fn latest_run_id(conn: &Connection, task_id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT id FROM coord_task_runs WHERE task_id = ?1
         ORDER BY started_at DESC, rowid DESC LIMIT 1",
        [task_id],
        |row| row.get(0),
    )
    .optional()
}

pub(super) fn has_review(
    tx: &Connection,
    claim: &super::super::ClaimedTask,
) -> crate::error::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM coord_task_runs WHERE id = ?1 AND task_id = ?2 AND review_verdict IS NOT NULL)",
        params![claim.claim_id().as_str(), claim.id],
        |row| row.get(0),
    ).map_err(db_err)
}

fn can_review_open_submission(task: &CoordTask) -> bool {
    task.claim_id.is_some() && task.status == super::super::CoordTaskStatus::WaitingReview
}

pub(super) async fn read_review_target(
    store: &SqliteCoordTaskStore,
    observed: &CoordTask,
) -> crate::error::Result<Option<ReviewTarget>> {
    let workflow = matches!(observed.scope, super::super::TaskScope::Workflow { .. });
    if !verdict_admissible(observed.status)
        || (workflow
            && (observed.status != super::super::CoordTaskStatus::WaitingReview
                || observed.claim_id.is_none()))
    {
        return Ok(None);
    }
    let conn = store.conn.lock().await;
    let run_id = match observed.claim_id.as_ref() {
        Some(claim) => claim.as_str().to_owned(),
        None => match latest_run_id(&conn, &observed.id).map_err(db_err)? {
            Some(id) => id,
            None => return Ok(None),
        },
    };
    let eligible = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM coord_task_runs WHERE id = ?1 AND task_id = ?2
         AND ((ended_at IS NOT NULL AND status <> 'running') OR (?4 AND status = 'running'))
         AND (NOT ?5 OR status = 'completed')
         AND (review_verdict IS NULL OR ?3))",
            params![
                run_id,
                observed.id,
                observed.claim_id.is_none(),
                !workflow && can_review_open_submission(observed),
                workflow
            ],
            |row| row.get::<_, bool>(0),
        )
        .map_err(db_err)?;
    Ok(eligible.then(|| ReviewTarget {
        task: observed.clone(),
        run_id,
        workflow_permit: None,
    }))
}

pub(super) fn apply_review(
    tx: &Connection,
    target: &ReviewTarget,
    verdict: ReviewVerdict,
    reviewer_kind: ReviewerKind,
    reviewer_id: Option<&str>,
) -> crate::error::Result<bool> {
    if matches!(target.task.scope, super::super::TaskScope::Workflow { .. })
        && target.workflow_permit.is_none()
    {
        return Ok(false);
    }
    if target.task.metadata["human_approval_required"] == true
        && reviewer_kind != ReviewerKind::User
    {
        return Err(crate::error::AlephError::invalid_input(
            "Workflow review requires user approval",
        ));
    }
    if reviewer_kind == ReviewerKind::LeadAgent
        && reviewer_id.is_some()
        && target.task.owner.as_deref() == reviewer_id
    {
        return Err(crate::error::AlephError::invalid_input(
            "An executor cannot review its own attempt",
        ));
    }
    if !verdict_admissible(target.task.status) {
        return Ok(false);
    }
    if target.task.claim_id.is_none()
        && latest_run_id(tx, &target.task.id)
            .map_err(db_err)?
            .as_deref()
            != Some(&target.run_id)
    {
        return Ok(false);
    }
    let applied = tx
        .execute(
            "UPDATE coord_task_runs SET review_verdict = ?1,
         reviewer_kind = CASE WHEN review_verdict IS NULL THEN ?2 ELSE reviewer_kind END,
         reviewer_id = CASE WHEN review_verdict IS NULL THEN ?3 ELSE reviewer_id END
         WHERE id = ?4 AND task_id = ?5
         AND ((ended_at IS NOT NULL AND status <> 'running') OR (?7 AND status = 'running'))
         AND (NOT ?8 OR status = 'completed')
         AND (review_verdict IS NULL OR (?6 AND review_verdict = ?1))",
            params![
                verdict.as_str(),
                reviewer_kind.as_str(),
                reviewer_id,
                target.run_id,
                target.task.id,
                target.task.claim_id.is_none(),
                can_review_open_submission(&target.task),
                target.workflow_permit.is_some(),
            ],
        )
        .map_err(db_err)?;
    if applied != 0 {
        if let Some(permit) = &target.workflow_permit {
            for note in permit.comments() {
                super::comments::insert_comment(
                    tx,
                    &target.task.id,
                    reviewer_id.unwrap_or_default(),
                    note,
                )?;
            }
        }
    }
    Ok(applied != 0)
}

// The run primary key is also the executor's dispatch ID. A claim can cross
// the send boundary only once, and only while the task still points at it.
pub(super) async fn begin_dispatch(
    store: &SqliteCoordTaskStore,
    claim: &ClaimedTask,
) -> crate::error::Result<bool> {
    let conn = store.conn.lock().await;
    if !super::guided_dispatch_allowed(&conn, &claim.id)? {
        return Ok(false);
    }
    conn.execute(
        "UPDATE coord_task_runs SET dispatch_phase='sent' WHERE id=?1 AND task_id=?2
        AND status='running' AND dispatch_phase='intent' AND EXISTS
        (SELECT 1 FROM coord_tasks WHERE id=?2 AND claim_id=?1 AND status='in_progress'
         AND locked_by=?3 AND locked_at=?4 AND owner=?3 AND subject=?5 AND description=?6
         AND json_extract(metadata, '$.paused_from') IS NULL)",
        params![
            claim.claim_id().as_str(),
            claim.id,
            claim.owner,
            claim.locked_at,
            claim.subject,
            claim.description
        ],
    )
    .map(|n| n == 1)
    .map_err(db_err)
}

pub(super) async fn record_dispatch_result(
    store: &SqliteCoordTaskStore,
    claim: &ClaimedTask,
    outcome: &ScheduledRunOutcome,
) -> crate::error::Result<bool> {
    let result = serde_json::to_string(outcome).map_err(db_err)?;
    let conn = store.conn.lock().await;
    conn.execute(
        "UPDATE coord_task_runs SET dispatch_result=?3 WHERE id=?1 AND task_id=?2
        AND status='running' AND dispatch_result IS NULL AND dispatch_phase='sent'",
        params![claim.claim_id().as_str(), claim.id, result],
    )
    .map(|n| n == 1)
    .map_err(db_err)
}

pub(super) async fn dispatch_evidence(
    store: &SqliteCoordTaskStore,
    claim: &ClaimedTask,
) -> crate::error::Result<DispatchEvidence> {
    let mut conn = store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(db_err)?;
    let args = params![claim.claim_id().as_str(), claim.id];
    // Withdraw an unsent intent under the same writer lock used by begin_dispatch.
    // A crash between withdrawal and reset remains provably safe to requeue.
    tx.execute(
        "UPDATE coord_task_runs SET dispatch_phase='withdrawn' WHERE id=?1 AND task_id=?2
        AND status='running' AND dispatch_phase='intent'",
        args,
    )
    .map_err(db_err)?;
    let row = tx
        .query_row(
            "SELECT dispatch_phase, dispatch_result FROM coord_task_runs
        WHERE id=?1 AND task_id=?2 AND status='running'",
            args,
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                ))
            },
        )
        .optional()
        .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    Ok(match row {
        Some((Some(phase), None)) if phase == "withdrawn" => DispatchEvidence::NeverSent,
        Some((Some(phase), Some(result))) if phase == "sent" => serde_json::from_str(&result)
            .map(DispatchEvidence::Finished)
            .unwrap_or(DispatchEvidence::Unknown),
        _ => DispatchEvidence::Unknown,
    })
}
