use rusqlite::{params, OptionalExtension};
use tracing::info;

use super::{SessionIdentityMeta, SessionManager, SessionManagerError};
use crate::gateway::router::SessionKey;
use aleph_protocol::{GuestScope, IdentityContext, Role};

impl SessionManager {
    /// Get `IdentityContext` for a session
    ///
    /// Retrieves the session's identity metadata from the database and constructs
    /// an `IdentityContext`. Falls back to Owner identity if metadata is missing or invalid.
    pub async fn get_identity_context(
        &self,
        session_key: &str,
        source_channel: &str,
    ) -> Result<IdentityContext, SessionManagerError> {
        let session_key = session_key.to_owned();
        let source_channel = source_channel.to_owned();
        self.query_blocking(move |conn| {
            let identity_meta: SessionIdentityMeta = {
                let mut stmt = conn
                    .prepare("SELECT metadata FROM sessions WHERE key = ?")
                    .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

                let metadata_json: Option<String> = stmt
                    .query_row(params![session_key], |row| row.get(0))
                    .optional()
                    .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

                metadata_json
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .unwrap_or_else(|| SessionIdentityMeta::owner(source_channel))
            };

            let identity = match identity_meta.role {
                Role::Owner => {
                    IdentityContext::owner(session_key.to_string(), identity_meta.source_channel)
                }
                Role::Guest => {
                    let scope = identity_meta.scope.unwrap_or_else(|| GuestScope {
                        allowed_tools: vec![],
                        expires_at: None,
                        display_name: None,
                    });
                    IdentityContext::guest(
                        session_key.to_string(),
                        identity_meta.identity_id,
                        scope,
                        identity_meta.source_channel,
                    )
                }
                Role::Anonymous => {
                    // Anonymous is "always denied" (see aleph_protocol::IdentityContext);
                    // mirror SessionIdentityMeta::to_identity_context instead of
                    // escalating a stored Anonymous role to Owner.
                    IdentityContext::anonymous(
                        session_key.to_string(),
                        identity_meta.source_channel,
                    )
                }
            };

            Ok(identity)
        })
        .await
    }

    /// Read the most recent `limit` messages for a session from the DB connection.
    ///
    /// Preserve projection ids in chronological order for capture verification.
    pub(super) fn read_recent_messages(
        conn: &rusqlite::Connection,
        key_str: &str,
        limit: usize,
    ) -> Result<Vec<(String, String, String)>, rusqlite::Error> {
        // The seq anchor — the transcript's order everywhere
        // (`SessionStore::history_page`), with `id` as the tie-break so the
        // ranking stays total: two rows can share an anchor exactly as two
        // could once share a stamp, and which of them landed in the derived
        // title was then left to the query planner.
        //
        // A title is a summary of the LATEST turns, so it wants the newest of
        // the conversation, not the newest rows on disk — after a heal those
        // differ, and the healed row is old content wearing a new rowid.
        let sql = format!(
            "SELECT source_seq, role, content FROM ( \
                SELECT role, content, id, source_seq, {anchor} AS anchor FROM messages \
                WHERE session_key = ? \
             ) ORDER BY anchor DESC, id DESC LIMIT ?",
            anchor = crate::session::projection::TRANSCRIPT_ANCHOR_SQL,
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![key_str, limit as i64], |row| {
                let id = match row.get::<_, Option<i64>>(0)? {
                    Some(seq) => format!("{key_str}:{seq}"),
                    None => String::new(),
                };
                Ok((id, row.get(1)?, row.get(2)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut v = rows;
        v.reverse();
        Ok(v)
    }

    /// Get current epoch for a base key pattern (e.g. "agent:main:main")
    pub async fn get_current_epoch(
        &self,
        base_key_pattern: &str,
    ) -> Result<u32, SessionManagerError> {
        let base_key_pattern = base_key_pattern.to_owned();
        self.query_blocking(move |conn| Self::current_epoch_on(conn, &base_key_pattern))
            .await
    }

    fn current_epoch_on(
        conn: &rusqlite::Connection,
        base_key_pattern: &str,
    ) -> Result<u32, SessionManagerError> {
        // MAX over every epoch this base has, not "the row created last".
        //
        // Two things were wrong with the previous
        // `LIKE '<base>%' ORDER BY created_at DESC LIMIT 1` + `rsplit(':')`:
        //
        // 1. The pattern was not anchored on a separator, so any base that is
        //    a string PREFIX of this one matched. With `dm_scope = per_peer`,
        //    peer `123`'s base `agent:main:dm:123` matched peer `1234`'s
        //    `agent:main:dm:1234:s2`, and `123`'s inbound messages were routed
        //    into an epoch it had never spoken in — a blank session, with its
        //    real conversation left unreachable.
        // 2. Newest-CREATED is not highest-epoch. Any path that materialises an
        //    older epoch's row later (import, reconcile, backfill) moved the
        //    answer backwards.
        //
        // The file backend already got both of these right; the parse is now
        // literally the same function
        // ([`SessionKey::epoch_after_base`]), so the two backends can no
        // longer answer this differently. LIKE stays only as a prefilter — its
        // `_`/`%` wildcards can only WIDEN the candidate set, and every
        // candidate is re-checked in Rust.
        let like_pattern = format!("{base_key_pattern}%");
        let mut stmt = conn
            .prepare("SELECT key FROM sessions WHERE key LIKE ?")
            .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
        let rows = stmt
            .query_map(params![&like_pattern], |row| row.get::<_, String>(0))
            .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

        let mut max_epoch = 0u32;
        for row in rows {
            let key_str = row.map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
            // `:` only. A canonical key string always joins with `:`, and
            // accepting `_` here would misread a sibling whose `main_key`
            // legitimately contains one (`agent:main:main_s5`) as epoch 5 of
            // `agent:main:main`.
            if let Some(n) = SessionKey::epoch_after_base(base_key_pattern, &key_str, &[':']) {
                max_epoch = max_epoch.max(n);
            }
        }
        Ok(max_epoch)
    }

    /// Reserve a fresh epoch in the store without materializing an empty session.
    pub async fn reserve_next_epoch(
        &self,
        base_key_pattern: &str,
    ) -> Result<u32, SessionManagerError> {
        let base_key_pattern = base_key_pattern.to_owned();
        self.query_blocking(move |conn| {
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
            let persisted = Self::current_epoch_on(&tx, &base_key_pattern)?;
            let reserved: Option<u32> = tx
                .query_row(
                    "SELECT epoch FROM session_epoch_reservations WHERE base_key = ?",
                    params![base_key_pattern],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
            let next = persisted
                .max(reserved.unwrap_or(0))
                .checked_add(1)
                .ok_or_else(|| {
                    SessionManagerError::DatabaseError("Session epoch exhausted".into())
                })?;
            tx.execute(
                "INSERT INTO session_epoch_reservations(base_key, epoch) VALUES (?, ?)
             ON CONFLICT(base_key) DO UPDATE SET epoch = excluded.epoch",
                params![base_key_pattern, next],
            )
            .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
            tx.commit()
                .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
            Ok(next)
        })
        .await
    }

    /// Get the topic string from a session's metadata
    pub async fn get_session_topic(
        &self,
        key: &SessionKey,
    ) -> Result<Option<String>, SessionManagerError> {
        let key_str = key.to_key_string();
        self.query_blocking(move |conn| {
            let metadata_json: Option<String> = conn
                .query_row(
                    "SELECT metadata FROM sessions WHERE key = ?",
                    params![&key_str],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?
                .flatten();

            let identity_meta = SessionIdentityMeta::from_json_str(metadata_json.as_deref());
            Ok(identity_meta
                .custom
                .get("topic")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()))
        })
        .await
    }

    /// Cleanup expired sessions
    pub async fn cleanup_expired(&self) -> Result<usize, SessionManagerError> {
        if self.config.session_expiry_secs == 0 {
            return Ok(0);
        }
        let expiry_threshold =
            chrono::Utc::now().timestamp() - self.config.session_expiry_secs as i64;

        self.query_retirement(move |conn| {

        let keys: Vec<String> = {
            // `created_at` as well as `last_active_at`: nothing can have been
            // idle for longer than it has existed. See
            // `SessionStore::cleanup_expired`.
            let mut stmt = conn
                .prepare(
                    "SELECT key FROM sessions
                     WHERE last_active_at < ?1 AND created_at < ?1
                       AND session_type = 'ephemeral'",
                )
                .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

            let rows = stmt
                .query_map(params![expiry_threshold], |row| row.get(0))
                .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

            rows.filter_map(|r| r.ok()).collect()
        };

        let mut deleted = 0;
        let db_error = |e: rusqlite::Error| SessionManagerError::DatabaseError(e.to_string());
        for key in &keys {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db_error)?;
            let expired:bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sessions WHERE key=?1 AND last_active_at<?2 AND created_at<?2 AND session_type='ephemeral')",params![key,expiry_threshold],|r|r.get(0)).map_err(db_error)?;
            if !expired {continue;}
            #[cfg(unix)]
            let guard = crate::session::store::retire_bound_metadata(&tx,key).map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
            tx.execute(
                "DELETE FROM messages_fts WHERE rowid IN (SELECT id FROM messages WHERE session_key = ?)",
                params![key],
            ).ok();
            tx.execute("DELETE FROM messages WHERE session_key = ?", params![key]).map_err(db_error)?;
            deleted += tx.execute("DELETE FROM sessions WHERE key = ?",params![key]).map_err(db_error)?;
            tx.commit().map_err(db_error)?;
            #[cfg(unix)]
            crate::session::continuity::revocation::after(conn, guard).map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
        }

        if deleted > 0 {
            info!("Cleaned up {} expired sessions", deleted);
        }

        Ok(deleted)
        })
        .await
    }
}

#[cfg(test)]
mod source_tests {
    use super::SessionManager;

    #[test]
    fn view_memory_sources_sqlite_tail_uses_source_seq_not_row_id() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE messages(id INTEGER PRIMARY KEY, session_key TEXT, role TEXT, content TEXT, source_seq INTEGER);
        INSERT INTO messages VALUES (1, 'k', 'user', 'a', 15), (2, 'k', 'assistant', 'b', NULL), (3, 'k', 'user', 'healed', 4), (4, 'other', 'user', 'foreign', 90);").unwrap();
        let rows = SessionManager::read_recent_messages(&db, "k", 2).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], ("k:15".into(), "user".into(), "a".into()));
        assert_eq!(rows[1], (String::new(), "assistant".into(), "b".into()));
    }
}
