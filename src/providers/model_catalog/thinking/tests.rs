use super::*;

fn profile(protocol: &str, model: &str) -> ThinkingProfile {
    ThinkingProfile::for_protocol(protocol, model, &ProviderConfig::test_config(model))
}

#[test]
fn thinking_wire_matrix() {
    use ThinkingWire::*;
    let claude = profile("anthropic", "claude-opus-4-7");
    let legacy = profile("anthropic", "claude-3-7-sonnet");
    let gemini = profile("gemini", "google/gemini-3-flash-preview");
    let pro = profile("gemini", "gemini-2.5-pro");
    let gpt = profile("openai", "openai/gpt-5.2-2025-12-11");
    for (i, level) in ThinkLevel::ALL.into_iter().enumerate() {
        let budget = [0, 1024, 2048, 8192, 16384, 16384, 16384][i];
        let effort = ["none", "low", "low", "medium", "high", "xhigh", "xhigh"][i];
        let adaptive = ["", "low", "low", "medium", "high", "xhigh", "max"][i];
        let google = [
            "MINIMAL", "MINIMAL", "LOW", "MEDIUM", "HIGH", "HIGH", "HIGH",
        ][i];
        assert_eq!(
            gpt.resolve(level, 32768).unwrap().wire,
            OpenAiEffort(effort)
        );
        assert_eq!(
            claude.resolve(level, 32768).unwrap().wire,
            if i == 0 {
                ClaudeDisabled
            } else {
                ClaudeAdaptive(adaptive)
            }
        );
        assert_eq!(
            legacy.resolve(level, 32768).unwrap().wire,
            if i == 0 { Omit } else { ClaudeBudget(budget) }
        );
        assert_eq!(
            gemini.resolve(level, 32768).unwrap().wire,
            GeminiLevel(google)
        );
        assert_eq!(
            pro.resolve(level, 32768).unwrap().wire,
            GeminiBudget(budget.max(128))
        );
    }
    assert_eq!(claude.choices(32768), [Off, Low, Medium, High, XHigh, Max]);
    assert_eq!(pro.choices(32768), [Minimal, Low, Medium, High]);
    assert_eq!(pro.resolve(Off, 32768).unwrap().effective, Some(Minimal));
    assert!(legacy.resolve(Minimal, 1024).is_err());
    assert!(legacy.resolve(Max, 1024).is_err());
    assert_eq!(
        legacy.resolve(Max, 12288).unwrap().reason,
        Some(Adjustment::OutputLimit)
    );
    assert!(pro.resolve(Off, 128).is_err());
    assert_eq!(legacy.choices(2048), [Off, Minimal]);
    assert_eq!(profile("openai", "unknown").choices(32768), []);
    assert!(profile("anthropic", "claude-unknown")
        .choices(32768)
        .is_empty());
    assert_eq!(
        profile("gemini", "google/gemini-flash-2.5")
            .resolve(Off, 4096)
            .unwrap()
            .wire,
        GeminiBudget(0)
    );
    assert_eq!(
        profile("openai", "o3mini").choices(32768),
        [Low, Medium, High]
    );
    assert_eq!(
        profile("openai", "kimi-k3").choices(32768),
        [Low, High, Max]
    );
}

#[test]
fn thinking_wire_matrix_invalid_endpoint_maps() {
    for (protocol, model) in [
        ("gemini", "gemini-2.5-flash"),
        ("gemini", "gemini-2.5-pro"),
        ("gemini", "gemini-3-flash-preview"),
        ("anthropic", "claude-3-7-sonnet"),
    ] {
        for map in [
            serde_json::json!({}),
            serde_json::json!({"medium":"invalid", "off":"8192", "low":"0"}),
        ] {
            let mut config = ProviderConfig::test_config(model);
            config.base_url = Some("https://gateway.invalid".into());
            config.model_defs.push(
                serde_json::from_value(serde_json::json!({"id": model, "thinking_level_map": map}))
                    .unwrap(),
            );
            let target = ThinkingProfile::for_protocol(protocol, model, &config);
            assert!(target.choices(16384).is_empty(), "{model}");
            for level in [Off, Medium] {
                assert_eq!(
                    target.resolve(level, 16384).unwrap().wire,
                    ThinkingWire::Omit
                );
            }
        }
        let mut config = ProviderConfig::test_config(model);
        config.base_url = Some("https://gateway.invalid".into());
        let declared = if model == "gemini-3-flash-preview" {
            "MEDIUM"
        } else {
            "4096"
        };
        config.model_defs.push(
            serde_json::from_value(serde_json::json!({
                "id":model,"thinking_level_map":{"medium":declared,"low":"invalid"}
            }))
            .unwrap(),
        );
        assert_eq!(
            ThinkingProfile::for_protocol(protocol, model, &config).choices(16384),
            [Medium],
            "{model}"
        );
    }
}

#[test]
fn thinking_wire_matrix_claude_off() {
    for model in ["claude-sonnet-5", "claude-opus-5", "claude-opus-5-20261201"] {
        let target = profile("anthropic", model);
        assert!(target.choices(16384).contains(&Off), "{model}");
        assert_eq!(
            target.resolve(Off, 16384).unwrap().wire,
            ThinkingWire::ClaudeDisabled
        );
    }
    for model in [
        "claude-fable-5",
        "claude-fable-5-1",
        "claude-mythos-5",
        "claude-mythos-5-1",
        "claude-opus-5-5",
    ] {
        let target = profile("anthropic", model);
        assert!(!target.choices(16384).contains(&Off), "{model}");
        assert_eq!(
            target.resolve(Off, 16384).unwrap().wire,
            ThinkingWire::ClaudeAdaptive("low"),
            "{model}"
        );
    }
}

#[test]
fn thinking_wire_matrix_verified_models() {
    for (protocol, model) in [
        ("anthropic", "claude-unknown-9"),
        ("anthropic", "claude-opus-9"),
        ("anthropic", "claude-opus-4-7-fake"),
        ("anthropic", "claude-haiku-5"),
        ("gemini", "gemini-30-flash"),
        ("gemini", "gemini-3.9-pro"),
        ("gemini", "gemini-2.5-proxy"),
        ("gemini", "gemini-2.5-flash-lite-fake"),
    ] {
        assert!(
            profile(protocol, model).choices(16384).is_empty(),
            "{model}"
        );
    }
    for (protocol, model, base) in [
        (
            "anthropic",
            "claude-sonnet-4-6-20251110",
            "claude-sonnet-4-6",
        ),
        ("gemini", "gemini-2.5-pro-preview-06-05", "gemini-2.5-pro"),
        ("gemini", "gemini-3.1-pro-preview", "gemini-3.1-pro"),
    ] {
        let menu = profile(protocol, model).choices(16384);
        assert!(!menu.is_empty(), "{model}");
        assert_eq!(menu, profile(protocol, base).choices(16384));
    }
}

#[test]
fn thinking_wire_matrix_endpoint_and_map() {
    let mut config = ProviderConfig::test_config("gpt-5.2");
    config.model_defs.push(
        serde_json::from_value(serde_json::json!({
            "id":"gpt-5.2", "thinking_level_map":{"medium":"high", "high":"invalid"}
        }))
        .unwrap(),
    );
    let resolve =
        |config: &ProviderConfig| ThinkingProfile::for_protocol("openai", "gpt-5.2", config);
    let public = resolve(&config);
    assert_eq!(public.resolve(Medium, 32768).unwrap().effective, Some(High));
    assert_eq!(public.choices(32768), [Off, Low, High, XHigh]);
    config.base_url = Some("https://gateway.invalid/v1".into());
    assert!(resolve(&config).choices(32768).is_empty());
    assert_eq!(
        resolve(&config).resolve(Max, 32768).unwrap().wire,
        ThinkingWire::Omit
    );
    config.model_defs[0].compat = Some(
        serde_json::from_value(serde_json::json!({"supports_reasoning_effort":true})).unwrap(),
    );
    assert_eq!(
        resolve(&config).resolve(Max, 32768).unwrap().effective,
        Some(XHigh)
    );
    config.base_url = Some("https://api.deepseek.com/v1".into());
    assert!(resolve(&config).choices(32768).is_empty());
    config.base_url = None;
    config.model_defs[0].reasoning = Some(false);
    assert!(resolve(&config).choices(32768).is_empty());
}

#[test]
fn thinking_wire_matrix_declared_budget_limits() {
    let mut config = ProviderConfig::test_config("gemini-2.5-flash");
    config.model_defs.push(
        serde_json::from_value(serde_json::json!({
            "id":"google/gemini-flash-2.5", "max_output_tokens":22000,
            "thinking_level_map":{"max":"32768", "medium":"3072", "low":"-1"}
        }))
        .unwrap(),
    );
    let p = ThinkingProfile::for_protocol("gemini", config.default_model(), &config);
    assert_eq!(
        p.resolve(Low, 32768).unwrap().wire,
        ThinkingWire::GeminiBudget(2048)
    );
    assert_eq!(
        p.resolve(Medium, 32768).unwrap().wire,
        ThinkingWire::GeminiBudget(3072)
    );
    assert_eq!(
        p.resolve(Max, 32768).unwrap().wire,
        ThinkingWire::GeminiBudget(20976)
    );
    assert_eq!(
        p.resolve(Max, 20000).unwrap().wire,
        ThinkingWire::GeminiBudget(18976)
    );
    assert!(p.choices(32768).contains(&Max));
    assert!(!p.choices(8192).contains(&Max));

    config.model_defs[0].max_output_tokens = Some(65536);
    let wide = ThinkingProfile::for_protocol("gemini", config.default_model(), &config);
    let capped = wide.resolve(Max, 65536).unwrap();
    assert_eq!(capped.wire, ThinkingWire::GeminiBudget(24576));
    assert_eq!(capped.reason, Some(Adjustment::OutputLimit));
    config.model_defs[0].max_output_tokens = Some(22000);

    config.model_defs[0]
        .thinking_level_map
        .as_mut()
        .unwrap()
        .low = Some("8192".into());
    config.model_defs[0]
        .thinking_level_map
        .as_mut()
        .unwrap()
        .medium = None;
    let p = ThinkingProfile::for_protocol("gemini", config.default_model(), &config);
    assert!(!p.choices(32768).contains(&Low));
    assert_eq!(p.resolve(Low, 32768).unwrap().effective, Some(Medium));
}

fn profile_at(protocol: &str, model: &str, base_url: &str) -> ThinkingProfile {
    let mut config = ProviderConfig::test_config(model);
    config.base_url = Some(base_url.into());
    ThinkingProfile::for_protocol(protocol, model, &config)
}

const KIMI: [&str; 3] = ["kimi-k3", "kimi-k3.1-pro", "kimi-k3.1-pro-highspeed"];
const MINIMAX: [&str; 3] = ["MiniMax-M4", "MiniMax-M4-Highspeed", "MiniMax-M3.1-Flash"];
const THREE: [ThinkLevel; 7] = [Low, Low, Low, High, High, Max, Max];
const FIVE: [ThinkLevel; 7] = [Low, Low, Low, Medium, High, XHigh, Max];

fn assert_matrix(
    p: ThinkingProfile,
    choices: &[ThinkLevel],
    expected: [ThinkLevel; 7],
    wire: impl Fn(ThinkLevel) -> ThinkingWire,
) {
    assert_eq!(p.choices(32768), choices, "{p:?}");
    for (level, effective) in ThinkLevel::ALL.into_iter().zip(expected) {
        assert_eq!(
            p.resolve(level, 32768).unwrap(),
            ResolvedThinking {
                effective: Some(effective),
                reason: (level != effective).then_some(Adjustment::LevelUnavailable),
                wire: wire(effective)
            },
            "{level:?} {p:?}"
        );
    }
}

fn switched(level: ThinkLevel, glm: bool) -> ThinkingWire {
    ThinkingWire::OpenAiThinking(OpenAiThinking {
        effort: match level {
            Off if glm => Some("none"),
            Off => None,
            _ => Some(level.id()),
        },
        state: if level == Off {
            OpenAiThinkingState::Disabled
        } else {
            OpenAiThinkingState::Enabled
        },
        clear_thinking: (glm && level != Off).then_some(false),
    })
}

#[test]
fn deepseek_flash_chat_matrix() {
    for model in ["deepseek-flash", "deepseek-v4-pro"] {
        assert_matrix(
            profile_at("openai-chat", model, "https://api.deepseek.com/v1"),
            &[Off, Low, High, Max],
            [Off, Low, Low, High, High, Max, Max],
            |l| switched(l, false),
        );
    }
}

#[test]
fn kimi_k31_chat_matrix() {
    for model in KIMI {
        assert_matrix(
            profile_at("openai", model, "https://api.moonshot.cn/v1"),
            &[Low, High, Max],
            THREE,
            |l| ThinkingWire::OpenAiEffort(l.id()),
        );
    }
}

fn assert_m3(p: ThinkingProfile, disabled: ThinkingWire) {
    assert_eq!(p.choices(32768), [Off]);
    assert_eq!(p.resolve(Off, 32768).unwrap().wire, disabled);
    for level in ThinkLevel::ALL.into_iter().skip(1) {
        assert_eq!(
            p.resolve(level, 32768).unwrap(),
            ResolvedThinking {
                effective: None,
                reason: Some(Adjustment::Unsupported),
                wire: ThinkingWire::Omit
            }
        );
    }
}

#[test]
fn minimax_openai_matrix() {
    for model in MINIMAX {
        assert_matrix(
            profile_at("openai", model, "https://api.minimax.io/v1"),
            &[Low, Medium, High, XHigh, Max],
            FIVE,
            |l| ThinkingWire::OpenAiEffort(l.id()),
        );
    }
    assert_m3(
        profile_at("openai", "MiniMax-M3", "https://api.minimaxi.com/v1"),
        switched(Off, true),
    );
}

#[test]
fn glm_chat_matrix() {
    for model in ["glm-5.4", "GLM-5.3", "glm-5.3-flash"] {
        assert_matrix(
            profile_at("openai", model, "https://api.z.ai/api/paas/v4"),
            &[Low, High, Max],
            THREE,
            |l| switched(l, true),
        );
    }
    assert_matrix(
        profile_at("openai", "GLM-5.2", "https://open.bigmodel.cn/api/paas/v4"),
        &[Off, High, Max],
        [Off, Off, High, High, High, Max, Max],
        |l| switched(l, true),
    );
}

#[test]
fn anthropic_kimi_minimax_matrix() {
    for model in KIMI {
        assert_matrix(
            profile_at("anthropic", model, "https://api.moonshot.ai/anthropic"),
            &[Low, High, Max],
            THREE,
            |l| ThinkingWire::AnthropicEffort(l.id()),
        );
    }
    for model in MINIMAX {
        assert_matrix(
            profile_at("anthropic", model, "https://api.minimaxi.com/anthropic"),
            &[Low, Medium, High, XHigh, Max],
            FIVE,
            |l| ThinkingWire::AnthropicAdaptiveEffort(l.id()),
        );
    }
    assert_m3(
        profile_at(
            "anthropic",
            "MiniMax-M3",
            "https://api.minimax.io/anthropic",
        ),
        ThinkingWire::ClaudeDisabled,
    );
}

#[test]
fn forced_thinking_models_adjust_off_to_low() {
    for (model, base) in [
        (KIMI[1], "https://api.moonshot.ai"),
        (MINIMAX[0], "https://api.minimax.io"),
        (MINIMAX[2], "https://api.minimaxi.com"),
        ("glm-5.4", "https://api.z.ai"),
    ] {
        let r = profile_at("openai", model, base)
            .resolve(Off, 32768)
            .unwrap();
        assert_eq!(r.effective, Some(Low));
        assert_eq!(r.reason, Some(Adjustment::LevelUnavailable));
        assert!(matches!(
            r.wire,
            ThinkingWire::OpenAiEffort("low")
                | ThinkingWire::OpenAiThinking(OpenAiThinking {
                    state: OpenAiThinkingState::Enabled,
                    effort: Some("low"),
                    ..
                })
        ));
    }
}

#[test]
fn responses_matrix_is_narrower_than_chat() {
    for model in MINIMAX {
        assert_matrix(
            profile_at("openai-responses", model, "https://api.minimax.io/v1"),
            &[Low, Medium, High, XHigh, Max],
            FIVE,
            |l| ThinkingWire::OpenAiEffort(l.id()),
        );
    }
    for (model, base) in [
        (KIMI[1], "https://api.moonshot.ai"),
        ("deepseek-flash", "https://api.deepseek.com"),
        ("glm-5.4", "https://api.z.ai"),
        ("MiniMax-M3", "https://api.minimax.io"),
    ] {
        assert!(profile_at("openai-responses", model, base)
            .choices(32768)
            .is_empty());
    }
}

#[test]
fn unknown_endpoint_requires_explicit_map_but_map_grants_full_wire() {
    for (protocol, model, wire) in [
        ("openai", "glm-5.4", switched(High, true)),
        ("anthropic", KIMI[1], ThinkingWire::AnthropicEffort("high")),
    ] {
        let mut config = ProviderConfig::test_config(model);
        config.base_url = Some("https://gateway.invalid".into());
        assert!(ThinkingProfile::for_protocol(protocol, model, &config)
            .choices(32768)
            .is_empty());
        config.model_defs.push(
            serde_json::from_value(serde_json::json!({
                "id": model,
                "thinking_level_map": {"high":"high","medium":"invalid","off":"none"}
            }))
            .unwrap(),
        );
        let p = ThinkingProfile::for_protocol(protocol, model, &config);
        assert_eq!(p.choices(32768), [High]);
        assert_eq!(p.resolve(High, 32768).unwrap().wire, wire);
        assert!(
            ThinkingProfile::for_protocol("openai-responses", model, &config)
                .choices(32768)
                .is_empty()
        );
    }
}

#[test]
fn domestic_models_require_matching_endpoint_and_exact_generation() {
    for (protocol, model, base) in [
        ("openai", "glm-5.4-test", "https://api.z.ai"),
        ("openai", "deepseek-v4-flash", "https://api.deepseek.com"),
        ("openai", "MiniMax-M4-preview", "https://api.minimax.io"),
        ("openai", "kimi-k3.1-pro-fake", "https://api.moonshot.cn"),
        ("openai", KIMI[1], "https://api.kimi.com/coding/v1"),
        ("anthropic", KIMI[1], "https://api.kimi.com/coding"),
        ("anthropic", KIMI[1], "https://api.minimax.io/anthropic"),
        ("anthropic", MINIMAX[0], "https://api.moonshot.cn/anthropic"),
        ("openai", MINIMAX[0], "https://api.z.ai"),
    ] {
        assert!(
            profile_at(protocol, model, base).choices(32768).is_empty(),
            "{model} {base}"
        );
    }
}

fn assert_custom_xhigh(protocol: &str, model: &str, high: ThinkingWire, max: ThinkingWire) {
    for (map, effective, wire) in [
        (serde_json::json!({"high":"high", "max":"max"}), Max, max),
        (
            serde_json::json!({"high":"high", "xhigh":"high", "max":"max"}),
            High,
            high,
        ),
        (
            serde_json::json!({"high":"high", "max":"invalid"}),
            High,
            high,
        ),
    ] {
        let mut config = ProviderConfig::test_config(model);
        config.base_url = Some("https://gateway.invalid".into());
        config.model_defs.push(
            serde_json::from_value(serde_json::json!({
                "id": model, "thinking_level_map": map
            }))
            .unwrap(),
        );
        let profile = ThinkingProfile::for_protocol(protocol, model, &config);
        let choices: &[ThinkLevel] = if map["max"] == "max" {
            &[High, Max]
        } else {
            &[High]
        };
        assert_eq!(profile.choices(32768), choices);
        assert_eq!(
            profile.resolve(XHigh, 32768).unwrap(),
            ResolvedThinking {
                effective: Some(effective),
                reason: Some(Adjustment::LevelUnavailable),
                wire,
            },
            "{model} {map}"
        );
    }
}

#[test]
fn custom_glm_chat_xhigh_inherits_authorized_max() {
    assert_custom_xhigh(
        "openai-chat",
        "glm-5.4",
        switched(High, true),
        switched(Max, true),
    );
}

#[test]
fn custom_deepseek_chat_xhigh_inherits_authorized_max() {
    assert_custom_xhigh(
        "openai-chat",
        "deepseek-flash",
        switched(High, false),
        switched(Max, false),
    );
}

#[test]
fn custom_kimi_anthropic_xhigh_inherits_authorized_max() {
    assert_custom_xhigh(
        "anthropic",
        "kimi-k3.1-pro",
        ThinkingWire::AnthropicEffort("high"),
        ThinkingWire::AnthropicEffort("max"),
    );
}

fn assert_custom_minimax_xhigh(protocol: &str) {
    let model = "MiniMax-M4";
    let mut config = ProviderConfig::test_config(model);
    config.base_url = Some("https://gateway.invalid".into());
    config.model_defs.push(
        serde_json::from_value(serde_json::json!({
            "id": model, "thinking_level_map": {"high":"high", "max":"max"}
        }))
        .unwrap(),
    );
    let profile = ThinkingProfile::for_protocol(protocol, model, &config);
    assert_eq!(profile.choices(32768), [High, Max]);
    assert_eq!(
        profile.resolve(XHigh, 32768).unwrap(),
        ResolvedThinking {
            effective: Some(High),
            reason: Some(Adjustment::LevelUnavailable),
            wire: ThinkingWire::OpenAiEffort("high"),
        }
    );
}

#[test]
fn custom_minimax_chat_xhigh_inherits_high() {
    assert_custom_minimax_xhigh("openai-chat");
}

#[test]
fn custom_minimax_responses_xhigh_inherits_high() {
    assert_custom_minimax_xhigh("openai-responses");
}

#[test]
fn forced_off_uses_lowest_unique_choice_despite_minimal_max_alias() {
    for (model, base, low, max) in [
        (
            "MiniMax-M4",
            "https://api.minimax.io/v1",
            ThinkingWire::OpenAiEffort("low"),
            ThinkingWire::OpenAiEffort("max"),
        ),
        (
            "kimi-k3.1-pro",
            "https://api.moonshot.cn/v1",
            ThinkingWire::OpenAiEffort("low"),
            ThinkingWire::OpenAiEffort("max"),
        ),
        (
            "glm-5.4",
            "https://api.z.ai/api/paas/v4",
            switched(Low, true),
            switched(Max, true),
        ),
    ] {
        let mut config = ProviderConfig::test_config(model);
        config.base_url = Some(base.into());
        config.model_defs.push(
            serde_json::from_value(serde_json::json!({
                "id": model,
                "thinking_level_map": {"minimal":"max", "low":"low", "high":"high", "max":"max"}
            }))
            .unwrap(),
        );
        let profile = ThinkingProfile::for_protocol("openai-chat", model, &config);
        assert_eq!(profile.choices(32768).first(), Some(&Low), "{model}");
        assert_eq!(
            profile.resolve(Minimal, 32768).unwrap().wire,
            max,
            "{model}"
        );
        assert_eq!(
            profile.resolve(Off, 32768).unwrap(),
            ResolvedThinking {
                effective: Some(Low),
                reason: Some(Adjustment::LevelUnavailable),
                wire: low,
            },
            "{model}"
        );
    }
}

#[test]
fn minimax_minimal_inherits_lowest_unique_positive() {
    let mut config = ProviderConfig::test_config("MiniMax-M4");
    config.base_url = Some("https://gateway.invalid/v1".into());
    config.model_defs.push(
        serde_json::from_value(serde_json::json!({
            "id": "MiniMax-M4", "thinking_level_map": {"low":"max", "high":"high", "max":"max"}
        }))
        .unwrap(),
    );
    let profile = ThinkingProfile::for_protocol("openai-chat", "MiniMax-M4", &config);
    assert_eq!(profile.choices(32768), [High, Max]);
    assert_eq!(
        profile.resolve(Minimal, 32768).unwrap(),
        ResolvedThinking {
            effective: Some(High),
            reason: Some(Adjustment::LevelUnavailable),
            wire: ThinkingWire::OpenAiEffort("high"),
        }
    );
    assert_eq!(
        profile.resolve(Low, 32768).unwrap().wire,
        ThinkingWire::OpenAiEffort("max")
    );
    assert_eq!(
        profile.resolve(Medium, 32768).unwrap().effective,
        Some(High)
    );
}
