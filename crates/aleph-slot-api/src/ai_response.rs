//! Provider response types (for native `tool_use`).
//!
//! Pure DTOs returned by the provider contract: [`ProviderResponse`],
//! [`NativeToolCall`], [`StopReason`], [`TokenUsage`], [`TokenCost`]. The
//! single authoritative definition lives here; `alephcore` re-exports the
//! same types (one `TypeId`).

use crate::ai_reasoning::ReasoningReplay;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Structured response from an LLM provider
///
/// Replaces raw String return from the legacy `parse_response()` path.
/// Supports text-only responses (fallback) and native `tool_use` responses.
#[derive(Debug, Clone, Default)]
pub struct ProviderResponse {
    /// LLM text output (for non-tool responses, or thinking content)
    pub text: Option<String>,
    /// Native tool calls from the LLM
    pub tool_calls: Vec<NativeToolCall>,
    /// Thinking/reasoning process (extended thinking)
    pub thinking: Option<String>,
    /// Opaque signature accompanying the thinking content. Anthropic returns
    /// this and requires it to be replayed verbatim on subsequent turns when
    /// the same assistant message also contains `tool_use` blocks. `None` for
    /// providers that do not sign thinking output.
    pub thinking_signature: Option<String>,
    /// Request-bound reasoning replay policy attested by the response producer.
    /// `None` means that the producer did not identify a policy, so persisted
    /// thinking must be dropped rather than guessed from a later target.
    ///
    /// This is local producer attestation. `ProviderResponse` has no serde wire
    /// representation; provider parsers set this only after resolving a request.
    pub reasoning_replay: Option<ReasoningReplay>,
    /// Why the LLM stopped generating
    pub stop_reason: StopReason,
    /// Token usage statistics
    pub usage: Option<TokenUsage>,
    /// Set when a tool call's streamed arguments were non-empty but could not be
    /// parsed as JSON — the signature of a stream truncated mid-tool-call (the
    /// upstream closed the response body before the arguments JSON finished). A
    /// *complete* tool call always carries well-formed JSON, so this only fires
    /// on truncation. Carries a short diagnostic (`"<tool>: <parse error>"`).
    /// The consumer promotes it to a retryable transient error instead of
    /// executing the tool with empty `{}` args, which would surface as a
    /// misleading "missing field" validation error the model cannot fix.
    pub truncated_tool_call: Option<String>,
    /// The provider reported a fault (an Anthropic `error` SSE, an
    /// OpenAI-compatible in-band `{"error": ...}` chunk, a Responses
    /// `response.failed`) *after* content had already been emitted, **and that
    /// fault was how the stream ended**. The partial content is still returned
    /// — the user has already seen it and no candidate can un-show it — but the
    /// fault is **not** a success.
    ///
    /// Producer: `HttpProvider::execute_once`, via the one derivation
    /// (`TerminalFrames::classify`) and the one apply step
    /// (`http_provider::apply_fault`), which have two other answers this field
    /// deliberately cannot express: a hard `Err` when nothing usable came
    /// through, and a plain `Ok` when a `Done` frame *followed* the fault (the
    /// provider recovered and finished the turn, so charging it would open the
    /// breaker on a provider that is answering).
    /// Reader: the failover walk's `Ok(resp)` arm
    /// (`failover::provider::FailoverProvider::walk`), which records the
    /// attempt as a failed one — circuit strike, no `mark_healthy`, no route
    /// witness, and the provider's rate-pacing window left parked — rather
    /// than counting a faulted turn as a healthy round-trip.
    pub provider_error: Option<String>,
}

impl ProviderResponse {
    /// Create a text-only response (for fallback providers)
    #[must_use]
    pub fn text_only(text: String) -> Self {
        Self {
            text: Some(text),
            stop_reason: StopReason::EndTurn,
            ..Default::default()
        }
    }

    /// Whether this response contains native tool calls
    #[must_use]
    pub const fn has_tool_calls(&self) -> bool {
        !self.tool_calls.is_empty()
    }

    /// Extract text content (convenience for callers migrating from String return)
    #[must_use]
    pub fn text_content(&self) -> String {
        self.text.clone().unwrap_or_default()
    }

    pub fn validate_tool_calls(&self) -> std::result::Result<(), String> {
        let mut ids = std::collections::HashSet::with_capacity(self.tool_calls.len());
        for call in &self.tool_calls {
            if call.id.trim().is_empty() {
                return Err(format!("tool call '{}' has an empty call_id", call.name));
            }
            if !ids.insert(call.id.as_str()) {
                return Err(format!(
                    "provider returned duplicate tool call id '{}'",
                    call.id
                ));
            }
        }
        Ok(())
    }

    /// Validate response completeness — warns on missing usage or unknown stop reason
    pub fn validate(&self, protocol_name: &str) {
        if self.usage.is_none() {
            tracing::warn!(
                protocol = protocol_name,
                "Provider response missing usage data"
            );
        }
        if self.stop_reason == StopReason::Unknown {
            tracing::warn!(
                protocol = protocol_name,
                "Provider response has Unknown stop_reason"
            );
        }
    }
}

/// A native tool call from the LLM
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeToolCall {
    /// Provider-assigned ID (used for `tool_result` passback)
    pub id: String,
    /// Tool name
    pub name: String,
    /// Tool arguments as JSON
    pub arguments: Value,
    /// Gemini 3 `thoughtSignature` — an opaque token the model attaches to a
    /// `functionCall` and requires replayed verbatim on later turns to keep its
    /// reasoning chain intact. `None` for providers that do not sign tool calls
    /// (Anthropic, `OpenAI`, older Gemini). `#[serde(default)]` keeps sessions
    /// persisted before this field deserializable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

/// Why the LLM stopped generating
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum StopReason {
    /// LLM finished its response naturally
    #[default]
    EndTurn,
    /// LLM wants to call a tool
    ToolUse,
    /// Hit `max_tokens` limit
    MaxTokens,
    /// Entire context window exhausted mid-generation (Anthropic
    /// `model_context_window_exceeded`). Distinct from [`Self::MaxTokens`]:
    /// the output cap was not the limiter — the *prompt + output* filled the
    /// model's context window, so retrying with more appended messages can
    /// only re-hit the wall. Recovery is compaction, not a resume nudge.
    ContextWindowExceeded,
    /// Stop sequence encountered
    StopSequence,
    /// Turn paused (e.g. for multi-turn reasoning)
    PauseTurn,
    /// Content refused (safety/policy)
    Refusal,
    /// Sensitive content detected
    Sensitive,
    /// Unknown or unsupported stop reason
    Unknown,
}

/// Token cost information
#[derive(Debug, Clone, Default)]
pub struct TokenCost {
    /// Cost per million input tokens
    pub input_cost_per_million: f64,
    /// Cost per million output tokens
    pub output_cost_per_million: f64,
}

impl TokenCost {
    #[must_use]
    pub fn calculate(&self, usage: &TokenUsage) -> f64 {
        let input_cost = f64::from(usage.input_tokens) * self.input_cost_per_million / 1_000_000.0;
        let output_cost =
            f64::from(usage.output_tokens) * self.output_cost_per_million / 1_000_000.0;
        input_cost + output_cost
    }
}

/// Token usage statistics
#[derive(Debug, Clone, Default)]
pub struct TokenUsage {
    pub input_tokens: u32,
    /// Total generated tokens, including any separately reported reasoning.
    pub output_tokens: u32,
    pub cache_read_tokens: Option<u32>,
    /// Anthropic `cache_creation_input_tokens`: tokens written *into* the
    /// prompt cache on this call. Cost-relevant for Stage J fork-branch
    /// decision-making.
    pub cache_creation_tokens: Option<u32>,
    /// Thinking/reasoning tokens consumed (Gemini `thoughtsTokenCount`)
    pub thinking_tokens: Option<u32>,
    /// Cost information (input cost, output cost)
    pub cost: Option<TokenCost>,
}

impl TokenUsage {
    /// Share of input tokens served from the prompt cache, in `[0.0, 1.0]`.
    ///
    /// Returns `None` when no cache information is available (`cache_read_tokens`
    /// is `None`) or when both prompt counters are zero. `Some(0.0)` indicates an
    /// observed cold miss, distinct from "provider didn't report cache stats".
    ///
    /// # Disjoint-counters invariant
    ///
    /// Every field of this struct is **disjoint**: `input_tokens` never
    /// includes `cache_read_tokens` or `cache_creation_tokens`, so the full
    /// prompt is always their sum. That is a *post-condition of the protocol
    /// adapters*, not something inferred here — each adapter knows its own wire
    /// contract and normalizes at the source:
    ///
    /// - **Anthropic** reports disjoint counters natively.
    /// - **`OpenAI` / `DeepSeek` / Volcengine / Moonshot** report `prompt_tokens`
    ///   as the *total* (cached included), so `openai_chat/sse.rs` and
    ///   `openai_responses/mod.rs` subtract the cached portion.
    /// - **Gemini** reports an overlapping `promptTokenCount`, so `gemini/sse.rs`
    ///   subtracts `cachedContentTokenCount`.
    ///
    /// Normalizing at the source is what lets the pricing layer bill `input`,
    /// `cache_read` and `cache_creation` additively without double-counting.
    /// The previous code instead *guessed* the convention from the magnitudes
    /// (`cache_read > input ⇒ Anthropic`), which silently misclassified every
    /// Anthropic turn whose cached prefix was smaller than its fresh input.
    #[must_use]
    pub fn cache_hit_ratio(&self) -> Option<f64> {
        // The formula lives in `aleph_protocol::cache_hit_ratio` — the single
        // source every consumer (TUI status bar, Panel Usage, this method)
        // delegates to, so no UI can drift into its own denominator.
        aleph_protocol::cache_hit_ratio(
            u64::from(self.input_tokens),
            self.cache_read_tokens.map(u64::from),
        )
    }

    /// Ground-truth size of the prompt actually sent over the wire (system +
    /// tools + all messages), in tokens, as reported by the provider.
    ///
    /// This is the value to calibrate a heuristic token estimator against. It
    /// folds the cached and cache-creation portions back in so the figure is
    /// the *full* prompt, not just the billed-fresh subset — otherwise a warm
    /// cache hit (where Anthropic reports a tiny `input_tokens`) would look like
    /// the prompt suddenly shrank tenfold.
    ///
    /// Relies on the disjoint-counters invariant documented on
    /// [`TokenUsage::cache_hit_ratio`]: the adapters have already normalized
    /// every protocol so the three prompt counters never overlap. The full
    /// prompt is therefore their sum, unconditionally.
    ///
    /// Returns 0 when the provider reported no usage (all counters zero).
    #[must_use]
    pub fn prompt_tokens_total(&self) -> u64 {
        u64::from(self.input_tokens)
            .saturating_add(u64::from(self.cache_read_tokens.unwrap_or(0)))
            .saturating_add(u64::from(self.cache_creation_tokens.unwrap_or(0)))
    }

    /// Full prompt plus total generated tokens for this request. This is the
    /// current context occupancy, independent of the run's accumulated usage.
    #[must_use]
    pub fn context_occupancy_tokens(&self) -> u64 {
        self.prompt_tokens_total()
            .saturating_add(u64::from(self.output_tokens))
    }
}

/// A presence-aware usage observation.
///
/// Providers report token counters across several frames, and the *presence* of
/// a field carries meaning that a plain number cannot:
///
/// * an absent field means "not reported (yet)" — keep whatever the same
///   attempt already observed;
/// * an explicit zero means "reported, and it is zero" — it replaces the
///   earlier value.
///
/// A single merged [`TokenUsage`] cannot express that difference (its
/// counters are plain `u32`s and its optional fields collapse "absent" and
/// "zero" into the same `None`/`Some(0)` split only by accident), so the
/// protocol adapters report [`UsageUpdate`] observations and the consumer
/// merges them.
///
/// The reasoning accounting is stated explicitly rather than inferred:
/// OpenAI, Anthropic and DeepSeek count reasoning *inside* their output
/// counter, while Gemini reports `thoughtsTokenCount` disjoint from
/// `candidatesTokenCount`. Inferring that from magnitudes (the old
/// heuristic) mis-bills whichever provider happens to think harder than it
/// speaks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageUpdate {
    /// Prompt tokens exactly as reported by the provider.
    pub input_tokens: Option<u32>,
    /// Whether the provider's prompt counter includes its cache-read tokens.
    pub input_includes_cache_read: bool,
    /// Output tokens exactly as the provider reported them.
    pub output_tokens: Option<u32>,
    /// Prompt tokens served from the provider's cache.
    pub cache_read_tokens: Option<u32>,
    /// Prompt tokens written into the provider's cache.
    pub cache_creation_tokens: Option<u32>,
    /// Reasoning / thinking tokens (Gemini `thoughtsTokenCount`, OpenAI
    /// `completion_tokens_details.reasoning_tokens`).
    pub thinking_tokens: Option<u32>,
    /// `true` when the provider's output counter already contains the
    /// reasoning tokens (OpenAI, Anthropic, DeepSeek); `false` when the
    /// reasoning counter is disjoint from it (Gemini).
    pub reasoning_included_in_output: bool,
    /// Model identifier reported by the provider for this response.
    pub reported_model: Option<String>,
}

impl UsageUpdate {
    /// Whether this frame reports any count, including an explicit zero.
    #[must_use]
    pub fn has_token_counts(&self) -> bool {
        self.input_tokens.is_some()
            || self.output_tokens.is_some()
            || self.cache_read_tokens.is_some()
            || self.cache_creation_tokens.is_some()
            || self.thinking_tokens.is_some()
    }

    /// Fold a later observation into this one, field by field.
    ///
    /// A field the later observation actually reported replaces the earlier
    /// value — including an explicit zero, which is a reported value and not
    /// an absence. A field it did not report leaves the earlier value alone.
    ///
    /// The reasoning accounting is adopted only together with an output or
    /// thinking counter: a cache-only frame must not reset it, and neither
    /// must an observation that carries no usage at all.
    pub fn merge(&mut self, next: Self) {
        if next.input_tokens.is_some() {
            self.input_tokens = next.input_tokens;
            self.input_includes_cache_read = next.input_includes_cache_read;
        }
        if next.output_tokens.is_some() {
            self.output_tokens = next.output_tokens;
        }
        if next.cache_read_tokens.is_some() {
            self.cache_read_tokens = next.cache_read_tokens;
        }
        if next.cache_creation_tokens.is_some() {
            self.cache_creation_tokens = next.cache_creation_tokens;
        }
        if next.thinking_tokens.is_some() {
            self.thinking_tokens = next.thinking_tokens;
        }
        if next.output_tokens.is_some() || next.thinking_tokens.is_some() {
            self.reasoning_included_in_output = next.reasoning_included_in_output;
        }
        if next.reported_model.is_some() {
            self.reported_model = next.reported_model;
        }
    }

    /// The normalized usage this observation (and everything merged into it)
    /// describes.
    ///
    /// `output_tokens` in the result is the **total generated** count: for a
    /// protocol whose reasoning counter is disjoint from the output counter
    /// (Gemini) the reasoning tokens are added, for one that folds them into
    /// it (OpenAI, Anthropic) they are not. The reasoning detail itself stays
    /// available in `thinking_tokens`.
    #[must_use]
    pub fn token_usage(&self) -> TokenUsage {
        let output = self.output_tokens.unwrap_or(0);
        let thinking = self.thinking_tokens.unwrap_or(0);
        let output_tokens = if self.reasoning_included_in_output {
            output
        } else {
            output.saturating_add(thinking)
        };
        let input = self.input_tokens.unwrap_or(0);
        let input_tokens = if self.input_includes_cache_read {
            input.saturating_sub(self.cache_read_tokens.unwrap_or(0))
        } else {
            input
        };
        TokenUsage {
            input_tokens,
            output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_creation_tokens: self.cache_creation_tokens,
            thinking_tokens: self.thinking_tokens,
            cost: None,
        }
    }

    /// Adapt a normalized legacy delta. Its required zero-valued input and
    /// output counters mean no update, as in the original delta merge contract.
    #[must_use]
    pub fn from_legacy(usage: &TokenUsage) -> Self {
        Self {
            input_tokens: (usage.input_tokens != 0).then_some(usage.input_tokens),
            input_includes_cache_read: false,
            output_tokens: (usage.output_tokens != 0).then_some(usage.output_tokens),
            cache_read_tokens: usage.cache_read_tokens,
            cache_creation_tokens: usage.cache_creation_tokens,
            thinking_tokens: usage.thinking_tokens,
            reasoning_included_in_output: true,
            reported_model: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_provider_response_text_only() {
        let resp = ProviderResponse::text_only("hello".to_string());
        assert_eq!(resp.text.as_deref(), Some("hello"));
        assert!(!resp.has_tool_calls());
        assert_eq!(resp.stop_reason, StopReason::EndTurn);
        assert_eq!(resp.text_content(), "hello");
    }

    #[test]
    fn test_provider_response_with_tool_calls() {
        let resp = ProviderResponse {
            tool_calls: vec![NativeToolCall {
                thought_signature: None,
                id: "call_123".into(),
                name: "search".into(),
                arguments: serde_json::json!({"query": "test"}),
            }],
            stop_reason: StopReason::ToolUse,
            ..Default::default()
        };
        assert!(resp.has_tool_calls());
        assert_eq!(resp.tool_calls[0].name, "search");
        assert_eq!(resp.stop_reason, StopReason::ToolUse);
    }

    #[test]
    fn validate_tool_calls_rejects_duplicate_ids() {
        let call = NativeToolCall {
            id: "call_123".into(),
            name: "search".into(),
            arguments: serde_json::json!({}),
            thought_signature: None,
        };
        let response = ProviderResponse {
            tool_calls: vec![call.clone(), call],
            ..Default::default()
        };
        assert_eq!(
            response.validate_tool_calls().unwrap_err(),
            "provider returned duplicate tool call id 'call_123'"
        );
    }

    #[test]
    fn validate_tool_calls_rejects_empty_ids() {
        let response = ProviderResponse {
            tool_calls: vec![NativeToolCall {
                id: "  ".into(),
                name: "search".into(),
                arguments: serde_json::json!({}),
                thought_signature: None,
            }],
            ..Default::default()
        };
        assert_eq!(
            response.validate_tool_calls().unwrap_err(),
            "tool call 'search' has an empty call_id"
        );
    }

    #[test]
    fn test_provider_response_default() {
        let resp = ProviderResponse::default();
        assert!(resp.text.is_none());
        assert!(!resp.has_tool_calls());
        assert_eq!(resp.stop_reason, StopReason::EndTurn);
        assert!(resp.usage.is_none());
        assert_eq!(resp.text_content(), "");
    }

    #[test]
    fn token_usage_carries_cache_creation_tokens() {
        let usage = TokenUsage {
            input_tokens: 100,
            output_tokens: 50,
            cache_read_tokens: Some(80),
            cache_creation_tokens: Some(20),
            thinking_tokens: None,
            cost: None,
        };
        assert_eq!(usage.cache_creation_tokens, Some(20));
    }

    /// The disjoint-counters invariant: a 100-token prompt with 80 cached
    /// reaches this struct as `input=20, cache_read=80` on EVERY protocol —
    /// Anthropic natively, OpenAI/Gemini because their adapters subtract at
    /// the source. The denominator is therefore always the sum.
    ///
    /// The old code guessed the convention from magnitudes (`cache_read > input
    /// ⇒ disjoint`) and had two tests here, one per "shape". The OpenAI shape
    /// (`input=100, cache_read=80`, i.e. cached counted twice) is no longer a
    /// state any adapter can produce.
    #[test]
    fn cache_hit_ratio_uses_disjoint_prompt_total() {
        let usage = TokenUsage {
            input_tokens: 20,
            cache_read_tokens: Some(80),
            ..Default::default()
        };
        let ratio = usage.cache_hit_ratio().expect("ratio present");
        assert!((ratio - 0.8).abs() < 1e-9, "expected 0.8, got {ratio}");
    }

    /// 100% hit: the whole prompt came from cache, so the fresh input is 0.
    /// (Under the old magnitude heuristic this arrived as `input == cache_read`,
    /// which that branch could not distinguish from a 50% hit.)
    #[test]
    fn cache_hit_ratio_full_hit() {
        let usage = TokenUsage {
            input_tokens: 0,
            cache_read_tokens: Some(100),
            ..Default::default()
        };
        assert_eq!(usage.cache_hit_ratio(), Some(1.0));
    }

    /// Reported zero hits is distinct from "provider did not report cache".
    #[test]
    fn cache_hit_ratio_zero_hits_returns_some_zero() {
        let usage = TokenUsage {
            input_tokens: 50,
            cache_read_tokens: Some(0),
            ..Default::default()
        };
        assert_eq!(usage.cache_hit_ratio(), Some(0.0));
    }

    /// Provider that doesn't report cache stats at all yields None.
    #[test]
    fn cache_hit_ratio_unknown_when_field_absent() {
        let usage = TokenUsage {
            input_tokens: 50,
            cache_read_tokens: None,
            ..Default::default()
        };
        assert_eq!(usage.cache_hit_ratio(), None);
    }

    /// Defensive: both counters zero must not divide by zero.
    #[test]
    fn cache_hit_ratio_handles_empty_prompt() {
        let usage = TokenUsage {
            input_tokens: 0,
            cache_read_tokens: Some(0),
            ..Default::default()
        };
        assert_eq!(usage.cache_hit_ratio(), Some(0.0));
    }

    /// A 1000-token OpenAI prompt with 800 cached arrives normalized
    /// (`input=200, cache_read=800`) and sums back to the true prompt size.
    #[test]
    fn prompt_tokens_total_normalized_openai() {
        let usage = TokenUsage {
            input_tokens: 200,
            cache_read_tokens: Some(800),
            ..Default::default()
        };
        assert_eq!(usage.prompt_tokens_total(), 1000);
    }

    /// Anthropic warm-cache shape: input excludes cached + creation; sum all three
    /// so a cache hit doesn't make the prompt look like it shrank.
    #[test]
    fn prompt_tokens_total_anthropic_warm_cache() {
        let usage = TokenUsage {
            input_tokens: 50,
            cache_read_tokens: Some(9000),
            cache_creation_tokens: Some(150),
            ..Default::default()
        };
        assert_eq!(usage.prompt_tokens_total(), 50 + 9000 + 150);
    }

    /// Anthropic cold-start: cache_read==0, large cache_creation, input is the rest.
    /// Folds creation in (input + creation = full prompt).
    #[test]
    fn prompt_tokens_total_anthropic_cold_start() {
        let usage = TokenUsage {
            input_tokens: 2000,
            cache_read_tokens: Some(0),
            cache_creation_tokens: Some(500),
            ..Default::default()
        };
        assert_eq!(usage.prompt_tokens_total(), 2500);
    }

    /// No cache info at all: prompt total is just input_tokens.
    #[test]
    fn prompt_tokens_total_no_cache() {
        let usage = TokenUsage {
            input_tokens: 1234,
            ..Default::default()
        };
        assert_eq!(usage.prompt_tokens_total(), 1234);
    }

    #[test]
    fn context_occupancy_folds_prompt_plus_output_anthropic_shape() {
        // Anthropic reports disjoint counters natively.
        let u = TokenUsage {
            input_tokens: 100,
            output_tokens: 40,
            cache_read_tokens: Some(900),
            cache_creation_tokens: Some(50),
            thinking_tokens: None,
            cost: None,
        };
        // prompt = 100 + 900 + 50 = 1050; + output 40 = 1090
        assert_eq!(u.context_occupancy_tokens(), 1090);
    }

    #[test]
    fn context_occupancy_no_double_count_normalized_openai() {
        // A 1000-token OpenAI prompt with 200 cached, normalized at the adapter
        // to disjoint counters.
        let u = TokenUsage {
            input_tokens: 800,
            output_tokens: 30,
            cache_read_tokens: Some(200),
            cache_creation_tokens: None,
            thinking_tokens: None,
            cost: None,
        };
        // prompt = 800 + 200 = 1000; + output 30 = 1030
        assert_eq!(u.context_occupancy_tokens(), 1030);
    }

    #[test]
    fn context_occupancy_counts_normalized_gemini_output() {
        let u = TokenUsage {
            input_tokens: 100,
            output_tokens: 105,
            thinking_tokens: Some(100),
            ..Default::default()
        };
        assert_eq!(u.context_occupancy_tokens(), 205);
    }

    #[test]
    fn context_occupancy_avoids_double_counting_openai_reasoning() {
        // OpenAI o-series: output_tokens already includes reasoning_tokens.
        let u = TokenUsage {
            input_tokens: 100,
            output_tokens: 1000,
            cache_read_tokens: None,
            cache_creation_tokens: None,
            thinking_tokens: Some(200),
            cost: None,
        };
        // prompt 100 + output 1000 (already contains reasoning) = 1100
        assert_eq!(u.context_occupancy_tokens(), 1100);
    }

    #[test]
    fn context_occupancy_no_thinking_falls_back_to_output() {
        let u = TokenUsage {
            input_tokens: 100,
            output_tokens: 40,
            cache_read_tokens: None,
            cache_creation_tokens: None,
            thinking_tokens: None,
            cost: None,
        };
        assert_eq!(u.context_occupancy_tokens(), 140);
    }

    // ── UsageUpdate: presence-aware merge semantics ─────────────────────────

    /// Gemini reports `thoughtsTokenCount` disjoint from `candidatesTokenCount`.
    /// The prompt is 1000, the visible output 120 and the reasoning 80, so the
    /// call occupies 1200 context tokens (the reasoning joins the context).
    #[test]
    fn gemini_disjoint_reasoning_occupies_prompt_plus_generated() {
        let update = UsageUpdate {
            input_tokens: Some(1_000),
            input_includes_cache_read: true,
            output_tokens: Some(120),
            cache_read_tokens: None,
            cache_creation_tokens: None,
            thinking_tokens: Some(80),
            reasoning_included_in_output: false,
            reported_model: None,
        };
        let usage = update.token_usage();
        assert_eq!(
            usage.output_tokens, 200,
            "total generated = visible + reasoning"
        );
        assert_eq!(usage.thinking_tokens, Some(80));
        assert_eq!(usage.context_occupancy_tokens(), 1200);
    }

    /// OpenAI counts reasoning *inside* `completion_tokens`: the same 1000/120/80
    /// shape occupies 1120 context tokens, not 1200.
    #[test]
    fn openai_included_reasoning_occupies_prompt_plus_output_only() {
        let update = UsageUpdate {
            input_tokens: Some(1_000),
            input_includes_cache_read: true,
            output_tokens: Some(120),
            cache_read_tokens: None,
            cache_creation_tokens: None,
            thinking_tokens: Some(80),
            reasoning_included_in_output: true,
            reported_model: None,
        };
        let usage = update.token_usage();
        assert_eq!(
            usage.output_tokens, 120,
            "reasoning is already inside the output"
        );
        assert_eq!(usage.thinking_tokens, Some(80));
        assert_eq!(usage.context_occupancy_tokens(), 1120);
    }

    /// A later observation replaces only the fields it actually reported; an
    /// explicit zero is a reported value, an absent field is not.
    #[test]
    fn merge_keeps_absent_fields_and_honours_explicit_zero() {
        let mut acc = UsageUpdate {
            input_tokens: Some(42),
            input_includes_cache_read: false,
            output_tokens: Some(12),
            cache_read_tokens: None,
            cache_creation_tokens: None,
            thinking_tokens: None,
            reasoning_included_in_output: false,
            reported_model: None,
        };
        acc.merge(UsageUpdate {
            input_tokens: None,
            output_tokens: Some(0),
            ..Default::default()
        });
        assert_eq!(acc.input_tokens, Some(42), "input was not reported again");
        assert_eq!(
            acc.output_tokens,
            Some(0),
            "explicit zero replaces the old value"
        );
        assert_eq!(
            acc.cache_read_tokens, None,
            "absent cache field stays absent"
        );
        let usage = acc.token_usage();
        assert_eq!(usage.input_tokens, 42);
        assert_eq!(usage.output_tokens, 0);
        assert_eq!(usage.cache_read_tokens, None);
    }

    /// Candidates and thoughts arriving on distinct frames still add up to the
    /// full generated count.
    #[test]
    fn merge_across_frames_yields_total_generated() {
        let mut acc = UsageUpdate {
            input_tokens: Some(1_000),
            input_includes_cache_read: true,
            output_tokens: Some(120),
            ..Default::default()
        };
        acc.merge(UsageUpdate {
            cache_read_tokens: Some(400),
            thinking_tokens: Some(80),
            ..Default::default()
        });
        let usage = acc.token_usage();
        assert_eq!(usage.input_tokens, 600);
        assert_eq!(usage.cache_read_tokens, Some(400));
        assert_eq!(usage.output_tokens, 200);
        assert_eq!(usage.context_occupancy_tokens(), 1200);
    }

    /// The reasoning accounting is adopted with the observation that carries
    /// an output or thinking counter, and never by a cache-only frame.
    #[test]
    fn merge_keeps_reasoning_accounting_until_a_counter_arrives() {
        let mut acc = UsageUpdate {
            input_tokens: Some(10),
            input_includes_cache_read: false,
            output_tokens: Some(20),
            cache_read_tokens: None,
            cache_creation_tokens: None,
            thinking_tokens: None,
            reasoning_included_in_output: true,
            reported_model: None,
        };
        acc.merge(UsageUpdate {
            cache_read_tokens: Some(5),
            ..Default::default()
        });
        assert!(acc.reasoning_included_in_output);
        acc.merge(UsageUpdate {
            output_tokens: Some(30),
            reasoning_included_in_output: false,
            ..Default::default()
        });
        assert!(!acc.reasoning_included_in_output);
    }

    /// Missing counters stay zero instead of being invented, and the generated
    /// sum saturates instead of wrapping.
    #[test]
    fn missing_counters_and_overflow_are_safe() {
        let empty = UsageUpdate::default();
        let usage = empty.token_usage();
        assert_eq!(usage.input_tokens, 0);
        assert_eq!(usage.output_tokens, 0);
        assert_eq!(usage.cache_read_tokens, None);

        let huge = UsageUpdate {
            input_tokens: Some(u32::MAX),
            input_includes_cache_read: false,
            output_tokens: Some(u32::MAX),
            cache_read_tokens: Some(u32::MAX),
            cache_creation_tokens: None,
            thinking_tokens: Some(u32::MAX),
            reasoning_included_in_output: false,
            reported_model: None,
        };
        let usage = huge.token_usage();
        assert_eq!(usage.output_tokens, u32::MAX, "saturating, never wrapping");
        assert_eq!(usage.context_occupancy_tokens(), u64::from(u32::MAX) * 3);
    }
}
