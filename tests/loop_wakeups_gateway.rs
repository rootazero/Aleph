//! Exercise the mounted wakeup provider through verified Gateway connections and SQLite.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use alephcore::{
    builtin_tools::{task_manage::TaskCreateTool, LoopTool},
    capability::{
        ownership::OwnershipTree,
        projection_host::{set_projection_host, ProjectionHost},
    },
    gateway::{
        agent_instance::{AgentInstance, AgentInstanceConfig, AgentRegistry},
        caller_identity::{CALLER_ROLE, CALLER_USER, CALLER_VERIFIED_USER},
        event_bus::GatewayEventBus,
        event_emitter::EventEmitter,
        execution_adapter::ExecutionAdapter,
        execution_engine::{ExecutionError, RunRequest, RunStatus, CHANNEL_TOOL_PERMISSIONS_KEY},
        handlers::{
            agent::AgentRunManager,
            auth::TransportPolicy,
            connect::{handle_connect, ConnectContext},
        },
        router::AgentRouter,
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
    scope::{with_scope, ScopeAttribution},
    session::{
        store::{migrate_add_session_events, SqliteEventStore},
        InProcessActorSessionService,
    },
    tasks::coordination::{
        store::SqliteCoordTaskStore, CoordTaskFilter, CoordTaskStatus, CoordTaskStore,
        CoordTaskUpdate,
    },
    tools::{
        registry::ToolHandlerRegistry,
        turn_context::{TurnContext, TURN_CONTEXT},
        AlephTool,
    },
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};
use tokio_util::sync::CancellationToken;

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
    gateway.set_session_store(sessions.clone());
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
    // Gateway ownership permits wakeup control, but does not establish session origin.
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
                .contains("A new workflow requires the originating session and its initiating conversation turn"),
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
    assert!(serde_json::to_value(&stored)
        .unwrap()
        .get("agent_binding")
        .is_none());
    assert_eq!(stored.creator_principal.as_deref(), Some("alice"));
    with_scope(
        Some(ScopeAttribution::personal("alice")),
        CALLER_ROLE.scope(
            Some("member".into()),
            CALLER_USER.scope(
                Some("alice".into()),
                CALLER_VERIFIED_USER.scope(
                    Some("alice".into()),
                    desktop_wakeups(&mut owner, sessions, &database, tasks),
                ),
            ),
        ),
    )
    .await;
    owner.socket.close(None).await.unwrap();
    other.socket.close(None).await.unwrap();
    server.abort();
    host.close_and_await().await;
}

struct Deliveries {
    sent: tokio::sync::mpsc::UnboundedSender<(RunRequest, String, bool)>,
    blocked: Option<SessionKey>,
    cancelled: CancellationToken,
}

#[async_trait::async_trait]
impl ExecutionAdapter for Deliveries {
    async fn execute(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        _: Arc<dyn EventEmitter + Send + Sync>,
    ) -> Result<(), ExecutionError> {
        let blocked = self.blocked.as_ref() == Some(&request.session_key);
        self.sent
            .send((request, agent.id().to_owned(), false))
            .unwrap();
        if blocked {
            self.cancelled.cancelled().await;
        }
        Err(ExecutionError::Cancelled)
    }

    async fn launch_loop_batch_item(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        _: &str,
        _: Value,
        _: CancellationToken,
    ) -> Result<(), ExecutionError> {
        self.sent
            .send((request, agent.id().to_owned(), true))
            .unwrap();
        // Simulate a binding change at the final registration check.
        Err(ExecutionError::Cancelled)
    }

    async fn cancel(&self, _: &str) -> Result<(), ExecutionError> {
        self.cancelled.cancel();
        Ok(())
    }
    async fn get_status(&self, _: &str) -> Option<RunStatus> {
        None
    }
    async fn active_run_count(&self) -> usize {
        0
    }
}

async fn wait_for_pause(registry: &LoopRegistry, session: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !registry.get(session).unwrap().is_paused() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

async fn desktop_wakeups(
    owner: &mut Peer,
    sessions: Arc<dyn SessionStore>,
    database: &std::path::Path,
    tasks: Arc<SqliteCoordTaskStore>,
) {
    let agents = Arc::new(AgentRegistry::new());
    for id in ["main", "second"] {
        agents
            .register_config(
                AgentInstanceConfig {
                    agent_id: id.into(),
                    workspace: database.with_extension(id),
                    agent_dir: database.with_extension(format!("agent-{id}")),
                    ..Default::default()
                },
                sessions.clone(),
            )
            .await;
    }
    let (send, mut received) = tokio::sync::mpsc::unbounded_channel();
    let deliveries = |blocked| {
        Arc::new(Deliveries {
            sent: send.clone(),
            blocked,
            cancelled: CancellationToken::new(),
        })
    };
    let bus = Arc::new(GatewayEventBus::new());
    let runs = Arc::new(
        AgentRunManager::new(
            Arc::new(AgentRouter::new()),
            bus.clone(),
            agents.clone(),
            deliveries(None),
        )
        .with_session_store(sessions.clone()),
    );
    let mut keys = Vec::new();
    let mut task_id = None;
    for (index, batch) in [false, true, true, false].into_iter().enumerate() {
        let create =
            serde_json::from_value(json!({"message":"start", "independent_chat":true})).unwrap();
        let mut admission = runs
            .admit_chat(&create, &SessionKey::main("main"))
            .await
            .unwrap()
            .unwrap();
        let key = admission.session().clone();
        let request = alephcore::gateway::handlers::agent::build_run_request(
            format!("first-wakeup-{index}"),
            &key,
            create.agent,
            None,
            Some(&sessions),
            admission.agent().config(),
        )
        .await
        .unwrap();
        admission.publish_first_send(&request, &bus).await.unwrap();
        drop(admission);
        let switch = |agent: &str, revision: u64| aleph_protocol::chat_handoff::SwitchAgent {
            session_key: key.to_key_string(),
            agent_id: agent.to_owned(),
            expected_revision: revision,
            request_id: format!("switch-{index}-{revision}"),
        };
        sessions
            .switch_chat_agent(&switch("second", 0))
            .await
            .unwrap();
        let unsigned = owner
            .rpc(
                "loop.wakeup.manage",
                json!({
                    "action":"start", "session":key.to_key_string(), "prompt":"no initiating turn"
                }),
            )
            .await;
        assert!(unsigned.get("error").is_some(), "{unsigned}");
        let forged = owner
            .rpc(
                "loop.wakeup.manage",
                json!({
                    "action":"start", "session":key.to_key_string(), "prompt":"forged",
                    "agent_binding":{"agent_id":"second", "revision":1}
                }),
            )
            .await;
        assert!(forged.get("error").is_some(), "{forged}");
        let send = serde_json::from_value(
            json!({"message":"watch", "session_key":key.to_key_string(), "expected_revision":1}),
        )
        .unwrap();
        let admission = runs.admit_chat(&send, &key).await.unwrap().unwrap();
        let mut execution = key.clone();
        let SessionKey::Main { agent_id, .. } = &mut execution else {
            unreachable!()
        };
        *agent_id = "second".into();
        let turn = TurnContext {
            session_key: execution,
            run_id: format!("creator-{index}"),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: Some("member".into()),
            channel_tool_permissions: Some("[]".into()),
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        let tool = LoopTool::new(looping::global().unwrap());
        let result = admission
            .register(
                turn.run_id.clone(),
                TURN_CONTEXT.scope(turn, async {
                    let trigger = if batch {
                        json!({"kind":"batch","items":[{"task":"check"}]})
                    } else if index == 3 {
                        let task = TaskCreateTool::new(tasks.clone(), None)
                            .call(
                                serde_json::from_value(json!({"subject":"Observe settlement"}))
                                    .unwrap(),
                            )
                            .await
                            .unwrap();
                        task_id = Some(task.task_id.clone());
                        json!({"kind":"event","source":"task_settlement","id":task.task_id})
                    } else {
                        json!({"kind":"fixed","interval_ms":1000})
                    };
                    let start = serde_json::from_value(
                        json!({"action":"start","prompt":"watch", "trigger":trigger}),
                    )
                    .unwrap();
                    tool.run(start).await
                }),
            )
            .await
            .unwrap();
        assert!(result.success, "{}", result.message);
        if index == 2 {
            sessions
                .switch_chat_agent(&switch("main", 1))
                .await
                .unwrap();
            sessions
                .switch_chat_agent(&switch("second", 2))
                .await
                .unwrap();
        }
        keys.push(key);
    }
    let start_runtime = |blocked| {
        let reopened =
            Arc::new(LoopRegistry::with_store(LoopStore::open(database).unwrap()).unwrap());
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let runtime = looping::runtime::WakeupRuntime::new(
            reopened.clone(),
            agents.clone(),
            deliveries(blocked),
            sessions.clone(),
            Arc::new(InProcessActorSessionService::new(Arc::new(
                SqliteEventStore::new(conn),
            ))),
            bus.clone(),
            Some(TaskEvents::new(tasks.clone(), None)),
            Arc::default(),
        );
        let stop = CancellationToken::new();
        let worker = tokio::spawn(runtime.run(stop.clone()));
        (reopened, stop, worker)
    };
    let (reopened, stop, worker) = start_runtime(Some(keys[3].clone()));
    let task_id = task_id.unwrap();
    tasks
        .update_task(
            &task_id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut seen = [false; 4];
    let mut pending_run = None;
    for _ in 0..3 {
        let (request, agent, batch) = tokio::time::timeout(Duration::from_secs(8), received.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(agent, "second");
        let index = keys
            .iter()
            .position(|key| key == &request.session_key)
            .unwrap();
        assert_eq!(batch, index == 1);
        if index == 3 {
            assert!(request.input.contains(&task_id));
            pending_run = Some(request.run_id.clone());
        }
        assert_eq!(request.metadata[CHANNEL_TOOL_PERMISSIONS_KEY], "[]");
        assert_eq!(request.metadata["caller_role"], "member");
        assert!(!request.run_id.starts_with("creator-"));
        seen[index] = true;
    }
    wait_for_pause(&reopened, &keys[0].to_key_string()).await;
    stop.cancel();
    worker.await.unwrap();
    assert_eq!(seen, [true, true, false, true]);
    for key in &keys[..3] {
        let paused = reopened.get(&key.to_key_string()).unwrap();
        assert!(paused.is_paused());
        assert!(paused.stop_reason.is_some());
        assert_eq!(paused.iterations_used, 0);
        if key == &keys[0] {
            let stored = serde_json::to_value(&paused).unwrap();
            assert!(
                stored["wakeup"].is_object(),
                "registration refusal must keep the input"
            );
        }
    }
    let session = keys[3].to_key_string();
    let pending = reopened.get(&session).unwrap();
    assert!(pending.is_active());
    assert_eq!(pending.iterations_used, 0);
    drop(reopened);
    let (reopened, stop, worker) = start_runtime(None);
    let (retry, agent, batch) = tokio::time::timeout(Duration::from_secs(8), received.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retry.session_key, keys[3]);
    assert_eq!(retry.run_id, pending_run.unwrap());
    assert!(retry.input.contains(&task_id));
    assert_eq!(agent, "second");
    assert!(!batch);
    wait_for_pause(&reopened, &session).await;
    stop.cancel();
    worker.await.unwrap();
    assert!(received.try_recv().is_err());
}
