//! Adaptive-thinking model-gate tests for Claude 4.6/4.7 — `supports_adaptive_thinking`,
//! `map_think_level_to_adaptive_effort` (including the xhigh-on-4.6 downgrade),
//! and the `build_request` wiring that flips between legacy `thinking` and the
//! new `output_config.effort` payload.

use super::super::AnthropicProtocol;
use crate::config::ProviderConfig;
use crate::providers::adapter::RequestPayload;

use super::helpers::build_body;

#[test]
fn supports_adaptive_thinking_recognises_4_6_and_4_7_models() {
    assert!(AnthropicProtocol::supports_adaptive_thinking(
        "claude-opus-4-6"
    ));
    assert!(AnthropicProtocol::supports_adaptive_thinking(
        "claude-opus-4-7"
    ));
    assert!(AnthropicProtocol::supports_adaptive_thinking(
        "claude-sonnet-4-6-20251110"
    ));
    assert!(AnthropicProtocol::supports_adaptive_thinking(
        "anthropic/claude-opus-4.6"
    ));
}

#[test]
fn supports_adaptive_thinking_recognises_future_generations() {
    // 4.8 / 5.x removed `budget_tokens` entirely — gating them as legacy
    // would send a 400ing request. The version compare must pass the
    // future-proof test without per-launch edits.
    assert!(AnthropicProtocol::supports_adaptive_thinking(
        "claude-opus-4-8"
    ));
    assert!(AnthropicProtocol::supports_adaptive_thinking(
        "claude-fable-5"
    ));
    assert!(AnthropicProtocol::forbids_sampling_params(
        "claude-opus-4-8"
    ));
    assert!(AnthropicProtocol::forbids_sampling_params("claude-fable-5"));
    assert!(AnthropicProtocol::supports_xhigh_effort("claude-opus-4-8"));
    assert!(!AnthropicProtocol::supports_xhigh_effort("claude-opus-4-6"));
}

#[test]
fn claude_version_parses_ids_and_skips_dates() {
    assert_eq!(
        AnthropicProtocol::claude_version("claude-opus-4-8"),
        Some((4, 8))
    );
    assert_eq!(
        AnthropicProtocol::claude_version("claude-3-5-sonnet-20241022"),
        Some((3, 5)),
        "date stamp must not be read as a version segment",
    );
    assert_eq!(
        AnthropicProtocol::claude_version("claude-sonnet-4-5-20250929"),
        Some((4, 5))
    );
    assert_eq!(
        AnthropicProtocol::claude_version("claude-fable-5"),
        Some((5, 0))
    );
    assert_eq!(
        AnthropicProtocol::claude_version("us.anthropic.claude-opus-4-7-v1:0"),
        Some((4, 7)),
        "Bedrock namespace dots normalize to dashes",
    );
    // Non-Claude IDs routed through the Anthropic protocol must not
    // false-match a modern generation (their numeric segments are either
    // absent or longer than two digits).
    assert_eq!(AnthropicProtocol::claude_version("kimi-k2-0905"), None);
    assert_eq!(
        AnthropicProtocol::claude_version("deepseek-v3.1"),
        Some((1, 0)),
        "v3 is non-numeric; the lone `1` parses but stays below every gate",
    );
}

#[test]
fn supports_adaptive_thinking_rejects_pre_4_6_models() {
    assert!(!AnthropicProtocol::supports_adaptive_thinking(
        "claude-3-5-sonnet"
    ));
    assert!(!AnthropicProtocol::supports_adaptive_thinking(
        "claude-opus-4-5"
    ));
    assert!(!AnthropicProtocol::supports_adaptive_thinking(
        "claude-haiku-4-5"
    ));
    assert!(!AnthropicProtocol::supports_adaptive_thinking(
        "claude-3-opus"
    ));
}

#[test]
fn map_think_level_to_adaptive_effort_downgrades_xhigh_on_4_6() {
    use crate::agents::thinking::ThinkLevel;
    assert_eq!(
        AnthropicProtocol::map_think_level_to_adaptive_effort(
            &ThinkLevel::XHigh,
            "claude-opus-4-6"
        ),
        Some("high"),
        "4.6 rejects xhigh — fall back to the lower high level",
    );
    assert_eq!(
        AnthropicProtocol::map_think_level_to_adaptive_effort(
            &ThinkLevel::XHigh,
            "claude-opus-4-7"
        ),
        Some("xhigh"),
        "4.7 supports xhigh natively",
    );
}

#[test]
fn map_think_level_to_adaptive_effort_maps_other_levels() {
    use crate::agents::thinking::ThinkLevel;
    assert_eq!(
        AnthropicProtocol::map_think_level_to_adaptive_effort(&ThinkLevel::Off, "claude-opus-4-7"),
        None
    );
    assert_eq!(
        AnthropicProtocol::map_think_level_to_adaptive_effort(
            &ThinkLevel::Minimal,
            "claude-opus-4-7"
        ),
        Some("low")
    );
    assert_eq!(
        AnthropicProtocol::map_think_level_to_adaptive_effort(&ThinkLevel::Low, "claude-opus-4-7"),
        Some("low")
    );
    assert_eq!(
        AnthropicProtocol::map_think_level_to_adaptive_effort(
            &ThinkLevel::Medium,
            "claude-opus-4-7"
        ),
        Some("medium")
    );
    assert_eq!(
        AnthropicProtocol::map_think_level_to_adaptive_effort(&ThinkLevel::High, "claude-opus-4-7"),
        Some("high")
    );
}

#[test]
fn build_request_uses_adaptive_thinking_on_4_6_with_effort() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::High));
    let mut config = ProviderConfig::test_config("claude-opus-4-7");
    config.api_key = Some("sk-ant-api-test".to_string());

    let body = build_body(&payload, &config);
    // Thinking is adaptive on 4.7
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert_eq!(body["thinking"]["display"], "summarized");
    // budget_tokens must be omitted under adaptive (skip_serializing_if)
    assert!(
        body["thinking"].get("budget_tokens").is_none(),
        "adaptive thinking must NOT set budget_tokens, got {:?}",
        body["thinking"]
    );
    // ThinkLevel-derived effort lands on output_config.effort
    assert_eq!(body["output_config"]["effort"], "high");
}

#[test]
fn build_request_keeps_legacy_thinking_on_pre_4_6_models() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::Medium));
    // 3.7 is the earliest Claude with extended thinking and is pre-4.6, so it
    // takes the legacy `budget_tokens` path (3.5 has no thinking mode at all).
    let mut config = ProviderConfig::test_config("claude-3-7-sonnet");
    config.api_key = Some("sk-ant-api-test".to_string());

    let body = build_body(&payload, &config);
    // Legacy `enabled` + `budget_tokens` on pre-4.6
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(body["thinking"]["budget_tokens"], 8192);
    // No output_config without config-level effort
    assert!(body.get("output_config").is_none());
}

#[test]
fn build_request_omits_thinking_on_non_reasoning_model() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    // Claude 3.5 has no thinking mode — an `{type:"enabled", budget_tokens}`
    // block 400s. A cheap non-reasoning model carrying a configured think level
    // must drop the block, not fail the whole request. Regression: the old code
    // emitted it for ANY non-adaptive model whenever a think level was set.
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::High));
    let mut config = ProviderConfig::test_config("claude-3-5-sonnet");
    config.api_key = Some("sk-ant-api-test".to_string());
    config.temperature = Some(0.7);

    let body = build_body(&payload, &config);
    assert!(
        body.get("thinking").is_none(),
        "non-reasoning model + High → thinking must be omitted, got {:?}",
        body.get("thinking")
    );
    // No thinking block → nothing conflicts with sampling, so temperature stays.
    assert!(
        body.get("temperature").is_some(),
        "non-reasoning model keeps its sampling params"
    );
}

#[test]
fn supports_extended_thinking_gates_pre_3_7_models() {
    // 3.7+ (legacy budget_tokens or adaptive) think; 3.5 / 3.0 have no mode.
    assert!(AnthropicProtocol::supports_extended_thinking(
        "claude-3-7-sonnet"
    ));
    assert!(AnthropicProtocol::supports_extended_thinking(
        "claude-opus-4-5"
    ));
    assert!(AnthropicProtocol::supports_extended_thinking(
        "claude-opus-4-8"
    ));
    assert!(!AnthropicProtocol::supports_extended_thinking(
        "claude-3-5-sonnet"
    ));
    assert!(!AnthropicProtocol::supports_extended_thinking(
        "claude-3-5-haiku"
    ));
    assert!(!AnthropicProtocol::supports_extended_thinking(
        "claude-3-opus"
    ));
    // Unknown / non-Claude proxied model → fail-open (treated as capable); the
    // OpenAI-compat `supports_reasoning_effort` strip governs those wires.
    assert!(AnthropicProtocol::supports_extended_thinking(
        "kimi-k2-0905"
    ));
}

#[test]
fn build_request_strips_sampling_params_on_4_7_even_without_thinking() {
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    let payload = RequestPayload::new(&msgs);
    let mut config = ProviderConfig::test_config("claude-opus-4-7");
    config.api_key = Some("sk-ant-api-test".to_string());
    config.temperature = Some(0.7);
    config.top_p = Some(0.9);
    config.top_k = Some(40);

    let body = build_body(&payload, &config);
    assert!(
        body.get("temperature").is_none(),
        "4.7 forbids non-default temperature even without thinking"
    );
    assert!(body.get("top_p").is_none());
    assert!(body.get("top_k").is_none());
}

#[test]
fn build_request_xhigh_on_4_6_downgrades_to_high_in_effort() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::XHigh));
    let mut config = ProviderConfig::test_config("claude-opus-4-6");
    config.api_key = Some("sk-ant-api-test".to_string());

    let body = build_body(&payload, &config);
    assert_eq!(
        body["output_config"]["effort"], "high",
        "4.6 rejects xhigh — max is a distinct, higher level"
    );
}

// ── explicit thinking-disable on adaptive models (pi parity) ────────────────

#[test]
fn build_request_disables_thinking_on_adaptive_when_off() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    // Adaptive models think by default — explicit Off must emit a disabled
    // block, not omit the field (which would leave thinking ON).
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::Off));
    let mut config = ProviderConfig::test_config("claude-opus-4-7");
    config.api_key = Some("sk-ant-api-test".to_string());

    let body = build_body(&payload, &config);
    assert_eq!(
        body["thinking"]["type"], "disabled",
        "Off on an adaptive model must send thinking:{{type:disabled}}"
    );
    // No effort when thinking is off.
    assert!(body.get("output_config").is_none());
}

#[test]
fn build_request_disabled_thinking_keeps_temperature_on_4_6() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    // Disabled thinking does NOT conflict with sampling, so temperature must
    // survive on 4.6 (4.7 forbids sampling unconditionally and is excluded).
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::Off));
    let mut config = ProviderConfig::test_config("claude-opus-4-6");
    config.api_key = Some("sk-ant-api-test".to_string());
    config.temperature = Some(0.7);

    let body = build_body(&payload, &config);
    assert_eq!(body["thinking"]["type"], "disabled");
    // `ProviderConfig::temperature` is `f32`, so the JSON number is the f32
    // widened to f64 (0.7f32 ≈ 0.699999988). Compare against the same widening.
    assert_eq!(
        body["temperature"].as_f64().unwrap(),
        f64::from(0.7f32),
        "disabled thinking must not strip sampling params"
    );
}

#[test]
fn build_request_floors_forced_thinking_on_gen5_when_off() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    // Fable has no off switch. Request its lowest supported effort.
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::Off));
    let mut config = ProviderConfig::test_config("claude-fable-5");
    config.api_key = Some("sk-ant-api-test".to_string());

    let body = build_body(&payload, &config);
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert_eq!(body["output_config"]["effort"], "low");
}

#[test]
fn build_request_uses_adaptive_thinking_on_4_8() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::XHigh));
    let mut config = ProviderConfig::test_config("claude-opus-4-8");
    config.api_key = Some("sk-ant-api-test".to_string());
    config.temperature = Some(0.7);

    let body = build_body(&payload, &config);
    assert_eq!(
        body["thinking"]["type"], "adaptive",
        "4.8 must take the adaptive path, not legacy budget_tokens"
    );
    assert!(body["thinking"].get("budget_tokens").is_none());
    assert_eq!(
        body["output_config"]["effort"], "xhigh",
        "4.8 accepts xhigh — no downgrade to max"
    );
    assert!(
        body.get("temperature").is_none(),
        "4.8 removed sampling params; temperature must be stripped"
    );
}

#[test]
fn build_request_omits_thinking_on_legacy_model_when_off() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    // Pre-adaptive models default to no-thinking, so Off omits the field
    // entirely (byte-identical to prior behavior — no disabled block needed).
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::Off));
    let mut config = ProviderConfig::test_config("claude-3-5-sonnet");
    config.api_key = Some("sk-ant-api-test".to_string());

    let body = build_body(&payload, &config);
    assert!(
        body.get("thinking").is_none(),
        "legacy model + Off → thinking field omitted, got {:?}",
        body.get("thinking")
    );
}

#[test]
fn claude_37_explicit_off_omits_thinking_and_output_config() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::Off));
    let mut config = ProviderConfig::test_config("claude-3-7-sonnet");
    config.base_url = Some("https://api.anthropic.com".into());
    config.api_key = Some("sk-ant-api-test".into());

    let body = build_body(&payload, &config);
    assert!(body.get("thinking").is_none());
    assert!(body.get("output_config").is_none());
}

#[test]
fn thinking_wire_matrix_claude_request_guards() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::Medium));
    for model in [
        "claude-unknown-9",
        "claude-opus-4-7-fake",
        "claude-3-7-sonnet",
    ] {
        let mut config = ProviderConfig::test_config(model);
        if model == "claude-3-7-sonnet" {
            config.base_url = Some("https://gateway.invalid".into());
            config.model_defs.push(
                serde_json::from_value(
                    serde_json::json!({"id":model,"thinking_level_map":{"medium":"invalid"}}),
                )
                .unwrap(),
            );
        }
        let body = build_body(&payload, &config);
        assert!(body.get("thinking").is_none(), "{model}");
        assert!(body.get("output_config").is_none(), "{model}");
    }
    let body = build_body(
        &payload,
        &ProviderConfig::test_config("claude-sonnet-4-6-20251110"),
    );
    assert_eq!(body["output_config"]["effort"], "medium");
}

#[test]
fn thinking_wire_matrix_claude_off_request() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::Off));
    for model in [
        "claude-sonnet-5",
        "claude-opus-5",
        "claude-fable-5",
        "claude-opus-5-5",
        "claude-mythos-5-1",
    ] {
        let mut config = ProviderConfig::test_config(model);
        config.effort = Some("max".into());
        let body = build_body(&payload, &config);
        if matches!(model, "claude-sonnet-5" | "claude-opus-5") {
            assert_eq!(body["thinking"]["type"], "disabled", "{model}");
            assert!(body.get("output_config").is_none());
        } else {
            assert_eq!(body["thinking"]["type"], "adaptive", "{model}");
            assert_eq!(body["output_config"]["effort"], "low");
        }
    }
}

#[test]
fn thinking_wire_matrix_anthropic() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    let mut config = ProviderConfig::test_config("claude-opus-4-7");
    config.effort = Some("high".into());
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::Max));
    let body = build_body(&payload, &config);
    assert_eq!(body["output_config"]["effort"], "max");
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert!(body["thinking"].get("budget_tokens").is_none());
    let off = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::Off));
    assert!(build_body(&off, &config).get("output_config").is_none());
    let legacy = payload
        .with_model(Some("claude-3-7-sonnet".into()))
        .with_max_tokens(Some(4096));
    let body = build_body(&legacy, &config);
    assert_eq!(body["max_tokens"], 4096);
    assert_eq!(body["thinking"]["budget_tokens"], 3072);
    assert!(body.get("output_config").is_none());
}

#[test]
fn build_request_limits_budget_for_high_legacy_thinking() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    // A high budget must also leave room for an answer.
    let payload = RequestPayload::new(&msgs).with_think_level(Some(ThinkLevel::High));
    let mut config = ProviderConfig::test_config("claude-3-7-sonnet");
    config.api_key = Some("sk-ant-api-test".to_string());

    let body = build_body(&payload, &config);
    assert_eq!(body["thinking"]["budget_tokens"], 15_360);
    assert_eq!(body["max_tokens"], 16_384);
}

#[test]
fn build_request_legacy_thinking_under_cap_keeps_max_tokens() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    // Medium fits under the explicit 16k cap.
    let payload = RequestPayload::new(&msgs)
        .with_think_level(Some(ThinkLevel::Medium))
        .with_max_tokens(Some(16_384));
    let mut config = ProviderConfig::test_config("claude-3-7-sonnet");
    config.api_key = Some("sk-ant-api-test".to_string());

    let body = build_body(&payload, &config);
    assert_eq!(body["max_tokens"], 16_384);
}

#[test]
fn build_request_adaptive_thinking_does_not_inflate_max_tokens() {
    use crate::agents::thinking::ThinkLevel;
    use crate::providers::message::UnifiedMessage;
    let msgs = [UnifiedMessage::user("Hi")];
    // XHigh on an adaptive model uses output_config.effort, no budget_tokens.
    let payload = RequestPayload::new(&msgs)
        .with_think_level(Some(ThinkLevel::XHigh))
        .with_max_tokens(Some(8_192));
    let mut config = ProviderConfig::test_config("claude-opus-4-7");
    config.api_key = Some("sk-ant-api-test".to_string());

    let body = build_body(&payload, &config);
    assert_eq!(
        body["max_tokens"], 8_192,
        "adaptive thinking must not trigger the legacy-budget bump"
    );
}

fn domestic_config(model: &str, url: &str) -> ProviderConfig {
    let mut config = ProviderConfig::test_config(model);
    config.api_key = Some("test-key".into());
    config.base_url = Some(url.into());
    config
}

#[test]
fn kimi_k31_sends_only_output_effort() {
    use crate::agents::thinking::ThinkLevel::*;
    let config = domestic_config("kimi-k3.1-pro", "https://api.moonshot.cn/anthropic");
    for (level, effort) in [(Off, "low"), (Low, "low"), (High, "high"), (Max, "max")] {
        let body = build_body(
            &RequestPayload::new(&[]).with_think_level(Some(level)),
            &config,
        );
        assert_eq!(body["output_config"]["effort"], effort, "{level:?}");
        assert!(body.get("thinking").is_none());
    }
}

#[test]
fn minimax_adaptive_effort_omits_claude_display() {
    use crate::agents::thinking::ThinkLevel::*;
    for model in ["MiniMax-M4", "MiniMax-M4-Highspeed", "MiniMax-M3.1-Flash"] {
        let config = domestic_config(model, "https://api.minimax.io/anthropic");
        for (level, effort) in [
            (Off, "low"),
            (Low, "low"),
            (Medium, "medium"),
            (High, "high"),
            (XHigh, "xhigh"),
            (Max, "max"),
        ] {
            let body = build_body(
                &RequestPayload::new(&[]).with_think_level(Some(level)),
                &config,
            );
            assert_eq!(
                body["thinking"],
                serde_json::json!({"type":"adaptive"}),
                "{model} {level:?}"
            );
            assert_eq!(body["output_config"]["effort"], effort, "{model} {level:?}");
        }
    }
}

#[test]
fn minimax_m3_only_supports_off() {
    use crate::agents::thinking::ThinkLevel::*;
    use crate::providers::adapter::ProtocolAdapter;
    let config = domestic_config("MiniMax-M3", "https://api.minimaxi.com/anthropic");
    let body = build_body(
        &RequestPayload::new(&[]).with_think_level(Some(Off)),
        &config,
    );
    assert_eq!(body["thinking"], serde_json::json!({"type":"disabled"}));
    assert!(body.get("output_config").is_none());
    let protocol = AnthropicProtocol::new(reqwest::Client::new());
    for level in [Minimal, Low, Medium, High, XHigh, Max] {
        let payload = RequestPayload::new(&[]).with_think_level(Some(level));
        let error = protocol.build_request(&payload, &config).unwrap_err();
        assert!(error.to_string().contains("MiniMax-M3"), "{error}");
    }
}

#[test]
fn custom_domestic_effort_requires_and_preserves_explicit_mapping() {
    use crate::agents::thinking::ThinkLevel::High;
    let payload = RequestPayload::new(&[]).with_think_level(Some(High));
    for model in ["kimi-k3.1-pro", "MiniMax-M4"] {
        let mut config = domestic_config(model, "https://gateway.invalid/anthropic");
        let body = build_body(&payload, &config);
        assert!(body.get("thinking").is_none());
        assert!(body.get("output_config").is_none());
        config.model_defs.push(
            serde_json::from_value(serde_json::json!({
                "id": model, "thinking_level_map": {"high":"high"}
            }))
            .unwrap(),
        );
        let body = build_body(&payload, &config);
        assert_eq!(body["output_config"]["effort"], "high", "{model}");
        if model == "MiniMax-M4" {
            assert_eq!(body["thinking"], serde_json::json!({"type":"adaptive"}));
        } else {
            assert!(body.get("thinking").is_none());
        }
    }
}

#[test]
fn minimax_minimal_inherits_lowest_unique_positive() {
    use crate::agents::thinking::ThinkLevel::Minimal;
    let mut config = domestic_config("MiniMax-M4", "https://gateway.invalid/anthropic");
    config.model_defs.push(
        serde_json::from_value(serde_json::json!({
            "id": "MiniMax-M4", "thinking_level_map": {"low":"max", "high":"high", "max":"max"}
        }))
        .unwrap(),
    );
    let payload = RequestPayload::new(&[]).with_think_level(Some(Minimal));
    let body = build_body(&payload, &config);
    assert_eq!(body["output_config"]["effort"], "high");
    assert_eq!(body["thinking"], serde_json::json!({"type":"adaptive"}));
}
