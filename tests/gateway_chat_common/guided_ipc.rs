use super::{
    json, Arc, Duration, FileSessionStore, FileSessionStoreConfig, GatewayServer, SecurityStore,
    Value,
};
use aleph_client::local_ipc::{read_frame, write_frame};
use std::path::{Path, PathBuf};
use std::time::Instant;
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeClient as TestStream;
#[cfg(unix)]
use tokio::net::UnixStream as TestStream;
use tokio::{sync::oneshot, time::timeout};

#[path = "../../src/gateway/server/connection/local_ipc/tests/peer.rs"]
mod peer;
use peer::{connect, fixture, hello, receive, send};

use super::core_api as alephcore;
use alephcore::builtin_tools::BashExecTool;
use alephcore::exec::ExecApprovalManager;
use alephcore::exec::{analysis::CommandAnalysis, ExecApprovalRequest};
use alephcore::sandbox::command_policy::{CommandPolicy, EnforcementMode};
use alephcore::tools::{
    handlers::{builtin::BuiltinHandler, ToolHandler},
    AlephTool,
};
pub(super) fn pending(approvals: &ExecApprovalManager) -> impl Sized + 'static {
    let _waiters: Vec<_> = (0..100)
        .map(|index| {
            let request = ExecApprovalRequest {
                id: format!("guided-{index}"),
                command: format!("echo {index}"),
                cwd: None,
                analysis: CommandAnalysis::not_a_command(),
                agent_id: "main".into(),
                session_key: "agent:main:main".into(),
                reason: None,
                originator_user_id: None,
                grant_key: None,
                allowed_decisions: alephcore::exec::allowed_decisions::once_only(),
            };
            approvals.register_pending(approvals.create(&request, 600_000))
        })
        .collect();
    _waiters
}

pub(super) async fn measure<P, F, T>(mut transport: F)
where
    F: FnMut() -> T,
    T: std::future::Future<Output = (P, Duration, Duration, Duration)>,
{
    let tool = Arc::new(BashExecTool::new());
    let bash = BuiltinHandler::new("bash".into(), tool.clone());
    let policy = CommandPolicy::defaults(EnforcementMode::Block);
    let driven = std::env::var_os("ALEPH_GUIDED_DRIVER").is_some();
    loop {
        if driven {
            let mut command = String::new();
            if std::io::stdin().read_line(&mut command).unwrap() == 0 {
                break;
            }
            assert_eq!(command.trim(), "sample");
        }
        let round = async {
            let start = Instant::now();
            let evaluation = policy.evaluate("echo guided");
            tool.validate_json_args(&json!({"cmd":"echo guided"}))
                .unwrap();
            let fast = start.elapsed();
            assert!(evaluation.blocked.is_empty() && evaluation.confirmation.is_empty());
            let start = Instant::now();
            let schema = bash.definition().input_schema;
            let discovery = start.elapsed();
            assert!(schema["properties"]["cmd"].is_object());
            let targets = schema["properties"]
                .get("native_action")
                .map(|selector| {
                    selector["enum"]
                        .as_array()
                        .expect("native actions")
                        .as_slice()
                })
                .unwrap_or_default();
            assert!(targets.is_empty());
            let (_peer, reconnect, pending, delivery) = transport().await;
            // Only the standalone driver owns the process-wide registry.
            if !driven {
                return json!({});
            }
            let registry = alephcore::gateway::middleware::request_state::get_global_registry()
                .expect("router installed the request registry");
            let before = registry.len();
            assert!(before > 0, "no RPCs reached the request registry");
            tokio::time::sleep(Duration::from_millis(50)).await;
            json!({
                "fast_path": fast.as_secs_f64() * 1000.,
                "unbound_schema": discovery.as_secs_f64() * 1000.,
                "reconnect": reconnect.as_secs_f64() * 1000.,
                "pending_100": pending.as_secs_f64() * 1000.,
                "event_delivery": delivery.as_secs_f64() * 1000.,
                "idle_registry_delta": registry.len().checked_sub(before).expect("registry reset"),
            })
        };
        let sample = tokio::time::timeout(Duration::from_secs(15), round)
            .await
            .expect("guided transport round");
        if !driven {
            break;
        }
        println!("GUIDED {sample}");
    }
}
// Guided consent baseline. Each benchmark process owns a fresh account and queue.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipc_shell_guided_unbound() {
    ipc_guided_fixture(false).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipc_shell_guided_actor_scope() {
    ipc_guided_fixture(true).await;
}
async fn ipc_guided_fixture(check_scope: bool) {
    use alephcore::gateway::{event_bus::TopicEvent, handlers::exec_approvals};
    let (root, endpoint) = fixture();
    let sessions = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: root.path().join("sessions"),
            ..Default::default()
        })
        .unwrap(),
    );
    let security = Arc::new(if check_scope {
        SecurityStore::open(root.path().join("scope.db")).unwrap()
    } else {
        SecurityStore::in_memory().unwrap()
    });
    let mut gateway = GatewayServer::new("127.0.0.1:0".parse().unwrap());
    gateway.set_security_store(security.clone());
    gateway.set_session_store(sessions.clone());
    let approvals = Arc::new(ExecApprovalManager::new());
    exec_approvals::register_handlers(gateway.handlers_mut(), approvals.clone(), sessions.clone());
    let _waiters = pending(&approvals);
    let bus = gateway.event_bus().clone();
    let (stop, shutdown) = oneshot::channel();
    let path = endpoint.clone();
    let task =
        tokio::spawn(async move { gateway.run_with_desktop_ipc(shutdown, Some(&path)).await });
    if check_scope {
        let mut peer = connect(&endpoint).await;
        let mut greeting = hello(1, 1);
        greeting["params"]["features"] = json!(["live_events"]);
        send(&mut peer, greeting).await;
        assert!(receive(&mut peer).await.get("error").is_none());
        for (id, method, params, allowed) in [
            ("exec.approvals.pending", json!({"guided_version":1}), true),
            (
                "exec.native.delegations.list",
                json!({"guided_version":1}),
                true,
            ),
            ("exec.native.delegations.list", json!({}), false),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (m, p, a))| ((i + 2) as u64, m, p, a))
        {
            send(
                &mut peer,
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            )
            .await;
            let reply = receive(&mut peer).await;
            assert_eq!(reply.get("error").is_none(), allowed, "{reply}");
            if method == "exec.approvals.pending" {
                assert_eq!(reply["result"]["guided_version"], 1, "{reply}");
                assert_eq!(reply["result"]["guided"], json!([]));
                assert_eq!(reply["result"]["guidance"], "unavailable");
            } else if allowed {
                assert_eq!(reply["result"]["delegations"], json!([]));
            }
        }

        let key = alephcore::gateway::router::SessionKey::main("guided").to_key_string();
        for user in [
            "foreign",
            alephcore::gateway::security::store::OWNER_USER_ID,
        ] {
            bus.publish_json(&TopicEvent::new(
                "exec.native.changed",
                json!({"session_key":key,"user_id":user,"revision":0,"id":uuid::Uuid::nil()}),
            ))
            .unwrap();
        }
        let event =
            tokio::time::timeout(Duration::from_secs(3), async { receive(&mut peer).await })
                .await
                .unwrap();
        assert_eq!(event["params"]["topic"], "exec.native.changed");
        assert_eq!(
            event["params"]["data"]["user_id"],
            alephcore::gateway::security::store::OWNER_USER_ID,
            "{event}"
        );
        tokio::time::timeout(
            Duration::from_secs(10),
            check_live_card(
                security,
                sessions,
                approvals,
                bus,
                alephcore::gateway::security::store::OWNER_USER_ID,
                async |id, method, params| {
                    send(
                        &mut peer,
                        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
                    )
                    .await;
                    loop {
                        let reply = receive(&mut peer).await;
                        if reply["id"] == id {
                            break reply;
                        }
                    }
                },
            ),
        )
        .await
        .expect("live guided card RPCs");
        drop(peer);
        let _ = stop.send(());
        let _ = task.await;
        return;
    }
    measure(|| async {
        let start = Instant::now();
        let mut peer = connect(&endpoint).await;
        let mut request = hello(1, 1);
        request["params"]["features"] = json!(["live_events"]);
        send(&mut peer, request).await;
        assert_eq!(
            receive(&mut peer).await["result"]["features"],
            json!(["live_events"])
        );
        let reconnect = start.elapsed();
        let start = Instant::now();
        send(
            &mut peer,
            json!({"jsonrpc":"2.0","id":2,"method":"exec.approvals.pending","params":{}}),
        )
        .await;
        let reply = receive(&mut peer).await;
        let pending = start.elapsed();
        assert_eq!(reply["id"], 2, "{reply}");
        assert_eq!(
            reply["result"]["pending"]
                .as_array()
                .expect("pending approvals")
                .len(),
            100
        );
        assert!(reply["result"].get("native_available").is_none());
        assert!(reply["result"].get("native").is_none());
        // The expected refusal is a functional check, never an action latency.
        let params = json!({"id":uuid::Uuid::nil(), "action":"cancel"});
        send(
            &mut peer,
            json!({"jsonrpc":"2.0","id":3,"method":"exec.native.control","params":params}),
        )
        .await;
        let denied = receive(&mut peer).await;
        assert_eq!(
            denied["error"]["message"], "Native authorization request unavailable",
            "{denied}"
        );
        let start = Instant::now();
        bus.publish_json(&TopicEvent::new(
            "presence.joined",
            json!({"conn_id":"guided-peer"}),
        ))
        .unwrap();
        assert_eq!(
            receive(&mut peer).await["params"]["topic"],
            "presence.joined"
        );
        let delivery = start.elapsed();
        (peer, reconnect, pending, delivery)
    })
    .await;
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

pub(super) async fn check_live_card(
    security: Arc<SecurityStore>,
    sessions: Arc<FileSessionStore>,
    approvals: Arc<ExecApprovalManager>,
    bus: Arc<alephcore::gateway::event_bus::GatewayEventBus>,
    operator: &str,
    mut rpc: impl AsyncFnMut(u64, &'static str, Value) -> Value,
) {
    use alephcore::gateway::{
        handlers::exec_approvals, router::SessionKey, session_store::SessionStore,
    };
    let key = SessionKey::main("guided");
    sessions.get_or_create(&key).await.unwrap();
    let requester =
        alephcore::approval::OperatorApprovalRequester::for_config_tier(approvals, bus.clone());
    let _events = bus.subscribe_typed();
    // The process-wide live card registry requires a static store, as in the Core runtime.
    let (id, approval, launches) = exec_approvals::test_guided_card(
        Box::leak(Box::new(security)),
        &requester,
        operator,
        key.to_key_string(),
    );
    let version = json!({"guided_version":1});
    let pending = "exec.approvals.pending";
    let list = "exec.native.delegations.list";
    let revoke = "exec.native.delegations.revoke";
    let control = "exec.native.control";
    let snapshot = rpc(31, pending, version.clone()).await;
    let card = &snapshot["result"]["guided"][0];
    assert_eq!(card["id"], json!(id), "{snapshot}");
    assert_eq!(card["revision"], 0);
    assert_eq!(card["can_decide"], true);
    let legacy = rpc(32, pending, json!({})).await;
    assert!(legacy["result"]["pending"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["record"]["id"] != approval));
    assert!(rpc(
        42,
        "exec.approval.resolve",
        json!({"id":approval,"decision":"deny"})
    )
    .await
    .get("error")
    .is_some());
    assert!(rpc(43, control, json!({"id":id,"action":"approve"}))
        .await
        .get("error")
        .is_some());
    let approve =
        |revision| json!({"guided_version":1,"id":id,"revision":revision,"action":"approve"});
    assert!(rpc(
        44,
        "exec.native.delegations.create",
        json!({"guided_version":1,"id":id,"revision":0,"user":"owner"})
    )
    .await
    .get("error")
    .is_some());
    let created = rpc(
        33,
        "exec.native.delegations.create",
        json!({"guided_version":1,"id":id,"revision":0,"uses":2}),
    )
    .await;
    assert_eq!(created["result"]["revision"], 1, "{created}");
    let grant = created["result"]["id"].as_str().unwrap();
    let grants = rpc(34, list, version.clone()).await;
    assert_eq!(grants["result"]["delegations"][0]["id"], grant, "{grants}");
    assert_eq!(grants["result"]["delegations"][0]["remaining"], 2);
    assert!(rpc(35, control, approve(0)).await.get("error").is_some());
    let remove = json!({"guided_version":1,"id":grant});
    assert_eq!(rpc(36, revoke, remove.clone()).await["result"]["ok"], true);
    assert_eq!(
        rpc(37, list, version.clone()).await["result"]["delegations"],
        json!([])
    );
    assert!(rpc(38, revoke, remove).await.get("error").is_some());
    let decision = rpc(39, control, approve(1)).await;
    assert_eq!(decision["result"]["revision"], 2, "{decision}");
    // The requester still has to decide. A duplicate at the current revision must fail.
    assert!(rpc(40, control, approve(2)).await.get("error").is_some());
    let after = rpc(41, pending, version).await;
    let card = &after["result"]["guided"][0];
    assert_eq!(card["id"], json!(id), "{after}");
    assert_eq!(card["revision"], 2);
    assert_eq!(card["can_decide"], false);
    assert_eq!(launches(), 0);
}
