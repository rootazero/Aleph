use super::*;

#[tokio::test]
async fn thought_translation_cache_revision_tracks_effective_llm_credentials() {
    use crate::providers::{adapter::RequestPayload, create_provider, DefaultProviderHandle};

    let mut config = Config::default();
    let mut pc = crate::config::ProviderConfig::test_config("org/model");
    pc.protocol = Some("openai".into());
    pc.base_url = Some("http://127.0.0.1:1/v1".into());
    pc.enabled = true;
    config.providers.insert("translator".into(), pc.clone());
    config.thought_translation.ai_model = Some("translator/org/model".into());
    let build = |key: &str, model: &str| {
        let mut input = pc.clone();
        input.api_key = Some(key.into());
        input.models = vec![model.into()];
        create_provider("translator", input).unwrap()
    };
    let registry = MultiProviderRegistry::new("translator".into(), build("first", "org/model"));
    let (_, original, Binding::Ai(cached)) = ai_destination(&config, &registry).unwrap() else {
        panic!()
    };
    let purpose = registry
        .bind_transport("translator", build("first", "summary"))
        .unwrap();
    registry.register("translator".into(), build("first", "org/model"));
    assert_eq!(ai_destination(&config, &registry).unwrap().1, original);
    assert!(Arc::ptr_eq(&registry.current(), &cached.provider));
    registry.register("translator".into(), build("second", "org/model"));
    assert_ne!(ai_destination(&config, &registry).unwrap().1, original);
    assert!(registry
        .bind_transport("translator", build("first", "summary"))
        .is_none());
    for stale in [cached.provider, purpose] {
        assert!(matches!(
            stale.process(RequestPayload::new(&[])).await,
            Err(crate::error::AlephError::PermissionDenied { .. })
        ));
    }
    registry.close();
    assert!(ai_destination(&config, &registry).is_none());
}

fn route_and_connection() -> (EventRoute, ConnectionState) {
    let mut state = ConnectionState::new("127.0.0.1".parse().unwrap(), true);
    state.first_message = false;
    state.caller_user = Some("alice".into());
    state.verified_user = Some("alice".into());
    let route = EventRoute {
        identity: Identity {
            role: Some(state.caller_role.clone()),
            user: state.caller_user.clone(),
            verified: state.verified_user.clone(),
            loopback: true,
        },
        generation: "generation-a".into(),
        cancel: CancellationToken::new(),
    };
    (route, state)
}

#[test]
fn thought_translation_updates_require_current_connection_identity_and_generation() {
    let (route, mut state) = route_and_connection();
    let event = json!({
        "connection_id": "connection-a",
        "request_id": "request-a",
        "generation": "generation-a",
        "update": { "type": "delta", "text": "译文" }
    });

    assert!(route.admits_event(&event, "connection-a", &state, "request-a"));
    assert!(!route.admits_event(&event, "connection-b", &state, "request-a"));
    for key in ["generation", "request_id"] {
        let mut stale = event.clone();
        stale[key] = json!("previous");
        assert!(!route.admits_event(&stale, "connection-a", &state, "request-a"));
    }
    state.verified_user = Some("bob".into());
    assert!(!route.admits_event(&event, "connection-a", &state, "request-a"));
}

#[test]
fn thought_translation_decodes_the_real_mcp_content_envelope() {
    let mut result = json!({
        "content": [{"type": "text", "text": "{\"text\":\"译文\"}"}],
        "isError": false,
    });
    assert_eq!(machine_translation_text(&result).as_deref(), Some("译文"));
    result["content"][0]["text"] = json!("a free-form tool response");
    assert_eq!(machine_translation_text(&result), None);
}

#[test]
fn thought_translation_cancel_drops_queued_text_and_keeps_terminal_failure() {
    let (route, state) = route_and_connection();
    let mut event = json!({
        "connection_id": "connection-a",
        "request_id": "request-a",
        "generation": "generation-a",
        "update": { "type": "completed", "text": "译文" }
    });

    assert!(route.admits_event(&event, "connection-a", &state, "request-a"));
    route.cancel.cancel();
    assert!(!route.admits_event(&event, "connection-a", &state, "request-a"));
    event["update"] = json!({"type": "failed", "code": "cancelled"});
    assert!(route.admits_event(&event, "connection-a", &state, "request-a"));
}
