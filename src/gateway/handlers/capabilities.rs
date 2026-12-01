//! Capability discovery over the gateway JSON-RPC face.

use super::{
    parse_params, JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS,
    SERVICE_UNAVAILABLE,
};
use crate::capability::descriptor::{CapabilityDescriptor, CapabilityFacet};
use crate::capability::facade::{Scope, Zahir};
use crate::gateway::protocol::PERMISSION_DENIED;
use aleph_protocol::capability::{
    CapabilityDescribeParams, CapabilityDescription, PtyInvokeParams,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

/// Describe mounted capability records and their canonical schemas.
pub async fn handle(request: JsonRpcRequest) -> JsonRpcResponse {
    let params: CapabilityDescribeParams = match parse_params(&request) {
        Ok(params) => params,
        Err(error) => return error,
    };
    let namespace = params.namespace.filter(|value| !value.trim().is_empty());
    let scope = Scope {
        namespace,
        ..Scope::default()
    };
    let Some(host) = crate::capability::projection_host::projection_host() else {
        return JsonRpcResponse::error(
            request.id,
            SERVICE_UNAVAILABLE,
            "capability projection host is not mounted",
        );
    };
    describe_mounted(request.id, scope, host).await
}

async fn describe_mounted(
    id: Option<serde_json::Value>,
    scope: Scope,
    host: &crate::capability::projection_host::ProjectionHost,
) -> JsonRpcResponse {
    let facade = host.facade();
    let snapshot = facade.describe(scope.clone());
    let mut descriptions: Vec<_> = snapshot
        .capabilities
        .into_iter()
        .filter_map(|descriptor| {
            let capture = host.specials().capture(&descriptor.id)?;
            Some(CapabilityDescription {
                descriptor: wire_descriptor(&descriptor),
                schema: capture.schema().clone(),
            })
        })
        .collect();
    let channel_cursor = if crate::gateway::caller_identity::caller_is_member() {
        None
    } else {
        host.describe_channels(&scope).await.map(|(cursor, rows)| {
            descriptions.extend(rows.into_iter().map(|row| {
                let mut descriptor = wire_descriptor(&row.descriptor);
                descriptor["state"] = json!(row.state);
                CapabilityDescription {
                    descriptor,
                    schema: row.schema,
                }
            }));
            cursor.0
        })
    };
    match serde_json::to_value(descriptions) {
        Ok(data) => {
            let mut response =
                json!({ "capabilities": data, "cursor": snapshot.committed_cursor.0 });
            if let Some(cursor) = channel_cursor {
                response["channel_cursor"] = json!(cursor);
            }
            JsonRpcResponse::success(id, response)
        }
        Err(error) => JsonRpcResponse::error(
            id,
            INVALID_PARAMS,
            format!("failed to encode capability descriptions: {error}"),
        ),
    }
}

fn wire_descriptor(descriptor: &CapabilityDescriptor) -> serde_json::Value {
    json!({
        "id": format!("{}/{}", descriptor.id.namespace, descriptor.id.name),
        "kind": format!("{:?}", descriptor.kind),
        "revision": descriptor.revision.0,
        "schema": {
            "version": descriptor.schema.version,
            "fingerprint": hex::encode(descriptor.schema.fingerprint),
        },
        "lifetime": format!("{:?}", descriptor.lifetime),
        "facets": {
            "callable": descriptor.facets.contains(CapabilityFacet::Callable),
            "external_effect": descriptor.facets.contains(CapabilityFacet::ExternalEffect),
        },
    })
}

#[cfg(test)]
mod discovery_tests {
    use super::*;
    use crate::capability::{ownership::OwnershipTree, projection_host::ProjectionHost};
    use crate::gateway::{channel::ChannelId, channel_registry::ChannelRegistry};
    use crate::sync_primitives::Arc;

    #[tokio::test]
    async fn mounted_webhook_discovery_uses_the_channel_source() {
        let ownership = Arc::new(OwnershipTree::new());
        let channels = Arc::new(ChannelRegistry::new().with_webhook_ownership(ownership.clone()));
        let id = ChannelId::new("qa-webhook-cold");
        channels
            .register_webhook(&id, json!({}), false)
            .await
            .unwrap();
        let host = ProjectionHost::mount(Default::default(), ownership);
        host.mount_channels(channels.clone()).await.unwrap();
        let scope = Scope {
            namespace: Some("aleph/gateway/channels".into()),
            ..Scope::default()
        };
        let response = describe_mounted(Some(json!(1)), scope, &host).await;
        let data = response.result.unwrap();
        host.close_and_await().await;
        assert_eq!(
            data["capabilities"][0]["descriptor"]["id"],
            "aleph/gateway/channels/qa-webhook-cold"
        );
        assert_eq!(data["capabilities"][0]["schema"]["type"], "object");
        assert!(channels
            .webhook_mounts()
            .lookup("/webhook/generic")
            .await
            .is_none());
    }
}

/// Invoke one source-owned terminal session through the capability facade.
///
/// The gateway method-admin layer supplies the operator-only admission gate;
/// this handler only parses the wire value and delegates policy/effect checks to
/// the mounted facade.
pub async fn handle_terminal_invoke(request: JsonRpcRequest) -> JsonRpcResponse {
    let params: PtyInvokeParams = match parse_params(&request) {
        Ok(params) => params,
        Err(error) => return error,
    };
    if let Err(error) = params.validate() {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, error.to_string());
    }
    let Some(host) = crate::capability::projection_host::projection_host() else {
        return JsonRpcResponse::error(
            request.id,
            SERVICE_UNAVAILABLE,
            "capability projection host is not mounted",
        );
    };
    let call_id = format!(
        "capabilities.terminal.invoke:{}",
        request
            .id
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "notification".into())
    );
    match host
        .facade()
        .invoke_terminal_gateway(params, call_id, CancellationToken::new(), None)
        .await
    {
        Ok(value) => JsonRpcResponse::success(request.id, value),
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Unavailable)
        | Err(crate::capability::special_dispatch::CapabilityInvocationError::Resolve(
            crate::capability::facade::ResolveError::Unknown,
        ))
        | Err(crate::capability::special_dispatch::CapabilityInvocationError::Resolve(
            crate::capability::facade::ResolveError::NotVisible,
        ))
        | Err(crate::capability::special_dispatch::CapabilityInvocationError::Resolve(
            crate::capability::facade::ResolveError::Revoked,
        )) => JsonRpcResponse::error(
            request.id,
            SERVICE_UNAVAILABLE,
            "terminal capability unavailable",
        ),
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Cancelled) => {
            JsonRpcResponse::error(
                request.id,
                SERVICE_UNAVAILABLE,
                "terminal capability cancelled",
            )
        }
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Policy(error)) => {
            JsonRpcResponse::error(request.id, PERMISSION_DENIED, error.to_string())
        }
        // The remaining resolve variants are internal detail as well. The
        // caller cannot act on the difference, and naming one turns the
        // refusal into an oracle for whoever guessed the id.
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Resolve(_)) => {
            JsonRpcResponse::error(
                request.id,
                SERVICE_UNAVAILABLE,
                "terminal capability unavailable",
            )
        }
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Handler(
            crate::capability::special::CapabilityDispatchError::InvalidInput(message),
        )) => JsonRpcResponse::error(request.id, INVALID_PARAMS, message),
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Handler(
            crate::capability::special::CapabilityDispatchError::NotFound(_),
        )) => JsonRpcResponse::error(request.id, INVALID_PARAMS, "terminal session was not found"),
        // A refusal the caller can act on (today: `[policies.terminal] enabled =
        // false`, whose message names the config key). Same class as the opaque
        // `Unavailable` above, but the remedy has to survive to the caller — and
        // it must not become an INTERNAL_ERROR on this face while the identical
        // refusal is SERVICE_UNAVAILABLE on `pty.spawn`.
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Handler(
            crate::capability::special::CapabilityDispatchError::UnavailableReason(message),
        )) => JsonRpcResponse::error(request.id, SERVICE_UNAVAILABLE, message),
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Handler(error)) => {
            JsonRpcResponse::error(request.id, INTERNAL_ERROR, error.to_string())
        }
    }
}
