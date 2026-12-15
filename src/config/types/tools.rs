//! Tools configuration types
//!
//! Contains tool and MCP configuration:
//! - `ToolsConfig`: Legacy system tools configuration
//! - `McpConfig`: MCP server configuration
//! - `McpExternalServerConfig`: External MCP server settings
//! - `UnifiedToolsConfig`: New unified tools configuration
//! - `NativeToolsConfig`: Native tool settings container
//! - Individual tool configs (Fs, Git, Shell, `SystemInfo`, etc.)
//! - `McpServerConfig`: Unified MCP server settings
//! - `ToolServiceConfig`: Phase 2 `ToolService` runtime tunables (timeouts)

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::search::default_true;

// =============================================================================
// ToolServiceConfig (Phase 2)
// =============================================================================

/// Runtime configuration for the Phase 2 `ToolService` decorator chain.
///
/// Drives the `TimeoutLayer` default timeout, per-tool overrides, and the
/// Act-phase parallel-dispatch concurrency cap. Future tunables (rate caps)
/// will live here too.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ToolServiceConfig {
    /// Default timeout applied to every tool invocation (seconds).
    #[serde(
        default = "default_tool_service_timeout_seconds",
        deserialize_with = "reject_configured_tool_service_timeout"
    )]
    pub default_timeout_seconds: u64,

    /// Per-tool overrides are reserved until the ToolService runtime consumes
    /// them; configured overrides are rejected at the config boundary.
    #[serde(default, deserialize_with = "reject_configured_tool_overrides")]
    pub per_tool_seconds: HashMap<String, u64>,

    /// Max number of concurrent-safe tool calls the harness Act phase
    /// dispatches at once within a single batch. `0` or `1` disables the
    /// parallel fast path (every batch runs serially); `>= 2` enables it.
    /// Unsafe tools (write/exec/send) always serialize regardless. Default
    /// `8` mirrors the production gateway's prior hardcoded value.
    #[serde(default = "default_parallel_tool_concurrency")]
    pub parallel_tool_concurrency: usize,
}

pub const fn default_tool_service_timeout_seconds() -> u64 {
    60
}

fn reject_configured_tool_service_timeout<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = u64::deserialize(deserializer)?;
    if value != default_tool_service_timeout_seconds() {
        return Err(serde::de::Error::custom(
            "tool_service.default_timeout_seconds is not supported until ToolService consumes it",
        ));
    }
    Ok(value)
}

fn reject_configured_tool_overrides<'de, D>(
    deserializer: D,
) -> Result<HashMap<String, u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = HashMap::<String, u64>::deserialize(deserializer)?;
    if !value.is_empty() {
        return Err(serde::de::Error::custom(
            "tool_service.per_tool_seconds is not supported until ToolService consumes it",
        ));
    }
    Ok(value)
}

pub const fn default_parallel_tool_concurrency() -> usize {
    8
}

impl Default for ToolServiceConfig {
    fn default() -> Self {
        Self {
            default_timeout_seconds: default_tool_service_timeout_seconds(),
            per_tool_seconds: HashMap::new(),
            parallel_tool_concurrency: default_parallel_tool_concurrency(),
        }
    }
}

impl ToolServiceConfig {
    /// Resolve the Act-phase parallel-dispatch cap as the harness's
    /// `Option<usize>` knob: `Some(n)` enables the fast path with concurrency
    /// `n`; the harness itself treats `Some(0..=1)` as disabled.
    pub const fn parallel_tool_concurrency_opt(&self) -> Option<usize> {
        Some(self.parallel_tool_concurrency)
    }
}

// =============================================================================
// ToolsConfig (Legacy)
// =============================================================================

/// Configuration for System Tools (Tier 1: native Rust tools)
///
/// System Tools are always available and run as native Rust code.
/// They provide file system, git, shell, and system info capabilities.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ToolsConfig {
    /// Enable filesystem service
    #[serde(default = "default_true")]
    pub fs_enabled: bool,

    /// Allowed filesystem roots (paths the fs service can access)
    #[serde(default)]
    pub allowed_roots: Vec<String>,

    /// Enable git service
    #[serde(default = "default_true")]
    pub git_enabled: bool,

    /// Allowed git repositories (paths the git service can access)
    #[serde(default)]
    pub allowed_repos: Vec<String>,

    /// Enable shell service
    #[serde(default)]
    pub shell_enabled: bool,

    /// Allowed shell commands (whitelist for security)
    #[serde(default)]
    pub allowed_commands: Vec<String>,

    /// Shell command timeout in seconds
    #[serde(default = "default_shell_timeout")]
    pub shell_timeout_seconds: u64,

    /// Enable system info service
    #[serde(default = "default_true")]
    pub system_info_enabled: bool,

    /// Tools kept at FULL schema in every request. Every other tool has its
    /// `input_schema` collapsed to an open placeholder (name + description stay
    /// visible); the model calls `get_tool_schema("<name>")` to load full
    /// parameters on demand. `["*"]` or empty = disable collapsing (all tools
    /// full — byte-identical to pre-feature behavior).
    #[serde(default = "default_core_tools")]
    pub core: Vec<String>,

    /// When true, non-core tools also have their description truncated to the
    /// first sentence (extra token savings at some discoverability cost).
    #[serde(default)]
    pub truncate_tool_descriptions: bool,

    /// When true, tools from connected MCP servers are DEFERRED: dropped from
    /// the model's initial tool list and discoverable only via the
    /// `tool_search` meta-tool (which returns matches with their schemas).
    /// Default false = byte-identical tool surface (escape hatch). Independent
    /// of `core` / schema collapsing; a deferred tool is neither listed nor
    /// collapsed until `tool_search` surfaces it.
    #[serde(default)]
    pub defer_mcp_tools: bool,
}

pub const fn default_shell_timeout() -> u64 {
    30
}

/// Default "kept full" tool set — daily single-chat essentials plus the
/// on-demand schema loader. Non-core tools are schema-collapsed. See
/// `ProgressiveDisclosureRewriter`.
///
/// INVARIANT — do not drop `subagent` or `get_tool_schema` from this set.
/// They are the only two tools *in this list* that appear in a request's live
/// tool surface yet are ABSENT from the `get_tool_schema` schema snapshot:
/// `subagent` is attached out-of-band via
/// `ScopedToolService::with_subagent_tool`, and `get_tool_schema` is
/// registered into the loop registry AFTER the snapshot is captured (see
/// `run_loop/inner.rs`). If either were collapsed, the model would be told to
/// call `get_tool_schema(<it>)`, which would miss and mislead on a headline
/// capability. Keeping them core means they are never collapsed, which is
/// what closes the "collapsed-but-unsnapshotted" bug class. Guarded by
/// `snapshot_exempt_tools_must_stay_core`. `tool_search` is the third member
/// of that class (registered after the snapshot, only when a deferred tier
/// exists) — it cannot live in this static list, so `run_loop/inner.rs` adds
/// it to the request's effective core set at registration time instead.
///
/// `session_set_mode` is core for the same R8 one-step reason: every mode's
/// prompt line points at it, and its schema is a single string field.
pub fn default_core_tools() -> Vec<String> {
    [
        "ask_user",
        "subagent",
        "bash",
        "code_exec",
        "code_check",
        "file_read",
        // Repository-aware search. Core in every mode, including chat, where
        // `bash` is core-subtracted: the cheap tool must be the resident one.
        "grep",
        "find",
        "file_write",
        "file_edit",
        "file_ops",
        "search",
        "web_fetch",
        "memory_search",
        "remember",
        "skill_read",
        "skill_list",
        "scratchpad",
        "note_manage",
        "system",
        "get_tool_schema",
        "session_set_mode",
        // MCP native discovery+read mechanism — all four kept core (never
        // schema-collapsed) so discovery and read are each one step, mirroring
        // `skill_list`+`skill_read` above. There is deliberately NO
        // `<available MCP resources>` prompt index: the eager index layer was
        // removed 2026-07-17 because its single-`server:`-prefix ids did not
        // round-trip the two-strip read path. The model instead discovers
        // resources/prompts on demand via `mcp_list_resources`/`mcp_list_prompts`,
        // which return verbatim, round-trip-safe ids to feed straight into
        // `mcp_read_resource`/`mcp_get_prompt`. Keeping the *listing* half core
        // matters most — post-index-removal it is the only way to learn which
        // URIs/prompt-names exist, so collapsing it behind a `get_tool_schema`
        // round-trip is exactly the friction that pushes the model toward
        // `cat`-ing `file://` paths. No-op when no MCP server is connected.
        "mcp_read_resource",
        "mcp_get_prompt",
        "mcp_list_resources",
        "mcp_list_prompts",
        // Resource *templates* discovery (parameterized URIs). Kept core for
        // the same reason as `mcp_list_resources`: for a server exposing only
        // templates it is the sole way to learn what can be read.
        "mcp_list_resource_templates",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect()
}

impl Default for ToolsConfig {
    fn default() -> Self {
        Self {
            fs_enabled: true,
            allowed_roots: Vec::new(), // Empty means current directory only
            git_enabled: true,
            allowed_repos: Vec::new(), // Empty means current directory only
            shell_enabled: false,      // Disabled by default for security
            allowed_commands: vec![
                "ls".to_string(),
                "cat".to_string(),
                "echo".to_string(),
                "pwd".to_string(),
            ],
            shell_timeout_seconds: default_shell_timeout(),
            system_info_enabled: true,
            core: default_core_tools(),
            truncate_tool_descriptions: false,
            defer_mcp_tools: false,
        }
    }
}

// =============================================================================
// McpConfig
// =============================================================================

/// MCP (Model Context Protocol) configuration
///
/// Controls external MCP server connections (Tier 2 Extensions)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct McpConfig {
    /// Enable MCP capability
    #[serde(default = "default_mcp_enabled")]
    pub enabled: bool,

    /// Durable admission overrides keyed by the exact MCP server ID.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub server_enabled: std::collections::BTreeMap<String, bool>,
    /// External servers configuration
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_servers: Vec<McpExternalServerConfig>,
}

impl McpConfig {
    pub fn server_is_enabled(&self, server_id: &str) -> bool {
        self.enabled && self.server_enabled.get(server_id) != Some(&false)
    }
}

pub const fn default_mcp_enabled() -> bool {
    true
}

pub const fn default_mcp_timeout() -> u64 {
    30
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            enabled: default_mcp_enabled(),
            server_enabled: Default::default(),
            external_servers: Vec::new(),
        }
    }
}

// =============================================================================
// McpExternalServerConfig
// =============================================================================

/// Configuration for external MCP servers
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct McpExternalServerConfig {
    /// Server name (unique identifier)
    pub name: String,

    /// Command to execute
    pub command: String,

    /// Command arguments
    #[serde(default)]
    pub args: Vec<String>,

    /// Environment variables
    #[serde(default)]
    pub env: HashMap<String, String>,

    /// Working directory
    #[serde(default)]
    pub cwd: Option<String>,

    /// Required runtime (node, python, bun, deno)
    #[serde(default)]
    pub requires_runtime: Option<String>,

    /// Request timeout in seconds
    #[serde(default = "default_mcp_timeout")]
    pub timeout_seconds: u64,
}

// =============================================================================
// UnifiedToolsConfig
// =============================================================================

/// Unified tools configuration (combines System Tools + MCP External Servers)
///
/// New TOML format:
/// ```toml
/// [unified_tools]
/// enabled = true
///
/// [unified_tools.native.fs]
/// enabled = true
/// allowed_roots = ["~", "/tmp"]
///
/// [unified_tools.native.git]
/// enabled = true
/// allowed_repos = ["~/projects"]
///
/// [unified_tools.native.shell]
/// enabled = false
/// timeout_seconds = 30
/// allowed_commands = ["ls", "cat"]
///
/// [unified_tools.native.system_info]
/// enabled = true
///
/// [unified_tools.mcp.github]
/// command = "node"
/// args = ["~/.mcp/github/index.js"]
/// requires_runtime = "node"
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UnifiedToolsConfig {
    /// Master switch for all tools (both native and MCP)
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// Native system tools configuration
    #[serde(default)]
    pub native: NativeToolsConfig,

    /// MCP external servers configuration (keyed by server name)
    #[serde(default)]
    pub mcp: HashMap<String, McpServerConfig>,
}

impl Default for UnifiedToolsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            native: NativeToolsConfig::default(),
            mcp: HashMap::new(),
        }
    }
}

impl UnifiedToolsConfig {
    /// Create from legacy `ToolsConfig` and `McpConfig` (migration helper)
    pub fn from_legacy(tools: &ToolsConfig, mcp: &McpConfig) -> Self {
        let mut unified = Self {
            enabled: mcp.enabled,
            native: NativeToolsConfig {
                fs: Some(FsToolConfig {
                    enabled: tools.fs_enabled,
                    allowed_roots: tools.allowed_roots.clone(),
                }),
                git: Some(GitToolConfig {
                    enabled: tools.git_enabled,
                    allowed_repos: tools.allowed_repos.clone(),
                }),
                shell: Some(ShellToolConfig {
                    enabled: tools.shell_enabled,
                    timeout_seconds: tools.shell_timeout_seconds,
                    allowed_commands: tools.allowed_commands.clone(),
                }),
                system_info: Some(SystemInfoToolConfig {
                    enabled: tools.system_info_enabled,
                }),
                // New tools use defaults (not in legacy config)
                clipboard: None,
                screen_capture: None,
            },
            mcp: HashMap::new(),
        };

        // Convert external servers to new format
        for server in &mcp.external_servers {
            unified.mcp.insert(
                server.name.clone(),
                McpServerConfig {
                    command: server.command.clone(),
                    args: server.args.clone(),
                    env: server.env.clone(),
                    cwd: server.cwd.clone(),
                    requires_runtime: server.requires_runtime.clone(),
                    timeout_seconds: server.timeout_seconds,
                    enabled: true,
                },
            );
        }

        unified
    }

    /// Check if filesystem service is enabled.
    ///
    /// `pub(crate)` — no production caller; the master-and-per-tool gate is
    /// read by sibling `config` modules via the `native.fs` field directly.
    #[allow(dead_code)] // lib build doesn't compile `#[cfg(test)]`; the in-module test exercises this
    pub(crate) fn is_fs_enabled(&self) -> bool {
        self.enabled && self.native.fs.as_ref().is_none_or(|c| c.enabled)
    }

    /// Check if git service is enabled.
    ///
    /// `pub(crate)` — same rationale as [`is_fs_enabled`](Self::is_fs_enabled).
    #[allow(dead_code)] // lib build doesn't compile `#[cfg(test)]`; the in-module test exercises this
    pub(crate) fn is_git_enabled(&self) -> bool {
        self.enabled && self.native.git.as_ref().is_none_or(|c| c.enabled)
    }

    /// Check if shell service is enabled.
    ///
    /// `pub(crate)` — no production caller; native shell gating is read via
    /// `native.shell` directly. Note the inverted default: an unset shell
    /// tool is *not* "enabled" (security-default), unlike the rest of the
    /// `is_none_or` family.
    #[allow(dead_code)] // lib build doesn't compile `#[cfg(test)]`; the in-module test exercises this
    pub(crate) fn is_shell_enabled(&self) -> bool {
        self.enabled && self.native.shell.as_ref().is_some_and(|c| c.enabled)
    }

    /// Check if system info service is enabled.
    ///
    /// `pub(crate)` — no production caller; native system_info gating is read
    /// via `native.system_info` directly.
    #[allow(dead_code)] // lib build doesn't compile `#[cfg(test)]`; the in-module test exercises this
    pub(crate) fn is_system_info_enabled(&self) -> bool {
        self.enabled && self.native.system_info.as_ref().is_none_or(|c| c.enabled)
    }

    /// Check if clipboard service is enabled
    pub fn is_clipboard_enabled(&self) -> bool {
        self.enabled && self.native.clipboard.as_ref().is_none_or(|c| c.enabled)
    }
}

// =============================================================================
// NativeToolsConfig
// =============================================================================

/// Configuration for native system tools (Tier 1)
#[derive(Debug, Clone, Serialize, Deserialize, Default, JsonSchema)]
pub struct NativeToolsConfig {
    /// Filesystem service configuration
    #[serde(default)]
    pub fs: Option<FsToolConfig>,

    /// Git service configuration
    #[serde(default)]
    pub git: Option<GitToolConfig>,

    /// Shell service configuration
    #[serde(default)]
    pub shell: Option<ShellToolConfig>,

    /// System info service configuration
    #[serde(default)]
    pub system_info: Option<SystemInfoToolConfig>,

    /// Clipboard read service configuration
    #[serde(default)]
    pub clipboard: Option<ClipboardToolConfig>,

    /// Screen capture service configuration
    #[serde(default)]
    pub screen_capture: Option<ScreenCaptureToolConfig>,
}

// =============================================================================
// Individual Tool Configs
// =============================================================================

/// Filesystem tool configuration
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FsToolConfig {
    /// Enable filesystem service
    #[serde(
        default = "default_true",
        deserialize_with = "reject_disabled_native_tool"
    )]
    pub enabled: bool,

    /// Allowed filesystem roots are rejected until the native filesystem
    /// executor consumes them.
    #[serde(default, deserialize_with = "reject_nonempty_paths")]
    pub allowed_roots: Vec<String>,
}

impl Default for FsToolConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allowed_roots: Vec::new(),
        }
    }
}

/// Git tool configuration
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GitToolConfig {
    /// Enable git service
    #[serde(
        default = "default_true",
        deserialize_with = "reject_disabled_native_tool"
    )]
    pub enabled: bool,

    /// Allowed git repositories are rejected until the native git executor
    /// consumes them.
    #[serde(default, deserialize_with = "reject_nonempty_paths")]
    pub allowed_repos: Vec<String>,
}

impl Default for GitToolConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allowed_repos: Vec::new(),
        }
    }
}

/// Shell tool configuration
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ShellToolConfig {
    /// Enable shell service (disabled by default for security)
    #[serde(default, deserialize_with = "reject_enabled_shell")]
    pub enabled: bool,

    /// Shell command timeout in seconds
    #[serde(default = "default_shell_timeout")]
    pub timeout_seconds: u64,

    /// Shell command allow-lists are rejected until the native shell executor
    /// consumes them.
    #[serde(
        default = "default_shell_commands",
        deserialize_with = "reject_custom_shell_commands"
    )]
    pub allowed_commands: Vec<String>,
}

fn reject_disabled_native_tool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = bool::deserialize(deserializer)?;
    if !value {
        return Err(serde::de::Error::custom(
            "native tool enable switches are not supported until the native registry consumes them",
        ));
    }
    Ok(value)
}

fn reject_enabled_shell<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = bool::deserialize(deserializer)?;
    if value {
        return Err(serde::de::Error::custom(
            "native shell enable switch is not supported until the native registry consumes it",
        ));
    }
    Ok(value)
}

fn reject_nonempty_paths<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Vec::<String>::deserialize(deserializer)?;
    if !value.is_empty() {
        return Err(serde::de::Error::custom(
            "native path allow-lists are not supported until the native executor consumes them",
        ));
    }
    Ok(value)
}

fn reject_custom_shell_commands<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Vec::<String>::deserialize(deserializer)?;
    if value != default_shell_commands() {
        return Err(serde::de::Error::custom(
            "native shell command allow-lists are not supported until the native executor consumes them",
        ));
    }
    Ok(value)
}

pub fn default_shell_commands() -> Vec<String> {
    vec![
        "ls".to_string(),
        "cat".to_string(),
        "echo".to_string(),
        "pwd".to_string(),
    ]
}

impl Default for ShellToolConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            timeout_seconds: default_shell_timeout(),
            allowed_commands: default_shell_commands(),
        }
    }
}

/// System info tool configuration
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SystemInfoToolConfig {
    /// Enable system info service
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for SystemInfoToolConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Clipboard tool configuration
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ClipboardToolConfig {
    /// Enable clipboard read service
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for ClipboardToolConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Screen capture tool configuration
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ScreenCaptureToolConfig {
    /// Enable screen capture service
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// Maximum image dimension (width or height)
    #[serde(default = "default_max_dimension")]
    pub max_dimension: u32,

    /// JPEG quality for captured images (0-100)
    #[serde(default = "default_jpeg_quality")]
    pub jpeg_quality: u8,
}

pub const fn default_max_dimension() -> u32 {
    1920
}

pub const fn default_jpeg_quality() -> u8 {
    85
}

impl Default for ScreenCaptureToolConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_dimension: default_max_dimension(),
            jpeg_quality: default_jpeg_quality(),
        }
    }
}

// =============================================================================
// McpServerConfig
// =============================================================================

/// MCP external server configuration (unified format)
///
/// This is similar to `McpExternalServerConfig` but with a cleaner structure
/// where the server name is the TOML table key instead of a field.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct McpServerConfig {
    /// Command to execute
    pub command: String,

    /// Command arguments
    #[serde(default)]
    pub args: Vec<String>,

    /// Environment variables
    #[serde(default)]
    pub env: HashMap<String, String>,

    /// Working directory the spawned stdio server process starts in. `None`
    /// inherits the daemon's own cwd; a path that is not an existing directory
    /// is refused when the server starts rather than silently ignored.
    #[serde(default)]
    pub cwd: Option<String>,

    /// Required runtime (node, python, bun, deno)
    #[serde(default)]
    pub requires_runtime: Option<String>,

    /// Request timeout in seconds
    #[serde(default = "default_mcp_timeout")]
    pub timeout_seconds: u64,

    /// Enable this server (allows disabling without removing config)
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[cfg(test)]
mod core_tools_tests {
    use super::*;

    #[test]
    fn defer_mcp_tools_defaults_off() {
        let cfg = ToolsConfig::default();
        assert!(
            !cfg.defer_mcp_tools,
            "deferred tier must default OFF (escape-hatch)"
        );
    }

    #[test]
    fn defer_mcp_tools_deserializes() {
        let cfg: ToolsConfig = toml::from_str("defer_mcp_tools = true").unwrap();
        assert!(cfg.defer_mcp_tools);
    }

    #[test]
    fn default_core_contains_essentials() {
        let c = ToolsConfig::default();
        assert!(c.core.iter().any(|t| t == "bash"));
        assert!(c.core.iter().any(|t| t == "get_tool_schema"));
        assert!(c.core.iter().any(|t| t == "subagent"));
        assert!(c.core.iter().any(|t| t == "mcp_read_resource"));
        assert!(c.core.iter().any(|t| t == "mcp_get_prompt"));
        // Discovery half kept core too — symmetric with skill_list/skill_read
        // (post index-removal, listing is the only way to learn MCP URIs/prompts).
        assert!(c.core.iter().any(|t| t == "mcp_list_resources"));
        assert!(c.core.iter().any(|t| t == "mcp_list_prompts"));
        assert!(c.core.iter().any(|t| t == "mcp_list_resource_templates"));
        // R8 one-step mode switch — every mode prompt line points at it.
        assert!(c.core.iter().any(|t| t == "session_set_mode"));
        // Repository-aware search. Core because a search tool the model must
        // round-trip through `get_tool_schema` to call is exactly the friction
        // that sends it back to `bash` and a `grep -r` — the defect the pair
        // was added to close.
        assert!(c.core.iter().any(|t| t == "grep"));
        assert!(c.core.iter().any(|t| t == "find"));
        assert_eq!(c.core.len(), 27);
        assert!(!c.truncate_tool_descriptions);
    }

    /// Regression guard for the progressive-disclosure snapshot invariant.
    ///
    /// `subagent` and `get_tool_schema` are the only tools that appear in a
    /// request's live tool surface yet are absent from the `get_tool_schema`
    /// schema snapshot (subagent is attached out-of-band; get_tool_schema is
    /// registered after the snapshot is taken — see `run_loop/inner.rs`). If
    /// either is dropped from `core` it gets collapsed, and calling
    /// `get_tool_schema(<it>)` then misses — a misleading failure on a headline
    /// capability. This test pins them to `core` so a future edit to the list
    /// cannot silently reopen that bug. See `default_core_tools`.
    #[test]
    fn snapshot_exempt_tools_must_stay_core() {
        let core = default_core_tools();
        assert!(
            core.iter().any(|t| t == "subagent"),
            "subagent must stay core: it is attached out-of-band and absent from \
             the get_tool_schema snapshot, so collapsing it makes get_tool_schema miss"
        );
        assert!(
            core.iter().any(|t| t == "get_tool_schema"),
            "get_tool_schema must stay core: it is registered after the snapshot is \
             taken, so it cannot resolve its own collapsed schema"
        );
    }

    #[test]
    fn mode_research_contributions_are_not_global_defaults() {
        use crate::config::types::policies::SessionMode;
        let core = default_core_tools();
        for mode in SessionMode::ALL {
            assert_eq!(
                mode.effective_core_tools(&core)
                    .iter()
                    .any(|tool| tool == "research_contribute"),
                mode == SessionMode::Research,
            );
        }
    }

    #[test]
    fn core_roundtrips_and_supports_wildcard_sentinel() {
        let toml = r#"core = ["*"]
truncate_tool_descriptions = true"#;
        let c: ToolsConfig = toml::from_str(toml).unwrap();
        assert_eq!(c.core, vec!["*".to_string()]);
        assert!(c.truncate_tool_descriptions);
    }
}
