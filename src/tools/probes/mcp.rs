//! `McpServerProbe` — gates an MCP-backed tool by the underlying server's
//! transport liveness.
//!
//! Reads the exact provider binding's committed readiness.

use std::borrow::Cow;

use async_trait::async_trait;

use crate::tool_metadata::{HealthReason, ProbeResult, ToolHealthProbe};

use crate::mcp::manager::McpBinding;

pub struct McpServerProbe {
    binding: McpBinding,
    server_id: String,
}

impl McpServerProbe {
    pub(crate) fn from_binding(binding: McpBinding, server_id: impl Into<String>) -> Self {
        Self {
            binding,
            server_id: server_id.into(),
        }
    }
}

#[async_trait]
impl ToolHealthProbe for McpServerProbe {
    async fn probe(&self) -> ProbeResult {
        let alive = self.binding.is_ready();
        if alive {
            ProbeResult::Healthy
        } else {
            ProbeResult::Unhealthy {
                reason: HealthReason::DependencyDown(Cow::Owned(format!(
                    "mcp server '{}' transport down",
                    self.server_id
                ))),
                retry_after: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn probe_reports_unhealthy_before_catalog_commit() {
        let binding = crate::mcp::manager::test_support::unready_binding("ghost");
        let probe = McpServerProbe::from_binding(binding, "ghost");
        match probe.probe().await {
            ProbeResult::Unhealthy { reason, .. } => match reason {
                HealthReason::DependencyDown(msg) => {
                    assert!(msg.contains("ghost"));
                    assert!(msg.contains("transport down"));
                }
                other => panic!("expected DependencyDown, got {other:?}"),
            },
            ProbeResult::Healthy => panic!("expected Unhealthy for unknown server"),
        }
    }
}
