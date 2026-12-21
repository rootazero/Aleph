//! Document calls share the gateway ownership generation and drain on shutdown.

use super::{
    descriptor::CapabilityId,
    facade::{BackendLease, ResolveError, Zahir},
    owned_resource::{
        OwnedResource, ResourceAudience, ResourceContract, ResourceOrder, ResourceSource,
    },
    ownership::VisibilityScope,
    projection_host::{projection_host, ProjectionHost},
};
use crate::sync_primitives::Arc;

pub(crate) fn id() -> CapabilityId {
    CapabilityId {
        namespace: "aleph/chat".into(),
        name: "workbench".into(),
    }
}

pub(crate) fn registration() -> OwnedResource {
    let mut contract = ResourceContract::operator(
        &serde_json::json!({
            "contract_version": 1, "scope": "session_owner",
            "read": ["workbench.list", "workbench.get", "workbench.review", "workbench.receipt"],
            "write": ["workbench.create", "workbench.apply", "workbench.import", "workbench.export", "workbench.trade"],
            "tool":"workspace_document", "topic":crate::gateway::event_emitter::workbench::TOPIC,
            "revision":"decimal_string", "kinds":["sheet","document","simulation","surface"]
        }),
        ResourceOrder::SessionPlan,
    );
    contract.audience = ResourceAudience::MemberAndOperator;
    OwnedResource::new(id(), &contract, ResourceSource::Static)
}

pub(crate) struct Lease {
    pub(crate) host: Arc<ProjectionHost>,
    pub(crate) lease: BackendLease,
}

pub(crate) fn acquire() -> Result<Lease, ResolveError> {
    Lease::capture(projection_host().ok_or(ResolveError::Unknown)?)
}

impl Lease {
    pub(crate) fn capture(host: &Arc<ProjectionHost>) -> Result<Self, ResolveError> {
        let facade = host.facade();
        let visibility = VisibilityScope {
            principal: crate::gateway::visibility::ambient_principal(),
            ..Default::default()
        };
        let lease = facade.resolve_public_resource_for_call(&id(), &visibility)?;
        Ok(Self {
            host: host.clone(),
            lease,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ResolveError> {
        if self.host.is_closing() {
            return Err(ResolveError::Revoked);
        }
        self.host.facade().validate_lease(&self.lease)
    }

    pub(crate) async fn enter(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.host.workbench.clone().lock_owned().await
    }

    /// Validate after any queue delay. Never hold a registry lock during storage I/O.
    pub(crate) fn with_current<T>(&self, call: impl FnOnce() -> T) -> Result<T, ResolveError> {
        self.validate()?;
        Ok(call())
    }
}
