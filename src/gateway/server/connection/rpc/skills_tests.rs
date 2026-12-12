use std::collections::HashMap;

use serde_json::{json, Value};
use tokio::sync::RwLock;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::capability::provider::ProviderState;
use crate::gateway::handlers::HandlerRegistry;
use crate::gateway::protocol::{AUTH_REQUIRED, PERMISSION_DENIED};
use crate::gateway::security::{
    authorization::BrowserBinding,
    store::{SecurityStore, UserRole},
    DeviceTokenManager,
};
use crate::gateway::server::connection::web_v1::WebAuthority;
use crate::gateway::server::ConnectionState;
use crate::skill::provider::{self, SkillsProvider, SkillsProviderConfig};

#[tokio::test]
async fn skills_status_and_refresh_respect_live_authority_and_mutation_replay() {
    const CHILD: &str = "ALEPH_TEST_SKILLS_REFRESH_RPC";
    if std::env::var_os(CHILD).is_none() {
        // The Gateway provider slot is one-shot. Run the mounted handlers in
        // a fresh process with a disposable home.
        let home = tempfile::tempdir().unwrap();
        let name = concat!(
            module_path!(),
            "::skills_status_and_refresh_respect_live_authority_and_mutation_replay"
        );
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                name.strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
                    .unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("ALEPH_HOME", home.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("skills refresh authority verified"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let home = std::env::var_os("ALEPH_HOME").unwrap().into();
    let config = SkillsProviderConfig {
        enabled: true,
        provider_revision: "missing-task-3-fixture".into(),
    };
    let provider = SkillsProvider::boot(config.clone(), home, true).await;
    provider::install(&provider).unwrap();
    let cold = provider.status();
    assert_eq!(cold.state, ProviderState::Cold);
    assert_eq!(cold.selected_revision, None);

    let store = Arc::new(SecurityStore::in_memory().unwrap());
    let user = "skills-operator";
    store
        .create_user(user, "Skills operator", UserRole::Admin)
        .unwrap();
    let tokens = DeviceTokenManager::new(store.clone());
    let ticket = tokens.create_bootstrap_ticket(None, Some(user)).unwrap();
    let paired = tokens
        .exchange_bootstrap_ticket(&ticket, Some("skills-panel".into()), None, None)
        .unwrap();
    let credential = tokens
        .validate_device_token(&paired.device_token)
        .unwrap()
        .unwrap();
    let binding = BrowserBinding {
        store: store.clone(),
        origin: "http://localhost".into(),
        token_id: credential.token_id,
        device_id: credential.device_id,
        user: user.into(),
        expires: Instant::now() + Duration::from_secs(60),
    };
    let start = CallerSnapshot {
        role: Some("operator".into()),
        user: Some(user.into()),
        verified_user: Some(user.into()),
        device_id: Some(binding.device_id.clone()),
    };
    let mut state = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
    state.first_message = false;
    state.caller_role = "operator".into();
    state.caller_user = start.user.clone();
    state.verified_user = start.verified_user.clone();
    state.device_id = start.device_id.clone();
    let peer = DispatchPeer::web(
        Arc::new(RwLock::new(HashMap::from([("skills".into(), state)]))),
        "skills".into(),
        start.clone(),
        WebAuthority::Device(binding.clone()),
        CancellationToken::new(),
        false,
    );
    assert_eq!(peer.snapshot().await, Some(start.clone()));
    let executor = RpcExecutor {
        middleware: MiddlewareChain::new(
            Arc::new(HandlerRegistry::new()),
            Arc::new(RateLimiter::new(Default::default())),
        ),
        lanes: Arc::new(LaneManager::new(Default::default())),
        idempotency: Arc::new(IdempotencyGuard::new(Duration::from_secs(60))),
        class: ChannelClass::Desktop,
    };
    let call = async |method: &str, key: Option<&str>, id: u64| -> Value {
        let request = JsonRpcRequest::with_id(
            method,
            key.map(|key| json!({"idempotency_key": key})),
            json!(id),
        );
        let plan = match prepare(&request, &start, true) {
            Ok(plan) => plan,
            Err(response) => return serde_json::to_value(*response).unwrap(),
        };
        let text = serde_json::to_string(&request).unwrap();
        serde_json::from_str(&executor.execute(&text, &request, plan, &peer, &start).await).unwrap()
    };

    let status = call("skills.status", None, 1).await;
    assert_eq!(status["result"]["catalog"], "dormant");
    let unkeyed = call("skills.refresh", None, 2).await;
    assert_eq!(unkeyed["error"]["code"], IDEMPOTENCY_KEY_REQUIRED);
    store
        .update_user(user, None, Some(UserRole::Member), None)
        .unwrap();
    let forbidden = call("skills.refresh", Some("member-refresh"), 3).await;
    assert_eq!(forbidden["error"]["code"], AUTH_REQUIRED);
    assert_eq!(provider.status(), cold);

    store
        .update_user(user, None, Some(UserRole::Admin), None)
        .unwrap();
    let first = call("skills.refresh", Some("refresh"), 4).await;
    assert_eq!(first["result"]["catalog"], "unavailable");
    assert_eq!(provider.status().state, ProviderState::Failed);
    provider
        .reconcile(SkillsProviderConfig {
            enabled: false,
            ..config
        })
        .await
        .unwrap();
    let disabled = provider.status();
    assert_eq!(disabled.state, ProviderState::Disabled);
    let replay = call("skills.refresh", Some("refresh"), 5).await;
    assert_eq!(replay["id"], 5);
    assert_eq!(replay["result"], first["result"]);
    let fresh = call("skills.refresh", Some("disabled-refresh"), 6).await;
    assert_eq!(fresh["result"]["catalog"], "disabled");
    let status = call("skills.status", None, 7).await;
    assert_eq!(status["result"]["catalog"], "disabled");

    store
        .update_user(user, None, Some(UserRole::Member), None)
        .unwrap();
    let demoted = call("skills.refresh", Some("refresh"), 8).await;
    assert_eq!(demoted["error"]["code"], PERMISSION_DENIED);
    assert!(demoted.get("result").is_none());
    store
        .update_user(user, None, Some(UserRole::Admin), None)
        .unwrap();
    assert!(store.revoke_device_token(&binding.token_id).unwrap());
    let revoked = call("skills.refresh", Some("refresh"), 9).await;
    assert_eq!(revoked["error"]["code"], PERMISSION_DENIED);
    assert!(revoked.get("result").is_none());
    assert_eq!(provider.status(), disabled);
    provider.stop().await.unwrap();
    println!("skills refresh authority verified");
}
