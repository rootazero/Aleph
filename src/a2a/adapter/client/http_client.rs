use crate::a2a::port::RegisteredAgent;
use crate::security::ssrf::SsrfPolicy;
pub use aleph_a2a_outbound::{
    DelegationResponse, DeliveryStatus, DispatchError, PreparedDelegation,
};
use std::ops::Deref;
pub struct A2AClient(aleph_a2a_outbound::A2AClient);
impl Deref for A2AClient {
    type Target = aleph_a2a_outbound::A2AClient;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl A2AClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self(aleph_a2a_outbound::A2AClient::new(base_url))
    }
    pub fn with_ssrf_policy(base_url: impl Into<String>, policy: SsrfPolicy) -> Self {
        Self(aleph_a2a_outbound::A2AClient::with_ssrf_policy(
            base_url, policy,
        ))
    }
    pub fn with_auth(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self(aleph_a2a_outbound::A2AClient::with_auth(base_url, token))
    }
    pub fn with_timeout(self, timeout: std::time::Duration) -> Self {
        Self(self.0.with_timeout(timeout))
    }
    pub fn for_agent(agent: &RegisteredAgent, policy: SsrfPolicy) -> Self {
        Self(aleph_a2a_outbound::A2AClient::for_endpoint(
            &agent.base_url,
            &agent.card.id,
            agent.endpoint().cloned(),
            agent.auth_token().map(str::to_owned),
            agent.pinned_rpc_url().map(str::to_owned),
            policy,
        ))
    }
    pub fn matches(&self, agent: &RegisteredAgent) -> bool {
        self.0.matches_endpoint(
            &agent.base_url,
            agent.endpoint(),
            agent.auth_token(),
            agent.pinned_rpc_url(),
        )
    }
    pub async fn probe(&self, agent: &RegisteredAgent) -> aleph_a2a_wire::A2AResult<()> {
        self.0
            .probe((agent.card.version == "unknown").then_some(&agent.card))
            .await
    }
}
