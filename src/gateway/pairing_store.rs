//! Pairing Store
//!
//! Manages pairing requests for unknown senders.
//! Stores pending pairing codes and approved senders.

use crate::gateway::security::store::OWNER_USER_ID;
use crate::sync_primitives::Arc;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info};

/// A pending pairing request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingRequest {
    /// Channel type (e.g., "imessage", "telegram")
    pub channel: String,
    /// Sender identifier
    pub sender_id: String,
    /// Pairing code (6 alphanumeric characters)
    pub code: String,
    /// When the request was created
    pub created_at: DateTime<Utc>,
    /// Additional metadata
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

/// One row of `approved_senders` — an approved channel sender and the Aleph
/// principal it speaks as.
///
/// `user_id` is `None` only for a row written before the column existed and
/// never adopted; every live write path sets it (the store's `COALESCE`
/// defaults an unbound approval to the owner). A `None` here denotes a
/// legacy approval without principal attribution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovedSender {
    /// Channel-native sender identity (phone, Telegram id, …), normalized.
    pub sender_id: String,
    /// Aleph principal this sender speaks as.
    pub user_id: Option<String>,
    /// When the approval was granted (RFC 3339, as stored).
    pub approved_at: String,
}

/// Error type for pairing operations
#[derive(Debug, thiserror::Error)]
pub enum PairingError {
    #[error("Database error: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("Pairing request not found")]
    NotFound,

    #[error("Invalid pairing code")]
    InvalidCode,

    #[error("Pairing request expired")]
    Expired,
}

/// A live capture of one channel sender's approval state. The permit is held
/// only across a synchronous admission decision, never across transport work.
#[doc(hidden)]
#[derive(Clone)]
pub struct PairingAuthority(Arc<std::sync::Mutex<PairingAuthorityState>>);

type WeakReceiptToken = std::sync::Weak<CancellationToken>;

#[derive(Default)]
struct PairingAuthorityState {
    revoked: bool,
    receipts: Vec<WeakReceiptToken>,
}

pub(crate) struct PairingPermit<'a>(std::sync::MutexGuard<'a, PairingAuthorityState>);

impl PairingPermit<'_> {
    pub(crate) fn bind_receipt(&mut self, token: &Arc<CancellationToken>) {
        self.0
            .receipts
            .retain(|receipt| receipt.strong_count() != 0);
        self.0.receipts.push(Arc::downgrade(token));
    }
}

impl PairingAuthority {
    pub(crate) fn permit(&self) -> Option<PairingPermit<'_>> {
        let current = self.0.lock().unwrap();
        (!current.revoked).then_some(PairingPermit(current))
    }
}

type PairingAuthorities =
    HashMap<(String, String), std::sync::Weak<std::sync::Mutex<PairingAuthorityState>>>;

/// Trait for pairing request storage
#[async_trait]
pub trait PairingStore: Send + Sync {
    #[doc(hidden)]
    fn capture_authority(&self, channel: &str, sender_id: &str) -> PairingAuthority;

    /// Create or get existing pairing request for a sender
    /// Returns (code, `was_created`)
    async fn upsert(
        &self,
        channel: &str,
        sender_id: &str,
        metadata: HashMap<String, String>,
    ) -> Result<(String, bool), PairingError>;

    /// Approve a pairing request by code, adding sender to allowlist.
    ///
    /// `user_id` links the approved sender to an Aleph user id; `None`
    /// adopts the single-machine owner ([`OWNER_USER_ID`]). Re-approving an
    /// already-approved sender with `user_id: None` does NOT clobber an
    /// existing explicit link — only an explicit `Some` overrides one.
    async fn approve(
        &self,
        channel: &str,
        code: &str,
        user_id: Option<&str>,
    ) -> Result<PairingRequest, PairingError>;

    /// Reject/delete a pairing request
    async fn reject(&self, channel: &str, code: &str) -> Result<(), PairingError>;

    /// List pending pairing requests
    async fn list_pending(
        &self,
        channel: Option<&str>,
    ) -> Result<Vec<PairingRequest>, PairingError>;

    /// Read approval and principal attribution from the same stored row.
    async fn approved_sender(
        &self,
        channel: &str,
        sender_id: &str,
    ) -> Result<Option<ApprovedSender>, PairingError>;

    /// Get approved senders for a channel, each carrying the principal it is
    /// bound to.
    ///
    /// This returns rows rather than bare `sender_id` strings because
    /// enumerability is the prerequisite for revocability: `channel.pairing.revoke`
    /// takes `{channel, sender_id}`, and SECURITY.md names it as the way to cut
    /// a principal off a chat channel — which an operator cannot do if no
    /// surface will tell them which sender is that principal's. The column has
    /// been on the table since P0; only the projection dropped it.
    async fn list_approved(&self, channel: &str) -> Result<Vec<ApprovedSender>, PairingError>;

    /// Remove a sender from the approved list
    async fn revoke(&self, channel: &str, sender_id: &str) -> Result<(), PairingError>;

    /// Revoke every approved sender bound to `user_id`, returning the
    /// `(channel, sender_id)` pairs actually removed.
    ///
    /// The deactivation counterpart of `gateway.devices.revoke`. Inbound admission
    /// also checks current user status for approvals that are still present.
    async fn revoke_for_user(&self, user_id: &str) -> Result<Vec<(String, String)>, PairingError>;
}

/// Default pairing-code TTL (24h), mirroring the documented
/// `[routing] pairing_code_expiry_secs` default (`0` = never expire).
const DEFAULT_PAIRING_EXPIRY_SECS: u64 = 86_400;

/// SQLite-based pairing store
pub struct SqlitePairingStore {
    conn: Arc<Mutex<Connection>>,
    authorities: std::sync::Mutex<PairingAuthorities>,
    /// Max age (seconds) a pairing code stays approvable; `0` disables expiry.
    expiry_secs: u64,
}

impl SqlitePairingStore {
    // Callers hold the pairing connection until the mutation completes. A
    // capture that creates a replacement authority must read approval through
    // that same connection, so it cannot authorize from the superseded row.
    fn invalidate_authority(&self, channel: &str, sender_id: &str) {
        let mut authorities = self.authorities.lock().unwrap();
        if let Some(authority) = authorities
            .remove(&(channel.to_owned(), sender_id.to_owned()))
            .and_then(|authority| authority.upgrade())
        {
            let mut state = authority.lock().unwrap();
            state.revoked = true;
            for receipt in state.receipts.drain(..).filter_map(|token| token.upgrade()) {
                receipt.cancel();
            }
        }
    }

    /// Create a new `SQLite` pairing store
    pub fn new(db_path: impl AsRef<Path>) -> Result<Self, PairingError> {
        let conn = crate::utils::sqlite_open::open_sqlite_safe(db_path.as_ref())?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            authorities: Default::default(),
            expiry_secs: DEFAULT_PAIRING_EXPIRY_SECS,
        })
    }

    /// Create an in-memory pairing store (for testing)
    pub fn in_memory() -> Result<Self, PairingError> {
        let conn = Connection::open_in_memory()?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            authorities: Default::default(),
            expiry_secs: DEFAULT_PAIRING_EXPIRY_SECS,
        })
    }

    /// Override the pairing-code expiry window (seconds). `0` disables expiry.
    ///
    /// Test-only knob today: production always uses
    /// `DEFAULT_PAIRING_EXPIRY_SECS`. This used to point at a
    /// `RoutingConfig::pairing_code_expiry_secs` setting that nothing read and
    /// that has since been removed — if an operator-facing TTL is wanted, it
    /// needs a real config field wired to this method, not a doc comment.
    #[must_use]
    pub fn with_expiry_secs(mut self, expiry_secs: u64) -> Self {
        self.expiry_secs = expiry_secs;
        self
    }

    fn init_schema(conn: &Connection) -> Result<(), PairingError> {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS pairing_requests (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                channel TEXT NOT NULL,
                sender_id TEXT NOT NULL,
                code TEXT NOT NULL UNIQUE,
                created_at TEXT NOT NULL,
                metadata TEXT,
                UNIQUE(channel, sender_id)
            );

            CREATE TABLE IF NOT EXISTS approved_senders (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                channel TEXT NOT NULL,
                sender_id TEXT NOT NULL,
                approved_at TEXT NOT NULL,
                UNIQUE(channel, sender_id)
            );

            CREATE INDEX IF NOT EXISTS idx_pairing_channel ON pairing_requests(channel);
            CREATE INDEX IF NOT EXISTS idx_pairing_code ON pairing_requests(code);
            CREATE INDEX IF NOT EXISTS idx_approved_channel ON approved_senders(channel);
            "#,
        )?;
        Self::migrate_approved_senders_user_id(conn)?;
        Ok(())
    }

    /// Adds `approved_senders.user_id` if missing (databases created before
    /// this column existed) and backfills any row still missing a value to
    /// the single-machine owner.
    ///
    /// Idempotent — safe to call on every open. SQLite has no
    /// `ALTER TABLE ... ADD COLUMN IF NOT EXISTS`, so the probe
    /// (`pragma_table_info`) guards the `ALTER TABLE` by hand. The adoption
    /// `UPDATE` runs unconditionally (not gated on the column having just
    /// been added) so it also catches rows written via a codepath that
    /// doesn't set `user_id` even after the column exists — a no-op once
    /// every row already has a value.
    fn migrate_approved_senders_user_id(conn: &Connection) -> Result<(), PairingError> {
        let has_user_col: bool = {
            let mut stmt = conn.prepare(
                "SELECT 1 FROM pragma_table_info('approved_senders') WHERE name = 'user_id'",
            )?;
            stmt.exists([])?
        };
        if !has_user_col {
            conn.execute("ALTER TABLE approved_senders ADD COLUMN user_id TEXT", [])?;
        }
        // Every pre-existing approved sender belonged to the single user.
        conn.execute(
            "UPDATE approved_senders SET user_id = ?1 WHERE user_id IS NULL",
            params![OWNER_USER_ID],
        )?;
        Ok(())
    }

    /// Re-runs `Self::migrate_approved_senders_user_id` against the
    /// already-open connection. Idempotent. Construction (`new`/`in_memory`)
    /// already runs the migration once, so production code never needs to
    /// call this explicitly — it exists so tests can exercise the adoption
    /// path against a live connection that already holds data (an
    /// in-memory database can't be "reopened" the way a file-backed one
    /// can).
    pub async fn run_migrations(&self) -> Result<(), PairingError> {
        let conn = self.conn.lock().await;
        Self::migrate_approved_senders_user_id(&conn)
    }

    /// Generate a random 6-character alphanumeric code
    /// Uses only unambiguous characters (excludes 0, O, 1, I)
    fn generate_code() -> String {
        use rand::RngExt;
        const CHARSET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let mut rng = rand::rng();
        (0..6)
            .map(|_| {
                let idx = rng.random_range(0..CHARSET.len());
                CHARSET[idx] as char
            })
            .collect()
    }
}

#[async_trait]
impl PairingStore for SqlitePairingStore {
    fn capture_authority(&self, channel: &str, sender_id: &str) -> PairingAuthority {
        let mut authorities = self.authorities.lock().unwrap();
        let key = (channel.to_owned(), sender_id.to_owned());
        if let Some(authority) = authorities.get(&key).and_then(std::sync::Weak::upgrade) {
            return PairingAuthority(authority);
        }
        authorities.retain(|_, authority| authority.strong_count() != 0);
        let authority = Arc::new(std::sync::Mutex::new(PairingAuthorityState::default()));
        authorities.insert(key, Arc::downgrade(&authority));
        PairingAuthority(authority)
    }

    async fn upsert(
        &self,
        channel: &str,
        sender_id: &str,
        metadata: HashMap<String, String>,
    ) -> Result<(String, bool), PairingError> {
        let conn = self.conn.lock().await;

        // Check for existing request
        let existing: Option<(String, String)> = conn
            .query_row(
                "SELECT code, created_at FROM pairing_requests WHERE channel = ?1 AND sender_id = ?2",
                params![channel, sender_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        if let Some((code, created_at)) = existing {
            // Check if the existing request has expired
            if self.expiry_secs > 0 {
                // A stored timestamp we cannot parse is treated as expired:
                // the request is re-issued instead of kept alive on a clock
                // we cannot read.
                let expired = match DateTime::parse_from_rfc3339(&created_at) {
                    Ok(created) => {
                        let now = Utc::now();
                        now.signed_duration_since(created.with_timezone(&Utc))
                            .num_seconds() as u64
                            > self.expiry_secs
                    }
                    Err(_) => true,
                };
                if expired {
                    // Expired - delete and create new
                    conn.execute(
                        "DELETE FROM pairing_requests WHERE channel = ?1 AND sender_id = ?2",
                        params![channel, sender_id],
                    )?;
                    let new_code = Self::generate_code();
                    let now = Utc::now().to_rfc3339();
                    let metadata_json = serde_json::to_string(&metadata).unwrap_or_default();
                    conn.execute(
                        "INSERT INTO pairing_requests (channel, sender_id, code, created_at, metadata) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![channel, sender_id, new_code, now, metadata_json],
                    )?;
                    info!(
                        "Replaced expired pairing request for {}:{} with code {}",
                        channel, sender_id, new_code
                    );
                    return Ok((new_code, true));
                }
            }
            debug!(
                "Found existing pairing request for {}:{}",
                channel, sender_id
            );
            return Ok((code, false));
        }

        // Create new request
        let code = Self::generate_code();
        let now = Utc::now().to_rfc3339();
        let metadata_json = serde_json::to_string(&metadata).unwrap_or_default();

        conn.execute(
            "INSERT INTO pairing_requests (channel, sender_id, code, created_at, metadata) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![channel, sender_id, code, now, metadata_json],
        )?;

        info!(
            "Created pairing request for {}:{} with code {}",
            channel, sender_id, code
        );
        Ok((code, true))
    }

    async fn approve(
        &self,
        channel: &str,
        code: &str,
        user_id: Option<&str>,
    ) -> Result<PairingRequest, PairingError> {
        // `mut` because the approve+consume pair runs inside
        // `conn.transaction()`, which borrows the connection mutably.
        let mut conn = self.conn.lock().await;

        // Find the request
        let request: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT sender_id, code, created_at, metadata FROM pairing_requests WHERE channel = ?1 AND code = ?2",
                params![channel, code],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;

        let (sender_id, code, created_at, metadata_json) = request.ok_or(PairingError::NotFound)?;

        // Reject (and consume) an expired code before approving it: a leaked or
        // stale pairing code must not stay approvable forever. `expiry_secs == 0`
        // disables expiry, per the `[routing] pairing_code_expiry_secs` "0 = never"
        // contract.
        let created_at = DateTime::parse_from_rfc3339(&created_at)
            .map_or_else(|_| Utc::now(), |dt| dt.with_timezone(&Utc));
        if self.expiry_secs > 0 {
            let ttl =
                chrono::Duration::seconds(i64::try_from(self.expiry_secs).unwrap_or(i64::MAX));
            if Utc::now().signed_duration_since(created_at) > ttl {
                // Consume the stale row so a later retry can't approve it either.
                conn.execute(
                    "DELETE FROM pairing_requests WHERE channel = ?1 AND code = ?2",
                    params![channel, code],
                )?;
                info!("Rejected expired pairing code for channel {}", channel);
                return Err(PairingError::Expired);
            }
        }

        // Approve + consume atomically: a crash between the INSERT and the
        // DELETE would otherwise leave the request pending while the sender is
        // already approved (an orphaned, re-approvable row).
        //
        // `user_id = COALESCE(?4, approved_senders.user_id, ?5)`: an unbound
        // (`None`) re-approval must leave an existing explicit link
        // untouched, not silently reassign it back to the owner — mirrors
        // the `devices` table's `COALESCE(excluded.user_id, devices.user_id)`
        // invariant (`src/gateway/security/store/devices.rs`). `?4` is the
        // raw `user_id` param (not pre-resolved), so SQL — not Rust — is the
        // single place that decides "explicit override" vs "keep existing".
        // A brand-new row (no conflict) has no prior value to preserve, so
        // its `VALUES` clause defaults straight to the owner via the same
        // `COALESCE(?4, ?5)`.
        let now = Utc::now().to_rfc3339();
        // `conn.transaction()` (not `unchecked_transaction`): the checked
        // variant rolls back automatically if the closure panics or the
        // transaction is dropped without commit — the approve+consume pair
        // must be atomic (a crash between the INSERT and the DELETE would
        // otherwise leave the request pending while the sender is already
        // approved).
        self.invalidate_authority(channel, &sender_id);
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO approved_senders (channel, sender_id, approved_at, user_id)
             VALUES (?1, ?2, ?3, COALESCE(?4, ?5))
             ON CONFLICT(channel, sender_id) DO UPDATE SET
                 approved_at = excluded.approved_at,
                 user_id = COALESCE(?4, approved_senders.user_id, ?5)",
            params![channel, sender_id, now, user_id, OWNER_USER_ID],
        )?;
        tx.execute(
            "DELETE FROM pairing_requests WHERE channel = ?1 AND code = ?2",
            params![channel, code],
        )?;
        tx.commit()?;

        let metadata: HashMap<String, String> =
            serde_json::from_str(&metadata_json).unwrap_or_default();

        info!("Approved pairing for {}:{}", channel, sender_id);

        Ok(PairingRequest {
            channel: channel.to_string(),
            sender_id,
            code,
            created_at,
            metadata,
        })
    }

    async fn reject(&self, channel: &str, code: &str) -> Result<(), PairingError> {
        let conn = self.conn.lock().await;
        let deleted = conn.execute(
            "DELETE FROM pairing_requests WHERE channel = ?1 AND code = ?2",
            params![channel, code],
        )?;

        if deleted == 0 {
            return Err(PairingError::NotFound);
        }

        info!("Rejected pairing request with code {}", code);
        Ok(())
    }

    async fn list_pending(
        &self,
        channel: Option<&str>,
    ) -> Result<Vec<PairingRequest>, PairingError> {
        let conn = self.conn.lock().await;

        let mut requests = Vec::new();

        if let Some(ch) = channel {
            let mut stmt = conn.prepare(
                "SELECT channel, sender_id, code, created_at, metadata FROM pairing_requests WHERE channel = ?1 ORDER BY created_at DESC"
            )?;
            let rows = stmt.query_map(params![ch], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?;

            for row in rows {
                let (channel, sender_id, code, created_at, metadata_json) = row?;
                let metadata: HashMap<String, String> =
                    serde_json::from_str(&metadata_json).unwrap_or_default();
                let created_at = DateTime::parse_from_rfc3339(&created_at)
                    .map_or_else(|_| Utc::now(), |dt| dt.with_timezone(&Utc));

                requests.push(PairingRequest {
                    channel,
                    sender_id,
                    code,
                    created_at,
                    metadata,
                });
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT channel, sender_id, code, created_at, metadata FROM pairing_requests ORDER BY created_at DESC"
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?;

            for row in rows {
                let (channel, sender_id, code, created_at, metadata_json) = row?;
                let metadata: HashMap<String, String> =
                    serde_json::from_str(&metadata_json).unwrap_or_default();
                let created_at = DateTime::parse_from_rfc3339(&created_at)
                    .map_or_else(|_| Utc::now(), |dt| dt.with_timezone(&Utc));

                requests.push(PairingRequest {
                    channel,
                    sender_id,
                    code,
                    created_at,
                    metadata,
                });
            }
        }

        Ok(requests)
    }

    async fn approved_sender(
        &self,
        channel: &str,
        sender_id: &str,
    ) -> Result<Option<ApprovedSender>, PairingError> {
        let conn = self.conn.lock().await;
        let approval = conn
            .query_row(
                "SELECT sender_id, user_id, approved_at FROM approved_senders \
                 WHERE channel = ?1 AND sender_id = ?2",
                params![channel, sender_id],
                ApprovedSender::from_row,
            )
            .optional()?;
        Ok(approval)
    }

    async fn list_approved(&self, channel: &str) -> Result<Vec<ApprovedSender>, PairingError> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare(
            "SELECT sender_id, user_id, approved_at FROM approved_senders \
             WHERE channel = ?1 ORDER BY approved_at DESC",
        )?;
        let rows = stmt.query_map(params![channel], ApprovedSender::from_row)?;

        let mut senders = Vec::new();
        for row in rows {
            senders.push(row?);
        }
        Ok(senders)
    }

    async fn revoke(&self, channel: &str, sender_id: &str) -> Result<(), PairingError> {
        let conn = self.conn.lock().await;
        self.invalidate_authority(channel, sender_id);
        conn.execute(
            "DELETE FROM approved_senders WHERE channel = ?1 AND sender_id = ?2",
            params![channel, sender_id],
        )?;
        info!("Revoked approval for {}:{}", channel, sender_id);
        Ok(())
    }

    async fn revoke_for_user(&self, user_id: &str) -> Result<Vec<(String, String)>, PairingError> {
        let conn = self.conn.lock().await;
        // Collect before deleting: the caller reports what it withdrew, and a
        // deactivation that says nothing about the channel bindings it just
        // cut is the same silence that made this leg invisible for four rounds.
        let revoked = {
            let mut stmt =
                conn.prepare("SELECT channel, sender_id FROM approved_senders WHERE user_id = ?1")?;
            let rows = stmt.query_map(params![user_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let mut out: Vec<(String, String)> = Vec::new();
            for row in rows {
                out.push(row?);
            }
            out
        };
        if !revoked.is_empty() {
            for (channel, sender) in &revoked {
                self.invalidate_authority(channel, sender);
            }
            conn.execute(
                "DELETE FROM approved_senders WHERE user_id = ?1",
                params![user_id],
            )?;
            info!(
                "Revoked {} channel sender approval(s) bound to {}",
                revoked.len(),
                user_id
            );
        }
        Ok(revoked)
    }
}

impl ApprovedSender {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            sender_id: row.get(0)?,
            user_id: row.get(1)?,
            approved_at: row.get(2)?,
        })
    }
}

#[cfg(test)]
impl SqlitePairingStore {
    /// Raw INSERT into `approved_senders` that omits the `user_id` column —
    /// simulates a row written before this migration existed, to exercise
    /// [`Self::run_migrations`]'s adoption path.
    async fn raw_insert_approved(&self, channel: &str, sender_id: &str) {
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO approved_senders (channel, sender_id, approved_at) VALUES (?1, ?2, ?3)",
            params![channel, sender_id, Utc::now().to_rfc3339()],
        )
        .expect("raw_insert_approved");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_upsert_creates_new_request() {
        let store = SqlitePairingStore::in_memory().unwrap();
        let (code, created) = store
            .upsert("imessage", "+15551234567", HashMap::new())
            .await
            .unwrap();

        assert!(created);
        assert_eq!(code.len(), 6);
    }

    #[tokio::test]
    async fn test_upsert_returns_existing() {
        let store = SqlitePairingStore::in_memory().unwrap();

        let (code1, created1) = store
            .upsert("imessage", "+15551234567", HashMap::new())
            .await
            .unwrap();
        let (code2, created2) = store
            .upsert("imessage", "+15551234567", HashMap::new())
            .await
            .unwrap();

        assert!(created1);
        assert!(!created2);
        assert_eq!(code1, code2);
    }

    #[tokio::test]
    async fn test_approve_adds_to_approved() {
        let store = SqlitePairingStore::in_memory().unwrap();

        let (code, _) = store
            .upsert("imessage", "+15551234567", HashMap::new())
            .await
            .unwrap();

        let request = store.approve("imessage", &code, None).await.unwrap();
        assert_eq!(request.sender_id, "+15551234567");

        // Should be approved now
        assert!(
            store
                .approved_sender("imessage", "+15551234567")
                .await
                .unwrap()
                .is_some()
        );

        // Pairing request should be deleted
        let pending = store.list_pending(Some("imessage")).await.unwrap();
        assert!(pending.is_empty());
    }

    #[tokio::test]
    async fn test_reject_deletes_request() {
        let store = SqlitePairingStore::in_memory().unwrap();

        let (code, _) = store
            .upsert("imessage", "+15551234567", HashMap::new())
            .await
            .unwrap();

        store.reject("imessage", &code).await.unwrap();

        let pending = store.list_pending(Some("imessage")).await.unwrap();
        assert!(pending.is_empty());

        // Should NOT be approved
        assert!(
            store
                .approved_sender("imessage", "+15551234567")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn test_list_pending() {
        let store = SqlitePairingStore::in_memory().unwrap();

        store
            .upsert("imessage", "+15551234567", HashMap::new())
            .await
            .unwrap();
        store
            .upsert("imessage", "+15559876543", HashMap::new())
            .await
            .unwrap();
        store
            .upsert("telegram", "user123", HashMap::new())
            .await
            .unwrap();

        let all = store.list_pending(None).await.unwrap();
        assert_eq!(all.len(), 3);

        let imessage_only = store.list_pending(Some("imessage")).await.unwrap();
        assert_eq!(imessage_only.len(), 2);
    }

    #[tokio::test]
    async fn test_revoke() {
        let store = SqlitePairingStore::in_memory().unwrap();

        let (code, _) = store
            .upsert("imessage", "+15551234567", HashMap::new())
            .await
            .unwrap();
        store.approve("imessage", &code, None).await.unwrap();

        assert!(
            store
                .approved_sender("imessage", "+15551234567")
                .await
                .unwrap()
                .is_some()
        );

        store.revoke("imessage", "+15551234567").await.unwrap();

        assert!(
            store
                .approved_sender("imessage", "+15551234567")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn test_approve_rejects_expired_code() {
        let store = SqlitePairingStore::in_memory()
            .unwrap()
            .with_expiry_secs(3600);
        let (code, _) = store
            .upsert("imessage", "+15551234567", HashMap::new())
            .await
            .unwrap();

        // Backdate the request beyond the TTL.
        {
            let conn = store.conn.lock().await;
            let past = (Utc::now() - chrono::Duration::seconds(7200)).to_rfc3339();
            conn.execute(
                "UPDATE pairing_requests SET created_at = ?1 WHERE code = ?2",
                rusqlite::params![past, code],
            )
            .unwrap();
        }

        // Approval is rejected as expired...
        assert!(matches!(
            store.approve("imessage", &code, None).await,
            Err(PairingError::Expired)
        ));
        // ...the stale row is consumed so a later retry can't approve it...
        assert!(store
            .list_pending(Some("imessage"))
            .await
            .unwrap()
            .is_empty());
        // ...and the sender was NOT approved.
        assert!(
            store
                .approved_sender("imessage", "+15551234567")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn test_approve_zero_expiry_never_expires() {
        let store = SqlitePairingStore::in_memory().unwrap().with_expiry_secs(0);
        let (code, _) = store
            .upsert("imessage", "+15551234567", HashMap::new())
            .await
            .unwrap();

        // Even a very old code approves when expiry is disabled (0 = never).
        {
            let conn = store.conn.lock().await;
            let past = (Utc::now() - chrono::Duration::seconds(999_999)).to_rfc3339();
            conn.execute(
                "UPDATE pairing_requests SET created_at = ?1 WHERE code = ?2",
                rusqlite::params![past, code],
            )
            .unwrap();
        }

        assert!(store.approve("imessage", &code, None).await.is_ok());
        assert!(
            store
                .approved_sender("imessage", "+15551234567")
                .await
                .unwrap()
                .is_some()
        );
    }

    /// Upserts a pairing request then approves it, optionally linking an
    /// explicit user id — mirrors the two-step `upsert` + `approve` flow
    /// real callers use (there is no direct "approve by sender_id" path;
    /// approval always consumes a pairing code).
    async fn approve_fixture(
        store: &SqlitePairingStore,
        channel: &str,
        sender_id: &str,
        user_id: Option<&str>,
    ) {
        let (code, _) = store
            .upsert(channel, sender_id, HashMap::new())
            .await
            .unwrap();
        store.approve(channel, &code, user_id).await.unwrap();
    }

    #[tokio::test]
    async fn approve_links_owner_by_default_and_honors_explicit_user() {
        let store = SqlitePairingStore::in_memory().unwrap();
        approve_fixture(&store, "telegram", "12345", None).await;
        assert_eq!(
            store
                .approved_sender("telegram", "12345")
                .await
                .unwrap()
                .unwrap()
                .user_id
                .as_deref(),
            Some(OWNER_USER_ID)
        );

        approve_fixture(&store, "telegram", "67890", Some("u-alice")).await;
        assert_eq!(
            store
                .approved_sender("telegram", "67890")
                .await
                .unwrap()
                .unwrap()
                .user_id
                .as_deref(),
            Some("u-alice")
        );
    }

    #[tokio::test]
    async fn migration_adopts_existing_approved_senders_to_owner() {
        let store = SqlitePairingStore::in_memory().unwrap();
        // Simulate a pre-migration row (raw SQL insert without user_id).
        store.raw_insert_approved("telegram", "old-peer").await;
        store.run_migrations().await.unwrap();
        assert_eq!(
            store
                .approved_sender("telegram", "old-peer")
                .await
                .unwrap()
                .unwrap()
                .user_id
                .as_deref(),
            Some(OWNER_USER_ID)
        );
    }

    #[tokio::test]
    async fn approve_reapproval_does_not_clobber_explicit_link_with_owner_default() {
        // Task 6 resolution 4: a later owner-default approval (user_id=None)
        // must not overwrite an existing explicit user link.
        let store = SqlitePairingStore::in_memory().unwrap();
        approve_fixture(&store, "telegram", "12345", Some("u-alice")).await;
        approve_fixture(&store, "telegram", "12345", None).await;
        assert_eq!(
            store
                .approved_sender("telegram", "12345")
                .await
                .unwrap()
                .unwrap()
                .user_id
                .as_deref(),
            Some("u-alice")
        );
    }

    #[tokio::test]
    async fn sender_user_returns_none_for_unknown_pair() {
        let store = SqlitePairingStore::in_memory().unwrap();
        assert!(
            store
                .approved_sender("telegram", "never-approved")
                .await
                .unwrap()
                .is_none()
        );
    }
}
