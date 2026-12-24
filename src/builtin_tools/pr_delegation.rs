use crate::{
    error::{AlephError, Result},
    tasks::pr_delegation::control::{invoke_tool, ToolOperation},
    tools::AlephTool,
};
use aleph_protocol::pr_delegation::Reply;
use async_trait::async_trait;

#[derive(Clone)]
pub(crate) struct PrDelegationTool;

#[async_trait]
impl AlephTool for PrDelegationTool {
    const NAME: &'static str = "pr_delegation";
    const DESCRIPTION: &'static str = "Draft a PR check delegation for the current conversation or get its owner's redacted status by ID. Only the owner can confirm in Panel under Scheduled tasks / PR delegations.";
    type Args = ToolOperation;
    type Output = Reply;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        invoke_tool(args)
            .await
            .map_err(|_| AlephError::tool("PR delegation is unavailable".to_string()))
    }
}
