//! Records the mount prerequisite for plugins that declare MCP servers.

use crate::extension::types::PluginStatus;
use crate::extension::PluginRegistry;
use crate::sync_primitives::Arc;
use tokio::sync::RwLock;

/// A mount without an attached manager has no way to register its definitions.
/// Operator and runtime-owner states keep their own status and detail.
pub(super) async fn mark_waiting_for_mcp_manager(
    registry: &Arc<RwLock<PluginRegistry>>,
    instance: &super::visibility::PluginInstanceKey,
) {
    let mut reg = registry.write().await;
    let Some(row) = reg.get_plugin_instance_mut(instance) else {
        return;
    };
    match row.status {
        PluginStatus::Cold
        | PluginStatus::Starting
        | PluginStatus::Disabled
        | PluginStatus::Blocked(_) => {}
        PluginStatus::Loaded | PluginStatus::Error(_) | PluginStatus::Pending { .. } => {
            *row = row.clone().with_pending(vec!["mcp:manager".into()]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension::{PluginKind, PluginOrigin, PluginRecord};

    #[tokio::test]
    async fn missing_mcp_manager_sets_pending_status_and_operator_detail_together() {
        let registry = Arc::new(RwLock::new(PluginRegistry::new()));
        registry.write().await.register_plugin(PluginRecord::new(
            "w".into(),
            "W".into(),
            PluginKind::Mcp,
            PluginOrigin::Global,
        ));
        let instance = crate::extension::visibility::PluginInstanceKey::global("w");
        mark_waiting_for_mcp_manager(&registry, &instance).await;
        let row = registry.read().await.get_plugin("w").unwrap().clone();
        assert_eq!(
            row.status,
            PluginStatus::Pending {
                waiting_on: vec!["mcp:manager".into()]
            }
        );
        assert_eq!(row.error.as_deref(), Some("waiting on mcp:manager"));

        for status in [
            PluginStatus::Disabled,
            PluginStatus::Blocked("policy".into()),
            PluginStatus::Cold,
            PluginStatus::Starting,
        ] {
            registry.write().await.get_plugin_mut("w").unwrap().status = status.clone();
            mark_waiting_for_mcp_manager(&registry, &instance).await;
            assert_eq!(
                registry.read().await.get_plugin("w").unwrap().status,
                status
            );
        }
    }
}
