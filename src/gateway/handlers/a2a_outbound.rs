//! Admin RPCs for inspecting and stopping the release-paired A2A provider.

use std::sync::Arc;

use serde_json::json;

use super::HandlerRegistry;
use crate::a2a::provider::A2AProviderRuntime;
use crate::gateway::protocol::JsonRpcResponse;

pub fn register(registry: &mut HandlerRegistry, runtime: Arc<A2AProviderRuntime>) {
    let status = runtime.clone();
    registry.register("a2a.outbound.status", move |req| {
        let runtime = status.clone();
        async move { JsonRpcResponse::success(req.id, json!(runtime.status().await)) }
    });
    registry.register("a2a.outbound.stop", move |req| {
        let runtime = runtime.clone();
        async move {
            runtime.stop().await;
            JsonRpcResponse::success(req.id, json!({"stopped": true}))
        }
    });
}
