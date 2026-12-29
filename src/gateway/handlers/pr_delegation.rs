use crate::{
    gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS},
    tasks::pr_delegation::control::{failure, invoke_rpc},
};

pub(crate) async fn handle_manage(request: JsonRpcRequest) -> JsonRpcResponse {
    let id = request.id;
    let invalid =
        || JsonRpcResponse::error(id.clone(), INVALID_PARAMS, "Invalid PR delegation request");
    if request.method != "pr.delegation.manage" || id.as_ref().is_none_or(|v| v.is_null()) {
        return invalid();
    }
    let Some(op) = request.params.and_then(|p| serde_json::from_value(p).ok()) else {
        return invalid();
    };
    let reply = invoke_rpc(op).await.unwrap_or_else(failure);
    match serde_json::to_value(reply) {
        Ok(value) => JsonRpcResponse::success(id, value),
        Err(_) => JsonRpcResponse::error(id, INTERNAL_ERROR, "PR delegation is unavailable"),
    }
}
