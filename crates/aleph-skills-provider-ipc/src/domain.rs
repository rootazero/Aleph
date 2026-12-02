//! Skill domain types for the Aleph skill system.
//!
//! Defines identity types (`SkillId`, `PluginId`), provenance (`SkillSource`),
//! value objects (eligibility, install, invocation specs), and the
//! `SkillManifest` aggregate root.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

// ---------------------------------------------------------------------------
// SkillId
// ---------------------------------------------------------------------------

/// Unique identifier for a skill, following the convention `plugin:skill_name`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SkillId(String);

impl SkillId {
    /// Create a new `SkillId` from any string-like value.
    ///
    /// The `plugin:skill_name` convention is intentionally not enforced
    /// (tests and ad-hoc skills use bare names), but an empty id can never
    /// be meaningful — it would silently become an empty registry key.
    ///
    /// The non-empty invariant is enforced at external input boundaries
    /// (SKILL.md manifest parsing, JSON-RPC parameter validation); the
    /// `debug_assert!` below is only a development-time aid. The
    /// `From<&str>` / `From<String>` / `Deserialize` paths intentionally
    /// skip validation because they trust already-validated sources.
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        debug_assert!(!id.is_empty(), "SkillId must not be empty");
        // Defence-in-depth: reject whitespace and control characters. The
        // strict-charset transform (alphanumerics + '.' + '_' only) lives
        // at the manifest parser boundary; `SkillId::new` itself stays
        // permissive because the wider codebase uses `:` for plugin IDs
        // (e.g. `plugin:command`) and `-` for slugified display names, and
        // changing those would break the entire plugin-id convention. The
        // path-safety check that originally motivated this debug_assert
        // lives in `parse_skill_content`, where ids are canonicalised
        // before any path operation.
        debug_assert!(
            !id.chars().any(|c| c.is_whitespace() || c.is_control()),
            "SkillId must not contain whitespace or control characters; got {:?}",
            id
        );
        Self(id)
    }

    /// Return the underlying string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SkillId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<&str> for SkillId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for SkillId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

// ---------------------------------------------------------------------------
// PluginId
// ---------------------------------------------------------------------------

/// Unique identifier for a plugin that can provide skills.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PluginId(String);

impl PluginId {
    /// Create a new `PluginId`.
    ///
    /// As with `SkillId`, an empty id can never be meaningful — it would
    /// silently become an empty registry key. The non-empty invariant is
    /// enforced at external input boundaries; `debug_assert!` is only a
    /// development-time aid, and the `From` / `Deserialize` paths
    /// intentionally skip validation (they trust already-validated sources).
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        debug_assert!(!id.is_empty(), "PluginId must not be empty");
        // Defence-in-depth, mirroring `SkillId::new`: whitespace and
        // control characters can never be part of a meaningful plugin id
        // and would only ever reach a registry key or a log line. The real
        // guard lives at the input boundary (plugin id sanitisation), so
        // this stays a development-time aid — the same policy the domain
        // applies to every other id.
        debug_assert!(
            !id.chars().any(|c| c.is_whitespace() || c.is_control()),
            "PluginId must not contain whitespace or control characters; got {:?}",
            id
        );
        Self(id)
    }

    /// Return the underlying string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<&str> for PluginId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for PluginId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

// ---------------------------------------------------------------------------
// SkillSource
// ---------------------------------------------------------------------------

/// Where a skill originates from. Determines override priority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum SkillSource {
    /// Shipped with the binary.
    Bundled,
    /// Installed in the global `~/.aleph/skills/` directory.
    Global,
    /// Defined in a workspace `.aleph/skills/` directory.
    Workspace,
    /// Provided by a plugin.
    Plugin(PluginId),
    /// A compatibility root shared with another agent tool (`~/.claude` or
    /// `~/.agents`, user- or project-level). Same override priority as
    /// [`SkillSource::Bundled`] — the distinction exists so the model and the
    /// Panel can see WHERE a compat skill came from instead of the old lie
    /// that every non-Aleph skill was "bundled".
    Compat(CompatRoot),
}

/// Which compatibility root a [`SkillSource::Compat`] skill came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatRoot {
    /// `.claude/skills` (user- or project-level) — Claude Code compatibility.
    Claude,
    /// `.agents/skills` (user- or project-level) — the shared cross-tool
    /// convention.
    Agents,
}

impl SkillSource {
    /// One word for where these instructions came from, for the reader that
    /// is about to follow them.
    ///
    /// A skill body is not fenced as untrusted content, and correctly so — a
    /// skill *is* instructions, and fencing it would defeat the mechanism.
    /// What was missing is the other half: the model reads the body with no
    /// way to tell "shipped with Aleph" from "appeared in the skills
    /// directory" from "arrived with the repository I just cloned". The
    /// provenance was computed all along (`skill::guess_source`) and used only
    /// to rank overrides.
    ///
    /// This is deliberately a fact and not advice. Aleph does not gate skill
    /// loading the way it gates plugin loading: a plugin registers executable
    /// capability with no per-call decision (hooks fire, MCP servers spawn,
    /// WASM loads), while everything a skill can cause re-enters through the
    /// tool permission layer. The asymmetry that was real is this one — the
    /// reader could not see where the words came from. Telling it what to
    /// conclude would be teaching a strong model how to think (R9); telling it
    /// where the words came from is a runtime fact it cannot derive.
    ///
    /// The match is exhaustive on purpose: a new variant must answer this
    /// question at compile time rather than inherit someone else's label.
    #[must_use]
    pub fn provenance(&self) -> String {
        self.to_string()
    }

    /// Priority for override resolution. Higher value wins.
    ///
    /// Bundled=1, Compat=1 < Global=2 < Plugin=3 < Workspace=4.
    /// Compat ties with Bundled on purpose (both are lowest-trust external
    /// words); a same-id Compat-vs-Compat clash is decided by scan order
    /// (`.agents` before `.claude`), not here.
    #[must_use]
    pub const fn priority(&self) -> u8 {
        match self {
            Self::Bundled | Self::Compat(_) => 1,
            Self::Global => 2,
            Self::Plugin(_) => 3,
            Self::Workspace => 4,
        }
    }
}

impl fmt::Display for SkillSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bundled => f.write_str("bundled"),
            Self::Global => f.write_str("user"),
            Self::Workspace => f.write_str("workspace"),
            Self::Plugin(id) => write!(f, "plugin:{}", id.as_str()),
            Self::Compat(CompatRoot::Claude) => f.write_str("claude"),
            Self::Compat(CompatRoot::Agents) => f.write_str("agents"),
        }
    }
}

// ---------------------------------------------------------------------------
// Os
// ---------------------------------------------------------------------------

/// Operating system discriminator for platform-specific skills.
///
/// Deserialization accepts the same aliases as [`Os::from_str`] (`macos` for
/// `darwin`, `win` for `windows`) **case-insensitively**, so that a hand-
/// authored `EligibilitySpec` / `InstallSpec` deserialized directly via serde
/// behaves identically to the markdown-manifest path, which parses OS strings
/// through `FromStr`. `MACOS` / `Win` / `DARWIN` all deserialize to the same
/// variant as their lowercase form. Serialization always emits the canonical
/// lowercase name (`darwin` / `linux` / `windows`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Darwin,
    Linux,
    Windows,
}

// `fmt::Display` for `Os` was removed 2026-08-27: zero callers outside the
// domain module (the serde rename already covers `to_string` via
// `serde_json::to_value(&Os::Darwin) == "darwin"`). Keeping a `Display` impl
// here is the kind of orphan API surface the recent trait/impl cleanup
// passes have been removing. Callers that need the canonical lowercase
// string use `Os::as_str`.

impl Os {
    /// Canonical lowercase name matching the serde rename rule.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Darwin => "darwin",
            Self::Linux => "linux",
            Self::Windows => "windows",
        }
    }
}

impl<'de> Deserialize<'de> for Os {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = std::borrow::Cow::<'de, str>::deserialize(deserializer)?;
        // Reuse the FromStr impl so serde and FromStr can never drift. The
        // serde `#[serde(alias)]` attribute is case-sensitive (e.g. it would
        // accept `macos` but reject `MACOS`); FromStr is case-insensitive.
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Error returned when parsing an unknown OS string.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown OS: {0}")]
pub struct ParseOsError(String);

impl FromStr for Os {
    type Err = ParseOsError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.eq_ignore_ascii_case("darwin") || s.eq_ignore_ascii_case("macos") {
            Ok(Self::Darwin)
        } else if s.eq_ignore_ascii_case("linux") {
            Ok(Self::Linux)
        } else if s.eq_ignore_ascii_case("windows") || s.eq_ignore_ascii_case("win") {
            Ok(Self::Windows)
        } else {
            Err(ParseOsError(s.to_string()))
        }
    }
}

// ---------------------------------------------------------------------------
// PromptScope
// ---------------------------------------------------------------------------

/// Controls how a skill's prompt content is injected.
///
/// Deserialization accepts the same vocabulary — and the same
/// case-insensitivity — as [`PromptScope::from_str`], so that the config
/// path (`skills.toml` → `SkillEntryConfig::scope_override`) and the RPC
/// path (`skills.set` → `PromptScope`) share one vocabulary and one case
/// policy. Serialization always emits the canonical lowercase name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptScope {
    /// Injected into the system prompt.
    #[default]
    System,
    /// Injected as a tool description.
    Tool,
    /// Available standalone but not auto-injected.
    Standalone,
    /// Skill is disabled entirely.
    Disabled,
}

impl<'de> Deserialize<'de> for PromptScope {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = std::borrow::Cow::<'de, str>::deserialize(deserializer)?;
        // Reuse the FromStr impl so serde and FromStr can never drift. A
        // derived `rename_all = "lowercase"` is case-SENSITIVE: `scope =
        // "System"` in skills.toml failed the whole config file, while the
        // RPC path lowercased first and accepted it — two answers to one
        // question. FromStr is case-insensitive.
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Error returned when parsing an unknown PromptScope string.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown prompt scope: {0}")]
pub struct ParsePromptScopeError(String);

impl FromStr for PromptScope {
    type Err = ParsePromptScopeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.eq_ignore_ascii_case("system") {
            Ok(Self::System)
        } else if s.eq_ignore_ascii_case("tool") {
            Ok(Self::Tool)
        } else if s.eq_ignore_ascii_case("standalone") {
            Ok(Self::Standalone)
        } else if s.eq_ignore_ascii_case("disabled") {
            Ok(Self::Disabled)
        } else {
            Err(ParsePromptScopeError(s.to_string()))
        }
    }
}

// ---------------------------------------------------------------------------
// EligibilitySpec
// ---------------------------------------------------------------------------

/// Describes the conditions under which a skill is eligible to run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EligibilitySpec {
    /// Restrict to specific operating systems.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Vec<Os>>,
    /// All of these binaries must be present on PATH.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_bins: Vec<String>,
    /// At least one of these binaries must be present on PATH.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub any_bins: Vec<String>,
    /// All of these environment variables must be set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_env: Vec<String>,
    /// All of these config keys must be present.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_config: Vec<String>,
    /// If true, the skill is always eligible regardless of other checks.
    #[serde(default)]
    pub always: bool,
    /// Explicit enable/disable override.
    ///
    /// - `None` (default): inherit from parent configuration or system default.
    /// - `Some(true)`: explicitly enabled — the skill is still subject to the
    ///   remaining eligibility checks (OS, binaries, env, config). This is an
    ///   on/off toggle, NOT a capability-check bypass; use `always` to skip checks.
    /// - `Some(false)`: force-disable this skill; takes precedence over `always`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

impl EligibilitySpec {
    /// Merge the optional `always` flag over [`EligibilitySpec::default`].
    ///
    /// The domain default is the only home of the default values, for the
    /// same reason as [`InvocationPolicy::from_optional`]: a parse boundary
    /// that restates `false` silently disagrees with the default it is
    /// supposed to fall back to.
    pub fn from_optional(always: Option<bool>) -> Self {
        let mut spec = Self::default();
        if let Some(always) = always {
            spec.always = always;
        }
        spec
    }
}

// ---------------------------------------------------------------------------
// InstallSpec / InstallKind
// ---------------------------------------------------------------------------

/// How a dependency can be installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallKind {
    Brew,
    Apt,
    /// Scoop — user-space Windows package manager favoured for CLI/dev tools
    /// (no UAC, installs under the user profile). Preferred over `winget` for
    /// developer tooling.
    Scoop,
    /// Windows Package Manager (`winget`) — the native system package manager
    /// on Windows, analogous to Brew on macOS / Apt on Linux. Leans toward
    /// desktop applications; for CLI/dev tools prefer [`Self::Scoop`].
    Winget,
    Npm,
    Uv,
    Go,
    Download,
}

impl InstallKind {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Brew => "brew",
            Self::Apt => "apt",
            Self::Scoop => "scoop",
            Self::Winget => "winget",
            Self::Npm => "npm",
            Self::Uv => "uv",
            Self::Go => "go",
            Self::Download => "download",
        }
    }
}

impl fmt::Display for InstallKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when parsing an unknown InstallKind string.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown install kind: {0}")]
pub struct ParseInstallKindError(String);

impl FromStr for InstallKind {
    type Err = ParseInstallKindError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.eq_ignore_ascii_case("brew") {
            Ok(Self::Brew)
        } else if s.eq_ignore_ascii_case("apt") {
            Ok(Self::Apt)
        } else if s.eq_ignore_ascii_case("scoop") {
            Ok(Self::Scoop)
        } else if s.eq_ignore_ascii_case("winget") {
            Ok(Self::Winget)
        } else if s.eq_ignore_ascii_case("npm") {
            Ok(Self::Npm)
        } else if s.eq_ignore_ascii_case("uv") {
            Ok(Self::Uv)
        } else if s.eq_ignore_ascii_case("go") {
            Ok(Self::Go)
        } else if s.eq_ignore_ascii_case("download") {
            Ok(Self::Download)
        } else {
            Err(ParseInstallKindError(s.to_string()))
        }
    }
}

/// A single dependency installation instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallSpec {
    /// Identifier for this install spec.
    pub id: String,
    /// The installation method.
    pub kind: InstallKind,
    /// The package name to install.
    pub package: String,
    /// Binaries provided by this package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bins: Vec<String>,
    /// Restrict to specific operating systems.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Vec<Os>>,
    /// URL for download-type installs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// A scheduled-automation declaration carried in a skill's frontmatter
/// (`automation:` block) — the hermes "blueprint" pattern. The skill IS the
/// automation; the schedule is just a suggested cron job. Declaring it never
/// schedules anything: install surfaces relay it as a one-sentence notice and
/// the model asks the user, then creates the job via the existing
/// `cron_manage` tool on consent (R7/R8 — the chat is the suggestion
/// surface, no second job engine, no suggestion ledger).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationSpec {
    /// Suggested schedule, in any form `cron_manage` accepts (cron expr /
    /// `every …` / timestamp). NOT validated at parse time — `cron_manage`'s
    /// create-time validation is the single validator.
    pub schedule: String,
    /// Optional task instruction for the scheduled run. Defaults to
    /// "invoke the skill and follow it" phrasing at suggestion time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

// ---------------------------------------------------------------------------
// InvocationPolicy
// ---------------------------------------------------------------------------

/// Controls how a skill can be invoked.
///
/// Container-level `#[serde(default)]` delegates missing fields to
/// `Default::default()`, keeping the handwritten `Default` impl below the
/// single source of truth for defaults (previously the serde default for
/// `user_invocable` was a separate `default_true` helper that could drift).
/// A boundary that only holds *optional* values merges them over that
/// default through [`InvocationPolicy::from_optional`] instead of restating
/// the literals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InvocationPolicy {
    /// Whether the user can invoke this skill directly.
    pub user_invocable: bool,
    /// Whether to prevent the model from invoking this skill.
    pub disable_model_invocation: bool,
}

impl Default for InvocationPolicy {
    fn default() -> Self {
        Self {
            user_invocable: true,
            disable_model_invocation: false,
        }
    }
}

impl InvocationPolicy {
    /// Merge optional frontmatter values over [`InvocationPolicy::default`].
    ///
    /// The domain default is the only home of the default values: a caller
    /// that has "the author did not say" gets exactly what
    /// [`InvocationPolicy::default`] says. Restating the literals at a parse
    /// boundary would let a change to the default silently disagree with the
    /// boundary that overrides it.
    pub fn from_optional(
        user_invocable: Option<bool>,
        disable_model_invocation: Option<bool>,
    ) -> Self {
        let mut policy = Self::default();
        if let Some(user_invocable) = user_invocable {
            policy.user_invocable = user_invocable;
        }
        if let Some(disable_model_invocation) = disable_model_invocation {
            policy.disable_model_invocation = disable_model_invocation;
        }
        policy
    }
}

// ---------------------------------------------------------------------------
// SkillContent
// ---------------------------------------------------------------------------

/// The textual content of a skill (prompt text, instructions, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillContent(String);

impl SkillContent {
    /// Create a new `SkillContent`.
    ///
    /// The content is untrusted prompt text: a skill body is third-party
    /// prose that the manifest pipeline audits, but that any UI may still
    /// render. `fmt::Display` for `SkillContent` was removed 2026-08-27
    /// (zero callers) for exactly that reason — a `Display`-formatting
    /// caller loses the chance to apply the careful sandbox the manifest
    /// pipeline otherwise maintains. Callers reach the text through
    /// [`SkillContent::as_str`] (or `SkillManifest::content`) to keep the
    /// trust boundary explicit.
    pub fn new(content: impl Into<String>) -> Self {
        Self(content.into())
    }

    /// Return the underlying string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for SkillContent {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for SkillContent {
    fn from(s: String) -> Self {
        Self(s)
    }
}

// `fmt::Display` for `SkillContent` was removed 2026-08-27: zero callers.
// The trust note it carried now lives on `SkillContent::new`, next to the
// constructor every caller goes through.

/// The primary aggregate root for the skill system.
///
/// Metadata shared by scoped catalog observations and full skill manifests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillMetadata {
    /// Unique skill identifier.
    pub id: SkillId,
    /// Human-readable name.
    pub name: String,
    /// Short description of what this skill does.
    pub description: String,
    /// How the content is injected.
    pub scope: PromptScope,
    /// Optional tool name this skill is bound to (for scope-aware filtering).
    pub bound_tool: Option<String>,
    /// When the skill is eligible.
    pub eligibility: EligibilitySpec,
    /// How to install dependencies.
    pub install_specs: Vec<InstallSpec>,
    /// How the skill can be invoked.
    pub invocation: InvocationPolicy,
    /// Where the skill came from.
    pub source: SkillSource,
    /// API Key environment variable name (e.g. "`OPENAI_API_KEY`").
    pub primary_env: Option<String>,
    /// External documentation / key acquisition URL.
    pub homepage: Option<String>,
    /// UI emoji icon.
    pub emoji: Option<String>,
    /// Trigger hint — describes when this skill should be proactively invoked.
    pub when_to_use: Option<String>,
    /// Frontmatter-declared skill version (`version:` key), when the author
    /// declares one. Free-form string, not semver-enforced — skills are
    /// distributed as directories, not packages, so there is no resolver to
    /// feed a parsed version into.
    pub version: Option<String>,
    /// Declared scheduled automation (frontmatter `automation:` block).
    pub automation: Option<AutomationSpec>,
    /// Tool names this skill declares (frontmatter `allowed-tools:`).
    ///
    /// Claude Code's reading, which Aleph follows: a skill's list does NOT
    /// narrow the tool surface — it PRE-GRANTS the listed tools for a turn the
    /// user starts with `/<skill>` (no tier confirmation for them), and only
    /// for an operator and an operator-owned skill
    /// (`gateway::execution_engine::slash_skill_pregrant`). `None` and
    /// `Some(vec![])` therefore pre-grant the same nothing; the `Option` is
    /// kept because the registration validator reads it, and because the
    /// same frontmatter key on a plugin *command* is a restriction, where an
    /// empty list is deny-all and must not flatten into "said nothing".
    ///
    /// Names are kept as written — Aleph names (`file_read`, `bash`) or Claude
    /// Code names (`Read`, `Bash(git *)`). Registration maps each one
    /// (`skill::frontmatter::pregrant_tool_name`) and drops, with a warn, what
    /// can grant nothing (an unknown name, a CC tool with no Aleph
    /// counterpart, a scoped `Bash(...)`, a glob); the skill still registers.
    pub allowed_tools: Option<Vec<String>>,
}

impl SkillMetadata {
    pub fn is_model_visible(&self) -> bool {
        self.scope != PromptScope::Disabled && !self.invocation.disable_model_invocation
    }

    pub const fn is_user_invocable(&self) -> bool {
        self.invocation.user_invocable
    }
}

/// A parsed skill with its discovery metadata and prompt instructions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillManifest {
    metadata: SkillMetadata,
    content: SkillContent,
}

impl SkillManifest {
    /// Create a new `SkillManifest` with required fields and sensible defaults.
    pub fn new(
        id: impl Into<SkillId>,
        name: impl Into<String>,
        description: impl Into<String>,
        content: impl Into<SkillContent>,
        source: SkillSource,
    ) -> Self {
        Self {
            metadata: SkillMetadata {
                id: id.into(),
                name: name.into(),
                description: description.into(),
                scope: PromptScope::default(),
                bound_tool: None,
                eligibility: EligibilitySpec::default(),
                install_specs: Vec::new(),
                invocation: InvocationPolicy::default(),
                source,
                primary_env: None,
                homepage: None,
                emoji: None,
                when_to_use: None,
                version: None,
                automation: None,
                allowed_tools: None,
            },
            content: content.into(),
        }
    }

    // --- Accessors ---

    /// Unique skill identifier.
    #[must_use]
    pub fn id(&self) -> &SkillId {
        &self.metadata.id
    }

    /// Human-readable name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.metadata.name
    }

    /// Short description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.metadata.description
    }

    /// Catalog metadata shared by summaries and complete manifests.
    #[must_use]
    pub const fn metadata(&self) -> &SkillMetadata {
        &self.metadata
    }

    /// Assemble a manifest view from previously validated fields.
    pub fn from_metadata(metadata: SkillMetadata, content: SkillContent) -> Self {
        Self { metadata, content }
    }

    /// The prompt content.
    #[must_use]
    pub const fn content(&self) -> &SkillContent {
        &self.content
    }

    /// How the content is injected.
    #[must_use]
    pub const fn scope(&self) -> &PromptScope {
        &self.metadata.scope
    }

    /// Optional tool name this skill is bound to.
    #[must_use]
    pub fn bound_tool(&self) -> Option<&str> {
        self.metadata.bound_tool.as_deref()
    }

    /// Eligibility conditions.
    #[must_use]
    pub const fn eligibility(&self) -> &EligibilitySpec {
        &self.metadata.eligibility
    }

    /// Installation instructions.
    #[must_use]
    pub fn install_specs(&self) -> &[InstallSpec] {
        &self.metadata.install_specs
    }

    /// Invocation policy.
    #[must_use]
    pub const fn invocation(&self) -> &InvocationPolicy {
        &self.metadata.invocation
    }

    /// Where the skill came from.
    #[must_use]
    pub const fn source(&self) -> &SkillSource {
        &self.metadata.source
    }

    /// API Key environment variable name required by this skill.
    #[must_use]
    pub fn primary_env(&self) -> Option<&str> {
        self.metadata.primary_env.as_deref()
    }

    /// External documentation / key acquisition URL.
    #[must_use]
    pub fn homepage(&self) -> Option<&str> {
        self.metadata.homepage.as_deref()
    }

    /// UI emoji icon.
    #[must_use]
    pub fn emoji(&self) -> Option<&str> {
        self.metadata.emoji.as_deref()
    }

    /// When this skill should be proactively invoked.
    #[must_use]
    pub fn when_to_use(&self) -> Option<&str> {
        self.metadata.when_to_use.as_deref()
    }

    /// The frontmatter-declared skill version, if any.
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        self.metadata.version.as_deref()
    }

    /// The declared scheduled automation, if any.
    #[must_use]
    pub const fn automation(&self) -> Option<&AutomationSpec> {
        self.metadata.automation.as_ref()
    }

    /// The declared `allowed-tools:` list as written, if the author wrote the
    /// key: the names a typed `/<skill>` may pre-grant, before registration
    /// maps them. `None` and `Some(&[])` both pre-grant nothing.
    #[must_use]
    pub fn allowed_tools(&self) -> Option<&[String]> {
        self.metadata.allowed_tools.as_deref()
    }

    /// Override priority (delegates to `SkillSource::priority()`).
    #[must_use]
    pub const fn priority(&self) -> u8 {
        self.metadata.source.priority()
    }

    // --- Query methods ---

    /// Whether this skill should be visible to the model.
    ///
    /// A skill is model-visible when it is NOT disabled AND the invocation
    /// policy does not disable model invocation.
    #[must_use]
    pub fn is_model_visible(&self) -> bool {
        self.metadata.is_model_visible()
    }

    /// Whether a user can invoke this skill directly.
    #[must_use]
    pub const fn is_user_invocable(&self) -> bool {
        self.metadata.is_user_invocable()
    }

    // --- Mutators ---

    /// Set the prompt scope.
    pub fn set_scope(&mut self, scope: PromptScope) {
        self.metadata.scope = scope;
    }

    /// Set the eligibility spec.
    pub fn set_eligibility(&mut self, eligibility: EligibilitySpec) {
        self.metadata.eligibility = eligibility;
    }

    /// Set the installation specs.
    pub fn set_install_specs(&mut self, specs: Vec<InstallSpec>) {
        self.metadata.install_specs = specs;
    }

    /// Set the bound tool name.
    pub fn set_bound_tool(&mut self, tool: String) {
        self.metadata.bound_tool = Some(tool);
    }

    /// Set the invocation policy.
    pub fn set_invocation(&mut self, invocation: InvocationPolicy) {
        self.metadata.invocation = invocation;
    }

    /// Set the primary API key environment variable name.
    pub fn set_primary_env(&mut self, env: String) {
        self.metadata.primary_env = Some(env);
    }

    /// Set the external documentation / key acquisition URL.
    pub fn set_homepage(&mut self, url: String) {
        self.metadata.homepage = Some(url);
    }

    /// Set the UI emoji icon.
    pub fn set_emoji(&mut self, emoji: String) {
        self.metadata.emoji = Some(emoji);
    }

    /// Set the `when_to_use` trigger hint.
    pub fn set_when_to_use(&mut self, hint: String) {
        self.metadata.when_to_use = Some(hint);
    }

    /// Set the frontmatter-declared skill version.
    pub fn set_version(&mut self, version: String) {
        self.metadata.version = Some(version);
    }

    /// Set the declared scheduled automation.
    pub fn set_automation(&mut self, automation: AutomationSpec) {
        self.metadata.automation = Some(automation);
    }

    /// Set the declared `allowed-tools:` list.
    ///
    /// Takes the whole `Option` rather than a `Vec` on purpose: the caller
    /// must be able to say "the author wrote an empty list", which a
    /// `set_allowed_tools(Vec<String>)` signature cannot express without the
    /// caller silently skipping the call.
    pub fn set_allowed_tools(&mut self, tools: Option<Vec<String>>) {
        self.metadata.allowed_tools = tools;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every source says something, and no two say the same thing.
    ///
    /// The point of the field is that a reader can tell "shipped with Aleph"
    /// from "appeared in the skills directory" from "arrived with this
    /// checkout". Two variants sharing a word would collapse exactly the
    /// distinction it exists to make. The `match` in `provenance` is
    /// exhaustive, so a new variant cannot inherit a neighbour's label by
    /// omission — this pins that it does not get a duplicate one either.
    #[test]
    fn every_skill_source_has_a_distinct_non_empty_provenance() {
        use std::collections::HashSet;
        let all = [
            SkillSource::Bundled,
            SkillSource::Global,
            SkillSource::Workspace,
            SkillSource::Plugin(PluginId::new("some-plugin")),
        ];
        let labels: Vec<String> = all.iter().map(SkillSource::provenance).collect();
        assert!(
            labels.iter().all(|l| !l.trim().is_empty()),
            "a blank provenance is worse than none — it reads as 'no answer' \
             while looking like one: {labels:?}"
        );
        let unique: HashSet<&String> = labels.iter().collect();
        assert_eq!(unique.len(), all.len(), "labels collided: {labels:?}");
        assert_eq!(
            SkillSource::Plugin(PluginId::new("some-plugin")).provenance(),
            "plugin:some-plugin",
            "a plugin's label names which plugin — 'plugin' alone cannot be acted on"
        );
    }

    // === Task 1 tests ===

    #[test]
    fn test_skill_id_display() {
        let id = SkillId::new("git:commit");
        assert_eq!(format!("{}", id), "git:commit");
    }

    #[test]
    fn test_skill_id_equality() {
        let a = SkillId::new("git:commit");
        let b = SkillId::new("git:commit");
        let c = SkillId::new("git:push");
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn test_skill_id_from_string() {
        let from_str: SkillId = "hello:world".into();
        let from_string: SkillId = String::from("hello:world").into();
        assert_eq!(from_str, from_string);
    }

    #[test]
    fn test_skill_source_priority() {
        assert_eq!(SkillSource::Bundled.priority(), 1);
        assert_eq!(SkillSource::Global.priority(), 2);
        assert_eq!(SkillSource::Plugin(PluginId::new("foo")).priority(), 3);
        assert_eq!(SkillSource::Workspace.priority(), 4);

        // Workspace should always beat Bundled
        assert!(SkillSource::Workspace.priority() > SkillSource::Bundled.priority());
    }

    #[test]
    fn manifest_new_metadata_fields() {
        let mut manifest = SkillManifest::new(
            "test:skill",
            "Test Skill",
            "A test skill",
            SkillContent::new("content"),
            SkillSource::Bundled,
        );

        // Defaults are None
        assert!(manifest.primary_env().is_none());
        assert!(manifest.homepage().is_none());
        assert!(manifest.emoji().is_none());

        // Set values
        manifest.set_primary_env("OPENAI_API_KEY".to_string());
        manifest.set_homepage("https://openai.com".to_string());
        manifest.set_emoji("🔍".to_string());

        assert_eq!(manifest.primary_env(), Some("OPENAI_API_KEY"));
        assert_eq!(manifest.homepage(), Some("https://openai.com"));
        assert_eq!(manifest.emoji(), Some("🔍"));
    }

    #[test]
    fn test_skill_manifest_when_to_use_default() {
        let manifest = SkillManifest::new(
            "test",
            "Test Skill",
            "A test skill",
            SkillContent::new("content"),
            SkillSource::Bundled,
        );
        assert!(manifest.when_to_use().is_none());
    }

    #[test]
    fn test_skill_manifest_set_when_to_use() {
        let mut manifest = SkillManifest::new(
            "test",
            "Test Skill",
            "A test skill",
            SkillContent::new("content"),
            SkillSource::Bundled,
        );
        manifest.set_when_to_use("When code needs review".to_string());
        assert_eq!(manifest.when_to_use(), Some("When code needs review"));
    }

    // === Task 2 tests ===

    #[test]
    fn test_eligibility_spec_default_is_eligible() {
        let spec = EligibilitySpec::default();
        assert_eq!(spec.os, None);
        assert!(spec.required_bins.is_empty());
        assert!(spec.any_bins.is_empty());
        assert!(spec.required_env.is_empty());
        assert!(spec.required_config.is_empty());
        assert!(!spec.always);
        assert_eq!(spec.enabled, None);
    }

    #[test]
    fn test_prompt_scope_default() {
        let scope = PromptScope::default();
        assert_eq!(scope, PromptScope::System);
    }

    #[test]
    fn test_install_kind_variants() {
        // Ensure all variants exist and round-trip through serde
        let kinds = vec![
            InstallKind::Brew,
            InstallKind::Apt,
            InstallKind::Scoop,
            InstallKind::Winget,
            InstallKind::Npm,
            InstallKind::Uv,
            InstallKind::Go,
            InstallKind::Download,
        ];
        for kind in &kinds {
            let json = serde_json::to_string(kind).unwrap();
            let parsed: InstallKind = serde_json::from_str(&json).unwrap();
            assert_eq!(&parsed, kind);
        }
    }

    #[test]
    fn test_invocation_policy_default() {
        let policy = InvocationPolicy::default();
        assert!(policy.user_invocable);
        assert!(!policy.disable_model_invocation);
    }

    #[test]
    fn test_os_from_str() {
        assert_eq!("darwin".parse::<Os>().unwrap(), Os::Darwin);
        assert_eq!("macos".parse::<Os>().unwrap(), Os::Darwin);
        assert_eq!("linux".parse::<Os>().unwrap(), Os::Linux);
        assert_eq!("windows".parse::<Os>().unwrap(), Os::Windows);
        assert_eq!("win".parse::<Os>().unwrap(), Os::Windows);
        assert!("bsd".parse::<Os>().is_err());
    }

    #[test]
    fn test_os_serde_accepts_fromstr_aliases() {
        // Deserialization must accept the same lowercase aliases as FromStr,
        // so a hand-authored EligibilitySpec round-trips consistently.
        assert_eq!(
            serde_json::from_str::<Os>("\"darwin\"").unwrap(),
            Os::Darwin
        );
        assert_eq!(serde_json::from_str::<Os>("\"macos\"").unwrap(), Os::Darwin);
        assert_eq!(serde_json::from_str::<Os>("\"linux\"").unwrap(), Os::Linux);
        assert_eq!(
            serde_json::from_str::<Os>("\"windows\"").unwrap(),
            Os::Windows
        );
        assert_eq!(serde_json::from_str::<Os>("\"win\"").unwrap(), Os::Windows);
        assert!(serde_json::from_str::<Os>("\"bsd\"").is_err());

        // Serialization still emits the canonical lowercase name (aliases are
        // deserialize-only).
        assert_eq!(serde_json::to_string(&Os::Darwin).unwrap(), "\"darwin\"");
        assert_eq!(serde_json::to_string(&Os::Windows).unwrap(), "\"windows\"");
    }

    // === Task 3 tests ===

    #[test]
    fn test_skill_manifest_id_accessor() {
        let manifest = SkillManifest::new(
            "git:commit",
            "Git Commit",
            "Helps write good commit messages",
            SkillContent::new("You are a git expert."),
            SkillSource::Bundled,
        );

        // Inherent identity accessor (the `Entity` marker trait it used to
        // implement was cut in 2026-11-21 — no generic bound used it).
        assert_eq!(manifest.id().as_str(), "git:commit");
        assert_eq!(format!("{}", manifest.id()), "git:commit");

        // Accessors
        assert_eq!(manifest.name(), "Git Commit");
        assert_eq!(manifest.description(), "Helps write good commit messages");
        assert_eq!(manifest.content().as_str(), "You are a git expert.");
        assert_eq!(*manifest.scope(), PromptScope::System);
        assert_eq!(manifest.priority(), 1); // Bundled

        // Default query methods
        assert!(manifest.is_model_visible());
        assert!(manifest.is_user_invocable());
    }

    #[test]
    fn test_skill_manifest_with_eligibility() {
        let mut manifest = SkillManifest::new(
            "docker:build",
            "Docker Build",
            "Builds Docker images",
            SkillContent::new("Docker expert."),
            SkillSource::Global,
        );

        let eligibility = EligibilitySpec {
            os: Some(vec![Os::Darwin, Os::Linux]),
            required_bins: vec!["docker".to_string()],
            ..Default::default()
        };
        manifest.set_eligibility(eligibility);

        assert_eq!(manifest.eligibility().os.as_ref().unwrap().len(), 2);
        assert_eq!(manifest.eligibility().required_bins[0], "docker");
    }

    #[test]
    fn test_skill_manifest_is_model_visible() {
        let mut manifest = SkillManifest::new(
            "secret:hidden",
            "Hidden Skill",
            "Not visible to model",
            SkillContent::new("secret"),
            SkillSource::Workspace,
        );

        // Default: visible
        assert!(manifest.is_model_visible());

        // Disabled scope: not visible
        manifest.set_scope(PromptScope::Disabled);
        assert!(!manifest.is_model_visible());

        // Re-enable scope, but disable model invocation
        manifest.set_scope(PromptScope::System);
        manifest.set_invocation(InvocationPolicy {
            disable_model_invocation: true,
            ..Default::default()
        });
        assert!(!manifest.is_model_visible());

        // Both enabled: visible again
        manifest.set_invocation(InvocationPolicy::default());
        assert!(manifest.is_model_visible());
    }

    #[test]
    fn test_skill_manifest_bound_tool() {
        let mut manifest = SkillManifest::new(
            "docker:build",
            "Docker Build",
            "Builds Docker images",
            SkillContent::new("content"),
            SkillSource::Bundled,
        );
        assert!(manifest.bound_tool().is_none());
        manifest.set_bound_tool("docker_cli".to_string());
        assert_eq!(manifest.bound_tool(), Some("docker_cli"));
    }
}
