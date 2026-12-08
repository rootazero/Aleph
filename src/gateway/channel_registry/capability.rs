//! The Gateway's public Channel service contract.

use super::binding::canonical_schema_fingerprint;
use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacets, CapabilityId, CapabilityKind, CapabilityRevision,
    SchemaRef,
};
use crate::capability::ownership::{LifetimeScope, OwnerRef, VisibilityScope};
use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
};
use crate::capability::provider_registry::ProviderRegistration;
use serde_json::{json, Value};
use std::sync::LazyLock;

const CONTRACT_VERSION: u32 = 1;
pub(crate) const CHANNEL_NAMESPACE: &str = "aleph/gateway";
pub(crate) const CHANNEL_NAME: &str = "channels";

pub(crate) fn channel_service_id() -> CapabilityId {
    CapabilityId {
        namespace: CHANNEL_NAMESPACE.into(),
        name: CHANNEL_NAME.into(),
    }
}

pub(crate) fn schema() -> &'static Value {
    static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
        json!({
            "contract_version": CONTRACT_VERSION,
            "operations": ["channels.list", "channels.status", "channel.start", "channel.stop", "channel.send"],
            "settings": ["capabilities.settings.list", "capabilities.settings.set"],
            "pairing": ["channel.pairing.list", "channel.pairing.approved", "channel.pairing.approve", "channel.pairing.reject", "channel.pairing.revoke"]
        })
    });
    &SCHEMA
}

pub(crate) fn registration() -> ProviderRegistration {
    ProviderRegistration::new(
        CapabilityDescriptor {
            id: channel_service_id(),
            kind: CapabilityKind::Resource,
            schema: SchemaRef {
                version: CONTRACT_VERSION,
                fingerprint: canonical_schema_fingerprint(schema()),
            },
            revision: CapabilityRevision(0),
            lifetime: LifetimeScope::Runtime,
            owner: OwnerRef::Runtime,
            visibility: VisibilityScope::default(),
            facets: CapabilityFacets::new(),
            services: Vec::new(),
            metadata: Default::default(),
        },
        ProviderHandle::new(ProviderLifecycle::ready(
            ProviderId::new("aleph/gateway/channels").expect("static Channel provider id"),
            ProviderTransport::InProcess,
        )),
    )
}
