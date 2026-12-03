//! Skill System v2 — Domain-Driven Skill Management
//!
//! This module provides the runtime infrastructure for skill registration,
//! eligibility evaluation, SKILL.md parsing, prompt injection, and a
//! unified `SkillSystem` facade for the rest of the application.

pub mod compat;
pub mod config;
pub mod cooccurrence;
pub mod eligibility;
pub mod frontmatter;
pub mod guard;
pub mod installer;
pub(crate) mod management;
pub mod manifest;
pub mod preprocess;
pub mod prompt;
pub mod provider;
pub mod registry;
mod shared;
pub mod snapshot;
pub mod status;
pub mod usage;

pub use compat::SkillInfo;
pub use config::{InstallPreferences, SkillConfigUpdate, SkillEntryConfig, SkillsConfig};
pub use cooccurrence::{cluster_chains, CoOccurrenceLog, RecentUse};
pub use eligibility::{EligibilityResult, EligibilityService, IneligibilityReason};
pub use frontmatter::{normalize_allowed_tools, ALLOWED_TOOLS_KEY};
pub use guard::{
    install_allowed, merge_verdicts, scan_content, scan_skill_directory, ScanVerdict, ThreatLevel,
    TrustLevel,
};
pub use installer::{
    build_install_command, filter_install_specs_for_current_os, select_best_install,
    InstallExecutor, InstallResult, InstallSuccess, SkillInstallError,
};
pub use manifest::{automation_notice, parse_skill_content, parse_skill_file, SkillParseError};
pub use preprocess::{preprocess_skill_content, PreprocessError, SkillPreprocessContext};
pub use prompt::{build_skills_prompt_xml, SkillPromptBudget};
pub use registry::SkillRegistry;
pub use shared::{ensure_shared_skill_system_initialized, shared_skill_system};
pub use snapshot::SkillSnapshot;
pub use status::{InstallOption, MissingRequirements, SkillStatusEntry, SkillStatusFilter};
pub use usage::{record_use_in_dir, SkillState, UsageStats, UsageStore};

use crate::sync_primitives::{Arc, AtomicU64, Ordering};
use std::path::{Path, PathBuf};

use tokio::sync::RwLock;

use crate::domain::skill::{SkillId, SkillManifest, SkillSource};

// ---------------------------------------------------------------------------
// SkillSystem facade
// ---------------------------------------------------------------------------

/// The main entry point for the skill system.
///
/// `SkillSystem` is cheaply cloneable (via `Arc`) and provides async-safe
/// access to the skill registry, eligibility evaluation, snapshots, and
/// slash command resolution.
#[derive(Clone)]
pub struct SkillSystem {
    inner: Arc<Inner>,
}

struct Inner {
    registry: RwLock<SkillRegistry>,
    snapshot: RwLock<SkillSnapshot>,
    skill_dirs: RwLock<Vec<PathBuf>>,
    version_counter: RwLock<u64>,
    eligibility: EligibilityService,
    config: RwLock<SkillsConfig>,
    config_path: PathBuf,
    /// Last successfully-loaded main config snapshot. Used as a fallback when
    /// `Config::load()` fails transiently (file locked, transient I/O error) so
    /// the eligibility evaluation does not flap between "ready" and "needs
    /// setup" on a single rebuild. Updated only on successful loads; an
    /// always-failing `Config::load()` falls back to the initial empty value
    /// the same way the old inline path did.
    cached_config_value: RwLock<Option<serde_json::Value>>,
    /// Generation fence for `rescan_dirs`. Each rescan takes a ticket from
    /// `rescan_ticket` BEFORE reading its root set; `rescan_published` is the
    /// ticket of the newest rescan whose registry was published. Concurrent
    /// rescans run their blocking scans in parallel and may finish out of
    /// order; an older ticket finishing last must not overwrite the newer
    /// registry. `rescan_published` is only read-modified while holding the
    /// `registry` write lock (see [`publish_if_newer`]).
    rescan_ticket: AtomicU64,
    rescan_published: AtomicU64,
}

/// Accept `ticket` for publication iff no newer rescan has published yet.
///
/// Caller must hold the `registry` write lock, which serialises every
/// publication, so the load/store pair is not a race.
fn publish_if_newer(published: &AtomicU64, ticket: u64) -> bool {
    if ticket <= published.load(Ordering::Acquire) {
        return false;
    }
    published.store(ticket, Ordering::Release);
    true
}

/// Log a `JoinError` from `spawn_blocking`. The `JoinError` carries the panic
/// payload (or the cancellation reason for non-panic cases); silently dropping
/// it — the previous `let _ = tokio::task::spawn_blocking(...).await;`
/// pattern — meant a panic inside the blocking task (try_lock poison in
/// `with_file_lock`, a serde regression, an `unwrap` in `write_atomic`) was
/// invisible to operators and silently dropped telemetry. Panics are logged
/// at `error`; cancellations at `warn`.
fn log_join_err(ctx: &'static str, err: tokio::task::JoinError) {
    if err.is_panic() {
        tracing::error!(error = %err, ctx, "spawn_blocking task panicked; telemetry dropped");
    } else {
        tracing::warn!(error = %err, ctx, "spawn_blocking task cancelled");
    }
}

/// Run synchronous filesystem work (recursive `SKILL.md` discovery, config
/// load, `.usage.json` sidecar reads) on Tokio's blocking pool.
///
/// These are reached from async RPC handlers (`skills.status`,
/// `extensions.installed`, `extensions.catalog` via
/// `hub::reconcile::collect_installed`); running them inline would pin a
/// runtime worker for the whole cold scan even when the caller is a spawned
/// task (Task #56, D1). Only owned inputs cross into the closure — no
/// `SkillSystem` lock or state is held or moved into the blocking thread.
///
/// A panic inside `f` is re-raised on the caller (unchanged semantics vs the
/// old inline call, and it keeps the `assert_not_real_claude_home` test
/// tripwire loud). Cancellation (runtime shutdown) is logged and yields
/// `None`; callers keep their previous state in that case.
pub(crate) async fn run_blocking_fs<T, F>(ctx: &'static str, f: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(v) => Some(v),
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(e) => {
            log_join_err(ctx, e);
            None
        }
    }
}

/// Append each `published` plugin dir to `roots` unless an already-present
/// root (base dirs first, then earlier published dirs) is `equiv` to it.
///
/// Filesystem-identity dedup, not literal spelling: a published plugin dir
/// reached through a symlinked $HOME is the same root the base list may
/// already carry under another spelling. The first match wins, so base order,
/// then publication order, is the priority order. Pure over owned inputs.
fn merge_published_roots<E>(
    mut roots: Vec<PathBuf>,
    published: Vec<PathBuf>,
    equiv: E,
) -> Vec<PathBuf>
where
    E: Fn(&Path, &Path) -> bool,
{
    for dir in published {
        if !roots.iter().any(|r| equiv(r, &dir)) {
            roots.push(dir);
        }
    }
    roots
}

/// [`merge_published_roots`] with `equiv` run on the blocking pool.
///
/// The production `equiv` (`paths::equivalent`) canonicalises both sides, i.e.
/// two filesystem syscalls per root pair, so it must not run on a runtime
/// worker. No published dirs (the common case) means no hop at all.
///
/// Cancellation (runtime shutdown) must not drop plugin roots: the fallback
/// merges the same owned inputs with a LITERAL `==` comparison, which is
/// cheap and does no I/O. Worst case a plugin dir reached through a second
/// spelling of a base dir appears twice for that one shutdown-time call; no
/// root is lost. A panic inside `equiv` is re-raised on the caller
/// (`run_blocking_fs`).
async fn merge_published_roots_off_loop<E>(
    base: Vec<PathBuf>,
    published: Vec<PathBuf>,
    equiv: E,
) -> Vec<PathBuf>
where
    E: Fn(&Path, &Path) -> bool + Send + 'static,
{
    if published.is_empty() {
        return base;
    }
    let (base_fallback, published_fallback) = (base.clone(), published.clone());
    match run_blocking_fs("SkillSystem::scan_roots", move || {
        merge_published_roots(base, published, equiv)
    })
    .await
    {
        Some(roots) => roots,
        None => merge_published_roots(base_fallback, published_fallback, |a, b| a == b),
    }
}

impl SkillSystem {
    /// Create a new, empty skill system.
    #[must_use]
    pub fn new() -> Self {
        // `ALEPH_HOME`-aware: skills.toml is Aleph state, and `skill_install`
        // / `self_manage` address it through the same resolver.
        let data_dir = crate::utils::paths::get_config_dir()
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "cannot resolve Aleph config dir; falling back to current directory for skill data");
                PathBuf::from(".aleph")
            })
            .join("data");
        let config_path = data_dir.join("skills.toml");
        let config = SkillsConfig::load(&config_path);

        Self {
            inner: Arc::new(Inner {
                registry: RwLock::new(SkillRegistry::new()),
                snapshot: RwLock::new(SkillSnapshot::empty()),
                skill_dirs: RwLock::new(Vec::new()),
                version_counter: RwLock::new(0),
                eligibility: EligibilityService::new(),
                config: RwLock::new(config),
                config_path,
                cached_config_value: RwLock::new(None),
                rescan_ticket: AtomicU64::new(0),
                rescan_published: AtomicU64::new(0),
            }),
        }
    }

    /// Register the BASE skill directories and rescan.
    ///
    /// `dirs` is the base set only — `~/.aleph/skills`, a project's
    /// `.aleph/skills` / `.claude/skills`, whatever an RPC registers. Plugin
    /// skill dirs are NOT passed here: every scan reads them from the list
    /// `extension::projection` publishes (`utils::paths::plugin_skill_dirs`),
    /// see `Self::scan_roots`. Each directory is scanned for SKILL.md files,
    /// the source is guessed from the path, and a snapshot is built.
    ///
    /// **Merge semantics, not replace.** Under startup contention
    /// (`ExtensionManager` and a gateway RPC race calling `init` with
    /// disjoint dir sets) the previous wholesale replacement let the second
    /// writer silently drop the first's skill directories — the next rebuild
    /// would then miss those skills entirely. Widening the set instead of
    /// replacing it preserves every caller's contributions. That is also why
    /// plugin dirs must not enter this set: nothing ever removes a dir from
    /// it, so a disabled plugin's `<root>/skills` would be rescanned for the
    /// life of the process (D-5). `ensure_dir_registered` is the idempotent
    /// single-dir variant.
    ///
    /// The merge dedups only against the dirs already held — `existing` is
    /// snapshotted before the loop — so a caller that passes the same dir
    /// twice in ONE `dirs` batch gets it twice. Callers that union several
    /// sources dedup their own batch.
    pub async fn init(&self, dirs: Vec<PathBuf>) {
        {
            let mut skill_dirs = self.inner.skill_dirs.write().await;
            let existing: std::collections::HashSet<PathBuf> = skill_dirs.iter().cloned().collect();
            for d in dirs {
                if !existing.contains(&d) {
                    skill_dirs.push(d);
                }
            }
        }
        // Cancellation is already logged by `run_blocking_fs`; `init` keeps
        // its fire-and-forget contract.
        let _ = self.rescan_dirs().await;
    }

    /// Reload a single skill file into the registry and rebuild the snapshot.
    pub async fn reload_file(&self, path: impl AsRef<Path>) -> Result<(), SkillParseError> {
        let path = path.as_ref();
        if let Some(turn) = provider::current_turn() {
            turn.provider.invalidate(provider::SkillCatalogChange::All);
            let catalog = turn
                .explicit_catalog()
                .await
                .map_err(|error| SkillParseError::Io(std::io::Error::other(error)))?;
            let found = catalog.entries.iter().any(|entry| {
                turn.context
                    .manifest_path(entry)
                    .is_some_and(|current| crate::utils::paths::equivalent(&current, path))
            });
            return if found {
                Ok(())
            } else {
                Err(SkillParseError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Updated manifest was not published by the Skills provider",
                )))
            };
        }
        let source = guess_source(path);
        let manifest = parse_skill_file(path, source)?;

        let mut registry = self.inner.registry.write().await;
        registry.replace(manifest);
        drop(registry);

        self.rebuild_snapshot().await;

        Ok(())
    }

    /// Ensure `dir` participates in directory rescans (idempotent).
    ///
    /// Used by the authoring path so a freshly created `~/.aleph/skills/`
    /// is picked up by subsequent `rebuild()` calls even when it did not
    /// exist at `init()` time. Base dirs only, like `init`.
    pub async fn ensure_dir_registered(&self, dir: PathBuf) {
        if provider::current_turn().is_some() {
            return;
        }
        let mut dirs = self.inner.skill_dirs.write().await;
        if !dirs.iter().any(|d| d == &dir) {
            dirs.push(dir);
        }
    }

    /// The roots one scan or sidecar walk covers: the base dirs `init` /
    /// `ensure_dir_registered` accumulated, then the plugin skill dirs
    /// CURRENTLY published by `extension::projection`. Base first, deduped,
    /// so the priority and first-occurrence rules are unchanged.
    ///
    /// The plugin half is read at use time and never stored:
    /// `publish_plugin_skill_dirs` is replace-semantics (refreshed at every
    /// lifecycle transition), so a plugin that stopped being active is simply
    /// absent from the next read. Storing it in `skill_dirs` would subject it
    /// to the base set's merge semantics, under which nothing is ever removed
    /// — a disabled plugin's skills stayed indexed until restart (D-5).
    /// Every reader of `skill_dirs` goes through here, so the usage sidecars
    /// (`record_use` / `set_pinned` / `full_status`) see an active plugin's
    /// skills exactly as the scan does.
    async fn scan_roots(&self) -> Vec<PathBuf> {
        // Clone both inputs first: the `skill_dirs` read guard is released at
        // the end of this statement, so no lock is held across the blocking
        // hop below.
        let base = self.inner.skill_dirs.read().await.clone();
        let published: Vec<PathBuf> = crate::utils::paths::plugin_skill_dirs()
            .into_iter()
            .filter(|publication| !publication.exact_file || publication.selected_file_is_current())
            .map(|p| p.dir)
            .collect();
        merge_published_roots_off_loop(base, published, crate::utils::paths::equivalent).await
    }

    /// Resolve file-backed skill roots to the directories holding their usage sidecars.
    async fn usage_roots(&self) -> Vec<PathBuf> {
        let roots = self.scan_roots().await;
        run_blocking_fs("SkillSystem::usage_roots", move || {
            let mut seen = std::collections::HashSet::new();
            roots
                .into_iter()
                .filter_map(|root| {
                    if root.is_file() {
                        usage::sidecar_dir_for_manifest(&root).map(Path::to_path_buf)
                    } else {
                        Some(root)
                    }
                })
                .filter(|root| seen.insert(root.clone()))
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    /// Get a clone of the current snapshot.
    pub async fn current_snapshot(&self) -> SkillSnapshot {
        self.inner.snapshot.read().await.clone()
    }

    /// Get a skill manifest by ID.
    pub async fn get_skill(&self, id: &SkillId) -> Option<SkillManifest> {
        if let Some(turn) = provider::current_turn() {
            let entry = turn.find_entry(id).await.ok()??;
            return turn
                .provider
                .read(&turn.context, &entry)
                .await
                .ok()
                .map(|document| document.manifest);
        }
        self.inner.registry.read().await.get(id).cloned()
    }

    /// List all registered skill manifests.
    pub async fn list_skills(&self) -> Vec<SkillManifest> {
        self.inner
            .registry
            .read()
            .await
            .list_all()
            .into_iter()
            .cloned()
            .collect()
    }

    /// Whether the skill's primary API-key env var is present in the process
    /// environment.
    ///
    /// Mirrors the `required_env` source-of-truth used by
    /// [`crate::skill::eligibility::EligibilityService`] (which checks
    /// `std::env::var`), so the status surface stays consistent with
    /// eligibility instead of always reporting "key missing". Skills with no
    /// `primary_env` declared have no key to set and return `false` (the
    /// status builder only consults this flag when `primary_env` is `Some`).
    fn api_key_present(manifest: &SkillManifest) -> bool {
        manifest
            .primary_env()
            .is_some_and(|env| std::env::var(env).is_ok())
    }

    /// Load the main config and cache it for transient-failure fallback.
    ///
    /// On success the result is stored in `Inner::cached_config_value` so the
    /// next caller can reuse it without re-reading + re-parsing + (on first
    /// invocation) re-saving the config file. On any error the cached value
    /// is returned unchanged; an empty object is the initial fallback so a
    /// `SkillSystem` whose first call observes a broken config still matches
    /// the old "empty on failure" behaviour rather than panicking or returning
    /// inconsistent data on subsequent calls.
    async fn load_or_cached_config_value(&self) -> serde_json::Value {
        // `Config::load` is synchronous file I/O + TOML parse: blocking pool.
        let loaded = run_blocking_fs("SkillSystem::load_or_cached_config_value", || {
            match crate::config::Config::load() {
                Ok(c) => serde_json::to_value(&c)
                    .map_err(|e| format!("config serialization failed: {e}")),
                Err(e) => Err(format!("config load failed: {e}")),
            }
        })
        .await;
        match loaded {
            Some(Ok(v)) => {
                let mut cache = self.inner.cached_config_value.write().await;
                *cache = Some(v.clone());
                v
            }
            Some(Err(e)) => {
                tracing::warn!(error = %e, "skill snapshot: config unavailable; using cached value");
                self.cached_or_empty().await
            }
            None => self.cached_or_empty().await,
        }
    }

    async fn cached_or_empty(&self) -> serde_json::Value {
        self.inner
            .cached_config_value
            .read()
            .await
            .clone()
            .unwrap_or_else(|| serde_json::json!({}))
    }

    /// Test-only helper: seed pre-built manifests straight into the registry.
    ///
    /// Production plugin/markdown skills are NOT registered this way — they flow
    /// through the dir-based path (`extension::projection` ->
    /// `skill_system.init` base dirs + `publish_plugin_skill_dirs`, both read
    /// by `scan_roots`), which `rescan_dirs` rebuilds from scratch (and
    /// would therefore wipe any manifest inserted here). This helper exists only
    /// to seed unit tests that exercise `full_status` / `remove_skill`
    /// without touching the filesystem; it is compiled out of production builds.
    #[cfg(test)]
    pub(crate) async fn insert_manifests_for_test(&self, manifests: Vec<SkillManifest>) {
        let mut registry = self.inner.registry.write().await;
        for m in manifests {
            registry.register(m);
        }
        drop(registry);

        self.rebuild_snapshot().await;
    }

    /// Build full status entries for all skills, incorporating user config.
    ///
    /// Also merges per-skill activity telemetry from every registered
    /// `<skills_dir>/.usage.json` sidecar so consumers (Panel UI / LLM /
    /// CLI) can see usage counts and lifecycle state at a glance.
    pub async fn full_status(&self) -> Vec<SkillStatusEntry> {
        let config_value = self.load_or_cached_config_value().await;
        // Sidecar reads run on the blocking pool; do them before taking the
        // registry/config read locks so those are not held across that await.
        let usage_index = self.collect_usage_snapshot().await;
        let registry = self.inner.registry.read().await;
        let config = self.inner.config.read().await;

        let mut entries: Vec<SkillStatusEntry> = registry
            .list_all()
            .into_iter()
            .map(|manifest| {
                let eligibility = self.inner.eligibility.evaluate(manifest, &config_value);
                let entry_config = config.get_entry(manifest.id());
                let api_key_set = Self::api_key_present(manifest);
                let usage = usage_index.get(manifest.id().as_str()).cloned();
                SkillStatusEntry::build(manifest, &eligibility, entry_config, api_key_set, usage)
            })
            .collect();
        entries.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        entries
    }

    /// Read every registered skill dir's `.usage.json` and merge into a
    /// single `id → UsageStats` map. Later dirs overwrite earlier on the
    /// rare same-id collision (the registry would normally have already
    /// deduped at load time).
    async fn collect_usage_snapshot(&self) -> std::collections::HashMap<String, UsageStats> {
        let dirs = self.usage_roots().await;
        run_blocking_fs("SkillSystem::collect_usage_snapshot", move || {
            let mut merged: std::collections::HashMap<String, UsageStats> = Default::default();
            for dir in &dirs {
                let store = UsageStore::new(dir);
                for (id, stats) in store.snapshot() {
                    merged.insert(id, stats);
                }
            }
            merged
        })
        .await
        .unwrap_or_default()
    }

    /// Find the registered skills dir that owns this skill id.
    ///
    /// Prefers a dir with the flat `<dir>/<id>/SKILL.md` layout; falls back
    /// to any dir whose `.usage.json` sidecar already tracks the id (nested
    /// plugin layouts). Returns `None` when no registered dir knows the
    /// skill.
    ///
    /// The id is canonicalised by [`manifest::parse_skill_content`] — only
    /// ASCII alphanumerics, `.`, and `_` survive the strict-charset
    /// transform, and the empty / `.` / `..` cases are rejected at
    /// registration time — so no defensive traversal check is needed here.
    async fn owning_dir(&self, id: &SkillId) -> Option<PathBuf> {
        if let Some(turn) = provider::current_turn() {
            let entry = turn.find_entry(id).await.ok()??;
            return turn
                .context
                .manifest_path(&entry)
                .as_deref()
                .and_then(usage::sidecar_dir_for_manifest)
                .map(Path::to_path_buf);
        }
        let id_str = id.as_str();
        let dirs = self.usage_roots().await;
        let owned_id = id_str.to_string();
        match tokio::task::spawn_blocking(move || {
            for dir in &dirs {
                if dir.join(&owned_id).join("SKILL.md").exists() {
                    return Some(dir.clone());
                }
            }
            for dir in &dirs {
                if UsageStore::new(dir).get(&owned_id).is_some() {
                    return Some(dir.clone());
                }
            }
            None
        })
        .await
        {
            Ok(opt) => opt,
            Err(e) => {
                log_join_err("owning_dir", e);
                None
            }
        }
    }

    /// Find the on-disk directory whose `SKILL.md` parses to `id`, without
    /// assuming the directory basename equals the derived id. The flat layout
    /// stores skills under `<root>/<install-slug>/SKILL.md` while the id comes
    /// from the `name:` frontmatter, so the two can differ. Scans only the
    /// immediate subdirectories of each registered root.
    ///
    /// The id is canonicalised by [`manifest::parse_skill_content`] — no
    /// defensive traversal check is needed.
    async fn skill_dir_for_id(&self, id: &SkillId) -> Option<PathBuf> {
        let id_str = id.as_str();
        let dirs = self.scan_roots().await;
        let owned_id = id_str.to_string();
        match tokio::task::spawn_blocking(move || {
            for root in &dirs {
                let entries = match std::fs::read_dir(root) {
                    Ok(e) => e,
                    Err(_) => continue,
                };
                for entry in entries.flatten() {
                    let sub = entry.path();
                    if !sub.is_dir() {
                        continue;
                    }
                    let md = sub.join("SKILL.md");
                    if !md.exists() {
                        continue;
                    }
                    if let Ok(m) = parse_skill_file(&md, guess_source(&sub)) {
                        if m.id().as_str() == owned_id {
                            return Some(sub);
                        }
                    }
                }
            }
            None
        })
        .await
        {
            Ok(opt) => opt,
            Err(e) => {
                log_join_err("skill_dir_for_id", e);
                None
            }
        }
    }

    /// Locate the on-disk `SKILL.md` for a skill in the flat
    /// `<skills_dir>/<id>/SKILL.md` layout. Returns `None` for nested
    /// (plugin) layouts.
    pub async fn locate_skill_file(&self, id: &SkillId) -> Option<PathBuf> {
        if let Some(turn) = provider::current_turn() {
            let entry = turn.find_entry(id).await.ok()??;
            turn.provider.read(&turn.context, &entry).await.ok()?;
            return turn.context.manifest_path(&entry);
        }
        let dir = self.owning_dir(id).await?;
        let candidate = dir.join(id.as_str()).join("SKILL.md");
        candidate.exists().then_some(candidate)
    }

    /// Per-skill activity telemetry from the owning dir's `.usage.json`.
    pub async fn usage_for(&self, id: &SkillId) -> Option<UsageStats> {
        let dir = self.owning_dir(id).await?;
        UsageStore::new(dir).get(id.as_str())
    }

    /// Pin or unpin a skill. Pinned skills are exempt from lifecycle
    /// auto-transitions (see `memory::dreaming::stages::SkillLifecycleStage`)
    /// and refuse `delete` until unpinned. Best-effort no-op when the skill
    /// cannot be located.
    pub async fn set_pinned(&self, id: &SkillId, pinned: bool) {
        if let Some(dir) = self.owning_dir(id).await {
            UsageStore::new(dir).set_pinned(id.as_str(), pinned);
        }
    }

    /// Set the lifecycle state of a skill (`active` / `stale` / `archived`).
    ///
    /// Archived skills stay in the registry and status surfaces but are
    /// excluded from the injected `<available_skills>` prompt index, so the
    /// snapshot is rebuilt after the flip.
    pub async fn set_skill_state(&self, id: &SkillId, state: SkillState) {
        if let Some(dir) = self.owning_dir(id).await {
            UsageStore::new(dir).set_state(id.as_str(), state);
            if let Some(turn) = provider::current_turn() {
                turn.provider.invalidate(provider::SkillCatalogChange::All);
            } else {
                self.rebuild_snapshot().await;
            }
        }
    }

    /// Record that a skill was actually used, for callers that hold only the
    /// id (the `/<skill>` slash path). Resolves the owning dir, then defers to
    /// [`usage::record_use_in_dir`] — the single definition of what a use is.
    ///
    /// Best-effort: silently no-ops when no registered dir owns the id, which
    /// is the correct answer for plugin *commands* (registered as pseudo-skills
    /// under a `plugin:command` id with no `SKILL.md` of their own).
    pub async fn record_use(&self, id: &SkillId) {
        if let Some(dir) = self.owning_dir(id).await {
            let owned = id.as_str().to_string();
            match tokio::task::spawn_blocking(move || {
                usage::record_use_in_dir(dir, &owned);
            })
            .await
            {
                Ok(()) => {}
                Err(e) => log_join_err("record_use", e),
            }
        }
    }

    /// Record an LLM-driven mutation to a skill (install / enable / scope
    /// change). Bumps `patch_count` on the sidecar belonging to whichever
    /// registered dir owns this skill's `SKILL.md`. Best-effort — silently
    /// no-ops if the skill cannot be located on disk.
    pub async fn record_patch(&self, id: &SkillId) {
        if let Some(dir) = self.owning_dir(id).await {
            UsageStore::new(dir).record_patch(id.as_str());
        }
    }

    /// Update a skill's configuration and persist to disk.
    pub async fn update_config(
        &self,
        id: &SkillId,
        update: SkillConfigUpdate,
    ) -> Result<(), std::io::Error> {
        self.persist_settings(id, [update]).await?;
        if let Some(turn) = provider::current_turn() {
            turn.provider.invalidate(provider::SkillCatalogChange::All);
        } else {
            self.rebuild_snapshot().await;
        }
        Ok(())
    }

    async fn persist_settings(
        &self,
        id: &SkillId,
        updates: impl IntoIterator<Item = SkillConfigUpdate>,
    ) -> Result<(), std::io::Error> {
        let mut config = self.inner.config.write().await;
        let mut next = config.clone();
        for update in updates {
            next.apply_update(id, update);
        }
        next.save(&self.inner.config_path)?;
        *config = next;
        Ok(())
    }

    /// Install a dependency for a skill.
    ///
    /// Returns `Result<InstallSuccess, SkillInstallError>` (see
    /// [`installer`]). The previous API returned a custom
    /// `InstallResult { success: bool, ... }` struct whose `success: false`
    /// branch was indistinguishable from success by callers that pattern
    /// matched on `Result`; this version forces the call site to handle
    /// errors via `?` and exposes the stdout/stderr/exit_code only on the
    /// success branch.
    pub async fn install_dependency(
        &self,
        id: &SkillId,
        spec_id: Option<&str>,
    ) -> Result<InstallSuccess, SkillInstallError> {
        if let Some(turn) = provider::current_turn() {
            let entry = turn
                .find_entry(id)
                .await
                .map_err(std::io::Error::other)?
                .ok_or_else(|| SkillInstallError::SkillNotFound(id.as_str().to_string()))?;
            let document = turn
                .provider
                .read(&turn.context, &entry)
                .await
                .map_err(std::io::Error::other)?;
            let result = self
                .execute_install(id, document.manifest.install_specs(), spec_id)
                .await;
            turn.provider.invalidate(provider::SkillCatalogChange::All);
            return result;
        }
        let install_specs = {
            let registry = self.inner.registry.read().await;
            match registry.get(id) {
                Some(m) => m.install_specs().to_vec(),
                None => {
                    return Err(SkillInstallError::SkillNotFound(id.as_str().to_string()));
                }
            }
        };

        let result = self.execute_install(id, &install_specs, spec_id).await?;
        self.rebuild_snapshot().await;
        Ok(result)
    }

    async fn execute_install(
        &self,
        id: &SkillId,
        install_specs: &[crate::domain::skill::InstallSpec],
        spec_id: Option<&str>,
    ) -> Result<InstallSuccess, SkillInstallError> {
        let prefs = self.inner.config.read().await.install_preferences.clone();
        let spec = if let Some(spec_id) = spec_id {
            install_specs.iter().find(|spec| spec.id == spec_id)
        } else {
            select_best_install(install_specs, &prefs)
        }
        .ok_or_else(|| SkillInstallError::NoMatchingSpec(id.as_str().to_string()))?;
        InstallExecutor::run(spec, &prefs).await
    }

    /// Remove a skill from the registry. Bundled skills cannot be removed.
    /// On successful removal, also drops the skill's row from every
    /// registered `.usage.json` so the sidecar does not accumulate orphan
    /// telemetry over time. `forget` is idempotent so a missing row is
    /// silently ignored.
    ///
    /// For Global / Workspace skills in the flat `<dir>/<id>/SKILL.md`
    /// layout the backing directory is also deleted — without this, the
    /// next directory rescan would resurrect a skill the user removed.
    pub async fn remove_skill(&self, id: &SkillId) -> Result<bool, std::io::Error> {
        if let Some(turn) = provider::current_turn() {
            return match management::Management::scoped(&turn.provider, turn.context)
                .remove(id.as_str())
                .await
            {
                Ok(()) => Ok(true),
                Err(management::ManagementError::Missing(_)) => Ok(false),
                Err(error) => Err(std::io::Error::other(error)),
            };
        }
        let mut registry = self.inner.registry.write().await;
        let mut deletable_on_disk = false;
        if let Some(m) = registry.get(id) {
            if matches!(m.source(), SkillSource::Bundled) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Cannot remove bundled skills",
                ));
            }
            deletable_on_disk = matches!(m.source(), SkillSource::Global | SkillSource::Workspace);
        }
        let removed = registry.remove(id);
        drop(registry);
        if removed {
            if deletable_on_disk {
                // Resolve the backing directory by matching the parsed id, not by
                // assuming `dirname == id` — otherwise a skill whose install-slug
                // directory differs from its frontmatter-derived id survives on
                // disk and the next rescan resurrects it.
                if let Some(skill_dir) = self.skill_dir_for_id(id).await {
                    if let Err(e) = std::fs::remove_dir_all(&skill_dir) {
                        tracing::warn!(
                            skill_id = %id.as_str(),
                            path = %skill_dir.display(),
                            error = %e,
                            "remove_skill: failed to delete skill directory"
                        );
                    }
                }
            }
            let dirs = self.usage_roots().await;
            for dir in &dirs {
                UsageStore::new(dir).forget(id.as_str());
                // Paired with the .usage.json cleanup above: `.cooccur.json`
                // is the second sidecar that records the same recent
                // activity. Without this, the dream pipeline's
                // `cluster_chains` would keep proposing workflows that
                // include the just-deleted skill for up to MAX_ENTRIES
                // records (see cooccurrence.rs:75-85 for the invariant).
                CoOccurrenceLog::new(dir).forget(id.as_str());
            }
            self.rebuild_snapshot().await;
        }
        Ok(removed)
    }

    // --- Private helpers ---

    /// Scan every root (`scan_roots`: the registered base dirs, then the
    /// currently published plugin dirs), atomically replace the registry, and
    /// rebuild the snapshot.
    ///
    /// `pub(crate)` so `super::shared::ensure_shared_skill_system_initialized`
    /// can widen the base set with `ensure_dir_registered` and rescan without
    /// going through `init`.
    ///
    /// **Ordering.** Concurrent rescans are fenced by a generation ticket
    /// taken before the root set is read: the registry is only replaced if no
    /// newer rescan has already published, so a slow older scan finishing
    /// last cannot clobber a newer registry. Because the base dir set only
    /// grows and every widening caller rescans afterwards, the highest ticket
    /// always reads a root set that contains every dir registered before it
    /// ticketed; a later registration takes a later ticket. A superseded scan
    /// is dropped without rebuilding the snapshot (the newer one does). No
    /// async lock is held across the blocking scan.
    ///
    /// Returns `false` only if the blocking scan was cancelled (runtime
    /// shutdown); the registry is then left untouched. `true` means the scan
    /// completed and was either published or superseded by a newer one.
    pub(crate) async fn rescan_dirs(&self) -> bool {
        let ticket = self.inner.rescan_ticket.fetch_add(1, Ordering::AcqRel) + 1;
        let dirs = self.scan_roots().await;

        // Build a fresh registry so we can swap atomically — never expose an empty registry.
        // The recursive scan is synchronous std::fs work: it runs on the
        // blocking pool (see `run_blocking_fs`), touching only the owned
        // `dirs` list; the registry swap below stays on the async side.
        let scanned = run_blocking_fs("SkillSystem::rescan_dirs", move || {
            let mut new_registry = SkillRegistry::new();
            for dir in &dirs {
                // A real Claude root registered by ANY earlier test is rescanned
                // by every later one (the set only grows), so the tripwire sits on
                // the read as well as on the registrations.
                #[cfg(test)]
                crate::utils::paths::assert_not_real_claude_home(dir, "SkillSystem::rescan_dirs");
                if dir.exists() {
                    let source = guess_source(dir);
                    let manifests = if dir.is_file() {
                        parse_skill_file(dir, source).into_iter().collect()
                    } else {
                        scan_directory(dir, source)
                    };
                    new_registry.register_all(manifests);
                }
            }
            new_registry
        })
        .await;
        // Cancelled (runtime shutdown): keep the previous registry untouched.
        let Some(new_registry) = scanned else {
            return false;
        };

        let mut registry = self.inner.registry.write().await;
        if !publish_if_newer(&self.inner.rescan_published, ticket) {
            // A newer rescan already published (and rebuilds the snapshot).
            return true;
        }
        *registry = new_registry;
        drop(registry);

        self.rebuild_snapshot().await;
        true
    }

    /// Increment the version counter and build a new snapshot.
    async fn rebuild_snapshot(&self) {
        let mut version = self.inner.version_counter.write().await;
        *version += 1;
        let current_version = *version;
        drop(version);

        // Cached-load — see `load_or_cached_config_value`. Falls back to the
        // last successful value on a transient I/O error so a single bad
        // rebuild does not change the eligibility verdict.
        let config_value = self.load_or_cached_config_value().await;

        // Snapshot the user's per-skill overrides (enable/disable, scope) and the
        // configured prompt budget so the rebuilt snapshot reflects them in
        // eligibility, prompt injection, and the budget carried to the layer.
        // Read under a single short-lived lock to avoid holding config +
        // registry locks simultaneously.
        let (skill_entries, prompt_budget) = {
            let cfg = self.inner.config.read().await;
            (cfg.entries.clone(), cfg.prompt_budget)
        };

        // Archived skills (LLM-curated via `skill_manage` or future dreaming
        // stages) stay listed in status surfaces but must not occupy prompt
        // budget — collect their ids so the snapshot can exclude them from
        // the injected index.
        let archived: std::collections::HashSet<String> = self
            .collect_usage_snapshot()
            .await
            .into_iter()
            .filter(|(_, stats)| stats.state == SkillState::Archived)
            .map(|(id, _)| id)
            .collect();

        let registry = self.inner.registry.read().await;
        let new_snapshot = SkillSnapshot::build(
            &registry,
            &self.inner.eligibility,
            current_version,
            &config_value,
            &skill_entries,
            &archived,
            prompt_budget,
        );
        drop(registry);

        let mut snapshot = self.inner.snapshot.write().await;
        *snapshot = new_snapshot;
        drop(snapshot);
    }
}

impl Default for SkillSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for SkillSystem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkillSystem")
            .field("arc_strong_count", &Arc::strong_count(&self.inner))
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Free functions
// ---------------------------------------------------------------------------

/// Scan a directory for SKILL.md files and parse them.
///
/// Non-parseable files are silently skipped.
fn scan_directory(dir: &Path, source: SkillSource) -> Vec<SkillManifest> {
    let mut manifests = Vec::new();

    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return manifests,
    };

    for entry in entries.flatten() {
        let path = entry.path();

        if let Ok(file_type) = entry.file_type() {
            if file_type.is_symlink() {
                // Layer-1 dedup by design: every known root is scanned at its
                // real location, so a symlink's target is discovered there
                // exactly once; following the link would only register the
                // same skill twice. A link pointing outside every known root
                // stays invisible (documented security boundary) — say so,
                // or "why didn't my skill load" is undebuggable.
                tracing::debug!(
                    "skipping symlinked skill entry {:?}; its target root is scanned at its real location",
                    path
                );
                continue;
            }
        }

        if path.is_file() && is_skill_file(&path) {
            match parse_skill_file(&path, source.clone()) {
                Ok(manifest) => manifests.push(manifest),
                Err(e) => {
                    tracing::warn!("failed to parse skill file {:?}: {}", path, e);
                }
            }
        }

        // Recurse into subdirectories (skip symlinks to avoid infinite loops)
        if let Ok(file_type) = entry.file_type() {
            if file_type.is_dir() && !file_type.is_symlink() {
                let sub = scan_directory(&path, source.clone());
                manifests.extend(sub);
            }
        }
    }

    manifests
}

/// Check if a file looks like a SKILL.md file.
fn is_skill_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"))
}

/// Return the standard skill directories used when no project context is available.
///
/// Scans the canonical user-level locations:
/// - `~/.aleph/skills/` — Aleph native global skills
/// - `~/.agents/skills/` — shared cross-tool convention
/// - `~/.claude/skills/` — Claude Code compatibility
///
/// Order encodes the same-id tie rule (`SkillRegistry::register` keeps the
/// first-registered manifest on a same-priority clash): `.agents` — the
/// shared convention's canonical install location — precedes `.claude`,
/// which typically holds a copy or symlink of the same skill.
/// Only directories that actually exist are returned.
#[must_use]
pub fn default_skill_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    if let Ok(aleph_skills) = crate::utils::paths::get_skills_dir() {
        if aleph_skills.exists() {
            dirs.push(aleph_skills);
        }
    }

    if let Ok(home) = crate::utils::paths::get_home_dir() {
        let agents_skills = home.join(".agents").join("skills");
        if agents_skills.exists() {
            dirs.push(agents_skills);
        }
        let claude_skills = home.join(".claude").join("skills");
        #[cfg(test)]
        crate::utils::paths::assert_not_real_claude_home(&claude_skills, "default_skill_dirs");
        if claude_skills.exists() {
            dirs.push(claude_skills);
        }
    }

    dirs
}

/// The owner of a skill under a PUBLISHED plugin skill dir — the primary
/// derivation of "which plugin owns this skill".
///
/// `extension::projection` publishes every active plugin's `<root>/skills`
/// together with the plugin's REGISTRY id (`PublishedPluginSkillDir`), copied
/// from the same `PluginRecord` as its `ScopeKey`. Among the published dirs
/// that are an ancestor of (or equal to) `path`, the longest wins. Both
/// spellings are compared — the literal `starts_with` first, then both sides
/// canonicalised. `SkillSystem::scan_roots` and `get_all_skills_dirs` both
/// hand out the published dirs verbatim (the published list is their one
/// plugin source), so the literal comparison is the common case. The
/// canonical branch fires for a caller that arrives with a path of its own
/// rather than one derived from the published list: today that is
/// [`SkillSystem::reload_file`], which classifies the exact `SKILL.md` path
/// its caller wrote (`builtin_tools::skill_manage` — an authoring root
/// resolved through `ALEPH_HOME` / the project dir, so `/var` vs
/// `/private/var` or a literal `$HOME` vs a canonicalised root are both
/// reachable). `None` = no published dir covers `path`.
fn published_skill_owner(path: &Path) -> Option<crate::utils::paths::PublishedPluginSkillDir> {
    let published = crate::utils::paths::plugin_skill_dirs();
    if published.is_empty() {
        return None;
    }
    let matches = |path: &Path, root: &Path, exact_file: bool| {
        if exact_file {
            path == root
        } else {
            path.starts_with(root)
        }
    };
    let longest_covering =
        |covers: &dyn Fn(&crate::utils::paths::PublishedPluginSkillDir) -> bool| {
            published
                .iter()
                .filter(|entry| {
                    covers(entry) && (!entry.exact_file || entry.selected_file_is_current())
                })
                .max_by_key(|entry| (entry.dir.components().count(), entry.exact_file))
                .cloned()
        };
    longest_covering(&|entry| matches(path, &entry.dir, entry.exact_file)).or_else(|| {
        let canonical = crate::extension::visibility::canonical_root(path);
        longest_covering(&|entry| {
            let root = crate::extension::visibility::canonical_root(&entry.dir);
            matches(&canonical, &root, entry.exact_file)
        })
    })
}

fn plugin_id_from_published_dirs(path: &Path) -> Option<String> {
    published_skill_owner(path).map(|entry| entry.runtime_key())
}

/// FALLBACK owner for a plugin skill path that no published dir covers:
/// the directory component immediately before `skills/`.
///
/// Plugin skills live at `<…>/plugins/<dir>/skills/<skill>/SKILL.md`, and
/// bundled ones nest a marketplace layer
/// (`<…>/plugins/cache/<market>/<dir>/skills/…`). Rather than assume the
/// component right after `plugins`, take the component immediately *before* the
/// `skills` segment — robust to both layouts. Returns `None` for non-plugin
/// paths (no `plugins` ancestor before a `skills` segment).
///
/// The directory name is NOT the registry id (`My_Plugin` registers as
/// `my-plugin`), so this only runs when [`plugin_id_from_published_dirs`]
/// found nothing — a plugin that is not loaded, errored, or not yet
/// republished. Its result is an id the registry may not name, which every
/// visibility face reads as "not visible": that is the correct fail-closed
/// answer for an unloaded plugin's skill. It must stay `Plugin(_)` rather
/// than falling through to `Workspace` / `Global` / `Bundled`, which would be
/// fail-open (unscoped visibility for a skill nobody vouched for).
fn plugin_id_from_path(path: &Path) -> Option<String> {
    let comps: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let mut saw_plugins = false;
    for (i, c) in comps.iter().enumerate() {
        if c == "plugins" || c == "plugins.local" {
            saw_plugins = true;
        } else if c == "skills" && saw_plugins && i >= 1 {
            return comps.get(i - 1).cloned().filter(|id| !id.is_empty());
        }
    }
    None
}

/// Guess the `SkillSource` from a file path.
///
/// - Under a published plugin skill dir (`extension::projection`) →
///   Plugin(`&lt;registry id published with that dir&gt;`)
/// - Under `<…>/plugins/<dir>/skills/` that no published dir covers →
///   Plugin(`&lt;dir&gt;`) — the fail-closed fallback for an unloaded plugin
/// - Under `~/.aleph/skills/` with manifest marking official → Bundled
/// - Under `~/.aleph/skills/` otherwise → Global
/// - Contains a `.aleph/skills` component pair but not under home → Workspace
/// - Contains a `.claude/skills` / `.agents/skills` component pair →
///   Compat(Claude) / Compat(Agents) — the shared compat roots, named so the
///   Panel can group them and the model can see where the words came from
/// - Otherwise → Bundled
pub fn guess_source(path: &Path) -> SkillSource {
    use std::sync::OnceLock;

    // Plugin-bundled skills take precedence: they live under a `plugins/<dir>/
    // skills` tree (never matching the `.aleph/skills` check below) and must be
    // classed `Plugin` so they outrank Global/Bundled in the prompt index and
    // `skill_read` collision resolution. Before this branch every plugin skill
    // fell through to `Bundled`, mis-ranking it as lowest priority. The owner
    // is the registry id published with the covering dir; the path parse is
    // only the fallback for a dir nothing published (see both fns' docs).
    if let Some(plugin_id) =
        plugin_id_from_published_dirs(path).or_else(|| plugin_id_from_path(path))
    {
        return SkillSource::Plugin(crate::domain::skill::PluginId::new(plugin_id));
    }

    // Cache the bundled manifest to avoid re-reading from disk on every call.
    static CACHED_MANIFEST: OnceLock<Option<crate::bundled::manifest::InstallRegistry>> =
        OnceLock::new();

    if let Ok(global_skills) = crate::utils::paths::get_skills_dir() {
        let resolved_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let resolved_global =
            std::fs::canonicalize(&global_skills).unwrap_or_else(|_| global_skills.clone());
        if resolved_path.starts_with(&resolved_global) {
            let manifest = CACHED_MANIFEST
                .get_or_init(|| crate::bundled::manifest::InstallRegistry::load(&global_skills));
            if let Some(manifest) = manifest {
                if let Ok(relative) = resolved_path.strip_prefix(&resolved_global) {
                    if let Some(skill_name) = relative.components().next() {
                        let name = skill_name.as_os_str().to_string_lossy();
                        if manifest.is_official(&name) {
                            return SkillSource::Bundled;
                        }
                    }
                }
            }
            return SkillSource::Global;
        }
    }

    if is_workspace_aleph_skills(path) {
        return SkillSource::Workspace;
    }

    // Compatibility roots (.claude/skills, .agents/skills), user- or
    // project-level; anything else (or plugin skills) stays Bundled.
    if let Some(root) = compat_root_of(path) {
        return SkillSource::Compat(root);
    }
    SkillSource::Bundled
}

/// The compat root a path sits under: `Some(Claude)` for a
/// `<…>/.claude/skills/…` component pair, `Some(Agents)` for `.agents`.
/// Component-wise like [`is_workspace_aleph_skills`] — a string
/// `contains(".claude/skills")` would never match on Windows.
fn compat_root_of(path: &Path) -> Option<crate::domain::skill::CompatRoot> {
    use crate::domain::skill::CompatRoot;
    let mut prev = None;
    for c in path.components() {
        if let std::path::Component::Normal(s) = c {
            if s == std::ffi::OsStr::new("skills") {
                if prev == Some(std::ffi::OsStr::new(".claude")) {
                    return Some(CompatRoot::Claude);
                } else if prev == Some(std::ffi::OsStr::new(".agents")) {
                    return Some(CompatRoot::Agents);
                }
            }
            prev = Some(s);
        }
    }
    None
}

/// True when `path` sits under a `<…>/.aleph/skills/` component pair — the
/// workspace-level marker.
///
/// Component-wise, NOT a string `contains(".aleph/skills")`: the string form
/// hardcodes the `/` separator and therefore never matches on Windows (where
/// the path renders as `.aleph\skills`), silently misclassifying every
/// workspace skill as `Bundled` — the lowest override priority.
fn is_workspace_aleph_skills(path: &Path) -> bool {
    let mut prev = None;
    for c in path.components() {
        if let std::path::Component::Normal(s) = c {
            if prev == Some(std::ffi::OsStr::new(".aleph")) && s == std::ffi::OsStr::new("skills") {
                return true;
            }
            prev = Some(s);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::skill::SkillSource;

    /// Out-of-order rescan completion: ticket 2 publishes, then the slower
    /// ticket 1 must be rejected; a later ticket 3 still publishes.
    #[test]
    fn rescan_generation_fence_rejects_stale_publication() {
        let published = AtomicU64::new(0);
        assert!(publish_if_newer(&published, 2));
        assert!(!publish_if_newer(&published, 1));
        assert!(!publish_if_newer(&published, 2));
        assert!(publish_if_newer(&published, 3));
        assert_eq!(published.load(Ordering::Acquire), 3);
    }

    #[test]
    fn aleph_home_is_authoritative_for_default_skill_discovery() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let home = temp_dir.path().join("home");
        let aleph_home = temp_dir.path().join("aleph-home");
        let global_aleph = aleph_home.join("skills");
        let legacy_aleph = home.join(".aleph").join("skills");
        let global_agents = home.join(".agents").join("skills");
        let global_claude = home.join(".claude").join("skills");
        std::fs::create_dir_all(&global_aleph).unwrap();
        std::fs::create_dir_all(&legacy_aleph).unwrap();
        std::fs::create_dir_all(&global_agents).unwrap();
        std::fs::create_dir_all(&global_claude).unwrap();

        let dirs = {
            let _env =
                crate::runtimes::post_install::HomeEnvGuards::acquire_and_set(&aleph_home, &home);
            default_skill_dirs()
        };

        assert!(dirs.contains(&global_aleph));
        assert!(dirs.contains(&global_agents));
        assert!(dirs.contains(&global_claude));
        assert!(!dirs.contains(&legacy_aleph));
        // Tie-rule order: the .agents copy is registered (and wins a
        // same-id Bundled tie) before the .claude one.
        let pos = |d: &PathBuf| dirs.iter().position(|x| x == d).unwrap();
        assert!(pos(&global_agents) < pos(&global_claude));
    }

    #[test]
    fn api_key_present_reflects_env() {
        use crate::domain::skill::SkillContent;
        // Unique var name so concurrent tests never collide; removed at end.
        let env_name = "ALEPH_SKILL_APIKEY_TEST_XZ42";

        let mut with_key = SkillManifest::new(
            "test:needs-key",
            "Needs Key",
            "Requires an API key",
            SkillContent::new("content"),
            SkillSource::Bundled,
        );
        with_key.set_primary_env(env_name.to_string());

        // No env var → not set (the previously hardcoded `false` bug case).
        std::env::remove_var(env_name);
        assert!(!SkillSystem::api_key_present(&with_key));

        // Env var present → reported as set.
        std::env::set_var(env_name, "secret");
        assert!(SkillSystem::api_key_present(&with_key));
        std::env::remove_var(env_name);

        // No primary_env declared → no key to set.
        let no_key = SkillManifest::new(
            "test:no-key",
            "No Key",
            "Needs nothing",
            SkillContent::new("content"),
            SkillSource::Bundled,
        );
        assert!(!SkillSystem::api_key_present(&no_key));
    }

    /// D1 (Task #56): the cold-path filesystem work leaves the runtime thread.
    /// On a current-thread runtime the only runtime worker is the test thread,
    /// so a different thread id proves the closure ran on the blocking pool.
    #[tokio::test]
    async fn run_blocking_fs_runs_off_the_runtime_thread() {
        let here = std::thread::current().id();
        let there = run_blocking_fs("test", || std::thread::current().id())
            .await
            .expect("not cancelled");
        assert_ne!(here, there);
    }

    #[tokio::test]
    #[should_panic(expected = "blocking boom")]
    async fn run_blocking_fs_reraises_a_panic_on_the_caller() {
        let _: Option<()> = run_blocking_fs("test", || panic!("blocking boom")).await;
    }

    /// Every synchronous step of the cold skill path is routed through
    /// `run_blocking_fs` (shape 4: assert the effect's route, not that a call
    /// exists somewhere). Source guard over this file and `shared.rs`.
    #[test]
    fn the_cold_skill_path_routes_sync_fs_through_the_blocking_pool() {
        // Production half only, so the needles below cannot match this test.
        fn prod(src: &str) -> &str {
            src.split("mod tests {").next().unwrap()
        }
        let src = prod(include_str!("mod.rs"));
        for site in [
            "rescan_dirs",
            "collect_usage_snapshot",
            "load_or_cached_config_value",
            "scan_roots",
        ] {
            let needle = format!("run_blocking_fs(\"SkillSystem::{site}\"");
            assert!(src.contains(&needle), "missing blocking route: {needle}");
        }
        // The root-level recursive scan has exactly one call site (inside the
        // `rescan_dirs` blocking closure); recursion uses `&path`.
        assert_eq!(src.matches("scan_directory(dir, source)").count(), 1);
        let shared = prod(include_str!("shared.rs"));
        // `default_skill_dirs()` and the singleton's first construction are
        // both called INSIDE the one blocking closure, never before it.
        let closure_start = shared
            .find("run_blocking_fs(\"ensure_shared_skill_system_initialized\"")
            .expect("blocking route in shared.rs");
        let before = &shared[..closure_start];
        let after = &shared[closure_start..];
        assert!(!before.contains("shared_skill_system().clone()"));
        assert!(!before.contains("default_skill_dirs()"));
        assert!(after.contains("shared_skill_system().clone()"));
        assert!(after.contains("super::default_skill_dirs()"));
    }

    /// `scan_roots`' canonicalisation dedup runs on the blocking pool, and the
    /// merge keeps its rules: base order first, first match wins, published
    /// dirs also dedup against each other. Injected `equiv` (case-insensitive
    /// string compare): no filesystem, no real home, no global state. On a
    /// current-thread runtime a different thread id proves the blocking pool.
    #[tokio::test]
    async fn merge_published_roots_runs_equiv_off_the_runtime_thread() {
        let here = std::thread::current().id();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_in = std::sync::Arc::clone(&seen);
        let equiv = move |a: &Path, b: &Path| {
            seen_in.lock().unwrap().push(std::thread::current().id());
            a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
        };
        let roots = merge_published_roots_off_loop(
            vec![PathBuf::from("/base/A"), PathBuf::from("/base/b")],
            vec![
                PathBuf::from("/BASE/a"),   // equivalent to base[0]: dropped
                PathBuf::from("/plug/one"), // new
                PathBuf::from("/PLUG/ONE"), // equivalent to the one just added
                PathBuf::from("/plug/two"), // new
            ],
            equiv,
        )
        .await;
        assert_eq!(
            roots,
            vec![
                PathBuf::from("/base/A"),
                PathBuf::from("/base/b"),
                PathBuf::from("/plug/one"),
                PathBuf::from("/plug/two"),
            ]
        );
        let seen = seen.lock().unwrap();
        assert!(!seen.is_empty(), "equiv must have been consulted");
        assert!(
            seen.iter().all(|t| *t != here),
            "equiv ran on the runtime thread"
        );
    }

    /// No published dirs: the base list is returned untouched and `equiv` is
    /// never called (no blocking hop on the common path).
    #[tokio::test]
    async fn merge_published_roots_skips_the_hop_without_published_dirs() {
        let roots = merge_published_roots_off_loop(
            vec![PathBuf::from("/base/a")],
            Vec::new(),
            |_: &Path, _: &Path| -> bool { panic!("equiv must not run") },
        )
        .await;
        assert_eq!(roots, vec![PathBuf::from("/base/a")]);
    }

    /// A panic inside `equiv` surfaces on the caller, not as a silently
    /// shortened root list that would drop plugin roots.
    #[tokio::test]
    #[should_panic(expected = "equiv boom")]
    async fn merge_published_roots_reraises_an_equiv_panic() {
        let _ = merge_published_roots_off_loop(
            vec![PathBuf::from("/base/a")],
            vec![PathBuf::from("/plug/a")],
            |_: &Path, _: &Path| -> bool { panic!("equiv boom") },
        )
        .await;
    }

    /// The cancellation fallback keeps every plugin root (literal compare).
    #[test]
    fn merge_published_roots_literal_fallback_keeps_plugin_roots() {
        let roots = merge_published_roots(
            vec![PathBuf::from("/base/a")],
            vec![PathBuf::from("/base/a"), PathBuf::from("/plug/a")],
            |a, b| a == b,
        );
        assert_eq!(
            roots,
            vec![PathBuf::from("/base/a"), PathBuf::from("/plug/a")]
        );
    }

    #[test]
    fn clone_shares_state() {
        let sys1 = SkillSystem::new();
        let sys2 = sys1.clone();

        // Both point to the same Arc
        assert!(Arc::ptr_eq(&sys1.inner, &sys2.inner));
    }

    #[tokio::test]
    async fn init_with_temp_dir() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::TempDir::new().unwrap();
        let skill_file = dir.path().join("SKILL.md");

        let content = r#"---
name: Test Skill
description: A test skill for unit tests
---
You are a test expert."#;
        tokio::fs::write(&skill_file, content).await.unwrap();

        let system = SkillSystem::new();
        system.init(vec![dir.path().to_path_buf()]).await;

        let snapshot = system.current_snapshot().await;
        assert!(snapshot.version > 0);
        assert!(!snapshot.eligible.is_empty());

        let skills = system.list_skills().await;
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name(), "Test Skill");
    }

    #[tokio::test]
    async fn list_skills() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::TempDir::new().unwrap();

        // Create two skill subdirectories with SKILL.md files
        let sub1 = dir.path().join("skill1");
        tokio::fs::create_dir(&sub1).await.unwrap();
        tokio::fs::write(
            sub1.join("SKILL.md"),
            r#"---
name: Skill One
description: First skill
---
Content one."#,
        )
        .await
        .unwrap();

        let sub2 = dir.path().join("skill2");
        tokio::fs::create_dir(&sub2).await.unwrap();
        tokio::fs::write(
            sub2.join("SKILL.md"),
            r#"---
name: Skill Two
description: Second skill
---
Content two."#,
        )
        .await
        .unwrap();

        let system = SkillSystem::new();
        system.init(vec![dir.path().to_path_buf()]).await;

        let skills = system.list_skills().await;
        assert_eq!(skills.len(), 2);

        let names: Vec<&str> = skills.iter().map(|s| s.name()).collect();
        assert!(names.contains(&"Skill One"));
        assert!(names.contains(&"Skill Two"));
    }

    /// Regression for the merge-not-replace fix: a second `init` call with
    /// a disjoint dir set must widen the registered set, not overwrite it.
    /// Previously, ExtensionManager + a gateway RPC racing on `init` at
    /// startup would silently drop whichever dir set landed second.
    #[tokio::test]
    async fn init_concurrent_callers_union_dirs() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let system = SkillSystem::new();

        let dir_a = tempfile::TempDir::new().unwrap();
        let dir_b = tempfile::TempDir::new().unwrap();

        // Write a SKILL.md into each dir before any init so the union is
        // observable via list_skills() after a single rescan.
        tokio::fs::write(
            dir_a.path().join("SKILL.md"),
            "---\nname: A Skill\ndescription: from dir a\n---\nA body.\n",
        )
        .await
        .unwrap();
        tokio::fs::write(
            dir_b.path().join("SKILL.md"),
            "---\nname: B Skill\ndescription: from dir b\n---\nB body.\n",
        )
        .await
        .unwrap();

        // First init establishes dir_a in the registry.
        system.init(vec![dir_a.path().to_path_buf()]).await;
        // Second init with a disjoint dir must widen, not overwrite.
        system.init(vec![dir_b.path().to_path_buf()]).await;

        let names: Vec<String> = system
            .list_skills()
            .await
            .iter()
            .map(|s| s.name().to_string())
            .collect();
        assert!(
            names.iter().any(|n| n == "A Skill"),
            "A Skill must remain after merge; got {:?}",
            names
        );
        assert!(
            names.iter().any(|n| n == "B Skill"),
            "B Skill must be visible after merge; got {:?}",
            names
        );
    }

    #[test]
    fn guess_source_non_aleph_path_is_bundled() {
        // Paths outside .aleph/skills (e.g. system-installed) default to Bundled
        let path = PathBuf::from("/usr/local/share/aleph/skills/self/SKILL.md");
        assert_eq!(guess_source(&path), SkillSource::Bundled);
    }

    #[test]
    fn guess_source_workspace() {
        let path = PathBuf::from("/some/project/.aleph/skills/git/SKILL.md");
        assert_eq!(guess_source(&path), SkillSource::Workspace);
    }

    #[test]
    fn guess_source_agents_compat_path_is_bundled() {
        // The shared cross-tool root gets the same compat PRIORITY as
        // ~/.claude (both == Bundled's 1), but is named distinctly so the
        // Panel can group it and the model can see the provenance.
        use crate::domain::skill::CompatRoot;
        let user_level = PathBuf::from("/home/u/.agents/skills/foo/SKILL.md");
        assert_eq!(
            guess_source(&user_level),
            SkillSource::Compat(CompatRoot::Agents)
        );
        let project_level = PathBuf::from("/some/project/.agents/skills/foo/SKILL.md");
        assert_eq!(
            guess_source(&project_level),
            SkillSource::Compat(CompatRoot::Agents)
        );
        let claude_user = PathBuf::from("/home/u/.claude/skills/foo/SKILL.md");
        assert_eq!(
            guess_source(&claude_user),
            SkillSource::Compat(CompatRoot::Claude)
        );
        let claude_project = PathBuf::from("/some/project/.claude/skills/foo/SKILL.md");
        assert_eq!(
            guess_source(&claude_project),
            SkillSource::Compat(CompatRoot::Claude)
        );
    }

    #[test]
    fn guess_source_skills_prefixed_dir_is_not_workspace() {
        // Regression: the old string `contains(".aleph/skills")` matched
        // `.aleph/skills-old/…` as a substring. The component-wise check
        // requires the exact `.aleph` + `skills` pair (and is what makes the
        // check separator-agnostic — the string form never matched
        // `.aleph\skills` on Windows, misclassifying workspace skills as
        // Bundled there).
        let path = PathBuf::from("/some/project/.aleph/skills-old/git/SKILL.md");
        assert_eq!(guess_source(&path), SkillSource::Bundled);
    }

    #[test]
    fn guess_source_bundled_fallback() {
        let path = PathBuf::from("/usr/share/aleph/skills/git/SKILL.md");
        assert_eq!(guess_source(&path), SkillSource::Bundled);
    }

    #[test]
    fn guess_source_plugin_dir() {
        use crate::domain::skill::PluginId;
        // `<home>/.aleph/plugins/<plugin>/skills/<id>/SKILL.md` → Plugin(<plugin>).
        let path = PathBuf::from("/home/u/.aleph/plugins/my-plugin/skills/foo/SKILL.md");
        assert_eq!(
            guess_source(&path),
            SkillSource::Plugin(PluginId::new("my-plugin"))
        );
        // The base dir (what rescan passes) resolves identically.
        let base = PathBuf::from("/home/u/.aleph/plugins/my-plugin/skills");
        assert_eq!(
            guess_source(&base),
            SkillSource::Plugin(PluginId::new("my-plugin"))
        );
    }

    #[test]
    fn guess_source_plugin_bundled_cache_nesting() {
        use crate::domain::skill::PluginId;
        // Bundled/marketplace nesting `plugins/cache/<market>/<plugin>/skills`
        // must still pick the plugin (component before `skills`), not `cache`.
        let path = PathBuf::from(
            "/home/u/.aleph/plugins/cache/aleph-official/writer/skills/draft/SKILL.md",
        );
        assert_eq!(
            guess_source(&path),
            SkillSource::Plugin(PluginId::new("writer"))
        );
    }

    #[test]
    fn plugin_id_from_path_non_plugin_is_none() {
        // A normal skills path has no `plugins` ancestor → not a plugin skill.
        assert_eq!(
            plugin_id_from_path(Path::new("/home/u/.aleph/skills/foo/SKILL.md")),
            None
        );
        assert_eq!(plugin_id_from_path(Path::new("/tmp/whatever")), None);
    }

    /// The fallback for a plugin path no published dir covers keeps the
    /// path-derived id: an id the registry may not name, which every face
    /// reads as "not visible" — the right answer for an unloaded plugin.
    #[test]
    fn guess_source_falls_back_to_the_path_for_an_unpublished_plugin_dir() {
        let p = Path::new("/somewhere/.aleph/plugins/Loose_Dir/skills/x/SKILL.md");
        assert_eq!(
            guess_source(p),
            SkillSource::Plugin(crate::domain::skill::PluginId::new("Loose_Dir"))
        );
    }

    #[test]
    fn is_skill_file_detection() {
        assert!(is_skill_file(Path::new("/some/dir/SKILL.md")));
        assert!(is_skill_file(Path::new("/some/dir/skill.md")));
        assert!(!is_skill_file(Path::new("/some/dir/README.md")));
        assert!(!is_skill_file(Path::new("/some/dir/")));
    }

    #[test]
    #[cfg(unix)]
    fn guess_source_canonicalizes_symlinked_global_skills() {
        let tmp = tempfile::TempDir::new().unwrap();
        let real_aleph = tmp.path().join(".aleph");
        let real_skills = real_aleph.join("skills");
        std::fs::create_dir_all(&real_skills).unwrap();
        std::fs::write(
            real_skills.join("SKILL.md"),
            b"---\nname: Demo\ndescription: d\n---\nbody",
        )
        .unwrap();

        let alt_root = tmp.path().join("alt");
        std::fs::create_dir_all(&alt_root).unwrap();
        let link = alt_root.join("link_to_skills");
        std::os::unix::fs::symlink(&real_skills, &link).unwrap();
        let via_link = link.join("SKILL.md");

        let _env =
            crate::runtimes::post_install::HomeEnvGuards::acquire_and_set(&real_aleph, tmp.path());

        let via_link_result = guess_source(&via_link);
        let direct_result = guess_source(&real_skills.join("SKILL.md"));
        assert_eq!(via_link_result, direct_result);
        assert!(
            matches!(via_link_result, SkillSource::Global | SkillSource::Bundled),
            "symlinked skills dir must classify identically to literal, got {via_link_result:?}"
        );
    }

    #[tokio::test]
    async fn full_status_returns_entries() {
        use crate::domain::skill::SkillContent;
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let system = SkillSystem::new();
        let manifest = SkillManifest::new(
            "test:skill",
            "Test Skill",
            "A test",
            SkillContent::new("content"),
            SkillSource::Bundled,
        );
        system.insert_manifests_for_test(vec![manifest]).await;
        let entries = system.full_status().await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Test Skill");
        assert!(entries[0].eligible);
    }

    #[tokio::test]
    async fn remove_skill_from_registry() {
        use crate::domain::skill::SkillContent;
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let system = SkillSystem::new();
        let manifest = SkillManifest::new(
            "test:removable",
            "Removable",
            "desc",
            SkillContent::new("c"),
            SkillSource::Global,
        );
        system.insert_manifests_for_test(vec![manifest]).await;
        assert_eq!(system.list_skills().await.len(), 1);

        let removed = system
            .remove_skill(&SkillId::new("test:removable"))
            .await
            .unwrap();
        assert!(removed);
        assert_eq!(system.list_skills().await.len(), 0);
    }

    #[tokio::test]
    async fn remove_skill_rejects_bundled() {
        use crate::domain::skill::SkillContent;
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let system = SkillSystem::new();
        let manifest = SkillManifest::new(
            "test:bundled",
            "Bundled Skill",
            "desc",
            SkillContent::new("c"),
            SkillSource::Bundled,
        );
        system.insert_manifests_for_test(vec![manifest]).await;

        let result = system.remove_skill(&SkillId::new("test:bundled")).await;
        assert!(result.is_err());
        assert_eq!(
            result.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        // Skill should still be there
        assert_eq!(system.list_skills().await.len(), 1);
    }

    /// Regression: `install_dependency` on a missing skill returns the new
    /// `SkillInstallError::SkillNotFound` variant — the previous API's
    /// `InstallResult { success: false, ... }` shape was indistinguishable
    /// from success by callers that pattern-matched on `Result`.
    #[tokio::test]
    async fn install_dependency_returns_err_on_missing_skill() {
        use crate::skill::installer::SkillInstallError;
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let system = SkillSystem::new();
        let result = system
            .install_dependency(&SkillId::new("missing-skill"), None)
            .await;
        match result {
            Err(SkillInstallError::SkillNotFound(id)) => {
                assert_eq!(id, "missing-skill");
            }
            other => panic!("expected SkillNotFound, got {other:?}"),
        }
    }
}
