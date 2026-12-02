//! Passive MCP server inventory for Gateway diagnostics.

use serde_json::json;

use super::super::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR};
use crate::mcp::manager::McpManagerHandle;

pub async fn handle_list(request: JsonRpcRequest, handle: McpManagerHandle) -> JsonRpcResponse {
    match handle.list_servers().await {
        Ok(servers) => JsonRpcResponse::success(request.id, json!({ "servers": servers })),
        Err(e) => JsonRpcResponse::error(request.id, INTERNAL_ERROR, e.to_string()),
    }
}
