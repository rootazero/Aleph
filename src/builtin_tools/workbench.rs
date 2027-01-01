//! The dispatcher supplies turn identity for both document and inline answer calls.
use crate::{gateway::session_store::SessionStore, sync_primitives::Arc, tools::AlephTool};
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkbenchArgs {
    PresentAnswer {
        block: aleph_protocol::workbench::answer::AnswerBlock,
    },
    #[serde(untagged)]
    Document(crate::workbench::Command),
}

#[derive(Clone)]
pub struct WorkbenchTool(pub Option<Arc<dyn SessionStore>>);
#[async_trait::async_trait]
impl AlephTool for WorkbenchTool {
    const NAME: &'static str = "workspace_document";
    const DESCRIPTION: &'static str = concat!(
        "Sheets, documents and surfaces (list with include_catalog=true for keys and catalog_versions, v2 only if listed this turn). Create at revision '0', edit last read revision. Reuse request_id only for identical retries or receipts. ",
        "Import/export artifact_id (markdown documents, csv sheets, html export either). Put_block upserts IDs. Copy_grid snapshots with new IDs; read before edit_grid. Set_cell is literal. Paste string, {number: decimal string} or {formula: =SUM(A1:B2)} rows. Read display cells and input sources. Zero-based. ",
        "Use publish_application only on an authorized live root turn that negotiated workspace apps. Key kind application, base_revision '0' for new apps. Bundle entry index.html, assets map paths to {media_type (text/html, text/css, text/javascript), content}. Publish never runs the app or confirms actions. ",
        "Default v1. V2 adds embeds and present_answer (inline cumulative block, finish with complete=true). Never upgrade. Form/dashboard: <=256 unique ASCII alphanumeric/-/_ IDs, one placement each, omit parent for roots, depth <=8. Start complete=false, append_components then finish_surface. Set_input/move_component after finish. Refresh_reference pins a newer same-source revision. Buttons name inputs or design selections. Writes never send."
    );
    type Args = WorkbenchArgs;
    type Output = serde_json::Value;
    async fn call(&self, args: Self::Args) -> crate::error::Result<Self::Output> {
        let store = self
            .0
            .clone()
            .ok_or_else(|| crate::error::AlephError::tool("workbench unavailable"))?;
        match args {
            WorkbenchArgs::Document(command) => {
                crate::gateway::handlers::workbench::agent(store, command).await
            }
            WorkbenchArgs::PresentAnswer { block } => {
                crate::gateway::handlers::workbench::present_answer(store, block).await
            }
        }
        .map_err(|e| crate::error::AlephError::tool(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn present_answer_is_tool_only_and_cannot_supply_authority() {
        let frame = json!({"action":"present_answer","block":{
            "catalog_version":2,"id":"a","fallback":"answer","complete":true,
            "layout":[{"id":"t"}],"components":[{"type":"text","id":"t","text":"hello"}],
            "inputs":{},"series":[]}});
        assert!(matches!(
            serde_json::from_value::<WorkbenchArgs>(frame.clone()),
            Ok(WorkbenchArgs::PresentAnswer { .. })
        ));
        let args: WorkbenchArgs = serde_json::from_str(&frame.to_string()).unwrap();
        assert_eq!(serde_json::to_value(args).unwrap(), frame);
        let mut positional = frame.clone();
        positional["block"]["layout"][0] = json!(["t", null]);
        assert!(serde_json::from_value::<WorkbenchArgs>(positional).is_err());
        assert!(serde_json::from_value::<crate::workbench::Command>(frame.clone()).is_err());
        for key in [
            "subject",
            "permission",
            "session",
            "session_instance",
            "run_id",
            "message_id",
            "revision",
        ] {
            let mut forged = frame.clone();
            forged[key] = json!("forged");
            assert!(
                serde_json::from_value::<WorkbenchArgs>(forged).is_err(),
                "{key}"
            );
        }
        let list = json!({"action":"list","session":"s"});
        let args = serde_json::from_value::<WorkbenchArgs>(list.clone()).unwrap();
        assert_eq!(serde_json::to_value(args).unwrap(), list);
    }
}
