// core/src/gateway/security/store.rs

//! Unified `SQLite` storage for security data.
//!
//! Under LAN-trust this store is the persistence layer for the secret vault
//! master key (shared-token chain), cluster-node device records, remote Panel
//! device-auth tokens + bootstrap tickets (see `tokens.rs` / `devices.rs` /
//! `bootstrap_tickets.rs`), channel sender policies, the security audit log,
//! and agent signing identities + their signed operation ledger (see
//! `identity.rs`; the domain logic lives in [`crate::identity`]).
//!
//! Legacy tables: the migration chain below still creates `sessions` and
//! `pairing_requests` (SCHEMA_V2/V3; v9/v10 rebuild `pairing_requests` for the
//! 'browser'/'node' CHECK variants), but no code on HEAD reads or writes those
//! two anymore — they are kept solely so existing databases upgrade cleanly.
//! Do not wire new features to them. The `tokens` table is **not** dead: the
//! device-auth token store in `tokens.rs` actively reads and writes it (the
//! remote Panel device-token flow reuses it).

use crate::sync_primitives::Mutex;
use rusqlite::{Connection, Result as SqliteResult};
use std::path::Path;
use tracing::{debug, info};

mod bootstrap_tickets;
mod devices;
pub(crate) mod guided;
mod identity;
mod shell_operators;
pub(crate) mod slot;
mod tokens;
mod types;
mod users;

#[cfg(test)]
mod tests;

pub use bootstrap_tickets::{
    BootstrapTicketError, ConsumedBootstrapTicket, OutstandingBootstrapTicket,
};
pub use shell_operators::{Binding, BindingError, BindingKey, Purpose, VerifiedEnrollment};
pub(crate) use shell_operators::{EnrollmentDevice, EnrollmentValidity};
pub use slot::{install_degraded_users_store, install_users_store};
pub(crate) use tokens::ShellAccountGuard;
pub use types::*;
pub use users::{UserRecord, UserRole, UserStatus, OWNER_USER_ID};

/// Schema version for migrations
pub(crate) use users::ActiveUser;
const SCHEMA_VERSION: i32 = 27;

/// Unified security storage backed by `SQLite`
pub struct SecurityStore {
    pub(crate) conn: Mutex<Connection>,
    // Desktop and paired Shell effects reserve the same SQLite writer.
    pub(crate) shell_queue: std::sync::Arc<tokio::sync::Mutex<()>>,
    pub(crate) guided_tasks:
        std::sync::OnceLock<std::sync::Weak<crate::tasks::coordination::runtime::CoordRuntime>>,
}

impl SecurityStore {
    /// Open or create a security store at the specified path
    pub fn open(path: impl AsRef<Path>) -> SqliteResult<Self> {
        let conn = crate::utils::sqlite_open::open_sqlite_safe(path.as_ref())?;
        let store = Self {
            conn: Mutex::new(conn),
            shell_queue: Default::default(),
            guided_tasks: Default::default(),
        };
        store.migrate()?;
        Ok(store)
    }

    /// Open an in-memory store (for testing)
    pub fn in_memory() -> SqliteResult<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn: Mutex::new(conn),
            shell_queue: Default::default(),
            guided_tasks: Default::default(),
        };
        store.migrate()?;
        Ok(store)
    }

    /// Get current schema version
    pub(crate) fn get_schema_version(&self) -> SqliteResult<i32> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row("PRAGMA user_version", [], |row| row.get(0))
    }

    /// Set schema version
    pub(crate) fn set_schema_version(&self, version: i32) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.pragma_update(None, "user_version", version)?;
        Ok(())
    }

    /// Run database migrations
    pub(crate) fn migrate(&self) -> SqliteResult<()> {
        let version = self.get_schema_version()?;

        if version < 2 {
            info!(from = version, to = 2, "Migrating security schema to v2");

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());

            // Enable foreign key constraints
            conn.execute("PRAGMA foreign_keys = ON", [])?;

            // Drop old tables (force re-pairing)
            conn.execute_batch(
                r#"
                DROP TABLE IF EXISTS approved_devices;
                DROP TABLE IF EXISTS pairing_requests;
                DROP TABLE IF EXISTS approved_senders;
                DROP TABLE IF EXISTS tokens;
                "#,
            )?;

            // Create new schema
            conn.execute_batch(SCHEMA_V2)?;

            drop(conn);
        }

        if version < 3 {
            info!(from = version, to = 3, "Migrating security schema to v3");

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(SCHEMA_V3)?;
            drop(conn);
        }

        if version < 4 {
            info!(
                from = version,
                to = 4,
                "Migrating security schema to v4 (persistent HMAC secret)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(SCHEMA_V4)?;
            drop(conn);
        }

        if version < 5 {
            info!(
                from = version,
                to = 5,
                "Migrating security schema to v5 (token manager secret persistence)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(SCHEMA_V5)?;
            drop(conn);
        }

        if version < 6 {
            info!(
                from = version,
                to = 6,
                "Migrating security schema to v6 (plaintext token persistence)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            // Idempotent: only add column if it doesn't already exist
            let has_column: bool = conn
                .prepare("SELECT plaintext_token FROM shared_token LIMIT 0")
                .is_ok();
            if !has_column {
                conn.execute_batch(SCHEMA_V6)?;
            }
            drop(conn);
        }

        if version < 7 {
            info!(
                from = version,
                to = 7,
                "Migrating security schema to v7 (security audit log)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(crate::security::audit::AUDIT_LOG_SCHEMA)?;
            drop(conn);
        }

        if version < 8 {
            info!(
                from = version,
                to = 8,
                "Migrating security schema to v8 (channel policies)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(SCHEMA_V8)?;
            drop(conn);
            self.set_schema_version(8)?;
        }

        if version < 9 {
            info!(
                from = version,
                to = 9,
                "Migrating security schema to v9 (browser pairing variant)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(SCHEMA_V9)?;
            drop(conn);
            self.set_schema_version(9)?;
        }

        if version < 10 {
            info!(
                from = version,
                to = 10,
                "Migrating security schema to v10 (cluster-node pairing variant)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(SCHEMA_V10)?;
            drop(conn);
            self.set_schema_version(10)?;
        }

        if version < 11 {
            info!(
                from = version,
                to = 11,
                "Migrating security schema to v11 (bootstrap tickets for panel pairing)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(SCHEMA_V11)?;
            drop(conn);
            self.set_schema_version(11)?;
        }

        if version < 12 {
            info!(
                from = version,
                to = 12,
                "Migrating security schema to v12 (agent identities + signed ledger)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(crate::identity::IDENTITY_SCHEMA)?;
            drop(conn);
            self.set_schema_version(12)?;
        }

        if version < 13 {
            info!(
                from = version,
                to = 13,
                "Migrating security schema to v13 (durable ledger loss counter)"
            );

            // The whole identity batch is `CREATE ... IF NOT EXISTS`, so
            // re-running it adds only the new table and keeps one definition
            // of the shape rather than a second, drifting copy here.
            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(crate::identity::IDENTITY_SCHEMA)?;
            drop(conn);
            self.set_schema_version(13)?;
        }

        if version < 14 {
            info!("Migrating security store to v14 (users + identity linking)");
            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(users::USERS_SCHEMA)?;
            // An interrupted historical upgrade can leave either column in
            // place while the recorded schema version still precedes v14. Probe each table
            // separately so opening the vault's key store remains recoverable.
            for table in ["devices", "bootstrap_tickets"] {
                if conn
                    .prepare(&format!("SELECT user_id FROM {table} LIMIT 0"))
                    .is_err()
                {
                    conn.execute(&format!("ALTER TABLE {table} ADD COLUMN user_id TEXT"), [])?;
                }
            }
            drop(conn);
            self.set_schema_version(14)?;
        }

        if version < 15 {
            info!(
                from = version,
                to = 15,
                "Migrating security schema to v15 (audit actor column)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            // The version gate alone is NOT enough here, unlike v14's two
            // ALTERs: a store created from scratch runs every arm in order and
            // v7 already built the table from `AUDIT_LOG_SCHEMA`, which now
            // carries `actor_user` — so the ALTER would hit `duplicate column
            // name` on every FIRST boot. Probe like v6 does.
            let has_column: bool = conn
                .prepare("SELECT actor_user FROM security_audit_log LIMIT 0")
                .is_ok();
            if !has_column {
                conn.execute(crate::security::audit::AUDIT_LOG_ADD_ACTOR_SQL, [])?;
            }
            drop(conn);
            self.set_schema_version(15)?;
        }
        if version < 16 {
            info!(
                from = version,
                to = 16,
                "Migrating security schema to v16 (ledger principal column)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            // Same shape as v15, and for the same reason: a store created from
            // scratch has already run `IDENTITY_SCHEMA` in an earlier arm, and
            // that batch now carries `principal` — so an unconditional ALTER
            // would fail with `duplicate column name` on every FIRST boot.
            let has_column: bool = conn
                .prepare("SELECT principal FROM agent_ledger LIMIT 0")
                .is_ok();
            if !has_column {
                conn.execute(crate::identity::LEDGER_ADD_PRINCIPAL_SQL, [])?;
            }
            drop(conn);
            self.set_schema_version(16)?;
        }
        if version < 17 {
            info!(
                from = version,
                to = 17,
                "Migrating security schema to v17 (spend ledger)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch(SCHEMA_V17)?;
            drop(conn);
            self.set_schema_version(17)?;
        }

        if version < 18 {
            info!(
                from = version,
                to = 18,
                "Migrating security schema to v18 (bootstrap ticket revocation)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            // Probe like v15/v16, not v14's bare ALTER. A from-scratch boot
            // does reach this arm without the column (`SCHEMA_V11` builds the
            // table and deliberately does not carry it), so the version gate
            // looks sufficient — but `migrate()` is also re-run over an
            // already-migrated store whose version was rewound, and there the
            // unconditional ALTER is a `duplicate column name` that aborts the
            // whole migration. The probe is what makes this arm re-entrant.
            //
            // A DISTINCT column, not `consumed_at`: folding a burned ticket
            // into the redeemed value would make the two byte-identical in the
            // ledger, and neither the audit nor a future `ticket.list` could
            // answer "was this used or was it cut" — criterion #8, a
            // fail-closed answer squeezed into an existing value.
            let has_column: bool = conn
                .prepare("SELECT revoked_at FROM bootstrap_tickets LIMIT 0")
                .is_ok();
            if !has_column {
                conn.execute(
                    "ALTER TABLE bootstrap_tickets ADD COLUMN revoked_at INTEGER",
                    [],
                )?;
            }
            drop(conn);
            self.set_schema_version(18)?;
        }

        if version < 19 {
            info!(
                from = version,
                to = 19,
                "Migrating security schema to v19 (bootstrap ticket handle)"
            );

            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            // Probe like v15/v16/v18: `migrate()` is re-run over an
            // already-migrated store whose version was rewound, and an
            // unconditional ALTER there is a `duplicate column name` that
            // aborts the whole migration.
            //
            // A separate column, not a slice of `code`: `code` is BOTH the
            // primary key and the credential, so any listing keyed on it
            // either prints the secret or returns rows nothing can address.
            // A fixed-length prefix would still be credential material
            // travelling to every reader.
            let has_column: bool = conn
                .prepare("SELECT ticket_id FROM bootstrap_tickets LIMIT 0")
                .is_ok();
            if !has_column {
                conn.execute(
                    "ALTER TABLE bootstrap_tickets ADD COLUMN ticket_id TEXT",
                    [],
                )?;
            }
            // Backfill rows minted before this column existed, so a ticket
            // that is outstanding across the upgrade stays cancellable rather
            // than becoming a live credential no face can name. Same shape as
            // `new_ticket_id`, generated by SQLite so no code path has to hold
            // every legacy row in memory.
            conn.execute(
                "UPDATE bootstrap_tickets SET ticket_id = 'bt-' || lower(hex(randomblob(8))) \
                 WHERE ticket_id IS NULL",
                [],
            )?;
            conn.execute(
                "CREATE UNIQUE INDEX IF NOT EXISTS idx_bootstrap_ticket_id \
                 ON bootstrap_tickets(ticket_id)",
                [],
            )?;
            drop(conn);
            self.set_schema_version(19)?;
        }

        if version < 20 {
            info!(
                from = version,
                to = 20,
                "Migrating security schema to v20 (local Shell operator bindings)"
            );

            let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch(shell_operators::SCHEMA)?;
            tx.pragma_update(None, "user_version", 20)?;
            tx.commit()?;
        }

        if version < 21 {
            let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch(shell_operators::USER_RETIREMENT)?;
            tx.pragma_update(None, "user_version", 21)?;
            tx.commit()?;
        }

        if version < 22 {
            let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            users::migrate_authority(&tx)?;
            tx.pragma_update(None, "user_version", 22)?;
            tx.commit()?;
        }

        if version < 23 {
            let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch(guided::SCHEMA)?;
            tx.pragma_update(None, "user_version", 23)?;
            tx.commit()?;
        }

        if version < 24 {
            let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch(guided::INTENT_CONTEXT_SCHEMA)?;
            tx.pragma_update(None, "user_version", 24)?;
            tx.commit()?;
        }

        if version < 25 {
            let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            for column in ["refused", "cancelled"] {
                if !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('guided_attempts') WHERE name=?1)",
                    [column], |row| row.get::<_, bool>(0),
                )? {
                    tx.execute_batch(&format!("ALTER TABLE guided_attempts ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0;"))?;
                }
            }
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS guided_native(
                attempt TEXT PRIMARY KEY REFERENCES guided_attempts(id), target BLOB NOT NULL
            );",
            )?;
            tx.pragma_update(None, "user_version", 25)?;
            tx.commit()?;
        }

        if version < 26 {
            let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS guided_delegation_details(
                grant_id TEXT PRIMARY KEY REFERENCES guided_delegations(id) ON DELETE CASCADE,
                installation BLOB NOT NULL, impact TEXT NOT NULL, issued_at_ms INTEGER NOT NULL,
                initial_uses INTEGER NOT NULL
            );",
            )?;
            tx.pragma_update(None, "user_version", 26)?;
            tx.commit()?;
        }

        if version < 27 {
            let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS guided_device_choices(
                    id TEXT PRIMARY KEY, root TEXT NOT NULL, requester TEXT NOT NULL,
                    resource BLOB NOT NULL, session TEXT NOT NULL, impact TEXT NOT NULL,
                    expires_at_ms INTEGER NOT NULL, cancelled INTEGER NOT NULL DEFAULT 0,
                    UNIQUE(root, requester, resource)
                );",
            )?;
            tx.pragma_update(None, "user_version", 27)?;
            tx.commit()?;
        }

        // After all versioned migrations (runs on every open, idempotent):
        self.ensure_bootstrap_owner()?;

        // Final safety: ensure version is at latest
        self.set_schema_version(SCHEMA_VERSION)?;

        info!("Security schema migration complete");
        debug!("Security store initialized (schema v{})", SCHEMA_VERSION);
        Ok(())
    }

    /// Insert a single security audit entry. Used by the audit drain task.
    pub fn insert_audit_entry(
        &self,
        entry: &crate::security::audit::AuditEntry,
    ) -> rusqlite::Result<()> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            crate::security::audit::AUDIT_INSERT_SQL,
            rusqlite::params![
                entry.event_type.to_string(),
                entry.severity.to_string(),
                entry.source_ip.as_deref(),
                entry.session_id.as_deref(),
                entry.actor_user.as_deref(),
                entry.detail.as_str(),
            ],
        )?;
        Ok(())
    }

    /// Read back the audit trail, newest first — the `SELECT` half of a table
    /// that had only ever been written to.
    ///
    /// `limit` is asked for **one more row than the caller wants**, so the
    /// handler can tell a full page from a page with more behind it without a
    /// second `COUNT(*)`. The extra row is dropped before it reaches the
    /// caller; only the boolean survives.
    ///
    /// Filters are applied in SQL rather than in Rust because the retention
    /// horizon is 30 days and the row count is unbounded within it: filtering
    /// after materialising is a memory profile that depends on how noisy the
    /// deployment has been, which is the wrong thing for it to depend on.
    ///
    /// An unrecognised `event_type` matches nothing rather than erroring — see
    /// [`AuditQueryParams::event_type`](aleph_protocol::audit::AuditQueryParams::event_type)
    /// for why an older client must still be able to ask about a newer name.
    pub fn query_audit_entries(
        &self,
        params: &aleph_protocol::audit::AuditQueryParams,
    ) -> rusqlite::Result<(Vec<aleph_protocol::audit::AuditEntryRow>, bool)> {
        let limit = params.effective_limit();
        let mut sql = String::from(
            "SELECT timestamp, event_type, severity, source_ip, session_id, actor_user, detail \
             FROM security_audit_log WHERE 1=1",
        );
        let mut binds: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(t) = params.event_type.as_deref() {
            sql.push_str(" AND event_type = ?");
            binds.push(Box::new(t.to_string()));
        }
        if let Some(a) = params.actor_user.as_deref() {
            sql.push_str(" AND actor_user = ?");
            binds.push(Box::new(a.to_string()));
        }
        if let Some(secs) = params.since_secs {
            // Clamp at zero: a negative window is a typo, and letting it become
            // `now + n` would answer with the future's emptiness rather than
            // saying the filter was nonsense.
            sql.push_str(" AND timestamp >= strftime('%s','now') - ?");
            binds.push(Box::new(secs.max(0)));
        }
        // `id` breaks ties: `timestamp` has one-second resolution, so a burst
        // of entries inside one second would otherwise come back in whatever
        // order the planner chose — and "in order" is what this trail is for.
        sql.push_str(" ORDER BY timestamp DESC, id DESC LIMIT ?");
        binds.push(Box::new(limit as i64 + 1));

        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(&sql)?;
        let refs: Vec<&dyn rusqlite::ToSql> =
            binds.iter().map(std::convert::AsRef::as_ref).collect();
        let rows = stmt.query_map(refs.as_slice(), |r| {
            Ok(aleph_protocol::audit::AuditEntryRow {
                timestamp: r.get(0)?,
                event_type: r.get(1)?,
                severity: r.get(2)?,
                source_ip: r.get(3)?,
                session_id: r.get(4)?,
                actor_user: r.get(5)?,
                detail: r.get(6)?,
            })
        })?;
        let mut out: Vec<_> = rows.collect::<rusqlite::Result<_>>()?;
        let truncated = out.len() > limit;
        out.truncate(limit);
        Ok((out, truncated))
    }

    /// Delete audit entries older than `retention_secs`. Returns the number of
    /// rows removed. Called periodically by the audit drain task so the
    /// `security_audit_log` table does not grow without bound.
    pub fn purge_audit_entries(&self, retention_secs: i64) -> rusqlite::Result<usize> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            crate::security::audit::AUDIT_CLEANUP_SQL,
            rusqlite::params![retention_secs],
        )
    }
}

/// Get current timestamp in milliseconds
pub(crate) fn current_timestamp_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Schema v2 SQL
const SCHEMA_V2: &str = r#"
CREATE TABLE devices (
    device_id       TEXT PRIMARY KEY,
    device_name     TEXT NOT NULL,
    device_type     TEXT,
    public_key      BLOB NOT NULL,
    fingerprint     TEXT NOT NULL UNIQUE,
    role            TEXT NOT NULL DEFAULT 'operator',
    scopes          TEXT NOT NULL DEFAULT '["*"]',
    created_at      INTEGER NOT NULL,
    approved_at     INTEGER NOT NULL,
    last_seen_at    INTEGER,
    revoked_at      INTEGER
);

CREATE TABLE tokens (
    token_id        TEXT PRIMARY KEY,
    device_id       TEXT NOT NULL,
    token_hash      TEXT NOT NULL,
    role            TEXT NOT NULL,
    scopes          TEXT NOT NULL,
    issued_at       INTEGER NOT NULL,
    expires_at      INTEGER NOT NULL,
    last_used_at    INTEGER,
    rotated_at      INTEGER,
    revoked_at      INTEGER,
    FOREIGN KEY (device_id) REFERENCES devices(device_id)
);

CREATE INDEX idx_tokens_device ON tokens(device_id);
CREATE INDEX idx_tokens_expires ON tokens(expires_at);
CREATE INDEX idx_tokens_hash ON tokens(token_hash);

CREATE TABLE pairing_requests (
    request_id      TEXT PRIMARY KEY,
    code            TEXT NOT NULL UNIQUE,
    pairing_type    TEXT NOT NULL,
    device_name     TEXT,
    device_type     TEXT,
    public_key      BLOB,
    channel         TEXT,
    sender_id       TEXT,
    remote_addr     TEXT,
    metadata        TEXT,
    created_at      INTEGER NOT NULL,
    expires_at      INTEGER NOT NULL,
    CHECK (pairing_type IN ('device', 'channel', 'browser'))
);

CREATE INDEX idx_pairing_code ON pairing_requests(code);
CREATE INDEX idx_pairing_expires ON pairing_requests(expires_at);

-- Accessorless since the dead-twin CUT: nothing in the tree reads or writes
-- this table. The live approved-sender authority is `gateway::pairing_store`
-- (a different database), consulted by `inbound_router::check_permission`.
-- The DDL stays only so the v2 migration keeps producing the schema every
-- deployed database already has; do not add accessors here.
CREATE TABLE approved_senders (
    channel         TEXT NOT NULL,
    sender_id       TEXT NOT NULL,
    approved_at     INTEGER NOT NULL,
    revoked_at      INTEGER,
    PRIMARY KEY (channel, sender_id)
);
"#;

/// Schema v3 SQL — incremental additions for shared token and sessions
const SCHEMA_V3: &str = r#"
CREATE TABLE IF NOT EXISTS shared_token (
    token_hash  TEXT PRIMARY KEY,
    created_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    session_id    TEXT PRIMARY KEY,
    token_hash    TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    expires_at    INTEGER NOT NULL,
    last_used_at  INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sessions_expires ON sessions(expires_at);
"#;

/// Schema v4 SQL — add HMAC secret column to `shared_token` for persistence across restarts
const SCHEMA_V4: &str = r#"
ALTER TABLE shared_token ADD COLUMN hmac_secret BLOB;
"#;

const SCHEMA_V5: &str = r#"
CREATE TABLE IF NOT EXISTS token_manager_secret (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    hmac_secret BLOB NOT NULL,
    created_at  INTEGER NOT NULL
);
"#;

/// Schema v6 SQL — store plaintext token in DB for recovery when file is lost
const SCHEMA_V6: &str = r#"
ALTER TABLE shared_token ADD COLUMN plaintext_token TEXT;
"#;

/// Schema v8 SQL — channel policies persistence.
///
/// Accessorless since the dead-twin CUT: the per-channel dm/group policy that
/// is actually enforced comes from `[channels.*]` config bridged into
/// `gateway::channel_policy` + `inbound_router::check_permission`; this table
/// never had a runtime writer. DDL retained for schema continuity only.
const SCHEMA_V8: &str = r#"
CREATE TABLE IF NOT EXISTS channel_policies (
    channel_id  TEXT NOT NULL,
    policy_type TEXT NOT NULL,
    policy      TEXT NOT NULL,
    allowlist   TEXT,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (channel_id, policy_type)
);
CREATE INDEX IF NOT EXISTS idx_channel_policies_channel ON channel_policies(channel_id);
"#;

/// Schema v9 SQL — browser pairing variant.
///
/// `SQLite` can `ADD COLUMN` freely, but it cannot edit a `CHECK` constraint
/// in place. The v2 table was created with `CHECK (pairing_type IN
/// ('device', 'channel'))` — to admit the new `'browser'` value we must
/// rebuild the table. Pending pairings are short-lived (5min default) so
/// nuking the table is the safe move; legacy rows are never useful after
/// a daemon restart anyway.
const SCHEMA_V9: &str = r#"
DROP TABLE IF EXISTS pairing_requests;
CREATE TABLE pairing_requests (
    request_id      TEXT PRIMARY KEY,
    code            TEXT NOT NULL UNIQUE,
    pairing_type    TEXT NOT NULL,
    device_name     TEXT,
    device_type     TEXT,
    public_key      BLOB,
    channel         TEXT,
    sender_id       TEXT,
    remote_addr     TEXT,
    metadata        TEXT,
    created_at      INTEGER NOT NULL,
    expires_at      INTEGER NOT NULL,
    origin_label    TEXT,
    user_agent      TEXT,
    peer_ip         TEXT,
    CHECK (pairing_type IN ('device', 'channel', 'browser'))
);
CREATE INDEX IF NOT EXISTS idx_pairing_code ON pairing_requests(code);
CREATE INDEX IF NOT EXISTS idx_pairing_expires ON pairing_requests(expires_at);
"#;

/// Schema v10 SQL — cluster-node pairing variant.
///
/// Same rationale as v9: `SQLite` cannot edit a `CHECK` constraint in place, so
/// to admit the new `'node'` value we rebuild the table. Pending pairings are
/// short-lived (5min default) and never useful after a daemon restart, so
/// dropping the table is the safe move.
const SCHEMA_V10: &str = r#"
DROP TABLE IF EXISTS pairing_requests;
CREATE TABLE pairing_requests (
    request_id      TEXT PRIMARY KEY,
    code            TEXT NOT NULL UNIQUE,
    pairing_type    TEXT NOT NULL,
    device_name     TEXT,
    device_type     TEXT,
    public_key      BLOB,
    channel         TEXT,
    sender_id       TEXT,
    remote_addr     TEXT,
    metadata        TEXT,
    created_at      INTEGER NOT NULL,
    expires_at      INTEGER NOT NULL,
    origin_label    TEXT,
    user_agent      TEXT,
    peer_ip         TEXT,
    CHECK (pairing_type IN ('device', 'channel', 'browser', 'node'))
);
CREATE INDEX IF NOT EXISTS idx_pairing_code ON pairing_requests(code);
CREATE INDEX IF NOT EXISTS idx_pairing_expires ON pairing_requests(expires_at);
"#;

/// Schema v11 SQL — bootstrap tickets for remote Panel pairing.
///
/// One-time, short-lived codes exchanged for a per-device token during the
/// WebSocket `connect` handshake. Keeps long-lived shared tokens out of URLs.
const SCHEMA_V11: &str = r#"
CREATE TABLE IF NOT EXISTS bootstrap_tickets (
    code                    TEXT PRIMARY KEY,
    created_at              INTEGER NOT NULL,
    expires_at              INTEGER NOT NULL,
    consumed_at             INTEGER,
    consumed_by_device_id   TEXT
);
CREATE INDEX IF NOT EXISTS idx_bootstrap_expires ON bootstrap_tickets(expires_at);
CREATE INDEX IF NOT EXISTS idx_bootstrap_consumed ON bootstrap_tickets(consumed_at);
"#;

/// Schema v17 SQL — the durable per-principal, per-period spend ledger (see
/// `crate::spend::sqlite`). `CREATE TABLE IF NOT EXISTS` makes this
/// unconditional, unlike v15/v16: there is no pre-v17 shape of this table to
/// collide with, so it does not need their duplicate-column probe.
const SCHEMA_V17: &str = r#"
CREATE TABLE IF NOT EXISTS spend_ledger (
    principal_id    TEXT    NOT NULL,
    period_start    INTEGER NOT NULL,
    usd             REAL    NOT NULL DEFAULT 0,
    unpriced_calls  INTEGER NOT NULL DEFAULT 0,
    partial_calls   INTEGER NOT NULL DEFAULT 0,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (principal_id, period_start)
);
CREATE INDEX IF NOT EXISTS idx_spend_period ON spend_ledger(period_start);
"#;
