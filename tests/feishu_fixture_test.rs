#[test]
fn test_feishu_config_deserialize() {
    let json = serde_json::json!({
        "app_id": "test-app",
        "app_secret": "test-secret"
    });
    let config: alephcore::gateway::interfaces::feishu::FeishuConfig =
        serde_json::from_value(json).unwrap();
    assert_eq!(config.app_id, "test-app");
    assert_eq!(config.app_secret, "test-secret");
}
