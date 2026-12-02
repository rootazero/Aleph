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
        if let Some(sink) = &self.trace_sink {
            sink.on_trace(&LoopTraceEvent::McpScopeCleaned {
                agent_id: self.agent_id,
                leaked: false,
            });
        }
    }
}

use crate::extension::effects::{async_disposer, Disposer};
use crate::mcp::{McpManagerConfig, McpManagerHandle};
use std::collections::HashMap;
#[cfg(test)]
use tokio::sync::oneshot;

#[cfg(test)]
pub(crate) type ServerStartReceiver = oneshot::Receiver<Result<(), String>>;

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
pub(crate) async fn register_transient_servers(
    handle: McpManagerHandle,
    configs: HashMap<String, McpManagerConfig>,
) -> Result<(Disposer, Vec<(String, ServerStartReceiver)>), String> {
    let mut server_ids: Vec<String> = configs.keys().cloned().collect();
    server_ids.sort();
    let mut enqueued: Vec<String> = Vec::with_capacity(server_ids.len());
    let mut receivers: Vec<(String, ServerStartReceiver)> = Vec::with_capacity(server_ids.len());
    for server_id in &server_ids {
        let config = configs
            .get(server_id)
            .cloned()
            .expect("id came from this map");
        match handle.add_transient_server_detached(config).await {
            Ok(rx) => {
                enqueued.push(server_id.clone());
                receivers.push((server_id.clone(), rx));
            }
            Err(e) => {
                for already in &enqueued {
                    if let Err(re) = handle.remove_transient_server(already.clone()).await {
                        tracing::warn!(server_id = %already, error = %re, "rollback remove failed");
                    }
                }
                return Err(format!("cannot enqueue MCP server '{server_id}': {e}"));
            }
        }
    }
    let disposer = async_disposer(move || async move {
        let mut failures = Vec::new();
        for server_id in enqueued {
            if let Err(e) = handle.remove_transient_server(server_id.clone()).await {
                failures.push(format!("{server_id}: {e}"));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "remove_transient_server failed for {}",
                failures.join("; ")
            ))
        }
    });
    Ok((disposer, receivers))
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

    /// Drives a real actor. The server command does not exist, so the add
    /// FAILS inside the actor — that is the point: the producer must return
    /// before the actor answers, the failure must be observable on the
    /// receiver, and the disposer must still send the remove (a no-op for a
    /// server that never started, `actor.rs:624-641`).
    #[tokio::test]
    async fn register_transient_servers_enqueues_without_waiting_and_disposer_removes() {
        use crate::mcp::manager::{McpManagerActor, McpManagerConfig, McpManagerEvent};
        let dir = tempfile::tempdir().unwrap();
        let (actor, handle) = McpManagerActor::new(Some(dir.path().join("mcp.json")))
            .await
            .unwrap();
        tokio::spawn(actor.run());
        let mut events = handle.subscribe();

        let mut configs = std::collections::HashMap::new();
        configs.insert(
            "plugin:qa/never".to_string(),
            McpManagerConfig::stdio(
                "plugin:qa/never",
                "never (qa)",
                "qa-nonexistent-mcp-binary-9f3a",
            ),
        );

        let started = std::time::Instant::now();
        let (disposer, receivers) = register_transient_servers(handle.clone(), configs)
            .await
            .expect("enqueue succeeds while the actor is alive");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "producer must not wait for the handshake ({:?})",
            started.elapsed()
        );
        assert_eq!(receivers.len(), 1);
        assert_eq!(
            receivers[0].0, "plugin:qa/never",
            "one receiver per server, keyed by id"
        );

        // The disposer is a remove for the same id; it must be accepted even
        // though the add is still in flight / has failed.
        disposer()
            .await
            .expect("remove_transient_server is a no-op for an unknown id");

        // The actor's verdict arrives on the receiver the caller was handed.
        let (_, rx) = receivers.into_iter().next().unwrap();
        let verdict = tokio::time::timeout(std::time::Duration::from_secs(30), rx)
            .await
            .expect("actor answers")
            .expect("sender not dropped");
        assert!(
            verdict.is_err(),
            "a nonexistent binary fails to start: {verdict:?}"
        );

        // No ServerStarted for a binary that does not exist; and nothing panicked.
        let got_started = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match events.recv().await {
                    Ok(McpManagerEvent::ServerStarted { server_id, .. })
                        if server_id == "plugin:qa/never" =>
                    {
                        break true;
                    }
                    Ok(_) => continue,
                    Err(_) => break false,
                }
            }
        })
        .await
        .unwrap_or(false);
        assert!(!got_started, "a nonexistent binary cannot have started");
    }

    #[tokio::test]
    async fn register_transient_servers_fails_when_the_actor_is_gone() {
        use crate::mcp::manager::{McpManagerActor, McpManagerConfig};
        let dir = tempfile::tempdir().unwrap();
        let (actor, handle) = McpManagerActor::new(Some(dir.path().join("mcp.json")))
            .await
            .unwrap();
        drop(actor); // never run: the command channel's receiver is dropped
        let mut configs = std::collections::HashMap::new();
        configs.insert(
            "plugin:qa/x".to_string(),
            McpManagerConfig::stdio("plugin:qa/x", "x", "true"),
        );
        let err = register_transient_servers(handle, configs)
            .await
            .err()
            .expect("a closed channel is a step failure, not a silent skip");
        assert!(err.contains("plugin:qa/x"), "names the server: {err}");
    }
}
