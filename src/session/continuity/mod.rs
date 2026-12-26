//! Durable session identity and transaction boundaries for recovery readers.

use super::{EventSeq, SessionId};
use crate::scope::{ScopeAttribution, ScopeId};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScopeKey {
    pub instance: Uuid,
    pub workspace: String,
    pub owner: String,
    pub session: SessionId,
    pub incarnation: Uuid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Position {
    pub source: Source,
    pub commit: u64,
    pub visibility: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Source {
    Session,
    Task,
    Queue,
    Child,
    Process,
}

impl Source {
    // Persisted bit assignments are independent of enum declaration order.
    fn bit(self) -> u8 {
        match self {
            Self::Session => 0,
            Self::Task => 1,
            Self::Child => 2,
            Self::Queue => 4,
            Self::Process => 8,
        }
    }
}

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    // The enclosing event migration owns the savepoint, including the initial cut.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_continuity_errors (
        incarnation TEXT NOT NULL, source TEXT NOT NULL, visibility INTEGER NOT NULL,
        error_code TEXT NOT NULL, PRIMARY KEY(incarnation,source))",
    )?;
    let installed: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_continuity_instance')",
        [], |row| row.get(0),
    )?;
    if installed {
        // NULL means the old writer never attested which sources were used.
        if !conn.column_exists(None, "session_continuity_scopes", "source_mask")? {
            conn.execute_batch(
                "ALTER TABLE session_continuity_scopes ADD COLUMN source_mask INTEGER",
            )?;
        }
        return Ok(());
    }
    conn.execute_batch(
        "CREATE TABLE session_continuity_instance (
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), instance TEXT NOT NULL
         );
         CREATE TABLE session_continuity_scopes (
            cursor INTEGER PRIMARY KEY AUTOINCREMENT,
            incarnation TEXT NOT NULL UNIQUE,
            session_id TEXT UNIQUE,
            session_row INTEGER, owner TEXT, workspace TEXT, source_mask INTEGER
         );
         CREATE TABLE session_continuity_batches (
            commit_id INTEGER PRIMARY KEY AUTOINCREMENT,
            scope_cursor INTEGER NOT NULL REFERENCES session_continuity_scopes(cursor),
            first_seq INTEGER, last_seq INTEGER, visibility INTEGER NOT NULL
         );
         CREATE INDEX session_continuity_by_scope ON session_continuity_batches(scope_cursor, commit_id);",
    )?;
    conn.execute(
        "INSERT INTO session_continuity_instance VALUES (1, ?1)",
        [Uuid::new_v4().to_string()],
    )?;
    // Older journals have no batch boundaries. Their existing prefix is one
    // migration snapshot per session, never a sequence inferred from timestamps.
    // Apply the full reset before validating or measuring the current incarnation.
    // Without a reset, even zero and negative seqs must reach validation.
    let mut stmt = conn.prepare(
        "SELECT e.session_id, MIN(e.seq), MAX(e.seq),
                MAX(typeof(e.seq)<>'integer' OR e.seq<=0)
         FROM session_events e
         LEFT JOIN session_raw_resets r ON r.session_id=e.session_id
         WHERE typeof(e.session_id)='text' AND (r.through_seq IS NULL OR e.seq>r.through_seq)
         GROUP BY e.session_id ORDER BY e.session_id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let Ok(raw) = row.get_ref(0)?.as_str() else {
            continue;
        };
        // Validate every seq before reading the extrema. SQLite can order text
        // above integers and hide a non-integer between two valid endpoints.
        if row.get::<_, bool>(3)? {
            insert_scope(conn, raw, None)?;
        } else {
            record_batch(conn, raw, Some((row.get(1)?, row.get(2)?)))?;
        }
    }
    conn.execute("UPDATE session_continuity_scopes SET source_mask=NULL", [])?;
    Ok(())
}

fn has_attribution(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT count(*)=5 FROM pragma_table_info('sessions')
         WHERE name IN ('id','key','agent_id','owner_user_id','scope_id')",
        [],
        |row| row.get(0),
    )
}

fn native_session(raw: &str) -> Option<SessionId> {
    let id: SessionId = serde_json::from_str(raw).ok()?;
    // Legacy spellings must not make two journal streams claim one display key.
    if serde_json::to_string(&id).ok()? != raw || SessionId::parse(&id.to_key_string())? != id {
        return None;
    }
    Some(id)
}

fn attribution(owner: &str, workspace: &str) -> Option<ScopeAttribution> {
    let attr = ScopeAttribution::from_persisted(Some(owner), Some(workspace))?;
    if owner.trim().is_empty() {
        return None;
    }
    match &attr.scope {
        ScopeId::Personal(user) if user == owner => Some(attr),
        ScopeId::Project(project) if !project.trim().is_empty() => Some(attr),
        _ => None,
    }
}

fn binding(conn: &Connection, raw: &str) -> rusqlite::Result<Option<(i64, ScopeAttribution)>> {
    let Some(session) = native_session(raw) else {
        return Ok(None);
    };
    if !has_attribution(conn)? {
        #[cfg(unix)]
        if !conn.table_exists(None, "sessions")? {
            return Ok(revocation::file_binding(conn, &session));
        }
        return Ok(None);
    }
    conn.query_row(
        "SELECT id, owner_user_id, scope_id FROM sessions WHERE key=?1
         GROUP BY key HAVING count(*)=1 AND agent_id=?2 AND typeof(id)='integer'
         AND typeof(owner_user_id)='text' AND typeof(scope_id)='text'",
        params![session.to_key_string(), session.agent_id()],
        |row| {
            let id = row.get(0)?;
            let (Ok(owner), Ok(workspace)) = (row.get_ref(1)?.as_str(), row.get_ref(2)?.as_str())
            else {
                return Ok(None);
            };
            Ok(attribution(owner, workspace).map(|attr| (id, attr)))
        },
    )
    .optional()
    .map(Option::flatten)
}

// NULL session_row quarantines an unproven incarnation even after later appends.
fn insert_scope(
    conn: &Connection,
    raw: &str,
    bound: Option<(i64, ScopeAttribution)>,
) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO session_continuity_scopes(incarnation,session_id,session_row,owner,workspace,source_mask)
         VALUES (?1,?2,?3,?4,?5,0)",
        params![
            Uuid::new_v4().to_string(),
            raw,
            bound.as_ref().map(|b| b.0),
            bound.as_ref().map(|b| &b.1.owner_user_id),
            bound.as_ref().map(|b| b.1.scope.render()),
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Called once inside each source transaction, after inserts and retirements.
/// The inclusive native range is absent for a retirement without inserts.
pub(super) fn record_batch(
    conn: &Connection,
    raw: &str,
    inserted: Option<(EventSeq, EventSeq)>,
) -> rusqlite::Result<()> {
    let cursor: Option<i64> = conn
        .prepare_cached("SELECT cursor FROM session_continuity_scopes WHERE session_id=?1")?
        .query_row([raw], |row| row.get(0))
        .optional()?;
    let cursor = match cursor {
        Some(cursor) => cursor,
        None => insert_scope(conn, raw, binding(conn, raw)?)?,
    };
    let (first, last) = inserted.unzip();
    conn.prepare_cached(
        "INSERT INTO session_continuity_batches(scope_cursor,first_seq,last_seq,visibility)
         VALUES (?1, ?2, ?3, COALESCE((SELECT generation FROM session_retire_generations WHERE session_id=?4),0))",
    )?.execute(params![cursor, first, last, raw])?;
    Ok(())
}

pub(super) fn close_incarnation(conn: &Connection, raw: &str) -> rusqlite::Result<()> {
    // A gateway delete removes the metadata row *after* the event reset. Bind
    // the next incarnation only when it has its own first committed batch.
    conn.execute(
        "UPDATE session_continuity_scopes SET session_id=NULL,session_row=NULL,owner=NULL,workspace=NULL
         WHERE session_id=?1", [raw],
    )?;
    Ok(())
}

pub(super) fn page(
    conn: &Connection,
    after: Option<u64>,
    limit: u32,
) -> rusqlite::Result<Vec<(u64, ScopeKey, Position)>> {
    let Ok(after) = i64::try_from(after.unwrap_or(0)) else {
        return Ok(Vec::new());
    };
    if limit == 0 {
        return Ok(Vec::new());
    }
    let instance = conn.query_row(
        "SELECT instance FROM session_continuity_instance WHERE singleton=1",
        [],
        |row| row.get::<_, String>(0),
    )?;
    let instance = Uuid::parse_str(&instance).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    // Check the current metadata row as well as the stamp taken at first write.
    // Filter before counting the limit so an ambiguous row cannot end a scan.
    let mut stmt = conn.prepare(
        "SELECT c.cursor,c.incarnation,c.session_id,c.session_row,c.owner,c.workspace,b.commit_id,b.visibility
         FROM session_continuity_scopes c
         JOIN session_continuity_batches b ON b.commit_id=(
            SELECT MAX(commit_id) FROM session_continuity_batches WHERE scope_cursor=c.cursor)
         WHERE c.cursor>?1 AND c.session_id IS NOT NULL AND c.session_row IS NOT NULL
            AND c.owner IS NOT NULL AND c.workspace IS NOT NULL ORDER BY c.cursor",
    )?;
    let mut rows = stmt.query([after])?;
    let mut page = Vec::new();
    while let Some(row) = rows.next()? {
        let raw: String = row.get(2)?;
        let Some(session) = native_session(&raw) else {
            continue;
        };
        let Ok(incarnation) = Uuid::parse_str(&row.get::<_, String>(1)?) else {
            continue;
        };
        let Some((stamp, attr)) = binding(conn, &raw)? else {
            continue;
        };
        let owner: String = row.get(4)?;
        let workspace: String = row.get(5)?;
        if stamp != row.get::<_, i64>(3)?
            || attr.owner_user_id != owner
            || attr.scope.render() != workspace
        {
            continue;
        }
        page.push((
            row.get(0)?,
            ScopeKey {
                instance,
                workspace,
                owner,
                session,
                incarnation,
            },
            Position {
                source: Source::Session,
                commit: row.get(6)?,
                visibility: row.get(7)?,
            },
        ));
        if page.len() == limit as usize {
            break;
        }
    }
    Ok(page)
}

pub(crate) mod export;
#[cfg(feature = "test-helpers")]
pub use export::{carry_scope, with_run};
pub use export::{ArtifactRef, FileRecoverySource, PublicFact, RecoveryRecord, RecoverySource};

// Only the authorized reader is public in production.
#[cfg(all(unix, not(feature = "test-helpers")))]
mod replica;
#[cfg(all(unix, feature = "test-helpers"))]
pub mod replica;

#[cfg(unix)]
pub(crate) use replica::open_child;
#[cfg(unix)]
pub mod inspect;

#[cfg(unix)]
pub mod revocation;

#[cfg(unix)]
pub mod restore;

#[cfg(unix)]
pub mod catchup;

pub(crate) mod binding;
pub mod policy;

pub(crate) mod view;
