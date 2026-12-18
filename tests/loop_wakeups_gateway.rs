//! Exercise the mounted wakeup provider through verified Gateway connections and SQLite.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use alephcore::{
    capability::{
        ownership::OwnershipTree,
        projection_host::{set_projection_host, ProjectionHost},
    },
    gateway::{
        handlers::{
            auth::TransportPolicy,
            connect::{handle_connect, ConnectContext},
        },
        security::{
            store::{install_users_store, UserRole},
            DeviceTokenManager, SecurityStore,
        },
        server::GatewayConfig,
        session_store::{
            file_backend::{FileSessionStore, FileSessionStoreConfig},
            SessionStore,
        },
        state_version::StateVersionTracker,
        GatewayServer,
    },
    looping::{self, task_events::TaskEvents, LoopRegistry, LoopStore},
    routing::SessionKey,
    tasks::coordination::{store::SqliteCoordTaskStore, CoordTaskFilter, CoordTaskStore},
    tools::registry::ToolHandlerRegistry,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

struct Peer {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_request: u64,
}

impl Peer {
    async fn connect(addr: SocketAddr, tokens: &DeviceTokenManager, user: &str) -> Self {
        let ticket = tokens.create_bootstrap_ticket(None, Some(user)).unwrap();
        let token = tokens
            .exchange_bootstrap_ticket(&ticket, Some(format!("loop-qa-{user}")), None, None)
            .unwrap();
        let (socket, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
        let mut peer = Self {
            socket,
            next_request: 0,
        };
        let response = peer
            .rpc(
                "connect",
                json!({
                    "device_token": token.device_token, "channel_kind": "desktop"
                }),
            )
            .await;
        assert_eq!(response["result"]["authorized"], true, "{response}");
        peer
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.next_request += 1;
        let id = self.next_request;
        self.socket
            .send(Message::Text(
                json!({
                    "jsonrpc": "2.0", "id": id, "method": method, "params": params
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(frame) = self.socket.next().await {
                if let Message::Text(text) = frame.unwrap() {
                    let response: Value = serde_json::from_str(&text).unwrap();
                    if response["id"] == id {
                        return response;
                    }
                }
            }
            panic!("Gateway closed before answering {method}");
        })
        .await
        .unwrap_or_else(|_| panic!("Gateway timed out handling {method}"))
    }
}

#[tokio::test]
async fn verified_owner_controls_the_wakeup_through_the_mounted_gateway() {
    let scratch = tempfile::tempdir().unwrap();
    let database = scratch.path().join("loops.sqlite3");
    let registry = Arc::new(LoopRegistry::with_store(LoopStore::open(&database).unwrap()).unwrap());
    looping::init_global(registry);
    let sessions = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: scratch.path().join("sessions"),
            ..Default::default()
        })
        .unwrap(),
    );
    let session = SessionKey::main("main");
    sessions.get_or_create(&session).await.unwrap();
    assert!(sessions
        .backfill_attribution(&session, "alice", "personal:alice")
        .await
        .unwrap());
    let session = session.to_key_string();

    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let tasks = Arc::new(SqliteCoordTaskStore::new(
        rusqlite::Connection::open_in_memory().unwrap(),
    ));
    tasks.migrate().await.unwrap();
    looping::control::mount(
        &host,
        sessions.clone(),
        Some(TaskEvents::new(tasks.clone(), None)),
    )
    .unwrap();
    set_projection_host(host.clone());
    let security = Arc::new(SecurityStore::in_memory().unwrap());
    security
        .create_user("alice", "Alice", UserRole::Admin)
        .unwrap();
    security
        .create_user("bob", "Bob", UserRole::Member)
        .unwrap();
    install_users_store(security.clone());
    let tokens = Arc::new(DeviceTokenManager::new(security.clone()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut gateway = GatewayServer::with_config(addr, GatewayConfig::default());
    gateway.set_security_store(security);
    gateway.set_device_token_manager(tokens.clone());
    gateway.set_session_store(sessions);
    let context = Arc::new(ConnectContext {
        state_versions: Arc::new(StateVersionTracker::new()),
        transport_policy: TransportPolicy::defaults(),
    });
    gateway.handlers_mut().register("connect", move |request| {
        handle_connect(request, context.clone())
    });
    let router = gateway.build_router();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let mut owner = Peer::connect(addr, &tokens, "alice").await;
    let mut other = Peer::connect(addr, &tokens, "bob").await;
    // Verified Gateway ownership allows wakeup control but carries no initiating message.
    for selection in [
        json!({"mode":"registered", "name":"pipeline", "input":"topic"}),
        json!({"mode":"stages", "objective":"topic", "stages":[{"agent":"writer", "prompt":"write"}]}),
    ] {
        let rejected = owner
            .rpc(
                "loop.wakeup.manage",
                json!({
                    "action":"start", "session":session, "prompt":"watch",
                    "trigger":{"kind":"workflow", "selection":selection}
                }),
            )
            .await;
        assert!(
            rejected["error"]
                .to_string()
                .contains("initiating conversation turn"),
            "{rejected}"
        );
    }
    let missing = owner
        .rpc(
            "loop.wakeup.manage",
            json!({
                "action":"start", "session":session, "prompt":"watch",
                "trigger":{"kind":"workflow", "selection":{"mode":"attach", "run_id":"missing"}}
            }),
        )
        .await;
    assert!(missing.get("error").is_some(), "{missing}");
    assert!(tasks
        .list_tasks(CoordTaskFilter {
            team_id: None,
            status: None
        })
        .await
        .unwrap()
        .is_empty());
    assert!(looping::global().unwrap().get(&session).is_none());

    let created = owner
        .rpc(
            "loop.wakeup.manage",
            json!({
                "action": "start", "session": session, "prompt": "Watch the fixture",
                "trigger": {"kind": "fixed", "interval_ms": 60_000}
            }),
        )
        .await;
    assert_eq!(created["result"]["row"]["status"], "active", "{created}");
    let key = created["result"]["row"]["key"].clone();
    assert_eq!(key["session_id"], session);

    let denied = other
        .rpc(
            "loop.wakeup.manage",
            json!({
                "action": "pause", "session": session
            }),
        )
        .await;
    assert!(denied.get("error").is_some(), "{denied}");
    let other_list = other.rpc("loop.list", json!({})).await;
    assert_eq!(other_list["result"]["rows"], json!([]), "{other_list}");
    let paused = owner
        .rpc(
            "loop.wakeup.manage",
            json!({
                "action": "pause", "session": session
            }),
        )
        .await;
    assert_eq!(paused["result"]["row"]["status"], "paused", "{paused}");
    assert_eq!(paused["result"]["row"]["key"], key);
    let listed = owner.rpc("loop.list", json!({})).await;
    assert_eq!(listed["result"]["rows"][0]["key"], key, "{listed}");

    let reopened = LoopRegistry::with_store(LoopStore::open(&database).unwrap()).unwrap();
    let stored = reopened.get(&session).unwrap();
    assert!(stored.is_paused());
    assert_eq!(stored.creator_principal.as_deref(), Some("alice"));
    owner.socket.close(None).await.unwrap();
    other.socket.close(None).await.unwrap();
    server.abort();
    host.close_and_await().await;
}
