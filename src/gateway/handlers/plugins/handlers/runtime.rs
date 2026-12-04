use serde::Deserialize;
use serde_json::json;

use super::super::current_plugin_access;
use super::super::types::{CallToolParams, ReloadPluginParams};
use super::manage::plugin_target_error_response;
use crate::extension::plugin_target::PluginTarget;
use crate::gateway::handlers::parse_params;
use crate::gateway::handlers::plugins::handlers::get_extension_manager;
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR};

/// Call a tool on a loaded runtime plugin
///
/// This handler invokes a tool handler registered by a Node.js or WASM plugin.
/// The plugin must be mounted (enabled) — WASM modules load at mount.
///
/// # Params
/// - `pluginId`: Plugin that provides the tool
/// - `handler`: Handler function name
/// - `args`: JSON arguments to pass to the tool
///
/// # Returns
/// - `result`: The tool's return value
///
/// # Errors
/// - `INTERNAL_ERROR`: Extension manager not initialized or tool call failed
/// - `INVALID_PARAMS`: Missing or invalid parameters
pub async fn handle_call_tool(request: JsonRpcRequest) -> JsonRpcResponse {
    let params: CallToolParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    // Get the extension manager from global state
    let manager = match get_extension_manager() {
        Ok(m) => m,
        Err(e) => return e.with_id(request.id),
    };

    let target = PluginTarget::from_fields(params.plugin_id, params.selector);
    let access = match current_plugin_access() {
        crate::extension::plugin_target::PluginAccess::LocalOperator => {
            crate::extension::plugin_target::PluginAccess::global()
        }
        access => access,
    };
    let instance = match manager.resolve_plugin_target(&target, &access).await {
        Ok(instance) => instance,
        Err(error) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Tool call failed: {error}"),
            );
        }
    };
    let result = match manager
        .invoke_native_plugin_command(&instance, &access, &params.handler, params.args.clone())
        .await
    {
        Some(result) => result,
        None => manager
            .call_plugin_tool_at(&instance.runtime_key(), &params.handler, params.args)
            .await
            .map_err(Into::into),
    };
    match result {
        Ok(result) => JsonRpcResponse::success(request.id, json!({ "result": result })),
        Err(e) => {
            JsonRpcResponse::error(request.id, INTERNAL_ERROR, format!("Tool call failed: {e}"))
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallAgentParams {
    selector: String,
    prompt: String,
}

/// Invoke the scoped Agent capability of an explicitly approved native plugin.
pub async fn handle_call_agent(request: JsonRpcRequest) -> JsonRpcResponse {
    let params: CallAgentParams = match parse_params(&request) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let manager = match get_extension_manager() {
        Ok(manager) => manager,
        Err(response) => return response.with_id(request.id),
    };
    let access = match current_plugin_access() {
        crate::extension::plugin_target::PluginAccess::LocalOperator => {
            crate::extension::plugin_target::PluginAccess::global()
        }
        access => access,
    };
    let target = PluginTarget::Exact(params.selector);
    let instance = match manager.resolve_plugin_target(&target, &access).await {
        Ok(instance) => instance,
        Err(error) => return plugin_target_error_response(request.id, error),
    };
    match manager
        .invoke_native_dsh_agent(&instance, &access, params.prompt)
        .await
    {
        Ok(result) => JsonRpcResponse::success(request.id, json!({"result": result})),
        Err(error) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Agent call failed: {error}"),
        ),
    }
}

/// Hot-reload a plugin by ID.
///
/// Unregisters all existing capabilities, re-parses the manifest from disk,
/// and re-registers updated capabilities. Useful for development and live
/// updates without restarting the server.
///
/// # Params
/// - `pluginId`: ID of the plugin to reload
///
/// # Returns
/// - `ok`: true if successful
/// - `pluginId`: the reloaded plugin's ID
///
/// # Errors
/// - `INTERNAL_ERROR`: Extension manager not initialized, plugin not found, or reload failed
/// - `INVALID_PARAMS`: Missing pluginId
pub async fn handle_reload(request: JsonRpcRequest) -> JsonRpcResponse {
    let params: ReloadPluginParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let manager = match get_extension_manager() {
        Ok(m) => m,
        Err(e) => return e.with_id(request.id),
    };

    let target = PluginTarget::from_fields(params.plugin_id, params.selector);
    let (instance, result) = match manager
        .reload_plugin_target(&target, &current_plugin_access())
        .await
    {
        Ok(result) => result,
        Err(error) => return plugin_target_error_response(request.id, error),
    };
    match result {
        Ok(status) => JsonRpcResponse::success(
            request.id,
            json!({ "ok": true, "pluginId": instance.plugin_id, "selector": instance.selector(), "scope_kind": instance.scope.kind_label(), "status": status.label() }),
        ),
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to reload plugin: {e}"),
        ),
    }
}
