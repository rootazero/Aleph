//! Administrator RPC adapters for durable capability settings.

use aleph_protocol::capability_settings::CapabilitySettingsList;
use serde_json::json;
use std::sync::Arc;

use crate::capability::settings::{self, SettingError};
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::protocol::{
    JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, RESOURCE_NOT_FOUND, REVISION_CONFLICT,
};
use crate::ConfigPatcher;

use super::parse_params;

pub(crate) async fn list(req: JsonRpcRequest, patcher: Arc<ConfigPatcher>) -> JsonRpcResponse {
    let items = settings::list(&patcher).await;
    JsonRpcResponse::success(req.id, json!(CapabilitySettingsList { items }))
}

pub(crate) async fn set(
    mut req: JsonRpcRequest,
    patcher: Arc<ConfigPatcher>,
    event_bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    // Gateway handles the transport key before the strict settings DTO is parsed.
    if let Some(fields) = req
        .params
        .as_mut()
        .and_then(serde_json::Value::as_object_mut)
    {
        fields.remove("idempotency_key");
    }
    let edit = match parse_params(&req) {
        Ok(edit) => edit,
        Err(response) => return response,
    };
    match settings::set(&patcher, &event_bus, edit).await {
        Ok(receipt) => JsonRpcResponse::success(req.id, json!(receipt)),
        Err(SettingError::Unknown) => JsonRpcResponse::error_with_data(
            req.id,
            RESOURCE_NOT_FOUND,
            "Unknown capability setting",
            json!({"kind": "unknown_setting"}),
        ),
        Err(SettingError::Conflict) => JsonRpcResponse::error_with_data(
            req.id,
            REVISION_CONFLICT,
            "Capability setting has changed. Refresh it before trying again.",
            json!({"kind": "revision_conflict"}),
        ),
        Err(SettingError::Save(error)) => JsonRpcResponse::error_with_data(
            req.id,
            INTERNAL_ERROR,
            error.to_string(),
            json!({"kind": "save_failed"}),
        ),
    }
}
