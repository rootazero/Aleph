//! Reference-only MCP tool scopes for subagents.

use std::sync::{Arc, Mutex};

use alephcore::agents::{AgentDef, AgentMode, McpInlineConfig, McpServerSpec};
use alephcore::extension::registrar::mcp_registrar::{McpScope, McpScopeError};
use alephcore::extension::{
    PluginKind, PluginOrigin, PluginRecord, PluginRegistry, ToolRegistration,
};
use alephcore::harness::trace::LoopTraceEvent;
use alephcore::harness::TraceSink;

#[derive(Default, Clone)]
struct CapturingSink {
    events: Arc<Mutex<Vec<LoopTraceEvent>>>,
}

impl TraceSink for CapturingSink {
    fn on_trace(&self, event: &LoopTraceEvent) {
        self.events.lock().unwrap().push(event.clone());
    }

    fn flush(&self) {}
}

impl CapturingSink {
    fn snapshot(&self) -> Vec<LoopTraceEvent> {
        self.events.lock().unwrap().clone()
    }
}

fn registry_with_global_tool(plugin_id: &str, tool_name: &str) -> PluginRegistry {
    let mut registry = PluginRegistry::new();
    registry.register_plugin(PluginRecord::new(
        plugin_id.to_string(),
        plugin_id.to_string(),
        PluginKind::Mcp,
        PluginOrigin::Global,
    ));
    registry.register_tool(ToolRegistration {
        name: tool_name.into(),
        description: "from global".into(),
        parameters: serde_json::json!({}),
        handler: "h".into(),
        plugin_id: plugin_id.into(),
    });
    registry
}

#[tokio::test]
async fn i_t1_happy_reference_path() {
    let registry = registry_with_global_tool("github", "gh-search");
    let global = Arc::new(tokio::sync::RwLock::new(registry));
    let agent = AgentDef::new("scoped", AgentMode::SubAgent).with_mcp_servers(vec![
        McpServerSpec::Reference {
            name: "github".into(),
        },
    ]);
    let sink = CapturingSink::default();
    let arc_sink: Arc<dyn TraceSink> = Arc::new(sink.clone());

    let scope = McpScope::provision(&agent, global, Some(arc_sink))
        .await
        .expect("provision");
    let names: Vec<String> = scope.tools().iter().map(|t| t.name.clone()).collect();
    assert!(names.contains(&"gh-search".to_string()));
    scope.finish();

    let events = sink.snapshot();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, LoopTraceEvent::McpScopeAttached { .. })),
        "expected McpScopeAttached"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, LoopTraceEvent::McpScopeCleaned { leaked: false, .. })),
        "expected McpScopeCleaned(leaked=false)"
    );
}

#[tokio::test]
async fn rejects_inline_servers_before_starting_any_process() {
    let agent = AgentDef::new("inline", AgentMode::SubAgent).with_mcp_servers(vec![
        McpServerSpec::Inline {
            name: "private".into(),
            config: McpInlineConfig {
                command: "unused-mcp-command".into(),
                args: vec![],
                env: Default::default(),
            },
        },
    ]);
    let registry = Arc::new(tokio::sync::RwLock::new(PluginRegistry::new()));
    let error = McpScope::provision(&agent, registry, None)
        .await
        .unwrap_err();
    assert!(matches!(error, McpScopeError::InlineUnsupported(name) if name == "private"));
}

#[tokio::test]
async fn i_t4_provision_perf_budget_warn_only() {
    let registry = registry_with_global_tool("github", "gh-search");
    let global = Arc::new(tokio::sync::RwLock::new(registry));
    let agent = AgentDef::new("scoped", AgentMode::SubAgent).with_mcp_servers(vec![
        McpServerSpec::Reference {
            name: "github".into(),
        },
    ]);
    let t0 = std::time::Instant::now();
    let scope = McpScope::provision(&agent, global, None)
        .await
        .expect("provision");
    let elapsed_ms = t0.elapsed().as_millis();
    scope.finish();

    if elapsed_ms > 500 {
        eprintln!(
            "WARN: McpScope::provision took {elapsed_ms}ms (soft budget: 500ms). \
             This is a warn-only signal — investigate if seen consistently in CI."
        );
    }
    assert!(
        elapsed_ms < 2000,
        "provision took {elapsed_ms}ms (hard ceiling: 2000ms = 4× CI headroom)"
    );
}
