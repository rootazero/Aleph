use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::RwLock;

use crate::error::{AlephError, Result};

#[path = "../../../src/mcp/jsonrpc.rs"]
pub(crate) mod jsonrpc;
#[path = "../../../src/mcp/modern/dialect.rs"]
pub mod modern;
#[path = "../../../src/mcp/protocol.rs"]
pub mod protocol;
mod transport;
#[path = "../../../src/mcp/types.rs"]
mod types;

use jsonrpc::{IdGenerator, JsonRpcNotification, JsonRpcRequest};
use protocol::{
    ClientInfo, InitializeParams, InitializeResult, ToolCallParams, ToolCallResult,
    ToolResultContent, ToolsListResult, MCP_LEGACY_PROTOCOL_VERSION,
};
use transport::stdio::StdioTransport;
use types::McpToolResult;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChromeToolCallResult {
    #[serde(flatten)]
    result: ToolCallResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    structured_content: Option<Value>,
}

pub(crate) struct ExternalServerConfig {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub cwd: Option<PathBuf>,
    pub requires_runtime: Option<String>,
    pub timeout_seconds: Option<u64>,
}

pub(crate) struct Tool {
    pub name: String,
    pub description: String,
    pub input_properties: HashSet<String>,
}

struct Connection {
    name: String,
    ids: IdGenerator,
    transport: StdioTransport,
}

impl Connection {
    async fn request<T: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<T> {
        let params = serde_json::to_value(params).map_err(io_error)?;
        let id = self.ids.next();
        let request = if params.is_null() {
            JsonRpcRequest::new(id, method)
        } else {
            JsonRpcRequest::with_params(id, method, params)
        };
        let result = self
            .transport
            .send(&request)
            .await?
            .into_result()
            .map_err(|error| AlephError::IoError(format!("MCP {method}: {}", error.message)))?;
        serde_json::from_value(result).map_err(io_error)
    }
}

pub(crate) struct McpClient {
    connection: RwLock<Option<Arc<Connection>>>,
}

impl McpClient {
    pub fn new() -> Self {
        Self {
            connection: RwLock::new(None),
        }
    }

    pub async fn start_external_server(&self, config: ExternalServerConfig) -> Result<()> {
        if let Some(runtime) = config.requires_runtime.as_deref() {
            which::which(runtime).map_err(io_error)?;
        }
        let transport = StdioTransport::spawn(
            &config.name,
            &config.command,
            &config.args,
            &config.env,
            config.cwd.as_ref(),
        )
        .await?
        .with_timeout(Duration::from_secs(config.timeout_seconds.unwrap_or(60)));
        let connection = Connection {
            name: config.name,
            ids: IdGenerator::new(),
            transport,
        };
        let params = InitializeParams {
            protocol_version: MCP_LEGACY_PROTOCOL_VERSION.into(),
            capabilities: Default::default(),
            client_info: ClientInfo {
                name: "aleph-browser-provider".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
        };
        let _: InitializeResult = connection.request("initialize", params).await?;
        connection
            .transport
            .send_notification(&JsonRpcNotification::new("notifications/initialized"))
            .await?;
        *self.connection.write().await = Some(Arc::new(connection));
        Ok(())
    }

    pub async fn stop_all(&self) -> Result<()> {
        if let Some(connection) = self.connection.write().await.take() {
            connection.transport.close().await?;
        }
        Ok(())
    }

    pub async fn list_tools(&self) -> Vec<Tool> {
        let Some(connection) = self.connection.read().await.clone() else {
            return Vec::new();
        };
        let mut tools = Vec::new();
        let mut seen = HashSet::new();
        let mut params = Value::Null;
        for _ in 0..128 {
            let page: ToolsListResult = match connection.request("tools/list", params).await {
                Ok(page) => page,
                Err(error) => {
                    tracing::warn!(%error, "Chrome MCP tool list failed");
                    return Vec::new();
                }
            };
            tools.extend(page.tools.into_iter().map(|tool| {
                Tool {
                    name: format!("{}:{}", connection.name, tool.name),
                    description: tool.description.unwrap_or_default(),
                    input_properties: tool
                        .input_schema
                        .as_ref()
                        .and_then(|schema| schema.get("properties"))
                        .and_then(Value::as_object)
                        .into_iter()
                        .flat_map(|properties| properties.keys().cloned())
                        .collect(),
                }
            }));
            match page.next_cursor {
                Some(cursor) if seen.insert(cursor.clone()) => params = json!({"cursor": cursor}),
                None => return tools,
                _ => break,
            }
        }
        tracing::warn!("Chrome MCP tool list exceeded pagination limits");
        Vec::new()
    }

    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<McpToolResult> {
        let connection = self.connection.read().await.clone().ok_or_else(|| {
            io_error(io::Error::new(
                io::ErrorKind::NotConnected,
                "MCP transport is closed",
            ))
        })?;
        let name = name
            .strip_prefix(&format!("{}:", connection.name))
            .ok_or_else(|| {
                AlephError::IoError("Chrome MCP tool has an invalid server qualifier".into())
            })?;
        let response: ChromeToolCallResult = connection
            .request(
                "tools/call",
                ToolCallParams {
                    name: name.into(),
                    arguments: Some(arguments),
                },
            )
            .await?;
        if response.result.is_error == Some(true) {
            let text = response
                .result
                .content
                .into_iter()
                .filter_map(|block| match block {
                    ToolResultContent::Text { text } => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Ok(McpToolResult::error(text));
        }
        Ok(McpToolResult::success(
            serde_json::to_value(response).map_err(io_error)?,
        ))
    }
}

fn io_error(error: impl std::fmt::Display) -> AlephError {
    AlephError::IoError(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_tool_response_keeps_text_and_structured_content() {
        let reply = json!({
            "content": [{ "type": "text", "text": "## Pages" }],
            "structuredContent": { "pages": [{ "id": 7, "url": "about:blank", "selected": true }] }
        });
        let decoded: ChromeToolCallResult = serde_json::from_value(reply.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), reply);
    }
}
