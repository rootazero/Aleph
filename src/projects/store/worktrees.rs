//! Atomic reservations and revisioned snapshots for persistent project worktrees.

use super::{is_unique_violation, ProjectStore};
use aleph_protocol::worktrees::{
    CreateWorktree, LifecycleAction, LifecycleRequest, LifecycleSummary, OperationId, ProjectId,
    RenameWorktree, ReviewTicket, Revision, SessionKey, SetWorktreeSettings, WorktreeError,
    WorktreeId, WorktreeResource, WorktreeSettings, WorktreeSnapshot, WorktreeState,
};
use rusqlite::{
    params, Connection, OptionalExtension, Params, Row, Transaction, TransactionBehavior,
};
use sha2::{Digest, Sha256};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS worktree_settings (
    project_id TEXT PRIMARY KEY NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL CHECK (revision > 0),
    default_parent TEXT,
    preview_presets TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS worktrees (
    id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL REFERENCES projects(id),
    creator_id TEXT NOT NULL,
    title TEXT NOT NULL,
    repository TEXT NOT NULL,
    path TEXT NOT NULL,
    branch TEXT NOT NULL,
    base_ref TEXT NOT NULL,
    base_commit TEXT NOT NULL,
    merge_target TEXT,
    state TEXT NOT NULL CHECK (state IN ('creating','ready','archived','removing','removed','needs_attention')),
    revision INTEGER NOT NULL CHECK (revision > 0),
    diagnostic TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS worktrees_active_path ON worktrees(repository, path)
    WHERE state <> 'removed';
CREATE UNIQUE INDEX IF NOT EXISTS worktrees_active_branch ON worktrees(repository, branch)
    WHERE state <> 'removed';
CREATE TABLE IF NOT EXISTS worktree_operations (
    creator_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    request_digest BLOB NOT NULL,
    worktree_id TEXT NOT NULL REFERENCES worktrees(id),
    phase TEXT NOT NULL,
    PRIMARY KEY (creator_id, project_id, operation_id)
);
CREATE TABLE IF NOT EXISTS worktree_lifecycle (
    actor TEXT NOT NULL,
    project_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    ticket TEXT UNIQUE,
    result TEXT,
    PRIMARY KEY (actor, project_id, operation_id),
    FOREIGN KEY (actor, project_id, operation_id)
        REFERENCES worktree_operations(creator_id, project_id, operation_id)
);
CREATE TABLE IF NOT EXISTS worktree_lifecycle_steps (
    actor TEXT NOT NULL,
    project_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    action TEXT NOT NULL,
    proposal TEXT REFERENCES worktree_lifecycle(ticket),
    committing INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(actor,project_id,operation_id),
    FOREIGN KEY(actor,project_id,operation_id) REFERENCES worktree_lifecycle(actor,project_id,operation_id)
);
CREATE TRIGGER IF NOT EXISTS worktree_binding_during_commit
BEFORE UPDATE OF workspace_path, workspace_path_verified ON projects
WHEN (NEW.workspace_path IS NOT OLD.workspace_path OR NEW.workspace_path_verified IS NOT OLD.workspace_path_verified)
 AND EXISTS (SELECT 1 FROM worktree_lifecycle_steps s JOIN worktree_lifecycle l USING(actor,project_id,operation_id)
             WHERE s.project_id=OLD.id AND s.committing=1 AND l.result IS NULL)
BEGIN SELECT RAISE(ABORT,'worktree commit in progress'); END;
CREATE TABLE IF NOT EXISTS worktree_preview_receipts (
    creator_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    result TEXT,
    PRIMARY KEY (creator_id, project_id, operation_id),
    FOREIGN KEY (creator_id, project_id, operation_id)
        REFERENCES worktree_operations(creator_id, project_id, operation_id)
);
CREATE TABLE IF NOT EXISTS worktree_creations (
    worktree_id TEXT PRIMARY KEY NOT NULL REFERENCES worktrees(id),
    workspace_path TEXT NOT NULL,
    default_parent INTEGER NOT NULL,
    operation_id TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS worktree_terminal_exits (
    worktree_id TEXT PRIMARY KEY NOT NULL REFERENCES worktrees(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS worktree_sessions (
    session_key TEXT PRIMARY KEY NOT NULL,
    worktree_id TEXT NOT NULL REFERENCES worktrees(id)
);
CREATE INDEX IF NOT EXISTS worktree_sessions_by_tree ON worktree_sessions(worktree_id);
";

/// Core authenticates the creator and resolves canonical paths and refs before reservation.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Reservation {
    pub creator_id: String,
    pub project_id: ProjectId,
    pub operation_id: OperationId,
    pub title: String,
    pub description: Option<String>,
    pub repository: String,
    pub path: String,
    pub branch: String,
    pub base_ref: String,
    pub base_commit: String,
    pub merge_target: Option<String>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ReservationOutcome {
    Reserved(WorktreeSnapshot),
    Replayed(WorktreeSnapshot),
}

impl ReservationOutcome {
    pub fn snapshot(&self) -> &WorktreeSnapshot {
        match self {
            Self::Reserved(tree) | Self::Replayed(tree) => tree,
        }
    }

    pub fn id(&self) -> &WorktreeId {
        &self.snapshot().id
    }
}

fn storage(error: rusqlite::Error) -> WorktreeError {
    tracing::error!(%error, "worktree storage operation failed");
    WorktreeError::Storage
}

fn immediate(conn: &mut Connection) -> Result<Transaction<'_>, WorktreeError> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)
}

fn expect_one(result: rusqlite::Result<usize>) -> Result<(), WorktreeError> {
    match result.map_err(storage)? {
        1 => Ok(()),
        _ => Err(WorktreeError::Conflict),
    }
}

fn rows<T>(
    conn: &Connection,
    sql: &str,
    params: impl Params,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, WorktreeError> {
    let mut query = conn.prepare(sql).map_err(storage)?;
    let rows = query.query_map(params, read).map_err(storage)?;
    rows.collect::<rusqlite::Result<_>>().map_err(storage)
}

fn snapshot(conn: &Connection, id: &str) -> Result<WorktreeSnapshot, WorktreeError> {
    let mut tree = conn
        .query_row(
            "SELECT project_id, creator_id, title, repository, path, branch, base_ref, base_commit,
                merge_target, state, revision, diagnostic FROM worktrees WHERE id = ?1",
            [id],
            |row| {
                let state = serde_json::from_value(serde_json::Value::String(row.get(9)?))
                    .map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            9,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                Ok(WorktreeSnapshot {
                    id: WorktreeId(id.into()),
                    project_id: ProjectId(row.get(0)?),
                    creator_id: row.get(1)?,
                    title: row.get(2)?,
                    repository: row.get(3)?,
                    path: row.get(4)?,
                    branch: row.get(5)?,
                    base_ref: row.get(6)?,
                    base_commit: row.get(7)?,
                    merge_target: row.get(8)?,
                    state,
                    revision: Revision(row.get(10)?),
                    diagnostic: row.get(11)?,
                    resources: Vec::new(),
                })
            },
        )
        .optional()
        .map_err(storage)?
        .ok_or(WorktreeError::NotFound)?;
    tree.resources = rows(
        conn,
        "SELECT session_key FROM worktree_sessions WHERE worktree_id = ?1 ORDER BY session_key",
        [id],
        |row| Ok(WorktreeResource::Session(SessionKey(row.get(0)?))),
    )?;
    Ok(tree)
}

pub(in crate::projects) struct Creation {
    pub workspace_path: String,
    pub default_parent: bool,
    pub pending: bool,
    pub archived: bool,
    pub operation_id: OperationId,
}

fn encode(value: &impl serde::Serialize) -> Result<String, WorktreeError> {
    serde_json::to_string(value).map_err(|_| WorktreeError::Storage)
}

fn decode<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, WorktreeError> {
    serde_json::from_str(value).map_err(|_| WorktreeError::Storage)
}

fn digest(request: &impl serde::Serialize) -> Result<[u8; 32], WorktreeError> {
    Ok(Sha256::digest(serde_json::to_vec(request).map_err(|_| WorktreeError::Storage)?).into())
}

fn record_creator_operation(
    tx: &Transaction<'_>,
    tree: &WorktreeSnapshot,
    op: &OperationId,
    hash: &[u8; 32],
    phase: &str,
) -> Result<(), WorktreeError> {
    tx.execute(
        "INSERT INTO worktree_operations
         (creator_id,project_id,operation_id,request_digest,worktree_id,phase)
         VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            tree.creator_id,
            tree.project_id.0,
            op.0,
            hash,
            tree.id.0,
            phase
        ],
    )
    .map_err(storage)?;
    Ok(())
}

fn previous(
    conn: &Connection,
    actor: &str,
    project: &ProjectId,
    operation: &OperationId,
    digest: &[u8],
) -> Result<Option<WorktreeSnapshot>, WorktreeError> {
    let prior: Option<(String, Vec<u8>)> = conn
        .query_row(
            "SELECT worktree_id, request_digest FROM worktree_operations
         WHERE creator_id = ?1 AND project_id = ?2 AND operation_id = ?3",
            params![actor, project.0, operation.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(storage)?;
    match prior {
        None => Ok(None),
        Some((id, stored)) if stored == digest => snapshot(conn, &id).map(Some),
        Some(_) => Err(WorktreeError::Conflict),
    }
}

impl ProjectStore {
    fn worktree_conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// An unfinished receipt cannot prove ownership after restart. Never
    /// re-execute it or recover a process from its numeric PID.
    pub(crate) fn preview_receipt(
        &self,
        tree: &WorktreeSnapshot,
        op: &OperationId,
        request: &impl serde::Serialize,
        can_reserve: bool,
    ) -> Result<Option<serde_json::Value>, WorktreeError> {
        if op.0.trim().is_empty() || op.0.len() > 256 {
            return Err(WorktreeError::InvalidRequest);
        }
        let hash = digest(&("preview", &tree.id, request))?;
        let mut conn = self.worktree_conn();
        let tx = immediate(&mut conn)?;
        if previous(&tx, &tree.creator_id, &tree.project_id, op, &hash)?.is_some() {
            let result: Option<String> = tx
                .query_row(
                    "SELECT result FROM worktree_preview_receipts
                 WHERE creator_id=?1 AND project_id=?2 AND operation_id=?3",
                    params![tree.creator_id, tree.project_id.0, op.0],
                    |r| r.get(0),
                )
                .map_err(storage)?;
            return decode(&result.ok_or(WorktreeError::Conflict)?).map(Some);
        }
        if !can_reserve {
            return Err(WorktreeError::NotFound);
        }
        record_creator_operation(&tx, tree, op, &hash, "preview")?;
        tx.execute(
            "INSERT INTO worktree_preview_receipts (creator_id,project_id,operation_id)
             VALUES (?1,?2,?3)",
            params![tree.creator_id, tree.project_id.0, op.0],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(None)
    }

    pub(crate) fn finish_preview(
        &self,
        tree: &WorktreeSnapshot,
        op: &OperationId,
        result: &serde_json::Value,
    ) -> Result<(), WorktreeError> {
        let conn = self.worktree_conn();
        expect_one(conn.execute(
            "UPDATE worktree_preview_receipts SET result=?4
             WHERE creator_id=?1 AND project_id=?2 AND operation_id=?3 AND result IS NULL",
            params![tree.creator_id, tree.project_id.0, op.0, result.to_string()],
        ))
    }

    pub(crate) fn worktree(&self, id: &WorktreeId) -> Result<WorktreeSnapshot, WorktreeError> {
        snapshot(&self.worktree_conn(), &id.0)
    }

    pub(crate) fn worktree_ids_for(
        &self,
        actor: &str,
        project: &str,
    ) -> Result<Vec<String>, WorktreeError> {
        rows(
            &self.worktree_conn(),
            "SELECT id FROM worktrees WHERE creator_id = ? AND project_id = ? AND state <> 'removed' ORDER BY rowid",
            params![actor, project],
            |row| row.get(0),
        )
    }

    pub(in crate::projects) fn active_worktrees(&self) -> Result<Vec<WorktreeId>, WorktreeError> {
        rows(
            &self.worktree_conn(),
            "SELECT id FROM worktrees WHERE state <> 'removed'",
            [],
            |row| Ok(WorktreeId(row.get(0)?)),
        )
    }

    /// A parent workspace may expose a different project or an external checkout.
    pub(crate) fn private_worktree_records(
        &self,
        actor: Option<&str>,
    ) -> Result<Vec<[String; 4]>, WorktreeError> {
        rows(
            &self.worktree_conn(),
            "SELECT id, path, repository, branch FROM worktrees w WHERE state <> 'removed'
            AND NOT EXISTS (SELECT 1 FROM project_members m JOIN projects p ON p.id = m.project_id
              WHERE m.project_id = w.project_id AND m.user_id = ? AND w.creator_id = m.user_id AND p.status = 'active')",
            [actor],
            |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?]),
        )
    }

    pub(crate) fn worktree_settings(
        &self,
        project: &ProjectId,
    ) -> Result<WorktreeSettings, WorktreeError> {
        let conn = self.worktree_conn();
        let row = conn.query_row("SELECT revision, default_parent, preview_presets FROM worktree_settings WHERE project_id = ?",
            [&project.0], |r| Ok((r.get::<_,u64>(0)?,r.get(1)?,r.get::<_,String>(2)?))).optional().map_err(storage)?;
        let (revision, default_parent, presets) = row.unwrap_or((0, None, "[]".into()));
        Ok(WorktreeSettings {
            project_id: project.clone(),
            revision: Revision(revision),
            default_parent,
            preview_presets: decode(&presets)?,
        })
    }

    pub(crate) fn save_worktree_settings(
        &self,
        input: SetWorktreeSettings,
    ) -> Result<WorktreeSettings, WorktreeError> {
        let conn = self.worktree_conn();
        let presets = encode(&input.preview_presets)?;
        expect_one(if input.expected_revision == Revision(0) {
            conn.execute(
                "INSERT INTO worktree_settings(project_id, revision, default_parent, preview_presets)
                 VALUES (?, 1, ?, ?) ON CONFLICT(project_id) DO NOTHING",
                params![input.project_id.0, input.default_parent, presets],
            )
        } else {
            conn.execute(
                "UPDATE worktree_settings SET revision=revision+1, default_parent=?, preview_presets=?
                 WHERE project_id=? AND revision=?",
                params![input.default_parent, presets, input.project_id.0, input.expected_revision.0],
            )
        })?;
        Ok(WorktreeSettings {
            project_id: input.project_id,
            revision: Revision(input.expected_revision.0 + 1),
            default_parent: input.default_parent,
            preview_presets: input.preview_presets,
        })
    }

    pub(in crate::projects) fn authorized_workspace(
        &self,
        actor: &str,
        path: &str,
    ) -> Result<bool, WorktreeError> {
        let conn = self.worktree_conn();
        conn.query_row("SELECT EXISTS(SELECT 1 FROM projects p JOIN project_members m ON m.project_id = p.id
            WHERE p.workspace_path = ?1 AND p.workspace_path_verified = 1 AND p.status = 'active' AND m.user_id = ?2)", params![path,actor], |row| row.get(0)).map_err(storage)
    }

    pub(in crate::projects) fn worktree_creation(
        &self,
        id: &WorktreeId,
    ) -> Result<(WorktreeSnapshot, Creation), WorktreeError> {
        let conn = self.worktree_conn();
        let tree = snapshot(&conn, &id.0)?;
        let creation = conn.query_row("SELECT c.workspace_path, c.default_parent, o.phase = 'creating', c.operation_id, o.phase = 'archived'
            FROM worktree_creations c JOIN worktree_operations o ON c.worktree_id = o.worktree_id AND c.operation_id = o.operation_id
            JOIN worktrees w ON w.id=c.worktree_id AND w.creator_id=o.creator_id AND w.project_id=o.project_id
            WHERE c.worktree_id = ?1", [&id.0], |row| Ok(Creation {
                workspace_path: row.get(0)?, default_parent: row.get(1)?, pending: row.get(2)?, operation_id: OperationId(row.get(3)?), archived: row.get(4)?,
            })).optional().map_err(storage)?.ok_or(WorktreeError::NotFound)?;
        Ok((tree, creation))
    }

    pub(in crate::projects) fn replay_creation(
        &self,
        actor: &str,
        input: &CreateWorktree,
    ) -> Result<Option<WorktreeSnapshot>, WorktreeError> {
        previous(
            &self.worktree_conn(),
            actor,
            &input.project_id,
            &input.operation_id,
            &digest(input)?,
        )
    }

    pub fn reserve_worktree(
        &self,
        request: &Reservation,
    ) -> Result<ReservationOutcome, WorktreeError> {
        self.reserve(request, uuid::Uuid::new_v4(), digest(request)?, None)
    }

    pub(in crate::projects) fn reserve_creation(
        &self,
        request: &Reservation,
        id: uuid::Uuid,
        input: &CreateWorktree,
        workspace: &str,
        default_parent: bool,
    ) -> Result<ReservationOutcome, WorktreeError> {
        self.reserve(
            request,
            id,
            digest(input)?,
            Some((workspace, default_parent)),
        )
    }

    fn reserve(
        &self,
        request: &Reservation,
        id: uuid::Uuid,
        digest: [u8; 32],
        creation: Option<(&str, bool)>,
    ) -> Result<ReservationOutcome, WorktreeError> {
        let mut conn = self.worktree_conn();
        // Acquire the write lock before looking up the key, including across Core processes.
        let tx = immediate(&mut conn)?;
        if let Some(tree) = previous(
            &tx,
            &request.creator_id,
            &request.project_id,
            &request.operation_id,
            &digest,
        )? {
            tx.commit().map_err(storage)?;
            return Ok(ReservationOutcome::Replayed(tree));
        }
        let id = id.to_string();
        let inserted = tx.execute(
            "INSERT INTO worktrees (id, project_id, creator_id, title, repository, path, branch,
                                    base_ref, base_commit, merge_target, state, revision)
             SELECT ?1, id, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'creating', 1
             FROM projects WHERE id = ?2",
            params![id, request.project_id.0, request.creator_id, request.title, request.repository,
                    request.path, request.branch, request.base_ref, request.base_commit, request.merge_target],
        ).map_err(|error| if is_unique_violation(&error) { WorktreeError::Conflict } else { storage(error) })?;
        if inserted == 0 {
            return Err(WorktreeError::NotFound);
        }
        tx.execute(
            "INSERT INTO worktree_operations (creator_id, project_id, operation_id, request_digest, worktree_id, phase)
             VALUES (?1, ?2, ?3, ?4, ?5, 'creating')",
            params![request.creator_id, request.project_id.0, request.operation_id.0, &digest[..], id],
        ).map_err(storage)?;
        if let Some((workspace, default_parent)) = creation {
            tx.execute("INSERT INTO worktree_creations (worktree_id, workspace_path, default_parent, operation_id)
             VALUES (?1, ?2, ?3, ?4)", params![id, workspace, default_parent, request.operation_id.0]).map_err(storage)?;
        }
        let tree = snapshot(&tx, &id)?;
        tx.commit().map_err(storage)?;
        Ok(ReservationOutcome::Reserved(tree))
    }

    // A worktree has one immutable creator. Keep only a marker, never PTY content or ids.
    pub(crate) fn terminal_exited(
        &self,
        actor: &str,
        id: &WorktreeId,
    ) -> Result<bool, WorktreeError> {
        let conn = self.worktree_conn();
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM worktree_terminal_exits e JOIN worktrees w
             ON w.id = e.worktree_id WHERE w.id = ? AND w.creator_id = ?)",
            params![id.0, actor],
            |row| row.get(0),
        )
        .map_err(storage)
    }

    pub(crate) fn set_terminal_exited(
        &self,
        actor: &str,
        id: &WorktreeId,
        exited: bool,
    ) -> Result<(), WorktreeError> {
        let conn = self.worktree_conn();
        let sql = if exited {
            "INSERT INTO worktree_terminal_exits(worktree_id)
             SELECT id FROM worktrees WHERE id = ? AND creator_id = ?
             ON CONFLICT(worktree_id) DO NOTHING"
        } else {
            "DELETE FROM worktree_terminal_exits WHERE worktree_id =
             (SELECT id FROM worktrees WHERE id = ? AND creator_id = ?)"
        };
        conn.execute(sql, params![id.0, actor]).map_err(storage)?;
        Ok(())
    }

    pub(crate) fn session_worktree(&self, key: &str) -> Result<Option<WorktreeId>, WorktreeError> {
        let conn = self.worktree_conn();
        conn.query_row(
            "SELECT worktree_id FROM worktree_sessions WHERE session_key=?1",
            [key],
            |row| Ok(WorktreeId(row.get(0)?)),
        )
        .optional()
        .map_err(storage)
    }

    pub(in crate::projects) fn bind_worktree_session(
        &self,
        tree: &WorktreeSnapshot,
        op: &OperationId,
        key: &SessionKey,
    ) -> Result<Option<WorktreeSnapshot>, WorktreeError> {
        let mut conn = self.worktree_conn();
        let tx = immediate(&mut conn)?;
        let hash = digest(&("sessions.create", &tree.id, op))?;
        if let Some(prior) = previous(&tx, &tree.creator_id, &tree.project_id, op, &hash)? {
            if prior.state != WorktreeState::Ready
                || !prior
                    .resources
                    .contains(&WorktreeResource::Session(key.clone()))
            {
                return Err(WorktreeError::Conflict);
            }
            return Ok(None);
        }
        expect_one(tx.execute("UPDATE worktrees SET revision=revision+1 WHERE id=?1 AND project_id=?2 AND creator_id=?3 AND state='ready' AND revision=?4",
            params![tree.id.0, tree.project_id.0, tree.creator_id, tree.revision.0]))?;
        record_creator_operation(&tx, tree, op, &hash, "session")?;
        tx.execute(
            "INSERT INTO worktree_sessions(session_key,worktree_id) VALUES (?1,?2)",
            params![key.0, tree.id.0],
        )
        .map_err(storage)?;
        let updated = snapshot(&tx, &tree.id.0)?;
        tx.commit().map_err(storage)?;
        Ok(Some(updated))
    }

    pub(in crate::projects) fn rename_worktree(
        &self,
        tree: &WorktreeSnapshot,
        input: &RenameWorktree,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        let mut conn = self.worktree_conn();
        let tx = immediate(&mut conn)?;
        let op = &input.operation_id;
        let hash = digest(&("rename", input))?;
        if let Some(prior) = previous(&tx, &tree.creator_id, &tree.project_id, op, &hash)? {
            return Ok(prior);
        }
        expect_one(tx.execute("UPDATE worktrees SET title=?1, revision=revision+1
            WHERE id=?2 AND creator_id=?3 AND project_id=?4 AND revision=?5 AND state IN ('ready','archived')",
            params![input.title.trim(), tree.id.0, tree.creator_id, tree.project_id.0, input.revision.0]))?;
        record_creator_operation(&tx, tree, op, &hash, "rename")?;
        let updated = snapshot(&tx, &tree.id.0)?;
        tx.commit().map_err(storage)?;
        Ok(updated)
    }

    /// The caller checks lifecycle rules. Storage enforces ownership, revision and terminal tombstones.
    pub fn update_worktree_state(
        &self,
        current: &WorktreeSnapshot,
        state: WorktreeState,
        diagnostic: Option<&str>,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        self.commit_worktree_state(current, state, diagnostic, None)
    }

    pub(in crate::projects) fn commit_worktree_state(
        &self,
        current: &WorktreeSnapshot,
        state: WorktreeState,
        diagnostic: Option<&str>,
        first: Option<&SessionKey>,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        let mut conn = self.worktree_conn();
        let tx = immediate(&mut conn)?;
        set_state(&tx, current, state, diagnostic)?;
        if let Some(key) = first {
            tx.execute(
                "INSERT INTO worktree_sessions(session_key,worktree_id) VALUES (?1,?2)",
                params![key.0, current.id.0],
            )
            .map_err(storage)?;
        }
        let updated = snapshot(&tx, &current.id.0)?;
        if matches!(
            current.state,
            WorktreeState::Removing | WorktreeState::NeedsAttention
        ) {
            // Reconciliation commits the interrupted receipt and the new revision together.
            let summary = encode(&LifecycleSummary::from(&updated))?;
            tx.execute(
                "UPDATE worktree_lifecycle AS l SET result=?1
                 WHERE l.result IS NULL AND l.revision+1=?2 AND EXISTS (
                    SELECT 1 FROM worktree_operations o WHERE o.worktree_id=?3
                    AND o.creator_id=l.actor AND o.project_id=l.project_id
                    AND o.operation_id=l.operation_id)",
                params![summary, current.revision.0, current.id.0],
            )
            .map_err(storage)?;
        }
        tx.commit().map_err(storage)?;
        Ok(updated)
    }
}

fn set_state(
    tx: &Connection,
    current: &WorktreeSnapshot,
    state: WorktreeState,
    diagnostic: Option<&str>,
) -> Result<(), WorktreeError> {
    let encoded = serde_json::to_value(state).map_err(|_| WorktreeError::Storage)?;
    let name = encoded.as_str().ok_or(WorktreeError::Storage)?;
    expect_one(tx.execute(
        "UPDATE worktrees SET state=?1, diagnostic=?2, revision=revision+1
         WHERE id=?3 AND project_id=?4 AND creator_id=?5 AND revision=?6 AND state <> 'removed'",
        params![
            name,
            diagnostic,
            current.id.0,
            current.project_id.0,
            current.creator_id,
            current.revision.0
        ],
    ))?;
    // Keep the last stable phase across interrupted operations and ownership errors.
    if matches!(
        state,
        WorktreeState::Ready | WorktreeState::Archived | WorktreeState::Removed
    ) {
        tx.execute(
            "UPDATE worktree_operations SET phase=?2 WHERE worktree_id=?1
                    AND phase IN ('creating','ready','archived')",
            params![current.id.0, name],
        )
        .map_err(storage)?;
    }
    Ok(())
}

pub(in crate::projects) struct InterruptedLifecycle {
    pub action: Option<LifecycleAction>,
    pub committing: bool,
    pub review: Option<ReviewTicket>,
}

pub(in crate::projects) struct LifecycleOperation<'a> {
    pub actor: &'a str,
    pub action: LifecycleAction,
    pub request: &'a LifecycleRequest,
    pub ticket: Option<&'a str>,
}

impl LifecycleOperation<'_> {
    fn hash(&self) -> Result<[u8; 32], WorktreeError> {
        digest(&("lifecycle", self.action, self.request, self.ticket))
    }
}

impl ProjectStore {
    pub(in crate::projects) fn lifecycle_replay<T: serde::de::DeserializeOwned>(
        &self,
        project: &ProjectId,
        op: &LifecycleOperation<'_>,
    ) -> Result<Option<T>, WorktreeError> {
        let key = &op.request.operation_id;
        if key.0.trim().is_empty() || key.0.len() > 256 {
            return Err(WorktreeError::InvalidRequest);
        }
        let conn = self.worktree_conn();
        if previous(&conn, op.actor, project, key, &op.hash()?)?.is_none() {
            return Ok(None);
        }
        let result: Option<String> = conn.query_row(
            "SELECT result FROM worktree_lifecycle WHERE actor=? AND project_id=? AND operation_id=?",
            params![op.actor, project.0, key.0],
            |row| row.get(0),
        ).map_err(storage)?;
        decode(&result.ok_or(WorktreeError::Conflict)?).map(Some)
    }

    pub(in crate::projects) fn begin_lifecycle(
        &self,
        tree: &WorktreeSnapshot,
        op: &LifecycleOperation<'_>,
        review: Option<&ReviewTicket>,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        let mut conn = self.worktree_conn();
        let tx = immediate(&mut conn)?;
        if snapshot(&tx, &tree.id.0)?.revision != op.request.revision {
            return Err(WorktreeError::Conflict);
        }
        let key = &op.request.operation_id.0;
        let phase = if review.is_some() {
            "review"
        } else {
            "lifecycle"
        };
        expect_one(tx.execute(
            "INSERT INTO worktree_operations (creator_id,project_id,operation_id,request_digest,worktree_id,phase)
             VALUES(?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            params![op.actor, tree.project_id.0, key, op.hash()?, tree.id.0, phase],
        ))?;
        let receipt = review.map(encode).transpose()?;
        tx.execute(
            "INSERT INTO worktree_lifecycle (actor,project_id,operation_id,revision,ticket,result)
             VALUES(?,?,?,?,?,?)",
            params![
                op.actor,
                tree.project_id.0,
                key,
                tree.revision.0,
                review.map(|r| &r.ticket),
                receipt
            ],
        )
        .map_err(storage)?;
        if review.is_none() {
            let action = encode(&op.action)?;
            tx.execute(
                "INSERT INTO worktree_lifecycle_steps (actor,project_id,operation_id,action,proposal)
                 VALUES (?,?,?,?,?)",
                params![op.actor,tree.project_id.0,key,action,op.ticket],
            ).map_err(storage)?;
            // Freeze new runs, input and resource admission before stopping existing writers.
            let state = if op.action == LifecycleAction::Remove {
                WorktreeState::Removing
            } else {
                WorktreeState::NeedsAttention
            };
            set_state(
                &tx,
                tree,
                state,
                Some("lifecycle operation pending; reconcile if interrupted"),
            )?;
        }
        let updated = snapshot(&tx, &tree.id.0)?;
        tx.commit().map_err(storage)?;
        Ok(updated)
    }

    /// The same SQLite writer that checks the original binding installs the rebind fence.
    /// No transaction or connection lock is held across a Git subprocess.
    pub(in crate::projects) fn enter_lifecycle_commit(
        &self,
        tree: &WorktreeSnapshot,
        op: &LifecycleOperation<'_>,
    ) -> Result<(), WorktreeError> {
        let conn = self.worktree_conn();
        expect_one(conn.execute(
            "UPDATE worktree_lifecycle_steps SET committing=1
            WHERE actor=?1 AND project_id=?2 AND operation_id=?3 AND committing=0 AND EXISTS (
                SELECT 1 FROM worktrees w JOIN worktree_creations c ON c.worktree_id=w.id
                JOIN projects p ON p.id=w.project_id
                WHERE w.id=?4 AND w.project_id=?2 AND w.revision=?5 AND p.workspace_path_verified=1
                AND p.workspace_path=c.workspace_path AND p.status='active')",
            params![
                op.actor,
                tree.project_id.0,
                op.request.operation_id.0,
                tree.id.0,
                tree.revision.0
            ],
        ))
    }

    pub(in crate::projects) fn worktree_lock_path(
        &self,
        id: &WorktreeId,
    ) -> Result<Option<std::path::PathBuf>, WorktreeError> {
        let conn = self.worktree_conn();
        let db = conn.path().ok_or(WorktreeError::Storage)?;
        if db.is_empty() {
            return Ok(None);
        }
        let id = uuid::Uuid::parse_str(&id.0).map_err(|_| WorktreeError::Storage)?;
        Ok(Some(
            std::path::Path::new(db).with_added_extension(format!("worktree-{id}.lock")),
        ))
    }

    pub(in crate::projects) fn interrupted_lifecycle(
        &self,
        tree: &WorktreeSnapshot,
    ) -> Result<Option<InterruptedLifecycle>, WorktreeError> {
        let conn = self.worktree_conn();
        let record = conn.query_row(
            "SELECT s.action, s.committing, proposal.result FROM worktree_lifecycle l
            JOIN worktree_operations o ON o.creator_id=l.actor AND o.project_id=l.project_id AND o.operation_id=l.operation_id
            LEFT JOIN worktree_lifecycle_steps s ON s.actor=l.actor AND s.project_id=l.project_id AND s.operation_id=l.operation_id
            LEFT JOIN worktree_lifecycle proposal ON proposal.ticket=s.proposal
            WHERE o.worktree_id=? AND l.revision+1=? AND l.result IS NULL",
            params![tree.id.0,tree.revision.0],
            |row| Ok((
                row.get::<_,Option<String>>(0)?,
                row.get::<_,Option<bool>>(1)?,
                row.get::<_,Option<String>>(2)?,
            )),
        ).optional().map_err(storage)?;
        let Some((action, committing, ticket)) = record else {
            return Ok(None);
        };
        Ok(Some(InterruptedLifecycle {
            action: action.as_deref().map(decode).transpose()?,
            committing: committing.unwrap_or(false),
            review: ticket.as_deref().map(decode).transpose()?,
        }))
    }

    pub(in crate::projects) fn failed_removals(
        &self,
        project: &ProjectId,
    ) -> Result<Vec<(String, String)>, WorktreeError> {
        rows(
            &self.worktree_conn(),
            "SELECT s.proposal, w.diagnostic FROM worktree_lifecycle_steps s
            JOIN worktree_operations o ON o.creator_id=s.actor AND o.project_id=s.project_id AND o.operation_id=s.operation_id
            JOIN worktree_lifecycle l ON l.actor=s.actor AND l.project_id=s.project_id AND l.operation_id=s.operation_id
            JOIN worktrees w ON w.id=o.worktree_id WHERE s.project_id=? AND s.action=? AND l.result IS NOT NULL
            AND w.state='needs_attention' AND w.revision=l.revision+2 AND w.diagnostic IS NOT NULL ORDER BY l.rowid DESC",
            params![project.0, encode(&LifecycleAction::Remove)?],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    pub(in crate::projects) fn finish_lifecycle(
        &self,
        tree: &WorktreeSnapshot,
        op: &LifecycleOperation<'_>,
        result: Result<WorktreeState, &str>,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        let mut conn = self.worktree_conn();
        let tx = immediate(&mut conn)?;
        set_state(
            &tx,
            tree,
            result.unwrap_or(WorktreeState::NeedsAttention),
            result.err(),
        )?;
        let updated = snapshot(&tx, &tree.id.0)?;
        let summary = encode(&LifecycleSummary::from(&updated))?;
        expect_one(tx.execute(
            "UPDATE worktree_lifecycle SET result=?
             WHERE actor=? AND project_id=? AND operation_id=? AND result IS NULL",
            params![
                summary,
                op.actor,
                tree.project_id.0,
                op.request.operation_id.0
            ],
        ))?;
        tx.commit().map_err(storage)?;
        Ok(updated)
    }

    pub(in crate::projects) fn pending_reviews(
        &self,
        project: &ProjectId,
        ticket: Option<&str>,
    ) -> Result<Vec<ReviewTicket>, WorktreeError> {
        let conn = self.worktree_conn();
        let mut query = conn
            .prepare(
                "SELECT l.result FROM worktree_lifecycle l JOIN worktree_operations o
            ON l.actor=o.creator_id AND l.project_id=o.project_id AND l.operation_id=o.operation_id
            JOIN worktrees w ON w.id=o.worktree_id WHERE l.project_id=?1 AND l.revision=w.revision
            AND l.ticket IS NOT NULL AND (?2 IS NULL OR l.ticket=?2) ORDER BY l.rowid",
            )
            .map_err(storage)?;
        let rows = query
            .query_map(params![project.0, ticket], |r| r.get::<_, String>(0))
            .map_err(storage)?;
        rows.map(|r| decode(&r.map_err(storage)?)).collect()
    }

    pub(in crate::projects) fn departed_worktrees(
        &self,
        project: &ProjectId,
    ) -> Result<Vec<WorktreeSnapshot>, WorktreeError> {
        let conn = self.worktree_conn();
        let mut query = conn
            .prepare(
                "SELECT id FROM worktrees w WHERE project_id=? AND state <> 'removed'
             AND NOT EXISTS(SELECT 1 FROM project_members m
                            WHERE m.project_id=w.project_id AND m.user_id=w.creator_id)",
            )
            .map_err(storage)?;
        let rows = query
            .query_map([&project.0], |r| r.get::<_, String>(0))
            .map_err(storage)?;
        rows.map(|r| snapshot(&conn, &r.map_err(storage)?))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::worktrees::{OperationId, ProjectId, Revision};
    use rusqlite::Connection;

    fn reservation() -> Reservation {
        Reservation {
            creator_id: "alice".into(),
            project_id: ProjectId("project".into()),
            operation_id: OperationId("create-1".into()),
            title: "登录".into(),
            description: None,
            repository: "/repo/.git".into(),
            path: "/repo/.worktrees/login-1234".into(),
            branch: "refs/heads/task/login-1234".into(),
            base_ref: "refs/heads/main".into(),
            base_commit: "a".repeat(40),
            merge_target: Some("refs/heads/main".into()),
        }
    }

    #[test]
    fn worktree_reservation_replay() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("projects.sqlite");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT NOT NULL, owner_user_id TEXT,
             workspace_path TEXT, status TEXT, created_at INTEGER, updated_at INTEGER,
             last_used_at INTEGER);
             INSERT INTO projects VALUES ('project','Original','alice','/repo','active',1,2,3);",
        )
        .unwrap();
        let store = ProjectStore::new(conn);
        store.create_schema().unwrap();
        let request = reservation();
        let first = store.reserve_worktree(&request).unwrap();
        assert!(matches!(first, ReservationOutcome::Reserved(_)));
        assert_eq!(first.snapshot().state, WorktreeState::Creating);
        assert_eq!(first.snapshot().revision, Revision(1));
        drop(store);

        let store = ProjectStore::new(Connection::open(&db).unwrap());
        store.create_schema().unwrap();
        store.create_schema().unwrap();
        let replay = store.reserve_worktree(&request).unwrap();
        assert!(matches!(replay, ReservationOutcome::Replayed(_)));
        assert_eq!(first.id(), replay.id());
        assert_eq!(first.snapshot(), replay.snapshot());
        let mut changed = request.clone();
        changed.title.push('!');
        assert_eq!(
            store.reserve_worktree(&changed),
            Err(WorktreeError::Conflict)
        );
        changed = request.clone();
        changed.description = Some("different prompt".into());
        assert_eq!(
            store.reserve_worktree(&changed),
            Err(WorktreeError::Conflict)
        );
        changed = request.clone();
        changed.base_commit = "b".repeat(40);
        assert_eq!(
            store.reserve_worktree(&changed),
            Err(WorktreeError::Conflict)
        );
        let mut other = request.clone();
        other.creator_id = "bob".into();
        assert_eq!(store.reserve_worktree(&other), Err(WorktreeError::Conflict));
        other.branch.push('b');
        other.path.push('b');
        let second = store.reserve_worktree(&other).unwrap();
        assert_ne!(first.id(), second.id());
        assert_eq!(second.snapshot().creator_id, "bob");
        let conn = store.conn.lock().unwrap();
        let old: (String, String, i64) = conn
            .query_row(
                "SELECT name,workspace_path,last_used_at FROM projects WHERE id='project'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(old, ("Original".into(), "/repo".into(), 3));
    }

    fn catalog(conn: Connection) -> ProjectStore {
        let store = ProjectStore::new(conn);
        store.create_schema().unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "INSERT INTO projects (id,name,created_at,updated_at,last_used_at)
             VALUES ('project','One',1,1,1),('second','Two',1,1,1);",
            )
            .unwrap();
        store
    }

    #[test]
    fn worktree_pty_ownership_restores_natural_exit_only_for_its_creator_and_tree() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("projects.sqlite");
        let store = catalog(Connection::open(&db).unwrap());
        let first = store.reserve_worktree(&reservation()).unwrap();
        let tree = first.id();
        let mut other = reservation();
        other.operation_id = OperationId("create-2".into());
        other.path.push('2');
        other.branch.push('2');
        let never = store.reserve_worktree(&other).unwrap();
        assert!(!store.terminal_exited("alice", tree).unwrap());
        store.set_terminal_exited("alice", tree, true).unwrap();
        drop(store);

        let reopen = || {
            let store = ProjectStore::new(Connection::open(&db).unwrap());
            store.create_schema().unwrap();
            store
        };
        let store = reopen();
        assert!(store.terminal_exited("alice", tree).unwrap());
        assert!(!store.terminal_exited("bob", tree).unwrap());
        assert!(!store.terminal_exited("alice", never.id()).unwrap());
        store.set_terminal_exited("bob", tree, false).unwrap();
        assert!(store.terminal_exited("alice", tree).unwrap());
        store.set_terminal_exited("alice", tree, false).unwrap();
        drop(store);
        assert!(!reopen().terminal_exited("alice", tree).unwrap());
    }

    #[test]
    fn worktree_reservation_replay_is_atomic_across_connections() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("projects.sqlite");
        let stores = [
            catalog(Connection::open(&db).unwrap()),
            ProjectStore::new(Connection::open(&db).unwrap()),
        ];
        let barrier = std::sync::Barrier::new(2);
        let [a, b] = std::thread::scope(|scope| {
            stores
                .each_ref()
                .map(|store| {
                    scope.spawn(|| {
                        barrier.wait();
                        store.reserve_worktree(&reservation()).unwrap()
                    })
                })
                .map(|join| join.join().unwrap())
        });
        assert_eq!(a.id(), b.id());
        assert_ne!(
            matches!(a, ReservationOutcome::Reserved(_)),
            matches!(b, ReservationOutcome::Reserved(_))
        );
    }

    #[test]
    fn worktree_reservation_replay_rolls_back_failed_journal() {
        let store = catalog(Connection::open_in_memory().unwrap());
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER broken_journal BEFORE INSERT ON worktree_operations
             BEGIN SELECT RAISE(ABORT, 'journal write failed'); END;",
            )
            .unwrap();
        let request = reservation();
        assert_eq!(
            store.reserve_worktree(&request),
            Err(WorktreeError::Storage)
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER broken_journal")
            .unwrap();
        let first = store.reserve_worktree(&request).unwrap();
        assert!(matches!(first, ReservationOutcome::Reserved(_)));
        let attention = store
            .update_worktree_state(
                first.snapshot(),
                WorktreeState::NeedsAttention,
                Some("missing checkout"),
            )
            .unwrap();
        assert_eq!(attention.diagnostic.as_deref(), Some("missing checkout"));
        assert_eq!(
            store.reserve_worktree(&request).unwrap().snapshot(),
            &attention
        );
        let phase: String = store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT phase FROM worktree_operations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(phase, "creating");
    }

    #[test]
    fn worktree_reservation_replay_scopes_resources_and_keeps_tombstones() {
        let store = catalog(Connection::open_in_memory().unwrap());
        let request = reservation();
        let first = store.reserve_worktree(&request).unwrap();
        let mut other = request.clone();
        other.project_id = ProjectId("unknown".into());
        assert_eq!(store.reserve_worktree(&other), Err(WorktreeError::NotFound));
        other.project_id = ProjectId("second".into());
        other.branch.push('2');
        assert_eq!(store.reserve_worktree(&other), Err(WorktreeError::Conflict));
        other.path.push('2');
        other.branch = request.branch.clone();
        assert_eq!(store.reserve_worktree(&other), Err(WorktreeError::Conflict));
        other.branch.push('2');
        let second = store.reserve_worktree(&other).unwrap();
        assert_ne!(first.id(), second.id());
        {
            let conn = store.conn.lock().unwrap();
            let sql = "INSERT INTO worktree_sessions(session_key,worktree_id) VALUES (?1,?2)";
            conn.execute(sql, ["s1", &first.id().0]).unwrap();
            conn.execute(sql, ["s2", &first.id().0]).unwrap();
            assert!(conn.execute(sql, ["s1", &second.id().0]).is_err());
        }
        let mut wrong_owner = first.snapshot().clone();
        wrong_owner.creator_id = "bob".into();
        assert_eq!(
            store.update_worktree_state(&wrong_owner, WorktreeState::Ready, None),
            Err(WorktreeError::Conflict)
        );
        let ready = store
            .update_worktree_state(first.snapshot(), WorktreeState::Ready, None)
            .unwrap();
        assert_eq!(ready.revision, Revision(2));
        assert_eq!(ready.resources.len(), 2);
        assert_eq!(
            store.update_worktree_state(first.snapshot(), WorktreeState::Archived, None),
            Err(WorktreeError::Conflict)
        );
        let archived = store
            .update_worktree_state(&ready, WorktreeState::Archived, None)
            .unwrap();
        let mut reuse = request.clone();
        reuse.operation_id = OperationId("create-2".into());
        assert_eq!(store.reserve_worktree(&reuse), Err(WorktreeError::Conflict));
        let removing = store
            .update_worktree_state(&archived, WorktreeState::Removing, None)
            .unwrap();
        let removed = store
            .update_worktree_state(&removing, WorktreeState::Removed, None)
            .unwrap();
        assert_eq!(
            store.update_worktree_state(&removed, WorktreeState::Ready, None),
            Err(WorktreeError::Conflict)
        );
        assert_ne!(store.reserve_worktree(&reuse).unwrap().id(), first.id());
        let replay = store.reserve_worktree(&request).unwrap();
        assert_eq!(replay.snapshot(), &removed);
    }
}
