//! Configuration saving logic
//!
//! This module handles saving configuration to TOML files with atomic writes.

use crate::config::{Config, PrivacyConfig};
use crate::error::{AlephError, Result};
use crate::utils::atomic_io::{with_file_lock, write_atomic_checked};
use std::path::Path;
use std::{fs, io};
use tracing::{debug, error, info};

/// Refuse to let a unit test persist onto the developer's real config file.
///
/// Both save entry points resolve their target from process-ambient state
/// ([`Config::effective_path`]), so a handler test that reaches a persist
/// branch writes whatever `~/.aleph/config.toml` happens to be. Tests that
/// need a persist target isolate first with
/// [`crate::utils::paths::AlephHomeEnvGuard`]; this catches the ones that
/// forget — otherwise the damage is silent and non-deterministic, since the
/// two provider guards below only cover the `memory` and `providers` sections.
///
/// The comparison deliberately resolves the home directory *without*
/// `ALEPH_HOME`: an isolated test legitimately writes `$ALEPH_HOME/config.toml`
/// in its own tempdir, and only the real file is off limits.
///
/// **Scope — this covers the lib-test target only.** `#[cfg(test)]` is set when
/// the lib is compiled as its own test harness (`cargo test --lib`, which is
/// also all CI runs). The integration binaries under `tests/` link a lib built
/// *without* `cfg(test)`, so the guard is absent there — and
/// [`crate::utils::paths::AlephHomeEnvGuard`] is itself `#[cfg(test)]
/// pub(crate)`, so they could not reach it anyway. Today no `tests/*.rs` calls
/// a persist branch in-process; the probes that do persist (`compactor_e2e_probe`,
/// `provider_rpc_probe`) spawn a real `aleph-server` child and isolate it from
/// the outside with `--config` / `ALEPH_HOME`, which is out of this guard's
/// reach by construction. The first in-process one must isolate itself by
/// setting `ALEPH_HOME` to a tempdir before the call (see
/// `tests/config_effective_path.rs`); nothing below will catch it if it forgets.
#[cfg(test)]
fn reject_real_home_config(path: &Path, caller: &str) {
    let Ok(home) = crate::utils::paths::get_home_dir() else {
        return;
    };
    assert!(
        path != home.join(".aleph").join("config.toml"),
        "{caller} targeted the developer's real config file ({}). Isolate the test with \
         crate::utils::paths::AlephHomeEnvGuard::acquire_and_set(tempdir).",
        path.display()
    );
}

/// Fail closed when the in-memory section is empty but the on-disk file still
/// has entries for it. That signature means a mis-isolated test or a load that
/// silently dropped providers — writing would erase them.
fn guard_against_section_loss(
    path: &Path,
    in_memory_empty: bool,
    on_disk_marker: &str,
    section_label: &str,
) -> Result<()> {
    if !in_memory_empty || !path.exists() {
        return Ok(());
    }
    if let Ok(existing) = fs::read_to_string(path) {
        if existing.contains(on_disk_marker) {
            error!(
                path = %path.display(),
                backtrace = %std::backtrace::Backtrace::force_capture(),
                "GUARD: save_to_file would ERASE {section_label}! \
                 On-disk config has providers but in-memory has 0. \
                 Aborting save to prevent data loss."
            );
            return Err(AlephError::invalid_config(format!(
                "Refusing to save: would erase existing {section_label}. \
                 This is likely a bug — please report."
            )));
        }
    }
    Ok(())
}

/// Strict chmod-0600 with `AlephError::invalid_config` mapping — used by
/// `save_to_file` where the file is the canonical artifact and an unset
/// permission is a hard failure.
#[cfg(unix)]
fn enforce_0600_strict(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)
        .map_err(|e| {
            error!(path = %path.display(), error = %e, "Failed to get file metadata");
            AlephError::invalid_config(format!("Failed to get file metadata: {e}"))
        })?
        .permissions();
    perms.set_mode(0o600); // Owner read/write only
    fs::set_permissions(path, perms).map_err(|e| {
        error!(path = %path.display(), error = %e, "Failed to set file permissions to 600");
        AlephError::invalid_config(format!("Failed to set file permissions: {e}"))
    })?;
    debug!(path = %path.display(), "Set file permissions to 600 (owner read/write only)");
    Ok(())
}

/// Best-effort chmod-0600 with `tracing::warn` on failure — used by
/// `save_incremental_to_file` where the write already succeeded and tightening
/// the mode is a defensive nicety, not a precondition for the write.
#[cfg(unix)]
fn enforce_0600_warn(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(metadata) = fs::metadata(path) {
        let mut perms = metadata.permissions();
        perms.set_mode(0o600);
        if let Err(e) = fs::set_permissions(path, perms) {
            tracing::warn!("Failed to set config file permissions: {}", e);
        }
    }
}

fn read_existing_config(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Hold the caller's config lock through the final comparison and rename.
/// External editors that bypass the lock can still race the rename itself.
fn write_atomically(path: &Path, contents: &str, original: Option<&str>) -> Result<()> {
    write_atomic_checked(path, contents.as_bytes(), || {
        if read_existing_config(path)?.as_deref() != original {
            return Err(io::Error::other(
                "Config file changed externally during save; refusing to overwrite it",
            ));
        }
        Ok(())
    })
    .map_err(|e| {
        error!(target_path = %path.display(), error = %e, "Failed to atomically write config file");
        AlephError::invalid_config(format!(
            "Failed to atomically write config to {}: {e}",
            path.display()
        ))
    })
}

/// Copy the requested `sections` (dot-paths) from `current` into `existing`,
/// creating intermediate tables as needed.
///
/// # A section the caller named but `current` does not contain is an error
///
/// This used to `warn!` and skip, and the call still reported success. That
/// combination is the shape behind a bug fixed on 2026-08-20: a section
/// carrying `skip_serializing_if` vanishes from `current` once it is empty, so
/// *removing the last element* serialised nothing, merged nothing, wrote
/// nothing, and answered `{"ok": true}` — the entry came back at the next
/// load. Three shipped delete surfaces (`plugin_marketplaces`, `channels`,
/// `rules`) were fixed on the fields; the four remaining `Option` sections
/// (`behavior` / `search` / `fetch` / `unified_tools`) have no path today that
/// clears them, which is precisely why the next one to be written would be
/// silent too.
///
/// Whichever way the absence arose, the caller's intent could not be honoured:
/// it either meant "clear this" (which the merge cannot express) or "write
/// this" (and there was nothing to write). Saying so is the difference between
/// a lie and a refusal.
///
/// **It is deliberately not "absent ⇒ delete the on-disk section".** The
/// fail-soft here is load-bearing: `guard_incremental_memory` and
/// `guard_incremental_providers` exist because a partially populated `Config`
/// once erased on-disk embedding providers. Teaching the merge to treat
/// absence as deletion would upgrade that whole class from *silently skipped*
/// to *silently erased*.
///
/// Errors are collected and no mutation happens on failure, so the caller
/// never gets a partial write reported as a whole one.
///
/// # Errors
/// One entry per named section that is not present in `current`, or whose
/// parent path in `existing` is blocked by a non-table value.
fn merge_sections(
    existing: &mut toml::Value,
    current: &toml::Value,
    sections: &[&str],
) -> std::result::Result<(), Vec<String>> {
    // Collect values from current config first (immutable borrow)
    let mut section_values: Vec<(&str, Vec<&str>, toml::Value)> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    if let toml::Value::Table(ref current_table) = current {
        for section in sections {
            let parts: Vec<&str> = section.split('.').collect();
            if parts.is_empty() {
                continue;
            }

            if let Some(val) = parts.iter().try_fold(current, |n, p| n.get(p)) {
                section_values.push((section, parts, val.clone()));
            } else {
                missing.push(format!(
                    "`{section}` is not present in the serialised config, so this save would \
                     have changed nothing. An optional section must be `Some`, and a collection \
                     section must serialise when empty, for the merge to be able to write it."
                ));
            }
        }
        let _ = current_table; // explicitly drop borrow
    } else {
        return Err(vec![
            "the serialised config is not a table; nothing can be merged".to_string(),
        ]);
    }

    if !missing.is_empty() {
        return Err(missing);
    }

    // Now apply to existing config (mutable borrow). A blocked parent is
    // reported rather than skipped for the same reason as an absent section,
    // but it is detected mid-walk, so earlier sections are already written —
    // the write below is the caller's, and it still happens.
    let mut blocked: Vec<String> = Vec::new();
    for (section, parts, mut value) in section_values {
        // Navigate/create intermediate tables at arbitrary depth
        let (path_parts, leaf) = parts.split_at(parts.len() - 1);
        let leaf_key = leaf[0];

        let mut target: &mut toml::Value = &mut *existing;
        let mut navigated = true;
        for part in path_parts {
            match target {
                toml::Value::Table(t) => {
                    target = t
                        .entry(part.to_string())
                        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
                }
                _ => {
                    navigated = false;
                    break;
                }
            }
        }

        if navigated {
            if let toml::Value::Table(ref mut t) = target {
                if section == "general" {
                    // Unknown extension keys have no typed representation. Omitted
                    // optional fields, however, must stay absent after a clear.
                    if let (Some(saved), Some(previous)) = (
                        value.as_table_mut(),
                        t.get(leaf_key).and_then(toml::Value::as_table),
                    ) {
                        for (key, item) in previous {
                            if !matches!(
                                key.as_str(),
                                "default_provider"
                                    | "language"
                                    | "response_language"
                                    | "fallback_providers"
                            ) {
                                saved.entry(key.clone()).or_insert_with(|| item.clone());
                            }
                        }
                    }
                }
                if section == "gateway" {
                    preserve_gateway_startup_keys(&mut value, t.get(leaf_key));
                }
                if section == "security" {
                    if let Some(existing_sec) = t.get("security").and_then(|s| s.as_table()) {
                        if let Some(ssrf) = existing_sec.get("ssrf").cloned() {
                            if let toml::Value::Table(ref mut value_table) = value {
                                value_table.entry("ssrf".to_string()).or_insert(ssrf);
                            }
                        }
                    }
                }
                t.insert(leaf_key.to_string(), value);
                debug!(section = %section, "Updated section");
            } else {
                blocked.push(format!(
                    "`{section}` cannot be written: its parent is not a table."
                ));
            }
        } else {
            blocked.push(format!(
                "`{section}` cannot be written: a parent of it in the existing file is not a \
                 table."
            ));
        }
    }

    if blocked.is_empty() {
        Ok(())
    } else {
        Err(blocked)
    }
}

// Offline recognition is provisioned via the on-disk config, not by the
// daemon. A missing field or file is also authoritative under the save lock.
fn preserve_offline_stt(current: &mut toml::Value, existing: Option<&toml::Value>) {
    let Some(desktop) = current
        .get_mut("desktop")
        .and_then(toml::Value::as_table_mut)
    else {
        return;
    };
    match existing
        .and_then(|document| document.get("desktop"))
        .and_then(|desktop| desktop.get("offline_stt"))
    {
        Some(installation) => {
            desktop.insert("offline_stt".to_owned(), installation.clone());
        }
        None => {
            desktop.remove("offline_stt");
        }
    }
}

fn preserve_gateway_startup_keys(current: &mut toml::Value, existing: Option<&toml::Value>) {
    if let (Some(current), Some(existing)) = (
        current.as_table_mut(),
        existing.and_then(toml::Value::as_table),
    ) {
        for (key, value) in existing {
            if key != "network_enabled" {
                current.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
    }
}

fn preserve_external_sections(current: &mut toml::Value, existing: &toml::Value) {
    let (toml::Value::Table(current), toml::Value::Table(existing)) = (current, existing) else {
        return;
    };
    for (key, value) in existing {
        if !current.contains_key(key) {
            current.insert(key.clone(), value.clone());
        }
    }
    if let Some(gateway) = current.get_mut("gateway") {
        preserve_gateway_startup_keys(gateway, existing.get("gateway"));
    }
    if let (
        Some(toml::Value::Table(current_security)),
        Some(toml::Value::Table(existing_security)),
    ) = (current.get_mut("security"), existing.get("security"))
    {
        if let Some(ssrf) = existing_security.get("ssrf") {
            current_security
                .entry("ssrf".to_string())
                .or_insert_with(|| ssrf.clone());
        }
    }
}

#[derive(Clone, Copy)]
enum ProviderRemoval<'a> {
    Model(&'a str),
    Embedding(&'a str),
}

struct IncrementalSource {
    contents: String,
    document: toml::Value,
}

impl IncrementalSource {
    fn privacy(&self) -> Result<PrivacyConfig> {
        self.document.get("privacy").cloned().map_or_else(
            || Ok(PrivacyConfig::default()),
            |privacy| {
                privacy.try_into().map_err(|e| {
                    AlephError::invalid_config(format!(
                        "Failed to parse saved privacy settings: {e}"
                    ))
                })
            },
        )
    }
}

fn read_incremental_source(path: &Path) -> Result<Option<IncrementalSource>> {
    #[cfg(test)]
    reject_real_home_config(path, "save_incremental_to_file");

    let contents = read_existing_config(path).map_err(|e| {
        AlephError::invalid_config(format!("Failed to read config for incremental save: {e}"))
    })?;
    contents
        .map(|contents| {
            let document = toml::from_str(&contents).map_err(|e| {
                AlephError::invalid_config(format!("Failed to parse existing config: {e}"))
            })?;
            Ok(IncrementalSource { contents, document })
        })
        .transpose()
}

fn with_incremental_save_lock<T>(path: &Path, save: impl FnOnce() -> Result<T>) -> Result<T> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            AlephError::invalid_config(format!(
                "Failed to create config directory {}: {e}",
                parent.display()
            ))
        })?;
    }
    with_file_lock(&path.with_extension("lock"), |_| Ok(save()))
        .map_err(|e| AlephError::invalid_config(format!("Failed to lock config for save: {e}")))?
}

impl Config {
    /// Save configuration to a TOML file with atomic write
    ///
    /// This method uses atomic write operation to prevent corruption:
    /// 1. Write to temporary file (.tmp suffix)
    /// 2. `fsync()` to ensure data is on disk
    /// 3. Atomic rename to target path
    ///
    /// This ensures that the config file is never in a partially written state,
    /// even if the application crashes or loses power during the write.
    ///
    /// # Arguments
    /// * `path` - Target path for config file
    ///
    /// # Errors
    /// * `AlephError::InvalidConfig` - Failed to serialize or write config
    ///
    /// # Example
    /// ```rust,ignore
    /// let config = Config::default();
    /// config.save_to_file("config.toml")?;
    /// ```
    pub fn save_to_file<P: AsRef<Path>>(&self, path: P) -> Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                AlephError::invalid_config(format!(
                    "Failed to create config directory {}: {e}",
                    parent.display()
                ))
            })?;
        }
        with_file_lock(&path.with_extension("lock"), |_| {
            self.save_to_file_unlocked(path)
                .map_err(|e| std::io::Error::other(e.to_string()))
        })
        .map_err(|e| AlephError::invalid_config(format!("Failed to lock config for save: {e}")))
    }

    pub(crate) fn save_first_ai(&self, path: &Path) -> Result<()> {
        use std::io::Write;
        #[cfg(test)]
        reject_real_home_config(path, "save_first_ai");
        let parent = path
            .parent()
            .ok_or_else(|| AlephError::invalid_config("Missing config directory".to_owned()))?;
        let mut value =
            toml::Value::try_from(self).map_err(|e| AlephError::invalid_config(e.to_string()))?;
        preserve_offline_stt(&mut value, None);
        let contents = toml::to_string_pretty(&value)
            .map_err(|e| AlephError::invalid_config(e.to_string()))?;
        let create = || -> std::io::Result<()> {
            fs::create_dir_all(parent)?;
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            file.write_all(contents.as_bytes())?;
            file.as_file().sync_all()?;
            file.persist_noclobber(path).map_err(|e| e.error)?;
            Ok(())
        };
        create()
            .map_err(|e| AlephError::invalid_config(format!("Cannot create first AI config: {e}")))
    }

    fn save_to_file_unlocked(&self, path: &Path) -> Result<()> {
        #[cfg(test)]
        reject_real_home_config(path, "save_to_file");

        // Guards: detect provider loss before writing. If the file already
        // exists with providers but we're about to write empty, refuse the
        // save and log a backtrace to catch the culprit.
        guard_against_section_loss(
            path,
            self.memory.embedding.providers.is_empty(),
            "[[memory.embedding.providers]]",
            "embedding providers",
        )?;
        guard_against_section_loss(
            path,
            self.providers.is_empty(),
            "[providers.",
            "chat providers",
        )?;

        debug!(
            path = %path.display(),
            providers_count = self.providers.len(),
            rules_count = self.rules.len(),
            embedding_providers_count = self.memory.embedding.providers.len(),
            "Attempting to save config"
        );

        // Ensure parent directory exists
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                error!(directory = %parent.display(), error = %e, "Failed to create config directory");
                AlephError::invalid_config(format!(
                    "Failed to create config directory {}: {}",
                    parent.display(),
                    e
                ))
            })?;
            debug!(directory = %parent.display(), "Config directory ensured");
        }

        // Serialize to TOML
        let mut current: toml::Value = toml::Value::try_from(self).map_err(|e| {
            error!(error = %e, "Failed to serialize config to TOML");
            AlephError::invalid_config(format!("Failed to serialize config: {e}"))
        })?;
        let existing_contents = read_existing_config(path).map_err(|e| {
            AlephError::invalid_config(format!("Failed to read existing config: {e}"))
        })?;
        if let Some(contents) = existing_contents.as_deref() {
            let existing: toml::Value = toml::from_str(contents).map_err(|e| {
                AlephError::invalid_config(format!("Failed to parse existing config: {e}"))
            })?;
            preserve_external_sections(&mut current, &existing);
            preserve_offline_stt(&mut current, Some(&existing));
        } else {
            preserve_offline_stt(&mut current, None);
        }
        let contents = toml::to_string_pretty(&current).map_err(|e| {
            error!(error = %e, "Failed to serialize config to TOML");
            AlephError::invalid_config(format!("Failed to serialize config: {e}"))
        })?;

        debug!(
            size_bytes = contents.len(),
            lines = contents.lines().count(),
            "Config serialized to TOML"
        );

        write_atomically(path, &contents, existing_contents.as_deref())?;

        // Set file permissions to 600 (owner read/write only) for security
        // This protects API keys stored in the config file
        #[cfg(unix)]
        enforce_0600_strict(path)?;

        info!(
            path = %path.display(),
            size_bytes = contents.len(),
            "Config saved successfully with atomic write"
        );

        Ok(())
    }

    /// Save configuration to this process's effective path with atomic write
    ///
    /// This is a convenience method that saves to the `--config` file when one
    /// was pinned, else ~/.aleph/config.toml, using atomic write operation.
    /// It must resolve the same way [`Self::load`] does: writing the default
    /// file while reading the pinned one is how settings end up in a file
    /// nothing reads.
    ///
    /// # Example
    /// ```rust,ignore
    /// let mut config = Config::default();
    /// config.general.default_provider = Some("openai".to_string());
    /// config.save()?;
    /// ```
    pub fn save(&self) -> Result<()> {
        self.save_to_file(Self::effective_path())
    }

    /// Save only specific sections to the config file (incremental update)
    ///
    /// This method preserves existing user configuration and only adds/updates
    /// the specified sections. This is used for migrations to avoid overwriting
    /// user's custom settings like providers and rules.
    ///
    /// # Arguments
    /// * `sections` - List of section names to update (e.g., ["trigger", "search"])
    ///
    /// # How it works
    /// 1. Read existing TOML file as raw `toml::Value`
    /// 2. Serialize current Config to `toml::Value`
    /// 3. Only copy specified sections from current to existing
    /// 4. Write back with atomic operation
    pub fn save_incremental(&self, sections: &[&str]) -> Result<()> {
        self.save_incremental_to_file(Self::effective_path(), sections)
    }

    pub(crate) fn save_model_provider_removal(&self, sections: &[&str], name: &str) -> Result<()> {
        self.save_incremental_with_removal(
            &Self::effective_path(),
            sections,
            Some(ProviderRemoval::Model(name)),
        )
    }

    pub(crate) fn save_embedding_provider_removal(&self, id: &str) -> Result<()> {
        self.save_incremental_with_removal(
            &Self::effective_path(),
            &["memory"],
            Some(ProviderRemoval::Embedding(id)),
        )
    }

    /// Same as `save_incremental` but allows specifying a custom file path.
    /// Used by `ConfigPatcher` which may operate on a non-default config path.
    pub fn save_incremental_to_file<P: AsRef<Path>>(
        &self,
        path: P,
        sections: &[&str],
    ) -> Result<()> {
        self.save_incremental_with_removal(path.as_ref(), sections, None)
    }

    fn save_incremental_with_removal(
        &self,
        path: &Path,
        sections: &[&str],
        removal: Option<ProviderRemoval<'_>>,
    ) -> Result<()> {
        with_incremental_save_lock(path, || {
            self.save_incremental_from_source(
                path,
                sections,
                removal,
                read_incremental_source(path)?,
            )
        })
    }

    pub(crate) fn same_manual_grant_inputs(&self, other: &Self) -> bool {
        self.fallback_provider == other.fallback_provider
            && self.general.fallback_providers == other.general.fallback_providers
            && self.providers == other.providers
    }

    /// Compare and persist under the same file lock. No model publication lock
    /// is held during file access, including a competing editor's write.
    pub(crate) fn save_model_policy(
        &self,
        previous: &Option<crate::config::FallbackProviderToml>,
    ) -> Result<()> {
        let path = Self::effective_path();
        with_incremental_save_lock(&path, || {
            let source = read_incremental_source(&path)?;
            if let Some(file) = &source {
                let saved = file
                    .document
                    .get("fallback_provider")
                    .cloned()
                    .map(|value| value.try_into::<crate::config::FallbackProviderToml>())
                    .transpose()
                    .map_err(|_| AlephError::invalid_config("Cannot verify saved model policy"))?;
                if &saved != previous {
                    return Err(AlephError::invalid_config(
                        "Model policy changed. Reload before saving.",
                    ));
                }
            }
            self.save_incremental_from_source(&path, &["fallback_provider"], None, source)
        })
    }

    pub(crate) fn save_initial_manual_grants(
        &self,
        path: &Path,
        grants: &[crate::config::types::ManualGrant],
    ) -> Result<()> {
        if !path.is_file() {
            return Err(AlephError::invalid_config(
                "No saved configuration for manual grants",
            ));
        }
        with_incremental_save_lock(path, || {
            let source = read_incremental_source(path)?.ok_or_else(|| {
                AlephError::invalid_config("Missing saved configuration for manual grants")
            })?;
            let saved: Self = toml::from_str(&source.contents).map_err(|_| {
                AlephError::invalid_config("Cannot verify saved fallback configuration")
            })?;
            if !self.same_manual_grant_inputs(&saved) {
                return Err(AlephError::invalid_config(
                    "Saved fallback configuration changed during migration",
                ));
            }
            let mut next = saved;
            next.fallback_provider.get_or_insert_default().manual_grants = Some(grants.to_vec());
            next.save_incremental_from_source(
                path,
                &["fallback_provider.manual_grants"],
                None,
                Some(source),
            )
        })
    }

    pub(crate) fn read_saved_privacy(&self) -> Result<PrivacyConfig> {
        match read_incremental_source(&Self::effective_path())? {
            Some(source) => source.privacy(),
            None => Ok(self.privacy.clone()),
        }
    }

    /// Save Search-related sections using the latest disk policy. The PII
    /// engine can then adopt the full policy that was committed.
    pub(crate) fn save_search_settings(
        &mut self,
        sections: &[&str],
        update_privacy: impl FnOnce(&mut PrivacyConfig),
    ) -> Result<()> {
        let path = Self::effective_path();
        with_incremental_save_lock(&path, || {
            let source = read_incremental_source(&path)?;
            let mut privacy = match &source {
                Some(source) => source.privacy()?,
                None => self.privacy.clone(),
            };
            update_privacy(&mut privacy);
            let previous = std::mem::replace(&mut self.privacy, privacy);
            let result = self.save_incremental_from_source(path.as_path(), sections, None, source);
            if result.is_err() {
                self.privacy = previous;
            }
            result
        })
    }

    fn save_incremental_from_source(
        &self,
        path: &Path,
        sections: &[&str],
        removal: Option<ProviderRemoval<'_>>,
        source: Option<IncrementalSource>,
    ) -> Result<()> {
        let Some(IncrementalSource {
            contents: existing_contents,
            document: mut existing,
        }) = source
        else {
            return self.save_to_file_unlocked(path);
        };

        let (model_removal, embedding_removal) = match removal {
            Some(ProviderRemoval::Model(name)) => (Some(name), None),
            Some(ProviderRemoval::Embedding(id)) => (None, Some(id)),
            None => (None, None),
        };
        self.guard_incremental_memory(&existing, sections, embedding_removal)?;
        self.guard_incremental_providers(&existing, sections, model_removal)?;

        // Serialize current config to toml::Value
        let mut current: toml::Value = toml::Value::try_from(self).map_err(|e| {
            AlephError::invalid_config(format!("Failed to serialize current config: {e}"))
        })?;
        preserve_offline_stt(&mut current, Some(&existing));
        if model_removal.is_some() && self.providers.is_empty() {
            if let Some(current) = current.as_table_mut() {
                current.insert("providers".into(), toml::Value::Table(toml::Table::new()));
            }
        }

        // Only update specified sections. A named section that is not there
        // cannot be honoured, and reporting success for it is how "removed the
        // last marketplace" came back at the next load — see `merge_sections`.
        merge_sections(&mut existing, &current, sections).map_err(|problems| {
            AlephError::invalid_config(format!(
                "Incremental save of {sections:?} changed nothing: {}",
                problems.join("; ")
            ))
        })?;

        // Serialize back to TOML string
        let new_contents = toml::to_string_pretty(&existing).map_err(|e| {
            AlephError::invalid_config(format!("Failed to serialize updated config: {e}"))
        })?;

        // Write with atomic operation (same as save_to_file)
        write_atomically(path, &new_contents, Some(&existing_contents))?;

        // Set permissions on Unix (best-effort: write already succeeded,
        // tightening the mode is a defensive nicety, not a precondition).
        #[cfg(unix)]
        enforce_0600_warn(path);

        info!(
            sections = ?sections,
            "Incremental config save completed"
        );

        Ok(())
    }

    /// Guard for the `memory` section of an incremental save: refuse to
    /// overwrite existing embedding providers with an empty in-memory list.
    fn guard_incremental_memory(
        &self,
        existing: &toml::Value,
        sections: &[&str],
        removal: Option<&str>,
    ) -> Result<()> {
        if !sections.contains(&"memory") {
            debug!(
                sections = ?sections,
                "Performing incremental config save"
            );
            return Ok(());
        }

        let embed_count = self.memory.embedding.providers.len();
        let active_id = &self.memory.embedding.active_provider_id;
        if embed_count == 0 {
            let providers = existing
                .get("memory")
                .and_then(|memory| memory.get("embedding"))
                .and_then(|embedding| embedding.get("providers"))
                .and_then(toml::Value::as_array);
            if let Some(providers) = providers.filter(|providers| !providers.is_empty()) {
                let matches_removal = matches!(providers.as_slice(), [provider]
                    if removal.is_some() && provider.get("id").and_then(toml::Value::as_str) == removal);
                if !matches_removal {
                    error!(
                        sections = ?sections,
                        embedding_providers_count = embed_count,
                        active_embedding_provider = %active_id,
                        backtrace = %std::backtrace::Backtrace::force_capture(),
                        "GUARD: save_incremental would ERASE embedding providers! \
                         On-disk has providers, in-memory has 0. Aborting save."
                    );
                    return Err(AlephError::invalid_config(
                        "Refusing to save memory section: would erase existing \
                         embedding providers. This is likely a bug."
                            .to_string(),
                    ));
                }
            }
            // No providers on disk either — just log
            info!(
                sections = ?sections,
                embedding_providers_count = 0,
                "Incremental save: memory section (no embedding providers)"
            );
        } else {
            info!(
                sections = ?sections,
                embedding_providers_count = embed_count,
                active_embedding_provider = %active_id,
                "Incremental save: memory section (embedding provider snapshot)"
            );
        }
        Ok(())
    }

    /// Guard for the `providers` section of an incremental save: refuse to
    /// overwrite a populated [providers] table with an empty in-memory map.
    /// save_incremental replaces the WHOLE [providers] section from the
    /// in-memory map (not a per-entry merge), so an empty map here wipes
    /// every configured provider on disk. Symmetric to the embedding guard.
    fn guard_incremental_providers(
        &self,
        existing: &toml::Value,
        sections: &[&str],
        removal: Option<&str>,
    ) -> Result<()> {
        if !(sections.contains(&"providers") && self.providers.is_empty()) {
            return Ok(());
        }
        if let Some(providers) = existing.get("providers").and_then(toml::Value::as_table) {
            let matches_removal =
                providers.len() == 1 && removal.is_some_and(|name| providers.contains_key(name));
            if !providers.is_empty() && !matches_removal {
                error!(
                    sections = ?sections,
                    backtrace = %std::backtrace::Backtrace::force_capture(),
                    "GUARD: save_incremental would ERASE all chat providers! \
                     On-disk has providers, in-memory has 0. Aborting save."
                );
                return Err(AlephError::invalid_config(
                    "Refusing to save providers section: would erase existing \
                     providers. This is likely a bug."
                        .to_string(),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod external_change_tests {
    #[test]
    fn first_ai_save_never_replaces_existing_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let config = super::Config::default();
        config.save_first_ai(&path).unwrap();
        toml::from_str::<toml::Value>(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for original in ["[general]\n", "[broken"] {
            std::fs::write(&path, original).unwrap();
            assert!(config.save_first_ai(&path).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
    }

    use super::*;

    #[test]
    fn only_the_named_last_provider_can_be_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut config = Config::default();
        config.providers.clear();
        config.memory.embedding.providers.clear();
        for (section, table, provider, unrelated, removal) in [
            (
                "providers",
                "[providers.fixture]\nmodel = 'test'\n",
                "[providers.extra]\nmodel = 'extra'\n",
                "[providers.other]\nmodel = 'other'\n",
                ProviderRemoval::Model("fixture"),
            ),
            (
                "memory",
                "[[memory.embedding.providers]]\nid = 'fixture'\n",
                "[[memory.embedding.providers]]\nid = 'extra'\n",
                "[[memory.embedding.providers]]\nid = 'other'\n",
                ProviderRemoval::Embedding("fixture"),
            ),
        ] {
            let general = "[general]\nlanguage = 'zh'\n";
            for disk in [
                format!("{general}{table}"),
                format!("{general}{table}{provider}"),
                format!("{general}{unrelated}"),
            ] {
                fs::write(&path, &disk).unwrap();
                assert!(config.save_incremental_to_file(&path, &[section]).is_err());
                assert_eq!(fs::read_to_string(&path).unwrap(), disk);
                let result = config.save_incremental_with_removal(&path, &[section], Some(removal));
                if disk == format!("{general}{table}") {
                    result.unwrap();
                    let saved = fs::read_to_string(&path).unwrap();
                    assert!(!saved.contains("fixture"), "{saved}");
                    let parsed: toml::Value = toml::from_str(&saved).unwrap();
                    assert_eq!(parsed["general"]["language"].as_str(), Some("zh"));
                } else {
                    assert!(result.is_err());
                    assert_eq!(fs::read_to_string(&path).unwrap(), disk);
                }
            }
        }
    }

    #[test]
    fn offline_stt_revoked_after_read_is_not_recreated_at_rename() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let installed = "[desktop.offline_stt]\nexecutable = '/trusted/recognizer'\n";
        let revoked = "[desktop]\nallow_global_pointer = true\n";
        let next = format!("{revoked}{installed}");
        let lock = path.with_extension("lock");
        with_file_lock(&lock, |_| {
            for replacement in [None, Some(revoked)] {
                fs::write(&path, installed).unwrap();
                let observed = read_existing_config(&path)?;
                match replacement {
                    Some(contents) => fs::write(&path, contents)?,
                    None => fs::remove_file(&path)?,
                }
                let error = write_atomically(&path, &next, observed.as_deref()).unwrap_err();
                assert!(error.to_string().contains("changed externally"), "{error}");
                assert_eq!(read_existing_config(&path)?.as_deref(), replacement);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}

#[cfg(test)]
mod real_home_guard_tests {
    use super::*;
    use std::path::PathBuf;

    fn real_home_config() -> PathBuf {
        crate::utils::paths::get_home_dir()
            .expect("home dir")
            .join(".aleph")
            .join("config.toml")
    }

    #[test]
    #[should_panic(expected = "real config file")]
    fn rejects_the_developers_real_config() {
        reject_real_home_config(&real_home_config(), "test");
    }

    #[test]
    fn allows_a_test_that_isolated_itself_to_a_tempdir() {
        let dir = tempfile::tempdir().expect("tempdir");
        reject_real_home_config(&dir.path().join("config.toml"), "test");
    }
}
