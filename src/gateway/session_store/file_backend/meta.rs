//! The `metadata.json` read-modify-write chokepoint.
//!
//! # Why this module exists
//!
//! Every field of a session — its dials, its token counters, its title, its
//! lifecycle state — lives in one JSON document that is rewritten whole. The
//! backend never updates a column; it reads the document, changes one field,
//! and writes it back. Fifteen call sites do that, and they overlap routinely:
//! a turn stamps `last_active_at` while the projector records usage while the
//! user flips a dial.
//!
//! Two earlier rounds fixed two different halves of the damage that causes:
//!
//! 1. The write was `fs::write` (`create + truncate + write_all`), so a second
//!    writer could truncate between the first writer's open and its write and
//!    leave a hybrid document on disk — which parses as nothing, and makes the
//!    conversation vanish from every surface at once. Fixed by writing
//!    atomically (temp file in the same directory, fsync, rename).
//! 2. Atomicity alone still loses updates: both writers read the same document,
//!    each changes its own field, and whoever renames last silently reverts the
//!    other's field. The survivor is a *complete* document — it is simply a
//!    document that is missing an update somebody was told had been saved.
//!
//! This module closes (2). A write can only be produced by a [`MetaGuard`], and
//! a guard can only be produced by [`MetaLocks::lock`], which acquires the
//! per-session lock **and then** reads the document. So "read, change, write"
//! is one critical section by construction, and there is no way to spell the
//! bug: the private `write` function below is unreachable from the parent
//! module. That is the point of the module boundary — a source-level guard
//! could only recognise the shapes it was taught, and this one cannot be
//! bypassed by a shape nobody thought of.
//!
//! The twin backend already answers this correctly, which is how the shape was
//! confirmed rather than guessed: `SessionManager::patch_session` (SQLite)
//! holds the connection mutex across its `SELECT metadata` and its `UPDATE`,
//! so its read-modify-write of the same `custom` blob is one critical section
//! by construction. The file backend was the only one of the two that had no
//! such boundary.
//!
//! # Scope of the lock
//!
//! In-process, per session directory. That is the right scope because the process is
//! a singleton: `~/.aleph/data/aleph.lock` is an OS-level `flock`, and CLI
//! write subcommands go through IPC rather than opening the store themselves
//! (see `docs/reference/PROCESS_MANAGEMENT.md`). A second process writing this
//! directory is already a diagnosed fault (`doctor`'s
//! `core/duplicate-instance`), not a case to be locked against here.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::gateway::session_store::error::SessionStoreError;
use crate::gateway::session_store::types::{ChatBindingRecord, SessionMetadata};
use crate::sync_primitives::KeyedAsyncLocks;

#[derive(Debug)]
pub(super) struct SessionAuthority {
    facts: serde_json::Value,
    has_identity: bool,
    current: Arc<tokio::sync::RwLock<bool>>,
}

pub(super) type SessionSlot = Option<SessionAuthority>;

// Transcript writes share the metadata mutex. Only an authority change needs
// to wait for a synchronous Panel submission, before starting the rename.
async fn retire(slot: &mut SessionSlot) {
    if let Some(authority) = slot.as_ref() {
        *authority.current.write().await = false;
    }
    *slot = None;
}
type Permit = tokio::sync::OwnedMutexGuard<SessionSlot>;

/// Pin the same slot used by metadata writers. A later restoration of equal
/// values never revives the old Arc. No session lock survives an approval wait.
#[doc(hidden)]
pub struct ChannelShellSession {
    slot: Arc<tokio::sync::Mutex<SessionSlot>>,
    current: Arc<tokio::sync::RwLock<bool>>,
    owner: Option<String>,
    scope: Option<String>,
}

impl ChannelShellSession {
    pub(crate) fn try_pin_for_panel(&self, user: &str) -> Option<impl Sized + '_> {
        let session = self.current.try_read().ok()?;
        if !*session {
            return None;
        }
        let membership = match self.scope.as_deref().and_then(crate::scope::ScopeId::parse) {
            Some(crate::scope::ScopeId::Project(id)) => {
                Some(crate::projects::roster::try_pin_member(&id, user)?)
            }
            _ if crate::gateway::visibility::owner_and_scope_visible_to(
                self.owner.as_deref(),
                self.scope.as_deref(),
                user,
            ) =>
            {
                None
            }
            _ => return None,
        };
        Some((session, membership))
    }

    pub(crate) fn try_pin(&self) -> Option<impl Sized + '_> {
        let held = self.slot.try_lock().ok()?;
        Arc::ptr_eq(&held.as_ref()?.current, &self.current).then_some(held)
    }
}

fn shell_scope(meta: &SessionMetadata) -> Option<serde_json::Value> {
    use crate::config::types::policies::EXEC_TIER_SESSION_KEY;
    if meta.state == Some(crate::gateway::session_manager::SessionState::Stopped) {
        return None;
    }
    // A first preference write materializes the same default identity used
    // by the file backend. Compare authority fields, not storage presence.
    let fallback = crate::gateway::session_manager::SessionIdentityMeta::default();
    let id = meta.identity_meta.as_ref().unwrap_or(&fallback);
    let identity = (
        &id.role,
        &id.identity_id,
        &id.scope,
        &id.source_channel,
        id.custom.get(EXEC_TIER_SESSION_KEY),
        id.custom.get("project_root"),
    );
    serde_json::to_value((
        &meta.key,
        &meta.agent_id,
        meta.created_at,
        &meta.session_type,
        &meta.owner_user_id,
        &meta.scope_id,
        &meta.status,
        identity,
    ))
    .ok()
}

/// Per-directory write locks for `metadata.json`.
#[derive(Debug, Default)]
pub(crate) struct MetaLocks(KeyedAsyncLocks<SessionSlot>);

impl MetaLocks {
    fn slot(&self, key: &str) -> Arc<tokio::sync::Mutex<SessionSlot>> {
        self.0.slot(&super::directory_comparison_name(
            super::sanitize_key_for_dir(key),
        ))
    }

    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(super) async fn channel_session(
        &self,
        key: &str,
        path: PathBuf,
    ) -> Option<(SessionMetadata, ChannelShellSession)> {
        let slot = self.slot(key);
        let mut permit = slot.clone().lock_owned().await;
        let meta = read(&path).await.ok()??;
        if meta.key != key {
            return None;
        }
        let facts = shell_scope(&meta)?;
        let has_identity = meta.identity_meta.is_some();
        if permit
            .as_ref()
            .is_none_or(|original| original.facts != facts || original.has_identity != has_identity)
        {
            retire(&mut permit).await;
            *permit = Some(SessionAuthority {
                facts,
                has_identity,
                current: Arc::new(tokio::sync::RwLock::new(true)),
            });
        }
        let session = ChannelShellSession {
            slot,
            current: permit.as_ref()?.current.clone(),
            owner: meta.owner_user_id.clone(),
            scope: meta.scope_id.clone(),
        };
        Some((meta, session))
    }

    /// Invalidate even if the removal future is cancelled during a filesystem operation.
    pub(super) async fn acquire_for_removal(
        &self,
        key: &str,
        path: &Path,
    ) -> Result<Option<(SessionMetadata, Permit)>, SessionStoreError> {
        let mut permit = self.slot(key).lock_owned().await;
        let Some(meta) = read(path).await?.filter(|meta| meta.key == key) else {
            return Ok(None);
        };
        retire(&mut permit).await;
        Ok(Some((meta, permit)))
    }

    /// Take the session's write lock and read its metadata under it.
    ///
    /// The returned guard holds the lock until it is committed or dropped.
    /// Dropping without [`MetaGuard::commit`] writes nothing, which is what an
    /// early return wants (`close_session` on an already-stopped session,
    /// `backfill_attribution` on an already-stamped one).
    pub(crate) async fn lock(
        &self,
        key: &str,
        path: PathBuf,
    ) -> Result<MetaGuard, SessionStoreError> {
        MetaGuard::read_under(self.slot(key).lock_owned().await, key, path).await
    }

    pub(super) async fn try_lock_existing(
        &self,
        key: &str,
        path: PathBuf,
    ) -> Result<Option<MetaGuard>, SessionStoreError> {
        // Wait only at preparation, before taking any other effect guard. Read
        // fresh metadata after a concurrent turn or approval writer commits.
        let Ok(permit) = tokio::time::timeout(
            std::time::Duration::from_millis(250),
            self.slot(key).lock_owned(),
        )
        .await
        else {
            return Ok(None);
        };
        let guard = MetaGuard::read_under(permit, key, path).await?;
        Ok(guard.existing().is_some().then_some(guard))
    }

    /// How many slots the table is holding. Test-only observability for the
    /// pruning bound.
    #[cfg(test)]
    pub(crate) fn slot_count(&self) -> usize {
        self.0.slot_count()
    }
}

#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
struct StoredSession {
    #[serde(flatten)]
    metadata: SessionMetadata,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chat_binding: Option<ChatBindingRecord>,
}

/// Exclusive access to one session's metadata document.
///
/// Obtained from [`MetaLocks::lock`], which reads the document **after** taking
/// the lock — so what the guard holds is what is on disk right now, and it
/// cannot change under it.
#[derive(Debug)]
pub(crate) struct MetaGuard {
    path: PathBuf,
    meta: Option<StoredSession>,
    permit: Arc<Permit>,
}

impl MetaGuard {
    /// Only the thinking keys changed. Hold the same permit across the
    /// synchronous rename in the transaction's blocking worker.
    pub(in crate::gateway::session_store) fn commit_thinking(
        &self,
    ) -> Result<(), SessionStoreError> {
        #[cfg(test)]
        if failpoint::take(&self.path) {
            return Err(SessionStoreError::DatabaseError(
                "injected metadata write failure".into(),
            ));
        }
        let meta = self
            .meta
            .as_ref()
            .ok_or_else(|| SessionStoreError::NotFound(self.path.display().to_string()))?;
        let data = serde_json::to_vec_pretty(meta).map_err(super::super::thinking::db)?;
        crate::utils::atomic_io::write_atomic(&self.path, &data)?;
        Ok(())
    }

    async fn read_under(
        permit: Permit,
        key: &str,
        path: PathBuf,
    ) -> Result<Self, SessionStoreError> {
        let meta = read_document::<StoredSession>(&path).await?;
        // Directory equality never proves session identity.
        if meta.as_ref().is_some_and(|doc| doc.metadata.key != key) {
            return Err(SessionStoreError::NotFound(key.to_owned()));
        }
        Ok(Self {
            path,
            meta,
            permit: Arc::new(permit),
        })
    }

    pub(super) fn mutex(&self) -> &Arc<tokio::sync::Mutex<SessionSlot>> {
        tokio::sync::OwnedMutexGuard::mutex(&self.permit)
    }

    /// Mutable access to the existing document. `None` means there is nothing
    /// to update — use [`Self::insert`] to create one.
    pub(crate) fn existing_mut(&mut self) -> Option<&mut SessionMetadata> {
        self.meta.as_mut().map(|doc| &mut doc.metadata)
    }

    /// Read-only access to the existing document.
    ///
    /// The guard read the document *after* taking the lock, so `None` here is
    /// an authoritative "this session does not exist" — the check a
    /// create-if-absent path needs to be race-free.
    pub(crate) fn existing(&self) -> Option<&SessionMetadata> {
        self.meta.as_ref().map(|doc| &doc.metadata)
    }

    /// Install a document, replacing whatever the guard read.
    ///
    /// Used by the two creation paths (a brand-new session, and the new key a
    /// checkpoint branch materializes). Creation is a read-modify-write like
    /// any other — "does this session exist? no, create it" — so it is held
    /// under the same lock rather than written blind.
    pub(crate) fn insert(&mut self, meta: SessionMetadata) -> &mut SessionMetadata {
        let doc = self.meta.get_or_insert_default();
        doc.metadata = meta;
        &mut doc.metadata
    }

    pub(in crate::gateway::session_store) fn import_sqlite(
        &mut self,
        metadata: SessionMetadata,
        chat_binding: Option<ChatBindingRecord>,
    ) -> Result<bool, &'static str> {
        if chat_binding
            .as_ref()
            .is_some_and(|record| !record.valid_history())
        {
            return Err("invalid SQLite chat binding history");
        }
        if let Some(doc) = self
            .meta
            .as_mut()
            .filter(|doc| doc.chat_binding.is_some() || chat_binding.is_some())
        {
            if doc.metadata.owner_user_id != metadata.owner_user_id
                || doc.metadata.scope_id != metadata.scope_id
            {
                return Err("chat binding owner or scope differs");
            }
            let incoming = chat_binding.ok_or("missing trusted SQLite chat binding")?;
            let local = doc
                .chat_binding
                .as_ref()
                .ok_or("missing trusted file chat binding")?;
            if !local.for_session(&metadata.key) || !local.valid_history() {
                return Err("invalid file chat binding history");
            }
            let source_newer = incoming.binding.revision > local.binding.revision;
            let (newer, older) = if source_newer {
                (&incoming, local)
            } else {
                (local, &incoming)
            };
            if !newer.continues(older) {
                return Err("divergent or non-overlapping chat binding receipts");
            }
            if source_newer {
                doc.chat_binding = Some(incoming);
            }
            return Ok(source_newer);
        }
        self.meta = Some(StoredSession {
            metadata,
            chat_binding,
        });
        Ok(true)
    }

    pub(super) fn insert_desktop_chat(
        &mut self,
        metadata: SessionMetadata,
        record: ChatBindingRecord,
    ) -> Result<(), SessionStoreError> {
        if self.meta.is_some() {
            return Err(SessionStoreError::AlreadyExists(metadata.key));
        }
        self.meta = Some(StoredSession {
            metadata,
            chat_binding: Some(record),
        });
        Ok(())
    }

    pub(super) fn chat_binding(&mut self, key: &str) -> Option<&mut ChatBindingRecord> {
        let doc = self.meta.as_mut()?;
        doc.chat_binding
            .as_mut()
            .filter(|record| doc.metadata.key == key && record.for_session(key))
    }

    /// Write the document back and release the lock.
    ///
    /// Returns what was written, so callers can emit their `sessions.changed`
    /// event from the same value rather than reading the file again.
    ///
    /// Committing a guard that holds no document is an error rather than a
    /// silent no-op: every caller reaches here having either mutated
    /// `existing_mut()` or `insert()`ed one, so an absent document means the
    /// caller's own control flow skipped both. The paths that legitimately
    /// write nothing — an already-stopped session, an already-stamped one —
    /// drop the guard instead, and say so where they do it.
    pub(crate) async fn commit(mut self) -> Result<SessionMetadata, SessionStoreError> {
        let Some(meta) = self.meta else {
            return Err(SessionStoreError::DatabaseError(
                "commit with no metadata to write".to_string(),
            ));
        };
        write(&self.path, &meta, &mut self.permit).await?;
        Ok(meta.metadata)
    }

    /// Write the document back WITHOUT releasing the lock. For a caller that
    /// must still act under the same lock after the write — the file
    /// backend's `stamp_and_bill_in_range` rolls its transcript stamp back if
    /// this write fails, and that rollback must not race another writer.
    pub(crate) async fn write_back(&mut self) -> Result<(), SessionStoreError> {
        let Some(meta) = self.meta.as_ref() else {
            return Err(SessionStoreError::DatabaseError(
                "write_back with no metadata to write".to_string(),
            ));
        };
        write(&self.path, meta, &mut self.permit).await
    }
}

/// Read and parse a metadata document. A missing file is `Ok(None)`; an
/// unparseable one is an error, never an absence — see the note on
/// `FileSessionStore::read_metadata`.
pub(crate) async fn read(path: &Path) -> Result<Option<SessionMetadata>, SessionStoreError> {
    read_document(path).await
}

async fn read_document<T: serde::de::DeserializeOwned>(
    path: &Path,
) -> Result<Option<T>, SessionStoreError> {
    let contents = match tokio::fs::read_to_string(path).await {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(SessionStoreError::DatabaseError(format!(
                "Failed to read metadata: {e}"
            )))
        }
    };
    let meta = serde_json::from_str(&contents)
        .map_err(|e| SessionStoreError::DatabaseError(format!("Failed to parse metadata: {e}")))?;
    Ok(Some(meta))
}

/// Persist a metadata document atomically.
///
/// Private to this module on purpose: reaching it requires a [`MetaGuard`],
/// which requires the lock. See the module doc.
///
/// # Why atomic and not `fs::write`
///
/// `fs::write` is `create + truncate + write_all`, and both halves are
/// observable. Writer B can truncate *after* writer A has opened but *before*
/// A writes, so A's bytes land and then B's shorter document overwrites only
/// A's prefix. What survives is B's document followed by the tail of A's — 509
/// valid bytes plus 58 bytes of an older one, in the case that was actually
/// caught on a live server.
///
/// The cost of that is out of all proportion to how it reads. Nothing crashes
/// and nothing is logged: `list_sessions` skips a `metadata.json` it cannot
/// parse and `read_metadata` fails, so the conversation disappears from every
/// surface at once — absent from `sessions.list`, `chat.history` answers
/// "session not found", `sessions.patch` refuses it — while `transcript.jsonl`
/// sits intact beside the broken file. It survives a restart, because it is
/// on-disk damage rather than lost in-memory state, so the one remedy a user
/// would try does not work.
///
/// The per-session lock above now means two writers no longer overlap at all.
/// This stays atomic anyway: it is what bounds the damage from a crash or a
/// full disk *during* the write, which no lock can prevent.
async fn write(
    path: &Path,
    document: &StoredSession,
    permit: &mut Arc<Permit>,
) -> Result<(), SessionStoreError> {
    #[cfg(test)]
    if failpoint::take(path) {
        return Err(SessionStoreError::DatabaseError(
            "injected metadata write failure".to_string(),
        ));
    }
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(|e| {
            SessionStoreError::DatabaseError(format!("Failed to create session dir: {e}"))
        })?;
    }
    let meta = &document.metadata;
    let contents = serde_json::to_string_pretty(document).map_err(|e| {
        SessionStoreError::DatabaseError(format!("Failed to serialize metadata: {e}"))
    })?;
    // The blocking rename may complete after its caller is cancelled. Retire
    // the old observation first. Never restore it on an ambiguous write.
    if let Some(original) = permit.as_ref().as_ref() {
        let has_identity = meta.identity_meta.is_some();
        let changed = shell_scope(meta).as_ref() != Some(&original.facts);
        if changed || has_identity != original.has_identity {
            let exclusive = Arc::get_mut(permit).ok_or_else(|| {
                SessionStoreError::DatabaseError("previous metadata write still running".into())
            })?;
            // Only a first mode preference may materialize the default identity.
            // Clearing it or restoring it after revocation never revives a lease.
            if !changed
                && meta.identity_meta.as_ref().is_some_and(|id| {
                    id.custom.len() == 1
                        && id
                            .custom
                            .contains_key(crate::config::types::policies::MODE_SESSION_KEY)
                })
            {
                if let Some(active) = exclusive.as_mut() {
                    active.has_identity = true;
                }
            } else {
                retire(exclusive).await;
            }
        }
    }
    crate::utils::atomic_write::atomic_write_bytes_with_rename_guard(
        path,
        contents.as_bytes(),
        permit.clone(),
    )
    .await
    .map_err(|e| SessionStoreError::DatabaseError(format!("Failed to write metadata: {e}")))
}

/// Test-only failure injection for `write`, keyed by path so parallel tests
/// cannot trip each other's.
#[cfg(test)]
pub(crate) mod failpoint {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static ARMED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

    /// The next `write` to `path` fails once.
    pub(crate) fn fail_next_write(path: &Path) {
        ARMED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashSet::new)
            .insert(path.to_path_buf());
    }

    pub(crate) fn take(path: &Path) -> bool {
        ARMED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .is_some_and(|armed| armed.remove(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta_with_title(title: &str) -> SessionMetadata {
        SessionMetadata {
            key: "agent:main:main".to_string(),
            derived_title: Some(title.to_string()),
            ..Default::default()
        }
    }

    /// The same key resolves to the same lock while a holder is alive — the
    /// property the whole module rests on. If `slot` handed out two different
    /// mutexes for one key, every guarantee above would be decoration.
    #[tokio::test]
    async fn one_key_is_one_lock_while_a_holder_is_alive() {
        let locks = MetaLocks::new();
        let a = locks.slot("agent:main:main");
        let b = locks.slot("agent:main:main");
        assert!(Arc::ptr_eq(&a, &b));
        let c = locks.slot("agent:main:other");
        assert!(!Arc::ptr_eq(&a, &c));
    }

    #[tokio::test]
    async fn try_lock_existing_rejects_a_different_stored_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metadata.json");
        let locks = MetaLocks::new();
        let mut initial = locks.lock("agent:main:main", path.clone()).await.unwrap();
        initial.insert(meta_with_title("existing"));
        initial.commit().await.unwrap();
        assert!(locks
            .try_lock_existing("agent:main:MAIN", path)
            .await
            .is_err());
    }

    /// Dropping a guard without committing writes nothing. Early returns
    /// (`close_session` on a stopped session) rely on this.
    #[tokio::test]
    async fn a_dropped_guard_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s").join("metadata.json");
        let locks = MetaLocks::new();

        let mut guard = locks.lock("k", path.clone()).await.unwrap();
        guard.insert(meta_with_title("never"));
        drop(guard);

        assert!(!path.exists());
    }

    #[tokio::test]
    async fn shell_policy_panel_session_survives_transcript_writes_but_not_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metadata.json");
        let locks = MetaLocks::new();
        let mut original = meta_with_title("one");
        original.owner_user_id = Some("u-owner".into());
        original.scope_id = Some("personal:u-owner".into());
        let key = &original.key;
        let mut initial = locks.lock(key, path.clone()).await.unwrap();
        initial.insert(original.clone());
        initial.commit().await.unwrap();
        let (_, live) = locks.channel_session(key, path.clone()).await.unwrap();
        assert!(live.try_pin_for_panel("u-other").is_none());
        assert!(live.try_pin_for_panel("u-owner").is_some());
        let mut writer = locks.lock(key, path.clone()).await.unwrap();
        writer.existing_mut().unwrap().message_count += 1;
        assert!(live.try_pin_for_panel("u-owner").is_some());
        writer.write_back().await.unwrap();
        writer.existing_mut().unwrap().owner_user_id = Some("u-other".into());
        let submission = live.try_pin_for_panel("u-owner").unwrap();
        {
            let mut commit = std::pin::pin!(writer.write_back());
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(15), &mut commit)
                    .await
                    .is_err()
            );
            drop(submission);
            commit.await.unwrap();
        }
        assert!(live.try_pin_for_panel("u-owner").is_none());
        writer.insert(original.clone());
        writer.commit().await.unwrap();
        assert!(live.try_pin_for_panel("u-owner").is_none());
        let (_, next) = locks.channel_session(key, path.clone()).await.unwrap();
        drop(
            locks
                .acquire_for_removal(key, &path)
                .await
                .unwrap()
                .unwrap(),
        );
        assert!(next.try_pin_for_panel("u-owner").is_none());
    }

    #[tokio::test]
    async fn first_mode_stamp_preserves_shell_authority_but_identity_changes_revoke_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metadata.json");
        let locks = MetaLocks::new();
        let key = "agent:main:main";
        let mut initial = locks.lock(key, path.clone()).await.unwrap();
        initial.insert(meta_with_title("new")).identity_meta = None;
        initial.commit().await.unwrap();
        let (_, live) = locks.channel_session(key, path.clone()).await.unwrap();
        let mut writer = locks.lock(key, path.clone()).await.unwrap();
        super::super::with_identity_meta(writer.existing_mut().unwrap(), |identity| {
            identity.custom.insert(
                crate::config::types::policies::MODE_SESSION_KEY.into(),
                serde_json::json!("work"),
            );
        });
        let stamped = writer.commit().await.unwrap();
        assert!(live.try_pin().is_some());
        let mut clear = locks.lock(key, path.clone()).await.unwrap();
        clear.existing_mut().unwrap().identity_meta = None;
        clear.write_back().await.unwrap();
        clear.insert(stamped);
        clear.commit().await.unwrap();
        assert!(live.try_pin().is_none());
    }

    #[tokio::test]
    async fn shell_channel_session_fence_survives_title_updates_but_not_authority_restoration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metadata.json");
        let locks = MetaLocks::new();
        let key = "agent:main:main";
        let mut original = meta_with_title("one");
        original.identity_meta = Some(Default::default());
        let mut initial = locks.lock(key, path.clone()).await.unwrap();
        initial.insert(original.clone());
        initial.commit().await.unwrap();
        for field in [
            "title",
            "source",
            "identity",
            "exec_tier",
            "project_root",
            "scope",
            "owner",
            "agent",
            "closed",
        ] {
            let (_, live) = locks.channel_session(key, path.clone()).await.unwrap();
            let mut writer = locks.lock(key, path.clone()).await.unwrap();
            assert!(live.try_pin().is_none());
            let row = writer.existing_mut().unwrap();
            match field {
                "title" => row.derived_title = None,
                "source" => row.identity_meta.as_mut().unwrap().source_channel.push('x'),
                "identity" => row.identity_meta.as_mut().unwrap().identity_id.push('x'),
                "scope" => row.scope_id = Some("other".into()),
                "owner" => row.owner_user_id = Some("other".into()),
                "agent" => row.agent_id.push('x'),
                "closed" => {
                    row.state = Some(crate::gateway::session_manager::SessionState::Stopped)
                }
                name => {
                    row.identity_meta
                        .as_mut()
                        .unwrap()
                        .custom
                        .insert(name.into(), "changed".into());
                }
            }
            writer.write_back().await.unwrap();
            writer.insert(original.clone());
            writer.commit().await.unwrap();
            assert_eq!(live.try_pin().is_some(), field == "title", "{field}");
        }
        let (_, live) = locks.channel_session(key, path.clone()).await.unwrap();
        drop(
            locks
                .acquire_for_removal(key, &path)
                .await
                .unwrap()
                .unwrap(),
        );
        assert!(live.try_pin().is_none());
    }

    /// Two concurrent read-modify-writes against the same key both survive.
    /// This is the lost-update regression: without the lock the second writer
    /// reads the pre-first document and its commit reverts the first field.
    #[tokio::test]
    async fn concurrent_updates_do_not_lose_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s").join("metadata.json");
        let locks = Arc::new(MetaLocks::new());

        // Seed.
        let mut seed = locks.lock("k", path.clone()).await.unwrap();
        seed.insert(SessionMetadata {
            key: "k".to_string(),
            ..Default::default()
        });
        seed.commit().await.unwrap();

        // Writer A bumps tokens 64 times; writer B sets a title and bumps the
        // message count 64 times. Interleaved, unlocked, one of the two fields
        // ends up reverted.
        let a = {
            let locks = Arc::clone(&locks);
            let path = path.clone();
            tokio::spawn(async move {
                for _ in 0..64 {
                    let mut g = locks.lock("k", path.clone()).await.unwrap();
                    g.existing_mut().unwrap().total_tokens += 1;
                    tokio::task::yield_now().await;
                    g.commit().await.unwrap();
                }
            })
        };
        let b = {
            let locks = Arc::clone(&locks);
            let path = path.clone();
            tokio::spawn(async move {
                for _ in 0..64 {
                    let mut g = locks.lock("k", path.clone()).await.unwrap();
                    let m = g.existing_mut().unwrap();
                    m.message_count += 1;
                    m.derived_title = Some("kept".to_string());
                    tokio::task::yield_now().await;
                    g.commit().await.unwrap();
                }
            })
        };
        a.await.unwrap();
        b.await.unwrap();

        let final_meta = read(&path).await.unwrap().unwrap();
        assert_eq!(final_meta.total_tokens, 64, "writer A lost updates");
        assert_eq!(final_meta.message_count, 64, "writer B lost updates");
        assert_eq!(final_meta.derived_title.as_deref(), Some("kept"));
    }

    /// The slot table does not grow without bound across many short-lived
    /// sessions.
    #[tokio::test]
    async fn dead_slots_are_reclaimed() {
        let locks = MetaLocks::new();
        for i in 0..(KeyedAsyncLocks::PRUNE_AT * 3) {
            drop(locks.slot(&format!("agent:main:s{i}")));
        }
        assert!(
            locks.slot_count() <= KeyedAsyncLocks::PRUNE_AT,
            "slot table kept {} entries",
            locks.slot_count()
        );
    }

    /// `write_back` persists and keeps the lock: a second `lock` on the same
    /// key waits until the guard is dropped.
    #[tokio::test]
    async fn a_written_back_guard_still_holds_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s").join("metadata.json");
        let locks = MetaLocks::new();
        let mut guard = locks.lock("agent:main:main", path.clone()).await.unwrap();
        guard.insert(meta_with_title("written back"));
        guard.write_back().await.unwrap();
        assert_eq!(
            read(&path).await.unwrap().unwrap().derived_title.as_deref(),
            Some("written back")
        );
        let second = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            locks.lock("agent:main:main", path.clone()),
        )
        .await;
        assert!(second.is_err(), "the lock is still held after write_back");
        drop(guard);
        locks.lock("agent:main:main", path).await.unwrap();
    }
}
