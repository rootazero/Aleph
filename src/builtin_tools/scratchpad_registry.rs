//! Session → active-scratchpad pointer registry.
//!
//! The `scratchpad` tool is keyed by an LLM-chosen `project_id`, *not* by
//! session. To let the goal-loop hook ([`crate::verification::ScratchpadGoalVerifier`])
//! find *which* execution list belongs to the session that is about to
//! stop, the tool records its most-recently-touched `project_id` here,
//! keyed by the live session key. The verifier reads it back at stop time.
//!
//! ## Persistence (cross-restart goal-loop continuation)
//!
//! The scratchpad markdown file on disk remains the single source of truth
//! for the execution-list *contents*. This table is the session→project
//! *binding* — without it, after a daemon restart the goal-loop hook can no
//! longer tell that a resumed session still owns an unfinished plan, so an
//! in-flight multi-step task would silently lose its continuation. To close
//! that gap (mirroring openclaw's `reloadTaskRegistryFromStore()` at boot),
//! the binding table is mirrored write-through to a small JSON store and
//! reloaded on startup via [`init_persistence`].
//!
//! Persistence is *opt-in*: until [`init_persistence`] runs (the daemon
//! wires it at boot), the table behaves exactly as before — a pure in-memory
//! process-global pointer with no disk I/O. `session_key` is deterministic
//! per channel/chat, so a resumed session re-binds to the same plan.
//!
//! R10 note: this is plumbing, not cognition — it answers the purely
//! mechanical question "which project file is this session writing to?".
//! It performs no judgment of its own.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use once_cell::sync::Lazy;

use crate::routing::session_key::SessionKey;
use crate::sync_primitives::Mutex;

type Bindings = HashMap<String, String>;

static ACTIVE: Lazy<Mutex<Bindings>> = Lazy::new(Default::default);

static LOCKS: Lazy<crate::sync_primitives::KeyedAsyncLocks> = Lazy::new(Default::default);

fn path_key(project: &str) -> String {
    let dir = crate::memory::scratchpad::ScratchpadManager::plan_dir_for(project);
    let resolved = dir.canonicalize().unwrap_or_else(|_| {
        dir.parent()
            .and_then(|p| p.canonicalize().ok())
            .and_then(|p| dir.file_name().map(|name| p.join(name)))
            .unwrap_or(dir)
    });
    let key = resolved.to_string_lossy().into_owned();
    if cfg!(any(target_os = "macos", windows)) {
        key.to_lowercase()
    } else {
        key
    }
}

/// A reader or writer takes one session first, then every affected path in lexical order.
pub(crate) async fn lock(
    session: &str,
    target: Option<&str>,
) -> Vec<tokio::sync::OwnedMutexGuard<()>> {
    let mut guards = vec![LOCKS.slot(&format!("session:{session}")).lock_owned().await];
    loop {
        let old = active_lock().get(session).cloned();
        let mut paths: Vec<_> = old
            .as_deref()
            .into_iter()
            .chain(target)
            .map(path_key)
            .collect();
        paths.sort_unstable();
        paths.dedup();
        for path in paths {
            guards.push(LOCKS.slot(&path).lock_owned().await);
        }
        if active_lock().get(session) == old.as_ref() {
            return guards;
        }
        guards.truncate(1);
    }
}

pub(crate) fn sharing(project: &str) -> Vec<String> {
    let map = active_lock().clone();
    owners(project, map)
}

fn owners(project: &str, map: Bindings) -> Vec<String> {
    use crate::memory::scratchpad::ScratchpadManager;
    // Follow aliases afresh for each publication. Never match two failed lookups.
    #[cfg(unix)]
    fn identity(path: PathBuf) -> Option<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        path.metadata().ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    fn identity(path: PathBuf) -> Option<same_file::Handle> {
        same_file::Handle::from_path(path).ok()
    }
    let target = identity(ScratchpadManager::plan_dir_for(project));
    map.into_iter()
        .filter_map(|(session, bound)| {
            (bound == project
                || target.as_ref().is_some_and(|id| {
                    identity(ScratchpadManager::plan_dir_for(&bound)).as_ref() == Some(id)
                }))
            .then_some(session)
        })
        .collect()
}

/// Disk mirror target. `None` keeps the registry in-memory-only (the
/// pre-persistence behavior); `init_persistence` sets it at boot.
static STORE_PATH: Lazy<Mutex<Option<PathBuf>>> = Lazy::new(|| Mutex::new(None));

fn active_lock() -> crate::sync_primitives::MutexGuard<'static, Bindings> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

fn store_path() -> Option<PathBuf> {
    STORE_PATH.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Read the persisted binding table. Missing file or parse error → empty
/// (fail-open: a corrupt mirror must never block startup).
fn read_store(path: &Path) -> Bindings {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => HashMap::new(),
    }
}

/// Persist before publishing the new binding to readers.
fn write_store(path: &Path, map: &Bindings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(map).map_err(std::io::Error::other)?;
    crate::utils::atomic_io::write_atomic(path, &json)
}

fn commit_binding(
    map: &mut Bindings,
    path: Option<&Path>,
    session: &str,
    project: Option<&str>,
) -> std::io::Result<()> {
    if session.is_empty() || project == Some("") || map.get(session).map(String::as_str) == project
    {
        return Ok(());
    }
    let mut candidate = map.clone();
    match project {
        Some(id) => {
            candidate.insert(session.into(), id.into());
        }
        None => {
            candidate.remove(session);
        }
    }
    if let Some(path) = path {
        write_store(path, &candidate)?;
    }
    *map = candidate;
    Ok(())
}

pub(crate) fn try_bind(session: &str, project: Option<&str>) -> std::io::Result<()> {
    commit_binding(
        &mut active_lock(),
        store_path().as_deref(),
        session,
        project,
    )
}

/// Enable persistence and reload any bindings written by a prior process.
///
/// Called once at daemon boot, before sessions resume. Loaded bindings are
/// merged into the (empty-at-boot) in-memory table without clobbering any
/// live entry. Idempotent.
pub fn init_persistence(path: PathBuf) {
    let loaded = read_store(&path);
    {
        let mut store = STORE_PATH.lock().unwrap_or_else(|e| e.into_inner());
        *store = Some(path);
    }
    let mut map = active_lock();
    for (k, v) in loaded {
        map.entry(k).or_insert(v);
    }
}

#[cfg(test)]
pub fn set_active(session: &str, project: &str) {
    try_bind(session, Some(project)).unwrap();
}

/// The active execution-list `project_id` for `session_key`, if any.
#[must_use]
pub fn active(session_key: &str) -> Option<String> {
    if session_key.is_empty() {
        return None;
    }
    active_lock().get(session_key).cloned()
}

#[cfg(test)]
pub fn clear(session: &str) {
    try_bind(session, None).unwrap();
}

/// Keep the returned session guard until the backend has removed the session.
/// The backend owns this reservation until its DELETE or rename commits.
/// Cancellation and backend errors restore the binding before unlocking the path.
#[must_use]
pub(crate) struct PendingDeletion {
    session: String,
    project: Option<String>,
    _guards: Vec<tokio::sync::OwnedMutexGuard<()>>,
}

impl Drop for PendingDeletion {
    fn drop(&mut self) {
        if let Some(project) = self.project.take() {
            if let Err(error) = try_bind(&self.session, Some(&project)) {
                tracing::error!(%error, session = %self.session, "failed to restore scratchpad binding after delete abort");
            }
        }
    }
}

impl PendingDeletion {
    pub(crate) fn commit_blocking(&mut self) {
        super::scratchpad::version::forget(&self.session);
        let Some(project) = self.project.take() else {
            return;
        };
        let bindings = active_lock().clone();
        if owners(&project, bindings).is_empty() {
            let manager =
                crate::memory::scratchpad::ScratchpadManager::new(&project, &self.session);
            if let Err(error) = crate::memory::scratchpad::ScratchpadManager::purge_blocking(
                manager.scratchpad_path(),
            ) {
                tracing::warn!(%error, "failed to purge session scratchpad");
            }
        }
    }
}

pub(crate) async fn prepare_session_deletion(session: &str) -> std::io::Result<PendingDeletion> {
    let guards = lock(session, None).await;
    let project = active(session);
    try_bind(session, None)?;
    Ok(PendingDeletion {
        session: session.to_owned(),
        project,
        _guards: guards,
    })
}

pub async fn clear_superseded_epochs(session: &SessionKey) {
    let current_epoch = session.epoch();
    if current_epoch == 0 {
        return;
    }
    let zero = session.with_epoch(0).to_key_string();
    let base = session.base_key_pattern();
    let stale: Vec<_> = active_lock()
        .keys()
        .filter(|key| {
            **key == zero
                || SessionKey::epoch_after_base(&base, key, &[':']).is_some_and(|epoch| {
                    epoch < current_epoch && session.with_epoch(epoch).to_key_string() == **key
                })
        })
        .cloned()
        .collect();
    for session in stale {
        let _guards = lock(&session, None).await;
        if let Err(error) = try_bind(&session, None) {
            tracing::warn!(%error, session, "failed to remove superseded scratchpad binding");
        } else {
            super::scratchpad::version::forget(&session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_active_then_read_roundtrips() {
        set_active("sess-roundtrip", "proj-a");
        assert_eq!(active("sess-roundtrip"), Some("proj-a".to_string()));
        clear("sess-roundtrip");
        assert_eq!(active("sess-roundtrip"), None);
    }

    #[test]
    fn empty_keys_are_ignored() {
        set_active("", "proj-x");
        assert_eq!(active(""), None);
        set_active("sess-empty-proj", "");
        assert_eq!(active("sess-empty-proj"), None);
    }

    #[test]
    fn latest_write_wins() {
        set_active("sess-latest", "proj-1");
        set_active("sess-latest", "proj-2");
        assert_eq!(active("sess-latest"), Some("proj-2".to_string()));
        clear("sess-latest");
    }

    #[test]
    fn failed_registry_replace_preserves_the_durable_pair() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("bindings");
        let mut map = Bindings::new();
        commit_binding(&mut map, Some(&path), "s", Some("p")).unwrap();
        assert_eq!(read_store(&path), map);
        for project in [None, Some("new")] {
            assert!(commit_binding(&mut map, Some(root.path()), "s", project).is_err());
            assert_eq!(read_store(&path), map);
        }
    }

    #[tokio::test]
    async fn superseded_epochs_are_pruned_but_the_current_one_survives() {
        let base = "agent:prune:main";
        set_active(base, "proj-e0");
        set_active("agent:prune:main:s1", "proj-e1");
        set_active("agent:prune:main:s2", "proj-e2");
        // A different chat whose key merely starts with the base must not be
        // swept up by the prefix match.
        set_active("agent:prune:main-notes", "proj-other");

        clear_superseded_epochs(&SessionKey::main("prune").with_epoch(2)).await;

        assert_eq!(active(base), None, "epoch 0 is dead once epoch 2 closed");
        assert_eq!(active("agent:prune:main:s1"), None);
        assert_eq!(
            active("agent:prune:main:s2"),
            Some("proj-e2".to_string()),
            "the closing epoch may still resume under the same key"
        );
        assert_eq!(
            active("agent:prune:main-notes"),
            Some("proj-other".to_string()),
            "a prefix-sharing key belongs to a different conversation"
        );
        clear("agent:prune:main:s2");
        clear("agent:prune:main-notes");
    }

    #[tokio::test]
    async fn closing_desktop_epoch_prunes_zero_and_older_epochs_only() {
        use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
        let root = tempfile::tempdir().unwrap();
        let manager = SessionManager::new(SessionManagerConfig {
            db_path: root.path().join("sessions.db"),
            ..Default::default()
        })
        .unwrap();
        let current = SessionKey::desktop_chat("prune", "a").with_epoch(2);
        manager.get_or_create(&current).await.unwrap();
        let stale = ["agent:prune:desktop.61", "agent:prune:desktop:chat:61:s1"];
        let keep = [
            "agent:prune:desktop.61:s1",
            "agent:prune:desktop:chat:61:s2",
            "agent:prune:desktop.6161",
            "agent:prune:desktop:chat:61:s01",
        ];
        for key in stale.into_iter().chain(keep) {
            set_active(key, "desktop-project");
        }
        manager.close_session(&current, None).await.unwrap();
        for key in stale {
            assert_eq!(active(key), None, "{key}");
        }
        for key in keep {
            assert_eq!(active(key).as_deref(), Some("desktop-project"), "{key}");
            clear(key);
        }
    }

    #[cfg(unix)]
    #[test]
    fn sharing_follows_directory_identity_and_case_rules() {
        use crate::memory::scratchpad::ScratchpadManager;
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let upper = ScratchpadManager::plan_dir_for("QA-Dir");
        let lower = ScratchpadManager::plan_dir_for("qa-dir");
        std::fs::create_dir_all(&upper).unwrap();
        std::fs::create_dir_all(&lower).unwrap();
        std::os::unix::fs::symlink(&upper, ScratchpadManager::plan_dir_for("qa-link")).unwrap();
        set_active("alias-owner", "QA-Dir");
        let owns = |name| sharing(name).iter().any(|s| s == "alias-owner");
        assert!(owns("qa-link"));
        assert_eq!(
            owns("qa-dir"),
            same_file::is_same_file(upper, lower).unwrap()
        );
        std::fs::remove_file(ScratchpadManager::plan_dir_for("qa-link")).unwrap();
        assert!(!owns("qa-link"));
        clear("alias-owner");
        let map = Bindings::from([("other".into(), "missing-b".into())]);
        assert!(owners("missing-a", map).is_empty());
    }

    #[tokio::test]
    async fn failed_unbind_keeps_both_owners_until_retry() {
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("bindings.json");
        init_persistence(path.clone());
        set_active("deleted", "shared");
        set_active("survivor", "shared");
        let saved = root.path().join("saved.json");
        std::fs::rename(&path, &saved).unwrap();
        std::fs::create_dir(&path).unwrap();

        assert!(prepare_session_deletion("deleted").await.is_err());
        assert_eq!(active("deleted").as_deref(), Some("shared"));
        assert_eq!(active("survivor").as_deref(), Some("shared"));
        let mut owners = sharing("shared");
        owners.sort();
        assert_eq!(owners, ["deleted", "survivor"]);
        try_bind("deleted", Some("shared")).unwrap();

        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(saved, &path).unwrap();
        prepare_session_deletion("deleted")
            .await
            .unwrap()
            .commit_blocking();
        assert_eq!(
            read_store(&path),
            Bindings::from([("survivor".into(), "shared".into())])
        );
    }

    #[tokio::test]
    async fn scratchpad_cancelled_deletion_restores_binding_file_on_abort() {
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let path = home.path().join("bindings.json");
        init_persistence(path.clone());
        let session = "sess-cancelled-delete";
        let project = "project-cancelled-delete";
        let manager = crate::memory::scratchpad::ScratchpadManager::new(project, session);
        manager.initialize(Some("Keep this")).await.unwrap();
        set_active(session, project);
        let pending = prepare_session_deletion(session).await.unwrap();
        assert_eq!(active(session), None);
        drop(pending);
        assert_eq!(active(session).as_deref(), Some(project));
        assert_eq!(read_store(&path)[session], project);
        assert!(manager.exists());
    }

    #[tokio::test]
    async fn purge_drops_the_binding_and_the_plan_file() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let manager =
            crate::memory::scratchpad::ScratchpadManager::new("proj-purge", "sess-purge-owner");
        manager.initialize(Some("Ship it")).await.unwrap();
        assert!(manager.exists());
        set_active("sess-purge-owner", "proj-purge");

        prepare_session_deletion("sess-purge-owner")
            .await
            .unwrap()
            .commit_blocking();

        assert_eq!(active("sess-purge-owner"), None);
        assert!(
            !manager.exists(),
            "the deleted conversation's plan must not outlive it"
        );
    }

    #[tokio::test]
    async fn purge_spares_a_plan_another_session_still_owns() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let manager =
            crate::memory::scratchpad::ScratchpadManager::new("proj-shared", "sess-shared-a");
        manager.initialize(Some("Shared objective")).await.unwrap();
        set_active("sess-shared-a", "proj-shared");
        set_active("sess-shared-b", "proj-shared");

        prepare_session_deletion("sess-shared-a")
            .await
            .unwrap()
            .commit_blocking();

        assert_eq!(active("sess-shared-a"), None);
        assert_eq!(active("sess-shared-b"), Some("proj-shared".to_string()));
        assert!(
            manager.exists(),
            "an explicitly named project is shareable; the surviving session still owns it"
        );
        clear("sess-shared-b");
    }

    #[test]
    fn read_write_store_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("bindings.json");
        let mut map = HashMap::new();
        map.insert("s1".to_string(), "p1".to_string());
        map.insert("s2".to_string(), "p2".to_string());
        write_store(&path, &map).unwrap();
        assert_eq!(read_store(&path), map);
    }

    #[test]
    fn read_store_tolerates_missing_and_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        // Missing file → empty.
        assert!(read_store(&dir.path().join("nope.json")).is_empty());
        // Corrupt file → empty (fail-open, no panic).
        let corrupt = dir.path().join("corrupt.json");
        std::fs::write(&corrupt, b"{not json").unwrap();
        assert!(read_store(&corrupt).is_empty());
    }

    #[test]
    fn boot_reload_restores_binding_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bindings.json");
        // Simulate a prior process that persisted a binding for a unique
        // session key (no global-map mutation → safe under parallel tests).
        let mut prior = HashMap::new();
        prior.insert("sess-after-restart".to_string(), "proj-resumed".to_string());
        write_store(&path, &prior).unwrap();

        // Boot of the "new" process loads the mirror into the live table.
        init_persistence(path.clone());
        assert_eq!(
            active("sess-after-restart"),
            Some("proj-resumed".to_string())
        );

        // And write-through keeps the mirror current for the next restart.
        set_active("sess-write-through", "proj-wt");
        assert_eq!(
            read_store(&path)
                .get("sess-write-through")
                .map(String::as_str),
            Some("proj-wt")
        );

        // Restore in-memory-only default so sibling parallel tests are
        // unaffected by the process-global store path.
        *STORE_PATH.lock().unwrap_or_else(|e| e.into_inner()) = None;
        clear("sess-after-restart");
        clear("sess-write-through");
    }
}
