//! A model can link Core observations, never create evidence or authorize a request.
use crate::tools::AlephTool;

#[derive(Clone)]
pub struct ResearchTool;

#[async_trait::async_trait]
impl AlephTool for ResearchTool {
    const NAME: &'static str = "research_contribute";
    const DESCRIPTION: &'static str = "Research mode only. Inspect the active study for Core IDs. Add a question, record a finding with observed dependencies and counterevidence, propose an experiment only on explicit request, or render a report. Use insufficient for gaps. A lead is not evidence. Wait for user approval in the research pane when requested.";
    type Args = crate::research::Contribution;
    type Output = serde_json::Value;

    async fn call(&self, args: Self::Args) -> crate::error::Result<Self::Output> {
        crate::research::contribute(args).map_err(crate::error::AlephError::tool)
    }
}
