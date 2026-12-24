use super::domain::{Binding, DelegationError, Grant, Result};
use super::transition::{Attempt, Change, Due, Outcome, Row};
use crate::sync_primitives::Mutex;
use crate::tasks::cron::config::CronConfig;
use crate::utils::sqlite_open::open_sqlite_safe;
use aleph_protocol::pr_delegation::{AttemptKind, DelegationId, OperationId};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::Path;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS pr_delegation_clock (
        singleton INTEGER PRIMARY KEY CHECK(singleton=1), utc INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS pr_delegations (
        id TEXT PRIMARY KEY NOT NULL,
        principal TEXT NOT NULL,
        draft TEXT NOT NULL,
        binding TEXT NOT NULL,
        confirmed_at INTEGER NOT NULL,
        control_version INTEGER NOT NULL,
        observation_seq INTEGER NOT NULL,
        progress TEXT NOT NULL,
        due_at INTEGER,
        terminal_at INTEGER
    );
    CREATE INDEX IF NOT EXISTS pr_due ON pr_delegations(due_at, id) WHERE due_at IS NOT NULL;
    CREATE INDEX IF NOT EXISTS pr_owner ON pr_delegations(principal, id);
    CREATE TABLE IF NOT EXISTS pr_delegation_attempts (
        id TEXT PRIMARY KEY NOT NULL,
        delegation TEXT NOT NULL REFERENCES pr_delegations(id) ON DELETE CASCADE,
        sequence INTEGER NOT NULL,
        sending INTEGER NOT NULL,
        pending INTEGER NOT NULL,
        record TEXT NOT NULL,
        UNIQUE(delegation, sequence)
    );
    CREATE UNIQUE INDEX IF NOT EXISTS pr_pending ON pr_delegation_attempts(delegation) WHERE pending=1;
    CREATE UNIQUE INDEX IF NOT EXISTS pr_send ON pr_delegation_attempts(delegation) WHERE sending=1;
    CREATE TABLE IF NOT EXISTS pr_delegation_operations (
        principal TEXT NOT NULL,
        operation TEXT NOT NULL,
        digest BLOB NOT NULL,
        delegation TEXT NOT NULL,
        PRIMARY KEY(principal, operation)
    );";

const SELECT_ROW: &str = "SELECT id, principal, draft, binding, confirmed_at, control_version,
    observation_seq, progress, (SELECT record FROM pr_delegation_attempts
        WHERE delegation=pr_delegations.id ORDER BY sequence DESC LIMIT 1)
    FROM pr_delegations";

impl From<rusqlite::Error> for DelegationError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error.to_string())
    }
}

impl From<serde_json::Error> for DelegationError {
    fn from(error: serde_json::Error) -> Self {
        Self::Storage(error.to_string())
    }
}

#[derive(Clone)]
pub struct Store {
    connection: std::sync::Arc<Mutex<Connection>>,
    retention_days: u32,
    pub(super) wake: std::sync::Arc<tokio::sync::Notify>,
}

impl Store {
    pub fn from_config(config: &CronConfig) -> Result<Self> {
        let mut store = Self::open(Path::new(&config.expand_db_path()))?;
        store.retention_days = config.history_retention_days;
        Ok(store)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let mut connection = open_sqlite_safe(path)?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS pr_delegation_schema (
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), version INTEGER NOT NULL);
            INSERT OR IGNORE INTO pr_delegation_schema VALUES(1,1);",
        )?;
        let version: i64 = tx.query_row(
            "SELECT version FROM pr_delegation_schema WHERE singleton=1",
            [],
            |r| r.get(0),
        )?;
        if version != 1 {
            return Err(DelegationError::UnsupportedVersion);
        }
        tx.execute_batch(SCHEMA)?;
        tx.commit()?;
        Ok(Self {
            connection: std::sync::Arc::new(Mutex::new(connection)),
            retention_days: CronConfig::default().history_retention_days,
            wake: Default::default(),
        })
    }

    pub(super) fn shares_connection(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.connection, &other.connection)
    }

    pub(super) fn connect(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| DelegationError::Storage("connection poisoned".into()))
    }

    pub fn get(&self, id: &DelegationId) -> Result<Row> {
        let conn = self.connect()?;
        load(&conn, id)?.ok_or(DelegationError::NotFound)
    }

    pub fn list(&self, principal: &str) -> Result<Vec<Row>> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(&format!("{SELECT_ROW} WHERE principal=? ORDER BY id"))?;
        let mut rows = stmt.query([principal])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(decode(row)?);
        }
        Ok(result)
    }

    pub fn attempts(&self, id: &DelegationId) -> Result<Vec<Attempt>> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT record FROM pr_delegation_attempts WHERE delegation=? ORDER BY sequence",
        )?;
        let mut rows = stmt.query([&id.0])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
        }
        Ok(result)
    }

    pub fn lookup(&self, principal: &str, op: &OperationId) -> Result<Option<DelegationId>> {
        let conn = self.connect()?;
        Ok(operation(&conn, principal, op)?.map(|(id, _)| id))
    }

    pub fn due(&self, now: i64, limit: usize) -> Result<Vec<Due>> {
        self.page(None, Some(now), limit)
    }

    pub(super) fn page(
        &self,
        after: Option<&str>,
        now: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Due>> {
        let conn = self.connect()?;
        let sql = match (after,now) {
            (None,Some(_)) => "WHERE due_at <= ?2 ORDER BY due_at,id LIMIT ?3",
            (Some(_),Some(_)) => "WHERE id > ?1 AND due_at <= ?2 ORDER BY id LIMIT ?3",
            (_,None) => "WHERE id > ?1 AND (terminal_at IS NULL OR EXISTS (
                SELECT 1 FROM pr_delegation_attempts WHERE delegation=pr_delegations.id AND pending=1
            )) ORDER BY id LIMIT ?3",
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT id, control_version, observation_seq FROM pr_delegations {sql}"
        ))?;
        let rows = stmt.query_map(params![after.unwrap_or_default(), now, limit], |r| {
            Ok(Due {
                id: DelegationId(r.get(0)?),
                control_version: r.get(1)?,
                observation_seq: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn next_after(&self, now: i64) -> Result<Option<i64>> {
        Ok(self.connect()?.query_row(
            "SELECT min(due_at) FROM pr_delegations WHERE due_at > ?",
            [now],
            |r| r.get(0),
        )?)
    }

    pub(super) fn rollback(&self, now: i64) -> Result<bool> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT OR IGNORE INTO pr_delegation_clock VALUES(1,?)",
            [now],
        )?;
        let rollback = behind(&conn, now)?;
        mark(&conn, now)?;
        Ok(rollback)
    }

    pub fn apply(&self, change: Change, now: i64) -> Result<Outcome> {
        let mut conn = self.connect()?;
        self.apply_locked(&mut conn, change, now)
    }

    // Dispatch keeps the same control lock through enqueue, never the SQLite transaction.
    pub(super) fn apply_locked(
        &self,
        conn: &mut Connection,
        change: Change,
        now: i64,
    ) -> Result<Outcome> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let notify = matches!(change, Change::Confirm { .. } | Change::Control { .. });
        if matches!(
            change,
            Change::ClaimRead(_)
                | Change::ClaimSend(_)
                | Change::Dispatched(_)
                | Change::PipeDispatch(..)
        ) && behind(&tx, now)?
        {
            return Ok(Outcome::Noop);
        }
        mark(&tx, now)?;
        let outcome = match change {
            Change::Cleanup => {
                if let Some(cutoff) = now.checked_sub(i64::from(self.retention_days) * 86_400_000) {
                    tx.execute("DELETE FROM pr_delegations WHERE terminal_at <= ? AND NOT EXISTS (
                        SELECT 1 FROM pr_delegation_attempts WHERE delegation=pr_delegations.id AND pending=1)", [cutoff])?;
                }
                Outcome::Noop
            }
            Change::Confirm { op, grant, binding } => {
                let principal = binding.record().principal.clone();
                let digest = digest(&("confirm", grant.draft(), &binding))?;
                once(&tx, &principal, &op, &digest, || {
                    let row = Row::create(grant, binding, now)?;
                    tx.execute("INSERT INTO pr_delegations(id, principal, draft, binding, confirmed_at,
                        control_version, observation_seq, progress, due_at) VALUES(?,?,?,?,?,?,?,?,?)",
                        params![row.id.0, principal, serde_json::to_string(row.grant.draft())?,
                        serde_json::to_string(&row.binding)?, now, row.control_version, row.observation_seq,
                        serde_json::to_string(&row.progress)?, row.due_at()])?;
                    Ok(row)
                })?
            }
            Change::Control {
                principal,
                op,
                id,
                version,
                command,
            } => {
                let digest = digest(&("control", &id, version, &command))?;
                once(&tx, &principal, &op, &digest, || {
                    let mut row = load(&tx, &id)?.ok_or(DelegationError::NotFound)?;
                    let previous = row.due();
                    row.control(&principal, version, command, now)?;
                    row.finish(now, false)?;
                    save(&tx, &row, &previous)?;
                    Ok(row)
                })?
            }
            Change::ClaimRead(due) => claim(&tx, due, AttemptKind::Read, now)?,
            Change::ClaimSend(due) => claim(&tx, due, AttemptKind::Send, now)?,
            Change::Blocked(due, reason) => update(&tx, &due.id, now, |row| {
                if row.due() != due {
                    return Ok(false);
                }
                row.blocked(reason, now)
            })?,
            Change::PipeDispatch(attempt, pipe) => {
                update(&tx, &attempt.delegation_id, now, |row| {
                    if attempt.kind != AttemptKind::Send || !row.dispatched(&attempt, now) {
                        return Ok(false);
                    }
                    if let Some(latest) = &mut row.latest {
                        latest.pipe = Some(pipe);
                    }
                    Ok(true)
                })?
            }
            Change::Dispatched(attempt) => update(&tx, &attempt.delegation_id, now, |row| {
                Ok(row.dispatched(&attempt, now))
            })?,
            Change::Settle {
                id,
                attempt,
                result,
            } => update(&tx, &id, now, |row| row.settle(&attempt, result, now))?,
            Change::Recover(due) => update(&tx, &due.id, now, |row| {
                Ok(row.due() == due && row.recover(now))
            })?,
            Change::Retire(due) => update(&tx, &due.id, now, |row| {
                Ok(row.due() == due
                    && row.progress.terminal_at.is_none()
                    && now >= row.grant.draft().deadline)
            })?,
        };
        tx.commit()?;
        if notify {
            self.wake.notify_one();
        }
        Ok(outcome)
    }
}

fn behind(conn: &Connection, now: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pr_delegation_clock WHERE utc>?)",
        [now],
        |r| r.get(0),
    )?)
}

fn mark(conn: &Connection, now: i64) -> Result<()> {
    conn.execute("UPDATE pr_delegation_clock SET utc=?1 WHERE utc<?1", [now])?;
    Ok(())
}

fn decode(r: &rusqlite::Row<'_>) -> Result<Row> {
    let confirmed_at = r.get(4)?;
    let grant = Grant::validate(serde_json::from_str(&r.get::<_, String>(2)?)?, confirmed_at)?;
    let binding = Binding::restore(serde_json::from_str(&r.get::<_, String>(3)?)?)?;
    if binding.record().principal != r.get::<_, String>(1)?
        || binding.record().session != grant.draft().session
    {
        return Err(DelegationError::ScopeMismatch);
    }
    Ok(Row {
        id: DelegationId(r.get(0)?),
        grant,
        binding,
        confirmed_at,
        control_version: r.get(5)?,
        observation_seq: r.get(6)?,
        progress: serde_json::from_str(&r.get::<_, String>(7)?)?,
        latest: r
            .get::<_, Option<String>>(8)?
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?,
    })
}

pub(super) fn load(conn: &Connection, id: &DelegationId) -> Result<Option<Row>> {
    let mut stmt = conn.prepare_cached(&format!("{SELECT_ROW} WHERE id=?"))?;
    let mut rows = stmt.query([&id.0])?;
    rows.next()?.map(decode).transpose()
}

fn digest(value: &impl Serialize) -> Result<Vec<u8>> {
    Ok(Sha256::digest(serde_json::to_vec(value)?).to_vec())
}

fn operation(
    conn: &Connection,
    principal: &str,
    op: &OperationId,
) -> Result<Option<(DelegationId, Vec<u8>)>> {
    Ok(conn.query_row("SELECT delegation, digest FROM pr_delegation_operations WHERE principal=? AND operation=?",
        params![principal, op.0], |r| Ok((DelegationId(r.get(0)?), r.get(1)?))).optional()?)
}

fn once(
    conn: &Connection,
    principal: &str,
    op: &OperationId,
    digest: &[u8],
    apply: impl FnOnce() -> Result<Row>,
) -> Result<Outcome> {
    let row = if let Some((id, stored)) = operation(conn, principal, op)? {
        if stored != digest {
            return Err(DelegationError::Conflict);
        }
        load(conn, &id)?.ok_or(DelegationError::NotFound)?
    } else {
        let row = apply()?;
        conn.execute("INSERT INTO pr_delegation_operations(principal, operation, digest, delegation) VALUES(?,?,?,?)",
            params![principal, op.0, digest, row.id.0])?;
        row
    };
    Ok(Outcome::Projection(Box::new(row)))
}

fn save(conn: &Connection, row: &Row, previous: &Due) -> Result<()> {
    let changed = conn.execute(
        "UPDATE pr_delegations SET binding=?, control_version=?, observation_seq=?,
        progress=?, due_at=?, terminal_at=? WHERE id=? AND control_version=? AND observation_seq=?",
        params![
            serde_json::to_string(&row.binding)?,
            row.control_version,
            row.observation_seq,
            serde_json::to_string(&row.progress)?,
            row.due_at(),
            row.progress.terminal_at,
            row.id.0,
            previous.control_version,
            previous.observation_seq
        ],
    )?;
    if changed != 1 {
        return Err(DelegationError::Conflict);
    }
    Ok(())
}

fn claim(conn: &Connection, due: Due, kind: AttemptKind, now: i64) -> Result<Outcome> {
    let Some(mut row) = load(conn, &due.id)?.filter(|row| row.due() == due) else {
        return Ok(Outcome::Noop);
    };
    let Some(attempt) = row.claim(kind, now) else {
        return Ok(Outcome::Noop);
    };
    row.finish(now, true)?;
    save(conn, &row, &due)?;
    conn.execute(
        "INSERT INTO pr_delegation_attempts(id, delegation, sequence, sending, pending, record)
        VALUES(?,?,?,?,1,?)",
        params![
            attempt.id.0,
            row.id.0,
            attempt.observation_seq,
            kind == AttemptKind::Send,
            serde_json::to_string(&attempt)?
        ],
    )?;
    Ok(Outcome::Attempt(attempt))
}

fn update(
    conn: &Connection,
    id: &DelegationId,
    now: i64,
    apply: impl FnOnce(&mut Row) -> Result<bool>,
) -> Result<Outcome> {
    let Some(mut row) = load(conn, id)? else {
        return Ok(Outcome::Noop);
    };
    let previous = row.due();
    let old = row.latest.clone();
    let changed = apply(&mut row)?;
    if old != row.latest {
        if let Some(a) = &row.latest {
            conn.execute(
                "UPDATE pr_delegation_attempts SET pending=?, record=? WHERE delegation=? AND id=?",
                params![a.pending(), serde_json::to_string(a)?, id.0, a.id.0],
            )?;
        }
    }
    if !changed {
        return Ok(Outcome::Noop);
    }
    row.finish(now, true)?;
    save(conn, &row, &previous)?;
    Ok(Outcome::Projection(Box::new(row)))
}
