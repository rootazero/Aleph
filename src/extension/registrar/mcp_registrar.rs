//! Plugin MCP definitions and the authorized reference view for subagents.

use crate::agents::{AgentDef, McpServerSpec};
use crate::extension::plugin_target::{resolve_target, PluginAccess, PluginTarget};
use crate::extension::registry::{PluginRegistry, ToolRegistration};
use crate::harness::{trace::LoopTraceEvent, TraceSink};
use crate::sync_primitives::Arc;
use std::collections::HashSet;

#[derive(Debug, thiserror::Error)]
pub enum McpScopeError {
    #[error("reference '{0}' not found in global registry")]
    ReferenceNotFound(String),
    #[error("inline MCP server '{0}' lacks an execution grant for this subagent run; use a configured MCP reference")]
    InlineUnsupported(String),
}

/// Snapshot of authorized referenced tools for a subagent's lifetime.
pub struct McpScope {
    references: HashSet<String>,
    trace_sink: Option<Arc<dyn TraceSink>>,
    agent_id: String,
    tools: Vec<ToolRegistration>,
}

impl std::fmt::Debug for McpScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpScope")
            .field("agent_id", &self.agent_id)
            .field("references", &self.references)
            .finish_non_exhaustive()
    }
}

impl McpScope {
    pub async fn provision(
        agent_def: &AgentDef,
        registry: Arc<tokio::sync::RwLock<PluginRegistry>>,
        trace_sink: Option<Arc<dyn TraceSink>>,
    ) -> Result<Self, McpScopeError> {
        Self::check_inline_authority(agent_def)?;
        let access = PluginAccess::for_run();
        let mut references = HashSet::new();
        let mut tools = Vec::new();
        {
            let registry = registry.read().await;
            for spec in &agent_def.mcp_servers {
                let McpServerSpec::Reference { name } = spec else {
                    continue;
                };
                let instance =
                    resolve_target(&registry, &PluginTarget::Bare(name.clone()), &access)
                        .map_err(|_| McpScopeError::ReferenceNotFound(name.clone()))?;
                if !registry
                    .get_plugin_instance(&instance)
                    .is_some_and(|row| row.status.is_active())
                {
                    return Err(McpScopeError::ReferenceNotFound(name.clone()));
                }
                let owner = instance.runtime_key();
                tools.extend(registry.list_tools_for_plugin(&owner).into_iter().cloned());
                references.insert(name.clone());
            }
        }
        let scope = Self {
            references,
            trace_sink,
            agent_id: agent_def.id.clone(),
            tools,
        };
        if let Some(sink) = &scope.trace_sink {
            let mut references: Vec<_> = scope.references.iter().cloned().collect();
            references.sort();
            sink.on_trace(&LoopTraceEvent::McpScopeAttached {
                agent_id: scope.agent_id.clone(),
                references,
                inline_count: 0,
            });
        }
        Ok(scope)
    }

    pub(crate) fn check_inline_authority(agent_def: &AgentDef) -> Result<(), McpScopeError> {
        // Project visibility, plugin visibility and a run's shell permission
        // do not carry a grant for launching an inline MCP definition.
        for spec in &agent_def.mcp_servers {
            if let McpServerSpec::Inline { name, .. } = spec {
                return Err(McpScopeError::InlineUnsupported(name.clone()));
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn tools(&self) -> Vec<ToolRegistration> {
        self.tools.clone()
    }

    pub fn finish(self) {
        drop(self);
    }
}

impl Drop for McpScope {
    fn drop(&mut self) {
        if let Some(sink) = &self.trace_sink {
            sink.on_trace(&LoopTraceEvent::McpScopeCleaned {
                agent_id: self.agent_id.clone(),
                leaked: false,
            });
        }
    }
}

use crate::extension::effects::{async_disposer, Disposer};
use crate::mcp::{McpManagerConfig, McpManagerHandle};
use std::collections::HashMap;
/// Defines plugin connections without dialing them during mount. The disposer
/// retains each exact definition owner so a late unmount cannot remove a replacement.
pub(crate) async fn register_scoped_servers(
    handle: &McpManagerHandle,
    configs: HashMap<String, McpManagerConfig>,
    scope: &crate::extension::visibility::ScopeKey,
) -> Result<(Disposer, Option<crate::mcp::manager::PluginMcpServer>), String> {
    let mut configs: Vec<_> = configs.into_values().collect();
    configs.sort_by(|a, b| a.id.cmp(&b.id));
    let mut owned = Vec::<crate::mcp::manager::PluginMcpServer>::with_capacity(configs.len());
    for config in configs {
        let id = config.id.clone();
        match handle.add_scoped_server(config, scope.clone()).await {
            Ok(server) => owned.push(server),
            Err(error) => {
                let rollback = dispose_scoped_servers(owned).await;
                return Err(match rollback {
                    Ok(()) => format!("cannot register MCP server '{id}': {error}"),
                    Err(rollback) => {
                        format!("cannot register MCP server '{id}': {error}; cleanup: {rollback}")
                    }
                });
            }
        }
    }
    let first = owned.first().cloned();
    Ok((async_disposer(move || dispose_scoped_servers(owned)), first))
}

async fn dispose_scoped_servers(
    owned: Vec<crate::mcp::manager::PluginMcpServer>,
) -> Result<(), String> {
    let mut failures = Vec::new();
    for server in owned {
        if let Err(error) = server.remove().await {
            failures.push(format!("{}: {error}", server.id()));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension::registry::ToolRegistration;
    use crate::extension::types::{PluginKind, PluginOrigin, PluginRecord};

    fn make_registry_with_plugin(plugin_id: &str) -> PluginRegistry {
        let mut registry = PluginRegistry::new();
        let record = PluginRecord::new(
            plugin_id.to_string(),
            plugin_id.to_string(),
            PluginKind::Mcp,
            PluginOrigin::Global,
        );
        registry.register_plugin(record);
        registry
    }

    // The four `test_batch_register_*` tests that stood here exercised
    // `McpRegistrar::batch_register`, removed with the struct itself (see the
    // module header). They were left behind, and `cargo check` does not compile
    // `#[cfg(test)]` code, so the lib test target simply stopped building and
    // nothing said so.
    #[test]
    fn mcp_scope_error_displays_reference_not_found() {
        let e = McpScopeError::ReferenceNotFound("missing".into());
        assert!(format!("{e}").contains("reference 'missing' not found"));
    }

    #[tokio::test]
    async fn mcp_scope_provision_reference_resolves_from_global() {
        use crate::agents::{AgentDef, AgentMode, McpServerSpec};
        use crate::sync_primitives::Arc;

        let mut registry = make_registry_with_plugin("global-mcp");
        let tool = ToolRegistration {
            name: "global-tool".into(),
            description: "from global mcp".into(),
            parameters: serde_json::json!({}),
            handler: "global_handler".into(),
            plugin_id: "global-mcp".into(),
        };
        registry.register_tool(tool);
        let global = Arc::new(tokio::sync::RwLock::new(registry));

        let agent = AgentDef::new("test", AgentMode::SubAgent).with_mcp_servers(vec![
            McpServerSpec::Reference {
                name: "global-mcp".into(),
            },
        ]);

        let scope = McpScope::provision(&agent, global, None)
            .await
            .expect("provision succeeds");
        assert_eq!(scope.references.len(), 1);
        assert!(scope.references.contains("global-mcp"));
        scope.finish();
    }

    #[tokio::test]
    async fn mcp_scope_provision_reference_not_found_fails_loud() {
        use crate::agents::{AgentDef, AgentMode, McpServerSpec};
        use crate::sync_primitives::Arc;

        let registry = make_registry_with_plugin("only-this");
        let global = Arc::new(tokio::sync::RwLock::new(registry));
        let agent = AgentDef::new("test", AgentMode::SubAgent).with_mcp_servers(vec![
            McpServerSpec::Reference {
                name: "missing".into(),
            },
        ]);

        let err = McpScope::provision(&agent, global, None)
            .await
            .expect_err("should fail");
        assert!(matches!(err, McpScopeError::ReferenceNotFound(ref n) if n == "missing"));
    }

    #[tokio::test]
    async fn mcp_scope_tools_includes_referenced_global_tools() {
        use crate::agents::{AgentDef, AgentMode, McpServerSpec};
        use crate::sync_primitives::Arc;

        let mut registry = make_registry_with_plugin("global-mcp");
        registry.register_tool(ToolRegistration {
            name: "global-tool".into(),
            description: "from global".into(),
            parameters: serde_json::json!({}),
            handler: "h".into(),
            plugin_id: "global-mcp".into(),
        });
        let global = Arc::new(tokio::sync::RwLock::new(registry));

        let agent = AgentDef::new("test", AgentMode::SubAgent).with_mcp_servers(vec![
            McpServerSpec::Reference {
                name: "global-mcp".into(),
            },
        ]);
        let scope = McpScope::provision(&agent, global, None)
            .await
            .expect("provision");

        let tools = scope.tools();
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert!(
            names.contains(&"global-tool"),
            "tools() must include the referenced tool: {names:?}"
        );

        scope.finish();
    }

    #[tokio::test]
    async fn mcp_scope_provision_rejects_inline_before_startup() {
        use crate::agents::{AgentDef, AgentMode, McpInlineConfig, McpServerSpec};
        use crate::sync_primitives::Arc;

        let registry = PluginRegistry::new();
        let global = Arc::new(tokio::sync::RwLock::new(registry));

        let agent = AgentDef::new("test", AgentMode::SubAgent).with_mcp_servers(vec![
            McpServerSpec::Inline {
                name: "broken".into(),
                config: McpInlineConfig {
                    command: "/definitely/not/a/real/binary/aleph-stage-i".into(),
                    args: vec![],
                    env: Default::default(),
                },
            },
        ]);

        let err = McpScope::provision(&agent, global, None)
            .await
            .expect_err("nonexistent binary must fail to start");
        assert!(
            matches!(err, McpScopeError::InlineUnsupported(ref name) if name == "broken"),
            "got {err:?}"
        );
    }

    #[tokio::test]
    async fn register_scoped_servers_stays_passive_and_disposer_removes_exact_definition() {
        use crate::extension::visibility::ScopeKey;
        use crate::mcp::manager::test_support::{server_config, ManagerFixture};
        let fixture = ManagerFixture::new([]);
        const ID: &str = "plugin:qa/never";
        let config = server_config(ID).with_auto_start(true);
        let mut events = fixture.handle.subscribe();
        let (dispose, server) = register_scoped_servers(
            &fixture.handle,
            HashMap::from([(ID.to_string(), config)]),
            &ScopeKey::Global,
        )
        .await
        .unwrap();
        let server = server.unwrap();
        assert_eq!(server.id(), ID);
        assert!(fixture.handle.get_status(ID).await.unwrap().is_some());
        assert!(fixture.handle.get_binding(ID).await.unwrap().is_none());
        assert!(fixture
            .handle
            .list_server_configs()
            .await
            .unwrap()
            .is_empty());
        let mut added = false;
        while let Ok(event) = events.try_recv() {
            match event {
                crate::mcp::McpManagerEvent::ManagerReady => {}
                crate::mcp::McpManagerEvent::ServerAdded { server_id, .. } => {
                    assert_eq!(server_id, ID);
                    added = true;
                }
                event => panic!("passive registration emitted {event:?}"),
            }
        }
        assert!(added);
        dispose().await.unwrap();
        assert!(fixture.handle.get_status(ID).await.unwrap().is_none());

        let replacement = fixture
            .handle
            .add_scoped_server(server_config(ID), ScopeKey::Global)
            .await
            .unwrap();
        server.remove().await.unwrap();
        assert!(fixture.handle.get_status(ID).await.unwrap().is_some());
        replacement.remove().await.unwrap();
    }

    #[tokio::test]
    async fn register_scoped_servers_rolls_back_earlier_definitions_on_collision() {
        use crate::extension::visibility::ScopeKey;
        use crate::mcp::manager::test_support::{server_config, ManagerFixture};
        let existing = server_config("z");
        let fixture = ManagerFixture::new([existing.clone()]);
        let error = register_scoped_servers(
            &fixture.handle,
            HashMap::from([("a".into(), server_config("a")), ("z".into(), existing)]),
            &ScopeKey::Global,
        )
        .await
        .err()
        .expect("a colliding definition must fail the mount");
        assert!(error.contains("'z'"), "{error}");
        assert!(fixture.handle.get_status("a").await.unwrap().is_none());
        assert!(fixture.handle.get_status("z").await.unwrap().is_some());
    }
}
