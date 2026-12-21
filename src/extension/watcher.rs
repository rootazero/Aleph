//! Extension file watcher for hot-reload support
//!
//! This module watches extension directories for changes and triggers
//! reload when skill, command, agent, or plugin files are modified.
//!
//! Watched directories:
//! - `~/.claude/` (global, Claude Code compatible)
//! - `~/.aleph/` (global)
//! - `~/.aleph/projects/<id>/` (project-level, if `project_id` provided)
//!
//! Uses macOS `FSEvents` for efficient file system monitoring with debouncing.

use crate::error::{AlephError, Result};
use crate::sync_primitives::{Arc, Mutex};
use notify::event::{AccessKind, AccessMode};
use notify::{EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{new_debouncer, DebounceEventResult, Debouncer, RecommendedCache};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tracing::{debug, error, info, warn};

/// Debounce delay for extension file changes (ms)
const DEBOUNCE_DELAY_MS: u64 = 500;

/// File extensions to watch
const WATCHED_EXTENSIONS: &[&str] = &["md", "json", "toml", "yaml", "yml"];

/// Callback type for extension change notifications
pub type ExtensionChangeCallback = Arc<dyn Fn(ExtensionChangeEvent) + Send + Sync>;

/// Event describing what changed in the extension system
#[derive(Debug, Clone)]
pub struct ExtensionChangeEvent {
    /// Paths that changed
    pub changed_paths: Vec<PathBuf>,
    /// Type of change detected
    pub change_type: ExtensionChangeType,
}

/// Type of extension change
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionChangeType {
    /// Skill files changed
    Skill,
    /// Command files changed
    Command,
    /// Agent files changed
    Agent,
    /// Plugin manifest changed
    Plugin,
    /// User-level hooks config (`~/.aleph/hooks.json` or
    /// `<cwd>/.aleph/hooks.{json,local.json}`) changed. Routed through the
    /// lightweight `sync_user_hooks` path so a hooks-only edit doesn't
    /// trigger a full plugin re-discovery.
    HooksConfig,
    /// Unknown/mixed change
    Unknown,
}

impl ExtensionChangeType {
    /// Determine change type from file path
    pub(crate) fn from_path(path: &Path) -> Self {
        let path_str = path.to_string_lossy();
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let parent_name = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or_default();

        // hooks.json / hooks.local.json living under a `.aleph` or `.claude`
        // directory is the user-level hook config layer (Claude Code parity).
        // Match directory names on path components rather than slash-delimited
        // substrings: on Windows `to_string_lossy()` yields backslashes, so
        // `contains("/skills/")` never matches and every edit falls through to
        // `Unknown` (forcing a full re-discovery).
        let has_dir = |name: &str| {
            path.components()
                .any(|c| c.as_os_str().to_str() == Some(name))
        };
        if matches!(file_name, "hooks.json" | "hooks.local.json")
            && (parent_name == ".aleph" || parent_name == ".claude")
        {
            Self::HooksConfig
        } else if has_dir("skills") {
            Self::Skill
        } else if has_dir("commands") {
            Self::Command
        } else if has_dir("agents") {
            Self::Agent
        } else if path_str.contains("plugin.json")
            || path_str.contains("plugin.toml")
            || path_str.contains("aleph.plugin.toml")
        {
            Self::Plugin
        } else {
            Self::Unknown
        }
    }
}

/// Extension file watcher with hot-reload support
///
/// Monitors extension directories for changes and invokes a callback
/// when modifications are detected.
pub struct ExtensionWatcher {
    /// Directories to watch
    watch_dirs: Vec<PathBuf>,
    /// Callback invoked when extensions change
    callback: ExtensionChangeCallback,
    /// Debounced file watcher (None when stopped)
    debouncer: Arc<Mutex<Option<Debouncer<RecommendedWatcher, RecommendedCache>>>>,
    /// Runtime-data subtrees to exclude. `None` derives the production set
    /// from the path helpers; tests inject a scratch tree.
    excluded_dirs: Option<Vec<PathBuf>>,
}

impl ExtensionWatcher {
    /// Create a new extension watcher with default directories
    ///
    /// Watches:
    /// - `~/.claude/` (global, Claude Code compatible)
    /// - `~/.agents/` (global, shared cross-tool convention)
    /// - `~/.aleph/` (global)
    /// - `~/.aleph/projects/<id>/` (project-level, if `project_id` provided)
    ///
    /// # Arguments
    /// * `project_id` - Optional project name for watching project-level directories
    /// * `callback` - Function to call when extensions change
    pub fn new<F>(project_id: Option<&str>, callback: F) -> Self
    where
        F: Fn(ExtensionChangeEvent) + Send + Sync + 'static,
    {
        let mut watch_dirs = Vec::new();

        // Global directories. `.claude`/`.agents` are other tools' shared
        // directories and stay on the real home; `.aleph` is OUR state and
        // must follow `ALEPH_HOME`, or the watcher watches a tree nobody
        // writes to.
        if let Some(home) = dirs::home_dir() {
            let claude_global = home.join(".claude");
            let agents_global = home.join(".agents");
            let aleph_global =
                crate::utils::paths::get_config_dir().unwrap_or_else(|_| home.join(".aleph"));

            if claude_global.exists() {
                watch_dirs.push(claude_global);
            }
            if agents_global.exists() {
                watch_dirs.push(agents_global);
            }
            if aleph_global.exists() {
                watch_dirs.push(aleph_global);
            }
        }

        // Agent config directory (~/.aleph/agents/<id>/)
        if let Some(id) = project_id {
            if let Ok(project_dir) = crate::utils::paths::get_agent_config_dir(id) {
                if project_dir.exists() {
                    watch_dirs.push(project_dir);
                }
            }
        }

        Self::new_with_dirs(watch_dirs, callback)
    }

    /// Create a watcher for specific directories (test/custom use)
    pub fn new_with_dirs<F>(watch_dirs: Vec<PathBuf>, callback: F) -> Self
    where
        F: Fn(ExtensionChangeEvent) + Send + Sync + 'static,
    {
        Self {
            // Canonicalise the roots as well, so that the paths `notify`
            // reports are canonical on inotify and Windows too — not just on
            // macOS, where FSEvents resolves them for us. Normalising only one
            // side of the comparison fixes one platform and leaves the others
            // broken. `notes/watcher.rs` resolves its root for the mirror
            // reason (there an unresolved root makes `strip_prefix` classify
            // the entire vault as "not a note").
            watch_dirs: watch_dirs
                .iter()
                .map(|d| canonicalize_best_effort(d))
                .collect(),
            callback: Arc::new(callback),
            debouncer: Arc::new(Mutex::new(None)),
            excluded_dirs: None,
        }
    }

    /// Test seam: pin the runtime-data exclusion set to a scratch tree.
    ///
    /// Production always derives the set from the path helpers; tests cannot,
    /// because those helpers read the process-global home and libtest runs in
    /// parallel (an env-var switch would be shared mutable state across
    /// sibling tests).
    #[cfg(test)]
    #[cfg(unix)] // only the two callers live behind `#[cfg(unix)]` tests
    #[must_use]
    fn with_excluded_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.excluded_dirs = Some(dirs);
        self
    }

    /// Start watching extension directories
    ///
    /// Spawns a background thread that monitors the directories for changes.
    /// When changes are detected (debounced), the callback is invoked.
    pub fn start(&self) -> Result<()> {
        let mut debouncer_lock = self.debouncer.lock().unwrap_or_else(|e| e.into_inner());

        if debouncer_lock.is_some() {
            return Err(AlephError::config("Extension watcher already started"));
        }

        if self.watch_dirs.is_empty() {
            warn!("No extension directories to watch");
            return Ok(());
        }

        let callback = Arc::clone(&self.callback);

        let runtime_data_dirs = self.effective_runtime_data_dirs();
        let skills_install_manifest = crate::utils::paths::get_skills_dir()
            .ok()
            .map(|root| crate::bundled::manifest::InstallRegistry::path(&root));

        // Create debounced watcher
        let mut debouncer = new_debouncer(
            Duration::from_millis(DEBOUNCE_DELAY_MS),
            None,
            move |result: DebounceEventResult| {
                match result {
                    Ok(events) => {
                        // Collect all changed paths, skipping runtime data
                        // directories that are not extension sources.
                        let changed_paths: HashSet<PathBuf> = events
                            .iter()
                            .filter(|event| Self::observes_change(event.kind))
                            .flat_map(|event| event.paths.iter().cloned())
                            .filter(|p| Self::should_watch_file(p))
                            // Asset producers publish invalidation after a committed install.
                            // The installation ledger is bookkeeping, not a skill source.
                            .filter(|p| skills_install_manifest.as_ref() != Some(p))
                            .filter(|p| !Self::is_runtime_data_path(p, &runtime_data_dirs))
                            .collect();

                        if changed_paths.is_empty() {
                            return;
                        }

                        // Determine change type across ALL paths. A debounced
                        // batch can mix kinds (e.g. a skill edit plus a plugin
                        // manifest change); classifying by the first path alone
                        // is nondeterministic (HashSet order) and could route a
                        // mixed batch down the Skill no-op path, silently
                        // skipping the required full reload. Homogeneous
                        // batches keep their cheap routing; mixed batches
                        // degrade to Unknown (full reload — safe superset).
                        let mut types = changed_paths
                            .iter()
                            .map(|p| ExtensionChangeType::from_path(p));
                        let first = types.next().unwrap_or(ExtensionChangeType::Unknown);
                        let change_type = if types.all(|t| t == first) {
                            first
                        } else {
                            ExtensionChangeType::Unknown
                        };

                        debug!(?changed_paths, ?change_type, "Extension files changed");

                        let changed_paths: Vec<PathBuf> = changed_paths.into_iter().collect();

                        callback(ExtensionChangeEvent {
                            changed_paths,
                            change_type,
                        });
                    }
                    Err(errors) => {
                        for error in &errors {
                            error!(?error, "Extension file watcher error");
                        }
                    }
                }
            },
        )
        .map_err(|e| AlephError::config(format!("Failed to create extension watcher: {e}")))?;

        // Watch each directory recursively
        for dir in &self.watch_dirs {
            if dir.exists() {
                debouncer
                    .watch(dir, RecursiveMode::Recursive)
                    .map_err(|e| {
                        AlephError::config(format!(
                            "Failed to watch directory {}: {}",
                            dir.display(),
                            e
                        ))
                    })?;
                info!(dir = %dir.display(), "Watching extension directory");
            }
        }

        *debouncer_lock = Some(debouncer);
        info!("Extension watcher started");

        Ok(())
    }

    /// Stop watching extension directories
    pub fn stop(&self) -> Result<()> {
        let mut debouncer_lock = self.debouncer.lock().unwrap_or_else(|e| e.into_inner());

        if debouncer_lock.is_none() {
            return Err(AlephError::config("Extension watcher not started"));
        }

        *debouncer_lock = None;
        info!("Extension watcher stopped");
        Ok(())
    }

    /// Check if the watcher is running
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.debouncer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Directories that hold runtime data rather than extension sources.
    ///
    /// Sessions, memory notes, the runtime ledger, canvas documents and logs
    /// all live under these roots and are rewritten constantly during normal
    /// operation. They are not extension sources, so letting their events
    /// through triggers a full (expensive) extension reload — and a
    /// `tools.changed` broadcast to every connected client — on the hot path.
    ///
    /// The plugin persistent-data root belongs here too: a plugin's own state
    /// files under `${ALEPH_PLUGIN_DATA}` are written by the plugin while it
    /// runs, and every write used to reload every extension. The root comes
    /// from the same path helper as `plugin_data_dir`, so the exclusion and
    /// the variable expansion cannot drift apart. Plugin manifests and
    /// commands live under `<plugins_root>/installed/`, outside this root,
    /// and stay watched.
    fn default_runtime_data_dirs() -> Vec<PathBuf> {
        [
            crate::utils::paths::get_data_dir().ok(),
            crate::utils::paths::get_config_dir()
                .ok()
                .map(|dir| dir.join("raw")),
            Some(super::hooks::ShellHookConsent::default_path()),
            crate::utils::paths::get_runtimes_dir().ok(),
            crate::utils::paths::get_note_memory_dir()
                .ok()
                .and_then(|p| p.parent().map(PathBuf::from)),
            crate::logging::file_appender::get_log_directory().ok(),
            Some(crate::extension::plugin_data_root()),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The exclusion set this watcher will actually apply, canonicalised.
    ///
    /// Canonicalisation is not cosmetic. `notify` reports events under the
    /// *resolved* path (macOS FSEvents rewrites `/var` -> `/private/var`), so
    /// an exclusion spelled through a symlink — which is how every path helper
    /// spells it when `ALEPH_HOME` sits under `$TMPDIR`, `/tmp`, or a
    /// symlinked home — matches nothing, and the whole exclusion set is inert.
    /// Both sides of the comparison go through the same normaliser so they
    /// cannot drift; see [`canonicalize_best_effort`].
    fn effective_runtime_data_dirs(&self) -> Vec<PathBuf> {
        self.excluded_dirs
            .clone()
            .unwrap_or_else(Self::default_runtime_data_dirs)
            .iter()
            .map(|d| canonicalize_best_effort(d))
            .collect()
    }

    /// True when `path` lives inside one of `runtime_dirs`.
    fn is_runtime_data_path(path: &Path, runtime_dirs: &[PathBuf]) -> bool {
        runtime_dirs.iter().any(|d| path.starts_with(d))
    }

    /// Watch extension sources, excluding skill activity written by Aleph.
    fn observes_change(kind: EventKind) -> bool {
        !matches!(
            kind,
            EventKind::Access(
                AccessKind::Read
                    | AccessKind::Open(_)
                    | AccessKind::Close(AccessMode::Read | AccessMode::Execute)
            )
        )
    }

    fn should_watch_file(path: &Path) -> bool {
        if matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some(".usage.json" | ".cooccur.json")
        ) {
            return false;
        }
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| WATCHED_EXTENSIONS.contains(&ext))
    }
}

impl Drop for ExtensionWatcher {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Default suppression window for Aleph's own writes (Claude Code parity:
/// `changeDetector.ts` uses 5s — long enough to outlast typical
/// fs event delivery latency, short enough to recover if a mark is leaked).
const DEFAULT_INTERNAL_WRITE_TTL: Duration = Duration::from_secs(5);

/// Tracks file paths that Aleph itself just wrote, so the file watcher can
/// skip them and avoid a feedback loop (write -> reload -> write -> ...).
///
/// Writers call [`InternalWriteTracker::mark`] immediately after a successful
/// write; the watcher callback consults [`InternalWriteTracker::was_recent`]
/// and drops matching events.
///
/// Stored entries expire after `ttl` (default 5s). Pruning is lazy: each
/// `was_recent` / `mark` call evicts expired entries — there is no background
/// thread.
#[derive(Debug)]
pub struct InternalWriteTracker {
    recent: Mutex<HashMap<PathBuf, Instant>>,
    ttl: Duration,
}

impl Default for InternalWriteTracker {
    fn default() -> Self {
        Self::with_ttl(DEFAULT_INTERNAL_WRITE_TTL)
    }
}

impl InternalWriteTracker {
    /// Construct a tracker with a custom TTL. Tests use a short TTL to
    /// avoid sleeping for seconds.
    #[must_use]
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            recent: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    /// Record that Aleph just wrote `path`. Subsequent watcher events
    /// targeting the same canonicalised path within `ttl` are suppressed.
    pub fn mark(&self, path: &Path) {
        let key = canonicalize_best_effort(path);
        let mut guard = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_locked(&mut guard, self.ttl);
        guard.insert(key, Instant::now());
    }

    /// Returns true if `path` was marked within the TTL window.
    pub fn was_recent(&self, path: &Path) -> bool {
        let key = canonicalize_best_effort(path);
        let mut guard = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_locked(&mut guard, self.ttl);
        guard.contains_key(&key)
    }

    fn prune_locked(map: &mut HashMap<PathBuf, Instant>, ttl: Duration) {
        let now = Instant::now();
        map.retain(|_, ts| now.duration_since(*ts) < ttl);
    }
}

/// Canonicalise `path` so that marks recorded before a file exists still
/// match watcher events fired after creation.
///
/// `Path::canonicalize` requires the file to exist, but writers typically
/// call [`InternalWriteTracker::mark`] *before* the write completes. We
/// resolve the nearest existing ancestor and append the missing components
/// so nested writes use the same root spelling as the exclusion set.
fn canonicalize_best_effort(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    for ancestor in path.ancestors() {
        if let Ok(mut resolved) = ancestor.canonicalize() {
            resolved.extend(missing.into_iter().rev());
            return resolved;
        }
        let Some(name) = ancestor.file_name() else {
            break;
        };
        missing.push(name);
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::thread;
    use tempfile::TempDir;

    #[test]
    fn test_watcher_creation() {
        let watcher = ExtensionWatcher::new(None, |_| {});
        assert!(!watcher.is_running());
    }

    /// Watch roots are stored canonicalised, so that the paths `notify`
    /// reports and the runtime-data exclusion set are spelled the same way on
    /// every platform.
    #[test]
    fn test_watcher_with_custom_dirs() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().to_path_buf();

        let watcher = ExtensionWatcher::new_with_dirs(vec![path.clone()], |_| {});
        assert_eq!(watcher.watch_dirs.len(), 1);
        assert_eq!(watcher.watch_dirs[0], path.canonicalize().unwrap());
    }

    #[test]
    fn test_watcher_start_stop() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().to_path_buf();

        let watcher = ExtensionWatcher::new_with_dirs(vec![path], |_| {});

        watcher.start().unwrap();
        assert!(watcher.is_running());

        watcher.stop().unwrap();
        assert!(!watcher.is_running());
    }

    #[test]
    fn test_watcher_empty_dirs() {
        let watcher = ExtensionWatcher::new_with_dirs(vec![], |_| {});

        // Should succeed but do nothing
        watcher.start().unwrap();
        assert!(!watcher.is_running()); // No debouncer created for empty dirs
    }

    #[test]
    fn test_change_type_detection() {
        assert_eq!(
            ExtensionChangeType::from_path(&PathBuf::from("/foo/skills/test.md")),
            ExtensionChangeType::Skill
        );
        assert_eq!(
            ExtensionChangeType::from_path(&PathBuf::from("/foo/commands/test.md")),
            ExtensionChangeType::Command
        );
        assert_eq!(
            ExtensionChangeType::from_path(&PathBuf::from("/foo/agents/test.md")),
            ExtensionChangeType::Agent
        );
        assert_eq!(
            ExtensionChangeType::from_path(&PathBuf::from("/foo/plugin.json")),
            ExtensionChangeType::Plugin
        );
        assert_eq!(
            ExtensionChangeType::from_path(&PathBuf::from("/foo/random.md")),
            ExtensionChangeType::Unknown
        );
    }

    #[test]
    fn test_change_type_detects_hooks_config() {
        for parent in [".aleph", ".claude"] {
            for file in ["hooks.json", "hooks.local.json"] {
                let p = PathBuf::from(format!("/home/u/{parent}/{file}"));
                assert_eq!(
                    ExtensionChangeType::from_path(&p),
                    ExtensionChangeType::HooksConfig,
                    "expected HooksConfig for {}",
                    p.display()
                );
            }
        }
    }

    #[test]
    fn test_change_type_ignores_unrelated_hooks_json() {
        // A `hooks.json` under a plugin dir (not `.aleph`/`.claude`) must NOT
        // be classified as user-level hooks config — those go through the
        // plugin manifest path instead.
        assert_eq!(
            ExtensionChangeType::from_path(&PathBuf::from("/p/plugin-x/hooks/hooks.json")),
            ExtensionChangeType::Unknown
        );
    }

    #[test]
    fn test_internal_write_tracker_suppresses_in_window() {
        let temp = TempDir::new().unwrap();
        let p = temp.path().join("foo.json");
        fs::write(&p, b"{}").unwrap();
        let tracker = InternalWriteTracker::default();
        assert!(!tracker.was_recent(&p));
        tracker.mark(&p);
        assert!(tracker.was_recent(&p));
    }

    #[test]
    fn test_internal_write_tracker_expires_after_ttl() {
        let temp = TempDir::new().unwrap();
        let p = temp.path().join("foo.json");
        fs::write(&p, b"{}").unwrap();
        let tracker = InternalWriteTracker::with_ttl(Duration::from_millis(50));
        tracker.mark(&p);
        assert!(tracker.was_recent(&p));
        thread::sleep(Duration::from_millis(80));
        assert!(!tracker.was_recent(&p));
    }

    #[test]
    fn test_internal_write_tracker_missing_file_falls_back_to_raw_path() {
        // `canonicalize` fails for nonexistent paths — we still want mark/query
        // to round-trip on the raw path so writers can mark a path before the
        // write completes.
        let temp = TempDir::new().unwrap();
        let p = temp.path().join("not-yet-created.json");
        let tracker = InternalWriteTracker::default();
        tracker.mark(&p);
        assert!(tracker.was_recent(&p));
    }

    #[test]
    fn reading_a_skill_does_not_invalidate_the_catalog() {
        for access in [
            AccessKind::Read,
            AccessKind::Open(AccessMode::Any),
            AccessKind::Close(AccessMode::Read),
        ] {
            assert!(!ExtensionWatcher::observes_change(EventKind::Access(
                access
            )));
        }
        assert!(ExtensionWatcher::observes_change(EventKind::Access(
            AccessKind::Close(AccessMode::Write)
        )));
        assert!(ExtensionWatcher::observes_change(EventKind::Modify(
            notify::event::ModifyKind::Any
        )));
    }

    #[test]
    fn test_should_watch_file() {
        assert!(!ExtensionWatcher::should_watch_file(Path::new(
            "skills/.usage.json"
        )));
        assert!(!ExtensionWatcher::should_watch_file(Path::new(
            "skills/.cooccur.json"
        )));
        assert!(ExtensionWatcher::should_watch_file(&PathBuf::from(
            "test.md"
        )));
        assert!(ExtensionWatcher::should_watch_file(&PathBuf::from(
            "plugin.json"
        )));
        assert!(ExtensionWatcher::should_watch_file(&PathBuf::from(
            "config.toml"
        )));
        assert!(ExtensionWatcher::should_watch_file(&PathBuf::from(
            "config.yaml"
        )));
        assert!(!ExtensionWatcher::should_watch_file(&PathBuf::from(
            "binary.exe"
        )));
        assert!(!ExtensionWatcher::should_watch_file(&PathBuf::from(
            "image.png"
        )));
    }

    #[test]
    #[cfg(not(windows))] // notify-crate watch latency/semantics differ on Windows (flaky timing)
    fn test_watcher_file_change_detection() {
        let temp_dir = TempDir::new().unwrap();
        let skills_dir = temp_dir.path().join("skills");
        fs::create_dir_all(&skills_dir).unwrap();

        // Canonicalize for macOS symlink resolution
        let path = temp_dir.path().canonicalize().unwrap();

        let skill_file = path.join("skills/test.md");
        let expected = skill_file.clone();
        let (changed, received) = std::sync::mpsc::channel();
        let watcher = ExtensionWatcher::new_with_dirs(vec![path], move |event| {
            if event.change_type == ExtensionChangeType::Skill
                && event.changed_paths.contains(&expected)
            {
                let _ = changed.send(());
            }
        });

        watcher.start().unwrap();

        // Wait for watcher to initialize
        thread::sleep(Duration::from_millis(200));

        fs::write(&skill_file, "# Test Skill").unwrap();

        // Wait for the actual edit. OS delivery can lag beyond the debounce interval.
        received
            .recv_timeout(Duration::from_secs(15))
            .expect("missing skill change for skills/test.md");

        watcher.stop().unwrap();
    }
    /// A symlinked home is the normal case for every isolated deployment:
    /// `ALEPH_HOME` under `$TMPDIR` (macOS resolves `/var` -> `/private/var`),
    /// a `/tmp/...` root, or a home directory behind a symlink. The OS
    /// delivers watch events under the *resolved* path, so an exclusion set
    /// spelled through the symlink matches nothing and every runtime-data
    /// write is forwarded as an extension change.
    #[test]
    #[cfg(unix)]
    fn the_runtime_data_exclusion_survives_a_symlinked_root() {
        let temp = TempDir::new().unwrap();
        let real = temp.path().join("real");
        fs::create_dir_all(real.join("data").join("canvas").join("cv-1")).unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        // What the OS hands the watcher: the fully resolved path.
        let event = real
            .canonicalize()
            .unwrap()
            .join("data")
            .join("canvas")
            .join("cv-1")
            .join("doc.json");

        // What a path helper hands the watcher: the same directory, spelled
        // through the symlink.
        let watcher = ExtensionWatcher::new_with_dirs(vec![link.clone()], |_| {})
            .with_excluded_dirs(vec![link.join("data")]);

        let dirs = watcher.effective_runtime_data_dirs();
        assert!(
            ExtensionWatcher::is_runtime_data_path(&event, &dirs),
            "canvas doc.json under the data dir must be excluded even when the \
             configured exclusion is spelled through a symlink;\n  event = {}\n  \
             exclusions = {dirs:?}",
            event.display()
        );
    }

    #[test]
    fn nested_missing_path_matches_canonical_path_after_creation() {
        let home = TempDir::new().unwrap();
        let path = home.path().join("raw/sessions/session/turn.md");
        let before = canonicalize_best_effort(&path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "turn").unwrap();
        assert_eq!(before, path.canonicalize().unwrap());
    }

    #[test]
    fn raw_transcripts_and_hook_consents_do_not_trigger_extension_reload() {
        let _home = crate::runtimes::post_install::HomeEnvGuards::acquire_and_keep();
        let watcher = ExtensionWatcher::new_with_dirs(vec![], |_| {});
        let dirs = watcher.effective_runtime_data_dirs();
        let raw = crate::utils::paths::get_config_dir()
            .unwrap()
            .join("raw/sessions/session/turn.md");
        let consent = super::super::hooks::ShellHookConsent::default_path();
        for path in [raw, consent] {
            assert!(ExtensionWatcher::is_runtime_data_path(
                &canonicalize_best_effort(&path),
                &dirs,
            ));
        }
    }

    /// A plugin's own persistent state lives under `${ALEPH_PLUGIN_DATA}`
    /// (`<plugins_root>/data/<plugin_id>/`), inside the watched `~/.aleph`
    /// tree. Every write there used to reload every extension. The data root
    /// is excluded; the plugin's own manifest is not.
    #[test]
    fn plugin_data_writes_are_runtime_data_and_manifests_are_not() {
        let _home = crate::runtimes::post_install::HomeEnvGuards::acquire_and_keep();
        let watcher = ExtensionWatcher::new_with_dirs(vec![], |_| {});
        let dirs = watcher.effective_runtime_data_dirs();

        let data_root = canonicalize_best_effort(&crate::extension::plugin_data_root());
        let state = data_root.join("some-plugin").join("state.json");
        assert!(
            ExtensionWatcher::is_runtime_data_path(&state, &dirs),
            "a plugin data write must not trigger an extension reload;\n  path = {}\n  \
             exclusions = {dirs:?}",
            state.display()
        );

        let manifest = canonicalize_best_effort(
            &crate::extension::default_plugins_dir().join("some-plugin/aleph.plugin.toml"),
        );
        assert!(
            !ExtensionWatcher::is_runtime_data_path(&manifest, &dirs),
            "a plugin manifest must stay watched;\n  path = {}\n  exclusions = {dirs:?}",
            manifest.display()
        );
    }

    /// End-to-end twin of the above, on live `notify` events. Asserts BOTH
    /// halves: runtime data is dropped *and* a real extension edit still
    /// arrives — a watcher that has gone silent would pass the first half
    /// alone.
    #[test]
    #[cfg(unix)]
    fn a_canvas_write_is_dropped_while_a_skill_edit_still_reloads() {
        let temp = TempDir::new().unwrap();
        let real = temp.path().join("real");
        fs::create_dir_all(real.join("data").join("canvas").join("cv-1")).unwrap();
        fs::create_dir_all(real.join("skills")).unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let (changed, received) = std::sync::mpsc::channel();
        let watcher = ExtensionWatcher::new_with_dirs(vec![link.clone()], move |ev| {
            let _ = changed.send(ev.changed_paths);
        })
        .with_excluded_dirs(vec![link.join("data")]);

        watcher.start().unwrap();
        thread::sleep(Duration::from_millis(300));

        // Runtime data: must be dropped.
        fs::write(
            real.join("data")
                .join("canvas")
                .join("cv-1")
                .join("doc.json"),
            r#"{"rev":1}"#,
        )
        .unwrap();
        assert_eq!(
            received.recv_timeout(Duration::from_millis(1200)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout),
            "a canvas doc.json write must not reach the extension reload path"
        );

        // A delayed canvas notification can arrive in the same batch as the skill.
        fs::write(real.join("skills").join("s.md"), "# skill").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let paths = received
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("missing skill change for skills/s.md");
            assert!(
                !paths.iter().any(|p| p.ends_with("doc.json")),
                "delayed canvas write reached the extension reload path: {paths:?}"
            );
            if paths.iter().any(|p| p.ends_with("skills/s.md")) {
                break;
            }
        }

        watcher.stop().unwrap();
    }

    #[test]
    fn missing_descendants_keep_the_existing_ancestor_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("data");
        let event = root.join("sessions/one/document.md");
        let before = canonicalize_best_effort(&event);
        let dirs = vec![canonicalize_best_effort(&root)];
        assert!(ExtensionWatcher::is_runtime_data_path(&before, &dirs));
        assert!(!ExtensionWatcher::is_runtime_data_path(
            &canonicalize_best_effort(&dir.path().join("data-other/sessions/one/document.md")),
            &dirs,
        ));
        std::fs::create_dir_all(event.parent().unwrap()).unwrap();
        std::fs::write(&event, "hello").unwrap();
        assert_eq!(before, event.canonicalize().unwrap());
    }
}
