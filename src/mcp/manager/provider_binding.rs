//! Typed operations on an exact outbound MCP connection generation.

use std::{collections::HashMap, time::Duration};

use aleph_mcp_provider_ipc::{
    CatalogSnapshot, ConnectionKey, Diagnosis, Request, Response, WireFailure,
};
use serde_json::Value;
use tokio::time::Instant;

use super::{provider_catalog::BindingCatalog, provider_definitions::DefinitionOwner};
use crate::{
    extension::plugin_target::PluginAccess,
    gateway::mcp_provider::ProviderSession,
    mcp::{
        prompts::{McpPrompt, PromptResult},
        resources::ResourceContent,
        types::{McpResource, McpResourceTemplate, McpTool, McpToolResult},
    },
    sync_primitives::Arc,
};

/// Remote operations are bound to an exact Core admission and provider session.
/// Keeping a binding across a catalog update or server stop does not grant
/// access to anything removed from the live directory or its scope.
#[derive(Clone)]
pub struct McpBinding {
    pub(super) catalog: Arc<BindingCatalog>,
    pub(super) session: ProviderSession,
    pub(super) owner: DefinitionOwner,
    pub(super) inline_alias: Option<String>,
    pub(super) timeout: Duration,
}

impl McpBinding {
    pub fn key(&self) -> &ConnectionKey {
        self.catalog.key()
    }

    pub fn is_retired(&self) -> bool {
        self.session.is_closed() || self.catalog.is_retired() || self.owner.is_revoked()
    }

    pub(crate) fn timeout_seconds(&self) -> u64 {
        self.timeout.as_secs()
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.readable_catalog().is_some()
    }

    pub(crate) fn allows(&self, access: &PluginAccess) -> bool {
        self.owner.allows(access) && !self.is_retired()
    }

    pub(crate) fn inline_alias(&self) -> Option<&str> {
        self.inline_alias.as_deref()
    }

    fn readable_catalog(&self) -> Option<Arc<CatalogSnapshot>> {
        if self.is_retired() || !self.owner.can_read_catalog() {
            return None;
        }
        self.catalog.ready()
    }

    pub fn list_tools(&self) -> Vec<McpTool> {
        self.readable_catalog()
            .map_or_else(Vec::new, |snapshot| snapshot.tools.clone())
    }

    pub fn list_resources(&self) -> Vec<McpResource> {
        self.readable_catalog()
            .map_or_else(Vec::new, |snapshot| snapshot.resources.clone())
    }

    pub fn list_resource_templates(&self) -> Vec<McpResourceTemplate> {
        self.readable_catalog()
            .map_or_else(Vec::new, |snapshot| snapshot.resource_templates.clone())
    }

    pub fn list_prompts(&self) -> Vec<McpPrompt> {
        self.readable_catalog()
            .map_or_else(Vec::new, |snapshot| snapshot.prompts.clone())
    }

    pub(crate) async fn call_tool(
        &self,
        access: &PluginAccess,
        name: &str,
        arguments: Value,
    ) -> Result<McpToolResult, WireFailure> {
        let snapshot = self
            .catalog
            .ready()
            .filter(|_| self.allows(access))
            .ok_or(unavailable())?;
        let tool = snapshot
            .tools
            .iter()
            .find(|tool| tool.name == name || self.without_server_prefix(&tool.name) == name)
            .ok_or(unavailable())?;
        match self
            .request(
                &snapshot,
                Request::CallTool {
                    key: self.key().clone(),
                    name: tool.name.clone(),
                    arguments,
                },
            )
            .await?
        {
            Response::CallTool { content } => Ok(McpToolResult::success(content)),
            _ => Err(unexpected_response()),
        }
    }

    pub(crate) async fn read_resource(
        &self,
        access: &PluginAccess,
        uri: &str,
    ) -> Result<ResourceContent, WireFailure> {
        let snapshot = self
            .catalog
            .ready()
            .filter(|_| self.allows(access))
            .ok_or(unavailable())?;
        if snapshot.resource_templates.is_empty()
            && !snapshot.resources.iter().any(|resource| {
                resource.uri == uri || self.without_server_prefix(&resource.uri) == uri
            })
        {
            return Err(unavailable());
        }
        match self
            .request(
                &snapshot,
                Request::ReadResource {
                    key: self.key().clone(),
                    uri: uri.to_owned(),
                },
            )
            .await?
        {
            Response::ReadResource { content } => Ok(content),
            _ => Err(unexpected_response()),
        }
    }

    pub(crate) async fn get_prompt(
        &self,
        access: &PluginAccess,
        name: &str,
        arguments: Option<HashMap<String, Value>>,
    ) -> Result<PromptResult, WireFailure> {
        let snapshot = self
            .catalog
            .ready()
            .filter(|_| self.allows(access))
            .ok_or(unavailable())?;
        let prompt = snapshot
            .prompts
            .iter()
            .find(|prompt| prompt.name == name || self.without_server_prefix(&prompt.name) == name)
            .ok_or(unavailable())?;
        match self
            .request(
                &snapshot,
                Request::GetPrompt {
                    key: self.key().clone(),
                    name: prompt.name.clone(),
                    arguments,
                },
            )
            .await?
        {
            Response::GetPrompt { result } => Ok(result),
            _ => Err(unexpected_response()),
        }
    }

    fn without_server_prefix<'a>(&self, value: &'a str) -> &'a str {
        value
            .strip_prefix(&self.key().server_id)
            .and_then(|suffix| suffix.strip_prefix(':'))
            .unwrap_or(value)
    }

    async fn request(
        &self,
        expected: &Arc<CatalogSnapshot>,
        request: Request,
    ) -> Result<Response, WireFailure> {
        // The transport owns the dispatch boundary. Once submission starts,
        // cancelling on retirement cannot establish whether a tool executed.
        if self.owner.is_revoked()
            || !self
                .catalog
                .ready()
                .is_some_and(|snapshot| Arc::ptr_eq(&snapshot, expected))
        {
            return Err(unavailable());
        }
        tokio::select! {
            biased;
            () = self.catalog.retired() => Err(WireFailure::OutcomeUnknown {
                diagnosis: Diagnosis::Cancelled,
            }),
            () = self.owner.wait_revoked() => Err(WireFailure::OutcomeUnknown {
                diagnosis: Diagnosis::Cancelled,
            }),
            reply = self.session.request(request, Instant::now() + self.timeout) => reply,
        }
    }
}

fn unavailable() -> WireFailure {
    WireFailure::NotDispatched {
        diagnosis: Diagnosis::ConnectionUnavailable,
    }
}

fn unexpected_response() -> WireFailure {
    WireFailure::OutcomeUnknown {
        diagnosis: Diagnosis::ProtocolError,
    }
}
