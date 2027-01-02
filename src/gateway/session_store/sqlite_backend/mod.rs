use super::types::ChatBindingRecord;
use crate::gateway::router::DesktopChat;
use aleph_protocol::chat_handoff::{AgentBinding, SwitchAgent};
use async_trait::async_trait;
use rusqlite::{params, OptionalExtension, TransactionBehavior};

use super::thinking::{self, ThinkingChange, ThinkingSnapshot};
use crate::gateway::router::SessionKey;
use crate::gateway::session_manager::ops::{map_session_metadata, NewMessage, SESSION_COLUMNS};
use crate::gateway::session_manager::{SessionManager, SessionManagerConfig, SessionState};
use crate::gateway::session_store::error::SessionStoreError;
use crate::gateway::session_store::types::{
    CheckpointSummary, DeleteResult, HistoryPage, HistoryRead, MessageRecord, SearchHit,
    SessionFilter, SessionMetadata, SessionPatch, SessionPreview, TruncateResult,
};
use crate::gateway::session_store::{RunBill, SessionStore, StampOutcome};

pub type SqliteSessionStore = SessionManager;
pub type SqliteSessionStoreConfig = SessionManagerConfig;

fn map_err(e: crate::gateway::session_manager::SessionManagerError) -> SessionStoreError {
    match e {
        crate::gateway::session_manager::SessionManagerError::DatabaseError(msg) => {
            SessionStoreError::DatabaseError(msg)
        }
        crate::gateway::session_manager::SessionManagerError::NotFound(msg) => {
            SessionStoreError::NotFound(msg)
        }
        // A stopped session surfaces through the store as `Stopped` — the
        // caller must explicitly reopen rather than retry the same call.
        crate::gateway::session_manager::SessionManagerError::SessionStopped(msg) => {
            SessionStoreError::Stopped(msg)
        }
    }
}

impl SessionManager {
    async fn append_record(
        &self,
        key: &SessionKey,
        msg: MessageRecord,
        notice_id: Option<String>,
    ) -> Result<bool, SessionStoreError> {
        let metadata_str = msg
            .metadata
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());
        // This table keys rows by an autoincrement rowid, so the projector's
        // `"{key}:{seq}"` id would otherwise be dropped on the floor — and with
        // it the only link back to the source event. Persist the seq so a
        // rewind can delete exactly the rows whose events it retired.
        let source_seq =
            crate::session::projection::parse_source_seq(&msg.id, &key.to_key_string())
                .and_then(|seq| i64::try_from(seq).ok());
        self.add_message_full(
            key,
            NewMessage {
                notice_id,
                role: &msg.role,
                content: &msg.content,
                metadata: metadata_str.as_deref(),
                input_tokens: msg.input_tokens,
                output_tokens: msg.output_tokens,
                tool_call_id: msg.tool_call_id.as_deref(),
                tool_name: msg.tool_name.as_deref(),
                source_seq,
                // The producer's own stamp, forwarded rather than dropped. This
                // insert used to replace it with `now()`, so a SQLite install
                // dated every message by when its row was written while the file
                // backend dated the same conversation by when it happened.
                occurred_at: Some(msg.timestamp),
            },
        )
        .await
        .map(|(_, inserted)| inserted)
        .map_err(map_err)
    }
}

fn search_result_to_hit(r: crate::gateway::session_manager::SessionSearchResult) -> SearchHit {
    SearchHit {
        session_key: r.session_key,
        agent_id: r.agent_id,
        role: r.role,
        content: r.content,
        timestamp: r.timestamp,
        topic: r.topic,
    }
}

// `map_session_metadata` lived here as a byte-identical second copy of the one
// in `session_manager::ops` — same positional decode, same column order, two
// editors. It is imported from there now: a positional mapper and its
// `SELECT` list are one contract (`SESSION_COLUMNS`), and two of each is two
// places to forget a column.

fn read_chat_binding(
    conn: &rusqlite::Connection,
    key: &str,
) -> Result<Option<ChatBindingRecord>, SessionStoreError> {
    let json: Option<String> = conn
        .query_row(
            "SELECT chat_binding FROM sessions WHERE key = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()
        .map_err(thinking::db)?
        .flatten();
    let record: Option<ChatBindingRecord> = json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(thinking::db)?;
    Ok(record.filter(|r| r.for_session(key)))
}

pub(super) fn workbench_metadata(
    conn: &rusqlite::Connection,
    key: &str,
    id: i64,
) -> Option<SessionMetadata> {
    let meta = conn
        .query_row(
            &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE key=? AND id=?"),
            params![key, id],
            map_session_metadata,
        )
        .ok()?;
    (meta.state != Some(SessionState::Stopped)).then_some(meta)
}

#[async_trait]
impl SessionStore for SessionManager {
    fn thinking_default(&self, subject: &str) -> Option<crate::agents::thinking::ThinkLevel> {
        self.thinking.level(subject)
    }
    async fn thinking_snapshot(
        &self,
        subject: &str,
        key: &SessionKey,
        model: &str,
    ) -> Result<ThinkingSnapshot, SessionStoreError> {
        // Keep the connection through the cache read. Writers acquire the
        // connection before publishing both halves under the cache lock.
        let conn = self.conn.lock().map_err(thinking::db)?;
        let meta = conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE key=?"),
                [key.to_key_string()],
                map_session_metadata,
            )
            .optional()
            .map_err(thinking::db)?
            .ok_or_else(|| SessionStoreError::NotFound(key.to_key_string()))?;
        Ok(self.thinking.snapshot(&meta, subject, model))
    }
    async fn save_thinking(
        &self,
        change: ThinkingChange,
    ) -> Result<ThinkingSnapshot, SessionStoreError> {
        #[cfg(test)]
        thinking::before_save().await;
        let conn = self.conn.clone();
        let cache = self.thinking.clone();
        tokio::task::spawn_blocking(move || {
            let mut conn = conn.lock().map_err(thinking::db)?;
            thinking::save_sqlite(&mut conn, &cache, change)
        })
        .await
        .map_err(thinking::db)?
    }
    async fn chat_route(
        &self,
        _session: &str,
        change: super::chat_route::RouteChange<'_>,
    ) -> crate::error::Result<super::chat_route::ChatRoute> {
        let mut db = self.conn.lock().map_err(super::chat_route::route_error)?;
        change.sqlite(&mut db)
    }

    /// Messages live in rows, not a file — there is nothing a hook could open.
    /// A `transcript.jsonl` left by an earlier file-backend install is not
    /// this session's transcript, so it is not an answer.
    fn transcript_file(&self, _key: &SessionKey) -> Option<std::path::PathBuf> {
        None
    }

    async fn ensure_child_session(
        &self,
        relation: &crate::session::store::SubagentRelation,
    ) -> Result<SessionMetadata, SessionStoreError> {
        let key = relation.child.to_key_string();
        let parent_key = relation.parent.to_key_string();
        let db_error = |e: rusqlite::Error| SessionStoreError::DatabaseError(e.to_string());
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let parent = tx
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE key = ?1"),
                params![parent_key],
                map_session_metadata,
            )
            .optional()
            .map_err(db_error)?
            .ok_or_else(|| SessionStoreError::NotFound(parent_key.clone()))?;
        let mut expected = super::child::child_metadata(&parent, relation)?;
        let existing = tx
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE key = ?1"),
                params![key],
                map_session_metadata,
            )
            .optional()
            .map_err(db_error)?;
        if let Some(existing) = existing {
            super::child::validate_existing(&existing, &expected)?;
            return Ok(existing);
        }
        // Orphan message rows predate this metadata. Restore their display
        // summary under the same transaction as the authenticated identity.
        let rows = {
            let mut stmt = tx
                .prepare(&format!(
                    "SELECT role, content, timestamp FROM messages WHERE session_key = ?1
                 ORDER BY {}, id",
                    crate::session::projection::TRANSCRIPT_ANCHOR_SQL
                ))
                .map_err(db_error)?;
            let rows = stmt
                .query_map(params![key], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })
                .map_err(db_error)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(db_error)?
        };
        super::child::restore_summary(
            &mut expected,
            rows.iter()
                .map(|(role, content, at)| (role.as_str(), content.as_str(), *at)),
        );
        tx.execute(
            "INSERT INTO sessions (key, agent_id, session_type, created_at, last_active_at,
                state, parent_session_key, owner_user_id, scope_id, message_count,
                derived_title, last_message_preview)
             VALUES (?1, ?2, ?3, ?4, ?5, 'created', ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                expected.key,
                expected.agent_id,
                expected.session_type,
                expected.created_at,
                expected.last_active_at,
                expected.parent_session_key,
                expected.owner_user_id,
                expected.scope_id,
                expected.message_count,
                expected.derived_title,
                expected.last_message_preview
            ],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(expected)
    }

    async fn create_desktop_chat(
        &self,
        chat: DesktopChat,
    ) -> Result<SessionKey, SessionStoreError> {
        let (key, draft) = chat.into_parts();
        let metadata = draft
            .identity_meta
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(thinking::db)?;
        let now = chrono::Utc::now().timestamp();
        let record = serde_json::to_string(&ChatBindingRecord::new(&key)).map_err(thinking::db)?;
        let conn = self.conn.lock().map_err(thinking::db)?;
        let inserted = conn.execute(
            "INSERT INTO sessions (key, agent_id, session_type, created_at, last_active_at, state,
                owner_user_id, scope_id, chat_binding, metadata)
             VALUES (?1, ?2, 'main', ?3, ?3, 'created', ?4, ?5, ?6, ?7) ON CONFLICT(key) DO NOTHING",
            params![
                key.to_key_string(),
                key.agent_id(),
                now,
                draft.owner_user_id,
                draft.scope_id,
                record,
                metadata,
            ],
        ).map_err(thinking::db)?;
        if inserted == 0 {
            return Err(SessionStoreError::AlreadyExists(key.to_key_string()));
        }
        Ok(key)
    }

    async fn chat_binding(
        &self,
        key: &SessionKey,
    ) -> Result<Option<AgentBinding>, SessionStoreError> {
        let conn = self.conn.lock().map_err(thinking::db)?;
        Ok(read_chat_binding(&conn, &key.to_key_string())?.map(|r| r.binding))
    }

    fn compression_slot(&self, session: &str) -> Option<std::sync::Arc<tokio::sync::Mutex<u64>>> {
        Some(self.compression.slot(session))
    }

    async fn switch_chat_agent(
        &self,
        change: &SwitchAgent,
    ) -> Result<AgentBinding, SessionStoreError> {
        let _compression = self
            .compression
            .slot(&change.session_key)
            .lock_owned()
            .await;
        let mut conn = self.conn.lock().map_err(thinking::db)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(thinking::db)?;
        let mut record =
            read_chat_binding(&tx, &change.session_key)?.ok_or(SessionStoreError::Unsupported)?;
        let (receipt, changed) = record.switch(change)?;
        if changed {
            let json = serde_json::to_string(&record).map_err(thinking::db)?;
            tx.execute(
                "UPDATE sessions SET chat_binding = ?1 WHERE key = ?2",
                params![json, change.session_key],
            )
            .map_err(thinking::db)?;
        }
        tx.commit().map_err(thinking::db)?;
        Ok(receipt)
    }

    async fn get_or_create(&self, key: &SessionKey) -> Result<SessionMetadata, SessionStoreError> {
        self.get_or_create(key).await.map_err(map_err)
    }

    async fn capture_workbench_session(
        &self,
        key: &SessionKey,
        instance: &str,
    ) -> Option<super::WorkbenchSession> {
        let id: i64 = instance.strip_prefix("sqlite:")?.parse().ok()?;
        if format!("sqlite:{id}") != instance {
            return None;
        }
        let conn = self.conn.try_lock().ok()?;
        let meta = workbench_metadata(&conn, &key.to_key_string(), id)?;
        Some(super::WorkbenchSession {
            meta,
            backend: super::WorkbenchBackend::Sqlite(self.conn.clone(), id),
        })
    }

    async fn workbench_instance(&self, key: &SessionKey) -> Result<String, SessionStoreError> {
        // sessions.id is INTEGER PRIMARY KEY AUTOINCREMENT, independent of wall time.
        let conn = self.conn.lock().map_err(thinking::db)?;
        let id: i64 = conn
            .query_row(
                "SELECT id FROM sessions WHERE key=?",
                [key.to_key_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(thinking::db)?
            .ok_or_else(|| SessionStoreError::NotFound(key.to_key_string()))?;
        Ok(format!("sqlite:{id}"))
    }

    async fn get_metadata(
        &self,
        key: &SessionKey,
    ) -> Result<Option<SessionMetadata>, SessionStoreError> {
        let key_str = key.to_key_string();
        let conn = self
            .conn
            .lock()
            .map_err(|e| SessionStoreError::DatabaseError(format!("Lock error: {e}")))?;

        let meta = conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE key = ?"),
                params![&key_str],
                map_session_metadata,
            )
            .optional()
            .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;
        Ok(meta)
    }

    async fn list_sessions(
        &self,
        filter: SessionFilter,
    ) -> Result<Vec<SessionMetadata>, SessionStoreError> {
        let sessions = self
            .list_sessions(filter.agent_id.as_deref())
            .await
            .map_err(map_err)?;
        let mut sessions = sessions;
        if let Some(threshold) = filter.active_minutes {
            let cutoff = chrono::Utc::now().timestamp() - (i64::from(threshold) * 60);
            sessions.retain(|s| s.last_active_at >= cutoff);
        }
        // Deliberate deviation from the P1 plan's "SQL COALESCE(owner_user_id, ?)"
        // instruction: filtering in memory (like `active_minutes` above) keeps the
        // visibility rule single-sourced in `visibility::session_visible_to`
        // instead of re-deriving it a second time in SQL. That predicate also
        // covers project rooms, where the roster — not the creator — decides.
        if let Some(ref owner) = filter.owner_visible_to {
            sessions.retain(|s| crate::gateway::visibility::session_visible_to(s, owner));
        }
        if let Some(limit) = filter.limit {
            sessions.truncate(limit);
        }
        Ok(sessions)
    }

    async fn delete_session(&self, key: &SessionKey) -> Result<DeleteResult, SessionStoreError> {
        self.delete_session(key)
            .await
            .map_err(map_err)
            .map(|deleted| DeleteResult { deleted })
    }

    async fn reset_session(&self, key: &SessionKey) -> Result<bool, SessionStoreError> {
        self.reset_session(key).await.map_err(map_err)
    }

    async fn append_notice_once(
        &self,
        key: &SessionKey,
        msg: MessageRecord,
    ) -> Result<bool, SessionStoreError> {
        let id = msg.id.clone();
        self.append_record(key, msg, Some(id)).await
    }
    async fn append_message(
        &self,
        key: &SessionKey,
        msg: MessageRecord,
    ) -> Result<(), SessionStoreError> {
        self.append_record(key, msg, None).await.map(|_| ())
    }

    async fn get_history(
        &self,
        key: &SessionKey,
        limit: Option<usize>,
    ) -> Result<Vec<MessageRecord>, SessionStoreError> {
        self.get_history(key, limit).await.map_err(map_err)
    }

    async fn history_page(
        &self,
        key: &SessionKey,
        read: HistoryRead,
    ) -> Result<HistoryPage, SessionStoreError> {
        self.history_page(key, read).await.map_err(map_err)
    }

    async fn search_messages(
        &self,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchHit>, SessionStoreError> {
        self.search_messages(query, max_results)
            .await
            .map_err(map_err)
            .map(|results| results.into_iter().map(search_result_to_hit).collect())
    }

    async fn truncate_messages(
        &self,
        key: &SessionKey,
        keep_count: usize,
    ) -> Result<TruncateResult, SessionStoreError> {
        let key_str = key.to_key_string();
        let conn = self
            .conn
            .lock()
            .map_err(|e| SessionStoreError::DatabaseError(format!("Lock error: {e}")))?;

        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE session_key = ?",
                params![&key_str],
                |row| row.get(0),
            )
            .unwrap_or(0);
        if (keep_count as i64) >= total {
            return Ok(TruncateResult::default());
        }

        // The rows `/undo` drops, named by the SAME ranking that decides which
        // ones are "the tail": everything past the oldest `keep_count` in
        // reader order.
        //
        // Not a threshold id plus `id > threshold`. That spelling asks the
        // ranking for a boundary and then applies it in a DIFFERENT order —
        // `id` is insert order — so the two agree only while the column is the
        // insert clock, which it no longer is (`add_message_full` keeps the
        // producer's stamp). One out-of-order projection is then enough for the
        // two to name different sets, and this is an irreversible delete.
        //
        // Ordered by the seq anchor — the transcript's order
        // (`SessionStore::history_page`). The file store's `/undo` is
        // `drain(keep_count..)` on what `read_transcript` returns, and that
        // read now applies the same rule in Rust, so this stays the same cut
        // expressed in SQL. Plain `ORDER BY id` was that cut until the
        // projector learned to heal holes below the newest row it had written;
        // from then on "the tail the user sees" and "the rows inserted last"
        // name different sets, and the warning two paragraphs up is about
        // exactly that — irreversibly.
        //
        // `keep_count == 0` needs no special case here — `OFFSET 0` names every
        // row, which is the "delete all messages, mirroring reset_session"
        // behaviour it used to be spelled out for. `LIMIT -1` is SQLite's "no
        // limit"; `OFFSET` requires a `LIMIT` beside it.
        let doomed = &format!(
            "SELECT id FROM ( \
                SELECT id, {anchor} AS anchor FROM messages WHERE session_key = ?1 \
             ) ORDER BY anchor ASC, id ASC LIMIT -1 OFFSET ?2",
            anchor = crate::session::projection::TRANSCRIPT_ANCHOR_SQL,
        );
        let keep = keep_count as i64;

        // Sum the tokens we are about to drop (best-effort; saturates on err).
        let tokens_removed: i64 = conn
            .query_row(
                &format!(
                    "SELECT COALESCE(SUM(input_tokens + output_tokens), 0)
                     FROM messages WHERE id IN ({doomed})"
                ),
                params![&key_str, keep],
                |row| row.get::<_, i64>(0),
            )
            .unwrap_or(0);

        // **Audit fix**: FTS delete + source delete + count update are wrapped in
        // a single transaction so a failure in any step rolls back the others
        // (see `delete_messages_from_seq` for the full rationale). The FTS index
        // belongs INSIDE it too — it would otherwise over-count messages the
        // source delete already removed.
        //
        // ONE transaction. There were two `unchecked_transaction()` calls here,
        // the FTS one shadowed rather than committed: a shadowed binding is not
        // dropped, it lives to the end of the scope, so the second `BEGIN` ran
        // inside the first and SQLite refused it — `cannot start a transaction
        // within a transaction`. Every `session.truncate` on this backend
        // returned that as an INTERNAL_ERROR, so `/undo` had never once
        // succeeded against SQLite.
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;

        tx.execute(
            &format!("DELETE FROM messages_fts WHERE rowid IN ({doomed})"),
            params![&key_str, keep],
        )
        .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;

        let deleted = tx
            .execute(
                &format!("DELETE FROM messages WHERE session_key = ?1 AND id IN ({doomed})"),
                params![&key_str, keep],
            )
            .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;

        let new_count: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE session_key = ?",
                params![&key_str],
                |row| row.get(0),
            )
            .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;

        // Keep the session row's message_count consistent. We do NOT bump
        // compaction_count — this is a manual revert, not a compaction.
        tx.execute(
            "UPDATE sessions SET message_count = ? WHERE key = ?",
            params![new_count, &key_str],
        )
        .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;

        tx.commit()
            .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;
        Ok(TruncateResult {
            messages_removed: deleted,
            tokens_removed_estimate: tokens_removed.max(0) as u64,
        })
    }

    async fn delete_messages_from_seq(
        &self,
        key: &SessionKey,
        from_seq: u64,
    ) -> Result<usize, SessionStoreError> {
        let key_str = key.to_key_string();
        // A seq beyond i64 range can never have been stored; saturating high
        // makes the predicate match nothing rather than wrapping into a range
        // that deletes rows the caller never asked for.
        let from = i64::try_from(from_seq).unwrap_or(i64::MAX);

        let conn = self
            .conn
            .lock()
            .map_err(|e| SessionStoreError::DatabaseError(format!("Lock error: {e}")))?;

        // **Audit fix**: wrap the FTS delete + source delete + count
        // update in a single transaction so a failure in any step rolls back
        // the others. The previous code ran them as separate `conn.execute`
        // calls with `.ok()` on the FTS path: a failed FTS cleanup left the
        // index over-counting the rows the source delete removed, so a
        // subsequent cross-session `search_messages` returned hits for
        // content the user had explicitly rewound. The session_count UPDATE
        // is included in the same transaction so a crash mid-way leaves the
        // table consistent.
        //
        // `source_seq IS NULL` rows (legacy transcripts, boot-time orphan
        // notices) are not event-sourced and survive untouched.
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;

        tx.execute(
            "DELETE FROM messages_fts WHERE rowid IN (
                SELECT id FROM messages WHERE session_key = ? AND source_seq >= ?
            )",
            params![&key_str, from],
        )
        .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;

        let deleted = tx
            .execute(
                "DELETE FROM messages WHERE session_key = ? AND source_seq >= ?",
                params![&key_str, from],
            )
            .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;

        let new_count: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE session_key = ?",
                params![&key_str],
                |row| row.get(0),
            )
            .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;
        tx.execute(
            "UPDATE sessions SET message_count = ? WHERE key = ?",
            params![new_count, &key_str],
        )
        .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;

        tx.commit()
            .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;
        Ok(deleted)
    }

    async fn list_checkpoints(
        &self,
        _key: &SessionKey,
    ) -> Result<Vec<CheckpointSummary>, SessionStoreError> {
        Err(SessionStoreError::Unsupported)
    }

    async fn branch_from_checkpoint(
        &self,
        _key: &SessionKey,
        _checkpoint_id: &str,
        _new_key: &SessionKey,
    ) -> Result<SessionMetadata, SessionStoreError> {
        Err(SessionStoreError::Unsupported)
    }

    async fn restore_checkpoint(
        &self,
        _key: &SessionKey,
        _checkpoint_id: &str,
    ) -> Result<SessionMetadata, SessionStoreError> {
        Err(SessionStoreError::Unsupported)
    }

    async fn close_session(
        &self,
        key: &SessionKey,
        topic: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        self.close_session(key, topic.map(|s| s.to_string()))
            .await
            .map_err(map_err)
    }

    async fn set_topic(&self, key: &SessionKey, topic: &str) -> Result<(), SessionStoreError> {
        self.set_topic(key, topic).await.map_err(map_err)
    }

    async fn compare_directory(
        &self,
        key: &SessionKey,
        expected: u64,
        selection: Option<crate::projects::SelectedDirectory>,
    ) -> Result<crate::projects::DirectoryBinding, SessionStoreError> {
        self.update_directory_metadata(key, move |identity| {
            super::directory::advance(identity, expected, selection).map(Some)
        })
        .await?
        .ok_or(SessionStoreError::Unsupported)
    }

    async fn set_project_root(
        &self,
        key: &SessionKey,
        project_root: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        self.set_project_root(key, project_root)
            .await
            .map_err(map_err)
    }

    async fn backfill_attribution(
        &self,
        key: &SessionKey,
        owner_user_id: &str,
        scope_id: &str,
    ) -> Result<bool, SessionStoreError> {
        self.backfill_attribution(key, owner_user_id, scope_id)
            .await
            .map_err(map_err)
    }

    /// See the trait doc. Written directly against `self.conn` — like
    /// `stamp_and_bill_in_range` above — rather than as an inherent
    /// `SessionManager` method plus `map_err`: `SessionManagerError` has no
    /// variant for "this key is not rescopable", because that is a
    /// store-level concept (`SessionStoreError::Unsupported`), not a
    /// manager-level one. There is no scope-kind check here: `project_id` is
    /// not a rendered scope string, so there is no "wrong kind of scope"
    /// value for this verb to reject — it only ever renders `Project`.
    async fn rescope_attribution(
        &self,
        key: &SessionKey,
        project_id: &str,
    ) -> Result<bool, SessionStoreError> {
        crate::gateway::session_store::require_conversation_key(key)?;
        let scope_id = crate::scope::ScopeId::Project(project_id.to_string()).render();
        let key_str = key.to_key_string();
        let conn = self
            .conn
            .lock()
            .map_err(|e| SessionStoreError::DatabaseError(format!("Lock error: {e}")))?;
        let rows = conn
            .execute(
                "UPDATE sessions SET scope_id = ?2 WHERE key = ?1",
                params![&key_str, scope_id],
            )
            .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;
        Ok(rows > 0)
    }

    async fn set_source_channel(
        &self,
        key: &SessionKey,
        channel: &str,
        conversation: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        self.stamp_source_channel(key, channel, conversation)
            .await
            .map_err(map_err)
    }

    async fn set_state(
        &self,
        key: &SessionKey,
        state: SessionState,
    ) -> Result<(), SessionStoreError> {
        self.set_state(key, state).await.map_err(map_err)
    }

    async fn get_state(&self, key: &SessionKey) -> Result<SessionState, SessionStoreError> {
        self.get_state(key).await.map_err(map_err)
    }

    async fn bill_coordination(
        &self,
        key: &SessionKey,
        bill: crate::gateway::session_store::RunBill,
    ) -> Result<(), SessionStoreError> {
        self.bill_unprojected(key, bill).await.map_err(map_err)
    }

    async fn get_total_tokens(&self, key: &SessionKey) -> Result<Option<u64>, SessionStoreError> {
        // Resolves to the inherent SessionManager::get_total_tokens (inherent
        // methods shadow trait methods on the concrete type — same pattern as
        // get_state above).
        self.get_total_tokens(key).await.map_err(map_err)
    }

    async fn get_identity_context(
        &self,
        session_key: &str,
        source_channel: &str,
    ) -> Result<aleph_protocol::IdentityContext, SessionStoreError> {
        self.get_identity_context(session_key, source_channel)
            .await
            .map_err(map_err)
    }

    async fn get_current_epoch(&self, base_key_pattern: &str) -> Result<u32, SessionStoreError> {
        self.get_current_epoch(base_key_pattern)
            .await
            .map_err(map_err)
    }

    async fn reserve_next_epoch(&self, base_key_pattern: &str) -> Result<u32, SessionStoreError> {
        self.reserve_next_epoch(base_key_pattern)
            .await
            .map_err(map_err)
    }

    async fn get_session_topic(
        &self,
        key: &SessionKey,
    ) -> Result<Option<String>, SessionStoreError> {
        self.get_session_topic(key).await.map_err(map_err)
    }

    async fn cleanup_expired(&self) -> Result<usize, SessionStoreError> {
        self.cleanup_expired().await.map_err(map_err)
    }

    async fn patch_session(
        &self,
        key: &SessionKey,
        patch: &SessionPatch,
    ) -> Result<bool, SessionStoreError> {
        self.patch_session(key, patch).await.map_err(map_err)
    }

    async fn patch_session_if_model_pin_generation_newer(
        &self,
        key: &SessionKey,
        patch: &SessionPatch,
        generation: u64,
    ) -> Result<bool, SessionStoreError> {
        self.patch_session_if_model_pin_generation_newer(key, patch, generation)
            .await
            .map_err(map_err)
    }

    async fn get_session_preview(
        &self,
        key: &SessionKey,
        message_limit: usize,
    ) -> Result<SessionPreview, SessionStoreError> {
        self.get_session_preview(key, message_limit)
            .await
            .map_err(map_err)
    }

    async fn set_idle(&self, key: &SessionKey) -> Result<(), SessionStoreError> {
        self.set_idle(key).await.map_err(map_err)
    }

    /// See the trait doc. `source_seq` is the only column that answers "which
    /// run did this row belong to"; `MAX(id)` — what this used to select —
    /// answers "which row is newest", and the two stop agreeing the moment a
    /// heal back-fills an older row or a second run appends a newer one.
    ///
    /// Ordering by `source_seq DESC` rather than `id DESC` for the same reason:
    /// a back-filled row has a larger `id` than rows recorded before it, so
    /// `id` order inside a range is not seq order after a repair.
    ///
    /// The whole range is read, not only its newest row: the idempotence
    /// guard is `matching_run_stamp` over every row, then
    /// `already_stamped_by` on the target, both inside the transaction and
    /// before any write.
    ///
    /// Stamp and bill share one transaction on the connection mutex, so a
    /// failed bill rolls the stamp back (F10).
    async fn stamp_and_bill_in_range(
        &self,
        key: &SessionKey,
        after_seq: u64,
        before_seq: u64,
        metadata: &serde_json::Value,
        bill: Option<&RunBill>,
    ) -> Result<StampOutcome, SessionStoreError> {
        let key_str = key.to_key_string();
        let run_id = metadata.get("run_id").and_then(|v| v.as_str());
        let metadata_json = serde_json::to_string(metadata)
            .map_err(|e| SessionStoreError::DatabaseError(format!("serialize metadata: {e}")))?;
        let db = |e: rusqlite::Error| SessionStoreError::DatabaseError(e.to_string());
        {
            let mut conn = self
                .conn
                .lock()
                .map_err(|e| SessionStoreError::DatabaseError(format!("Lock error: {e}")))?;
            // One transaction: the stamp and the bill land together or not at
            // all. Every early return below drops `tx` uncommitted — a rollback
            // of whatever it did, which on those paths is nothing or the stamp.
            //
            // IMMEDIATE, not the default DEFERRED: take the write lock up front
            // so the read-then-write cannot fail BUSY on upgrade.
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db)?;
            // Every row in range, newest first: the newest is the stamp's
            // target, and all of them are searched by `matching_run_stamp`.
            let in_range: Vec<(i64, Option<String>)> = {
                let mut stmt = tx
                    .prepare(
                        "SELECT id, metadata FROM messages
                          WHERE session_key = ?1 AND role = 'assistant'
                            AND source_seq IS NOT NULL AND source_seq > ?2 AND source_seq <= ?3
                          ORDER BY source_seq DESC",
                    )
                    .map_err(db)?;
                let rows = stmt
                    .query_map(
                        params![key_str, after_seq as i64, before_seq as i64],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .map_err(db)?;
                rows.collect::<Result<_, _>>().map_err(db)?
            };
            let Some((row_id, existing)) = in_range.first() else {
                return Ok(StampOutcome::NoRowInRange);
            };
            let pending;
            let (row_id, bill) = match matching_run_stamp(
                in_range.iter().map(|(id, meta)| (*id, meta.as_deref())),
                run_id,
            ) {
                Some((id, stamp)) => {
                    pending = super::late_run_cost(&stamp, bill);
                    if pending.is_none() {
                        return Ok(StampOutcome::AlreadyStamped);
                    }
                    (id, pending.as_ref())
                }
                None if already_stamped_by(existing.as_deref(), run_id) => {
                    return Ok(StampOutcome::AlreadyStamped);
                }
                None => (*row_id, bill),
            };
            tx.execute(
                "UPDATE messages SET metadata = ?1 WHERE id = ?2",
                params![metadata_json, row_id],
            )
            .map_err(db)?;
            if let Some(bill) = bill {
                let changed = crate::gateway::session_manager::ops::add_usage(&tx, &key_str, bill)
                    .map_err(db)?;
                if changed == 0 {
                    return Err(SessionStoreError::NotFound(format!(
                        "no session row for {key_str}; the run is not billed and its row is not stamped"
                    )));
                }
            }
            tx.commit().map_err(db)?;
        }
        if bill.is_some() {
            self.notify_usage_updated(&key_str);
        }
        Ok(StampOutcome::Stamped)
    }
}

/// "This row must not be stamped (and billed) again by this run."
///
/// Shared by both backends so the two cannot drift on what "already stamped"
/// means — the answer decides whether a session is billed, and two spellings of
/// it would be two billing policies.
///
/// The ambiguous cases answer `true`, i.e. LEAVE IT ALONE:
///
/// * malformed or foreign metadata without a `run_id` — this
///   row was not written by the projector's stamp, so overwriting it would
///   destroy somebody else's data and bill for a row we do not own;
/// * a metadata bag with no `run_id` of its own — there is nothing to compare,
///   so a replay could not be told from a first pass, and "bill again" is the
///   answer that cannot be undone.
///
/// A projected author alone is not a stamp. Unknown keys stay protected.
pub(crate) fn already_stamped_by(existing: Option<&str>, run_id: Option<&str>) -> bool {
    let Some(existing) = existing.filter(|e| !e.trim().is_empty()) else {
        return false;
    };
    let Some(run_id) = run_id else {
        return true;
    };
    match serde_json::from_str::<serde_json::Value>(existing) {
        Ok(v) => match v.get("run_id").and_then(serde_json::Value::as_str) {
            Some(existing_run) => existing_run == run_id,
            None => !v.as_object().is_some_and(|fields| {
                fields.len() == 1
                    && fields
                        .get("author_agent_id")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|agent| crate::routing::normalize_agent_id(agent) == agent)
            }),
        },
        Err(_) => true,
    }
}

/// "This run already stamped a row in this range" — asked of EVERY assistant
/// row in `(after_seq, before_seq]`, before [`already_stamped_by`] is asked of
/// the one row a stamp would land on. Both backends call it, for the same
/// reason they share [`already_stamped_by`].
///
/// The target is the newest row in range, and the newest row moves: a heal
/// that back-fills a hole inside the range AFTER the run was stamped puts a
/// newer, unstamped row above the stamped one, and the target alone answers
/// "not stamped" — so the run was stamped and billed a second time (2026-09-25
/// final review, I1). Any row carrying this run's id means the run is already
/// billed; the stamp stays on the row it first landed on.
///
/// Only an exact `run_id` match counts. The ambiguous cases
/// [`already_stamped_by`] answers `true` for concern the one row about to be
/// overwritten; asked of every row, one foreign metadata bag anywhere in the
/// range would refuse this run's bill for good. `run_id: None` answers
/// `false` — there is no id to find — and leaves the target-row check to
/// decide.
///
/// Sound because a range holds one bracket: no range contains a live
/// `RunStarted` (the meta arm's starts at the last opener before the meta, a
/// synthesized span's at its own opener), so a same-id retry bracket — the F1
/// shape — has a range of its own, and a match here is this bracket's stamp,
/// never a sibling's. The one exception is the `Unfoldable` fallback range
/// (`run_start`, not a fold anchor), which can reach back across a retired
/// opener; it carries no bill, so a match there can only withhold a stamp,
/// never add a charge.
pub(crate) fn matching_run_stamp<'a, Row>(
    rows_in_range: impl IntoIterator<Item = (Row, Option<&'a str>)>,
    run_id: Option<&str>,
) -> Option<(Row, serde_json::Value)> {
    let run_id = run_id?;
    rows_in_range.into_iter().find_map(|(row, existing)| {
        let stamp = serde_json::from_str::<serde_json::Value>(existing?).ok()?;
        (stamp.get("run_id").and_then(|value| value.as_str()) == Some(run_id))
            .then_some((row, stamp))
    })
}

#[async_trait]
impl crate::session::epoch_registrar::SessionEpochRegistrar for SessionManager {
    async fn register_epoch(&self, key: &crate::session::service::SessionId) -> anyhow::Result<()> {
        self.get_or_create(key)
            .await
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!("register_epoch: get_or_create failed: {e}"))
    }

    async fn retire_superseded(&self, superseded: &crate::session::service::SessionId) {
        // Awaited rather than spawned: the caller is already a background
        // compaction, so there is no user-facing latency to protect, and
        // awaiting means the work cannot be lost to a runtime shutdown.
        crate::gateway::continuation_lifecycle::retire_side_session_now(
            superseded,
            "context-split",
            self,
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::session_manager::SessionIdentityMeta;
    use tempfile::tempdir;

    fn test_store(temp: &tempfile::TempDir) -> SessionManager {
        let config = SqliteSessionStoreConfig {
            db_path: temp.path().join("test_sessions.db"),
            ..Default::default()
        };
        SessionManager::new(config).expect("test session store")
    }

    #[tokio::test]
    async fn workbench_sqlite_instance_survives_reopen_and_changes_on_key_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let open = || {
            SessionManager::new(SessionManagerConfig {
                db_path: dir.path().join("sessions.db"),
                ..Default::default()
            })
            .unwrap()
        };
        let key = SessionKey::main("workbench-instance");
        let store = open();
        SessionStore::get_or_create(&store, &key).await.unwrap();
        let first = store.workbench_instance(&key).await.unwrap();
        drop(store);
        let store = open();
        assert_eq!(store.workbench_instance(&key).await.unwrap(), first);
        assert!(
            SessionStore::delete_session(&store, &key)
                .await
                .unwrap()
                .deleted
        );
        SessionStore::get_or_create(&store, &key).await.unwrap();
        assert_ne!(store.workbench_instance(&key).await.unwrap(), first);
    }

    #[tokio::test]
    async fn model_pin_generation_rejects_old_and_accepts_new_writes() {
        let temp = tempdir().unwrap();
        let store = test_store(&temp);
        let key = SessionKey::from_key_string("agent:pin-generation:main").unwrap();
        store.get_or_create(&key).await.unwrap();

        let patch = |model: &str, generation: u64| SessionPatch {
            metadata: Some(serde_json::json!({
                crate::providers::session_model_handle::MODEL_PIN_SESSION_KEY: model,
                crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY:
                    generation.to_string(),
            })),
            ..Default::default()
        };

        let bad_key = SessionKey::from_key_string("agent:pin-generation-malformed:main").unwrap();
        store.get_or_create(&bad_key).await.unwrap();
        let mut malformed = store.get_metadata(&bad_key).await.unwrap().unwrap();
        malformed
            .identity_meta
            .get_or_insert_with(|| SessionIdentityMeta::owner("test"))
            .custom
            .insert(
                crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY
                    .to_string(),
                serde_json::json!("not-a-generation"),
            );
        let malformed_json =
            serde_json::to_string(&malformed.identity_meta.expect("identity metadata fixture"))
                .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET metadata = ?1 WHERE key = ?2",
                rusqlite::params![malformed_json, bad_key.to_key_string()],
            )
            .unwrap();
        assert!(!store
            .patch_session(
                &bad_key,
                &SessionPatch {
                    metadata: Some(serde_json::json!({
                        crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY:
                            "not-a-generation",
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap());
        assert!(!store
            .patch_session_if_model_pin_generation_newer(&bad_key, &patch("ignored", 1), 1)
            .await
            .unwrap());

        assert!(store
            .patch_session_if_model_pin_generation_newer(&key, &patch("first", 2), 2)
            .await
            .unwrap());
        assert!(!store
            .patch_session_if_model_pin_generation_newer(&key, &patch("legacy", 0), 0)
            .await
            .unwrap());
        let after_legacy = store.get_metadata(&key).await.unwrap().unwrap();
        let legacy_custom = after_legacy.identity_meta.unwrap().custom;
        assert_eq!(
            legacy_custom[crate::providers::session_model_handle::MODEL_PIN_SESSION_KEY],
            "first"
        );
        assert_eq!(
            legacy_custom[crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY],
            "2"
        );
        assert!(!store
            .patch_session_if_model_pin_generation_newer(&key, &patch("stale", 1), 1)
            .await
            .unwrap());
        assert!(store
            .patch_session_if_model_pin_generation_newer(&key, &patch("new", 3), 3)
            .await
            .unwrap());

        let custom = store
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .identity_meta
            .unwrap()
            .custom;
        assert_eq!(
            custom[crate::providers::session_model_handle::MODEL_PIN_SESSION_KEY],
            "new"
        );
        assert_eq!(
            custom[crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY],
            "3"
        );
    }
    #[tokio::test]
    async fn register_epoch_registers_child_session_row() {
        use crate::routing::session_key::SessionKey;
        use crate::session::epoch_registrar::SessionEpochRegistrar;

        let temp = tempdir().unwrap();
        let store = test_store(&temp);

        let base = SessionKey::Main {
            agent_id: "a".into(),
            main_key: "k".into(),
            epoch: 0,
        };
        store.get_or_create(&base).await.unwrap();

        let child = base.with_next_epoch(); // epoch 1
        assert_eq!(child.epoch(), 1);

        // Before registration the child generation does not exist.
        assert!(
            store.get_metadata(&child).await.unwrap().is_none(),
            "child session must not exist before register_epoch"
        );

        store.register_epoch(&child).await.unwrap();

        // register_epoch must have created the child row (it delegates to
        // get_or_create). Assert directly via a metadata lookup — no reliance
        // on get_current_epoch ordering.
        let meta = store
            .get_metadata(&child)
            .await
            .unwrap()
            .expect("register_epoch must create the child session row");
        assert_eq!(meta.key, child.to_key_string());
    }

    /// The one exception to "session scope is immutable once set": an operator
    /// binding a channel conversation to a room. Everything else must keep
    /// getting the create-only behaviour.
    #[tokio::test]
    async fn rescoping_a_group_row_to_a_room_moves_only_the_scope() {
        use crate::routing::session_key::PeerKind;
        use crate::scope::{with_scope, ScopeAttribution};

        let temp = tempdir().unwrap();
        let store = test_store(&temp);
        let key = SessionKey::group("main", "telegram", PeerKind::Group, "C1");
        with_scope(
            Some(ScopeAttribution::personal("u-alice")),
            store.get_or_create(&key),
        )
        .await
        .unwrap();

        let changed = store
            .rescope_attribution(&key, "p-1")
            .await
            .expect("a sqlite backend supports rescoping");
        assert!(changed, "the row moved");

        let meta = store.get_metadata(&key).await.unwrap().unwrap();
        assert_eq!(meta.scope_id.as_deref(), Some("project:p-1"));
        assert_eq!(
            meta.owner_user_id.as_deref(),
            Some("u-alice"),
            "the owner still names whoever spoke first — the room's visibility is \
             decided by the roster, so overwriting the owner would only lose the byline"
        );
    }

    /// A non-group key must be refused. Rescoping is a visibility grant, and a
    /// DM has exactly one human on the far side: there is no roster to grant to.
    #[tokio::test]
    async fn rescoping_refuses_a_key_that_is_not_a_conversation() {
        let temp = tempdir().unwrap();
        let store = test_store(&temp);
        let key = SessionKey::main("main");
        let result = store.rescope_attribution(&key, "p-1").await;
        assert!(
            result.is_err(),
            "only a group conversation may be rescoped into a room"
        );
    }

    /// A group nobody has spoken in yet has no row. That is not an error —
    /// it is the common case for a freshly bound room, and the trait doc
    /// pins `Ok(false)` for it specifically so a store that cannot tell the
    /// difference between "unsupported" and "nothing to move" cannot use it
    /// to mean either.
    #[tokio::test]
    async fn rescoping_a_row_that_does_not_exist_yet_reports_no_change() {
        use crate::routing::session_key::PeerKind;

        let temp = tempdir().unwrap();
        let store = test_store(&temp);
        let key = SessionKey::group("main", "telegram", PeerKind::Group, "C-unspoken");
        let changed = store
            .rescope_attribution(&key, "p-1")
            .await
            .expect("a sqlite backend supports rescoping");
        assert!(
            !changed,
            "there is no row yet for a group nobody has spoken in"
        );
    }

    fn stamp_bill(input: i64, output: i64) -> RunBill {
        RunBill {
            input_tokens: input,
            output_tokens: output,
            cost_usd: 0.12,
            cost_coverage: Some(aleph_protocol::team_usage::UsageCostTotal {
                usd: Some(0.12),
                complete_calls: 1,
                unpriced_calls: 1,
                ..Default::default()
            }),
            model: Some("claude".into()),
            model_provider: Some("anthropic".into()),
        }
    }

    /// A session with one assistant row at source seq 2, as the projector
    /// writes it.
    async fn store_with_row(temp: &tempfile::TempDir, key: &SessionKey) -> SessionManager {
        let store = test_store(temp);
        SessionStore::get_or_create(&store, key).await.unwrap();
        SessionStore::append_message(
            &store,
            key,
            crate::gateway::session_store::types::MessageRecord {
                id: crate::session::projection::row_id(&key.to_key_string(), 2),
                role: "assistant".into(),
                content: "hello".into(),
                timestamp: 2,
                metadata: None,
                input_tokens: 0,
                output_tokens: 0,
                tool_call_id: None,
                tool_name: None,
            },
        )
        .await
        .unwrap();
        store
    }

    async fn row_run_id(store: &SessionManager, key: &SessionKey) -> Option<String> {
        SessionStore::get_history(store, key, None)
            .await
            .unwrap()
            .into_iter()
            .find(|m| m.role == "assistant")
            .and_then(|m| m.metadata)
            .and_then(|m| m.get("run_id").and_then(|v| v.as_str()).map(str::to_string))
    }

    async fn tokens(store: &SessionManager, key: &SessionKey) -> (i64, i64) {
        let m = SessionStore::get_metadata(store, key)
            .await
            .unwrap()
            .unwrap();
        (m.input_tokens, m.output_tokens)
    }

    /// Review Focus 5: the stamp and the bill land together, and a replay of
    /// the same meta is `AlreadyStamped` and adds nothing.
    #[tokio::test]
    async fn a_stamp_and_its_bill_land_together_and_a_replay_adds_nothing() {
        let temp = tempdir().unwrap();
        let key = SessionKey::from_key_string("agent:stampbill:main").unwrap();
        let store = store_with_row(&temp, &key).await;
        let meta = serde_json::json!({ "run_id": "r" });
        let bill = stamp_bill(45, 25);
        for (pass, expected) in [
            (1, StampOutcome::Stamped),
            (2, StampOutcome::AlreadyStamped),
        ] {
            assert_eq!(
                SessionStore::stamp_and_bill_in_range(&store, &key, 1, 4, &meta, Some(&bill))
                    .await
                    .unwrap(),
                expected,
                "pass {pass}"
            );
            assert_eq!(tokens(&store, &key).await, (45, 25), "pass {pass}");
        }
        let m = SessionStore::get_metadata(&store, &key)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (m.estimated_cost_usd, m.model.as_deref()),
            (0.12, Some("claude"))
        );
        assert_eq!(row_run_id(&store, &key).await.as_deref(), Some("r"));
    }

    /// F10: a bill the database refuses rolls the stamp back, so the next
    /// replay still finds the row unstamped and bills it.
    #[tokio::test]
    async fn a_refused_bill_leaves_the_row_unstamped_and_the_replay_bills_it() {
        let temp = tempdir().unwrap();
        let key = SessionKey::from_key_string("agent:refusedbill:main").unwrap();
        let store = store_with_row(&temp, &key).await;
        let bus = std::sync::Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
        let mut rx = bus.subscribe_typed();
        let store = store.with_event_bus(bus);
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail_bill BEFORE UPDATE OF input_tokens ON sessions \
                 BEGIN SELECT RAISE(ABORT, 'injected bill failure'); END;",
            )
            .unwrap();
        let meta = serde_json::json!({ "run_id": "r" });
        let bill = stamp_bill(45, 25);
        let result =
            SessionStore::stamp_and_bill_in_range(&store, &key, 1, 4, &meta, Some(&bill)).await;
        assert!(
            matches!(&result, Err(SessionStoreError::DatabaseError(msg)) if msg.contains("injected bill failure")),
            "{result:?}"
        );
        let mut announced = 0;
        while let Ok(frame) = rx.try_recv() {
            if let crate::gateway::events::GatewayEventFrame::SessionUpdated {
                session_key, ..
            } = &frame
            {
                if session_key == &key.to_key_string() {
                    announced += 1;
                }
            }
        }
        assert_eq!(
            announced, 0,
            "a rolled-back bill changed nothing and must not announce usage"
        );
        assert_eq!(
            row_run_id(&store, &key).await,
            None,
            "the stamp rolled back with the bill"
        );
        assert_eq!(tokens(&store, &key).await, (0, 0));

        store
            .conn
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_bill;")
            .unwrap();
        assert_eq!(
            SessionStore::stamp_and_bill_in_range(&store, &key, 1, 4, &meta, Some(&bill))
                .await
                .unwrap(),
            StampOutcome::Stamped
        );
        assert_eq!(tokens(&store, &key).await, (45, 25));
    }

    /// Review Focus 3: a bill for a session with no row changes nothing and is
    /// an `Err` — never a stamp that would then guard a bill that never landed.
    #[tokio::test]
    async fn a_bill_for_a_session_with_no_row_is_refused_and_nothing_is_stamped() {
        let temp = tempdir().unwrap();
        let key = SessionKey::from_key_string("agent:norowbill:main").unwrap();
        let store = store_with_row(&temp, &key).await;
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch(&format!(
                "PRAGMA foreign_keys = OFF; DELETE FROM sessions WHERE key = '{}';",
                key.to_key_string()
            ))
            .unwrap();
        let rows: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1, "precondition: the message row survived the delete");

        let result = SessionStore::stamp_and_bill_in_range(
            &store,
            &key,
            1,
            4,
            &serde_json::json!({ "run_id": "r" }),
            Some(&stamp_bill(45, 25)),
        )
        .await;
        assert!(
            matches!(result, Err(SessionStoreError::NotFound(_))),
            "{result:?}"
        );
        let metadata: Option<String> = store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT metadata FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(metadata, None, "the stamp rolled back");
    }

    /// The sqlite twin of the file backend's
    /// `a_billed_stamp_announces_but_an_already_stamped_replay_does_not`:
    /// exactly one `SessionUpdated` follows a billed stamp, and an
    /// `AlreadyStamped` replay announces nothing.
    #[tokio::test]
    async fn a_billed_stamp_announces_but_an_already_stamped_replay_does_not() {
        let temp = tempdir().unwrap();
        let key = SessionKey::from_key_string("agent:sqlitebillnotify:main").unwrap();
        let store = store_with_row(&temp, &key).await;
        let bus = std::sync::Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
        let mut rx = bus.subscribe_typed();
        let store = store.with_event_bus(bus);
        let meta = serde_json::json!({ "run_id": "r" });
        let bill = stamp_bill(45, 25);

        assert_eq!(
            SessionStore::stamp_and_bill_in_range(&store, &key, 1, 4, &meta, Some(&bill))
                .await
                .unwrap(),
            StampOutcome::Stamped
        );
        let mut announced = 0;
        while let Ok(frame) = rx.try_recv() {
            if let crate::gateway::events::GatewayEventFrame::SessionUpdated {
                session_key, ..
            } = &frame
            {
                if session_key == &key.to_key_string() {
                    announced += 1;
                }
            }
        }
        assert_eq!(
            announced, 1,
            "exactly one SessionUpdated must follow a billed stamp"
        );

        assert_eq!(
            SessionStore::stamp_and_bill_in_range(&store, &key, 1, 4, &meta, Some(&bill))
                .await
                .unwrap(),
            StampOutcome::AlreadyStamped
        );
        let mut announced_on_replay = 0;
        while let Ok(frame) = rx.try_recv() {
            if let crate::gateway::events::GatewayEventFrame::SessionUpdated {
                session_key, ..
            } = &frame
            {
                if session_key == &key.to_key_string() {
                    announced_on_replay += 1;
                }
            }
        }
        assert_eq!(
            announced_on_replay, 0,
            "an AlreadyStamped replay adds nothing and must not announce"
        );
    }

    /// Parity with the file backend: a rename and a delete each reach every
    /// other open window, and a rename of a missing row announces nothing.
    #[tokio::test]
    async fn rename_and_delete_publish_the_frame_clients_subscribe_to() {
        let temp = tempdir().unwrap();
        let key = SessionKey::from_key_string("agent:renamedelete:main").unwrap();
        let missing = SessionKey::from_key_string("agent:renamedelete:gone").unwrap();
        let store = store_with_row(&temp, &key).await;
        let bus = std::sync::Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
        let mut rx = bus.subscribe_typed();
        let store = store.with_event_bus(bus);

        let mut announced = |expected_key: &SessionKey| {
            let mut count = 0;
            while let Ok(frame) = rx.try_recv() {
                if let crate::gateway::events::GatewayEventFrame::SessionUpdated {
                    session_key,
                    ..
                } = &frame
                {
                    assert_eq!(session_key, &expected_key.to_key_string());
                    count += 1;
                }
            }
            count
        };

        SessionStore::set_topic(&store, &key, "Ship notes")
            .await
            .unwrap();
        assert_eq!(announced(&key), 1, "a rename must announce itself once");

        SessionStore::set_topic(&store, &missing, "Nobody")
            .await
            .unwrap();
        assert_eq!(announced(&missing), 0, "renaming no row changed nothing");

        SessionStore::delete_session(&store, &key).await.unwrap();
        assert_eq!(announced(&key), 1, "a delete must announce itself once");
    }
}
