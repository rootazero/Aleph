//! SQLite authority for the current or most recent loop per session.

use std::path::Path;
use std::sync::{OnceLock, Weak};

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use crate::error::{AlephError, Result};
use crate::gateway::{event_bus::GatewayEventBus, events::GatewayEventFrame};
use crate::sync_primitives::Mutex;

use super::LoopState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredLoop {
    pub state: LoopState,
    pub revision: u64,
}

pub struct LoopStore {
    connection: Mutex<Connection>,
    changes: OnceLock<Weak<GatewayEventBus>>,
}

impl LoopStore {
    pub fn open(path: &Path) -> Result<Self> {
        let connection = crate::utils::sqlite_open::open_sqlite_safe(path)
            .map_err(|error| AlephError::other(format!("open loop store: {error}")))?;
        Self::initialize(connection)
    }

    #[cfg(test)]
    pub(super) fn in_memory() -> Result<Self> {
        Self::initialize(Connection::open_in_memory().map_err(database_error)?)
    }

    fn initialize(connection: Connection) -> Result<Self> {
        connection
            .execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE IF NOT EXISTS session_loops (
                     session_id TEXT PRIMARY KEY,
                     revision   INTEGER NOT NULL CHECK (revision > 0),
                     state_json TEXT NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS loop_identity (
                     singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                     last_instance INTEGER NOT NULL CHECK (last_instance >= 0)
                 );
                 INSERT OR IGNORE INTO loop_identity VALUES (1, 0);
                 COMMIT;",
            )
            .map_err(database_error)?;
        Ok(Self {
            connection: Mutex::new(connection),
            changes: OnceLock::new(),
        })
    }

    pub(super) fn bind_change_events(&self, bus: &crate::sync_primitives::Arc<GatewayEventBus>) {
        let _ = self
            .changes
            .set(crate::sync_primitives::Arc::downgrade(bus));
    }

    pub(super) fn get(&self, session_id: &str) -> Result<Option<StoredLoop>> {
        let connection = self.connection.lock().map_err(database_error)?;
        read_row(&connection, session_id)
    }

    pub(super) fn list(&self) -> Result<Vec<StoredLoop>> {
        let connection = self.connection.lock().map_err(database_error)?;
        read_rows(&connection)
    }

    /// Compare with the revision read for authorization. `None` means the
    /// target had no previous row. Allocate the instance in the same transaction.
    pub(super) fn replace(
        &self,
        mut state: LoopState,
        expected_revision: Option<u64>,
    ) -> Result<Option<StoredLoop>> {
        self.transaction(|connection, changes| {
            let previous = read_row(connection, &state.session_id)?;
            if previous.as_ref().map(|row| row.revision) != expected_revision
                || previous
                    .as_ref()
                    .is_some_and(|row| row.state.cleanup_pending())
            {
                return Ok(None);
            }
            state.instance = connection
                .query_row(
                    "UPDATE loop_identity SET last_instance = last_instance + 1
                     WHERE singleton = 1 RETURNING last_instance",
                    [],
                    |row| row.get(0),
                )
                .map_err(database_error)?;
            let revision = save(connection, &state)?;
            changes.push((state.session_id.clone(), revision));
            Ok(Some(StoredLoop { state, revision }))
        })
    }

    #[cfg(test)]
    pub(super) fn put_for_test(&self, state: &LoopState) -> Result<()> {
        self.transaction(|connection, _| save(connection, state).map(|_| ()))
    }

    /// A state transition reads and writes within one database transaction.
    /// Consumers only see the transition's result after committing its write.
    pub(super) fn change<T>(
        &self,
        session_id: &str,
        transition: impl FnOnce(&mut Option<LoopState>) -> T,
    ) -> Result<T> {
        self.change_inner(session_id, None, transition)
            .map(|result| result.expect("unchecked update always executes"))
    }

    pub(super) fn change_at_revision<T>(
        &self,
        session_id: &str,
        revision: Option<u64>,
        transition: impl FnOnce(&mut Option<LoopState>) -> T,
    ) -> Result<Option<T>> {
        self.change_inner(session_id, Some(revision), transition)
    }

    fn change_inner<T>(
        &self,
        session_id: &str,
        expected: Option<Option<u64>>,
        transition: impl FnOnce(&mut Option<LoopState>) -> T,
    ) -> Result<Option<T>> {
        self.transaction(|connection, changes| {
            let previous = read_row(connection, session_id)?;
            if expected
                .is_some_and(|revision| revision != previous.as_ref().map(|row| row.revision))
            {
                return Ok(None);
            }
            let previous = previous.map(|row| row.state);
            let mut state = previous.clone();
            let result = transition(&mut state);
            if state != previous {
                if let Some(state) = state.as_ref() {
                    let revision = save(connection, state)?;
                    changes.push((state.session_id.clone(), revision));
                }
            }
            Ok(Some(result))
        })
    }

    pub(super) fn change_all<T>(
        &self,
        transition: impl FnOnce(&mut [LoopState]) -> T,
    ) -> Result<T> {
        self.transaction(|connection, changes| {
            let previous = read_rows(connection)?;
            let mut states: Vec<_> = previous.iter().map(|row| row.state.clone()).collect();
            let result = transition(&mut states);
            for (state, previous) in states.iter().zip(previous) {
                if *state != previous.state {
                    let revision = save(connection, state)?;
                    changes.push((state.session_id.clone(), revision));
                }
            }
            Ok(result)
        })
    }

    fn transaction<T>(
        &self,
        operation: impl FnOnce(&Connection, &mut Vec<(String, u64)>) -> Result<T>,
    ) -> Result<T> {
        let mut connection = self.connection.lock().map_err(database_error)?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(database_error)?;
        let mut changes = Vec::new();
        let result = operation(&transaction, &mut changes)?;
        transaction.commit().map_err(database_error)?;
        drop(connection);
        if let Some(bus) = self.changes.get().and_then(Weak::upgrade) {
            for (session_key, revision) in changes {
                let _ = bus.publish_frame(&GatewayEventFrame::LoopWakeupChanged {
                    session_key,
                    revision,
                });
            }
        }
        Ok(result)
    }
}

fn read_row(connection: &Connection, session_id: &str) -> Result<Option<StoredLoop>> {
    connection
        .query_row(
            "SELECT session_id, revision, state_json FROM session_loops WHERE session_id = ?1",
            [session_id],
            decode_row,
        )
        .optional()
        .map_err(database_error)
}

fn read_rows(connection: &Connection) -> Result<Vec<StoredLoop>> {
    let mut query = connection
        .prepare("SELECT session_id, revision, state_json FROM session_loops")
        .map_err(database_error)?;
    let rows = query.query_map([], decode_row).map_err(database_error)?;
    rows.collect::<rusqlite::Result<_>>()
        .map_err(database_error)
}

fn decode_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredLoop> {
    let session_id: String = row.get(0)?;
    let revision = row.get(1)?;
    let state: LoopState = serde_json::from_str(&row.get::<_, String>(2)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(error))
    })?;
    if state.session_id != session_id {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(StoredLoop { state, revision })
}

fn save(connection: &Connection, state: &LoopState) -> Result<u64> {
    let json = serde_json::to_string(state).map_err(database_error)?;
    connection
        .query_row(
            "INSERT INTO session_loops (session_id, revision, state_json) VALUES (?1, 1, ?2)
             ON CONFLICT (session_id) DO UPDATE SET
                revision = session_loops.revision + 1,
                state_json = excluded.state_json
             RETURNING revision",
            params![state.session_id, json],
            |row| row.get(0),
        )
        .map_err(database_error)
}

fn database_error(error: impl std::fmt::Display) -> AlephError {
    AlephError::other(format!("loop store: {error}"))
}
