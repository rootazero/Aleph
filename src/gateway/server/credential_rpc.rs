use super::{Arc, GatewayServer};
use crate::gateway::handlers::{gateway_devices, gateway_ticket};
use crate::gateway::network_access::GatewayNetworkAccess;
use crate::gateway::protocol::{JsonRpcResponse, INTERNAL_ERROR, SERVICE_UNAVAILABLE};

impl GatewayServer {
    /// Mount compatibility RPCs for the same credential authority used by network ingress.
    pub fn register_gateway_authorization(
        &mut self,
        network: GatewayNetworkAccess,
    ) -> Result<(), &'static str> {
        let authorization = self.authorization.clone();
        authorization
            .device_credentials()
            .map_err(|_| "Gateway device credentials are unavailable")?;
        let connections = self.connections.clone();
        let events = self.event_bus().clone();
        let device_context = Arc::new(gateway_devices::DevicesHandlerContext {
            authorization: authorization.clone(),
            presence: self.presence.clone(),
            connections: connections.clone(),
            event_bus: events.clone(),
        });
        let tls = self.config.tls_enabled;
        let configured_address = self.addr;
        let handlers = self.handlers_mut();
        let tokens = authorization.clone();
        let rotation = authorization.clone();
        handlers.register("gateway.token.current", move |request| {
            let token = tokens.current_token();
            async move { JsonRpcResponse::success(request.id, serde_json::json!({"token": token})) }
        });
        handlers.register("gateway.token.rotate", move |request| {
            let authority = rotation.clone();
            let connections = connections.clone();
            let events = events.clone();
            async move {
                match authority.rotate(&connections, &events).await {
                    Ok((token, revoked_devices)) => JsonRpcResponse::success(
                        request.id,
                        serde_json::json!({
                            "token": token, "revoked_devices": revoked_devices,
                        }),
                    ),
                    Err(error) => JsonRpcResponse::error(request.id, INTERNAL_ERROR, error),
                }
            }
        });

        let tickets = authorization.clone();
        handlers.register("gateway.ticket.create", move |request| {
            let tickets = tickets.clone();
            let network = network.clone();
            async move {
                let Some(address) = network.advertised_address(configured_address) else {
                    return JsonRpcResponse::error(
                        request.id,
                        SERVICE_UNAVAILABLE,
                        "Enable the Gateway network listener to create a pairing ticket",
                    );
                };
                let context = Arc::new(gateway_ticket::TicketHandlerContext {
                    authorization: tickets,
                    bind_host: address.ip().to_string(),
                    port: address.port(),
                    tls_enabled: tls,
                });
                gateway_ticket::handle_ticket_create(request, context).await
            }
        });
        let list_tickets = authorization.clone();
        handlers.register("gateway.ticket.list", move |request| {
            gateway_ticket::handle_ticket_list(request, list_tickets.clone())
        });
        handlers.register("gateway.ticket.revoke", move |request| {
            gateway_ticket::handle_ticket_revoke(request, authorization.clone())
        });
        let list_devices = device_context.clone();
        handlers.register("gateway.devices.list", move |request| {
            gateway_devices::handle_devices_list(request, list_devices.clone())
        });
        handlers.register("gateway.devices.revoke", move |request| {
            gateway_devices::handle_devices_revoke(request, device_context.clone())
        });
        Ok(())
    }
}
