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
