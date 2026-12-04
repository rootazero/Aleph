//! Native Desktop IPC adapter for the owner-scoped Browser Provider workspace.

use aleph_browser_provider_ipc::{Reply, Request};
use aleph_protocol::browser_workspace::{WorkspaceRequest, BROWSER_WORKSPACE_METHOD};

use super::GatewayServer;
use crate::gateway::browser_provider::BrowserProviderRuntime;
use crate::gateway::caller_identity::current_local_desktop_owner;
use crate::gateway::protocol::{
    JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS, PERMISSION_DENIED,
};

impl GatewayServer {
    /// Install the Desktop workspace independently of Agent execution providers.
    pub fn install_browser_workspace(&mut self, runtime: BrowserProviderRuntime) {
        self.handlers_mut()
            .register(BROWSER_WORKSPACE_METHOD, move |request| {
                let runtime = runtime.clone();
                async move { execute(request, runtime).await }
            });
    }
}

async fn execute(request: JsonRpcRequest, runtime: BrowserProviderRuntime) -> JsonRpcResponse {
    let id = request.id;
    let Some(principal) = current_local_desktop_owner() else {
        return JsonRpcResponse::error(id, PERMISSION_DENIED, "desktop owner required");
    };
    let Some(operation) = request
        .params
        .and_then(|p| serde_json::from_value::<WorkspaceRequest>(p).ok())
    else {
        return JsonRpcResponse::error(id, INVALID_PARAMS, "invalid browser workspace request");
    };
    let lease = match runtime.ensure_ready().await {
        Ok(lease) => lease,
        Err(error) => return JsonRpcResponse::error(id, INTERNAL_ERROR, error.to_string()),
    };
    match runtime
        .execute(
            &lease,
            Request::Workspace {
                principal,
                operation,
            },
        )
        .await
    {
        Ok(Reply::Workspace { result }) => JsonRpcResponse::success(
            id,
            serde_json::to_value(result).expect("workspace reply serializes"),
        ),
        Ok(Reply::Failed { disposition, error }) => JsonRpcResponse::error_with_data(
            id,
            INTERNAL_ERROR,
            error.detail,
            serde_json::json!({ "disposition": disposition, "kind": error.kind }),
        ),
        Ok(_) => JsonRpcResponse::error(id, INTERNAL_ERROR, "unexpected browser provider reply"),
        Err(error) => JsonRpcResponse::error(id, INTERNAL_ERROR, error.to_string()),
    }
}
