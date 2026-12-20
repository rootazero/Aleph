//! Tool Registry - Unified Tool Aggregation
//!
//! Aggregates tools from all sources (Native, MCP, Skills, Custom) into
//! a single queryable registry.

mod conflict;
pub mod health;
mod helpers;
mod query;
mod registration;
mod state;
mod types;

use crate::sync_primitives::{Arc, AsyncRwLock};
use std::collections::HashMap;

use crate::config::RoutingRuleConfig;
use crate::skill::SkillInfo;

use super::types::{ChannelType, UnifiedTool};
use conflict::ConflictResolver;
// Re-exports for external (integration test, gateway) consumers. The
// in-crate paths use these via fully-qualified names, hence the lint
// suppression.
#[allow(unused_imports)]
pub use health::{HealthReason, HealthSnapshot, ProbeResult, ToolHealthCache, ToolHealthProbe};
use query::ToolQuery;
use registration::{AllowedToolsMeaning, ToolRegistrar};
use state::ToolState;
pub use types::ResolvedCommand;
use types::ToolStorage;

// Re-export helpers for tests

/// Unified Tool Registry
///
/// Thread-safe registry that aggregates tools from all sources:
/// - Native capabilities (Search, Video)
/// - MCP servers (System Tools + External)
/// - Skills (Claude Agent Skills)
/// - Custom commands (user-defined rules)
///
/// # Thread Safety
///
/// Uses `Arc<RwLock<HashMap>>` for concurrent read access with
/// exclusive write access during refresh operations.
///
/// # Usage
///
/// ```rust,ignore
/// let registry = ToolCatalog::new();
///
/// // Register tools from various sources
/// registry.register_builtin_tools().await;
/// registry.register_skills(&skills).await;
/// registry.register_custom_commands(&rules).await;
///
/// // Query tools
/// let all = registry.list_all().await;
/// let tool = registry.resolve_command("/search").await;
/// ```
pub struct ToolCatalog {
    /// Registrar for tool registration
    registrar: ToolRegistrar,
    /// Conflict resolver for handling name conflicts
    conflict_resolver: ConflictResolver,
    /// Query handler for tool queries
    query: ToolQuery,
    /// State manager for tool state operations
    state: ToolState,
    /// Runtime health probe cache. Tools opt in via [`register_health_probe`].
    /// Consulted alongside `is_active` when emitting native tool schemas so
    /// the LLM never sees a tool whose dependencies are dead.
    health: Arc<ToolHealthCache>,
    command_config: std::sync::OnceLock<std::sync::Weak<AsyncRwLock<crate::Config>>>,
    command_mcp: std::sync::OnceLock<crate::mcp::McpManagerHandle>,
}

impl Default for ToolCatalog {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolCatalog {
    /// Create a new empty registry
    #[must_use]
    pub fn new() -> Self {
        Self::with_health(Arc::new(ToolHealthCache::new()))
    }

    /// Create a registry that shares an existing health cache.
    ///
    /// Boot needs this because the catalog is built *after* the
    /// `ExecutionEngine` has already been wrapped in an `Arc`, so the engine
    /// cannot be handed the catalog's own cache afterwards. Creating the cache
    /// first and giving the same handle to both is what lets the per-request
    /// tool service consult the probes this catalog registers — without it the
    /// gate is attached to a cache nobody writes to.
    #[must_use]
    pub fn with_health(health: Arc<ToolHealthCache>) -> Self {
        let tools: ToolStorage = Arc::new(AsyncRwLock::new(HashMap::new()));
        Self {
            registrar: ToolRegistrar::new(),
            conflict_resolver: ConflictResolver::new(Arc::clone(&tools)),
            query: ToolQuery::new(Arc::clone(&tools)),
            state: ToolState::new(tools),
            health,
            command_config: std::sync::OnceLock::new(),
            command_mcp: std::sync::OnceLock::new(),
        }
    }

    /// Shared handle to the runtime health cache.
    ///
    /// Used by callers that need to register a [`ToolHealthProbe`]
    /// (typically at boot, alongside the tool that owns the probe) or
    /// inspect cached probe results.
    #[must_use]
    pub fn health(&self) -> Arc<ToolHealthCache> {
        Arc::clone(&self.health)
    }

    /// Register a runtime health probe for the named tool.
    ///
    /// Tools opt in via this method; absent any registered probe a tool
    /// is treated as always healthy and continues to surface in the
    /// model's native tool list as before.
    pub fn register_health_probe(&self, name: impl Into<String>, probe: Arc<dyn ToolHealthProbe>) {
        self.health.register_probe(name, probe);
    }

    // =========================================================================
    // Registration Methods
    // =========================================================================

    /// Register builtin tools
    pub async fn register_builtin_tools(&self) {
        self.registrar
            .register_builtin_tools(&self.conflict_resolver)
            .await;
        self.health.invalidate_all();
    }

    /// Register SKILL rows (Flat Namespace Mode): each skill's `allowed-tools:`
    /// pre-grants (`AllowedToolsMeaning::PreGrants`) — Claude Code names are
    /// mapped, entries that grant nothing are dropped with a warn, and every
    /// skill registers. See `ToolRegistrar::register_skills`.
    pub async fn register_skills(&self, skills: &[SkillInfo]) {
        let refused = self
            .registrar
            .register_skills(
                skills,
                &self.conflict_resolver,
                &|_| false,
                AllowedToolsMeaning::PreGrants,
            )
            .await;
        debug_assert!(refused.is_empty(), "a skill is never refused: {refused:?}");
        self.health.invalidate_all();
    }

    /// Register plugin COMMAND rows: each command's `allowed-tools:` restricts
    /// its turn ([`AllowedToolsMeaning::Restricts`]), and a command naming a
    /// tool that does not exist is refused. `admit_unregistered` vouches for
    /// names that have no catalog row yet (the command's own plugin's declared
    /// MCP servers — see [`ToolRegistrar::register_skills`]).
    ///
    /// Returns the ids of the refused commands; a refused command gets no
    /// slash command.
    pub(crate) async fn register_plugin_commands(
        &self,
        commands: &[SkillInfo],
        admit_unregistered: &(dyn Fn(&str) -> bool + Send + Sync),
    ) -> Vec<String> {
        let rejected = self
            .registrar
            .register_skills(
                commands,
                &self.conflict_resolver,
                admit_unregistered,
                AllowedToolsMeaning::Restricts,
            )
            .await;
        self.health.invalidate_all();
        rejected
    }

    /// Register plugin tools from manifests (Flat Namespace Mode)
    pub async fn register_plugin_tools(&self, tools: &[(String, String, String)]) {
        self.registrar
            .register_plugin_tools(tools, &self.conflict_resolver)
            .await;
        self.health.invalidate_all();
    }

    /// Register custom commands from config rules
    pub async fn register_custom_commands(&self, rules: &[RoutingRuleConfig]) {
        self.registrar
            .register_custom_commands(rules, &self.conflict_resolver)
            .await;
        self.health.invalidate_all();
    }

    // =========================================================================
    // Conflict Resolution (Flat Namespace)
    // =========================================================================

    pub async fn check_conflict(&self, name: &str) -> Option<super::types::ConflictInfo> {
        self.conflict_resolver.check_conflict(name).await
    }

    /// Register a tool with automatic conflict resolution
    pub async fn register_with_conflict_resolution(&self, tool: UnifiedTool) -> String {
        let id = self
            .conflict_resolver
            .register_with_conflict_resolution(tool)
            .await;
        self.health.invalidate_all();
        id
    }

    // =========================================================================
    // State Management
    // =========================================================================

    /// Clear all registered tools
    pub async fn clear(&self) {
        self.state.clear().await;
        // Tool membership changed — invalidate the health cache so the
        // next `generate_smart_prompt` re-evaluates from a clean slate.
        self.health.invalidate_all();
    }

    /// Remove tools from a specific MCP server
    pub async fn remove_by_mcp_server(&self, server_name: &str) -> usize {
        let n = self.state.remove_by_mcp_server(server_name).await;
        if n > 0 {
            self.health.invalidate_all();
        }
        n
    }

    /// Remove one catalog entry by its resolved identity.
    pub async fn remove_by_id(&self, id: &str) -> bool {
        let removed = self.state.remove_by_id(id).await;
        if removed {
            self.health.invalidate_all();
        }
        removed
    }

    /// Remove the slash entries registered for the given skill ids.
    pub async fn unregister_skills(&self, skill_ids: &[String]) -> usize {
        let n = self.state.remove_skills(skill_ids).await;
        if n > 0 {
            self.health.invalidate_all();
        }
        n
    }

    /// Set the active flag on a registered tool by canonical name. Returns
    /// `true` if a tool was found and its value actually changed. Inactive
    /// tools are excluded from every list / `find_best_match` query path
    /// (the `.filter(|t| t.is_active)` chain in `query.rs`), enabling a
    /// future operator-pause workflow that hot-pauses a tool — including
    /// its descendants' routing — without un-registering it. The health
    /// cache is invalidated so any prompt cache that referenced the tool
    /// rebuilds without it.
    ///
    /// Matching is case-insensitive (mirrors `check_conflict`,
    /// `is_namespace`, `resolve_command`) so `set_active("Skill_Read", false)`
    /// and `set_active("skill_read", false)` both find the same tool.
    ///
    /// # No production caller ships today
    ///
    /// This method is **only mutated in tests** (round-8 commit `a350419d5`
    /// downgraded `is_active` from `pub` to `pub(crate)` and the only
    /// callers in `src/` are `#[cfg(test)]` paths). The doc above describes
    /// the *intended* operator workflow, not one an operator can perform
    /// from any surface — there is no slash command, UI handler, IPC, or
    /// admin endpoint that calls this. (occams-r9 tool_metadata C-NEW-2.)
    ///
    /// TODO(occams-r10+): wire `set_active` into either
    /// `builtin:tool_pause <name>` / `builtin:tool_resume <name>` slash
    /// commands or an admin gateway handler, with the operator-permission
    /// gate that the surrounding wire already enforces.
    pub async fn set_active(&self, name: &str, active: bool) -> bool {
        let changed = self.state.set_active(name, active).await;
        if changed {
            self.health.invalidate_all();
        }
        changed
    }

    // =========================================================================
    // Query Methods
    // =========================================================================

    /// List all active tools
    pub async fn list_all(&self) -> Vec<UnifiedTool> {
        self.query.list_all().await
    }

    /// List builtin tools only
    pub async fn list_builtin_tools(&self) -> Vec<UnifiedTool> {
        self.query.list_builtin_tools().await
    }

    /// List all tools for UI display (sorted by `sort_order`, then name)
    pub async fn list_all_for_ui(&self) -> Vec<UnifiedTool> {
        self.query.list_all_for_ui().await
    }

    /// Bind slash discovery and admission to the current Core configuration.
    pub fn bind_command_config(&self, config: &Arc<AsyncRwLock<crate::Config>>) {
        let result = self.command_config.set(Arc::downgrade(config));
        debug_assert!(result.is_ok(), "slash command configuration already bound");
    }

    pub(crate) fn bind_command_mcp(&self, manager: crate::mcp::McpManagerHandle) {
        let result = self.command_mcp.set(manager);
        debug_assert!(result.is_ok(), "MCP slash manager already bound");
    }

    pub(crate) fn command_mcp(&self) -> Option<&crate::mcp::McpManagerHandle> {
        self.command_mcp.get()
    }

    pub(crate) async fn mcp_command_enabled(&self, server: &str) -> bool {
        match self.command_config() {
            Some(config) => {
                let config = config.read().await;
                config.effective_mcp_provider_policy().enabled
                    && config.mcp.server_is_enabled(server)
            }
            None => true,
        }
    }

    fn configured_command(config: &crate::Config, tool: &UnifiedTool) -> bool {
        match &tool.source {
            super::ToolSource::Mcp { server } => {
                config.effective_mcp_provider_policy().enabled
                    && config.mcp.server_is_enabled(server)
            }
            _ => Self::builtin_enabled(config, &tool.id),
        }
    }

    fn builtin_enabled(config: &crate::Config, id: &str) -> bool {
        id.strip_prefix("builtin:").is_none_or(|name| {
            config.commands.builtin_is_enabled(id)
                && config
                    .execution
                    .collaboration_tool_enabled(name, None)
                    .unwrap_or(true)
        })
    }

    fn command_config(&self) -> Option<Arc<AsyncRwLock<crate::Config>>> {
        self.command_config.get()?.upgrade()
    }

    pub(crate) async fn command_is_enabled(&self, id: &str) -> bool {
        if !id.starts_with("builtin:") {
            return true;
        }
        match self.command_config() {
            Some(config) => Self::builtin_enabled(&*config.read().await, id),
            None => true,
        }
    }

    async fn enabled_commands(&self, mut tools: Vec<UnifiedTool>) -> Vec<UnifiedTool> {
        if let Some(config) = self.command_config() {
            let config = config.read().await;
            tools.retain(|tool| Self::configured_command(&config, tool));
        }
        tools
    }

    /// List active tools visible to a specific channel
    pub async fn list_for_channel(&self, channel: ChannelType) -> Vec<UnifiedTool> {
        self.enabled_commands(self.query.list_for_channel(channel).await)
            .await
    }

    /// Resolve a slash command input to a registered tool
    pub async fn resolve_command(&self, input: &str) -> Option<types::ResolvedCommand> {
        self.query.resolve_command(input).await
    }

    /// Suggest up to `max` command names closest to an unknown `needle` for
    /// "did you mean?" replies (scores canonical names + aliases).
    pub async fn suggest_commands(&self, needle: &str, max: usize) -> Vec<String> {
        let config = self.command_config();
        let commands = match &config {
            Some(config) => Some(config.read().await),
            None => None,
        };
        self.query
            .suggest_commands(needle, max, |tool| {
                commands
                    .as_ref()
                    .is_none_or(|config| Self::configured_command(config, tool))
            })
            .await
    }

    /// Check if a name is a namespace (has active tools with that prefix)
    pub async fn is_namespace(&self, name: &str) -> bool {
        self.query.is_namespace(name).await
    }

    /// List direct children of a namespace
    pub async fn list_namespace_children(&self, namespace: &str) -> Vec<UnifiedTool> {
        self.query.list_namespace_children(namespace).await
    }

    /// List root-level commands for UI (Flat Namespace Mode)
    pub async fn list_root_commands(&self) -> Vec<UnifiedTool> {
        self.enabled_commands(self.query.list_root_commands().await)
            .await
    }

    /// List tools by MCP server name
    pub async fn list_by_mcp_server(&self, server: &str) -> Vec<UnifiedTool> {
        self.query.list_by_mcp_server(server).await
    }

    /// Fuzzy search tools by name or description
    pub async fn search(&self, query: &str) -> Vec<UnifiedTool> {
        self.query.search(query).await
    }

    /// Get total tool count
    pub async fn count(&self) -> usize {
        self.query.count().await
    }

    /// Get active tool count
    pub async fn active_count(&self) -> usize {
        self.query.active_count().await
    }
}

#[cfg(test)]
mod tests;
