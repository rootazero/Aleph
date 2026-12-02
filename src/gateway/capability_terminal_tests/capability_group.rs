use super::*;
use crate::capability::group::{self, GroupRuntime};
use crate::gateway::events::GatewayEventFrame;
use crate::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig, MemoryState};
use crate::{Config, ConfigPatcher};
use serde_json::Value;
use std::time::Duration;

struct LegacyRegistry;

impl crate::executor::ToolRegistry for LegacyRegistry {
    fn get_tool(&self, _: &str) -> Option<&crate::tool_metadata::UnifiedTool> {
        None
    }

    fn execute_tool(
        &self,
        _: &str,
        _: Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::error::Result<Value>> + Send + '_>>
    {
        panic!("Group RPC must dispatch through the canonical registry");
    }
}

struct GroupRpc {
    service: Arc<crate::tools::scoped::ScopedToolService>,
    policy: Arc<crate::capability::policy::PolicyEngine>,
}

impl GroupRpc {
    async fn request(
        &self,
        role: &str,
        arguments: Value,
    ) -> crate::gateway::protocol::JsonRpcResponse {
        let request = terminal_rpc(
            "tools.invoke",
            json!({"tool_name": group::TOOL_NAME, "agent_id": "main", "arguments": arguments}),
        );
        crate::gateway::caller_identity::CALLER_ROLE
            .scope(
                Some(role.into()),
                crate::gateway::handlers::tools_invoke::handle_invoke_with_group(
                    request,
                    Arc::new(LegacyRegistry),
                    None,
                    self.policy.clone(),
                    Some(self.service.clone()),
                ),
            )
            .await
    }

    async fn invoke(&self, arguments: Value) -> Result<Value, String> {
        let response = self.request("operator", arguments).await;
        response
            .result
            .map(|result| result["result"].clone())
            .ok_or_else(|| format!("Group RPC: {:?}", response.error))
    }
}

#[test]
fn capability_group_controls_native_admission_and_persists_transfer() {
    run_group(None);
}

#[test]
#[ignore = "set ALEPH_TASK4A_COMPANION to a built companion"]
fn capability_group_reaps_the_terminal_generation_after_stop() {
    crate::session::in_process::install_test_session_service();
    let _journal = crate::builtin_tools::process_journal::test_gate();
    let (installation, executable) = pty::provider_install::tests::install_companion();
    crate::builtin_tools::process_journal::init_and_reconcile(installation.path().join("journal"));
    run_group(Some(executable));
}

fn run_group(companion: Option<std::path::PathBuf>) {
    // Gateway uses a larger worker stack for unoptimized scoped dispatch.
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(16 * 1024 * 1024)
        .enable_all()
        .build()
        .unwrap()
        .block_on(Box::pin(exercise_group(companion)));
}

async fn exercise_group(companion: Option<std::path::PathBuf>) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.toml");
    let mut initial = Config::default();
    initial.memory.enabled = true;
    initial.policies.terminal.enabled = true;
    initial.agents.defaults.workspace_root = Some(directory.path().join("workspace"));
    initial.capability_groups = serde_json::from_value(json!({
        "workspace": {"enabled": false, "members": ["terminal", "memory"]},
        "archive": {"enabled": true, "members": []},
    }))
    .unwrap();
    initial.save_to_file(&path).unwrap();
    let config = Arc::new(RwLock::new(initial));
    let (facade, terminal, tools, _) =
        terminal_tool_domain_with_config(BTreeMap::new(), config.clone());
    let mut server = crate::gateway::GatewayServer::new("127.0.0.1:0".parse().unwrap());
    let bus = server.event_bus().clone();
    if let Some(executable) = &companion {
        terminal
            .mount_terminal(executable.clone(), bus.clone())
            .unwrap();
    }
    server.register_terminal_handlers(terminal.clone());
    let _router = server.build_router();
    let memory = MemoryRuntime::new(
        MemoryRuntimeConfig {
            metadata_path: directory.path().join("memory.sqlite"),
            note_memory_dir: directory.path().join("notes"),
            retrieval_tuning: Default::default(),
        },
        Arc::new(OwnershipTree::new()),
    );
    let group = GroupRuntime::new(
        config.clone(),
        terminal.clone(),
        memory.clone(),
        bus.clone(),
    );
    group.observe_terminal();
    group.start_memory_at_boot().await.unwrap();
    let patcher = Arc::new(
        ConfigPatcher::new(
            config.clone(),
            path.clone(),
            crate::config::backup::ConfigBackup::new(directory.path().join("backups"), 10),
        )
        .with_terminal_capability_source(terminal.clone())
        .with_event_bus(bus.clone())
        .with_group_runtime(group.clone()),
    );
    patcher.record_mtime();
    let _registration = group::register_tool(&tools, group.clone(), patcher.clone()).unwrap();
    assert!(tools.resolve(group::TOOL_NAME).is_some());
    assert!(crate::gateway::method_authz::tool_requires_operator(
        group::TOOL_NAME
    ));

    let mut events = bus.subscribe_typed();
    crate::session::in_process::install_test_session_service();
    let policy = crate::capability::production_init::build_capability_policy(
        &Config::default(),
        Arc::new(OwnershipTree::new()),
    )
    .unwrap();
    let tool = GroupRpc {
        service: crate::gateway::handlers::tools_invoke::group_tool_ingress(
            Arc::new(tools),
            facade,
            policy.clone(),
        ),
        policy,
    };
    let denied = tool.request("member", json!({"action": "list"})).await;
    assert_eq!(
        denied.error.unwrap().code,
        crate::gateway::protocol::AUTH_REQUIRED
    );
    let listing = tool.invoke(json!({"action": "list"})).await.unwrap();
    assert_eq!(listing["groups"].as_array().unwrap().len(), 2);
    let initial_revision = revision(&tool, "workspace").await;
    let terminal_before = terminal.native_lifecycle_snapshot().unwrap();
    assert_eq!(terminal_before.state, ProviderState::Disabled);
    assert_eq!(memory.status().state, MemoryState::Off);
    patcher
        .apply(crate::config::patcher::PatchRequest {
            path: "policies.terminal.enabled".into(),
            patch: json!(true),
            health_check: false,
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(
        terminal.native_lifecycle_snapshot().unwrap(),
        terminal_before
    );
    assert!(
        server
            .handlers()
            .handle(&terminal_rpc("pty.spawn", json!({})))
            .await
            .error
            .is_some()
    );
    assert_eq!(
        terminal.native_lifecycle_snapshot().unwrap(),
        terminal_before
    );

    tool.invoke(
        json!({"action": "start", "id": "workspace", "expected_revision": initial_revision}),
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let GatewayEventFrame::CapabilityGroupChanged { id, .. } =
                events.recv().await.unwrap()
            {
                if id.to_string() == "workspace" && memory.status().state == MemoryState::Running {
                    break;
                }
            }
        }
    })
    .await
    .expect("subscribed group sees Memory start");
    wait_for_group(
        &tool,
        "workspace",
        ProviderState::Cold,
        MemoryState::Running,
    )
    .await;
    let stopped_session = if companion.is_some() {
        let spawn = terminal_rpc("pty.spawn", json!({"rows": 6, "cols": 40}));
        let response = as_terminal_owner("owner", server.handlers().handle(&spawn)).await;
        let result = response
            .result
            .unwrap_or_else(|| panic!("first Spawn: {:?}", response.error));
        let session_id = result["session_id"].as_str().unwrap().to_owned();
        let live = terminal.native_lifecycle_snapshot().unwrap();
        assert_eq!(live.state, ProviderState::Ready);
        assert!(live.generation > terminal_before.generation);
        Some((session_id, live.generation))
    } else {
        None
    };
    let started = revision(&tool, "workspace").await;
    assert!(
        tool.invoke(
            json!({"action": "stop", "id": "workspace", "expected_revision": initial_revision})
        )
        .await
        .is_err()
    );
    assert!(
        tool.invoke(json!({
            "action": "move", "member": "memory", "from": "workspace", "to": "archive",
            "from_revision": started, "to_revision": revision(&tool, "archive").await,
        }))
        .await
        .is_err()
    );

    tool.invoke(json!({"action": "stop", "id": "workspace", "expected_revision": started}))
        .await
        .unwrap();
    assert_ne!(memory.status().state, MemoryState::Running);
    assert!(
        server
            .handlers()
            .handle(&terminal_rpc("pty.spawn", json!({})))
            .await
            .error
            .is_some()
    );
    wait_for_group(
        &tool,
        "workspace",
        ProviderState::Disabled,
        MemoryState::Off,
    )
    .await;
    if let Some((session_id, generation)) = &stopped_session {
        let stopped = terminal.native_lifecycle_snapshot().unwrap();
        assert!(matches!(
            stopped.cleanup,
            Some(pty::provider::CleanupEvidence::Stopped { .. })
        ));
        assert_eq!(stopped.generation, *generation);
        let history = terminal_rpc("pty.history", json!({"session_id": session_id}));
        assert!(
            as_terminal_owner("owner", server.handlers().handle(&history))
                .await
                .error
                .is_some()
        );
    }
    tool.invoke(json!({
        "action": "move", "member": "memory", "from": "workspace", "to": "archive",
        "from_revision": revision(&tool, "workspace").await, "to_revision": revision(&tool, "archive").await,
    })).await.unwrap();
    let restored = Config::load_from_file(&path).unwrap();
    let archive = crate::config::GroupId::new("archive").unwrap();
    assert!(
        restored.capability_groups[&archive]
            .members
            .contains(&crate::config::GroupMember::Memory)
    );
    assert!(restored.effective_memory_enabled());
    assert!(!restored.effective_terminal().enabled);

    let disable = crate::gateway::handlers::memory_config::handle_update(
        terminal_rpc("memory_config.update", json!({"enabled": false})),
        patcher.clone(),
        bus.clone(),
    )
    .await;
    assert!(
        disable.result.is_some(),
        "Memory settings update: {:?}",
        disable.error
    );
    assert_ne!(memory.status().state, MemoryState::Running);
    wait_for_members(
        &tool,
        "archive",
        &[("memory", serde_json::to_value(MemoryState::Off).unwrap())],
    )
    .await;
    tool.invoke(json!({
        "action": "stop", "id": "archive", "expected_revision": revision(&tool, "archive").await,
    }))
    .await
    .unwrap();
    tool.invoke(json!({
        "action": "delete", "id": "archive", "expected_revision": revision(&tool, "archive").await,
    }))
    .await
    .unwrap();
    if let Some((_, generation)) = stopped_session {
        tool.invoke(json!({
            "action": "start", "id": "workspace", "expected_revision": revision(&tool, "workspace").await,
        }))
        .await
        .unwrap();
        wait_for_members(
            &tool,
            "workspace",
            &[(
                "terminal",
                serde_json::to_value(ProviderState::Cold).unwrap(),
            )],
        )
        .await;
        let spawn = terminal_rpc("pty.spawn", json!({"rows": 6, "cols": 40}));
        let response = as_terminal_owner("owner", server.handlers().handle(&spawn)).await;
        assert!(
            response.result.is_some(),
            "next Spawn: {:?}",
            response.error
        );
        assert!(terminal.native_lifecycle_snapshot().unwrap().generation > generation);
        tool.invoke(json!({
            "action": "stop", "id": "workspace", "expected_revision": revision(&tool, "workspace").await,
        }))
        .await
        .unwrap();
        wait_for_members(
            &tool,
            "workspace",
            &[(
                "terminal",
                serde_json::to_value(ProviderState::Disabled).unwrap(),
            )],
        )
        .await;
    }
    patcher
        .apply(crate::config::patcher::PatchRequest {
            path: "policies.terminal.enabled".into(),
            patch: json!(false),
            health_check: false,
            dry_run: false,
        })
        .await
        .unwrap();
    tool.invoke(json!({
        "action": "delete", "id": "workspace", "expected_revision": revision(&tool, "workspace").await,
    })).await.unwrap();
    assert!(
        Config::load_from_file(&path)
            .unwrap()
            .capability_groups
            .is_empty()
    );

    group.close_admission().await;
    terminal.shutdown_terminal().await.unwrap();
    memory.stop().await.unwrap();
    group.wait_closed().await;
}

async fn revision(tool: &GroupRpc, id: &str) -> Value {
    tool.invoke(json!({"action": "get", "id": id}))
        .await
        .unwrap()["group"]["revision"]
        .clone()
}

async fn wait_for_group(tool: &GroupRpc, id: &str, terminal: ProviderState, memory: MemoryState) {
    wait_for_members(
        tool,
        id,
        &[
            ("terminal", serde_json::to_value(terminal).unwrap()),
            ("memory", serde_json::to_value(memory).unwrap()),
        ],
    )
    .await;
}

async fn wait_for_members(tool: &GroupRpc, id: &str, expected: &[(&str, Value)]) {
    let mut last_snapshot = Value::Null;
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            last_snapshot = tool
                .invoke(json!({"action": "get", "id": id}))
                .await
                .unwrap();
            let members = last_snapshot["group"]["members"].as_array().unwrap();
            if expected.iter().all(|(member, state)| {
                members.iter().any(|row| {
                    row["id"] == *member
                        && &row["state"]["status"] == state
                        && row["outcome"]["status"] == "applied"
                })
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        result.is_ok(),
        "native receipts did not settle: {last_snapshot}"
    );
}
