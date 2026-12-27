use crate::{
    error::Result,
    tasks::pr_delegation::control::{failure, invoke_tool, ToolOperation},
    tools::AlephTool,
};
use aleph_protocol::pr_delegation::Reply;
use async_trait::async_trait;

#[derive(Clone)]
pub(crate) struct PrDelegationTool;

#[async_trait]
impl AlephTool for PrDelegationTool {
    const NAME: &'static str = "pr_delegation";
    const DESCRIPTION: &'static str = "Draft a PR check delegation for personal confirmation or inspect its status. Only the owner can authorize it in Scheduled tasks.";
    type Args = ToolOperation;
    type Output = Reply;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        Ok(invoke_tool(args).await.unwrap_or_else(failure))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::{BuiltinToolRegistry, ToolRegistry};

    #[tokio::test]
    async fn unmounted_registry_cannot_dispatch_a_valid_pr_delegation_request() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let registry = BuiltinToolRegistry::with_config(Default::default())
            .await
            .unwrap();
        assert!(registry.get_tool(PrDelegationTool::NAME).is_none());
        let request = serde_json::json!({"action":"get", "delegation_id":"unknown"});
        assert!(serde_json::from_value::<ToolOperation>(request.clone()).is_ok());
        let error = registry
            .execute_tool(PrDelegationTool::NAME, request)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Unknown tool"));
    }
}
