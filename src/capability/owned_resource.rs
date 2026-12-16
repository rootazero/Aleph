//! Owned resource declarations travel with their exact provider binding.
use super::descriptor::{
    CapabilityDescriptor, CapabilityId, CapabilityKind, CapabilityRevision, SchemaRef,
};
use super::ownership::{LifetimeScope, OwnerRef, RegistrationToken};
use super::provider::{ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport};
use super::provider_registry::ProviderRegistration;
use crate::gateway::channel_registry::{ChannelInstanceGeneration, ChannelInstanceSnapshot};
use serde_json::Value;

pub(crate) fn canonical_schema_fingerprint(schema: &Value) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut bytes = Vec::new();
    crate::tools::descriptor::canonicalize_json(schema, &mut bytes);
    Sha256::digest(bytes).into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResourceAudience {
    Operator,
    Member,
    MemberAndOperator,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ResourceOrder {
    Network,
    Authorization,
    SessionPlan,
    Thinking,
    Search,
    ChannelInstance,
    ChannelService,
    Provider,
}

#[derive(Clone)]
pub(crate) struct ResourceContract {
    pub(crate) schema: crate::sync_primitives::Arc<Value>,
    fingerprint: [u8; 32],
    pub(crate) order: ResourceOrder,
    pub(crate) audience: ResourceAudience,
}

impl ResourceContract {
    pub(crate) fn operator(schema: &Value, order: ResourceOrder) -> Self {
        Self {
            schema: crate::sync_primitives::Arc::new(schema.clone()),
            fingerprint: canonical_schema_fingerprint(schema),
            order,
            audience: ResourceAudience::Operator,
        }
    }
}

#[derive(Clone)]
pub(crate) enum ResourceSource {
    Static,
    Status(crate::sync_primitives::Arc<Value>),
    Channel(ChannelInstanceGeneration),
}

/// Expected live bindings and the prepared changes for one source publication.
pub(crate) struct OwnedDelta<'a> {
    pub(crate) retained: &'a [RegistrationToken],
    pub(crate) retiring: &'a [RegistrationToken],
    pub(crate) installing: Vec<OwnedResource>,
}

impl<'a> OwnedDelta<'a> {
    pub(crate) fn withdraw(retiring: &'a [RegistrationToken]) -> Self {
        Self {
            retained: &[],
            retiring,
            installing: Vec::new(),
        }
    }
}

pub(crate) struct OwnedResource {
    pub(super) registration: ProviderRegistration,
    pub(crate) contract: ResourceContract,
    pub(crate) source: ResourceSource,
}

impl OwnedResource {
    pub(crate) fn with_expiry(
        mut self,
        expiry: super::provider_registry::OwnedResourceExpiry,
    ) -> Self {
        self.registration = self.registration.with_owned_resource_expiry(expiry);
        self
    }

    pub(crate) fn registration(&self) -> &ProviderRegistration {
        &self.registration
    }

    pub(crate) fn new(
        id: CapabilityId,
        contract: &ResourceContract,
        source: ResourceSource,
    ) -> Self {
        let provider_id = ProviderId::new(format!("{}/{}", id.namespace, id.name))
            .expect("nonempty resource provider id");
        let registration = ProviderRegistration::new(
            CapabilityDescriptor {
                id,
                kind: CapabilityKind::Resource,
                schema: SchemaRef {
                    version: 1,
                    fingerprint: contract.fingerprint,
                },
                revision: CapabilityRevision(0),
                lifetime: LifetimeScope::Runtime,
                owner: OwnerRef::Runtime,
                visibility: Default::default(),
                facets: Default::default(),
                services: Vec::new(),
                metadata: Default::default(),
            },
            ProviderHandle::new(ProviderLifecycle::ready(
                provider_id,
                ProviderTransport::InProcess,
            )),
        );
        Self {
            registration,
            contract: contract.clone(),
            source,
        }
    }
}

#[derive(Clone)]
pub(crate) struct ResourceBinding {
    pub(crate) token: RegistrationToken,
    pub(crate) contract: ResourceContract,
    pub(crate) source: ResourceSource,
}

pub(crate) struct ResourceDescription {
    pub(crate) descriptor: CapabilityDescriptor,
    pub(crate) contract: ResourceContract,
    pub(crate) source: ResourceSource,
    pub(crate) status: Option<ChannelInstanceSnapshot>,
}
