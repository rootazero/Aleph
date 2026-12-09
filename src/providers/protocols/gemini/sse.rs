//! SSE event parsing for Gemini protocol.

use crate::error::{AlephError, Result};
use crate::providers::adapter::{StopReason, TokenUsage, UsageUpdate};
use crate::providers::delta::ProviderDelta;
use crate::providers::gemini::GeminiError;
use std::collections::VecDeque;

/// Parse one Gemini SSE data JSON chunk and push [`ProviderDelta`] events into `out`.
///
/// - Text parts with `thought: true` emit `ThinkingDelta` instead of `TextDelta`
/// - Function calls prefer native `id` field (Gemini 3+), fallback to synthetic
///   `gemini_fc_{n}_{nonce}` (see the mint site for why the nonce is mandatory)
/// - Usage includes `thoughtsTokenCount` when available
// rust-doctor-disable-next-line high-cyclomatic-complexity
pub(crate) fn parse_gemini_sse_chunk(
    data: &str,
    fc_counter: &mut u64,
    out: &mut VecDeque<Result<ProviderDelta>>,
) {
    let json: serde_json::Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(e) => {
            out.push_back(Err(AlephError::provider(format!(
                "Gemini SSE parse error: {e}"
            ))));
            return;
        }
    };

    // Mid-stream error frame: Gemini may deliver `{"error": {...}}` as a data
    // chunk. Surface it as a fatal stream error (matches the parse-error path).
    if let Some(err) = json.get("error") {
        let message = err
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("unknown error");
        let status = err.get("status").and_then(|s| s.as_str()).unwrap_or("");
        out.push_back(Err(AlephError::provider(format!(
            "Gemini stream error: {message} ({status})"
        ))));
        return;
    }

    // Prompt-level block: a blocked prompt returns `promptFeedback.blockReason`
    // and no candidates. Surface it as a fatal error instead of an empty turn.
    if let Some(block_reason) = json
        .get("promptFeedback")
        .and_then(|pf| pf.get("blockReason"))
        .and_then(|r| r.as_str())
        .filter(|r| !r.is_empty())
    {
        out.push_back(Err(AlephError::provider(format!(
            "Gemini blocked the prompt (blockReason={block_reason})"
        ))));
        return;
    }

    // Extract candidate[0]
    let candidate = json.get("candidates").and_then(|c| c.get(0));

    if let Some(candidate) = candidate {
        // Process content parts
        if let Some(parts) = candidate
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(|p| p.as_array())
        {
            for part in parts {
                // Text delta
                if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
                    if !text.is_empty() {
                        let is_thought = part
                            .get("thought")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if is_thought {
                            out.push_back(Ok(ProviderDelta::ThinkingDelta(text.to_string())));
                        } else {
                            out.push_back(Ok(ProviderDelta::TextDelta(text.to_string())));
                        }
                    }
                }

                // Function call — complete in one chunk, emit Start+ArgDelta+End
                if let Some(fc) = part.get("functionCall") {
                    let name = match fc.get("name").and_then(|n| n.as_str()) {
                        Some(n) if !n.is_empty() => n.to_string(),
                        _ => {
                            // A functionCall with no name is unusable — skip it
                            // instead of emitting a phantom "unknown" tool call
                            // that would fail tool dispatch with a confusing
                            // error downstream.
                            tracing::warn!("Gemini functionCall part missing a name; skipping");
                            continue;
                        }
                    };
                    let args_str = match fc.get("args") {
                        Some(args) => args.to_string(),
                        None => "null".to_string(),
                    };

                    // Prefer native ID (Gemini 3+), fallback to synthetic.
                    //
                    // The synthetic id MUST carry a nonce. A bare `gemini_fc_0`
                    // repeats on every response (the counter resets per
                    // request), and `build_prompt`'s orphan check matches tool
                    // results by call_id *anywhere later in the log*: one Stop
                    // press leaves a tool_use with no result, and the next
                    // turn's `gemini_fc_0` result then marks that orphan
                    // resolved — replaying an unpaired tool_use the provider
                    // rejects with a 400. Same failure and same fix as
                    // `promoted_{i}_{nonce}` in `harness/agent/think.rs`.
                    let id = fc.get("id").and_then(|v| v.as_str()).map_or_else(
                        || {
                            let nonce = uuid::Uuid::new_v4().simple().to_string();
                            let synthetic = format!("gemini_fc_{}_{nonce}", *fc_counter);
                            *fc_counter += 1;
                            synthetic
                        },
                        |s| s.to_string(),
                    );

                    // Gemini 3 attaches `thoughtSignature` as a Part-level
                    // sibling of `functionCall` (read off `part`, not `fc`).
                    // It must be replayed verbatim on later turns.
                    let signature = part
                        .get("thoughtSignature")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string());

                    out.push_back(Ok(ProviderDelta::ToolCallStart {
                        // rust-doctor-disable-next-line excessive-clone
                        id: id.clone(),
                        name,
                        signature,
                    }));
                    if !args_str.is_empty() && args_str != "null" {
                        out.push_back(Ok(ProviderDelta::ToolCallArgDelta {
                            // rust-doctor-disable-next-line excessive-clone
                            id: id.clone(),
                            delta: args_str,
                        }));
                    }
                    out.push_back(Ok(ProviderDelta::ToolCallEnd { id }));
                }
            }
        }

        // Map finishReason to Done
        let finish_reason = candidate.get("finishReason").and_then(|r| r.as_str());

        let has_tool_calls = out
            .iter()
            .any(|d| matches!(d, Ok(ProviderDelta::ToolCallStart { .. })));

        // Map Gemini's finishReason. The real Gemini API reports `STOP` even
        // when the candidate carried functionCall parts — there is no
        // `FUNCTION_CALL` reason on the wire (kept below only as a defensive
        // alias). The has_tool_calls override therefore upgrades `STOP` and
        // unrecognized reasons to ToolUse so trace + gateway `finish_reason`
        // reflect reality.
        let mapped = match finish_reason {
            Some("STOP") => Some(StopReason::EndTurn),
            Some("MAX_TOKENS") => Some(StopReason::MaxTokens),
            Some("FUNCTION_CALL") => Some(StopReason::ToolUse),
            Some("SAFETY")
            | Some("BLOCKLIST")
            | Some("PROHIBITED_CONTENT")
            | Some("SPII")
            | Some("IMAGE_SAFETY") => Some(StopReason::Refusal),
            Some("RECITATION") => Some(StopReason::Sensitive),
            // An unspecified / absent reason must not force-terminate the turn.
            Some("FINISH_REASON_UNSPECIFIED") | Some("") | None => None,
            // MALFORMED_FUNCTION_CALL, UNEXPECTED_TOOL_CALL, TOO_MANY_TOOL_CALLS,
            // LANGUAGE, OTHER, ... — abnormal stops with no dedicated variant.
            Some(_) => Some(StopReason::Unknown),
        };
        let stop_reason = match mapped {
            // A candidate carrying tool-call parts is a tool-use turn
            // regardless of the literal finishReason.
            Some(StopReason::EndTurn) | Some(StopReason::Unknown) if has_tool_calls => {
                Some(StopReason::ToolUse)
            }
            other => other,
        };

        if let Some(reason) = stop_reason {
            out.push_back(Ok(ProviderDelta::Done(reason)));
        }
    }

    // Usage metadata (usually in the last chunk)
    if let Some(usage) = json.get("usageMetadata") {
        let prompt_total: Option<u32> = usage
            .get("promptTokenCount")
            .and_then(|v| v.as_u64())
            .and_then(|v| v.try_into().ok());
        let cached: Option<u32> = usage
            .get("cachedContentTokenCount")
            .and_then(|v| v.as_u64())
            .and_then(|v| v.try_into().ok());
        let output = usage
            .get("candidatesTokenCount")
            .and_then(|v| v.as_u64())
            .and_then(|v| v.try_into().ok());

        // Insert Usage before the Done event so consumers see it in the right order
        let done_pos = out
            .iter()
            .position(|d| matches!(d, Ok(ProviderDelta::Done(_))));
        let usage_event = Ok(ProviderDelta::UsageUpdate(UsageUpdate {
            input_tokens: prompt_total,
            input_includes_cache_read: true,
            output_tokens: output,
            cache_read_tokens: cached,
            cache_creation_tokens: None,
            thinking_tokens: usage
                .get("thoughtsTokenCount")
                .and_then(|v| v.as_u64())
                .and_then(|v| v.try_into().ok()),
            // Gemini reports `thoughtsTokenCount` *disjoint* from
            // `candidatesTokenCount`: the reasoning tokens are not part of the
            // reported output counter and must be added to it.
            reasoning_included_in_output: false,
            reported_model: json
                .get("modelVersion")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
        }));

        if let Some(pos) = done_pos {
            // Splice Usage before Done
            out.insert(pos, usage_event);
        } else {
            out.push_back(usage_event);
        }
    } else if let Some(model) = json.get("modelVersion").and_then(|value| value.as_str()) {
        out.push_back(Ok(ProviderDelta::UsageUpdate(UsageUpdate {
            reported_model: Some(model.to_owned()),
            ..UsageUpdate::default()
        })));
    }
}

/// Extract a Gemini error envelope from an HTTP error body.
///
/// Handles both the object form `{"error": {...}}` and the streaming array
/// form `[{"error": {...}}]`. Returns `None` when no envelope can be parsed.
pub(crate) fn parse_gemini_error_body(body: &str) -> Option<GeminiError> {
    let mut value: serde_json::Value = serde_json::from_str(body).ok()?;
    let error_val = match &mut value {
        serde_json::Value::Array(items) => {
            let first = items.first_mut()?;
            let obj = first.as_object_mut()?;
            obj.remove("error")?
        }
        serde_json::Value::Object(map) => map.remove("error")?,
        _ => return None,
    };
    serde_json::from_value(error_val).ok()
}
