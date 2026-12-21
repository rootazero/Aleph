//! Tool arguments contain document data only. The dispatcher supplies the turn.
use crate::{gateway::session_store::SessionStore, sync_primitives::Arc, tools::AlephTool};
#[derive(Clone)]
pub struct WorkbenchTool(pub Option<Arc<dyn SessionStore>>);
#[async_trait::async_trait]
impl AlephTool for WorkbenchTool {
    const NAME: &'static str = "workspace_document";
    const DESCRIPTION:&'static str="Simulation snapshots are read-only. Import a session artifact_id (markdown into a document or csv into a sheet) with a fresh key and request_id. Export a saved revision by key, revision, request_id and format (markdown for documents, csv for sheets, html for either). Use the returned artifact_id. List, get, create or edit sheets and documents (body kind document, ordered blocks with unique IDs). Put_block replaces or appends a block. Copy_grid appends a snapshot from the specified current sheet revision with new IDs. Read it before using edit_grid with sheet edits in this turn's session. Use revision '0' for creation. Set_cell writes literal text. Paste values are rows of strings, {number: decimal string} or {formula: =A1+SUM(B1:B2)}. Read cells for display and sources for typed inputs. Insert at zero-based indices. Apply edits against the last read revision. Reuse the request ID only for an identical retry or receipt lookup.";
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
