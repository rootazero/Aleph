//! Durable per-plugin activation state — the answer to "is this plugin enabled?".
//!
//! # Why this file exists
//!
//! Before it, that question had **three answers and no durable one**:
//!
//! | writer | what it wrote | survives restart? |
//! |---|---|---|
//! | `plugin.disable` RPC | a `<plugin_dir>/.disabled` marker **and** the in-memory registry | no — nothing read the marker |
//! | `extensions.toggle` (Hub / extensions UI) | the in-memory registry only | no |
//! | `ExtensionManager::set_plugin_enabled` | the in-memory registry | no |
//!
//! The marker file had **four write sites and zero readers**: neither
//! `discovery::scanner::has_plugin_manifest` nor `scan_plugin_parent` ever
//! looked at it, so `aleph plugin disable X` lasted exactly as long as the
//! process. The handler's own doc comment claimed the opposite ("preventing the
//! plugin from being discovered and loaded on next scan"), which is why the gap
//! survived: the code that would have proven it wrong was never written.
//!
//! # Why a config file and not a fixed marker file
//!
//! The marker lived *inside* the plugin directory, and two things delete that
//! directory: `plugin update` swaps the install tree atomically, and
//! `plugin uninstall` removes it. So a disabled plugin would come back enabled
//! after an update. Bundled plugins can also ship from a read-only tree, where
//! the marker cannot be written at all.
//!
//! The shape here is copied from the twin subsystem rather than invented:
//! skills already persist their enable state in `<data_dir>/skills.toml` via
//! `crate::skill::config::SkillsConfig`. Plugins now use
//! `<data_dir>/plugins.toml` with the same load/save/apply triple. When one of
//! two twin subsystems has already answered a question, the other one adopting
//! a *different* answer is how the two drift apart.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::visibility::{PluginInstanceKey, ScopeKey};

/// File name under `<data_dir>`; the twin is `skills.toml`.
pub const PLUGINS_CONFIG_FILE: &str = "plugins.toml";

/// Result of the runtime part of a serialized desired-state control operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRuntimeOutcome {
    NotAttempted,
    NotDiscovered,
    NoChange,
    /// The desired state was reconciled into a **cold declaration**: the
    /// plugin's tool-only surface is published, but no runtime owner has been
    /// activated, so nothing is callable yet (the runtime counterpart of
    /// [`crate::extension::PluginStatus::Cold`]). Neither a failure nor a
    /// no-op — the caller must still reach the exact-call activation path.
    Cold,
    Mounted,
    Unmounted,
    Failed,
}

impl PluginRuntimeOutcome {
    /// Stable label, identical to the serde (`snake_case`) representation —
    /// the same rule [`crate::extension::PluginStatus::label`] follows, so a
    /// client can print this without inventing a second vocabulary.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NotAttempted => "not_attempted",
            Self::NotDiscovered => "not_discovered",
            Self::NoChange => "no_change",
            Self::Cold => "cold",
            Self::Mounted => "mounted",
            Self::Unmounted => "unmounted",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginControlPhase {
    Persistence,
    Reconcile,
    Cleanup,
}

/// One cleanup step, projected from the actual scope disposal report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCleanupStep {
    pub step: String,
    pub error: Option<String>,
}

/// A toggle is not an all-or-nothing runtime transaction: once `persisted`
/// is true, desired remains committed even if reconciliation fails.
/// `actual_state` currently uses the lifecycle row vocabulary (plus `failed`
/// and `not_discovered`); it must never be inferred from desired alone.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[must_use]
pub struct PluginControlOutcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    pub plugin_id: String,
    pub desired_enabled: bool,
    pub preference_changed: bool,
    pub persisted: bool,
    pub actual_state: String,
    /// No runtime-owner generation exists on the legacy mount path. Do not
    /// substitute a registry revision or the global tools provider generation.
    pub provider_generation: Option<u64>,
    pub operation_id: String,
    pub runtime_outcome: PluginRuntimeOutcome,
    pub error_phase: Option<PluginControlPhase>,
    pub error: Option<String>,
    pub cleanup_report: Vec<PluginCleanupStep>,
}

impl PluginControlOutcome {
    /// Compatibility meaning of change, without conflating failure with no-op.
    #[must_use]
    pub fn changed(&self) -> bool {
        self.preference_changed
            || matches!(
                self.runtime_outcome,
                // `Cold` is a real transition (disabled/unknown -> admitted
                // declaration); omitting it would report an enable as "no
                // change" while the durable preference and the row both moved.
                PluginRuntimeOutcome::Cold
                    | PluginRuntimeOutcome::Mounted
                    | PluginRuntimeOutcome::Unmounted
            )
    }
}

/// Error keeps the full outcome so RPC/tool callers can report partial commit.
///
/// The outcome is boxed. [`PluginControlOutcome`] is 144 bytes on its own, so
/// an inline field pushed the `Err` variant of every
/// `Result<_, PluginControlError>` in the control path past
/// `clippy::result_large_err`'s threshold, and that lint is a hard error in
/// CI (`cargo clippy -p alephcore -p aleph-desktop -- -D warnings`). Boxing
/// keeps `error.outcome` readable — field access auto-derefs — and leaves the
/// wire projection in `plugin_control_response` byte-identical, because
/// `Box<T>` serializes exactly like `T`.
#[derive(Debug, Clone, thiserror::Error)]
#[error("plugin control failed: {outcome:?}")]
pub struct PluginControlError {
    pub outcome: Box<PluginControlOutcome>,
}

/// Whether a plugin loads, and why not — [`PluginsConfig::activation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activation {
    /// An explicit `true`, or no preference on an origin that loads by default.
    Enabled,
    /// An explicit `false`: the operator turned it off.
    Disabled,
    /// No preference, on an origin that is off by default (a Claude Code
    /// install): nobody turned it off; nobody has turned it on.
    NotEnabled,
}

/// Per-plugin persisted preferences.
// `Eq` is deliberately absent: `settings` holds `toml::Value`, which can
// contain a float, and float equality is not reflexive.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PluginEntryConfig {
    /// `None` means "the operator never expressed a preference" — which is not
    /// the same as `Some(true)`. For a plugin Aleph installed only an explicit
    /// `Some(false)` suppresses it, so a config file that predates a newly
    /// installed plugin cannot accidentally disable it. A Claude Code install
    /// (`PluginOrigin::ClaudeCache`) is the other way round: `None` is off,
    /// and only an explicit `Some(true)` loads it
    /// ([`PluginsConfig::is_enabled_for`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,

    /// The operator's answers to the plugin's `config_schema`.
    ///
    /// A plugin could declare `config_schema` and `config_ui_hints` since the
    /// manifest types existed, and nothing could *set* a value: there was no
    /// store, no RPC, no tool, and the runtime received nothing.
    /// `validate_config_against_schema` had exactly one caller — the
    /// authoring-time linter, checking a sample `config.json` the author ships
    /// — so a declared schema was documentation, not a control. Both reference
    /// hosts treat per-plugin config as table stakes, and every non-trivial
    /// community plugin needs at least one value (an API key, an endpoint, a
    /// workspace root).
    ///
    /// `BTreeMap` for the same reason as `entries`: this file is one an
    /// operator reads and diffs, and it must not reshuffle itself on save.
    ///
    /// Secrets do **not** belong here. A value that a hint marks `sensitive`
    /// is stored as a `{{secret:NAME}}` reference into the vault, following
    /// the Hub install wizard's precedent — `plugins.toml` is plaintext.
    /// Those references are resolved on the runtime edge only; see
    /// [`crate::extension::plugin_secrets`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, toml::Value>,

    /// Whether the operator vouches for this plugin loading from an untrusted
    /// origin (`Workspace` / `Global` / `ClaudeCache`), when `[trust] enforce`
    /// is on.
    ///
    /// `None` — the usual state — means "never vouched for", which under
    /// enforcement is a refusal. Separate from `enabled` on purpose: disabling
    /// a plugin is "I don't want this right now", trusting it is "this code is
    /// allowed to run at all", and collapsing them would make re-enabling a
    /// plugin silently re-grant trust.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trusted: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) native_approval: Option<super::native::NativeApproval>,
}

/// Fleet-wide half of the owner trust policy.
///
/// Lives in `plugins.toml` rather than in a new `[extensions]` block in
/// `config.toml`: this file is already the plugin subsystem's durable operator
/// document, it is already loaded by `ExtensionManager`, and the per-plugin
/// half of the same decision is already an entry here. A second file would
/// have meant two places to look for one answer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginTrustConfig {
    /// `false` (the default) loads every plugin, which is what every install
    /// before this field did. `true` refuses `Workspace` / `Global` /
    /// `ClaudeCache` plugins that no entry marks `trusted`.
    ///
    /// Defaulting to off is not a judgement that enforcement is unimportant —
    /// it is that flipping it on by upgrade would silently stop loading
    /// plugins an operator installed on purpose, and a security control whose
    /// first act is to break a working install gets turned off, not adopted.
    #[serde(default)]
    pub enforce: bool,
}

/// Root document persisted as TOML at `<data_dir>/plugins.toml`.
///
/// `BTreeMap` (not `HashMap`) so the emitted file has a deterministic key
/// order — a config the operator may read and diff should not reshuffle itself
/// on every save.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PluginsConfig {
    #[serde(default)]
    pub entries: BTreeMap<String, PluginEntryConfig>,

    /// Preferences written for a particular canonical project and plugin ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub instances: BTreeMap<String, PluginEntryConfig>,

    /// Owner trust policy. See [`PluginTrustConfig`].
    #[serde(default)]
    pub trust: PluginTrustConfig,

    /// Executable and entrypoint selected by the Core operator for each native host.
    #[serde(
        default,
        skip_serializing_if = "super::native::NativeHostsConfig::is_empty"
    )]
    pub native_hosts: super::native::NativeHostsConfig,

    #[serde(flatten, default)]
    pub(crate) extra: BTreeMap<String, toml::Value>,
}

impl PluginsConfig {
    /// Path of the config for the current `ALEPH_HOME`.
    ///
    /// Goes through `utils::paths::get_data_dir` so it lands under the same
    /// root every other durable file uses; a hand-rolled `dirs::home_dir()`
    /// here is the bug `utils::paths::tests::no_hand_rolled_aleph_home_outside_the_allowlist`
    /// exists to catch.
    pub fn default_path() -> crate::error::Result<PathBuf> {
        Ok(crate::utils::paths::get_data_dir()?.join(PLUGINS_CONFIG_FILE))
    }

    /// Read the config.
    ///
    /// Defaults are returned for exactly one case: the file does not exist.
    /// A file that exists but cannot be read or parsed is an ERROR, never
    /// "no preferences recorded" — that direction silently switched owner
    /// trust enforcement OFF (the default document has `enforce = false`)
    /// and re-enabled every plugin the operator had refused, which is the
    /// one way a trust decision may not fail.
    ///
    /// The caller decides what an unreadable document means for the run (see
    /// [`Self::restricted_until_repaired`]); the loader only refuses to
    /// invent a document the operator did not write.
    pub fn load(path: &Path) -> crate::error::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(content) => toml::from_str(&content).map_err(|e| {
                crate::error::AlephError::config(format!("parse {}: {e}", path.display()))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(crate::error::AlephError::config(format!(
                "read {}: {e}",
                path.display()
            ))),
        }
    }

    /// The stand-in document for a `plugins.toml` that could not be read.
    ///
    /// Enforcement ON with an empty allowlist: `Bundled` and `Config`
    /// plugins still load (the operator put them there), and every
    /// workspace / global / Claude Cache plugin is refused until the
    /// operator repairs the file. The default document would be the wrong
    /// stand-in: it has `enforce = false`, i.e. "load everything", which is
    /// exactly the posture an unreadable trust document must not produce.
    #[must_use]
    pub fn restricted_until_repaired() -> Self {
        Self {
            trust: PluginTrustConfig { enforce: true },
            ..Self::default()
        }
    }

    /// Persist atomically through the repo-wide single source.
    ///
    /// `utils::atomic_write::atomic_write_file` (same-dir temp + fsync +
    /// rename) rather than a hand-rolled `fs::write`: a torn `plugins.toml`
    /// parses as "no preferences", i.e. it silently re-enables everything the
    /// operator disabled.
    pub async fn save(&self, path: &Path) -> crate::error::Result<()> {
        self.persist_preferences(path).await?;
        crate::sandbox::community::CommunityRegistry::reconcile_plugins(path, Some(self)).map_err(
            |error| {
                crate::error::AlephError::config(format!(
                    "Plugin preferences were saved, but sandbox reconciliation failed: {error}"
                ))
            },
        )
    }

    /// After this succeeds the manager must publish the new preferences even
    /// if the separate sandbox registry cannot be updated.
    pub(super) async fn persist_preferences(&self, path: &Path) -> crate::error::Result<()> {
        let content = toml::to_string_pretty(self).map_err(|e| {
            crate::error::AlephError::config(format!("serialize plugins.toml: {e}"))
        })?;
        crate::sandbox::community::CommunityRegistry::reconcile_plugins(path, None).map_err(
            |error| crate::error::AlephError::config(format!("sandbox plugin state: {error}")),
        )?;
        crate::utils::atomic_write::atomic_write_file(path, &content).await
    }

    /// Whether `plugin_id`, found at `origin`, should load. An id with no
    /// recorded preference falls back to its ORIGIN's default
    /// ([`PluginOrigin::enabled_by_default`]): everything Aleph installed
    /// loads; a Claude Code install stays off until one explicit enable. An
    /// explicit `true` / `false` wins everywhere.
    ///
    /// The one predicate — there is no origin-blind twin: a caller without
    /// an origin would answer "enabled" for a plugin that is off.
    ///
    /// [`PluginOrigin::enabled_by_default`]: crate::extension::PluginOrigin::enabled_by_default
    #[must_use]
    pub fn is_enabled_for(&self, plugin_id: &str, origin: crate::extension::PluginOrigin) -> bool {
        matches!(self.activation(plugin_id, origin), Activation::Enabled)
    }

    /// [`Self::is_enabled_for`] with the reason kept: an explicit `false` is
    /// the operator's disable; an absent preference on an origin that is off
    /// by default is "never enabled" — two different things to tell a reader.
    #[must_use]
    pub fn activation(
        &self,
        plugin_id: &str,
        origin: crate::extension::PluginOrigin,
    ) -> Activation {
        self.activation_for(&PluginInstanceKey::global(plugin_id), origin)
    }

    pub(crate) fn activation_for(
        &self,
        instance: &PluginInstanceKey,
        origin: crate::extension::PluginOrigin,
    ) -> Activation {
        let preference = self.entry(instance).and_then(|entry| entry.enabled);
        let legacy_denied = matches!(instance.scope, ScopeKey::Project(_))
            && self
                .entries
                .get(&instance.plugin_id)
                .and_then(|entry| entry.enabled)
                == Some(false);
        match preference.or(legacy_denied.then_some(false)) {
            Some(true) => Activation::Enabled,
            Some(false) => Activation::Disabled,
            None if origin.enabled_by_default() => Activation::Enabled,
            None => Activation::NotEnabled,
        }
    }

    pub(super) fn entry(&self, instance: &PluginInstanceKey) -> Option<&PluginEntryConfig> {
        match instance.scope {
            ScopeKey::Global => self.entries.get(&instance.plugin_id),
            ScopeKey::Project(_) => self.instances.get(&instance.preference_key()),
        }
    }

    /// Opening a checkout is not an installation. Only a vouch made for
    /// this exact package can authorize a newly discovered project plugin.
    pub(super) fn directory_approved(&self, instance: &PluginInstanceKey) -> bool {
        matches!(instance.scope, ScopeKey::Project(_))
            && self.entry(instance).and_then(|entry| entry.trusted) == Some(true)
    }

    pub(super) fn set_native_approval(
        &mut self,
        instance: &PluginInstanceKey,
        approval: super::native::NativeApproval,
    ) -> bool {
        let entry = self.entry_mut(instance);
        if entry.native_approval.as_ref() == Some(&approval) {
            return false;
        }
        entry.native_approval = Some(approval);
        true
    }

    pub(super) fn native_approval(
        &self,
        instance: &PluginInstanceKey,
    ) -> Option<&super::native::NativeApproval> {
        self.entry(instance).and_then(|entry| {
            (entry.enabled == Some(true) && entry.trusted != Some(false))
                .then_some(entry.native_approval.as_ref())
                .flatten()
        })
    }

    fn entry_mut(&mut self, instance: &PluginInstanceKey) -> &mut PluginEntryConfig {
        let entries = match instance.scope {
            ScopeKey::Global => &mut self.entries,
            ScopeKey::Project(_) => &mut self.instances,
        };
        entries.entry(instance.preference_key()).or_default()
    }

    /// Materialise the runtime owner-trust policy from this document.
    ///
    /// The single place the two halves — the `[trust] enforce` switch and the
    /// per-entry `trusted` flags — become one `OwnerTrustPolicy`. Callers that
    /// need the policy ask here rather than assembling it themselves; two
    /// assembly sites would be two answers to "may this plugin load".
    #[must_use]
    pub fn owner_trust_policy(&self) -> crate::extension::plugin_trust::OwnerTrustPolicy {
        if !self.trust.enforce {
            return crate::extension::plugin_trust::OwnerTrustPolicy::permissive();
        }
        crate::extension::plugin_trust::OwnerTrustPolicy::restrictive(
            self.entries
                .iter()
                .filter(|(_, e)| e.trusted == Some(true))
                .map(|(id, _)| id.clone()),
        )
        .with_project_allowlist(
            self.instances
                .iter()
                .filter(|(_, entry)| entry.trusted == Some(true))
                .map(|(selector, _)| selector.clone()),
        )
    }

    /// Record that the operator does (or does not) vouch for this plugin.
    ///
    /// Returns `true` when the stored value changed, so a no-op skips the disk
    /// write — same contract as [`Self::set_enabled`].
    pub fn set_trusted(&mut self, plugin_id: &str, trusted: bool) -> bool {
        self.set_trusted_for(&PluginInstanceKey::global(plugin_id), trusted)
    }

    pub(crate) fn set_trusted_for(&mut self, instance: &PluginInstanceKey, trusted: bool) -> bool {
        let entry = self.entry_mut(instance);
        let withdrawn = !trusted && entry.native_approval.take().is_some();
        let changed = entry.trusted != Some(trusted);
        entry.trusted = Some(trusted);
        changed || withdrawn
    }

    /// Turn allowlist enforcement on or off. Returns `true` when it changed.
    pub fn set_trust_enforced(&mut self, enforce: bool) -> bool {
        if self.trust.enforce == enforce {
            return false;
        }
        self.trust.enforce = enforce;
        true
    }

    /// Record a preference. Returns `true` when the stored value changed, so
    /// callers can skip a disk write (and a projection rebuild) on a no-op
    /// toggle.
    pub fn set_enabled(&mut self, plugin_id: &str, enabled: bool) -> bool {
        self.set_enabled_for(&PluginInstanceKey::global(plugin_id), enabled)
    }

    pub(crate) fn set_enabled_for(&mut self, instance: &PluginInstanceKey, enabled: bool) -> bool {
        let entry = self.entry_mut(instance);
        let withdrawn = !enabled && entry.native_approval.take().is_some();
        let changed = entry.enabled != Some(enabled);
        entry.enabled = Some(enabled);
        changed || withdrawn
    }

    /// This plugin's stored configuration, as JSON.
    ///
    /// JSON because that is the shape everything downstream speaks: the
    /// schema it is validated against is a JSON Schema, the WASM guest reads
    /// it through Extism's config, and the RPC face returns it verbatim.
    #[must_use]
    pub fn settings_json(&self, plugin_id: &str) -> serde_json::Value {
        self.settings_json_for(&PluginInstanceKey::global(plugin_id))
    }

    pub(crate) fn settings_json_for(&self, instance: &PluginInstanceKey) -> serde_json::Value {
        let Some(entry) = self.entry(instance) else {
            return serde_json::Value::Object(serde_json::Map::new());
        };
        let mut map = serde_json::Map::new();
        for (key, value) in &entry.settings {
            match serde_json::to_value(value) {
                Ok(v) => {
                    map.insert(key.clone(), v);
                }
                Err(e) => tracing::warn!(
                    plugin_id = %instance.plugin_id, key, error = %e,
                    "plugin setting could not be represented as JSON; skipped"
                ),
            }
        }
        serde_json::Value::Object(map)
    }

    /// Replace this plugin's configuration. Returns `true` when the stored
    /// value changed, so a no-op write skips the disk round-trip.
    ///
    /// Validation against the plugin's `config_schema` belongs to the caller —
    /// this type does not know which manifest the id refers to, and doing the
    /// lookup here would give the store a second reason to read the plugin
    /// registry.
    pub fn set_settings(
        &mut self,
        plugin_id: &str,
        settings: BTreeMap<String, toml::Value>,
    ) -> bool {
        self.set_settings_for(&PluginInstanceKey::global(plugin_id), settings)
    }

    pub(crate) fn set_settings_for(
        &mut self,
        instance: &PluginInstanceKey,
        settings: BTreeMap<String, toml::Value>,
    ) -> bool {
        let entry = self.entry_mut(instance);
        if entry.settings == settings {
            return false;
        }
        entry.settings = settings;
        true
    }

    /// Drop a plugin's row — called on uninstall so a later re-install of the
    /// same id does not silently inherit a stale `enabled = false`.
    ///
    /// This is the plugin twin of the usage-row forget on uninstall: "the
    /// leftover will be swept up later" only holds for things that changed
    /// name, and a same-id reinstall is never an orphan.
    pub fn forget(&mut self, plugin_id: &str) -> bool {
        self.forget_instance(&PluginInstanceKey::global(plugin_id))
    }

    pub(crate) fn forget_instance(&mut self, instance: &PluginInstanceKey) -> bool {
        match instance.scope {
            ScopeKey::Global => self.entries.remove(&instance.plugin_id).is_some(),
            ScopeKey::Project(_) => self.instances.remove(&instance.preference_key()).is_some(),
        }
    }
}

/// Drop **every** sidecar row a plugin owns. Call this from each uninstall
/// path, immediately after the install tree is removed.
///
/// # Why a chokepoint and not two calls per site
///
/// There are three places that delete a plugin directory — the gateway
/// `plugins.uninstall` handler, `extensions.uninstall`, and the `aleph-server
/// plugins uninstall` command — and each one had to remember, on its own, that
/// the usage row needs forgetting. Adding a second thing to forget (the
/// activation preference) without a chokepoint means the next author has to
/// remember two, then three; the failure is silent both ways round
/// (a same-id reinstall silently inherits `enabled = false`, or a stale usage
/// row makes a brand-new plugin look like a long-serving idle one).
///
/// The census that enforces this already existed and is **not** duplicated
/// here: `tools::usage::store::tests::every_plugin_removal_site_forgets_its_usage_row`
/// walks every `fn` whose signature names an uninstall, requires it to touch
/// `default_plugins_dir()` + `remove_dir_all`, and fails when it does not drop
/// the sidecars. It is function-scoped (a file-scoped version flags the install
/// rollback path, which must *not* forget — an in-place upgrade is the same
/// plugin, and wiping its history reports a long-serving plugin as brand new).
pub async fn forget_plugin_sidecars(plugin_id: &str) {
    crate::tools::usage::forget_plugin(plugin_id);
    let directory = crate::extension::default_plugins_dir().join(plugin_id);
    if !directory.exists() {
        if let Err(error) =
            crate::sandbox::community::CommunityRegistry::uninstall_plugin(&directory)
        {
            tracing::warn!(plugin_id, %error, "Failed to withdraw sandbox plugin");
        }
    }

    // At most one manager exists per process, so exactly one writer touches
    // `plugins.toml`: the manager when it is up (it also owns the in-memory
    // copy, which would otherwise re-save the removed row), the file directly
    // when it is not (the CLI path runs without one).
    if let Some(manager) = crate::extension::try_extension_manager() {
        manager.forget_plugin_preference(plugin_id).await;
        return;
    }
    let Ok(path) = PluginsConfig::default_path() else {
        return;
    };
    let mut config = match PluginsConfig::load(&path) {
        Ok(config) => config,
        Err(e) => {
            // The document exists but cannot be read or parsed. Saving now
            // would overwrite the operator's trust decisions with a fresh
            // default document, so leave the file alone and say why.
            tracing::warn!(
                plugin_id, error = %e,
                "plugins config unreadable; leaving it untouched instead of dropping the preference"
            );
            return;
        }
    };
    if config.forget(plugin_id) {
        if let Err(e) = config.save(&path).await {
            tracing::warn!(plugin_id, error = %e, "failed to drop plugin preference on uninstall");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension::types::PluginOrigin;

    #[test]
    fn directory_layers_require_explicit_instance_trust_even_when_legacy_policy_is_permissive() {
        let package =
            |root: &str| PluginInstanceKey::new(ScopeKey::Project(root.into()), "shared".into());
        let outer = package("/outer");
        let inner = package("/outer/inner");
        let mut config = PluginsConfig::default();
        config.set_trusted("shared", true);
        config.set_enabled_for(&inner, true);
        assert!(!config.directory_approved(&inner));
        config.set_trusted_for(&outer, true);
        assert!(config.directory_approved(&outer));
        assert!(!config.directory_approved(&inner));
        config.set_trusted_for(&outer, false);
        assert!(!config.directory_approved(&outer));
    }

    #[test]
    fn scoped_policy_preserves_legacy_denial_without_inheriting_allowance_or_settings() {
        use std::path::PathBuf;

        let id = "same-id";
        let global = PluginInstanceKey::global(id);
        let project_a = PluginInstanceKey::new(ScopeKey::Project(PathBuf::from("/a")), id.into());
        let project_b = PluginInstanceKey::new(ScopeKey::Project(PathBuf::from("/b")), id.into());
        let mut config: PluginsConfig = toml::from_str(
            "[trust]\nenforce=true\n[entries.same-id]\nenabled=false\ntrusted=true\n[entries.same-id.settings]\nvalue='global'\n",
        ).unwrap();
        assert!(config
            .owner_trust_policy()
            .allows_instance(&global, PluginOrigin::Global));
        assert!(!config
            .owner_trust_policy()
            .allows_instance(&project_a, PluginOrigin::Workspace));
        assert_eq!(
            config.activation_for(&project_a, PluginOrigin::Workspace),
            Activation::Disabled
        );
        assert_eq!(
            config.settings_json_for(&global),
            serde_json::json!({"value": "global"})
        );
        assert_eq!(config.settings_json_for(&project_a), serde_json::json!({}));
        config.set_trusted_for(&project_a, true);
        config.set_settings_for(
            &project_a,
            BTreeMap::from([("value".into(), toml::Value::String("a".into()))]),
        );
        assert_eq!(
            config.activation_for(&project_a, PluginOrigin::Workspace),
            Activation::Disabled
        );
        config.set_enabled_for(&project_a, true);
        let restored: PluginsConfig = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert!(restored
            .owner_trust_policy()
            .allows_instance(&project_a, PluginOrigin::Workspace));
        assert!(!restored
            .owner_trust_policy()
            .allows_instance(&project_b, PluginOrigin::Workspace));
        assert_eq!(
            restored.activation_for(&project_a, PluginOrigin::Workspace),
            Activation::Enabled
        );
        assert_eq!(
            restored.activation_for(&project_b, PluginOrigin::Workspace),
            Activation::Disabled
        );
        assert_eq!(
            restored.settings_json_for(&project_a),
            serde_json::json!({"value": "a"})
        );
        assert_eq!(
            restored.settings_json_for(&project_b),
            serde_json::json!({})
        );
    }

    #[tokio::test]
    async fn scoped_preferences_follow_canonical_root_on_restart() {
        let temp = tempfile::tempdir().unwrap();
        let original = temp.path().join("original");
        let copied = temp.path().join("copied");
        let moved = temp.path().join("moved");
        std::fs::create_dir_all(original.join("nested")).unwrap();
        std::fs::create_dir_all(&copied).unwrap();
        let instance =
            |root: &Path| PluginInstanceKey::new(ScopeKey::project(root), "sample".into());
        let path = temp.path().join(PLUGINS_CONFIG_FILE);
        let mut config: PluginsConfig =
            toml::from_str("[entries.sample]\nenabled=true\n[foreign]\nname='preserved'\n")
                .unwrap();
        config.set_enabled_for(&instance(&original), false);
        config.save(&path).await.unwrap();
        let restored = PluginsConfig::load(&path).unwrap();
        assert_eq!(restored.extra, config.extra);
        assert_eq!(
            restored.activation_for(
                &instance(&original.join("nested/..")),
                PluginOrigin::Workspace
            ),
            Activation::Disabled
        );
        std::fs::rename(&original, &moved).unwrap();
        for root in [&copied, &moved] {
            assert_eq!(
                restored.activation_for(&instance(root), PluginOrigin::Workspace),
                Activation::Enabled
            );
        }
        assert_eq!(restored.entries["sample"].enabled, Some(true));
    }

    #[test]
    fn absent_preference_means_enabled() {
        let cfg = PluginsConfig::default();
        assert!(cfg.is_enabled_for("never-heard-of-it", PluginOrigin::Global));
    }

    #[test]
    fn absent_means_disabled_only_for_the_claude_cache_origin() {
        let cfg = PluginsConfig::default();
        assert!(cfg.is_enabled_for("x", PluginOrigin::Global));
        assert!(cfg.is_enabled_for("x", PluginOrigin::Workspace));
        assert!(
            !cfg.is_enabled_for("x", PluginOrigin::ClaudeCache),
            "a Claude Code install is not an Aleph opt-in"
        );
        let mut cfg = PluginsConfig::default();
        assert!(cfg.set_enabled("x", true));
        assert!(
            cfg.is_enabled_for("x", PluginOrigin::ClaudeCache),
            "one explicit verb turns it on"
        );
        assert!(cfg.set_enabled("x", false));
        assert!(
            !cfg.is_enabled_for("x", PluginOrigin::Global),
            "explicit false still wins everywhere"
        );
    }

    #[test]
    fn for_an_aleph_origin_an_explicit_false_is_the_only_thing_that_disables() {
        let mut cfg = PluginsConfig::default();
        // A row that exists but records no preference must not disable.
        cfg.entries.insert(
            "noisy".into(),
            PluginEntryConfig {
                enabled: None,
                ..Default::default()
            },
        );
        assert!(cfg.is_enabled_for("noisy", PluginOrigin::Global));

        cfg.set_enabled("noisy", false);
        assert!(!cfg.is_enabled_for("noisy", PluginOrigin::Global));
        cfg.set_enabled("noisy", true);
        assert!(cfg.is_enabled_for("noisy", PluginOrigin::Global));
    }

    #[test]
    fn set_enabled_reports_whether_it_changed_anything() {
        let mut cfg = PluginsConfig::default();
        assert!(cfg.set_enabled("p", false), "first write changes state");
        assert!(!cfg.set_enabled("p", false), "same value is a no-op");
        assert!(cfg.set_enabled("p", true), "flipping back changes state");
    }

    #[test]
    fn forget_removes_the_row_so_a_reinstall_starts_clean() {
        let mut cfg = PluginsConfig::default();
        cfg.set_enabled("gone", false);
        assert!(cfg.forget("gone"));
        assert!(!cfg.forget("gone"), "second forget is a no-op");
        assert!(
            cfg.is_enabled_for("gone", PluginOrigin::Global),
            "a same-id reinstall must not inherit the old disable"
        );
    }

    #[tokio::test]
    async fn roundtrip_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PLUGINS_CONFIG_FILE);

        let mut cfg = PluginsConfig::default();
        cfg.set_enabled("alpha", false);
        cfg.set_enabled("beta", true);
        cfg.save(&path).await.unwrap();

        let loaded = PluginsConfig::load(&path).unwrap();
        assert_eq!(loaded, cfg);
        assert!(!loaded.is_enabled_for("alpha", PluginOrigin::Global));
        assert!(loaded.is_enabled_for("beta", PluginOrigin::Global));
    }

    /// A corrupt document is an ERROR, not "no preferences recorded".
    ///
    /// Degrading to the defaults used to be the documented behaviour, and it
    /// was the bug: the default document has `enforce = false`, so an
    /// unreadable trust document silently switched owner-trust enforcement
    /// OFF and re-enabled every plugin the operator had refused — the one
    /// direction a trust decision may not fail in.
    #[test]
    fn a_corrupt_file_is_an_error_not_a_degradation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PLUGINS_CONFIG_FILE);
        std::fs::write(&path, "this is not toml {{{").unwrap();

        assert!(
            PluginsConfig::load(&path).is_err(),
            "a corrupt config must not be read as 'no preferences recorded'"
        );
    }

    /// The stand-in the manager runs with while the document is unreadable:
    /// enforcement ON with an empty allowlist.
    ///
    /// The default document would be the wrong stand-in — `enforce = false`
    /// is "load everything", which is exactly what an unreadable trust
    /// document must not produce.
    #[test]
    fn the_restricted_stand_in_refuses_unvouched_plugins() {
        let policy = PluginsConfig::restricted_until_repaired().owner_trust_policy();
        assert!(!policy.allows("stray", PluginOrigin::Global));
        assert!(!policy.allows("stray", PluginOrigin::Workspace));
        assert!(!policy.allows("stray", PluginOrigin::ClaudeCache));
        // Bundled and Config plugins are there because the operator put them
        // there; enforcement is about directories anyone can drop a tree into.
        assert!(policy.allows("bundled", PluginOrigin::Bundled));
        assert!(policy.allows("configured", PluginOrigin::Config));
    }

    #[test]
    fn a_missing_file_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = PluginsConfig::load(&dir.path().join("absent.toml")).unwrap();
        assert_eq!(loaded, PluginsConfig::default());
    }

    // ---- owner trust ----

    /// The default posture must be exactly what every install had before the
    /// field existed. A security control whose first act is to stop loading
    /// plugins the operator installed on purpose gets switched off, not
    /// adopted.
    #[test]
    fn trust_is_not_enforced_by_default() {
        let policy = PluginsConfig::default().owner_trust_policy();
        assert!(policy.allows("anything", PluginOrigin::Global));
        assert!(policy.allows("anything", PluginOrigin::Workspace));
    }

    #[test]
    fn enforcing_refuses_an_unvouched_workspace_or_global_plugin() {
        let mut cfg = PluginsConfig::default();
        assert!(cfg.set_trust_enforced(true));
        let policy = cfg.owner_trust_policy();
        assert!(!policy.allows("stray", PluginOrigin::Global));
        assert!(!policy.allows("stray", PluginOrigin::Workspace));
        // Bundled and Config plugins are there because the operator put them
        // there; enforcement is about directories anyone can drop a tree into.
        assert!(policy.allows("stray", PluginOrigin::Bundled));
        assert!(policy.allows("stray", PluginOrigin::Config));
    }

    #[test]
    fn a_vouched_plugin_loads_under_enforcement() {
        let mut cfg = PluginsConfig::default();
        cfg.set_trust_enforced(true);
        assert!(cfg.set_trusted("vouched", true));
        let policy = cfg.owner_trust_policy();
        assert!(policy.allows("vouched", PluginOrigin::Global));
        assert!(!policy.allows("other", PluginOrigin::Global));
    }

    /// `trusted` and `enabled` are separate answers to separate questions.
    ///
    /// Collapsing them would mean re-enabling a plugin silently re-granted
    /// permission for it to run at all — the operator's "not right now" read
    /// as "and I still vouch for this code".
    #[test]
    fn disabling_a_plugin_does_not_withdraw_trust_and_untrusting_does_not_disable() {
        let mut cfg = PluginsConfig::default();
        cfg.set_trust_enforced(true);
        cfg.set_trusted("p", true);
        cfg.set_enabled("p", false);
        assert!(
            cfg.owner_trust_policy().allows("p", PluginOrigin::Global),
            "disabling must not withdraw trust"
        );

        cfg.set_trusted("p", false);
        assert!(
            !cfg.is_enabled_for("p", PluginOrigin::Global),
            "untrusting must not change the enable preference"
        );
    }

    /// Both halves must survive a save/load round-trip: a policy that resets
    /// to permissive on restart is not a policy.
    #[tokio::test]
    async fn the_trust_policy_survives_a_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PLUGINS_CONFIG_FILE);

        let mut cfg = PluginsConfig::default();
        cfg.set_trust_enforced(true);
        cfg.set_trusted("vouched", true);
        cfg.save(&path).await.unwrap();

        let loaded = PluginsConfig::load(&path).unwrap();
        let policy = loaded.owner_trust_policy();
        assert!(policy.allows("vouched", PluginOrigin::Global));
        assert!(!policy.allows("stray", PluginOrigin::Global));
    }

    /// A `plugins.toml` written before `[trust]` existed must keep loading
    /// every plugin — the upgrade path for every install that has one.
    #[test]
    fn a_config_predating_the_trust_table_stays_permissive() {
        let text = "[entries.foo]\nenabled = true\n";
        let cfg: PluginsConfig = toml::from_str(text).unwrap();
        assert!(cfg.owner_trust_policy().allows("foo", PluginOrigin::Global));
        assert!(cfg.owner_trust_policy().allows("bar", PluginOrigin::Global));
    }
}
