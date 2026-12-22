use super::*;
use crate::capability::ownership::OwnershipTree;
use crate::gateway::{
    agent_instance::{AgentInstance, AgentInstanceConfig},
    caller_identity::with_verified_caller_identity,
    handlers::session::handle_create_db,
    session_manager::{SessionManager, SessionManagerConfig},
};
use crate::scope::{with_scope, ScopeAttribution};
use crate::thinker::MultiProviderRegistry;

fn provider(endpoint: &str) -> Arc<dyn crate::providers::AiProvider> {
    let mut config = crate::config::ProviderConfig::test_config("gpt-5.2");
    config.base_url = Some(endpoint.to_owned());
    config.protocol = Some("openai".into());
    crate::providers::create_provider("fixture", config).unwrap()
}

async fn as_user<T>(user: &str, fut: impl std::future::Future<Output = T>) -> T {
    with_verified_caller_identity(
        Some("member".into()),
        Some(user.into()),
        false,
        None,
        Some(user.into()),
        with_scope(Some(ScopeAttribution::personal(user)), fut),
    )
    .await
}

async fn fixture(
    store: Arc<dyn SessionStore>,
    tmp: &tempfile::TempDir,
) -> (
    Arc<ThinkingResource>,
    Arc<MultiProviderRegistry>,
    impl Fn(&str, Value) -> std::pin::Pin<Box<dyn std::future::Future<Output = JsonRpcResponse>>>,
) {
    let agents = Arc::new(AgentRegistry::new());
    let config = AgentInstanceConfig {
        agent_id: "main".into(),
        workspace: tmp.path().join("workspace"),
        agent_dir: tmp.path().join("agent"),
        ..Default::default()
    };
    agents
        .register(AgentInstance::new(config, store.clone()).unwrap())
        .await;
    let host = ProjectionHost::mount(Default::default(), Arc::new(OwnershipTree::new()));
    let registry = Arc::new(MultiProviderRegistry::new(
        "fixture".into(),
        provider("https://api.openai.com/v1"),
    ));
    let resource = Arc::new(ThinkingResource::new(
        host.clone(),
        store.clone(),
        agents,
        registry.clone(),
    ));
    let handler = resource.clone();
    let call = move |method: &str,
                     params: Value|
          -> std::pin::Pin<Box<dyn std::future::Future<Output = JsonRpcResponse>>> {
        let req = JsonRpcRequest::with_id(method, Some(params), json!(1));
        let resource = handler.clone();
        // Keep the patch future out of every nested identity scope in this scenario.
        Box::pin(async move {
            if req.method == "sessions.patch" {
                return Box::pin(
                    crate::gateway::handlers::session::handle_patch_with_thinking(
                        req,
                        resource.store.clone(),
                        None,
                        Some(resource),
                    ),
                )
                .await;
            }
            resource.handle(req).await
        })
    };
    (resource, registry, call)
}

fn sqlite(tmp: &tempfile::TempDir) -> Arc<dyn SessionStore> {
    Arc::new(
        SessionManager::new(SessionManagerConfig {
            db_path: tmp.path().join("session.db"),
            ..Default::default()
        })
        .unwrap(),
    )
}

#[tokio::test]
async fn thinking_resource_contract_route_race_sqlite() {
    let tmp = tempfile::tempdir().unwrap();
    route_race(sqlite(&tmp), &tmp).await;
}

#[tokio::test]
async fn thinking_resource_contract_route_race_file() {
    use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
    let tmp = tempfile::tempdir().unwrap();
    let store = FileSessionStore::new(FileSessionStoreConfig {
        base_dir: tmp.path().to_owned(),
        ..Default::default()
    })
    .unwrap();
    route_race(Arc::new(store), &tmp).await;
}

async fn route_race(store: Arc<dyn SessionStore>, tmp: &tempfile::TempDir) {
    use crate::gateway::session_store::thinking::SAVE_BARRIER;
    let (resource, registry, call) = fixture(store.clone(), tmp).await;
    resource.host.mount_gateway_resources().unwrap();
    registry.register("other".into(), provider("https://api.openai.com/v1/other"));
    let created = as_user(
        "alice",
        handle_create_db(
            JsonRpcRequest::with_id("session.create", None, json!(1)),
            store.clone(),
            None,
        ),
    )
    .await
    .result
    .unwrap();
    let key = created["session_key"].clone();
    let read = || as_user("alice", call("thinking.get", json!({"session_key":key})));
    let initial = read().await.result.unwrap();
    let seed = json!({"session_key":key, "revision":initial["revision"], "model_key":initial["model_key"], "operation":{"set_session":"low"}});
    let seeded = as_user("alice", call("sessions.patch", seed))
        .await
        .result
        .unwrap();
    assert_eq!(seeded["requested"], "low");
    assert!(seeded["default_level"].is_null());
    for (method, operation, target) in [
        ("thinking.set", json!({"save_default":"high"}), "other"),
        ("sessions.patch", json!({"set_session":"low"}), "fixture"),
    ] {
        let before = read().await.result.unwrap();
        let write = |v: &Value| {
            as_user(
                "alice",
                call(
                    method,
                    json!({"session_key":key,"revision":v["revision"],"model_key":v["model_key"],"operation":operation}),
                ),
            )
        };
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let switch = async {
            barrier.wait().await;
            registry.set_default(target).unwrap();
            let current = read().await.result.unwrap();
            assert_ne!(before["model_key"], current["model_key"]);
            assert_eq!(before["default_level"], current["default_level"]);
            assert_eq!(before["requested"], current["requested"]);
            barrier.wait().await;
            current
        };
        let (result, current) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(SAVE_BARRIER.scope(barrier.clone(), write(&before)), switch)
        })
        .await
        .unwrap();
        let conflict = result
            .error
            .unwrap_or_else(|| panic!("stale route committed: {:?}", result.result));
        assert_eq!(conflict.code, REVISION_CONFLICT);
        assert_eq!(conflict.data.unwrap()["current"], current);
        assert_eq!(read().await.result.unwrap(), current);
        let saved = write(&current).await.result.unwrap();
        assert_eq!(saved["model_key"], current["model_key"]);
        assert_eq!(saved["default_level"], "high");
        assert_eq!(
            saved["requested"],
            if method == "thinking.set" {
                "high"
            } else {
                "low"
            }
        );
        assert_eq!(read().await.result.unwrap(), saved);
    }
    let mut config = crate::Config::default();
    config.providers.insert(
        "fixture".into(),
        crate::config::ProviderConfig::test_config("gpt-5.2"),
    );
    let ready = std::collections::BTreeSet::from(["fixture".to_string()]);
    let catalog =
        pins::SelectableModelsSnapshot::from_config(&config, ready.clone(), &ready, |_| true);
    pins::with_test_selectable_models(Some(catalog), Box::pin(async {
        let explicit = json!({"session_key":key,"model_override":{"kind":"qualified","provider":"fixture","model":"gpt-5.2"}});
        let picked = as_user("alice", call("thinking.get", explicit)).await.result.unwrap();
        registry.set_default("other").unwrap();
        let clear = json!({"session_key":key,"revision":picked["revision"],"model_key":picked["model_key"],"operation":"clear_session"});
        let saved = as_user("alice", call("sessions.patch", clear)).await.result.unwrap();
        assert_eq!(saved["model_key"], picked["model_key"]);
        assert_eq!(saved["source"], "default");
    })).await;
}

#[tokio::test]
async fn thinking_resource_contract_authority_and_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let store = sqlite(&tmp);
    let (resource, registry, call) = fixture(store.clone(), &tmp).await;
    let host = resource.host.clone();
    assert!(call("thinking.get", json!({})).await.error.is_some());
    assert!(as_user("alice", call("thinking.get", json!({})))
        .await
        .error
        .is_some());
    host.mount_gateway_resources().unwrap();
    let preview = as_user("alice", call("thinking.get", json!({})))
        .await
        .result
        .unwrap();
    assert_eq!(preview["requested"], "medium");
    assert!(preview["revision"].is_null());
    assert!(preview["choices"]
        .as_array()
        .unwrap()
        .contains(&json!("high")));
    let created = as_user(
        "alice",
        handle_create_db(
            JsonRpcRequest::with_id("session.create", None, json!(1)),
            store.clone(),
            None,
        ),
    )
    .await
    .result
    .unwrap();
    let key = created["session_key"].clone();
    let read = || call("thinking.get", json!({"session_key":key}));
    let view = as_user("alice", read()).await.result.unwrap();
    let edit = |v: &Value, op: Value| json!({"session_key":key,"revision":v["revision"],"model_key":v["model_key"],"operation":op});
    let save = edit(&view, json!({"save_default":"high"}));
    assert!(read().await.error.is_some());
    assert!(call("thinking.set", save.clone()).await.error.is_some());
    assert!(as_user("bob", read()).await.error.is_some());
    assert!(as_user("bob", call("thinking.set", save.clone()))
        .await
        .error
        .is_some());
    for extra in [json!({"subject":"bob"}), json!({"version":3})] {
        let mut invalid = save.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(as_user("alice", call("thinking.set", invalid))
            .await
            .error
            .is_some());
    }
    let invalid = edit(&view, json!({"set_session":"hi"}));
    let err = as_user("alice", call("thinking.set", invalid))
        .await
        .error
        .unwrap();
    assert!(err.message.contains("high"));
    assert_eq!(as_user("alice", read()).await.result.unwrap(), view);
    let mut catalog = crate::Config::default();
    catalog.providers.insert(
        "fixture".into(),
        crate::config::ProviderConfig::test_config("gpt-5.2"),
    );
    let ready = std::collections::BTreeSet::from(["fixture".to_string()]);
    let snapshot =
        pins::SelectableModelsSnapshot::from_config(&catalog, ready.clone(), &ready, |_| true);
    let check_selection = async {
        let preview = |model: &str| {
            call(
                "thinking.get",
                json!({
                    "session_key":key,
                    "model_override":{"kind":"qualified","provider":"fixture","model":model}
                }),
            )
        };
        assert!(as_user("alice", preview("absent")).await.error.is_some());
        let explicit = as_user("alice", preview("gpt-5.2")).await.result.unwrap();
        assert_ne!(explicit["model_key"], view["model_key"]);
        assert_eq!(explicit["choices"], view["choices"]);
        let invalid = edit(&explicit, json!({"set_session":"invalid"}));
        let result = as_user("alice", call("sessions.patch", invalid)).await;
        assert_eq!(result.error.unwrap().code, INVALID_PARAMS);
    };
    pins::with_test_selectable_models(Some(snapshot), Box::pin(check_selection)).await;
    assert_eq!(as_user("alice", read()).await.result.unwrap(), view);
    registry.register(
        "fixture".into(),
        provider("https://api.openai.com/v1/other"),
    );
    let conflict = as_user("alice", call("thinking.set", save))
        .await
        .error
        .unwrap();
    assert_eq!(conflict.code, REVISION_CONFLICT);
    let fresh = as_user("alice", read()).await.result.unwrap();
    assert_ne!(fresh["model_key"], view["model_key"]);
    assert_eq!(conflict.data.unwrap()["current"], fresh);
    assert!(store.thinking_default("alice").is_none());
    let legacy = edit(&fresh, json!({"legacy_session":"2"}));
    let legacy_result = as_user("alice", call("sessions.patch", legacy))
        .await
        .result
        .unwrap();
    assert_eq!(legacy_result["requested"], "low");
    let alias = edit(&legacy_result, json!({"set_session":"2"}));
    assert!(as_user("alice", call("sessions.patch", alias))
        .await
        .error
        .is_some());
    let write = edit(&legacy_result, json!({"set_session":" HIGH "}));
    let changed = as_user("alice", call("sessions.patch", write.clone()))
        .await
        .result
        .unwrap();
    assert_eq!(changed["source"], "session");
    assert_eq!(changed["requested"], "high");
    assert_eq!(
        as_user("alice", call("thinking.set", write))
            .await
            .error
            .unwrap()
            .code,
        REVISION_CONFLICT
    );
    let save = edit(&changed, json!({"save_default":"low"}));
    assert!(as_user("alice", call("sessions.patch", save.clone()))
        .await
        .error
        .is_some());
    assert!(store.thinking_default("alice").is_none());
    let saved = as_user("alice", call("thinking.set", save))
        .await
        .result
        .unwrap();
    assert_eq!(saved["default_level"], "low");
    assert_eq!(saved["requested"], "low");
    assert_eq!(store.thinking_default("bob"), None);
    let cleared = as_user(
        "alice",
        call("sessions.patch", edit(&saved, json!("clear_session"))),
    )
    .await
    .result
    .unwrap();
    assert_eq!(cleared["source"], "default");
    assert_eq!(as_user("alice", read()).await.result.unwrap(), cleared);
    for missing in ["session_write", "default_write"] {
        use crate::capability::owned_resource::OwnedDelta;
        let limited = ProjectionHost::mount(Default::default(), Arc::new(OwnershipTree::new()));
        let mut schema = registration().contract.schema.as_ref().clone();
        schema.as_object_mut().unwrap().remove(missing);
        let mut contract = ResourceContract::operator(&schema, ResourceOrder::Thinking);
        contract.audience = ResourceAudience::MemberAndOperator;
        limited
            .facade()
            .replace_owned_resources(
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![OwnedResource::new(
                        capability_id(),
                        &contract,
                        ResourceSource::Static,
                    )],
                },
                |_, _| {},
            )
            .unwrap();
        let partial = ThinkingResource::new(
            limited,
            store.clone(),
            resource.agents.clone(),
            registry.clone(),
        );
        let get =
            JsonRpcRequest::with_id("thinking.get", Some(json!({"session_key":key})), json!(1));
        assert_eq!(
            as_user("alice", partial.handle(get)).await.result.unwrap()["can_save"],
            false
        );
        let set = JsonRpcRequest::with_id(
            "thinking.set",
            Some(edit(&cleared, json!({"save_default":"high"}))),
            json!(1),
        );
        assert_eq!(
            as_user("alice", partial.handle(set))
                .await
                .error
                .unwrap()
                .code,
            PERMISSION_DENIED
        );
        assert_eq!(as_user("alice", read()).await.result.unwrap(), cleared);
    }
    let mut config = crate::config::ProviderConfig::test_config("gpt-5.2");
    config.protocol = Some("ollama".into());
    registry.register(
        "fixture".into(),
        crate::providers::create_provider("fixture", config).unwrap(),
    );
    let unsupported = as_user("alice", read()).await.result.unwrap();
    assert_eq!(unsupported["choices"], json!([]));
    assert_eq!(unsupported["reason"], "unsupported");
    assert_eq!(unsupported["requested"], "low");
    assert_ne!(unsupported["model_key"], cleared["model_key"]);
    let denied = resource
        .agents
        .get("main")
        .await
        .unwrap()
        .with_allowed_users(Some(vec!["bob".into()]));
    resource.agents.register(denied).await;
    assert!(as_user("alice", read()).await.error.is_some());
    let denied_write = edit(&cleared, json!({"save_default":"high"}));
    assert!(as_user("alice", call("thinking.set", denied_write))
        .await
        .error
        .is_some());
    assert_eq!(store.thinking_default("alice"), Some(ThinkLevel::Low));
    assert_eq!(
        store
            .thinking_snapshot(
                "alice",
                &SessionKey::from_key_string(key.as_str().unwrap()).unwrap(),
                cleared["model_key"].as_str().unwrap()
            )
            .await
            .unwrap()
            .session,
        None
    );
}
