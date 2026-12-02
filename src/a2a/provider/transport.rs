use aleph_protocol::a2a_provider::{
    EndpointProfile, OutboundRequest, ProviderDeliveryStatus, ProviderError, ProviderProtocol,
    TransportContext, TransportPolicy,
};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::{A2AProviderRuntime, ProviderCall, ProviderLease, not_sent};
use crate::a2a::domain::{A2AError, AgentCard};
use crate::a2a::port::RegisteredAgent;
use crate::security::ssrf::SsrfPolicy;
use aleph_a2a_wire::{DeliveryStatus, ResolvedEndpoint, RpcProtocol, http_url};

#[derive(Deserialize)]
struct DiscoveryReply {
    card: AgentCard,
    profile: EndpointProfile,
}

impl A2AProviderRuntime {
    pub(crate) async fn discover(
        &self,
        agent: &RegisteredAgent,
        policy: &SsrfPolicy,
        cancel: &CancellationToken,
    ) -> Result<(AgentCard, ResolvedEndpoint), ProviderError> {
        let lease = self.ready_for(cancel).await?;
        discover(&lease, agent, policy, cancel).await
    }

    pub(crate) async fn ready_for(
        &self,
        cancel: &CancellationToken,
    ) -> Result<ProviderLease, ProviderError> {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        // Let the lifecycle owner finish or reap the handshake before admitting a successor.
        let lease = self.ensure_ready().await?;
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        Ok(lease)
    }
}

pub(crate) async fn discover(
    lease: &ProviderLease,
    agent: &RegisteredAgent,
    policy: &SsrfPolicy,
    cancel: &CancellationToken,
) -> Result<(AgentCard, ResolvedEndpoint), ProviderError> {
    let fallback = (agent.card.version == "unknown" && !agent.card.id.is_empty())
        .then(|| serde_json::to_value(&agent.card))
        .transpose()
        .map_err(|_| not_sent("invalid_request_frame", "Invalid A2A fallback card"))?;
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let call = lease.try_submit(OutboundRequest::FetchCard {
        endpoint: agent.base_url.clone(),
        context: transport_context(agent, policy),
        fallback,
        pinned_rpc_url: agent.pinned_rpc_url().map(str::to_owned),
    })?;
    let reply = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(cancelled()),
        result = call.outcome() => result?,
    };
    let reply: DiscoveryReply = serde_json::from_value(reply)
        .map_err(|_| not_sent("invalid_response", "Invalid A2A discovery reply"))?;
    let protocol = match reply.profile.protocol {
        ProviderProtocol::Legacy => RpcProtocol::Legacy,
        ProviderProtocol::V03 => RpcProtocol::V03,
        ProviderProtocol::V1 => RpcProtocol::V1,
    };
    let url = http_url(&reply.profile.url).map_err(|_| {
        not_sent(
            "invalid_response",
            "Invalid A2A endpoint in discovery reply",
        )
    })?;
    Ok((
        reply.card,
        ResolvedEndpoint::new(url, protocol, reply.profile.streaming),
    ))
}

pub(crate) fn health_probe(
    lease: &ProviderLease,
    agent: &RegisteredAgent,
    policy: &SsrfPolicy,
) -> Result<ProviderCall, ProviderError> {
    lease.try_submit(OutboundRequest::HealthCheck {
        endpoint: agent.base_url.clone(),
        context: transport_context(agent, policy),
        profile: agent.endpoint().map(endpoint_profile),
        pinned_rpc_url: agent.pinned_rpc_url().map(str::to_owned),
    })
}

pub(crate) fn endpoint_profile(endpoint: &ResolvedEndpoint) -> EndpointProfile {
    EndpointProfile {
        url: endpoint.url().to_string(),
        protocol: match endpoint.protocol() {
            RpcProtocol::Legacy => ProviderProtocol::Legacy,
            RpcProtocol::V03 => ProviderProtocol::V03,
            RpcProtocol::V1 => ProviderProtocol::V1,
        },
        streaming: endpoint.streaming(),
    }
}

pub(crate) fn transport_context(agent: &RegisteredAgent, policy: &SsrfPolicy) -> TransportContext {
    TransportContext {
        peer_id: agent.card.id.clone(),
        auth_token: agent.auth_token().map(str::to_owned),
        headers: Default::default(),
        policy: TransportPolicy {
            enabled: policy.enabled,
            allow_private_network: policy.allow_private_network,
            allowed_hosts: policy.allowed_hosts.clone(),
            blocked_hosts: policy.blocked_hosts.clone(),
            max_redirects: policy.max_redirects,
            strip_auth_on_cross_origin: policy.strip_auth_on_cross_origin,
            use_system_proxy: policy.use_system_proxy,
        },
    }
}

pub(crate) fn cancelled() -> ProviderError {
    not_sent("cancelled", "A2A request cancelled before submission")
}

pub(crate) fn discovery_error(error: ProviderError) -> A2AError {
    A2AError::AgentUnreachable(error.message)
}

pub(crate) fn delivery(error: &ProviderError) -> DeliveryStatus {
    match error.delivery {
        ProviderDeliveryStatus::NotSent => DeliveryStatus::NotSent,
        ProviderDeliveryStatus::Unknown => DeliveryStatus::Unknown,
        ProviderDeliveryStatus::ResponseReceived => DeliveryStatus::ResponseReceived,
    }
}
