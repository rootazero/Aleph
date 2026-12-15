//! Workflow archive metadata only. Message bodies remain in SessionService and RawMemoryStore.
use super::helpers::db_err;
use crate::error::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveState {
    Pending,
    Saved,
    Failed,
    Disabled,
    Deleted,
}

pub(crate) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS workflow_archive_targets(
            run TEXT PRIMARY KEY, root TEXT NOT NULL, write_id TEXT NOT NULL,
            generation TEXT NOT NULL UNIQUE, enabled INTEGER NOT NULL, deleted INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE IF NOT EXISTS workflow_archive_dispatches(
            dispatch TEXT PRIMARY KEY, run TEXT NOT NULL REFERENCES workflow_archive_targets(run),
            step TEXT NOT NULL, attempt INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS workflow_archive_runs ON workflow_archive_dispatches(run);
         CREATE TABLE IF NOT EXISTS workflow_archive_children(
            child TEXT PRIMARY KEY, dispatch TEXT NOT NULL REFERENCES workflow_archive_dispatches(dispatch),
            parent TEXT NOT NULL, turn TEXT NOT NULL UNIQUE, direct INTEGER NOT NULL,
            task_offset INTEGER, task_len INTEGER,
            next_seq INTEGER NOT NULL DEFAULT 0, state TEXT NOT NULL DEFAULT 'pending');
         CREATE UNIQUE INDEX IF NOT EXISTS workflow_archive_direct ON workflow_archive_children(dispatch) WHERE direct=1;
         CREATE INDEX IF NOT EXISTS workflow_archive_lineage ON workflow_archive_children(dispatch);",
    ).map_err(db_err)
}

/// The generation is unique per run, including consecutive runs of the same root.
pub struct ArchiveTarget;

impl ArchiveTarget {
    pub fn admit(
        db: &Connection,
        run_id: &str,
        root: &str,
        write_id: &str,
        enabled: bool,
    ) -> Result<()> {
        if run_id.is_empty() || root.is_empty() || write_id.is_empty() {
            return Err(db_err(
                "workflow archive requires an explicit memory target",
            ));
        }
        db.execute(
            "INSERT INTO workflow_archive_targets(run,root,write_id,generation,enabled)
             VALUES(?,?,?,?,?)",
            params![
                run_id,
                root,
                write_id,
                uuid::Uuid::new_v4().to_string(),
                enabled
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }
}

pub fn bind_dispatch(
    db: &Connection,
    run_id: &str,
    step: &str,
    attempt: u32,
    dispatch_id: &str,
) -> Result<()> {
    let id = uuid::Uuid::parse_str(dispatch_id).map_err(db_err)?;
    if id.to_string() != dispatch_id || id.is_nil() {
        return Err(db_err("noncanonical workflow archive dispatch"));
    }
    db.execute(
        "INSERT INTO workflow_archive_dispatches(dispatch,run,step,attempt) VALUES(?,?,?,?)",
        params![dispatch_id, run_id, step, attempt],
    )
    .map_err(db_err)?;
    Ok(())
}

/// Only the scheduler's dispatch or an already registered, Core-owned parent
/// can establish lineage. Agent names and request metadata convey no authority.
pub(crate) fn register(
    db: &Connection,
    root: &str,
    request: Option<&str>,
    parent: Option<&str>,
    child: &str,
    turn: &str,
) -> Result<bool> {
    let Some((dispatch, owner)) = db
        .query_row(
            "SELECT d.dispatch,t.root FROM workflow_archive_dispatches d
         JOIN workflow_archive_targets t ON d.run=t.run
         WHERE d.dispatch=CASE WHEN ?1 IS NULL THEN ?2 ELSE
         (SELECT dispatch FROM workflow_archive_children WHERE child=?1) END",
            params![parent, request],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(db_err)?
    else {
        if parent.is_some() {
            return Err(db_err("missing workflow archive parent"));
        }
        return Ok(false);
    };
    if owner != root {
        return Err(db_err("workflow archive root mismatch"));
    }
    db.execute("INSERT INTO workflow_archive_children(child,dispatch,parent,turn,direct) VALUES(?,?,?,?,?)",
        params![child,dispatch,parent.unwrap_or(root),turn,parent.is_none()]).map_err(db_err)?;
    Ok(true)
}

pub(crate) fn task_range(db: &Connection, child: &str, offset: usize, len: usize) -> Result<()> {
    let changed = db.execute("UPDATE workflow_archive_children SET task_offset=?,task_len=? WHERE child=? AND task_offset IS NULL",
        params![i64::try_from(offset).map_err(db_err)?,i64::try_from(len).map_err(db_err)?,child]).map_err(db_err)?;
    if changed != 1 {
        return Err(db_err("missing or duplicate workflow archive task"));
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Lineage {
    pub root: String,
    pub write_id: String,
    pub generation: String,
    pub run: String,
    pub step: String,
    pub attempt: u32,
    pub dispatch: String,
    pub child: String,
    pub parent: String,
    pub turn: String,
    pub next_seq: u64,
    pub task: Option<(usize, usize)>,
    pub enabled: bool,
    pub deleted: bool,
}

impl Lineage {
    pub fn chunk_id(&self, seq: u64, part: usize) -> String {
        let key = serde_json::json!([
            self.root,
            self.write_id,
            self.run,
            self.dispatch,
            self.step,
            self.attempt,
            self.parent,
            self.child,
            seq,
            part
        ]);
        format!(
            "wf:{}:{}",
            self.generation,
            hex::encode(Sha256::digest(key.to_string().as_bytes()))
        )
    }
}

pub(crate) fn lineage(db: &Connection, child: &str) -> Result<Option<Lineage>> {
    db.query_row(
        "SELECT t.root,t.write_id,t.generation,t.run,d.step,d.attempt,d.dispatch,
                c.parent,c.turn,c.next_seq,c.task_offset,c.task_len,t.enabled,t.deleted
         FROM workflow_archive_children c JOIN workflow_archive_dispatches d USING(dispatch)
         JOIN workflow_archive_targets t USING(run) WHERE c.child=?",
        [child],
        |r| {
            Ok(Lineage {
                root: r.get(0)?,
                write_id: r.get(1)?,
                generation: r.get(2)?,
                run: r.get(3)?,
                step: r.get(4)?,
                attempt: r.get(5)?,
                dispatch: r.get(6)?,
                child: child.to_owned(),
                parent: r.get(7)?,
                turn: r.get(8)?,
                next_seq: r.get::<_, i64>(9)? as u64,
                task: r
                    .get::<_, Option<i64>>(10)?
                    .zip(r.get::<_, Option<i64>>(11)?)
                    .map(|(offset, len)| (offset as usize, len as usize)),
                enabled: r.get(12)?,
                deleted: r.get(13)?,
            })
        },
    )
    .optional()
    .map_err(db_err)
}

pub(crate) fn children(db: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = db
        .prepare("SELECT child,turn FROM workflow_archive_children")
        .map_err(db_err)?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(db_err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(db_err)
}

/// A missing child event cannot be recovered by replaying the persisted prefix.
/// Keep this distinct from a retryable memory failure, without storing any payload.
pub(crate) fn journal_failed(db: &Connection, child: &str) -> Result<()> {
    let changed = db
        .execute(
            "UPDATE workflow_archive_children SET state='journal_failed' WHERE child=?",
            [child],
        )
        .map_err(db_err)?;
    if changed != 1 {
        return Err(db_err("missing workflow archive child"));
    }
    Ok(())
}

pub(crate) fn checkpoint(
    db: &Connection,
    child: &str,
    next: u64,
    state: ArchiveState,
) -> Result<ArchiveState> {
    let status = match state {
        ArchiveState::Pending => "pending",
        ArchiveState::Saved => "saved",
        ArchiveState::Failed => "failed",
        _ => return Err(db_err("invalid workflow archive checkpoint")),
    };
    // A replay may already be in flight when the terminal append fails. Advance
    // its cursor but preserve the gap and return the state from the same write.
    let actual: String = db
        .query_row(
            "UPDATE workflow_archive_children SET next_seq=MAX(next_seq,?1),
             state=CASE WHEN state='journal_failed' OR (next_seq>?1 AND ?2!='failed')
                        THEN state ELSE ?2 END WHERE child=?3 RETURNING state",
            params![i64::try_from(next).map_err(db_err)?, status, child],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    match actual.as_str() {
        "pending" => Ok(ArchiveState::Pending),
        "saved" => Ok(ArchiveState::Saved),
        "failed" | "journal_failed" => Ok(ArchiveState::Failed),
        _ => Err(db_err("unknown workflow archive checkpoint")),
    }
}

pub(crate) fn stop(db: &Connection, run: &str, state: ArchiveState) -> Result<()> {
    let sql = match state {
        ArchiveState::Deleted => "UPDATE workflow_archive_targets SET deleted=1 WHERE run=?",
        ArchiveState::Disabled => "UPDATE workflow_archive_targets SET enabled=0 WHERE run=?",
        _ => return Err(db_err("invalid workflow archive stop")),
    };
    db.execute(sql, [run]).map_err(db_err)?;
    Ok(())
}

pub(crate) fn deleted(db: &Connection, generation: &str) -> Result<()> {
    db.execute(
        "UPDATE workflow_archive_targets SET deleted=1 WHERE generation=?",
        [generation],
    )
    .map_err(db_err)?;
    Ok(())
}

pub fn run_state(db: &Connection, run_id: &str) -> Result<ArchiveState> {
    db.query_row(
        "SELECT t.deleted,t.enabled,MAX(c.state IN ('failed','journal_failed')),MIN(c.state='saved' AND c.child IS NOT NULL)
         FROM workflow_archive_targets t LEFT JOIN workflow_archive_dispatches d USING(run)
         LEFT JOIN workflow_archive_children c USING(dispatch) WHERE t.run=? GROUP BY t.run",
        [run_id],
        |r| {
            Ok(if r.get::<_,bool>(0)? { ArchiveState::Deleted }
            else if !r.get::<_,bool>(1)? { ArchiveState::Disabled }
            else if r.get::<_,Option<bool>>(2)?.unwrap_or(false) { ArchiveState::Failed }
            else if r.get::<_,bool>(3)? { ArchiveState::Saved }
            else { ArchiveState::Pending })
        },
    ).map_err(db_err)
}

#[cfg(test)]
mod tests;
