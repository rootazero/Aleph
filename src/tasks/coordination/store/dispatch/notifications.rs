//! Session-only settlement candidates. Each status transition invalidates
//! the previous candidate, including a retry that reopens a settled run.
use super::{db_err, Connection, Result, SqliteCoordTaskStore, WorkflowRun};
use crate::tasks::coordination::{CoordTaskStatus, TaskScope};

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS coord_workflow_notifications (
            generation INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id TEXT NOT NULL UNIQUE,
            retry_at INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS idx_workflow_notifications_due ON coord_workflow_notifications(retry_at);
         CREATE TRIGGER IF NOT EXISTS session_workflow_settlement
         AFTER UPDATE OF status ON coord_tasks
         WHEN NEW.team_id IS NULL AND NEW.scope_run IS NOT NULL AND NEW.status <> OLD.status
         BEGIN
            DELETE FROM coord_workflow_notifications WHERE run_id = NEW.scope_run;
            INSERT INTO coord_workflow_notifications(run_id)
            SELECT run_id FROM coord_workflow_runs
             WHERE run_id = NEW.scope_run AND root = NEW.scope_root AND awaiting_loop = 0
               AND NEW.status IN ('completed','failed','skipped','cancelled')
               AND json_type(snapshot, '$.notification_origin') = 'array';
         END;",
    )
}

impl SqliteCoordTaskStore {
    pub(crate) async fn workflow_notifications(&self) -> Result<Vec<(i64, WorkflowRun)>> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(db_err)?;
        let mut ready = Vec::new();
        let mut stmt = tx.prepare_cached(
            "SELECT n.generation, r.root, r.run_id, r.principal, r.scope, r.snapshot, r.task_ids
             FROM coord_workflow_notifications n CROSS JOIN coord_workflow_runs r
             WHERE r.run_id = n.run_id AND n.retry_at <= unixepoch() ORDER BY n.retry_at, n.generation LIMIT 128",
        ).map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    WorkflowRun {
                        root: row.get(1)?,
                        run: row.get(2)?,
                        principal: row.get(3)?,
                        scope: row.get(4)?,
                        snapshot: row.get(5)?,
                        tasks: Vec::new(),
                    },
                    row.get::<_, String>(6)?,
                ))
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        drop(stmt);
        for (generation, mut run, ids) in rows {
            let tasks = serde_json::from_str::<Vec<String>>(&ids)
                .map_err(db_err)
                .and_then(|ids| super::super::launch::load_all(&tx, &ids));
            match tasks {
                Ok(tasks) => run.tasks = tasks,
                Err(error) => {
                    tracing::warn!(%error, run_id = %run.run, "Could not load workflow settlement");
                    Self::defer_notification(&tx, generation)?;
                    continue;
                }
            }
            if !run.tasks.is_empty() && run.tasks.iter().all(|task| {
                matches!(&task.scope, TaskScope::Workflow { root, run: id, .. } if root == &run.root && id == &run.run)
                    && task.status.is_settled()
                    && !(task.status == CoordTaskStatus::Cancelled && task.metadata.get(crate::workflow::WORKFLOW_NOTIFIED_KEY).is_some())
            }) {
                ready.push((generation, run));
            } else {
                tx.execute("DELETE FROM coord_workflow_notifications WHERE generation=?1", [generation]).map_err(db_err)?;
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(ready)
    }

    /// Registries may still be starting when Core resumes the notification queue.
    pub(crate) async fn defer_workflow_notification(&self, generation: i64) -> Result<()> {
        let conn = self.conn.lock().await;
        Self::defer_notification(&conn, generation)
    }

    fn defer_notification(conn: &Connection, generation: i64) -> Result<()> {
        conn.execute("UPDATE coord_workflow_notifications SET retry_at = unixepoch() + 30 WHERE generation=?1", [generation]).map_err(db_err)?;
        Ok(())
    }

    /// Commit the one-shot claim immediately before I/O. A restart cannot
    /// replay an ambiguous send, even when another scheduler saw the same row.
    pub(crate) async fn claim_workflow_notification(&self, generation: i64) -> Result<bool> {
        let conn = self.conn.lock().await;
        Ok(conn
            .execute(
                "DELETE FROM coord_workflow_notifications WHERE generation=?1",
                [generation],
            )
            .map_err(db_err)?
            == 1)
    }
}
