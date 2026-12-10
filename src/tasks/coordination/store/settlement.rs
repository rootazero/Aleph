use rusqlite::{OptionalExtension, Transaction};

use super::super::{CoordTaskStatus, TaskSettlementCut, TaskSettlementSnapshot};
use super::helpers::db_err;

pub(super) fn migrate(conn: &rusqlite::Connection) -> crate::error::Result<()> {
    use CoordTaskStatus::{Cancelled, Completed, Failed, Skipped};
    let terminal = [Completed, Failed, Cancelled, Skipped]
        .map(|status| format!("'{}'", status.as_str()))
        .join(", ");
    let tx = conn.unchecked_transaction().map_err(db_err)?;
    tx.execute_batch(&format!(
        r#"
        CREATE TABLE IF NOT EXISTS coord_task_settlement_heads (
            task_id TEXT PRIMARY KEY NOT NULL REFERENCES coord_tasks(id)
                ON UPDATE CASCADE ON DELETE CASCADE,
            incarnation BLOB NOT NULL DEFAULT (randomblob(16)) CHECK (length(incarnation) = 16),
            revision INTEGER NOT NULL DEFAULT 0 CHECK (typeof(revision) = 'integer' AND revision >= 0)
        ) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS coord_task_settlement_outcomes (
            task_id TEXT NOT NULL REFERENCES coord_task_settlement_heads(task_id)
                ON UPDATE CASCADE ON DELETE CASCADE,
            status TEXT NOT NULL CHECK (status IN ({terminal})),
            revision INTEGER NOT NULL CHECK (revision > 0),
            PRIMARY KEY (task_id, status)
        ) WITHOUT ROWID;

        -- Existing tasks start at a new cut without inventing previous transitions.
        INSERT OR IGNORE INTO coord_task_settlement_heads (task_id) SELECT id FROM coord_tasks;

        CREATE TRIGGER IF NOT EXISTS coord_task_settlement_insert AFTER INSERT ON coord_tasks
        BEGIN
            INSERT INTO coord_task_settlement_heads (task_id) VALUES (NEW.id);
        END;

        CREATE TRIGGER IF NOT EXISTS coord_task_settlement_update
        AFTER UPDATE OF id, team_id, created_at, status ON coord_tasks
        WHEN OLD.id IS NOT NEW.id OR OLD.team_id IS NOT NEW.team_id
            OR OLD.created_at IS NOT NEW.created_at OR OLD.status IS NOT NEW.status
        BEGIN
            -- A new identity or scope invalidates evidence from the old incarnation.
            DELETE FROM coord_task_settlement_heads WHERE task_id = NEW.id AND (
                OLD.id IS NOT NEW.id OR OLD.team_id IS NOT NEW.team_id
                OR OLD.created_at IS NOT NEW.created_at
            );
            INSERT INTO coord_task_settlement_heads (task_id) VALUES (NEW.id)
                ON CONFLICT(task_id) DO UPDATE SET revision = revision + 1;
            INSERT INTO coord_task_settlement_outcomes (task_id, status, revision)
                SELECT task_id, NEW.status, revision FROM coord_task_settlement_heads
                WHERE task_id = NEW.id AND revision > 0 AND NEW.status IN ({terminal})
                ON CONFLICT(task_id, status) DO UPDATE SET revision = excluded.revision;
        END;
        "#,
    ))
    .map_err(db_err)?;
    tx.commit().map_err(db_err)
}

pub(super) fn read(
    tx: &Transaction<'_>,
    id: &str,
) -> crate::error::Result<Option<TaskSettlementSnapshot>> {
    let Some(cut) = tx
        .query_row(
            "SELECT incarnation, revision FROM coord_task_settlement_heads WHERE task_id = ?1",
            [id],
            |row| {
                Ok(TaskSettlementCut {
                    incarnation: row.get(0)?,
                    revision: row.get(1)?,
                })
            },
        )
        .optional()
        .map_err(db_err)?
    else {
        return Ok(None);
    };
    let mut statement = tx
        .prepare_cached(
            "SELECT status, revision FROM coord_task_settlement_outcomes WHERE task_id = ?1",
        )
        .map_err(db_err)?;
    let mut rows = statement.query([id]).map_err(db_err)?;
    let mut latest_terminal_revisions = Vec::new();
    while let Some(row) = rows.next().map_err(db_err)? {
        let status: String = row.get(0).map_err(db_err)?;
        let status = CoordTaskStatus::from_stored(&status)
            .filter(CoordTaskStatus::is_terminal)
            .ok_or_else(|| db_err(format!("Invalid task settlement status: {status}")))?;
        latest_terminal_revisions.push((status, row.get(1).map_err(db_err)?));
    }
    Ok(Some(TaskSettlementSnapshot {
        cut,
        latest_terminal_revisions,
    }))
}
