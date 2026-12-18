//! Tool arguments contain document data only. The dispatcher supplies the turn.
use crate::{gateway::session_store::SessionStore, sync_primitives::Arc, tools::AlephTool};
#[derive(Clone)]
pub struct WorkbenchTool(pub Option<Arc<dyn SessionStore>>);
#[async_trait::async_trait]
impl AlephTool for WorkbenchTool {
    const NAME: &'static str = "workspace_document";
    const DESCRIPTION:&'static str="List, get, create or edit sheets in this turn's session. Use revision '0' for creation. Apply edits against the last read revision. Reuse the request ID only for an identical retry or receipt lookup.";
    type Args = crate::workbench::Command;
    type Output = serde_json::Value;
    async fn call(&self, args: Self::Args) -> crate::error::Result<Self::Output> {
        let store = self
            .0
            .clone()
            .ok_or_else(|| crate::error::AlephError::tool("workbench unavailable"))?;
        crate::gateway::handlers::workbench::agent(store, args)
            .await
            .map_err(|e| crate::error::AlephError::tool(e.to_string()))
    }
}
