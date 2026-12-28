use rusqlite::{params, OptionalExtension};
use tracing::debug;

use super::{
    map_session_metadata, SessionManager, SessionManagerError, SessionMetadata, SessionState,
    SESSION_COLUMNS,
};
use crate::gateway::router::SessionKey;
use crate::gateway::session_store::types::{
    HistoryPage, HistoryRead, MessageRecord, ScrollbackRead,
};

/// One row for [`SessionManager::add_message_full`] to insert.
///
/// A struct rather than the nine positional parameters it replaces. Three pairs
/// of neighbours there had the same type and entirely different meanings —
/// `input_tokens`/`output_tokens`, `tool_call_id`/`tool_name`, and (once the
/// message's own instant joined them) `source_seq`/`occurred_at`, both
/// `Option<i64>`. Positionally those are silently swappable: a contract with no
/// compiler behind it, which is the shape §10 of CLAUDE.md names for `from_row`
/// and its `SELECT`s. Naming them also retired the `too_many_arguments` waiver.
///
/// Deliberately no `Default` and no `blank()` constructor. Both callers spell
/// every field, so adding one here is a compile error at each of them — which
/// is the same property `add_message_full`'s exhaustive destructure gives on
/// the reading side. A `..NewMessage::blank()` shorthand (this had one for an
/// hour) hands the new field a silent zero at every construction site instead,
/// which is exactly the failure the struct replaced positional arguments to
/// avoid.
pub(crate) struct NewMessage<'a> {
    pub notice_id: Option<String>,
    pub role: &'a str,
    pub content: &'a str,
    pub metadata: Option<&'a str>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub tool_call_id: Option<&'a str>,
    pub tool_name: Option<&'a str>,
    /// The `session_events` seq this row was projected from, so a rewind can
    /// delete exactly the rows whose source events it retired. `None` for rows
    /// that are not event-sourced.
    pub source_seq: Option<i64>,
    /// When the message HAPPENED, in the producer's own (ambiguous) unit — see
    /// [`MessageRecord::timestamp`]. `None` when the caller has no record to
    /// speak for; `add_message_full` then stamps the row with the insert, which
    /// is what every row got before this field existed.
    ///
    /// [`MessageRecord::timestamp`]: crate::gateway::session_store::types::MessageRecord::timestamp
    pub occurred_at: Option<i64>,
}

impl SessionManager {
    /// Get or create a session
    pub async fn get_or_create(
        &self,
        key: &SessionKey,
    ) -> Result<SessionMetadata, SessionManagerError> {
        let key_str = key.to_key_string();
        let agent_id = key.agent_id().to_string();
        let session_type = super::session_type_str(key);
        let now = chrono::Utc::now().timestamp();
        let attribution = crate::scope::current_scope();

        self.query_blocking(move |conn| {
        // Try to get existing session
        let existing: Option<SessionMetadata> = conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE key = ?"),
                params![&key_str],
                map_session_metadata,
            )
            .ok();

        if let Some(mut meta) = existing {
            // **Audit fix**: explicitly handle the stopped/closed terminal
            // states. The previous code's fallback ("state was not 'created' or
            // 'idle'; just bump last_active_at") ran a bare UPDATE on any
            // non-Active session, including a row that an operator had put
            // into `state='stopped'`. The DB kept `state='stopped'` while the
            // caller saw `meta.state` as `Some(SessionState::Active)` (set by the
            // earlier successful transition OR inferred from last_active_at),
            // and inbound routing continued to treat the session as live. The
            // contract for a stopped session must be explicit: refuse a silent
            // resume; require an explicit reopen.
            if let Some(SessionState::Stopped) = meta.state {
                return Err(SessionManagerError::SessionStopped(meta.key.clone()));
            }

            // Transition Created or Idle -> Active
            let state_update = conn.execute(
                "UPDATE sessions SET last_active_at = ?, state = 'active' WHERE key = ? AND state IN ('created', 'idle')",
                params![now, &key_str],
            );
            if state_update.is_ok_and(|n| n == 0) {
                // State was not 'created' or 'idle' (e.g., already 'active' or 'running')
                // Just update last_active_at
                conn.execute(
                    "UPDATE sessions SET last_active_at = ? WHERE key = ?",
                    params![now, &key_str],
                )
                .ok();
            } else {
                // State was updated to 'active' - reflect this in returned metadata
                meta.state = Some(SessionState::Active);
            }

            return Ok(meta);
        }

        // Create new session
        let meta = SessionMetadata {
            key: key_str,
            agent_id,
            session_type,
            created_at: now,
            last_active_at: now,
            message_count: 0,
            total_tokens: 0,
            state: Some(SessionState::Created),
            topic: None,
            status: None,
            identity_meta: None,
            label: None,
            input_tokens: 0,
            output_tokens: 0,
            model: None,
            model_provider: None,
            parent_session_key: None,
            compaction_count: 0,
            // Task-local scope must be captured before entering the blocking pool.
            scope_id: attribution.as_ref().map(|attr| attr.scope.render()),
            owner_user_id: attribution.map(|attr| attr.owner_user_id),
            ..Default::default()
        };

        conn.execute(
            "INSERT INTO sessions (key, agent_id, session_type, created_at, last_active_at, state, owner_user_id, scope_id)
             VALUES (?, ?, ?, ?, ?, 'created', ?, ?)",
            params![
                &meta.key,
                &meta.agent_id,
                &meta.session_type,
                now,
                now,
                &meta.owner_user_id,
                &meta.scope_id
            ],
        )
        .map_err(|e| SessionManagerError::DatabaseError(format!("Insert failed: {e}")))?;

        debug!("Created session: {}", meta.key);

        Ok(meta)
        })
        .await
    }

    /// Add a message to a session.
    ///
    /// (There was an `add_message_with_meta` between this and `add_message_full`.
    /// It was `#[deprecated]`, its only caller was this function, and that caller
    /// passed `None` for every one of its five extra parameters — including the
    /// `model` / `model_provider` pair that `add_message_full` no longer takes.)
    pub async fn add_message(
        &self,
        key: &SessionKey,
        role: &str,
        content: &str,
    ) -> Result<i64, SessionManagerError> {
        self.add_message_full(
            key,
            NewMessage {
                notice_id: None,
                role,
                content,
                metadata: None,
                input_tokens: 0,
                output_tokens: 0,
                tool_call_id: None,
                tool_name: None,
                source_seq: None,
                // No record behind this call, so nothing to say about when the
                // message happened; `add_message_full` stamps it with the
                // insert.
                occurred_at: None,
            },
        )
        .await
        .map(|(id, _)| id)
    }

    /// Full insert — includes the two tool-tracking columns added in Task 1 and
    /// the `source_seq` back-reference to the `session_events` event this row
    /// was projected from (`None` for rows that are not event-sourced). The
    /// sqlite `append_message` trait impl forwards the real values from the
    /// `MessageRecord` so tool cards survive a Panel reload and `chat.rewind`
    /// can delete exactly the rows whose source events it retired.
    pub(crate) async fn add_message_full(
        &self,
        key: &SessionKey,
        msg: NewMessage<'_>,
    ) -> Result<(i64, bool), SessionManagerError> {
        // Exhaustive destructuring: a field added to `NewMessage` is a compile
        // error here rather than a value that silently never reaches the INSERT.
        let NewMessage {
            notice_id,
            role,
            content,
            metadata,
            input_tokens,
            output_tokens,
            tool_call_id,
            tool_name,
            source_seq,
            occurred_at,
        } = msg;

        let key_str = key.to_key_string();

        // When the message HAPPENED. ONE resolution, two projections: the row's
        // own stamp (`at_ms`, milliseconds) and the session's activity clock
        // (`now`, seconds). Two `Utc::now()` calls would be two instants, and
        // the pair would then disagree by whatever ran between them.
        //
        // `timestamp` used to be the insert clock for EVERY row: `append_message`
        // handed over the producer's stamp and this insert dropped it on the
        // floor, so a SQLite install recorded when the row was WRITTEN rather
        // than when the message occurred — and the file backend, which preserves
        // the producer's stamp, disagreed with SQLite about the same
        // conversation. Live turns hid it (the two instants differ by
        // milliseconds); any path that projects an event later — a reconciler, a
        // backfill, an import — did not.
        //
        // What counts as "the producer did not say when" is decided by
        // `producer_instant`, not here: the file backend asks the same question
        // of the same record and the two used to answer it differently. The
        // fallback is the OLD behaviour, narrowed, not a new guess — every row
        // that reaches it got the insert clock before as well, so this only ever
        // REMOVES rows from that set.
        //
        // Stored already normalized to milliseconds rather than verbatim: this
        // backend then keeps writing ONE unit going forward. Readers cope
        // either way (`stamp_millis` / `stamp_millis_sql`), but a column that
        // acquires a third mixture is a column every future query has to
        // remember about.
        let at = crate::gateway::session_store::types::producer_instant(occurred_at)
            .unwrap_or_else(chrono::Utc::now);
        let at_ms = at.timestamp_millis();

        // `sessions.last_active_at`, in seconds: the session's activity clock,
        // read by the list's recency ordering, by the `updated_at` a client
        // renders, and by the two idle sweeps that DELETE (`cleanup_expired`,
        // `reap_task_sessions`). It answers "when did the newest thing in this
        // conversation happen", so it follows the MESSAGE, not the insert —
        // which is what the file backend has always done here. Stamping
        // `Utc::now()` instead re-dated an imported or backfilled conversation
        // to the moment it was re-read: it jumped to the head of the session
        // list on one backend and stayed in its own past on the other.
        let now = at.timestamp();

        let role = role.to_owned();
        let content = content.to_owned();
        let metadata = metadata.map(str::to_owned);
        let tool_call_id = tool_call_id.map(str::to_owned);
        let tool_name = tool_name.map(str::to_owned);
        let max_messages = self.config.max_messages;
        let insert_key = key_str.clone();
        let (message_id, needs_compaction, inserted) = self
            .query_blocking(move |conn| {
                let key_str = insert_key;

                // **Audit fix**: the message INSERT, FTS sync and the
                // `message_count = message_count + 1` UPDATE previously ran as
                // separate statements with no transaction — a crash between them
                // left `message_count` one behind reality (the value
                // `sessions.list` returns to the Panel). The trio now commits or
                // rolls back together. The FTS insert stays best-effort INSIDE
                // the transaction: a failed FTS write is swallowed (`.ok()`) so
                // search degrades without rolling back the message row — the
                // same tolerance the pre-transaction code had.
                // Acquire the write lock before the source_seq lookup. Upgrading
                // a WAL read transaction can return SQLITE_BUSY without waiting.
                let tx = conn
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(|e| {
                        SessionManagerError::DatabaseError(format!("Begin tx failed: {e}"))
                    })?;

                if let Some(notice) = notice_id {
                    // The receipt and message must roll back together on any insert error.
                    let changed = tx
                        .execute(
                            "INSERT INTO session_notice_receipts(session_key,notice_id)
                         VALUES(?1,?2) ON CONFLICT DO NOTHING",
                            params![key_str, notice],
                        )
                        .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
                    if changed == 0 {
                        return Ok((0, false, false));
                    }
                    // Adopt a message persisted before receipts were introduced.
                    let already_written: bool = tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM messages WHERE session_key=?1
                         AND json_valid(metadata) AND json_extract(metadata,'$.notice_id')=?2)",
                            params![key_str, notice],
                            |row| row.get(0),
                        )
                        .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
                    if already_written {
                        tx.commit()
                            .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
                        return Ok((0, false, false));
                    }
                }
                if let Some(seq) = source_seq {
                    if let Some(id) = tx
                        .query_row(
                            "SELECT id FROM messages WHERE session_key = ?1 AND source_seq = ?2",
                            params![&key_str, seq],
                            |row| row.get::<_, i64>(0),
                        )
                        .optional()
                        .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?
                    {
                        return Ok((id, false, false));
                    }
                }

                // Insert message
                tx.execute(
                    "INSERT INTO messages (session_key, role, content, timestamp, metadata, \
                 input_tokens, output_tokens, tool_call_id, tool_name, source_seq) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![
                        &key_str,
                        role,
                        content,
                        at_ms,
                        metadata,
                        input_tokens,
                        output_tokens,
                        tool_call_id,
                        tool_name,
                        source_seq
                    ],
                )
                .map_err(|e| {
                    SessionManagerError::DatabaseError(format!("Insert message failed: {e}"))
                })?;

                let message_id = tx.last_insert_rowid();

                // Sync FTS5 index (non-fatal — search degrades gracefully)
                tx.execute(
                    "INSERT INTO messages_fts(rowid, content) VALUES (?, ?)",
                    params![message_id, content],
                )
                .ok();

                // Only transition to Running if current state allows it
                let valid_transition: bool = tx
                    .query_row(
                        "SELECT state FROM sessions WHERE key = ?",
                        params![&key_str],
                        |row| {
                            let state_str: Option<String> = row.get(0)?;
                            Ok(state_str.is_none_or(|s| s != "stopped" && s != "error"))
                        },
                    )
                    .unwrap_or(true);

                let derived_title: Option<String> = if role == "user" {
                    tx.query_row(
                        "SELECT derived_title FROM sessions WHERE key = ?",
                        params![&key_str],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .ok()
                    .flatten()
                    .or_else(|| {
                        let title = content.trim();
                        let title = if title.chars().count() > 60 {
                            title.chars().take(60).collect::<String>() + "..."
                        } else {
                            title.to_string()
                        };
                        if title.is_empty() {
                            None
                        } else {
                            Some(title)
                        }
                    })
                } else {
                    None
                };

                // Deliberately NOT accumulating this row's tokens onto
                // `sessions.input_tokens` / `output_tokens` / `total_tokens`. This
                // used to, and it was invisible only because every row's tokens were
                // 0 (the projector's feeder event was never emitted). Now that the
                // rows carry real per-call tokens, adding them here as well as in
                // the run's bill — landed once per run, when the run's
                // `AssistantRunMeta` lands, by `stamp_and_bill_in_range`'s fold of
                // that run's `AssistantMessage.usage` (`session::usage_fold`) —
                // would bill the session twice for the same tokens. One writer,
                // one fold.
                // The same preview the FILE backend keeps in
                // `FileSessionStore::append_message` — same 120-char cap, same
                // char-boundary-safe truncation. This column had no writer at all
                // on the SQLite side while two readers surfaced it, so the two
                // backends answered differently about the same conversation.
                let preview = {
                    let trimmed = content.trim();
                    if trimmed.chars().count() > 120 {
                        trimmed.chars().take(120).collect::<String>() + "..."
                    } else {
                        trimmed.to_string()
                    }
                };

                let mut session_update_sql = String::from(
                    "UPDATE sessions SET last_active_at = ?, message_count = message_count + 1, \
                 last_message_preview = ?",
                );
                if valid_transition {
                    session_update_sql.push_str(", state = 'running'");
                }
                if derived_title.is_some() {
                    session_update_sql.push_str(", derived_title = ?");
                }
                session_update_sql.push_str(" WHERE key = ?");

                let mut params: Vec<&dyn rusqlite::ToSql> = vec![&now, &preview];
                if let Some(ref dt) = derived_title {
                    params.push(dt);
                }
                params.push(&key_str);
                tx.execute(&session_update_sql, params.as_slice())
                    .map_err(|e| {
                        SessionManagerError::DatabaseError(format!("Update session failed: {e}"))
                    })?;

                tx.commit().map_err(|e| {
                    SessionManagerError::DatabaseError(format!("Commit failed: {e}"))
                })?;

                // Check if compaction needed
                let count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM messages WHERE session_key = ?",
                        params![&key_str],
                        |row| row.get(0),
                    )
                    .unwrap_or(0);

                Ok((message_id, count as usize > max_messages, true))
            })
            .await?; // Lock released before compaction and notification.

        if needs_compaction {
            self.compact_session(key).await?;
        }

        if inserted {
            self.emit_session_updated(&key_str);
        }

        Ok((message_id, inserted))
    }

    /// Get session history
    /// The SQL spelling of [`stamp_millis`] — `messages.timestamp` normalized to
    /// milliseconds, for the `before` cursor.
    ///
    /// Built from [`SECONDS_MILLIS_BOUNDARY`] rather than repeating the literal:
    /// a second copy of that number is a second definition of the rule, which is
    /// the failure the constant's own doc was written to prevent. The Rust and
    /// SQL forms are held to each other by
    /// `stamp_millis_tests::the_sql_and_rust_spellings_agree`, which evaluates
    /// both over the same values in a real connection — the only check that can
    /// see them drift, since neither is expressible in terms of the other.
    ///
    /// Nothing RANKS by this any more. The transcript's order is `id` — see
    /// [`SessionStore::history_page`]'s doc for why, and
    /// `no_message_query_orders_by_the_stamp` for the guard. What survives is
    /// the one place the stamp is genuinely the subject: the `before` cursor
    /// arrives as an instant and has to be compared against a column holding
    /// two units, and the raw comparison ranks every millisecond row above
    /// every seconds row — which is what answered `{count: 0}` for the largest
    /// sessions on a real install.
    ///
    /// [`SessionStore::history_page`]: crate::gateway::session_store::SessionStore::history_page
    ///
    /// [`stamp_millis`]: crate::gateway::session_store::types::stamp_millis
    /// [`SECONDS_MILLIS_BOUNDARY`]: crate::gateway::session_store::types::SECONDS_MILLIS_BOUNDARY
    pub(crate) fn stamp_millis_sql() -> String {
        let boundary = crate::gateway::session_store::types::SECONDS_MILLIS_BOUNDARY;
        format!("(CASE WHEN abs(timestamp) >= {boundary} THEN timestamp ELSE timestamp * 1000 END)")
    }

    const HISTORY_COLUMNS: &str = "id, role, content, timestamp, metadata, input_tokens, \
                                   output_tokens, tool_call_id, tool_name, source_seq";

    /// The SELECT behind legacy windowed reads of `messages`.
    ///
    /// One builder rather than a copy per entry point. `get_history` and the
    /// cursor path were near-identical and had already drifted: the cursor
    /// compared the RAW column while the plain path ranked through
    /// [`stamp_millis_sql`], which is why `chat.history?before=…` answered
    /// `{count: 0}` for the largest sessions on a real install.
    ///
    /// Rows come back in the order the conversation happened — the source
    /// event's seq, with unprojected rows anchored to the neighbour they were
    /// inserted after ([`crate::session::projection::TRANSCRIPT_ANCHOR_SQL`],
    /// whose Rust twin the file backend runs on the same rows). Only the
    /// cursor touches the stamp.
    ///
    /// This used to be `ORDER BY id` — insert order — and said so, claiming it
    /// was "the transcript's order on both backends". That held only while the
    /// projector appended above the newest seq it had written. It now heals
    /// holes BELOW that, so insert order puts a message recovered from a crash
    /// at the bottom of the conversation instead of back where it was said.
    ///
    /// [`SessionStore::history_page`]: crate::gateway::session_store::SessionStore::history_page
    /// [`stamp_millis_sql`]: Self::stamp_millis_sql
    fn history_sql(limit: Option<usize>, cursored: bool) -> String {
        let cols = Self::HISTORY_COLUMNS;
        let anchor = crate::session::projection::TRANSCRIPT_ANCHOR_SQL;
        // The cursor is a PREDICATE on the stamp, so it goes through the
        // normalizer; the ORDER is the anchor, and the two are not the same
        // expression. `before` names an instant and the column holds two units,
        // so a raw comparison there would rank every millisecond row above
        // every seconds row regardless of when either happened.
        //
        // The cursor is applied in the SAME subquery the window runs over, and
        // that is safe in one direction only: `before` drops NEWER rows, and an
        // anchor only ever looks at OLDER ones. A cursor that dropped older
        // rows would silently re-anchor whatever followed them.
        let cursor = if cursored {
            format!(" AND {stamp} < ?", stamp = Self::stamp_millis_sql())
        } else {
            String::new()
        };
        match limit {
            // Take the most-recent `n` in the SAME order they will be shown in
            // (inner DESC), then re-sort ASC for chronological display. Both
            // halves order by the anchor: taking the trailing N by insert order
            // and then re-sorting would return a different SET, not just a
            // different arrangement.
            Some(n) => format!(
                "SELECT {cols} FROM ( \
                    SELECT * FROM ( \
                        SELECT {cols}, {anchor} AS anchor FROM messages \
                        WHERE session_key = ?{cursor} \
                    ) ORDER BY anchor DESC, id DESC LIMIT {n} \
                 ) ORDER BY anchor ASC, id ASC"
            ),
            None => format!(
                "SELECT {cols} FROM ( \
                    SELECT {cols}, {anchor} AS anchor FROM messages \
                    WHERE session_key = ?{cursor} \
                 ) ORDER BY anchor ASC, id ASC"
            ),
        }
    }

    /// Positional decode of [`history_sql`]'s column list. The two live
    /// together so the indices and the `SELECT` cannot be edited apart — that
    /// pairing is a contract with no compiler behind it, and it had three
    /// hand-copied instances before this.
    ///
    /// [`history_sql`]: Self::history_sql
    ///
    /// # The id we hand back is the id we were handed
    ///
    /// `add_message_full` parses the projector's row id (`"{key}:{seq}"`,
    /// [`crate::session::projection::row_id`]) into the `source_seq` column and
    /// then this mapper substituted the SQL rowid on the way out — so on the
    /// SQLite backend every reader that recovers a seq from a row id
    /// ([`crate::session::projection::parse_source_seq`]) got `None` for EVERY
    /// row. That is not one caller's problem: `ProjectionReconciler` reads the
    /// empty seq set as "legacy transcript, no projector seq ids" and skips the
    /// session outright, and `session.truncate` had no way at all to place its
    /// cut in the event log's index space. The file backend returns the id it
    /// stored, so the two backends answered differently about the same fact.
    ///
    /// Rows with a NULL `source_seq` (legacy transcripts, boot-time orphan
    /// notices) keep the rowid string — `parse_source_seq` rejects it, which is
    /// exactly the "not event-sourced, leave it alone" answer those rows need.
    fn map_message_row(row: &rusqlite::Row, key_str: &str) -> rusqlite::Result<MessageRecord> {
        let rowid = row.get::<_, i64>(0)?;
        let source_seq: Option<i64> = row.get(9)?;
        Ok(MessageRecord {
            id: match source_seq.filter(|s| *s >= 0) {
                Some(seq) => crate::session::projection::row_id(key_str, seq as u64),
                None => rowid.to_string(),
            },
            role: row.get(1)?,
            content: row.get(2)?,
            timestamp: row.get(3)?,
            metadata: row
                .get::<_, Option<String>>(4)?
                .and_then(|s| serde_json::from_str(&s).ok()),
            input_tokens: row.get(5)?,
            output_tokens: row.get(6)?,
            tool_call_id: row.get(7)?,
            tool_name: row.get(8)?,
        })
    }

    /// Read a window from a connection the caller already holds, so a caller
    /// that needs two answers about one session can get them without letting go
    /// in between.
    fn read_history_locked(
        conn: &rusqlite::Connection,
        key_str: &str,
        limit: Option<usize>,
        before_ms: Option<i64>,
    ) -> Result<Vec<MessageRecord>, SessionManagerError> {
        let sql = Self::history_sql(limit, before_ms.is_some());
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
        let mut binds: Vec<&dyn rusqlite::ToSql> = vec![&key_str];
        if let Some(ms) = before_ms.as_ref() {
            binds.push(ms);
        }
        let owned_key = key_str.to_string();
        let rows = stmt
            .query_map(binds.as_slice(), |row| {
                Self::map_message_row(row, &owned_key)
            })
            .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    fn read_scrollback_locked(
        conn: &rusqlite::Connection,
        key_str: &str,
        limit: usize,
        before_row: Option<&str>,
    ) -> Result<(Vec<MessageRecord>, ScrollbackRead), SessionManagerError> {
        use crate::session::projection::{parse_source_seq, row_id, TRANSCRIPT_ANCHOR_SQL};

        let db_error = |e: rusqlite::Error| SessionManagerError::DatabaseError(e.to_string());
        let before_id = if let Some(reference) = before_row {
            // Resolve the canonical MessageRecord ID into the underlying SQL ID.
            // Only the latter is a tiebreak in the ordering, never the wire string.
            let (column, value) = if let Some(seq) = parse_source_seq(reference, key_str)
                .filter(|seq| row_id(key_str, *seq) == reference)
                .and_then(|seq| i64::try_from(seq).ok())
            {
                ("source_seq = ?2", seq)
            } else if let Ok(id) = reference.parse::<i64>() {
                if id.to_string() != reference {
                    return Ok((Vec::new(), ScrollbackRead::StaleBoundary));
                }
                ("id = ?2 AND (source_seq IS NULL OR source_seq < 0)", id)
            } else {
                return Ok((Vec::new(), ScrollbackRead::StaleBoundary));
            };
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT id FROM messages WHERE session_key = ?1 AND {column} LIMIT 2"
                ))
                .map_err(db_error)?;
            let mut ids = stmt.query(params![key_str, value]).map_err(db_error)?;
            let id = match ids.next().map_err(db_error)? {
                Some(row) => row.get::<_, i64>(0).map_err(db_error)?,
                None => return Ok((Vec::new(), ScrollbackRead::StaleBoundary)),
            };
            if ids.next().map_err(db_error)?.is_some() {
                return Ok((Vec::new(), ScrollbackRead::StaleBoundary));
            }
            Some(id)
        } else {
            None
        };

        // Compute anchors over the complete session before filtering, but
        // load message bodies only for the selected rows. SQLite sorts NULL
        // first in ASC; `IS` treats two NULL anchors as equal.
        let sql = format!(
            "WITH ordered AS ( \
                SELECT id, {TRANSCRIPT_ANCHOR_SQL} AS anchor FROM messages WHERE session_key = ?1 \
             ), page AS ( \
                SELECT candidate.id AS row_id, candidate.anchor FROM ordered AS candidate \
                LEFT JOIN ordered AS boundary ON boundary.id = ?2 \
                WHERE ?2 IS NULL OR candidate.anchor < boundary.anchor \
                   OR (candidate.anchor IS NULL AND boundary.anchor IS NOT NULL) \
                   OR (candidate.anchor IS boundary.anchor AND candidate.id < boundary.id) \
                ORDER BY candidate.anchor DESC, candidate.id DESC LIMIT ?3 \
             ) SELECT {cols} FROM page JOIN messages ON messages.id = page.row_id \
               ORDER BY page.anchor DESC, page.row_id DESC",
            cols = Self::HISTORY_COLUMNS,
        );
        let mut stmt = conn.prepare(&sql).map_err(db_error)?;
        let fetch = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
        let mut rows = stmt
            .query_map(params![key_str, before_id, fetch], |row| {
                Self::map_message_row(row, key_str)
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        let next_row = if rows.len() > limit {
            rows.pop();
            rows.last().map(|row| row.id.clone())
        } else {
            None
        };
        rows.reverse();
        Ok((rows, ScrollbackRead::Ready { next_row }))
    }

    /// `COUNT(*)` from a connection the caller already holds.
    ///
    /// Not `read_history_locked(..).len()`: the caller wants one integer, and
    /// materialising every row, every column and every metadata blob of a
    /// transcript to throw all of it away is what the trait's default impl does
    /// because it has no SQL to push down to.
    fn count_history_locked(
        conn: &rusqlite::Connection,
        key_str: &str,
    ) -> Result<usize, SessionManagerError> {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE session_key = ?",
                params![key_str],
                |row| row.get(0),
            )
            .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
        // `COUNT(*)` is non-negative by construction; the cast is the i64 the
        // driver hands back meeting the usize the trait promises.
        Ok(count.max(0) as usize)
    }

    /// Get session history — the trailing `limit` rows, oldest-first.
    pub async fn get_history(
        &self,
        key: &SessionKey,
        limit: Option<usize>,
    ) -> Result<Vec<MessageRecord>, SessionManagerError> {
        let key_str = key.to_key_string();
        self.query_blocking(move |conn| Self::read_history_locked(conn, &key_str, limit, None))
            .await
    }

    /// The SQL-side [`SessionStore::history_page`]: a window of the transcript
    /// and the length of the whole transcript, under ONE lock.
    ///
    /// One acquisition rather than two, and that is correctness rather than
    /// economy: every writer on this database goes through the same
    /// `Mutex<Connection>`, so holding it across both statements makes the pair
    /// atomic and the two answers describe the same session. Letting go in
    /// between lets an append land there, which is exactly the skew the gateway
    /// used to manage with a comment about which statement should run first.
    ///
    /// A count that fails answers `None` rather than failing the call: the
    /// transcript already succeeded, and "we do not know how long the
    /// conversation is" is honest where reporting the window's own length would
    /// tell the client it is holding the whole thing.
    ///
    /// [`SessionStore::history_page`]: crate::gateway::session_store::SessionStore::history_page
    pub async fn history_page(
        &self,
        key: &SessionKey,
        read: HistoryRead,
    ) -> Result<HistoryPage, SessionManagerError> {
        let key_str = key.to_key_string();
        self.query_blocking(move |conn| {
            let total = Self::count_history_locked(conn, &key_str).ok();
            let (rows, scrollback) = match read {
                HistoryRead::Legacy { limit, before } => (
                    Self::read_history_locked(
                        conn,
                        &key_str,
                        limit,
                        before.map(|b| b.timestamp_millis()),
                    )?,
                    None,
                ),
                HistoryRead::Scrollback { limit, before_row } => {
                    let (rows, scrollback) =
                        Self::read_scrollback_locked(conn, &key_str, limit, before_row.as_deref())?;
                    (rows, Some(scrollback))
                }
            };
            Ok(HistoryPage {
                rows,
                total,
                scrollback,
            })
        })
        .await
    }

    /// Reset (clear) a session
    pub async fn reset_session(&self, key: &SessionKey) -> Result<bool, SessionManagerError> {
        let key_str = key.to_key_string();
        self.query_retirement(move |conn| {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
        #[cfg(unix)]
        let guard = crate::session::store::retire_bound_metadata(&tx,&key_str).map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
        // Sync FTS5: remove entries before deleting messages
        tx.execute(
            "DELETE FROM messages_fts WHERE rowid IN (SELECT id FROM messages WHERE session_key = ?)",
            params![&key_str],
        )
        .ok();

        let deleted = tx
            .execute(
                "DELETE FROM messages WHERE session_key = ?",
                params![&key_str],
            )
            .map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

        tx.execute(
            "UPDATE sessions SET message_count = 0, last_active_at = ?, state = 'created' WHERE key = ?",
            params![chrono::Utc::now().timestamp(), &key_str],
        )
        .ok();

        tx.commit().map_err(|e|SessionManagerError::DatabaseError(e.to_string()))?;
        #[cfg(unix)]
        crate::session::continuity::revocation::after(conn, guard).map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
        debug!("Reset session {}: deleted {} messages", key_str, deleted);

        Ok(deleted > 0)
        })
        .await
    }

    /// Delete a session entirely
    pub async fn delete_session(&self, key: &SessionKey) -> Result<bool, SessionManagerError> {
        let key_str = key.to_key_string();
        // Persist the unbind before the stable key can be reused. Keep the
        // session lock through deletion to prevent an intervening rebind.
        let mut scratchpad =
            crate::builtin_tools::scratchpad_registry::prepare_session_deletion(&key_str)
                .await
                .map_err(|e| {
                    SessionManagerError::DatabaseError(format!("Failed to unbind scratchpad: {e}"))
                })?;
        let delete_key = key_str.clone();
        let deleted = self.query_retirement(move |conn| {
            let db_error = |e: rusqlite::Error| SessionManagerError::DatabaseError(e.to_string());
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db_error)?;
            let key_str = delete_key;
            #[cfg(unix)]
            let guard = crate::session::store::retire_bound_metadata(&tx,&key_str).map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;

            // Sync FTS5: remove entries before deleting messages
            tx.execute(
                "DELETE FROM messages_fts WHERE rowid IN (SELECT id FROM messages WHERE session_key = ?)",
                params![&key_str],
            )
            .ok();

            // Delete messages first
            tx.execute(
                "DELETE FROM messages WHERE session_key = ?",
                params![&key_str],
            )
            .map_err(db_error)?;

            // Capture the deleted row's attribution atomically with deletion.
            let deleted = tx.query_row(
                "DELETE FROM sessions WHERE key = ? RETURNING owner_user_id, scope_id",
                params![&key_str],
                |row| {
                    Ok(crate::gateway::event_visibility::SessionOwnership {
                        owner_user_id: row.get(0)?,
                        scope_id: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(db_error)?;
            if deleted.is_some() {
                tx.commit().map_err(db_error)?;
                scratchpad.commit_blocking();
                #[cfg(unix)]
                crate::session::continuity::revocation::after(conn, guard).map_err(|e| SessionManagerError::DatabaseError(e.to_string()))?;
            }
            Ok(deleted)
        })
        .await?;

        debug!("Deleted session: {}", key_str);

        // Same frame the file backend publishes for a delete: every other
        // window showing this conversation re-fetches and finds it gone.
        let existed = deleted.is_some();
        if let (Some(bus), Some(ownership)) = (&self.event_bus, deleted) {
            let _ = bus.publish_session_deleted(&key_str, ownership);
        }

        Ok(existed)
    }
}
