//! A live MCP connection during migration to the provider process.

use std::collections::HashMap;

use serde_json::Value;

use crate::{
    error::{AlephError, Result},
    extension::plugin_target::PluginAccess,
    mcp::{
        prompts::PromptResult, types::McpResourceTemplate, McpPrompt, McpResource, McpTool,
        ResourceContent,
    },
};

use super::McpBinding;
#[cfg(test)]
use crate::{mcp::McpClient, sync_primitives::Arc};

#[derive(Clone)]
pub(crate) enum McpConnection {
    #[cfg(test)]
    Legacy(Arc<McpClient>),
    Provider(McpBinding),
}

impl McpConnection {
    pub(crate) fn is_retired(&self) -> bool {
        match self {
            #[cfg(test)]
            Self::Legacy(client) => client.is_retired(),
            Self::Provider(binding) => binding.is_retired(),
        }
    }

    pub(crate) async fn is_ready(&self, server_id: &str) -> bool {
        match self {
            #[cfg(test)]
            Self::Legacy(client) => {
                client.check_server_health().await.get(server_id) == Some(&true)
            }
            Self::Provider(binding) => binding.is_ready(),
        }
    }

    pub(crate) async fn list_tools(&self) -> Vec<McpTool> {
        match self {
            #[cfg(test)]
            Self::Legacy(client) => client.list_tools().await,
            Self::Provider(binding) => binding.list_tools(),
        }
    }

    pub(crate) async fn list_resources(&self) -> Vec<McpResource> {
        match self {
            #[cfg(test)]
            Self::Legacy(client) => client.list_resources().await,
            Self::Provider(binding) => binding.list_resources(),
        }
    }

    pub(crate) async fn list_resource_templates(&self) -> Vec<McpResourceTemplate> {
        match self {
            #[cfg(test)]
            Self::Legacy(client) => client.list_resource_templates().await,
            Self::Provider(binding) => binding.list_resource_templates(),
        }
    }

    pub(crate) async fn list_prompts(&self) -> Vec<McpPrompt> {
        match self {
            #[cfg(test)]
            Self::Legacy(client) => client.list_prompts().await,
            Self::Provider(binding) => binding.list_prompts(),
        }
    }

    pub(crate) async fn read_resource(&self, uri: &str) -> Result<ResourceContent> {
        match self {
            #[cfg(test)]
            Self::Legacy(client) => client.read_resource(uri).await,
            Self::Provider(binding) => binding
                .read_resource(&PluginAccess::for_run(), uri)
                .await
                .map_err(|failure| AlephError::other(failure.to_string())),
        }
    }

    pub(crate) async fn get_prompt(
        &self,
        name: &str,
        arguments: Option<HashMap<String, Value>>,
    ) -> Result<PromptResult> {
        match self {
            #[cfg(test)]
            Self::Legacy(client) => client.get_prompt(name, arguments).await,
            Self::Provider(binding) => binding
                .get_prompt(&PluginAccess::for_run(), name, arguments)
                .await
                .map_err(|failure| AlephError::other(failure.to_string())),
        }
    }
}
