use super::*;

#[test]
fn provider_usage_serializes_with_agent_id_and_token_split() {
    let event = LoopTraceEvent::ProviderUsage {
        agent_id: "subagent-foo".into(),
        input_tokens: 250,
        output_tokens: 75,
        cache_read_tokens: Some(100),
        cache_creation_tokens: Some(30),
        thinking_tokens: None,
        attempt_id: None,
        facts: None,
    };
    let json = serde_json::to_string(&event).expect("serialize");
    assert!(json.contains(r#""type":"provider_usage""#));
    assert!(json.contains(r#""agent_id":"subagent-foo""#));
    assert!(json.contains(r#""cache_creation_tokens":30"#));
    assert!(json.contains(r#""cache_read_tokens":100"#));
}

#[test]
fn cache_health_degraded_serializes_with_scope_and_streak() {
    let event = LoopTraceEvent::CacheHealthDegraded {
        scope: "writer\u{1f}agent:writer:main".into(),
        streak: 3,
        reads: 10,
        writes: 50_000,
        prefix_changed: Some(false),
    };
    let json = serde_json::to_string(&event).expect("serialize");
    assert!(json.contains(r#""type":"cache_health_degraded""#));
    assert!(json.contains(r#""streak":3"#));
    assert!(json.contains(r#""writes":50000"#));
    // Round-trips — task_traces stores these blobs and the doctor check
    // re-reads them.
    let back: LoopTraceEvent = serde_json::from_str(&json).expect("deserialize");
    assert!(matches!(
        back,
        LoopTraceEvent::CacheHealthDegraded { streak: 3, .. }
    ));
}

#[test]
fn mcp_scope_attached_serializes_with_agent_id_and_counts() {
    let event = LoopTraceEvent::McpScopeAttached {
        agent_id: "git-research".into(),
        references: vec!["github".into()],
        inline_count: 2,
    };
    let json = serde_json::to_string(&event).expect("serialize");
    assert!(json.contains(r#""type":"mcp_scope_attached""#));
    assert!(json.contains(r#""agent_id":"git-research""#));
    assert!(json.contains(r#""inline_count":2"#));
}

#[test]
fn mcp_scope_cleaned_serializes_with_leaked_flag() {
    let event = LoopTraceEvent::McpScopeCleaned {
        agent_id: "git-research".into(),
        leaked: true,
    };
    let json = serde_json::to_string(&event).expect("serialize");
    assert!(json.contains(r#""type":"mcp_scope_cleaned""#));
    assert!(json.contains(r#""leaked":true"#));
}
