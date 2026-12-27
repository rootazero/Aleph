#![cfg(target_os = "linux")]

use alephcore::{
    executor::BuiltinToolRegistry,
    gateway::handlers::HandlerRegistry,
    mcp::manager::{McpManagerConfig, McpPersistentConfig},
};
use serde_json::json;
use std::{collections::HashSet, fs, os::unix::fs::PermissionsExt};
use uuid::Uuid;

const MANAGE: &str = "pr.delegation.manage";

async fn launcher() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("HOME", &root);
    std::env::set_var("ALEPH_HOME", &root);
    let command = root.join("checks");
    let receiver = root.join("receiver");
    for program in [&command, &receiver] {
        fs::write(program, "#!/bin/sh\nwhile read -r line; do :; done\n").unwrap();
        fs::set_permissions(program, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let definition = McpManagerConfig::stdio("checks", "checks", command.to_str().unwrap())
        .with_auto_start(false);
    let mut config = McpPersistentConfig::default();
    config.upsert_server(definition.clone());
    config
        .save(&McpPersistentConfig::default_path())
        .await
        .unwrap();
    let path = root.join("delegation.json");
    let manifest = json!({
        "agents":{"main":Uuid::new_v4()},
        "sources":[{
            "root":root,"definition":definition,"definition_instance":config.definition_instances["checks"],
            "source_instance":Uuid::new_v4(),"source_version":1,"provider_revision":"fixture",
            "account":"A","recipient":"alice","receiver":receiver,
            "destination_instance":Uuid::new_v4(),"destination_version":1,"locations":["inbox"]
        }]
    });
    fs::write(&path, manifest.to_string()).unwrap();
    std::env::set_var("ALEPH_PR_DELEGATION_QA", path);
    temp
}

async fn discover() -> (HashSet<String>, HandlerRegistry) {
    let registry = BuiltinToolRegistry::with_config(Default::default())
        .await
        .unwrap();
    let tools = registry
        .unified_tools()
        .map(|tool| tool.name.clone())
        .collect();
    let rpc = HandlerRegistry::new();
    assert!(rpc.has_method("health"));
    (tools, rpc)
}

#[cfg(not(feature = "pr-delegation-qa"))]
#[tokio::test]
async fn default_build_closed() {
    use alephcore::{
        capability::ownership::OwnershipTree,
        gateway::mcp_provider::{McpProviderPolicy, McpProviderRuntime},
        mcp::McpManagerHandle,
        tasks::pr_delegation::bootstrap::Prepared,
    };
    let home = launcher().await;
    let config = alephcore::tasks::cron::config::CronConfig {
        db_path: home.path().join("tasks.db").display().to_string(),
        ..Default::default()
    };
    let runtime = McpProviderRuntime::new(
        home.path().join("aleph-server"),
        home.path().join("ownership"),
        McpProviderPolicy {
            enabled: true,
            provider_revision: Some("fixture".into()),
        },
    );
    let (manager, worker) =
        McpManagerHandle::new_provider(runtime, None, std::sync::Arc::new(OwnershipTree::new()))
            .await
            .unwrap();
    let prepared = Prepared::load(&config, Some(&manager)).await.unwrap();
    assert!(prepared.is_none());
    assert!(!home.path().join("tasks.db").exists());
    let (default_tools, rpc) = Prepared::with_tools(prepared.as_ref(), discover()).await;
    assert!(!default_tools.contains("pr_delegation"));
    assert!(!rpc.has_method(MANAGE));
    manager.shutdown().await.unwrap();
    worker.await.unwrap();
}

#[cfg(feature = "pr-delegation-qa")]
mod qa {
    use super::*;
    use alephcore::{
        capability::{
            ownership::OwnershipTree,
            projection_host::{set_projection_host, ProjectionHost},
        },
        gateway::{
            agent_instance::{AgentInstance, AgentInstanceConfig, AgentRegistry},
            event_bus::GatewayEventBus,
            event_emitter::EventEmitter,
            execution_adapter::ExecutionAdapter,
            execution_engine::{ExecutionError, RunRequest, RunStatus},
            handlers::{
                agent::AgentRunManager,
                auth::TransportPolicy,
                connect::{handle_connect, ConnectContext},
            },
            mcp_provider::{McpProviderPolicy, McpProviderRuntime},
            router::AgentRouter,
            security::{
                store::{install_users_store, UserRole},
                DeviceTokenManager, SecurityStore,
            },
            server::GatewayConfig,
            session_store::file_backend::{FileSessionStore, FileSessionStoreConfig},
            state_version::StateVersionTracker,
            GatewayServer,
        },
        mcp::{spawn_tool_bridge, McpManagerHandle},
        session::{
            store::{migrate_add_session_events, SqliteEventStore},
            InProcessActorSessionService,
        },
        tasks::{
            cron::config::CronConfig,
            pr_delegation::{
                bootstrap::{Bootstrap, Prepared},
                domain::DelegationError,
                store::Store,
            },
        },
        tools::registry::ToolHandlerRegistry,
    };
    use futures_util::{SinkExt, StreamExt};
    use serde_json::Value;
    use sha2::{Digest, Sha256};
    use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

    static HOME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    // Only the IPC peer is scripted. Core loads and verifies the installation and owns the catalog.
    const PROVIDER: &str = r#"#!/usr/bin/python3
import json, os, struct, sys
from pathlib import Path
root = Path(__file__).parent
if fd := os.environ.get('ALEPH_MCP_GUARDIAN_FD'):
    os.write(int(fd), struct.pack('<BI', 0, os.getpid()))
while head := sys.stdin.buffer.read(4):
    frame = json.loads(sys.stdin.buffer.read(struct.unpack('<I', head)[0]))
    req = frame['request']
    kind = req['type']
    out = dict(type=kind)
    if kind == 'hello': out['hello'] = req['hello']
    elif kind == 'connect':
        assert not req['spec']['sampling_enabled']
        binding = dict(key=req['spec']['key'], revision=1, status=dict(state='ready'))
        out['binding'] = binding
    elif kind == 'list': out['bindings'] = []
    elif kind == 'snapshot':
        schema = dict(type='object', properties=dict(repository=dict(type='string'), pr=dict(type='integer')), required=['repository','pr'])
        tool = dict(name='checks:pr_checks',description='Read PR checks',input_schema=schema,requires_confirmation=False)
        out['snapshot'] = dict(**binding,tools=[tool],resources=[],resource_templates=[],prompts=[])
    elif kind == 'call_tool':
        with (root/'reads').open('a') as f: print(json.dumps(req['arguments']),file=f)
        out['content'] = {'read':True}
    elif kind == 'cancel': out['cancelled'] = False
    else: assert kind in ('shutdown','disconnect','preflight'),kind
    body = json.dumps(dict(type='response',id=frame['id'],result=dict(Ok=out))).encode()
    sys.stdout.buffer.write(struct.pack('<I',len(body))+body)
    sys.stdout.buffer.flush()
    if kind == 'shutdown': break
"#;

    async fn manager(
        root: &Path,
        tree: Arc<OwnershipTree>,
    ) -> (McpManagerHandle, tokio::task::JoinHandle<()>) {
        let server = root.join("aleph-server");
        fs::write(&server, "fixture").unwrap();
        let install = root.join("aleph-providers/mcp/fixture");
        fs::create_dir_all(&install).unwrap();
        let exe = install.join("aleph-mcp-provider");
        fs::write(&exe, PROVIDER).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(install.join("manifest.json"),json!({
        "revision":"fixture","platform":format!("linux-{}",std::env::consts::ARCH),
        "protocol":aleph_mcp_provider_ipc::PROTOCOL_VERSION,"sha256":hex::encode(Sha256::digest(PROVIDER))
    }).to_string()).unwrap();
        let runtime = McpProviderRuntime::new(
            server,
            root.join("ownership"),
            McpProviderPolicy {
                enabled: true,
                provider_revision: Some("fixture".into()),
            },
        );
        McpManagerHandle::new_provider(runtime, None, tree)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn one_scheduler_per_database() {
        let _guard = HOME.lock().await;
        let home = launcher().await;
        let root = home.path();
        let (manager, worker) = manager(root, Arc::new(OwnershipTree::new())).await;
        let mut cron = CronConfig {
            db_path: root.join("tasks.db").display().to_string(),
            ..Default::default()
        };
        let file = root.join("delegation.json");
        let manifest = fs::read(&file).unwrap();
        std::env::remove_var("ALEPH_PR_DELEGATION_QA");
        assert!(Prepared::load(&cron, Some(&manager))
            .await
            .unwrap()
            .is_none());
        let (tools, rpc) = discover().await;
        assert!(!tools.contains("pr_delegation") && !rpc.has_method(MANAGE));
        std::env::set_var("ALEPH_PR_DELEGATION_QA", &file);
        fs::write(&file, b"{}").unwrap();
        assert!(Prepared::load(&cron, Some(&manager)).await.is_err());
        fs::write(&file, &manifest).unwrap();
        let owner = Prepared::load(&cron, Some(&manager))
            .await
            .unwrap()
            .unwrap();
        std::os::unix::fs::symlink(root.join("tasks.db"), root.join("alias.db")).unwrap();
        cron.db_path = root.join("alias.db").display().to_string();
        let second = Prepared::load(&cron, Some(&manager)).await;
        let live_owners = 1 + usize::from(matches!(&second, Ok(Some(_))));
        assert_eq!(live_owners, 1);
        assert!(matches!(second, Err(DelegationError::Conflict)));
        drop(owner);
        assert!(Prepared::load(&cron, Some(&manager))
            .await
            .unwrap()
            .is_some());
        manager.shutdown().await.unwrap();
        worker.await.unwrap();
    }

    struct NoModel;
    #[async_trait::async_trait]
    impl ExecutionAdapter for NoModel {
        async fn execute(
            &self,
            _: RunRequest,
            _: Arc<AgentInstance>,
            _: Arc<dyn EventEmitter + Send + Sync>,
        ) -> Result<(), ExecutionError> {
            panic!("unexpected model call")
        }
        async fn cancel(&self, _: &str) -> Result<(), ExecutionError> {
            Ok(())
        }
        async fn get_status(&self, _: &str) -> Option<RunStatus> {
            None
        }
        async fn active_run_count(&self) -> usize {
            0
        }
    }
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

    fn set_clock(root: &Path, time: i64) {
        let temp = root.join("clock.next");
        fs::write(&temp, time.to_string()).unwrap();
        fs::rename(temp, root.join("clock")).unwrap();
    }

    async fn tool_status(
        registry: &BuiltinToolRegistry,
        runs: &Arc<AgentRunManager>,
        key: &str,
        id: &Value,
    ) -> Value {
        use alephcore::{
            executor::ToolRegistry,
            gateway::caller_identity::{CALLER_ROLE, CALLER_USER, CALLER_VERIFIED_USER},
            routing::SessionKey,
            scope::{with_scope, ScopeAttribution},
            tools::turn_context::{TurnContext, TURN_CONTEXT},
        };
        let key = SessionKey::from_key_string(key).unwrap();
        let send = serde_json::from_value(
            json!({"message":"status", "session_key":key.to_key_string(), "expected_revision":0}),
        )
        .unwrap();
        let call = async {
            let admission = runs.admit_chat(&send, &key).await.unwrap().unwrap();
            let turn = TurnContext {
                session_key: key,
                run_id: Uuid::new_v4().to_string(),
                channel_id: String::new(),
                conversation_id: String::new(),
                caller_role: Some("member".into()),
                channel_tool_permissions: Some("[]".into()),
                unattended: false,
                plan_gate: None,
                side_question: false,
                telecom_authority: None,
            };
            admission
                .register(
                    turn.run_id.clone(),
                    TURN_CONTEXT.scope(
                        turn,
                        registry.execute_tool(
                            "pr_delegation",
                            json!({"action":"get","delegation_id":id}),
                        ),
                    ),
                )
                .await
                .unwrap()
        };
        with_scope(
            Some(ScopeAttribution::personal("alice")),
            CALLER_ROLE.scope(
                Some("member".into()),
                CALLER_USER.scope(
                    Some("alice".into()),
                    CALLER_VERIFIED_USER.scope(Some("alice".into()), call),
                ),
            ),
        )
        .await
    }

    #[tokio::test]
    async fn only_verified_owner_can_manage() {
        use std::os::unix::fs::MetadataExt;
        // The outer build jail can expose an unmapped root. Give the test
        // executable its own filesystem so the real installation check can
        // verify every ancestor, including /, without any trust exceptions.
        if fs::metadata("/").unwrap().uid() == 65534 {
            assert!(std::env::var_os("PR_TEST_PRIVATE_ROOT").is_none());
            let child = std::process::Command::new("bwrap")
                .args([
                    "--unshare-user",
                    "--unshare-net",
                    "--die-with-parent",
                    "--ro-bind",
                    "/usr",
                    "/usr",
                    "--symlink",
                    "usr/bin",
                    "/bin",
                    "--symlink",
                    "usr/lib",
                    "/lib",
                    "--symlink",
                    "usr/lib64",
                    "/lib64",
                    "--dev",
                    "/dev",
                    "--proc",
                    "/proc",
                    "--tmpfs",
                    "/tmp",
                    "--ro-bind",
                ])
                .arg(std::env::current_exe().unwrap())
                .args([
                    "/gateway-test",
                    "--chdir",
                    "/tmp",
                    "--clearenv",
                    "--setenv",
                    "HOME",
                    "/tmp",
                    "--setenv",
                    "PATH",
                    "/usr/bin:/bin",
                    "--setenv",
                    "PR_TEST_PRIVATE_ROOT",
                    "1",
                    "--setenv",
                    "RUST_MIN_STACK",
                    "33554432",
                    "--",
                    "/gateway-test",
                    "--exact",
                    "qa::only_verified_owner_can_manage",
                    "--nocapture",
                ])
                .output()
                .unwrap();
            assert!(
                child.status.success()
                    && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
                "{}\n{}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        }
        let _guard = HOME.lock().await;
        let home = launcher().await;
        let root = home.path();
        let file = root.join("delegation.json");
        let mut manifest: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        manifest["clock"] = json!(true);
        manifest["barriers"] = json!(true);
        set_clock(root, 1000000);
        fs::write(root.join("BeforeRead.hold"), "").unwrap();
        fs::write(&file, manifest.to_string()).unwrap();
        let cron = CronConfig {
            db_path: root.join("tasks.db").display().to_string(),
            ..Default::default()
        };
        let tree = Arc::new(OwnershipTree::new());
        let extensions =
            alephcore::extension::ExtensionManager::with_defaults_with_ownership_tree(tree.clone())
                .await
                .unwrap();
        assert!(alephcore::gateway::init_extension_manager(Arc::new(extensions)).is_ok());
        let registry = Arc::new(ToolHandlerRegistry::new());
        let host = ProjectionHost::mount((*registry).clone(), tree.clone());
        assert!(host.wait_until_ready().await);
        set_projection_host(host.clone());
        let (manager, worker) = manager(root, tree).await;
        let prepared = Prepared::load(&cron, Some(&manager))
            .await
            .unwrap()
            .unwrap();
        manager
            .set_sampling_callback(alephcore::mcp::sampling_bridge::serve_sampling)
            .await
            .unwrap();
        host.facade().register_mcp_source(manager.clone()).unwrap();
        let bridge = spawn_tool_bridge(manager.clone(), registry.clone(), None);
        use alephcore::executor::ToolRegistry;
        let builtin = Prepared::with_tools(
            Some(&prepared),
            BuiltinToolRegistry::with_config(Default::default()),
        )
        .await
        .unwrap();
        assert!(builtin.execute_tool("pr_delegation",json!({"action":"confirm_create","version":1,"operation_id":"forged","handle":"fake"})).await.is_err());
        let (tools, rpc) = Prepared::with_tools(Some(&prepared), discover()).await;
        assert!(tools.contains("pr_delegation"));
        assert!(!rpc.has_method(MANAGE));
        let sessions = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: root.join("sessions"),
                ..Default::default()
            })
            .unwrap(),
        );
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let service = Arc::new(InProcessActorSessionService::new(Arc::new(
            SqliteEventStore::new(conn),
        )));
        let config = Arc::new(tokio::sync::RwLock::new(alephcore::Config::default()));
        let agent = AgentInstanceConfig {
            agent_id: "main".into(),
            workspace: root.join("workspace"),
            agent_dir: root.join("main"),
            ..Default::default()
        };
        let runs = |agents| {
            Arc::new(
                AgentRunManager::new(
                    Arc::new(AgentRouter::new()),
                    Arc::new(GatewayEventBus::new()),
                    agents,
                    Arc::new(NoModel),
                )
                .with_session_store(sessions.clone()),
            )
        };
        let boot = |prepared, runs| {
            Bootstrap::new(
                prepared,
                runs,
                service.clone(),
                registry.clone(),
                host.clone(),
                config.clone(),
            )
        };
        let agents = Arc::new(AgentRegistry::new());
        agents
            .register_config(agent.clone(), sessions.clone())
            .await;
        let run_manager = runs(agents.clone());
        let db = rusqlite::Connection::open(&cron.db_path).unwrap();
        db.execute_batch("CREATE TRIGGER fail_recover BEFORE INSERT ON pr_delegation_clock BEGIN SELECT RAISE(ABORT,'recover'); END;").unwrap();
        let failure = boot(prepared, run_manager.clone()).start().await.err();
        assert!(
            matches!(failure, Some(DelegationError::Storage(_))),
            "recovery did not reach injected failure: {failure:?}, {:?}, {:?}",
            manager.get_status("checks").await,
            manager.start_server("checks").await
        );
        db.execute_batch("DROP TRIGGER fail_recover").unwrap();
        let prepare = || async {
            Prepared::load(&cron, Some(&manager))
                .await
                .unwrap()
                .unwrap()
        };
        let running = boot(prepare().await, run_manager.clone())
            .start()
            .await
            .unwrap();
        assert!(matches!(
            Prepared::load(&cron, Some(&manager)).await,
            Err(DelegationError::Conflict)
        ));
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
        let chat_runs = run_manager.clone();
        let chat_sessions = sessions.clone();
        gateway
            .handlers_mut()
            .register("session.create", move |request| {
                alephcore::gateway::handlers::session::handle_create_db(
                    request,
                    chat_sessions.clone(),
                    Some(chat_runs.clone()),
                )
            });
        gateway.handlers_mut().register_pr_delegation(&running);
        assert!(gateway.handlers_mut().has_method(MANAGE));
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
        let mut other = Peer::connect(addr, &tokens, "alice").await;
        let (socket, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
        let mut local = Peer {
            socket,
            next_request: 0,
        };
        local
            .rpc("connect", json!({"channel_kind":"desktop"}))
            .await;
        let list = json!({"version":1,"action":"list"});
        let denied = local.rpc(MANAGE, list.clone()).await;
        assert_eq!(denied["result"]["reason"], "forbidden", "{denied}");
        let own = owner.rpc(MANAGE, list.clone()).await;
        assert_eq!(own["result"]["result"], "list", "{own}");
        let created_chat = owner
            .rpc(
                "session.create",
                json!({"independent_chat":true,"idempotency_key":"new-chat"}),
            )
            .await;
        let key = created_chat["result"]["session_key"]
            .as_str()
            .unwrap_or_else(|| panic!("{created_chat}"));
        let preview = json!({"version":1,"action":"preview_create","operation_id":"one","draft":{
        "session":key,"source":"checks","account":"A","repository":"example/app","pr":412,"step":"unit-test","destination":"inbox","deadline":1720000,"read_limit":3}});
        let p = owner.rpc(MANAGE, preview.clone()).await;
        assert_eq!(p["result"]["result"], "preview", "{p}");
        let confirm = json!({"version":1,"action":"confirm_create","operation_id":"one","handle":p["result"]["handle"]});
        let rejected = other.rpc(MANAGE, confirm.clone()).await;
        assert_eq!(rejected["result"]["result"], "error", "{rejected}");
        let created = owner.rpc(MANAGE, confirm).await;
        assert_eq!(created["result"]["result"], "detail", "{created}");
        let id = created["result"]["view"]["delegation_id"].clone();
        let status = tool_status(&builtin, &run_manager, key, &id).await;
        assert_eq!(status["result"], "detail", "{status}");
        assert!(status["view"]["details"].is_null());
        let get = json!({"action":"get","version":1,"delegation_id":id});
        tokio::time::timeout(Duration::from_secs(5), async {
            while !root.join("BeforeRead.reached").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
        })
        .await
        .unwrap();
        set_clock(root, 1000050);
        let view = owner.rpc(MANAGE, get.clone()).await;
        assert_eq!(view["result"]["view"]["as_of"], 1000050, "{view}");
        assert_eq!(view["result"]["view"]["details"]["attempts"], json!([]));
        running.shutdown().await.unwrap();
        manifest["rollback"] = json!(true);
        fs::write(&file, manifest.to_string()).unwrap();
        fs::remove_file(root.join("BeforeRead.hold")).unwrap();
        let fresh = Arc::new(AgentRegistry::new());
        fresh.register_config(agent.clone(), sessions.clone()).await;
        let after_restart = runs(fresh.clone());
        let rollback = boot(prepare().await, after_restart.clone())
            .start()
            .await
            .unwrap();
        let paused = owner.rpc(MANAGE, get.clone()).await;
        let v = &paused["result"]["view"];
        assert_eq!(v["phase"], "paused", "{paused}");
        assert!(v["details"].is_object(), "{paused}");
        assert_eq!(v["available_actions"], json!(["revoke"]));
        assert!(Store::from_config(&cron)
            .unwrap()
            .due(1719999, 10)
            .unwrap()
            .is_empty());
        assert_eq!(
            owner.rpc(MANAGE, preview.clone()).await["result"]["result"],
            "error"
        );
        let reads = root.join("aleph-providers/mcp/fixture/reads");
        assert!(!reads.exists());
        // The same agent-independent MCP surface must still traverse canonical
        // admission and its operation journal while delegation is paused.
        use alephcore::gateway::mcp_face::{McpCaller, McpClient, McpFace, McpFaceConfig};
        alephcore::session::service::set_global_session_service(service.clone());
        let face = McpFace::new_with_canonical_source(
            &McpFaceConfig {
                enabled: true,
                expose: vec!["checks__pr_checks".to_string()],
            },
            Arc::new(
                BuiltinToolRegistry::with_config(Default::default())
                    .await
                    .unwrap(),
            ),
            vec![],
            Some(config.clone()),
            None,
            Arc::new(|| Box::pin(async { true })),
            registry.clone(),
            host.clone(),
            host.facade().policy(),
        )
        .with_mcp_manager(manager.clone());
        let caller = McpCaller {
            role: "member",
            user: Some("alice".into()),
            is_local: true,
            device_id: Some("qa".into()),
        };
        let session = face.sessions().create(
            &caller,
            McpClient {
                client_name: "qa".into(),
                client_version: "1".into(),
            },
            "2025-06-18",
        );
        assert!(face.sessions().mark_initialized(&session.id));
        let session = face.sessions().touch(&caller, &session.id).unwrap();
        let manual_read = || {
            face.call_tool(
                &caller,
                &session,
                "checks__pr_checks",
                json!({"repository":"example/app","pr":412}),
                Default::default(),
            )
        };
        let denied = manual_read().await.unwrap();
        assert_eq!(denied.is_error, Some(true), "{denied:?}");
        assert!(!reads.exists());
        // The fixture operator grants only this tool. The member still uses
        // normal canonical dispatch and has no delegation authority here.
        config
            .write()
            .await
            .policies
            .tool_permissions
            .overrides
            .insert(
                "checks__pr_checks".to_owned(),
                alephcore::extension::PermissionAction::Allow,
            );
        let manual = manual_read().await.unwrap();
        assert_ne!(manual.is_error, Some(true), "{manual:?}");
        rollback.shutdown().await.unwrap();
        manifest["rollback"] = json!(false);
        fs::write(&file, manifest.to_string()).unwrap();
        let active = boot(prepare().await, after_restart.clone())
            .start()
            .await
            .unwrap();
        let still = owner.rpc(MANAGE, get.clone()).await;
        assert_eq!(still["result"]["view"]["phase"], "paused");
        assert!(still["result"]["view"]["details"].is_object());
        // Interrupt retirement with an active delegation held before its first admission.
        fs::remove_file(root.join("BeforeRead.reached")).unwrap();
        fs::write(root.join("BeforeRead.hold"), "").unwrap();
        let mut pending = preview.clone();
        pending["operation_id"] = json!("pending");
        let p = owner.rpc(MANAGE, pending).await;
        let created = owner.rpc(MANAGE, json!({"version":1,"action":"confirm_create","operation_id":"pending","handle":p["result"]["handle"]})).await;
        let pending_id = created["result"]["view"]["delegation_id"].as_str().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while fs::read_to_string(root.join("BeforeRead.reached"))
                .as_deref()
                .ok()
                != Some(pending_id)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        db.execute_batch(
            "CREATE TRIGGER fail_retirement BEFORE UPDATE ON pr_registrations
            WHEN OLD.role='agent' AND OLD.slot='main' AND NEW.retired=1
            BEGIN SELECT RAISE(ABORT,'retirement'); END;",
        )
        .unwrap();
        assert!(
            fresh.remove("main").await.is_some(),
            "retirement failure left the old agent registered"
        );
        assert!(!fresh.contains("main").await);
        fresh.register_config(agent.clone(), sessions.clone()).await;
        let status = tool_status(&builtin, &after_restart, key, &id).await;
        assert_eq!(status["reason"], "forbidden", "{status}");
        assert!(owner.rpc(MANAGE, get.clone()).await["result"]["view"]["details"].is_null());
        assert_eq!(
            owner.rpc(MANAGE, preview.clone()).await["result"]["reason"],
            "unavailable"
        );
        let resume = json!({"version":1,"action":"preview_resume","operation_id":"retry",
            "delegation_id":id,"control_version":v["control_version"]});
        let denied = owner.rpc(MANAGE, resume.clone()).await;
        assert_eq!(denied["result"]["reason"], "unavailable", "{denied}");
        let active_registration = || {
            db.query_row(
                "SELECT count(*) FROM pr_registrations WHERE role='agent' AND slot='main' AND retired=0",
                [],
                |row| row.get::<_, i64>(0),
            ).unwrap()
        };
        assert_eq!(active_registration(), 1);
        fs::remove_file(root.join("BeforeRead.hold")).unwrap();
        assert!(matches!(
            active.shutdown().await,
            Err(DelegationError::Storage(_))
        ));
        assert_eq!(active_registration(), 1);
        let journal = root.join("tasks.db.pr-delegation.lock");
        assert_eq!(fs::metadata(&journal).unwrap().len(), 16);
        // Keep the fault active through a cold registry reload. No identity may be
        // restored from SQLite before the durable retirement has been consumed.
        let blocked = Arc::new(AgentRegistry::new());
        blocked
            .register_config(agent.clone(), sessions.clone())
            .await;
        let blocked_runs = runs(blocked.clone());
        let failed = boot(prepare().await, blocked_runs.clone())
            .start()
            .await
            .unwrap();
        let status = tool_status(&builtin, &blocked_runs, key, &id).await;
        assert_eq!(status["reason"], "forbidden", "{status}");
        let denied = owner.rpc(MANAGE, preview.clone()).await;
        assert_eq!(denied["result"]["reason"], "unavailable", "{denied}");
        let blocked_view = owner.rpc(MANAGE, get.clone()).await;
        assert!(blocked_view["result"]["view"]["details"].is_null());
        assert_eq!(
            blocked_view["result"]["view"]["available_actions"],
            json!(["revoke"])
        );
        // Replacing a live config must also complete while retirement is blocked.
        let mut changed = agent.clone();
        changed.workspace = root.join("replacement");
        blocked
            .register_config(changed.clone(), sessions.clone())
            .await;
        assert_eq!(
            blocked.get_config("main").await.unwrap().workspace,
            changed.workspace
        );
        assert!(matches!(
            failed.shutdown().await,
            Err(DelegationError::Storage(_))
        ));
        assert_eq!(active_registration(), 1);
        assert_eq!(fs::metadata(&journal).unwrap().len(), 32);
        db.execute_batch("DROP TRIGGER fail_retirement").unwrap();
        let replacement = Arc::new(AgentRegistry::new());
        replacement.register_config(agent, sessions.clone()).await;
        let replacement_runs = runs(replacement);
        let restricted = boot(prepare().await, replacement_runs.clone())
            .start()
            .await
            .unwrap();
        assert_eq!(active_registration(), 0);
        assert_eq!(fs::metadata(&journal).unwrap().len(), 0);
        let denied = owner.rpc(MANAGE, resume).await;
        assert_eq!(denied["result"]["reason"], "forbidden", "{denied}");
        let check = json!({"action":"get","version":1,"delegation_id":pending_id});
        let suspended = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let response = owner.rpc(MANAGE, check.clone()).await;
                if response["result"]["view"]["phase"] == "paused" {
                    break response;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let pending_view = &suspended["result"]["view"];
        assert!(pending_view["details"].is_null(), "{suspended}");
        assert_eq!(pending_view["available_actions"], json!(["revoke"]));
        let cancelled = owner.rpc(MANAGE,json!({"version":1,"action":"revoke","operation_id":"stop-pending","delegation_id":pending_id,"control_version":pending_view["control_version"]})).await;
        assert_eq!(
            cancelled["result"]["view"]["phase"], "revoked",
            "{cancelled}"
        );
        let status = tool_status(&builtin, &replacement_runs, key, &id).await;
        assert_eq!(status["reason"], "forbidden", "{status}");
        db.execute_batch("CREATE TRIGGER fail_worker BEFORE INSERT ON pr_delegation_clock BEGIN SELECT RAISE(ABORT,'worker'); END;").unwrap();
        set_clock(root, 1000100);
        let mut next = preview.clone();
        next["operation_id"] = json!("after-failure");
        tokio::time::timeout(Duration::from_secs(5), async {
            while owner.rpc(MANAGE, next.clone()).await["result"]["reason"] != "unavailable" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        db.execute_batch("DROP TRIGGER fail_worker").unwrap();
        assert!(matches!(
            Prepared::load(&cron, Some(&manager)).await,
            Err(DelegationError::Conflict)
        ));
        let after = owner.rpc(MANAGE, get).await;
        assert!(after["result"]["view"]["details"].is_null(), "{after}");
        assert_eq!(
            after["result"]["view"]["available_actions"],
            json!(["revoke"])
        );
        let revoked=owner.rpc(MANAGE,json!({"version":1,"action":"revoke","operation_id":"stop","delegation_id":id,"control_version":v["control_version"]})).await;
        assert_eq!(revoked["result"]["view"]["phase"], "revoked", "{revoked}");
        assert_eq!(fs::read_to_string(&reads).unwrap().lines().count(), 1);
        assert!(matches!(
            restricted.shutdown().await,
            Err(DelegationError::Storage(_))
        ));
        drop(prepare().await);
        owner.socket.close(None).await.unwrap();
        other.socket.close(None).await.unwrap();
        local.socket.close(None).await.unwrap();
        server.abort();
        let _ = server.await;
        manager.shutdown().await.unwrap();
        worker.await.unwrap();
        bridge.abort();
        let _ = bridge.await;
        host.close_and_await().await;
    }
}
