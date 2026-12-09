//! Stream-first delta types for provider protocol layer
//!
//! # Overview
//!
//! This module provides:
//! - [`ProviderDelta`] — individual streaming event from a provider
//! - [`DeltaCollector`] — accumulates deltas into a [`ProviderResponse`]
//! - [`IndexIdTracker`] — maps u64 stream index → String id (for OpenAI/Anthropic streaming)
//! - [`DeltaSink`] — observer trait for reactive consumers
//! - [`response_to_delta_stream`] / `response_to_delta_stream_result` — bridge from non-streaming responses
//!
//! # Error Semantics
//!
//! - `ProviderDelta::Error(msg)` — provider-level semantic error (Anthropic error SSE,
//!   `OpenAI` response.failed). The stream may continue after this event.
//! - `Result::Err` wrapping a delta — infrastructure failure (HTTP disconnect, invalid SSE).
//!   The stream is broken and no further deltas should be expected.

use crate::providers::adapter::{
    NativeToolCall, ProviderResponse, StopReason, TokenCost, TokenUsage, UsageUpdate,
};
use futures::stream::{self, BoxStream};
use serde_json::Value;
use std::collections::HashMap;
use tracing::warn;

// =============================================================================
// ProviderDelta
// =============================================================================

use aleph_slot_api::ai_delta::collect_response_deltas;
pub(crate) use aleph_slot_api::ai_delta::replay_response_to_sink;
pub use aleph_slot_api::ai_delta::{DeltaSink, NoopSink, ProviderDelta};

/// True when the queue holds a terminal delta — a successful [`ProviderDelta::Done`]
/// or a provider-reported [`ProviderDelta::Error`].
///
/// Used by the `OpenAI` protocol unfolds at HTTP-stream end to distinguish a
/// properly terminated stream from a mid-stream drop (connection closed before
/// any terminal signal), which must surface as a transient error instead of a
/// silently truncated turn (`DeltaCollector` defaults the stop reason to
/// `EndTurn`).
pub(crate) fn has_terminal_delta(
    pending: &std::collections::VecDeque<crate::error::Result<ProviderDelta>>,
) -> bool {
    pending
        .iter()
        .any(|d| matches!(d, Ok(ProviderDelta::Done(_)) | Ok(ProviderDelta::Error(_))))
}

// =============================================================================
// DeltaCollector
// =============================================================================

/// A tool call accumulating across delta events inside [`DeltaCollector`].
///
/// `args` grows as `ToolCallArgDelta` fragments arrive; `signature` is set once
/// at `ToolCallStart` (Gemini 3 `thoughtSignature`, `None` for other providers).
#[derive(Debug, Default)]
struct PendingToolCall {
    id: String,
    name: String,
    /// Accumulated argument JSON fragments.
    args: String,
    /// Gemini 3 `thoughtSignature`, when the provider supplied one.
    signature: Option<String>,
}

/// Accumulates [`ProviderDelta`] events into a [`ProviderResponse`].
///
/// Tool calls are stored as an ordered `Vec<PendingToolCall>` to preserve
/// insertion order, which matches the order the model declared them.
#[derive(Debug, Default)]
pub struct DeltaCollector {
    text: String,
    thinking: String,
    thinking_signature: String,
    tool_calls: Vec<PendingToolCall>,
    /// Accumulated usage observations. Presence-aware: each field keeps the
    /// last *reported* value (an explicit zero included) and an unreported
    /// field leaves the previous observation alone.
    usage: Option<UsageUpdate>,
    reported_model: Option<String>,
    /// Cost carried by a legacy usage observation, if any.
    usage_cost: Option<TokenCost>,
    stop_reason: StopReason,
}

impl DeltaCollector {
    /// Create a new empty collector
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Push one delta event into the collector
    pub fn push(&mut self, delta: ProviderDelta) {
        match delta {
            ProviderDelta::TextDelta(s) => self.text.push_str(&s),
            ProviderDelta::ThinkingDelta(s) => self.thinking.push_str(&s),
            ProviderDelta::ThinkingSignatureDelta(s) => self.thinking_signature.push_str(&s),
            ProviderDelta::ToolCallStart {
                id,
                name,
                signature,
            } => {
                // Only add if not already tracked (idempotent start)
                if !self.tool_calls.iter().any(|tc| tc.id == id) {
                    self.tool_calls.push(PendingToolCall {
                        id,
                        name,
                        args: String::new(),
                        signature,
                    });
                }
            }
            ProviderDelta::ToolCallArgDelta { id, delta } => {
                if let Some(entry) = self.tool_calls.iter_mut().find(|tc| tc.id == id) {
                    entry.args.push_str(&delta);
                }
            }
            ProviderDelta::ToolCallArgsComplete { id, arguments } => {
                // Authoritative terminal copy of the arguments: replace the
                // accumulated fragments (which may be truncated). Ignore an
                // empty payload so backends that send a blank `done` and rely
                // on the streamed fragments keep the accumulated value.
                if !arguments.is_empty() {
                    if let Some(entry) = self.tool_calls.iter_mut().find(|tc| tc.id == id) {
                        entry.args = arguments;
                    }
                }
            }
            ProviderDelta::ToolCallEnd { .. } => {
                // No state change needed; presence in tool_calls list is sufficient
            }
            ProviderDelta::Usage(u) => {
                // Legacy, already-normalized observation: fold it in through the
                // presence-aware merge, which reproduces the legacy merge for
                // legacy shapes.
                self.merge_usage_update(UsageUpdate::from_legacy(&u));
                let cost = u.cost;
                if cost.is_some() {
                    self.usage_cost = cost;
                }
            }
            ProviderDelta::UsageUpdate(mut update) => {
                if let Some(model) = update
                    .reported_model
                    .take()
                    .filter(|model| !model.trim().is_empty())
                {
                    self.reported_model = Some(model);
                }
                if update.has_token_counts() {
                    self.merge_usage_update(update);
                }
            }
            ProviderDelta::Done(reason) => self.stop_reason = reason,
            ProviderDelta::Error(_) => {
                // Error deltas are observed by DeltaSink consumers; the collector
                // ignores them because a fault is not content. The owner of the
                // stream (`HttpProvider::execute_once`) captures the first one and
                // decides its fate in one place (`TerminalFrames::classify`): a
                // hard `Err` when nothing usable arrived, a park on
                // `ProviderResponse::provider_error` when it ended a stream that
                // had already emitted content, or nothing at all when a `Done`
                // followed it. It is never simply dropped.
            }
        }
    }

    /// Fold one usage observation into the accumulator.
    fn merge_usage_update(&mut self, next: UsageUpdate) {
        match self.usage.as_mut() {
            Some(acc) => acc.merge(next),
            None => self.usage = Some(next),
        }
    }

    /// Model identifier observed on this response's usage frames.
    pub(crate) fn reported_model(&self) -> Option<&str> {
        self.reported_model.as_deref()
    }

    pub(crate) fn usage_snapshot(&self) -> Option<TokenUsage> {
        let mut usage = self.usage.as_ref()?.token_usage();
        usage.cost = self.usage_cost.clone();
        Some(usage)
    }

    /// Consume the collector and produce a [`ProviderResponse`].
    ///
    /// Malformed tool arguments are handled gracefully: if `serde_json::from_str`
    /// fails, a salvage pass (`salvage_malformed_args`) first repairs the
    /// *emission defects* models are known to produce (raw control characters
    /// inside string literals, invalid escape sequences, trailing commas) and
    /// retries the parse. Only when the payload is still unparseable — the
    /// signature of genuine mid-stream truncation — is a warning logged
    /// and an empty object
    /// `Value::Object({})` returned with `truncated_tool_call` flagged, so the
    /// consumer promotes the turn to a retryable transient error.
    #[must_use]
    pub fn finish(mut self) -> ProviderResponse {
        let usage_cost = self.usage_cost.take();
        // First non-empty-but-unparseable tool call: the signature of a stream
        // truncated mid-arguments (a complete tool call is always well-formed
        // JSON). Surfaced on the response so the consumer can promote it to a
        // retryable error rather than executing the tool with empty `{}` args.
        let mut truncated_tool_call: Option<String> = None;
        let mut tool_calls: Vec<NativeToolCall> = self
            .tool_calls
            .into_iter()
            .map(|tc| {
                let PendingToolCall {
                    id,
                    name,
                    args: raw_args,
                    signature,
                } = tc;
                // Empty input must be an empty object {}, not an empty string ""
                // Anthropic API requires tool_use.input to be a valid dictionary
                let arguments = if raw_args.is_empty() {
                    Value::Object(serde_json::Map::new())
                } else {
                    match serde_json::from_str::<Value>(&raw_args) {
                        Ok(v) => v,
                        Err(e) => match salvage_malformed_args(&raw_args) {
                            Some(v) if !crate::tools::protected_input::is_protected(&name, &v) => {
                                warn!(
                                    tool_id = %id,
                                    tool_name = %name,
                                    error = %e,
                                    "Malformed tool arguments salvaged by emission-defect repair"
                                );
                                v
                            }
                            _ => {
                                warn!(
                                    tool_id = %id,
                                    tool_name = %name,
                                    error = %e,
                                    "Malformed tool arguments — defaulting to empty object ((the tool layer will report missing fields))"
                                );
                                truncated_tool_call
                                    .get_or_insert_with(|| format!("{name}: {e}"));
                                Value::Object(serde_json::Map::new())
                            }
                        },
                    }
                };
                NativeToolCall {
                    id,
                    name,
                    arguments,
                    thought_signature: signature,
                }
            })
            .collect();

        if tool_calls.is_empty() && !self.text.is_empty() {
            if let Some(mut tc) = Self::parse_json_tool_call(&self.text) {
                if let Some(projected) =
                    crate::tools::protected_input::project_arguments(&tc.name, &tc.arguments)
                {
                    tc.arguments = projected;
                }
                tool_calls.push(tc);
                self.text.clear();
            }
        }

        ProviderResponse {
            text: if self.text.is_empty() {
                None
            } else {
                Some(self.text)
            },
            thinking: if self.thinking.is_empty() {
                None
            } else {
                Some(self.thinking)
            },
            thinking_signature: if self.thinking_signature.is_empty() {
                None
            } else {
                Some(self.thinking_signature)
            },
            tool_calls,
            usage: self.usage.map(|acc| {
                let mut usage = acc.token_usage();
                usage.cost = usage_cost;
                usage
            }),
            stop_reason: self.stop_reason,
            truncated_tool_call,
            // The collector drops `ProviderDelta::Error` (see `push`); the
            // caller that owns the stream captures it and sets this field.
            provider_error: None,
            reasoning_replay: None,
        }
    }

    /// Parse a JSON action wrapper (used by non-native-tool providers) into a
    /// [`NativeToolCall`].  The expected shape is:
    /// ```json
    /// {"reasoning": "...", "action": {"type": "tool", "tool_name": "...", "arguments": {...}}}
    /// ```
    fn parse_json_tool_call(text: &str) -> Option<NativeToolCall> {
        let body = crate::tools::text_tool_call::json_action_body(text);
        if !body.starts_with('{') {
            return None;
        }
        let value: Value = serde_json::from_str(body).ok()?;
        let action = value.get("action")?;
        if action.get("type").and_then(Value::as_str) != Some("tool") {
            return None;
        }
        let name = action.get("tool_name").and_then(Value::as_str)?.to_string();
        let arguments = action
            .get("arguments")
            .cloned()
            .unwrap_or(Value::Object(serde_json::Map::new()));
        // Synthesize an id with a per-response nonce. It must NOT be derived
        // from the tool name alone: correlation goes through the persisted
        // call_id (nothing anywhere re-derives an id from a name), while a
        // name-keyed id repeats every time the model calls the same tool. One
        // user Stop leaves an unpaired tool_use, and the next turn's identical
        // `json_{name}` result marks that orphan resolved in `build_prompt` —
        // replaying a tool_use with no tool_result, which the provider rejects
        // with a 400. Same fix as `promoted_{i}_{nonce}` in
        // `harness/agent/think.rs`.
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let id = format!("json_{name}_{nonce}");
        Some(NativeToolCall {
            id,
            name,
            arguments,
            thought_signature: None,
        })
    }
}

// =============================================================================
// Malformed-argument salvage (emission-defect repair)
// =============================================================================

/// Conservative, non-additive salvage of model-emitted malformed argument JSON.
///
/// Open-weight models (and occasionally frontier ones) emit argument payloads
/// with *emission defects* that are syntactically invalid JSON but semantically
/// complete: literal newlines/tabs inside string values, invalid escape
/// sequences like `\x` or `\'`, and trailing commas before a closing brace.
/// Without salvage these burn a full provider retry through the
/// `truncated_tool_call` path even though the payload is fully present.
///
/// Repairs are strictly non-additive — each either re-encodes a character that
/// is already there or removes a redundant comma. The function **never closes
/// unbalanced braces or brackets**: force-completing a truncated stream would
/// execute the tool with silently-amputated arguments (e.g. a half-written
/// `file_write` body), so genuine truncation must keep flowing to the typed
/// retryable-error path the consumer already has.
///
/// Returns `Some(value)` only when a repair changed the payload *and* the
/// repaired payload parses; `None` preserves the existing fallback behaviour.
fn salvage_malformed_args(raw: &str) -> Option<Value> {
    let repaired = repair_json_emission_defects(raw)?;
    serde_json::from_str::<Value>(&repaired).ok()
}

/// Single-pass repair of the three known emission defects. Returns `None`
/// when the input needed no repair (so the caller skips a pointless reparse).
///
/// Inside string literals:
/// * raw ASCII control characters are escaped (`\n`, `\r`, `\t`, `\u00XX`)
/// * a backslash followed by anything other than a valid JSON escape
///   introducer (`" \ / b f n r t u`) has its backslash doubled
///
/// Outside string literals:
/// * a comma whose next non-whitespace character is `}` or `]` is dropped
// rust-doctor-disable-next-line high-cyclomatic-complexity
fn repair_json_emission_defects(raw: &str) -> Option<String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len() + 16);
    let mut changed = false;
    let mut in_string = false;
    let mut i = 0;
    while i < chars.len() {
        let Some(&c) = chars.get(i) else { break };
        if in_string {
            match c {
                '"' => {
                    in_string = false;
                    out.push(c);
                }
                '\\' => match chars.get(i + 1) {
                    Some(&next)
                        if matches!(next, '"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't' | 'u') =>
                    {
                        out.push('\\');
                        out.push(next);
                        i += 1;
                    }
                    Some(&next) => {
                        // Invalid escape introducer — double the backslash so
                        // the literal character survives (`\x` → `\\x`).
                        out.push_str("\\\\");
                        out.push(next);
                        changed = true;
                        i += 1;
                    }
                    None => {
                        // Dangling backslash at EOF: a truncation signature,
                        // not an emission defect. Leave it so the reparse
                        // fails and the truncation path engages.
                        out.push('\\');
                    }
                },
                c if (c as u32) < 0x20 => {
                    match c {
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        other => {
                            out.push_str(&format!("\\u{:04x}", other as u32));
                        }
                    }
                    changed = true;
                }
                c => out.push(c),
            }
        } else {
            match c {
                '"' => {
                    in_string = true;
                    out.push(c);
                }
                ',' => {
                    // Trailing comma: drop it when the next non-whitespace
                    // character closes the container.
                    let mut j = i + 1;
                    while chars.get(j).is_some_and(|c| c.is_whitespace()) {
                        j += 1;
                    }
                    if matches!(chars.get(j), Some(&'}') | Some(&']')) {
                        changed = true; // skip the comma entirely
                    } else {
                        out.push(c);
                    }
                }
                c => out.push(c),
            }
        }
        i += 1;
    }
    changed.then_some(out)
}

// =============================================================================
// IndexIdTracker
// =============================================================================

/// Maps a u64 stream index to a String id.
///
/// Used by `OpenAI` Chat and Anthropic streaming to correlate tool call deltas
/// that arrive by numeric index (e.g. `choices[0].delta.tool_calls[0]`) with
/// the id assigned at `ToolCallStart`.
#[derive(Debug, Default)]
pub struct IndexIdTracker {
    map: HashMap<u64, String>,
    /// Argument fragments that arrived for a stream index *before* its
    /// id-bearing chunk. Strict OpenAI sends `id`+`name` in the first
    /// tool-call chunk, but loose OpenAI-compatible aggregators occasionally
    /// stream a leading `arguments` fragment ahead of the id. Without
    /// buffering, `get(index)` returns `None` and that fragment is silently
    /// dropped, leaving the accumulated args malformed (truncated-looking)
    /// and burning a needless provider retry. Flushed by [`take_pending`]
    /// once the id is known.
    pending_args: HashMap<u64, String>,
}

impl IndexIdTracker {
    /// Create a new empty tracker
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an index → id mapping
    pub fn track(&mut self, index: u64, id: impl Into<String>) {
        self.map.insert(index, id.into());
    }

    /// Look up the id for a given index, returning `None` if not tracked
    #[must_use]
    pub fn get(&self, index: u64) -> Option<&str> {
        self.map.get(&index).map(|s| s.as_str())
    }

    /// Buffer an argument fragment for an index whose id has not arrived yet.
    /// Appends so multiple pre-id fragments accumulate in stream order.
    pub fn buffer_pending(&mut self, index: u64, fragment: &str) {
        self.pending_args
            .entry(index)
            .or_default()
            .push_str(fragment);
    }

    /// Remove and return any buffered pre-id argument fragments for an index.
    /// Called right after the id is tracked so the leading fragments can be
    /// emitted as the first `ToolCallArgDelta` before later fragments.
    #[must_use]
    pub fn take_pending(&mut self, index: u64) -> Option<String> {
        self.pending_args.remove(&index)
    }

    /// Return every tracked id, ordered by ascending index.
    ///
    /// Robust against sparse/non-contiguous indices: some OpenAI-compatible
    /// backends do not number tool-call deltas contiguously from 0, so probing
    /// `0,1,2,…` and stopping at the first gap would silently drop tool calls.
    #[must_use]
    pub fn ids_in_order(&self) -> Vec<&str> {
        let mut entries: Vec<(&u64, &String)> = self.map.iter().collect();
        entries.sort_unstable_by_key(|(index, _)| **index);
        entries.into_iter().map(|(_, id)| id.as_str()).collect()
    }
}

// =============================================================================
// response_to_delta_stream
// =============================================================================

/// Convert a completed [`ProviderResponse`] into a delta stream.
///
/// This is primarily used to bridge non-streaming adapters into the stream-first
/// pipeline, so downstream consumers always see the same event sequence.
pub fn response_to_delta_stream(
    response: ProviderResponse,
) -> BoxStream<'static, anyhow::Result<ProviderDelta>> {
    let events: Vec<anyhow::Result<ProviderDelta>> = collect_response_deltas(response)
        .into_iter()
        .map(Ok)
        .collect();
    Box::pin(stream::iter(events))
}

/// Same as [`response_to_delta_stream`] but uses [`crate::error::Result`].
///
/// Used by `ProtocolAdapter` default bridge implementations that operate in
/// the Aleph error domain.
pub(crate) fn response_to_delta_stream_result(
    response: ProviderResponse,
) -> BoxStream<'static, crate::error::Result<ProviderDelta>> {
    let events: Vec<crate::error::Result<ProviderDelta>> = collect_response_deltas(response)
        .into_iter()
        .map(Ok)
        .collect();
    Box::pin(stream::iter(events))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::adapter::{NativeToolCall, ProviderResponse, StopReason, TokenUsage};
    use futures::StreamExt;

    #[test]
    fn test_collector_text_only() {
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::TextDelta("Hello ".to_string()));
        c.push(ProviderDelta::TextDelta("world".to_string()));
        c.push(ProviderDelta::Done(StopReason::EndTurn));

        let resp = c.finish();
        assert_eq!(resp.text.as_deref(), Some("Hello world"));
        assert!(resp.tool_calls.is_empty());
        assert!(resp.thinking.is_none());
    }

    #[test]
    fn test_collector_thinking() {
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::ThinkingDelta("hmm...".to_string()));
        c.push(ProviderDelta::TextDelta("answer".to_string()));
        c.push(ProviderDelta::Done(StopReason::EndTurn));

        let resp = c.finish();
        assert_eq!(resp.thinking.as_deref(), Some("hmm..."));
        assert_eq!(resp.text.as_deref(), Some("answer"));
        assert!(resp.thinking_signature.is_none());
    }

    #[test]
    fn test_collector_thinking_signature() {
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::ThinkingDelta("Let me ".to_string()));
        c.push(ProviderDelta::ThinkingDelta("reason".to_string()));
        c.push(ProviderDelta::ThinkingSignatureDelta("sig_".to_string()));
        c.push(ProviderDelta::ThinkingSignatureDelta("abc123".to_string()));
        c.push(ProviderDelta::TextDelta("answer".to_string()));
        c.push(ProviderDelta::Done(StopReason::EndTurn));

        let resp = c.finish();
        assert_eq!(resp.thinking.as_deref(), Some("Let me reason"));
        assert_eq!(resp.thinking_signature.as_deref(), Some("sig_abc123"));
    }

    #[test]
    fn test_collector_tool_calls() {
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::ToolCallStart {
            signature: None,
            id: "tc1".to_string(),
            name: "search".to_string(),
        });
        c.push(ProviderDelta::ToolCallArgDelta {
            id: "tc1".to_string(),
            delta: r#"{"q":"#.to_string(),
        });
        c.push(ProviderDelta::ToolCallArgDelta {
            id: "tc1".to_string(),
            delta: r#""rust"}"#.to_string(),
        });
        c.push(ProviderDelta::ToolCallEnd {
            id: "tc1".to_string(),
        });
        c.push(ProviderDelta::Done(StopReason::ToolUse));

        let resp = c.finish();
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].name, "search");
        assert_eq!(
            resp.tool_calls[0].arguments,
            serde_json::json!({"q": "rust"})
        );
        assert_eq!(resp.stop_reason, StopReason::ToolUse);
    }

    #[test]
    fn complete_args_repair_truncated_delta_stream() {
        // The OpenAI Responses backend dropped the `content` field's argument
        // fragments mid-stream, leaving the accumulated JSON truncated. The
        // terminal `...arguments.done` event carries the authoritative full
        // copy, which must replace the partial fragments so the call parses.
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::ToolCallStart {
            signature: None,
            id: "tc1".to_string(),
            name: "file_write".to_string(),
        });
        // Only the first field survived the truncated delta stream.
        c.push(ProviderDelta::ToolCallArgDelta {
            id: "tc1".to_string(),
            delta: r#"{"file_path": "/tmp/index.html""#.to_string(),
        });
        // Authoritative complete arguments from the terminal done event.
        c.push(ProviderDelta::ToolCallArgsComplete {
            id: "tc1".to_string(),
            arguments: r#"{"file_path": "/tmp/index.html", "content": "<html></html>"}"#
                .to_string(),
        });
        c.push(ProviderDelta::ToolCallEnd {
            id: "tc1".to_string(),
        });
        c.push(ProviderDelta::Done(StopReason::ToolUse));

        let resp = c.finish();
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(
            resp.tool_calls[0].arguments,
            serde_json::json!({"file_path": "/tmp/index.html", "content": "<html></html>"})
        );
    }

    #[test]
    fn empty_complete_args_keeps_streamed_fragments() {
        // A blank terminal copy must NOT clobber a fully-streamed delta value:
        // backends that only stream fragments send an empty `done` payload.
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::ToolCallStart {
            signature: None,
            id: "tc1".to_string(),
            name: "search".to_string(),
        });
        c.push(ProviderDelta::ToolCallArgDelta {
            id: "tc1".to_string(),
            delta: r#"{"q": "rust"}"#.to_string(),
        });
        c.push(ProviderDelta::ToolCallArgsComplete {
            id: "tc1".to_string(),
            arguments: String::new(),
        });
        c.push(ProviderDelta::ToolCallEnd {
            id: "tc1".to_string(),
        });
        c.push(ProviderDelta::Done(StopReason::ToolUse));

        let resp = c.finish();
        assert_eq!(
            resp.tool_calls[0].arguments,
            serde_json::json!({"q": "rust"})
        );
    }

    #[test]
    fn salvage_repairs_raw_control_chars_in_strings() {
        // Literal newline/tab inside a string value — the most common
        // open-weight emission defect (code or prose in arguments).
        let raw = "{\"content\": \"line one\nline two\tend\"}";
        let v = salvage_malformed_args(raw).expect("salvageable");
        assert_eq!(v, serde_json::json!({"content": "line one\nline two\tend"}));
    }

    #[test]
    fn salvage_repairs_trailing_comma_and_invalid_escape() {
        let raw = r#"{"path": "C:\xtemp", "flag": true,}"#;
        let v = salvage_malformed_args(raw).expect("salvageable");
        assert_eq!(v, serde_json::json!({"path": "C:\\xtemp", "flag": true}));
    }

    #[test]
    fn salvage_never_completes_truncated_json() {
        // Unbalanced braces are a truncation signature — salvage must refuse
        // so the typed retryable-error path stays in charge.
        assert!(salvage_malformed_args("{\"file_path\": \"/foo").is_none());
        // Dangling backslash at EOF likewise.
        assert!(salvage_malformed_args("{\"s\": \"a\\").is_none());
    }

    #[test]
    fn salvage_declines_when_nothing_to_repair() {
        // Valid JSON never reaches salvage in production, but the helper must
        // not claim a repair when no defect was found.
        assert!(salvage_malformed_args(r#"{"q": "rust"}"#).is_none());
        assert!(salvage_malformed_args("not json at all").is_none());
    }

    #[test]
    fn collector_salvages_control_char_args_instead_of_flagging_truncation() {
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::ToolCallStart {
            signature: None,
            id: "tc1".to_string(),
            name: "file_write".to_string(),
        });
        c.push(ProviderDelta::ToolCallArgDelta {
            id: "tc1".to_string(),
            delta: "{\"content\": \"a\nb\"}".to_string(),
        });
        c.push(ProviderDelta::ToolCallEnd {
            id: "tc1".to_string(),
        });
        c.push(ProviderDelta::Done(StopReason::ToolUse));

        let resp = c.finish();
        assert_eq!(
            resp.tool_calls[0].arguments,
            serde_json::json!({"content": "a\nb"})
        );
        assert!(
            resp.truncated_tool_call.is_none(),
            "salvaged args must not flag truncation"
        );
    }

    /// Regression: the JSON-action id used to be keyed on the tool name alone,
    /// so calling the same tool on two turns minted the same id. An interrupted
    /// turn leaves an unpaired tool_use, and the next turn's identically-named
    /// result resolves that orphan in `build_prompt` — replaying a tool_use
    /// with no tool_result, which the provider rejects with a 400.
    #[test]
    fn test_json_tool_call_ids_never_collide_across_responses() {
        let text = r#"{"action":{"type":"tool","tool_name":"search","arguments":{"q":"rust"}}}"#;

        let mint = || {
            let mut c = DeltaCollector::new();
            c.push(ProviderDelta::TextDelta(text.to_string()));
            c.push(ProviderDelta::Done(StopReason::EndTurn));
            let resp = c.finish();
            assert_eq!(resp.tool_calls.len(), 1);
            resp.tool_calls[0].id.clone()
        };

        let first = mint();
        let second = mint();
        assert!(
            first.starts_with("json_search_"),
            "synthetic id must keep its name prefix, got {first}"
        );
        assert_ne!(
            first, second,
            "the same tool called on two turns must not reuse an id"
        );
    }

    #[test]
    fn test_collector_malformed_tool_args_returns_empty_object() {
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::ToolCallStart {
            signature: None,
            id: "tc1".to_string(),
            name: "bad_tool".to_string(),
        });
        c.push(ProviderDelta::ToolCallArgDelta {
            id: "tc1".to_string(),
            delta: "not json{".to_string(),
        });
        c.push(ProviderDelta::ToolCallEnd {
            id: "tc1".to_string(),
        });
        c.push(ProviderDelta::Done(StopReason::ToolUse));

        let resp = c.finish();
        assert_eq!(resp.tool_calls.len(), 1);
        // Malformed args MUST fall back to Value::Object({}) — see
        // malformed_tool_args_becomes_empty_object for the full rationale.
        assert_eq!(
            resp.tool_calls[0].arguments,
            Value::Object(serde_json::Map::new())
        );
        // ...and the truncation is flagged so the consumer can surface a
        // retryable error instead of a misleading "missing field".
        assert!(
            resp.truncated_tool_call
                .as_deref()
                .is_some_and(|d| d.starts_with("bad_tool:")),
            "non-empty unparseable args must set truncated_tool_call, got {:?}",
            resp.truncated_tool_call
        );
    }

    #[test]
    fn complete_and_empty_args_do_not_flag_truncation() {
        // A well-formed tool call and a genuinely-empty (no-arg) tool call must
        // both leave truncated_tool_call unset — only a non-empty-but-broken
        // arg stream signals truncation.
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::ToolCallStart {
            signature: None,
            id: "good".to_string(),
            name: "search".to_string(),
        });
        c.push(ProviderDelta::ToolCallArgDelta {
            id: "good".to_string(),
            delta: r#"{"q": "rust"}"#.to_string(),
        });
        c.push(ProviderDelta::ToolCallEnd {
            id: "good".to_string(),
        });
        c.push(ProviderDelta::ToolCallStart {
            signature: None,
            id: "noarg".to_string(),
            name: "ping".to_string(),
        });
        c.push(ProviderDelta::ToolCallEnd {
            id: "noarg".to_string(),
        });
        c.push(ProviderDelta::Done(StopReason::ToolUse));

        let resp = c.finish();
        assert!(
            resp.truncated_tool_call.is_none(),
            "valid + empty args must not flag truncation, got {:?}",
            resp.truncated_tool_call
        );
        assert_eq!(resp.tool_calls.len(), 2);
    }

    #[test]
    fn malformed_tool_args_becomes_empty_object() {
        // Simulate a streaming tool_use whose partial_json was truncated mid-write.
        // The collector should not fail; it should fall back to an empty object {}
        // (NOT a Value::String) so that the tool schema validation runs
        // normally and emits a structured "missing field X" ToolError.
        let mut collector = DeltaCollector::new();
        collector.push(ProviderDelta::ToolCallStart {
            signature: None,
            id: "call_truncated".to_string(),
            name: "Read".to_string(),
        });
        collector.push(ProviderDelta::ToolCallArgDelta {
            id: "call_truncated".to_string(),
            delta: "{\"file_path\":\"/foo".to_string(),
        });
        collector.push(ProviderDelta::ToolCallEnd {
            id: "call_truncated".to_string(),
        });

        let response = collector.finish();
        assert_eq!(
            response.tool_calls.len(),
            1,
            "tool call should be preserved"
        );
        let call = &response.tool_calls[0];
        assert_eq!(call.id, "call_truncated");
        assert_eq!(call.name, "Read");
        assert!(
            matches!(call.arguments, Value::Object(_)),
            "arguments must be Value::Object ((the tool-layer invariant)), got: {:?}",
            call.arguments
        );
        assert_eq!(
            call.arguments.as_object().unwrap().len(),
            0,
            "expected empty object, got: {:?}",
            call.arguments
        );
    }

    #[test]
    fn test_collector_usage() {
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::TextDelta("hi".to_string()));
        c.push(ProviderDelta::Usage(TokenUsage {
            input_tokens: 10,
            output_tokens: 20,
            cache_read_tokens: Some(5),
            cache_creation_tokens: None,
            thinking_tokens: None,
            cost: None,
        }));
        c.push(ProviderDelta::Done(StopReason::EndTurn));

        let resp = c.finish();
        let usage = resp.usage.expect("usage should be present");
        assert_eq!(usage.input_tokens, 10);
        assert_eq!(usage.output_tokens, 20);
        assert_eq!(usage.cache_read_tokens, Some(5));
    }

    #[test]
    fn usage_merges_message_start_and_message_delta() {
        // Anthropic streams input_tokens + cache counts in message_start, then
        // the final output_tokens in message_delta. A plain overwrite would
        // drop input_tokens and the cache counts — the collector must merge.
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::Usage(TokenUsage {
            input_tokens: 150,
            output_tokens: 0,
            cache_read_tokens: Some(80),
            cache_creation_tokens: Some(30),
            thinking_tokens: None,
            cost: None,
        }));
        c.push(ProviderDelta::Usage(TokenUsage {
            input_tokens: 0,
            output_tokens: 42,
            cache_read_tokens: None,
            cache_creation_tokens: None,
            thinking_tokens: None,
            cost: None,
        }));
        c.push(ProviderDelta::Done(StopReason::EndTurn));

        let usage = c.finish().usage.expect("usage present");
        assert_eq!(
            usage.input_tokens, 150,
            "input_tokens from message_start kept"
        );
        assert_eq!(
            usage.output_tokens, 42,
            "output_tokens from message_delta applied"
        );
        assert_eq!(usage.cache_read_tokens, Some(80), "cache_read kept");
        assert_eq!(usage.cache_creation_tokens, Some(30), "cache_creation kept");
    }

    #[test]
    fn usage_single_event_is_unchanged() {
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::Usage(TokenUsage {
            input_tokens: 12,
            output_tokens: 34,
            cache_read_tokens: None,
            cache_creation_tokens: None,
            thinking_tokens: None,
            cost: None,
        }));
        let usage = c.finish().usage.expect("usage present");
        assert_eq!(usage.input_tokens, 12);
        assert_eq!(usage.output_tokens, 34);
    }

    #[test]
    fn test_collector_multiple_tool_calls() {
        let mut c = DeltaCollector::new();
        // Start both tool calls
        c.push(ProviderDelta::ToolCallStart {
            signature: None,
            id: "tc1".to_string(),
            name: "search".to_string(),
        });
        c.push(ProviderDelta::ToolCallStart {
            signature: None,
            id: "tc2".to_string(),
            name: "fetch".to_string(),
        });
        // Interleaved arg deltas
        c.push(ProviderDelta::ToolCallArgDelta {
            id: "tc1".to_string(),
            delta: r#"{"q":"test"}"#.to_string(),
        });
        c.push(ProviderDelta::ToolCallArgDelta {
            id: "tc2".to_string(),
            delta: r#"{"url":"https://example.com"}"#.to_string(),
        });
        c.push(ProviderDelta::ToolCallEnd {
            id: "tc1".to_string(),
        });
        c.push(ProviderDelta::ToolCallEnd {
            id: "tc2".to_string(),
        });
        c.push(ProviderDelta::Done(StopReason::ToolUse));

        let resp = c.finish();
        assert_eq!(resp.tool_calls.len(), 2);
        // Order is preserved (insertion order)
        assert_eq!(resp.tool_calls[0].name, "search");
        assert_eq!(resp.tool_calls[1].name, "fetch");
        assert_eq!(
            resp.tool_calls[0].arguments,
            serde_json::json!({"q": "test"})
        );
        assert_eq!(
            resp.tool_calls[1].arguments,
            serde_json::json!({"url": "https://example.com"})
        );
    }

    #[test]
    fn test_index_id_tracker() {
        let mut tracker = IndexIdTracker::new();
        tracker.track(0, "tc_a");
        tracker.track(1, "tc_b");

        assert_eq!(tracker.get(0), Some("tc_a"));
        assert_eq!(tracker.get(1), Some("tc_b"));
        assert_eq!(tracker.get(2), None);
    }

    #[test]
    fn tracker_buffers_args_arriving_before_id() {
        // A loose OpenAI-compatible backend streams a leading argument
        // fragment for index 0 before the id-bearing chunk arrives.
        let mut tracker = IndexIdTracker::new();
        tracker.buffer_pending(0, "{\"q\":");
        tracker.buffer_pending(0, "\"rust\"}");
        // No id yet → nothing tracked, but the fragments are preserved.
        assert_eq!(tracker.get(0), None);
        // Id arrives; the buffered fragments flush in stream order.
        tracker.track(0, "tc_a");
        assert_eq!(tracker.take_pending(0).as_deref(), Some("{\"q\":\"rust\"}"));
        // Second flush is empty (idempotent drain).
        assert_eq!(tracker.take_pending(0), None);
    }

    #[tokio::test]
    async fn test_response_to_delta_stream() {
        let resp = ProviderResponse {
            text: Some("Hello!".to_string()),
            tool_calls: vec![NativeToolCall {
                thought_signature: None,
                id: "tc1".to_string(),
                name: "search".to_string(),
                arguments: serde_json::json!({"q": "rust"}),
            }],
            thinking_signature: None,
            stop_reason: StopReason::ToolUse,
            usage: Some(TokenUsage {
                input_tokens: 5,
                output_tokens: 10,
                cache_read_tokens: None,
                cache_creation_tokens: None,
                thinking_tokens: None,
                cost: None,
            }),
            thinking: None,
            truncated_tool_call: None,
            provider_error: None,
            reasoning_replay: None,
        };

        let deltas: Vec<_> = response_to_delta_stream(resp).collect::<Vec<_>>().await;

        // All events should be Ok
        let unwrapped: Vec<ProviderDelta> = deltas.into_iter().map(|r| r.unwrap()).collect();

        // Verify TextDelta present
        let has_text = unwrapped
            .iter()
            .any(|d| matches!(d, ProviderDelta::TextDelta(t) if t == "Hello!"));
        assert!(has_text, "Expected TextDelta");

        // Verify Done at end
        let last = unwrapped.last().unwrap();
        assert!(matches!(last, ProviderDelta::Done(StopReason::ToolUse)));
    }

    #[test]
    fn test_delta_collector_carries_thought_signature() {
        // A Gemini 3 `thoughtSignature` arriving on ToolCallStart must land on
        // the finished NativeToolCall.
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::ToolCallStart {
            id: "tc1".into(),
            name: "search".into(),
            signature: Some("gemini_sig".into()),
        });
        c.push(ProviderDelta::ToolCallArgDelta {
            id: "tc1".into(),
            delta: r#"{"q":"x"}"#.into(),
        });
        c.push(ProviderDelta::ToolCallEnd { id: "tc1".into() });
        let resp = c.finish();
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(
            resp.tool_calls[0].thought_signature.as_deref(),
            Some("gemini_sig"),
        );
    }

    #[test]
    fn test_delta_collector_no_signature_is_none() {
        // Unsigned providers (Anthropic, OpenAI) leave thought_signature None.
        let mut c = DeltaCollector::new();
        c.push(ProviderDelta::ToolCallStart {
            id: "tc1".into(),
            name: "search".into(),
            signature: None,
        });
        c.push(ProviderDelta::ToolCallEnd { id: "tc1".into() });
        let resp = c.finish();
        assert!(resp.tool_calls[0].thought_signature.is_none());
    }

    #[test]
    fn has_terminal_delta_detects_done_and_error() {
        use std::collections::VecDeque;

        let mut q: VecDeque<crate::error::Result<ProviderDelta>> = VecDeque::new();
        q.push_back(Ok(ProviderDelta::TextDelta("partial".into())));
        assert!(
            !has_terminal_delta(&q),
            "text-only queue must not count as terminated"
        );

        let mut done_q: VecDeque<crate::error::Result<ProviderDelta>> = VecDeque::new();
        done_q.push_back(Ok(ProviderDelta::TextDelta("partial".into())));
        done_q.push_back(Ok(ProviderDelta::Done(StopReason::EndTurn)));
        assert!(has_terminal_delta(&done_q));

        let mut err_q: VecDeque<crate::error::Result<ProviderDelta>> = VecDeque::new();
        err_q.push_back(Ok(ProviderDelta::Error("response.failed".into())));
        assert!(
            has_terminal_delta(&err_q),
            "a provider-reported semantic error terminates the response"
        );

        let empty: VecDeque<crate::error::Result<ProviderDelta>> = VecDeque::new();
        assert!(!has_terminal_delta(&empty));
    }
}
