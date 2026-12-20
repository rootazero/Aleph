use crate::capability::{
    collaboration::source_registration, provider::ProviderHandle,
    provider_registry::ProviderRegistration,
};
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse};
pub(crate) fn owns(method: &str) -> bool {
    method.starts_with("swarm.")
}
pub(crate) fn registration(provider: ProviderHandle) -> ProviderRegistration {
    source_registration("swarm", provider, owns, "swarm_change", &["tasks"])
}
pub async fn preview(request: JsonRpcRequest) -> JsonRpcResponse {
    JsonRpcResponse::success(
        request.id,
        serde_json::json!({"budget":super::Budget::default()}),
    )
}
