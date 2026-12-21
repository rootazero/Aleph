//! Configuration loading logic
//!
//! This module handles loading configuration from TOML files.

use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use crate::config::Config;
use crate::error::{AlephError, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::{debug, error, info, warn};

fn without_snapshot_installation(path: &Path, contents: String) -> Result<String> {
    let mut document = contents.parse::<toml::Table>().map_err(|err| {
        AlephError::invalid_config(format!(
            "Failed to parse config file {}: {err}",
            path.display()
        ))
    })?;
    let installation = document
        .get_mut("desktop")
        .and_then(toml::Value::as_table_mut)
        .and_then(|desktop| desktop.remove("offline_stt"));
    if installation.is_none() {
        return Ok(contents);
    }
    toml::to_string(&document).map_err(|err| {
        AlephError::invalid_config(format!("Failed to read rollback snapshot: {err}"))
    })
}

/// The config file this process was told to use, if `--config` named one.
/// Write-once so that no code path can move the file out from under a
/// consumer that already cached it (`ConfigPatcher`, `AgentManager`, the
/// config watcher all hold their own copy).
///
/// `IndistinguishableDefault`, derived from [`Config::effective_path`], whose
/// last line is `.unwrap_or_else(Self::default_path)`. An uninstalled handle is
/// therefore byte-identical to "nobody passed `--config`", and the failure it
/// hides is the one the setter's own doc describes as already having happened
/// once: the server running on the operator's file while every other reader
/// reads `~/.aleph/config.toml`. A doctor that parses "the config file" parses
/// one nothing is using, and says so with confidence.
static EFFECTIVE_CONFIG_PATH: CapabilitySlot<PathBuf> = CapabilitySlot::new(
    "config/effective-path",
    MissingSemantics::IndistinguishableDefault {
        reads_as: "the default ~/.aleph config path, even when --config named another",
    },
);

/// The handle above, type-erased for the roster — see
/// [`crate::spend::global_ledger_slot`] for why this shape.
pub(crate) const fn effective_config_path_slot() -> &'static dyn SlotStatus {
    &EFFECTIVE_CONFIG_PATH
}

/// Typed shadow of `[security.ssrf]` — the strongly-typed
/// `SecurityConfig` schema lives in the gateway layer, so we mirror the
/// fields the Panel writes back into a private deserialise target here
/// rather than reverse-depend on `gateway`. Lives only for the duration
/// of [`apply_security_ssrf_overrides`].
#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct SecuritySsrfOverrides {
    enabled: Option<bool>,
    allow_tool_private_network: Option<bool>,
    // Retired webhook policy from older desktop configs. It never grants
    // access under the current policy, even if the old value was true.
    allow_webhook_private_network: Option<bool>,
    max_redirects: Option<i64>,
    allowed_hosts: Option<Vec<String>>,
    blocked_hosts: Option<Vec<String>>,
    strip_auth_on_cross_origin: Option<bool>,
}

static FIRST_AI_REQUIRED: AtomicBool = AtomicBool::new(false);

impl Config {
    /// Get the default config path using unified directory
    ///
    /// Returns unified path for all platforms:
    /// - All platforms: ~/.aleph/config.toml
    #[must_use]
    pub fn default_path() -> PathBuf {
        crate::utils::paths::get_config_dir()
            .map_or_else(|_| PathBuf::from("config.toml"), |d| d.join("config.toml"))
    }

    /// Pin the config file this process reads and writes.
    ///
    /// Call once, immediately after argv parsing, when `--config <path>` was
    /// given. `--config` used to reach [`crate::gateway::GatewayConfig`]'s
    /// loader and stop there, so the server ran on the operator's file while
    /// `ConfigPatcher`, `AgentManager` and every [`Self::load`] caller kept
    /// reading `~/.aleph/config.toml` — the Panel reported the default file's
    /// `[gateway] host` as the live one, and wrote every setting back into a
    /// file nothing read.
    ///
    /// # Errors
    ///
    /// Returns the rejected path if a pin is already in place. A late second
    /// pin must lose rather than win: by then the first path has been handed
    /// to consumers that keep their own copy of it, so moving it would only
    /// split the process across two files again.
    pub fn set_effective_path(path: PathBuf) -> std::result::Result<(), PathBuf> {
        // The clone exists to keep this signature: `CapabilitySlot::install`
        // consumes the value and answers a bool, while the `Err(PathBuf)` here
        // is the REJECTED path and `main.rs` prints it. Migrating the handle
        // must be invisible from outside, so the echo is reconstructed rather
        // than the caller changed. One clone, once, on the argv path.
        let rejected = path.clone();
        if EFFECTIVE_CONFIG_PATH.install(path) {
            Ok(())
        } else {
            Err(rejected)
        }
    }

    /// Record that argv parsing reached this slot with no `--config` to pin.
    ///
    /// The absence and the pin read identically through [`Self::effective_path`]
    /// (see this slot's `reads_as`), so an operator debugging "my `--config`
    /// was ignored" cannot tell "no flag was passed" from "the flag was passed
    /// and the pin never happened". This is what separates them. `because` is
    /// quoted verbatim to an operator.
    ///
    /// ⚠️ NOT for [`Self::set_effective_path`]'s own `Err(rejected)` arm: that
    /// means a pin is already in place, which is the opposite of a decline.
    pub fn decline_effective_path(because: &'static str) {
        EFFECTIVE_CONFIG_PATH.decline(because);
    }

    /// The config file this process reads and writes: the `--config` override
    /// once [`Self::set_effective_path`] has pinned one, else
    /// [`Self::default_path`].
    ///
    /// Prefer this over [`Self::default_path`] anywhere the *live* config file
    /// is meant — `default_path` is now only the fallback and the answer to
    /// "where would config live if nobody said otherwise".
    #[must_use]
    pub fn effective_path() -> PathBuf {
        EFFECTIVE_CONFIG_PATH
            .get()
            .cloned()
            .unwrap_or_else(Self::default_path)
    }

    /// Load configuration from a TOML file
    ///
    /// # Arguments
    /// * `path` - Path to the config file
    ///
    /// # Returns
    /// * `Ok(Config)` - Successfully loaded config
    /// * `Err(AlephError::InvalidConfig)` - File doesn't exist or parsing failed
    ///
    /// # Example
    /// ```rust,ignore
    /// use alephcore::config::Config;
    ///
    /// let config = Config::load_from_file("config.toml").unwrap();
    /// ```
    pub fn load_from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        Self::parse_config(path, Self::read_required(path)?)
    }

    fn parse_config(path: &Path, contents: String) -> Result<Self> {
        let (config, dead_keys) = Self::parse_file(path, contents, false)?;
        for key in &dead_keys {
            warn!(
                path = %path.display(),
                key = %key,
                "Config key reaches no code: it parses and is then discarded. \
                 Check the section it belongs under, or delete it."
            );
        }
        Ok(config)
    }

    /// Load configuration from a TOML file, and report which of its keys
    /// reached no code.
    ///
    /// The second element lists dotted key paths that parsed and were then
    /// discarded — a misplaced section (`[browser]` rather than
    /// `[general.browser]`), a typo, or a knob retired without an entry in
    /// `config::dead_keys`. It is deliberately not an error: `Config`
    /// tolerates unknown keys so that an old file still boots, and this only
    /// makes that tolerance visible.
    ///
    /// [`Self::load_from_file`] wraps this and logs the paths. Doctor's
    /// `core/config-parse` check calls this one directly, so its finding and
    /// the log line come from the same scan rather than two copies of "what
    /// counts as dead".
    ///
    /// # Errors
    ///
    /// Same as [`Self::load_from_file`] — a missing, unreadable, unparseable
    /// or invalid config file.
    pub fn load_from_file_reporting_dead_keys<P: AsRef<Path>>(
        path: P,
    ) -> Result<(Self, Vec<String>)> {
        let path = path.as_ref();
        Self::parse_file(path, Self::read_required(path)?, false)
    }

    pub(super) fn load_rollback_snapshot(path: &Path) -> Result<Self> {
        Self::parse_file(path, Self::read_required(path)?, true).map(|(config, _)| config)
    }

    fn read_required(path: &Path) -> Result<String> {
        Self::read_optional(path)?.ok_or_else(|| {
            AlephError::invalid_config(format!("Config file not found: {}", path.display()))
        })
    }

    fn read_optional(path: &Path) -> Result<Option<String>> {
        match fs::read_to_string(path) {
            Ok(contents) => Ok(Some(contents)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(AlephError::invalid_config(format!(
                "Failed to read config file {}: {e}",
                path.display()
            ))),
        }
    }

    fn parse_file(
        path: &Path,
        contents: String,
        rollback_snapshot: bool,
    ) -> Result<(Self, Vec<String>)> {
        debug!(
            path = %path.display(),
            size_bytes = contents.len(),
            "Config file read successfully, parsing TOML"
        );

        let config_dir = crate::utils::paths::get_config_dir().ok();

        // Load defaults override BEFORE parsing config.toml
        // because serde calls fn default_*() during deserialization,
        // and those functions need to read from the defaults-override slot.
        // ⚠️ DELIBERATELY UNSTAMPED — no `else { decline(..) }` here.
        //
        // This is one of two conditional installs of `DEFAULTS_OVERRIDE`; the
        // other is on `Self::load`'s no-config-file path below. They are
        // mutually exclusive within one call, and that is NOT enough:
        // `Config::load` runs many times per process, so "config dir missing on
        // the first load, present on a later one" reaches decline-then-install
        // in a single process lifetime — the sequence
        // `capability::Outcome` cannot describe (first writer wins, so the
        // stamp would keep saying `Declined` about an installed handle). A
        // `because` an operator reads about a state the process already left is
        // worse than the silence. Pinned by
        // `capability::mod::tests::decline_then_install_is_the_one_pair_this_type_cannot_describe`.
        if let Some(ref dir) = config_dir {
            let defaults_path = dir.join("defaults.toml");
            let defaults = crate::config::defaults_override::load_defaults_override(&defaults_path);
            crate::config::defaults_override::init_defaults_override(defaults);
        }

        // Compare the final migrated string against the ORIGINAL file contents:
        // comparing against the intermediate (post-mcp-builtin) string would
        // miss the case where only the [mcp.builtin] migration fired, leaving
        // it unpersisted and re-run on every load.
        let migrated_contents = Self::migrate_mcp_builtin_in_toml(&contents)?;
        let migrated = migrated_contents != contents;
        let contents = if rollback_snapshot {
            without_snapshot_installation(path, migrated_contents)?
        } else {
            migrated_contents
        };

        // Parse TOML. Routed through `dead_keys` rather than `toml::from_str`
        // so that the keys serde discards are named instead of vanishing —
        // `Config` does not `deny_unknown_fields`, so a misplaced section
        // parses exactly like a working one.
        let (mut config, dead_keys): (Self, Vec<String>) =
            crate::config::dead_keys::deserialize_reporting_dead_keys(&contents).map_err(|e| {
                error!(path = %path.display(), error = %e, "Failed to parse config TOML");
                AlephError::invalid_config(format!(
                    "Failed to parse config file {}: {}",
                    path.display(),
                    e
                ))
            })?;

        // Bridge: `[security.ssrf]` is the user-facing TOML path (managed by
        // the Panel security_config admin), but `WebFetchTool` reads from
        // `Config.ssrf`. Without this copy, `[security.ssrf].allowed_hosts`
        // is silently dead — Panel saves it, code never honours it.
        Self::apply_security_ssrf_overrides(&mut config, &contents)?;

        // Bridge: honour `[policies.metrics]` in the live `StageTimer`. Without
        // this, `warning_multiplier` / `enable_logging` / `enable_warnings` are
        // silently dead — the timer uses compiled defaults. Same class of fix as
        // the ssrf bridge above; write-once, mirroring `defaults_override`.
        crate::metrics::init_metrics_runtime(&config.policies.metrics);

        debug!(
            path = %path.display(),
            providers_count = config.providers.len(),
            rules_count = config.rules.len(),
            "Config parsed successfully, merging builtin rules"
        );

        // Merge builtin rules with user rules
        // Builtin rules (/search, /mcp, /skill) should be prepended to user rules
        // unless user has defined a rule with the same regex pattern
        config.merge_builtin_rules();

        // Load presets override from ~/.aleph/presets.toml
        if let Some(ref dir) = config_dir {
            let presets_path = dir.join("presets.toml");
            config.presets_override =
                crate::config::presets_override::load_presets_override(&presets_path);
        }

        debug!(
            path = %path.display(),
            rules_count = config.rules.len(),
            "Builtin rules merged, checking for migrations"
        );

        crate::config::types::voice_local::normalize_voice_local(&mut config);
        config.migrate_fetch();
        crate::config::validate::normalize_default_provider(&mut config);

        config.validate()?;

        if migrated && !rollback_snapshot {
            // Persist only the sections the migrations touch. A full
            // `save_to_file` re-serializes `Config` and silently drops
            // top-level sections that are not `Config` fields (e.g.
            // `[gateway]`, which other subsystems parse from this same file).
            if let Err(e) = config.save_incremental_to_file(path, &["tools", "mcp", "memory"]) {
                warn!(path = %path.display(), error = %e, "Failed to save migrated config");
            } else {
                info!(path = %path.display(), "Saved migrated config to file");
            }
        }

        info!(
            path = %path.display(),
            providers_count = config.providers.len(),
            rules_count = config.rules.len(),
            memory_enabled = config.memory.enabled,
            embedding_providers_count = config.memory.embedding.providers.len(),
            active_embedding_provider = %config.memory.embedding.active_provider_id,
            "Config loaded and validated successfully"
        );

        Ok((config, dead_keys))
    }

    /// Load configuration from this process's effective path — the `--config`
    /// file when one was pinned, else ~/.aleph/config.toml
    /// Falls back to default config if file doesn't exist
    ///
    /// # Returns
    /// * `Ok(Config)` - Successfully loaded config or default config
    /// * `Err(AlephError::InvalidConfig)` - File exists but parsing failed
    ///
    /// # Example
    /// ```rust,ignore
    /// use alephcore::config::Config;
    ///
    /// let config = Config::load().unwrap();
    /// ```
    pub fn load() -> Result<Self> {
        Self::load_effective(&Self::effective_path(), false, &FIRST_AI_REQUIRED)
    }

    /// Desktop startup defers creating config.toml until the first AI is saved.
    pub fn load_for_desktop() -> Result<Self> {
        Self::load_effective(&Self::effective_path(), true, &FIRST_AI_REQUIRED)
    }

    #[must_use]
    pub fn first_ai_required() -> bool {
        FIRST_AI_REQUIRED.load(Ordering::Acquire)
    }

    /// Called after the first verified AI configuration has been persisted.
    pub fn finish_first_ai() {
        FIRST_AI_REQUIRED.store(false, Ordering::Release);
    }

    fn load_effective(path: &Path, desktop_start: bool, pending: &AtomicBool) -> Result<Self> {
        if let Some(contents) = Self::read_optional(path)? {
            return Self::parse_config(path, contents);
        }
        if desktop_start {
            pending.store(true, Ordering::Release);
        }
        let defer_save = pending.load(Ordering::Acquire);
        info!(path = %path.display(), defer_save, "Using default configuration");
        // Load defaults override BEFORE Self::default() so serde default
        // functions can read from the defaults-override slot during construction.
        // ⚠️ DELIBERATELY UNSTAMPED — see the twin of this block in
        // `load_from_file_reporting_dead_keys` above for why these two
        // conditional installs get no `else { decline(..) }`.
        if let Ok(config_dir) = crate::utils::paths::get_config_dir() {
            let defaults_path = config_dir.join("defaults.toml");
            let defaults = crate::config::defaults_override::load_defaults_override(&defaults_path);
            crate::config::defaults_override::init_defaults_override(defaults);
        }
        let mut config = Self::default();
        // Load presets override even when no config.toml exists
        if let Ok(config_dir) = crate::utils::paths::get_config_dir() {
            let presets_path = config_dir.join("presets.toml");
            config.presets_override =
                crate::config::presets_override::load_presets_override(&presets_path);
        }
        if !defer_save {
            if let Err(e) = config.save_to_file(path) {
                warn!("Failed to save default config: {}", e);
            }
        }
        crate::metrics::init_metrics_runtime(&config.policies.metrics);
        Ok(config)
    }

    /// Process user-defined routing rules (AI-first architecture).
    ///
    /// **INTENTIONAL NO-OP**: in AI-first mode the runtime does not inject
    /// builtin routing rules — only the operator-defined `[[rules]]` entries
    /// are ever surfaced (see [`RoutingRuleConfig`] and the only consumer,
    /// `tool_metadata::registry::register_custom_commands`). The method is
    /// kept as a stable hook for the load pipeline so a future "add a builtin"
    /// intent has an obvious landing site, and so the existing call site
    /// (`apply_pipelines_after_load` / `Config::load`) does not need to know
    /// whether the step is currently a no-op.
    ///
    /// Do NOT add rule-injection logic here without also implementing the
    /// dispatch path in `tool_metadata`; a rule defined here but never read
    /// is a silent contract expansion (one prior bug — see audit 2026-08-26).
    pub(crate) fn merge_builtin_rules(&self) {
        // AI-first: no builtin rules to merge, just log user rules count.
        // Kept at debug! to avoid spamming warn! every boot — the count is
        // observable via the existing rule-list RPC if a deeper signal is
        // needed.
        //
        // Runtime guard: if a future config author sets `is_builtin = true`
        // on a rule without also wiring the dispatch path in
        // `tool_metadata`, that rule will silently never fire. Catch it
        // here instead of letting it rot as a "rule defined but never read"
        // gap.
        for rule in &self.rules {
            debug_assert!(
                !rule.is_builtin,
                "rule (regex `{}`) has is_builtin=true but merge_builtin_rules \
                 is a no-op; builtin rule injection requires wiring the \
                 dispatch path in tool_metadata — see the doc on this method",
                rule.regex,
            );
        }
        debug!(
            user_rules_count = self.rules.len(),
            "Processing user-defined routing rules (AI-first mode)"
        );
    }

    /// Mirror `[security.ssrf]` fields into `Config.ssrf` so that the Panel-
    /// managed allowlist actually feeds `WebFetchTool`. Reads the raw TOML
    /// because the strongly-typed `SecurityConfig` schema lives in the
    /// gateway layer and we do not want a reverse dep from `config` →
    /// `gateway`.
    fn apply_security_ssrf_overrides(config: &mut Self, raw_toml: &str) -> Result<()> {
        let table = raw_toml.parse::<toml::Table>().map_err(|e| {
            AlephError::invalid_config(format!("Failed to parse security.ssrf TOML: {e}"))
        })?;
        let Some(ssrf_table) = table
            .get("security")
            .and_then(|v| v.as_table())
            .and_then(|s| s.get("ssrf"))
            .and_then(|v| v.as_table())
        else {
            return Ok(());
        };
        let overrides = toml::Value::Table(ssrf_table.clone())
            .try_into::<SecuritySsrfOverrides>()
            .map_err(|e| {
                AlephError::invalid_config(format!("Invalid security.ssrf configuration: {e}"))
            })?;

        if let Some(v) = overrides.enabled {
            config.ssrf.enabled = v;
        }
        if let Some(v) = overrides.allow_tool_private_network {
            config.ssrf.allow_private_network = v;
        }
        if overrides.allow_webhook_private_network.is_some() {
            warn!(
                "security.ssrf.allow_webhook_private_network is retired and ignored; remove it from the config file"
            );
        }
        if let Some(v) = overrides.max_redirects {
            // Validate rather than silently clamp: a 9999 (or negative) value
            // was previously coerced to 255/0 and accepted, defeating the
            // SSRF redirect bound instead of rejecting the bad config.
            match u8::try_from(v) {
                Ok(n) => config.ssrf.max_redirects = n,
                Err(_) => {
                    return Err(AlephError::invalid_config(format!(
                        "security.ssrf.max_redirects must be between 0 and 255, got {v}"
                    )));
                }
            }
        }
        if let Some(v) = overrides.allowed_hosts {
            config.ssrf.allowed_hosts = v;
        }
        if let Some(v) = overrides.blocked_hosts {
            config.ssrf.blocked_hosts = v;
        }
        // Panel-managed toggle: when the operator turns the credential-strip
        // off, every cross-origin redirect would otherwise keep its
        // Authorization/Cookie headers — the precise failure this field exists
        // to silence. A missing key leaves the field at its serde-default
        // value (`default_strip_auth` → `true`).
        if let Some(v) = overrides.strip_auth_on_cross_origin {
            config.ssrf.strip_auth_on_cross_origin = v;
        }
        Ok(())
    }
}

#[cfg(test)]
mod first_ai_tests {
    use super::*;

    #[test]
    fn desktop_defers_default_write_across_reloads_until_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let pending = AtomicBool::new(false);
        let config = Config::load_effective(&path, true, &pending).unwrap();
        assert!(pending.load(Ordering::Acquire));
        Config::load_effective(&path, false, &pending).unwrap();
        assert!(!path.exists());
        config.save_to_file(&path).unwrap();
        let restart = AtomicBool::new(false);
        Config::load_effective(&path, true, &restart).unwrap();
        assert!(!restart.load(Ordering::Acquire));
        fs::remove_file(&path).unwrap();
        Config::load_effective(&path, true, &restart).unwrap();
        assert!(restart.load(Ordering::Acquire));
        assert!(!path.exists());
    }

    #[test]
    fn only_not_found_starts_setup_and_cli_still_creates_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let pending = AtomicBool::new(false);
        assert!(Config::load_effective(dir.path(), true, &pending).is_err());
        fs::write(&path, "[invalid").unwrap();
        assert!(Config::load_effective(&path, true, &pending).is_err());
        assert!(!pending.load(Ordering::Acquire));
        fs::remove_file(&path).unwrap();
        Config::load_effective(&path, false, &pending).unwrap();
        assert!(path.is_file());
        assert!(!pending.load(Ordering::Acquire));
    }
}

#[cfg(test)]
mod dead_key_tests {
    use super::*;

    fn dead_keys_of(toml_str: &str) -> Vec<String> {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, toml_str).expect("write");
        Config::load_from_file_reporting_dead_keys(&path)
            .expect("load")
            .1
    }

    /// The class this scan exists for. `[general.browser]` is the section the
    /// code reads; a `[browser]` block parses, saves, and is read by nobody.
    #[test]
    fn a_misplaced_section_is_reported_as_dead() {
        let dead = dead_keys_of("[browser.profiles.work]\nheadless = true\n");
        assert_eq!(dead, vec!["browser".to_string()]);
    }

    #[test]
    fn the_section_under_its_real_parent_is_not_reported() {
        assert!(dead_keys_of("[general.browser.profiles.work]\nheadless = true\n").is_empty());
    }

    /// Everything `Config` writes, `Config` must read back. This is the guard
    /// against the allowlist being *incomplete* for sections `Config` owns:
    /// a rename on one side of a serde attribute would show up here as a dead
    /// key rather than as a setting that quietly stops applying.
    #[test]
    fn a_default_config_round_trips_with_nothing_dead() {
        let serialized = toml::to_string(&Config::default()).expect("serialize default config");
        let dead = dead_keys_of(&serialized);
        assert!(
            dead.is_empty(),
            "config Aleph wrote itself must be entirely readable by Aleph, dead: {dead:?}"
        );
    }

    /// `[gateway]` is live config, parsed out of this same file by
    /// `GatewayConfig::load_default`. Reporting it would cry wolf on every
    /// deployment that configured a host or port.
    #[test]
    fn the_gateway_section_is_not_reported_dead() {
        assert!(dead_keys_of("[gateway]\nhost = \"0.0.0.0\"\nport = 18790\n").is_empty());
    }

    /// `[security.ssrf]` is invisible to serde — `ShellSecurityConfig` has no
    /// `ssrf` field — and honoured by the raw-TOML bridge above.
    #[test]
    fn the_security_ssrf_bridge_section_is_not_reported_dead() {
        let dead = dead_keys_of("[security.ssrf]\nallowed_hosts = [\"api.example.com\"]\n");
        assert!(
            dead.is_empty(),
            "bridge-consumed section reported: {dead:?}"
        );
    }

    #[test]
    fn a_retired_key_is_not_reported_dead() {
        assert!(dead_keys_of("[desktop.presence]\nenabled = true\n").is_empty());
        assert!(dead_keys_of("[agent.subagents]\nallow_agents = [\"x\"]\n").is_empty());
    }

    #[test]
    fn retired_model_routing_tables_boot_and_are_not_reported_dead() {
        for section in ["moa", "route", "routing"] {
            let dead = dead_keys_of(&format!(
                "[{section}]\nstrategy = \"semantic\"\nprovider = \"legacy\"\n"
            ));
            assert!(
                dead.is_empty(),
                "[{section}] must be retired, not dead: {dead:?}"
            );
        }
    }

    #[test]
    fn retired_model_routing_tables_do_not_affect_unrelated_config() {
        let dead = dead_keys_of("[moa]\nstrategy = \"semantic\"\n\n[browser]\nheadless = true\n");
        assert_eq!(dead, vec!["browser".to_string()]);
    }

    /// The compat stance is the point: naming a dead key must never turn an
    /// old config into a daemon that will not start.
    #[test]
    fn a_dead_key_never_makes_the_load_fail() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "nonsense_key = 3\n\n[browser]\nheadless = true\n").expect("write");
        assert!(Config::load_from_file(&path).is_ok());
    }
}

#[cfg(test)]
mod ssrf_bridge_tests {
    use super::*;

    fn load_with_toml(toml_str: &str) -> Config {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, toml_str).expect("write");
        Config::load_from_file(&path).expect("load")
    }

    #[test]
    fn security_ssrf_allowed_hosts_lands_in_config_ssrf() {
        let cfg = load_with_toml(
            r#"
[security.ssrf]
allowed_hosts = ["*.reuters.com", "api.example.com"]
"#,
        );
        assert_eq!(
            cfg.ssrf.allowed_hosts,
            vec!["*.reuters.com".to_string(), "api.example.com".to_string()],
            "bridge must copy security.ssrf.allowed_hosts → Config.ssrf.allowed_hosts"
        );
    }

    #[test]
    fn security_ssrf_blocked_hosts_lands_in_config_ssrf() {
        let cfg = load_with_toml(
            r#"
[security.ssrf]
blocked_hosts = ["bad.example.com"]
"#,
        );
        assert_eq!(cfg.ssrf.blocked_hosts, vec!["bad.example.com".to_string()]);
    }

    #[test]
    fn security_ssrf_allow_tool_private_network_lands_in_config_ssrf() {
        let cfg = load_with_toml(
            r#"
[security.ssrf]
allow_tool_private_network = true
"#,
        );
        assert!(cfg.ssrf.allow_private_network);
    }

    #[test]
    fn retired_webhook_private_network_setting_does_not_block_upgrade_or_change_policy() {
        for old_value in [false, true] {
            let cfg = load_with_toml(&format!(
                "[security.ssrf]\nallow_webhook_private_network = {old_value}\nmax_redirects = 2\n"
            ));
            assert!(cfg.ssrf.enabled);
            assert!(!cfg.ssrf.allow_private_network);
            assert_eq!(cfg.ssrf.max_redirects, 2);
        }
    }

    #[test]
    fn security_ssrf_max_redirects_lands_in_config_ssrf() {
        let cfg = load_with_toml(
            r#"
[security.ssrf]
max_redirects = 2
"#,
        );
        assert_eq!(cfg.ssrf.max_redirects, 2);
    }

    #[test]
    fn missing_security_ssrf_leaves_defaults_untouched() {
        let cfg = load_with_toml("");
        assert!(cfg.ssrf.enabled, "default enabled");
        assert!(cfg.ssrf.allowed_hosts.is_empty(), "default allowlist empty");
        assert_eq!(cfg.ssrf.max_redirects, 5, "default max_redirects");
    }

    #[test]
    fn root_level_ssrf_block_still_works_for_backwards_compat() {
        // [ssrf] at root was the pre-bridge configuration path. Confirm we
        // didn't break it — `Config.ssrf` should still deserialize directly.
        let cfg = load_with_toml(
            r#"
[ssrf]
allowed_hosts = ["legacy.example.com"]
"#,
        );
        assert_eq!(
            cfg.ssrf.allowed_hosts,
            vec!["legacy.example.com".to_string()]
        );
    }

    #[test]
    fn security_ssrf_overrides_root_ssrf_when_both_present() {
        // If both [ssrf] and [security.ssrf] exist, the Panel-managed
        // [security.ssrf] wins (it is the user-facing path).
        let cfg = load_with_toml(
            r#"
[ssrf]
allowed_hosts = ["root.example.com"]

[security.ssrf]
allowed_hosts = ["panel.example.com"]
"#,
        );
        assert_eq!(
            cfg.ssrf.allowed_hosts,
            vec!["panel.example.com".to_string()]
        );
    }
}

#[cfg(test)]
mod capability_slot_tests {
    use super::*;

    /// The `reads_as` sentence reaches an operator, so the fallback it names
    /// is asserted against what `effective_path()` really returns.
    ///
    /// Premise stated out loud: `set_effective_path`'s only caller is
    /// `bin/aleph-server/main.rs`, so nothing in the library installs this pin
    /// and an uninstalled read is observable here.
    #[test]
    fn the_accessor_exposes_this_handle_to_the_roster() {
        let slot = effective_config_path_slot();
        assert_eq!(slot.id(), "config/effective-path");
        let MissingSemantics::IndistinguishableDefault { reads_as } = slot.missing() else {
            panic!(
                "expected IndistinguishableDefault, got {:?}",
                slot.missing()
            );
        };
        assert!(
            reads_as.contains("--config"),
            "the sentence has to name the thing that gets ignored; got {reads_as:?}"
        );
        assert!(
            EFFECTIVE_CONFIG_PATH.get().is_none(),
            "a library test now installs the --config pin; this guard's \
             premise is gone and the assertion below is about an installed \
             handle, not an absent one"
        );
        assert_eq!(
            Config::effective_path(),
            Config::default_path(),
            "an uninstalled read no longer resolves to the default path, so \
             the sentence above is stale"
        );
    }
}
