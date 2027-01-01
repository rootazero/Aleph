use std::collections::HashMap;
use std::task::Poll;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{Notify, RwLock};

use super::*;
use crate::gateway::handlers::{self, HandlerRegistry};
use crate::gateway::panel_project_context::{PanelCallerContext, PanelProjectSelector};
use crate::gateway::protocol::{INVALID_PARAMS, RATE_LIMITED};
use crate::gateway::rate_limiter::RateLimitConfig;
use crate::gateway::security::store::{DeviceUpsertData, SecurityStore, UserRole};
use crate::gateway::server::ConnectionState;
use crate::projects::ProjectStore;

mod bound_tests;

#[tokio::test]
async fn directory_cas_retries_read_the_live_view_without_repeating_the_mutation() {
    let mut handlers = HandlerRegistry::new();
    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = writes.clone();
    handlers.register("sessions.directory", move |req| {
        let observed = observed.clone();
        async move {
            let params = req.params.unwrap();
            assert_eq!(params["session_key"], "personal");
            if params["action"] == "inspect" {
                return JsonRpcResponse::success(req.id, json!({"revision":3, "state":"restricted"}));
            }
            observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::task::yield_now().await;
            JsonRpcResponse::success(req.id, json!({"revision":2,"state":"selected","cwd":"/private", "project_root":"/private", "suggestions":["/private"], "confirmation":"offer"}))
        }
    });
    let executor = executor(handlers, Arc::new(RateLimiter::new(Default::default())));
    let panel = peer("alice");
    let request = |id, path| {
        JsonRpcRequest::with_id(
            "sessions.directory",
            Some(json!({
                "session_key":"personal", "idempotency_key":"bind", "action":"switch", "path":path,
                "expected_revision":1
            })),
            json!(id),
        )
    };
    let (first, joined) = tokio::join!(
        biased;
        invoke(&executor, &panel, request(1, "/private")),
        invoke(&executor, &panel, request(2, "/private")),
    );
    assert_eq!(first["result"]["revision"], 2, "{first}");
    let cached = invoke(&executor, &panel, request(3, "/private")).await;
    for (id, result) in [(2, joined), (3, cached)] {
        assert_eq!(result["id"], id);
        assert_eq!(
            result["result"],
            json!({"revision":3, "state":"restricted"})
        );
    }
    let changed = invoke(&executor, &panel, request(4, "/other")).await;
    assert_eq!(changed["error"]["code"], INVALID_PARAMS);
    assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 1);
}

fn fixture_state(user: &str) -> ConnectionState {
    let mut state = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
    state.first_message = false;
    state.caller_role = "member".into();
    state.caller_user = Some(user.into());
    state.verified_user = Some(user.into());
    state.device_id = Some(format!("device-{user}"));
    state
}

fn peer(user: &str) -> DispatchPeer {
    DispatchPeer::legacy(
        Arc::new(RwLock::new(HashMap::from([(
            user.to_owned(),
            fixture_state(user),
        )]))),
        user.to_owned(),
        false,
    )
}

fn executor(handlers: HandlerRegistry, limiter: Arc<RateLimiter>) -> RpcExecutor {
    RpcExecutor {
        middleware: MiddlewareChain::new(Arc::new(handlers), limiter),
        lanes: Arc::new(LaneManager::new(Default::default())),
        idempotency: Arc::new(IdempotencyGuard::new(Duration::from_secs(60))),
        class: ChannelClass::Desktop,
    }
}

async fn invoke(executor: &RpcExecutor, peer: &DispatchPeer, req: JsonRpcRequest) -> Value {
    let start = peer.snapshot().await.unwrap();
    execute(executor, peer, req, &start).await
}

async fn execute(
    executor: &RpcExecutor,
    peer: &DispatchPeer,
    req: JsonRpcRequest,
    start: &CallerSnapshot,
) -> Value {
    let plan = match prepare(&req, start, true) {
        Ok(plan) => plan,
        Err(response) => return serde_json::to_value(response).unwrap(),
    };
    let text = serde_json::to_string(&req).unwrap();
    serde_json::from_str(&executor.execute(&text, &req, plan, peer, start).await).unwrap()
}

#[tokio::test]
async fn shell_origin_cannot_be_replayed_or_rebound() {
    assert_shell_origin(false, false).await;
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn bash_interaction_device_revocation_precedes_pipe_write_and_eof() {
    assert_shell_origin(false, true).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a delegated Linux supervisor subgroup and ALEPH_TEST_FIXED_JSONL_SERVER"]
async fn paired_shell_approval_reaches_fixed_consumer() {
    assert!(std::env::var_os("ALEPH_TEST_FIXED_JSONL_SERVER").is_some());
    assert_shell_origin(true, false).await;
}

async fn assert_shell_origin(_native: bool, _revoke: bool) {
    use crate::gateway::security::DeviceTokenManager;
    use crate::gateway::server::connection::dispatch::current_panel_shell_origin;

    let store = Arc::new(SecurityStore::in_memory().unwrap());
    store
        .create_user("alice", "Alice", UserRole::Member)
        .unwrap();
    let manager = DeviceTokenManager::new(store.clone());
    let ticket = manager
        .create_bootstrap_ticket(None, Some("alice"))
        .unwrap();
    let paired = manager
        .exchange_bootstrap_ticket(&ticket, Some("device-alice".into()), None, None)
        .unwrap();
    let credential = manager
        .validate_device_token(&paired.device_token)
        .unwrap()
        .unwrap();
    let mut state = fixture_state("alice");
    state.verified_device_token_id = Some(credential.token_id.clone());
    let connections = Arc::new(RwLock::new(HashMap::from([("first".into(), state)])));
    let panel = DispatchPeer::panel(
        connections.clone(),
        "first".into(),
        false,
        Some(store.clone()),
    );
    let mut handlers = HandlerRegistry::new();
    let saved_origin = Arc::new(std::sync::Mutex::new(None));
    for method in ["chat.send", "agent.run"] {
        let saved_origin = saved_origin.clone();
        #[cfg(target_os = "linux")]
        let account_store = store.clone();
        handlers.register(method, move |req| {
            let saved_origin = saved_origin.clone();
            #[cfg(target_os = "linux")]
            let account_store = account_store.clone();
            async move {
                let captured = current_panel_shell_origin();
                if matches!(
                    req.id.as_ref().and_then(Value::as_str),
                    Some("attached" | "legacy")
                ) {
                    crate::gateway::execution_engine::assert_exact_chat_worker_origin(
                        captured.is_some(),
                    )
                    .await;
                }
                let bound = match captured {
                    Some(binding) => {
                        *saved_origin.lock().unwrap() = Some(binding.clone());
                        #[cfg(target_os = "linux")]
                        if let Some(
                            case @ ("attached" | "withdraw-write" | "withdraw-eof"
                            | "withdraw-after"),
                        ) = req.id.as_ref().and_then(serde_json::Value::as_str)
                        {
                            crate::gateway::execution_engine::assert_paired_shell_effect_order(
                                binding.clone(),
                                &account_store,
                                _native,
                                case,
                            )
                            .await;
                        }
                        tokio::spawn(async move { binding.still_connected().await })
                            .await
                            .unwrap()
                    }
                    None => false,
                };
                assert!(
                    !tokio::spawn(async { current_panel_shell_origin().is_some() })
                        .await
                        .unwrap()
                );
                JsonRpcResponse::success(req.id, json!({"bound": bound}))
            }
        });
    }
    let executor = executor(handlers, Arc::new(RateLimiter::new(Default::default())));
    let request = |method, key| {
        JsonRpcRequest::with_id(
            method,
            Some(json!({"idempotency_key": key, "verified_device_token_id": credential.token_id})),
            json!(key),
        )
    };
    // Each account transition retires that invocation permanently. Only a new
    // authenticated chat request may capture the restored principal.
    #[cfg(target_os = "linux")]
    for case in ["withdraw-write", "withdraw-eof", "withdraw-after"] {
        let response = invoke(&executor, &panel, request("chat.send", case)).await;
        assert_eq!(response["result"]["bound"], false, "{response}");
    }
    let attached = invoke(&executor, &panel, request("chat.send", "attached")).await;
    assert_eq!(attached["result"]["bound"], true, "{attached}");
    let fallback = invoke(&executor, &panel, request("agent.run", "fallback")).await;
    assert_eq!(fallback["result"]["bound"], false, "{fallback}");

    {
        let origin = saved_origin.lock().unwrap().clone().unwrap();
        let guard = origin.try_effect_guard().unwrap();
        assert_eq!(guard.role_at_effect(), Some(UserRole::Member));
        assert!(connections.try_write().is_err());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if _revoke {
        use crate::gateway::handlers::gateway_devices::{
            handle_devices_revoke, DevicesHandlerContext,
        };
        use crate::gateway::{
            event_bus::GatewayEventBus, presence::PresenceTracker, security::GatewayAuthorization,
        };
        let origin = saved_origin.lock().unwrap().clone().unwrap();
        let ctx = Arc::new(DevicesHandlerContext {
            authorization: GatewayAuthorization::from_local_store(store),
            presence: Arc::new(PresenceTracker::new()),
            connections,
            event_bus: Arc::new(GatewayEventBus::new()),
        });
        let request = JsonRpcRequest::with_id(
            "gateway.devices.revoke",
            Some(json!({"device_id": paired.device_id})),
            json!(1),
        );
        crate::sandbox::assert_revocation_blocks_pipe(&origin, async move {
            let response = handle_devices_revoke(request, ctx).await;
            assert_eq!(response.result.unwrap()["revoked"], true);
        })
        .await;
        return;
    }

    let retired = saved_origin.lock().unwrap().clone().unwrap();
    for role in [UserRole::Admin, UserRole::Member] {
        store.update_user("alice", None, Some(role), None).unwrap();
        assert!(matches!(
            retired.try_effect_guard(),
            Err(crate::sandbox::shell_lifecycle::ShellEffectDenied::Stale)
        ));
    }
    let fresh = invoke(&executor, &panel, request("chat.send", "restored")).await;
    assert_eq!(fresh["result"]["bound"], true, "{fresh}");
    assert!(saved_origin
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .try_effect_guard()
        .is_ok());

    let mut table = connections.write().await;
    let state = super::super::cleanup::detach_connection(&mut table, "first").unwrap();
    table.insert("second".into(), state);
    drop(table);
    let old_origin = saved_origin.lock().unwrap().take().unwrap();
    assert!(old_origin.disconnected.is_cancelled());
    assert!(!old_origin.still_connected().await);
    assert!(matches!(
        old_origin.try_effect_guard(),
        Err(crate::sandbox::shell_lifecycle::ShellEffectDenied::Stale)
    ));
    let untrusted = DispatchPeer::legacy(connections.clone(), "second".into(), true);
    let legacy = invoke(&executor, &untrusted, request("chat.send", "legacy")).await;
    assert_eq!(legacy["result"]["bound"], false, "{legacy}");

    assert!(store.revoke_device_token(&credential.token_id).unwrap());
    assert!(store.is_device_approved(&paired.device_id).unwrap());
    let second = DispatchPeer::panel(connections, "second".into(), false, Some(store));
    let revoked = invoke(&executor, &second, request("chat.send", "revoked")).await;
    assert_eq!(revoked["result"]["bound"], false, "{revoked}");
}

#[tokio::test]
async fn desktop_session_is_owned_across_paired_connections() {
    use crate::capability::zahir_facade::ZahirFacade;
    use crate::gateway::security::DeviceTokenManager;
    use crate::tools::ToolHandlerRegistry;
    use aleph_protocol::desktop_capability as wire;

    let store = Arc::new(SecurityStore::in_memory().unwrap());
    let manager = DeviceTokenManager::new(store.clone());
    let states = ["alice", "bob", "member"].map(|user| {
        let role = if user == "member" {
            UserRole::Member
        } else {
            UserRole::Admin
        };
        store.create_user(user, user, role).unwrap();
        let ticket = manager.create_bootstrap_ticket(None, Some(user)).unwrap();
        let pair = manager
            .exchange_bootstrap_ticket(&ticket, Some(format!("device-{user}")), None, None)
            .unwrap();
        let credential = manager
            .validate_device_token(&pair.device_token)
            .unwrap()
            .unwrap();
        let mut state = fixture_state(user);
        state.caller_role = role.wire_role().into();
        state.verified_device_token_id = Some(credential.token_id);
        (user.to_owned(), state)
    });
    let connections = Arc::new(RwLock::new(HashMap::from(states)));
    let panel =
        |id: &str| DispatchPeer::panel(connections.clone(), id.into(), false, Some(store.clone()));
    let mut handlers = HandlerRegistry::new();
    let registry = ToolHandlerRegistry::new();
    let facade = ZahirFacade::new(registry.clone(), Default::default());
    crate::gateway::desktop_capability::register_handlers(
        &mut handlers,
        Arc::new(registry),
        facade,
        None,
    );
    let executor = executor(handlers, Arc::new(RateLimiter::new(Default::default())));
    let request = |method, params| JsonRpcRequest::with_id(method, Some(params), json!(1));
    let first = panel("alice");
    let opened = invoke(&executor, &first, request(wire::SESSION_OPEN, json!({}))).await;
    let session = opened["result"]["data"]["session_id"]
        .as_str()
        .expect("paired session");
    let other = invoke(
        &executor,
        &panel("bob"),
        request(wire::SESSION_CLOSE, json!({"session_id": session})),
    )
    .await;
    assert_eq!(
        other["result"]["error"]["code"], "session_unavailable",
        "{other}"
    );
    let member = invoke(
        &executor,
        &panel("member"),
        request(wire::SESSION_OPEN, json!({})),
    )
    .await;
    assert!(member.get("error").is_some(), "{member}");
    let legacy = DispatchPeer::legacy(connections.clone(), "alice".into(), true);
    let unpaired = invoke(&executor, &legacy, request(wire::SESSION_OPEN, json!({}))).await;
    assert_eq!(
        unpaired["result"]["error"]["code"], "pairing_required",
        "{unpaired}"
    );
    let token_id = {
        let mut table = connections.write().await;
        let state = table.remove("alice").unwrap();
        let token_id = state.verified_device_token_id.clone().unwrap();
        table.insert("reconnected".into(), state);
        token_id
    };
    let connected = panel("reconnected");
    let closed = invoke(
        &executor,
        &connected,
        request(wire::SESSION_CLOSE, json!({"session_id": session})),
    )
    .await;
    assert_eq!(closed["result"]["data"]["closed"], true, "{closed}");
    assert!(store.revoke_device_token(&token_id).unwrap());
    let revoked = invoke(
        &executor,
        &connected,
        request(wire::SESSION_OPEN, json!({})),
    )
    .await;
    assert_eq!(
        revoked["result"]["error"]["code"], "pairing_required",
        "{revoked}"
    );
}

#[test]
fn desktop_cli_gateway_semantic_loop() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    tokio::time::timeout(Duration::from_secs(15), exercise_desktop_cli_gateway())
                        .await
                        .expect("bounded desktop Gateway fixture");
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn exercise_desktop_cli_gateway() {
    use crate::approval::OperatorApprovalRequester;
    use crate::builtin_tools::desktop::DesktopRpcFixture;
    use crate::capability::{ownership::OwnershipTree, projection_host::ProjectionHost};
    use crate::exec::ExecApprovalManager;
    use crate::gateway::events::GatewayEventFrame;
    use crate::gateway::handlers::connect::{handle_connect, ConnectContext};
    use crate::gateway::security::DeviceTokenManager;
    use crate::gateway::server::{GatewayConfig, GatewayServer};
    use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
    use crate::tools::ToolHandlerRegistry;
    use aleph_client::{AlephClient, CliConfig, DeviceCredential};
    use aleph_protocol::desktop_capability as wire;
    use std::net::SocketAddr;

    let _refs = DesktopRpcFixture::lock_references();
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    crate::session::in_process::install_test_session_service();
    let store = Arc::new(SecurityStore::in_memory().unwrap());
    store
        .create_user("operator", "Operator", UserRole::Admin)
        .unwrap();
    let tokens = Arc::new(DeviceTokenManager::new(store.clone()));
    let ticket = tokens
        .create_bootstrap_ticket(None, Some("operator"))
        .unwrap();
    let paired = tokens
        .exchange_bootstrap_ticket(&ticket, Some("device-operator".into()), None, None)
        .unwrap();
    let credential = tokens
        .validate_device_token(&paired.device_token)
        .unwrap()
        .unwrap();
    let paired_state = || {
        let mut state = fixture_state("operator");
        state.caller_role = "operator".into();
        state.verified_device_token_id = Some(credential.token_id.clone());
        state
    };
    let reconnect_ticket = tokens
        .create_bootstrap_ticket(None, Some("operator"))
        .unwrap();
    let reconnect_pair = tokens
        .exchange_bootstrap_ticket(
            &reconnect_ticket,
            Some("device-reconnect".into()),
            None,
            None,
        )
        .unwrap();
    let reconnect_credential = tokens
        .validate_device_token(&reconnect_pair.device_token)
        .unwrap()
        .unwrap();
    let mut reconnect_state = paired_state();
    reconnect_state.device_id = Some("device-reconnect".into());
    reconnect_state.verified_device_token_id = Some(reconnect_credential.token_id);
    let connections = Arc::new(RwLock::new(HashMap::from([
        ("cli".into(), paired_state()),
        ("panel".into(), paired_state()),
        ("reconnect".into(), reconnect_state),
    ])));
    let peer =
        |id: &str| DispatchPeer::panel(connections.clone(), id.into(), false, Some(store.clone()));
    let (panel, reconnect) = (peer("panel"), peer("reconnect"));
    let registry = Arc::new(ToolHandlerRegistry::new());
    let fixture = DesktopRpcFixture::mount(&registry);
    let (pid, window_id) = fixture.target();
    let host = ProjectionHost::mount(registry.as_ref().clone(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let manager = Arc::new(ExecApprovalManager::new());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut gateway = GatewayServer::with_config(
        address,
        GatewayConfig {
            require_idempotency_key: true,
            ..Default::default()
        },
    );
    gateway.set_security_store(store.clone());
    gateway.set_device_token_manager(tokens);
    let bus = gateway.event_bus().clone();
    let mut events = bus.subscribe_typed();
    let approvals = Arc::new(OperatorApprovalRequester::for_config_tier(
        manager.clone(),
        bus,
    ));
    let tmp = tempfile::tempdir().unwrap();
    let sessions = FileSessionStore::new(FileSessionStoreConfig {
        base_dir: tmp.path().to_owned(),
        ..Default::default()
    })
    .unwrap();
    let connect = Arc::new(ConnectContext {
        state_versions: gateway.state_versions.clone(),
        transport_policy: crate::gateway::handlers::auth::TransportPolicy::defaults(),
    });
    let handlers = gateway.handlers_mut();
    handlers.register("connect", move |request| {
        Box::pin(handle_connect(request, connect.clone()))
    });
    handlers::exec_approvals::register_handlers(handlers, manager, Arc::new(sessions));
    crate::gateway::desktop_capability::register_handlers(
        handlers,
        registry,
        host.facade(),
        Some(approvals),
    );
    let executor = Arc::new(RpcExecutor {
        middleware: MiddlewareChain::new(
            gateway.handlers.clone(),
            Arc::new(RateLimiter::new(Default::default())),
        ),
        lanes: Arc::new(LaneManager::new(Default::default())),
        idempotency: Arc::new(IdempotencyGuard::new(Duration::from_secs(60))),
        class: ChannelClass::Desktop,
    });
    let app = gateway.build_router();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    let url = format!("ws://{address}/ws");
    let config = CliConfig::default();
    let first_device =
        DeviceCredential::device_token("device-operator", paired.device_token).unwrap();
    let panel_device =
        DeviceCredential::device_token("device-reconnect", reconnect_pair.device_token).unwrap();
    let (socket, _socket_events) =
        AlephClient::connect_with_credential(&url, &config, first_device)
            .await
            .unwrap();
    let socket = Arc::new(socket);
    let (panel_socket, _panel_events) =
        AlephClient::connect_with_credential(&url, &config, panel_device)
            .await
            .unwrap();
    let request = |method, params| JsonRpcRequest::with_id(method, Some(params), json!(1));
    let status: Value = socket.call(wire::STATUS, Some(json!({}))).await.unwrap();
    assert_eq!(status["data"]["available"], true, "{status}");
    let opened: Value = socket
        .call(wire::SESSION_OPEN, Some(json!({})))
        .await
        .unwrap();
    let session = opened["data"]["session_id"]
        .as_str()
        .expect("open desktop session");
    assert!(opened["data"]["expires_at"].is_string(), "{opened}");
    let windows: Value = socket
        .call(wire::WINDOWS, Some(json!({"session_id":session})))
        .await
        .unwrap();
    assert_eq!(windows["data"]["windows"][0]["id"], window_id, "{windows}");
    let snapshot: Value = socket
        .call(
            wire::SNAPSHOT,
            Some(json!({"session_id":session,"pid":pid})),
        )
        .await
        .unwrap();
    let element = snapshot["data"]["elements"][0]["token"]
        .as_str()
        .expect("native reference");
    assert!(!snapshot.to_string().contains("opaque fixture lease"));
    assert!(!snapshot.to_string().contains("private fixture value"));
    const SECRET: &str = "fixture-private-desktop-value";
    let action = |id| {
        json!({"session_id":session,"request_id":id,"element":element,
        "mutation":{"kind":"set_value","value":SECRET}})
    };
    let input = action("first");
    let mut task = {
        let socket = socket.clone();
        let params = input.clone();
        tokio::spawn(async move { socket.call::<_, Value>(wire::ACT, Some(params)).await })
    };
    let approval = loop {
        let event = tokio::select! {
            event = events.recv() => event.unwrap(),
            result = &mut task => panic!("desktop action finished before requesting approval: {result:?}"),
        };
        if let GatewayEventFrame::ApprovalRequested { approval_id, .. } = &event {
            assert!(!format!("{event:?}").contains(SECRET));
            break approval_id.clone();
        }
    };
    assert_eq!(fixture.native_actions(), 0);
    let receipt_params = json!({"session_id":session,"request_id":"first"});
    let pending: Value = panel_socket
        .call(wire::STATUS, Some(receipt_params.clone()))
        .await
        .unwrap();
    assert_eq!(pending["data"]["state"], "pending", "{pending}");
    let mut conflict = input.clone();
    conflict["mutation"]["value"] = json!("different");
    let conflict = invoke(&executor, &reconnect, request(wire::ACT, conflict)).await;
    assert_eq!(
        conflict["result"]["error"]["code"], "request_conflict",
        "{conflict}"
    );
    let pending_approvals: Value = panel_socket
        .call("exec.approvals.pending", Some(json!({})))
        .await
        .unwrap();
    assert_eq!(pending_approvals["pending"].as_array().unwrap().len(), 1);
    assert!(!pending_approvals.to_string().contains(SECRET));
    socket.close().await.unwrap();
    assert!(
        task.await.unwrap().is_err(),
        "first socket unexpectedly received an action receipt"
    );
    let resolved: Value = panel_socket
        .call(
            "exec.approval.resolve",
            Some(json!({
                "id":approval,"decision":"allow-once","idempotency_key":uuid::Uuid::new_v4(),
            })),
        )
        .await
        .unwrap();
    assert_eq!(resolved["ok"], true, "{resolved}");
    let acted = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let receipt: Value = panel_socket
                .call(wire::STATUS, Some(receipt_params.clone()))
                .await
                .unwrap();
            if receipt["data"]["state"] != "pending" {
                break receipt;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the action settles after the first socket closes");
    assert_eq!(acted["data"]["state"], "succeeded", "{acted}");
    assert!(!acted.to_string().contains(SECRET));
    let replay: Value = panel_socket.call(wire::ACT, Some(input)).await.unwrap();
    assert_eq!(replay, acted);
    assert_eq!(fixture.native_actions(), 1);

    fixture.expire_next_native_lease_after_claim();
    let expired = {
        let executor = executor.clone();
        let caller = peer("reconnect");
        let request = request(wire::ACT, action("lease-expired-before-write"));
        tokio::spawn(async move { invoke(&executor, &caller, request).await })
    };
    let approval = loop {
        if let GatewayEventFrame::ApprovalRequested { approval_id, .. } =
            events.recv().await.unwrap()
        {
            break approval_id;
        }
    };
    let resolved = invoke(
        &executor,
        &panel,
        request(
            "exec.approval.resolve",
            json!({
                "id":approval,"decision":"allow-once","idempotency_key":uuid::Uuid::new_v4(),
            }),
        ),
    )
    .await;
    assert_eq!(resolved["result"]["ok"], true, "{resolved}");
    let expired = expired.await.unwrap();
    let receipt = &expired["result"]["data"];
    assert_eq!(receipt["state"], "refused", "{expired}");
    assert_eq!(receipt["delivery"], "undelivered", "{expired}");
    assert_eq!(receipt["error"]["code"], "stale_reference", "{expired}");
    assert_eq!(fixture.native_actions(), 1);

    let mut verify = json!({"session_id":session,"pid":pid,"expect":[{"assert":"exists","title":"Saved"}],"timeout_ms":0});
    let verified = invoke(&executor, &reconnect, request(wire::VERIFY, verify.clone())).await;
    assert_eq!(
        verified["result"]["data"]["status"], "satisfied",
        "{verified}"
    );
    verify["window_id"] = json!(window_id);
    let scoped = invoke(&executor, &reconnect, request(wire::VERIFY, verify)).await;
    assert_eq!(
        scoped["result"]["error"]["code"], "window_scope_unsupported",
        "{scoped}"
    );
    for (target, supported) in [
        (json!({"kind":"display","display_id":42}), true),
        (json!({"kind":"display","display_id":7}), false),
        (
            json!({"kind":"window","window_id":window_id,"pid":pid}),
            true,
        ),
    ] {
        let shot = invoke(
            &executor,
            &reconnect,
            request(
                wire::SCREENSHOT,
                json!({"session_id":session,"target":target}),
            ),
        )
        .await;
        let payload = shot["result"]["data"]["image_base64"].as_str();
        assert_eq!(payload.is_some(), supported, "{shot}");
        if let Some(payload) = payload {
            use base64::Engine as _;

            assert!(payload.len() > 256, "fixture must exercise image hoisting");
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(payload)
                .unwrap();
            let png = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap();
            assert_eq!(png.width(), 16);
            assert_eq!(png.height(), 16);
        }
    }
    assert_eq!(fixture.captures(), (vec![42, 7], vec![(window_id, pid)], 0));
    fixture.hold_native_preflight();
    let before_close = {
        let executor = executor.clone();
        let request = request(wire::ACT, action("closed-before-submit"));
        let caller = peer("reconnect");
        tokio::spawn(async move { invoke(&executor, &caller, request).await })
    };
    let late_approval = loop {
        if let GatewayEventFrame::ApprovalRequested { approval_id, .. } =
            events.recv().await.unwrap()
        {
            break approval_id;
        }
    };
    let resolved = invoke(
        &executor,
        &panel,
        request(
            "exec.approval.resolve",
            json!({
                "id":late_approval,"decision":"allow-once","idempotency_key":uuid::Uuid::new_v4(),
            }),
        ),
    )
    .await;
    assert_eq!(resolved["result"]["ok"], true, "{resolved}");
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        fixture.wait_for_native_preflight(),
    )
    .await
    .expect("provider reached native preflight");
    let closed = invoke(
        &executor,
        &panel,
        request(wire::SESSION_CLOSE, json!({"session_id":session})),
    )
    .await;
    assert_eq!(closed["result"]["data"]["closed"], true, "{closed}");
    let closed_receipt = invoke(
        &executor,
        &reconnect,
        request(
            wire::STATUS,
            json!({"session_id":session,"request_id":"closed-before-submit"}),
        ),
    )
    .await;
    assert_eq!(closed_receipt["result"]["data"]["state"], "refused");
    assert_eq!(closed_receipt["result"]["data"]["delivery"], "undelivered");
    let cancelled = tokio::time::timeout(std::time::Duration::from_secs(2), before_close)
        .await
        .expect("receipt settles while the provider is blocked")
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        fixture.release_native_preflight(),
    )
    .await
    .expect("provider attempts final authorization");
    assert_eq!(
        cancelled["result"]["data"]["delivery"], "undelivered",
        "{cancelled}"
    );
    let refused = invoke(
        &executor,
        &reconnect,
        request(wire::ACT, action("after-close")),
    )
    .await;
    assert_eq!(
        refused["result"]["error"]["code"], "session_unavailable",
        "{refused}"
    );
    let receipt = invoke(&executor, &reconnect, request(wire::STATUS, receipt_params)).await;
    assert_eq!(receipt["result"]["data"], acted["data"]);
    assert_eq!(fixture.native_actions(), 1);

    let opened = invoke(&executor, &panel, request(wire::SESSION_OPEN, json!({}))).await;
    let session = opened["result"]["data"]["session_id"].as_str().unwrap();
    let snapshot = invoke(
        &executor,
        &panel,
        request(wire::SNAPSHOT, json!({"session_id":session,"pid":pid})),
    )
    .await;
    let element = snapshot["result"]["data"]["elements"][0]["token"]
        .as_str()
        .unwrap();
    let before_revoke = {
        let executor = executor.clone();
        let caller = peer("cli");
        let request = request(
            wire::ACT,
            json!({"session_id":session,"request_id":"revoked-before-submit",
            "element":element,"mutation":{"kind":"set_value","value":SECRET}}),
        );
        tokio::spawn(async move { invoke(&executor, &caller, request).await })
    };
    let revoke_approval = loop {
        if let GatewayEventFrame::ApprovalRequested { approval_id, .. } =
            events.recv().await.unwrap()
        {
            break approval_id;
        }
    };
    let approved = invoke(
        &executor,
        &panel,
        request(
            "exec.approval.resolve",
            json!({
                "id":revoke_approval,"decision":"allow-once","idempotency_key":uuid::Uuid::new_v4(),
            }),
        ),
    )
    .await;
    assert_eq!(approved["result"]["ok"], true, "{approved}");
    tokio::time::timeout(Duration::from_secs(2), fixture.wait_for_native_preflight())
        .await
        .expect("provider reached native preflight");
    assert!(store.revoke_device_token(&credential.token_id).unwrap());
    let revoked = tokio::time::timeout(Duration::from_secs(2), before_revoke)
        .await
        .expect("revocation settles the receipt")
        .unwrap();
    let receipt = invoke(
        &executor,
        &reconnect,
        request(
            wire::STATUS,
            json!({"session_id":session,"request_id":"revoked-before-submit"}),
        ),
    )
    .await;
    assert_eq!(revoked["result"]["data"], receipt["result"]["data"]);
    assert_eq!(
        receipt["result"]["data"]["delivery"], "undelivered",
        "{receipt}"
    );
    assert_eq!(
        receipt["result"]["data"]["error"]["code"], "pairing_required",
        "{receipt}"
    );
    tokio::time::timeout(Duration::from_secs(2), fixture.release_native_preflight())
        .await
        .expect("revoked provider attempts final authorization");
    assert_eq!(fixture.native_actions(), 1);

    let action = json!({"element":element,"mutation":{"kind":"set_value","value":SECRET}});
    let mut batch = json!({"session_id":session,"request_id":"paired-batch","plan":{
        "actions":[action, action],
        "observe":{"kind":"verify","pid":pid,"window_id":window_id,"timeout_ms":50,
            "expect":[{"assert":"exists","title":"Saved"}]},
    }});
    let mut oversized = batch.clone();
    oversized["plan"]["actions"][0]["mutation"]["extra"] = json!("x".repeat(wire::MAX_BATCH_BYTES));
    let rejected: Value = panel_socket
        .call(wire::BATCH, Some(oversized))
        .await
        .unwrap();
    assert_eq!(rejected["error"]["code"], "invalid_input", "{rejected}");
    assert_eq!(fixture.native_actions(), 1);

    batch["plan"]["actions"][1]["element"] = json!("a stale reference");
    let rejected: Value = panel_socket
        .call(wire::BATCH, Some(batch.clone()))
        .await
        .unwrap();
    assert_eq!(rejected["error"]["code"], "stale_reference", "{rejected}");
    assert_eq!(fixture.native_actions(), 1);
    batch["plan"]["actions"][1]["element"] = json!(element);
    let query = json!({"session_id":session,"request_id":"paired-batch"});
    let mut task = {
        let executor = executor.clone();
        let reconnect = peer("reconnect");
        let request = request(wire::BATCH, batch.clone());
        tokio::spawn(async move { invoke(&executor, &reconnect, request).await })
    };
    for step in 0..2 {
        let approval = loop {
            let event = tokio::select! {
                event = events.recv() => event.unwrap(),
                result = &mut task => panic!("batch returned before step {step} approval: {result:?}"),
            };
            if let GatewayEventFrame::ApprovalRequested { approval_id, .. } = event {
                break approval_id;
            }
        };
        let replay: Value = panel_socket
            .call(wire::BATCH, Some(batch.clone()))
            .await
            .unwrap();
        assert_eq!(replay["data"]["state"], "pending", "{replay}");
        assert_eq!(replay["data"]["delivered_count"], step);
        let resolved: Value = panel_socket
            .call(
                "exec.approval.resolve",
                Some(json!({
                    "id":approval,"decision":"allow-once","idempotency_key":uuid::Uuid::new_v4(),
                })),
            )
            .await
            .unwrap();
        assert_eq!(resolved["ok"], true, "{resolved}");
        tokio::time::timeout(Duration::from_secs(2), fixture.wait_for_native_preflight())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), fixture.release_native_preflight())
            .await
            .unwrap();
    }
    let batch_result = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    let receipt: Value = panel_socket.call(wire::STATUS, Some(query)).await.unwrap();
    assert_eq!(batch_result["result"]["data"], receipt["data"]);
    assert_eq!(receipt["data"]["delivered_count"], 2, "{receipt}");
    assert_eq!(
        receipt["data"]["results"][1]["state"], "completed",
        "{receipt}"
    );
    assert_eq!(
        receipt["data"]["observation"]["error"]["code"], "window_scope_unsupported",
        "{receipt}"
    );
    assert_eq!(fixture.native_actions(), 3);
    panel_socket.close().await.unwrap();
    let _ = stop.send(());
    server.await.unwrap();
    host.close_and_await().await;
}

#[tokio::test]
async fn chat_models_list_open_to_members_without_admin_exposure() {
    use crate::config::{Config, ProviderConfig};
    use crate::gateway::protocol::{AUTH_REQUIRED, SERVICE_UNAVAILABLE};
    use crate::providers::session_model_handle::{
        with_test_selectable_models, SelectableModelsSnapshot,
    };
    use std::collections::BTreeSet;

    let method = "chat.models.list";
    assert!(super::super::v1_mounted(method));
    assert_eq!(Lane::for_method(method), Lane::Query);
    let executor = executor(
        HandlerRegistry::new(),
        Arc::new(RateLimiter::new(RateLimitConfig::default())),
    );
    let peer = peer("model-picker-member");
    let request = || JsonRpcRequest::with_id(method, None, json!(1));
    let mut config = Config::default();
    config.providers.clear();
    for (provider, enabled) in [
        ("relay-a", true),
        ("relay-b", true),
        ("hidden", false),
        ("unauthed", true),
    ] {
        let mut entry = ProviderConfig::test_config("org/model");
        entry.enabled = enabled;
        config.providers.insert(provider.into(), entry);
    }
    let ready: BTreeSet<_> = config.providers.keys().cloned().collect();
    let snapshot = SelectableModelsSnapshot::from_config(&config, ready.clone(), &ready, |name| {
        name != "unauthed"
    });
    with_test_selectable_models(Some(snapshot), async {
        let response = invoke(&executor, &peer, request()).await;
        let typed: aleph_protocol::providers::ChatModelsListResult =
            serde_json::from_value(response["result"].clone()).unwrap();
        assert_eq!(serde_json::to_value(typed).unwrap(), response["result"]);
        assert_eq!(response["result"], json!({"items": [
            {"provider": "relay-a", "model": "org/model", "provider_label": "relay-a", "model_label": "org/model"},
            {"provider": "relay-b", "model": "org/model", "provider_label": "relay-b", "model_label": "org/model"}
        ]}));
        for admin in ["providers.catalog", "providers.modelsRefresh"] {
            let params = (admin == "providers.modelsRefresh").then(|| json!({"idempotency_key": uuid::Uuid::new_v4()}));
            let response = invoke(&executor, &peer, JsonRpcRequest::with_id(admin, params, json!(2))).await;
            assert_eq!(response["error"]["code"], AUTH_REQUIRED, "{admin}: {response}");
        }
    }).await;
    with_test_selectable_models(None, async {
        let response = invoke(&executor, &peer, request()).await;
        assert_eq!(response["error"]["code"], SERVICE_UNAVAILABLE);
    })
    .await;
    with_test_selectable_models(Some(SelectableModelsSnapshot::default()), async {
        let response = invoke(&executor, &peer, request()).await;
        assert_eq!(response["result"], json!({"items": []}));
    })
    .await;
}

#[tokio::test]
async fn session_wakeup_panel_controls_pass_the_shared_v1_gate() {
    let caller = peer("session-wakeup-panel").snapshot().await.unwrap();
    assert!(super::super::v1_mounted("loop.list"));
    let method = "loop.wakeup.manage";
    let request = JsonRpcRequest::with_id(
        method,
        Some(
            json!({"action": "pause", "session": "example", "idempotency_key": uuid::Uuid::new_v4()}),
        ),
        json!(1),
    );
    assert!(super::super::v1_request_mounted(&request));
    assert_eq!(Lane::for_method(method), Lane::Mutate);
    assert!(prepare(&request, &caller, true).is_ok());
}

#[tokio::test]
async fn v1_sessions_new_keeps_member_access_and_strict_idempotency() {
    let caller = peer("chat-member").snapshot().await.unwrap();
    let method = "sessions.new";
    let mut params = json!({"session_key": "agent:main:main", "topic": null});
    let request = JsonRpcRequest::with_id(method, Some(params.clone()), json!(1));
    assert!(super::super::v1_request_mounted(&request));
    assert!(!super::super::v1_mounted("sessions.reset"));
    assert!(!crate::gateway::method_admin::method_requires_admin(method));
    assert!(prepare(&request, &caller, false).is_ok());
    let rejection = prepare(&request, &caller, true).err().unwrap();
    assert_eq!(rejection.error.unwrap().code, IDEMPOTENCY_KEY_REQUIRED);

    params["idempotency_key"] = json!("new-chat-attempt");
    let keyed = JsonRpcRequest::with_id(method, Some(params), json!(2));
    assert!(super::super::v1_request_mounted(&keyed));
    assert!(prepare(&keyed, &caller, true).is_ok());
}

#[tokio::test]
async fn strict_mode_accepts_users_me_without_an_idempotency_key() {
    let caller = peer("identity-reader").snapshot().await.unwrap();
    let request = JsonRpcRequest::with_id("users.me", Some(json!({})), json!(1));
    assert!(super::super::v1_request_mounted(&request));
    let plan = prepare(&request, &caller, true).unwrap();
    assert_eq!(plan.lane, Lane::Query);

    for method in ["users.create", "users.update"] {
        let request = JsonRpcRequest::with_id(method, Some(json!({})), json!(2));
        assert!(!super::super::v1_request_mounted(&request), "{method}");
        let response = prepare(&request, &caller, true).err().unwrap();
        assert_eq!(
            response.error.unwrap().code,
            IDEMPOTENCY_KEY_REQUIRED,
            "{method}"
        );
    }
}

#[tokio::test]
async fn mounted_graph_reads_prepare_without_an_idempotency_key() {
    let peer = peer("graph-reader");
    let caller = peer.snapshot().await.unwrap();
    for method in ["graph.query", "graph.search", "graph.node_detail"] {
        assert!(super::super::v1_mounted(method), "{method}");
        assert_eq!(Lane::for_method(method), Lane::Query, "{method}");
        let request = JsonRpcRequest::with_id(method, None, json!(1));
        assert!(prepare(&request, &caller, true).is_ok(), "{method}");
    }
    for method in [
        "graph.update_note",
        "graph.rename_note",
        "graph.delete_note",
    ] {
        assert!(!super::super::v1_mounted(method), "{method}");
    }
}

#[tokio::test]
async fn v1_mounts_questionnaire_reads_and_guarded_writes() {
    let caller = peer("questionnaire-member").snapshot().await.unwrap();
    let pending = "clarification.pending";
    assert!(super::super::v1_mounted(pending));
    assert_eq!(Lane::for_method(pending), Lane::Query);
    assert!(prepare(
        &JsonRpcRequest::with_id(pending, None, json!(1)),
        &caller,
        true
    )
    .is_ok());

    let resolve = "clarification.resolve";
    assert!(super::super::v1_mounted(resolve));
    assert!(Lane::for_method(resolve).needs_idempotency());
    assert!(prepare(
        &JsonRpcRequest::with_id(resolve, None, json!(2)),
        &caller,
        true
    )
    .is_err());
    let params = json!({"idempotency_key": uuid::Uuid::new_v4()});
    assert!(prepare(
        &JsonRpcRequest::with_id(resolve, Some(params), json!(3)),
        &caller,
        true
    )
    .is_ok());
}

#[tokio::test]
async fn panel_raw_delete_requires_bound_visible_owner() {
    use crate::memory::store::{
        markdown::MarkdownSessionStore,
        raw_memory::{RawMemory, RawMemorySource, RawMemoryStore},
    };

    let method = "memory.delete";
    assert!(super::super::v1_mounted(method));
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(MarkdownSessionStore::new(directory.path()).await.unwrap());
    let mut record = RawMemory::new("example".into(), RawMemorySource::Transcript);
    record.agent_id = "main__u-alice".into();
    store.insert_raw_memory(&record).await.unwrap();

    // The raw handler is mounted without a derived Memory runtime.
    let mut handlers = HandlerRegistry::new();
    handlers.register(method, {
        let store = store.clone();
        move |request| {
            let store = store.clone();
            Box::pin(async move {
                crate::gateway::handlers::memory::handle_delete(request, store).await
            })
        }
    });
    let executor = executor(
        handlers,
        Arc::new(RateLimiter::new(RateLimitConfig::default())),
    );
    let legacy_owner = peer("u-alice");
    let owner = bound_tests::bind(&peer("u-alice")).await;
    let revoked_owner = bound_tests::bind(&legacy_owner).await;
    let foreign = bound_tests::bind(&peer("u-bob")).await;
    let request = |id, key| {
        JsonRpcRequest::with_id(
            method,
            Some(json!({"id": record.id, "idempotency_key": key})),
            json!(id),
        )
    };
    let permission_denied = crate::gateway::protocol::PERMISSION_DENIED;
    let owner_key = "owner-raw-delete";
    let guest = peer("guest");
    guest
        .connections
        .write()
        .await
        .get_mut(&guest.conn_id)
        .unwrap()
        .caller_role = "guest".into();
    bound_tests::expect_denied(
        &invoke(&executor, &guest, request(0, owner_key)).await,
        0,
        permission_denied,
    );
    bound_tests::expect_denied(
        &invoke(&executor, &legacy_owner, request(1, owner_key)).await,
        1,
        permission_denied,
    );
    let revoked_start = revoked_owner.snapshot().await.unwrap();
    legacy_owner
        .connections
        .write()
        .await
        .get_mut(&legacy_owner.conn_id)
        .unwrap()
        .device_id = None;
    bound_tests::expect_denied(
        &execute(
            &executor,
            &revoked_owner,
            request(2, owner_key),
            &revoked_start,
        )
        .await,
        2,
        permission_denied,
    );
    let hidden = invoke(&executor, &foreign, request(3, owner_key)).await;
    bound_tests::expect_denied(&hidden, 3, INTERNAL_ERROR);
    let remaining = store
        .get_raws_by_ids(&record.agent_id, std::slice::from_ref(&record.id))
        .await
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, record.id);
    assert_eq!(remaining[0].content, record.content);

    let committed = invoke(&executor, &owner, request(4, owner_key)).await;
    assert_eq!(committed["id"], 4);
    assert_eq!(committed["result"], json!({"ok": true}));
    assert_eq!(store.raw_owner(&record.id).await.unwrap(), None);
    let replay = invoke(&executor, &owner, request(5, owner_key)).await;
    assert_eq!(replay["id"], 5);
    assert_eq!(replay["result"], committed["result"]);

    let missing = invoke(&executor, &foreign, request(6, owner_key)).await;
    bound_tests::expect_denied(&missing, 6, INTERNAL_ERROR);
    assert_eq!(hidden["error"], missing["error"]);
    bound_tests::expect_denied(
        &execute(
            &executor,
            &revoked_owner,
            request(7, owner_key),
            &revoked_start,
        )
        .await,
        7,
        permission_denied,
    );
}

#[tokio::test]
async fn checked_graph_writes_require_a_bound_caller_and_key() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let method = aleph_protocol::memory_graph::GRAPH_MUTATE_NOTE_METHOD;
    assert!(super::super::v1_mounted(method));
    assert_eq!(Lane::for_method(method), Lane::Mutate);
    let legacy = peer("graph-writer");
    let other_legacy = peer("other-writer");
    let bound = bound_tests::bind(&legacy).await;
    let other = bound_tests::bind(&other_legacy).await;
    let caller = bound.snapshot().await.unwrap();
    for params in [None, Some(json!({"idempotency_key": " "}))] {
        let request = JsonRpcRequest::with_id(method, params, json!(1));
        assert_eq!(
            prepare(&request, &caller, false)
                .err()
                .unwrap()
                .error
                .unwrap()
                .code,
            IDEMPOTENCY_KEY_REQUIRED
        );
    }

    let hits = Arc::new(AtomicUsize::new(0));
    let mut handlers = HandlerRegistry::new();
    handlers.register(method, {
        let hits = hits.clone();
        move |req| {
            let hits = hits.clone();
            Box::pin(async move {
                let hit = hits.fetch_add(1, Ordering::SeqCst) + 1;
                let params = req.params.unwrap();
                if params["idempotency_key"] == "partial" {
                    return JsonRpcResponse::error_with_data(
                        req.id,
                        INTERNAL_ERROR,
                        "Note changed on disk. Index reconciliation is required.",
                        json!({"reconciliation_required": true, "address": params["address"]}),
                    );
                }
                JsonRpcResponse::success(req.id, json!({"hit": hit}))
            })
        }
    });
    let executor = executor(
        handlers,
        Arc::new(RateLimiter::new(RateLimitConfig::default())),
    );
    let request = |id| {
        JsonRpcRequest::with_id(
            method,
            Some(json!({
                "address": {"agent_id": "main", "node_id": "reference/one"},
                "revision": "a".repeat(64),
                "action": {"type": "rename", "title": "two"},
                "idempotency_key": "key",
            })),
            json!(id),
        )
    };
    assert!(invoke(&executor, &legacy, request(1))
        .await
        .get("error")
        .is_some());
    assert_eq!(
        invoke(&executor, &bound, request(2)).await["result"]["hit"],
        1
    );
    assert_eq!(
        invoke(&executor, &bound, request(3)).await["result"]["hit"],
        1
    );
    assert_eq!(
        invoke(&executor, &other, request(4)).await["result"]["hit"],
        2
    );
    let mut different = request(5);
    different.params.as_mut().unwrap()["action"] = json!({"type": "delete"});
    assert_eq!(
        invoke(&executor, &bound, different).await["error"]["code"],
        INVALID_PARAMS
    );
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    // Seed a stale success directly to test the live partition check independently
    // of the handler's own partition check.
    let mut foreign = request(6);
    foreign.params.as_mut().unwrap()["address"]["agent_id"] = json!("main__u-foreign");
    foreign.params.as_mut().unwrap()["idempotency_key"] = json!("stale");
    let plan = prepare(&foreign, &caller, false).unwrap();
    let AcquireResult::Proceed(slot) = executor.idempotency.try_acquire_for_payload(
        plan.key.as_deref().unwrap(),
        plan.note_mutation.unwrap().fingerprint,
    ) else {
        panic!("expected a new slot");
    };
    slot.complete(json!(JsonRpcResponse::success(None, json!({"hit": 99}))));
    assert_eq!(
        invoke(&executor, &bound, foreign).await["error"]["code"],
        RESOURCE_NOT_FOUND
    );
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    let partial_request = |id| {
        let mut request = request(id);
        let params = request.params.as_mut().unwrap();
        params["action"] = json!({"type": "delete"});
        params["idempotency_key"] = json!("partial");
        request
    };
    let applied = invoke(&executor, &bound, partial_request(7)).await;
    let replay = invoke(&executor, &bound, partial_request(8)).await;
    assert_eq!(applied["error"]["data"]["reconciliation_required"], true);
    assert_eq!(replay["error"], applied["error"]);
    assert_eq!(replay["id"], 8);
    assert_eq!(hits.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn panel_team_creation_replays_only_the_same_roster_for_a_bound_user() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let method = "teams.create_from_roster";
    let alice = peer("alice");
    let bob = peer("bob");
    let bound = bound_tests::bind(&alice).await;
    let other = bound_tests::bind(&bob).await;
    let hits = Arc::new(AtomicUsize::new(0));
    let mut handlers = HandlerRegistry::new();
    handlers.register(method, {
        let hits = hits.clone();
        move |req| {
            let hit = hits.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move { JsonRpcResponse::success(req.id, json!({"team_id": hit})) })
        }
    });
    let executor = executor(handlers, Arc::new(RateLimiter::new(Default::default())));
    let request = |id, member| {
        JsonRpcRequest::with_id(
            method,
            Some(json!({"leader_id": "main", "member_ids": [member], "idempotency_key": "key"})),
            json!(id),
        )
    };

    assert_eq!(
        invoke(&executor, &bound, request(1, "writer")).await["result"]["team_id"],
        1
    );
    let replay = invoke(&executor, &bound, request(2, "writer")).await;
    assert_eq!(replay["result"]["team_id"], 1);
    assert_eq!(replay["id"], 2);
    assert!(invoke(&executor, &alice, request(3, "writer"))
        .await
        .get("error")
        .is_some());
    assert_eq!(
        invoke(&executor, &bound, request(4, "reviewer")).await["error"]["code"],
        INVALID_PARAMS
    );
    assert_eq!(
        invoke(&executor, &other, request(5, "writer")).await["result"]["team_id"],
        2
    );
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn worktree_changes_never_replay_a_gateway_response() {
    let caller = peer("alice").snapshot().await.unwrap();
    for method in ["worktrees.changes", "worktrees.diff"] {
        let req =
            JsonRpcRequest::with_id(method, Some(json!({"idempotency_key":"same"})), json!(1));
        let plan = prepare(&req, &caller, true).unwrap();
        assert_eq!(plan.lane, Lane::Query);
        assert!(plan.key.is_none());
    }
}

#[tokio::test]
async fn worktree_mutations_reauthorize_at_core_even_with_a_gateway_key() {
    let caller = peer("alice").snapshot().await.unwrap();
    for method in [
        "worktrees.create",
        "worktrees.reconcile",
        "worktrees.refresh",
        "worktrees.rename",
        "worktrees.sessions.create",
        "worktrees.settings.set",
    ] {
        for params in [json!({}), json!({"idempotency_key":"same"})] {
            let req = JsonRpcRequest::with_id(method, Some(params), json!(1));
            let plan = prepare(&req, &caller, true).unwrap();
            assert_eq!(plan.lane, Lane::Mutate);
            assert!(plan.key.is_none());
        }
    }
}

#[tokio::test]
async fn research_updates_always_recheck_authority_before_command_replay() {
    let caller = peer("alice").snapshot().await.unwrap();
    for params in [
        json!({"command_id": "first"}),
        json!({"command_id": "second", "idempotency_key": "transport"}),
    ] {
        let req = JsonRpcRequest::with_id("research.update", Some(params), json!(1));
        let plan = prepare(&req, &caller, true).unwrap();
        assert_eq!(plan.lane, Lane::Mutate);
        assert!(plan.key.is_none());
    }
}

#[tokio::test]
async fn panel_queue_mutations_require_a_key_and_replay_in_the_queue() {
    let caller = peer("alice").snapshot().await.unwrap();
    for method in [
        "chat.queue.withdraw",
        "chat.queue.recovery.ack",
        "teams.create_from_roster",
    ] {
        for params in [None, Some(json!({"idempotency_key": " "}))] {
            let req = JsonRpcRequest::with_id(method, params, json!(1));
            assert_eq!(
                prepare(&req, &caller, false)
                    .err()
                    .unwrap()
                    .error
                    .unwrap()
                    .code,
                IDEMPOTENCY_KEY_REQUIRED
            );
        }
    }
    for method in ["chat.queue.withdraw", "chat.queue.recovery.ack"] {
        let req =
            JsonRpcRequest::with_id(method, Some(json!({"idempotency_key": "key"})), json!(1));
        let plan = prepare(&req, &caller, false).unwrap();
        assert_eq!(plan.lane, Lane::Mutate);
        assert!(plan.key.is_none());
    }
}

fn workspace_feedback() -> Value {
    json!({"type":"workspace_feedback","text":"explain","selection":{"version":1,"items":[{
        "key":{"session":"session","kind":"sheet","id":"sheet"},"revision":"1",
        "session_instance":"live","component":"grid",
        "range":{"type":"cells","rows":["r"],"columns":["c"]}
    }]}})
}

#[tokio::test]
async fn workspace_feedback_requires_a_stable_key_and_strict_message() {
    let caller = peer("alice").snapshot().await.unwrap();
    let request = |params| JsonRpcRequest::with_id("chat.send", Some(params), json!(1));
    let message = workspace_feedback();
    let query = json!({"workspace_feedback_recovery":message});
    for body in [&message, &query] {
        for params in [
            json!({"message":body}),
            json!({"message":body,"idempotency_key":" "}),
        ] {
            let error = prepare(&request(params), &caller, false).err().unwrap();
            assert_eq!(error.error.unwrap().code, IDEMPOTENCY_KEY_REQUIRED);
        }
    }
    for params in [
        json!({"message":message,"catalog_submission":{}}),
        json!({"message":query,"catalog_submission":{}}),
        json!({"message":{"workspace_feedback_recovery":query}}),
        json!({"message":{"workspace_feedback_recovery":message,"extra":1}}),
        json!({"message":{"workspace_feedback_recovery":"text"}}),
        json!({"message":{"catalog_recovery":"text"}}),
        json!({"message":{"type":"workspace_feedback","text":"incomplete"}}),
        json!({"message":[message]}),
    ] {
        let mut params = params;
        params["idempotency_key"] = json!("id");
        let error = prepare(&request(params), &caller, false).err().unwrap();
        assert_eq!(error.error.unwrap().code, INVALID_PARAMS);
    }
    assert!(prepare(
        &request(json!({"message":query.to_string()})),
        &caller,
        false
    )
    .is_ok());
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn workspace_feedback_v3_rechecks_source_before_receipt_replay() {
    use crate::gateway::security::store::OWNER_USER_ID;
    use aleph_protocol::system_hello::Feature::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let store = Arc::new(SecurityStore::in_memory().unwrap());
    let mut state = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
    state.first_message = false;
    state.caller_role = dispatch::active_local_owner(&store).unwrap().into();
    state.caller_user = Some(OWNER_USER_ID.into());
    let peer = DispatchPeer::desktop(
        Arc::new(RwLock::new(HashMap::from([("ipc".into(), state)]))),
        "ipc".into(),
        store,
        tokio_util::sync::CancellationToken::new(),
        true,
    );
    let base = vec![
        WorkspaceV1,
        WorkspaceCatalogV1,
        WorkspaceCatalogV2,
        LiveEvents,
        ChatTranscript,
    ];
    let connection = |extra: Vec<_>| peer.clone().with_features([base.clone(), extra].concat());
    let authorized = connection(vec![
        WorkspaceSelectionV3,
        WorkspaceTradeV1,
        WorkspaceTradeTimeV1,
    ]);
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = hits.clone();
    let mut handlers = HandlerRegistry::new();
    handlers.register_engine_chat_send(move |req| {
        let count = observed.fetch_add(1, Ordering::SeqCst) + 1;
        async move { JsonRpcResponse::success(req.id, json!({"count":count})) }
    });
    for method in ["chat.history", "workbench.list", "workbench.get"] {
        handlers.register(method, |req| async move {
            JsonRpcResponse::success(req.id, json!({}))
        });
    }
    let gateway = executor(handlers, Arc::new(RateLimiter::new(Default::default())));
    let message = json!({"type":"workspace_feedback","text":"explain","selection":{"version":3,"items":[{
        "key":{"session":"session","kind":"simulation","id":"sim"},"revision":"1",
        "session_instance":"i","component":"chart","range":{"type":"time","symbol":"AAA","start":"0","end":"0"}
    }]}});
    let request = |body: &Value| {
        JsonRpcRequest::with_id(
            "chat.send",
            Some(json!({"message":body,"idempotency_key":"v3","session_key":"session"})),
            json!(1),
        )
    };
    let recovery = json!({"workspace_feedback_recovery":message});
    for body in [&message, &message, &recovery] {
        assert_eq!(
            invoke(&gateway, &authorized, request(body)).await["result"]["count"],
            1
        );
    }
    for extra in [
        vec![WorkspaceTradeV1, WorkspaceTradeTimeV1],
        vec![WorkspaceSelectionV3, WorkspaceDocumentV1, WorkspaceTradeV1],
    ] {
        let limited = connection(extra);
        for body in [&message, &recovery] {
            assert!(invoke(&gateway, &limited, request(body))
                .await
                .get("error")
                .is_some());
        }
    }
    let mut changed = message.clone();
    changed["selection"]["items"][0]["range"]["symbol"] = json!("BBB");
    assert_eq!(
        invoke(&gateway, &authorized, request(&changed)).await["error"]["code"],
        INVALID_PARAMS
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn workspace_feedback_v4_rechecks_source_before_receipt_replay() {
    use crate::gateway::security::store::OWNER_USER_ID;
    use aleph_protocol::system_hello::Feature::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let store = Arc::new(SecurityStore::in_memory().unwrap());
    let connection = |id: &str, features| {
        let mut state = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
        state.first_message = false;
        state.caller_role = dispatch::active_local_owner(&store).unwrap().into();
        state.caller_user = Some(OWNER_USER_ID.into());
        let peer = DispatchPeer::desktop(
            Arc::new(RwLock::new(HashMap::from([(id.into(), state)]))),
            id.into(),
            store.clone(),
            tokio_util::sync::CancellationToken::new(),
            true,
        );
        peer.with_features(features)
    };
    let features = vec![
        WorkspaceV1,
        WorkspaceCatalogV1,
        WorkspaceCatalogV2,
        LiveEvents,
        ChatTranscript,
        WorkspaceSelectionV4,
    ];
    let authorized = connection("submit", features.clone());
    let replay = connection("replay", features.clone());
    let legacy = connection("legacy", vec![]);
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = hits.clone();
    let mut handlers = HandlerRegistry::new();
    handlers.register_engine_chat_send(move |req| {
        let count = observed.fetch_add(1, Ordering::SeqCst) + 1;
        async move { JsonRpcResponse::success(req.id, json!({"count":count})) }
    });
    for method in [
        "chat.history",
        "workbench.list",
        "workbench.get",
        "research.list",
        "research.get",
    ] {
        handlers.register(method, |req| async move {
            JsonRpcResponse::success(req.id, json!({}))
        });
    }
    let gateway = executor(handlers, Arc::new(RateLimiter::new(Default::default())));
    let message = json!({"type":"workspace_feedback","text":"explain","selection":{"version":4,"items":[{
        "key":{"session":"session","kind":"research","id":"study"},"revision":"1",
        "session_instance":"i","component":"evidence","range":{"type":"evidence","run_id":"run","source_id":"source","digest":"a".repeat(64)}
    }]}});
    let request = |body: &Value| {
        JsonRpcRequest::with_id(
            "chat.send",
            Some(json!({"message":body,"idempotency_key":"v4","session_key":"session"})),
            json!(1),
        )
    };
    let recovery = json!({"workspace_feedback_recovery":message});
    assert_eq!(
        invoke(&gateway, &authorized, request(&message)).await["result"]["count"],
        1
    );
    for missing in &features {
        let limited = connection(
            "limited",
            features.iter().filter(|f| *f != missing).cloned().collect(),
        );
        for body in [&message, &recovery] {
            assert_eq!(
                invoke(&gateway, &limited, request(body)).await["error"]["code"],
                crate::gateway::protocol::PERMISSION_DENIED,
                "{missing:?}"
            );
        }
    }
    for body in [&message, &recovery] {
        assert_eq!(
            invoke(&gateway, &legacy, request(body)).await["error"]["code"],
            crate::gateway::protocol::PERMISSION_DENIED
        );
        assert_eq!(
            invoke(&gateway, &replay, request(body)).await["result"]["count"],
            1
        );
    }
    for digest in ["bad".into(), "b".repeat(64)] {
        let mut changed = message.clone();
        changed["selection"]["items"][0]["range"]["digest"] = json!(digest);
        for body in [&changed, &json!({"workspace_feedback_recovery":changed})] {
            assert_eq!(
                invoke(&gateway, &authorized, request(body)).await["error"]["code"],
                INVALID_PARAMS
            );
        }
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn workspace_feedback_recovery_never_dispatches_or_reuses_other_chat_payloads() {
    let mut handlers = HandlerRegistry::new();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = hits.clone();
    handlers.register("chat.send", move |req| {
        let marker = observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        Box::pin(async move { JsonRpcResponse::success(req.id, json!({"marker":marker})) })
    });
    let gateway = executor(handlers, Arc::new(RateLimiter::new(Default::default())));
    let alice = peer("alice");
    let request = |key: &str, message: &Value| {
        JsonRpcRequest::with_id(
            "chat.send",
            Some(json!({"message":message,"idempotency_key":key,"session_key":"session"})),
            json!(1),
        )
    };
    let message = workspace_feedback();
    let query = json!({"workspace_feedback_recovery":message});
    let recover = || request("id", &query);
    let missing = invoke(&gateway, &alice, recover()).await;
    assert_eq!(missing["error"]["code"], INVALID_PARAMS);
    assert!(gateway.idempotency.is_empty());
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    let send = || request("id", &message);
    for req in [send(), send(), recover()] {
        assert_eq!(
            invoke(&gateway, &peer("alice"), req).await["result"]["marker"],
            1
        );
    }
    assert_eq!(
        invoke(&gateway, &peer("bob"), recover()).await["error"],
        missing["error"]
    );
    let mut changed = message.clone();
    changed["selection"]["items"][0]["range"]["rows"] = json!(["other"]);
    let mut other_session = recover();
    other_session.params.as_mut().unwrap()["session_key"] = json!("other");
    for req in [
        request("id", &changed),
        request("id", &json!({"workspace_feedback_recovery":changed})),
        other_session,
        request("id", &json!("explain")),
        request("id", &json!(message.to_string())),
        JsonRpcRequest::with_id(
            "chat.send",
            Some(json!({"message":"explain","catalog_submission":{},"idempotency_key":"id"})),
            json!(1),
        ),
    ] {
        assert_eq!(
            invoke(&gateway, &alice, req).await["error"]["code"],
            INVALID_PARAMS
        );
    }
    assert_eq!(
        invoke(
            &gateway,
            &alice,
            request("plain", &json!(query.to_string()))
        )
        .await["result"]["marker"],
        2
    );
    for body in [message, query, json!("changed")] {
        assert_eq!(
            invoke(&gateway, &alice, request("plain", &body)).await["error"]["code"],
            INVALID_PARAMS
        );
    }
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn workspace_feedback_recovery_joins_but_never_restarts_a_cancelled_send() {
    let mut handlers = HandlerRegistry::new();
    handlers.register("chat.send", |req| {
        assert_eq!(req.params.unwrap()["message"], workspace_feedback());
        Box::pin(std::future::pending())
    });
    let gateway = executor(handlers, Arc::new(RateLimiter::new(Default::default())));
    let alice = peer("alice");
    let request = |message| {
        JsonRpcRequest::with_id(
            "chat.send",
            Some(json!({"message":message,"idempotency_key":"id"})),
            json!(1),
        )
    };
    let recover = || request(json!({"workspace_feedback_recovery":workspace_feedback()}));
    let mut producer = Box::pin(invoke(&gateway, &alice, request(workspace_feedback())));
    assert!(matches!(futures::poll!(&mut producer), Poll::Pending));
    let waiting = invoke(&gateway, &alice, recover());
    tokio::pin!(waiting);
    assert!(matches!(futures::poll!(&mut waiting), Poll::Pending));
    drop(producer);
    assert_eq!(waiting.await["error"]["code"], INTERNAL_ERROR);
    assert_eq!(
        invoke(&gateway, &alice, recover()).await["error"]["code"],
        INVALID_PARAMS
    );
}

#[tokio::test]
async fn catalog_recovery_only_joins_the_original_principal_and_payload() {
    let fresh = || {
        executor(
            HandlerRegistry::new(),
            Arc::new(RateLimiter::new(Default::default())),
        )
    };
    let gateway = fresh();
    let alice = peer("alice");
    let params = json!({"catalog_submission":{}, "message":"data", "idempotency_key":"id",
        "model_override":{"kind":"qualified","provider":"p","model":"first"}});
    let request = |params| JsonRpcRequest::with_id("chat.send", Some(params), json!(1));
    let plan = prepare(
        &request(params.clone()),
        &alice.snapshot().await.unwrap(),
        true,
    )
    .unwrap();
    let mut query = params;
    query["message"] = json!({"catalog_recovery":"data"});
    let recover = || request(query.clone());
    let missing = invoke(&gateway, &alice, recover()).await;
    assert_eq!(missing["error"]["code"], INVALID_PARAMS);
    assert!(gateway.idempotency.is_empty());
    let AcquireResult::Proceed(slot) = gateway
        .idempotency
        .try_acquire_for_payload(&plan.key.unwrap(), plan.payload_fingerprint.unwrap())
    else {
        panic!()
    };
    let reconnect = peer("alice");
    let waiting = invoke(&gateway, &reconnect, recover());
    tokio::pin!(waiting);
    assert!(matches!(futures::poll!(&mut waiting), Poll::Pending));
    slot.complete(json!({"run_id":"once"}));
    assert_eq!(waiting.await["result"]["run_id"], "once");
    assert_eq!(
        invoke(&gateway, &alice, recover()).await["result"]["run_id"],
        "once"
    );
    assert_eq!(
        invoke(&gateway, &peer("bob"), recover()).await["error"],
        missing["error"]
    );
    assert_eq!(
        invoke(&fresh(), &alice, recover()).await["error"],
        missing["error"]
    );
    let mut changed = query.clone();
    changed["model_override"]["model"] = json!("second");
    assert_eq!(
        invoke(&gateway, &alice, request(changed)).await["error"]["code"],
        INVALID_PARAMS
    );
    assert_eq!(gateway.idempotency.len(), 1);
}

#[tokio::test]
async fn ordinary_rpc_uses_one_inflight_slot() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let entered = Arc::new(Notify::new());
    let mut handlers = HandlerRegistry::new();
    handlers.register("chat.send", {
        let hits = hits.clone();
        let release = release.clone();
        let entered = entered.clone();
        move |req| {
            let hits = hits.clone();
            let release = release.clone();
            let entered = entered.clone();
            Box::pin(async move {
                let marker = hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                if marker == 1 {
                    entered.notify_one();
                    release.notified().await;
                }
                JsonRpcResponse::success(req.id, json!({"marker": marker}))
            })
        }
    });
    let executor = executor(handlers, Arc::new(RateLimiter::new(Default::default())));
    let alice = peer("alice");
    let bob = peer("bob");
    let request = |id| {
        JsonRpcRequest::with_id(
            "chat.send",
            Some(json!({"idempotency_key":"attempt"})),
            json!(id),
        )
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        let producer = invoke(&executor, &alice, request(11));
        tokio::pin!(producer);
        assert!(matches!(futures::poll!(&mut producer), Poll::Pending));
        entered.notified().await;
        let duplicate = invoke(&executor, &alice, request(12));
        tokio::pin!(duplicate);
        assert!(matches!(futures::poll!(&mut duplicate), Poll::Pending));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        release.notify_one();
        let first = producer.await;
        let second = duplicate.await;
        let cached = invoke(&executor, &alice, request(13)).await;
        for (id, response) in [(11, first), (12, second), (13, cached)] {
            assert_eq!(response["id"], id);
            assert_eq!(response["result"]["marker"], 1);
        }
        let distinct = invoke(&executor, &bob, request(14)).await;
        assert_eq!(distinct["id"], 14);
        assert_eq!(distinct["result"]["marker"], 2);

        for (id, params, code) in [
            (15, None, crate::gateway::protocol::IDEMPOTENCY_KEY_REQUIRED),
            (
                16,
                Some(json!({"idempotency_key":"bad\u{1f}key"})),
                INVALID_PARAMS,
            ),
        ] {
            let denied = invoke(
                &executor,
                &alice,
                JsonRpcRequest::with_id("chat.send", params, json!(id)),
            )
            .await;
            assert_eq!(denied["id"], id);
            assert_eq!(denied["error"]["code"], code);
        }
        let health = invoke(
            &executor,
            &alice,
            JsonRpcRequest::with_id("health", None, json!(17)),
        )
        .await;
        assert_eq!(health["result"]["status"], "healthy");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
    })
    .await
    .expect("producer and duplicate must settle");
}

#[tokio::test]
async fn origin_and_principal_windows_remain_distinct() {
    let mut config = RateLimitConfig::default();
    config.rpc_default.max_requests = 1;
    let limiter = Arc::new(RateLimiter::new(config));
    let executor = executor(HandlerRegistry::new(), limiter.clone());
    let alice = peer("alice");
    let bob = peer("bob");
    let request = |id| JsonRpcRequest::with_id("health", None, json!(id));
    // The forwarded address can look local without being a trusted loopback transport.
    let origin_a = Some("127.0.0.1".parse().unwrap());
    let origin_b = Some("192.0.2.2".parse().unwrap());
    let origin_c = Some("192.0.2.3".parse().unwrap());
    check_origin_rate(&limiter, origin_a, &request(1)).unwrap();
    assert_eq!(
        invoke(&executor, &alice, request(1)).await["result"]["status"],
        "healthy"
    );
    let denied =
        serde_json::to_value(check_origin_rate(&limiter, origin_a, &request(2)).unwrap_err())
            .unwrap();
    assert_eq!(denied["id"], 2);
    assert_eq!(denied["error"]["code"], RATE_LIMITED);
    assert!(denied["error"]["data"]["retry_after_ms"].as_u64().unwrap() > 0);
    check_origin_rate(&limiter, origin_b, &request(3)).unwrap();
    let denied = invoke(&executor, &alice, request(3)).await;
    assert_eq!(denied["id"], 3);
    assert_eq!(denied["error"]["code"], RATE_LIMITED);
    check_origin_rate(&limiter, origin_c, &request(4)).unwrap();
    assert_eq!(
        invoke(&executor, &bob, request(4)).await["result"]["status"],
        "healthy"
    );
}

#[tokio::test]
async fn project_select_executes_again_after_intervening_selection() {
    let root = tempfile::tempdir().unwrap();
    let projects = Arc::new(ProjectStore::new(
        rusqlite::Connection::open_in_memory().unwrap(),
    ));
    projects.create_schema().unwrap();
    let a = projects
        .create("A", Some("alice"), Some(root.path()))
        .unwrap();
    let workspace_b = root.path().join("B");
    std::fs::create_dir(&workspace_b).unwrap();
    let b = projects
        .create("B", Some("alice"), Some(&workspace_b))
        .unwrap();
    let security = Arc::new(SecurityStore::in_memory().unwrap());
    security
        .create_user("alice", "Alice", UserRole::Member)
        .unwrap();
    security
        .upsert_device(&DeviceUpsertData {
            device_id: "device-alice",
            device_name: "Panel",
            device_type: Some("panel"),
            public_key: &[1; 32],
            fingerprint: "fixture-alice",
            role: "member",
            scopes: &[],
            user_id: Some("alice"),
        })
        .unwrap();
    let selector = Arc::new(PanelProjectSelector::new(projects, security));
    let mut handlers = HandlerRegistry::new();
    let method = aleph_protocol::panel::PANEL_PROJECT_SELECT_METHOD;
    handlers.register(method, handlers::panel_capabilities::handle_scoped);
    let mut executor = executor(handlers, Arc::new(RateLimiter::new(Default::default())));
    executor.middleware = executor
        .middleware
        .with_panel_projects(Some(selector.clone()));
    let peer = peer("alice");
    let caller =
        PanelCallerContext::authenticated(Some("alice".into()), Some("device-alice".into()));
    let bound = bound_tests::bind(&peer).await;
    for (id, target, key, connection) in [
        (1, &a, "attempt", &peer),
        (2, &b, "intervening", &bound),
        (3, &a, "attempt", &peer),
    ] {
        let request = JsonRpcRequest::with_id(
            method,
            Some(json!({"project_id":target.id,"idempotency_key":key})),
            json!(id),
        );
        let response = if id == 2 {
            bound_tests::invoke_bound(&executor, connection, request, None).await
        } else {
            invoke(&executor, connection, request).await
        };
        assert_eq!(response["id"], id);
        assert_eq!(response["result"]["project_id"], target.id);
        assert_eq!(
            selector
                .resolve(&caller)
                .unwrap()
                .selection
                .project_id
                .as_deref(),
            Some(target.id.as_str())
        );
    }
    peer.connections
        .write()
        .await
        .get_mut(&peer.conn_id)
        .unwrap()
        .device_id = None;
    let response = bound_tests::invoke_bound(
        &executor,
        &bound,
        JsonRpcRequest::with_id(
            method,
            Some(json!({"project_id": b.id,"idempotency_key":"stale"})),
            json!(4),
        ),
        None,
    )
    .await;
    bound_tests::expect_denied(&response, 4, crate::gateway::protocol::PERMISSION_DENIED);
    assert_eq!(
        selector
            .resolve(&caller)
            .unwrap()
            .selection
            .project_id
            .as_deref(),
        Some(a.id.as_str())
    );
}

#[tokio::test]
async fn handoff_admission_switch_uses_the_send_lane_and_own_request_id() {
    let caller = peer("handoff-panel").snapshot().await.unwrap();
    let request = JsonRpcRequest::with_id(
        "chat.switch_agent",
        Some(json!({
            "session_key": "agent:main:desktop.31", "agent_id": "second",
            "expected_revision": 0, "request_id": "switch-1"
        })),
        json!(1),
    );
    assert!(super::super::v1_request_mounted(&request));
    assert_eq!(
        prepare(&request, &caller, true).unwrap().lane,
        Lane::for_method("chat.send")
    );
}
