use rusqlite::{params, OptionalExtension};
use tracing::{debug, info};

use super::{SessionIdentityMeta, SessionManager, SessionManagerError, SessionPatch, SessionState};
use crate::gateway::router::SessionKey;
use crate::gateway::session_store::error::SessionStoreError;

/// The session-row half of billing a run: add its tokens and cost, and pin
/// the model it ran on when it names one. Returns the rows changed — 0 means
/// there is no session row to bill, which the caller must not read as done.
/// Shared with the transactional `stamp_and_bill_in_range`, so the two
/// cannot drift on what "billing" adds.
pub(crate) fn add_usage(
    conn: &rusqlite::Connection,
    key_str: &str,
    bill: &crate::gateway::session_store::RunBill,
) -> rusqlite::Result<usize> {
    let total = bill.input_tokens + bill.output_tokens;
    let mut sql = String::from(
        "UPDATE sessions SET input_tokens = input_tokens + ?, output_tokens = output_tokens + ?, total_tokens = total_tokens + ?, estimated_cost_usd = estimated_cost_usd + ?"
    );
    let mut params: Vec<&dyn rusqlite::ToSql> = vec![
        &bill.input_tokens,
        &bill.output_tokens,
        &total,
        &bill.cost_usd,
    ];
    if bill.model.is_some() {
        sql.push_str(", model = ?");
    }
    if bill.model_provider.is_some() {
        sql.push_str(", model_provider = ?");
    }
    let merged_coverage = if let Some(coverage) = &bill.cost_coverage {
        let saved = conn
            .query_row(
                "SELECT usage_cost_coverage FROM sessions WHERE key = ?",
                [key_str],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let mut merged: aleph_protocol::team_usage::UsageCostTotal = saved
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?
            .unwrap_or_default();
        merged.merge(coverage);
        sql.push_str(", usage_cost_coverage = ?");
        Some(
            serde_json::to_string(&merged)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?,
        )
    } else {
        None
    };
    sql.push_str(" WHERE key = ?");
    if let Some(ref m) = bill.model {
        params.push(m);
    }
    if let Some(ref mp) = bill.model_provider {
        params.push(mp);
    }
    if let Some(ref coverage) = merged_coverage {
        params.push(coverage);
    }
    params.push(&key_str);
    conn.execute(&sql, params.as_slice())
}

impl SessionManager {
    /// Stamp the P1 attribution columns onto a row that has neither set.
    ///
    /// The `IS NULL AND IS NULL` guard lives in the statement, so this is safe
    /// to call on any key: a session that already has an owner is left exactly
    /// as it is and the call reports `false`. That is what keeps "session scope
    /// is immutable" true while still letting the legacy-room backfill exist —
    /// it writes only where there is nothing to overwrite.
    pub async fn backfill_attribution(
        &self,
        key: &SessionKey,
        owner_user_id: &str,
        scope_id: &str,
    ) -> Result<bool, SessionManagerError> {
        let key_str = key.to_key_string();
        let owner_user_id = owner_user_id.to_owned();
        let scope_id = scope_id.to_owned();
        self.query_blocking(move |conn| {
            let rows = conn
                .execute(
                    "UPDATE sessions SET owner_user_id = ?2, scope_id = ?3
                 WHERE key = ?1 AND owner_user_id IS NULL AND scope_id IS NULL",
                    params![&key_str, owner_user_id, scope_id],
                )
                .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
            Ok(rows > 0)
        })
        .await
    }

    /// Compact a session by removing old messages
    pub async fn compact_session(&self, key: &SessionKey) -> Result<usize, SessionManagerError> {
        let key_str = key.to_key_string();
        let keep = self.config.compaction_keep as i64;

        self.query_blocking(move |conn| {
        // The rows to drop, named by the SAME ranking that decides which ones
        // are "old": everything past the newest `keep` in reader order.
        //
        // Not a threshold id plus `id < threshold`. That spelling asks the
        // ranking for a boundary and then applies it in a DIFFERENT order —
        // `id` is insert order — so the two agree only while the column is the
        // insert clock. It no longer is (`add_message_full` keeps the
        // producer's stamp), and one out-of-order projection is enough to make
        // "everything older than the boundary row" and "everything inserted
        // before it" name different sets: with rows `(id 1, t 300)`,
        // `(id 2, t 100)`, `(id 3, t 200)` and `keep = 2` the boundary lands on
        // id 2 and `id < 2` deletes id 1 — the NEWEST message in the session,
        // while the oldest survives. Silently, with a success return.
        //
        // Ordered by the seq anchor — the transcript's order
        // (`SessionStore::history_page`). The worked example above is the
        // stamp-vs-recording version of this hazard; the seq-vs-recording
        // version is the same shape with a healed row standing in for the
        // out-of-order stamp, and this DELETE keeps the NEWEST `keep`, so an
        // ordering that puts a healed row last would keep it and drop a
        // genuinely newer message instead.
        //
        // `LIMIT -1` is SQLite's "no limit"; `OFFSET` requires a `LIMIT` beside
        // it. The subquery is correlated to nothing — it re-states the
        // `session_key` predicate — so it is evaluated once.
        let doomed = &format!(
            "SELECT id FROM ( \
                SELECT id, {anchor} AS anchor FROM messages WHERE session_key = ?1 \
             ) ORDER BY anchor DESC, id DESC LIMIT -1 OFFSET ?2",
            anchor = crate::session::projection::TRANSCRIPT_ANCHOR_SQL,
        );

        // Sync FTS5: remove entries before deleting messages
        conn.execute(
            &format!("DELETE FROM messages_fts WHERE rowid IN ({doomed})"),
            params![&key_str, keep],
        )
        .ok();

        let deleted = conn
            .execute(
                &format!("DELETE FROM messages WHERE session_key = ?1 AND id IN ({doomed})"),
                params![&key_str, keep],
            )
            .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

        if deleted == 0 {
            // Nothing was over the keep line. Reporting 0 without bumping
            // `compaction_count` is what the threshold spelling did when it
            // found no boundary row to cut at.
            return Ok(0);
        }

        let new_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE session_key = ?",
                params![&key_str],
                |row| row.get(0),
            )
            .unwrap_or(0);

        conn.execute(
            "UPDATE sessions SET message_count = ?, compaction_count = compaction_count + 1 WHERE key = ?",
            params![new_count, &key_str],
        )
        .ok();

        info!(
            "Compacted session {}: removed {} messages",
            key_str, deleted
        );

        Ok(deleted)
        })
        .await
    }

    /// Close a session: set status=closed, store topic in metadata JSON
    pub async fn close_session(
        &self,
        key: &SessionKey,
        topic: Option<String>,
    ) -> Result<(), SessionManagerError> {
        let key_str = key.to_key_string();
        let agent_id = key.agent_id().to_string();
        let base_key_pattern = key.base_key_pattern();
        let epoch = key.epoch();
        let raw_memory_writer = self.raw_memory_writer.clone();

        let capture = self
            .query_blocking(move |conn| {
                // Check current state - can't close if already stopped
                let current_state: Option<String> = conn
                    .query_row(
                        "SELECT state FROM sessions WHERE key = ?",
                        params![&key_str],
                        |row| row.get(0),
                    )
                    .ok();

                if current_state.as_deref() == Some("stopped") {
                    return Ok(None);
                }

                // Spec 1 G3-A: capture the conversation tail for end-of-session digest extraction.
                let capture = match raw_memory_writer {
                    Some(writer) => {
                        let session_id = key_str.clone();
                        let tail = Self::read_recent_messages(conn, &key_str, 64).unwrap_or_default();
                        // Review fix: the session-end reflector (spawned inside
                        // `emit_session_end_raw`) needs this session's P1 scope columns
                        // to write OPEN_LOOPS.md through the same composed id the
                        // curated-envelope reader resolves — the ambient task-local
                        // scope is not reliably live on this session-close path, so
                        // derive it from the persisted row instead (a `.ok()` miss on a
                        // legacy/pre-P1 row degrades to `(None, None)`, the pre-P1
                        // unscoped behaviour).
                        let (owner_user_id, scope_id): (Option<String>, Option<String>) = conn
                            .query_row(
                                "SELECT owner_user_id, scope_id FROM sessions WHERE key = ?",
                                params![&key_str],
                                |row| Ok((row.get(0)?, row.get(1)?)),
                            )
                            .unwrap_or((None, None));
                        Some((
                            writer,
                            crate::memory::store::raw_memory::RawMemory::new(
                                tail,
                                crate::memory::store::raw_memory::RawMemorySource::SessionEnd {
                                    reason: crate::memory::store::raw_memory::SessionEndReason::Disconnect,
                                },
                            )
                            .with_agent(agent_id)
                            .with_session(session_id),
                            crate::scope::ScopeAttribution::from_persisted(
                                owner_user_id.as_deref(),
                                scope_id.as_deref(),
                            ),
                        ))
                    }
                    None => None,
                };

                let existing_json: Option<String> = conn
                    .query_row(
                        "SELECT metadata FROM sessions WHERE key = ?",
                        params![&key_str],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?
                    .flatten();

                let (mut identity_meta, hidden) = SessionIdentityMeta::for_update(existing_json.as_deref())?;
                identity_meta
                    .custom
                    .insert("status".to_string(), serde_json::json!("closed"));
                if let Some(t) = topic {
                    identity_meta
                        .custom
                        .insert("topic".to_string(), serde_json::json!(t));
                }

                let switched = crate::memory::project_scope::history::switched(Some(&identity_meta));
                let meta_json = identity_meta
                    .into_updated_json(hidden)
                    .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

                conn.execute(
                    "UPDATE sessions SET metadata = ?, state = 'stopped' WHERE key = ?",
                    params![&meta_json, &key_str],
                )
                .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

                // The scratchpad binding table is process-global and mirrored
                // write-through to disk on every scratchpad tool call, but nothing
                // ever pruned it: a binding left by an epoch that has since been
                // superseded can never be addressed again, yet is rewritten forever.
                // Closing epoch N is the moment epochs < N are known to be dead.
                Ok(Some((capture, switched)))
            })
            .await?;

        let Some((capture, switched)) = capture else {
            return Ok(());
        };
        crate::builtin_tools::scratchpad_registry::clear_superseded_epochs(
            &base_key_pattern,
            epoch,
        )
        .await;
        if let Some((writer, raw, scope)) = capture {
            self.capture_session_end(writer, raw, scope, true, switched)
                .await;
        }
        Ok(())
    }

    /// Set the topic for a session without closing it.
    /// Used by async topic generation on first message.
    pub async fn set_topic(
        &self,
        key: &SessionKey,
        topic: &str,
    ) -> Result<(), SessionManagerError> {
        let key_str = key.to_key_string();
        let topic = topic.to_string();
        let update_key = key_str.clone();

        let updated = self
            .query_blocking(move |conn| {
                let key_str = update_key;
                // Get existing metadata
                let existing_json: Option<String> = conn
                    .query_row(
                        "SELECT metadata FROM sessions WHERE key = ?",
                        params![&key_str],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?
                    .flatten();

                let (mut identity_meta, hidden) =
                    SessionIdentityMeta::for_update(existing_json.as_deref())?;
                identity_meta
                    .custom
                    .insert("topic".to_string(), serde_json::json!(topic));

                let meta_json = identity_meta
                    .into_updated_json(hidden)
                    .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

                conn.execute(
                    "UPDATE sessions SET metadata = ? WHERE key = ?",
                    params![&meta_json, &key_str],
                )
                .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))
            })
            .await?;

        // The topic is the title every open surface shows; a second window
        // only learns of a rename through this frame.
        if updated > 0 {
            self.emit_session_updated(&key_str);
        }
        Ok(())
    }

    /// Keep the read and write in a single transaction for both versioned
    /// changes and legacy hints. Returning `None` leaves the row untouched.
    pub(crate) async fn update_directory_metadata<T: Send + 'static>(
        &self,
        key: &SessionKey,
        change: impl FnOnce(&mut SessionIdentityMeta) -> Result<Option<T>, SessionStoreError>
            + Send
            + 'static,
    ) -> Result<Option<T>, SessionStoreError> {
        let key = key.to_key_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let db_error = |e: rusqlite::Error| SessionStoreError::DatabaseError(e.to_string());
            let mut conn = conn
                .lock()
                .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(db_error)?;
            let json: Option<String> = tx
                .query_row(
                    "SELECT metadata FROM sessions WHERE key = ?",
                    [&key],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db_error)?
                .ok_or_else(|| SessionStoreError::NotFound(key.clone()))?;
            // Never turn a malformed identity into an owner or resurrect revision zero.
            let mut identity = json
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?
                .unwrap_or_default();
            let Some(result) = change(&mut identity)? else {
                return Ok(None);
            };
            let encoded = identity
                .to_json_string()
                .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?;
            tx.execute(
                "UPDATE sessions SET metadata = ? WHERE key = ?",
                params![encoded, key],
            )
            .map_err(db_error)?;
            tx.commit().map_err(db_error)?;
            Ok(Some(result))
        })
        .await
        .map_err(|e| SessionStoreError::DatabaseError(format!("SQLite task failed: {e}")))?
    }

    /// Legacy display hint. Versioned selections and resets always take precedence.
    pub async fn set_project_root(
        &self,
        key: &SessionKey,
        project_root: Option<&str>,
    ) -> Result<(), SessionManagerError> {
        let project_root = project_root.map(str::to_owned);
        match self
            .update_directory_metadata(key, move |identity| {
                Ok(crate::gateway::session_store::directory::set_legacy_hint(
                    identity,
                    project_root.as_deref(),
                )
                .then_some(()))
            })
            .await
        {
            Ok(_) | Err(SessionStoreError::NotFound(_)) => Ok(()),
            Err(error) => Err(SessionManagerError::DatabaseError(error.to_string())),
        }
    }

    /// Record the originating channel of a session onto its identity metadata.
    ///
    /// Idempotent: only writes when the current `source_channel` is unset (empty
    /// or the `"unknown"` sentinel), so a session's real origin is never clobbered
    /// by a later continuation from a different surface. Called once on the first
    /// message of a session (see `execution_engine::execute`). Surfaced through
    /// `sessions.list` (`SessionListRow.channel`) and `SessionChangedEvent.channel`
    /// via `SessionMetadata::origin_channel`.
    pub async fn set_source_channel(
        &self,
        key: &SessionKey,
        channel: &str,
        conversation: Option<&str>,
    ) -> Result<(), SessionManagerError> {
        let channel = channel.trim();
        if channel.is_empty() || channel == "unknown" {
            return Ok(());
        }
        let key_str = key.to_key_string();
        let channel = channel.to_string();
        let conversation = conversation
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_string);

        self.query_blocking(move |conn| {
            let existing_json: Option<String> = conn
                .query_row(
                    "SELECT metadata FROM sessions WHERE key = ?",
                    params![&key_str],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?
                .flatten();

            let (mut identity_meta, hidden) =
                SessionIdentityMeta::for_update(existing_json.as_deref())?;
            let current = identity_meta.source_channel.trim();
            // Never clobber an already-recorded real origin.
            if !current.is_empty() && current != "unknown" {
                return Ok(());
            }
            identity_meta.source_channel = channel.clone();
            // Capture the origin conversation id (e.g. Telegram chat id) so a later
            // cross-surface continuation (sub-gap (b)) can fan the final reply back
            // to the originating channel.
            if let Some(ref conv) = conversation {
                identity_meta.custom.insert(
                    crate::gateway::session_store::types::ORIGIN_CONVERSATION_KEY.to_string(),
                    serde_json::json!(conv),
                );
            }

            let meta_json = identity_meta
                .into_updated_json(hidden)
                .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

            conn.execute(
                "UPDATE sessions SET metadata = ? WHERE key = ?",
                params![&meta_json, &key_str],
            )
            .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

            Ok(())
        })
        .await
    }

    /// Trait-facing alias used by the `SessionStore` impl (the inherent method
    /// name is kept distinct from the trait method to avoid recursive
    /// trait-method resolution inside the impl).
    pub async fn stamp_source_channel(
        &self,
        key: &SessionKey,
        channel: &str,
        conversation: Option<&str>,
    ) -> Result<(), SessionManagerError> {
        self.set_source_channel(key, channel, conversation).await
    }

    /// Set session lifecycle state
    pub async fn set_state(
        &self,
        key: &SessionKey,
        state: SessionState,
    ) -> Result<(), SessionManagerError> {
        let key_str = key.to_key_string();
        let old_state = self.get_state(key).await.ok();
        let new_state = state.to_string();
        let db_key = key_str.clone();

        self.query_blocking(move |conn| {
            conn.execute(
                "UPDATE sessions SET state = ? WHERE key = ?",
                params![new_state, &db_key],
            )
            .map_err(|e| SessionManagerError::DatabaseError(format!("Set state failed: {e}")))?;

            Ok(())
        })
        .await?;

        debug!("Session {} transitioned to {}", key_str, state);
        self.emit_session_lifecycle_changed(&key_str, old_state.as_ref(), &state.to_string(), None);
        self.emit_session_updated(&key_str);
        Ok(())
    }

    /// Patch session metadata (label, status, model, `model_provider`, metadata JSON)
    pub async fn patch_session(
        &self,
        key: &SessionKey,
        patch: &SessionPatch,
    ) -> Result<bool, SessionManagerError> {
        if patch.touches_identity_or_directory() || patch.touches_model_pin() {
            return Ok(false);
        }

        let key_str = key.to_key_string();
        let db_key = key_str.clone();
        let patch = patch.clone();

        let updated = self
            .query_blocking(move |conn| {
                let existing_json: Option<String> = conn
                    .query_row(
                        "SELECT metadata FROM sessions WHERE key = ?",
                        params![&db_key],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?
                    .flatten();

                let (mut identity_meta, hidden) =
                    SessionIdentityMeta::for_update(existing_json.as_deref())?;

                if let Some(status) = &patch.status {
                    identity_meta
                        .custom
                        .insert("status".to_string(), serde_json::json!(status));
                }
                if let Some(extra) = &patch.metadata {
                    if let Some(extra_obj) = extra.as_object() {
                        for (k, v) in extra_obj {
                            identity_meta.custom.insert(k.clone(), v.clone());
                        }
                        crate::gateway::session_store::thinking::record_patch(
                            &mut identity_meta,
                            extra_obj,
                        );
                    }
                }

                let meta_json = identity_meta
                    .into_updated_json(hidden)
                    .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

                let mut sql = String::from("UPDATE sessions SET metadata = ?");
                let mut sql_params: Vec<&dyn rusqlite::ToSql> = vec![&meta_json];

                if let Some(label) = &patch.label {
                    sql.push_str(", label = ?");
                    sql_params.push(label);
                }
                if let Some(model) = &patch.model {
                    sql.push_str(", model = ?");
                    sql_params.push(model);
                }
                if let Some(provider) = &patch.model_provider {
                    sql.push_str(", model_provider = ?");
                    sql_params.push(provider);
                }

                sql.push_str(" WHERE key = ?");
                sql_params.push(&db_key as &dyn rusqlite::ToSql);

                let updated = conn.execute(&sql, sql_params.as_slice()).map_err(|e| {
                    SessionManagerError::DatabaseError(format!("Patch failed: {e}"))
                })?;

                Ok(updated)
            })
            .await?;

        self.emit_session_updated(&key_str);
        Ok(updated > 0)
    }

    /// Patch a model pin only when its durable generation is older than the
    /// incoming one. The read, generation comparison, merge, and update all
    /// stay under the same connection mutex so spawned sink tasks cannot
    /// reorder durable model state.
    pub async fn patch_session_if_model_pin_generation_newer(
        &self,
        key: &SessionKey,
        patch: &SessionPatch,
        generation: u64,
    ) -> Result<bool, SessionManagerError> {
        if patch.touches_identity_or_directory() {
            return Ok(false);
        }
        let key_str = key.to_key_string();
        let db_key = key_str.clone();
        let patch = patch.clone();

        let updated = self
            .query_blocking(move |conn| {
                let existing_json: Option<String> = conn
                    .query_row(
                        "SELECT metadata FROM sessions WHERE key = ?",
                        params![&db_key],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?
                    .flatten();

                let mut identity_meta = if existing_json
                    .as_deref()
                    .is_some_and(|json| !json.trim().is_empty())
                    && existing_json.as_deref().is_some_and(|json| {
                        serde_json::from_str::<SessionIdentityMeta>(json).is_err()
                    }) {
                    return Ok(0);
                } else {
                    SessionIdentityMeta::from_json_str(existing_json.as_deref())
                };
                let generation_key =
                    crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY;
                if let Some(value) = identity_meta.custom.get(generation_key) {
                    let durable_generation = value
                        .as_str()
                        .and_then(|value| value.parse::<u64>().ok())
                        .or_else(|| value.as_u64());
                    let Some(durable_generation) = durable_generation else {
                        return Ok(0);
                    };
                    if generation <= durable_generation {
                        return Ok(0);
                    }
                }
                if let Some(extra) = &patch.metadata {
                    if let Some(extra_obj) = extra.as_object() {
                        for (k, v) in extra_obj {
                            identity_meta.custom.insert(k.clone(), v.clone());
                        }
                    }
                }
                identity_meta.custom.insert(
                    generation_key.to_string(),
                    serde_json::Value::String(generation.to_string()),
                );

                let meta_json = identity_meta
                    .to_json_string()
                    .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

                let mut sql = String::from("UPDATE sessions SET metadata = ?");
                let mut sql_params: Vec<&dyn rusqlite::ToSql> = vec![&meta_json];

                if let Some(label) = &patch.label {
                    sql.push_str(", label = ?");
                    sql_params.push(label);
                }
                if let Some(model) = &patch.model {
                    sql.push_str(", model = ?");
                    sql_params.push(model);
                }
                if let Some(provider) = &patch.model_provider {
                    sql.push_str(", model_provider = ?");
                    sql_params.push(provider);
                }

                sql.push_str(" WHERE key = ?");
                sql_params.push(&db_key as &dyn rusqlite::ToSql);

                let updated = conn.execute(&sql, sql_params.as_slice()).map_err(|e| {
                    SessionManagerError::DatabaseError(format!("Patch failed: {e}"))
                })?;

                Ok(updated)
            })
            .await?;

        if updated > 0 {
            self.emit_session_updated(&key_str);
        }
        Ok(updated > 0)
    }

    /// Publish `session_updated` after a bill landed outside this module
    /// (`stamp_and_bill_in_range` lives on the store trait impl, which cannot
    /// reach `emit_session_updated`).
    pub(crate) fn notify_usage_updated(&self, key_str: &str) {
        self.emit_session_updated(key_str);
    }

    /// Transition session to idle state (after running completes)
    pub async fn set_idle(&self, key: &SessionKey) -> Result<(), SessionManagerError> {
        self.set_state(key, SessionState::Idle).await
    }

    /// Test-only seed path: writes a `RunBill` directly to the session row,
    /// bypassing `stamp_and_bill_in_range`. Used by tests that need a
    /// non-zero `get_total_tokens` / `estimated_cost_usd` without standing up
    /// a full message run. Production callers go through the stamp path; this
    /// helper is `#[cfg(test)]` and therefore invisible to release builds.
    #[cfg(test)]
    pub(crate) async fn seed_bill_for_test(
        &self,
        key: &SessionKey,
        input_tokens: i64,
        output_tokens: i64,
        cost_usd: f64,
        model: Option<&str>,
        model_provider: Option<&str>,
    ) -> Result<(), SessionManagerError> {
        let key_str = key.to_key_string();
        let bill = crate::gateway::session_store::RunBill {
            input_tokens,
            output_tokens,
            cost_usd,
            cost_coverage: None,
            model: model.map(str::to_string),
            model_provider: model_provider.map(str::to_string),
        };

        let key_for_db = key_str.clone();
        self.query_blocking(move |conn| {
            add_usage(conn, &key_for_db, &bill).map_err(|e| {
                SessionManagerError::DatabaseError(format!("Usage update failed: {e}"))
            })?;

            Ok(())
        })
        .await?;

        self.emit_session_updated(&key_str);
        Ok(())
    }
}
