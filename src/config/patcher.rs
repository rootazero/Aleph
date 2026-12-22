//! `ConfigPatcher` — central engine for self-configuration
//!
//! This module provides the core patching pipeline that sits between the LLM
//! tools / RPC layer and the config persistence layer. It performs:
//! - JSON deep-merge at dot-paths
//! - JSON Schema validation via `jsonschema` crate
//! - Structural validation via `Config::validate()`
//! - Conflict detection via file mtime
//! - Atomic backup + save

use crate::capability::browser_source::BrowserCapabilitySource;
use crate::config::backup::ConfigBackup;
use crate::config::live_apply::{
    apply_live_sections_without_terminal, browser_changed_targets, browser_landed,
    reconcile_mcp_expose, sandbox_selection_changed, submit_sandbox_live, submit_terminal_live,
    submit_voice_live, terminal_landed, voice_landed, SandboxLiveApply, TerminalLiveApply,
    BROWSER_POLICY_TARGET, BROWSER_SETTINGS_TARGET, MCP_EXPOSE_TARGET, MCP_PROVIDER_TARGET,
    SANDBOX_TARGET, TERMINAL_TARGET, VOICE_ENABLE_TARGET,
};
use crate::config::reload_impact::{dotted_prefix_matches, live_target_for};
use crate::config::schema::generate_config_schema;
use crate::config::types::policies::PanelIngressPolicies;
use crate::config::{Config, TerminalConfig};
use crate::error::{AlephError, Result};
use crate::gateway::browser_provider::{BrowserProviderApply, BrowserProviderDesired};
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::mcp_provider::{McpProviderRuntime, PendingProviderPolicy, ProviderReceipt};
use crate::providers::model_catalog::discovery_authority;
use crate::sync_primitives::Arc;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::SystemTime;
use tokio::sync::RwLock;
use tracing::{debug, info};

/// Cached JSON Schema for Config validation (generated once, reused).
///
/// The schema is derived from the same `Config` type that the validator
/// consumes, so a serialization failure here means the type itself is
/// unsound: panicking is the only honest response. A "silently accept
/// everything" sentinel (`{"not": {}}`) was tried and immediately rejected
/// — it would let every config edit bypass validation, which is exactly
/// the silent-failure mode the rest of this module guards against.
fn cached_config_schema() -> &'static serde_json::Value {
    static SCHEMA: OnceLock<serde_json::Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let schema = generate_config_schema();
        serde_json::to_value(&schema).unwrap_or_else(|e| {
            // Unreachable invariant: `Schema` is a transparent wrapper over
            // `serde_json::Value` with string-only keys, so `to_value` cannot
            // fail. It can only error on non-string map keys, which the
            // generated schema never contains.
            unreachable!(
                "Config schema serialization failed — the schema is generated from the \
                 same `Config` struct the validator consumes, so this is a type-system \
                 soundness failure, not a recoverable error: {e}"
            );
        })
    })
}

/// Cached compiled `jsonschema::Validator` for [`cached_config_schema`].
///
/// `validate_schema` ran `validator_for(&schema_json)` on every patch — i.e.
/// twice per `ConfigPatcher::apply` (preview + commit). Compiling a validator
/// walks the entire schema graph allocating per-node state, so two calls per
/// patch is two redundant compiles for a process-global constant. The schema
/// itself is already cached; the validator — the actual work product — was
/// not. `validate_candidate` is the only caller; the validator is `Send +
/// Sync` (`jsonschema::validator::Validate` requires both), so a `&'static`
/// reference is sound for the whole process.
fn cached_config_validator() -> &'static jsonschema::Validator {
    static VALIDATOR: OnceLock<jsonschema::Validator> = OnceLock::new();
    VALIDATOR.get_or_init(|| {
        // Compilation here is the cost we are amortising; failing it is the
        // same `unreachable!` argument as [`cached_config_schema`], since the
        // schema is derived from the same `Config` type the validator
        // consumes.
        jsonschema::validator_for(cached_config_schema()).unwrap_or_else(|e| {
            unreachable!(
                "Config schema validator compilation failed — the schema is generated \
                 from the same `Config` struct the validator consumes, so this is a \
                 type-system soundness failure, not a recoverable error: {e}"
            );
        })
    })
}

// =============================================================================
// Request / Response Types
// =============================================================================

/// A request to patch one section of the configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchRequest {
    /// Dot-separated config path (e.g. "providers.deepseek" or "memory")
    pub path: String,
    /// JSON values to deep-merge at the path
    pub patch: serde_json::Value,
    /// When `true` and the patch targets a `providers.*` section, probe the
    /// affected LLM provider(s) for reachability after applying. Result is
    /// reported in [`PatchResult::health_check`]. Ignored for other sections
    /// and when no vault handle is wired (then the result is `Skipped`).
    #[serde(default)]
    pub health_check: bool,
    /// If true, compute the diff but do not persist changes
    #[serde(default)]
    pub dry_run: bool,
}

/// A channel patch addressed by its literal TOML key and observed platform.
#[derive(Clone, Copy)]
pub(crate) struct ChannelPatchTarget<'a> {
    pub(crate) id: &'a str,
    pub(crate) channel_type: &'a str,
}

impl ChannelPatchTarget<'_> {
    fn check(self, config: &Config) -> Result<()> {
        let channel_type = config
            .channels
            .get(self.id)
            .and_then(|value| crate::ChannelInstanceConfig::declared_type(self.id, value));
        if channel_type != Some(self.channel_type) {
            return Err(AlephError::invalid_config(
                "Channel instance no longer exists or changed platform. Reload its configuration.",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum PatchDestination<'a> {
    Dotted(&'a str),
    Channel(ChannelPatchTarget<'a>),
}

impl<'a> PatchDestination<'a> {
    fn get(self, root: &serde_json::Value) -> Option<&serde_json::Value> {
        match self {
            Self::Dotted(path) => get_nested_value(root, path),
            Self::Channel(target) => root.get("channels")?.get(target.id),
        }
    }

    fn merge(self, root: &mut serde_json::Value, patch: &serde_json::Value) -> Result<()> {
        // Check only explicit selections. An unrelated patch may carry an
        // existing preference for a mode that is temporarily uninstalled.
        let mode = match self {
            Self::Dotted("policies.mode") => patch.as_str(),
            Self::Dotted("policies") => patch.get("mode").and_then(serde_json::Value::as_str),
            _ => None,
        };
        if let Some(id) = mode {
            crate::config::ModeChoice::parse_available(id).map_err(AlephError::invalid_config)?;
        }
        // Deep merge consumes nulls. Reject misspelled keys before they can
        // disappear alongside a valid change to the other ingress.
        match self {
            Self::Dotted("policies.panel_ingress") => {
                parse_panel_ingress(patch)?;
            }
            Self::Dotted("policies") => {
                if let Some(ingress) = patch.get("panel_ingress").filter(|v| !v.is_null()) {
                    parse_panel_ingress(ingress)?;
                }
            }
            _ => {}
        }
        match self {
            Self::Dotted(path) => {
                set_nested_value(root, path, patch)?;
                // Object patches delete null keys. Keep an explicit reset distinct
                // from a legacy file that never had a response preference.
                if (path == "general"
                    && patch
                        .get("response_language")
                        .is_some_and(serde_json::Value::is_null))
                    || (path == "general.response_language" && patch.is_null())
                {
                    root["general"]["response_language"] = serde_json::Value::from("auto");
                }
                Ok(())
            }
            Self::Channel(target) => {
                let channel = root
                    .get_mut("channels")
                    .and_then(|map| map.get_mut(target.id))
                    .ok_or_else(|| AlephError::invalid_config("Channel instance is missing"))?;
                deep_merge(channel, patch);
                Ok(())
            }
        }
    }

    fn check(self, config: &Config) -> Result<()> {
        match self {
            Self::Dotted(_) => Ok(()),
            Self::Channel(target) => target.check(config),
        }
    }

    fn channel_id(self) -> Option<&'a str> {
        match self {
            Self::Dotted(path) => path.strip_prefix("channels."),
            Self::Channel(target) => Some(target.id),
        }
    }
}

/// Result of a patch operation.
#[derive(Debug, Clone, Serialize)]
pub struct PatchResult {
    /// Whether the patch was applied (false for `dry_run` or validation failure)
    pub success: bool,
    /// Top-level TOML sections that were touched
    pub applied_sections: Vec<String>,
    /// Field-level diff (old vs new)
    pub diff: Vec<FieldDiff>,
    /// Health check outcome
    pub health_check: Option<HealthCheckResult>,
    /// Non-fatal warnings
    pub warnings: Vec<String>,
    /// Sections hot-applied to the running runtime by this request, including
    /// successful retries of a pending selection. Empty for a dry-run and for
    /// sections that need a restart. A `Live` verdict requires runtime evidence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub live_applied: Vec<&'static str>,
    #[serde(skip)]
    pub(crate) webhook_activation_changes: Vec<String>,
}

pub(crate) enum ConditionalPatchError {
    RevisionConflict,
    Patch(AlephError),
}

impl From<AlephError> for ConditionalPatchError {
    fn from(error: AlephError) -> Self {
        Self::Patch(error)
    }
}

type PatchPrecondition<'a> = Option<&'a (dyn Fn(&Config) -> bool + Sync)>;

fn check_precondition(
    config: &Config,
    precondition: PatchPrecondition<'_>,
) -> std::result::Result<(), ConditionalPatchError> {
    if precondition.is_some_and(|check| !check(config)) {
        return Err(ConditionalPatchError::RevisionConflict);
    }
    Ok(())
}

/// A single field-level change.
#[derive(Debug, Clone, Serialize)]
pub struct FieldDiff {
    /// Full dot-path of the changed field
    pub path: String,
    /// Previous value (None if the field is new)
    pub old_value: Option<serde_json::Value>,
    /// New value after the patch
    pub new_value: serde_json::Value,
}

/// Health check outcome. Serialized snake_case (`"passed"` /
/// `{"failed":{"reason":…}}` / `"skipped"`) to match the self_config docs and
/// the `ReloadImpact` convention.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthCheckResult {
    Passed,
    Failed { reason: String },
    Skipped,
}

/// Result of a rollback (restore-from-backup) operation.
#[derive(Debug, Clone, Serialize)]
pub struct RollbackResult {
    /// Whether the rollback was applied (false only on internal failure paths;
    /// dry-run returns `true` without writing).
    pub success: bool,
    /// Timestamp suffix of the snapshot that was (or, for dry-run, would be) restored.
    pub restored_from: String,
    /// Field-level diff from the current live config to the restored config.
    pub diff: Vec<FieldDiff>,
    /// Non-fatal warnings (e.g. the pre-rollback safety snapshot failed).
    pub warnings: Vec<String>,
    /// Sections hot-applied onto the running runtime. A restored snapshot can
    /// touch any section, so a rollback attempts *every* live section — undoing
    /// a route change must reach the running chain just as making it did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub live_applied: Vec<&'static str>,
}

// =============================================================================
// ConfigPatcher
// =============================================================================

/// The central patching engine for Aleph self-configuration.
pub struct ConfigPatcher {
    /// Shared config state (same Arc used by the gateway)
    config: Arc<RwLock<Config>>,
    /// Path to the config.toml file
    config_path: PathBuf,
    /// Backup manager for pre-change snapshots
    backup: ConfigBackup,
    /// Last known modification time of the config file (for conflict detection)
    last_known_mtime: Mutex<Option<SystemTime>>,
    /// Optional vault handle enabling post-patch provider connectivity
    /// verification. Absent in tests / offline construction — a requested
    /// health check then reports `Skipped` rather than failing.
    vault: Option<Arc<crate::gateway::security::SharedTokenManager>>,
    /// Existing Gateway bus; wiring this context does not initialize Terminal.
    event_bus: Option<Arc<GatewayEventBus>>,
    /// Existing terminal source; wiring this context does not initialize it.
    terminal_source: Option<Arc<crate::capability::tool_adapters::TerminalCapabilitySource>>,
    browser_source: Option<Arc<BrowserCapabilitySource>>,
    mcp_provider: Option<McpProviderRuntime>,
    mcp_manager: Option<crate::mcp::McpManagerHandle>,
    collaboration: Option<std::sync::Weak<crate::capability::zahir_facade::ZahirFacade>>,
    subagents: Option<Arc<crate::gateway::subagents::SubagentsCapability>>,
    memory_runtime: Option<Arc<crate::memory::runtime::MemoryRuntime>>,
    sandbox_owner: Option<Arc<crate::sandbox::provider::SandboxProvider>>,
    group_runtime: Option<Arc<crate::capability::group::GroupRuntime>>,
    gateway_network: Option<crate::gateway::network_access::GatewayNetworkAccess>,
    a2a_mounted: std::sync::atomic::AtomicBool,
    acp_mounted: std::sync::atomic::AtomicBool,
    llm_registry: std::sync::OnceLock<std::sync::Weak<crate::thinker::MultiProviderRegistry>>,
    settings_channels: std::sync::OnceLock<std::sync::Weak<crate::gateway::ChannelRegistry>>,
    settings_catalog: std::sync::OnceLock<std::sync::Weak<crate::tool_metadata::ToolCatalog>>,
}

/// ToolPermissionsConfig also serves legacy callers that tolerate extra fields.
/// Reject typos here before serde can discard them from an ingress policy.
pub(crate) fn parse_panel_ingress(value: &serde_json::Value) -> Result<PanelIngressPolicies> {
    let entries = value
        .as_object()
        .ok_or_else(|| AlephError::invalid_config("panel_ingress must be an object"))?;
    for (origin, entry) in entries {
        if entry.is_null() {
            continue;
        }
        let policy = entry.as_object().ok_or_else(|| {
            AlephError::invalid_config(format!("panel_ingress.{origin} must be an object or null"))
        })?;
        for key in policy.keys() {
            if !matches!(key.as_str(), "default" | "overrides") {
                return Err(AlephError::invalid_config(format!(
                    "Unknown panel_ingress.{origin}.{key}"
                )));
            }
        }
    }
    let policies: PanelIngressPolicies = serde_json::from_value(value.clone())
        .map_err(|error| AlephError::invalid_config(format!("Invalid panel_ingress: {error}")))?;
    for policy in [&policies.desktop_ipc, &policies.gateway_panel]
        .into_iter()
        .flatten()
    {
        for key in policy.overrides.keys() {
            if key.trim().is_empty()
                || (aleph_skills_parser::frontmatter::is_glob_pattern(key)
                    && crate::approval::try_matches_glob("", key).is_err())
            {
                return Err(AlephError::invalid_config(format!(
                    "Invalid ingress tool pattern '{key}'"
                )));
            }
        }
    }
    Ok(policies)
}

impl ConfigPatcher {
    /// Create a new `ConfigPatcher`.
    pub fn new(config: Arc<RwLock<Config>>, config_path: PathBuf, backup: ConfigBackup) -> Self {
        Self {
            config,
            config_path,
            backup,
            last_known_mtime: Mutex::new(None),
            vault: None,
            event_bus: None,
            terminal_source: None,
            browser_source: None,
            mcp_provider: None,
            mcp_manager: None,
            collaboration: None,
            subagents: None,
            memory_runtime: None,
            sandbox_owner: None,
            group_runtime: None,
            gateway_network: None,
            a2a_mounted: std::sync::atomic::AtomicBool::new(false),
            acp_mounted: std::sync::atomic::AtomicBool::new(false),
            llm_registry: std::sync::OnceLock::new(),
            settings_channels: std::sync::OnceLock::new(),
            settings_catalog: std::sync::OnceLock::new(),
        }
    }

    /// Wire a vault handle so a `health_check` patch can probe the affected
    /// provider's live reachability (`ai:<name>` key resolution + ping).
    /// Non-breaking: callers without a vault keep the no-arg `new` and get
    /// `Skipped` health results.
    #[must_use]
    pub fn with_vault(mut self, vault: Arc<crate::gateway::security::SharedTokenManager>) -> Self {
        self.vault = Some(vault);
        self
    }

    /// Supply the existing Gateway bus without initializing Terminal.
    #[must_use]
    pub fn with_event_bus(mut self, event_bus: Arc<GatewayEventBus>) -> Self {
        self.event_bus = Some(event_bus);
        self
    }

    /// Supply the existing terminal capability source for live enable/disable.
    #[must_use]
    pub fn with_terminal_capability_source(
        mut self,
        source: Arc<crate::capability::tool_adapters::TerminalCapabilitySource>,
    ) -> Self {
        self.terminal_source = Some(source);
        self
    }

    /// Supply the existing Browser source without activating it.
    #[must_use]
    pub fn with_browser_capability_source(mut self, source: Arc<BrowserCapabilitySource>) -> Self {
        self.browser_source = Some(source);
        self
    }

    #[must_use]
    pub fn with_mcp_manager(mut self, manager: Option<crate::mcp::McpManagerHandle>) -> Self {
        self.mcp_manager = manager;
        self
    }

    pub(crate) fn settings_mcp_manager(&self) -> Option<&crate::mcp::McpManagerHandle> {
        self.mcp_manager.as_ref()
    }

    pub(crate) fn apply_mcp_server_activation(&self, config: &Config) -> bool {
        if let Some(manager) = &self.mcp_manager {
            manager.apply_server_activation(&config.mcp.server_enabled);
            true
        } else {
            false
        }
    }

    pub fn with_mcp_provider(mut self, provider: McpProviderRuntime) -> Self {
        self.mcp_provider = Some(provider);
        self
    }

    #[must_use]
    pub fn with_collaboration(
        mut self,
        facade: &Arc<crate::capability::zahir_facade::ZahirFacade>,
    ) -> Self {
        self.collaboration = Some(Arc::downgrade(facade));
        self
    }

    pub(crate) fn collaboration_enabled(&self, name: &str) -> Option<bool> {
        self.collaboration
            .as_ref()?
            .upgrade()?
            .collaboration_enabled(name)
    }

    pub(crate) fn collaboration_stop_error(&self, name: &str) -> Option<String> {
        self.collaboration
            .as_ref()?
            .upgrade()?
            .collaboration_stop_error(name)
    }

    async fn apply_collaboration(&self, applied: &mut Vec<&'static str>) {
        if let Some(facade) = self
            .collaboration
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
        {
            let execution = self.config.read().await.execution.clone();
            facade.apply_collaboration(&execution, applied).await;
        }
    }

    #[must_use]
    pub fn with_subagents(
        mut self,
        capability: Arc<crate::gateway::subagents::SubagentsCapability>,
    ) -> Self {
        self.subagents = Some(capability);
        self
    }

    async fn apply_subagents(&self, applied: &mut Vec<&'static str>, warnings: &mut Vec<String>) {
        self.apply_collaboration(applied).await;
        use crate::config::live_apply::SUBAGENTS_TARGET;
        if let Some(capability) = &self.subagents {
            match capability.sync_provider_config(&self.config).await {
                Ok(()) => applied.push(SUBAGENTS_TARGET),
                Err(error) => {
                    warnings.push(format!("Subagents lifecycle was not confirmed: {error:?}"))
                }
            }
        }
    }

    #[must_use]
    pub fn with_sandbox_provider(
        mut self,
        owner: Arc<crate::sandbox::provider::SandboxProvider>,
    ) -> Self {
        self.sandbox_owner = Some(owner);
        self
    }

    #[must_use]
    pub fn with_memory_runtime(
        mut self,
        runtime: Arc<crate::memory::runtime::MemoryRuntime>,
    ) -> Self {
        self.memory_runtime = Some(runtime);
        self
    }

    #[must_use]
    pub fn with_group_runtime(
        mut self,
        runtime: Arc<crate::capability::group::GroupRuntime>,
    ) -> Self {
        self.group_runtime = Some(runtime);
        self
    }

    pub(crate) async fn edit_capability_groups(
        &self,
        mutate: impl FnOnce(
            &crate::capability::group::GroupRuntime,
            &mut Config,
        ) -> Result<Option<crate::config::GroupId>>,
    ) -> Result<Vec<crate::capability::group::GroupView>> {
        let runtime = self
            .group_runtime
            .as_ref()
            .ok_or_else(|| AlephError::invalid_config("Capability group runtime is unavailable"))?;
        let mut config = self.config.write().await;
        self.check_conflict().await?;
        let mut candidate = config.clone();
        let retry = mutate(runtime, &mut candidate)?;
        runtime.preflight(&config, &candidate)?;
        if candidate.capability_groups != config.capability_groups {
            if self.config_path.exists() {
                self.backup.create_snapshot(&self.config_path)?;
            }
            candidate.save_incremental_to_file(&self.config_path, &["capability_groups"])?;
            self.record_mtime();
        }
        runtime.commit(
            &config,
            &candidate,
            retry.as_ref(),
            crate::capability::group::TerminalRefresh::None,
        );
        *config = candidate;
        Ok(runtime.views_in(&config))
    }

    pub(crate) async fn edit_memory_settings(
        &self,
        sections: &[&str],
        edit: impl FnOnce(&mut Config) -> Result<()>,
    ) -> Result<()> {
        let mut config = self.config.write().await;
        self.check_conflict().await?;
        let mut candidate = config.clone();
        edit(&mut candidate)?;
        if let Some(runtime) = &self.group_runtime {
            runtime.preflight(&config, &candidate)?;
        }
        crate::memory::embedding_manager::EmbeddingManager::validate(&candidate.memory.embedding)?;
        candidate.save_incremental_to_file(&self.config_path, sections)?;
        self.apply_group_and_terminal_change(&config, &candidate, false);
        *config = candidate;
        self.record_mtime();
        self.publish_embedding(&config)
    }

    /// Bind the host's registry without extending the lifetime of its transports.
    pub fn bind_llm_registry(&self, registry: &Arc<crate::thinker::MultiProviderRegistry>) {
        let initialized = self.llm_registry.set(Arc::downgrade(registry));
        debug_assert!(initialized.is_ok(), "LLM registry already bound");
    }

    /// Only deletion and explicit disable revoke mounted transports. Environment
    /// providers absent from both configs and saved edits to enabled entries survive.
    pub(crate) fn withdraw_llm(&self, previous: &Config, current: &Config) -> Result<()> {
        if let Some(registry) = self.llm_registry.get().and_then(std::sync::Weak::upgrade) {
            registry.withdraw_matching(|name| match current.providers.get(name) {
                Some(provider) => !provider.enabled,
                None => previous.providers.contains_key(name),
            })?;
        }
        Ok(())
    }

    fn preflight_search(&self, config: &Config) -> Result<()> {
        crate::search::SearchHandle::preflight_patch(config, self.vault.as_deref())
            .map_err(|error| AlephError::invalid_config(error.to_string()))
    }

    fn prepare_generation(&self, config: &Config) -> Result<impl FnOnce() -> Result<()> + '_> {
        let prepared = self
            .vault
            .as_ref()
            .and_then(|vault| {
                vault
                    .generation
                    .get()
                    .map(|source| source.preview(config, vault))
            })
            .transpose()
            .map_err(|_| AlephError::invalid_config("Generation provider preparation failed"))?;
        Ok(move || {
            if let Some(commit) = prepared {
                commit().map_err(|_| {
                    AlephError::config("Generation settings committed but publication failed")
                })?;
            }
            Ok(())
        })
    }

    pub(crate) fn publish_generation(&self, config: &Config) -> Result<()> {
        if let Some(vault) = &self.vault {
            if let Some(source) = vault.generation.get() {
                source.reconcile(config, vault).map_err(|_| {
                    AlephError::config("Generation settings committed but publication failed")
                })?;
            }
        }
        Ok(())
    }

    pub(crate) fn publish_embedding(&self, config: &Config) -> Result<()> {
        let source = if let Some(runtime) = &self.memory_runtime {
            runtime.embedding_source()?
        } else if let Some(vault) = &self.vault {
            vault.embedding_source()?
        } else {
            None
        };
        if let Some(source) = source {
            source.reconcile(&config.memory.embedding).map_err(|_| {
                AlephError::config("Embedding settings persisted but publication failed")
            })?;
        }
        Ok(())
    }

    fn apply_group_and_terminal_change(
        &self,
        before: &Config,
        after: &Config,
        retry_terminal_intent: bool,
    ) -> Option<TerminalLiveApply> {
        use crate::capability::group::{assignment, TerminalRefresh};
        use crate::config::GroupMember;

        if let Some(runtime) = &self.group_runtime {
            let group = assignment(after, GroupMember::Terminal);
            let refresh = if retry_terminal_intent {
                TerminalRefresh::Pending
            } else {
                TerminalRefresh::None
            };
            runtime.commit(before, after, None, refresh);
            if group.is_some() || assignment(before, GroupMember::Terminal).is_some() {
                return None;
            }
        }
        self.apply_terminal_change(
            &before.effective_terminal(),
            &after.effective_terminal(),
            retry_terminal_intent,
        )
    }

    async fn reconcile_graph_recompute(&self, path: &str, result: &mut PatchResult) {
        use crate::config::live_apply::GRAPH_RECOMPUTE_TARGET;
        if !(dotted_prefix_matches(path, GRAPH_RECOMPUTE_TARGET)
            || dotted_prefix_matches(GRAPH_RECOMPUTE_TARGET, path))
        {
            return;
        }
        let Some(runtime) = &self.memory_runtime else {
            return;
        };
        match runtime.reconcile_graph_recompute().await {
            Ok(true) => result.live_applied.push(GRAPH_RECOMPUTE_TARGET),
            Ok(false) => {}
            Err(error) => result
                .warnings
                .push(format!("Graph recompute live application failed: {error}")),
        }
    }

    async fn apply_skills_provider(
        &self,
        path: &str,
        applied: &mut Vec<&'static str>,
        warnings: &mut Vec<String>,
    ) {
        use crate::config::live_apply::{reconcile_skills_provider, SKILLS_PROVIDER_TARGET};
        if !dotted_prefix_matches(path, SKILLS_PROVIDER_TARGET)
            && !dotted_prefix_matches(SKILLS_PROVIDER_TARGET, path)
        {
            return;
        }
        // Serialize lifecycle requests with config replacement. Reconcile the
        // latest committed value if another patch has already won the lock.
        let config = self.config.read().await;
        match reconcile_skills_provider(&config).await {
            Ok(true) => applied.push(SKILLS_PROVIDER_TARGET),
            Ok(false) => {}
            Err(error) => {
                warnings.push(format!("Skills provider live application failed: {error}"))
            }
        }
    }

    /// Get the config file path.
    pub fn config_path(&self) -> &std::path::Path {
        &self.config_path
    }

    /// Read the config file's mtime and store it for later conflict detection.
    ///
    /// `pub(crate)` — only the `ConfigPatcher` itself reads `last_known_mtime`
    /// (via [`check_conflict`](Self::check_conflict)); the public `apply` /
    /// `rollback` / `dry_run` reach this through internal entry points. Keeping
    /// it crate-local avoids advertising a state-mutation surface that no
    /// external caller should ever invoke.
    pub(crate) fn record_mtime(&self) {
        self.accept_mtime(self.disk_mtime());
    }

    pub(crate) fn disk_mtime(&self) -> Option<SystemTime> {
        std::fs::metadata(&self.config_path)
            .and_then(|metadata| metadata.modified())
            .ok()
    }

    pub(crate) fn accept_mtime(&self, mtime: Option<SystemTime>) {
        *self
            .last_known_mtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = mtime;
    }

    pub(crate) fn group_runtime(&self) -> Option<&Arc<crate::capability::group::GroupRuntime>> {
        self.group_runtime.as_ref()
    }

    /// Apply a patch to the configuration.
    ///
    /// Full pipeline:
    /// 1. Parse `top_section` from path
    /// 2. Read config as JSON (read lock)
    /// 3. Get old values for diff
    /// 4. Deep-merge patch at path
    /// 5. Validate against JSON Schema
    /// 6. Deserialize back to Config
    /// 7. Run `Config::validate()`
    /// 8. Compute diff
    /// 9. If `dry_run`: return early with diff
    /// 10. Check conflict (mtime)
    /// 11. Backup snapshot
    /// 12. Write lock -> replace config -> `save_incremental`(`top_section`)
    /// 13. Update mtime
    /// 14. Run post-patch provider health check when `health_check` is set
    /// 15. Return `PatchResult`
    pub async fn apply(&self, request: PatchRequest) -> Result<PatchResult> {
        self.apply_with_channel_secrets(request, None, None).await
    }

    pub(crate) async fn config_for_settings(&self) -> tokio::sync::RwLockReadGuard<'_, Config> {
        self.config.read().await
    }

    pub(crate) fn terminal_source(
        &self,
    ) -> Option<&crate::capability::tool_adapters::TerminalCapabilitySource> {
        self.terminal_source.as_deref()
    }

    /// Share the command catalog between slash discovery and Capability settings.
    pub fn bind_capability_settings_catalog(
        &self,
        catalog: &Arc<crate::tool_metadata::ToolCatalog>,
    ) {
        catalog.bind_command_config(&self.config);
        if let Some(manager) = &self.mcp_manager {
            catalog.bind_command_mcp(manager.clone());
        }
        let initialized = self.settings_catalog.set(Arc::downgrade(catalog));
        debug_assert!(
            initialized.is_ok(),
            "capability settings command catalog already bound"
        );
    }

    pub(crate) fn settings_catalog(&self) -> Option<Arc<crate::tool_metadata::ToolCatalog>> {
        self.settings_catalog.get()?.upgrade()
    }

    /// Bind settings reconciliation to the registry owned by Gateway startup.
    pub fn bind_capability_settings_channels(
        &self,
        registry: &Arc<crate::gateway::ChannelRegistry>,
    ) {
        let initialized = self.settings_channels.set(Arc::downgrade(registry));
        debug_assert!(
            initialized.is_ok(),
            "capability settings channel registry already bound"
        );
    }

    pub(crate) fn settings_channels(&self) -> Option<Arc<crate::gateway::ChannelRegistry>> {
        self.settings_channels.get()?.upgrade()
    }

    // Called under the shared Config write guard, in the same order as disk commits.
    fn record_channel_declarations(&self, config: &Config) {
        if let Some(channels) = self.settings_channels() {
            channels.record_channel_instance_declarations(config);
        }
    }

    /// Record that Gateway installed its A2A routes during startup.
    pub fn record_a2a_mount(&self) {
        self.a2a_mounted
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Record that Gateway installed the ACP adapter manager during startup.
    pub fn record_acp_mount(&self) {
        self.acp_mounted
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub fn with_gateway_network(
        mut self,
        access: crate::gateway::network_access::GatewayNetworkAccess,
    ) -> Self {
        self.gateway_network = Some(access);
        self
    }

    pub(crate) fn gateway_network(
        &self,
    ) -> Option<&crate::gateway::network_access::GatewayNetworkAccess> {
        self.gateway_network.as_ref()
    }

    pub(crate) fn a2a_mounted(&self) -> bool {
        self.a2a_mounted.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn acp_mounted(&self) -> bool {
        self.acp_mounted.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn browser_setting_snapshot(
        &self,
    ) -> Option<crate::gateway::browser_provider::BrowserProviderSnapshot> {
        self.browser_source.as_ref().map(|source| source.snapshot())
    }

    pub(crate) fn sandbox_setting_status(
        &self,
    ) -> Option<crate::sandbox::provider::SandboxProviderStatus> {
        self.sandbox_owner.as_ref().map(|owner| owner.status())
    }

    pub(crate) fn memory_setting_status(&self) -> Option<crate::memory::runtime::MemoryStatus> {
        self.memory_runtime.as_ref().map(|owner| owner.status())
    }

    pub(crate) fn subagents_worker_state(
        &self,
    ) -> Option<crate::capability::provider::ProviderState> {
        self.subagents.as_ref().map(|owner| owner.worker_state())
    }

    pub(crate) fn subagents_setting_enabled(&self) -> Option<bool> {
        self.subagents
            .as_ref()
            .map(|owner| owner.configured_admission())
    }

    pub(crate) async fn apply_with_channel_secrets(
        &self,
        request: PatchRequest,
        secrets: Option<(
            &crate::gateway::security::SharedTokenManager,
            &[crate::gateway::handlers::channel::ChannelSecret],
        )>,
        channel: Option<ChannelPatchTarget<'_>>,
    ) -> Result<PatchResult> {
        match self.apply_guarded(request, secrets, channel, None).await {
            Ok(result) => Ok(result),
            Err(ConditionalPatchError::Patch(error)) => Err(error),
            Err(ConditionalPatchError::RevisionConflict) => {
                unreachable!("an unconditional patch has no revision precondition")
            }
        }
    }

    pub(crate) async fn apply_if_current(
        &self,
        request: PatchRequest,
        precondition: &(dyn Fn(&Config) -> bool + Sync),
    ) -> std::result::Result<PatchResult, ConditionalPatchError> {
        self.apply_guarded(request, None, None, Some(precondition))
            .await
    }

    async fn apply_guarded(
        &self,
        request: PatchRequest,
        secrets: Option<(
            &crate::gateway::security::SharedTokenManager,
            &[crate::gateway::handlers::channel::ChannelSecret],
        )>,
        channel: Option<ChannelPatchTarget<'_>>,
        precondition: PatchPrecondition<'_>,
    ) -> std::result::Result<PatchResult, ConditionalPatchError> {
        let registry = (!request.dry_run
            && (channel.is_some()
                || request.path == "channels"
                || request.path.starts_with("channels.")))
        .then(|| self.settings_channels())
        .flatten();
        crate::gateway::channel_registry::confirmed_write(
            registry,
            self.apply_guarded_inner(request, secrets, channel, precondition),
            std::result::Result::is_ok,
        )
        .await
        .map_err(|error| AlephError::config(error.message()))?
    }

    async fn apply_guarded_inner(
        &self,
        request: PatchRequest,
        secrets: Option<(
            &crate::gateway::security::SharedTokenManager,
            &[crate::gateway::handlers::channel::ChannelSecret],
        )>,
        channel: Option<ChannelPatchTarget<'_>>,
        precondition: PatchPrecondition<'_>,
    ) -> std::result::Result<PatchResult, ConditionalPatchError> {
        let destination = channel.map_or(
            PatchDestination::Dotted(&request.path),
            PatchDestination::Channel,
        );
        let mut warnings: Vec<String> = Vec::new();
        let retry_terminal_intent = match request.path.as_str() {
            "policies.terminal.enabled" | "policies.terminal.provider_revision" => true,
            TERMINAL_TARGET => {
                request.patch.get("enabled").is_some()
                    || request.patch.get("provider_revision").is_some()
            }
            "policies" => request.patch.get("terminal").is_some_and(|terminal| {
                terminal.get("enabled").is_some() || terminal.get("provider_revision").is_some()
            }),
            _ => false,
        };

        // 0. Validate path format
        if request.path.is_empty()
            || request.path.contains("..")
            || request.path.starts_with('.')
            || request.path.ends_with('.')
        {
            return Err(AlephError::invalid_config(format!(
                "Invalid config path: '{}'",
                request.path
            ))
            .into());
        }

        // 1. Parse top-level section from the dot-path
        let top_section = request
            .path
            .split('.')
            .next()
            .unwrap_or(&request.path)
            .to_string();

        // 2. Read current config as JSON (read lock)
        let (config_json, current_desktop) = {
            let config = self.config.read().await;
            check_precondition(&config, precondition)?;
            destination.check(&config)?;
            if top_section == "channels" && !request.dry_run {
                if let Some(registry) = self.settings_channels() {
                    registry.capture_publication();
                }
            }
            (config_to_json(&config)?, config.desktop.clone())
        };

        let old_at_path = destination.get(&config_json);
        let mut patched_json = config_json.clone();
        destination.merge(&mut patched_json, &request.patch)?;

        // 5-7. Validate the candidate: JSON Schema → deserialize → normalize
        // → Config::validate(). The value actually committed is re-validated
        // under the write lock inside `commit_patch`.
        let candidate = self.validate_candidate(patched_json.clone())?;
        ensure_offline_stt_unchanged(&current_desktop, &candidate.desktop)?;

        // 8. Compute diff
        let diff_path = channel.map(|target| format!("channels.{}", target.id));
        let diff = compute_diff(
            diff_path.as_deref().unwrap_or(&request.path),
            old_at_path,
            destination.get(&patched_json).unwrap_or(&request.patch),
        );

        // 9. If dry_run, return early with diff
        if request.dry_run {
            if top_section == "search" && !diff.is_empty() {
                self.preflight_search(&candidate)?;
            }
            if matches!(top_section.as_str(), "generation" | "voice") && !diff.is_empty() {
                drop(self.prepare_generation(&candidate)?);
            }
            let health_check = request.health_check.then_some(HealthCheckResult::Skipped);
            return Ok(early_patch_result(
                top_section,
                diff,
                health_check,
                warnings,
            ));
        }

        // 9b. No-op guard. An empty diff means the patch deep-merges to a config
        // value-identical to the live one. Persisting it anyway would snapshot
        // + rewrite config.toml and bump its mtime for zero behavioral change —
        // and worse, every spurious snapshot evicts a real restore point from
        // the bounded backup ring, silently eroding the rollback safety net an
        // agent's idempotent retries depend on. Skip the write entirely.
        //
        // A requested provider health check still runs: verifying that the live
        // provider is reachable is meaningful independent of whether the config
        // changed (the agent asked "is it reachable", not "did I change it").
        // Mirrors openclaw's `respondConfigPatchNoop`, which skips the file
        // write + restart when the merged config diffs to nothing.
        if diff.is_empty() && secrets.is_none() {
            if precondition.is_some() || top_section == "channels" {
                let config = self.config.read().await;
                if precondition.is_some() {
                    self.check_conflict().await?;
                    check_precondition(&config, precondition)?;
                    self.submit_gateway_network(&request, &config);
                }
                // Persistence can succeed even when publication runs out of revisions.
                if top_section == "channels" {
                    self.record_channel_declarations(&config);
                }
            }
            let health_check = if request.health_check {
                Some(self.run_provider_health_check(&request.path).await)
            } else {
                None
            };
            debug!(path = %request.path, "Config patch is a no-op (empty diff); skipping write");
            let mut result = early_patch_result(top_section, diff, health_check, warnings);
            if dotted_prefix_matches(&request.path, crate::config::live_apply::SUBAGENTS_TARGET) {
                self.apply_subagents(&mut result.live_applied, &mut result.warnings)
                    .await;
            }
            if crate::config::live_apply::COLLABORATION_TARGETS.contains(&request.path.as_str()) {
                self.apply_collaboration(&mut result.live_applied).await;
            }
            // Retry an unapplied terminal lifecycle intent without rewriting disk.
            if retry_terminal_intent {
                let apply = {
                    let cfg = self.config.write().await;
                    check_precondition(&cfg, precondition)?;
                    if let Some(runtime) = &self.group_runtime {
                        runtime.preflight(&cfg, &cfg)?;
                    }
                    self.apply_group_and_terminal_change(&cfg, &cfg, true)
                };
                if let Some(apply) = apply {
                    if terminal_landed(apply).await {
                        result.live_applied.push(TERMINAL_TARGET);
                    }
                }
            }
            let targets = [BROWSER_POLICY_TARGET, BROWSER_SETTINGS_TARGET]
                .into_iter()
                .filter(|target| browser_patch_covers(&request, target))
                .collect::<Vec<_>>();
            if !targets.is_empty() {
                let browser = {
                    let cfg = self.config.read().await;
                    let desired = BrowserProviderDesired::from_config(&cfg);
                    let pending = self
                        .browser_source
                        .as_ref()
                        .is_some_and(|source| source.runtime().config_pending(&desired));
                    if pending {
                        self.prepare_browser_intent(&cfg)?
                            .map(|desired| self.submit_browser_intent(desired))
                    } else {
                        None
                    }
                };
                browser_landed(
                    browser,
                    targets,
                    &mut result.live_applied,
                    &mut result.warnings,
                )
                .await;
            }
            self.reconcile_computer_use(
                &request.path,
                &mut result.live_applied,
                &mut result.warnings,
            )
            .await;
            let sandbox_patch = live_target_for(&request.path) == Some(SANDBOX_TARGET)
                || (request.path == SANDBOX_TARGET
                    && crate::sandbox::config::LIVE_SELECTION_KEYS
                        .iter()
                        .any(|key| request.patch.get(*key).is_some()));
            if sandbox_patch {
                let apply = {
                    let cfg = self.config.read().await;
                    self.sandbox_owner
                        .as_ref()
                        .filter(|owner| owner.selection_pending(&cfg.sandbox))
                        .map(|owner| submit_sandbox_live(&cfg.sandbox, Some(owner)))
                };
                if let Some(apply) = apply {
                    record_sandbox_apply(apply, &mut result.live_applied, &mut result.warnings)
                        .await;
                }
            }
            self.reconcile_graph_recompute(&request.path, &mut result)
                .await;
            self.apply_skills_provider(
                &request.path,
                &mut result.live_applied,
                &mut result.warnings,
            )
            .await;
            return Ok(result);
        }

        // 10. Check conflict (mtime) — hard error if file was modified externally
        self.check_conflict().await?;

        // 11. Backup snapshot
        if !diff.is_empty() && self.config_path.exists() {
            if let Err(e) = self.backup.create_snapshot(&self.config_path) {
                warnings.push(format!("Backup warning: {e}"));
            }
        }

        // 12. Write lock -> re-apply patch on latest config -> save incrementally
        //
        // Re-read the config under write lock to avoid TOCTOU: between step 2
        // (read snapshot) and now, another handler may have modified unrelated
        // sections (e.g. embedding providers). By re-applying the patch on the
        // latest config, we only mutate the targeted section and preserve
        // concurrent changes to other sections.
        let (
            terminal,
            browser,
            browser_targets,
            sandbox,
            mcp,
            expose_applied,
            search_applied,
            webhook_activation_changes,
        ) = self
            .commit_patch(
                &request,
                &top_section,
                retry_terminal_intent,
                secrets,
                destination,
                precondition,
            )
            .await?;

        let terminal_path = dotted_prefix_matches(TERMINAL_TARGET, &request.path);
        let (mut live_applied, voice) = {
            let cfg = self.config.read().await;
            let mut applied = if matches!(top_section.as_str(), "mcp_server" | "search") {
                Vec::new()
            } else {
                // A policy edit must not reapply or acknowledge sibling policies.
                let target = if top_section == "policies" {
                    live_target_for(&request.path).unwrap_or(&request.path)
                } else {
                    top_section.as_str()
                };
                apply_live_sections_without_terminal(&cfg, &[target])
            };
            if search_applied {
                applied.push("search");
            }
            // Other terminal settings are read from the committed config. They
            // do not request a new process or resolution of the on-disk selector.
            if terminal.is_none() && terminal_path && self.terminal_settings_available(&cfg) {
                applied.push(TERMINAL_TARGET);
            }
            (applied, submit_voice_live(&cfg, &[request.path.as_str()]))
        };
        if voice_landed(voice).await {
            live_applied.push(VOICE_ENABLE_TARGET);
        }
        if let Some(apply) = terminal {
            if terminal_landed(apply).await {
                live_applied.push(TERMINAL_TARGET);
            }
        }

        browser_landed(browser, browser_targets, &mut live_applied, &mut warnings).await;
        mcp_provider_landed(mcp, &mut live_applied, &mut warnings).await;
        if expose_applied {
            live_applied.push(MCP_EXPOSE_TARGET);
        }
        if top_section == "execution" {
            self.apply_subagents(&mut live_applied, &mut warnings).await;
        }
        self.reconcile_computer_use(&request.path, &mut live_applied, &mut warnings)
            .await;

        if let Some(apply) = sandbox {
            record_sandbox_apply(apply, &mut live_applied, &mut warnings).await;
        }

        // 14. Optional post-patch verification — probe the affected provider(s)
        // so a credential/endpoint change can be confirmed reachable in the same
        // call. Runs against the just-installed live config; non-provider paths
        // and the no-vault case report Skipped (no network I/O).
        let health_check = if request.health_check {
            Some(self.run_provider_health_check(&request.path).await)
        } else {
            None
        };

        info!(
            path = %request.path,
            section = %top_section,
            diff_count = diff.len(),
            live_applied = ?live_applied,
            "Config patch applied"
        );

        let mut result = PatchResult {
            success: true,
            applied_sections: vec![top_section],
            diff,
            health_check,
            warnings,
            live_applied,
            webhook_activation_changes,
        };
        self.reconcile_graph_recompute(&request.path, &mut result)
            .await;
        self.apply_skills_provider(
            &request.path,
            &mut result.live_applied,
            &mut result.warnings,
        )
        .await;
        Ok(result)
    }

    /// Validate a candidate config document: JSON Schema → deserialize →
    /// `Config::validate()`. Patch validation only applies voice-local's
    /// explicit normalization and never rewrites `general.default_provider`.
    fn validate_candidate(&self, candidate: serde_json::Value) -> Result<Config> {
        self.validate_schema(&candidate)?;
        if let Some(ingress) = candidate.pointer("/policies/panel_ingress") {
            parse_panel_ingress(ingress)?;
        }
        let mut config: Config = serde_json::from_value(candidate).map_err(|e| {
            AlephError::invalid_config(format!("Patched config failed deserialization: {e}"))
        })?;
        // Normalize before validation (mirrors Config::load ordering) so
        // validation sees the same config a fresh boot would produce.
        crate::config::types::voice_local::normalize_voice_local(&mut config);
        config.validate()?;
        Ok(config)
    }

    /// Commit stage of `apply`: under the write lock, re-apply the patch onto
    /// the latest config, re-validate, persist, and swap in-memory.
    async fn commit_patch(
        &self,
        request: &PatchRequest,
        top_section: &str,
        retry_terminal_intent: bool,
        secrets: Option<(
            &crate::gateway::security::SharedTokenManager,
            &[crate::gateway::handlers::channel::ChannelSecret],
        )>,
        destination: PatchDestination<'_>,
        precondition: PatchPrecondition<'_>,
    ) -> std::result::Result<
        (
            Option<TerminalLiveApply>,
            Option<BrowserProviderApply>,
            Vec<&'static str>,
            Option<SandboxLiveApply>,
            Option<tokio::sync::oneshot::Receiver<ProviderReceipt>>,
            bool,
            bool,
            Vec<String>,
        ),
        ConditionalPatchError,
    > {
        let mut config = self.config.write().await;
        check_precondition(&config, precondition)?;
        destination.check(&config)?;

        // Re-check mtime now that we hold the write lock. The earlier
        // check happened before acquiring the lock, leaving a window for
        // an external edit to land in between.
        self.check_conflict().await?;

        let latest_json = config_to_json(&config)?;
        let mut re_patched = latest_json.clone();
        destination.merge(&mut re_patched, &request.patch)?;
        // Re-validate the value actually being committed. A concurrent
        // writer may have changed the base between the preview snapshot and
        // now, so `re_patched` can be a different document than the one
        // already validated. Without this, an invalid config could be
        // persisted and installed live under concurrency.
        let final_config = self.validate_candidate(re_patched.clone())?;
        ensure_offline_stt_unchanged(&config.desktop, &final_config.desktop)?;
        if config.gateway.network_enabled != final_config.gateway.network_enabled
            && !(precondition.is_some()
                && request.path == crate::gateway::network_access::CONFIG_PATH)
        {
            return Err(AlephError::invalid_config(
                "Use capabilities.settings.set to change Gateway network access",
            )
            .into());
        }
        if let Some(capability) = &self.subagents {
            capability
                .preflight_settings(&config.execution, &final_config.execution)
                .await
                .map_err(|error| AlephError::invalid_config(error.to_string()))?;
            self.check_conflict().await?;
        }
        if let Some(runtime) = &self.group_runtime {
            runtime.preflight(&config, &final_config)?;
        }
        if top_section == "search" {
            self.preflight_search(&final_config)?;
        }
        let browser_targets = browser_changed_targets(&config, &final_config);
        let browser = if browser_targets.is_empty() {
            None
        } else {
            self.prepare_browser_intent(&final_config)?
        };
        let mcp = self.prepare_mcp_policy(&config, &final_config).await?;
        let generation = matches!(top_section, "generation" | "voice")
            .then(|| self.prepare_generation(&final_config))
            .transpose()?;
        self.check_conflict().await?;
        // Commit to disk first; only swap in-memory on success. If the
        // save fails, restore the previous live config so the in-memory
        // state never diverges from what is on disk.
        if latest_json == re_patched && secrets.is_some() {
            Self::install_channel_patch_secrets(&mut config, destination.channel_id(), secrets)?;
            return Ok((
                None,
                None,
                browser_targets,
                None,
                None,
                false,
                false,
                Vec::new(),
            ));
        }
        let webhook_activation_changes = if top_section == "channels" {
            config.webhook_activation_changes(&final_config)
        } else {
            Vec::new()
        };
        if top_section == "memory" {
            crate::memory::embedding_manager::EmbeddingManager::validate(
                &final_config.memory.embedding,
            )?;
        }
        let previous = config.clone();
        *config = final_config;
        if let Err(e) = config.save_incremental_to_file(&self.config_path, &[top_section]) {
            *config = previous;
            return Err(e.into());
        }
        // Fence withdrawals before releasing the config lock. An independent
        // policy tightening must persist even if a backend can no longer load.
        let search_applied = (top_section == "search"
            || previous.ssrf.allow_private_network != config.ssrf.allow_private_network)
            && crate::config::live_apply::reconcile_search(&config);
        config.inherit_runtime_intents(&previous);
        if precondition.is_some() {
            self.submit_gateway_network(request, &config);
        }
        if top_section == "channels" {
            self.record_channel_declarations(&config);
        }
        self.apply_mcp_server_activation(&config);
        discovery_authority::config_replaced(&previous, &config);
        let expose_applied = (dotted_prefix_matches(&request.path, MCP_EXPOSE_TARGET)
            || dotted_prefix_matches(MCP_EXPOSE_TARGET, &request.path))
            && reconcile_mcp_expose(&config);
        let mcp = mcp.map(PendingProviderPolicy::submit);
        Self::install_channel_patch_secrets(&mut config, destination.channel_id(), secrets)?;
        // Apply terminal changes before readers can observe the committed settings.
        let terminal =
            self.apply_group_and_terminal_change(&previous, &config, retry_terminal_intent);
        let browser = browser.map(|desired| self.submit_browser_intent(desired));
        let sandbox = sandbox_selection_changed(&previous.sandbox, &config.sandbox)
            .then(|| submit_sandbox_live(&config.sandbox, self.sandbox_owner.as_ref()));
        self.record_mtime();
        if top_section == "providers" {
            self.withdraw_llm(&previous, &config)?;
        }
        if let Some(commit) = generation {
            commit()?;
        }
        if top_section == "memory" {
            self.publish_embedding(&config)?;
        }
        Ok((
            terminal,
            browser,
            browser_targets,
            sandbox,
            mcp,
            expose_applied,
            search_applied,
            webhook_activation_changes,
        ))
    }

    fn submit_gateway_network(&self, request: &PatchRequest, config: &Config) {
        if request.path == crate::gateway::network_access::CONFIG_PATH {
            if let (Some(access), Some(enabled)) =
                (&self.gateway_network, config.gateway.network_enabled)
            {
                access.set_committed_intent(enabled);
            }
        }
    }

    fn apply_terminal_change(
        &self,
        before: &TerminalConfig,
        after: &TerminalConfig,
        retry_intent: bool,
    ) -> Option<TerminalLiveApply> {
        let pending = retry_intent
            && self
                .terminal_source
                .as_ref()
                .is_some_and(|source| source.terminal_config_pending(after));
        if pending || terminal_intent_changed(before, after) {
            return Some(self.submit_terminal_intent(after));
        }
        if before.idle_timeout_seconds == after.idle_timeout_seconds {
            return None;
        }
        let mounted = self.terminal_source.as_ref().is_some_and(|source| {
            source.update_idle_timeout(after.idle_timeout_seconds);
            source.manager().is_some()
        });
        Some(TerminalLiveApply::immediate(mounted || !after.enabled))
    }

    async fn prepare_mcp_policy(
        &self,
        previous: &Config,
        candidate: &Config,
    ) -> Result<Option<PendingProviderPolicy>> {
        let desired = candidate.effective_mcp_provider_policy();
        match &self.mcp_provider {
            Some(provider) if desired != previous.effective_mcp_provider_policy() => provider
                .reserve_policy(desired)
                .await
                .map(Some)
                .map_err(|error| AlephError::invalid_config(error.to_string())),
            _ => Ok(None),
        }
    }

    fn prepare_browser_intent(&self, config: &Config) -> Result<Option<BrowserProviderDesired>> {
        self.browser_source
            .as_ref()
            .map(|source| {
                let desired = BrowserProviderDesired::from_config(config);
                source
                    .runtime()
                    .preflight(&desired)
                    .map_err(|error| AlephError::invalid_config(error.to_string()))?;
                Ok(desired)
            })
            .transpose()
    }

    fn submit_browser_intent(&self, desired: BrowserProviderDesired) -> BrowserProviderApply {
        self.browser_source
            .as_ref()
            .expect("prepared Browser intent has a source")
            .runtime()
            .submit_reconcile(desired)
    }

    fn install_channel_patch_secrets(
        config: &mut Config,
        channel_id: Option<&str>,
        secrets: Option<(
            &crate::gateway::security::SharedTokenManager,
            &[crate::gateway::handlers::channel::ChannelSecret],
        )>,
    ) -> Result<()> {
        let Some((vault, secrets)) = secrets else {
            return Ok(());
        };
        vault
            .store_secret_batch(
                secrets
                    .iter()
                    .map(|secret| (secret.key.as_str(), secret.value.as_str())),
            )
            .map_err(|_| {
                AlephError::invalid_config("Config applied, but channel credential storage failed")
            })?;
        if let Some(id) = channel_id {
            if config
                .channels
                .get(id)
                .and_then(|value| crate::ChannelInstanceConfig::declared_type(id, value))
                == Some("feishu")
            {
                config.advance_feishu_activation(id);
            }
        }
        Ok(())
    }

    async fn reconcile_computer_use(
        &self,
        path: &str,
        applied: &mut Vec<&'static str>,
        warnings: &mut Vec<String>,
    ) {
        use crate::config::live_apply::{reconcile_computer_use, COMPUTER_USE_TARGET};
        if !dotted_prefix_matches(path, COMPUTER_USE_TARGET)
            && !dotted_prefix_matches(COMPUTER_USE_TARGET, path)
        {
            return;
        }
        let desired = self.config.read().await.policies.computer_use.clone();
        match reconcile_computer_use(&desired).await {
            Ok(true) => applied.push(COMPUTER_USE_TARGET),
            Ok(false) => warnings.push(
                "Computer Use intent persisted but was not applied to the running provider".into(),
            ),
            Err(error) => warnings.push(format!(
                "Computer Use intent persisted but live reconciliation failed: {error}"
            )),
        }
    }

    fn submit_terminal_intent(&self, terminal: &TerminalConfig) -> TerminalLiveApply {
        submit_terminal_live(
            terminal,
            self.event_bus.as_ref(),
            self.terminal_source.as_ref(),
            false,
        )
    }

    fn terminal_settings_available(&self, config: &Config) -> bool {
        let terminal = config.effective_terminal();
        if let Some(runtime) = &self.group_runtime {
            use crate::capability::group::assignment;
            use crate::config::GroupMember;
            if assignment(config, GroupMember::Terminal).is_some() {
                return runtime.terminal_settings_landed(&terminal);
            }
        }
        !terminal.enabled
            || (self.event_bus.is_some()
                && self
                    .terminal_source
                    .as_ref()
                    .is_some_and(|source| source.manager().is_some()))
    }

    /// Probe the provider(s) touched by a `providers.*` patch to confirm the
    /// new credentials/endpoint are actually reachable.
    ///
    /// Single source of truth: [`crate::providers::probe::probe_provider_bounded`]
    /// — the same bounded probe the `providers.healthcheck` RPC and the
    /// `providers/connectivity` doctor check use, so the verdict never drifts
    /// between surfaces. Returns:
    /// - `Skipped` — non-provider path, no vault wired, or no matching enabled
    ///   provider (nothing to probe);
    /// - `Passed` — every probed provider answered;
    /// - `Failed` — one or more were unreachable, with a joined reason.
    async fn run_provider_health_check(&self, path: &str) -> HealthCheckResult {
        use crate::providers::probe::{probe_provider_bounded, provider_vault_key};

        let mut segments = path.split('.');
        if segments.next() != Some("providers") {
            return HealthCheckResult::Skipped;
        }
        let Some(vault) = self.vault.as_ref() else {
            return HealthCheckResult::Skipped;
        };
        // `providers.openai` → probe just openai; bare `providers` → all enabled.
        let target = segments.next().map(str::to_string);

        // Snapshot the post-patch provider configs + resolve keys under the read
        // lock, then release it before any network I/O (same discipline as the
        // connectivity doctor check).
        let probes: Vec<(String, crate::config::ProviderConfig)> = {
            let cfg = self.config.read().await;
            cfg.providers
                .iter()
                .filter(|(name, pc)| {
                    pc.enabled && target.as_deref().is_none_or(|t| t == name.as_str())
                })
                .map(|(name, pc)| {
                    let mut runtime = pc.clone();
                    runtime.api_key = match vault.get_secret(&provider_vault_key(name)) {
                        Ok(Some(secret)) => Some(secret.expose().to_string()),
                        _ => None,
                    };
                    (name.clone(), runtime)
                })
                .collect()
        };

        if probes.is_empty() {
            return HealthCheckResult::Skipped;
        }

        // Probe all affected providers concurrently (bounded per provider so a
        // hung endpoint can't stall the patch return). `join_all` preserves
        // input order, so the joined failure text stays deterministic.
        let futures = probes.into_iter().map(|(name, runtime)| async move {
            let outcome = probe_provider_bounded(&name, runtime).await;
            (name, outcome)
        });
        let failures: Vec<String> = futures::future::join_all(futures)
            .await
            .into_iter()
            .filter_map(|(name, outcome)| {
                if outcome.success {
                    return None;
                }
                // Provider errors can echo credentials — redact before the
                // reason is returned to the caller (tool output / RPC payload).
                let reason = outcome
                    .error
                    .unwrap_or_else(|| "unknown probe error".to_string());
                Some(format!(
                    "{name}: {}",
                    crate::diagnostics::redact::redact_secrets(&reason)
                ))
            })
            .collect();

        if failures.is_empty() {
            HealthCheckResult::Passed
        } else {
            HealthCheckResult::Failed {
                reason: failures.join("; "),
            }
        }
    }

    /// Validate a config JSON value against the generated Config JSON Schema.
    pub(crate) fn validate_schema(&self, config_json: &serde_json::Value) -> Result<()> {
        let validator = cached_config_validator();

        let errors: Vec<String> = validator
            .iter_errors(config_json)
            .map(|e| format!("{} at {}", e, e.instance_path()))
            .collect();

        if errors.is_empty() {
            Ok(())
        } else {
            Err(AlephError::invalid_config(format!(
                "Schema validation failed:\n{}",
                errors.join("\n")
            )))
        }
    }

    /// Check for external modifications by comparing file mtime.
    pub(crate) async fn check_conflict(&self) -> Result<()> {
        let stored = *self
            .last_known_mtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stored_mtime = match stored {
            Some(t) => t,
            None => return Ok(()), // no baseline recorded, skip check
        };

        let current_mtime = tokio::fs::metadata(&self.config_path)
            .await
            .and_then(|m| m.modified())
            .map_err(|e| AlephError::invalid_config(format!("Failed to read config mtime: {e}")))?;

        if current_mtime != stored_mtime {
            return Err(AlephError::invalid_config(
                "Config file was modified externally since last read. \
                 Re-read before patching to avoid overwriting changes.",
            ));
        }

        Ok(())
    }

    /// List available config snapshots (oldest first), so a caller can choose a
    /// restore point. Each `create_snapshot` (one per applied patch) leaves a
    /// timestamped entry here. This is the read side of the rollback capability.
    pub fn list_backups(&self) -> Result<Vec<crate::config::backup::BackupEntry>> {
        self.backup.list()
    }

    /// Roll the live configuration back to a prior snapshot.
    ///
    /// `timestamp == None` restores the most recent snapshot. The pipeline:
    /// 1. Locate the snapshot (latest, or the exact timestamp).
    /// 2. Parse + structurally validate it with the canonical loader, so the
    ///    restore is processed identically to a fresh boot.
    /// 3. Compute the current→restored diff (for preview / reporting).
    /// 4. `dry_run`: return the diff without writing.
    /// 5. Conflict-check (mtime) to avoid clobbering an external edit.
    /// 6. Snapshot the *current* config first — so a rollback is itself undoable.
    /// 7. Persist to disk, then swap in-memory only on a successful save.
    ///
    /// Reuses the same `config` Arc, `config_path`, `backup`, and mtime
    /// machinery as `apply`, so a restored config is installed live exactly
    /// like a normal patch.
    pub async fn rollback(&self, timestamp: Option<&str>, dry_run: bool) -> Result<RollbackResult> {
        let registry = (!dry_run).then(|| self.settings_channels()).flatten();
        crate::gateway::channel_registry::confirmed_write(
            registry,
            self.rollback_inner(timestamp, dry_run),
            std::result::Result::is_ok,
        )
        .await
        .map_err(|error| AlephError::config(error.message()))?
    }

    async fn rollback_inner(
        &self,
        timestamp: Option<&str>,
        dry_run: bool,
    ) -> Result<RollbackResult> {
        let mut warnings: Vec<String> = Vec::new();

        // 1. Locate the requested (or latest) snapshot.
        let entry = self.backup.resolve(timestamp)?;

        // 2. Parse + validate the snapshot. `load_from_file` applies the same
        //    migrations/defaults as boot loading; `validate()` rejects a
        //    structurally-invalid snapshot before it can be installed.
        let mut restored = Config::load_rollback_snapshot(&entry.path)?;
        restored.validate()?;
        crate::memory::embedding_manager::EmbeddingManager::validate(&restored.memory.embedding)?;

        // 3. Rollback does not own the boot-only installation. Ignore the
        //    snapshot's value both in the preview and in the running config.
        let current_json = {
            let config = self.config.read().await;
            restored.desktop.offline_stt = config.desktop.offline_stt.clone();
            config_to_json(&config)?
        };
        let restored_json = serde_json::to_value(&restored).map_err(|e| {
            AlephError::invalid_config(format!("Failed to serialize restored config to JSON: {e}"))
        })?;
        let diff = compute_diff("", Some(&current_json), &restored_json);

        // 4. dry_run: report the diff without touching disk or memory.
        if dry_run {
            return Ok(RollbackResult {
                success: true,
                restored_from: entry.timestamp,
                diff,
                warnings,
                live_applied: Vec::new(),
            });
        }

        // 5. Guard against clobbering a concurrent external edit.
        self.check_conflict().await?;

        // 6. Snapshot the current config first, so the rollback is undoable.
        if self.config_path.exists() {
            if let Err(e) = self.backup.create_snapshot(&self.config_path) {
                warnings.push(format!("Pre-rollback backup warning: {e}"));
            }
        }

        // 7. Commit to disk first; swap in-memory only on success. The
        //    boot-only offline installation remains disk-owned at save; an
        //    operator's edit does not change the running adapter.
        let (
            terminal,
            terminal_settings_changed,
            browser,
            browser_targets,
            sandbox,
            mcp_changed,
            mcp,
            expose_changed,
            expose_applied,
        ) = {
            let mut config = self.config.write().await;
            self.check_conflict().await?;
            restored.desktop.offline_stt = config.desktop.offline_stt.clone();
            if let Some(capability) = &self.subagents {
                capability
                    .preflight_settings(&config.execution, &restored.execution)
                    .await
                    .map_err(|error| AlephError::invalid_config(error.to_string()))?;
                self.check_conflict().await?;
            }
            if let Some(runtime) = &self.group_runtime {
                runtime.preflight(&config, &restored)?;
            }
            let browser_targets = browser_changed_targets(&config, &restored);
            let browser = if browser_targets.is_empty() {
                None
            } else {
                self.prepare_browser_intent(&restored)?
            };
            let mcp_changed =
                config.effective_mcp_provider_policy() != restored.effective_mcp_provider_policy();
            let mcp = self.prepare_mcp_policy(&config, &restored).await?;
            let generation = self.prepare_generation(&restored)?;
            self.check_conflict().await?;
            let previous = config.clone();
            *config = restored;
            if let Err(e) = config.save_to_file(&self.config_path) {
                *config = previous;
                return Err(e);
            }
            config.inherit_runtime_intents(&previous);
            if let Err(error) = self.withdraw_llm(&previous, &config) {
                warnings.push(error.to_string());
            }
            if let Err(error) = generation() {
                warnings.push(error.to_string());
            }
            if let Err(error) = self.publish_embedding(&config) {
                warnings.push(error.to_string());
            }
            self.record_channel_declarations(&config);
            self.apply_mcp_server_activation(&config);
            discovery_authority::config_replaced(&previous, &config);
            let terminal_settings_changed =
                previous.effective_terminal() != config.effective_terminal();
            let terminal = self.apply_group_and_terminal_change(&previous, &config, false);
            let expose_changed = previous.mcp_server.expose != config.mcp_server.expose;
            let expose_applied = expose_changed && reconcile_mcp_expose(&config);
            let browser = browser.map(|desired| self.submit_browser_intent(desired));
            let sandbox = sandbox_selection_changed(&previous.sandbox, &config.sandbox)
                .then(|| submit_sandbox_live(&config.sandbox, self.sandbox_owner.as_ref()));
            self.record_mtime();
            let mcp = mcp.map(PendingProviderPolicy::submit);
            (
                terminal,
                terminal_settings_changed,
                browser,
                browser_targets,
                sandbox,
                mcp_changed,
                mcp,
                expose_changed,
                expose_applied,
            )
        };

        // 7b. Hot-apply. A snapshot can differ in ANY live target — section
        // or subsection — so every one of them is pushed, not just the one
        // the operator happens to be thinking about. Undoing a route change
        // has to reach the running chain exactly like making it did;
        // `execution` was missing from the old hand-inlined rollback path
        // entirely, and passing only `LIVE_SECTIONS` here (instead of
        // `live_targets()`, which also carries `LIVE_SUBSECTIONS`) would
        // reintroduce the same gap for `policies.spend` today.
        let live_applied = {
            let mut live_targets = crate::config::reload_impact::live_targets();
            if !terminal_settings_changed {
                live_targets.retain(|target| *target != TERMINAL_TARGET);
            }
            if sandbox.is_none() {
                live_targets.retain(|target| *target != SANDBOX_TARGET);
            }
            live_targets.retain(|target| *target != MCP_EXPOSE_TARGET);
            let (mut live_applied, voice) = {
                let cfg = self.config.read().await;
                let mut applied = apply_live_sections_without_terminal(&cfg, &live_targets);
                if terminal.is_none()
                    && terminal_settings_changed
                    && self.terminal_settings_available(&cfg)
                {
                    applied.push(TERMINAL_TARGET);
                }
                (applied, submit_voice_live(&cfg, &live_targets))
            };
            if voice_landed(voice).await {
                live_applied.push(VOICE_ENABLE_TARGET);
            }
            if let Some(apply) = terminal {
                if terminal_landed(apply).await {
                    live_applied.push(TERMINAL_TARGET);
                }
            }
            live_targets.retain(|target| {
                !matches!(*target, BROWSER_POLICY_TARGET | BROWSER_SETTINGS_TARGET)
                    || browser_targets.contains(target)
            });
            browser_landed(browser, browser_targets, &mut live_applied, &mut warnings).await;
            if !mcp_changed {
                live_targets.retain(|target| *target != MCP_PROVIDER_TARGET);
            }
            mcp_provider_landed(mcp, &mut live_applied, &mut warnings).await;
            if expose_changed {
                live_targets.push(MCP_EXPOSE_TARGET);
                if expose_applied {
                    live_applied.push(MCP_EXPOSE_TARGET);
                }
            }
            self.apply_subagents(&mut live_applied, &mut warnings).await;
            self.apply_skills_provider("skills", &mut live_applied, &mut warnings)
                .await;
            self.reconcile_computer_use("policies.computer_use", &mut live_applied, &mut warnings)
                .await;
            if let Some(apply) = sandbox {
                record_sandbox_apply(apply, &mut live_applied, &mut warnings).await;
            }
            let complete = live_targets
                .iter()
                .all(|target| live_applied.contains(target));
            if !complete {
                warnings.push(
                    "Rollback persisted, but not every live target accepted the restored config; \
                     restart or reconcile the runtime before relying on live settings."
                        .to_string(),
                );
            }
            live_applied
        };

        info!(
            restored_from = %entry.timestamp,
            diff_count = diff.len(),
            live_applied = ?live_applied,
            "Config rolled back to snapshot"
        );

        Ok(RollbackResult {
            // `success` means "the rollback was applied" — the snapshot is
            // restored on disk and in memory. Whether every live target
            // accepted the restored config is a different fact, and it is
            // reported where it belongs: `live_applied` names the sections
            // that landed and `warnings` says what did not. Folding the
            // hot-apply completeness into `success` would report a
            // persisted rollback as a failure whenever one section could
            // not bind (an `execution` cap needs a live engine), and the
            // caller uses `success` to decide whether to tell the Panels
            // that the config changed at all.
            success: true,
            restored_from: entry.timestamp,
            diff,
            warnings,
            live_applied,
        })
    }
}

// =============================================================================
// Helper Functions (pub(crate) for use by RPC handlers)
// =============================================================================

async fn mcp_provider_landed(
    apply: Option<tokio::sync::oneshot::Receiver<ProviderReceipt>>,
    live_applied: &mut Vec<&'static str>,
    warnings: &mut Vec<String>,
) {
    let Some(apply) = apply else { return };
    match apply.await {
        Ok(receipt) if receipt.applied && receipt.error.is_none() => {
            live_applied.push(MCP_PROVIDER_TARGET);
        }
        Ok(receipt) => warnings.push(format!(
            "MCP policy persisted, runtime state is {:?}: {}",
            receipt.snapshot.state,
            receipt
                .error
                .map_or_else(|| "intent was rejected".into(), |error| error.to_string()),
        )),
        Err(_) => warnings.push("MCP policy persisted, supervisor receipt was lost".into()),
    }
}

/// Provisioning a host executable is not part of remote config mutation.
/// Compare the complete typed field so a patch of an ancestor cannot bypass it.
fn ensure_offline_stt_unchanged(
    previous: &crate::config::types::desktop::DesktopDaemonConfig,
    candidate: &crate::config::types::desktop::DesktopDaemonConfig,
) -> Result<()> {
    if previous.offline_stt != candidate.offline_stt {
        return Err(AlephError::invalid_config(
            "desktop.offline_stt must be changed locally in config.toml",
        ));
    }
    Ok(())
}

/// Serialize a `Config` to `serde_json::Value` with the project's standard
/// `AlephError::invalid_config` mapping. Three call sites in this module
/// (apply, commit_patch, rollback) need the same exact error message; one
/// helper keeps the wording in lockstep so a future grep for
/// "Failed to serialize config" lands every site.
fn config_to_json(config: &Config) -> Result<serde_json::Value> {
    serde_json::to_value(config)
        .map_err(|e| AlephError::invalid_config(format!("Failed to serialize config to JSON: {e}")))
}

async fn record_sandbox_apply(
    apply: SandboxLiveApply,
    live_applied: &mut Vec<&'static str>,
    warnings: &mut Vec<String>,
) {
    match apply.wait().await {
        Ok(()) => live_applied.push(SANDBOX_TARGET),
        Err(error) => warnings.push(format!(
            "Sandbox configuration persisted; live application failed: {error}"
        )),
    }
}
/// Navigate a dot-separated path into a JSON value.
///
/// Returns `None` if any intermediate segment is missing.
///
/// # Examples
/// ```ignore
/// let v = json!({"a": {"b": 42}});
/// assert_eq!(get_nested_value(&v, "a.b"), Some(&json!(42)));
/// assert_eq!(get_nested_value(&v, "a.c"), None);
/// ```
pub(crate) fn get_nested_value<'a>(
    root: &'a serde_json::Value,
    path: &str,
) -> Option<&'a serde_json::Value> {
    let mut current = root;
    for segment in path.split('.') {
        current = current.get(segment)?;
    }
    Some(current)
}

/// Set (deep-merge) a value at a dot-separated path.
///
/// Creates intermediate objects if they don't exist.
/// If both the existing value and the patch are objects, they are deep-merged.
/// Otherwise the patch replaces the existing value.
pub(crate) fn set_nested_value(
    root: &mut serde_json::Value,
    path: &str,
    patch: &serde_json::Value,
) -> Result<()> {
    let segments: Vec<&str> = path.split('.').collect();

    if segments.is_empty() {
        return Err(AlephError::invalid_config("Empty path"));
    }

    // Navigate to the parent, creating intermediate objects as needed
    let mut current = root;
    for segment in &segments[..segments.len() - 1] {
        if !current.is_object() {
            return Err(AlephError::invalid_config(format!(
                "Path segment '{segment}' is not an object"
            )));
        }
        current = current
            .as_object_mut()
            .ok_or_else(|| AlephError::invalid_config("Failed to access object".to_string()))?
            .entry(segment.to_string())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    }

    // Apply at the final segment
    let last_segment = segments.last().ok_or_else(|| {
        AlephError::invalid_config("Path must have at least one segment".to_string())
    })?;
    if !current.is_object() {
        return Err(AlephError::invalid_config(format!(
            "Cannot set '{path}': parent is not an object"
        )));
    }

    let obj = current
        .as_object_mut()
        .ok_or_else(|| AlephError::invalid_config("Failed to access target object".to_string()))?;
    let existing = obj
        .entry(last_segment.to_string())
        .or_insert(serde_json::Value::Null);

    if existing.is_object() && patch.is_object() {
        // Deep merge objects
        deep_merge(existing, patch);
    } else {
        // Replace the value
        *existing = patch.clone();
    }

    Ok(())
}

/// Recursively deep-merge `source` into `target`.
///
/// - If both are objects: merge keys recursively.
/// - An explicit `null` in `source` deletes that key from `target` rather
///   than setting it to a literal null — the only way a JSON-merge patch can
///   express "remove this map entry" (e.g. deleting a config map entry via
///   `{"presets": {"name": null}}`). This is safe for `Option<T>` struct
///   fields too: a missing key deserializes to the same `None` a present
///   `null` value would (both go through `#[serde(default)]`).
/// - Otherwise: source overwrites target.
pub(crate) fn deep_merge(target: &mut serde_json::Value, source: &serde_json::Value) {
    match (target.as_object_mut(), source.as_object()) {
        (Some(target_obj), Some(source_obj)) => {
            for (key, source_val) in source_obj {
                if source_val.is_null() {
                    target_obj.remove(key);
                    continue;
                }
                if let Some(target_val) = target_obj.get_mut(key) {
                    deep_merge(target_val, source_val);
                } else if source_val.is_object() {
                    let mut new_val = serde_json::Value::Object(serde_json::Map::new());
                    deep_merge(&mut new_val, source_val);
                    target_obj.insert(key.clone(), new_val);
                } else {
                    target_obj.insert(key.clone(), source_val.clone());
                }
            }
        }
        _ => {
            *target = source.clone();
        }
    }
}

fn browser_patch_covers(request: &PatchRequest, target: &str) -> bool {
    dotted_prefix_matches(target, &request.path)
        || (dotted_prefix_matches(&request.path, target) && request.patch.get("browser").is_some())
}

pub(crate) fn terminal_intent_changed(before: &TerminalConfig, after: &TerminalConfig) -> bool {
    before.enabled != after.enabled || before.provider_revision != after.provider_revision
}

/// Initialize the dry-run or no-op result before any pending live retry.
fn early_patch_result(
    top_section: String,
    diff: Vec<FieldDiff>,
    health_check: Option<HealthCheckResult>,
    warnings: Vec<String>,
) -> PatchResult {
    PatchResult {
        success: true,
        applied_sections: vec![top_section],
        diff,
        health_check,
        warnings,
        live_applied: Vec::new(),
        webhook_activation_changes: Vec::new(),
    }
}

/// Compute a flat list of field-level diffs between old and new values.
pub(crate) fn compute_diff(
    base_path: &str,
    old: Option<&serde_json::Value>,
    new: &serde_json::Value,
) -> Vec<FieldDiff> {
    let mut diffs = Vec::new();
    collect_leaf_diffs(base_path, old, new, &mut diffs);
    diffs
}

/// Recursively collect leaf-level diffs.
fn collect_leaf_diffs(
    path: &str,
    old: Option<&serde_json::Value>,
    new: &serde_json::Value,
    diffs: &mut Vec<FieldDiff>,
) {
    match (old, new) {
        // Both are objects: recurse into keys
        (Some(serde_json::Value::Object(old_obj)), serde_json::Value::Object(new_obj)) => {
            // Keys in new
            for (key, new_val) in new_obj {
                let child_path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                collect_leaf_diffs(&child_path, old_obj.get(key), new_val, diffs);
            }
            // Keys removed (in old but not in new) — not expected for merge,
            // but included for completeness
            for (key, old_val) in old_obj {
                if !new_obj.contains_key(key) {
                    let child_path = if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    diffs.push(FieldDiff {
                        path: child_path,
                        old_value: Some(old_val.clone()),
                        new_value: serde_json::Value::Null,
                    });
                }
            }
        }
        // Old is None (new section) and new is an object: recurse
        (None, serde_json::Value::Object(new_obj)) => {
            for (key, new_val) in new_obj {
                let child_path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                collect_leaf_diffs(&child_path, None, new_val, diffs);
            }
        }
        // Leaf comparison
        _ => {
            let changed = match old {
                Some(old_val) => old_val != new,
                None => true,
            };
            if changed {
                diffs.push(FieldDiff {
                    path: path.to_string(),
                    old_value: old.cloned(),
                    new_value: new.clone(),
                });
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_get_nested_value() {
        let v = json!({
            "providers": {
                "deepseek": {
                    "model": "deepseek-chat",
                    "temperature": 0.7
                }
            },
            "memory": {
                "enabled": true
            }
        });

        // Basic dot-path navigation
        assert_eq!(
            get_nested_value(&v, "providers.deepseek.model"),
            Some(&json!("deepseek-chat"))
        );
        assert_eq!(get_nested_value(&v, "memory.enabled"), Some(&json!(true)));

        // Top-level access
        assert!(get_nested_value(&v, "providers").unwrap().is_object());

        // Missing path
        assert_eq!(get_nested_value(&v, "providers.openai"), None);
        assert_eq!(get_nested_value(&v, "nonexistent"), None);
        assert_eq!(get_nested_value(&v, "providers.deepseek.missing"), None);
    }

    #[test]
    fn test_set_nested_value_new_key() {
        let mut v = json!({
            "providers": {
                "claude": {
                    "model": "claude-3"
                }
            }
        });

        // Add a new provider (sibling key) — should preserve existing
        set_nested_value(
            &mut v,
            "providers.deepseek",
            &json!({"model": "deepseek-chat"}),
        )
        .unwrap();

        // claude is preserved
        assert_eq!(
            get_nested_value(&v, "providers.claude.model"),
            Some(&json!("claude-3"))
        );
        // deepseek is added
        assert_eq!(
            get_nested_value(&v, "providers.deepseek.model"),
            Some(&json!("deepseek-chat"))
        );
    }

    #[test]
    fn test_set_nested_value_deep_merge() {
        let mut v = json!({
            "providers": {
                "deepseek": {
                    "model": "deepseek-chat",
                    "temperature": 0.7
                }
            }
        });

        // Merge: model is replaced, temperature is preserved, enabled is added
        set_nested_value(
            &mut v,
            "providers.deepseek",
            &json!({"model": "deepseek-v2", "enabled": true}),
        )
        .unwrap();

        assert_eq!(
            get_nested_value(&v, "providers.deepseek.model"),
            Some(&json!("deepseek-v2"))
        );
        assert_eq!(
            get_nested_value(&v, "providers.deepseek.temperature"),
            Some(&json!(0.7))
        );
        assert_eq!(
            get_nested_value(&v, "providers.deepseek.enabled"),
            Some(&json!(true))
        );
    }

    #[test]
    fn test_set_nested_value_create_intermediate() {
        let mut v = json!({});

        // Creates "a" and "b" intermediate objects, then sets "c"
        set_nested_value(&mut v, "a.b.c", &json!(42)).unwrap();

        assert_eq!(get_nested_value(&v, "a.b.c"), Some(&json!(42)));
        assert!(get_nested_value(&v, "a.b").unwrap().is_object());
        assert!(get_nested_value(&v, "a").unwrap().is_object());
    }

    #[test]
    fn test_deep_merge() {
        let mut target = json!({
            "a": 1,
            "b": {
                "x": 10,
                "y": 20
            }
        });

        let source = json!({
            "b": {
                "y": 99,
                "z": 30
            },
            "c": "new"
        });

        deep_merge(&mut target, &source);

        // a is untouched
        assert_eq!(target["a"], json!(1));
        // b.x is preserved
        assert_eq!(target["b"]["x"], json!(10));
        // b.y is overwritten
        assert_eq!(target["b"]["y"], json!(99));
        // b.z is added
        assert_eq!(target["b"]["z"], json!(30));
        // c is added
        assert_eq!(target["c"], json!("new"));
    }

    #[test]
    fn test_deep_merge_null_deletes_key() {
        // A null-patched key must be deleted rather than retained as a literal
        // null, because map values are typed configuration entries.
        let mut target = json!({
            "presets": {
                "a": {"enabled": true},
                "b": {"enabled": false}
            }
        });

        let source = json!({
            "presets": {
                "a": null
            }
        });

        deep_merge(&mut target, &source);

        assert!(
            target["presets"].get("a").is_none(),
            "null-patched key must be deleted, not set to null: {target}"
        );
        assert_eq!(target["presets"]["b"], json!({"enabled": false}));
    }

    #[test]
    fn test_compute_diff_new_section() {
        // Completely new section: all fields should appear as diffs
        let new_val = json!({
            "model": "deepseek-chat",
            "temperature": 0.7
        });

        let diffs = compute_diff("providers.deepseek", None, &new_val);

        assert_eq!(diffs.len(), 2);

        let model_diff = diffs.iter().find(|d| d.path == "providers.deepseek.model");
        assert!(model_diff.is_some());
        let model_diff = model_diff.unwrap();
        assert!(model_diff.old_value.is_none());
        assert_eq!(model_diff.new_value, json!("deepseek-chat"));

        let temp_diff = diffs
            .iter()
            .find(|d| d.path == "providers.deepseek.temperature");
        assert!(temp_diff.is_some());
        let temp_diff = temp_diff.unwrap();
        assert!(temp_diff.old_value.is_none());
        assert_eq!(temp_diff.new_value, json!(0.7));
    }

    #[test]
    fn test_compute_diff_changed_fields() {
        let old = json!({
            "model": "deepseek-chat",
            "temperature": 0.7,
            "enabled": true
        });

        let new = json!({
            "model": "deepseek-v2",
            "temperature": 0.7,
            "enabled": true
        });

        let diffs = compute_diff("providers.deepseek", Some(&old), &new);

        // Only model changed; temperature and enabled are the same
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].path, "providers.deepseek.model");
        assert_eq!(diffs[0].old_value, Some(json!("deepseek-chat")));
        assert_eq!(diffs[0].new_value, json!("deepseek-v2"));
    }

    // =========================================================================
    // Integration tests — full ConfigPatcher pipeline
    // =========================================================================

    use crate::config::backup::ConfigBackup;
    use crate::config::Config;
    use crate::sync_primitives::Arc;
    use tempfile::TempDir;

    /// Helper: build a ConfigPatcher wired to a temp directory.
    fn setup_patcher(tmp: &TempDir) -> (ConfigPatcher, PathBuf, PathBuf) {
        let config_path = tmp.path().join("config.toml");
        let backup_dir = tmp.path().join("backups");

        let initial_config = Config::default();
        initial_config.save_to_file(&config_path).unwrap();

        let config = Arc::new(tokio::sync::RwLock::new(initial_config));
        let backup = ConfigBackup::new(backup_dir.clone(), 10);
        let patcher = ConfigPatcher::new(config, config_path.clone(), backup);

        (patcher, config_path, backup_dir)
    }

    #[tokio::test]
    async fn i18n_legacy_clear_then_restart() {
        let tmp = TempDir::new().unwrap();
        let (patcher, path, _) = setup_patcher(&tmp);
        std::fs::write(&path, "[general]\nlanguage = 'zh-Hans'\n").unwrap();
        *patcher.config.write().await = Config::load_from_file(&path).unwrap();
        patcher.record_mtime();
        let clear = || provider_patch("general", json!({"language": null}));
        reject_provider_save(&patcher, clear()).await;
        assert_eq!(
            patcher.config.read().await.general.language.as_deref(),
            Some("zh-Hans")
        );
        let result = patcher.apply(clear()).await.unwrap();
        assert!(result.success);
        let cfg = Config::load_from_file(&path).unwrap();
        assert_eq!(cfg.general.language, None);
        assert_eq!(cfg.general.effective_response_language(), Some("zh-Hans"));
        let reset = provider_patch(
            "general",
            json!({"language": "en", "response_language": null}),
        );
        assert!(patcher.apply(reset).await.unwrap().success);
        let cfg = Config::load_from_file(&path).unwrap();
        assert_eq!(cfg.general.response_language.as_deref(), Some("auto"));
        assert_eq!(cfg.general.language.as_deref(), Some("en"));
    }

    fn provider_patch(path: &str, patch: serde_json::Value) -> PatchRequest {
        PatchRequest {
            path: path.into(),
            patch,
            health_check: false,
            dry_run: false,
        }
    }

    async fn reject_provider_save(patcher: &ConfigPatcher, request: PatchRequest) {
        // Make the incremental save fail after candidate validation and preparation.
        let path = patcher.config_path();
        let original = std::fs::read(path).unwrap();
        std::fs::write(path, "[broken").unwrap();
        patcher.record_mtime();
        let error = patcher.apply(request).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Failed to parse existing config"),
            "{error}"
        );
        std::fs::write(path, original).unwrap();
        patcher.record_mtime();
    }

    #[tokio::test]
    async fn provider_patch_withdraws_disabled_default_and_deleted_peer_only_after_save() {
        use crate::providers::{adapter::RequestPayload, DefaultProviderHandle, MockProvider};
        use crate::thinker::MultiProviderRegistry;

        let tmp = TempDir::new().unwrap();
        let (patcher, path, _) = setup_patcher(&tmp);
        let mock = |name: &str| Arc::new(MockProvider::new("ok").with_name(name));
        let registry = Arc::new(MultiProviderRegistry::new("alpha".into(), mock("alpha")));
        registry.register("beta".into(), mock("beta"));
        registry.register("gamma".into(), mock("gamma"));
        patcher.bind_llm_registry(&registry);
        {
            let mut config = patcher.config.write().await;
            config.general.default_provider = Some("alpha".into());
            for name in ["alpha", "beta", "gamma"] {
                config.providers.insert(
                    name.into(),
                    crate::config::ProviderConfig::test_config("model"),
                );
            }
            config.save_to_file(&path).unwrap();
        }
        patcher.record_mtime();
        let alpha = registry.current();
        let beta = registry.provider_by_name("beta").unwrap();
        let gamma = registry.provider_by_name("gamma").unwrap();
        let invalid = json!({"alpha": {"enabled": false}, "gamma": {"timeout_seconds": 0}});
        assert!(patcher
            .apply(provider_patch("providers", invalid))
            .await
            .is_err());
        assert!(alpha.process(RequestPayload::new(&[])).await.is_ok());
        let changes =
            json!({"alpha": {"enabled": false}, "beta": null, "gamma": {"timeout_seconds": 90}});
        reject_provider_save(&patcher, provider_patch("providers", changes.clone())).await;
        assert!(patcher.config.read().await.providers["alpha"].enabled);
        assert!(alpha.process(RequestPayload::new(&[])).await.is_ok());
        assert!(beta.process(RequestPayload::new(&[])).await.is_ok());
        patcher
            .apply(provider_patch("providers", changes))
            .await
            .unwrap();
        let saved = Config::load_from_file(&path).unwrap();
        assert!(!saved.providers["alpha"].enabled);
        assert!(!saved.providers.contains_key("beta"));
        assert_eq!(saved.providers["gamma"].timeout_seconds, 90);
        assert!(alpha.process(RequestPayload::new(&[])).await.is_err());
        assert!(beta.process(RequestPayload::new(&[])).await.is_err());
        assert!(Arc::ptr_eq(&gamma, &registry.current()));
        assert!(gamma.process(RequestPayload::new(&[])).await.is_ok());
    }

    #[tokio::test]
    async fn generation_patch_rejects_bad_replacement_before_any_removal_or_save() {
        use crate::capability::{ownership::OwnershipTree, zahir_facade::ZahirFacade};
        use crate::config::types::generation::GenerationProviderConfig;
        use crate::gateway::security::{SecurityStore, SharedTokenManager};
        use crate::generation::GenerationProviderRegistry;

        let tmp = TempDir::new().unwrap();
        let (patcher, path, _) = setup_patcher(&tmp);
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            tmp.path().join("test.vault"),
        ));
        vault.generate_token().unwrap();
        let patcher = patcher.with_vault(vault.clone());
        let registry = {
            let mut config = patcher.config.write().await;
            for name in ["alpha", "beta"] {
                vault
                    .store_secret(&format!("gen:{name}"), "fixture")
                    .unwrap();
                config
                    .generation
                    .image_providers
                    .insert(name.into(), GenerationProviderConfig::new("openai"));
            }
            config.save_to_file(&path).unwrap();
            GenerationProviderRegistry::mount(
                &patcher.config,
                &config.generation,
                &vault,
                ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new())),
            )
            .unwrap()
        };
        patcher.record_mtime();
        let disk = std::fs::read(&path).unwrap();
        let get = |name: &str| registry.read().unwrap().get(name);
        let alpha = get("alpha").unwrap();
        let beta = get("beta").unwrap();
        let section = "generation.image_providers";
        for removal in [json!({"enabled": false}), json!(null)] {
            let invalid = json!({"alpha": removal, "beta": {"provider_type": "openai_compat"}});
            let error = patcher
                .apply(provider_patch(section, invalid))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("Generation"), "{error}");
            assert_eq!(std::fs::read(&path).unwrap(), disk);
            let config = patcher.config.read().await;
            assert!(config.generation.image_providers["alpha"].enabled);
            assert_eq!(
                config.generation.image_providers["beta"].provider_type,
                "openai"
            );
            assert!(Arc::ptr_eq(&alpha, &get("alpha").unwrap()));
            assert!(Arc::ptr_eq(&beta, &get("beta").unwrap()));
        }
        let remove = || provider_patch(section, json!({"alpha": null}));
        reject_provider_save(&patcher, remove()).await;
        assert!(Arc::ptr_eq(&alpha, &get("alpha").unwrap()));
        assert!(Arc::ptr_eq(&beta, &get("beta").unwrap()));
        patcher.apply(remove()).await.unwrap();
        assert!(get("alpha").is_none());
        assert!(Arc::ptr_eq(&beta, &get("beta").unwrap()));
    }

    /// The hot-apply must happen inside the patcher, so every write surface
    /// gets it. `behavior` is the section whose liveness needs no boot-time
    /// global (its readers re-read the shared config), which makes it the one
    /// the unit test can observe end-to-end.
    #[tokio::test]
    async fn apply_reports_the_live_sections_it_actually_pushed() {
        let tmp = TempDir::new().unwrap();
        let (patcher, _config_path, _backup_dir) = setup_patcher(&tmp);
        patcher.record_mtime();

        let result = patcher
            .apply(PatchRequest {
                path: "behavior".to_string(),
                patch: json!({"output_mode": "instant"}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();

        assert!(result.success);
        assert!(!result.diff.is_empty());
        assert_eq!(
            result.live_applied,
            vec!["behavior"],
            "the patcher, not the calling surface, owns the hot-apply"
        );
    }

    #[tokio::test]
    async fn sandbox_patch_receipt_matches_the_selected_owner() {
        use crate::capability::provider::ProviderState;
        use crate::sandbox::provider::SandboxProvider;

        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _) = setup_patcher(&tmp);
        let owner = SandboxProvider::new(crate::sandbox::SandboxConfig {
            enabled: false,
            ..Default::default()
        });
        let patcher = patcher.with_sandbox_provider(owner.clone());
        patcher.record_mtime();

        let before = std::fs::read(&config_path).unwrap();
        let configured = Config::load_from_file(&config_path).unwrap().sandbox;
        let unrelated = patcher
            .apply(PatchRequest {
                path: "sandbox".into(),
                patch: json!({"default_timeout_seconds": configured.default_timeout_seconds}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();
        assert!(unrelated.diff.is_empty());
        assert!(unrelated.live_applied.is_empty());
        assert_eq!(owner.status().state, ProviderState::Disabled);

        let retry = patcher
            .apply(PatchRequest {
                path: "sandbox.enabled".into(),
                patch: json!(true),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();
        assert!(retry.diff.is_empty());
        assert_eq!(retry.live_applied, vec![SANDBOX_TARGET]);
        assert_eq!(owner.status().state, ProviderState::Cold);
        assert_eq!(std::fs::read(&config_path).unwrap(), before);

        for (enabled, revision, state) in [
            (false, "candidate", ProviderState::Disabled),
            (true, "bundled", ProviderState::Cold),
        ] {
            let result = patcher
                .apply(PatchRequest {
                    path: "sandbox".into(),
                    patch: json!({"enabled": enabled, "provider_revision": revision}),
                    health_check: false,
                    dry_run: false,
                })
                .await
                .unwrap();
            assert!(result.success);
            assert_eq!(result.live_applied, vec![SANDBOX_TARGET]);
            let status = owner.status();
            assert_eq!(status.state, state);
            assert_eq!(status.selected_enabled, enabled);
            assert_eq!(status.selected_revision, revision);
            assert!(status.active_revision.is_none());
            let persisted = Config::load_from_file(&config_path).unwrap();
            assert_eq!(persisted.sandbox.enabled, enabled);
            assert_eq!(
                persisted.sandbox.provider_revision.as_deref(),
                Some(revision)
            );
        }

        owner.seal_admission();
        let request = PatchRequest {
            path: "sandbox".into(),
            patch: json!({"provider_revision": "after-shutdown"}),
            health_check: false,
            dry_run: false,
        };
        let first = patcher.apply(request.clone()).await.unwrap();
        let retry = patcher.apply(request).await.unwrap();
        assert!(retry.diff.is_empty());
        for result in [first, retry] {
            assert!(result.success);
            assert!(result.live_applied.is_empty());
            assert!(result
                .warnings
                .iter()
                .any(|warning| warning.contains("live application failed")));
        }
        assert_eq!(owner.status().selected_revision, "bundled");
        assert_eq!(owner.status().state, ProviderState::Disabled);
        assert_eq!(
            Config::load_from_file(&config_path)
                .unwrap()
                .sandbox
                .provider_revision
                .as_deref(),
            Some("after-shutdown")
        );
        owner.close().await.unwrap();
    }

    #[tokio::test]
    async fn restart_only_sections_report_no_live_apply() {
        let tmp = TempDir::new().unwrap();
        let (patcher, _config_path, _backup_dir) = setup_patcher(&tmp);
        patcher.record_mtime();

        let result = patcher
            .apply(PatchRequest {
                path: "general".to_string(),
                patch: json!({"language": "zh-Hans"}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();

        assert!(result.success);
        assert!(
            result.live_applied.is_empty(),
            "a restart-only section must not claim a hot-apply"
        );
    }

    #[tokio::test]
    async fn dry_run_and_noop_never_claim_a_live_apply() {
        let tmp = TempDir::new().unwrap();
        let (patcher, _config_path, _backup_dir) = setup_patcher(&tmp);
        patcher.record_mtime();

        let dry = patcher
            .apply(PatchRequest {
                path: "behavior".to_string(),
                patch: json!({"output_mode": "instant"}),
                health_check: false,
                dry_run: true,
            })
            .await
            .unwrap();
        assert!(dry.live_applied.is_empty(), "a forecast applied nothing");

        // Apply for real, then repeat: the second call is a value-identical
        // no-op that persists nothing, so it must not report an effect either.
        let _ = patcher
            .apply(PatchRequest {
                path: "behavior".to_string(),
                patch: json!({"output_mode": "instant"}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();
        let noop = patcher
            .apply(PatchRequest {
                path: "behavior".to_string(),
                patch: json!({"output_mode": "instant"}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();
        assert!(noop.diff.is_empty(), "precondition: this is the no-op path");
        assert!(noop.live_applied.is_empty());
    }

    #[tokio::test]
    async fn browser_policy_patch_preflights_a_replacement_and_applies_passively() {
        use crate::capability::provider::ProviderState;
        use crate::gateway::browser_provider::BrowserProviderRuntime;

        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }

        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _) = setup_patcher(&tmp);
        let runtime = BrowserProviderRuntime::new(
            tmp.path().join("absent-server"),
            tmp.path().join("ownership"),
            BrowserProviderDesired::from_config(&Config::default()),
        );
        let patcher = patcher.with_browser_capability_source(Arc::new(
            BrowserCapabilitySource::new(runtime.clone()),
        ));
        patcher.record_mtime();
        let patch = |value| PatchRequest {
            path: "policies.browser".into(),
            patch: value,
            health_check: false,
            dry_run: false,
        };
        let before = std::fs::read(&config_path).unwrap();
        assert!(patcher
            .apply(patch(json!({"provider_revision": "missing"})))
            .await
            .is_err());
        assert_eq!(std::fs::read(&config_path).unwrap(), before);
        assert_eq!(runtime.snapshot().state, ProviderState::Cold);
        assert_eq!(runtime.snapshot().generation, 0);

        let result = patcher
            .apply(patch(json!({"enabled": false})))
            .await
            .unwrap();
        assert_eq!(result.live_applied, vec![BROWSER_POLICY_TARGET]);
        assert_eq!(runtime.snapshot().state, ProviderState::Disabled);
        assert_eq!(runtime.snapshot().generation, 0);
        assert!(std::fs::read_to_string(&config_path)
            .unwrap()
            .contains("enabled = false"));
        assert!(patcher
            .apply(patch(json!({"enabled": false})))
            .await
            .unwrap()
            .live_applied
            .is_empty());

        let result = patcher.rollback(None, false).await.unwrap();
        assert!(result.live_applied.contains(&BROWSER_POLICY_TARGET));
        assert_eq!(runtime.snapshot().state, ProviderState::Cold);
        assert_eq!(runtime.snapshot().generation, 0);
    }

    /// A rollback pushes every live section, not just the one the operator was
    /// thinking about — a restored snapshot can differ anywhere.
    #[tokio::test]
    async fn rollback_hot_applies_live_sections() {
        let tmp = TempDir::new().unwrap();
        let (patcher, _config_path, _backup_dir) = setup_patcher(&tmp);
        patcher.record_mtime();

        patcher
            .apply(PatchRequest {
                path: "behavior".to_string(),
                patch: json!({"output_mode": "instant"}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();

        let rolled = patcher.rollback(None, false).await.unwrap();
        assert!(rolled.success);
        assert!(
            rolled.live_applied.contains(&"behavior"),
            "undoing a live change must reach the runtime like making it did: {:?}",
            rolled.live_applied
        );
    }

    #[tokio::test]
    async fn shell_policy_ingress_patch_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let (patcher, path, _) = setup_patcher(&tmp);
        patcher.record_mtime();
        let target = "policies.panel_ingress";
        let apply = |patch| {
            patcher.apply(PatchRequest {
                path: target.into(),
                patch,
                health_check: false,
                dry_run: false,
            })
        };
        let result = apply(json!({
            "desktop_ipc": {"default":"ask"},
            "gateway_panel": {"overrides":{"bash":"deny"}},
        }))
        .await
        .unwrap();
        assert_eq!(result.live_applied, vec![target]);
        let before = Config::load_from_file(&path)
            .unwrap()
            .policies
            .panel_ingress;
        apply(json!({"desktop_ipc":{"default":"deny"}}))
            .await
            .unwrap();
        let after = Config::load_from_file(&path)
            .unwrap()
            .policies
            .panel_ingress;
        assert_ne!(before.desktop_ipc, after.desktop_ipc);
        assert_eq!(before.gateway_panel, after.gateway_panel);
        assert_eq!(patcher.config.read().await.policies.panel_ingress, after);
        let saved = std::fs::read(&path).unwrap();
        for invalid in [
            json!({"desktop_ipc":null, "other":{}}),
            json!({"desktop_ipc":null, "other":null}),
            json!({"gateway_panel":{"defalt":"allow"}}),
            json!({"desktop_ipc":{"default":"unknown"}}),
        ] {
            assert!(apply(invalid).await.is_err());
            assert_eq!(std::fs::read(&path).unwrap(), saved);
            assert_eq!(patcher.config.read().await.policies.panel_ingress, after);
        }
        apply(json!({"desktop_ipc":null})).await.unwrap();
        let cleared = Config::load_from_file(&path)
            .unwrap()
            .policies
            .panel_ingress;
        assert!(cleared.desktop_ipc.is_none());
        assert_eq!(before.gateway_panel, cleared.gateway_panel);
    }

    #[tokio::test]
    async fn mode_patch_accepts_auto_and_rejects_unknown_choices() {
        let tmp = TempDir::new().unwrap();
        let (patcher, _, _) = setup_patcher(&tmp);
        for (path, patch, valid) in [
            ("policies.mode", json!("work"), true),
            ("policies", json!({"mode":"auto"}), true),
            ("policies.mode", json!("unknown"), false),
            ("policies", json!({"mode":"unknown"}), false),
        ] {
            let result = patcher
                .apply(PatchRequest {
                    path: path.into(),
                    patch,
                    health_check: false,
                    dry_run: true,
                })
                .await;
            assert_eq!(result.is_ok(), valid, "{path}");
        }
    }

    #[tokio::test]
    async fn test_patcher_apply_dry_run() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _backup_dir) = setup_patcher(&tmp);
        patcher.record_mtime();

        // Snapshot the file content before the patch
        let before = tokio::fs::read_to_string(&config_path).await.unwrap();

        let request = PatchRequest {
            path: "general".to_string(),
            patch: json!({"language": "zh-Hans"}),
            health_check: false,
            dry_run: true,
        };

        let result = patcher.apply(request).await.unwrap();

        // Dry-run should report success and produce a non-empty diff
        assert!(result.success);
        assert!(!result.diff.is_empty());

        // But the file on disk must NOT have changed
        let after = tokio::fs::read_to_string(&config_path).await.unwrap();
        assert_eq!(before, after, "File should be unchanged after dry_run");
    }

    #[tokio::test]
    async fn computer_use_live_apply_patch_preserves_unavailable_desired_intent() {
        let tmp = TempDir::new().unwrap();
        let (patcher, path, _) = setup_patcher(&tmp);
        patcher.record_mtime();
        let request = || PatchRequest {
            path: "policies.computer_use".into(),
            patch: json!({"enabled": true, "provider_revision": "missing"}),
            health_check: false,
            dry_run: false,
        };
        let result = patcher.apply(request()).await.unwrap();
        assert!(result.success);
        assert!(!result.live_applied.contains(&"policies.computer_use"));
        assert!(result
            .warnings
            .iter()
            .any(|warning| warning.contains("Computer Use")));
        assert_eq!(
            Config::load_from_file(&path)
                .unwrap()
                .policies
                .computer_use
                .provider_revision
                .as_deref(),
            Some("missing")
        );
        let retry = patcher.apply(request()).await.unwrap();
        assert!(retry.diff.is_empty());
        assert!(!retry.live_applied.contains(&"policies.computer_use"));
        assert!(retry
            .warnings
            .iter()
            .any(|warning| warning.contains("Computer Use")));
    }

    #[tokio::test]
    async fn test_patcher_apply_writes_config() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _backup_dir) = setup_patcher(&tmp);
        patcher.record_mtime();

        let request = PatchRequest {
            path: "general".to_string(),
            patch: json!({"language": "zh-Hans"}),
            health_check: false,
            dry_run: false,
        };

        let result = patcher.apply(request).await.unwrap();
        assert!(result.success);
        assert!(!result.diff.is_empty());

        // In-memory config should reflect the change
        let config = patcher.config.read().await;
        assert_eq!(config.general.language, Some("zh-Hans".to_string()));

        // File on disk should contain the new language value
        let file_content = tokio::fs::read_to_string(&config_path).await.unwrap();
        assert!(
            file_content.contains("zh-Hans"),
            "Saved file should contain the patched language value"
        );
    }

    #[tokio::test]
    async fn offline_stt_cannot_be_changed_through_config_patch() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _) = setup_patcher(&tmp);
        patcher.record_mtime();
        let before = tokio::fs::read(&config_path).await.unwrap();

        for (path, patch) in [
            ("desktop.offline_stt.executable", json!("/tmp/whisper-cli")),
            (
                "desktop",
                json!({"offline_stt": {"executable": "/tmp/whisper-cli", "model": "/tmp/model.bin"}}),
            ),
        ] {
            let error = patcher
                .apply(PatchRequest {
                    path: path.into(),
                    patch,
                    health_check: false,
                    dry_run: false,
                })
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("desktop.offline_stt must be changed locally"),
                "{error}"
            );
        }
        assert_eq!(tokio::fs::read(&config_path).await.unwrap(), before);
        assert!(patcher.config.read().await.desktop.offline_stt.is_none());

        patcher
            .apply(PatchRequest {
                path: "desktop".into(),
                patch: json!({"allow_global_pointer": true}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();
        assert!(patcher.config.read().await.desktop.allow_global_pointer);
    }

    #[tokio::test]
    async fn offline_stt_snapshot_cannot_reinstall_a_removed_recognizer() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _) = setup_patcher(&tmp);
        let previous_file = tmp.path().join("old-installation.toml");
        let mut older = Config::default();
        older.desktop.allow_global_pointer = true;
        older.save_to_file(&previous_file).unwrap();
        add_offline_stt_on_disk(&previous_file).await;
        patcher.backup.create_snapshot(&previous_file).unwrap();

        let preview = patcher.rollback(None, true).await.unwrap();
        assert!(preview
            .diff
            .iter()
            .any(|entry| entry.path == "desktop.allow_global_pointer"));
        assert!(preview
            .diff
            .iter()
            .all(|entry| !entry.path.starts_with("desktop.offline_stt")));
        patcher.rollback(None, false).await.unwrap();
        let desktop = Config::load_from_file(&config_path).unwrap().desktop;
        assert!(desktop.allow_global_pointer);
        assert!(desktop.offline_stt.is_none());
        assert!(patcher.config.read().await.desktop.offline_stt.is_none());
    }

    #[tokio::test]
    async fn offline_stt_rollback_to_predeployment_snapshot_keeps_running_installation() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _) = setup_patcher(&tmp);
        let previous_file = tmp.path().join("before-deployment.toml");
        let mut older = Config::default();
        older.desktop.allow_global_pointer = true;
        older.save_to_file(&previous_file).unwrap();
        patcher.backup.create_snapshot(&previous_file).unwrap();
        add_offline_stt_on_disk(&config_path).await;
        let running = Config::load_from_file(&config_path).unwrap();
        let installation = running.desktop.offline_stt.clone().unwrap();
        *patcher.config.write().await = running;

        let preview = patcher.rollback(None, true).await.unwrap();
        assert!(preview
            .diff
            .iter()
            .any(|entry| entry.path == "desktop.allow_global_pointer"));
        assert!(preview
            .diff
            .iter()
            .all(|entry| !entry.path.starts_with("desktop.offline_stt")));
        patcher.rollback(None, false).await.unwrap();
        let desktop = Config::load_from_file(&config_path).unwrap().desktop;
        assert!(desktop.allow_global_pointer);
        assert_eq!(desktop.offline_stt.as_ref(), Some(&installation));
        assert_eq!(
            patcher.config.read().await.desktop.offline_stt.as_ref(),
            Some(&installation)
        );
    }

    #[tokio::test]
    async fn offline_stt_rollback_ignores_invalid_historical_installation() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _) = setup_patcher(&tmp);
        let previous_file = tmp.path().join("historical.toml");
        let historical = "[desktop]\nallow_global_pointer = true\n\
                          [desktop.offline_stt]\nexecutable = 42\n";
        tokio::fs::write(&previous_file, historical).await.unwrap();
        assert!(Config::load_from_file(&previous_file).is_err());
        let snapshot = patcher.backup.create_snapshot(&previous_file).unwrap();

        let preview = patcher.rollback(None, true).await.unwrap();
        assert!(preview
            .diff
            .iter()
            .any(|entry| entry.path == "desktop.allow_global_pointer"));
        assert!(preview
            .diff
            .iter()
            .all(|entry| !entry.path.starts_with("desktop.offline_stt")));
        patcher.rollback(None, false).await.unwrap();
        let desktop = Config::load_from_file(&config_path).unwrap().desktop;
        assert!(desktop.allow_global_pointer);
        assert!(desktop.offline_stt.is_none());
        assert_eq!(
            tokio::fs::read_to_string(snapshot).await.unwrap(),
            historical
        );
    }

    async fn add_offline_stt_on_disk(path: &std::path::Path) {
        let mut contents = tokio::fs::read_to_string(path).await.unwrap();
        contents.push_str(
            "\n[desktop.offline_stt]\nexecutable = '/tmp/local-whisper'\nmodel = '/tmp/local-model.bin'\n",
        );
        tokio::fs::write(path, contents).await.unwrap();
    }

    #[tokio::test]
    async fn offline_stt_disk_edit_survives_desktop_patch_without_mtime_baseline() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _) = setup_patcher(&tmp);
        add_offline_stt_on_disk(&config_path).await;
        let before = Config::load_from_file(&config_path)
            .unwrap()
            .desktop
            .offline_stt;
        assert!(before.is_some());

        patcher
            .apply(PatchRequest {
                path: "desktop.allow_global_pointer".into(),
                patch: json!(true),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();

        let desktop = Config::load_from_file(&config_path).unwrap().desktop;
        assert!(desktop.allow_global_pointer);
        assert_eq!(desktop.offline_stt, before);
        assert!(patcher.config.read().await.desktop.offline_stt.is_none());
    }

    #[tokio::test]
    async fn offline_stt_disk_edit_survives_rollback_without_mtime_baseline() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _) = setup_patcher(&tmp);
        let mut older = Config::default();
        older.desktop.allow_global_pointer = true;
        let previous_file = tmp.path().join("previous.toml");
        older.save_to_file(&previous_file).unwrap();
        patcher.backup.create_snapshot(&previous_file).unwrap();
        add_offline_stt_on_disk(&config_path).await;
        let before = Config::load_from_file(&config_path)
            .unwrap()
            .desktop
            .offline_stt;
        assert!(before.is_some());

        patcher.rollback(None, false).await.unwrap();

        let desktop = Config::load_from_file(&config_path).unwrap().desktop;
        assert!(desktop.allow_global_pointer);
        assert_eq!(desktop.offline_stt, before);
        assert!(patcher.config.read().await.desktop.offline_stt.is_none());
    }

    #[tokio::test]
    async fn offline_stt_is_not_recreated_by_patch_after_manual_config_deletion() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _) = setup_patcher(&tmp);
        add_offline_stt_on_disk(&config_path).await;
        let boot_config = Config::load_from_file(&config_path).unwrap();
        assert!(boot_config.desktop.offline_stt.is_some());
        *patcher.config.write().await = boot_config;
        tokio::fs::remove_file(&config_path).await.unwrap();

        patcher
            .apply(PatchRequest {
                path: "desktop.allow_global_pointer".into(),
                patch: json!(true),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();

        let desktop = Config::load_from_file(&config_path).unwrap().desktop;
        assert!(desktop.allow_global_pointer);
        assert!(desktop.offline_stt.is_none());
    }

    #[tokio::test]
    async fn offline_stt_is_not_recreated_by_rollback_after_manual_config_deletion() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _) = setup_patcher(&tmp);
        let mut older = Config::default();
        older.desktop.allow_global_pointer = true;
        let previous_file = tmp.path().join("previous.toml");
        older.save_to_file(&previous_file).unwrap();
        add_offline_stt_on_disk(&previous_file).await;
        patcher.backup.create_snapshot(&previous_file).unwrap();
        add_offline_stt_on_disk(&config_path).await;
        let boot_config = Config::load_from_file(&config_path).unwrap();
        assert!(boot_config.desktop.offline_stt.is_some());
        *patcher.config.write().await = boot_config;
        tokio::fs::remove_file(&config_path).await.unwrap();

        patcher.rollback(None, false).await.unwrap();

        let desktop = Config::load_from_file(&config_path).unwrap().desktop;
        assert!(desktop.allow_global_pointer);
        assert!(desktop.offline_stt.is_none());
    }

    #[tokio::test]
    async fn test_patcher_creates_backup() {
        let tmp = TempDir::new().unwrap();
        let (patcher, _config_path, backup_dir) = setup_patcher(&tmp);
        patcher.record_mtime();

        let request = PatchRequest {
            path: "general".to_string(),
            patch: json!({"language": "zh-Hans"}),
            health_check: false,
            dry_run: false,
        };

        patcher.apply(request).await.unwrap();

        // A backup should have been created in the backup directory
        assert!(backup_dir.exists(), "Backup directory should be created");
        let mut entries = Vec::new();
        let mut dir = tokio::fs::read_dir(&backup_dir).await.unwrap();
        while let Some(entry) = dir.next_entry().await.unwrap() {
            entries.push(entry);
        }
        assert_eq!(entries.len(), 1, "Exactly one backup snapshot expected");
    }

    #[tokio::test]
    async fn test_patcher_noop_skips_write_and_backup() {
        // A value-identical re-patch must be a no-op: no new backup snapshot
        // (so idempotent retries can't evict real restore points from the ring)
        // and no rewrite of config.toml (mtime stays put).
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, backup_dir) = setup_patcher(&tmp);
        patcher.record_mtime();

        // First apply: a real change. Leaves one backup snapshot.
        patcher
            .apply(PatchRequest {
                path: "general".to_string(),
                patch: json!({"language": "zh-Hans"}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();
        let backups_after_first = {
            let mut dir = tokio::fs::read_dir(&backup_dir).await.unwrap();
            let mut n = 0;
            while dir.next_entry().await.unwrap().is_some() {
                n += 1;
            }
            n
        };
        assert_eq!(backups_after_first, 1, "first apply should snapshot once");
        let file_after_first = tokio::fs::read_to_string(&config_path).await.unwrap();

        // Second apply: the SAME value. The diff is empty -> no-op.
        let result = patcher
            .apply(PatchRequest {
                path: "general".to_string(),
                patch: json!({"language": "zh-Hans"}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();
        assert!(result.success, "a no-op patch still reports success");
        assert!(
            result.diff.is_empty(),
            "no-op patch must report an empty diff"
        );

        // No second snapshot was taken; the backup ring is untouched.
        let backups_after_noop = {
            let mut dir = tokio::fs::read_dir(&backup_dir).await.unwrap();
            let mut n = 0;
            while dir.next_entry().await.unwrap().is_some() {
                n += 1;
            }
            n
        };
        assert_eq!(
            backups_after_noop, 1,
            "a no-op patch must NOT create a backup snapshot"
        );
        // config.toml is byte-identical to before the no-op.
        assert_eq!(
            tokio::fs::read_to_string(&config_path).await.unwrap(),
            file_after_first,
            "a no-op patch must NOT rewrite config.toml"
        );
    }

    #[tokio::test]
    async fn test_patcher_conflict_detection() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _backup_dir) = setup_patcher(&tmp);
        patcher.record_mtime();

        // First patch succeeds
        let request1 = PatchRequest {
            path: "general".to_string(),
            patch: json!({"language": "en"}),
            health_check: false,
            dry_run: false,
        };
        patcher.apply(request1).await.unwrap();

        // Externally modify the file behind the patcher's back
        // Sleep briefly to guarantee a different mtime
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        tokio::fs::write(&config_path, "# externally modified\n")
            .await
            .unwrap();

        // Second patch should fail with conflict
        let request2 = PatchRequest {
            path: "general".to_string(),
            patch: json!({"language": "zh-Hans"}),
            health_check: false,
            dry_run: false,
        };
        let err = patcher.apply(request2).await.unwrap_err();
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("modified externally"),
            "Expected 'modified externally' in error, got: {}",
            err_msg
        );
    }

    #[tokio::test]
    async fn test_rollback_restores_previous_value() {
        let tmp = TempDir::new().unwrap();
        let (patcher, _config_path, _backup_dir) = setup_patcher(&tmp);
        patcher.record_mtime();

        // Apply a patch — this snapshots the ORIGINAL config (language=None)
        // before writing language="zh-Hans".
        patcher
            .apply(PatchRequest {
                path: "general".to_string(),
                patch: json!({"language": "zh-Hans"}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();
        assert_eq!(
            patcher.config.read().await.general.language,
            Some("zh-Hans".to_string())
        );

        // list_backups should now surface the pre-patch snapshot.
        let backups = patcher.list_backups().unwrap();
        assert_eq!(
            backups.len(),
            1,
            "the apply() should have left one snapshot"
        );

        // Roll back to the latest snapshot (the pre-patch original).
        let result = patcher.rollback(None, false).await.unwrap();
        assert!(result.success);
        assert!(!result.diff.is_empty());

        // The live config is back to the original (no language set).
        assert_eq!(patcher.config.read().await.general.language, None);
    }

    #[tokio::test]
    async fn test_rollback_dry_run_does_not_write() {
        let tmp = TempDir::new().unwrap();
        let (patcher, config_path, _backup_dir) = setup_patcher(&tmp);
        patcher.record_mtime();

        patcher
            .apply(PatchRequest {
                path: "general".to_string(),
                patch: json!({"language": "zh-Hans"}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();

        let before = tokio::fs::read_to_string(&config_path).await.unwrap();
        let result = patcher.rollback(None, true).await.unwrap();
        assert!(result.success);

        // dry_run: in-memory and on-disk state are both unchanged.
        assert_eq!(
            patcher.config.read().await.general.language,
            Some("zh-Hans".to_string())
        );
        assert_eq!(
            tokio::fs::read_to_string(&config_path).await.unwrap(),
            before
        );
    }

    #[tokio::test]
    async fn test_rollback_with_no_backups_errors() {
        let tmp = TempDir::new().unwrap();
        let (patcher, _config_path, _backup_dir) = setup_patcher(&tmp);
        let err = patcher.rollback(None, false).await.unwrap_err().to_string();
        assert!(err.contains("No config backups available"), "got: {err}");
    }

    #[tokio::test]
    async fn health_check_skips_non_provider_path() {
        // A non-`providers.*` path is never probed, regardless of vault wiring.
        let tmp = TempDir::new().unwrap();
        let (patcher, _config_path, _backup_dir) = setup_patcher(&tmp);
        let result = patcher.run_provider_health_check("general").await;
        assert!(matches!(result, HealthCheckResult::Skipped));
    }

    #[tokio::test]
    async fn health_check_skips_without_vault() {
        // Even a provider path reports Skipped (never Failed) when no vault is
        // wired — verification is best-effort, never a write gate.
        let tmp = TempDir::new().unwrap();
        let (patcher, _config_path, _backup_dir) = setup_patcher(&tmp);
        let result = patcher.run_provider_health_check("providers.openai").await;
        assert!(matches!(result, HealthCheckResult::Skipped));
    }
}
