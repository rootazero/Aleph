use std::{sync::Arc, time::Duration};

use aleph_mcp_provider_ipc::Diagnosis;
use async_trait::async_trait;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::{
    error::{EngineError, Result},
    jsonrpc::{JsonRpcNotification, JsonRpcRequest, JsonRpcResponse},
    modern::McpDialect,
    sampling::SamplingHandler,
};

mod process;
mod remote;
mod secret_env;
mod stdio;

pub(crate) use remote::{RemoteTransport, preflight};
pub(crate) use stdio::StdioTransport;

#[async_trait]
pub(crate) trait McpTransport: Send + Sync {
    async fn send_request(&self, request: &JsonRpcRequest) -> Result<JsonRpcResponse> {
        self.send_request_with_headers(request, &[]).await
    }
    async fn send_request_with_headers(
        &self,
        request: &JsonRpcRequest,
        headers: &[(String, String)],
    ) -> Result<JsonRpcResponse>;
    async fn send_notification(&self, notification: &JsonRpcNotification) -> Result<()>;
    async fn close(&self) -> Result<()>;
    fn mirrors_param_headers(&self) -> bool {
        false
    }
    fn set_dialect(&self, _dialect: &McpDialect) {}
}

#[derive(Clone)]
pub(crate) struct Events {
    pub changed: Arc<Notify>,
    pub lost: CancellationToken,
    pub sampling: Option<Arc<SamplingHandler>>,
    pub timeout: Duration,
}

impl Events {
    fn notification(&self, method: &str) {
        if matches!(
            method,
            "notifications/tools/list_changed"
                | "notifications/resources/list_changed"
                | "notifications/prompts/list_changed"
        ) {
            self.changed.notify_one();
        }
    }

    async fn reply(&self, message: Value) -> Value {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let method = message.get("method").and_then(Value::as_str);
        if method == Some("ping") {
            return json!({"jsonrpc":"2.0", "id":id, "result":{}});
        }
        if method == Some("sampling/createMessage")
            && let Some(handler) = &self.sampling
        {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            let result = tokio::time::timeout(self.timeout, handler.sample(params)).await;
            return match result {
                Ok(Ok(response)) => json!({"jsonrpc":"2.0", "id":id, "result":response}),
                _ => {
                    json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32603, "message":"Sampling request failed"}})
                }
            };
        }
        json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32601, "message":"Method unavailable"}})
    }
}

fn result_message(value: Value, id: u64) -> Result<JsonRpcResponse> {
    let response: JsonRpcResponse = serde_json::from_value(value).map_err(|_| malformed())?;
    if response.jsonrpc != "2.0"
        || response.id != Some(id)
        || response.result.is_some() == response.error.is_some()
    {
        return Err(malformed());
    }
    Ok(response)
}

fn malformed() -> EngineError {
    EngineError::Transport(Diagnosis::ProtocolError)
}

pub(crate) fn header_map(values: impl IntoIterator<Item = (String, String)>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (name, value) in values {
        let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| EngineError::Local(Diagnosis::InvalidRequest))?;
        let mut value = reqwest::header::HeaderValue::from_str(&value)
            .map_err(|_| EngineError::Local(Diagnosis::InvalidRequest))?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    Ok(headers)
}
