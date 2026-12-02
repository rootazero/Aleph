//! Exercises the private provider admission without minting a production grant.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

#[cfg(unix)]
use serde_json::json;
use tokio::{sync::broadcast::error::TryRecvError, task::JoinHandle, time::timeout};
use tokio_util::sync::CancellationToken;

use super::{DefinitionOwner, McpBinding, McpManagerConfig, McpManagerHandle, ProviderManager};
use crate::{
    capability::ownership::OwnershipTree,
    extension::plugin_target::PluginAccess,
    gateway::mcp_provider::{McpProviderPolicy, McpProviderRuntime},
    mcp::manager::{carry_inline_mcp_owner, provider_inline::InlineMcpOwner},
    routing::session_key::SessionKey,
    tools::turn_context::{TurnContext, TURN_CONTEXT},
};
#[cfg(unix)]
use crate::{
    capability::zahir_facade::ZahirFacade,
    mcp::manager::McpConnection,
    tools::{
        adapters::McpRegistryTool,
        handlers::{registration::register_mcp_binding_tools, McpServerFilter},
        registry::ToolHandlerRegistry,
        runtime::LoopToolRegistry,
        scoped::ScopedToolService,
        service::ToolService,
        ToolRegistrationScope,
    },
};

const WAIT: Duration = Duration::from_secs(20);

// Tests supply the execution grant explicitly. Production callers cannot mint
// an InlineMcpOwner from an AgentDef, caller role, or permission tier.
struct AdmittedRun {
    owner: InlineMcpOwner,
    turn: TurnContext,
    ids: Vec<String>,
    retired: JoinHandle<Result<(), String>>,
}

impl AdmittedRun {
    async fn stage(
        handle: &McpManagerHandle,
        turn: TurnContext,
        cancel: &CancellationToken,
        mut configs: Vec<McpManagerConfig>,
    ) -> Result<Self, String> {
        let manager = provider_for_test(handle).clone();
        let owner = InlineMcpOwner::new(turn.session_key.clone(), turn.run_id.clone(), cancel);
        let ids: Vec<_> = configs
            .iter_mut()
            .enumerate()
            .map(|(index, config)| {
                config.id = owner.server_id(index);
                config.id.clone()
            })
            .collect();
        for config in &configs {
            config.validate()?;
        }
        let exact = DefinitionOwner::Inline(owner.clone());
        {
            let _mutation = manager.mutation.lock().await;
            let mut definitions = manager.definitions();
            if owner.is_revoked() || !manager.is_running() {
                return Err("Inline admission ended before staging".into());
            }
            for config in configs {
                if let Err(error) = definitions.insert(config, exact.clone()) {
                    for id in &ids {
                        definitions.remove(id, &exact);
                    }
                    return Err(error.into());
                }
            }
        }
        let retired = watch_retirement(manager, owner.clone(), ids.clone());
        Ok(Self {
            owner,
            turn,
            ids,
            retired,
        })
    }

    async fn enter<F: Future>(&self, future: F) -> F::Output {
        self.owner
            .scope(TURN_CONTEXT.scope(self.turn.clone(), future))
            .await
    }

    async fn start(&self, handle: &McpManagerHandle, index: usize) -> Result<McpBinding, String> {
        self.enter(async {
            let manager = provider_for_test(handle);
            let id = &self.ids[index];
            let owner = DefinitionOwner::Inline(self.owner.clone());
            let attempt = manager
                .start_owned(id, &PluginAccess::for_run(), false, Some(&owner))
                .ok_or("Inline admission is unavailable")?;
            timeout(WAIT, attempt.wait())
                .await
                .map_err(|_| "Inline discovery timed out")??;
            manager
                .binding_owned(id, Some(&owner))
                .ok_or_else(|| "Inline catalog is unavailable".into())
        })
        .await
    }

    async fn close(mut self) -> Result<(), String> {
        self.owner.revoke();
        (&mut self.retired)
            .await
            .map_err(|error| error.to_string())?
    }
}

impl Drop for AdmittedRun {
    fn drop(&mut self) {
        self.owner.revoke();
    }
}

fn watch_retirement(
    manager: Arc<ProviderManager>,
    owner: InlineMcpOwner,
    ids: Vec<String>,
) -> JoinHandle<Result<(), String>> {
    tokio::spawn(async move {
        owner.wait_revoked().await;
        let _mutation = manager.mutation.lock().await;
        let owner = DefinitionOwner::Inline(owner);
        let mut first_error = None;
        for id in ids {
            if let Err(error) = manager.remove_locked(&id, &owner).await {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    })
}

fn turn(tag: &str) -> TurnContext {
    TurnContext {
        session_key: SessionKey::main(tag),
        run_id: tag.into(),
        channel_id: String::new(),
        conversation_id: String::new(),
        caller_role: None,
        channel_tool_permissions: None,
        unattended: false,
        plan_gate: None,
        side_question: false,
        telecom_authority: None,
    }
}

async fn manager(root: &std::path::Path, enabled: bool) -> (McpManagerHandle, JoinHandle<()>) {
    let runtime = McpProviderRuntime::new(
        root.join("aleph-server"),
        root.join("ownership"),
        McpProviderPolicy {
            enabled,
            provider_revision: None,
        },
    );
    McpManagerHandle::new_provider(
        runtime,
        Some(root.join("mcp.json")),
        Arc::new(OwnershipTree::new()),
    )
    .await
    .unwrap()
}

fn provider_for_test(handle: &McpManagerHandle) -> &Arc<ProviderManager> {
    handle.provider.as_ref().unwrap()
}

#[tokio::test]
async fn private_admission_rejects_public_wrong_owner_and_wrong_turn() {
    let root = tempfile::tempdir().unwrap();
    let (handle, worker) = manager(root.path(), false).await;
    let provider = provider_for_test(&handle);
    let remote = AdmittedRun::stage(
        &handle,
        turn("remote-inline"),
        &CancellationToken::new(),
        vec![McpManagerConfig::http(
            "unused",
            "private",
            "http://127.0.0.1",
        )],
    )
    .await;
    assert_eq!(
        remote.err().as_deref(),
        Some("Inline MCP admission requires stdio transport")
    );
    let run = AdmittedRun::stage(
        &handle,
        turn("inline-child"),
        &CancellationToken::new(),
        vec![McpManagerConfig::stdio(
            "unused",
            "private",
            "must-never-start",
        )],
    )
    .await
    .unwrap();
    let id = run.ids[0].clone();
    let owner = DefinitionOwner::Inline(run.owner.clone());
    let wrong_owner = DefinitionOwner::Inline(InlineMcpOwner::new(
        run.turn.session_key.clone(),
        run.turn.run_id.clone(),
        &CancellationToken::new(),
    ));
    let mut wrong_session = run.turn.clone();
    wrong_session.session_key = SessionKey::main("parent");
    let mut wrong_run = run.turn.clone();
    wrong_run.run_id = "sibling".into();
    for wrong in [wrong_session, wrong_run] {
        run.owner
            .scope(TURN_CONTEXT.scope(wrong, async {
                assert!(!owner.allows(&PluginAccess::for_run()));
                assert!(provider
                    .start_owned(&id, &PluginAccess::for_run(), false, Some(&owner))
                    .is_none());
            }))
            .await;
    }
    run.enter(async {
        assert!(owner.allows(&PluginAccess::for_run()));
        assert!(!owner.allows(&PluginAccess::LocalOperator));
        let carried_turn = run.turn.clone();
        let carried_owner = owner.clone();
        assert!(tokio::spawn(carry_inline_mcp_owner(
            TURN_CONTEXT.scope(carried_turn, async move {
                carried_owner.allows(&PluginAccess::for_run())
            },)
        ))
        .await
        .unwrap());
        assert!(provider
            .start_owned(&id, &PluginAccess::for_run(), false, Some(&wrong_owner))
            .is_none());
        assert!(provider
            .start(&id, &PluginAccess::for_run(), false)
            .is_none());
        assert!(handle.list_servers().await.unwrap().is_empty());
        assert!(handle.get_status(&id).await.unwrap().is_none());
        assert!(handle.get_binding(&id).await.unwrap().is_none());
        assert!(handle.start_server(&id).await.is_err());
        assert!(handle.resource_leases(&PluginAccess::for_run()).is_empty());
    })
    .await;
    assert!(!owner.allows(&PluginAccess::for_run()));
    assert!(
        run.start(&handle, 0).await.is_err(),
        "disabled provider fails the spawn"
    );
    run.close().await.unwrap();
    assert!(provider.definitions().get(&id).is_none());
    handle.shutdown().await.unwrap();
    worker.await.unwrap();
}

#[tokio::test]
async fn private_admission_retires_on_parent_cancel_and_drop() {
    let root = tempfile::tempdir().unwrap();
    let (handle, worker) = manager(root.path(), false).await;
    let provider = provider_for_test(&handle);
    let cancel = CancellationToken::new();
    let mut events = handle.subscribe();
    assert!(matches!(
        events.recv().await.unwrap(),
        crate::mcp::manager::McpManagerEvent::ManagerReady
    ));
    for cancel_parent in [true, false] {
        let cancel = cancel.child_token();
        let run = AdmittedRun::stage(
            &handle,
            turn("inline-child"),
            &cancel,
            vec![McpManagerConfig::stdio(
                "unused",
                "private",
                "must-never-start",
            )],
        )
        .await
        .unwrap();
        let id = run.ids[0].clone();
        let owner = run.owner.clone();
        if cancel_parent {
            cancel.cancel();
            assert!(run.owner.is_revoked());
            run.close().await.unwrap();
        } else {
            drop(run);
            assert!(owner.is_revoked());
            timeout(WAIT, async {
                while provider.definitions().get(&id).is_some() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
        assert!(provider.definitions().get(&id).is_none());
        assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    }
    handle.shutdown().await.unwrap();
    worker.await.unwrap();
}

#[cfg(unix)]
async fn canonical_service(
    binding: &McpBinding,
    turn: TurnContext,
) -> (ScopedToolService, ToolRegistrationScope) {
    let registry = Arc::new(ToolHandlerRegistry::new());
    let namespaced_id = &binding.key().server_id;
    let mut scope = ToolRegistrationScope::new(namespaced_id.clone());
    let names = register_mcp_binding_tools(
        &registry,
        None,
        McpConnection::Provider(binding.clone()),
        namespaced_id,
        &binding.list_tools(),
        Some(binding.timeout_seconds()),
        &mut scope,
    )
    .await;
    assert_eq!(names, ["private__echo"]);
    let mut projection = LoopToolRegistry::new();
    let binding = binding.clone();
    let visible: McpServerFilter = Arc::new(move |server_id| {
        server_id == binding.key().server_id && binding.allows(&PluginAccess::for_run())
    });
    projection.bind_canonical_registry(registry.clone(), visible.clone());
    assert!(projection.bind_canonical_facade(ZahirFacade::new(
        registry.as_ref().clone(),
        Arc::new(OwnershipTree::new()),
    )));
    let entry = registry.resolve_entry("private__echo").unwrap();
    projection.register(Box::new(McpRegistryTool::from_canonical_entry(
        &entry, &visible,
    )));
    let service = ScopedToolService::new(Arc::new(projection), Default::default())
        .with_turn_context(turn)
        .with_structured_rpc_transport();
    (service, scope)
}

#[cfg(unix)]
async fn invoke(
    service: &ScopedToolService,
    value: &str,
) -> Result<crate::session::events::ToolOutput, crate::tools::service::ToolError> {
    crate::approval::with_call_identity(
        Some(crate::approval::CallIdentity {
            turn_id: uuid::Uuid::nil(),
            call_id: uuid::Uuid::new_v4().to_string(),
        }),
        service.execute("private__echo", json!({"text": value})),
    )
    .await
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires ALEPH_TEST_MCP_PROVIDER pointing to a built provider binary"]
async fn private_provider_child_dispatch_and_exact_close() {
    use sha2::{Digest, Sha256};
    use std::{fs, os::unix::fs::PermissionsExt};

    let root = tempfile::tempdir().unwrap();
    let program = fs::read(std::env::var_os("ALEPH_TEST_MCP_PROVIDER").unwrap()).unwrap();
    let revision = "inline-test";
    let base = root.path().join("aleph-providers/mcp");
    let install = base.join(revision);
    fs::create_dir_all(&install).unwrap();
    fs::write(root.path().join("aleph-server"), "test Core executable").unwrap();
    fs::write(base.join("default-revision"), revision).unwrap();
    let executable = install.join("aleph-mcp-provider");
    fs::write(&executable, &program).unwrap();
    fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        install.join("manifest.json"),
        json!({
            "revision": revision,
            "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            "protocol": aleph_mcp_provider_ipc::PROTOCOL_VERSION,
            "sha256": hex::encode(Sha256::digest(&program)),
        })
        .to_string(),
    )
    .unwrap();
    let script = root.path().join("inline.py");
    fs::write(&script, include_str!("test_inline_mcp_stdio.py")).unwrap();
    let config = || {
        McpManagerConfig::stdio("unused", "private", "/usr/bin/python3")
            .with_args(vec![script.to_str().unwrap().into()])
    };
    let (handle, worker) = manager(root.path(), true).await;
    let mut events = handle.subscribe();
    assert!(matches!(
        events.recv().await.unwrap(),
        crate::mcp::manager::McpManagerEvent::ManagerReady
    ));
    let cancel = CancellationToken::new();
    let first = AdmittedRun::stage(&handle, turn("first"), &cancel, vec![config()])
        .await
        .unwrap();
    let second = AdmittedRun::stage(&handle, turn("second"), &cancel, vec![config()])
        .await
        .unwrap();
    assert_ne!(first.ids, second.ids);
    let first_binding = first.start(&handle, 0).await.unwrap();
    let second_binding = second.start(&handle, 0).await.unwrap();
    let (first_service, first_tools) = first
        .enter(canonical_service(&first_binding, first.turn.clone()))
        .await;
    let (second_service, second_tools) = second
        .enter(canonical_service(&second_binding, second.turn.clone()))
        .await;
    first
        .enter(async {
            let access = PluginAccess::for_run();
            assert_eq!(first_binding.list_resources().len(), 1);
            assert_eq!(first_binding.list_resource_templates().len(), 1);
            assert_eq!(first_binding.list_prompts().len(), 1);
            assert!(first_binding
                .read_resource(&access, "file:///inline.txt")
                .await
                .is_ok());
            assert!(first_binding
                .get_prompt(&access, "private-prompt", None)
                .await
                .is_ok());
            assert!(second_binding.list_tools().is_empty());
            assert!(second_binding
                .call_tool(&access, "echo", json!({"text": "wrong child"}))
                .await
                .is_err());
            assert!(second_binding
                .read_resource(&access, "file:///inline.txt")
                .await
                .is_err());
            assert!(second_binding
                .get_prompt(&access, "private-prompt", None)
                .await
                .is_err());
            let result = invoke(&first_service, "first call").await.unwrap();
            assert!(result.value.to_string().contains("first call"));
            assert!(invoke(&second_service, "wrong child").await.is_err());
            assert!(handle.list_servers().await.unwrap().is_empty());
            assert!(handle.list_server_configs().await.unwrap().is_empty());
            assert!(handle.aggregate_instructions().await.unwrap().is_empty());
            assert!(handle.resource_leases(&access).is_empty());
        })
        .await;
    assert!(first_binding.list_tools().is_empty());
    assert!(invoke(&first_service, "no owner").await.is_err());
    let first_id = first.ids[0].clone();
    let first_owner = first.owner.clone();
    let first_turn = first.turn.clone();
    first.close().await.unwrap();
    assert!(first_binding.is_retired());
    assert!(provider_for_test(&handle)
        .definitions()
        .get(&first_id)
        .is_none());
    first_owner
        .scope(TURN_CONTEXT.scope(first_turn, async {
            assert!(invoke(&first_service, "retained after close")
                .await
                .is_err());
        }))
        .await;
    second
        .enter(async {
            let result = invoke(&second_service, "sibling survives").await.unwrap();
            assert!(result.value.to_string().contains("sibling survives"));
        })
        .await;
    cancel.cancel();
    assert!(second_binding.is_retired());
    second.close().await.unwrap();
    assert!(first_tools.dispose().await.all_ok());
    assert!(second_tools.dispose().await.all_ok());
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    handle.shutdown().await.unwrap();
    worker.await.unwrap();
}
