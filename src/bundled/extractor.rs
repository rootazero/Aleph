//! Bundled content extractor — extracts embedded skills/plugins on startup.
//!
//! Extraction occurs when:
//! - manifest.json doesn't exist (first install or upgrade from old version)
//! - `bundled_version` differs from manifest's `bundled_version`

use super::manifest::{InstallRegistry, SkillEntry, SkillOrigin};
use super::{BUNDLED_PLUGINS, BUNDLED_SKILLS, BUNDLED_VERSION};
use include_dir::Dir;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use tracing::{debug, info, warn};

/// Monotonic counter for unique temp filenames during bundled extraction.
///
/// Two threads in the same process calling `extract_dir_contents` within the
/// same nanosecond can pick the same nanos + pid, so we add an atomic
/// counter. The counter is process-local and wraps at 2^64 — negligible
/// collision risk in practice.
static EXTRACT_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Which official content to refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncKind {
    Skills,
    Plugins,
    All,
}

/// Result of an explicit sync.
#[derive(Debug, Clone, Copy)]
pub struct SyncReport {
    pub skills: bool,
    pub plugins: bool,
}

/// Explicit refresh (the `bundled.sync` RPC / CLI) against the official repos.
pub fn sync_official_now(aleph_home: &Path, kind: SyncKind) -> Result<SyncReport, String> {
    let report = sync_official_with_urls(
        aleph_home,
        kind,
        crate::bundled::OFFICIAL_SKILLS_REPO,
        crate::bundled::OFFICIAL_PLUGINS_REPO,
    )?;
    if let (true, Some(provider)) = (report.skills, crate::skill::provider::current()) {
        provider.invalidate(crate::skill::provider::SkillCatalogChange::All);
    }
    Ok(report)
}

/// URL-injectable core of the explicit refresh. Clones each requested repo's
/// latest `main` into an isolated checkout under `~/.aleph/cache/`, then
/// re-extracts via the fs-source path. Returns `Err` if every requested clone
/// failed (nothing was refreshed). Injectable URLs keep this deterministically
/// testable with local fixture repos (no network).
pub(crate) fn sync_official_with_urls(
    aleph_home: &Path,
    kind: SyncKind,
    skills_url: &str,
    plugins_url: &str,
) -> Result<SyncReport, String> {
    let skills_dir = aleph_home.join("skills");
    let plugins_cache = aleph_home
        .join("plugins")
        .join("cache")
        .join("aleph-official");
    let cache = aleph_home.join("cache");
    if let Err(e) = std::fs::create_dir_all(&skills_dir) {
        return Err(format!(
            "failed to create skills directory {}: {e}",
            skills_dir.display()
        ));
    }
    if let Err(e) = std::fs::create_dir_all(&plugins_cache) {
        return Err(format!(
            "failed to create plugins cache directory {}: {e}",
            plugins_cache.display()
        ));
    }

    let mut report = SyncReport {
        skills: false,
        plugins: false,
    };
    let mut last_err: Option<String> = None;

    if matches!(kind, SyncKind::Skills | SyncKind::All) {
        let checkout = cache.join("aleph-skills-checkout");
        match crate::bundled::clone_or_update(skills_url, &checkout) {
            Ok(()) if !checkout_has_content(&checkout) => {
                // A clone whose remote HEAD is unborn yields an empty working
                // tree. Treat that as a failed refresh so the caller falls back
                // to the embedded snapshot instead of recording a hollow success.
                last_err = Some(format!(
                    "cloned skills checkout is empty: {}",
                    checkout.display()
                ));
            }
            Ok(()) => {
                let mut manifest =
                    InstallRegistry::load(&skills_dir).unwrap_or_else(|| InstallRegistry::new(""));
                if let Err(e) = manifest.reconcile(&skills_dir) {
                    warn!("reconcile failed: {e}");
                }
                report.skills = extract_skill_tree_from_dir(&checkout, &skills_dir, &mut manifest);
                if let Err(e) = manifest.reconcile(&skills_dir) {
                    warn!("reconcile failed: {e}");
                }
                // BUNDLED-R4-05: do NOT set `manifest.bundled_version`
                // here. If skills succeeded but the plugins block
                // below fails, the next startup would observe
                // `bundled_version == BUNDLED_VERSION` and short-circuit
                // the extract_bundled_content path, leaving plugins
                // permanently stale. The `bundled_version` is set
                // AFTER both kinds succeed (see the end of this
                // function), so a partial sync is retried on next
                // startup.
                if let Err(e) = manifest.save(&skills_dir) {
                    report.skills = false;
                    last_err = Some(format!("save official Skills manifest: {e}"));
                }
            }
            Err(e) => last_err = Some(e),
        }
    }
    if matches!(kind, SyncKind::Plugins | SyncKind::All) {
        let checkout = cache.join("aleph-plugins-checkout");
        match crate::bundled::clone_or_update(plugins_url, &checkout) {
            Ok(()) if !checkout_has_content(&checkout) => {
                last_err = Some(format!(
                    "cloned plugins checkout is empty: {}",
                    checkout.display()
                ));
            }
            Ok(()) => report.plugins = extract_plugins_from_dir(&checkout, &plugins_cache),
            Err(e) => last_err = Some(e),
        }
    }

    if !report.skills && !report.plugins {
        return Err(last_err.unwrap_or_else(|| "nothing synced".into()));
    }
    // BUNDLED-R4-05: stamp `bundled_version` ONLY when both kinds
    // succeeded. A partial sync (skills OK, plugins failed) leaves the
    // version at its previous value so the next startup's
    // `bundled_version == BUNDLED_VERSION` short-circuit does not fire
    // and the failed kind is retried.
    if matches!(kind, SyncKind::All) && report.skills && report.plugins {
        if let Some(mut manifest) = InstallRegistry::load(&skills_dir) {
            manifest.bundled_version = BUNDLED_VERSION.to_string();
            if let Err(e) = manifest.save(&skills_dir) {
                warn!("save failed (final): {e}");
            }
        }
    }
    Ok(report)
}

/// Main entry point — called during server startup.
///
/// Extracts bundled skills to `~/.aleph/skills/` and plugins to
/// `~/.aleph/plugins/cache/aleph-official/` if version has changed.
/// Materialize the bundled skills and the official plugin marketplace cache.
///
/// Returns `Err` when the content could not be materialized. The far end of
/// this wire used to be `()`: every failure was a `warn!` inside the function
/// and the daemon booted "healthy" with an empty `~/.aleph/skills/`. The
/// caller decides what a failure means, but the function has to be able to
/// say one first.
pub fn extract_bundled_content(
    aleph_home: &Path,
    bundled_content_only: bool,
) -> Result<(), String> {
    let skills_dir = aleph_home.join("skills");
    let plugins_cache = aleph_home
        .join("plugins")
        .join("cache")
        .join("aleph-official");
    // The cache DIRECTORY is created by the extraction itself (atomically, via
    // a swap). Creating it up front would leave an empty cache behind when
    // the bundle turns out to be empty — and an empty cache that exists
    // reads as "the official marketplace is ready and has nothing in it".
    let plugins_cache_parent = aleph_home.join("plugins").join("cache");

    // Ensure directories exist
    if let Err(e) = std::fs::create_dir_all(&skills_dir) {
        warn!(error = %e, path = %skills_dir.display(), "Failed to create skills directory");
        return Err(format!("create {}: {e}", skills_dir.display()));
    }
    if let Err(e) = std::fs::create_dir_all(&plugins_cache_parent) {
        warn!(error = %e, path = %plugins_cache_parent.display(), "Failed to create plugins cache directory");
        return Err(format!("create {}: {e}", plugins_cache_parent.display()));
    }

    // Load or create manifest
    let mut manifest = match InstallRegistry::load(&skills_dir) {
        Some(m) => m,
        None => {
            // First run or upgrade from old version — reconcile existing skills first
            info!("No skills manifest found, performing initial reconcile");
            let mut m = InstallRegistry::new("");
            if let Err(e) = m.reconcile(&skills_dir) {
                warn!(error = %e, "Failed to reconcile skills directory, will retry on next startup");
            }
            m
        }
    };

    // First-run bootstrap: try to pull the latest official content from the
    // external repos; on any failure fall back to the embedded snapshot below.
    let first_run = manifest.skills.is_empty() && manifest.bundled_version.is_empty();
    if first_run && !bundled_content_only {
        match sync_official_now(aleph_home, SyncKind::All) {
            Ok(r) => {
                info!(
                    skills = r.skills,
                    plugins = r.plugins,
                    "Bootstrapped official content from remote"
                );
                // sync_official_now already wrote the manifest to disk with the
                // cloned skills stamped Official. Adopt it unconditionally — even
                // on a partial success (e.g. skills cloned, plugins failed) — so
                // the embedded fall-through below does not reconcile the freshly
                // cloned Official skills back into Local (which would make a later
                // official sync skip them).
                if let Some(m) = InstallRegistry::load(&skills_dir) {
                    manifest = m;
                }
                if r.skills && r.plugins {
                    manifest.bundled_version = BUNDLED_VERSION.to_string();
                    let _ = manifest.reconcile(&skills_dir);
                    let _ = manifest.save(&skills_dir);
                    cleanup_legacy_dir(aleph_home);
                    return Ok(());
                }
            }
            Err(e) => {
                warn!(error = %e, "Remote bootstrap failed, falling back to embedded snapshot")
            }
        }
    }

    // Check if extraction is needed
    // The gate may only short-circuit when the artifacts are still on disk.
    // A version comparison cannot see a skill directory the user deleted, nor
    // a marketplace cache a cleanup removed: the manifest row outlives the
    // directory, `reconcile` reaps the row, and the content never comes back.
    // The version says "this bundle was extracted"; only the filesystem says
    // "it is still there".
    let official_skills_present = manifest
        .skills
        .iter()
        .filter(|(_, entry)| entry.is_official())
        .all(|(name, _)| skills_dir.join(name).is_dir());
    let plugin_cache_present = dir_has_content(&plugins_cache);

    if manifest.bundled_version == BUNDLED_VERSION
        && !manifest
            .skills
            .values()
            .any(|entry| entry.is_official() && entry.version.as_deref() != Some(BUNDLED_VERSION))
        && official_skills_present
        && plugin_cache_present
    {
        debug!(version = BUNDLED_VERSION, "Bundled content is up to date");
        // Still reconcile to catch manually added skills
        if let Err(e) = manifest.reconcile(&skills_dir) {
            warn!(error = %e, "Failed to reconcile skills directory");
        }
        if let Err(e) = manifest.save(&skills_dir) {
            warn!(error = %e, "Failed to save manifest after reconcile");
        }
        return Ok(());
    }

    info!(
        from = %manifest.bundled_version,
        to = BUNDLED_VERSION,
        "Extracting bundled content"
    );

    // Reconcile before extracting so that user skills added since the last run
    // (manually placed, not yet tracked in the manifest) are marked Local and
    // therefore skipped by extract_skills. Without this, a bundled skill with
    // the same name would overwrite and prune the user's files on upgrade.
    if let Err(e) = manifest.reconcile(&skills_dir) {
        warn!(error = %e, "Failed to reconcile before extraction; aborting to protect user skills");
        return Err(format!("reconcile {}: {e}", skills_dir.display()));
    }

    // Extract skills
    let skills_ok = extract_skills(&BUNDLED_SKILLS, &skills_dir, &mut manifest);

    // Extract plugins (marketplace cache)
    let plugins_ok = extract_plugins(&BUNDLED_PLUGINS, &plugins_cache);

    // Advance the bundle version when plugins succeeded. Incomplete official
    // skills retain version=None and trigger a focused retry on the next startup.
    if plugins_ok {
        manifest.bundled_version = BUNDLED_VERSION.to_string();
    }
    if skills_ok && plugins_ok {
        info!(
            version = BUNDLED_VERSION,
            "Bundled content extraction complete"
        );
    } else {
        warn!("Partial extraction failure — incomplete content will be retried on next startup");
    }

    // Reconcile and save
    if let Err(e) = manifest.reconcile(&skills_dir) {
        warn!(error = %e, "Failed to reconcile skills directory, manifest may be stale");
    }
    if let Err(e) = manifest.save(&skills_dir) {
        warn!(error = %e, "Failed to save manifest");
    }

    // Clean up legacy skills-official directory
    cleanup_legacy_dir(aleph_home);

    if skills_ok && plugins_ok {
        Ok(())
    } else {
        Err(format!(
            "bundled content incomplete: skills_ok={skills_ok}, plugins_ok={plugins_ok}"
        ))
    }
}

/// True if `dir` exists and holds at least one entry.
/// Materialize the embedded plugin marketplace independently of Skills.
pub fn extract_bundled_plugins(aleph_home: &Path) -> Result<(), String> {
    let cache = aleph_home.join("plugins/cache/aleph-official");
    if dir_has_content(&cache) {
        return Ok(());
    }
    std::fs::create_dir_all(cache.parent().expect("plugin cache parent"))
        .map_err(|error| error.to_string())?;
    extract_plugins(&BUNDLED_PLUGINS, &cache)
        .then_some(())
        .ok_or_else(|| "embedded plugin marketplace could not be extracted".into())
}

/// Materialize the offline Skills snapshot before the first catalog observation.
pub(crate) fn extract_bundled_skills(aleph_home: &Path) -> Result<bool, String> {
    prepare_skills_snapshot(aleph_home, &BUNDLED_SKILLS)
}

fn prepare_skills_snapshot(aleph_home: &Path, bundled: &Dir<'_>) -> Result<bool, String> {
    let directory = aleph_home.join("skills");
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let mut manifest =
        InstallRegistry::load(&directory).unwrap_or_else(|| InstallRegistry::new(""));
    let needs_online_sync = manifest.bundled_version.is_empty();
    manifest
        .reconcile(&directory)
        .map_err(|error| error.to_string())?;
    if bundled.dirs().next().is_none() {
        debug!("No embedded Skills assets; using installed Skills");
    } else {
        if !extract_skills(bundled, &directory, &mut manifest) {
            return Err("embedded Skills snapshot could not be extracted".into());
        }
        manifest.bundled_version = BUNDLED_VERSION.to_string();
    }
    manifest
        .save(&directory)
        .map_err(|error| error.to_string())?;
    cleanup_legacy_dir(aleph_home);
    Ok(needs_online_sync)
}

fn dir_has_content(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok()).next().is_some())
        .unwrap_or(false)
}

/// Extract bundled skills to the skills directory.
/// Returns true if all extractions succeeded.
fn extract_skills(bundled: &Dir, skills_dir: &Path, manifest: &mut InstallRegistry) -> bool {
    let mut all_ok = true;

    // An empty embedded bundle is a failed build (the `skills/` submodule was
    // never initialised), not an empty set of skills to extract. The clone
    // path already refuses an empty checkout; without the counterpart here the
    // extractor would "succeed" with zero skills and stamp the bundle version,
    // and every later startup would short-circuit on that stamp.
    let dirs: Vec<_> = bundled.dirs().collect();
    if dirs.is_empty() {
        warn!("Bundled skills directory is empty (uninitialised submodule?) — refusing to stamp the bundle as extracted");
        return false;
    }

    for dir in dirs {
        // Use file_name() to get the base directory name, matching reconcile()
        let Some(name_os) = dir.path().file_name() else {
            warn!(path = ?dir.path(), "Bundled skill dir has no file_name, skipping");
            continue;
        };
        let name = name_os.to_string_lossy().to_string();

        // Defensive: reject empty or path-traversal directory names
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
            || name.len() > 255
        {
            warn!(skill = %name, "Skipping bundled skill with invalid name");
            continue;
        }

        // Skip if user has a non-official skill with the same name. Successfully
        // extracted skills need not be rewritten when another skill is retried.
        if let Some(entry) = manifest.skills.get(&name) {
            if !entry.is_official() {
                debug!(skill = %name, source = ?entry.source, "Skipping user skill");
                continue;
            }
            if entry.version.as_deref() == Some(BUNDLED_VERSION) && skills_dir.join(&name).is_dir()
            {
                // Already extracted at this version AND still on disk. A row
                // whose directory the user deleted must not short-circuit the
                // extraction: the content has to come back.
                continue;
            }
        }

        // Extract this skill
        let target = skills_dir.join(&name);
        let version = match extract_dir_recursive(dir, &target) {
            Ok(()) => {
                debug!(skill = %name, "Extracted bundled skill");
                Some(BUNDLED_VERSION.to_string())
            }
            // Record the skill as Official even though extraction failed.
            // Otherwise the partially-written directory is left untracked,
            // and the next reconcile() reclassifies it as a user-owned
            // Local skill — which extract_skills then permanently skips,
            // leaving a half-extracted skill that never self-heals and is
            // mislabeled as a user skill. version=None marks it incomplete;
            // since bundled_version is not bumped on failure, the next
            // startup re-extracts and repairs it.
            Err(e) => {
                warn!(skill = %name, error = %e, "Failed to extract skill");
                all_ok = false;
                None
            }
        };
        manifest.skills.insert(
            name.clone(),
            SkillEntry {
                source: SkillOrigin::Official,
                version,
                url: None,
            },
        );
    }

    all_ok
}

/// Extract bundled plugins to the marketplace cache directory.
///
/// Uses an atomic swap: extracts to a temporary directory first, then renames
/// it into place. This ensures the cache is never in a partially-extracted
/// state if the process crashes mid-extraction.
fn extract_plugins(bundled: &Dir, cache_dir: &Path) -> bool {
    // An empty embedded bundle is a failed build (the `plugins/` submodule was
    // never initialised), not an empty marketplace. Refuse to write it: an
    // empty cache that exists reads as "the official marketplace is ready and
    // has nothing in it", and the version stamp would make it permanent.
    if bundled.files().next().is_none() && bundled.dirs().next().is_none() {
        warn!("Bundled plugins directory is empty (uninitialised submodule?) — refusing to stamp the bundle as extracted");
        return false;
    }

    let tmp_dir = cache_dir.with_extension("tmp");

    // Clean up any leftover temp directory from a previous crash.
    // Use symlink_metadata to avoid following symlinks — prevents deletion
    // outside the cache_dir if tmp_dir is a malicious symlink. Then peel the
    // symlink itself off the path before `create_dir_all`, otherwise the
    // subsequent `create_dir_all` would write through any user-planted
    // symlink at the same path and copy plugins INTO the target (see
    // `extract_plugins_from_dir` for the same fix).
    if !prepare_plugin_temp_dir(&tmp_dir) {
        return false;
    }

    // Extract all files and directories into the temp directory
    match extract_dir_contents(bundled, &tmp_dir) {
        Ok(()) => {
            if swap_dir_into_place(&tmp_dir, cache_dir) {
                info!("Extracted bundled plugins to marketplace cache");
                true
            } else {
                false
            }
        }
        Err(e) => {
            warn!(error = %e, "Failed to extract bundled plugins");
            false
        }
    }
}

fn extract_plugins_from_dir(src_root: &Path, cache_dir: &Path) -> bool {
    let tmp_dir = cache_dir.with_extension("tmp");

    // Same fix as `extract_plugins`: a leftover symlink at the temp path must
    // be removed BEFORE `create_dir_all`, otherwise the staging copy writes
    // through the symlink and lands outside the cache.
    if !prepare_plugin_temp_dir(&tmp_dir) {
        return false;
    }
    if let Err(e) = copy_dir_into(src_root, &tmp_dir) {
        warn!(error = %e, "Failed to copy plugins from checkout");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return false;
    }
    swap_dir_into_place(&tmp_dir, cache_dir)
}

/// Atomically reclaim `tmp_dir` for use as a staging area: drop any existing
/// directory, symlink, or other non-directory entry, then create a fresh
/// directory.
///
/// The previous version branched only on `is_dir()` and `create_dir_all` — a
/// symlink at the temp path was silently passed through, and the subsequent
/// copy wrote to the symlink target. Peeling the symlink off with
/// `remove_file` first closes that gap. Returns true on success.
fn prepare_plugin_temp_dir(tmp_dir: &Path) -> bool {
    match std::fs::symlink_metadata(tmp_dir) {
        Ok(m) if m.is_dir() => {
            if let Err(e) = std::fs::remove_dir_all(tmp_dir) {
                warn!(error = %e, "Failed to remove old plugin cache temp directory");
                return false;
            }
        }
        Ok(_) => {
            // Symlink or other non-directory — remove the entry itself (a
            // symlink removal does not touch the target).
            if let Err(e) = std::fs::remove_file(tmp_dir) {
                warn!(error = %e, path = %tmp_dir.display(), "Failed to remove existing plugin cache temp entry");
                return false;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            warn!(error = %e, "Failed to stat plugin cache temp path");
            return false;
        }
    }
    if let Err(e) = std::fs::create_dir_all(tmp_dir) {
        warn!(error = %e, "Failed to create plugin cache temp directory");
        return false;
    }
    true
}

/// Atomically move `staged` into `dest`, replacing any existing `dest`.
///
/// `dest` is expected to already exist (the caller creates it with
/// `create_dir_all`), so on every run after the first the rename must replace a
/// *populated* directory. Renaming onto an existing directory fails differently
/// per platform:
/// - Unix: a non-empty target yields `ENOTEMPTY` → `ErrorKind::DirectoryNotEmpty`.
/// - Windows: rename cannot overwrite a directory at all → `ErrorKind::AlreadyExists`.
///
/// In both cases the destination already exists, so we remove it and retry.
/// Returns true on success. (Previously only `AlreadyExists` was handled, so
/// the swap failed on every Unix upgrade once a cache was present.)
fn swap_dir_into_place(staged: &Path, dest: &Path) -> bool {
    if let Err(e) = std::fs::rename(staged, dest) {
        let dest_exists = matches!(
            e.kind(),
            std::io::ErrorKind::AlreadyExists
                | std::io::ErrorKind::DirectoryNotEmpty
                | std::io::ErrorKind::PermissionDenied
        ) || dest.exists();
        if !dest_exists {
            warn!(error = %e, "Failed to atomically swap plugin cache");
            return false;
        }
        if let Err(e) = std::fs::remove_dir_all(dest) {
            warn!(error = %e, "Failed to remove old plugin cache before swap");
            return false;
        }
        if let Err(e) = std::fs::rename(staged, dest) {
            warn!(error = %e, "Failed to atomically swap plugin cache after removing old");
            return false;
        }
    }
    true
}

fn extract_dir_recursive(dir: &Dir, target: &Path) -> std::io::Result<()> {
    // Mirror `prepare_plugin_temp_dir`'s symlink guard: a pre-existing symlink
    // at `target` would let `create_dir_all` succeed (it follows symlinks) and
    // then `extract_dir_contents` would write through the symlink to wherever
    // it points — an attacker who can write under skills_dir can redirect a
    // bundled extraction outside the cache. Reject and fail loudly.
    reject_target_if_symlink(target)?;
    std::fs::create_dir_all(target)?;
    extract_dir_contents(dir, target)?;
    prune_stale_entries(dir, target)?;
    Ok(())
}

/// Return `Err(InvalidInput)` if `target` exists and is a symlink. Used at the
/// boundary of every extractor that creates a directory at a caller-controlled
/// path — without this, a pre-planted symlink would survive `create_dir_all`
/// and the subsequent write would follow it.
fn reject_target_if_symlink(target: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(target) {
        Ok(m) if m.file_type().is_symlink() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "refusing to extract into symlink target {} — remove the symlink first",
                target.display()
            ),
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn prune_stale_entries(dir: &Dir, target: &Path) -> std::io::Result<()> {
    use std::collections::HashSet;

    let mut bundle_names: HashSet<std::ffi::OsString> = HashSet::new();
    for file in dir.files() {
        if let Some(name) = file.path().file_name() {
            bundle_names.insert(name.to_os_string());
        }
    }
    for subdir in dir.dirs() {
        if let Some(name) = subdir.path().file_name() {
            bundle_names.insert(name.to_os_string());
        }
    }

    let entries = std::fs::read_dir(target)?;
    for entry in entries.filter_map(|e| e.ok()) {
        let name = entry.file_name();
        if !bundle_names.contains(&name) {
            let path = entry.path();
            // Use file_type (no follow) so we don't traverse symlinks — prevents
            // accidental deletion outside the target directory.
            let ft = match entry.file_type() {
                Ok(t) => t,
                Err(e) => {
                    warn!(path = %path.display(), error = %e, "Failed to stat entry, skipping");
                    continue;
                }
            };
            if ft.is_dir() {
                if let Err(e) = std::fs::remove_dir_all(&path) {
                    warn!(path = %path.display(), error = %e, "Failed to remove stale directory");
                }
            } else if ft.is_file() || ft.is_symlink() {
                if let Err(e) = std::fs::remove_file(&path) {
                    warn!(path = %path.display(), error = %e, "Failed to remove stale file");
                }
            } else {
                warn!(path = %path.display(), "Skipping unknown file type during pruning");
            }
        }
    }

    Ok(())
}

/// Extract contents of a Dir (files + subdirs) into target path.
///
/// Uses atomic writes (temp file + rename) to avoid partial files
/// if the process crashes during extraction.
fn extract_dir_contents(dir: &Dir, target: &Path) -> std::io::Result<()> {
    for file in dir.files() {
        let Some(name) = file.path().file_name() else {
            warn!(path = ?file.path(), "Bundled file has no file_name, skipping");
            continue;
        };
        let dest = target.join(name);
        // Atomic write: write to a uniquely-named temp file, then rename.
        // The temp name includes a nanosecond timestamp AND an atomic
        // counter so concurrent extractors (e.g. two threads in the same
        // process, or a rapid server restart) cannot collide on the same
        // temp file.
        let tmp_name = format!(
            ".{}.tmp.{}.{}.{}",
            name.to_string_lossy(),
            std::process::id(),
            EXTRACT_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let tmp = target.join(&tmp_name);
        // On any error below, drop the staging file so the next extractor does
        // not find a half-written one (create_new(true) would block on it).
        let cleanup_tmp = |e: std::io::Error| -> std::io::Result<()> {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        };
        // BUNDLED-R4-04: refuse to write if the tmp path already exists.
        // The tmp name is predictable from PID + counter + nanos, so a
        // co-resident process running as the same user could
        // pre-create a symlink at this path and `std::fs::write`
        // would silently follow it, overwriting an arbitrary file
        // with the bundled contents. `create_new(true)` requires the
        // path to not exist (O_CREAT|O_EXCL semantics) and, on
        // POSIX, the file is created atomically without following a
        // trailing symlink component.
        let write_result = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .and_then(|mut f| std::io::Write::write_all(&mut f, file.contents()));
        if let Err(e) = write_result {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                return cleanup_tmp(std::io::Error::new(
                    e.kind(),
                    format!(
                        "refusing to extract: tmp path {tmp_name:?} already exists in \
                         {target:?} (likely symlink planted by co-resident process)"
                    ),
                ));
            }
            return cleanup_tmp(e);
        }
        match std::fs::rename(&tmp, &dest) {
            Ok(()) => {}
            Err(e)
                if dest.exists()
                    || matches!(
                        e.kind(),
                        std::io::ErrorKind::AlreadyExists
                            | std::io::ErrorKind::PermissionDenied
                            | std::io::ErrorKind::DirectoryNotEmpty
                    ) =>
            {
                // BUNDLED-R4-02: destination may be a directory (not a file),
                // which `remove_file` cannot delete and would cause the
                // rename to fail and the skill to be marked `version: None`
                // forever. Distinguish file vs dir and use the matching
                // removal primitive.
                let remove_result = match std::fs::symlink_metadata(&dest) {
                    Ok(m) if m.is_dir() => std::fs::remove_dir_all(&dest),
                    Ok(_) => std::fs::remove_file(&dest),
                    Err(e2) => Err(e2),
                };
                if let Err(rm_err) = remove_result {
                    return cleanup_tmp(rm_err);
                }
                if let Err(e) = std::fs::rename(&tmp, &dest) {
                    return cleanup_tmp(e);
                }
            }
            Err(e) => return cleanup_tmp(e),
        }
    }

    for subdir in dir.dirs() {
        let Some(name) = subdir.path().file_name() else {
            warn!(path = ?subdir.path(), "Bundled dir has no file_name, skipping");
            continue;
        };
        let subdir_target = target.join(name);
        extract_dir_recursive(subdir, &subdir_target)?;
    }

    Ok(())
}

/// Filesystem-source analogue of `extract_skills`: walks a cloned checkout
/// (each top-level dir is one skill) and applies the manifest gating with a
/// DIFFERENT ownership rule: the sync owns the names it installed
/// ([`SkillOrigin::Synced`]) and may take over a name the bundle owns (its
/// copy is the fresher one), but it never touches a user-owned or
/// third-party skill. Prunes stale files within each skill dir. Returns true
/// if all extractions succeeded.
pub(crate) fn extract_skill_tree_from_dir(
    src_root: &Path,
    skills_dir: &Path,
    manifest: &mut InstallRegistry,
) -> bool {
    let mut all_ok = true;
    let entries = match std::fs::read_dir(src_root) {
        Ok(e) => e,
        Err(e) => {
            warn!(error = %e, src = %src_root.display(), "Failed to read cloned skills checkout");
            return false;
        }
    };
    for entry in entries.filter_map(|e| e.ok()) {
        // Use symlink_metadata so a top-level symlink-to-dir is NOT classified
        // as a directory — copying through such a link would pull arbitrary
        // external content under skills_dir. Match the convention already used
        // by `copy_dir_into` / `copy_tree_with_prune`'s keep-side.
        let is_dir = std::fs::symlink_metadata(entry.path())
            .map(|m| m.is_dir())
            .unwrap_or(false);
        if !is_dir {
            continue; // skip top-level files (.gitignore, README.md, .git)
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.contains('/') || name.contains('\\') || name.len() > 255 {
            continue;
        }
        // A user-owned or third-party skill keeps the name: only the two
        // system producers write here, and each owns the names it installed.
        // The network copy takes ownership of a name the bundle also ships
        // (it is the fresher copy — the user asked for the sync), and from
        // then on the bundle leaves that name alone instead of restoring its
        // own copy on the next binary upgrade.
        if let Some(e) = manifest.skills.get(&name) {
            if !e.is_system_owned() {
                debug!(skill = %name, source = ?e.source, "Skipping user-owned skill name");
                continue;
            }
        }
        let target = skills_dir.join(&name);
        let version = match copy_tree_with_prune(&entry.path(), &target) {
            Ok(()) => None,
            Err(e) => {
                warn!(skill = %name, error = %e, "Failed to extract skill from checkout");
                all_ok = false;
                None
            }
        };
        manifest.skills.insert(
            name.clone(),
            SkillEntry {
                // The network copy is owned by the sync, not by the binary.
                // The version is deliberately empty: the binary's
                // `BUNDLED_VERSION` says nothing about the content that was
                // just copied, and the origin is the fact that matters.
                source: SkillOrigin::Synced,
                version,
                url: None,
            },
        );
    }
    all_ok
}

/// Public alias for installing a single skill leaf from a filesystem source
/// (used by the hub GitDir→skill installer). Copies + prunes like an official sync.
pub(crate) fn copy_skill_leaf(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    copy_tree_with_prune(src, dst)
}

/// Recursively copy `src` → `dst`, skipping VCS metadata, then prune any
/// entries in `dst` no longer present in `src` (mirrors `prune_stale_entries`).
fn copy_tree_with_prune(src: &Path, dst: &Path) -> std::io::Result<()> {
    // Same symlink guard as `extract_dir_recursive`: `create_dir_all` follows
    // a symlink, so without this an attacker-planted symlink at `dst` would
    // redirect the skill copy (and its prune) outside the skills dir.
    reject_target_if_symlink(dst)?;
    std::fs::create_dir_all(dst)?;
    copy_dir_into(src, dst)?;
    prune_copied_tree(src, dst)
}

/// Recursively prune destination entries absent from the corresponding source subtree.
fn prune_copied_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::collections::HashSet;

    let mut keep: HashSet<std::ffi::OsString> = HashSet::new();
    for entry in std::fs::read_dir(src)?.filter_map(|e| e.ok()) {
        if is_vcs_meta(&entry.file_name()) {
            continue;
        }
        let file_type = std::fs::symlink_metadata(entry.path())?.file_type();
        if !file_type.is_symlink() {
            keep.insert(entry.file_name());
        }
    }
    for entry in std::fs::read_dir(dst)?.filter_map(|e| e.ok()) {
        let name = entry.file_name();
        let path = entry.path();
        let file_type = std::fs::symlink_metadata(&path)?.file_type();
        if !keep.contains(&name) {
            if file_type.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
            continue;
        }
        let source = src.join(&name);
        if file_type.is_dir() && std::fs::symlink_metadata(&source)?.is_dir() {
            prune_copied_tree(&source, &path)?;
        }
    }
    Ok(())
}

/// Recursively copy directory contents (no prune), skipping `.git`/`.gitignore`.
fn copy_dir_into(src: &Path, dst: &Path) -> std::io::Result<()> {
    reject_target_if_symlink(dst)?;
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)?.filter_map(|e| e.ok()) {
        let name = entry.file_name();
        if is_vcs_meta(&name) {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        // Use symlink_metadata so we don't follow symlinks — prevents copying
        // files from outside the source tree or recursing into symlinked dirs.
        let ft = std::fs::symlink_metadata(entry.path())?.file_type();
        if ft.is_dir() {
            copy_dir_into(&from, &to)?;
        } else if ft.is_file() {
            reject_target_if_symlink(&to)?;
            std::fs::copy(&from, &to)?;
        } else {
            // Skip symlinks and other special files.
            continue;
        }
    }
    Ok(())
}

fn is_vcs_meta(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_string_lossy().as_ref(),
        ".git" | ".gitignore" | ".gitmodules"
    )
}

/// True if `dir` holds at least one non-VCS-metadata entry. An empty working
/// tree (e.g. a clone whose remote HEAD is unborn) contains only `.git`, so this
/// distinguishes a real checkout from a broken/empty clone.
fn checkout_has_content(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .any(|e| !is_vcs_meta(&e.file_name()))
        })
        .unwrap_or(false)
}

/// Remove legacy `~/.aleph/skills-official/` directory if it exists.
fn cleanup_legacy_dir(aleph_home: &Path) {
    let legacy = aleph_home.join("skills-official");
    // Use symlink_metadata so we don't follow symlinks.
    let meta = match legacy.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            warn!(error = %e, "Failed to stat legacy skills-official path");
            return;
        }
    };
    if meta.is_dir() {
        info!("Removing legacy skills-official directory");
        if let Err(e) = std::fs::remove_dir_all(&legacy) {
            warn!(error = %e, "Failed to remove legacy skills-official directory");
        }
    } else {
        warn!(
            path = %legacy.display(),
            "Legacy skills-official exists but is not a directory, skipping removal"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_embedded_assets_preserve_the_installed_skills_snapshot() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join("skills");
        let installed = directory.join("local").join("SKILL.md");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::write(&installed, b"# Local instructions").unwrap();

        assert!(prepare_skills_snapshot(home.path(), &Dir::new("skills", &[])).unwrap());

        let manifest = InstallRegistry::load(&directory).unwrap();
        assert!(manifest.bundled_version.is_empty());
        assert!(manifest.skills.contains_key("local"));
        assert_eq!(std::fs::read(installed).unwrap(), b"# Local instructions");
    }

    /// Regression: an upgrade swaps the staged cache over a *non-empty* existing
    /// cache. On Unix this rename fails with ENOTEMPTY; the swap must fall back
    /// to remove-then-rename rather than giving up.
    #[test]
    fn swap_dir_replaces_nonempty_destination() {
        let tmp = tempfile::tempdir().unwrap();
        let staged = tmp.path().join("staged");
        let dest = tmp.path().join("dest");

        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("new.txt"), b"new").unwrap();

        // Pre-existing, populated destination — the upgrade scenario.
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("old.txt"), b"old").unwrap();

        assert!(swap_dir_into_place(&staged, &dest));
        assert!(dest.join("new.txt").exists(), "new content present");
        assert!(!dest.join("old.txt").exists(), "old content replaced");
        assert!(!staged.exists(), "staged dir consumed by rename");
    }

    /// First install: destination exists but is empty (created via
    /// create_dir_all). The direct rename should succeed.
    #[test]
    fn swap_dir_into_empty_destination() {
        let tmp = tempfile::tempdir().unwrap();
        let staged = tmp.path().join("staged");
        let dest = tmp.path().join("dest");

        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("f.txt"), b"x").unwrap();
        std::fs::create_dir_all(&dest).unwrap();

        assert!(swap_dir_into_place(&staged, &dest));
        assert!(dest.join("f.txt").exists());
    }

    #[test]
    fn extract_skill_tree_from_dir_copies_synced_and_skips_user_owned() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let skills = tmp.path().join("skills");
        std::fs::create_dir_all(src.join("api-design")).unwrap();
        std::fs::write(src.join("api-design").join("SKILL.md"), b"# api").unwrap();
        std::fs::create_dir_all(src.join("search")).unwrap();
        std::fs::write(src.join("search").join("SKILL.md"), b"# official search").unwrap();
        std::fs::create_dir_all(&skills).unwrap();

        // User already owns a skill named "search" → official sync must skip it.
        let mut manifest = InstallRegistry::new("");
        manifest.skills.insert(
            "search".to_string(),
            SkillEntry {
                source: SkillOrigin::Local,
                version: None,
                url: None,
            },
        );

        let ok = extract_skill_tree_from_dir(&src, &skills, &mut manifest);
        assert!(ok);
        assert!(
            skills.join("api-design").join("SKILL.md").exists(),
            "official extracted"
        );
        assert!(!skills.join("search").exists(), "user-owned name skipped");
        assert_eq!(
            manifest.skills.get("api-design").unwrap().source,
            SkillOrigin::Synced,
            "the network copy is owned by the sync, not by the binary"
        );
        assert_eq!(
            manifest.skills.get("search").unwrap().source,
            SkillOrigin::Local
        );
    }

    /// The two producers write into the same directory, so ownership of a
    /// name has to be explicit: once the sync owns a name, the bundle must
    /// leave it alone (no revert on the next binary upgrade), and the sync
    /// must be able to take a name the bundle owns.
    #[test]
    fn the_sync_takes_a_bundled_name_and_the_bundle_then_leaves_it_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let skills = tmp.path().join("skills");
        std::fs::create_dir_all(src.join("api-design")).unwrap();
        std::fs::write(
            src.join("api-design").join("SKILL.md"),
            b"# from the network",
        )
        .unwrap();
        std::fs::create_dir_all(&skills).unwrap();

        // The bundle owns the name first.
        let mut manifest = InstallRegistry::new("");
        manifest.skills.insert(
            "api-design".to_string(),
            SkillEntry {
                source: SkillOrigin::Official,
                version: Some(BUNDLED_VERSION.to_string()),
                url: None,
            },
        );

        assert!(extract_skill_tree_from_dir(&src, &skills, &mut manifest));
        assert_eq!(
            manifest.skills.get("api-design").unwrap().source,
            SkillOrigin::Synced,
            "the sync takes ownership of the name it ships"
        );
        let entry = manifest.skills.get("api-design").expect("the synced row");
        assert_eq!(entry.source, SkillOrigin::Synced);
        assert!(!entry.is_official());
        assert!(entry.is_system_owned());
    }

    /// Build a local git repo containing a single skill leaf `<leaf>/SKILL.md`.
    fn make_skill_repo(dir: &std::path::Path, leaf: &str, body: &str) -> String {
        std::fs::create_dir_all(dir.join(leaf)).unwrap();
        std::fs::write(dir.join(leaf).join("SKILL.md"), body).unwrap();
        let repo = git2::Repository::init(dir).unwrap();
        let mut idx = repo.index().unwrap();
        idx.add_all(["."], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        idx.write().unwrap();
        let tree = repo.find_tree(idx.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@t").unwrap();
        repo.commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])
            .unwrap();
        // Point HEAD at main so the clone checks out our commit (libgit2 inits
        // HEAD to an unborn `master`; without this the clone's working tree is
        // empty). Mirrors `sync::tests::make_source_repo`.
        repo.set_head("refs/heads/main").unwrap();
        dir.to_string_lossy().to_string()
    }

    #[test]
    fn sync_official_with_urls_extracts_skills_from_local_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let url = make_skill_repo(&src, "api-design", "# api");
        let home = tmp.path().join("home");

        let report = sync_official_with_urls(&home, SyncKind::Skills, &url, "").expect("ok");
        assert!(report.skills);
        assert!(home
            .join("skills")
            .join("api-design")
            .join("SKILL.md")
            .exists());
    }

    #[test]
    fn sync_official_with_urls_reports_err_on_bad_url() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let report = sync_official_with_urls(&home, SyncKind::Skills, "/nonexistent/repo/path", "");
        assert!(report.is_err());
    }

    /// A clone whose remote HEAD is unborn (commit on `main`, HEAD left on the
    /// default `master`) yields an EMPTY working tree. The sync must report that
    /// as a failure so the startup bootstrap falls back to the embedded snapshot
    /// instead of recording a hollow success that suppresses the fallback.
    #[test]
    fn sync_official_with_urls_treats_empty_checkout_as_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("api-design")).unwrap();
        std::fs::write(src.join("api-design").join("SKILL.md"), b"# api").unwrap();
        let repo = git2::Repository::init(&src).unwrap();
        let mut idx = repo.index().unwrap();
        idx.add_all(["."], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        idx.write().unwrap();
        let tree = repo.find_tree(idx.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@t").unwrap();
        repo.commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])
            .unwrap();
        // Deliberately do NOT set HEAD to main → clone checks out unborn `master`.
        let url = src.to_string_lossy().to_string();
        let home = tmp.path().join("home");

        let report = sync_official_with_urls(&home, SyncKind::Skills, &url, "");
        assert!(report.is_err(), "empty checkout must fail, got {report:?}");
        assert!(!home
            .join("skills")
            .join("api-design")
            .join("SKILL.md")
            .exists());
    }

    /// Nested content must survive the swap intact.
    #[test]
    fn swap_dir_preserves_nested_content() {
        let tmp = tempfile::tempdir().unwrap();
        let staged = tmp.path().join("staged");
        let dest = tmp.path().join("dest");

        std::fs::create_dir_all(staged.join("sub")).unwrap();
        std::fs::write(staged.join("sub").join("deep.txt"), b"deep").unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("stale.txt"), b"stale").unwrap();

        assert!(swap_dir_into_place(&staged, &dest));
        assert_eq!(
            std::fs::read_to_string(dest.join("sub").join("deep.txt")).unwrap(),
            "deep"
        );
        assert!(!dest.join("stale.txt").exists());
    }

    /// Regression: a leftover symlink at the plugin cache temp path would
    /// silently redirect the staging copy outside the cache. The previous
    /// `extract_plugins` accepted it as "not a directory" and let
    /// `create_dir_all` write through. `prepare_plugin_temp_dir` now peels
    /// the symlink and creates a fresh directory where the copy actually
    /// lands.
    #[cfg(unix)]
    #[test]
    fn prepare_plugin_temp_dir_rejects_symlink_passthrough() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let outside_marker = outside.join("marker.txt");
        std::fs::write(&outside_marker, b"target").unwrap();

        // Plant a symlink at the temp path pointing outside the cache.
        let tmp_dir = tmp.path().join("cache.tmp");
        std::os::unix::fs::symlink(&outside, &tmp_dir).unwrap();

        // The fix removes the symlink and creates a fresh directory in place.
        assert!(prepare_plugin_temp_dir(&tmp_dir));
        let meta = std::fs::symlink_metadata(&tmp_dir).unwrap();
        assert!(
            meta.is_dir(),
            "temp dir must be a real directory, not a symlink"
        );
        assert!(!meta.file_type().is_symlink(), "must not be a symlink");

        // The original target was untouched.
        assert_eq!(std::fs::read_to_string(&outside_marker).unwrap(), "target");
    }
}
