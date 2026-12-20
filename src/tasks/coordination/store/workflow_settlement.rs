use std::num::NonZeroUsize;

use rusqlite::{params, Connection, OptionalExtension};

use super::super::{WorkflowSettlementSnapshot, MANAGED_BY_DISPATCHER, MANAGED_BY_KEY};
use super::{crud, helpers::db_err, SqliteCoordTaskStore};
use crate::workflow::compile::WORKFLOW_RUN_ID_KEY;

#[cfg(test)]
mod tests;

pub(super) fn run_id_sql(metadata: &str) -> String {
    format!(
        "CASE
            WHEN NOT json_valid({metadata}) THEN ''
            WHEN json_extract({metadata}, '$.{MANAGED_BY_KEY}') = '{MANAGED_BY_DISPATCHER}'
                 AND json_type({metadata}, '$.{WORKFLOW_RUN_ID_KEY}') = 'text'
            THEN NULLIF(json_extract({metadata}, '$.{WORKFLOW_RUN_ID_KEY}'), '')
         END"
    )
}

pub(super) fn migrate(conn: &Connection) -> crate::error::Result<()> {
    let run_id = run_id_sql("metadata");
    conn.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS idx_coord_tasks_workflow_settlement
         ON coord_tasks (({run_id})) WHERE ({run_id}) IS NOT NULL;"
    ))
    .map_err(db_err)?;

    // The empty index key identifies invalid JSON without scanning unrelated tasks.
    let malformed_id: Option<String> = conn
        .query_row(
            &format!("SELECT id FROM coord_tasks WHERE ({run_id}) = '' LIMIT 1"),
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?;
    if let Some(task_id) = malformed_id {
        tracing::warn!(%task_id, "workflow settlement: found invalid task metadata during migration");
    }
    Ok(())
}

pub(super) async fn list_run_ids(
    store: &SqliteCoordTaskStore,
    after: Option<&str>,
    limit: NonZeroUsize,
) -> crate::error::Result<Vec<String>> {
    let conn = store.conn.lock().await;
    let run_id = run_id_sql("metadata");
    let sql = format!(
        "SELECT DISTINCT ({run_id}) AS run_id FROM coord_tasks
         WHERE team_id IS NOT NULL AND trim(team_id) <> '' AND ({run_id}) > ?1 AND NOT EXISTS
            (SELECT 1 FROM coord_run_steps s JOIN coord_runs r USING(run_id) WHERE s.task_id=coord_tasks.id
             AND (coord_tasks.team_id IS NULL OR json_extract(r.spec,'$.authorization_digest')<>'')) ORDER BY run_id LIMIT ?2"
    );
    let mut stmt = conn.prepare_cached(&sql).map_err(db_err)?;
    let limit = i64::try_from(limit.get()).unwrap_or(i64::MAX);
    let rows = stmt
        .query_map(params![after.unwrap_or_default(), limit], |row| row.get(0))
        .map_err(db_err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(db_err)
}

pub(super) async fn load_run(
    store: &SqliteCoordTaskStore,
    run_id: &str,
) -> crate::error::Result<Option<WorkflowSettlementSnapshot>> {
    if run_id.is_empty() {
        return Ok(None);
    }
    let conn = store.conn.lock().await;
    let tasks = crud::list_workflow_tasks_at(&conn, run_id)?;
    Ok((!tasks.is_empty()).then_some(WorkflowSettlementSnapshot { tasks }))
}
