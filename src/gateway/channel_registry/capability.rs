//! The Gateway's Channel service and instance catalogue contracts.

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
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

const CONTRACT_VERSION: u32 = 1;
pub(crate) const CHANNEL_NAMESPACE: &str = "aleph/gateway";
pub(crate) const CHANNEL_NAME: &str = "channels";
pub(crate) const CHANNEL_INSTANCE_NAMESPACE: &str = "aleph/gateway/channels";

pub(crate) fn instance_id(channel_id: &crate::gateway::channel::ChannelId) -> CapabilityId {
    let mut hash = Sha256::new();
    hash.update(b"aleph/gateway/channels\0");
    hash.update(channel_id.0.as_bytes());
    CapabilityId {
        namespace: CHANNEL_INSTANCE_NAMESPACE.into(),
        name: hex::encode(hash.finalize()),
    }
}

pub(crate) fn instance_schema() -> &'static Value {
    static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
        json!({
            "contract": "ChannelInstance",
            "contract_version": CONTRACT_VERSION,
            "operations": ["channels.status", "channel.start", "channel.stop", "channel.send"],
            "argument": "channel_id"
        })
    });
    &SCHEMA
}

pub(crate) fn instance_registration(
    channel_id: &crate::gateway::channel::ChannelId,
) -> ProviderRegistration {
    let id = instance_id(channel_id);
    let provider_id = ProviderId::new(format!("{}/{}", id.namespace, id.name))
        .expect("static Channel instance namespace");
    ProviderRegistration::new(
        CapabilityDescriptor {
            id,
            kind: CapabilityKind::Resource,
            schema: SchemaRef {
                version: CONTRACT_VERSION,
                fingerprint: canonical_schema_fingerprint(instance_schema()),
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
            provider_id,
            ProviderTransport::InProcess,
        )),
    )
}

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
