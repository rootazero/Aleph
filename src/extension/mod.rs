//! Extension System - Plugin and Skill Management
//!
//! This module provides a unified extension system for Aleph.
//!
//! # Architecture
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────────────────┐
//! │                        ExtensionManager                                │
//! │  - Orchestrates discovery, loading, registration, integration          │
//! └────────────────────────────┬───────────────────────────────────────────┘
//!                              │
//!          ┌───────────────────┼───────────────────┐
//!          ▼                   ▼                   ▼
//!     PluginRegistry      PluginLoader        SkillSystem
//!   (unified registry)  (Node.js, WASM)    (skills, agents)
//!          │                   │                   │
//!          └───────────────────┼───────────────────┘
//!                              │
//!                              │
//!                              ▼
//!                        HookExecutor
//!                       (unified hooks)
//! ```

pub mod activation_gate;
mod canonical_handler;
pub mod hooks;
mod lifecycle;
mod loader;
pub mod marketplace;
pub mod runtime;
mod runtime_owner;
pub mod validation;
pub mod visibility;

pub mod capability;
#[cfg(test)]
mod claude_cache_tests;
pub mod context_adapter;
pub(crate) mod declared_model;
pub mod effects;
pub mod registrar;

mod error;
pub(crate) mod inline_shell;
pub(crate) mod manager_global;
pub mod manifest;
pub mod mcp_config;
#[cfg(test)]
mod mcp_plugin_tests;
pub(crate) mod native;
mod native_runtime;
mod panel;
pub(crate) mod panel_publication;
mod plugin_ops;
pub mod plugin_secrets;
pub mod plugin_state;
pub(crate) mod plugin_target;
pub mod plugin_trust;
pub mod plugin_vars;
mod projection;
pub(crate) mod readiness;
pub mod registry;
mod service_manager;
mod service_ops;
mod skill_ops;
mod skill_tool;
mod slash_effect;
mod template;
mod types;
pub mod watcher;

pub use effects::{
    async_disposer, sync_disposer, DisposeOutcome, DisposeReport, Disposer, EffectScope, PluginId,
};
pub use error::*;
pub use lifecycle::{DiscoveredPluginIds, MountError, ReloadReport, UnmountError};
pub use loader::PluginLoader;
pub use manager_global::{
    decline_extension_manager, init_extension_manager, is_extension_manager_initialized,
    try_extension_manager,
};
pub use manifest::*;
pub use registry::*;
pub use service_manager::ServiceManager;
pub(crate) use template::{inline_commands, run_inline, SKILL_DIR_TOKEN};
pub use template::{
    inline_shell_command, split_arguments, InlineArgs, InlineShell, InlineSite, PromptDialect,
    SkillTemplate, TemplateCtx, SKILL_DIR_VARIABLE,
};
pub use types::*;

// Re-export marketplace types
pub use marketplace::types::{MarketplaceConfig, MarketplaceSourceType};

// Re-export new plugin system types (Phase 1)
pub use capability::{CapabilityDeclaration, CapabilitySource, SourceFormat, Tier};
pub use manifest::PluginManifest;
pub use registry::{HookRegistration, PluginRegistry, ToolRegistration};
pub use types::{PluginKind, PluginOrigin, PluginRecord, PluginStatus};

use crate::discovery::{DiscoveryConfig, DiscoveryManager};
use crate::sync_primitives::Arc;
use crate::sync_primitives::Mutex as StdMutex;
use crate::sync_primitives::RwLock as StdRwLock;
use crate::sync_primitives::{AtomicU64, Ordering};
use hooks::{HookExecutor, HookInput, HookRegistry, ShellHookConsent};
use manifest::adapter::AdapterRegistry;
#[allow(unused_imports)]
use serde::{Deserialize, Serialize}; // for OwnerTrustPolicyConfig
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Weak;
use tokio::sync::{watch, Mutex, RwLock};
use watcher::{ExtensionChangeEvent, ExtensionChangeType, ExtensionWatcher, InternalWriteTracker};

// =============================================================================
// Cache State
// =============================================================================

/// Cache state for lazy-loading
#[derive(Debug, Default)]
struct CacheState {
    /// Whether declaration discovery has completed successfully. This is only
    /// a derived work cache; it is not enabled state, provider state, a
    /// generation map, an owner table, or cleanup authority.
    discovered: bool,
    /// Whether components have been loaded
    loaded: bool,
}

/// Extension system configuration
#[derive(Debug, Clone, Default)]
pub struct ExtensionConfig {
    /// Discovery configuration
    pub discovery: DiscoveryConfig,

    /// Override for the durable plugin activation document
    /// (`<data_dir>/plugins.toml`).
    ///
    /// `None` resolves the standard location. Tests set this to a temp path:
    /// the alternative — pointing `ALEPH_HOME` somewhere else — is a
    /// **process-global** switch, and libtest runs in parallel, so two tests
    /// would silently fight over it.
    pub plugins_config_path: Option<PathBuf>,

    /// Extra plugin-parent directories to scan, **test-only**.
    ///
    /// Production plugin parents come from `ALEPH_HOME` and the project
    /// registry, both process-global — so without this a test cannot give a
    /// manager its own plugin tree without fighting every sibling test for the
    /// same environment variable. Gated on `cfg(test)` so it cannot become an
    /// undocumented production knob with no consumers (R10).
    #[cfg(test)]
    pub extra_plugin_parents: Vec<crate::discovery::ProjectPluginParent>,
    // NOTE: there is deliberately no `owner_trust` field here.
    //
    // One existed, alongside an `OwnerTrustPolicyConfig` DTO, and had zero
    // producers: the only production constructor is `with_defaults()`, which
    // passes `ExtensionConfig::default()`, so the policy was permissive on
    // every install and `PluginStatus::Blocked` was unreachable. The durable
    // answer now lives in `plugins.toml` (`[trust] enforce` plus per-entry
    // `trusted`), which the manager already loads two statements above. Adding
    // an override here as well would give "may this plugin load" two sources —
    // and the one an operator edits would be the one that loses.
}

/// One directory found by discovery, with the facts the registry walk needs
/// and the scan is the only place that knows.
struct DiscoveredExtensionDir {
    path: PathBuf,
    /// Where it came from, per [`PluginOrigin::classify`].
    origin: PluginOrigin,
    /// Automatically discovered workspace packages carry no install consent.
    needs_directory_grant: bool,
    /// Who may see it, per [`visibility::ScopeKey::from_discovery`].
    scope_key: visibility::ScopeKey,
}

/// One discovery pass as the load walk consumes it: the plugin roots, and
/// the sources that pass could not read (`PluginDiscovery::unreadable`).
struct CollectedPluginDirs {
    dirs: Vec<DiscoveredExtensionDir>,
    unreadable: Vec<PathBuf>,
}

/// Extension Manager - main entry point for the extension system
pub struct ExtensionManager {
    /// Discovery manager. Shared (`Arc`) because it is one of the
    /// [`projection::Views`] handles the server-start watcher captures.
    discovery: Arc<DiscoveryManager>,

    /// Packages found by opening a folder need the owner's explicit per-instance grant.
    directory_instances: crate::sync_primitives::RwLock<HashSet<visibility::PluginInstanceKey>>,

    /// Hook executor
    hook_executor: Arc<HookRegistry>,

    /// Cache state for lazy-loading
    cache_state: Arc<RwLock<CacheState>>,

    /// Plugin loader for runtime plugins (Node.js, WASM)
    plugin_loader: Arc<RwLock<PluginLoader>>,

    /// Plugin registry for runtime registrations
    plugin_registry: Arc<RwLock<PluginRegistry>>,

    /// Service lifecycle manager
    service_manager: Arc<RwLock<ServiceManager>>,

    /// Adapter registry for capability-driven manifest parsing. Shared
    /// (`Arc`) so the cold discovery scan can run it on the blocking pool
    /// (`lifecycle.rs::scan_plugins_blocking`) without building a second one.
    adapter_registry: Arc<AdapterRegistry>,

    /// Skill System v2 (independent bounded context)
    skill_system: crate::skill::SkillSystem,

    /// One synchronous projection of the registry's tool registrations and
    /// package winners for request-time lookup.
    plugin_runtime_view: Arc<StdRwLock<PluginRuntimeView>>,

    /// Monotonic revision for active plugin tool snapshot changes.
    plugin_tool_revision: watch::Sender<u64>,

    /// One lifecycle-owned generation of Panel declarations, immutable bytes and internal scope.
    panel_publication: Arc<StdRwLock<panel_publication::PanelAssetPublicationStore>>,

    /// Serialises lifecycle transitions and plugin mounts.
    load_guard: Arc<Mutex<()>>,

    /// Serialises the whole boot pass of [`Self::ensure_loaded`].
    ///
    /// A separate mutex from `load_guard` because the boot pass must give
    /// `load_guard` up while it activates Cold owners: the retained
    /// activation task acquires `load_guard` itself for its mount effects.
    /// Without this second mutex, a concurrent `ensure_loaded` caller would
    /// see `loaded == false` during the activation window and start a second
    /// discovery pass in the middle of the first one.
    boot_guard: Arc<Mutex<()>>,

    /// Memory extension registry (Spec 4 Task 11).
    /// When set, `mount` registers a plugin's `[memory]` section as a
    /// `McpMemoryExtension` (`memory_extension` step); `None` records a skip.
    /// Wrapped in `RwLock` so it can be injected after construction (the manager
    /// is typically behind an Arc by the time Task 11 calls `set_memory_registry`).
    memory_registry: crate::sync_primitives::RwLock<
        Option<crate::sync_primitives::Arc<crate::memory::extensions::MemoryExtensionRegistry>>,
    >,

    /// Owner trust policy (P3.5 — openclaw parity). When set to
    /// `OwnerTrustPolicy::restrictive(allowlist)`, plugins from
    /// `Workspace` / `Global` origins are only loaded when their id is
    /// in the allowlist. Default is `permissive()` (legacy behaviour:
    /// every plugin loads). Updated by [`Self::set_owner_trust_policy`].
    owner_trust_policy:
        Arc<crate::sync_primitives::RwLock<crate::extension::plugin_trust::OwnerTrustPolicy>>,

    /// Durable per-plugin activation state (`<data_dir>/plugins.toml`).
    ///
    /// The single source for "did the operator disable this plugin?". Read in
    /// `load_all` so the answer survives a restart, written by
    /// `set_plugin_enabled` — which every toggle face already funnels through.
    /// See `plugin_state.rs` for why this replaced the `.disabled` marker.
    plugins_config: Arc<RwLock<crate::extension::plugin_state::PluginsConfig>>,

    /// Where [`Self::plugins_config`] is persisted. Resolved once at
    /// construction against the same root the skill twin uses.
    plugins_config_path: PathBuf,

    /// Set when the durable document could not be read at construction.
    ///
    /// `Some(reason)` means the in-memory document is the restricted
    /// stand-in, not the operator's file: plugin preferences must not be
    /// written back until the file is repaired, because saving now would
    /// overwrite the operator's trust decisions with a stand-in document.
    plugins_config_error: Option<String>,

    /// Test-only extra plugin parents; see [`ExtensionConfig::extra_plugin_parents`].
    #[cfg(test)]
    extra_plugin_parents: Vec<crate::discovery::ProjectPluginParent>,

    /// Live MCP manager handle, used by `mount` to register plugin-owned MCP
    /// servers as **transient** (runtime-only) servers (`mcp_server` step).
    /// `None` until [`Self::set_mcp_handle`] at boot; CLI/test paths leave it
    /// unset and the step is recorded as skipped. Wrapped in `RwLock<Option<_>>`
    /// because the manager is behind an `Arc` by the time the MCP manager
    /// materialises, mirroring the `memory_registry` injection pattern.
    mcp_handle: crate::sync_primitives::RwLock<Option<crate::mcp::McpManagerHandle>>,

    /// Live tool catalog, so `mount` can register a plugin's `commands/*.md`
    /// as slash entries and `unmount` can remove them. `None` until
    /// [`Self::set_tool_catalog`] is called at server boot (CLI/test paths
    /// leave it unset, and the `slash_command` step is recorded as skipped).
    /// Same injection shape as `mcp_handle` and `memory_registry`, for the
    /// same reason: the manager is behind an `Arc` before the catalog exists.
    tool_catalog: crate::sync_primitives::RwLock<Option<Arc<crate::tool_metadata::ToolCatalog>>>,

    /// The one canonical tool handler registry (`canonical_tools` in
    /// `agent_init`), so a future producer can publish plugin callables into
    /// the same dispatch authority the server dispatches through. `None`
    /// until [`Self::set_tool_handler_registry`] at server boot; CLI/test
    /// paths leave it unset. Same injection shape as `mcp_handle`,
    /// `memory_registry` and `tool_catalog`: the manager is behind an `Arc`
    /// before the registry exists. This is a resource handle, not a mirror
    /// of callable rows and not a second registration authority.
    tool_handler_registry:
        Arc<crate::sync_primitives::RwLock<Option<Arc<crate::tools::ToolHandlerRegistry>>>>,

    /// File watcher for hot-reloading commands/agents/plugins/hooks.json.
    /// `None` until [`Self::start_watcher`] is called (test/CLI paths skip
    /// the watcher entirely).
    watcher: StdMutex<Option<Arc<ExtensionWatcher>>>,

    /// Tracks paths Aleph itself just wrote so the watcher can skip them
    /// and avoid a write→reload→write feedback loop. Shared with the watcher
    /// callback via `Arc`.
    internal_writes: Arc<InternalWriteTracker>,

    /// Counts how many times `reload()` has executed since construction.
    /// Exposed via [`Self::reload_count`] — used by integration tests to
    /// assert at-most-once reload behaviour on adjacent watcher events.
    reload_count: AtomicU64,

    /// One [`EffectScope`] per mounted plugin — everything `mount` put into
    /// the runtime, owned here so `unmount` can take it all back out. A std
    /// mutex, never held across an `await`: `lifecycle.rs` removes the scope
    /// under the lock and disposes it after.
    scopes: Arc<StdMutex<HashMap<visibility::PluginInstanceKey, effects::EffectScope>>>,

    /// Instance ownership, not a callable registry or a desired-state store.
    runtime_owners:
        Arc<StdMutex<HashMap<visibility::PluginInstanceKey, Arc<runtime_owner::RuntimeOwner>>>>,
    native_mounts: StdMutex<HashMap<visibility::PluginInstanceKey, native_runtime::MountedNative>>,

    /// Weak self-reference installed at the single Arc ownership boundary.
    /// Retained activation work may borrow the live manager's authorities
    /// without retaining the manager and creating a self-cycle.
    activation_manager: StdMutex<Option<Weak<ExtensionManager>>>,
}

/// Convert a plugin-shipped agent registration into an [`crate::agents::AgentDef`]
/// for the agent registry's delegation + `<available_agents>` catalog, or `None`
/// when it is not a delegatable sub-agent.
///
/// Mirrors the disk-agent loader (`crate::agents::loader`): the markdown
/// `content` is the sub-agent's system prompt, through the same mapping the
/// disk loader uses (`agents::system_prompt`).
///
/// The declared `model` is validated through the same policy as a plugin
/// command's `model:` uses ([`declared_model::declared_model_pin`]). It does
/// not become an AgentDef routing field; a spawned turn receives model choice
/// only through its explicit request/session resolution.
/// `inherit`, a blank and aliases `sonnet` / `opus` / `haiku` remain unpinned;
/// retired ids are warned and ignored.
///
/// The declared `tools` map (name → allowed) becomes allow / deny lists:
/// * absent — the constructor default (`["*"]`) is kept, matching a disk agent
///   with no tool frontmatter and Claude Code's "omitted = inherit" (a
///   subagent is spawned by an already-privileged primary and the recursion
///   guard blocks re-spawning, so wildcard-by-default is safe here too);
/// * empty — a declaration that names no tool: deny-all, never the wildcard.
///   `parse_single_agent` writes it for a `tools:` whose every entry had no
///   Aleph tool, or whose shape named none (the restrict-list policy);
/// * `true` entries — the allowlist;
/// * only `false` entries — a deny list over the wildcard: every tool except
///   those.
fn plugin_agent_to_def(
    reg: &crate::extension::AgentRegistration,
) -> Option<crate::agents::AgentDef> {
    if !reg.is_subagent() {
        return None;
    }
    let id = reg.name.trim();
    if id.is_empty() {
        return None;
    }
    let mut def = crate::agents::AgentDef::new(id, crate::agents::AgentMode::SubAgent);
    if let Some(desc) = &reg.description {
        def = def.with_description(desc.clone());
    }
    if let Some(tools) = &reg.tools {
        let mut allowed: Vec<String> = tools
            .iter()
            .filter_map(|(t, &ok)| ok.then_some(t.clone()))
            .collect();
        let mut denied: Vec<String> = tools
            .iter()
            .filter_map(|(t, &ok)| (!ok).then_some(t.clone()))
            .collect();
        allowed.sort();
        denied.sort();
        // An empty map is a declaration too: `allowed` stays empty ⇒ deny-all.
        if !allowed.is_empty() || tools.is_empty() {
            def = def.with_allowed_tools(allowed);
        }
        if !denied.is_empty() {
            def = def.with_denied_tools(denied);
        }
    }
    if let Some(steps) = reg.steps {
        def = def.with_max_iterations(steps);
    }
    // Validate the declared-model metadata for compatibility diagnostics, but
    // deliberately do not copy it into AgentDef: role definitions do not route
    // their future turns.
    match declared_model::declared_model_pin("agent", reg.model.as_deref()) {
        Ok(Some(_)) | Ok(None) => {}
        Err(why) => tracing::warn!(
            agent = id,
            why = %why,
            "agent's declared model is not applied; it runs on the model it is spawned on"
        ),
    }
    if let Some(prompt) = crate::agents::system_prompt::body_to_system_prompt(id, &reg.content) {
        def = def.with_system_prompt(prompt);
    }
    def.source = crate::agents::AgentSource::Plugin;
    Some(def)
}

impl ExtensionManager {
    // ── Constructors ──────────────────────────────────────────────────────────

    /// Create a new extension manager
    pub async fn new(config: ExtensionConfig) -> ExtensionResult<Self> {
        Self::new_with_ownership_tree(
            config,
            Arc::new(crate::capability::ownership::OwnershipTree::new()),
        )
        .await
    }

    /// Construct against the runtime's shared owner authority.
    pub async fn new_with_ownership_tree(
        config: ExtensionConfig,
        tree: Arc<crate::capability::ownership::OwnershipTree>,
    ) -> ExtensionResult<Self> {
        let discovery = Arc::new(DiscoveryManager::new(config.discovery.clone())?);
        let plugin_runtime_view = Arc::new(StdRwLock::new(PluginRuntimeView::default()));
        let hook_executor = Arc::new(HookRegistry::new_with_ownership_tree(
            HookExecutor::empty()
                .with_consent(ShellHookConsent::shared())
                .with_plugin_visibility(Arc::clone(&plugin_runtime_view)),
            tree,
        ));
        let cache_state = Arc::new(RwLock::new(CacheState::default()));
        let plugin_loader = Arc::new(RwLock::new(PluginLoader::new()));
        let plugin_registry = Arc::new(RwLock::new(PluginRegistry::new()));
        let service_manager = Arc::new(RwLock::new(ServiceManager::new()));
        let adapter_registry = Arc::new(AdapterRegistry::with_defaults());

        // Mirrors `crate::skill::SkillSystem::new`: `get_config_dir` is a pure
        // lookup (it does not create), so constructing a manager never makes a
        // directory as a side effect.
        let plugins_config_path = config.plugins_config_path.clone().unwrap_or_else(|| {
            crate::utils::paths::get_config_dir()
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "cannot resolve Aleph config dir; falling back to ./.aleph for plugin state");
                    PathBuf::from(".aleph")
                })
                .join("data")
                .join(crate::extension::plugin_state::PLUGINS_CONFIG_FILE)
        });
        // An unreadable / malformed document is not "no preferences": the
        // default document has `enforce = false`, so degrading to it would
        // switch owner-trust enforcement OFF and load every plugin the
        // operator had refused. Run restricted instead (enforcement ON, empty
        // allowlist) and refuse to write over the operator's file until it is
        // repaired.
        let (loaded_plugins_config, plugins_config_error) =
            match crate::extension::plugin_state::PluginsConfig::load(&plugins_config_path) {
                Ok(cfg) => (cfg, None),
                Err(e) => {
                    tracing::error!(
                        error = %e,
                        path = %plugins_config_path.display(),
                        "plugins config could not be read; owner trust enforcement stays ON with an empty allowlist until the operator repairs the file"
                    );
                    (
                        crate::extension::plugin_state::PluginsConfig::restricted_until_repaired(),
                        Some(e.to_string()),
                    )
                }
            };
        // Derived here, once, from the document just read. The policy has a
        // live handle (`set_owner_trust_policy`) because the trust tool has to
        // change it without a restart, but its *initial* value has exactly one
        // source — re-deriving it anywhere else would be a second answer to
        // "may this plugin load".
        let owner_trust_policy = loaded_plugins_config.owner_trust_policy();
        let plugins_config = Arc::new(RwLock::new(loaded_plugins_config));

        Ok(Self {
            discovery,
            hook_executor,
            cache_state,
            plugin_loader,
            plugin_registry,
            service_manager,
            adapter_registry,
            // Share the process-wide instance so init() here is visible to
            // the builtin skill tools and the gateway RPC handlers.
            skill_system: crate::skill::shared_skill_system().clone(),
            plugin_runtime_view,
            plugin_tool_revision: watch::channel(0).0,
            panel_publication: Arc::new(StdRwLock::new(
                panel_publication::PanelAssetPublicationStore::default(),
            )),
            load_guard: Arc::new(Mutex::new(())),
            boot_guard: Arc::new(Mutex::new(())),
            memory_registry: crate::sync_primitives::RwLock::new(None),
            mcp_handle: crate::sync_primitives::RwLock::new(None),
            tool_catalog: crate::sync_primitives::RwLock::new(None),
            tool_handler_registry: Arc::new(crate::sync_primitives::RwLock::new(None)),
            watcher: StdMutex::new(None),
            internal_writes: Arc::new(InternalWriteTracker::default()),
            reload_count: AtomicU64::new(0),
            scopes: Arc::new(StdMutex::new(HashMap::new())),
            runtime_owners: Arc::new(StdMutex::new(HashMap::new())),
            native_mounts: StdMutex::new(HashMap::new()),
            activation_manager: StdMutex::new(None),
            directory_instances: Default::default(),
            owner_trust_policy: Arc::new(crate::sync_primitives::RwLock::new(owner_trust_policy)),
            plugins_config,
            plugins_config_path,
            plugins_config_error,
            #[cfg(test)]
            extra_plugin_parents: config.extra_plugin_parents.clone(),
        })
    }

    /// Create with default configuration
    pub async fn with_defaults() -> ExtensionResult<Self> {
        Self::new(ExtensionConfig::default()).await
    }

    /// Default configuration with the supplied runtime owner authority.
    pub async fn with_defaults_with_ownership_tree(
        tree: Arc<crate::capability::ownership::OwnershipTree>,
    ) -> ExtensionResult<Self> {
        Self::new_with_ownership_tree(ExtensionConfig::default(), tree).await
    }

    /// Attach the one live manager Arc to its retained activation context.
    ///
    /// Constructors intentionally continue returning `Self`: many callers
    /// configure the value before choosing its ownership boundary. Production
    /// installs this at the process-global Arc boundary; tests that call
    /// activation directly must do the same.
    pub(crate) fn attach_activation_manager(manager: Arc<Self>) -> Arc<Self> {
        *manager
            .activation_manager
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(&manager));
        manager
    }

    pub(crate) fn activation_manager(&self) -> ExtensionResult<Arc<Self>> {
        self.activation_manager
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or_else(|| {
                ExtensionError::Runtime(
                    "extension manager activation context is not attached".to_owned(),
                )
            })
    }

    /// Inject the memory extension registry after construction (Spec 4 Task 11).
    ///
    /// Safe to call on `&Arc<ExtensionManager>`. Subsequent mounts register
    /// manifests declaring a `[memory]` section as `McpMemoryExtension`
    /// entries (`memory_extension` step). Call it at boot BEFORE the first
    /// `load_all` (see `agent_init::boot_order_tests`).
    pub fn set_memory_registry(
        &self,
        registry: crate::sync_primitives::Arc<crate::memory::extensions::MemoryExtensionRegistry>,
    ) {
        *self
            .memory_registry
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(registry);
    }

    /// Install a non-default owner trust policy. The next
    /// [`Self::load_all`] / [`Self::reload`] call uses the new policy to
    /// gate `Workspace` and `Global` plugins (Bundled/Config always pass).
    /// Pass `OwnerTrustPolicy::permissive` to revert to the legacy
    /// "load every plugin" behaviour.
    pub fn set_owner_trust_policy(&self, policy: crate::extension::plugin_trust::OwnerTrustPolicy) {
        *self
            .owner_trust_policy
            .write()
            .unwrap_or_else(|e| e.into_inner()) = policy;
    }

    /// Snapshot the current owner trust policy. Used by
    /// `extensions.stat` / `plugin trust <id>` so operators can read what
    /// the manager is currently enforcing.
    #[must_use]
    pub fn current_owner_trust_policy(&self) -> crate::extension::plugin_trust::OwnerTrustPolicy {
        self.owner_trust_policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Inject the live MCP manager handle. Call it at boot BEFORE the first
    /// `load_all` (see `agent_init::boot_order_tests`); a mount that runs
    /// without it records `mcp_server` as skipped. Servers a plugin starts
    /// before the MCP tool bridge is spawned are picked up by the bridge's
    /// boot-time reconcile against the servers already running, so the early
    /// install does not lose tool registrations.
    pub fn set_mcp_handle(&self, handle: crate::mcp::McpManagerHandle) {
        *self.mcp_handle.write().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    /// Inject the live tool catalog after construction. Call once at server
    /// boot BEFORE the first `load_all`, so every plugin's slash entries are
    /// registered by its own mount rather than by a boot-time catch-up.
    pub fn set_tool_catalog(&self, catalog: Arc<crate::tool_metadata::ToolCatalog>) {
        *self.tool_catalog.write().unwrap_or_else(|e| e.into_inner()) = Some(catalog);
    }

    /// Attach the canonical tool handler registry (`canonical_tools` in
    /// `agent_init`) after construction. Call once at server boot BEFORE the
    /// first `load_all` (see `agent_init::boot_order_tests`).
    ///
    /// Unlike the other resource setters this one is `async` and refuses a
    /// late first attachment: a future producer reads this handle under the
    /// lifecycle `load_guard` to publish plugin callables, so attaching it
    /// after the manager already did meaningful work — a finished discovery
    /// (`cache_state.discovered`), any plugin registry row, a mounted scope, or
    /// a loaded plugin runtime — would leave that work with no producer and
    /// no catch-up here to repair it. The existing `load_guard` is held for
    /// the whole decision + publication, so the check and the store are one
    /// atomic step against every lifecycle transition.
    ///
    /// Identity is the actual `Arc` allocation, not names/counts/revisions:
    /// re-attaching the SAME registry is `Ok` even after discovery; attaching
    /// a DIFFERENT one is refused without replacement — the canonical
    /// authority cannot be switched on a live manager. On every refusal the
    /// stored resource is left untouched. No callables are seeded, replayed
    /// or backfilled here.
    pub async fn set_tool_handler_registry(
        &self,
        registry: Arc<crate::tools::ToolHandlerRegistry>,
    ) -> ExtensionResult<()> {
        let _guard = self.load_guard.lock().await;

        // Read + clone under the short std guard, dropped before any await.
        let existing = self
            .tool_handler_registry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(existing) = existing {
            if Arc::ptr_eq(&existing, &registry) {
                return Ok(());
            }
            return Err(ExtensionError::Runtime(
                "tool handler registry already attached; the canonical \
                 authority cannot be replaced with a different Arc on a \
                 live manager"
                    .to_string(),
            ));
        }

        // First attachment: refuse once the manager has already done
        // meaningful work without the resource. Each authority is read under
        // its own lock; no std guard is held across an await. A failed scan
        // that left no rows, no scopes, no loaded runtime and the cache
        // still false stays attachable — there is no past-attempt flag.
        if self.cache_state.read().await.discovered {
            return Err(ExtensionError::Runtime(
                "tool handler registry must be attached before the first \
                 extension discovery; discovery has already completed"
                    .to_string(),
            ));
        }
        if !self.plugin_registry.read().await.list_plugins().is_empty() {
            return Err(ExtensionError::Runtime(
                "tool handler registry must be attached before the first \
                 extension load; plugin registry rows already exist"
                    .to_string(),
            ));
        }
        if !self
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
        {
            return Err(ExtensionError::Runtime(
                "tool handler registry must be attached before the first \
                 extension load; a plugin scope is already mounted"
                    .to_string(),
            ));
        }
        if self.plugin_loader.read().await.loaded_count() != 0 {
            return Err(ExtensionError::Runtime(
                "tool handler registry must be attached before the first \
                 extension load; a plugin runtime is already loaded"
                    .to_string(),
            ));
        }

        *self
            .tool_handler_registry
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(registry);
        Ok(())
    }

    // ── Lifecycle ─────────────────────────────────────────────────────────────

    /// Ensure declaration discovery has completed without activating any
    /// provider. The derived cache only records completed declaration work;
    /// it never stands in for provider state or durable enabled state.
    pub async fn ensure_discovered(&self) -> ExtensionResult<()> {
        if self.cache_state.read().await.discovered {
            return Ok(());
        }

        let _boot = self.boot_guard.lock().await;
        if self.cache_state.read().await.discovered {
            return Ok(());
        }
        let _guard = self.load_guard.lock().await;
        if self.cache_state.read().await.discovered {
            return Ok(());
        }

        self.discover_declarations().await?;
        self.views().publish_transition_views().await;
        self.cache_state.write().await.discovered = true;
        Ok(())
    }

    /// Boot-load discovery and activate every eligible tool-only WASM owner.
    ///
    /// Three phases, in this order, under two different guards:
    ///
    /// 1. Discovery/reconciliation runs under `load_guard` and publishes
    ///    declarations before any retained Cold owner is activated. The
    ///    `loaded` cache flag stays **false** for the whole pass: it is
    ///    the flag the fast path reads, and a flag published here would let a
    ///    concurrent caller return while the Cold owners below are still
    ///    half-activated.
    /// 2. Activation runs **outside** `load_guard`. The retained activation
    ///    task acquires `load_guard` itself for its mount effects, so holding
    ///    it across `activate_owner` would deadlock the mount against the
    ///    boot pass that started it.
    /// 3. Publication runs under `load_guard` again: every Cold owner's
    ///    outcome is settled, and only then is `loaded` published.
    ///
    /// Activation is per-plugin fail-closed: a failing owner records its
    /// failure on the owner and on its row, and the remaining Cold owners
    /// still get their chance.
    pub async fn ensure_loaded(&self) -> ExtensionResult<()> {
        if self.cache_state.read().await.loaded {
            return Ok(());
        }

        // One boot pass at a time. `loaded` is false for the whole pass, so
        // without this a concurrent caller would start a second discovery
        // pass in the middle of the first one's activation.
        let _boot = self.boot_guard.lock().await;
        if self.cache_state.read().await.loaded {
            return Ok(());
        }

        let cold_owners: Vec<Arc<crate::extension::runtime_owner::RuntimeOwner>> = {
            let guard = self.load_guard.lock().await;
            if !self.cache_state.read().await.discovered {
                self.load_all_locked_inner(false).await?;
            } else {
                // A prior cold read retained its exact tool-only WASM owners.
                // Reconcile non-tool providers while preserving those owners.
                self.discover_with_mode(crate::extension::lifecycle::DiscoveryMode::Activation)
                    .await?;
                self.views().publish_transition_views().await;
            }
            let desired_enabled = self.plugins_config.read().await;
            let owners = self
                .runtime_owners
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .filter(|owner| {
                    owner.provider.state() == crate::capability::provider::ProviderState::Cold
                        && crate::extension::runtime_owner::eligible(
                            &owner.output,
                            Some(&owner.manifest),
                        )
                        && matches!(
                            desired_enabled
                                .activation_for(&owner.record.instance_key(), owner.record.origin),
                            crate::extension::plugin_state::Activation::Enabled
                        )
                })
                .cloned()
                .collect();
            drop(guard);
            owners
        };

        // Phase two: activation, deliberately outside `load_guard`.
        let activation_manager = self.activation_manager();
        let mut failed: Vec<String> = Vec::new();
        for owner in &cold_owners {
            let attempt = match &activation_manager {
                Ok(manager) => manager
                    .activate_owner(Arc::clone(owner))
                    .await
                    .map_err(|error| error.to_string()),
                Err(error) => {
                    owner.close_admission();
                    let _ = owner
                        .provider
                        .transition(crate::capability::provider::ProviderState::Failed);
                    Err(error.to_string())
                }
            };
            if let Err(reason) = attempt {
                failed.push(owner.record.id.clone());
                owner
                    .failures
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(crate::extension::runtime_owner::OwnerFailure::Join(
                        reason.clone(),
                    ));
                let reason = format!("owner activation failed: {reason}");
                self.record_owner_failure(owner, &reason).await;
            }
        }

        // Phase three: settle every owner, then publish the cache flag.
        let guard = self.load_guard.lock().await;
        for owner in &cold_owners {
            if failed.contains(&owner.record.id) {
                // Already reported by the activation phase above; do not
                // record the same owner twice.
                continue;
            }
            if !self.owner_activation_proof(&owner.record.id, owner).await {
                let reason = "owner activation completed without a current Ready mounted owner";
                owner
                    .failures
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(crate::extension::runtime_owner::OwnerFailure::Join(
                        reason.to_owned(),
                    ));
                self.record_owner_failure(owner, reason).await;
            }
        }
        self.cache_state.write().await.loaded = true;
        self.publish_runtime_transition_views().await;
        drop(guard);
        Ok(())
    }

    /// Write an activation failure onto the owner's plugin row.
    ///
    /// Skipped when the owner is no longer the current owner for that id: a
    /// newer discovery pass owns that row now, and this pass must not
    /// overwrite its state with a stale verdict.
    async fn record_owner_failure(
        &self,
        owner: &Arc<crate::extension::runtime_owner::RuntimeOwner>,
        reason: &str,
    ) {
        if !self.owner_is_current(owner) {
            return;
        }
        let mut registry = self.plugin_registry.write().await;
        if let Some(row) = registry.get_plugin_mut(&owner.record.id) {
            row.status = PluginStatus::Error(reason.to_owned());
            row.error = Some(reason.to_owned());
        }
    }
    /// Record that Aleph itself just wrote `path`. The hot-reload watcher
    /// will skip events for this path within the suppression TTL, preventing
    /// a write→reload→write feedback loop.
    ///
    /// Cheap to call even when no watcher is active — the tracker is always
    /// constructed.
    pub fn mark_self_write(&self, path: &Path) {
        self.internal_writes.mark(path);
    }

    /// Returns the total number of times [`Self::reload`] has executed.
    /// Used by integration tests to assert at-most-once reload behaviour
    /// on adjacent watcher events.
    pub fn reload_count(&self) -> u64 {
        self.reload_count.load(Ordering::SeqCst)
    }

    /// Spawn the hot-reload watcher. Idempotent — second call returns Ok
    /// without re-spawning. Caller is expected to hold `Arc<Self>` so the
    /// watcher callback can keep the manager alive for the watcher's
    /// lifetime.
    ///
    /// The optional `notify_cb` runs on every reloadable event before the
    /// reload itself fires — boot wiring uses it to publish an
    /// `extension.reloaded` topic event on the gateway event bus so Panel UI
    /// can show a toast.
    ///
    /// Routing by [`ExtensionChangeType`]:
    /// - `Skill` → no-op (delegated to the already-wired `SkillWatcher`
    ///   which does per-skill targeted reloads — full `reload()` here would
    ///   double-fire).
    /// - `HooksConfig` → `Views::sync_user_hooks` only (cheap, no plugin
    ///   re-discovery).
    /// - everything else → full [`Self::reload`].
    pub async fn start_watcher(
        self: &Arc<Self>,
        notify_cb: Option<Box<dyn Fn(ExtensionChangeEvent) + Send + Sync>>,
    ) -> ExtensionResult<()> {
        self.start_watcher_with_dirs(None, notify_cb).await
    }

    /// Same as [`Self::start_watcher`] but lets the caller override the
    /// watched directory list. `None` uses the defaults (`~/.claude/`,
    /// `~/.aleph/`). Primarily used by integration tests that need to
    /// substitute a `TempDir` for the home directory.
    pub async fn start_watcher_with_dirs(
        self: &Arc<Self>,
        watch_dirs: Option<Vec<PathBuf>>,
        notify_cb: Option<Box<dyn Fn(ExtensionChangeEvent) + Send + Sync>>,
    ) -> ExtensionResult<()> {
        let mut watcher_guard = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        if watcher_guard.is_some() {
            return Ok(());
        }

        let manager = Arc::clone(self);
        let internal_writes = Arc::clone(&self.internal_writes);
        let cb_arc: Arc<Option<Box<dyn Fn(ExtensionChangeEvent) + Send + Sync>>> =
            Arc::new(notify_cb);
        // The notify-debouncer-full callback runs on a dedicated OS thread
        // outside the Tokio runtime, so we must hand it a Handle captured
        // here in async context — bare `tokio::spawn` would panic.
        let runtime = tokio::runtime::Handle::current();

        let on_event = move |event: ExtensionChangeEvent| {
            // Filter out paths Aleph itself just wrote (5s suppression).
            let filtered: Vec<PathBuf> = event
                .changed_paths
                .iter()
                .filter(|p| !internal_writes.was_recent(p))
                .cloned()
                .collect();
            if filtered.is_empty() {
                tracing::trace!(
                    paths = ?event.changed_paths,
                    "Extension watcher: suppressed (internal-write window)"
                );
                return;
            }

            let mut effective = event.clone();
            effective.changed_paths = filtered;

            // Notify outer callback (e.g. gateway event publisher).
            if let Some(cb) = cb_arc.as_ref() {
                cb(effective.clone());
            }

            // Route to the cheapest correct reload path.
            match effective.change_type {
                ExtensionChangeType::Skill => {
                    // The Gateway callback invalidates the Skills provider
                    // catalog. Skill edits do not require remounting plugins.
                    tracing::trace!(
                        paths = ?effective.changed_paths,
                        "Extension watcher: reported Skills source change"
                    );
                }
                ExtensionChangeType::HooksConfig => {
                    let mgr = Arc::clone(&manager);
                    runtime.spawn(async move {
                        tracing::info!(
                            paths = ?effective.changed_paths,
                            "Extension watcher: hooks config changed, reloading user hooks"
                        );
                        mgr.views().sync_user_hooks().await;
                    });
                }
                _ => {
                    let mgr = Arc::clone(&manager);
                    runtime.spawn(async move {
                        tracing::info!(
                            kind = ?effective.change_type,
                            paths = ?effective.changed_paths,
                            "Extension watcher: triggering full reload"
                        );
                        match mgr.reload().await {
                            Ok(report) if !report.failed.is_empty() => tracing::warn!(
                                failed = ?report.failed.iter().map(|(id, e)| format!("{id}: {e}")).collect::<Vec<_>>(),
                                "Extension hot reload: some plugins did not mount"
                            ),
                            Ok(_) => {}
                            Err(e) => tracing::warn!(error = %e, "Extension hot reload failed"),
                        }
                    });
                }
            }
        };

        let watcher = match watch_dirs {
            Some(dirs) => ExtensionWatcher::new_with_dirs(dirs, on_event),
            None => ExtensionWatcher::new(None, on_event),
        };

        watcher
            .start()
            .map_err(|e| ExtensionError::Runtime(e.to_string()))?;

        *watcher_guard = Some(Arc::new(watcher));
        Ok(())
    }

    /// Stop the hot-reload watcher (no-op if not started). Tests use this
    /// to release watch handles before `TempDir` drops.
    pub fn stop_watcher(&self) -> ExtensionResult<()> {
        let mut guard = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(w) = guard.take() {
            w.stop()
                .map_err(|e| ExtensionError::Runtime(e.to_string()))?;
        }
        Ok(())
    }

    /// Collect all extension directories from discovery, deduplicating by
    /// canonical path.
    ///
    /// Each entry carries its origin and whether the owner trust policy applies
    /// to it. This used to return bare paths, and the doc here used to say
    /// origin was derived later "from the `AdapterOutput::source` field set
    /// during manifest parsing" — true in form, empty in effect: all six
    /// manifest adapters hardcode `PluginOrigin::Global` at their construction
    /// sites, so the only origin any plugin ever had was `Global`.
    ///
    /// That was harmless while `PluginOrigin`'s only consumer was `priority()`,
    /// where a constant answer looks like a working shadowing rule. It stopped
    /// being harmless the moment the owner trust policy gained a producer.
    ///
    /// # What this walk covers (D-2, 2026-09-21)
    ///
    /// This used to also union the skill, command and agent directories, so
    /// on a stock install ~88 of the ~91 entries were bundled *skills*, not
    /// plugins — no manifest adapter can match a skill/agent/command dir, so
    /// every one of them became an `error` row in `plugins.list`
    /// ("`No manifest adapter matched directory`"). A `trust_gated` flag was
    /// briefly added to exempt those rows from the owner trust policy; it was
    /// a no-op (the rows were errors *before* the trust gate ran, gate or no
    /// gate) and was retracted (R10). The union itself carried no plugin the
    /// plugin scanner didn't already find, so it has been removed: this walk
    /// now returns plugin roots only, from `discover_plugins_with_extra`.
    ///
    /// The sources that pass could not read ride along (`unreadable`): the
    /// load stores them with its rows, so "unknown this load" is never read
    /// as "not installed" downstream.
    fn collect_plugin_dirs(&self) -> ExtensionResult<CollectedPluginDirs> {
        Self::collect_plugin_dirs_with(&self.discovery, self.extra_plugin_scan_parents())
    }

    /// The test-only extra plugin parents as an owned list (empty outside
    /// tests), so the scan can be handed to the blocking pool by value.
    fn extra_plugin_scan_parents(&self) -> Vec<crate::discovery::ProjectPluginParent> {
        #[cfg(test)]
        {
            self.extra_plugin_parents.clone()
        }
        #[cfg(not(test))]
        {
            Vec::new()
        }
    }

    /// [`Self::collect_plugin_dirs`] over owned inputs and no `&self`: the
    /// synchronous walk (project registry read, `read_dir`, `canonicalize`)
    /// that the cold load runs on the blocking pool. Sync and blocking; never
    /// call it on a runtime worker from async code.
    fn collect_plugin_dirs_with(
        discovery: &DiscoveryManager,
        extra_parents: Vec<crate::discovery::ProjectPluginParent>,
    ) -> ExtensionResult<CollectedPluginDirs> {
        // Project-local plugin parents: every registered project's
        // `.aleph/plugins` (+ `.aleph/plugins.local`), so project-local installs
        // are discovered alongside the global `~/.aleph/plugins` (Claude-Code
        // style). The daemon serves all registered projects from one process,
        // so discovery is union-of-all; each parent is handed to the scanner
        // WITH the project it belongs to, and that root becomes the row's
        // `scope_key` — the fact the per-face visibility gate reads. A failure
        // to read the registry degrades to global-only discovery.
        let project_plugin_parents: Vec<crate::discovery::ProjectPluginParent> =
            crate::projects::ProjectStore::shared()
                .list()
                .map(|projects| {
                    projects
                        .into_iter()
                        .filter_map(|p| p.workspace_path)
                        .filter_map(|root| root.canonicalize().ok())
                        .flat_map(|root| {
                            crate::discovery::ProjectPluginParent::aleph_managed(&root)
                        })
                        .filter_map(|mut parent| {
                            parent.dir = crate::utils::paths::resolve_project_resource_dir(
                                &parent.project_root,
                                &parent.dir,
                            )?;
                            Some(parent)
                        })
                        .collect()
                })
                .unwrap_or_default();

        let automatic_roots: HashSet<_> = project_plugin_parents
            .iter()
            .map(|parent| visibility::ScopeKey::project(&parent.project_root))
            .collect();
        let project_plugin_parents = {
            let mut parents = project_plugin_parents;
            parents.extend(extra_parents);
            parents
        };

        // Plugin roots come from the plugin scanner only. A skill, agent or
        // command found by the component scanners is a component, not a
        // plugin root — no manifest adapter can match one — so unioning them
        // here only manufactured `Error` rows in `plugins.list` (88 of 89 on
        // the first real-machine run of the 2026-09-20 round, D-2).
        let discovery = discovery.discover_plugins_with_extra(&project_plugin_parents)?;
        Ok(Self::collect_plugin_candidates(discovery, |scope| {
            automatic_roots.contains(scope)
        }))
    }

    fn collect_plugin_candidates(
        discovery: crate::discovery::PluginDiscovery,
        needs_grant: impl Fn(&visibility::ScopeKey) -> bool,
    ) -> CollectedPluginDirs {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for d in discovery.found {
            let canonical = match d.path.canonicalize() {
                Ok(path) => path,
                Err(e) => {
                    tracing::debug!("Failed to canonicalize path {:?}: {}", d.path, e);
                    d.path.clone()
                }
            };
            if seen.insert(canonical) {
                let scope_key = visibility::ScopeKey::from_discovery(&d);
                result.push(DiscoveredExtensionDir {
                    origin: PluginOrigin::classify(d.source()),
                    needs_directory_grant: needs_grant(&scope_key),
                    scope_key,
                    path: d.path,
                });
            }
        }

        CollectedPluginDirs {
            dirs: result,
            unreadable: discovery.unreadable,
        }
    }
}

/// The hook and tool-index halves of the view recomputation
/// (`lifecycle.rs::Views::after_transition`); the skill / sub-agent half is
/// in `projection.rs`.
#[derive(Default)]
struct PluginRuntimeView {
    tools: HashMap<String, ToolRegistration>,
    scope_keys: HashMap<String, visibility::ScopeKey>,
    project_packages: visibility::PluginPackageVisibility,
}

impl PluginRuntimeView {
    fn package_visible(&self, runtime_key: &str, ctx: &visibility::VisibilityCtx) -> bool {
        self.scope_keys
            .get(runtime_key)
            .is_some_and(|scope| self.project_packages.allows(scope, runtime_key, ctx))
    }

    fn tool_order(&self, a: &ToolRegistration, b: &ToolRegistration) -> std::cmp::Ordering {
        a.name.cmp(&b.name).then_with(|| {
            visibility::plugin_tool_owner_order(
                self.scope_keys.get(&a.plugin_id),
                visibility::PluginInstanceKey::runtime_group(&a.plugin_id),
                self.scope_keys.get(&b.plugin_id),
                visibility::PluginInstanceKey::runtime_group(&b.plugin_id),
            )
        })
    }
}

impl projection::Views {
    /// Compute the user-level hook configs (`~/.aleph/hooks.json`, project
    /// files) fresh from disk. Pure derivation — does not touch
    /// `hook_executor`. The one source both hook-install paths read from
    /// (判据 §12); see `Views::after_transition` for how they differ.
    fn user_hook_configs() -> Vec<HookInput> {
        let cwd = std::env::current_dir().ok();
        // App mode: the daemon CWD is meaningless, so also load hooks from
        // every registered project folder. The executor gates each project
        // hook so it only fires while that project is the active workspace —
        // discovery is union-of-all (daemon = one process), firing is scoped.
        // A failure to read the registry degrades to global + CWD only.
        let project_roots: Vec<PathBuf> = crate::projects::ProjectStore::shared()
            .list()
            .map(|projects| {
                projects
                    .into_iter()
                    .filter_map(|p| p.workspace_path)
                    .collect()
            })
            .unwrap_or_default();
        crate::extension::hooks::load_registered_user_hooks(cwd.as_deref(), &project_roots)
    }

    /// Replace only the trusted user layer, preserving the latest plugin layer.
    /// Parsing happens off-lock; the registry composes the latest facts under
    /// its publication gate. Repeated sync never accumulates prior entries.
    pub(crate) async fn sync_user_hooks(&self) {
        let user_hooks = Self::user_hook_configs();
        let count = user_hooks.len();
        match self.hook_executor.replace_users(user_hooks).await {
            Ok(()) => tracing::info!(count, "Published user-level hook configs"),
            Err(error) => tracing::warn!(%error, "User hook publication refused"),
        }
    }

    /// Capture declarations and trusted identity from the active owning row
    /// under the same registry read. Keep the conversion's action, spelling
    /// and timeout semantics; labels never decide priority authority.
    async fn sync_hooks_from_registry(&self) -> Vec<HookInput> {
        let registry = self.plugin_registry.read().await;
        registry
            .list_hooks()
            .into_iter()
            .filter_map(|hook| {
                registry.active_plugin(&hook.plugin_id).map(|plugin| {
                    HookInput::plugin(
                        hook_config_from_registration(hook.clone(), plugin.scope_key.clone()),
                        plugin,
                    )
                })
            })
            .collect()
    }

    fn build_plugin_runtime_view(
        registry: &PluginRegistry,
        cold_tools: Vec<ToolRegistration>,
    ) -> PluginRuntimeView {
        let mut view = PluginRuntimeView::default();
        for plugin in registry.list_plugins() {
            let instance = plugin.instance_key();
            view.project_packages.insert(&instance);
            if plugin.status.is_active() || plugin.status == PluginStatus::Cold {
                view.scope_keys
                    .insert(instance.runtime_key(), plugin.scope_key.clone());
            }
        }
        for tool in registry.list_tools() {
            if view.scope_keys.contains_key(&tool.plugin_id) {
                view.tools.insert(
                    namespaced_component_key(&tool.plugin_id, &tool.name),
                    tool.clone(),
                );
            }
        }
        for tool in cold_tools {
            if view.scope_keys.contains_key(&tool.plugin_id) {
                view.tools
                    .entry(namespaced_component_key(&tool.plugin_id, &tool.name))
                    .or_insert(tool);
            }
        }
        view
    }

    fn cold_plugin_tools(&self) -> Vec<ToolRegistration> {
        let owners = self.runtime_owners.lock().unwrap();
        owners
            .values()
            .filter(|owner| {
                owner.provider.state() == crate::capability::provider::ProviderState::Cold
            })
            .flat_map(|owner| {
                owner
                    .output
                    .capabilities
                    .iter()
                    .filter_map(|capability| match capability {
                        crate::extension::capability::CapabilityDeclaration::Tool(registration) => {
                            let mut registration = registration.clone();
                            registration.plugin_id.clone_from(&owner.runtime_key);
                            Some(registration)
                        }
                        _ => None,
                    })
            })
            .collect()
    }

    pub(crate) async fn refresh_active_plugin_tools(&self) {
        let cold_tools = self.cold_plugin_tools();
        let view = {
            let registry = self.plugin_registry.read().await;
            let view = Self::build_plugin_runtime_view(&registry, cold_tools);
            if let Some(canonical) = self
                .tool_handler_registry
                .read()
                .unwrap_or_else(|error| error.into_inner())
                .as_ref()
            {
                canonical.publish_plugin_packages(view.project_packages.clone());
            }
            view
        };
        *self
            .plugin_runtime_view
            .write()
            .unwrap_or_else(|e| e.into_inner()) = view;
        self.plugin_tool_revision
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }
}

impl ExtensionManager {
    /// Refresh sync runtime caches derived from the async plugin registry.
    pub async fn sync_runtime_snapshots(&self) {
        self.views().refresh_active_plugin_tools().await;
    }

    /// Monotonic revision for active plugin tool metadata.
    pub fn plugin_tool_revision(&self) -> u64 {
        *self.plugin_tool_revision.borrow()
    }

    pub(crate) fn subscribe_plugin_tool_revision(&self) -> watch::Receiver<u64> {
        self.plugin_tool_revision.subscribe()
    }

    /// Canonical Global-only discovery; absent trusted context never adopts the daemon's cwd.
    #[must_use]
    pub fn panel_ui_capability_snapshot(&self) -> aleph_protocol::panel::PanelUiCapabilitySnapshot {
        self.panel_ui_capability_snapshot_for(&visibility::VisibilityCtx::default())
    }

    /// Internal visibility projection, not an HTTP authentication or project authorization proof.
    pub(crate) fn panel_ui_capability_snapshot_for(
        &self,
        context: &visibility::VisibilityCtx,
    ) -> aleph_protocol::panel::PanelUiCapabilitySnapshot {
        self.panel_publication
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot(context)
    }

    /// Read only the current admitted identity and exact entry in the caller's trusted scope.
    pub(crate) fn panel_ui_asset(
        &self,
        identity: &panel_publication::PanelAssetIdentity,
        entry: &str,
        context: &visibility::VisibilityCtx,
    ) -> Result<panel_publication::PublishedPanelAsset, panel_publication::PanelAssetPublicationError>
    {
        self.panel_publication
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .asset(identity, entry, context)
    }

    /// Monotonic revision from that same committed publication state.
    #[must_use]
    pub fn panel_ui_capability_revision(&self) -> u64 {
        self.panel_publication
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .revision()
    }

    /// Test view of global metadata, including admitted Cold declarations.
    #[cfg(test)]
    fn active_plugin_tools_snapshot(&self) -> Vec<ToolRegistration> {
        self.active_plugin_tools_visible_to(&visibility::VisibilityCtx::default())
    }

    /// Snapshot of plugin tool metadata that the mounted-only transport
    /// compatibility surfaces may actually invoke. Cold declarations remain
    /// in the metadata projection for canonical dispatch, but MCP and other
    /// compatibility adapters do not advertise an uncallable entry.
    pub fn mounted_plugin_tools_snapshot(&self) -> Vec<ToolRegistration> {
        let owner_states = self
            .runtime_owners
            .lock()
            .unwrap()
            .values()
            .map(|owner| (owner.runtime_key.clone(), owner.provider.state()))
            .collect::<HashMap<_, _>>();
        let view = self
            .plugin_runtime_view
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let ctx = visibility::VisibilityCtx::default();
        let mut snapshot: Vec<ToolRegistration> = view
            .tools
            .values()
            .filter(|tool| view.package_visible(&tool.plugin_id, &ctx))
            .cloned()
            .collect();
        // The Ready filter runs BEFORE the short-name dedup: a Cold owner's
        // tool must not win the name contest and hide a Ready namesake
        // (E1-03). `active_plugin_tools_snapshot()` dedups first, so the
        // snapshot is taken here and deduped after the filter.
        snapshot.retain(|tool| {
            owner_states.get(&tool.plugin_id).is_none_or(|state| {
                matches!(state, crate::capability::provider::ProviderState::Ready)
            })
        });
        snapshot.sort_by(|a, b| a.name.cmp(&b.name).then(a.plugin_id.cmp(&b.plugin_id)));
        let mut seen = HashSet::new();
        snapshot.retain(|tool| seen.insert(tool.name.clone()));
        snapshot
    }

    #[cfg(test)]
    fn active_plugin_tools_visible_to(
        &self,
        ctx: &visibility::VisibilityCtx,
    ) -> Vec<ToolRegistration> {
        let view = self
            .plugin_runtime_view
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let mut visible: Vec<ToolRegistration> = view
            .tools
            .values()
            .cloned()
            .filter(|tool| view.package_visible(&tool.plugin_id, ctx))
            .collect();
        visible.sort_by(|a, b| view.tool_order(a, b));
        let mut seen = HashSet::new();
        visible.retain(|tool| seen.insert(tool.name.clone()));
        visible
    }

    /// The visibility key attached to an active or admitted Cold owner.
    pub fn plugin_scope_key(&self, runtime_key: &str) -> Option<visibility::ScopeKey> {
        self.plugin_runtime_view
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .scope_keys
            .get(runtime_key)
            .cloned()
    }

    /// Unqualified discovery applies the project package winner even when
    /// that package has no active contributions.
    pub fn plugin_visible(&self, runtime_key: &str, ctx: &visibility::VisibilityCtx) -> bool {
        self.plugin_runtime_view
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .package_visible(runtime_key, ctx)
    }

    /// Resolve a tool alias in the authorized run's package view.
    pub fn resolve_active_plugin_tool(&self, name: &str) -> Option<ToolRegistration> {
        self.resolve_active_plugin_tool_for(name, &visibility::VisibilityCtx::for_authorized_run())
    }

    pub(crate) fn resolve_active_plugin_tool_for(
        &self,
        name: &str,
        ctx: &visibility::VisibilityCtx,
    ) -> Option<ToolRegistration> {
        let view = self
            .plugin_runtime_view
            .read()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((owner, short_name)) = name.split_once(':') {
            let runtime_key = view.project_packages.nearest(owner, ctx).map(|root| {
                visibility::PluginInstanceKey::new(
                    visibility::ScopeKey::Project(root.to_owned()),
                    owner.to_owned(),
                )
                .runtime_key()
            });
            let runtime_key = runtime_key.as_deref().unwrap_or(owner);
            return view
                .package_visible(runtime_key, ctx)
                .then(|| {
                    view.tools
                        .get(&namespaced_component_key(runtime_key, short_name))
                })
                .flatten()
                .cloned();
        }
        view.tools
            .values()
            .filter(|tool| tool.name == name && view.package_visible(&tool.plugin_id, ctx))
            .min_by(|a, b| view.tool_order(a, b))
            .cloned()
    }

    /// Check if extensions have been loaded
    pub async fn is_loaded(&self) -> bool {
        self.cache_state.read().await.loaded
    }
}

/// One plugin hook registration as the executor runs it, stamped with the
/// OWNING ROW's `scope_key`. The one conversion: `sync_hooks_from_registry`
/// feeds every active plugin's hooks through it, and a test that parses a
/// plugin directory crosses the same derivation.
///
/// Consumes the registration by value so its fields move into the config.
/// Every field is named (no `..`): a field added to the registration must be
/// decided on here, not silently dropped between the parser that filled it
/// and the executor that should read it.
pub(crate) fn hook_config_from_registration(
    hr: HookRegistration,
    scope_key: visibility::ScopeKey,
) -> HookConfig {
    let HookRegistration {
        event,
        priority,
        handler,
        name: _,
        description: _,
        plugin_id,
        kind,
        matcher,
        actions,
        plugin_root,
        timeout_secs,
        declared_event,
    } = hr;
    // Registrations carrying concrete actions (plugin-shipped hooks.json
    // shell hooks) dispatch those directly — through the consent gate for
    // command/http. Registrations without actions are runtime (WASM) hooks:
    // emit a live Plugin dispatch action so the executor invokes the
    // plugin's exported `handler` via the process-global ExtensionManager
    // when the event fires. The `handler` field is kept for diagnostics
    // display either way.
    let runtime_hook = actions.is_empty();
    let actions = if runtime_hook {
        vec![HookAction::Plugin {
            plugin_id: plugin_id.clone(),
            handler: handler.clone(),
        }]
    } else {
        actions
    };
    // Kind: explicit registration wins. Otherwise file-based action hooks
    // get the same per-event default the user-hooks loader applies
    // (blocking-capable events → interceptor, so a plugin PreToolUse command
    // hook can actually block), while runtime (WASM) handler hooks keep
    // their historical Observer default — flipping them implicitly would
    // turn a handler error into a fail-closed tool block existing plugins
    // never signed up for.
    let kind = kind.unwrap_or_else(|| {
        if runtime_hook {
            HookKind::default()
        } else {
            hooks::default_kind_for_event(event)
        }
    });
    HookConfig {
        event,
        kind,
        priority: match priority {
            i if i <= HookPriority::System.as_i32() => HookPriority::System,
            i if i <= HookPriority::High.as_i32() => HookPriority::High,
            i if i >= HookPriority::Low.as_i32() => HookPriority::Low,
            _ => HookPriority::Normal,
        },
        matcher,
        actions,
        plugin_name: plugin_id,
        plugin_root: plugin_root.unwrap_or_default(),
        handler: Some(handler),
        timeout_secs,
        declared_event,
        scope_key,
    }
}

// =============================================================================
// Utility Functions
// =============================================================================

/// Get the default plugins directory (user scope: ~/.aleph/plugins/installed/)
#[must_use]
pub fn default_plugins_dir() -> std::path::PathBuf {
    if let Ok(p) = crate::discovery::aleph_plugins_dir() {
        return p.join("installed");
    }
    if let Some(h) = dirs::home_dir() {
        return h.join(".aleph/plugins/installed");
    }
    std::path::PathBuf::from(".aleph/plugins/installed")
}

/// Per-plugin persistent data directory: `<plugins_root>/data/<plugin_id>/`.
///
/// Deliberately **outside** the install tree, so `plugin update` (which swaps
/// the install directory atomically) and `plugin uninstall` leave it alone.
///
/// This is the value behind the documented `${CLAUDE_PLUGIN_DATA}` /
/// `${ALEPH_PLUGIN_DATA}` manifest variables. Until 2026-08-16 those had
/// **no producer at all**: `mcp_config.rs` carried a comment saying they were
/// expanded "in the higher-level `McpManagerConfig::env` substitution path",
/// and that path did not exist — so a plugin author who used the variable got
/// the literal string `${ALEPH_PLUGIN_DATA}` handed to their process. The
/// comment was the only thing in the repo that mentioned it, which is why a
/// grep for the name found the bug's own alibi and nothing else.
#[must_use]
pub fn plugin_data_dir(plugin_id: &str) -> std::path::PathBuf {
    plugin_data_root().join(plugin_id)
}

/// Root of the per-plugin persistent data directories: `<plugins_root>/data/`.
///
/// The parent of every [`plugin_data_dir`], derived from the same path
/// helper so that the watcher exclusion and the `${ALEPH_PLUGIN_DATA}`
/// expansion can never point at different trees.
#[must_use]
pub fn plugin_data_root() -> std::path::PathBuf {
    default_plugins_dir()
        .parent()
        .map_or_else(
            || std::path::PathBuf::from(".aleph/plugins"),
            std::path::Path::to_path_buf,
        )
        .join("data")
}

/// Reject a plugin install destination whose leaf is a symlink (including
/// dangling ones). `git2::Repository::clone` will dereference symlinks at
/// the leaf and clone inside the target, which lets a pre-planted symlink
/// escape the authoritative plugins root.
///
/// We intentionally do NOT walk past the immediate parent to check for
/// symlinks above. System paths (e.g. macOS's `/var` → `/private/var`)
/// legitimately resolve through symlinks; bounding the walk at `root`
/// (the caller's authoritative plugins root) keeps the check targeted at
/// the install boundary. See `ensure_plugin_root_within_authoritative`
/// for the post-clone canonicalization check that catches parent escapes.
///
/// This is a snapshot check at the time of install. Concurrent attackers
/// can still race the filesystem between the check and the clone. Per
/// project policy, we do not attempt to defend every local TOCTOU; we make
/// the common case (pre-planted symlink) fail closed.
pub fn ensure_plugin_destination_is_safe(
    root: &std::path::Path,
    dest_path: &std::path::Path,
) -> Result<(), String> {
    if let Ok(meta) = std::fs::symlink_metadata(dest_path) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing to clone into symlink at {}",
                dest_path.display()
            ));
        }
    }
    if let Some(parent) = dest_path.parent() {
        let mut current = parent.to_path_buf();
        loop {
            if !current.starts_with(root) || current == *root {
                break;
            }
            if let Ok(meta) = std::fs::symlink_metadata(&current) {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "refusing to clone through symlinked parent {}",
                        current.display()
                    ));
                }
            }
            match current.parent() {
                Some(p) if !p.as_os_str().is_empty() => current = p.to_path_buf(),
                _ => break,
            }
        }
    }
    Ok(())
}

/// Verify a post-clone directory resolves inside the authoritative plugins
/// root (after canonicalizing both). Catches a clone whose destination was
/// reachable through a symlink we missed at install time, or whose root was
/// later re-linked by some other process.
pub fn ensure_plugin_root_within_authoritative(
    root: &std::path::Path,
    dest: &std::path::Path,
) -> Result<(), String> {
    let canonical_root = root
        .canonicalize()
        .map_err(|e| format!("cannot canonicalize plugins root {}: {e}", root.display()))?;
    let canonical_dest = dest.canonicalize().map_err(|e| {
        format!(
            "cannot canonicalize plugin destination {}: {e}",
            dest.display()
        )
    })?;
    if !canonical_dest.starts_with(&canonical_root) {
        return Err(format!(
            "plugin destination {} is outside authoritative plugins root {}",
            dest.display(),
            root.display()
        ));
    }
    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_agent_to_def_maps_subagent_and_keeps_body() {
        use crate::extension::types::AgentMode as ExtMode;
        use crate::extension::AgentRegistration;

        let mut reg = AgentRegistration {
            name: "deployer".into(),
            description: Some("Ship the app".into()),
            content: "You are the deployer.\n".into(),
            mode: ExtMode::Subagent,
            ..Default::default()
        };
        reg.steps = Some(12);
        reg.model = Some("fast".into());
        reg.tools = Some(std::collections::HashMap::from([
            ("bash".to_string(), true),
            ("file_write".to_string(), false),
        ]));

        let def = plugin_agent_to_def(&reg).expect("subagent converts");
        assert_eq!(def.id, "deployer");
        assert_eq!(def.description, "Ship the app");
        assert_eq!(def.source, crate::agents::AgentSource::Plugin);
        assert_eq!(def.mode, crate::agents::AgentMode::SubAgent);
        assert_eq!(def.max_iterations, Some(12));
        assert!(def.is_tool_allowed("bash"), "declared-allowed tool");
        assert!(!def.is_tool_allowed("file_write"), "declared-denied tool");
        assert_eq!(def.system_prompt.as_deref(), Some("You are the deployer."));

        // A primary-only plugin agent is not a delegatable sub-agent.
        let primary = AgentRegistration {
            name: "ui".into(),
            mode: ExtMode::Primary,
            ..Default::default()
        };
        assert!(plugin_agent_to_def(&primary).is_none());

        // A blank name has no id to delegate to → rejected.
        let blank = AgentRegistration {
            name: "   ".into(),
            mode: ExtMode::Subagent,
            ..Default::default()
        };
        assert!(plugin_agent_to_def(&blank).is_none());
    }

    #[test]
    fn disk_and_plugin_agents_share_one_body_mapping() {
        // The same body through both loaders lands as the same prompt —
        // a second mapping is where the two would drift (判据 §16). The
        // empty and whitespace-only bodies are where a copy would drift
        // first: `Some("")` would inject a bare separator.
        use crate::extension::types::AgentMode as ExtMode;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.md");
        for (body, expected) in [
            ("\n\nYou are X.\n\n", Some("You are X.")),
            ("", None),
            ("  \n\t\n", None),
        ] {
            let reg = crate::extension::AgentRegistration {
                name: "x".into(),
                content: body.into(),
                mode: ExtMode::Subagent,
                ..Default::default()
            };
            let via_plugin = plugin_agent_to_def(&reg).unwrap().system_prompt;
            std::fs::write(
                &path,
                format!("---\nid: x\ndescription: d\nwhen_to_use: w\n---{body}"),
            )
            .unwrap();
            let via_disk =
                crate::agents::loader::parse_file(&path, crate::agents::AgentSource::User)
                    .unwrap()
                    .system_prompt;
            assert_eq!(via_plugin, via_disk, "{body:?}");
            assert_eq!(via_disk.as_deref(), expected, "{body:?}");
        }
    }

    /// Every plugin agent in `<dir>/agents`, parsed by the production scan and
    /// converted by the production `plugin_agent_to_def`, by name.
    fn plugin_agent_defs(dir: &std::path::Path) -> HashMap<String, crate::agents::AgentDef> {
        crate::extension::manifest::parsers::parse_agents_dir(dir, "agents", "plug")
            .unwrap()
            .into_iter()
            .filter_map(|cap| match cap {
                crate::extension::capability::CapabilityDeclaration::Agent(reg) => {
                    plugin_agent_to_def(&reg).map(|def| (def.id.clone(), def))
                }
                _ => None,
            })
            .collect()
    }

    /// A Claude Code agent's `tools:` only narrows. A declaration that names
    /// no Aleph tool — every entry dropped, or a shape with no name in it — is
    /// deny-all, never the constructor wildcard (判据 §8). Absent `tools:`
    /// keeps the wildcard (Claude Code: omitted = inherit).
    #[test]
    fn an_agent_tools_list_that_names_nothing_allows_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let agents = dir.path().join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        for (name, tools) in [
            ("no-counterpart", "tools: NotebookEdit"),
            ("comma", "tools: \",\""),
            ("empty-list", "tools: []"),
            ("map", "tools: {Read: true}"),
            ("absent", ""),
        ] {
            std::fs::write(
                agents.join(format!("{name}.md")),
                format!("---\nname: {name}\ndescription: d\n{tools}\n---\nYou are {name}.\n"),
            )
            .unwrap();
        }
        let defs = plugin_agent_defs(dir.path());
        for name in ["no-counterpart", "comma", "empty-list", "map"] {
            let def = &defs[name];
            assert!(
                def.allowed_tools.is_empty(),
                "`{name}`: {:?}",
                def.allowed_tools
            );
            for tool in ["file_read", "bash", "grep", "skill_read"] {
                assert!(
                    !def.is_tool_allowed(tool),
                    "`{name}` must allow no `{tool}`"
                );
            }
        }
        let absent = &defs["absent"];
        assert_eq!(absent.allowed_tools, vec!["*"]);
        assert!(absent.is_tool_allowed("file_read"));
    }

    /// A plugin agent's declared model is validated for compatibility but does
    /// not become an AgentDef route policy. All values leave the definition
    /// structurally identical with respect to model selection.
    #[test]
    fn a_plugin_agent_model_is_not_a_route_policy() {
        let def_with = |model: &str| {
            plugin_agent_to_def(&crate::extension::AgentRegistration {
                name: "m".into(),
                mode: crate::extension::types::AgentMode::Subagent,
                model: Some(model.into()),
                ..Default::default()
            })
            .expect("the agent loads whatever its model says")
        };
        for model in [
            "inherit",
            "sonnet",
            "opus",
            "haiku",
            "  ",
            "deepseek-reasoner",
            "claude-sonnet-5",
        ] {
            let def = def_with(model);
            assert_eq!(def.id, "m", "{model:?}");
        }
    }

    /// A `tools` map of only `false` entries (a runtime registration's deny
    /// list) keeps its meaning: every tool except those.
    #[test]
    fn a_false_only_tools_map_denies_those_and_keeps_the_rest() {
        let reg = crate::extension::AgentRegistration {
            name: "d".into(),
            mode: crate::extension::types::AgentMode::Subagent,
            tools: Some(HashMap::from([("bash".to_string(), false)])),
            ..Default::default()
        };
        let def = plugin_agent_to_def(&reg).unwrap();
        assert_eq!(def.allowed_tools, vec!["*"]);
        assert_eq!(def.denied_tools, vec!["bash"]);
        assert!(!def.is_tool_allowed("bash"));
        assert!(def.is_tool_allowed("file_read"));
    }

    /// Both homes on tempdirs, for a test that builds the DEFAULT manager
    /// (`with_defaults`: Claude root on, plugin document under `$ALEPH_HOME`)
    /// or reads `get_all_skills_dirs`. `IsolatedAlephHome` alone leaves
    /// `$HOME` real, and with it `~/.claude` (P5.11). Hold it for the whole
    /// body; field order is drop order (env restored, then the dir deleted).
    fn hermetic_home() -> (
        crate::runtimes::post_install::HomeEnvGuards,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let guards = crate::runtimes::post_install::HomeEnvGuards::acquire_and_set(
            dir.path().join("aleph"),
            dir.path().join("home"),
        );
        (guards, dir)
    }

    /// Build an isolated manager whose only project plugin root is `dir`, with
    /// the durable plugin document redirected to a temp file. Plugins are
    /// discovered under `<dir>/plugins`; `isolated_manager_at` takes the
    /// parent explicitly for a test that needs the plugin somewhere else.
    ///
    /// `ALEPH_HOME` is deliberately **not** touched: it is a process-global
    /// switch and libtest runs tests in parallel, so two tests redirecting it
    /// would silently fight. The config path is a constructor parameter for
    /// exactly this reason.
    async fn isolated_manager(dir: &std::path::Path) -> (ExtensionManager, PathBuf) {
        isolated_manager_at(dir, dir.join("plugins")).await
    }

    /// `isolated_manager` with the plugin parent directory chosen by the
    /// caller (the project root stays `dir`).
    async fn isolated_manager_at(
        dir: &std::path::Path,
        plugins_parent: PathBuf,
    ) -> (ExtensionManager, PathBuf) {
        let cfg_path = dir.join("plugins.toml");
        let manager = ExtensionManager::new(ExtensionConfig {
            discovery: DiscoveryConfig {
                working_dir: dir.to_path_buf(),
                scan_claude_dirs: false,
                scan_project_dirs: false,
                max_upward_depth: 0,
                claude_home_override: None,
            },
            plugins_config_path: Some(cfg_path.clone()),
            extra_plugin_parents: vec![crate::discovery::ProjectPluginParent {
                project_root: dir.to_path_buf(),
                dir: plugins_parent,
            }],
        })
        .await
        .unwrap();
        (manager, cfg_path)
    }

    fn write_project_plugin(root: &std::path::Path, id: &str) {
        let plugin_dir = root.join("plugins").join(id);
        std::fs::create_dir_all(plugin_dir.join(".claude-plugin")).unwrap();
        std::fs::write(
            plugin_dir.join(".claude-plugin/plugin.toml"),
            format!("name = \"{id}\"\nversion = \"1.0.0\"\n"),
        )
        .unwrap();
    }

    async fn fire_directory_hooks(
        executor: &HookExecutor,
        run: &crate::projects::RunDirectory,
    ) -> usize {
        crate::projects::with_run_directory(
            Some(run.selection.cwd.clone()),
            Some(run.clone()),
            async {
                executor
                    .execute_interceptors(HookEvent::BeforeToolCall, hooks::HookContext::new("s"))
                    .await
                    .unwrap()
                    .1
                    .hooks_executed
            },
        )
        .await
    }

    #[tokio::test]
    async fn directory_layers_discovery_does_not_mount_untrusted_hooks() {
        use crate::extension::visibility::{PluginInstanceKey, ScopeKey};
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (manager, _) = isolated_manager(&root).await;
        let child = root.join("sub");
        std::fs::create_dir(&child).unwrap();
        write_project_plugin(&root.join(".Claude"), "unapproved");
        let plugin = root.join(".Claude/plugins/unapproved");
        let fired = plugin.join("fired.txt");
        std::fs::create_dir(plugin.join("hooks")).unwrap();
        std::fs::write(
            plugin.join("hooks/hooks.json"),
            r#"{"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":"echo fired >> fired.txt"}]}]}}"#,
        )
        .unwrap();
        write_project_plugin(&root.join("sibling/.agent"), "sibling");
        let run = crate::projects::RunDirectory {
            revision: 1,
            selection: crate::projects::SelectedDirectory {
                project_root: root.clone(),
                cwd: child,
            },
        };
        let instance = PluginInstanceKey::new(ScopeKey::project(&root), "unapproved".into());
        manager.ensure_directory_plugins(&run).await.unwrap();
        let registry = manager.plugin_registry.read().await;
        let row = registry
            .get_plugin_instance(&instance)
            .expect("unregistered layer discovered");
        assert!(matches!(row.status, PluginStatus::Blocked(_)));
        assert!(registry.list_hooks().is_empty());
        assert!(!registry
            .list_plugins()
            .iter()
            .any(|row| row.id == "sibling"));
        drop(registry);
        let consent = Arc::new(ShellHookConsent::with_path(root.join("consent.json")));
        let before = manager
            .hook_executor_snapshot()
            .await
            .with_consent(consent.clone());
        assert_eq!(fire_directory_hooks(&before, &run).await, 0);
        assert!(!fired.exists());
        assert!(manager.set_plugin_trusted("unapproved", true).await);
        manager.ensure_directory_plugins(&run).await.unwrap();
        let visibility =
            crate::extension::visibility::VisibilityCtx::from_project_root(Some(root.clone()));
        assert!(manager.plugin_visible(&instance.runtime_key(), &visibility));
        let executor = manager
            .hook_executor_snapshot()
            .await
            .with_consent(consent.clone());
        let hook = executor
            .hook_configs_for_test()
            .iter()
            .find(|h| h.plugin_root == plugin)
            .unwrap();
        consent.record_pending(
            &hook.plugin_name,
            &hook.scope_key,
            "echo fired >> fired.txt",
            "PreToolUse",
            &plugin,
        );
        consent
            .approve(&consent.entries()[0].fingerprint, Some(&plugin))
            .unwrap()
            .unwrap();
        let sibling = root.join("sibling");
        let other = crate::projects::RunDirectory {
            revision: 2,
            selection: crate::projects::SelectedDirectory {
                project_root: sibling.clone(),
                cwd: sibling,
            },
        };
        assert_eq!(fire_directory_hooks(&executor, &other).await, 0);
        assert_eq!(fire_directory_hooks(&executor, &run).await, 1);
        assert_eq!(std::fs::read_to_string(&fired).unwrap().trim(), "fired");
        assert!(manager.set_plugin_trusted("unapproved", false).await);
        assert!(!manager.plugin_visible(&instance.runtime_key(), &visibility));
        assert!(manager.plugin_registry.read().await.list_hooks().is_empty());
        assert_eq!(fire_directory_hooks(&executor, &run).await, 0);
        assert_eq!(std::fs::read_to_string(&fired).unwrap().trim(), "fired");
    }

    #[tokio::test]
    async fn directory_layers_rescan_withdraws_deleted_packages_only_in_scanned_layers() {
        use crate::extension::visibility::{PluginInstanceKey, ScopeKey, VisibilityCtx};
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let (manager, _) = isolated_manager(&home).await;
        let run = |name: &str| {
            let root = home.join(name);
            write_project_plugin(&root.join(".agent"), name);
            crate::projects::RunDirectory {
                revision: 1,
                selection: crate::projects::SelectedDirectory {
                    project_root: root.clone(),
                    cwd: root,
                },
            }
        };
        let (a, b) = (run("first"), run("second"));
        for (name, run) in [("first", &a), ("second", &b)] {
            manager.ensure_directory_plugins(run).await.unwrap();
            assert!(manager.set_plugin_trusted(name, true).await);
            manager.ensure_directory_plugins(run).await.unwrap();
        }
        let instance = |run: &crate::projects::RunDirectory, name: &str| {
            PluginInstanceKey::new(ScopeKey::project(&run.selection.cwd), name.into())
        };
        let visible = |run: &crate::projects::RunDirectory, name: &str| {
            manager.plugin_visible(
                &instance(run, name).runtime_key(),
                &VisibilityCtx::from_project_root(Some(run.selection.cwd.clone())),
            )
        };
        assert!(visible(&a, "first") && visible(&b, "second"));
        std::fs::rename(home.join("first/.agent/plugins"), home.join("removed")).unwrap();
        manager.ensure_directory_plugins(&a).await.unwrap();
        assert!(!visible(&a, "first"));
        assert!(manager
            .plugin_registry
            .read()
            .await
            .get_plugin_instance(&instance(&a, "first"))
            .is_none());
        assert!(visible(&b, "second"));
    }

    /// D-2: a component found by the skill / agent / command scanners is not a
    /// plugin root — no manifest adapter can match it, so under the old union
    /// every `<scan>/skills/<x>` became an `Error` row in `plugins.list`
    /// (88 of 89 rows on the first real-machine run). The project `.aleph/`
    /// is reached through the upward walk (`max_upward_depth: 1` = the
    /// working dir itself); the real plugin is the positive control.
    #[tokio::test]
    async fn component_dirs_are_not_plugin_candidates() {
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join(".aleph/skills/planted-skill");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\nname: planted-skill\n---\n").unwrap();
        write_project_plugin(dir.path(), "real-plugin");

        let manager = ExtensionManager::new(ExtensionConfig {
            discovery: DiscoveryConfig {
                working_dir: dir.path().to_path_buf(),
                scan_claude_dirs: false,
                scan_project_dirs: true,
                max_upward_depth: 1,
                claude_home_override: None,
            },
            plugins_config_path: Some(dir.path().join("plugins.toml")),
            extra_plugin_parents: vec![crate::discovery::ProjectPluginParent {
                project_root: dir.path().to_path_buf(),
                dir: dir.path().join("plugins"),
            }],
        })
        .await
        .unwrap();

        let found: Vec<PathBuf> = manager
            .collect_plugin_dirs()
            .unwrap()
            .dirs
            .into_iter()
            .map(|d| d.path)
            .collect();
        assert!(
            found.iter().any(|p| p.ends_with("plugins/real-plugin")),
            "positive control: the real plugin must be discovered: {found:?}"
        );
        assert!(
            !found.iter().any(|p| p.ends_with("skills/planted-skill")),
            "a skill dir is a component, not a plugin root: {found:?}"
        );
    }

    /// The regression this whole round exists for.
    ///
    /// `aleph plugin disable X` used to write a `<plugin>/.disabled` marker
    /// that **nothing ever read** (four writers, zero readers), so the disable
    /// lasted exactly as long as the process. This asserts the load path
    /// consults the durable document: delete the `is_enabled_for` check in
    /// `load_all` and this fails by name.
    #[tokio::test]
    async fn a_disabled_plugin_stays_inactive_across_a_fresh_load() {
        // `Config::load()` writes a default config when none exists, so an
        // un-isolated run of this test targets the real `~/.aleph/config.toml`
        // — invisible on a developer box that already has one, fatal on CI.
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        write_project_plugin(tmp.path(), "quiet-plugin");
        let (manager, cfg_path) = isolated_manager(tmp.path()).await;

        // Control group: with no preference recorded it loads active. Without
        // this half, "not active" could just mean "never discovered".
        manager.load_all().await.unwrap();
        let before = manager.get_plugin_record("quiet-plugin").await;
        assert!(
            before.as_ref().is_some_and(|r| r.status.is_active()),
            "control: an untouched plugin must load active, got {:?}",
            before.map(|r| r.status)
        );

        // Record the operator's preference the way every toggle face does.
        assert!(manager
            .set_plugin_enabled("quiet-plugin", false)
            .await
            .unwrap()
            .changed());
        assert!(
            crate::extension::plugin_state::PluginsConfig::load(&cfg_path)
                .unwrap()
                .activation_for(
                    &visibility::PluginInstanceKey::new(
                        visibility::ScopeKey::project(tmp.path()),
                        "quiet-plugin".to_owned()
                    ),
                    PluginOrigin::Workspace
                )
                == plugin_state::Activation::Disabled,
            "the preference must reach disk, not just the in-memory registry"
        );

        // A brand-new manager = the restart the marker file never survived.
        let (restarted, _) = isolated_manager(tmp.path()).await;
        restarted.load_all().await.unwrap();
        let after = restarted.get_plugin_record("quiet-plugin").await;
        assert!(
            after.is_some(),
            "a disabled plugin must still be listable so it can be re-enabled"
        );
        assert!(
            !after.unwrap().status.is_active(),
            "the disable did not survive the restart — is `load_all` still \
             reading plugins.toml?"
        );
    }

    /// An unreadable `plugins.toml` must not be read as "no preferences".
    ///
    /// The default document has `enforce = false`, so degrading to it would
    /// switch owner-trust enforcement OFF exactly when the operator's trust
    /// decisions are unreadable — the one direction a trust decision may not
    /// fail in. The manager therefore runs restricted (enforcement ON, empty
    /// allowlist) and refuses to overwrite the operator's file.
    #[tokio::test]
    async fn an_unreadable_preferences_document_keeps_trust_enforced() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_path = tmp.path().join("plugins.toml");
        let broken = "this is not toml {{{";
        std::fs::write(&cfg_path, broken).unwrap();

        let manager = ExtensionManager::new(ExtensionConfig {
            discovery: DiscoveryConfig {
                working_dir: tmp.path().to_path_buf(),
                scan_claude_dirs: false,
                scan_project_dirs: false,
                max_upward_depth: 0,
                claude_home_override: None,
            },
            plugins_config_path: Some(cfg_path.clone()),
            ..ExtensionConfig::default()
        })
        .await
        .unwrap();

        let policy = manager.current_owner_trust_policy();
        assert!(
            !policy.allows("stray", PluginOrigin::Workspace),
            "an unreadable trust document must refuse plugins, not admit them"
        );

        // The operator's file must survive: a write now would replace it with
        // a document the operator never wrote.
        assert!(
            manager.set_plugin_enabled("stray", false).await.is_err(),
            "a preference write must fail while the document is unreadable"
        );
        assert_eq!(
            std::fs::read_to_string(&cfg_path).unwrap(),
            broken,
            "the unreadable document must not be overwritten"
        );
    }

    /// A disabled plugin keeps a listable `Disabled` row (no capability rows),
    /// and `set_plugin_enabled(id, true)` goes through `mount`, which registers
    /// the capabilities itself — so a runtime re-enable has something behind
    /// it without a full reload.
    #[tokio::test]
    async fn re_enabling_needs_no_reload() {
        // `Config::load()` writes a default config when none exists, so an
        // un-isolated run of this test targets the real `~/.aleph/config.toml`
        // — invisible on a developer box that already has one, fatal on CI.
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        write_project_plugin(tmp.path(), "wakeable");
        let (manager, cfg_path) = isolated_manager(tmp.path()).await;

        crate::extension::plugin_state::PluginsConfig {
            entries: [(
                "wakeable".to_string(),
                crate::extension::plugin_state::PluginEntryConfig {
                    enabled: Some(false),
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        }
        .save(&cfg_path)
        .await
        .unwrap();

        let (manager2, _) = isolated_manager(tmp.path()).await;
        drop(manager);
        manager2.load_all().await.unwrap();
        assert!(!manager2
            .get_plugin_record("wakeable")
            .await
            .unwrap()
            .status
            .is_active());

        let _ = manager2.set_plugin_enabled("wakeable", true).await.unwrap();
        assert!(
            manager2
                .get_plugin_record("wakeable")
                .await
                .unwrap()
                .status
                .is_active(),
            "re-enable must take effect without a full reload"
        );
    }

    /// A `.disabled` marker written by an older build must not be silently
    /// ignored — the operator's intent predates this change.
    #[tokio::test]
    async fn a_legacy_disabled_marker_is_migrated_then_removed() {
        // `Config::load()` writes a default config when none exists, so an
        // un-isolated run of this test targets the real `~/.aleph/config.toml`
        // — invisible on a developer box that already has one, fatal on CI.
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        write_project_plugin(tmp.path(), "old-timer");
        let marker = tmp.path().join("plugins/old-timer/.disabled");
        tokio::fs::write(&marker, "").await.unwrap();

        let (manager, cfg_path) = isolated_manager(tmp.path()).await;
        manager.load_all().await.unwrap();

        assert!(
            !manager
                .get_plugin_record("old-timer")
                .await
                .unwrap()
                .status
                .is_active(),
            "the legacy marker's intent must be honoured on the migrating load"
        );
        assert!(
            crate::extension::plugin_state::PluginsConfig::load(&cfg_path)
                .unwrap()
                .activation_for(
                    &visibility::PluginInstanceKey::new(
                        visibility::ScopeKey::project(tmp.path()),
                        "old-timer".to_owned()
                    ),
                    PluginOrigin::Workspace
                )
                == plugin_state::Activation::Disabled,
            "and be written into the durable document"
        );
        assert!(
            !marker.exists(),
            "the marker must be removed once migrated, or it is a second source"
        );
    }

    #[tokio::test]
    async fn test_extension_manager_has_plugin_loader() {
        let _home = hermetic_home();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        let result = manager
            .call_plugin_tool("nonexistent", "handler", serde_json::json!({}))
            .await;
        assert!(result.is_err());
        match result {
            Err(ExtensionError::PluginNotFound(id)) => {
                assert_eq!(id, "nonexistent");
            }
            other => {
                panic!("Expected PluginNotFound error, got: {:?}", other);
            }
        }
    }

    #[tokio::test]
    async fn test_extension_manager_has_plugin_registry() {
        let _home = hermetic_home();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        let registry = manager.get_plugin_registry().await;
        assert!(registry.list_plugins().is_empty());
        assert!(registry.list_tools().is_empty());
    }

    #[tokio::test]
    async fn test_extension_manager_execute_plugin_hook_nonexistent() {
        let _home = hermetic_home();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        let result = manager
            .execute_plugin_hook("nonexistent", "onEvent", serde_json::json!({"test": true}))
            .await;
        assert!(result.is_err());
        match result {
            Err(ExtensionError::PluginNotFound(id)) => {
                assert_eq!(id, "nonexistent");
            }
            other => {
                panic!("Expected PluginNotFound error, got: {:?}", other);
            }
        }
    }

    #[tokio::test]
    async fn test_extension_manager_get_plugin_loader() {
        let _home = hermetic_home();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        let loader = manager.get_plugin_loader().await;
        assert!(!loader.is_wasm_runtime_active());
        assert!(loader.loaded_plugin_ids().is_empty());
    }

    #[tokio::test]
    async fn test_extension_manager_has_service_manager() {
        let _home = hermetic_home();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        let service_manager = manager.get_service_manager().await;
        assert!(service_manager.list_services().is_empty());
    }

    #[tokio::test]
    async fn test_extension_manager_list_services_empty() {
        let _home = hermetic_home();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        let services = manager.list_services().await;
        assert!(services.is_empty());
    }

    #[tokio::test]
    async fn test_extension_manager_running_service_count() {
        let _home = hermetic_home();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        assert_eq!(manager.running_service_count().await, 0);
    }

    #[tokio::test]
    async fn test_extension_manager_get_service_status_not_found() {
        let _home = hermetic_home();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        let status = manager
            .get_service_status("nonexistent-plugin", "nonexistent-service")
            .await;
        assert!(status.is_none());
    }

    #[tokio::test]
    async fn test_extension_manager_start_service_not_registered() {
        let _home = hermetic_home();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        let result = manager
            .start_service("nonexistent-plugin", "nonexistent-service")
            .await;
        assert!(result.is_err());
        match result {
            Err(ExtensionError::ServiceNotFound(id)) => {
                assert_eq!(id, "nonexistent-plugin:nonexistent-service");
            }
            other => {
                panic!("Expected ServiceNotFound error, got: {:?}", other);
            }
        }
    }

    #[tokio::test]
    async fn test_extension_manager_stop_service_not_registered() {
        let _home = hermetic_home();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        let result = manager
            .stop_service("nonexistent-plugin", "nonexistent-service")
            .await;
        assert!(result.is_err());
        match result {
            Err(ExtensionError::ServiceNotFound(id)) => {
                assert_eq!(id, "nonexistent-plugin:nonexistent-service");
            }
            other => {
                panic!("Expected ServiceNotFound error, got: {:?}", other);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn safe_destination_rejects_existing_symlink_leaf() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let dest = dir.path().join("plugin");
        std::os::unix::fs::symlink("/tmp/anywhere", &dest).unwrap();
        let err = ensure_plugin_destination_is_safe(&root, &dest).unwrap_err();
        assert!(err.contains("symlink"), "got: {err}");
    }

    #[cfg(unix)]
    #[test]
    fn safe_destination_rejects_dangling_symlink_leaf() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let dest = dir.path().join("plugin");
        std::os::unix::fs::symlink("/definitely/does/not/exist/here", &dest).unwrap();
        assert!(ensure_plugin_destination_is_safe(&root, &dest).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn safe_destination_rejects_symlinked_parent_within_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let target = root.join("real");
        std::fs::create_dir(&target).unwrap();
        let linked_parent = root.join("linked");
        std::os::unix::fs::symlink(&target, &linked_parent).unwrap();
        let dest = linked_parent.join("plugin");
        let err = ensure_plugin_destination_is_safe(&root, &dest).unwrap_err();
        assert!(err.contains("symlinked parent"), "got: {err}");
    }

    #[test]
    fn safe_destination_accepts_nonexistent_leaf() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let dest = dir.path().join("nope");
        let res = ensure_plugin_destination_is_safe(&root, &dest);
        assert!(res.is_ok(), "got: {res:?}");
    }

    #[test]
    fn safe_destination_accepts_real_directory_leaf() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let dest = dir.path().join("real");
        std::fs::create_dir(&dest).unwrap();
        let res = ensure_plugin_destination_is_safe(&root, &dest);
        assert!(res.is_ok(), "got: {res:?}");
    }

    #[test]
    fn root_within_authoritative_accepts_path_inside() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let inside = root.join("child");
        std::fs::create_dir(&inside).unwrap();
        assert!(
            ensure_plugin_root_within_authoritative(&root, &inside).is_ok(),
            "a directory inside the authoritative root must be accepted"
        );
    }

    #[test]
    fn root_within_authoritative_rejects_outside_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let err = ensure_plugin_root_within_authoritative(&root, &outside).unwrap_err();
        assert!(err.contains("outside authoritative"), "got: {err}");
    }

    #[tokio::test]
    async fn plugin_visible_answers_from_the_rows_key_and_fails_closed_on_unknown_ids() {
        // `Config::load()` writes a default config when none exists, so an
        // un-isolated run of this test targets the real `~/.aleph/config.toml`
        // — invisible on a developer box that already has one, fatal on CI.
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        use crate::extension::visibility::{ScopeKey, VisibilityCtx};
        let dir = tempfile::tempdir().unwrap();
        write_project_plugin(dir.path(), "p2-vis");
        let (manager, _cfg) = isolated_manager(dir.path()).await;
        manager.load_all().await.unwrap();

        let here = VisibilityCtx {
            project_root: Some(crate::extension::visibility::canonical_root(dir.path())),
        };
        let elsewhere = VisibilityCtx { project_root: None };
        let owner =
            visibility::PluginInstanceKey::new(ScopeKey::project(dir.path()), "p2-vis".into())
                .runtime_key();
        assert_eq!(
            manager.plugin_scope_key(&owner),
            Some(ScopeKey::project(dir.path()))
        );
        assert!(manager.plugin_visible(&owner, &here));
        assert!(!manager.plugin_visible(&owner, &elsewhere));
        // Never registered → not visible anywhere. `Some(true)` here would let
        // a face show a tool whose owner the registry cannot name.
        assert!(!manager.plugin_visible("never-registered", &here));
        assert_eq!(manager.plugin_scope_key("never-registered"), None);

        manager.unmount("p2-vis").await.unwrap();
        assert_eq!(manager.plugin_scope_key(&owner), None);
        assert!(!manager.plugin_visible(&owner, &here));
        assert!(
            !manager
                .active_plugin_tools_snapshot()
                .iter()
                .any(|t| t.plugin_id == owner),
            "the tool index, by contrast, is active-only"
        );
    }

    /// Face ①: a Project(p) plugin's tools are in the index for a session in
    /// p and absent for a session with no project. The snapshot is global;
    /// the request-time filter is what changes.
    #[tokio::test]
    async fn plugin_tool_index_is_filtered_by_the_owning_plugins_visibility() {
        use crate::extension::visibility::{canonical_root, ScopeKey, VisibilityCtx};
        let _home = hermetic_home();
        let proj = tempfile::tempdir().unwrap();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        {
            let mut registry = manager.get_plugin_registry_mut().await;
            let mut record = PluginRecord::new(
                "p2-tools".into(),
                "P2 Tools".into(),
                PluginKind::Wasm,
                PluginOrigin::Workspace,
            );
            record.scope_key = ScopeKey::project(proj.path());
            let owner = record.instance_key().runtime_key();
            registry.register_plugin(record);
            registry.register_tool(ToolRegistration {
                name: "p2_scoped_tool".into(),
                description: "only in its project".into(),
                parameters: serde_json::json!({"type": "object"}),
                handler: "tool_p2_scoped_tool".into(),
                plugin_id: owner,
            });
            let mut global = PluginRecord::new(
                "p2-global-tools".into(),
                "P2 Global".into(),
                PluginKind::Wasm,
                PluginOrigin::Global,
            );
            global.scope_key = ScopeKey::Global;
            registry.register_plugin(global);
            registry.register_tool(ToolRegistration {
                name: "p2_global_tool".into(),
                description: "everywhere".into(),
                parameters: serde_json::json!({"type": "object"}),
                handler: "tool_p2_global_tool".into(),
                plugin_id: "p2-global-tools".into(),
            });
        }
        manager.sync_runtime_snapshots().await;

        let names = |ctx: &VisibilityCtx| -> Vec<String> {
            manager
                .active_plugin_tools_visible_to(ctx)
                .into_iter()
                .map(|t| t.name)
                .collect()
        };
        let in_p = VisibilityCtx {
            project_root: Some(canonical_root(proj.path())),
        };
        let nowhere = VisibilityCtx { project_root: None };
        assert_eq!(names(&in_p), vec!["p2_global_tool", "p2_scoped_tool"]);
        assert_eq!(names(&nowhere), vec!["p2_global_tool"]);
        assert_eq!(manager.active_plugin_tools_snapshot().len(), 1);
    }

    /// A short tool name is not unique across plugins. The tool index kept
    /// only the global winner of that contest, so a project plugin's tool
    /// was deleted before the session in that project ever asked for it.
    #[tokio::test]
    async fn a_project_tool_survives_another_plugin_claiming_the_same_short_name() {
        use crate::extension::visibility::{canonical_root, ScopeKey, VisibilityCtx};
        let _home = hermetic_home();
        let proj = tempfile::tempdir().unwrap();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        {
            let mut registry = manager.get_plugin_registry_mut().await;
            let mut project_plugin = PluginRecord::new(
                "proj-alpha".into(),
                "Project Alpha".into(),
                PluginKind::Wasm,
                PluginOrigin::Workspace,
            );
            project_plugin.scope_key = ScopeKey::project(proj.path());
            let owner = project_plugin.instance_key().runtime_key();
            registry.register_plugin(project_plugin);
            registry.register_tool(ToolRegistration {
                name: "shared_tool".into(),
                description: "the project's own tool".into(),
                parameters: serde_json::json!({"type": "object"}),
                handler: "tool_proj_alpha".into(),
                plugin_id: owner,
            });
            let mut global_plugin = PluginRecord::new(
                "global-alpha".into(),
                "Global Alpha".into(),
                PluginKind::Wasm,
                PluginOrigin::Global,
            );
            global_plugin.scope_key = ScopeKey::Global;
            registry.register_plugin(global_plugin);
            registry.register_tool(ToolRegistration {
                name: "shared_tool".into(),
                description: "the global tool".into(),
                parameters: serde_json::json!({"type": "object"}),
                handler: "tool_global_alpha".into(),
                plugin_id: "global-alpha".into(),
            });
        }
        manager.sync_runtime_snapshots().await;

        let owners = |ctx: &VisibilityCtx| -> Vec<String> {
            manager
                .active_plugin_tools_visible_to(ctx)
                .into_iter()
                .filter(|tool| tool.name == "shared_tool")
                .map(|tool| tool.plugin_id)
                .collect()
        };
        let in_p = VisibilityCtx {
            project_root: Some(canonical_root(proj.path())),
        };
        let nowhere = VisibilityCtx { project_root: None };

        let owner =
            visibility::PluginInstanceKey::new(ScopeKey::project(proj.path()), "proj-alpha".into())
                .runtime_key();
        assert_eq!(
            owners(&in_p),
            vec![owner.clone()],
            "the project plugin's tool must not be deleted by the global plugin claiming the same short name"
        );
        assert_eq!(owners(&nowhere), vec!["global-alpha".to_string()]);
        assert_eq!(
            manager
                .resolve_active_plugin_tool_for(&format!("{owner}:shared_tool"), &in_p)
                .map(|tool| tool.plugin_id),
            Some(owner),
            "an explicit namespace resolves to its own registration"
        );
        assert_eq!(
            manager
                .resolve_active_plugin_tool("shared_tool")
                .map(|tool| tool.plugin_id),
            Some("global-alpha".to_string()),
            "a bare short name resolves to the global winner"
        );
    }

    /// Face ⑤: the owner decoded from a plugin server id is a key the
    /// manager answers for — a project-keyed plugin's server is visible in
    /// its project and nowhere else.
    #[tokio::test]
    async fn plugin_visible_decides_the_mcp_join_for_owned_servers() {
        use crate::extension::visibility::{canonical_root, ScopeKey, VisibilityCtx};
        let _home = hermetic_home();
        let proj = tempfile::tempdir().unwrap();
        let manager = ExtensionManager::with_defaults().await.unwrap();
        {
            let mut registry = manager.get_plugin_registry_mut().await;
            let mut record = PluginRecord::new(
                "proj".into(),
                "P".into(),
                PluginKind::Mcp,
                PluginOrigin::Workspace,
            );
            record.scope_key = ScopeKey::project(proj.path());
            registry.register_plugin(record);
        }
        manager.sync_runtime_snapshots().await;
        let owner =
            visibility::PluginInstanceKey::new(ScopeKey::project(proj.path()), "proj".into())
                .runtime_key();
        let server_id = crate::extension::mcp_config::plugin_server_id(&owner, "srv");
        let owner = crate::extension::mcp_config::owning_plugin_of_server_id(&server_id).unwrap();
        assert!(manager.plugin_visible(
            owner,
            &VisibilityCtx {
                project_root: Some(canonical_root(proj.path()))
            }
        ));
        assert!(!manager.plugin_visible(owner, &VisibilityCtx { project_root: None }));
    }

    /// The projection publishes each plugin's skills dir WITH its key: the
    /// derivation of "which dirs" and "whose dirs" is one pass over the
    /// registry, so the two cannot disagree.
    #[tokio::test]
    async fn projection_publishes_skill_dirs_with_their_scope_keys() {
        // `Config::load()` writes a default config when none exists, so an
        // un-isolated run of this test targets the real `~/.aleph/config.toml`
        // — invisible on a developer box that already has one, fatal on CI.
        // The same guard also serializes this test against every sibling that
        // calls `load_all()` (they all take this one mutex): `PLUGIN_SKILL_DIRS`
        // is a process-global replaced wholesale by each `load_all()`, so an
        // unguarded read here raced a concurrent sibling's publish and lost
        // the entry before the assertion — reproducible 100% of the time
        // under this module's default parallel test run.
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let dir = tempfile::tempdir().unwrap();
        write_project_plugin(dir.path(), "p2-skilled");
        std::fs::create_dir_all(dir.path().join("plugins/p2-skilled/skills/hello")).unwrap();
        std::fs::write(
            dir.path().join("plugins/p2-skilled/skills/hello/SKILL.md"),
            "---\nname: hello\ndescription: hi\n---\nbody\n",
        )
        .unwrap();
        let (manager, _cfg) = isolated_manager(dir.path()).await;
        manager.load_all().await.unwrap();
        let published = crate::utils::paths::plugin_skill_dirs();
        let mine = published
            .iter()
            .find(|d| d.dir.ends_with("p2-skilled/skills"))
            .expect("plugin skills dir published");
        assert_eq!(
            mine.scope_key,
            crate::extension::visibility::ScopeKey::project(dir.path())
        );
    }

    /// D-4: a plugin whose directory name is not its id (`My_Plugin` →
    /// registry id `my-plugin`, via `sanitize_plugin_id`) must still have its
    /// skills classified under the REGISTRY id, or every visibility face
    /// looks up an owner no registry names and drops the skill everywhere.
    #[tokio::test]
    async fn plugin_skills_are_owned_by_the_registry_id_not_the_directory_name() {
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let dir = tempfile::tempdir().unwrap();
        // Auto-discovered plugin: no manifest, id = sanitize_plugin_id("My_Plugin").
        let skill = dir.path().join("plugins/My_Plugin/skills/planted");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: planted\ndescription: planted skill\n---\nbody\n",
        )
        .unwrap();
        let (manager, _cfg) = isolated_manager(dir.path()).await;
        manager.load_all().await.unwrap();

        let record = manager
            .get_plugin_record("my-plugin")
            .await
            .expect("registered under the sanitised id");
        let published = crate::utils::paths::plugin_skill_dirs();
        let entry = published
            .iter()
            .find(|d| d.dir == record.root_dir.join("skills"))
            .expect("the plugin's skills dir is published");
        assert_eq!(entry.plugin_id, "my-plugin");

        let manifests = manager.skill_system().list_skills().await;
        let planted = manifests
            .iter()
            .find(|m| m.name() == "planted")
            .expect("the planted skill was loaded");
        assert_eq!(
            planted.source(),
            &crate::domain::skill::SkillSource::Plugin(crate::domain::skill::PluginId::new(
                record.instance_key().runtime_key()
            )),
            "skill ownership must resolve to the exact registry row"
        );

        // And the face that dropped it before this task now keeps it.
        let in_p = crate::extension::visibility::VisibilityCtx {
            project_root: Some(crate::extension::visibility::canonical_root(dir.path())),
        };
        let kept = crate::extension::visibility::retain_visible_plugin_skills(
            manifests.clone(),
            &in_p,
            |id, ctx| manager.plugin_visible(id, ctx),
        );
        assert!(
            kept.iter().any(|m| m.name() == "planted"),
            "visible in its own project"
        );
    }

    /// D-5: disabling a plugin removes its skills from BOTH sub-faces of
    /// face ② — the `<available_skills>` index (`SkillSystem`) and the
    /// `skill_read` search set (`get_all_skills_dirs`) — without a restart.
    /// Re-enabling brings them back (the published list is the one source).
    ///
    /// The plugin is planted under `<dir>/.aleph/plugins/` on purpose: that
    /// is a well-known root the old static scan (`get_plugin_skills_dirs`)
    /// enumerated, so the search-set arm is also the guard against that scan
    /// coming back — under `<dir>/plugins` it would stay green either way.
    #[tokio::test]
    async fn disabling_a_plugin_removes_its_skills_from_the_index_and_the_search_set() {
        let _home = hermetic_home();
        let dir = tempfile::tempdir().unwrap();
        let plugins_parent = dir.path().join(".aleph/plugins");
        let skill = plugins_parent.join("p2-off/skills/off-skill");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: off-skill\ndescription: goes away when disabled\n---\nbody\n",
        )
        .unwrap();
        let (manager, _cfg) = isolated_manager_at(dir.path(), plugins_parent).await;
        manager.load_all().await.unwrap();

        async fn indexed(m: &ExtensionManager) -> bool {
            m.skill_system()
                .list_skills()
                .await
                .iter()
                .any(|s| s.name() == "off-skill")
        }
        let searchable = || {
            crate::utils::paths::get_all_skills_dirs(Some(dir.path()))
                .unwrap()
                .iter()
                .any(|d| d.ends_with("plugins/p2-off/skills"))
        };
        assert!(indexed(&manager).await, "loaded: indexed");
        assert!(searchable(), "loaded: searchable");

        manager.unmount("p2-off").await.unwrap();
        assert!(!indexed(&manager).await, "disabled: must leave the index");
        assert!(!searchable(), "disabled: must leave the search set");

        manager.mount("p2-off").await.unwrap();
        assert!(indexed(&manager).await, "re-enabled: indexed again");
        assert!(searchable(), "re-enabled: searchable again");
    }

    // ── C2-R: canonical tool handler registry attachment ─────────────────────

    /// Read the stored registry handle for pointer assertions. Identity is
    /// the actual `Arc` allocation, so tests compare pointers, never names.
    fn stored_tool_handler_registry(
        manager: &ExtensionManager,
    ) -> Option<Arc<crate::tools::ToolHandlerRegistry>> {
        manager
            .tool_handler_registry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn fresh_tool_handler_registry() -> Arc<crate::tools::ToolHandlerRegistry> {
        Arc::new(crate::tools::ToolHandlerRegistry::new())
    }

    /// A fresh manager accepts the attachment and stores the exact supplied
    /// allocation — not a clone of its contents, not a fresh registry.
    #[tokio::test]
    async fn tool_handler_registry_fresh_attachment_stores_the_exact_arc() {
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        let (manager, _cfg) = isolated_manager(tmp.path()).await;
        assert!(stored_tool_handler_registry(&manager).is_none());

        let registry = fresh_tool_handler_registry();
        manager
            .set_tool_handler_registry(Arc::clone(&registry))
            .await
            .unwrap();
        let stored = stored_tool_handler_registry(&manager).expect("attached");
        assert!(
            Arc::ptr_eq(&stored, &registry),
            "the stored handle must be the supplied allocation"
        );
    }

    /// Re-attaching the SAME allocation is idempotent — `Ok` even after a
    /// real (empty) discovery completed, because nothing about the stored
    /// authority changes.
    #[tokio::test]
    async fn tool_handler_registry_same_arc_reattachment_is_ok_after_empty_discovery() {
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        let (manager, _cfg) = isolated_manager(tmp.path()).await;
        let registry = fresh_tool_handler_registry();
        manager
            .set_tool_handler_registry(Arc::clone(&registry))
            .await
            .unwrap();

        // A real empty-directory discovery: the cache is now loaded.
        manager.ensure_loaded().await.unwrap();
        assert!(manager.is_loaded().await);

        manager
            .set_tool_handler_registry(Arc::clone(&registry))
            .await
            .unwrap();
        let stored = stored_tool_handler_registry(&manager).expect("still attached");
        assert!(Arc::ptr_eq(&stored, &registry));
    }

    /// A DIFFERENT allocation is refused without replacement — the canonical
    /// authority cannot be switched on a live manager — and the original
    /// pointer survives the refusal.
    #[tokio::test]
    async fn tool_handler_registry_different_arc_is_refused_and_the_original_is_kept() {
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        let (manager, _cfg) = isolated_manager(tmp.path()).await;
        let first = fresh_tool_handler_registry();
        manager
            .set_tool_handler_registry(Arc::clone(&first))
            .await
            .unwrap();

        let second = fresh_tool_handler_registry();
        let err = manager
            .set_tool_handler_registry(Arc::clone(&second))
            .await
            .unwrap_err();
        assert!(matches!(err, ExtensionError::Runtime(_)), "got: {err:?}");
        let stored = stored_tool_handler_registry(&manager).expect("original kept");
        assert!(
            Arc::ptr_eq(&stored, &first),
            "a refused replacement must not overwrite the original"
        );
        assert!(!Arc::ptr_eq(&stored, &second));
    }

    /// A first attachment after a real empty-directory discovery is refused:
    /// zero plugins does not mean the manager has not started — the loaded
    /// cache flag is the evidence the first load already ran without the
    /// resource.
    #[tokio::test]
    async fn tool_handler_registry_first_attachment_after_empty_discovery_is_refused() {
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        let (manager, _cfg) = isolated_manager(tmp.path()).await;

        manager.ensure_loaded().await.unwrap();
        assert!(manager.is_loaded().await);
        assert!(manager
            .get_plugin_registry()
            .await
            .list_plugins()
            .is_empty());

        let err = manager
            .set_tool_handler_registry(fresh_tool_handler_registry())
            .await
            .unwrap_err();
        assert!(matches!(err, ExtensionError::Runtime(_)), "got: {err:?}");
        assert!(
            stored_tool_handler_registry(&manager).is_none(),
            "a refused attachment must leave the resource unset"
        );
    }

    /// An attachment queued behind a lifecycle transition must see the state
    /// that transition created: the setter is polled to `Pending` while the
    /// `load_guard` is held, a real registry row lands through the existing
    /// registry authority while still holding the guard, and once the guard
    /// is released the queued setter must refuse — not slip its publication
    /// in ahead of the check.
    #[tokio::test]
    async fn tool_handler_registry_queued_attachment_is_refused_by_a_transition_while_queued() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};

        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        let (manager, _cfg) = isolated_manager(tmp.path()).await;

        let guard = manager.load_guard.lock().await;
        let mut setter = Box::pin(manager.set_tool_handler_registry(fresh_tool_handler_registry()));
        assert!(
            matches!(
                setter
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop())),
                Poll::Pending
            ),
            "the setter must queue on the held load_guard, not skip past it"
        );

        // The meaningful state arrives while the attachment is still queued.
        {
            let mut registry = manager.get_plugin_registry_mut().await;
            registry.register_plugin(PluginRecord::new(
                "queued-row".into(),
                "Queued Row".into(),
                PluginKind::Wasm,
                PluginOrigin::Workspace,
            ));
        }
        drop(guard);

        let err = setter.await.unwrap_err();
        assert!(matches!(err, ExtensionError::Runtime(_)), "got: {err:?}");
        assert!(stored_tool_handler_registry(&manager).is_none());
    }

    /// A first attachment is refused when the registry already holds a
    /// non-active row — Disabled or Error — even though the cache flag is
    /// still false: the row is proof a load already confronted real plugins
    /// without the resource. The resource stays unset on every refusal.
    #[tokio::test]
    async fn tool_handler_registry_first_attachment_with_an_existing_row_is_refused() {
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        for status in [
            PluginStatus::Disabled,
            PluginStatus::Error("boom".to_string()),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let (manager, _cfg) = isolated_manager(tmp.path()).await;
            {
                let mut registry = manager.get_plugin_registry_mut().await;
                let mut record = PluginRecord::new(
                    "existing-row".into(),
                    "Existing Row".into(),
                    PluginKind::Wasm,
                    PluginOrigin::Workspace,
                );
                record.status = status.clone();
                registry.register_plugin(record);
            }
            assert!(
                !manager.is_loaded().await,
                "{status:?}: the cache flag stays false — only a row exists"
            );

            let err = manager
                .set_tool_handler_registry(fresh_tool_handler_registry())
                .await
                .unwrap_err();
            assert!(
                matches!(err, ExtensionError::Runtime(_)),
                "{status:?}: got: {err:?}"
            );
            assert!(
                stored_tool_handler_registry(&manager).is_none(),
                "{status:?}"
            );
        }
    }

    /// A mounted scope is the same proof as a row: a real (empty)
    /// `EffectScope` in the actual mounted-scope map — the same write
    /// `lifecycle.rs` performs when a mount completes — refuses a first
    /// attachment even with the cache flag false.
    #[tokio::test]
    async fn tool_handler_registry_first_attachment_with_a_mounted_scope_is_refused() {
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        let (manager, _cfg) = isolated_manager(tmp.path()).await;
        manager
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                visibility::PluginInstanceKey::new(visibility::ScopeKey::Global, "mounted".into()),
                effects::EffectScope::new("mounted".to_string()),
            );
        assert!(!manager.is_loaded().await);

        let err = manager
            .set_tool_handler_registry(fresh_tool_handler_registry())
            .await
            .unwrap_err();
        assert!(matches!(err, ExtensionError::Runtime(_)), "got: {err:?}");
        assert!(stored_tool_handler_registry(&manager).is_none());
    }

    /// A real mounted WASM module is sufficient evidence even when no
    /// discovery cache, registry row or scope has been published yet.
    #[tokio::test]
    async fn tool_handler_registry_first_attachment_with_a_loaded_runtime_is_refused() {
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let tmp = tempfile::tempdir().unwrap();
        let (manager, _cfg) = isolated_manager(tmp.path()).await;
        let guest = tempfile::tempdir().unwrap();
        std::fs::write(guest.path().join("plugin.wasm"), loader::EMPTY_WASM_MODULE).unwrap();
        let mut manifest = manifest::PluginManifest::new(
            "c2r-loaded".to_string(),
            "C2R loaded runtime".to_string(),
            PluginKind::Wasm,
            PathBuf::from("plugin.wasm"),
        );
        manifest.root_dir = guest.path().to_path_buf();
        manager
            .plugin_loader
            .write()
            .await
            .load_plugin(&manifest)
            .expect("the real empty WASM module links");
        assert!(!manager.is_loaded().await);
        assert!(manager
            .get_plugin_registry()
            .await
            .list_plugins()
            .is_empty());
        assert!(manager.scopes.lock().unwrap().is_empty());
        assert_eq!(manager.plugin_loader.read().await.loaded_count(), 1);

        let err = manager
            .set_tool_handler_registry(fresh_tool_handler_registry())
            .await
            .unwrap_err();
        assert!(matches!(err, ExtensionError::Runtime(_)), "got: {err:?}");
        assert!(stored_tool_handler_registry(&manager).is_none());
        {
            let loader = manager.plugin_loader.read().await;
            assert_eq!(loader.loaded_count(), 1);
            assert!(loader.is_loaded("c2r-loaded"));
        }
        manager
            .plugin_loader
            .write()
            .await
            .unload_plugin("c2r-loaded")
            .unwrap();
        assert_eq!(manager.plugin_loader.read().await.loaded_count(), 0);
    }
}
