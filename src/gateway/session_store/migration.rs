use std::path::Path;

use rusqlite::Connection;
use tracing::{debug, info};

use crate::gateway::session_store::file_backend::FileSessionStore;
use crate::gateway::session_store::types::{ChatBindingRecord, MessageRecord, SessionMetadata};
use crate::scope::ScopeId;

const MIGRATION_MARKER: &str = ".migrated_from_sqlite";

/// Check whether a legacy `SQLite` sessions database exists and has not yet been migrated.
#[must_use]
pub fn migration_needed(base_dir: &Path) -> bool {
    let marker = base_dir.join(MIGRATION_MARKER);
    if marker.exists() {
        return false;
    }
    let legacy_db = crate::utils::paths::get_sessions_db_path()
        .unwrap_or_else(|_| std::env::temp_dir().join("aleph_data").join("sessions.db"));
    legacy_db.exists()
}

/// Heal on-disk session directory names that don't match this platform's
/// `session_dir(key)` form, renaming each to the canonical name.
///
/// The file backend names every session dir by sanitizing its key
/// (`crate::gateway::session_store::file_backend::sanitize_key_for_dir`).
/// macOS keeps `:`; Windows replaces `:*?"<>|` with `_`. Copying a `~/.aleph`
/// data dir across platforms (or a transfer tool transliterating chars illegal
/// on the target FS) leaves dirs whose names no longer resolve here, so history
/// lookups miss — even though the session *list* still renders (it reads dir
/// names + `metadata.json` directly). This pass reads each session's canonical
/// `key` from its `metadata.json` and renames the dir to the expected name.
///
/// Best-effort and idempotent: dirs already canonical, dirs without a readable
/// `metadata.json` (`.archive`, channel scratch dirs, …), and renames whose
/// target already exists are all left untouched. All errors are logged, never
/// returned — a migration hiccup must never block server startup. Returns the
/// number of directories renamed.
pub async fn normalize_session_dir_names(base_dir: &Path) -> usize {
    /// Minimal view of `metadata.json` — only the canonical key is needed, and
    /// a narrow struct tolerates schema drift in the rest of the file.
    #[derive(serde::Deserialize)]
    struct KeyOnly {
        key: String,
    }

    let mut entries = match tokio::fs::read_dir(base_dir).await {
        Ok(e) => e,
        Err(_) => return 0,
    };

    let mut renamed = 0usize;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let is_dir = entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
        if !is_dir {
            continue;
        }
        let path = entry.path();
        let contents = match tokio::fs::read_to_string(path.join("metadata.json")).await {
            Ok(c) => c,
            // No metadata.json ⇒ not a normal session dir; leave it.
            Err(_) => continue,
        };
        let key = match serde_json::from_str::<KeyOnly>(&contents) {
            Ok(k) if !k.key.is_empty() => k.key,
            _ => continue,
        };
        if let Some(canonical) = per_peer_dm_alias_target(&key) {
            if fold_per_peer_dm_alias(base_dir, &path, &contents, &canonical).await {
                renamed += 1;
            }
            continue;
        }
        let expected = crate::gateway::session_store::file_backend::sanitize_key_for_dir(&key);
        let current = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        if current == expected {
            continue;
        }
        let target = base_dir.join(&expected);
        if target.exists() {
            info!(
                from = %current,
                to = %expected,
                "Session dir normalize: target already exists, skipping to avoid clobber"
            );
            continue;
        }
        match tokio::fs::rename(&path, &target).await {
            Ok(()) => {
                renamed += 1;
                debug!(from = %current, to = %expected, "Normalized session dir name");
            }
            Err(e) => {
                info!(from = %current, to = %expected, error = %e, "Session dir normalize failed");
            }
        }
    }

    if renamed > 0 {
        info!(
            renamed,
            "Normalized {renamed} migrated session directory name(s)"
        );
    }
    renamed
}

/// The canonical key of a per-peer DM record still stored under the retired
/// `agent:a:dm:p` spelling, or `None` for every other key.
///
/// Per-peer DM keys used to be written two ways: the gateway's session record
/// under `agent:a:dm:p`, the harness's transcript and events under
/// `agent:a:peer:p`. Only the `peer:` spelling is produced now.
pub(crate) fn per_peer_dm_alias_target(key: &str) -> Option<String> {
    use crate::routing::session_key::{DmScope, SessionKey};

    let parsed = SessionKey::from_key_string(key)?;
    let is_per_peer_dm = matches!(
        parsed,
        SessionKey::DirectMessage {
            dm_scope: DmScope::PerPeer,
            ..
        }
    );
    let canonical = parsed.to_key_string();
    (is_per_peer_dm && canonical != key).then_some(canonical)
}

/// Move one per-peer DM alias record to its canonical `peer:` dir, re-keyed.
///
/// When the canonical dir does not exist the alias dir is renamed to it. When
/// it exists without a session record (the harness wrote only the transcript
/// there), every file the canonical dir lacks moves in first, then the record
/// is published there, and only then is the alias record removed; a file both
/// hold stays in the alias dir, which is then kept so nothing is lost. Each
/// step leaves a state the next startup finishes: a failed move aborts before
/// anything is published, and a canonical record equal to the re-keyed alias
/// record is this fold interrupted, not a second record. When both dirs hold
/// different records nothing moves: picking one is a human's call.
/// Returns whether the record moved. Errors are logged, never returned.
async fn fold_per_peer_dm_alias(
    base_dir: &Path,
    alias_dir: &Path,
    metadata: &str,
    canonical: &str,
) -> bool {
    use crate::gateway::session_store::file_backend::sanitize_key_for_dir;
    use crate::utils::atomic_write::atomic_write_file;

    let mut record = match serde_json::from_str::<serde_json::Value>(metadata) {
        Ok(serde_json::Value::Object(record)) => record,
        _ => return false,
    };
    record.insert(
        "key".to_string(),
        serde_json::Value::String(canonical.to_string()),
    );
    let rekeyed = match serde_json::to_string_pretty(&record) {
        Ok(text) => text,
        Err(_) => return false,
    };
    let target_dir = base_dir.join(sanitize_key_for_dir(canonical));

    if !target_dir.exists() {
        if let Err(e) = atomic_write_file(&alias_dir.join("metadata.json"), &rekeyed).await {
            info!(to = %canonical, error = %e, "Per-peer DM alias: re-key failed");
            return false;
        }
        return match tokio::fs::rename(alias_dir, &target_dir).await {
            Ok(()) => {
                info!(to = %canonical, "Per-peer DM alias: renamed to the canonical key");
                true
            }
            Err(e) => {
                info!(to = %canonical, error = %e, "Per-peer DM alias: rename failed");
                false
            }
        };
    }

    let target_record = target_dir.join("metadata.json");
    let already_published = match tokio::fs::read_to_string(&target_record).await {
        Ok(existing) => {
            let same_record = serde_json::from_str::<serde_json::Value>(&existing).ok()
                == Some(serde_json::Value::Object(record.clone()));
            if !same_record {
                info!(
                    to = %canonical,
                    "Per-peer DM alias: both spellings hold a session record, leaving both"
                );
                return false;
            }
            true
        }
        Err(_) => false,
    };

    // Files first: until the record is published the alias stays the only
    // record, so an interrupted move is simply retried next startup.
    let mut entries = match tokio::fs::read_dir(alias_dir).await {
        Ok(entries) => entries,
        Err(e) => {
            info!(to = %canonical, error = %e, "Per-peer DM alias: alias dir unreadable");
            return false;
        }
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry.file_name() == "metadata.json" {
            continue;
        }
        let destination = target_dir.join(entry.file_name());
        if destination.exists() {
            continue;
        }
        if let Err(e) = tokio::fs::rename(entry.path(), &destination).await {
            info!(to = %canonical, error = %e, "Per-peer DM alias: file move failed, retrying next startup");
            return false;
        }
    }
    if !already_published {
        if let Err(e) = atomic_write_file(&target_record, &rekeyed).await {
            info!(to = %canonical, error = %e, "Per-peer DM alias: record write failed");
            return false;
        }
    }
    if let Err(e) = tokio::fs::remove_file(alias_dir.join("metadata.json")).await {
        info!(to = %canonical, error = %e, "Per-peer DM alias: old record not removed, finishing next startup");
        return false;
    }
    // Only succeeds when every file moved; a file both dirs hold keeps it.
    let _ = tokio::fs::remove_dir(alias_dir).await;
    info!(to = %canonical, "Per-peer DM alias: record folded into the canonical dir");
    true
}

/// Export legacy `SQLite` sessions and messages into the file backend.
/// Writes a marker file on success so the migration is not re-run.
///
/// Resolves the legacy DB path from `get_sessions_db_path()` and delegates to
/// [`export_legacy_messages_from`]. Integration tests should call the `_from`
/// variant directly with an explicit fixture path.
pub async fn export_legacy_messages(
    store: &FileSessionStore,
) -> Result<usize, crate::error::AlephError> {
    let legacy_db = crate::utils::paths::get_sessions_db_path().map_err(|e| {
        crate::error::AlephError::ConfigError {
            message: format!("Failed to resolve legacy DB path: {e}"),
            suggestion: None,
        }
    })?;
    export_legacy_messages_from(&legacy_db, store).await
}

/// Migrate sessions/messages from an explicit legacy `SQLite` path into `store`.
/// Split out from [`export_legacy_messages`] so integration tests can drive
/// migration against fixture databases without depending on `$HOME`.
pub async fn export_legacy_messages_from(
    legacy_db: &Path,
    store: &FileSessionStore,
) -> Result<usize, crate::error::AlephError> {
    if !legacy_db.exists() {
        info!(
            "No legacy SQLite session database found at {:?}; skipping migration.",
            legacy_db
        );
        return Ok(0);
    }

    info!("Starting session migration from {:?} ...", legacy_db);

    let conn = crate::utils::sqlite_open::open_sqlite_safe(legacy_db).map_err(|e| {
        crate::error::AlephError::ConfigError {
            message: format!("Failed to open legacy session DB: {e}"),
            suggestion: None,
        }
    })?;

    // Defensive: older legacy DBs may be missing columns the SELECT below
    // expects. PRAGMA-guard each ADD COLUMN so the migration succeeds against
    // any historical schema. SQLite's ALTER TABLE ADD COLUMN is fast, has no
    // table-rewrite cost, and is idempotent here because we check first.
    ensure_sessions_columns(&conn)?;

    // -----------------------------------------------------------------------
    // 1. Migrate sessions -> metadata.json
    // -----------------------------------------------------------------------
    let mut stmt = conn
        .prepare(
            "SELECT key, agent_id, session_type, created_at, last_active_at, message_count,
                    total_tokens, state, metadata, label, input_tokens, output_tokens, model,
                    model_provider, parent_session_key, compaction_count, owner_user_id, scope_id,
                    chat_binding FROM sessions",
        )
        .map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("Prepare failed: {e}"),
            suggestion: None,
        })?;

    let session_rows = stmt
        .query_map([], |row| {
            let state_str: Option<String> = row.get(7)?;
            let state = state_str
                .and_then(|s| serde_json::from_str(&format!("\"{s}\"")).ok())
                .unwrap_or_default();
            let metadata_json: Option<String> = row.get(8)?;
            let (topic, status, identity_meta) =
                SessionMetadata::parse_legacy_metadata_json(metadata_json.as_deref());
            let meta = SessionMetadata {
                key: row.get(0)?,
                agent_id: row.get(1)?,
                session_type: row.get(2)?,
                created_at: row.get(3)?,
                last_active_at: row.get(4)?,
                message_count: row.get(5)?,
                total_tokens: row.get(6)?,
                state: Some(state),
                topic,
                status,
                identity_meta,
                label: row.get(9)?,
                // Legacy rows: ALTER TABLE ADD COLUMN without DEFAULT leaves
                // NULL for pre-migration data. Coerce to 0 so the SQLite →
                // file-based migration doesn't abort on the first legacy row.
                input_tokens: row.get::<_, Option<i64>>(10)?.unwrap_or(0),
                output_tokens: row.get::<_, Option<i64>>(11)?.unwrap_or(0),
                model: row.get(12)?,
                model_provider: row.get(13)?,
                parent_session_key: row.get(14)?,
                // Same NULL coercion as input_tokens/output_tokens above:
                // legacy ALTER TABLE ADD COLUMN without DEFAULT left NULL for
                // pre-migration rows. Coerce to 0 so a single legacy row
                // doesn't abort the entire SQLite → file-based migration.
                compaction_count: row.get::<_, Option<i64>>(15)?.unwrap_or(0),
                owner_user_id: row.get(16)?,
                scope_id: row.get(17)?,
                ..Default::default()
            };
            Ok((meta, row.get::<_, Option<String>>(18)?))
        })
        .map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("Query failed: {e}"),
            suggestion: None,
        })?;

    let mut migrated_count = 0usize;
    for meta in session_rows {
        let (meta, binding_json) = meta.map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("Row error: {e}"),
            suggestion: None,
        })?;
        let key_str = meta.key.clone();
        let binding = binding_json.as_deref()
            .map(serde_json::from_str::<ChatBindingRecord>)
            .transpose()
            .map_err(|e| crate::error::AlephError::ConfigError {
                message: format!("Invalid chat binding for {key_str}: {e}"),
                suggestion: None,
            })?
            .filter(|record| {
                record.for_session(&key_str)
                    && matches!(meta.scope_id.as_deref().and_then(ScopeId::parse),
                        Some(ScopeId::Personal(owner)) if meta.owner_user_id.as_ref() == Some(&owner))
            });
        let mut guard = store.lock_metadata(&key_str).await.map_err(|e| {
            crate::error::AlephError::ConfigError {
                message: format!("Lock metadata failed for {key_str}: {e}"),
                suggestion: None,
            }
        })?;
        if !guard.import_sqlite(meta, binding).map_err(|reason| {
            crate::error::AlephError::ConfigError {
                message: format!("Session migration conflict for {key_str}: {reason}"),
                suggestion: None,
            }
        })? {
            continue;
        }
        guard
            .commit()
            .await
            .map_err(|e| crate::error::AlephError::ConfigError {
                message: format!("Write metadata failed for {key_str}: {e}"),
                suggestion: None,
            })?;
        migrated_count += 1;
    }
    drop(stmt);

    // -----------------------------------------------------------------------
    // 2. Migrate messages -> transcript.jsonl
    // -----------------------------------------------------------------------
    let mut msg_stmt = conn
        .prepare(
            "SELECT session_key, role, content, timestamp, metadata, input_tokens, output_tokens,
                    EXISTS (SELECT 1 FROM sessions WHERE sessions.key = messages.session_key COLLATE BINARY)
             FROM messages ORDER BY id ASC",
        )
        .map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("Prepare messages failed: {e}"),
            suggestion: None,
        })?;

    let mut current_key: Option<String> = None;
    let mut current_batch: Vec<MessageRecord> = Vec::new();
    let mut total_messages = 0usize;
    let mut unclaimed = 0usize;

    let message_rows = msg_stmt
        .query_map([], |row| {
            // A matching destination alone cannot prove ownership of a legacy row.
            if !row.get::<_, bool>(7)? {
                return Ok(None);
            }
            let metadata_str: Option<String> = row.get(4)?;
            let metadata = metadata_str.and_then(|s| serde_json::from_str(&s).ok());
            Ok(Some((
                row.get::<usize, String>(0)?,
                MessageRecord {
                    id: uuid::Uuid::new_v4().to_string(),
                    role: row.get(1)?,
                    content: row.get(2)?,
                    timestamp: row.get(3)?,
                    metadata,
                    // Same NULL coercion as the sessions table — legacy
                    // messages may have NULL token columns.
                    input_tokens: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    output_tokens: row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    tool_call_id: None,
                    tool_name: None,
                },
            )))
        })
        .map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("Query messages failed: {e}"),
            suggestion: None,
        })?;

    for row in message_rows {
        let Some((key, msg)) = row.map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("Message row error: {e}"),
            suggestion: None,
        })?
        else {
            unclaimed += 1;
            continue;
        };

        if current_key.as_ref() != Some(&key) {
            if let Some(ref k) = current_key {
                if !current_batch.is_empty() {
                    write_batch(store, k, &current_batch).await?;
                    total_messages += current_batch.len();
                }
            }
            current_key = Some(key);
            current_batch.clear();
        }
        current_batch.push(msg);
    }

    if let Some(ref k) = current_key {
        if !current_batch.is_empty() {
            write_batch(store, k, &current_batch).await?;
            total_messages += current_batch.len();
        }
    }
    drop(msg_stmt);
    if unclaimed > 0 {
        tracing::warn!(
            unclaimed,
            "Messages without a matching session remain in the legacy SQLite database"
        );
    }

    // -----------------------------------------------------------------------
    // 3. Post-migration: re-derive titles and previews from transcripts
    // -----------------------------------------------------------------------
    let keys: Vec<String> = conn
        .prepare("SELECT key FROM sessions")
        .map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("Prepare post-migration failed: {e}"),
            suggestion: None,
        })?
        .query_map([], |row| row.get::<usize, String>(0))
        .map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("Query post-migration failed: {e}"),
            suggestion: None,
        })?
        .filter_map(|r| r.ok())
        .collect();

    for key in keys {
        let Ok(mut guard) = store.lock_metadata(&key).await else {
            continue;
        };
        if let Some(meta) = guard.existing_mut() {
            if let Ok(messages) = store.read_transcript(&key, None).await {
                for msg in &messages {
                    if meta.derived_title.is_none() && msg.role == "user" {
                        let title = msg.content.trim();
                        let title = if title.chars().count() > 60 {
                            title.chars().take(60).collect::<String>() + "..."
                        } else {
                            title.to_string()
                        };
                        if !title.is_empty() {
                            meta.derived_title = Some(title);
                        }
                    }
                }
                if let Some(last) = messages.last() {
                    let preview = last.content.trim();
                    meta.last_message_preview = Some(if preview.chars().count() > 120 {
                        preview.chars().take(120).collect::<String>() + "..."
                    } else {
                        preview.to_string()
                    });
                }
                meta.message_count = messages.len() as i64;
                let _ = guard.commit().await;
            }
        }
    }

    // -----------------------------------------------------------------------
    // 4. Write marker
    // -----------------------------------------------------------------------
    let marker = store.config().base_dir.join(MIGRATION_MARKER);
    let marker_content = format!(
        "migrated_at={}\nsessions={}\nmessages={}",
        chrono::Utc::now().to_rfc3339(),
        migrated_count,
        total_messages
    );
    crate::utils::atomic_write::atomic_write_file(&marker, &marker_content)
        .await
        .map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("Failed to write migration marker: {e}"),
            suggestion: None,
        })?;

    info!(
        sessions = migrated_count,
        messages = total_messages,
        "Session migration from SQLite to file backend completed successfully"
    );

    // The import writes legacy keys as they were, so a per-peer DM row lands
    // under the retired `agent:a:dm:p` spelling. Fold it now: the startup
    // pass already ran, and the first message the server writes under the
    // canonical `peer:` key would otherwise create a second record that no
    // later fold may pick between.
    normalize_session_dir_names(&store.config().base_dir).await;

    Ok(total_messages)
}

/// Add columns the migration SELECT depends on, if missing. PRAGMA-guarded
/// per column so this is safe to run on any historical legacy schema.
fn ensure_sessions_columns(conn: &Connection) -> Result<(), crate::error::AlephError> {
    let table_exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='sessions'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    if table_exists == 0 {
        return Ok(());
    }

    let existing: std::collections::HashSet<String> = conn
        .prepare("PRAGMA table_info(sessions)")
        .map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("PRAGMA table_info(sessions) prepare failed: {e}"),
            suggestion: None,
        })?
        .query_map([], |row| row.get::<usize, String>(1))
        .map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("PRAGMA table_info(sessions) query failed: {e}"),
            suggestion: None,
        })?
        .filter_map(|r| r.ok())
        .collect();

    let needed: &[(&str, &str)] = &[
        ("auto_reset_at", "INTEGER"),
        ("state", "TEXT"),
        ("metadata", "TEXT"),
        ("label", "TEXT"),
        ("input_tokens", "INTEGER"),
        ("output_tokens", "INTEGER"),
        ("model", "TEXT"),
        ("model_provider", "TEXT"),
        ("parent_session_key", "TEXT"),
        ("owner_user_id", "TEXT"),
        ("scope_id", "TEXT"),
        ("chat_binding", "TEXT"),
        // DEFAULT 0 here means SQLite backfills existing rows with 0 instead
        // of NULL when this column is added by ALTER TABLE on a legacy DB.
        // Required because session_metadata.compaction_count is i64 (not
        // Option<i64>); without the default, the migration SELECT fails on
        // every legacy row.
        ("compaction_count", "INTEGER NOT NULL DEFAULT 0"),
    ];
    for (col, ty) in needed {
        if !existing.contains(*col) {
            let sql = format!("ALTER TABLE sessions ADD COLUMN {col} {ty}");
            conn.execute(&sql, [])
                .map_err(|e| crate::error::AlephError::ConfigError {
                    message: format!("ALTER TABLE sessions ADD COLUMN {col} failed: {e}"),
                    suggestion: None,
                })?;
        }
    }
    Ok(())
}

async fn write_batch(
    store: &FileSessionStore,
    key: &str,
    messages: &[MessageRecord],
) -> Result<(), crate::error::AlephError> {
    let guard =
        store
            .lock_metadata(key)
            .await
            .map_err(|e| crate::error::AlephError::ConfigError {
                message: format!("Lock transcript failed for {key}: {e}"),
                suggestion: None,
            })?;
    if guard.existing().is_none() {
        return Err(crate::error::AlephError::ConfigError {
            message: format!("Cannot migrate transcript without session metadata for {key}"),
            suggestion: None,
        });
    }
    for msg in messages {
        store.append_transcript(key, msg).await.map_err(|e| {
            crate::error::AlephError::ConfigError {
                message: format!("Append transcript failed for {key}: {e}"),
                suggestion: None,
            }
        })?;
    }
    Ok(())
}

/// Outcome summary of [`repair_session_metadata`], surfaced in the startup log
/// and asserted on in tests.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MetadataRepairReport {
    /// `last_active_at` values found in milliseconds (the pre-2026-08-09 raw
    /// `msg.timestamp` assignment) and rewritten in seconds.
    pub timestamps_normalized: usize,
    /// Unparseable `metadata.json` documents rebuilt from their intact
    /// `transcript.jsonl` (the pre-2026-08-12 torn-write damage).
    pub rebuilt_from_transcript: usize,
    /// Corrupt documents without a transcript, or whole session directories
    /// preserved under `.recovered` when the original key is unknown.
    pub quarantined: usize,
}

impl MetadataRepairReport {
    /// Anything to report? The startup log line is emitted only when true — a
    /// clean install stays silent.
    #[must_use]
    pub fn did_work(self) -> bool {
        self.timestamps_normalized + self.rebuilt_from_transcript + self.quarantined > 0
    }
}

/// Repair the two classes of on-disk damage left behind by already-fixed
/// writer bugs. The writers were fixed (seconds via `msg.instant()` on
/// 2026-08-09; atomic write + per-key lock on 2026-08-12), but neither fix
/// touched the damage already persisted, so:
///
/// 1. **Millisecond `last_active_at`** — 1.78e12 sorts numerically above every
///    seconds value (1.78e9) forever, so `list_sessions`' descending sort pins
///    every legacy row above every new conversation. From the user's seat,
///    new sessions "never appear in the sidebar". Normalized in place.
/// 2. **Torn `metadata.json`** — a hybrid of two documents parses as nothing,
///    and `list_sessions` skips it, so the conversation vanishes from every
///    surface while its transcript sits intact beside it. Rebuilt from that
///    transcript; the fields a transcript cannot answer (token counters,
///    model, cost) stay at their defaults rather than being invented.
///
/// Best-effort and idempotent, like [`normalize_session_dir_names`]: every
/// error is logged and swallowed, a repaired file is byte-stable on the next
/// run, and the pass never blocks startup.
pub async fn repair_session_metadata(base_dir: &Path) -> MetadataRepairReport {
    let mut report = MetadataRepairReport::default();
    let mut entries = match tokio::fs::read_dir(base_dir).await {
        Ok(e) => e,
        Err(_) => return report,
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let is_dir = entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
        if !is_dir {
            continue;
        }
        let dir = entry.path();
        let meta_path = dir.join("metadata.json");
        let contents = match tokio::fs::read_to_string(&meta_path).await {
            Ok(c) => c,
            Err(_) => continue,
        };
        let dir_name = match dir.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };

        let parsed = serde_json::from_str::<SessionMetadata>(&contents);
        if dir_name.starts_with("agent_")
            && !dir_name.contains(':')
            && parsed.as_ref().map_or(true, |meta| meta.key == dir_name)
        {
            let recovery = base_dir
                .join(".recovered")
                .join(uuid::Uuid::new_v4().to_string());
            let destination = recovery.join(&dir_name);
            let moved = async {
                tokio::fs::create_dir_all(&recovery).await?;
                tokio::fs::rename(&dir, &destination).await
            }
            .await;
            match moved {
                Ok(()) => {
                    report.quarantined += 1;
                    info!(path = %destination.display(), "Preserved session with unknown original key");
                }
                Err(error) => {
                    tracing::warn!(path = %dir.display(), %error, "Failed to isolate session with unknown original key")
                }
            }
            continue;
        }

        match parsed {
            Ok(meta) => {
                // Only `last_active_at` was ever assigned a raw millisecond
                // value (`= msg.timestamp`); `created_at` took `timestamp()`
                // on the same path. One field, one fix — do not widen this to
                // other i64 columns without an on-disk specimen proving they
                // carry ms too.
                if meta.last_active_at.abs()
                    >= crate::gateway::session_store::types::SECONDS_MILLIS_BOUNDARY
                {
                    let Ok(mut document) = serde_json::from_str::<serde_json::Value>(&contents)
                    else {
                        continue;
                    };
                    document["last_active_at"] = (meta.last_active_at / 1000).into();
                    match persist_metadata(&meta_path, &document).await {
                        Ok(()) => report.timestamps_normalized += 1,
                        Err(e) => info!(
                            path = %meta_path.display(),
                            error = %e,
                            "Metadata repair: timestamp normalization write failed"
                        ),
                    }
                }
            }
            Err(_) => {
                match rebuild_metadata_from_transcript(&dir, &dir_name).await {
                    Ok(Some(meta)) => match persist_metadata(&meta_path, &meta).await {
                        Ok(()) => {
                            report.rebuilt_from_transcript += 1;
                            info!(
                                path = %meta_path.display(),
                                "Metadata repair: rebuilt torn metadata.json from transcript"
                            );
                        }
                        Err(e) => info!(
                            path = %meta_path.display(),
                            error = %e,
                            "Metadata repair: rebuild write failed"
                        ),
                    },
                    // No usable transcript — nothing to rebuild from.
                    // Quarantine so `list_sessions` stops warning about this
                    // file on every single poll.
                    Ok(None) => {
                        let quarantine = dir.join("metadata.json.corrupt");
                        if !quarantine.exists()
                            && tokio::fs::rename(&meta_path, &quarantine).await.is_ok()
                        {
                            report.quarantined += 1;
                            info!(
                                path = %meta_path.display(),
                                "Metadata repair: no transcript to rebuild from; \
                                 quarantined as metadata.json.corrupt"
                            );
                        }
                    }
                    Err(e) => info!(
                        path = %meta_path.display(),
                        error = %e,
                        "Metadata repair: transcript read failed"
                    ),
                }
            }
        }
    }

    if report.did_work() {
        info!(
            timestamps_normalized = report.timestamps_normalized,
            rebuilt_from_transcript = report.rebuilt_from_transcript,
            quarantined = report.quarantined,
            "Repaired on-disk session metadata left by pre-fix writer bugs"
        );
    }
    report
}

/// Write a repaired document through the same atomic temp+rename the live
/// writers use — a repair that itself tore a write would recreate the exact
/// damage it exists to heal.
async fn persist_metadata(
    path: &Path,
    meta: &impl serde::Serialize,
) -> Result<(), crate::error::AlephError> {
    let contents =
        serde_json::to_string_pretty(meta).map_err(|e| crate::error::AlephError::ConfigError {
            message: format!("Failed to serialize metadata: {e}"),
            suggestion: None,
        })?;
    crate::utils::atomic_write::atomic_write_file(path, &contents).await
}

/// Reconstruct a minimal but honest [`SessionMetadata`] from a session's
/// `transcript.jsonl`. Returns `Ok(None)` when the transcript is missing or
/// holds no parseable message — the caller quarantines instead.
///
/// Lossy Windows directory names have already been isolated by the caller.
async fn rebuild_metadata_from_transcript(
    dir: &Path,
    dir_name: &str,
) -> Result<Option<SessionMetadata>, std::io::Error> {
    let transcript = match tokio::fs::read_to_string(dir.join("transcript.jsonl")).await {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let messages: Vec<MessageRecord> = transcript
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<MessageRecord>(l).ok())
        .collect();
    if messages.is_empty() {
        return Ok(None);
    }

    let key = dir_name.to_string();
    let parsed = crate::gateway::router::SessionKey::from_key_string(&key);
    let (agent_id, session_type) = match &parsed {
        Some(crate::gateway::router::SessionKey::Main { agent_id, .. }) => {
            (agent_id.clone(), "main")
        }
        Some(crate::gateway::router::SessionKey::DirectMessage { agent_id, .. }) => {
            (agent_id.clone(), "peer")
        }
        Some(crate::gateway::router::SessionKey::Group { agent_id, .. }) => {
            (agent_id.clone(), "group")
        }
        Some(crate::gateway::router::SessionKey::Task { agent_id, .. }) => {
            (agent_id.clone(), "task")
        }
        Some(crate::gateway::router::SessionKey::Subagent { .. }) => {
            ("main".to_string(), "subagent")
        }
        Some(crate::gateway::router::SessionKey::Ephemeral { .. }) | None => {
            ("main".to_string(), "ephemeral")
        }
    };

    // `instant()` resolves the transcript's own mixed units — the same mixed
    // units this repair pass exists because of. Reading `timestamp` raw here
    // would rebuild the document with the damage baked back in.
    let created_at = messages
        .first()
        .and_then(MessageRecord::instant)
        .map_or_else(|| chrono::Utc::now().timestamp(), |dt| dt.timestamp());
    let last_active_at = messages
        .last()
        .and_then(MessageRecord::instant)
        .map_or(created_at, |dt| dt.timestamp());

    // Title and preview mirror the live writer (`append_message`): first user
    // message truncated to 60 chars, last message to 120.
    let derived_title = messages
        .iter()
        .find(|m| m.role == "user")
        .map(|m| m.content.trim())
        .filter(|t| !t.is_empty())
        .map(|t| {
            if t.chars().count() > 60 {
                t.chars().take(60).collect::<String>() + "..."
            } else {
                t.to_string()
            }
        });
    let preview = messages.last().map(|m| m.content.trim()).map(|p| {
        if p.chars().count() > 120 {
            p.chars().take(120).collect::<String>() + "..."
        } else {
            p.to_string()
        }
    });

    Ok(Some(SessionMetadata {
        key,
        agent_id,
        session_type: session_type.to_string(),
        created_at,
        last_active_at,
        message_count: messages.len() as i64,
        // Everything below is what a transcript cannot answer. Defaults, not
        // fabrications: a zero token count reads as "unknown", an invented one
        // would read as measured.
        total_tokens: 0,
        state: Some(crate::gateway::session_manager::SessionState::Idle),
        derived_title,
        last_message_preview: preview,
        ..Default::default()
    }))
}

#[cfg(test)]
mod normalize_tests {
    use super::*;
    use crate::gateway::session_store::file_backend::sanitize_key_for_dir;

    /// Create `base/<dir_name>/{metadata.json,transcript.jsonl}` where the
    /// metadata records `key`. `dir_name` may differ from the canonical form on
    /// purpose (simulating a cross-platform-copied dir).
    async fn seed_dir(base: &Path, dir_name: &str, key: &str) {
        let d = base.join(dir_name);
        tokio::fs::create_dir_all(&d).await.unwrap();
        tokio::fs::write(d.join("metadata.json"), format!(r#"{{"key":"{key}"}}"#))
            .await
            .unwrap();
        tokio::fs::write(d.join("transcript.jsonl"), "{}\n")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn renames_stale_dir_to_canonical_form() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        // "stale-name" never matches sanitize_key_for_dir(key) on any platform.
        seed_dir(base, "stale-name", "agent:main:main").await;

        let renamed = normalize_session_dir_names(base).await;
        assert_eq!(renamed, 1);

        let canonical = sanitize_key_for_dir("agent:main:main");
        assert!(
            base.join(&canonical).join("transcript.jsonl").exists(),
            "transcript must be reachable under the canonical dir name"
        );
        assert!(!base.join("stale-name").exists(), "stale dir must be gone");
    }

    #[tokio::test]
    async fn leaves_canonical_and_metaless_dirs_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let canonical = sanitize_key_for_dir("agent:x:main");
        seed_dir(base, &canonical, "agent:x:main").await;
        // No metadata.json ⇒ must be skipped (e.g. `.archive`, channel scratch).
        tokio::fs::create_dir_all(base.join(".archive"))
            .await
            .unwrap();

        let renamed = normalize_session_dir_names(base).await;
        assert_eq!(renamed, 0);
        assert!(base.join(&canonical).exists());
        assert!(base.join(".archive").exists());
    }

    #[tokio::test]
    async fn skips_when_canonical_target_already_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let canonical = sanitize_key_for_dir("agent:dup:main");
        // A stale dir and the canonical target both carry the same key — the
        // pass must not clobber the existing canonical dir.
        seed_dir(base, "stale-dup", "agent:dup:main").await;
        seed_dir(base, &canonical, "agent:dup:main").await;

        let renamed = normalize_session_dir_names(base).await;
        assert_eq!(renamed, 0, "must not clobber an existing target");
        assert!(base.join("stale-dup").exists());
        assert!(base.join(&canonical).exists());
    }

    async fn read_meta(dir: &Path) -> serde_json::Value {
        let raw = tokio::fs::read_to_string(dir.join("metadata.json"))
            .await
            .unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    /// Before per-peer DM keys were unified, the gateway wrote a channel DM's
    /// session record under `agent:a:dm:p` while the harness wrote its
    /// transcript under `agent:a:peer:p`. The record moves next to the
    /// transcript and is re-keyed; the transcript is not touched.
    #[tokio::test]
    async fn folds_a_dm_alias_record_into_the_peer_dir_that_holds_the_transcript() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let alias = base.join(sanitize_key_for_dir("agent:main:dm:qa-sender"));
        tokio::fs::create_dir_all(&alias).await.unwrap();
        tokio::fs::write(
            alias.join("metadata.json"),
            r#"{"key":"agent:main:dm:qa-sender","owner_user_id":"u-owner"}"#,
        )
        .await
        .unwrap();
        let peer = base.join(sanitize_key_for_dir("agent:main:peer:qa-sender"));
        tokio::fs::create_dir_all(&peer).await.unwrap();
        tokio::fs::write(peer.join("transcript.jsonl"), "conversation\n")
            .await
            .unwrap();

        assert_eq!(normalize_session_dir_names(base).await, 1);

        let meta = read_meta(&peer).await;
        assert_eq!(meta["key"], "agent:main:peer:qa-sender");
        assert_eq!(
            meta["owner_user_id"], "u-owner",
            "the record keeps its owner"
        );
        assert_eq!(
            tokio::fs::read_to_string(peer.join("transcript.jsonl"))
                .await
                .unwrap(),
            "conversation\n"
        );
        assert!(!alias.exists(), "an emptied alias dir is removed");
        assert_eq!(normalize_session_dir_names(base).await, 0, "idempotent");
    }

    #[tokio::test]
    async fn renames_a_dm_alias_dir_and_rekeys_it_when_no_peer_dir_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        seed_dir(
            base,
            &sanitize_key_for_dir("agent:main:dm:solo:s2"),
            "agent:main:dm:solo:s2",
        )
        .await;

        assert_eq!(normalize_session_dir_names(base).await, 1);

        let peer = base.join(sanitize_key_for_dir("agent:main:peer:solo:s2"));
        assert_eq!(read_meta(&peer).await["key"], "agent:main:peer:solo:s2");
        assert!(peer.join("transcript.jsonl").exists());
    }

    /// A file both dirs hold is never overwritten: it stays behind in the
    /// alias dir, which is then kept so nothing is lost.
    #[tokio::test]
    async fn a_dm_alias_file_the_peer_dir_also_holds_is_left_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        seed_dir(
            base,
            &sanitize_key_for_dir("agent:main:dm:both"),
            "agent:main:dm:both",
        )
        .await;
        let peer = base.join(sanitize_key_for_dir("agent:main:peer:both"));
        tokio::fs::create_dir_all(&peer).await.unwrap();
        tokio::fs::write(peer.join("transcript.jsonl"), "peer side\n")
            .await
            .unwrap();

        assert_eq!(normalize_session_dir_names(base).await, 1);

        assert_eq!(read_meta(&peer).await["key"], "agent:main:peer:both");
        assert_eq!(
            tokio::fs::read_to_string(peer.join("transcript.jsonl"))
                .await
                .unwrap(),
            "peer side\n"
        );
        let alias = base.join(sanitize_key_for_dir("agent:main:dm:both"));
        assert!(alias.join("transcript.jsonl").exists());
        assert!(!alias.join("metadata.json").exists());
    }

    #[tokio::test]
    async fn two_records_for_one_per_peer_dm_are_left_for_a_human() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        seed_dir(
            base,
            &sanitize_key_for_dir("agent:main:dm:twice"),
            "agent:main:dm:twice",
        )
        .await;
        let peer = base.join(sanitize_key_for_dir("agent:main:peer:twice"));
        tokio::fs::create_dir_all(&peer).await.unwrap();
        // A record of its own, not the alias re-keyed: two real records.
        tokio::fs::write(
            peer.join("metadata.json"),
            r#"{"key":"agent:main:peer:twice","owner_user_id":"u-other"}"#,
        )
        .await
        .unwrap();

        assert_eq!(normalize_session_dir_names(base).await, 0);
        let alias = base.join(sanitize_key_for_dir("agent:main:dm:twice"));
        assert_eq!(read_meta(&alias).await["key"], "agent:main:dm:twice");
    }

    /// A fold interrupted after the canonical record was published (the alias
    /// still holds its record and a file the canonical dir lacks) is finished
    /// on the next startup, not mistaken for two records.
    #[tokio::test]
    async fn an_interrupted_fold_is_finished_on_the_next_startup() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let alias = base.join(sanitize_key_for_dir("agent:main:dm:cut"));
        tokio::fs::create_dir_all(&alias).await.unwrap();
        tokio::fs::write(
            alias.join("metadata.json"),
            r#"{"key":"agent:main:dm:cut","owner_user_id":"u-owner"}"#,
        )
        .await
        .unwrap();
        tokio::fs::write(alias.join("checkpoint.json"), "only here\n")
            .await
            .unwrap();
        let peer = base.join(sanitize_key_for_dir("agent:main:peer:cut"));
        tokio::fs::create_dir_all(&peer).await.unwrap();
        tokio::fs::write(peer.join("transcript.jsonl"), "conversation\n")
            .await
            .unwrap();
        // The state a crash leaves right after the record was published.
        tokio::fs::write(
            peer.join("metadata.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "key": "agent:main:peer:cut",
                "owner_user_id": "u-owner",
            }))
            .unwrap(),
        )
        .await
        .unwrap();

        assert_eq!(normalize_session_dir_names(base).await, 1);
        assert_eq!(
            tokio::fs::read_to_string(peer.join("checkpoint.json"))
                .await
                .unwrap(),
            "only here\n",
            "the file left behind reaches the canonical dir"
        );
        assert!(!alias.exists(), "the emptied alias dir is removed");
        assert_eq!(normalize_session_dir_names(base).await, 0, "idempotent");
    }

    /// A per-channel DM (`agent:a:<channel>:dm:p`) is its own key, not an alias.
    #[tokio::test]
    async fn a_per_channel_dm_is_not_an_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let key = "agent:main:telegram:dm:u1";
        seed_dir(base, &sanitize_key_for_dir(key), key).await;
        assert_eq!(normalize_session_dir_names(base).await, 0);
        assert!(base.join(sanitize_key_for_dir(key)).exists());
    }
}

#[cfg(test)]
mod repair_tests {
    use super::*;
    use crate::gateway::session_store::file_backend::sanitize_key_for_dir;

    fn msg(id: &str, role: &str, content: &str, timestamp: i64) -> MessageRecord {
        MessageRecord {
            id: id.to_string(),
            role: role.to_string(),
            content: content.to_string(),
            timestamp,
            metadata: None,
            input_tokens: 0,
            output_tokens: 0,
            tool_call_id: None,
            tool_name: None,
        }
    }

    async fn seed_session(
        base: &Path,
        dir_name: &str,
        metadata: &str,
        messages: &[MessageRecord],
    ) -> std::path::PathBuf {
        // `dir_name` is a session KEY, and production never joins one raw: on
        // Windows `:` is illegal in a filename (os error 123), so `session_dir`
        // routes every key through `sanitize_key_for_dir`. Seeding with the raw
        // key made these four tests fail on Windows only — the fixture was
        // building a path production cannot produce.
        let dir = base.join(sanitize_key_for_dir(dir_name));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(dir.join("metadata.json"), metadata)
            .await
            .unwrap();
        if !messages.is_empty() {
            let mut body = String::new();
            for m in messages {
                body.push_str(&serde_json::to_string(m).unwrap());
                body.push('\n');
            }
            tokio::fs::write(dir.join("transcript.jsonl"), body)
                .await
                .unwrap();
        }
        dir
    }

    fn full_meta_json(last_active_at: i64) -> String {
        serde_json::to_string_pretty(&SessionMetadata {
            key: "agent:main:main:s1".to_string(),
            agent_id: "main".to_string(),
            session_type: "main".to_string(),
            created_at: 1_784_900_000,
            last_active_at,
            message_count: 3,
            ..Default::default()
        })
        .unwrap()
    }

    /// The headline regression: a legacy ms-stamped session outranks every
    /// seconds-stamped one in the descending sort, pinning new conversations
    /// below the fold. After repair it must read as seconds.
    #[tokio::test]
    async fn millisecond_last_active_at_is_normalized_to_seconds() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let dir = seed_session(
            base,
            "agent:main:main:s1",
            &full_meta_json(1_785_082_006_020), // ms, the legacy damage
            &[],
        )
        .await;

        let report = repair_session_metadata(base).await;
        assert_eq!(report.timestamps_normalized, 1);

        let repaired: SessionMetadata = serde_json::from_str(
            &tokio::fs::read_to_string(dir.join("metadata.json"))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(repaired.last_active_at, 1_785_082_006);
        // Nothing else moves.
        assert_eq!(repaired.created_at, 1_784_900_000);
        assert_eq!(repaired.message_count, 3);
    }

    /// Seconds-stamped files are byte-stable: the pass is idempotent and does
    /// not touch healthy metadata.
    #[tokio::test]
    async fn seconds_last_active_at_is_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let original = full_meta_json(1_785_082_006);
        let dir = seed_session(base, "agent:main:main:s1", &original, &[]).await;

        let report = repair_session_metadata(base).await;
        assert_eq!(report, MetadataRepairReport::default());
        assert_eq!(
            tokio::fs::read_to_string(dir.join("metadata.json"))
                .await
                .unwrap(),
            original
        );
    }

    /// A torn document with an intact transcript gets a rebuilt metadata whose
    /// answers all come from the transcript — and the listing parse succeeds.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn torn_metadata_is_rebuilt_from_transcript() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        // The exact damage shape caught in production: a complete JSON
        // document followed by the tail of an older, longer one.
        let torn = format!(
            "{}\n  \"estimated_cost_usd\": 0.17\n}}",
            full_meta_json(1_785_082_006).trim_end_matches('}')
        );
        let messages = [
            msg("m1", "user", "帮我写一个贪吃蛇游戏", 1_785_082_000_000), // ms row
            msg(
                "m2",
                "assistant",
                "已完成，见 index.html",
                1_785_082_006_000,
            ),
        ];
        let dir = seed_session(base, "agent:main:main:s1", &torn, &messages).await;

        let report = repair_session_metadata(base).await;
        assert_eq!(report.rebuilt_from_transcript, 1);

        let repaired: SessionMetadata = serde_json::from_str(
            &tokio::fs::read_to_string(dir.join("metadata.json"))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(repaired.key, "agent:main:main:s1");
        assert_eq!(repaired.agent_id, "main");
        assert_eq!(repaired.session_type, "main");
        assert_eq!(repaired.message_count, 2);
        assert_eq!(
            repaired.derived_title.as_deref(),
            Some("帮我写一个贪吃蛇游戏")
        );
        assert_eq!(
            repaired.last_message_preview.as_deref(),
            Some("已完成，见 index.html")
        );
        // Mixed-unit transcript rows resolve through `instant()` — seconds out.
        assert_eq!(repaired.last_active_at, 1_785_082_006);
        assert_eq!(repaired.created_at, 1_785_082_000);
        // Unrecoverable counters stay at defaults, not invented values.
        assert_eq!(repaired.total_tokens, 0);
    }

    #[tokio::test]
    async fn lossy_windows_recovery_preserves_unknown_history_and_frees_the_channel() {
        use crate::gateway::router::SessionKey;
        use crate::gateway::session_store::{file_backend::FileSessionStoreConfig, SessionStore};
        let name = "agent_main_main_s1";
        let previously_repaired = serde_json::to_string(&SessionMetadata {
            key: name.into(),
            agent_id: "main".into(),
            session_type: "ephemeral".into(),
            ..Default::default()
        })
        .unwrap();
        for original in ["{torn", &previously_repaired] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path();
            let dir = seed_session(
                base,
                name,
                original,
                &[msg("old", "user", "older", 1_785_082_000)],
            )
            .await;
            let transcript = std::fs::read(dir.join("transcript.jsonl")).unwrap();
            let report = repair_session_metadata(base).await;
            assert_eq!(report.quarantined, 1);
            assert!(!dir.exists());
            let archive = std::fs::read_dir(base.join(".recovered"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path()
                .join(name);
            assert_eq!(
                std::fs::read(archive.join("transcript.jsonl")).unwrap(),
                transcript
            );
            assert_eq!(
                std::fs::read_to_string(archive.join("metadata.json")).unwrap(),
                original
            );
            let store = FileSessionStore::new(FileSessionStoreConfig {
                base_dir: base.into(),
                ..Default::default()
            })
            .unwrap();
            let key = SessionKey::main("main").with_epoch(1);
            let alias = SessionKey::parse("agent:main_main:s1").unwrap();
            #[cfg(unix)]
            {
                // Resolve both real keys to the same physical directory, as on Windows.
                std::fs::create_dir(&dir).unwrap();
                for candidate in [&key, &alias] {
                    std::os::unix::fs::symlink(&dir, base.join(candidate.to_key_string())).unwrap();
                }
            }
            store.get_or_create(&key).await.unwrap();
            store
                .append_message(&key, msg("new", "user", "new", 1_785_082_100))
                .await
                .unwrap();
            assert_eq!(
                repair_session_metadata(base).await,
                MetadataRepairReport::default()
            );
            let history = store.get_history(&key, None).await.unwrap();
            assert_eq!(history.len(), 1);
            assert_eq!(history[0].content, "new");
            assert_eq!(store.chat_binding(&key).await.unwrap(), None);
            assert_eq!(
                std::fs::read(archive.join("transcript.jsonl")).unwrap(),
                transcript
            );
            assert!(dir.join("metadata.json").exists());
            assert!(store.get_or_create(&alias).await.is_err());
        }
    }

    #[tokio::test]
    async fn lossy_windows_recovery_concurrent_aliases_cannot_share_history() {
        use crate::gateway::router::SessionKey;
        use crate::gateway::session_store::{
            error::SessionStoreError,
            file_backend::{FileSessionStoreConfig, WINDOWS_SESSION_DIRS},
            SessionStore,
        };

        WINDOWS_SESSION_DIRS
            .scope((), async {
                for alias in ["agent:main_main:s1", "agent:main_main:S1"] {
                    let tmp = tempfile::tempdir().unwrap();
                    let config = FileSessionStoreConfig {
                        base_dir: tmp.path().to_owned(),
                        ..Default::default()
                    };
                    let dir = seed_session(
                        tmp.path(),
                        "agent_main_main_s1",
                        "{torn",
                        &[msg("private", "user", "quarantined", 1_785_082_000)],
                    )
                    .await;
                    assert_eq!(repair_session_metadata(tmp.path()).await.quarantined, 1);
                    assert!(!dir.exists());
                    let store = FileSessionStore::new(config.clone()).unwrap();
                    let a = SessionKey::parse("agent:main:main:s1").unwrap();
                    let b = SessionKey::parse(alias).unwrap();
                    assert_eq!(b.to_key_string(), alias);
                    let (left, right) =
                        tokio::join!(store.get_or_create(&a), store.get_or_create(&b));
                    assert_ne!(left.is_ok(), right.is_ok(), "{left:?} {right:?}");
                    let (winner, loser) = if left.is_ok() { (&a, &b) } else { (&b, &a) };
                    let row = msg("new", "user", "winner only", 1_785_082_100);
                    store.append_message(winner, row.clone()).await.unwrap();
                    drop(store);

                    let store = FileSessionStore::new(config).unwrap();
                    assert_eq!(
                        store.get_metadata(winner).await.unwrap().unwrap().key,
                        winner.to_key_string()
                    );
                    assert!(matches!(
                        store.get_metadata(loser).await,
                        Err(SessionStoreError::NotFound(_)) | Ok(None)
                    ));
                    assert!(matches!(
                        store.get_history(loser, None).await,
                        Err(SessionStoreError::NotFound(_))
                    ));
                    assert!(store.transcript_file(loser).is_none());
                    assert!(store.append_message(loser, row.clone()).await.is_err());
                    assert!(write_batch(&store, &loser.to_key_string(), &[row])
                        .await
                        .is_err());
                    assert!(!store
                        .delete_session(loser)
                        .await
                        .is_ok_and(|result| result.deleted));
                    let history = store.get_history(winner, None).await.unwrap();
                    assert_eq!(history.len(), 1);
                    assert_eq!(history[0].content, "winner only");
                }
            })
            .await;
    }

    #[tokio::test]
    async fn lossy_windows_recovery_append_cannot_leave_unclaimed_history() {
        use crate::gateway::router::SessionKey;
        use crate::gateway::session_store::{
            file_backend::{FileSessionStoreConfig, WINDOWS_SESSION_DIRS},
            SessionStore,
        };

        WINDOWS_SESSION_DIRS
            .scope((), async {
                let tmp = tempfile::tempdir().unwrap();
                let store = FileSessionStore::new(FileSessionStoreConfig {
                    base_dir: tmp.path().to_owned(),
                    ..Default::default()
                })
                .unwrap();
                let a = SessionKey::main("main").with_epoch(1);
                let b = SessionKey::parse("agent:main_main:s1").unwrap();
                let row = msg("private", "user", "first append", 1_785_082_100);
                assert!(
                    write_batch(&store, &a.to_key_string(), std::slice::from_ref(&row))
                        .await
                        .is_err()
                );
                store.append_message(&a, row).await.unwrap();
                assert!(store.get_or_create(&b).await.is_err());
                assert_eq!(store.get_history(&a, None).await.unwrap().len(), 1);
            })
            .await;
    }

    /// A torn document with no transcript at all cannot be rebuilt — it is
    /// quarantined so `list_sessions` stops warning on every poll, and the
    /// evidence stays on disk.
    #[tokio::test]
    async fn torn_metadata_without_transcript_is_quarantined() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let dir = seed_session(base, "agent:main:heartbeat:hb-1", "{not json", &[]).await;

        let report = repair_session_metadata(base).await;
        assert_eq!(report.quarantined, 1);
        assert!(!dir.join("metadata.json").exists());
        if cfg!(windows) {
            assert!(!dir.exists());
            assert_eq!(
                repair_session_metadata(base).await,
                MetadataRepairReport::default()
            );
            return;
        }
        assert_eq!(
            tokio::fs::read_to_string(dir.join("metadata.json.corrupt"))
                .await
                .unwrap(),
            "{not json"
        );

        // Idempotent: a second run has nothing left to quarantine.
        let second = repair_session_metadata(base).await;
        assert_eq!(second, MetadataRepairReport::default());
    }

    /// Directories without metadata.json (`.archive`, scratch dirs) are not
    /// the pass's business.
    #[tokio::test]
    async fn dirs_without_metadata_are_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        tokio::fs::create_dir_all(base.join(".archive"))
            .await
            .unwrap();

        let report = repair_session_metadata(base).await;
        assert_eq!(report, MetadataRepairReport::default());
    }
}
