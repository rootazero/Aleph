//! Provider configuration types
//!
//! Contains AI provider configuration:
//! - `ProviderConfig`: Individual provider settings (API key, model, etc.)

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// =============================================================================
// CacheRetention
// =============================================================================

/// Prompt cache retention policy for streaming protocols that support it.
///
/// - `Off`: never inject `cache_control` breakpoints.
/// - `Short` (default): provider default retention (Anthropic: 5-minute
///   ephemeral cache).
/// - `Long`: extended retention. Anthropic → 1-hour ephemeral cache plus the
///   `anthropic-beta: extended-cache-ttl-2025-04-11` header; official
///   `OpenAI` → `prompt_cache_retention: "24h"` on Chat/Responses requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CacheRetention {
    Off,
    #[default]
    Short,
    Long,
}

// =============================================================================
// ServerContextEditing
// =============================================================================

/// Anthropic server-side context editing (beta `context-management-2025-06-27`):
/// the API clears old tool results before the prompt reaches the model, with
/// its own defaults (clear once input passes 100k tokens, keep the 3 most
/// recent tool uses). Default off.
///
/// Honoured only where the request can carry it — the first-party Anthropic
/// host, not on the OAuth identity path; a provider that enables it anywhere
/// else logs a warning at construction instead of silently doing nothing. When
/// it is honoured, Aleph's own passes that rewrite old tool results stand down
/// for runs on this provider (one problem, one answer).
///
/// Known costs, documented rather than modelled: the local pressure estimate
/// keeps counting the tool results the server has already cleared — its
/// calibration is frozen on such runs, so the post-clearing prompt the server
/// reports is never learned as a tokenizer ratio (or carried to the next run)
/// — so on a large window local compaction can fire earlier than it needs to;
/// and the stand-down is decided per run, so a failover onto a target that
/// does not clear keeps the local passes off for the rest of that run.
///
/// Written either as a table (`{ enabled = true }`, room for future knobs) or
/// as the bare flag (`server_context_editing = true`): a config file that
/// fails to parse stops the server from booting, so the natural hand-written
/// form must not be the one that does it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct ServerContextEditing {
    /// Send `context_management.edits: [clear_tool_uses]`.
    #[serde(default)]
    pub enabled: bool,
}

/// The written forms of [`ServerContextEditing`] — the ONE description both
/// the parser and the published schema are derived from, so the schema can
/// never advertise a narrower key than the loader accepts.
#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum ServerContextEditingWritten {
    /// `server_context_editing = true`
    Flag(bool),
    /// `server_context_editing = { enabled = true }`
    Table {
        #[serde(default)]
        enabled: bool,
    },
}

impl<'de> Deserialize<'de> for ServerContextEditing {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(
            match ServerContextEditingWritten::deserialize(deserializer)? {
                ServerContextEditingWritten::Flag(enabled)
                | ServerContextEditingWritten::Table { enabled } => Self { enabled },
            },
        )
    }
}

impl JsonSchema for ServerContextEditing {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ServerContextEditing".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        ServerContextEditingWritten::json_schema(generator)
    }
}

// =============================================================================
// ModelDef — per-model parameter overrides
// =============================================================================

/// Per-input-modality capability flags for a model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ModelInput {
    /// Accepts text messages.
    pub text: bool,
    /// Accepts image attachments.
    pub image: bool,
}

/// Tiered pricing: applies when input token count exceeds `input_tokens_above`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CostTier {
    /// Exclusive lower bound on total prompt tokens, including cached input.
    pub input_tokens_above: u64,
    /// Input cost in USD per million tokens (this tier).
    #[serde(default)]
    pub input: Option<f64>,
    /// Output cost in USD per million tokens (this tier).
    #[serde(default)]
    pub output: Option<f64>,
    /// Cache-read cost in USD per million tokens.
    #[serde(default)]
    pub cache_read: Option<f64>,
    /// Cache-write cost in USD per million tokens.
    #[serde(default)]
    pub cache_write: Option<f64>,
}

/// Cost information for a model, in USD per million tokens.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ModelCost {
    /// Base input cost ($/M tokens).
    pub input: Option<f64>,
    /// Base output cost ($/M tokens).
    pub output: Option<f64>,
    /// Cache-read cost ($/M tokens, e.g. Anthropic prompt cache).
    pub cache_read: Option<f64>,
    /// Cache-write cost ($/M tokens).
    pub cache_write: Option<f64>,
    /// Reasoning-token cost ($/M tokens, for models that bill reasoning separately).
    pub reasoning: Option<f64>,
    /// Tiered rates — applied when input volume exceeds each tier's threshold.
    #[serde(default)]
    pub tiers: Vec<CostTier>,
}

/// Thinking-level → budget token mapping for extended-thinking models.
/// Any level not listed falls back to the provider default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ThinkingLevelMap {
    pub off: Option<String>,
    pub minimal: Option<String>,
    pub low: Option<String>,
    pub medium: Option<String>,
    pub high: Option<String>,
    pub xhigh: Option<String>,
    pub max: Option<String>,
}

/// Compat flags for a model.
///
/// All fields are `Option<T>`: `None` means "use the adapter's built-in
/// heuristic" (typically prefix matching). An explicit value wins.
///
/// Per-field integration status (kept here so a future contributor can see
/// at a glance which overrides actually flow into request bodies):
///
/// | Field | Status | Consumer |
/// |-------|--------|----------|
/// | `uses_max_completion_tokens` | **Real** | `openai_common/max_tokens.rs::uses_max_completion_tokens_for` |
/// | `supports_reasoning_effort` | **Real** | `openai_common/provider_policy.rs::apply_model_compat` |
/// | `supports_prompt_cache` | **Real** | `openai_common/provider_policy.rs::apply_model_compat` |
/// | `requires_object_properties` | **Real** | `openai_common/provider_policy.rs::apply_model_compat` |
/// | `requires_derefed_refs` | **Real** | `openai_common/provider_policy.rs::apply_model_compat` |
/// | `forbids_sampling_params` | Anthropic-only (existing) | `anthropic/proto_impl.rs::forbids_sampling_params` (static heuristic; not wired through this struct) |
/// | `temperature_policy` | Anthropic-only (existing) | `presets/mod.rs::apply_temperature_policy` (parsed via `parse_temperature_policy`) |
/// | `supports_cache_control` | Anthropic-only (existing) | `anthropic/provider_policy.rs::AnthropicCapabilities::supports_cache_control` (resolved from endpoint class; not wired through this struct) |
/// | `thinking_format` | **Schema round-trip only** | Parsed + serialized through `gateway/handlers/providers/helpers.rs`; no adapter reads it. The thinking branch in `openai_chat/adapter.rs` keys on `payload.think_level`, not on this field. |
/// | `vendor_behavior_profile` | **Schema round-trip only** | Parsed + serialized through `gateway/handlers/providers/helpers.rs`; no adapter reads it. The behavioural gating in `model_behaviors/mod.rs` keys on `ProviderConfig::model_behavior`, not on this field. |
///
/// **Real** = the value flows from `model_defs[].compat` into the request
/// body via `model_compat_for` / `apply_model_compat` / `uses_max_completion_tokens_for`.
/// **Anthropic-only** = the same capability exists in Anthropic adapter paths
/// but is resolved by endpoint class + model-version heuristic, not by this
/// struct (the doc claims above for these three are stale; they predate the
/// `PayloadPolicy::apply_model_compat` pattern and were never updated).
/// **Schema round-trip only** = the field is parsed and re-serialized
/// (so configs survive a load/save round-trip and the JSON schema documents
/// the knob), but no production code path reads it. Touching either of these
/// to do something real is a separate task; do NOT remove them just because
/// they look dead — they are a contract surface with operator configs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ModelCompat {
    /// Use `max_completion_tokens` instead of `max_tokens` (o1/o3/o4/gpt-5).
    /// Real. Consumer: `openai_common/max_tokens.rs::uses_max_completion_tokens_for`
    /// (called from `openai_chat/adapter.rs::build_request`).
    pub uses_max_completion_tokens: Option<bool>,

    /// Strip temperature/top_p/top_k from the request (claude-4.7+).
    /// Anthropic-only heuristic today: `anthropic/proto_impl.rs::forbids_sampling_params`
    /// keys on the `claude-*-<version>` model id, not on this field. The
    /// field is parsed for backward compatibility with operator configs.
    pub forbids_sampling_params: Option<bool>,

    /// Override temperature handling: `"omit"` | `"force:<f32>"`.
    /// Anthropic-only via `presets/mod.rs::apply_temperature_policy`
    /// (called from `anthropic/adapter.rs`). Real on the Anthropic path,
    /// schema-only elsewhere.
    pub temperature_policy: Option<String>,

    /// Inject Anthropic `cache_control` breakpoints.
    /// Anthropic-only: resolved by `anthropic/provider_policy.rs::resolve_anthropic_capabilities`
    /// from endpoint class, not from this struct. Field is parsed for
    /// backward compatibility.
    pub supports_cache_control: Option<bool>,

    /// Allow `reasoning_effort` field in requests.
    /// Real. Consumer: `openai_common/provider_policy.rs::apply_model_compat`.
    pub supports_reasoning_effort: Option<bool>,

    /// Add empty `properties: {}` to object schemas (Moonshot/DeepSeek).
    /// Real. Consumer: `openai_common/provider_policy.rs::apply_model_compat`.
    pub requires_object_properties: Option<bool>,

    /// Inline all `$ref` schema references (Moonshot).
    /// Real. Consumer: `openai_common/provider_policy.rs::apply_model_compat`.
    pub requires_derefed_refs: Option<bool>,

    /// Send `prompt_cache_key` / `retention` fields.
    /// Real. Consumer: `openai_common/provider_policy.rs::apply_model_compat`.
    pub supports_prompt_cache: Option<bool>,

    /// Thinking block encoding: `"openai"` | `"deepseek"` | `"qwen"` |
    /// `"string-thinking"` | `null` (no thinking support).
    /// Schema round-trip only — see struct doc above.
    pub thinking_format: Option<String>,

    /// Vendor behaviour profile: `"strict"` | `null`.
    /// Schema round-trip only — see struct doc above.
    pub vendor_behavior_profile: Option<String>,
}

/// Per-model parameter overrides. Matched by `id` inside a provider's
/// `model_defs` list. Wins over the built-in capability catalog and the
/// provider-level defaults for every field it specifies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelDef {
    /// Canonical model id — must match the string in `models`.
    pub id: String,

    /// Human-readable display name (optional).
    #[serde(default)]
    pub name: Option<String>,

    /// Override the endpoint base URL for this model only.
    #[serde(default)]
    pub base_url: Option<String>,

    /// Operator-declared context window in tokens.
    #[serde(default)]
    pub context_window: Option<u32>,

    /// Maximum output tokens for this model.
    #[serde(default)]
    pub max_output_tokens: Option<u32>,

    /// Input modality flags.
    #[serde(default)]
    pub input: Option<ModelInput>,

    /// Whether this model performs chain-of-thought / reasoning.
    #[serde(default)]
    pub reasoning: Option<bool>,

    /// Thinking-level → budget token map.
    #[serde(default)]
    pub thinking_level_map: Option<ThinkingLevelMap>,

    /// Pricing information for this model.
    #[serde(default)]
    pub cost: Option<ModelCost>,

    /// Adapter compatibility flags.
    #[serde(default)]
    pub compat: Option<ModelCompat>,
}

// =============================================================================
// ResponseFormat
// =============================================================================

/// Structured output format for the model response.
///
/// Maps to:
/// - Chat protocol → top-level `response_format` field
/// - Responses protocol → `text.format` field (already typed as `TextFormat`)
///
/// Capability-gated: silently dropped when endpoint doesn't support it
/// (see `ProviderCapabilities::supports_response_format`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseFormat {
    /// Free-form text (default; equivalent to no field).
    Text,
    /// Force valid JSON output (no schema).
    JsonObject,
    /// Force JSON matching the provided schema. Strict mode enabled when
    /// endpoint supports it.
    JsonSchema {
        name: String,
        schema: serde_json::Value,
    },
}

// =============================================================================
// ProviderConfig
// =============================================================================

/// AI Provider configuration
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderConfig {
    /// Protocol to use: "openai", "anthropic", "gemini", "ollama"
    /// If not specified, defaults to "openai"
    #[serde(default)]
    pub protocol: Option<String>,
    /// Runtime-only API key (populated from encrypted vault, never persisted to config.toml)
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    pub api_key: Option<String>,
    /// Model names (e.g., ["gpt-4o", "gpt-4o-mini"]). First model is the default.
    /// Accepts both `model = "xxx"` (backward compat) and `models = ["xxx", ...]`.
    #[serde(
        deserialize_with = "crate::config::types::serde_helpers::deserialize_models",
        alias = "model"
    )]
    pub models: Vec<String>,
    /// Base URL for API endpoint (optional, defaults to official API)
    #[serde(default)]
    pub base_url: Option<String>,
    /// Provider brand color for UI (hex string, e.g., "#10a37f")
    #[serde(default = "default_provider_color")]
    pub color: String,
    /// Request timeout in seconds
    #[serde(default = "default_timeout_seconds")]
    pub timeout_seconds: u64,
    /// Idle timeout for streaming responses, in seconds — the maximum gap with
    /// no bytes from the upstream.
    ///
    /// Two watchdogs honor it: (1) the time-to-first-byte guard in
    /// `HttpProvider::execute` aborts if the upstream returns no response
    /// headers within this duration (covers a provider that accepts the
    /// connection but stalls before responding); (2) the Anthropic protocol
    /// adapter wraps each SSE event read so a stall *between* events also
    /// aborts. Both surface `AlephError::Timeout`, which the failover path
    /// reads as *this window has already been spent*: while a later candidate
    /// remains it advances the chain at once instead of paying a second full
    /// window against the same silent endpoint, and the attempt is still
    /// charged to the provider's circuit breaker
    /// (`providers::failover::decision::decide`). On the terminal candidate
    /// there is nowhere to advance to, so the ordinary in-place retry budget
    /// applies. Distinct from `timeout_seconds` (total request budget, not
    /// applied to the streaming path).
    ///
    /// `None` or unset: 60 seconds (default).
    /// `Some(0)`: both watchdogs disabled.
    ///
    /// The TTFB guard applies to every HTTP protocol; the inter-event guard is
    /// currently honored only by the Anthropic protocol adapter.
    #[serde(default)]
    pub stream_idle_timeout_secs: Option<u64>,
    /// Prompt cache retention policy. See `CacheRetention` for the
    /// per-protocol mapping — it is honored on the Anthropic protocol (1h
    /// `ttl` on the official endpoint) *and* on official `OpenAI` endpoints
    /// (`prompt_cache_retention: "24h"` on Chat and Responses).
    ///
    /// `None` (unset) means "provider default retention", NOT "off": the
    /// Anthropic adapter resolves it to `Short` (the standard 5-minute
    /// ephemeral marker) and `OpenAI` simply omits the retention field, which
    /// leaves its implicit prefix caching on.
    ///
    /// Whether markers may be emitted at all is a separate, endpoint-level
    /// decision: `policy.capabilities.supports_cache_control`, which is false
    /// by default for `Custom`-class hosts and opted back in per family
    /// (Bedrock, Azure). An endpoint without that capability is treated
    /// exactly like `Off`.
    ///
    /// An explicit value (`Off` / `Short` / `Long`) is always respected, and
    /// `Off` means what it says: no `cache_control` anywhere on the request,
    /// pre-placed markers stripped included.
    #[serde(default)]
    pub cache_retention: Option<CacheRetention>,
    /// Whether the provider is enabled/active
    #[serde(default = "default_provider_enabled")]
    pub enabled: bool,

    // Common generation parameters
    /// Maximum tokens in response (optional)
    #[serde(default)]
    pub max_tokens: Option<u32>,
    /// Operator-declared total context window (tokens) for this provider's
    /// model(s). Escape hatch for third-party endpoints (302ai / moonshot /
    /// openrouter) whose effective window differs from — or is absent in — the
    /// static capability catalog (`capabilities_for`). Consumed only by
    /// model-aware context-compaction budgeting: when unset, the catalog (then a
    /// built-in default) is used. Has no effect on the wire request.
    #[serde(default)]
    pub context_window: Option<u32>,
    /// Temperature for response randomness (0.0-2.0 for OpenAI/Gemini, 0.0-1.0 for Claude)
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Top-p nucleus sampling (0.0-1.0, optional)
    #[serde(default)]
    pub top_p: Option<f32>,
    /// Top-k sampling (integer, optional, used by Claude, Gemini, Ollama)
    #[serde(default)]
    pub top_k: Option<u32>,

    // OpenAI-specific parameters
    /// Frequency penalty (-2.0 to 2.0, `OpenAI` only)
    #[serde(default)]
    pub frequency_penalty: Option<f32>,
    /// Presence penalty (-2.0 to 2.0, `OpenAI` only)
    #[serde(default)]
    pub presence_penalty: Option<f32>,

    // Claude/Gemini/Ollama-specific parameters
    /// Stop sequences (comma-separated, Claude/Gemini/Ollama)
    #[serde(default)]
    pub stop_sequences: Option<String>,

    // Gemini-specific parameters
    /// Thinking level for Gemini 3 models (LOW or HIGH)
    #[serde(default)]
    pub thinking_level: Option<String>,
    /// Media resolution for Gemini (LOW, MEDIUM, HIGH)
    #[serde(default)]
    pub media_resolution: Option<String>,

    // Ollama-specific parameters
    /// Repeat penalty for Ollama (default 1.1)
    #[serde(default)]
    pub repeat_penalty: Option<f32>,

    // System prompt handling mode
    /// How to send system prompts to the API:
    /// - "prepend" (default): Prepend system prompt to user message (for APIs that ignore system role)
    /// - "standard": Use a separate system message (for standard OpenAI-compatible APIs)
    #[serde(default)]
    pub system_prompt_mode: Option<String>,

    /// Model behavior override: use a specific behavior file instead of protocol default.
    /// Maps to a file in `~/.aleph/model_behaviors/{name}.md` or a built-in behavior.
    /// Example: Set to "anthropic" on an `OpenRouter` provider that routes to Claude.
    #[serde(default)]
    pub model_behavior: Option<String>,

    /// Whether this provider has been verified via a successful test connection
    #[serde(default)]
    pub verified: bool,

    /// Latency/cost service tier. Capability-gated per endpoint and shared
    /// across protocols: Anthropic accepts "`auto"/"standard_only`"; `OpenAI`
    /// (chat + responses) accepts "auto"/"default"/"flex"/"priority".
    #[serde(default)]
    pub service_tier: Option<String>,

    // OpenAI Cycle 2 fields
    /// Structured output format (None = free-form text).
    /// Capability-gated; silently dropped when endpoint doesn't support it.
    #[serde(default)]
    pub response_format: Option<ResponseFormat>,

    /// Whether the model accepts parallel tool calls (None = server default).
    /// When None, no `parallel_tool_calls` field is sent.
    #[serde(default)]
    pub parallel_tool_calls: Option<bool>,

    /// Deterministic sampling seed. None = server default.
    /// Capability-gated; silently dropped when endpoint doesn't support it.
    #[serde(default)]
    pub seed: Option<u64>,

    /// Whether to return per-token logprobs. None = no field emitted.
    /// Capability-gated; silently dropped when endpoint doesn't support it.
    #[serde(default)]
    pub logprobs: Option<bool>,

    /// Number of top alternative tokens per position (Chat range: 0..=20).
    /// Only emitted when `logprobs = Some(true)` and capability supports it.
    #[serde(default)]
    pub top_logprobs: Option<u8>,

    // Anthropic-specific parameters (Cycle 4)
    /// End-user identifier passed in `metadata.user_id` of Anthropic requests.
    /// Helps Anthropic detect and prevent abuse. None = field omitted.
    #[serde(default)]
    pub metadata_user_id: Option<String>,

    /// Extended thinking budget token hint ("low" | "medium" | "high" | numeric string).
    /// Mapped to `thinking.budget_tokens` when the Anthropic adapter builds the request.
    /// None = field omitted (thinking disabled).
    #[serde(default)]
    pub effort: Option<String>,

    /// Server-side context editing (Anthropic). See `ServerContextEditing`.
    #[serde(default)]
    pub server_context_editing: ServerContextEditing,

    /// Per-model parameter overrides. Each entry matches one model by `id`
    /// and wins over the provider-level defaults and the built-in capability
    /// catalog. Entries are keyed by the model's canonical id string.
    ///
    /// Example in config.toml:
    /// ```toml
    /// [[providers.claude.model_defs]]
    /// id = "claude-opus-4-5"
    /// context_window = 200000
    /// [providers.claude.model_defs.cost]
    /// input = 15.0
    /// output = 75.0
    /// ```
    #[serde(default)]
    pub model_defs: Vec<ModelDef>,
}

pub fn default_provider_color() -> String {
    "#808080".to_string() // Gray as default
}

pub fn default_timeout_seconds() -> u64 {
    crate::config::defaults_override::get_defaults_override()
        .provider_timeout_seconds()
        .unwrap_or(300)
}

pub const fn default_provider_enabled() -> bool {
    false // Providers are disabled by default, user must explicitly enable them
}

impl ProviderConfig {
    /// Get the effective protocol name
    ///
    /// Returns the explicit protocol if set, otherwise defaults to "openai".
    /// WARNING: Callers should ensure protocol is explicitly set before calling this.
    /// The "openai" default is a legacy fallback — see Task 2 for persistence fix.
    #[must_use]
    pub fn protocol(&self) -> String {
        self.protocol
            .clone()
            .unwrap_or_else(|| "openai".to_string())
    }

    /// Returns the default model (first in the list).
    ///
    /// If the first entry is a comma-separated string of fallback models
    /// (e.g. "gpt-5.4,gpt-5.3-codex"), returns only the first model name.
    #[must_use]
    pub fn default_model(&self) -> &str {
        let first = self.models.first().map_or("", |s| s.as_str());
        // Handle comma-separated model lists stored as a single string
        first.split(',').next().unwrap_or(first).trim()
    }

    /// Returns all configured models
    #[must_use]
    pub fn all_models(&self) -> &[String] {
        &self.models
    }

    /// Create a minimal test configuration with only required fields
    ///
    /// This is a helper for tests to avoid specifying all optional fields.
    /// All optional advanced parameters (like `frequency_penalty`, `media_resolution`, etc.) are set to None.
    pub fn test_config(model: impl Into<String>) -> Self {
        Self {
            protocol: None,
            api_key: Some("test-key".to_string()),
            models: vec![model.into()],
            base_url: None,
            color: default_provider_color(),
            timeout_seconds: default_timeout_seconds(),
            enabled: true, // Tests need enabled providers
            max_tokens: None,
            context_window: None,
            temperature: None,
            top_p: None,
            top_k: None,
            frequency_penalty: None,
            presence_penalty: None,
            stop_sequences: None,
            thinking_level: None,
            media_resolution: None,
            repeat_penalty: None,
            system_prompt_mode: None,
            model_behavior: None,
            verified: false,
            service_tier: None,
            stream_idle_timeout_secs: None,
            cache_retention: None,
            response_format: None,
            parallel_tool_calls: None,
            seed: None,
            logprobs: None,
            top_logprobs: None,
            metadata_user_id: None,
            effort: None,
            server_context_editing: ServerContextEditing::default(),
            model_defs: vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_typos_are_reported_by_the_config_loader() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("config.toml");
        std::fs::write(
            &path,
            r#"
[providers.example]
model = "gpt-4o"
stream_idle_timeout_sec = 7
cache_retentionn = "long"
"#,
        )
        .unwrap();
        let (config, dead_keys) =
            crate::config::Config::load_from_file_reporting_dead_keys(&path).unwrap();
        assert_eq!(
            dead_keys,
            vec![
                "providers.example.cache_retentionn".to_string(),
                "providers.example.stream_idle_timeout_sec".to_string(),
            ]
        );
        assert!(config.providers["example"]
            .stream_idle_timeout_secs
            .is_none());
        assert!(config.providers["example"].cache_retention.is_none());
    }

    /// The published schema describes both written forms the loader accepts
    /// — a schema that said "object" alone would reject the bare flag a
    /// config tool validates against it.
    #[test]
    fn server_context_editing_schema_admits_the_flag_and_the_table() {
        let schema = serde_json::to_value(schemars::schema_for!(ServerContextEditing))
            .expect("schema serializes");
        let arms = schema["anyOf"]
            .as_array()
            .expect("an anyOf of the written forms");
        assert!(
            arms.iter().any(|a| a["type"] == "boolean"),
            "bare flag missing: {schema}"
        );
        assert!(
            arms.iter()
                .any(|a| a["type"] == "object" && a["properties"].get("enabled").is_some()),
            "table missing: {schema}"
        );
    }

    /// Both written forms parse, and an absent key is off.
    #[test]
    fn server_context_editing_accepts_the_bare_flag_and_the_table() {
        let parse = |body: &str| -> ServerContextEditing {
            #[derive(Deserialize)]
            struct Doc {
                #[serde(default)]
                server_context_editing: ServerContextEditing,
            }
            toml::from_str::<Doc>(body)
                .expect("parses")
                .server_context_editing
        };
        assert!(parse("server_context_editing = true").enabled);
        assert!(!parse("server_context_editing = false").enabled);
        assert!(parse("server_context_editing = { enabled = true }").enabled);
        assert!(parse("[server_context_editing]\nenabled = true").enabled);
        assert!(!parse("").enabled);
    }

    /// R8: the setting is reachable through the surface the model edits
    /// config with (`self_config` → `ConfigPatcher`, a deep-merge through the
    /// whole serde type), survives the write to disk, and survives a later
    /// edit of an unrelated field of the same provider.
    #[tokio::test]
    async fn server_context_editing_round_trips_through_the_config_patcher() {
        use crate::config::backup::ConfigBackup;
        use crate::config::patcher::{ConfigPatcher, PatchRequest};
        use crate::config::Config;

        let (_scratch, dir) = crate::utils::scratch::scratch_root();
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let path = dir.join("config.toml");
        Config::default().save_to_file(&path).expect("seed config");
        let shared = crate::sync_primitives::Arc::new(tokio::sync::RwLock::new(Config::default()));
        let patcher = ConfigPatcher::new(
            shared.clone(),
            path.clone(),
            ConfigBackup::new(dir.join("backups"), 10),
        );
        patcher.record_mtime();

        let patch = |value: serde_json::Value| PatchRequest {
            path: "providers.claude".to_string(),
            patch: value,
            health_check: false,
            dry_run: false,
        };
        let enabled = |config: &Config| config.providers["claude"].server_context_editing.enabled;

        let applied = patcher
            .apply(patch(serde_json::json!({
                "protocol": "anthropic",
                "models": ["claude-sonnet-4-6"],
                "server_context_editing": { "enabled": true },
            })))
            .await
            .expect("patch");
        assert!(applied.success);
        assert!(enabled(&*shared.read().await), "in memory");
        assert!(
            enabled(&Config::load_from_file(&path).expect("reload")),
            "on disk"
        );

        patcher
            .apply(patch(serde_json::json!({ "timeout_seconds": 90 })))
            .await
            .expect("unrelated patch");
        let reloaded = Config::load_from_file(&path).expect("reload");
        assert_eq!(reloaded.providers["claude"].timeout_seconds, 90);
        assert!(enabled(&reloaded), "an unrelated edit must not turn it off");
    }

    #[test]
    fn test_protocol_default() {
        let config = ProviderConfig::test_config("gpt-4o");
        assert_eq!(config.protocol(), "openai");
    }

    #[test]
    fn test_protocol_explicit() {
        let mut config = ProviderConfig::test_config("model");
        config.protocol = Some("anthropic".to_string());
        assert_eq!(config.protocol(), "anthropic");
    }

    #[test]
    fn test_protocol_without_provider_type() {
        let config = ProviderConfig {
            protocol: Some("anthropic".to_string()),
            models: vec!["claude-3-5-sonnet".to_string()],
            api_key: None,
            base_url: None,
            color: default_provider_color(),
            timeout_seconds: default_timeout_seconds(),
            enabled: default_provider_enabled(),
            max_tokens: None,
            context_window: None,
            temperature: None,
            top_p: None,
            top_k: None,
            frequency_penalty: None,
            presence_penalty: None,
            stop_sequences: None,
            thinking_level: None,
            media_resolution: None,
            repeat_penalty: None,
            system_prompt_mode: None,
            model_behavior: None,
            verified: false,
            service_tier: None,
            stream_idle_timeout_secs: None,
            cache_retention: None,
            response_format: None,
            parallel_tool_calls: None,
            seed: None,
            logprobs: None,
            top_logprobs: None,
            metadata_user_id: None,
            effort: None,
            server_context_editing: Default::default(),
            model_defs: vec![],
        };
        assert_eq!(config.protocol(), "anthropic");
    }

    #[test]
    fn test_protocol_defaults_to_openai() {
        let config = ProviderConfig {
            protocol: None,
            models: vec!["gpt-4".to_string()],
            api_key: None,
            base_url: None,
            color: default_provider_color(),
            timeout_seconds: default_timeout_seconds(),
            enabled: default_provider_enabled(),
            max_tokens: None,
            context_window: None,
            temperature: None,
            top_p: None,
            top_k: None,
            frequency_penalty: None,
            presence_penalty: None,
            stop_sequences: None,
            thinking_level: None,
            media_resolution: None,
            repeat_penalty: None,
            system_prompt_mode: None,
            model_behavior: None,
            verified: false,
            service_tier: None,
            stream_idle_timeout_secs: None,
            cache_retention: None,
            response_format: None,
            parallel_tool_calls: None,
            seed: None,
            logprobs: None,
            top_logprobs: None,
            metadata_user_id: None,
            effort: None,
            server_context_editing: Default::default(),
            model_defs: vec![],
        };
        assert_eq!(config.protocol(), "openai");
    }

    #[test]
    fn new_cycle3_fields_default_to_none() {
        let config = ProviderConfig::test_config("gpt-4o");
        assert!(config.seed.is_none());
        assert!(config.logprobs.is_none());
        assert!(config.top_logprobs.is_none());
    }

    #[test]
    fn cycle3_fields_deserialize_from_toml() {
        let toml_str = r#"
            protocol = "openai"
            models = ["gpt-4o"]
            seed = 42
            logprobs = true
            top_logprobs = 5
        "#;
        let cfg: ProviderConfig = toml::from_str(toml_str).expect("valid TOML");
        assert_eq!(cfg.seed, Some(42));
        assert_eq!(cfg.logprobs, Some(true));
        assert_eq!(cfg.top_logprobs, Some(5));
    }

    #[test]
    fn cycle3_fields_default_when_toml_omits_them() {
        let toml_str = r#"
            protocol = "openai"
            models = ["gpt-4o"]
        "#;
        let cfg: ProviderConfig = toml::from_str(toml_str).expect("valid TOML");
        assert!(cfg.seed.is_none());
        assert!(cfg.logprobs.is_none());
        assert!(cfg.top_logprobs.is_none());
    }

    #[test]
    fn cycle4_anthropic_fields_default_to_none() {
        let config = ProviderConfig::test_config("claude-opus-4-5");
        assert!(config.metadata_user_id.is_none());
        assert!(config.effort.is_none());
    }

    #[test]
    fn cycle4_anthropic_fields_deserialize_from_toml() {
        let toml_str = r#"
            protocol = "anthropic"
            models = ["claude-opus-4-5"]
            metadata_user_id = "user-abc123"
            effort = "high"
        "#;
        let cfg: ProviderConfig = toml::from_str(toml_str).expect("valid TOML");
        assert_eq!(cfg.metadata_user_id, Some("user-abc123".to_string()));
        assert_eq!(cfg.effort, Some("high".to_string()));
    }

    #[test]
    fn cycle4_anthropic_fields_omit_in_toml_yields_none() {
        let toml_str = r#"
            protocol = "anthropic"
            models = ["claude-opus-4-5"]
        "#;
        let cfg: ProviderConfig = toml::from_str(toml_str).expect("valid TOML");
        assert!(cfg.metadata_user_id.is_none());
        assert!(cfg.effort.is_none());
    }
}
