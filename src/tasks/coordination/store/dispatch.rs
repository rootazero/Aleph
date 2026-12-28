//! Workflow-only reads and the durable send boundary. Generic task metadata
//! never identifies a run, its owner, a step or a prior dispatch.
mod ledger;
mod notifications;
pub use ledger::DispatchRef;

use super::{helpers::db_err, row_decode::load_task, SqliteCoordTaskStore};
use crate::error::{AlephError, Result};
use crate::tasks::coordination::{ClaimedTask, CoordTask, TaskScope};
use rusqlite::{params, Connection, TransactionBehavior};

pub(crate) struct WorkflowRun {
    pub root: String,
    pub run: String,
    pub principal: String,
    pub scope: String,
    pub snapshot: String,
    pub tasks: Vec<CoordTask>,
}

pub(super) fn migrate(conn: &Connection) -> Result<()> {
    notifications::migrate(conn).map_err(db_err)?;
    ledger::migrate(conn).map_err(db_err)?;
    super::runs::repair_cancelled_workflow_runs(conn)
}

/// A reservation may already have produced external effects, even if the
/// provider has not reported a child yet. Check it in the control transaction.
pub(super) fn has_reservation(conn: &Connection, task: &CoordTask) -> Result<bool> {
    let Some(claim) = &task.claim_id else {
        return Ok(false);
    };
    ledger::lookup(conn, claim.as_str())
        .map(|row| row.is_some())
        .map_err(db_err)
}

pub(super) fn forget_unstarted(conn: &Connection, dispatch: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM workflow_archive_dispatches WHERE dispatch=?1 AND NOT EXISTS
         (SELECT 1 FROM workflow_archive_children WHERE dispatch=?1)",
        [dispatch],
    )
    .map_err(db_err)?;
    Ok(())
}

/// Identify the preceding sent attempt, skipping only proven unsent intents.
/// A stale ticket is an error, never permission to start with new defaults.
pub(super) fn interrupted_dispatch(
    conn: &Connection,
    claim: &ClaimedTask,
) -> Result<Option<String>> {
    conn.query_row(
        "SELECT (SELECT CASE WHEN prior.status='abandoned' AND prior.dispatch_result IS NULL THEN prior.id END
           FROM coord_task_runs prior LEFT JOIN coord_workflow_dispatches d ON d.dispatch_id=prior.id
           WHERE prior.task_id=t.id AND prior.rowid < active.rowid
             AND (prior.dispatch_phase='sent' OR d.phase IN ('active','unknown','dispatching'))
           ORDER BY prior.rowid DESC LIMIT 1)
         FROM coord_tasks t JOIN coord_task_runs active ON active.id=t.claim_id AND active.task_id=t.id
         WHERE t.id=?1 AND t.claim_id=?2 AND t.status='in_progress' AND active.status='running'
           AND t.locked_by=active.agent_id AND t.locked_at IS NOT NULL",
        params![claim.id, claim.claim_id().as_str()], |row| row.get(0),
    ).map_err(db_err)
}

impl SqliteCoordTaskStore {
    /// Coalesce committed changes. The startup/periodic scan also covers other
    /// connections, notifications racing startup and process loss after commit.
    pub fn notify_workflows(&self) {
        self.workflow_changed.notify_one();
    }

    pub(crate) async fn workflow_changed(&self) {
        self.workflow_changed.notified().await;
    }

    pub async fn workflow_dispatch(&self, id: &str) -> Result<Option<DispatchRef>> {
        let conn = self.conn.lock().await;
        ledger::lookup(&conn, id).map_err(db_err)
    }

    pub(crate) async fn workflow_runs_due(&self) -> Result<Vec<WorkflowRun>> {
        // Cover paused-only runs on startup and subsequent scans. Allow the
        // bounded channel attempt time to finish before reclaiming its claim.
        let cutoff = super::helpers::now_epoch()
            .saturating_sub(crate::workflow::clarify::DELIVERY_TIMEOUT_SECS * 2);
        super::clarify::recover_interrupted(self, cutoff).await?;
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(db_err)?;
        let mut runs = tx
            .prepare_cached(
                "SELECT root, run_id, principal, scope, snapshot
                 FROM coord_workflow_runs AS r JOIN (
                    SELECT DISTINCT scope_run, scope_root FROM coord_tasks INDEXED BY idx_workflow_ready
                    WHERE team_id IS NULL AND scope_run IS NOT NULL AND status IN ('pending', 'in_progress')
                 ) d ON r.run_id = d.scope_run AND r.root = d.scope_root
                 WHERE root IS NOT NULL AND principal IS NOT NULL AND scope IS NOT NULL
                   AND revision IS NOT NULL AND message_id IS NOT NULL
                   AND awaiting_loop = 0 AND snapshot IS NOT NULL",
            )
            .map_err(db_err)?;
        let mut ids = tx
            .prepare_cached(
                "SELECT id FROM coord_tasks WHERE scope_root = ?1
            AND scope_run = ?2 AND team_id IS NULL ORDER BY created_at, id",
            )
            .map_err(db_err)?;
        let rows = runs
            .query_map([], |row| {
                Ok(WorkflowRun {
                    root: row.get(0)?,
                    run: row.get(1)?,
                    principal: row.get(2)?,
                    scope: row.get(3)?,
                    snapshot: row.get(4)?,
                    tasks: Vec::new(),
                })
            })
            .map_err(db_err)?;
        let mut due = Vec::new();
        for row in rows {
            let mut run = row.map_err(db_err)?;
            let keys = ids
                .query_map(params![run.root, run.run], |row| row.get::<_, String>(0))
                .map_err(db_err)?;
            for key in keys {
                if let Some(task) = load_task(&tx, &key.map_err(db_err)?).map_err(db_err)? {
                    run.tasks.push(task);
                }
            }
            due.push(run);
        }
        Ok(due)
    }

    /// The scoped claim owns the canonical dispatch UUID. If Core stopped
    /// after claiming but before reserving, recovery can still reserve it once.
    pub(crate) fn workflow_claim(task: CoordTask) -> Option<ClaimedTask> {
        let claim = task.claim_id.clone()?;
        Some(ClaimedTask { task, claim })
    }

    pub(crate) async fn dispatch_ref(&self, claim: &ClaimedTask) -> Result<DispatchRef> {
        let TaskScope::Workflow { root, run, step } = &claim.scope else {
            return Err(AlephError::invalid_input("Missing workflow claim scope"));
        };
        let id = claim.claim_id().as_str();
        let conn = self.conn.lock().await;
        let attempt = conn
            .query_row(
                "SELECT count(*) FROM coord_task_runs WHERE task_id = ?1
            AND rowid <= (SELECT rowid FROM coord_task_runs WHERE id = ?2 AND task_id = ?1)",
                params![claim.id, id],
                |row| row.get::<_, u32>(0),
            )
            .map_err(db_err)?;
        if attempt == 0 || !uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id) {
            return Err(AlephError::invalid_input("Missing workflow attempt"));
        }
        Ok(DispatchRef {
            root: root.clone(),
            run: run.clone(),
            step: step.clone(),
            attempt,
            parent_session: root.clone(),
            dispatch_id: id.to_owned(),
        })
    }

    pub(crate) async fn reserve_workflow_dispatch(
        &self,
        dispatch: &DispatchRef,
        task: &str,
        child: &str,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let Some(row) = load_task(&tx, task).map_err(db_err)? else {
            return Ok(false);
        };
        if !matches!(&row.scope, TaskScope::Workflow { root, run, step }
            if root == &dispatch.root && run == &dispatch.run && step == &dispatch.step)
        {
            return Ok(false);
        }
        let inserted = ledger::reserve(&tx, dispatch, task, child).map_err(db_err)?;
        if inserted {
            super::archive::bind_dispatch(
                &tx,
                &dispatch.run,
                &dispatch.step,
                dispatch.attempt,
                &dispatch.dispatch_id,
            )?;
        }
        tx.commit().map_err(db_err)?;
        Ok(inserted)
    }

    pub(crate) async fn dispatch_current(&self, dispatch: &DispatchRef) -> Result<bool> {
        let conn = self.conn.lock().await;
        ledger::current(&conn, dispatch).map_err(db_err)
    }

    pub(crate) async fn dispatch_phase(&self, dispatch: &DispatchRef, phase: &str) -> Result<()> {
        let mut conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let updated = tx
            .execute(
                "UPDATE coord_workflow_dispatches SET phase = ?1
            WHERE dispatch_id = ?2 AND root = ?3 AND run = ?4 AND step = ?5 AND attempt = ?6
                    AND phase IN ('dispatching', 'active')",
                params![
                    phase,
                    dispatch.dispatch_id,
                    dispatch.root,
                    dispatch.run,
                    dispatch.step,
                    dispatch.attempt
                ],
            )
            .map_err(db_err)?;
        if updated == 1 && phase == "refused" {
            forget_unstarted(&tx, &dispatch.dispatch_id)?;
        }
        tx.commit().map_err(db_err)
    }
}
