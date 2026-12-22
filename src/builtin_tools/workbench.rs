//! Tool arguments contain document data only. The dispatcher supplies the turn.
use crate::{gateway::session_store::SessionStore, sync_primitives::Arc, tools::AlephTool};
#[derive(Clone)]
pub struct WorkbenchTool(pub Option<Arc<dyn SessionStore>>);
#[async_trait::async_trait]
impl AlephTool for WorkbenchTool {
    const NAME: &'static str = "workspace_document";
    const DESCRIPTION: &'static str = concat!(
        "Session sheets, documents and surfaces. Create at revision '0', edit last read revision. Reuse request_id only for identical retries or receipts. ",
        "Import session artifact_id or export revision for artifact_id (markdown documents, csv sheets, html export either). ",
        "Put_block upserts unique IDs. Copy_grid snapshots current sheet with new IDs; read before edit_grid. Set_cell is literal. Paste string, {number: decimal string} or {formula: =SUM(A1:B2)} rows. Read cells for display, sources for inputs. Zero-based indices. ",
        "Surface v1: form/dashboard, <=256 unique ASCII alphanumeric/-/_ IDs, one placement each, depth <=8. Reference current sheets or read-only simulations. Start complete=false, append_components then finish_surface. Set_input/move_component after finish. Refresh_reference pins an existing source ID to an explicit newer revision. Button fields name inputs or design selections. Writes never send."
    );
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
