//! Session workflow questions share neither the team scan nor its redelivery policy.
use super::{helpers::db_err, row_decode::load_task, SqliteCoordTaskStore};
use crate::error::Result;
use crate::tasks::coordination::{CoordTask, CoordTaskStore};
use crate::workflow::clarify::{self, CLARIFY_OWNER};
use rusqlite::params;

pub(super) async fn questions(
    store: &SqliteCoordTaskStore,
    root: &str,
    principal: &str,
    scope: &str,
    session_created_at: i64,
) -> Result<Vec<CoordTask>> {
    let conn = store.conn.lock().await;
    let mut query = conn
        .prepare_cached(
            "SELECT t.id FROM coord_tasks t JOIN coord_workflow_runs r
           ON r.root=t.scope_root AND r.run_id=t.scope_run
         WHERE t.scope_root=?1 AND r.principal=?2 AND r.scope=?3
           AND r.message_id IS NOT NULL AND r.revision IS NOT NULL AND r.awaiting_loop=0
           AND t.team_id IS NULL AND t.status='paused' AND t.owner=?4 AND t.claim_id IS NOT NULL
           AND json_extract(r.snapshot, '$.session_created_at')=?5
           AND EXISTS (SELECT 1 FROM json_each(r.task_ids) WHERE value=t.id)",
        )
        .map_err(db_err)?;
    let ids = query
        .query_map(
            params![root, principal, scope, CLARIFY_OWNER, session_created_at],
            |row| row.get::<_, String>(0),
        )
        .map_err(db_err)?;
    let mut tasks = Vec::new();
    for id in ids {
        if let Some(task) = load_task(&conn, &id.map_err(db_err)?).map_err(db_err)? {
            if clarify::awaiting_reply(&task) {
                tasks.push(task);
            }
        }
    }
    Ok(tasks)
}

/// An absent receipt cannot distinguish a crash before send from one after
/// transport acceptance. Fence both; only an explicit risk-aware retry may send again.
pub(super) async fn recover_interrupted(store: &SqliteCoordTaskStore, cutoff: u64) -> Result<()> {
    let interrupted = {
        let conn = store.conn.lock().await;
        let mut query = conn
            .prepare_cached(
                "SELECT t.id FROM coord_tasks t JOIN coord_workflow_runs r
               ON r.root=t.scope_root AND r.run_id=t.scope_run
             WHERE t.team_id IS NULL AND t.status='paused' AND t.owner=?1 AND t.claim_id IS NOT NULL
               AND r.principal IS NOT NULL AND r.scope IS NOT NULL AND r.awaiting_loop=0
               AND CASE WHEN json_valid(t.metadata)
                   THEN json_extract(t.metadata, '$.clarify_delivery_pending') <= ?2 END",
            )
            .map_err(db_err)?;
        let ids = query
            .query_map(params![CLARIFY_OWNER, cutoff], |row| {
                row.get::<_, String>(0)
            })
            .map_err(db_err)?;
        let mut tasks = Vec::new();
        for id in ids {
            if let Some(task) = load_task(&conn, &id.map_err(db_err)?).map_err(db_err)? {
                if clarify::clarify_delivery_pending_at(&task.metadata)
                    .is_some_and(|at| at <= cutoff)
                {
                    tasks.push(task);
                }
            }
        }
        tasks
    };
    // Release the scan lock before the existing claim CAS. A concurrent
    // confirmation, cancellation or retry must always win over an old snapshot.
    for task in interrupted {
        if let Some(claim) = SqliteCoordTaskStore::workflow_claim(task) {
            store
                .complete_claim(&claim, clarify::unconfirmed(&claim))
                .await?;
        }
    }
    Ok(())
}
