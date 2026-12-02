//! Registered terminal Gateway and Tool behavior at the Core/provider boundary.

use crate::approval::{with_call_identity, CallIdentity};
use crate::capability::ownership::OwnershipTree;
use crate::capability::policy::PolicyEngine;
use crate::capability::provider::ProviderState;
use crate::capability::special::CapabilityHandlerRegistry;
use crate::capability::tool_adapters::{
    register_canonical_adapters_with_tools_and_source, TerminalCapabilitySource,
};
use crate::capability::zahir_facade::ZahirFacade;
use crate::config::types::policies::capability_constraints::{
    CapabilityConstraintRule, CapabilityConstraintsConfig,
};
use crate::gateway::protocol::JsonRpcRequest;
use crate::gateway::pty;
use crate::sandbox::exec_approval::gate::{ApprovalOutcome, ApprovalRequester, ApprovalResponse};
use crate::sync_primitives::Arc;
use crate::tools::adapters::McpRegistryTool;
use crate::tools::registry::ToolHandlerRegistry;
use crate::tools::runtime::LoopToolRegistry;
use crate::tools::scoped::ScopedToolService;
use crate::tools::service::{ToolError, ToolService};
use aleph_protocol::capability::{PtyOperation, PtySpawnParams, PtyToolParams};
use serde_json::json;
use std::collections::BTreeMap;
use tokio::sync::RwLock;

#[test]
fn terminal_schema_never_claims_three_stream_output() {
    let operations = [
        PtyToolParams::Input {
            session_id: "s".into(),
            data: "x".into(),
            base64: false,
        },
        PtyToolParams::Attach {
            session_id: "s".into(),
        },
        PtyToolParams::Resize {
            session_id: "s".into(),
            rows: 24,
            cols: 80,
        },
        PtyToolParams::Close {
            session_id: "s".into(),
        },
    ];
    let encoded = operations
        .iter()
        .map(|operation| serde_json::to_value(operation).expect("terminal operation schema"))
        .collect::<Vec<_>>();
    assert!(encoded.iter().all(|value| {
        let operation = value["operation"].as_str().expect("tagged operation");
        matches!(operation, "input" | "attach" | "resize" | "close")
    }));
    assert!(encoded.iter().all(|value| {
        !value.to_string().contains("read_stdin")
            && !value.to_string().contains("write_stdout")
            && !value.to_string().contains("write_stderr")
    }));
}

#[test]
fn shared_spawn_params_preserve_existing_rpc_defaults() {
    let params: PtySpawnParams = serde_json::from_value(json!({})).expect("default spawn params");
    assert_eq!(params.command, None);
    assert!(params.args.is_empty());
    assert!(params.env.is_empty());
    assert_eq!(params.rows, 0);
    assert_eq!(params.cols, 0);
}

#[test]
fn canonical_terminal_operation_is_not_a_three_stream_adapter() {
    let operation = PtyOperation::Attach;
    let encoded = serde_json::to_value(operation).expect("attach wire");
    assert_eq!(encoded, json!({"operation": "attach"}));
}

mod capability_group;

struct AlwaysApprove;

#[async_trait::async_trait]
impl ApprovalRequester for AlwaysApprove {
    async fn request_approval(
        &self,
        _action: &crate::sandbox::exec_approval::action::ApprovalAction,
    ) -> ApprovalResponse {
        ApprovalOutcome::Approved.into()
    }
}

pub(super) fn terminal_tool_domain_with_config(
    constraints: CapabilityConstraintsConfig,
    config: Arc<RwLock<crate::Config>>,
) -> (
    Arc<ZahirFacade>,
    Arc<TerminalCapabilitySource>,
    ToolHandlerRegistry,
    CapabilityHandlerRegistry,
) {
    let specials = CapabilityHandlerRegistry::new();
    let tools = ToolHandlerRegistry::new();
    let tree = Arc::new(OwnershipTree::new());
    let policy = Arc::new(
        PolicyEngine::with_shared_tree(tree.clone(), constraints).expect("valid test policy"),
    );
    let facade = ZahirFacade::new_with_specials_and_policy(
        tools.clone(),
        tree,
        specials.clone(),
        policy.clone(),
    );
    let source = Arc::new(TerminalCapabilitySource::new(
        specials.clone(),
        policy,
        Arc::downgrade(&facade),
        config,
    ));
    facade
        .bind_terminal_source(Arc::downgrade(&source))
        .expect("bind test terminal source");
    source.bind_handler().expect("bind test handler");
    register_canonical_adapters_with_tools_and_source(&specials, Some(&tools), Some(&source))
        .expect("canonical terminal registrations");
    facade.reconcile_registry_bindings();
    (facade, source, tools, specials)
}

fn canonical_tool_service(
    facade: Arc<ZahirFacade>,
    registry: ToolHandlerRegistry,
) -> ScopedToolService {
    let registry = Arc::new(registry);
    let mut inner = LoopToolRegistry::new();
    inner.bind_canonical_registry(Arc::clone(&registry), Arc::new(|_| true));
    assert!(inner.bind_canonical_facade(facade));
    for entry in registry.entries_snapshot().values() {
        inner.register(Box::new(McpRegistryTool::from_registry_entry(
            Arc::clone(&entry.handler),
            &entry.descriptor,
        )));
    }
    ScopedToolService::new(Arc::new(inner), std::collections::BTreeSet::new())
        .with_confirmation(Arc::new(AlwaysApprove))
}

fn parse_tool_value(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(value) => {
            serde_json::from_str(value).unwrap_or_else(|_| value.clone().into())
        }
        other => other.clone(),
    }
}

async fn execute_terminal_tool(
    service: &ScopedToolService,
    call_id: &str,
    input: serde_json::Value,
) -> Result<crate::tools::service::ToolOutput, ToolError> {
    with_call_identity(
        Some(CallIdentity {
            turn_id: crate::session::events::TurnId::nil(),
            call_id: call_id.to_owned(),
        }),
        service.execute_with_cancel(
            "terminal_capability",
            input,
            tokio_util::sync::CancellationToken::new(),
        ),
    )
    .await
}

fn terminal_rpc(method: &str, params: serde_json::Value) -> JsonRpcRequest {
    JsonRpcRequest::new(method, Some(params), Some(json!(1)))
}

#[tokio::test]
#[ignore = "set ALEPH_TASK4A_COMPANION to a built companion"]
async fn terminal_mixed_first_spawns_share_one_provider() {
    crate::session::in_process::install_test_session_service();
    let _journal = crate::builtin_tools::process_journal::test_gate();
    let (installed, executable) = pty::provider_install::tests::install_companion();
    crate::builtin_tools::process_journal::init_and_reconcile(installed.path().join("journal"));
    let mut initial = crate::Config::default();
    initial.policies.terminal.enabled = true;
    initial.agents.defaults.workspace_root = Some(installed.path().join("workspace"));
    let (facade, source, tools, _) =
        terminal_tool_domain_with_config(BTreeMap::new(), Arc::new(RwLock::new(initial)));
    let mut server = crate::gateway::GatewayServer::new("127.0.0.1:0".parse().unwrap());
    source
        .mount_terminal(executable, server.event_bus().clone())
        .unwrap();
    server.register_terminal_handlers(source.clone());
    let _router = server.build_router();
    let service = canonical_tool_service(facade, tools);
    let (provider, before) = source.native_provider_generation().unwrap();

    let tool_request = json!({"operation": "spawn", "params": {}});
    let rpc_request = terminal_rpc("pty.spawn", json!({}));
    let (tool, rpc) = tokio::join!(
        execute_terminal_tool(&service, "mixed-terminal-first-spawn", tool_request),
        server.handlers().handle(&rpc_request),
    );
    let tool = parse_tool_value(&tool.expect("registered Tool spawn").value);
    let rpc = rpc
        .result
        .unwrap_or_else(|| panic!("registered Gateway spawn: {:?}", rpc.error));
    assert_ne!(rpc["session_id"], tool["session_id"]);
    let (actual, generation) = source.native_provider_generation().unwrap();
    assert!(provider.same_instance(&actual));
    assert_eq!(before + 1, generation);

    let listing = server
        .handlers()
        .handle(&terminal_rpc("pty.list", json!({})))
        .await;
    let listing = listing.result.unwrap();
    let ids = listing["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["session_id"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        ids,
        std::collections::BTreeSet::from([
            tool["session_id"].as_str().unwrap(),
            rpc["session_id"].as_str().unwrap()
        ])
    );
    source.shutdown_terminal().await.unwrap();
}

#[tokio::test]
async fn terminal_registered_denial_and_unknown_ids_leave_cold_generation_unchanged() {
    let mut constraints = CapabilityConstraintsConfig::new();
    constraints.insert(
        "aleph/tools/terminal_capability".into(),
        CapabilityConstraintRule {
            required_conditions: BTreeMap::from([("provider_ready".into(), true)]),
            ..Default::default()
        },
    );
    let mut config = crate::Config::default();
    config.policies.terminal.enabled = true;
    let (facade, source, tools, _) =
        terminal_tool_domain_with_config(constraints, Arc::new(RwLock::new(config)));
    let mut server = crate::gateway::GatewayServer::new("127.0.0.1:0".parse().unwrap());
    server.register_terminal_handlers(source.clone());
    let _router = server.build_router();
    let cold = source.native_lifecycle_snapshot().unwrap();
    assert_eq!(cold.state, ProviderState::Cold);
    let service = canonical_tool_service(facade, tools);
    assert!(execute_terminal_tool(
        &service,
        "denied-terminal",
        json!({"operation": "spawn", "params": {}})
    )
    .await
    .is_err());
    assert!(server
        .handlers()
        .handle(&terminal_rpc("pty.spawn", json!({})))
        .await
        .error
        .is_some());
    for method in [
        "pty.attach",
        "pty.history",
        "pty.input",
        "pty.resize",
        "pty.close",
    ] {
        let params = match method {
            "pty.input" => json!({"session_id": "unknown", "data": "quiet"}),
            "pty.resize" => json!({"session_id": "unknown", "rows": 24, "cols": 80}),
            _ => json!({"session_id": "unknown"}),
        };
        assert!(server
            .handlers()
            .handle(&terminal_rpc(method, params))
            .await
            .error
            .is_some());
    }
    assert_eq!(source.native_lifecycle_snapshot().unwrap(), cold);
}

async fn as_terminal_owner<T>(owner: &str, future: impl std::future::Future<Output = T>) -> T {
    crate::gateway::caller_identity::with_verified_caller_identity(
        Some("operator".into()),
        Some(owner.into()),
        true,
        Some("terminal-test".into()),
        Some(owner.into()),
        future,
    )
    .await
}

#[tokio::test]
#[ignore = "set ALEPH_TASK4A_COMPANION to a built companion"]
async fn terminal_revocation_invalidates_only_the_owner_and_rejects_old_generation() {
    crate::session::in_process::install_test_session_service();
    let _journal = crate::builtin_tools::process_journal::test_gate();
    let (install, executable) = pty::provider_install::tests::install_companion();
    crate::builtin_tools::process_journal::init_and_reconcile(install.path().join("journal"));
    let mut initial = crate::Config::default();
    initial.policies.terminal.enabled = true;
    initial.agents.defaults.workspace_root = Some(install.path().join("workspace"));
    let (_facade, source, _, _) =
        terminal_tool_domain_with_config(BTreeMap::new(), Arc::new(RwLock::new(initial.clone())));
    let mut server = crate::gateway::GatewayServer::new("127.0.0.1:0".parse().unwrap());
    source
        .mount_terminal(executable, server.event_bus().clone())
        .unwrap();
    server.register_terminal_handlers(source.clone());
    let _router = server.build_router();
    let spawn = terminal_rpc("pty.spawn", json!({"rows": 6, "cols": 40}));
    let response = as_terminal_owner("owner", server.handlers().handle(&spawn)).await;
    let spawn: aleph_protocol::pty::PtySpawnResponse =
        serde_json::from_value(response.result.unwrap()).unwrap();
    let sid = &spawn.session_id;
    let attach = terminal_rpc("pty.attach", json!({"session_id": sid}));
    assert!(
        as_terminal_owner("other", server.handlers().handle(&attach))
            .await
            .error
            .is_some()
    );
    let response = as_terminal_owner("owner", server.handlers().handle(&attach)).await;
    let attached: aleph_protocol::pty::PtyAttachResponse =
        serde_json::from_value(response.result.unwrap()).unwrap();
    assert_eq!((attached.rows, attached.cols), (6, 40));
    assert!(attached.seq >= spawn.seq);
    let manager = source.manager().unwrap();
    let old = as_terminal_owner("owner", async {
        crate::gateway::handlers::pty::capture_owned_session(sid, &source).unwrap()
    })
    .await;
    let old_frame = json!({"session_id": sid, "provider_generation": old.generation()});
    assert!(manager.frame_admits("pty.screen", Some(&old_frame)));
    assert!(!manager.frame_admits("pty.exit", Some(&old_frame)));
    source.shutdown_terminal().await.unwrap();
    assert!(!manager.frame_admits("pty.screen", Some(&old_frame)));
    assert!(manager.frame_admits("pty.exit", Some(&old_frame)));
    assert!(manager.owner_of(sid).admits(Some("owner")));
    assert!(!manager.owner_of(sid).admits(Some("other")));
    assert!(!manager.frame_admits(
        "pty.exit",
        Some(&json!({"session_id": sid, "provider_generation": old.generation() + 1}))
    ));
    source
        .apply_terminal_config(&initial.policies.terminal, server.event_bus().clone())
        .await
        .unwrap();
    let params = aleph_protocol::capability::PtyInvokeParams {
        session_id: sid.clone(),
        operation: PtyOperation::Attach,
    };
    assert!(as_terminal_owner(
        "owner",
        source.invoke_params_with_owner(params, tokio_util::sync::CancellationToken::new(), old)
    )
    .await
    .is_err());
    source.shutdown_terminal().await.unwrap();
}
