use super::*;
use crate::capability::{ownership::OwnershipTree, projection_host::ProjectionHost};
use crate::extension::{
    visibility::{PluginInstanceKey, PluginToolIdentity, ScopeKey},
    PluginKind, PluginOrigin, PluginRecord, PluginStatus, ToolRegistration,
};
use crate::gateway::{
    agent_instance::AgentInstanceConfig,
    session_manager::{SessionManager, SessionManagerConfig},
};
use crate::tools::{
    descriptor::ToolCapabilityDescriptor,
    handlers::ToolHandler,
    service::{ToolDefinition, ToolError, ToolSource},
    ToolHandlerRegistry,
};
use serde_json::{json, Value};
use std::time::Instant;

struct ProbeTool(ToolDefinition);

#[async_trait::async_trait]
impl ToolHandler for ProbeTool {
    async fn invoke(&self, _: Value) -> Result<crate::session::events::ToolOutput, ToolError> {
        unreachable!("projection does not invoke fixture handlers")
    }

    fn definition(&self) -> ToolDefinition {
        self.0.clone()
    }
}

#[tokio::test]
#[ignore = "isolated timing probe with process-wide Gateway slots"]
async fn plugin_request_projection_probe() {
    let root = tempfile::tempdir().unwrap();
    let aleph_home = root.path().join("aleph-state");
    std::fs::create_dir(&aleph_home).unwrap();
    let _home =
        crate::runtimes::post_install::HomeEnvGuards::acquire_and_set(&aleph_home, root.path());
    let size: usize = std::env::var("ALEPH_PLUGIN_PROBE_SIZE")
        .unwrap_or_else(|_| "100".into())
        .parse()
        .unwrap();
    let project_a = root.path().join("a");
    let project_b = root.path().join("b");
    for path in [&project_a, &project_b] {
        std::fs::create_dir_all(path).unwrap();
    }
    let scope_a = ScopeKey::project(&project_a);
    let scope_b = ScopeKey::project(&project_b);
    let manager = Arc::new(ExtensionManager::with_defaults().await.unwrap());
    let canonical = Arc::new(ToolHandlerRegistry::new());
    let logical_names: Vec<_> = (0..size).map(|i| format!("probe_{i:04}")).collect();
    let mut registrations = Vec::new();
    {
        let mut registry = manager.get_plugin_registry_mut().await;
        for (scope, owner) in [
            (ScopeKey::Global, "global"),
            (scope_a.clone(), "a"),
            (scope_b, "b"),
        ] {
            let instance = PluginInstanceKey::new(scope.clone(), "probe".into());
            let mut row = PluginRecord::new(
                "probe".into(),
                "probe".into(),
                PluginKind::Wasm,
                PluginOrigin::Workspace,
            );
            row.scope_key = scope;
            row.status = PluginStatus::Loaded;
            registry.register_plugin(row);
            for name in &logical_names {
                let description = format!("Fixture Tool owned by {owner}");
                let schema = json!({
                    "type": "object", "properties": {
                        "records": {"type": "array", "items": {
                            "type": "object", "properties": {
                                "id": {"type": "string"},
                                "labels": {"type": "array", "items": {"type": "string"}},
                                "enabled": {"type": "boolean"}
                            }, "required": ["id", "labels"]
                        }}
                    }, "required": ["records"]
                });
                registry.register_tool(ToolRegistration {
                    name: name.clone(),
                    description: description.clone(),
                    parameters: schema.clone(),
                    plugin_id: instance.runtime_key(),
                    handler: "probe".into(),
                });
                let definition = ToolDefinition {
                    name: instance.tool_provider_name(name),
                    description,
                    input_schema: schema,
                    source: ToolSource::Extension {
                        plugin_id: instance.runtime_key(),
                    },
                    metadata: Default::default(),
                };
                registrations.push(
                    canonical
                        .publish_native_plugin_tool(
                            PluginToolIdentity {
                                instance: instance.clone(),
                                logical_name: name.clone(),
                            },
                            ToolCapabilityDescriptor::from_definition(&definition, 0),
                            Arc::new(ProbeTool(definition)),
                            None,
                            crate::tools::registry::NativeToolAdmission::new(
                                canonical.provider(),
                                canonical.provider().generation(),
                            ),
                        )
                        .unwrap(),
                );
            }
        }
    }
    manager.sync_runtime_snapshots().await;
    let host = ProjectionHost::mount(canonical.as_ref().clone(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    crate::capability::projection_host::set_projection_host(host);
    super::super::super::tool_service_builder::set_mcp_tool_registry(canonical);
    let sessions = Arc::new(
        SessionManager::new(SessionManagerConfig {
            db_path: root.path().join("sessions.db"),
            ..Default::default()
        })
        .unwrap(),
    );
    let engine = ExecutionEngine::new(
        Default::default(),
        Arc::new(crate::thinker::SingleProviderRegistry::new(
            crate::providers::create_mock_provider(),
        )),
        Arc::new(super::super::super::tests::EmptyToolRegistry),
    );
    println!("size,owner,selection,result_count,sample,elapsed_ns");
    for (visibility, owner) in [
        (VisibilityCtx::default(), "global"),
        (
            VisibilityCtx {
                project_root: Some(project_a.canonicalize().unwrap()),
            },
            "a",
        ),
        (
            VisibilityCtx {
                project_root: Some(project_b.canonicalize().unwrap()),
            },
            "b",
        ),
    ] {
        for (selection, count) in [("empty", 0), ("sparse", size / 10), ("full", size)] {
            let agent = AgentInstance::new(
                AgentInstanceConfig {
                    agent_id: "plugin-probe".into(),
                    workspace: root.path().join("workspace"),
                    agent_dir: root.path().join("agent"),
                    tool_whitelist: match selection {
                        "full" => vec!["*".into()],
                        "empty" => vec!["unmatched".into()],
                        _ => logical_names[..count].to_vec(),
                    },
                    ..Default::default()
                },
                sessions.clone(),
            )
            .unwrap();
            for iteration in 0..90 {
                let start = Instant::now();
                let (registry, _, _) = engine
                    .project_request_tools(
                        "plugin-probe",
                        &agent,
                        &visibility,
                        None,
                        None,
                        crate::config::types::policies::session_mode::ToolPresentation::PreserveConfigured,
                        &mut Vec::new(),
                        true,
                    )
                    .await
                    .unwrap();
                let mut definitions = registry.tool_definitions();
                let elapsed = start.elapsed();
                definitions.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                assert_eq!(definitions.len(), count);
                for (definition, expected) in definitions.iter().zip(&logical_names) {
                    assert_eq!(&definition.name, expected);
                    assert_eq!(
                        definition.description,
                        format!("Fixture Tool owned by {owner}")
                    );
                }
                if iteration >= 15 {
                    println!(
                        "{size},{owner},{selection},{count},{},{}",
                        iteration - 15,
                        elapsed.as_nanos()
                    );
                }
            }
        }
    }
    assert_eq!(registrations.len(), size * 3);
}
