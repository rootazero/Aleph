use super::types::ChatBindingRecord;
use crate::gateway::router::DesktopChat;
use aleph_protocol::chat_handoff::{AgentBinding, SwitchAgent};
use async_trait::async_trait;
use std::path::PathBuf;
use tracing::{debug, info, warn};

use super::thinking::{self, ThinkingChange, ThinkingSnapshot};
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::router::SessionKey;
use crate::gateway::session_manager::{SessionIdentityMeta, SessionState};
use crate::gateway::session_store::error::SessionStoreError;
use crate::gateway::session_store::types::{
    CheckpointSummary, DeleteResult, MessageRecord, SearchHit, SessionChangedEvent, SessionFilter,
    SessionMetadata, SessionPatch, SessionPreview, TruncateResult,
};
use crate::gateway::session_store::{RunBill, SessionStore, StampOutcome};
use crate::projects::{DirectoryBinding, SelectedDirectory};
use crate::sync_primitives::Arc;

pub(crate) mod meta;
mod shell_session;
mod transcript_index;
#[cfg(test)]
mod transcript_index_tests;
pub use meta::ChannelShellSession;
#[doc(hidden)]
pub use shell_session::{ShellSessionGuard, ShellSessionIdentity};

#[cfg(all(test, windows))]
mod archive_diagnostics_tests;

// Six retries allow brief Windows handle contention to clear without making
// a lasting permission denial unbounded (1575ms total planned backoff).
const ARCHIVE_SHARING_BACKOFF_MS: [u64; 6] = [25, 50, 100, 200, 400, 800];

#[derive(Debug, PartialEq, Eq)]
enum ArchiveRenameFailure {
    Collision,
    SharingConflict,
    Terminal,
}

fn archive_rename_failure(
    error: &std::io::Error,
    destination_exists: bool,
) -> ArchiveRenameFailure {
    // Windows can report ACCESS_DENIED for an occupied destination too.
    if destination_exists {
        return ArchiveRenameFailure::Collision;
    }
    if cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33)) {
        return ArchiveRenameFailure::SharingConflict;
    }
    ArchiveRenameFailure::Terminal
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static WINDOWS_SESSION_DIRS: ();
}

/// Sanitize a session key into a filesystem-safe directory name.
///
/// Path separators and NUL are replaced on every platform. On Windows the
/// additional NTFS-reserved characters `:*?"<>|` are also replaced — session
/// keys use `:` as a separator (e.g. `agent:main:reflect`), which is illegal in
/// a Windows filename (os error 123). POSIX names stay byte-for-byte stable so
/// existing on-disk sessions remain locatable.
///
/// Single source of truth for `session_dir`, `get_current_epoch`, and the
/// startup directory-name normalization migration
/// (`session_store::migration::normalize_session_dir_names`).
pub(crate) fn sanitize_key_for_dir(key: &str) -> String {
    #[cfg(all(test, not(windows)))]
    if WINDOWS_SESSION_DIRS.try_with(|_| ()).is_ok() {
        return epoch_tests::sanitize_windows_style(key).to_ascii_lowercase();
    }
    // Path separators + NUL are unsafe in a dir name on every platform.
    #[cfg(not(windows))]
    {
        key.replace(['/', '\\', '\0'], "_")
    }
    // Windows additionally forbids `:*?"<>|`; session keys use `:` as a
    // separator, so those are mapped too. POSIX names stay byte-for-byte
    // stable (the branch above) so existing on-disk sessions remain locatable.
    #[cfg(windows)]
    {
        key.replace(['/', '\\', '\0'], "_")
            .replace([':', '*', '?', '"', '<', '>', '|'], "_")
    }
}

fn directory_comparison_name(name: String) -> String {
    #[cfg(windows)]
    let name = name.trim_end_matches(['.', ' ']).to_owned();
    #[cfg(any(windows, target_os = "macos"))]
    let name = name.to_lowercase();
    name
}

/// A session directory name does NOT identify its session key on Windows, and
/// nothing may treat it as one there.
///
/// On POSIX the forward map only touches characters (`/`, `\\`, NUL) a session
/// key cannot contain, so the name IS the key and reading it as one is right.
///
/// On Windows [`sanitize_key_for_dir`] also sends `:` — the key's own separator
/// — to `_`, which is legal inside an agent id. The projection is therefore
/// many-to-one and NOT invertible: `agent:main:main:s1` (a main session at
/// epoch 1) and `agent:main_main:s1` (an agent literally named `main_main`) are
/// different keys that both land on `agent_main_main_s1`, and the name cannot
/// say which was written. `two_real_keys_collide_on_one_windows_dir_name` holds
/// that fact down.
///
/// So there is no inverse to write, and two attempts at one have now been
/// removed. The first proposed the all-`_`-to-`:` reading and validated it by
/// projecting back onto the name — a test EVERY candidate passes by
/// construction, so it accepted a wrong key with full confidence. The second
/// enumerated the readings and required a unique one; that is sound, and it
/// declines on the ordinary shapes above, which makes it a predicate that is
/// false on every real input — the same thing as not being there, but shaped
/// like a feature.
///
/// Startup repair preserves ambiguous histories separately under `.recovered`.

/// Read the epoch of a session directory `name` given the already-sanitized
/// base `pattern`. Returns `Some(n)` only when `name` is `pattern` followed by
/// a distinct `<sep>s{n}` epoch segment; `None` for the epoch-0 base dir or an
/// unrelated sibling.
///
/// The separator is `:` on POSIX but `_` on Windows, where
/// [`sanitize_key_for_dir`] maps `:`→`_` — so a Windows dir name (e.g.
/// `agent_main_main_s7`) contains **no literal `:`**. Splitting on `:` alone
/// (the previous implementation) therefore never found the suffix on Windows
/// and always reported epoch 0, so the router resolved every "new chat" to
/// `:s1` and merged it into the existing conversation. Requiring the leading
/// separator also stops a sibling like `agent_main_mains5` from being misread
/// as epoch 5.
/// The parse itself lives on [`SessionKey::epoch_after_base`] so the SQLite
/// backend answers `get_current_epoch` with the SAME rule — it used to have its
/// own, unanchored, newest-created-wins version, and the two disagreed about
/// the same data.
fn epoch_from_dir_name(pattern: &str, name: &str) -> Option<u32> {
    // Both separators: a directory name has been through `sanitize_key_for_dir`,
    // which maps `:`→`_` on Windows.
    SessionKey::epoch_after_base(pattern, name, &[':', '_'])
}

/// The directory holding `session_key`'s files under `base_dir` — the ONE
/// spelling of it. [`FileSessionStore::session_dir`] (metadata, checkpoints)
/// and [`transcript_file`] both go through it, so changing the forward map
/// moves every file of a session together.
pub(crate) fn session_dir_for(base_dir: &std::path::Path, session_key: &str) -> PathBuf {
    base_dir.join(sanitize_key_for_dir(session_key))
}

/// The transcript file for `session_key` under `base_dir`, whether or not it
/// exists yet. The store reads and writes through it.
fn transcript_file(base_dir: &std::path::Path, session_key: &str) -> PathBuf {
    session_dir_for(base_dir, session_key).join("transcript.jsonl")
}

/// The transcript under `base_dir` a hook can open, if there is one.
///
/// `Some` only when the file exists — nothing is on disk before the first
/// line is written, and a hook must only see the exact session it requested.
/// The store answers through this with
/// its OWN `base_dir` ([`SessionStore::transcript_file`]), never a
/// re-derived default location.
pub(crate) fn transcript_path_under(
    base_dir: &std::path::Path,
    session_key: &str,
) -> Option<PathBuf> {
    let dir = session_dir_for(base_dir, session_key);
    let path = dir.join("transcript.jsonl");
    if !path.is_file() {
        return None;
    }
    let bytes = std::fs::read(dir.join("metadata.json")).ok()?;
    let meta: SessionMetadata = serde_json::from_slice(&bytes).ok()?;
    (meta.key == session_key).then_some(path)
}

#[derive(Debug, Clone)]
pub struct FileSessionStoreConfig {
    pub base_dir: PathBuf,
    pub max_messages: usize,
    pub compaction_keep: usize,
    pub session_expiry_secs: u64,
}

impl Default for FileSessionStoreConfig {
    fn default() -> Self {
        Self {
            base_dir: crate::utils::paths::get_data_dir()
                .unwrap_or_else(|_| PathBuf::from("/tmp/aleph"))
                .join("sessions"),
            max_messages: 100,
            compaction_keep: 50,
            session_expiry_secs: 30 * 24 * 60 * 60,
        }
    }
}

pub struct FileSessionStore {
    thinking: thinking::Cache,
    config: FileSessionStoreConfig,
    event_bus: crate::sync_primitives::RwLock<Option<Arc<GatewayEventBus>>>,
    /// Optional raw-memory writer for the session-end emit (Spec 1 G3-A).
    /// When set, `close_session` captures the conversation tail and fires
    /// `emit_session_end_raw`, mirroring the `SQLite` `SessionManager` path so
    /// the file backend also drives session-end summarization / reflection /
    /// profile synthesis. `None` (the default) keeps the legacy behaviour.
    raw_memory_writer: Option<Arc<dyn crate::memory::store::raw_memory::RawMemoryStore>>,
    memory_runtime: Option<std::sync::Weak<crate::memory::runtime::MemoryRuntime>>,
    /// Per-directory locks for `metadata.json`. Everything that writes goes
    /// through these — see the [`meta`] module doc for why.
    compression: crate::sync_primitives::KeyedAsyncLocks<u64>,
    metadata_locks: meta::MetaLocks,
    transcript_indexes: transcript_index::TranscriptIndexes,
    #[cfg(test)]
    transcript_reads: std::sync::atomic::AtomicUsize,
}

impl FileSessionStore {
    pub const fn config(&self) -> &FileSessionStoreConfig {
        &self.config
    }
}

/// How far back [`FileSessionStore::sweep_archive_events`] replays delete
/// events for archived sessions. See the method's doc comment.
const ARCHIVE_SWEEP_DAYS: i64 = 7;

impl FileSessionStore {
    pub fn new(config: FileSessionStoreConfig) -> Result<Self, SessionStoreError> {
        std::fs::create_dir_all(&config.base_dir).map_err(|e| {
            SessionStoreError::DatabaseError(format!("Failed to create sessions dir: {e}"))
        })?;
        info!("FileSessionStore initialized: {:?}", config.base_dir);
        Ok(Self {
            thinking: thinking::load_file(&config.base_dir)?,
            config,
            event_bus: crate::sync_primitives::RwLock::new(None),
            raw_memory_writer: None,
            memory_runtime: None,
            compression: Default::default(),
            metadata_locks: meta::MetaLocks::new(),
            transcript_indexes: transcript_index::TranscriptIndexes::default(),
            #[cfg(test)]
            transcript_reads: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    pub fn with_event_bus(self, bus: Arc<GatewayEventBus>) -> Self {
        *self.event_bus.write().unwrap_or_else(|e| e.into_inner()) = Some(bus);
        self
    }

    /// Re-emit `sessions.changed(reason="delete")` for sessions archived by
    /// a previous run whose delete event may never have reached subscribers.
    ///
    /// `delete_session` renames the session dir into `.archive/<date>/` and
    /// then emits the delete event. The two steps are adjacent but not
    /// atomic: a crash in the (tiny, synchronous) window between them leaves
    /// the session archived — correctly gone from `list_sessions` — while
    /// connected Panels never receive the delete frame and keep showing the
    /// conversation until their next full refresh. This sweep closes that
    /// window on the next boot: for every archive entry from the last
    /// `ARCHIVE_SWEEP_DAYS` days it re-reads the archived `metadata.json`
    /// (the dir name is sanitized and NOT reliably reversible, so the
    /// original key comes from the file) and re-emits the delete event.
    /// The event is idempotent for Panels (removing an already-absent entry
    /// is a no-op), so replaying recent archives on every boot is safe.
    pub async fn sweep_archive_events(&self) {
        let archive_root = self.config.base_dir.join(".archive");
        let mut dates = match tokio::fs::read_dir(&archive_root).await {
            Ok(d) => d,
            Err(_) => return, // no archive dir — nothing to sweep
        };
        let cutoff = chrono::Utc::now() - chrono::Duration::days(ARCHIVE_SWEEP_DAYS);
        let mut swept = 0usize;
        while let Ok(Some(date_entry)) = dates.next_entry().await {
            let date_name = date_entry.file_name().to_string_lossy().to_string();
            // Only sweep recent archives: older ones predate any plausible
            // live Panel session list, and re-emitting years of deletes is
            // pure noise on every boot.
            let Ok(date) = chrono::NaiveDate::parse_from_str(&date_name, "%Y-%m-%d") else {
                continue;
            };
            let Some(date_dt) = date.and_hms_opt(0, 0, 0) else {
                continue;
            };
            if chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(date_dt, chrono::Utc)
                < cutoff
            {
                continue;
            }
            let mut keys = match tokio::fs::read_dir(date_entry.path()).await {
                Ok(k) => k,
                Err(_) => continue,
            };
            while let Ok(Some(key_entry)) = keys.next_entry().await {
                let meta_path = key_entry.path().join("metadata.json");
                let Ok(contents) = tokio::fs::read_to_string(&meta_path).await else {
                    continue;
                };
                let Ok(meta) = serde_json::from_str::<SessionMetadata>(&contents) else {
                    continue;
                };
                self.emit_session_changed(&meta.key, "delete", None);
                swept += 1;
            }
        }
        if swept > 0 {
            info!(
                swept,
                "Re-emitted delete events for recently archived sessions (crash-window sweep)"
            );
        }
    }

    /// Inject the raw-memory writer that `close_session` uses to emit
    /// session-end raws (Spec 1 G3-A). Without it, session close is silent —
    /// session-end summarizer / reflector / profile synthesizer never fire.
    pub fn with_raw_memory_writer(
        mut self,
        writer: Arc<dyn crate::memory::store::raw_memory::RawMemoryStore>,
    ) -> Self {
        self.raw_memory_writer = Some(writer);
        self
    }

    /// Attach the canonical Memory source without extending its lifetime.
    #[must_use]
    pub fn with_memory_runtime(
        mut self,
        runtime: &Arc<crate::memory::runtime::MemoryRuntime>,
    ) -> Self {
        self.memory_runtime = Some(Arc::downgrade(runtime));
        self
    }

    fn emit_session_changed(&self, key: &str, reason: &str, meta: Option<&SessionMetadata>) {
        let bus_opt = self
            .event_bus
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(bus) = bus_opt {
            let (meta, deleted_ownership) = if reason == "delete" {
                (
                    None,
                    meta.map(crate::gateway::event_visibility::SessionOwnership::of),
                )
            } else {
                (meta, None)
            };
            let event = SessionChangedEvent {
                session_key: key.to_string(),
                reason: reason.to_string(),
                ts: chrono::Utc::now().timestamp_millis(),
                updated_at: chrono::Utc::now().timestamp_millis(),
                session_id: None,
                kind: meta.map(|m| m.session_type.clone()),
                channel: meta.and_then(|m| m.origin_channel()),
                label: meta.and_then(|m| m.label.clone()),
                display_name: meta.and_then(|m| m.derived_title.clone()),
                total_tokens: meta.map_or(0, |m| m.total_tokens),
                model: meta.and_then(|m| m.model.clone()),
                status: meta.and_then(|m| m.state.map(|s| s.to_string())),
                compacted: meta.is_some_and(|m| m.compaction_count > 0),
            };
            let topic_event = crate::gateway::event_bus::TopicEvent::new(
                "sessions.changed",
                serde_json::to_value(&event).unwrap_or(serde_json::Value::Null),
            );
            let _ = bus.publish_json(&topic_event);
            if reason == "delete" {
                if let Some(ownership) = deleted_ownership {
                    let _ = bus.publish_session_deleted(key, ownership);
                }
                return;
            }

            // The frame the clients actually listen for.
            //
            // `sessions.changed` is a raw string topic, so it gets no
            // `stream.*` method and never reaches the Panel's `run.*` handler;
            // repo-wide it has no subscriber at all. The SQLite twin publishes
            // `SessionUpdated` instead (`session_manager::ops::emit`), and that
            // is the one the sidebar handles — so on the DEFAULT (file) backend
            // a delete / reset / patch / close simply never reached a second
            // tab, a second device, or the composer pills, until a full reload.
            //
            // Same payload semantics as the SQLite twin, stated there: a
            // store-level change has no triggering channel and no triggering
            // run, and a client reads that pair as "nobody ran anything" and
            // leaves its transcript alone.
            let _ = bus.publish_frame(&crate::gateway::events::GatewayEventFrame::SessionUpdated {
                session_key: key.to_string(),
                origin_channel: None,
                origin_run_id: None,
            });
        }
    }

    async fn remove_expired(&self, listed: &SessionMetadata) -> Result<bool, SessionStoreError> {
        let key = &listed.key;
        let Some((current, permit)) = self
            .metadata_locks
            .acquire_for_removal(key, &self.metadata_path(key))
            .await?
        else {
            return Ok(false);
        };
        if current.session_type != listed.session_type
            || current.created_at != listed.created_at
            || current.last_active_at != listed.last_active_at
        {
            return Ok(false);
        }
        thinking::before_revision_change(&self.config.base_dir, &self.thinking, key)?;
        self.transcript_indexes.invalidate(key);
        let dir = self.session_dir(key);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            std::fs::remove_dir_all(dir).is_ok()
        })
        .await
        .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))
    }

    fn session_dir(&self, key: &str) -> PathBuf {
        session_dir_for(&self.config.base_dir, key)
    }

    fn metadata_path(&self, key: &str) -> PathBuf {
        self.session_dir(key).join("metadata.json")
    }

    /// `transcript.jsonl`.
    ///
    /// Every whole-file rewrite of it goes through
    /// [`crate::utils::atomic_write::atomic_write_file`], never `fs::write`.
    /// `fs::write` is create+truncate+write_all, and the truncate and the write
    /// are separately observable: a concurrent `append_message` landing between
    /// them leaves a transcript that is one document's tail welded onto
    /// another's head. That is the defect `metadata.json` was fixed for
    /// (`meta.rs`), one file over, on the file that IS the user's conversation.
    /// Atomicity guarantees the survivor is a COMPLETE document — not that no
    /// update is lost. Losing an update needs a lock held across the read AND
    /// the write, and the scope of that here is deliberately partial:
    ///
    /// - `append_message` and `stamp_and_bill_in_range` DO hold the
    ///   session's [`Self::lock_metadata`] guard across their whole operation.
    ///   Those two are the pair that runs on every turn of every run on the
    ///   default backend, so their race is a routine event rather than a rare
    ///   one, and it costs the user's newest message.
    /// - `truncate_messages`, `retire_from`, `restore_checkpoint` and
    ///   `branch_from_checkpoint` do NOT. They are operator-initiated,
    ///   one-at-a-time administrative rewrites; the honest statement is that
    ///   this is a bounded gap, not that it is closed. Extending the guard to
    ///   them is cheap and is the obvious next step — the reason it is not done
    ///   here is scope, not a ruling.
    ///
    /// The lock is named for `metadata.json` because that is what it was built
    /// for, but it is the SESSION's write lock: one key, both files.
    fn transcript_path(&self, key: &str) -> PathBuf {
        transcript_file(&self.config.base_dir, key)
    }

    fn checkpoint_dir(&self, key: &str) -> PathBuf {
        self.session_dir(key).join("checkpoints")
    }

    fn checkpoint_path(&self, key: &str, checkpoint_id: &str) -> PathBuf {
        self.checkpoint_dir(key)
            .join(format!("{checkpoint_id}.jsonl"))
    }

    /// Read a session's metadata **without** taking its lock.
    ///
    /// For readers. Anything that reads in order to write back must go through
    /// [`Self::lock_metadata`] instead — the read and the write have to be one
    /// critical section or two overlapping updates silently revert one
    /// another. That is not a convention you have to remember: there is no way
    /// to turn what this returns into a write. `meta::MetaGuard` is the only
    /// thing that can produce one, and `lock_metadata` is the only thing that
    /// can produce a guard.
    ///
    /// An unparseable document is an error, never `Ok(None)`: "this session
    /// does not exist" and "this session's file is damaged" must not collapse
    /// into the same answer, which is precisely what made the torn-write bug
    /// this module now guards against so expensive to find.
    pub(crate) async fn read_metadata(
        &self,
        key: &str,
    ) -> Result<Option<SessionMetadata>, SessionStoreError> {
        let meta = meta::read(&self.metadata_path(key)).await?;
        if meta.as_ref().is_some_and(|m| m.key != key) {
            return Err(SessionStoreError::NotFound(key.to_owned()));
        }
        Ok(meta)
    }

    /// Take a session's metadata lock and read the document under it.
    ///
    /// The only path to a write. Mutate through the guard and `commit()` it;
    /// drop it without committing to write nothing. See the [`meta`] module
    /// doc for what the lock is for and why its scope is one process.
    pub(crate) async fn lock_metadata(
        &self,
        key: &str,
    ) -> Result<meta::MetaGuard, SessionStoreError> {
        self.metadata_locks.lock(key, self.metadata_path(key)).await
    }

    // NOTE: `write_checkpoint` is gone with the destructive `compact` that was
    // its only caller. Checkpoints existed to make that deletion undoable;
    // manual `/compact` deletes nothing, so there is nothing to snapshot. The
    // readers (`list_checkpoints` / `restore_checkpoint` /
    // `branch_from_checkpoint`, and their `sessions.compaction.*` RPCs) are
    // kept and simply observe an empty set — they were already `Unsupported`
    // on the default SQLite backend, so no default deployment changes.

    pub(crate) async fn read_checkpoint(
        &self,
        key: &str,
        checkpoint_id: &str,
    ) -> Result<Vec<MessageRecord>, SessionStoreError> {
        let path = self.checkpoint_path(key, checkpoint_id);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let contents = tokio::fs::read_to_string(&path).await.map_err(|e| {
            SessionStoreError::DatabaseError(format!("Read checkpoint failed: {e}"))
        })?;
        let mut messages: Vec<MessageRecord> = Vec::new();
        for line in contents.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(msg) = serde_json::from_str::<MessageRecord>(line) {
                messages.push(msg);
            }
        }
        Ok(messages)
    }

    pub(crate) async fn append_transcript(
        &self,
        key: &str,
        msg: &MessageRecord,
    ) -> Result<(), SessionStoreError> {
        self.transcript_indexes.invalidate(key);
        let dir = self.session_dir(key);
        tokio::fs::create_dir_all(&dir).await.map_err(|e| {
            SessionStoreError::DatabaseError(format!("Failed to create session dir: {e}"))
        })?;
        let path = self.transcript_path(key);
        let line = serde_json::to_string(msg).map_err(|e| {
            SessionStoreError::DatabaseError(format!("Failed to serialize message: {e}"))
        })?;
        let line = format!("{line}\n");
        let mut f = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await
            .map_err(|e| {
                SessionStoreError::DatabaseError(format!("Open transcript failed: {e}"))
            })?;
        f.write_all(line.as_bytes()).await.map_err(|e| {
            SessionStoreError::DatabaseError(format!("Write transcript failed: {e}"))
        })?;
        // tokio::fs::File buffers writes and does not flush on drop (Drop is not
        // async); flush so an immediately-following read_transcript sees the row.
        f.flush().await.map_err(|e| {
            SessionStoreError::DatabaseError(format!("Flush transcript failed: {e}"))
        })?;
        Ok(())
    }

    pub(crate) async fn read_transcript(
        &self,
        key: &str,
        limit: Option<usize>,
    ) -> Result<Vec<MessageRecord>, SessionStoreError> {
        #[cfg(test)]
        self.transcript_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = self.transcript_path(key);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let contents = tokio::fs::read_to_string(&path).await.map_err(|e| {
            SessionStoreError::DatabaseError(format!("Read transcript failed: {e}"))
        })?;
        let mut messages: Vec<MessageRecord> = Vec::new();
        for line in contents.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(msg) = serde_json::from_str::<MessageRecord>(line) {
                messages.push(msg);
            }
        }
        // The file is an APPEND log, so what was just parsed is in insert
        // order — which stopped being the conversation's order when the
        // projector learned to heal holes below the newest row it had written.
        // A message recovered after a crash is appended last; without this it
        // reads last, at the bottom of the transcript rather than where it was
        // said. Same rule the SQLite backend pushes down as
        // `TRANSCRIPT_ANCHOR_SQL`; rows this backend did not project (legacy
        // transcripts, boot-time orphan notices) carry no seq and keep the
        // place they were inserted at.
        let key_owned = key.to_string();
        crate::session::projection::order_by_source_seq(&mut messages, |m| {
            crate::session::projection::parse_source_seq(&m.id, &key_owned)
        });
        // AFTER the ordering, never before: "the last N of the conversation"
        // and "the last N appended" are different SETS the moment a heal has
        // run, and taking the window first would answer the second question
        // and then sort it into looking like the first.
        if let Some(n) = limit {
            if messages.len() > n {
                messages = messages.split_off(messages.len() - n);
            }
        }
        Ok(messages)
    }

    /// Rewrite the whole transcript. Takes the session's `MetaGuard` by
    /// reference so it can only be called under the write lock — a whole-file
    /// rewrite without it silently loses a concurrent `append_message`.
    async fn write_transcript_locked(
        &self,
        _lock: &meta::MetaGuard,
        key_str: &str,
        messages: &[MessageRecord],
    ) -> Result<(), SessionStoreError> {
        self.transcript_indexes.invalidate(key_str);
        write_transcript_atomic(&self.transcript_path(key_str), messages).await?;
        self.transcript_indexes.insert(
            key_str,
            transcript_index::TranscriptIndex::from_rows(key_str, messages),
        );
        Ok(())
    }
}

/// Serialize `messages` as newline-joined JSON and write them atomically.
/// Centralised so the path-construction + error-mapping pair is one place —
/// `truncate_messages`, `delete_messages_from_seq`, `branch_from_checkpoint`,
/// and `restore_checkpoint` all redo the same five lines and the same
/// error string.
async fn write_transcript_atomic(
    path: &std::path::Path,
    messages: &[MessageRecord],
) -> Result<(), SessionStoreError> {
    let mut contents = String::new();
    for msg in messages {
        let line = serde_json::to_string(msg)
            .map_err(|e| SessionStoreError::DatabaseError(format!("Serialize failed: {e}")))?;
        contents.push_str(&line);
        contents.push('\n');
    }
    crate::utils::atomic_write::atomic_write_file(path, &contents)
        .await
        .map_err(|e| SessionStoreError::DatabaseError(format!("Write transcript failed: {e}")))
}

/// The metadata half of billing a run — the file twin of SQLite's
/// `session_manager::ops::add_usage`.
fn add_bill(meta: &mut SessionMetadata, bill: &RunBill) {
    meta.input_tokens += bill.input_tokens;
    meta.output_tokens += bill.output_tokens;
    meta.total_tokens += bill.input_tokens + bill.output_tokens;
    // The file backend serializes the whole struct, so unlike SQLite it
    // always HAD somewhere to put this — it just never had a writer.
    meta.estimated_cost_usd += bill.cost_usd;
    if let Some(coverage) = &bill.cost_coverage {
        meta.usage_cost_coverage
            .get_or_insert_with(Default::default)
            .merge(coverage);
    }
    if let Some(m) = &bill.model {
        meta.model = Some(m.clone());
    }
    if let Some(mp) = &bill.model_provider {
        meta.model_provider = Some(mp.clone());
    }
}

/// Take the `identity_meta` off `meta` (defaulting to an empty one when the
/// session was created before identity existed), hand `&mut` to `f`, and put
/// it back. Centralises the take-or-init dance so the four callers that
/// mutate a single `custom` key cannot drift on the empty-fallback shape.
fn with_identity_meta<R>(
    meta: &mut SessionMetadata,
    f: impl FnOnce(&mut SessionIdentityMeta) -> R,
) -> R {
    let mut identity = meta
        .identity_meta
        .take()
        .unwrap_or_else(|| SessionIdentityMeta::from_json_str(None));
    let out = f(&mut identity);
    meta.identity_meta = Some(identity);
    out
}

/// Construct a fresh `SessionMetadata` for the given key, with
/// `message_count` and `parent_session_key` supplied by the caller (a
/// brand-new session has neither, a branch-from-checkpoint has both).
/// Centralised so the two call sites cannot drift on a field — there are
/// ~22 fields and only the three caller-controlled ones differ.
fn new_session_meta(
    key: &SessionKey,
    message_count: i64,
    parent_session_key: Option<String>,
) -> SessionMetadata {
    let key_str = key.to_key_string();
    let agent_id = key.agent_id().to_string();
    let now = chrono::Utc::now().timestamp();
    SessionMetadata {
        key: key_str,
        agent_id,
        session_type: match key {
            SessionKey::Main { .. } => "main",
            SessionKey::DirectMessage { .. } => "peer",
            SessionKey::Task { .. } => "task",
            SessionKey::Ephemeral { .. } => "ephemeral",
            SessionKey::Group { .. } => "group",
            SessionKey::Subagent { .. } => "subagent",
        }
        .to_string(),
        created_at: now,
        last_active_at: now,
        message_count,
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
        parent_session_key,
        compaction_count: 0,
        ..Default::default()
    }
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static FAIL_NOTICE_CREATE: ();
}

#[async_trait]
impl SessionStore for FileSessionStore {
    fn thinking_default(&self, subject: &str) -> Option<crate::agents::thinking::ThinkLevel> {
        self.thinking.level(subject)
    }
    async fn thinking_snapshot(
        &self,
        subject: &str,
        key: &SessionKey,
        model: &str,
    ) -> Result<ThinkingSnapshot, SessionStoreError> {
        let guard = self.lock_metadata(&key.to_key_string()).await?;
        let meta = guard
            .existing()
            .ok_or_else(|| SessionStoreError::NotFound(key.to_key_string()))?;
        Ok(self.thinking.snapshot(meta, subject, model))
    }
    async fn save_thinking(
        &self,
        change: ThinkingChange,
    ) -> Result<ThinkingSnapshot, SessionStoreError> {
        #[cfg(test)]
        thinking::before_save().await;
        let guard = self.lock_metadata(&change.session.to_key_string()).await?;
        let cache = self.thinking.clone();
        let base = self.config.base_dir.clone();
        tokio::task::spawn_blocking(move || thinking::save_file(&base, &cache, guard, change))
            .await
            .map_err(thinking::db)?
    }
    async fn chat_route(
        &self,
        session: &str,
        change: super::chat_route::RouteChange<'_>,
    ) -> crate::error::Result<super::chat_route::ChatRoute> {
        use super::chat_route::route_error;
        let guard = self.lock_metadata(session).await.map_err(route_error)?;
        let path = self
            .session_dir(session)
            .join("workflow_routes")
            .join(change.key);
        let saved = match tokio::fs::read_to_string(&path).await {
            Ok(value) => Some(value),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(route_error(e)),
        };
        let (state, write) = change.apply(saved.as_deref())?;
        if let Some(value) = write {
            tokio::fs::create_dir_all(path.parent().expect("route directory"))
                .await
                .map_err(route_error)?;
            crate::utils::atomic_write::atomic_write_bytes_with_rename_guard(
                &path,
                value.as_bytes(),
                guard,
            )
            .await?;
        }
        Ok(state)
    }

    async fn capture_channel_shell_session(
        &self,
        key: &SessionKey,
    ) -> Option<(SessionMetadata, ChannelShellSession)> {
        let label = key.to_key_string();
        self.metadata_locks
            .channel_session(&label, self.metadata_path(&label))
            .await
    }

    fn supports_shell_session_guard(&self) -> bool {
        true
    }

    async fn prepare_shell_session(
        &self,
        key: &SessionKey,
        expected: Option<&ShellSessionIdentity>,
    ) -> Result<Option<ShellSessionGuard>, SessionStoreError> {
        self.shell_session_guard(key, expected).await
    }

    fn transcript_file(&self, key: &SessionKey) -> Option<PathBuf> {
        transcript_path_under(&self.config.base_dir, &key.to_key_string())
    }

    async fn ensure_child_session(
        &self,
        relation: &crate::session::store::SubagentRelation,
    ) -> Result<SessionMetadata, SessionStoreError> {
        let parent = self
            .read_metadata(&relation.parent.to_key_string())
            .await?
            .ok_or_else(|| SessionStoreError::NotFound(relation.parent.to_key_string()))?;
        let mut expected = super::child::child_metadata(&parent, relation)?;
        let key = relation.child.to_key_string();
        let mut guard = self.lock_metadata(&key).await?;
        if let Some(existing) = guard.existing_mut() {
            super::child::validate_existing(existing, &expected)?;
            return Ok(existing.clone());
        }
        let rows = self.read_transcript(&key, None).await?;
        super::child::restore_summary(
            &mut expected,
            rows.iter()
                .map(|r| (r.role.as_str(), r.content.as_str(), r.timestamp)),
        );
        guard.insert(expected);
        let meta = guard.commit().await?;
        self.emit_session_changed(&key, "create", Some(&meta));
        Ok(meta)
    }

    async fn create_desktop_chat(
        &self,
        chat: DesktopChat,
    ) -> Result<SessionKey, SessionStoreError> {
        let (key, draft) = chat.into_parts();
        let mut meta = new_session_meta(&key, 0, None);
        meta.owner_user_id = draft.owner_user_id;
        meta.scope_id = draft.scope_id;
        meta.identity_meta = draft.identity_meta;
        let mut guard = self.lock_metadata(&meta.key).await?;
        guard.insert_desktop_chat(meta, ChatBindingRecord::new(&key))?;
        let meta = guard.commit().await?;
        self.emit_session_changed(&meta.key, "create", Some(&meta));
        Ok(key)
    }

    async fn chat_binding(
        &self,
        key: &SessionKey,
    ) -> Result<Option<AgentBinding>, SessionStoreError> {
        let key = key.to_key_string();
        let mut guard = self.lock_metadata(&key).await?;
        Ok(guard
            .chat_binding(&key)
            .map(|record| record.binding.clone()))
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
        let key = &change.session_key;
        if !SessionKey::parse(key).is_some_and(|parsed| parsed.to_key_string() == *key) {
            return Err(SessionStoreError::Unsupported);
        }
        let mut guard = self.lock_metadata(key).await?;
        let record = guard
            .chat_binding(key)
            .ok_or(SessionStoreError::Unsupported)?;
        let (receipt, changed) = record.switch(change)?;
        if changed {
            guard.commit().await?;
        }
        Ok(receipt)
    }

    async fn get_or_create(&self, key: &SessionKey) -> Result<SessionMetadata, SessionStoreError> {
        let key_str = key.to_key_string();
        // The lock is held across the "does it exist? no — create it" pair as
        // well, not just the update branch: two first turns arriving together
        // on the same key would otherwise both read "absent", both create, and
        // the loser's create would revert the winner's.
        let mut guard = self.lock_metadata(&key_str).await?;
        if let Some(meta) = guard.existing_mut() {
            let now = chrono::Utc::now().timestamp();
            if meta.state == Some(SessionState::Active) && meta.last_active_at == now {
                return Ok(meta.clone());
            }
            meta.last_active_at = now;
            if matches!(
                meta.state,
                Some(SessionState::Created) | Some(SessionState::Idle)
            ) {
                meta.state = Some(SessionState::Active);
            }
            return guard.commit().await;
        }

        let mut meta = new_session_meta(key, 0, None);
        // P1 data isolation: stamp owner/scope from the ambient dispatch
        // scope before persisting. No-op (leaves both `None`) outside any
        // `scope::with_scope` context — cron/internal/A2A creators.
        meta.stamp_attribution();
        guard.insert(meta);
        let meta = guard.commit().await?;
        self.emit_session_changed(&key_str, "create", Some(&meta));
        debug!("Created file-backed session: {}", key_str);
        Ok(meta)
    }

    async fn get_total_tokens(&self, key: &SessionKey) -> Result<Option<u64>, SessionStoreError> {
        self.get_metadata(key)
            .await?
            .map(|meta| {
                u64::try_from(meta.total_tokens).map_err(|_| {
                    SessionStoreError::DatabaseError("Negative session token total".into())
                })
            })
            .transpose()
    }

    async fn bill_coordination(
        &self,
        key: &SessionKey,
        bill: RunBill,
    ) -> Result<(), SessionStoreError> {
        let key_str = key.to_key_string();
        let mut guard = self.lock_metadata(&key_str).await?;
        let meta = guard
            .existing_mut()
            .ok_or_else(|| SessionStoreError::NotFound(key_str.clone()))?;
        add_bill(meta, &bill);
        let meta = guard.commit().await?;
        self.emit_session_changed(&key_str, "usage", Some(&meta));
        Ok(())
    }

    async fn capture_workbench_session(
        &self,
        key: &SessionKey,
        instance: &str,
    ) -> Option<super::WorkbenchSession> {
        let path = self
            .session_dir(&key.to_key_string())
            .join("workbench-instance");
        let raw = tokio::fs::read_to_string(path).await.ok()?;
        let id = uuid::Uuid::parse_str(&raw).ok()?;
        if format!("file:{id}") != instance {
            return None;
        }
        let (meta, session) = self.capture_channel_shell_session(key).await?;
        Some(super::WorkbenchSession {
            meta,
            backend: super::WorkbenchBackend::File(session),
        })
    }

    async fn workbench_instance(&self, key: &SessionKey) -> Result<String, SessionStoreError> {
        let session = key.to_key_string();
        // A live turn may hold the metadata lock. Existing witnesses are immutable
        // and session deletion is serialized by the caller's workbench permit.
        let path = self.session_dir(&session).join("workbench-instance");
        let read = || async {
            match tokio::fs::read_to_string(&path).await {
                Ok(raw) => uuid::Uuid::parse_str(&raw)
                    .map(Some)
                    .map_err(|e| SessionStoreError::DatabaseError(e.to_string())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            }
        };
        let id = if let Some(id) = read().await? {
            id
        } else {
            let _guard = self
                .metadata_locks
                .try_lock_existing(&session, self.metadata_path(&session))
                .await?
                .ok_or_else(|| {
                    SessionStoreError::DatabaseError("workbench session unavailable".into())
                })?;
            if let Some(id) = read().await? {
                id
            } else {
                let id = uuid::Uuid::new_v4();
                crate::utils::atomic_io::write_atomic(&path, id.to_string().as_bytes())?;
                id
            }
        };
        Ok(format!("file:{id}"))
    }

    async fn get_metadata(
        &self,
        key: &SessionKey,
    ) -> Result<Option<SessionMetadata>, SessionStoreError> {
        self.read_metadata(&key.to_key_string()).await
    }

    async fn list_sessions(
        &self,
        filter: SessionFilter,
    ) -> Result<Vec<SessionMetadata>, SessionStoreError> {
        // Run one scan on a blocking worker. Per-file async reads enqueue one
        // blocking job per conversation, even for a warm filesystem cache.
        let base = self.config.base_dir.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<SessionMetadata>, SessionStoreError> {
            use std::io::Read;
            let entries = std::fs::read_dir(base)
                .map_err(|e| SessionStoreError::DatabaseError(format!("Read dir failed: {e}")))?;
            let cutoff = filter.active_minutes.map(|minutes| chrono::Utc::now().timestamp() - i64::from(minutes) * 60);
            let mut sessions = Vec::new();
            let mut contents = String::new();
            for entry in entries {
                let entry = entry.map_err(|e| SessionStoreError::DatabaseError(format!("Dir entry failed: {e}")))?;
                let path = entry.path().join("metadata.json");
                contents.clear();
                match std::fs::File::open(&path).and_then(|mut file| file.read_to_string(&mut contents)) {
                    Ok(_) => {}
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => continue,
                    Err(error) => {
                        tracing::warn!(path = %path.display(), %error, "Unreadable session metadata, skipping conversation");
                        continue;
                    }
                }
                let meta: SessionMetadata = match serde_json::from_str(&contents) {
                    Ok(meta) => meta,
                    Err(error) => {
                        tracing::warn!(path = %path.display(), %error, "Invalid session metadata, skipping conversation");
                        continue;
                    }
                };
                if filter.agent_id.as_ref().is_some_and(|id| id != &meta.agent_id)
                    || cutoff.is_some_and(|time| meta.last_active_at < time)
                    || filter.owner_visible_to.as_deref().is_some_and(|owner| !crate::gateway::visibility::session_visible_to(&meta, owner)) {
                    continue;
                }
                sessions.push(meta);
            }
            sessions.sort_by_key(|x| std::cmp::Reverse(x.last_active_at));
            if let Some(limit) = filter.limit {
                sessions.truncate(limit);
            }
            Ok(sessions)
        }).await.map_err(|e| SessionStoreError::DatabaseError(format!("Session scan failed: {e}")))?
    }

    async fn delete_session(&self, key: &SessionKey) -> Result<DeleteResult, SessionStoreError> {
        let key_str = key.to_key_string();
        // Keep the key reserved until the archive move completes.
        let mut scratchpad =
            crate::builtin_tools::scratchpad_registry::prepare_session_deletion(&key_str)
                .await
                .map_err(|e| {
                    SessionStoreError::DatabaseError(format!("Failed to unbind scratchpad: {e}"))
                })?;
        let Some((metadata, mut permit)) = self
            .metadata_locks
            .acquire_for_removal(&key_str, &self.metadata_path(&key_str))
            .await?
        else {
            return Ok(DeleteResult { deleted: false });
        };
        thinking::before_revision_change(&self.config.base_dir, &self.thinking, &key_str)?;
        self.transcript_indexes.invalidate(&key_str);
        let dir = self.session_dir(&key_str);
        let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
        // The archive directory name must be spelled the SAME way the session
        // directory is (`sanitize_key_for_dir`), not with the raw key: a raw
        // key always contains the `:` separator, which is illegal in a
        // Windows file name (os error 123), and a segment containing `/`
        // would escape `.archive/<date>/` on POSIX. The archived session is
        // still identified by its key — `sweep_archive_events` reads the key
        // out of `metadata.json`, not out of the directory name.
        let archive_base = self
            .config
            .base_dir
            .join(".archive")
            .join(date)
            .join(sanitize_key_for_dir(&key_str));
        if let Some(parent) = archive_base.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                SessionStoreError::DatabaseError(format!("Create archive dir failed: {e}"))
            })?;
        }
        let mut archive_dir = archive_base.clone();
        let mut collision = 0usize;
        // One sharing budget spans suffix changes; collisions cannot renew it.
        let mut sharing_retries = 0usize;
        loop {
            let source = dir.clone();
            let target = archive_dir.clone();
            // A blocking rename can outlive the RPC future. The closure owns
            // the permit until the filesystem operation has actually returned.
            let (held, reserved, renamed) = tokio::task::spawn_blocking(move || {
                let renamed = std::fs::rename(source, target);
                if renamed.is_ok() {
                    scratchpad.commit_blocking();
                }
                (permit, scratchpad, renamed)
            })
            .await
            .map_err(|e| SessionStoreError::DatabaseError(format!("Archive rename task: {e}")))?;
            permit = held;
            scratchpad = reserved;
            match renamed {
                Ok(()) => break,
                Err(error) => match archive_rename_failure(&error, archive_dir.exists()) {
                    ArchiveRenameFailure::Collision => {
                        collision += 1;
                        if collision > 1024 {
                            return Err(SessionStoreError::DatabaseError(format!(
                                "Archive session failed after too many name collisions: {error}"
                            )));
                        }
                        archive_dir = archive_base.with_file_name(format!(
                            "{}-{collision}",
                            archive_base
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("session")
                        ));
                    }
                    ArchiveRenameFailure::SharingConflict
                        if sharing_retries < ARCHIVE_SHARING_BACKOFF_MS.len() =>
                    {
                        let delay = ARCHIVE_SHARING_BACKOFF_MS[sharing_retries];
                        sharing_retries += 1;
                        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                    }
                    ArchiveRenameFailure::SharingConflict | ArchiveRenameFailure::Terminal => {
                        warn!(
                            attempts = collision + sharing_retries + 1,
                            sharing_retries,
                            collision,
                            error = %error,
                            "Archive session rename failed"
                        );
                        return Err(SessionStoreError::DatabaseError(format!(
                            "Archive session failed: {error}"
                        )));
                    }
                },
            }
        }
        drop(permit);
        self.emit_session_changed(&key_str, "delete", Some(&metadata));
        Ok(DeleteResult { deleted: true })
    }

    async fn reset_session(&self, key: &SessionKey) -> Result<bool, SessionStoreError> {
        let key_str = key.to_key_string();
        // Lock FIRST: without this the transcript deletion and the meta
        // commit raced against `append_message` / `stamp_and_bill_in_range`
        // and could leave a meta count out of sync with the on-disk file.
        // (Twin of the truncate / delete / restore TOCTOU; same fix.)
        let mut guard = self.lock_metadata(&key_str).await?;
        self.transcript_indexes.invalidate(&key_str);
        let transcript = self.transcript_path(&key_str);
        let deleted = match tokio::fs::remove_file(&transcript).await {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                return Err(SessionStoreError::DatabaseError(format!(
                    "Remove session transcript failed: {e}"
                )))
            }
        };
        if let Some(meta) = guard.existing_mut() {
            meta.message_count = 0;
            meta.last_active_at = chrono::Utc::now().timestamp();
            meta.state = Some(SessionState::Created);
            let meta = guard.commit().await?;
            self.emit_session_changed(&key_str, "reset", Some(&meta));
        }
        Ok(deleted)
    }

    async fn append_notice_once(
        &self,
        key: &SessionKey,
        msg: MessageRecord,
    ) -> Result<bool, SessionStoreError> {
        use sha2::{Digest, Sha256};
        let session = key.to_key_string();
        let receipt = self.session_dir(&session).join(format!(
            "notice-{}",
            hex::encode(Sha256::digest(msg.id.as_bytes()))
        ));
        let io = |e: std::io::Error| SessionStoreError::DatabaseError(e.to_string());
        if tokio::fs::try_exists(&receipt).await.map_err(io)? {
            return Ok(false);
        }
        // Only marked rows require this receipt before sending. Older rows may
        // already have been sent without one, so adopt them without resending.
        const RECEIPT_REQUIRED: &str = "file_notice_receipt_required";
        let history = self.get_history(key, None).await?;
        let may_send = if let Some(row) = history.iter().find(|row| row.id == msg.id) {
            row.metadata
                .as_ref()
                .is_some_and(|meta| meta[RECEIPT_REQUIRED] == true)
        } else {
            let mut msg = msg;
            let metadata = msg.metadata.get_or_insert_with(|| serde_json::json!({}));
            if let Some(fields) = metadata.as_object_mut() {
                fields.insert(RECEIPT_REQUIRED.into(), true.into());
            }
            self.append_message(key, msg).await?;
            true
        };
        #[cfg(test)]
        let receipt = if FAIL_NOTICE_CREATE.try_with(|_| ()).is_ok() {
            receipt.join("missing-parent")
        } else {
            receipt
        };
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(receipt)
            .await
        {
            Ok(file) => {
                file.sync_all().await.map_err(io)?;
                Ok(may_send)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(io(e)),
        }
    }

    async fn append_message(
        &self,
        key: &SessionKey,
        msg: MessageRecord,
    ) -> Result<(), SessionStoreError> {
        let key_str = key.to_key_string();
        // Lock FIRST, then append. The append used to sit outside the critical
        // section, which was harmless while nothing else rewrote the transcript
        // — it is not harmless now that `stamp_and_bill_in_range` does a
        // read-modify-write of the same file at the end of every run. Taking
        // the same lock is what makes the two mutually exclusive; the append
        // itself is still O(one line) so the section stays short.
        //
        // What the producer named, or the insert clock when it named nothing.
        // The rule lives in `producer_instant` because the SQLite backend asks
        // it of the same record: this backend used to persist an undated row's
        // `0` verbatim (1970) while that one substituted the insert clock, so
        // the same message came back dated 56 years apart depending on which
        // store held it. A 1970 row is not inert — it leads every ranking and
        // sits at the deleted end of every DELETE that ranks the column.
        //
        // Persisted in milliseconds whatever unit it arrived in. Both spellings
        // are already in this transcript — `agent_instance` stamps
        // `Utc::now().timestamp()` (seconds) while the projector stamps
        // `created_at_ms` — and normalizing at the boundary is what the SQLite
        // half already does (`add_message_full`), so from here the two backends
        // persist ONE unit and neither keeps widening a mixture that every
        // future query has to remember about.
        //
        // NEW ROWS ONLY. Rows already on disk are not migrated and
        // `stamp_millis` is therefore permanent, not transitional: the install
        // that never runs a migration is exactly the install that still holds
        // the old rows. Migrating them would buy no reader the right to stop
        // normalizing, which is the only thing a migration could have bought.
        //
        // The normalization itself is a pure function of the record, so it runs
        // before the lock; only the append needs the critical section.
        let mut msg = msg;
        let at = crate::gateway::session_store::types::producer_instant(Some(msg.timestamp))
            .unwrap_or_else(chrono::Utc::now);
        msg.timestamp = at.timestamp_millis();
        let mut guard = self.lock_metadata(&key_str).await?;
        if guard.existing().is_none() {
            // Only a durable spawn relation can supply a child's parent and ACL.
            // The projector retries the row after ensure_child_session succeeds.
            if matches!(
                key,
                SessionKey::Ephemeral { .. } | SessionKey::Subagent { .. }
            ) {
                return Err(SessionStoreError::NotFound(key_str));
            }
            let mut meta = new_session_meta(key, 0, None);
            meta.stamp_attribution();
            guard.insert(meta);
            // A crash after the append must not leave a transcript another key can claim.
            guard.write_back().await?;
        }
        let source_seq = crate::session::projection::parse_source_seq(&msg.id, &key_str);
        let mut index = if source_seq.is_some() {
            Some(match self.transcript_indexes.take(&key_str) {
                Some(index) => index,
                None => transcript_index::TranscriptIndex::from_rows(
                    &key_str,
                    &self.read_transcript(&key_str, None).await?,
                ),
            })
        } else {
            None
        };
        let duplicate =
            source_seq.is_some_and(|seq| index.as_ref().is_some_and(|index| index.contains(seq)));
        if !duplicate {
            self.append_transcript(&key_str, &msg).await?;
            if let (Some(index), Some(seq)) = (&mut index, source_seq) {
                index.append(seq);
            }
        }
        let message_count = index.as_ref().map(|index| index.message_count());
        if let Some(index) = index {
            self.transcript_indexes.insert(&key_str, index);
        }
        if let Some(meta) = guard.existing_mut() {
            if duplicate && message_count == Some(meta.message_count) {
                return Ok(());
            }
            meta.message_count = message_count.unwrap_or(meta.message_count + 1);
            // SECONDS, via the boundary — never `msg.timestamp` raw. This field
            // is written in seconds by its five other writers and read as
            // seconds by all three `sessions.list` renderers
            // (`DateTime::from_timestamp(x, 0)`) and by both idle sweeps, while
            // `MessageRecord.timestamp` is MILLISECONDS in this backend and
            // seconds in the SQLite one. Assigning it raw made every session
            // that had received a message report a `last_active_at` ~1000x in
            // the future: the Panel's session list showed the year 58574, and
            // `now - session_expiry_secs` could never overtake it, so those
            // sessions never aged out. Caught on a real two-identity install
            // 2026-08-09; the unit trap itself is CLAUDE.md §10. (`msg.timestamp`
            // is milliseconds on both backends now — that is the point of the
            // normalization above — which changes nothing here: this column is
            // seconds and the conversion has to happen either way.)
            //
            // `at`, not `msg.instant()` re-derived: the row's stamp and this
            // clock are two projections of ONE resolution, so a row that was
            // dated by the insert clock above dates the session by that same
            // instant instead of by a second `now()` taken later.
            //
            // The unrepresentable case no longer reaches here (it was resolved
            // above), which is why this is a plain assignment and not the
            // keep-the-previous-value guard it used to be. That guard protected
            // this field while letting the poisoned stamp through to the
            // transcript; the row is fixed at the boundary now, so there is
            // nothing left for it to protect against.
            meta.last_active_at = if duplicate {
                meta.last_active_at.max(at.timestamp())
            } else {
                at.timestamp()
            };
            // On a live session the token/model columns are accumulated by the
            // run's bill only (the projector, once per run when its
            // `AssistantRunMeta` lands, via `stamp_and_bill_in_range`'s fold
            // of the run's messages) — see the twin comment in the SQLite
            // backend's `add_message_full`. Accumulating them here as well
            // would bill the session twice for the same tokens now that
            // message rows carry real ones. The other writer of the same
            // columns is `branch_from_checkpoint` below, which seeds a NEW
            // child row once from the checkpoint's rows.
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
            let preview = msg.content.trim();
            meta.last_message_preview = Some(if preview.chars().count() > 120 {
                preview.chars().take(120).collect::<String>() + "..."
            } else {
                preview.to_string()
            });
            if matches!(
                meta.state,
                Some(SessionState::Created) | Some(SessionState::Idle) | Some(SessionState::Active)
            ) {
                meta.state = Some(SessionState::Running);
            }
            let meta = guard.commit().await?;
            self.emit_session_changed(&key_str, "send", Some(&meta));
        }
        Ok(())
    }

    async fn get_history(
        &self,
        key: &SessionKey,
        limit: Option<usize>,
    ) -> Result<Vec<MessageRecord>, SessionStoreError> {
        let key = key.to_key_string();
        let guard = self.lock_metadata(&key).await?;
        if guard.existing().is_none() {
            return Ok(Vec::new());
        }
        self.read_transcript(&key, limit).await
    }

    async fn search_messages(
        &self,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<SearchHit>, SessionStoreError> {
        let sessions = self.list_sessions(SessionFilter::default()).await?;
        let mut hits = Vec::new();
        for meta in sessions {
            let guard = self.lock_metadata(&meta.key).await?;
            if guard.existing().is_none() {
                continue;
            }
            let messages = self.read_transcript(&meta.key, None).await?;
            for msg in messages {
                if msg.content.to_lowercase().contains(&query.to_lowercase()) {
                    hits.push(SearchHit {
                        session_key: meta.key.clone(),
                        agent_id: meta.agent_id.clone(),
                        role: msg.role,
                        content: msg.content,
                        timestamp: msg.timestamp,
                        topic: None,
                    });
                    if hits.len() >= max_results {
                        return Ok(hits);
                    }
                }
            }
        }
        Ok(hits)
    }

    async fn truncate_messages(
        &self,
        key: &SessionKey,
        keep_count: usize,
    ) -> Result<TruncateResult, SessionStoreError> {
        let key_str = key.to_key_string();
        // Lock FIRST: the transcript rewrite + meta update must be one
        // critical section. The previous order (read → write → lock → meta)
        // raced with concurrent append_message / stamp_and_bill_in_range and
        // could leave a meta count out of sync with the on-disk file.
        let mut guard = self.lock_metadata(&key_str).await?;
        let mut messages = self.read_transcript(&key_str, None).await?;
        if keep_count >= messages.len() {
            // Nothing to truncate; drop the guard without committing.
            return Ok(TruncateResult::default());
        }

        let dropped: Vec<MessageRecord> = messages.drain(keep_count..).collect();
        let tokens_removed: u64 = dropped
            .iter()
            .map(|m| (m.input_tokens.max(0) as u64).saturating_add(m.output_tokens.max(0) as u64))
            .sum();
        let new_count = messages.len();

        self.write_transcript_locked(&guard, &key_str, &messages)
            .await?;

        if let Some(meta) = guard.existing_mut() {
            meta.message_count = new_count as i64;
            guard.commit().await?;
        }

        Ok(TruncateResult {
            messages_removed: dropped.len(),
            tokens_removed_estimate: tokens_removed,
        })
    }

    async fn delete_messages_from_seq(
        &self,
        key: &SessionKey,
        from_seq: u64,
    ) -> Result<usize, SessionStoreError> {
        let key_str = key.to_key_string();
        // Lock FIRST — same TOCTOU reason as `truncate_messages`.
        let mut guard = self.lock_metadata(&key_str).await?;
        let messages = self.read_transcript(&key_str, None).await?;
        let before = messages.len();

        let kept: Vec<MessageRecord> = messages
            .into_iter()
            .filter(|m| {
                crate::session::projection::parse_source_seq(&m.id, &key_str)
                    .is_none_or(|seq| seq < from_seq)
            })
            .collect();
        let removed = before - kept.len();
        if removed == 0 {
            // Drop the guard without committing.
            return Ok(0);
        }

        self.write_transcript_locked(&guard, &key_str, &kept)
            .await?;

        if let Some(meta) = guard.existing_mut() {
            meta.message_count = kept.len() as i64;
            guard.commit().await?;
        }

        Ok(removed)
    }

    async fn list_checkpoints(
        &self,
        key: &SessionKey,
    ) -> Result<Vec<CheckpointSummary>, SessionStoreError> {
        let meta = self.read_metadata(&key.to_key_string()).await?;
        Ok(meta.map(|m| m.checkpoints).unwrap_or_default())
    }

    async fn branch_from_checkpoint(
        &self,
        key: &SessionKey,
        checkpoint_id: &str,
        new_key: &SessionKey,
    ) -> Result<SessionMetadata, SessionStoreError> {
        let key_str = key.to_key_string();
        let new_key_str = new_key.to_key_string();
        let checkpoint_messages = {
            let source = self.lock_metadata(&key_str).await?;
            if source.existing().is_none() {
                return Err(SessionStoreError::NotFound(key_str));
            }
            self.read_checkpoint(&key_str, checkpoint_id).await?
        };
        if checkpoint_messages.is_empty() {
            return Err(SessionStoreError::NotFound(format!(
                "Checkpoint {checkpoint_id} not found or empty"
            )));
        }
        let checkpoint_messages = MessageRecord::for_transfer(
            checkpoint_messages,
            crate::research::is_private_session(&key_str),
        );
        let mut meta = new_session_meta(
            new_key,
            checkpoint_messages.len() as i64,
            Some(key_str.clone()),
        );
        for msg in &checkpoint_messages {
            meta.total_tokens += msg.input_tokens + msg.output_tokens;
            meta.input_tokens += msg.input_tokens;
            meta.output_tokens += msg.output_tokens;
        }
        tokio::fs::create_dir_all(self.session_dir(&new_key_str))
            .await
            .map_err(|e| SessionStoreError::DatabaseError(format!("Create dir failed: {e}")))?;
        // Lock FIRST: the transcript rewrite and the metadata commit are one
        // critical section. Writing the transcript before taking the lock
        // left a window in which a concurrent `append_message` on the
        // branched session could write between the rewrite and the commit
        // and be lost by the rewrite.
        let mut guard = self.lock_metadata(&new_key_str).await?;
        // Create-if-absent, decided by the store under its own lock. The
        // caller-side preflight (`get_metadata`) is a fast path only: another
        // writer can create the target between that check and this call, and
        // the branch would then replace a session the caller never owned.
        // The guard read the document after taking the lock, so `None` here is
        // authoritative — no window between "does it exist" and "write it".
        if guard.existing().is_some() {
            return Err(SessionStoreError::AlreadyExists(format!(
                "Session {new_key_str} already exists"
            )));
        }
        self.write_transcript_locked(&guard, &new_key_str, &checkpoint_messages)
            .await?;
        // P1 data isolation: this is a freshly-created session (new_key), so
        // it gets the same owner/scope stamp `get_or_create`'s CREATE branch
        // gives every other new session — no-op outside any `scope::
        // with_scope` context. Without this, the branched session reads as
        // legacy/owner-owned under `visibility::session_visible`, invisible
        // to the member who just created it (see the trait doc on this fn).
        meta.stamp_attribution();
        guard.insert(meta);
        let meta = guard.commit().await?;
        self.emit_session_changed(&new_key_str, "checkpoint-branch", Some(&meta));
        Ok(meta)
    }

    async fn restore_checkpoint(
        &self,
        key: &SessionKey,
        checkpoint_id: &str,
    ) -> Result<SessionMetadata, SessionStoreError> {
        let key_str = key.to_key_string();
        // Lock FIRST: read checkpoint + rewrite transcript + update meta
        // must be one critical section. Without the lock a concurrent
        // append / stamp could observe the old (post-checkpoint) meta
        // count alongside the freshly-restored transcript, or vice versa.
        let mut guard = self.lock_metadata(&key_str).await?;
        let checkpoint_messages = self.read_checkpoint(&key_str, checkpoint_id).await?;
        if checkpoint_messages.is_empty() {
            return Err(SessionStoreError::NotFound(format!(
                "Checkpoint {checkpoint_id} not found or empty"
            )));
        }
        self.write_transcript_locked(&guard, &key_str, &checkpoint_messages)
            .await?;
        let meta = guard
            .existing_mut()
            .ok_or_else(|| SessionStoreError::NotFound(format!("Session {key_str} not found")))?;
        meta.message_count = checkpoint_messages.len() as i64;
        meta.last_active_at = chrono::Utc::now().timestamp();
        let meta = guard.commit().await?;
        self.emit_session_changed(&key_str, "checkpoint-restore", Some(&meta));
        Ok(meta)
    }

    async fn close_session(
        &self,
        key: &SessionKey,
        topic: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        let key_str = key.to_key_string();
        let mut guard = self.lock_metadata(&key_str).await?;
        // Both of these drop the guard without committing: there is no session
        // to close, or it is already closed. Dropping is the "write nothing"
        // move — see `MetaGuard::commit`.
        let Some(meta) = guard.existing_mut() else {
            return Ok(());
        };
        {
            if matches!(meta.state, Some(SessionState::Stopped)) {
                return Ok(());
            }

            // Spec 1 G3-A: capture the conversation tail for end-of-session
            // digest / reflection extraction BEFORE flipping state. Mirrors
            // `SessionManager::close_session` (the SQLite path); the file
            // backend previously skipped this, leaving session-end
            // summarizer / reflector / profile synthesis dormant.
            if let Some(writer) = self.raw_memory_writer.clone() {
                let switched =
                    crate::memory::project_scope::history::switched(meta.identity_meta.as_ref());
                let rows = self
                    .read_transcript(&key_str, Some(64))
                    .await
                    .unwrap_or_default();
                let raw = crate::memory::project_scope::history::session_end_projection(
                    key,
                    rows.into_iter().map(|m| (m.id, m.role, m.content)),
                    false,
                    switched,
                )
                .await;
                // Review fix: `meta` is already loaded above — reuse its P1
                // scope columns directly (no extra query) so the session-end
                // reflector can write OPEN_LOOPS.md under the same composed
                // id the curated-envelope reader resolves.
                crate::gateway::session_manager::ops::capture_session_end(
                    self.memory_runtime
                        .as_ref()
                        .and_then(std::sync::Weak::upgrade),
                    writer,
                    raw,
                    crate::scope::ScopeAttribution::from_persisted(
                        meta.owner_user_id.as_deref(),
                        meta.scope_id.as_deref(),
                    ),
                    true,
                    switched,
                )
                .await;
            }

            meta.state = Some(SessionState::Stopped);
            if let Some(t) = topic {
                with_identity_meta(meta, |identity_meta| {
                    identity_meta
                        .custom
                        .insert("topic".to_string(), serde_json::json!(t));
                });
            }
        }
        let meta = guard.commit().await?;
        self.emit_session_changed(&key_str, "close", Some(&meta));
        Ok(())
    }

    async fn set_topic(&self, key: &SessionKey, topic: &str) -> Result<(), SessionStoreError> {
        let key_str = key.to_key_string();
        let mut guard = self.lock_metadata(&key_str).await?;
        if let Some(meta) = guard.existing_mut() {
            with_identity_meta(meta, |identity_meta| {
                identity_meta
                    .custom
                    .insert("topic".to_string(), serde_json::json!(topic));
            });
            // A rename is a title every open surface shows (the Sessions list,
            // a subagent group named after its conversation): without a frame
            // here, a second window kept the old title until it re-fetched.
            let meta = guard.commit().await?;
            self.emit_session_changed(&key_str, "topic", Some(&meta));
        }
        Ok(())
    }

    /// See the trait doc. The file backend keeps the origin on the session's
    /// identity metadata, exactly like the SQL backend: the origin channel is
    /// written only when it is still unset, and the origin conversation id
    /// lands in `custom["origin_conversation"]`. A default no-op here would
    /// silently drop the origin for every file-backed session.
    async fn set_source_channel(
        &self,
        key: &SessionKey,
        channel: &str,
        conversation: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        let channel = channel.trim();
        if channel.is_empty() || channel == "unknown" {
            return Ok(());
        }
        let conversation = conversation
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        let key_str = key.to_key_string();
        let mut guard = self.lock_metadata(&key_str).await?;
        if let Some(meta) = guard.existing_mut() {
            with_identity_meta(meta, |identity_meta| {
                let current = identity_meta.source_channel.trim();
                // Never clobber an already-recorded real origin.
                if !current.is_empty() && current != "unknown" {
                    return;
                }
                identity_meta.source_channel = channel.to_string();
                if let Some(ref conv) = conversation {
                    identity_meta.custom.insert(
                        crate::gateway::session_store::types::ORIGIN_CONVERSATION_KEY.to_string(),
                        serde_json::json!(conv),
                    );
                }
            });
            guard.commit().await?;
        }
        Ok(())
    }

    /// See the trait doc. The `IS NULL AND IS NULL` predicate the SQL backend
    /// puts in its `WHERE` clause is the `is_some()` early return here — same
    /// rule, and it must stay in the implementation rather than the caller for
    /// the same reason.
    async fn backfill_attribution(
        &self,
        key: &SessionKey,
        owner_user_id: &str,
        scope_id: &str,
    ) -> Result<bool, SessionStoreError> {
        let key_str = key.to_key_string();
        let mut guard = self.lock_metadata(&key_str).await?;
        // Both early returns drop the guard uncommitted — nothing to stamp, or
        // already stamped.
        let Some(meta) = guard.existing_mut() else {
            return Ok(false);
        };
        if meta.owner_user_id.is_some() || meta.scope_id.is_some() {
            return Ok(false);
        }
        meta.owner_user_id = Some(owner_user_id.to_string());
        meta.scope_id = Some(scope_id.to_string());
        guard.commit().await?;
        Ok(true)
    }

    /// See the trait doc. Validation of the key shape happens before the row
    /// is even locked — no reason to take the lock for an input this verb
    /// was never going to accept. There is no scope-kind check: `project_id`
    /// is not a rendered scope string, so there is no "wrong kind of scope"
    /// value for this verb to reject — it only ever renders `Project`.
    async fn rescope_attribution(
        &self,
        key: &SessionKey,
        project_id: &str,
    ) -> Result<bool, SessionStoreError> {
        crate::gateway::session_store::require_conversation_key(key)?;
        let scope_id = crate::scope::ScopeId::Project(project_id.to_string()).render();
        let key_str = key.to_key_string();
        let mut guard = self.lock_metadata(&key_str).await?;
        // No row yet — a freshly bound room whose members have not spoken.
        // Not an error, per the trait doc: the bind still succeeds, and
        // there is nothing here for this verb to move yet.
        let Some(meta) = guard.existing_mut() else {
            return Ok(false);
        };
        meta.scope_id = Some(scope_id);
        guard.commit().await?;
        Ok(true)
    }

    async fn compare_directory(
        &self,
        key: &SessionKey,
        expected: u64,
        selection: Option<SelectedDirectory>,
    ) -> Result<DirectoryBinding, SessionStoreError> {
        let key = key.to_key_string();
        let mut guard = self.lock_metadata(&key).await?;
        let meta = guard
            .existing_mut()
            .ok_or_else(|| SessionStoreError::NotFound(key))?;
        let next = with_identity_meta(meta, |identity| {
            super::directory::advance(identity, expected, selection)
        })?;
        guard.commit().await?;
        Ok(next)
    }

    async fn set_project_root(
        &self,
        key: &SessionKey,
        project_root: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        let key_str = key.to_key_string();
        let mut guard = self.lock_metadata(&key_str).await?;
        if let Some(meta) = guard.existing_mut() {
            if with_identity_meta(meta, |identity| {
                super::directory::set_legacy_hint(identity, project_root)
            }) {
                guard.commit().await?;
            }
        }
        Ok(())
    }

    async fn set_state(
        &self,
        key: &SessionKey,
        state: SessionState,
    ) -> Result<(), SessionStoreError> {
        let key_str = key.to_key_string();
        let mut guard = self.lock_metadata(&key_str).await?;
        if let Some(meta) = guard.existing_mut() {
            meta.state = Some(state);
            guard.commit().await?;
        }
        Ok(())
    }

    async fn get_state(&self, key: &SessionKey) -> Result<SessionState, SessionStoreError> {
        match self.read_metadata(&key.to_key_string()).await? {
            Some(meta) => Ok(meta.state.unwrap_or_default()),
            None => Ok(SessionState::Created),
        }
    }

    async fn get_identity_context(
        &self,
        session_key: &str,
        source_channel: &str,
    ) -> Result<aleph_protocol::IdentityContext, SessionStoreError> {
        let identity_meta = match self.read_metadata(session_key).await? {
            Some(meta) => meta
                .identity_meta
                .unwrap_or_else(|| SessionIdentityMeta::owner(source_channel)),
            None => SessionIdentityMeta::owner(source_channel),
        };
        Ok(identity_meta.to_identity_context(session_key.to_string()))
    }

    async fn get_current_epoch(&self, base_key_pattern: &str) -> Result<u32, SessionStoreError> {
        let base = self.config.base_dir.clone();
        let pattern = directory_comparison_name(sanitize_key_for_dir(base_key_pattern));
        tokio::task::spawn_blocking(move || -> std::io::Result<u32> {
            let mut highest = 0;
            let mut observe = |entry: std::fs::DirEntry| {
                let name =
                    directory_comparison_name(entry.file_name().to_string_lossy().into_owned());
                if let Some(epoch) = epoch_from_dir_name(&pattern, &name) {
                    highest = highest.max(epoch);
                }
            };
            for entry in std::fs::read_dir(&base)? {
                observe(entry?);
            }
            // The quarantine rename preserves the original name atomically. It
            // proves only an epoch floor, never ownership of the moved history.
            let recovered = base.join(".recovered");
            match recovered.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(highest),
                Err(e) => return Err(e),
                Ok(meta) if meta.is_file() => {
                    // A regular file cannot contain any recovery batches.
                    tracing::warn!(
                        highest,
                        "Session recovery path is a file, using live epochs"
                    );
                    return Ok(highest);
                }
                Ok(_) => {}
            }
            for batch in std::fs::read_dir(recovered)? {
                let batch = batch?;
                if uuid::Uuid::parse_str(&batch.file_name().to_string_lossy()).is_ok()
                    && batch.file_type()?.is_dir()
                {
                    for entry in std::fs::read_dir(batch.path())? {
                        observe(entry?);
                    }
                }
            }
            Ok(highest)
        })
        .await
        .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?
        .map_err(SessionStoreError::from)
    }

    async fn reserve_next_epoch(&self, base_key_pattern: &str) -> Result<u32, SessionStoreError> {
        use crate::utils::atomic_io::{with_file_lock, write_atomic};
        use sha2::{Digest, Sha256};

        let persisted = self.get_current_epoch(base_key_pattern).await?;
        let dir = self.config.base_dir.join(".epoch-reservations");
        let path = dir.join(hex::encode(Sha256::digest(base_key_pattern.as_bytes())));
        tokio::task::spawn_blocking(move || -> std::io::Result<u32> {
            std::fs::create_dir_all(&dir)?;
            with_file_lock(&path.with_extension("lock"), |_| {
                let reserved: u32 = match std::fs::read_to_string(&path) {
                    Ok(value) => value
                        .parse()
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
                    Err(e) => return Err(e),
                };
                let next = persisted.max(reserved).checked_add(1).ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "Session epoch exhausted")
                })?;
                write_atomic(&path, next.to_string().as_bytes())?;
                Ok(next)
            })
        })
        .await
        .map_err(|e| SessionStoreError::DatabaseError(e.to_string()))?
        .map_err(SessionStoreError::from)
    }

    async fn get_session_topic(
        &self,
        _key: &SessionKey,
    ) -> Result<Option<String>, SessionStoreError> {
        Ok(None)
    }

    async fn cleanup_expired(&self) -> Result<usize, SessionStoreError> {
        if self.config.session_expiry_secs == 0 {
            return Ok(0);
        }
        let expiry_threshold =
            chrono::Utc::now().timestamp() - self.config.session_expiry_secs as i64;
        let mut deleted = 0usize;
        let sessions = self.list_sessions(SessionFilter::default()).await?;
        for meta in sessions {
            // `created_at` as well as `last_active_at`: nothing can have been
            // idle for longer than it has existed. See
            // `SessionStore::cleanup_expired`.
            if meta.session_type == "ephemeral"
                && meta.last_active_at < expiry_threshold
                && meta.created_at < expiry_threshold
            {
                deleted += usize::from(self.remove_expired(&meta).await?);
            }
        }
        Ok(deleted)
    }

    async fn reap_task_sessions(
        &self,
        task_type: &str,
        cutoff_secs: i64,
    ) -> Result<usize, SessionStoreError> {
        let sessions = self.list_sessions(SessionFilter::default()).await?;
        let mut deleted = 0usize;
        for meta in sessions {
            // Cheap pre-filter on the persisted type before parsing the key.
            if meta.session_type != "task" {
                continue;
            }
            // The sub-type (e.g. "cron") lives only in the key string, not in
            // `session_type` ("task" for every Task variant), so parse it back
            // and match exactly — this leaves sibling task sub-types
            // (team / heartbeat / a2a) untouched.
            let is_target = matches!(
                SessionKey::from_key_string(&meta.key),
                Some(SessionKey::Task { task_type: t, .. }) if t == task_type
            );
            // `created_at` too — see `SessionStore::cleanup_expired`. A cron
            // transcript replayed from an old event log would otherwise be
            // reaped in the same boot that materialised it.
            if !is_target || meta.last_active_at >= cutoff_secs || meta.created_at >= cutoff_secs {
                continue;
            }
            // Hard delete (not the archive-rename of `delete_session`): the
            // whole point is to bound disk growth, so moving the dir to
            // `.archive/` would just relocate the bloat. The run's summary row
            // in `cron_job_runs` is reaped on the same horizon, keeping audit
            // state and transcripts consistent.
            deleted += usize::from(self.remove_expired(&meta).await?);
        }
        Ok(deleted)
    }

    /// `status` and `metadata` land in `identity_meta.custom`, exactly as the
    /// sqlite backend does it (`session_manager::ops::modify::patch_session`).
    ///
    /// They used to be dropped here while the call still answered `Ok(true)`,
    /// so every caller of `sessions.patch` was told a write succeeded that
    /// never happened — and `custom` is where the per-session settings LIVE
    /// (`exec_tier`, `think_level`). The two backends must agree: a feature
    /// that works on sqlite and silently does nothing on file is worse than one
    /// that fails on both, because nothing points at the backend.
    async fn patch_session(
        &self,
        key: &SessionKey,
        patch: &SessionPatch,
    ) -> Result<bool, SessionStoreError> {
        let key_str = key.to_key_string();
        if patch.touches_identity_or_directory() || patch.touches_model_pin() {
            return Ok(false);
        }

        let mut guard = self.lock_metadata(&key_str).await?;
        if patch.metadata.as_ref().is_some_and(|m| {
            m.get(crate::agents::thinking::THINK_LEVEL_SESSION_KEY)
                .is_some()
                || m.get(thinking::REVISION).is_some()
        }) {
            thinking::before_revision_change(&self.config.base_dir, &self.thinking, &key_str)?;
        }
        match guard.existing_mut() {
            Some(meta) => {
                if let Some(label) = &patch.label {
                    meta.label = Some(label.clone());
                }
                if let Some(model) = &patch.model {
                    meta.model = Some(model.clone());
                }
                if let Some(provider) = &patch.model_provider {
                    meta.model_provider = Some(provider.clone());
                }
                if patch.status.is_some() || patch.metadata.is_some() {
                    with_identity_meta(meta, |identity| {
                        if let Some(status) = &patch.status {
                            identity
                                .custom
                                .insert("status".to_string(), serde_json::json!(status));
                        }
                        // Merged key-by-key, nulls included — byte-for-byte what
                        // sqlite does. A `null` is how the Panel clears a setting
                        // ("follow the global tier"), and both readers treat a null
                        // and an absent key alike (`custom.get(k)?.as_str()?`).
                        // Deviating here (e.g. removing the key instead) would
                        // reintroduce, in the opposite direction, exactly the
                        // backend divergence this fix exists to kill.
                        if let Some(extra) = patch.metadata.as_ref().and_then(|m| m.as_object()) {
                            for (k, v) in extra {
                                identity.custom.insert(k.clone(), v.clone());
                            }
                            thinking::record_patch(identity, extra);
                        }
                    });
                }
            }
            // Nothing to patch: the guard drops uncommitted.
            None => return Ok(false),
        }
        let meta = guard.commit().await?;
        self.emit_session_changed(&key_str, "patch", Some(&meta));
        Ok(true)
    }

    async fn patch_session_if_model_pin_generation_newer(
        &self,
        key: &SessionKey,
        patch: &SessionPatch,
        generation: u64,
    ) -> Result<bool, SessionStoreError> {
        if patch.touches_identity_or_directory() {
            return Ok(false);
        }
        let key_str = key.to_key_string();
        let mut guard = self.lock_metadata(&key_str).await?;
        let Some(meta) = guard.existing_mut() else {
            return Ok(false);
        };

        let generation_key =
            crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY;
        if let Some(value) = meta
            .identity_meta
            .as_ref()
            .and_then(|identity| identity.custom.get(generation_key))
        {
            let durable_generation = value
                .as_str()
                .and_then(|value| value.parse::<u64>().ok())
                .or_else(|| value.as_u64());
            let Some(durable_generation) = durable_generation else {
                return Ok(false);
            };
            if generation <= durable_generation {
                return Ok(false);
            }
        }

        if let Some(label) = &patch.label {
            meta.label = Some(label.clone());
        }
        if let Some(model) = &patch.model {
            meta.model = Some(model.clone());
        }
        if let Some(provider) = &patch.model_provider {
            meta.model_provider = Some(provider.clone());
        }
        if patch.status.is_some() || patch.metadata.is_some() {
            with_identity_meta(meta, |identity| {
                if let Some(status) = &patch.status {
                    identity
                        .custom
                        .insert("status".to_string(), serde_json::json!(status));
                }
                if let Some(extra) = patch.metadata.as_ref().and_then(|m| m.as_object()) {
                    for (k, v) in extra {
                        identity.custom.insert(k.clone(), v.clone());
                    }
                }
                identity.custom.insert(
                    generation_key.to_string(),
                    serde_json::Value::String(generation.to_string()),
                );
            });
        }

        let meta = guard.commit().await?;
        self.emit_session_changed(&key_str, "patch", Some(&meta));
        Ok(true)
    }

    async fn get_session_preview(
        &self,
        key: &SessionKey,
        message_limit: usize,
    ) -> Result<SessionPreview, SessionStoreError> {
        let key_str = key.to_key_string();
        let guard = self.lock_metadata(&key_str).await?;
        let meta = guard.existing().cloned();
        let messages = if meta.is_some() {
            self.read_transcript(&key_str, Some(message_limit)).await?
        } else {
            Vec::new()
        };
        Ok(SessionPreview { meta, messages })
    }

    async fn set_idle(&self, key: &SessionKey) -> Result<(), SessionStoreError> {
        self.set_state(key, SessionState::Idle).await
    }

    /// Stamp the run's `run_id` + context-window occupancy onto the assistant
    /// line of `transcript.jsonl` that this run produced — see the trait doc
    /// for why the range, and not "the newest line", is the identity.
    ///
    /// This is the DEFAULT backend (`default_session_store_backend()` returns
    /// `"file"`), so the trait's default arm being wrong here means the feature
    /// is off for most users: before this backend implemented the stamp at all,
    /// every assistant row came back with a null `run_id` and null occupancy on
    /// a stock install and the Panel's context gauge (`occupancy_from_history`)
    /// stayed hidden after every reload.
    ///
    /// Written through `atomic_write_file` rather than `fs::write`: a rewrite
    /// of the whole transcript is a truncate-then-write, and the projector can
    /// append between the two halves — the same tear that cost this store its
    /// `metadata.json` (see `utils::atomic_write`).
    ///
    /// The idempotence guard is the SQLite twin's, asked in the same order
    /// under the lock and before any write: `matching_run_stamp` over every
    /// row in range, then `already_stamped_by` on the target.
    ///
    /// When a bill rides along, it is applied to `metadata.json` under the
    /// SAME lock as the stamp, after the transcript write has landed. If
    /// `metadata.json` then refuses the write, the transcript stamp is rolled
    /// back under that same lock, so a replay finds the row unstamped again
    /// and bills it (F10).
    async fn stamp_and_bill_in_range(
        &self,
        key: &SessionKey,
        after_seq: u64,
        before_seq: u64,
        metadata: &serde_json::Value,
        bill: Option<&RunBill>,
    ) -> Result<StampOutcome, SessionStoreError> {
        let key_str = key.to_key_string();
        // The session's write lock, held across the whole read-modify-write.
        //
        // `atomic_write_file` guarantees the SURVIVOR is a complete document.
        // It does not guarantee no update is lost, and this method is the one
        // whole-file rewriter that runs on the DEFAULT backend at the end of
        // EVERY run — so without the lock it races the hottest writer there is
        // (`append_message`) on a routine schedule rather than a rare one, and
        // the loser is the user's most recent message, silently.
        //
        // The guard is written back only when a bill rides along — see the
        // rollback below. With no bill, it is dropped WITHOUT `commit()`,
        // because this method does not change `metadata.json` in that case.
        // Either way, what the lock provides is the mutual exclusion, and
        // `MetaGuard` is the only thing in this module that can hold it —
        // which is the point (see `lock_metadata`'s doc: the discipline is a
        // module boundary, not a convention to remember).
        let mut guard = self.lock_metadata(&key_str).await?;
        let mut messages = self.read_transcript(&key_str, None).await?;
        let run_id = metadata.get("run_id").and_then(|v| v.as_str());
        // The same range predicate as the SQLite twin, spelled over the row ids
        // this backend writes. `rposition` walks recording order, which for
        // rows this projector wrote is seq order; the explicit seq test is
        // what makes that true rather than assumed, and it is what excludes
        // rows with no parseable seq (legacy transcripts, boot-time orphan
        // notices).
        let in_range = |m: &MessageRecord| {
            m.role == "assistant"
                && crate::session::projection::parse_source_seq(&m.id, &key_str)
                    .is_some_and(|s| s > after_seq && s <= before_seq)
        };
        let Some(idx) = messages.iter().rposition(in_range) else {
            // The row this run produced is not in the transcript — never
            // materialised, or not healed yet. Not an error, and NOT a stamp:
            // the caller must not bill for it.
            return Ok(StampOutcome::NoRowInRange);
        };
        // Every row in range, not only the target — see the shared predicate
        // for the back-filled row that moves the target (I1).
        use super::sqlite_backend::{already_stamped_by, matching_run_stamp};
        let range_metadata = messages
            .iter()
            .enumerate()
            .filter(|(_, message)| in_range(message))
            .map(|(index, message)| {
                (
                    index,
                    message.metadata.as_ref().map(serde_json::Value::to_string),
                )
            })
            .collect::<Vec<_>>();
        let pending;
        let (idx, bill) = match matching_run_stamp(
            range_metadata
                .iter()
                .map(|(index, meta)| (*index, meta.as_deref())),
            run_id,
        ) {
            Some((index, stamp)) => {
                pending = super::late_run_cost(&stamp, bill);
                if pending.is_none() {
                    return Ok(StampOutcome::AlreadyStamped);
                }
                (index, pending.as_ref())
            }
            None => {
                let existing = messages[idx]
                    .metadata
                    .as_ref()
                    .map(serde_json::Value::to_string)
                    .filter(|value| value != "null");
                if already_stamped_by(existing.as_deref(), run_id) {
                    return Ok(StampOutcome::AlreadyStamped);
                }
                (idx, bill)
            }
        };
        if bill.is_some() && guard.existing_mut().is_none() {
            // Nothing to bill onto. Refuse before any write — nothing has
            // been written yet, so this leaves the row exactly as it was
            // rather than landing a stamp that could never be billed again.
            return Err(SessionStoreError::NotFound(format!(
                "no metadata.json for {key_str}; the run is not billed and its row is not stamped"
            )));
        }
        let previous = messages[idx].metadata.replace(metadata.clone());
        self.write_transcript_locked(&guard, &key_str, &messages)
            .await?;
        let Some(bill) = bill else {
            return Ok(StampOutcome::Stamped);
        };
        if let Some(meta) = guard.existing_mut() {
            add_bill(meta, bill);
        }
        if let Err(e) = guard.write_back().await {
            // Two files, two atomic writes, no atomicity between them. Undo the
            // stamp under the same lock so the replay finds the row unstamped
            // and bills it (F10). If the undo fails too, the row is stamped and
            // unbilled — the same direction as a crash between the writes (U3).
            messages[idx].metadata = previous;
            if let Err(undo) = self
                .write_transcript_locked(&guard, &key_str, &messages)
                .await
            {
                tracing::warn!(
                    session = %key_str,
                    error = %undo,
                    "stamp rollback failed after a refused bill; this run's row is stamped but not billed"
                );
            }
            return Err(e);
        }
        if let Some(meta) = guard.existing_mut() {
            self.emit_session_changed(&key_str, "usage", Some(&*meta));
        }
        Ok(StampOutcome::Stamped)
    }
}

use tokio::io::AsyncWriteExt;

#[cfg(test)]
mod epoch_tests {
    use super::*;

    fn temp_store() -> (FileSessionStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };
        (FileSessionStore::new(config).expect("store"), dir)
    }

    /// `sanitize_key_for_dir` is many-to-one on Windows, so a directory name
    /// cannot identify the key that produced it. Two REAL keys — different
    /// agent ids, different epochs — land on the same name.
    ///
    /// This is the premise for there being no inverse, and it is asserted
    /// rather than left in prose because prose does not go red. It runs on
    /// every platform: the collision is a property of the Windows branch of the
    /// forward map, and a Windows-only test would leave it falsifiable only in
    /// CI. Two inverses have already been written and removed here; the next
    /// attempt should fail against this first.
    #[test]
    fn two_real_keys_collide_on_one_windows_dir_name() {
        use crate::routing::session_key::SessionKey;
        let a = "agent:main:main:s1";
        let b = "agent:main_main:s1";
        assert!(
            SessionKey::from_key_string(a).is_some(),
            "premise gone: {a} no longer parses"
        );
        assert!(
            SessionKey::from_key_string(b).is_some(),
            "premise gone: {b} no longer parses"
        );
        assert_ne!(
            SessionKey::from_key_string(a),
            SessionKey::from_key_string(b),
            "these were supposed to be DIFFERENT keys"
        );
        assert_eq!(
            sanitize_windows_style(a),
            sanitize_windows_style(b),
            "the collision everything above rests on is gone"
        );
    }

    /// What `sanitize_key_for_dir` does on its Windows branch, available on
    /// every platform so the test above can state the Windows premise anywhere.
    /// Deliberately not exported: production has exactly one forward map and
    /// this must not become a second one. The test below is what stops it
    /// drifting away from the real one.
    pub(super) fn sanitize_windows_style(key: &str) -> String {
        key.replace(['/', '\\', '\0'], "_")
            .replace([':', '*', '?', '"', '<', '>', '|'], "_")
    }

    #[test]
    fn the_local_windows_projection_agrees_with_production() {
        let key = "agent:main:main:s1";
        if cfg!(windows) {
            // Same function; this is the whole guarantee.
            assert_eq!(sanitize_key_for_dir(key), sanitize_windows_style(key));
        } else {
            // POSIX leaves `:` alone, which is exactly why the collision above
            // cannot be observed through `sanitize_key_for_dir` here.
            assert_eq!(sanitize_key_for_dir(key), key);
            assert_eq!(sanitize_windows_style(key), "agent_main_main_s1");
        }
    }

    // The epoch parser must read `s{n}` regardless of whether the base and its
    // suffix are joined by `:` (POSIX dir names) or `_` (Windows dir names,
    // where `sanitize_key_for_dir` maps `:`→`_`). The old `rsplit(':')` broke
    // on Windows and always reported 0, so every new chat collapsed onto `:s1`.
    #[test]
    fn epoch_from_dir_name_reads_both_separators() {
        // POSIX-style names (pattern keeps ':').
        assert_eq!(
            epoch_from_dir_name("agent:main:main", "agent:main:main:s7"),
            Some(7)
        );
        // Windows-style names (pattern + dir both sanitized to '_').
        assert_eq!(
            epoch_from_dir_name("agent_main_main", "agent_main_main_s42"),
            Some(42)
        );
        // The epoch-0 base dir has no suffix → not counted.
        assert_eq!(
            epoch_from_dir_name("agent_main_main", "agent_main_main"),
            None
        );
        // A sibling that merely shares the prefix must not be misread as an
        // epoch (no separator before `s5`).
        assert_eq!(
            epoch_from_dir_name("agent_main_main", "agent_main_mains5"),
            None
        );
        // Unrelated key → None.
        assert_eq!(
            epoch_from_dir_name("agent_main_main", "agent_main_cron_job"),
            None
        );
    }

    // End-to-end: persisting several epochs and asking for the current one must
    // return the highest — on every platform. Before the fix this returned 0 on
    // Windows (dir names carry no ':'), so `router::route` handed every new chat
    // `:s1`, merging it into the existing conversation.
    #[tokio::test]
    async fn get_current_epoch_returns_highest_persisted_epoch() {
        let (store, _dir) = temp_store();
        let base = SessionKey::main("main");
        for epoch in [0u32, 1, 2, 5, 10] {
            store.get_or_create(&base.with_epoch(epoch)).await.unwrap();
        }
        let current = store
            .get_current_epoch(&base.base_key_pattern())
            .await
            .unwrap();
        assert_eq!(
            current, 10,
            "epoch detection must see the highest sN directory on all platforms"
        );
    }

    /// A peer whose id is a string PREFIX of another peer's must not inherit
    /// that peer's epoch. This backend already required the separator; the
    /// assertion lives here as the conformance half of the SQLite fix (both
    /// backends now share `SessionKey::epoch_after_base`), so a future
    /// divergence reddens on whichever side moves.
    #[tokio::test]
    async fn a_prefix_sibling_peer_does_not_lend_its_epoch() {
        let (store, _dir) = temp_store();
        let short = SessionKey::dm(
            "main",
            "telegram",
            "123",
            crate::routing::session_key::DmScope::PerPeer,
        );
        let long = SessionKey::dm(
            "main",
            "telegram",
            "1234",
            crate::routing::session_key::DmScope::PerPeer,
        );
        store.get_or_create(&short).await.unwrap();
        store.get_or_create(&long.with_epoch(2)).await.unwrap();

        assert_eq!(
            store
                .get_current_epoch(&short.base_key_pattern())
                .await
                .unwrap(),
            0,
            "peer 123 must not be routed into peer 1234's epoch"
        );
    }
}

#[cfg(test)]
mod default_backend_parity_guards {
    use super::*;

    #[tokio::test]
    async fn file_session_persists_activation_and_new_activity() {
        let (store, _dir) = temp_store();
        let key = SessionKey::main("reactivate");
        let key_str = key.to_key_string();
        store.get_or_create(&key).await.unwrap();
        for state in [
            SessionState::Created,
            SessionState::Idle,
            SessionState::Active,
        ] {
            let mut guard = store.lock_metadata(&key_str).await.unwrap();
            let meta = guard.existing_mut().unwrap();
            meta.last_active_at = if state == SessionState::Active {
                0
            } else {
                chrono::Utc::now().timestamp()
            };
            meta.state = Some(state);
            guard.commit().await.unwrap();
            let active = store.get_or_create(&key).await.unwrap();
            let saved = store.read_metadata(&key_str).await.unwrap().unwrap();
            assert_eq!(saved.state, Some(SessionState::Active));
            assert!(saved.last_active_at > 0);
            assert_eq!(saved.last_active_at, active.last_active_at);
        }
    }

    #[tokio::test]
    async fn same_second_active_session_needs_no_metadata_write() {
        let (store, _dir) = temp_store();
        let key = SessionKey::main("active");
        let path = store.metadata_path(&key.to_key_string());
        store.get_or_create(&key).await.unwrap();
        for _ in 0..50 {
            let active = store.get_or_create(&key).await.unwrap();
            assert_eq!(active.state, Some(SessionState::Active));
            meta::failpoint::fail_next_write(&path);
            let result = store.get_or_create(&key).await;
            let skipped = meta::failpoint::take(&path);
            if chrono::Utc::now().timestamp() == active.last_active_at {
                assert!(skipped);
                assert_eq!(result.unwrap().last_active_at, active.last_active_at);
                return;
            }
        }
        panic!("no two session reads completed in the same second");
    }

    fn temp_store() -> (FileSessionStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };
        (FileSessionStore::new(config).expect("store"), dir)
    }

    fn msg(role: &str, content: &str) -> MessageRecord {
        MessageRecord {
            id: uuid::Uuid::new_v4().to_string(),
            role: role.into(),
            content: content.into(),
            timestamp: chrono::Utc::now().timestamp_millis(),
            metadata: None,
            input_tokens: 0,
            output_tokens: 0,
            tool_call_id: None,
            tool_name: None,
        }
    }

    /// The two hot transcript writers must both take the session's write lock.
    ///
    /// Asserted by BLOCKING, not by racing. A test that spawns two writers and
    /// checks whether an update survived is a coin flip that passes most of the
    /// time — the worst shape of guard, because a green run proves nothing and
    /// a red one gets rerun. Here the test holds the lock itself and requires
    /// each writer to time out: if the function does not take the lock it
    /// returns immediately and the `timeout` resolves `Ok`, which fails.
    ///
    /// ⚠️ The guard must NOT hold the lock across a `join`/`await` of the thing
    /// it is testing (CLAUDE.md 附录 D.10.10: a test whose PASS path is also its
    /// deadlock path stalls the whole suite with zero output). `timeout` is what
    /// makes this safe — the await always ends, lock or no lock.
    #[tokio::test]
    async fn the_two_hot_transcript_writers_take_the_session_write_lock() {
        use std::time::Duration;

        let (store, _dir) = temp_store();
        let key = SessionKey::from_key_string("agent:locked:main").unwrap();
        store.get_or_create(&key).await.unwrap();
        store
            .append_message(&key, msg("assistant", "prior"))
            .await
            .unwrap();

        let held = store.lock_metadata(&key.to_key_string()).await.unwrap();

        let stamp = tokio::time::timeout(
            Duration::from_millis(150),
            store.stamp_and_bill_in_range(&key, 0, 99, &serde_json::json!({"run_id": "r1"}), None),
        )
        .await;
        assert!(
            stamp.is_err(),
            "stamp_and_bill_in_range completed while the session write \
             lock was held — it is doing an UNLOCKED read-modify-write of \
             transcript.jsonl at the end of every run on the default backend, \
             and the update it loses is the user's newest message"
        );

        let append = tokio::time::timeout(
            Duration::from_millis(150),
            store.append_message(&key, msg("user", "raced")),
        )
        .await;
        assert!(
            append.is_err(),
            "append_message completed while the session write lock was held — \
             its transcript append is outside the critical section, so it can \
             land between the other writer's read and its write"
        );

        // The discriminator. The two timeouts above prove each CALL blocks, but
        // they cannot see a writer that does part of its work before reaching
        // the lock — `append_message` used to append the transcript line first
        // and take the lock afterwards, so it still timed out while having
        // already mutated the file. Read the transcript with the lock still
        // held: nothing may have landed.
        let mid = store
            .read_transcript(&key.to_key_string(), None)
            .await
            .unwrap();
        assert_eq!(
            mid.len(),
            1,
            "a writer mutated transcript.jsonl while the session write lock was \
             held by someone else — it did work BEFORE taking the lock, so the \
             lock does not cover the read-modify-write it is supposed to"
        );

        // Releasing it must let both through: without this the assertions above
        // are also satisfied by a function that simply never returns.
        drop(held);
        tokio::time::timeout(
            Duration::from_secs(5),
            store.stamp_and_bill_in_range(&key, 0, 99, &serde_json::json!({"run_id": "r1"}), None),
        )
        .await
        .expect("stamp must proceed once the lock is free")
        .expect("stamp must succeed");
        tokio::time::timeout(
            Duration::from_secs(5),
            store.append_message(&key, msg("user", "raced")),
        )
        .await
        .expect("append must proceed once the lock is free")
        .expect("append must succeed");

        let rows = store.get_history(&key, None).await.unwrap();
        assert_eq!(
            rows.len(),
            2,
            "both writers' effects must survive: the prior assistant row (which \
             the stamp REWRITES rather than adds to) plus the appended one"
        );
        assert!(
            rows.iter().any(|m| m.content == "raced"),
            "the appended message must not be lost to the rewrite"
        );
    }

    /// The default backend must publish the frame clients actually listen for.
    ///
    /// `sessions.changed` is a raw string topic with no subscriber anywhere in
    /// the tree; the Panel sidebar handles `run.session_updated`, whose only
    /// producer was the SQLite twin. Asserted through `client_method()` rather
    /// than a literal, so renaming the frame moves both halves together.
    #[tokio::test]
    async fn a_store_change_publishes_the_frame_clients_subscribe_to() {
        let (store, _dir) = temp_store();
        let bus = Arc::new(GatewayEventBus::new());
        let mut rx = bus.subscribe_typed();
        let store = store.with_event_bus(bus);

        let key = SessionKey::from_key_string("agent:framecheck:main").unwrap();
        store.get_or_create(&key).await.unwrap();

        let mut saw = None;
        while let Ok(frame) = rx.try_recv() {
            if let crate::gateway::events::GatewayEventFrame::SessionUpdated {
                session_key, ..
            } = &frame
            {
                assert_eq!(session_key, &key.to_key_string());
                saw = frame.stream_method();
            }
        }
        // Derived, not restated: what makes this frame reachable by a client is
        // that it HAS a `stream.*` method at all — the raw `sessions.changed`
        // topic this store also publishes has none, which is exactly why no
        // client has ever handled it.
        assert!(
            saw.is_some(),
            "the default (file) backend published nothing on the stream plane — \
             a delete/reset/patch/close never reaches a second tab until reload"
        );
    }

    /// A rename made in one window reaches every other open window: the topic
    /// is the title the Sessions list and the subagent groups show, and before
    /// this frame a second window kept the old title until it re-fetched.
    #[tokio::test]
    async fn a_rename_publishes_the_frame_clients_subscribe_to() {
        let (store, _dir) = temp_store();
        let bus = Arc::new(GatewayEventBus::new());
        let key = SessionKey::from_key_string("agent:renamecheck:main").unwrap();
        store.get_or_create(&key).await.unwrap();
        let mut rx = bus.subscribe_typed();
        let store = store.with_event_bus(bus);

        store.set_topic(&key, "Ship notes").await.unwrap();

        let mut announced = 0;
        while let Ok(frame) = rx.try_recv() {
            if let crate::gateway::events::GatewayEventFrame::SessionUpdated {
                session_key,
                origin_run_id,
                ..
            } = &frame
            {
                assert_eq!(session_key, &key.to_key_string());
                assert_eq!(origin_run_id, &None, "a rename is not a run");
                announced += 1;
            }
        }
        assert_eq!(announced, 1, "a rename must announce itself exactly once");
    }

    /// The stamp's trait default writes nothing. On the DEFAULT backend that
    /// silently dropped the projector's only per-message run metadata, so
    /// `chat.history` returned null `run_id`/occupancy for every assistant row
    /// and the Panel's context gauge stayed hidden after every reload.
    ///
    /// Also pins the RANGE: a second run's row sits above the first run's meta
    /// seq, and must not be the one stamped. "The newest assistant row" — what
    /// this used to select — gets that wrong on every session with two runs.
    #[tokio::test]
    async fn the_default_backend_stamps_the_row_inside_the_runs_own_range() {
        let (store, _dir) = temp_store();
        let key = SessionKey::from_key_string("agent:stampcheck:main").unwrap();
        let key_str = key.to_key_string();
        store.get_or_create(&key).await.unwrap();
        for (seq, role, content) in [
            (1u64, "user", "hi"),
            (2, "assistant", "hello"),
            (5, "assistant", "later run"),
        ] {
            let mut record = msg(role, content);
            record.id = crate::session::projection::row_id(&key_str, seq);
            store.append_message(&key, record).await.unwrap();
        }

        let meta = serde_json::json!({ "run_id": "run-7", "context_tokens": 1234 });
        assert_eq!(
            store
                .stamp_and_bill_in_range(&key, 0, 3, &meta, None)
                .await
                .unwrap(),
            StampOutcome::Stamped
        );
        // Replay: the same meta must recognise its own stamp and refuse to
        // re-apply it, which is what keeps the caller from billing twice.
        assert_eq!(
            store
                .stamp_and_bill_in_range(&key, 0, 3, &meta, None)
                .await
                .unwrap(),
            StampOutcome::AlreadyStamped
        );

        let history = store.get_history(&key, None).await.unwrap();
        let stamped = history
            .iter()
            .find(|m| m.content == "hello")
            .expect("assistant row");
        assert_eq!(
            stamped.metadata.as_ref().and_then(|m| m.get("run_id")),
            Some(&serde_json::json!("run-7")),
            "the run metadata the projector produced never reached the transcript"
        );
        assert!(
            history
                .iter()
                .find(|m| m.content == "later run")
                .expect("second run's row")
                .metadata
                .is_none(),
            "a row above the meta's seq belongs to a later run"
        );
        // The rest of the transcript must survive the rewrite.
        assert_eq!(history.len(), 3);
        assert_eq!(history[0].content, "hi");
    }

    /// A run whose assistant row never reached the transcript has nothing to
    /// stamp — and the caller must be able to tell that from a successful
    /// write, because it bills on one and not the other.
    #[tokio::test]
    async fn a_range_with_no_assistant_row_is_named_not_silently_ok() {
        let (store, _dir) = temp_store();
        let key = SessionKey::from_key_string("agent:norange:main").unwrap();
        store.get_or_create(&key).await.unwrap();
        let mut record = msg("assistant", "hello");
        record.id = crate::session::projection::row_id(&key.to_key_string(), 9);
        store.append_message(&key, record).await.unwrap();

        assert_eq!(
            store
                .stamp_and_bill_in_range(
                    &key,
                    0,
                    3,
                    &serde_json::json!({ "run_id": "run-7" }),
                    None
                )
                .await
                .unwrap(),
            StampOutcome::NoRowInRange
        );
    }

    #[tokio::test]
    async fn file_coordination_budget_accumulates_across_restart() {
        let (store, dir) = temp_store();
        let key = SessionKey::main("coordination");
        assert_eq!(store.get_total_tokens(&key).await.unwrap(), None);
        assert!(store.bill_coordination(&key, file_bill()).await.is_err());
        store.get_or_create(&key).await.unwrap();
        assert_eq!(store.get_total_tokens(&key).await.unwrap(), Some(0));
        let (first, second) = tokio::join!(
            store.bill_coordination(&key, file_bill()),
            store.bill_coordination(&key, file_bill())
        );
        first.unwrap();
        second.unwrap();
        drop(store);
        let reopened = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(reopened.get_total_tokens(&key).await.unwrap(), Some(140));
        let meta = reopened.get_or_create(&key).await.unwrap();
        assert_eq!((meta.input_tokens, meta.output_tokens), (90, 50));
        assert_eq!(meta.estimated_cost_usd, 0.24);
    }

    #[tokio::test]
    async fn file_coordination_budget_propagates_io_errors() {
        let (store, _dir) = temp_store();
        let key = SessionKey::main("coordination");
        let path = store.metadata_path(&key.to_key_string());
        store.get_or_create(&key).await.unwrap();
        store.bill_coordination(&key, file_bill()).await.unwrap();
        meta::failpoint::fail_next_write(&path);
        assert!(store.bill_coordination(&key, file_bill()).await.is_err());
        assert_eq!(store.get_total_tokens(&key).await.unwrap(), Some(70));
        std::fs::write(&path, b"{").unwrap();
        assert!(store.get_total_tokens(&key).await.is_err());
        assert!(store.bill_coordination(&key, file_bill()).await.is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"{");
    }

    fn file_bill() -> RunBill {
        RunBill {
            input_tokens: 45,
            output_tokens: 25,
            cost_usd: 0.12,
            cost_coverage: Some(aleph_protocol::team_usage::UsageCostTotal {
                usd: Some(0.12),
                complete_calls: 1,
                unpriced_calls: 1,
                ..Default::default()
            }),
            model: Some("claude".into()),
            model_provider: None,
        }
    }

    async fn store_with_row(key_str: &str) -> (FileSessionStore, tempfile::TempDir, SessionKey) {
        let (store, dir) = temp_store();
        let key = SessionKey::from_key_string(key_str).unwrap();
        store.get_or_create(&key).await.unwrap();
        let mut record = msg("assistant", "hello");
        record.id = crate::session::projection::row_id(key_str, 2);
        store.append_message(&key, record).await.unwrap();
        (store, dir, key)
    }

    #[tokio::test]
    async fn personal_chat_route_serializes_replays_without_creating_session_metadata() {
        use crate::gateway::session_store::chat_route::{ChatRoute, RouteChange};
        let (store, dir) = temp_store();
        let session = "agent:main:main:s1";
        let change = |finish| RouteChange {
            key: "stable",
            payload: "4",
            finish,
        };
        let (a, b) = tokio::join!(
            store.chat_route(session, change(None)),
            store.chat_route(session, change(None))
        );
        assert_ne!(a.is_ok(), b.is_ok());
        let result = serde_json::json!({"run_id":"ordinary"});
        store
            .chat_route(session, change(Some(ChatRoute::Ordinary(result.clone()))))
            .await
            .unwrap();
        assert!(
            matches!(store.chat_route(session,change(None)).await.unwrap(), ChatRoute::Ordinary(v) if v==result)
        );
        assert!(!store.metadata_path(session).exists());
        assert!(!dir.path().join("coord.db").exists());
    }

    #[tokio::test]
    async fn activity_scan_isolates_damaged_rows_and_applies_filter_before_limit() {
        let (store, dir, key) = store_with_row("agent:visible:main").await;
        let other = SessionKey::from_key_string("agent:hidden:main").unwrap();
        store.get_or_create(&other).await.unwrap();
        let damaged = dir.path().join("damaged");
        std::fs::create_dir(&damaged).unwrap();
        std::fs::write(damaged.join("metadata.json"), b"{").unwrap();
        std::fs::write(dir.path().join("unrelated"), b"file").unwrap();
        assert_eq!(
            store
                .list_sessions(SessionFilter::default())
                .await
                .unwrap()
                .len(),
            2
        );
        let rows = store
            .list_sessions(SessionFilter {
                agent_id: Some("visible".into()),
                limit: Some(1),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, key.to_key_string());
    }

    async fn stamped_id(store: &FileSessionStore, key_str: &str) -> Option<String> {
        store
            .read_transcript(key_str, None)
            .await
            .unwrap()
            .into_iter()
            .find(|m| m.role == "assistant")
            .and_then(|m| m.metadata)
            .and_then(|m| m.get("run_id").and_then(|v| v.as_str()).map(str::to_string))
    }

    async fn assistant_metadata(
        store: &FileSessionStore,
        key_str: &str,
    ) -> Option<serde_json::Value> {
        store
            .read_transcript(key_str, None)
            .await
            .unwrap()
            .into_iter()
            .find(|m| m.role == "assistant")
            .and_then(|m| m.metadata)
    }

    /// Review Focus 5 on the DEFAULT backend: stamp and bill in one call; a
    /// replay is `AlreadyStamped` and adds nothing.
    #[tokio::test]
    async fn the_default_backend_stamps_and_bills_once_and_a_replay_adds_nothing() {
        let key_str = "agent:filebill:main";
        let (store, _dir, key) = store_with_row(key_str).await;
        let meta = serde_json::json!({ "run_id": "r" });
        let bill = file_bill();
        for (pass, expected) in [
            (1, StampOutcome::Stamped),
            (2, StampOutcome::AlreadyStamped),
        ] {
            assert_eq!(
                store
                    .stamp_and_bill_in_range(&key, 1, 4, &meta, Some(&bill))
                    .await
                    .unwrap(),
                expected,
                "pass {pass}"
            );
            let m = store.get_metadata(&key).await.unwrap().unwrap();
            assert_eq!((m.input_tokens, m.output_tokens), (45, 25), "pass {pass}");
            assert_eq!(m.estimated_cost_usd, 0.12, "pass {pass}");
            assert_eq!(m.usage_cost_coverage, bill.cost_coverage, "pass {pass}");
            assert_eq!(m.model.as_deref(), Some("claude"), "pass {pass}");
        }
        assert_eq!(stamped_id(&store, key_str).await.as_deref(), Some("r"));
    }

    /// F10 on the default backend: `metadata.json` refuses the bill, the stamp
    /// is rolled back under the same lock, and the replay bills.
    #[tokio::test]
    async fn a_refused_metadata_write_rolls_the_stamp_back() {
        let key_str = "agent:filerollback:main";
        let (store, _dir, key) = store_with_row(key_str).await;
        let bus = Arc::new(GatewayEventBus::new());
        let mut rx = bus.subscribe_typed();
        let store = store.with_event_bus(bus);
        let meta = serde_json::json!({ "run_id": "r" });
        let bill = file_bill();
        meta::failpoint::fail_next_write(&store.metadata_path(key_str));
        assert!(store
            .stamp_and_bill_in_range(&key, 1, 4, &meta, Some(&bill))
            .await
            .is_err());
        let mut announced = 0;
        while let Ok(frame) = rx.try_recv() {
            if let crate::gateway::events::GatewayEventFrame::SessionUpdated {
                session_key, ..
            } = &frame
            {
                if session_key == key_str {
                    announced += 1;
                }
            }
        }
        assert_eq!(
            announced, 0,
            "a rolled-back stamp billed nothing and must not announce usage"
        );
        assert_eq!(stamped_id(&store, key_str).await, None, "rolled back");
        assert!(
            assistant_metadata(&store, key_str).await.is_none(),
            "rolled back to no metadata, not to a Null or empty object"
        );
        assert_eq!(
            store
                .get_metadata(&key)
                .await
                .unwrap()
                .unwrap()
                .input_tokens,
            0
        );

        assert_eq!(
            store
                .stamp_and_bill_in_range(&key, 1, 4, &meta, Some(&bill))
                .await
                .unwrap(),
            StampOutcome::Stamped
        );
        assert_eq!(
            store
                .get_metadata(&key)
                .await
                .unwrap()
                .unwrap()
                .input_tokens,
            45
        );
    }

    /// Review Focus 3 on the default backend: no `metadata.json` to bill ⇒
    /// `Err` before the transcript is touched.
    #[tokio::test]
    async fn a_bill_for_a_session_with_no_metadata_is_refused_before_the_stamp() {
        let key_str = "agent:filenometa:main";
        let (store, _dir, key) = store_with_row(key_str).await;
        std::fs::remove_file(store.metadata_path(key_str)).unwrap();
        let result = store
            .stamp_and_bill_in_range(
                &key,
                1,
                4,
                &serde_json::json!({ "run_id": "r" }),
                Some(&file_bill()),
            )
            .await;
        assert!(
            matches!(result, Err(SessionStoreError::NotFound(_))),
            "{result:?}"
        );
        assert_eq!(stamped_id(&store, key_str).await, None);

        // Once metadata.json exists again, the same call bills once — the
        // refusal above did not consume the row's ability to be stamped.
        store.get_or_create(&key).await.unwrap();
        assert_eq!(
            store
                .stamp_and_bill_in_range(
                    &key,
                    1,
                    4,
                    &serde_json::json!({ "run_id": "r" }),
                    Some(&file_bill()),
                )
                .await
                .unwrap(),
            StampOutcome::Stamped
        );
        let m = store.get_metadata(&key).await.unwrap().unwrap();
        assert_eq!((m.input_tokens, m.output_tokens), (45, 25));
    }

    /// §9 parity fix: a bill on the default backend publishes `SessionUpdated`
    /// like the SQLite twin does, and a replay (which adds nothing) publishes
    /// nothing.
    #[tokio::test]
    async fn a_billed_stamp_announces_but_an_already_stamped_replay_does_not() {
        let key_str = "agent:filebillnotify:main";
        let (store, _dir, key) = store_with_row(key_str).await;
        let bus = Arc::new(GatewayEventBus::new());
        let mut rx = bus.subscribe_typed();
        let store = store.with_event_bus(bus);
        let meta = serde_json::json!({ "run_id": "r" });
        let bill = file_bill();

        assert_eq!(
            store
                .stamp_and_bill_in_range(&key, 1, 4, &meta, Some(&bill))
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
                if session_key == key_str {
                    announced += 1;
                }
            }
        }
        assert_eq!(
            announced, 1,
            "exactly one SessionUpdated must follow a billed stamp"
        );

        assert_eq!(
            store
                .stamp_and_bill_in_range(&key, 1, 4, &meta, Some(&bill))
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
                if session_key == key_str {
                    announced_on_replay += 1;
                }
            }
        }
        assert_eq!(
            announced_on_replay, 0,
            "an AlreadyStamped replay adds nothing and must not announce"
        );
    }
}

#[cfg(test)]
mod reap_tests {
    use super::*;

    fn temp_store() -> (FileSessionStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };
        (FileSessionStore::new(config).expect("store"), dir)
    }

    #[tokio::test]
    async fn lossy_windows_recovery_reaper_skips_a_directory_reclaimed_by_an_alias() {
        WINDOWS_SESSION_DIRS
            .scope((), async {
                let (store, _tmp) = temp_store();
                let previous = SessionKey::main("main").with_epoch(1);
                let alias = SessionKey::parse("agent:main_main:s1").unwrap();
                let listed = store.get_or_create(&previous).await.unwrap();
                assert!(store.delete_session(&previous).await.unwrap().deleted);
                store.get_or_create(&alias).await.unwrap();
                assert!(!store.remove_expired(&listed).await.unwrap());
                assert_eq!(
                    store.get_metadata(&alias).await.unwrap().unwrap().key,
                    alias.to_key_string()
                );
            })
            .await;
    }

    /// A session that has BEEN there for `age_secs` and been quiet the whole
    /// time: both clocks aged, which is the only shape a real aged session has.
    ///
    /// Ageing `last_active_at` alone would describe something else entirely —
    /// a conversation written just now that claims to be old, i.e. exactly what
    /// `a_replayed_transcript_is_not_reaped_in_the_boot_that_wrote_it` builds
    /// and what the reaper must NOT take.
    async fn seed(store: &FileSessionStore, key: &SessionKey, age_secs: i64) {
        seed_clocks(store, key, age_secs, age_secs).await;
    }

    /// The two clocks separately: `idle_secs` ago for the newest message,
    /// `existed_secs` ago for the row itself.
    async fn seed_clocks(
        store: &FileSessionStore,
        key: &SessionKey,
        idle_secs: i64,
        existed_secs: i64,
    ) {
        store.get_or_create(key).await.unwrap();
        let key_str = key.to_key_string();
        let now = chrono::Utc::now().timestamp();
        let mut guard = store.lock_metadata(&key_str).await.unwrap();
        let meta = guard.existing_mut().unwrap();
        meta.last_active_at = now - idle_secs;
        meta.created_at = now - existed_secs;
        guard.commit().await.unwrap();
    }

    /// A cron transcript projected from an old event log — an import, a
    /// backfill, a reconciler replaying at boot — arrives with an old
    /// `last_active_at` and a `created_at` of seconds ago.
    ///
    /// `last_active_at` follows the MESSAGE (it has to: the session list sorts
    /// on it and a client renders it as `updated_at`), so it says "100 days
    /// idle" the instant the row is written. Measured by that alone, the reaper
    /// deletes the transcript in the same boot that materialised it. Nothing
    /// can have been idle for longer than it has existed.
    #[tokio::test]
    async fn a_replayed_transcript_is_not_reaped_in_the_boot_that_wrote_it() {
        let (store, _dir) = temp_store();
        let day = 86_400_i64;

        let replayed = SessionKey::task("main", "cron", "just-replayed");
        seed_clocks(&store, &replayed, 100 * day, 5).await;

        let cutoff = chrono::Utc::now().timestamp() - 30 * day;
        let deleted = store.reap_task_sessions("cron", cutoff).await.unwrap();

        assert_eq!(
            deleted, 0,
            "the reaper deleted a transcript written five seconds ago because \
             the conversation it records happened 100 days ago"
        );
        assert!(store.session_dir(&replayed.to_key_string()).exists());
    }

    /// The same floor on the other sweep, plus the control that says the sweep
    /// still sweeps — a floor that quietly disabled `cleanup_expired` would
    /// pass every "it did not delete" assertion ever written.
    #[tokio::test]
    async fn cleanup_expired_measures_idleness_from_when_the_session_existed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let day = 86_400_i64;
        let store = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            session_expiry_secs: (30 * day) as u64,
            ..Default::default()
        })
        .expect("store");

        let aged = SessionKey::ephemeral("aged");
        let replayed = SessionKey::ephemeral("replayed");
        seed_clocks(&store, &aged, 100 * day, 100 * day).await;
        seed_clocks(&store, &replayed, 100 * day, 5).await;

        let deleted = store.cleanup_expired().await.unwrap();

        assert_eq!(
            deleted, 1,
            "exactly the session that has been idle as long as it has existed"
        );
        assert!(
            !store.session_dir(&aged.to_key_string()).exists(),
            "the genuinely idle session survived — the floor disabled the sweep \
             instead of bounding it"
        );
        assert!(
            store.session_dir(&replayed.to_key_string()).exists(),
            "a session created five seconds ago was swept as expired"
        );
    }

    #[tokio::test]
    async fn reaps_only_old_cron_sessions() {
        let (store, _dir) = temp_store();
        let day = 86_400_i64;

        let old_cron = SessionKey::task("main", "cron", "daily-1");
        let fresh_cron = SessionKey::task("main", "cron", "daily-2");
        let old_team = SessionKey::task("main", "team", "t-1"); // sibling task sub-type
        let main = SessionKey::main("main");

        seed(&store, &old_cron, 100 * day).await;
        seed(&store, &fresh_cron, day).await;
        seed(&store, &old_team, 100 * day).await;
        seed(&store, &main, 100 * day).await;

        let cutoff = chrono::Utc::now().timestamp() - 30 * day;
        let deleted = store.reap_task_sessions("cron", cutoff).await.unwrap();

        assert_eq!(deleted, 1, "only the aged cron session should be reaped");
        assert!(!store.session_dir(&old_cron.to_key_string()).exists());
        assert!(store.session_dir(&fresh_cron.to_key_string()).exists());
        assert!(
            store.session_dir(&old_team.to_key_string()).exists(),
            "sibling task sub-types must survive"
        );
        assert!(store.session_dir(&main.to_key_string()).exists());
    }

    #[tokio::test]
    async fn empty_store_reaps_nothing() {
        let (store, _dir) = temp_store();
        let cutoff = chrono::Utc::now().timestamp();
        assert_eq!(store.reap_task_sessions("cron", cutoff).await.unwrap(), 0);
    }
}

#[cfg(test)]
mod archive_tests {
    use super::*;

    #[test]
    fn rename_failure_classifies_destination_before_os_error() {
        for code in [5, 32, 33, 13] {
            assert_eq!(
                archive_rename_failure(&std::io::Error::from_raw_os_error(code), true),
                ArchiveRenameFailure::Collision
            );
        }
        for code in [5, 32, 33] {
            assert_eq!(
                archive_rename_failure(&std::io::Error::from_raw_os_error(code), false),
                if cfg!(windows) {
                    ArchiveRenameFailure::SharingConflict
                } else {
                    ArchiveRenameFailure::Terminal
                }
            );
        }
    }

    #[test]
    fn rename_failure_does_not_retry_unrelated_or_untyped_errors() {
        for code in [2, 3, 13, 30, 80, 183] {
            assert_eq!(
                archive_rename_failure(&std::io::Error::from_raw_os_error(code), false),
                ArchiveRenameFailure::Terminal
            );
        }
        assert_eq!(
            archive_rename_failure(
                &std::io::Error::from(std::io::ErrorKind::PermissionDenied),
                false
            ),
            ArchiveRenameFailure::Terminal
        );
    }

    #[cfg(windows)]
    #[tokio::test(start_paused = true)]
    async fn delete_session_bounds_windows_sharing_denial_and_preserves_source() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::Duration;
        use tokio::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        })
        .unwrap();
        let key = SessionKey::main("main");
        store.get_or_create(&key).await.unwrap();
        let source = store.session_dir(&key.to_key_string());
        // Share reads/writes, but deliberately deny FILE_SHARE_DELETE.
        let handle = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(3)
            .open(source.join("held.txt"))
            .unwrap();
        let started = Instant::now();
        let deletion = store.delete_session(&key);
        tokio::pin!(deletion);
        tokio::select! {
            biased;
            result = &mut deletion => panic!("must wait for the held child: {result:?}"),
            _ = tokio::time::sleep(Duration::from_millis(1)) => {}
        }
        // Introduce a real name collision after the first sharing denial.
        // The next suffix must not reset the already-started sharing budget.
        let archive = dir
            .path()
            .join(".archive")
            .join(chrono::Utc::now().format("%Y-%m-%d").to_string());
        let incumbent = archive.join("agent_main_main");
        std::fs::create_dir(&incumbent).unwrap();
        std::fs::write(incumbent.join("original.txt"), b"original").unwrap();
        let error = deletion.await.unwrap_err().to_string();
        let elapsed = started.elapsed();
        println!("held child: {error}; elapsed={elapsed:?}");
        assert!(error.contains("Archive session failed"), "{error}");
        assert!(error.contains("os error 5"), "{error}");
        assert!(source.exists());
        // A held handle must exhaust a finite backoff, not fail immediately
        // or spin forever. Keep the handle alive until after both checks.
        // Six delays of 25, 50, 100, 200, 400, 800ms exhaust the budget.
        // Allow at most one virtual timer tick of rounding per delay.
        assert!(elapsed >= Duration::from_millis(1575), "{elapsed:?}");
        assert!(elapsed <= Duration::from_millis(1581), "{elapsed:?}");
        drop(handle);
        assert!(store.delete_session(&key).await.unwrap().deleted);
        assert_eq!(std::fs::read_dir(&archive).unwrap().count(), 2);
        assert_eq!(
            std::fs::read(incumbent.join("original.txt")).unwrap(),
            b"original"
        );
        assert!(archive.join("agent_main_main-1/held.txt").exists());
    }

    #[cfg(windows)]
    #[tokio::test(start_paused = true)]
    async fn delete_session_retries_same_destination_after_child_handle_release() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        })
        .unwrap();
        let key = SessionKey::main("main");
        store.get_or_create(&key).await.unwrap();
        let source = store.session_dir(&key.to_key_string());
        let handle = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(3)
            .open(source.join("held.txt"))
            .unwrap();
        let deletion = store.delete_session(&key);
        tokio::pin!(deletion);
        // Paused time cannot auto-advance while Tokio's blocking filesystem
        // work is running. The biased branch runs the real rename before the
        // 1ms virtual deadline; only the production backoff can let it expire.
        tokio::select! {
            biased;
            result = &mut deletion => panic!("must wait for the held child: {result:?}"),
            _ = tokio::time::sleep(Duration::from_millis(1)) => {}
        }
        assert!(source.exists());
        drop(handle);
        assert!(deletion.await.unwrap().deleted);
        let archive = dir
            .path()
            .join(".archive")
            .join(chrono::Utc::now().format("%Y-%m-%d").to_string());
        let names = std::fs::read_dir(archive)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["agent_main_main"]);
    }

    #[tokio::test]
    async fn shell_session_guard_orders_archive_and_same_key_recreation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        })
        .expect("store");
        let key = SessionKey::main("main");
        store.get_or_create(&key).await.unwrap();

        let guard = store.lock_metadata(&key.to_key_string()).await.unwrap();
        let archive = store.delete_session(&key);
        tokio::pin!(archive);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(500), &mut archive)
                .await
                .is_err(),
            "archive committed while the existing session mutation guard was held"
        );
        assert!(guard.existing().is_some());
        drop(guard);

        assert!(archive.await.unwrap().deleted);
        let after_archive = store.lock_metadata(&key.to_key_string()).await.unwrap();
        assert!(after_archive.existing().is_none());
        drop(after_archive);
        store.get_or_create(&key).await.unwrap();
        let recreated = store.lock_metadata(&key.to_key_string()).await.unwrap();
        assert!(recreated.existing().is_some());
    }

    #[tokio::test]
    async fn shell_session_witness_rechecks_metadata_and_rejects_a_recreated_key() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        })
        .unwrap();
        let key = SessionKey::main("main");
        store.get_or_create(&key).await.unwrap();
        let guard = store
            .prepare_shell_session(&key, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(guard.metadata().unwrap().key, key.to_key_string());
        let identity = guard.identity().clone();
        assert!(store
            .prepare_shell_session(&key, Some(&identity))
            .await
            .unwrap()
            .is_none());
        let (prepared, ()) = tokio::join!(biased;
            store.prepare_shell_session(&key, Some(&identity)),
            async move {tokio::task::yield_now().await; drop(guard);}
        );
        assert!(prepared.unwrap().is_some());

        assert!(store
            .prepare_shell_session(&key, Some(&identity))
            .await
            .unwrap()
            .is_some());
        assert!(store.delete_session(&key).await.unwrap().deleted);
        store.get_or_create(&key).await.unwrap();
        assert!(store
            .prepare_shell_session(&key, Some(&identity))
            .await
            .unwrap()
            .is_none());
        assert!(store
            .prepare_shell_session(&key, None)
            .await
            .unwrap()
            .is_some());
    }

    #[tokio::test]
    async fn delete_session_reuses_a_key_without_colliding_with_its_archive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        })
        .expect("store");
        let key = SessionKey::main("main");

        store.get_or_create(&key).await.unwrap();
        assert!(store.delete_session(&key).await.unwrap().deleted);
        store.get_or_create(&key).await.unwrap();
        assert!(store.delete_session(&key).await.unwrap().deleted);

        let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
        let archive = dir.path().join(".archive").join(date);
        let mut entries = tokio::fs::read_dir(&archive).await.unwrap();
        let mut names = Vec::new();
        while let Some(entry) = entries.next_entry().await.unwrap() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }

        let base = sanitize_key_for_dir(&key.to_key_string());
        assert_eq!(names.len(), 2);
        assert!(names.contains(&base));
        assert!(names.contains(&format!("{base}-1")));
    }
}

#[cfg(test)]
mod emit_tests {
    use super::*;
    use crate::memory::store::markdown::MarkdownSessionStore;
    use crate::memory::store::raw_memory::{RawMemorySource, RawMemoryStore};

    fn msg(role: &str, content: &str) -> MessageRecord {
        MessageRecord {
            id: format!("m-{role}-{}", content.len()),
            role: role.to_string(),
            content: content.to_string(),
            timestamp: 0,
            metadata: None,
            input_tokens: 0,
            output_tokens: 0,
            tool_call_id: None,
            tool_name: None,
        }
    }

    fn temp_store(
        writer: Option<Arc<dyn RawMemoryStore>>,
    ) -> (FileSessionStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };
        let mut store = FileSessionStore::new(config).expect("store");
        if let Some(w) = writer {
            store = store.with_raw_memory_writer(w);
        }
        (store, dir)
    }

    async fn wait_for_session_end(
        raw: &Arc<dyn RawMemoryStore>,
        agent_id: &str,
    ) -> Vec<crate::memory::store::raw_memory::RawMemory> {
        // emit is fire-and-forget (spawned); poll briefly for the row.
        for _ in 0..50 {
            let rows = raw
                .get_raw_by_source(
                    RawMemorySource::SessionEnd {
                        reason: crate::memory::store::raw_memory::SessionEndReason::Disconnect,
                    },
                    agent_id,
                    16,
                )
                .await
                .unwrap();
            if !rows.is_empty() {
                return rows;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        Vec::new()
    }

    #[tokio::test]
    async fn close_session_emits_session_end_raw_when_writer_present() {
        let raw_dir = tempfile::tempdir().expect("raw tempdir");
        let raw: Arc<dyn RawMemoryStore> = Arc::new(
            MarkdownSessionStore::new(raw_dir.path())
                .await
                .expect("Markdown raw store"),
        );
        let (store, _dir) = temp_store(Some(raw.clone()));
        let key = SessionKey::Main {
            agent_id: "main".into(),
            main_key: "reflect".into(),
            epoch: 0,
        };
        store.get_or_create(&key).await.unwrap();
        store
            .append_message(
                &key,
                msg("user", "remember to rebuild wasm before the panel"),
            )
            .await
            .unwrap();
        store
            .append_message(&key, msg("assistant", "noted"))
            .await
            .unwrap();

        store.close_session(&key, None).await.unwrap();

        let rows = wait_for_session_end(&raw, "main").await;
        assert_eq!(rows.len(), 1, "expected one session_end raw");
        assert!(
            rows[0].content.contains("rebuild wasm"),
            "tail must carry the transcript, got: {}",
            rows[0].content
        );
    }

    #[tokio::test]
    async fn close_session_silent_without_writer() {
        let (store, _dir) = temp_store(None);
        let key = SessionKey::Main {
            agent_id: "main".into(),
            main_key: "nowriter".into(),
            epoch: 0,
        };
        store.get_or_create(&key).await.unwrap();
        store
            .append_message(&key, msg("user", "hello world this is content"))
            .await
            .unwrap();
        // Must not panic and must succeed even with no writer wired.
        store.close_session(&key, None).await.unwrap();
    }

    #[tokio::test]
    async fn already_stopped_session_does_not_double_emit() {
        let raw_dir = tempfile::tempdir().expect("raw tempdir");
        let raw: Arc<dyn RawMemoryStore> = Arc::new(
            MarkdownSessionStore::new(raw_dir.path())
                .await
                .expect("Markdown raw store"),
        );
        let (store, _dir) = temp_store(Some(raw.clone()));
        let key = SessionKey::Main {
            agent_id: "main".into(),
            main_key: "twice".into(),
            epoch: 0,
        };
        store.get_or_create(&key).await.unwrap();
        store
            .append_message(&key, msg("user", "some substantial content here please"))
            .await
            .unwrap();

        store.close_session(&key, None).await.unwrap();
        let _ = wait_for_session_end(&raw, "main").await;
        // Second close: session already Stopped → early return, no new emit.
        store.close_session(&key, None).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;

        let rows = raw
            .get_raw_by_source(
                RawMemorySource::SessionEnd {
                    reason: crate::memory::store::raw_memory::SessionEndReason::Disconnect,
                },
                "main",
                16,
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "second close must not emit again");
    }
}

#[cfg(test)]
mod patch_metadata_tests {
    use super::*;

    fn temp_store() -> (FileSessionStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };
        (FileSessionStore::new(config).expect("store"), dir)
    }

    #[tokio::test]
    async fn model_pin_generation_rejects_old_and_accepts_new_writes() {
        let (store, _dir) = temp_store();
        let key = SessionKey::parse("agent:pin-generation:main:s1").expect("key");
        store.get_or_create(&key).await.expect("create");

        let patch = |model: &str, generation: u64| SessionPatch {
            metadata: Some(serde_json::json!({
                crate::providers::session_model_handle::MODEL_PIN_SESSION_KEY: model,
                crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY:
                    generation.to_string(),
            })),
            ..Default::default()
        };

        let bad_key = SessionKey::parse("agent:pin-generation-malformed:main:s1").expect("key");
        store
            .get_or_create(&bad_key)
            .await
            .expect("create malformed");
        let mut malformed = store
            .read_metadata(&bad_key.to_key_string())
            .await
            .expect("read malformed fixture")
            .expect("malformed session metadata");
        malformed
            .identity_meta
            .get_or_insert_with(|| SessionIdentityMeta::owner("test"))
            .custom
            .insert(
                crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY
                    .to_string(),
                serde_json::json!("not-a-generation"),
            );
        tokio::fs::write(
            store.metadata_path(&bad_key.to_key_string()),
            serde_json::to_vec(&malformed).expect("serialize malformed fixture"),
        )
        .await
        .expect("write malformed fixture");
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
            .expect("ordinary patch must reject model pin metadata"));
        assert!(!store
            .patch_session_if_model_pin_generation_newer(&bad_key, &patch("ignored", 1), 1)
            .await
            .expect("reject malformed generation"));

        assert!(store
            .patch_session_if_model_pin_generation_newer(&key, &patch("first", 2), 2)
            .await
            .expect("first patch"));
        assert!(store
            .patch_session_if_model_pin_generation_newer(&key, &patch("metadata-wins", 99), 3,)
            .await
            .expect("generation-authoritative patch"));
        let after_authoritative_patch = store
            .get_metadata(&key)
            .await
            .expect("metadata after authoritative patch")
            .expect("session metadata");
        let authoritative_custom = after_authoritative_patch
            .identity_meta
            .expect("identity metadata")
            .custom;
        assert_eq!(
            authoritative_custom[crate::providers::session_model_handle::MODEL_PIN_SESSION_KEY],
            "metadata-wins"
        );
        assert_eq!(
            authoritative_custom
                [crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY],
            "3"
        );
        assert!(!store
            .patch_session_if_model_pin_generation_newer(&key, &patch("legacy", 0), 0)
            .await
            .expect("legacy patch must be stale"));
        let after_legacy = store
            .get_metadata(&key)
            .await
            .expect("metadata after legacy patch")
            .expect("session metadata");
        let legacy_custom = after_legacy
            .identity_meta
            .expect("identity metadata")
            .custom;
        assert_eq!(
            legacy_custom[crate::providers::session_model_handle::MODEL_PIN_SESSION_KEY],
            "metadata-wins"
        );
        assert_eq!(
            legacy_custom[crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY],
            "3"
        );
        assert!(!store
            .patch_session_if_model_pin_generation_newer(&key, &patch("stale", 1), 1)
            .await
            .expect("stale patch"));
        assert!(store
            .patch_session_if_model_pin_generation_newer(&key, &patch("new", 4), 4)
            .await
            .expect("new patch"));

        let custom = store
            .get_metadata(&key)
            .await
            .expect("read")
            .expect("session")
            .identity_meta
            .expect("identity")
            .custom;
        assert_eq!(
            custom[crate::providers::session_model_handle::MODEL_PIN_SESSION_KEY],
            "new"
        );
        assert_eq!(
            custom[crate::providers::session_model_handle::MODEL_PIN_GENERATION_SESSION_KEY],
            "4"
        );
    }

    /// per-session setting — the exec tier, the project root. This backend used
    /// to drop the whole map on the floor and still answer `Ok(true)`, so the
    /// Panel believed every write landed and none did. The tier feature was
    /// dead on this backend while its unit tests passed: they fed a
    /// hand-built metadata map straight to the READER and never went through
    /// the write path at all.
    #[tokio::test]
    async fn patch_metadata_reaches_identity_custom_and_survives_a_reread() {
        let (store, _dir) = temp_store();
        let key = SessionKey::parse("agent:main:main:s1").expect("key");
        store.get_or_create(&key).await.expect("create");

        let patch = SessionPatch {
            metadata: Some(serde_json::json!({ "exec_tier": "ask" })),
            ..Default::default()
        };
        assert!(
            store.patch_session(&key, &patch).await.expect("patch"),
            "patch must report it wrote"
        );

        // Re-read THROUGH the store, not from an in-memory handle: the bug was
        // in what got written to disk.
        let meta = store
            .get_metadata(&key)
            .await
            .expect("read")
            .expect("session exists");
        assert_eq!(
            meta.identity_meta
                .expect("identity_meta must exist after a metadata patch")
                .custom
                .get("exec_tier")
                .and_then(|v| v.as_str()),
            Some("ask"),
            "a reported-successful patch must actually persist the key"
        );
    }

    /// A second patch must not wipe the first: `custom` is a shared bag of
    /// per-session settings, so merging (not replacing) is the contract — the
    /// same one the sqlite backend keeps.
    #[tokio::test]
    async fn patch_metadata_merges_rather_than_replaces() {
        let (store, _dir) = temp_store();
        let key = SessionKey::parse("agent:main:main:s1").expect("key");
        store.get_or_create(&key).await.expect("create");

        for (k, v) in [("exec_tier", "ask"), ("think_level", "high")] {
            let patch = SessionPatch {
                metadata: Some(serde_json::json!({ k: v })),
                ..Default::default()
            };
            store.patch_session(&key, &patch).await.expect("patch");
        }

        let custom = store
            .get_metadata(&key)
            .await
            .expect("read")
            .expect("session")
            .identity_meta
            .expect("identity_meta")
            .custom;
        assert_eq!(
            custom.get("exec_tier").and_then(|v| v.as_str()),
            Some("ask"),
            "the second patch must not have wiped the first"
        );
        assert_eq!(
            custom.get("think_level").and_then(|v| v.as_str()),
            Some("high")
        );
    }
}

/// P1 visibility chokepoint — pinned per team-lead fix round 2.
/// `branch_from_checkpoint` is a CREATE (of `new_key`), so it must be
/// owner-stamped exactly like `get_or_create`'s CREATE branch — see the
/// trait doc on `SessionStore::branch_from_checkpoint`. There is no
/// `write_checkpoint` anymore (the destructive `compact` that produced
/// checkpoints is gone — see the comment above `read_checkpoint`), so this
/// test seeds a checkpoint file directly at the same private path
/// `read_checkpoint` reads, from inside this module where that's visible.
#[cfg(test)]
mod branch_checkpoint_attribution_tests {
    use super::*;
    use crate::scope::{with_scope, ScopeAttribution};

    fn temp_store() -> (FileSessionStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };
        (FileSessionStore::new(config).expect("store"), dir)
    }

    async fn seed_checkpoint(store: &FileSessionStore, key_str: &str, checkpoint_id: &str) {
        let msg = MessageRecord {
            id: "m1".into(),
            role: "user".into(),
            content: "hello from the checkpoint".into(),
            timestamp: 0,
            metadata: None,
            input_tokens: 0,
            output_tokens: 0,
            tool_call_id: None,
            tool_name: None,
        };
        let line = serde_json::to_string(&msg).expect("serialize");
        let path = store.checkpoint_path(key_str, checkpoint_id);
        tokio::fs::create_dir_all(path.parent().expect("parent"))
            .await
            .expect("mkdir");
        tokio::fs::write(&path, format!("{line}\n"))
            .await
            .expect("write checkpoint");
    }

    /// The exact case the review flagged: alice branches her OWN session
    /// under her own dispatch scope. The new session must come out
    /// owner-stamped to alice — visible to her via `session_visible`, and
    /// NOT reading as the legacy/owner-owned default a `None` owner would
    /// produce.
    #[tokio::test]
    async fn branch_own_session_stamps_the_new_session_to_the_caller() {
        let (store, _dir) = temp_store();
        let source_key = SessionKey::from_key_string("agent:branchattrsrc:main").unwrap();
        with_scope(
            Some(ScopeAttribution::personal("u-alice")),
            store.get_or_create(&source_key),
        )
        .await
        .unwrap();
        seed_checkpoint(&store, &source_key.to_key_string(), "cp-1").await;

        let new_key = SessionKey::from_key_string("agent:branchattrnew:main").unwrap();
        let branched = with_scope(
            Some(ScopeAttribution::personal("u-alice")),
            store.branch_from_checkpoint(&source_key, "cp-1", &new_key),
        )
        .await
        .unwrap();

        assert_eq!(
            branched.owner_user_id.as_deref(),
            Some("u-alice"),
            "a checkpoint-branched session must be stamped to the caller \
             who created it, exactly like get_or_create's CREATE branch"
        );

        // Visible to alice via the real predicate, not just by inspecting
        // the field directly — and NOT owner-owned (a `None`-owner/legacy
        // row would read as OWNER_USER_ID's, which alice is not, unless
        // she happens to be the org owner in this test's fixture — she
        // isn't, so this also proves the row isn't legacy).
        let visible_to_alice = crate::gateway::caller_identity::CALLER_USER
            .scope(Some("u-alice".to_string()), async {
                crate::gateway::visibility::session_visible(&branched)
            })
            .await;
        assert!(visible_to_alice);
        assert_ne!(
            branched.owner_user_id, None,
            "must not be legacy/owner-owned"
        );

        // Round-trip: re-read from disk through the store, confirming the
        // stamp was actually persisted, not just present on the in-memory
        // return value.
        let reread = store.get_metadata(&new_key).await.unwrap().unwrap();
        assert_eq!(reread.owner_user_id.as_deref(), Some("u-alice"));
    }

    /// Concurrent metadata updates must neither corrupt the file nor lose
    /// each other.
    ///
    /// Two defects, one fixture, because they are the two halves of one
    /// mechanism — this document is rewritten whole from fifteen call sites:
    ///
    /// 1. The write was `tokio::fs::write`, whose truncate and write are
    ///    separately observable, so two overlapping updates could leave a
    ///    shorter document followed by the tail of a longer one. A
    ///    `metadata.json` in that state makes the conversation vanish from
    ///    `sessions.list` and answer "session not found" everywhere,
    ///    permanently and across restarts, with the transcript still sitting
    ///    intact beside it.
    /// 2. Writing atomically fixes the file but not the update: both writers
    ///    still read the same document and whoever renames last reverts the
    ///    other's field. The survivor is a *complete* document that is simply
    ///    missing a change somebody was told had been saved.
    ///
    /// The pair driven here is the production one — the projector recording a
    /// run's usage while the user flips a dial on the same conversation — and
    /// it goes through the store's own API, not the guard, so what is under
    /// test is that the real call sites take the lock rather than that the
    /// lock works.
    ///
    /// The label lengths alternate on purpose: equal-length writes cannot
    /// produce the hybrid document of (1), so a fixture that varied nothing
    /// would have been green against it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_metadata_updates_stay_readable_and_lose_nothing() {
        let (store, _dir) = temp_store();
        let key = SessionKey::from_key_string("agent:tornwrite:main").unwrap();
        let key_str = key.to_key_string();
        store.get_or_create(&key).await.unwrap();
        let store = std::sync::Arc::new(store);

        const ROUNDS: i64 = 24;
        for round in 0..ROUNDS {
            // Two writers on different fields: one flips `model`, one flips
            // `label`. They race on the same `metadata.json` and a torn
            // document would surface here as either field never landing.
            let writer_model = {
                let store = store.clone();
                let key = key.clone();
                tokio::spawn(async move {
                    store
                        .patch_session(
                            &key,
                            &SessionPatch {
                                model: Some(if round % 2 == 0 {
                                    "a".into()
                                } else {
                                    "b".into()
                                }),
                                ..Default::default()
                            },
                        )
                        .await
                        .unwrap();
                })
            };
            let dial = {
                let store = store.clone();
                let key = key.clone();
                let label = "x".repeat(if round % 2 == 0 { 400 } else { 8 });
                tokio::spawn(async move {
                    store
                        .patch_session(
                            &key,
                            &SessionPatch {
                                label: Some(label),
                                ..Default::default()
                            },
                        )
                        .await
                        .unwrap();
                })
            };
            writer_model.await.unwrap();
            dial.await.unwrap();

            // Both halves of (1), checked separately: the direct read (what
            // `chat.history` / `sessions.patch` do) and the listing scan
            // (which skips what it cannot parse, so a corrupt file shows up
            // there as an absence rather than an error).
            store
                .read_metadata(&key_str)
                .await
                .unwrap_or_else(|e| {
                    panic!("round {round}: metadata unparseable after concurrent writes: {e}")
                })
                .unwrap_or_else(|| panic!("round {round}: metadata vanished"));
            let listed = store.list_sessions(SessionFilter::default()).await.unwrap();
            assert!(
                listed.iter().any(|m| m.key == key_str),
                "round {round}: the session dropped out of list_sessions — \
                 that is what an unparseable metadata.json looks like to a user"
            );
        }

        // (2): both writers landed. Without the lock one writer's document would
        // win every time it raced, dropping the other field's value.
        let meta = store.read_metadata(&key_str).await.unwrap().unwrap();
        assert!(
            meta.model.is_some(),
            "the model write was lost to a concurrent label write"
        );
        assert!(
            meta.label.is_some(),
            "the label write was lost to a concurrent model write"
        );
    }

    /// Regression for the truncate/append lock-ordering TOCTOU. The pre-fix
    /// order was: truncate read transcript → atomic_write_file transcript →
    /// lock metadata → update message_count. An interleaving `append_message`
    /// between the write and the meta lock could leave the new meta count
    /// describing the OLD file (or vice versa). With the lock acquired
    /// first, both ops see each other.
    ///
    /// We can't guarantee a race fires every run, but we CAN guarantee the
    /// post-condition holds across many rounds: at quiescence, the on-disk
    /// transcript line count must equal `meta.message_count`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_truncate_and_append_leave_transcript_and_meta_in_sync() {
        let (store, _dir) = temp_store();
        let key = SessionKey::from_key_string("agent:truncapp:main").unwrap();
        store.get_or_create(&key).await.unwrap();

        // Seed a transcript of 16 user messages.
        for i in 0..16 {
            let msg = MessageRecord {
                id: format!("seed-{i}"),
                role: "user".into(),
                content: format!("seed content {i}"),
                timestamp: i as i64,
                metadata: None,
                input_tokens: 0,
                output_tokens: 0,
                tool_call_id: None,
                tool_name: None,
            };
            store.append_message(&key, msg).await.unwrap();
        }
        let store = Arc::new(store);

        const ROUNDS: i64 = 24;
        for round in 0..ROUNDS {
            // Half the time truncate to keep_count=4, half the time keep_count=8.
            // Mixed with a parallel append — the post-condition (transcript len
            // == meta.message_count) is the property the lock order guarantees.
            let keep_count = if round % 2 == 0 { 4usize } else { 8usize };
            let t = {
                let store = store.clone();
                let key = key.clone();
                tokio::spawn(async move {
                    store.truncate_messages(&key, keep_count).await.unwrap();
                })
            };
            let a = {
                let store = store.clone();
                let key = key.clone();
                tokio::spawn(async move {
                    let msg = MessageRecord {
                        id: format!("round-{round}"),
                        role: "user".into(),
                        content: format!("round {round} content"),
                        timestamp: 1_000 + round,
                        metadata: None,
                        input_tokens: 0,
                        output_tokens: 0,
                        tool_call_id: None,
                        tool_name: None,
                    };
                    store.append_message(&key, msg).await.unwrap();
                })
            };
            t.await.unwrap();
            a.await.unwrap();

            // Post-condition: transcript line count == meta.message_count.
            let key_str = key.to_key_string();
            let messages = store.read_transcript(&key_str, None).await.unwrap();
            let meta = store.read_metadata(&key_str).await.unwrap().unwrap();
            assert_eq!(
                messages.len() as i64,
                meta.message_count,
                "round {round}: transcript has {} lines but meta reports {} — \
                 the lock-order fix regressed; transcript rewrite and meta \
                 update are no longer one critical section",
                messages.len(),
                meta.message_count
            );
        }
    }

    /// Zero-change guarantee: branching with no ambient scope (cron,
    /// internal, or — after this task's own gate — an unrestricted caller)
    /// must still leave the new session unstamped, exactly like
    /// `get_or_create`'s CREATE branch does outside a scope.
    #[tokio::test]
    async fn branch_without_scope_leaves_the_new_session_unstamped() {
        let (store, _dir) = temp_store();
        let source_key = SessionKey::from_key_string("agent:branchattrsrc2:main").unwrap();
        store.get_or_create(&source_key).await.unwrap();
        seed_checkpoint(&store, &source_key.to_key_string(), "cp-1").await;

        let new_key = SessionKey::from_key_string("agent:branchattrnew2:main").unwrap();
        let branched = store
            .branch_from_checkpoint(&source_key, "cp-1", &new_key)
            .await
            .unwrap();

        assert_eq!(branched.owner_user_id, None);
        assert_eq!(branched.scope_id, None);
    }
}

#[cfg(test)]
mod rescope_attribution_tests {
    use super::*;
    use crate::routing::session_key::PeerKind;
    use crate::scope::{with_scope, ScopeAttribution};

    fn temp_store() -> (FileSessionStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = FileSessionStoreConfig {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };
        (FileSessionStore::new(config).expect("store"), dir)
    }

    /// The one exception to "session scope is immutable once set": an operator
    /// binding a channel conversation to a room. Everything else must keep
    /// getting the create-only behaviour.
    #[tokio::test]
    async fn rescoping_a_group_row_to_a_room_moves_only_the_scope() {
        let (store, _dir) = temp_store();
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
            .expect("a file backend supports rescoping");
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
        let key = SessionKey::group("main", "telegram", PeerKind::Group, "C-unspoken");
        let changed = store
            .rescope_attribution(&key, "p-1")
            .await
            .expect("a file backend supports rescoping");
        assert!(
            !changed,
            "there is no row yet for a group nobody has spoken in"
        );
    }
}

#[cfg(test)]
mod transcript_path_tests {
    use super::*;

    #[tokio::test]
    async fn failed_transcript_removal_preserves_private_research_until_reset_succeeds() {
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let _events = crate::session::store::install_test_event_store();
        let temp = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: temp.path().to_path_buf(),
                ..Default::default()
            })
            .unwrap(),
        );
        let key = SessionKey::main("private-reset");
        store.get_or_create(&key).await.unwrap();
        let session = key.to_key_string();
        crate::gateway::event_emitter::origin_fanout::seed_private_research(&session);
        let transcript = store.transcript_path(&session);
        std::fs::create_dir_all(&transcript).unwrap();
        let request = |method: &str| crate::gateway::protocol::JsonRpcRequest {
            jsonrpc: "2.0".into(),
            method: method.into(),
            params: Some(serde_json::json!({"session_key": session})),
            id: Some(serde_json::json!(1)),
        };
        use crate::gateway::handlers::{chat::handle_clear, session::handle_reset_db};
        let clear = handle_clear(request("chat.clear"), store.clone(), None).await;
        assert_eq!(
            clear.error.unwrap().code,
            crate::gateway::protocol::INTERNAL_ERROR
        );
        assert!(crate::research::is_private_session(&session));
        let reset = handle_reset_db(request("sessions.reset"), store.clone()).await;
        assert_eq!(
            reset.error.unwrap().code,
            crate::gateway::protocol::INTERNAL_ERROR
        );
        assert!(crate::research::is_private_session(&session));
        std::fs::remove_dir(&transcript).unwrap();
        std::fs::write(&transcript, "private").unwrap();
        assert!(handle_reset_db(request("sessions.reset"), store.clone())
            .await
            .error
            .is_none());
        assert!(!crate::research::is_private_session(&session));
        assert!(!store.reset_session(&key).await.unwrap());
    }

    /// The hook's answer comes from the store's own writer: `None` before the
    /// first line (never a path that does not exist), then exactly the file
    /// `append_message` wrote — not a second formula that happens to agree.
    #[tokio::test]
    async fn the_hook_transcript_is_the_file_the_store_writes_and_only_once_it_exists() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: temp.path().to_path_buf(),
            ..FileSessionStoreConfig::default()
        })
        .unwrap();
        let key = SessionKey::main("hooks");
        let key_str = key.to_key_string();
        assert_eq!(transcript_path_under(temp.path(), &key_str), None);
        assert_eq!(SessionStore::transcript_file(&store, &key), None);

        store.get_or_create(&key).await.unwrap();
        store
            .append_message(
                &key,
                MessageRecord {
                    id: uuid::Uuid::new_v4().to_string(),
                    role: "user".into(),
                    content: "hello".into(),
                    timestamp: chrono::Utc::now().timestamp(),
                    metadata: None,
                    input_tokens: 0,
                    output_tokens: 0,
                    tool_call_id: None,
                    tool_name: None,
                },
            )
            .await
            .unwrap();

        let answered = SessionStore::transcript_file(&store, &key).expect("written ⇒ Some");
        assert!(answered.is_file());
        assert_eq!(answered, store.transcript_path(&key_str));
        assert_eq!(
            answered.parent(),
            Some(store.session_dir(&key_str).as_path())
        );
    }
}
