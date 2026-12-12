//! The Gateway's Channel service and instance catalogue contracts.

use crate::capability::descriptor::CapabilityId;
use crate::capability::owned_resource::{
    OwnedResource, ResourceContract, ResourceOrder, ResourceSource,
};
use crate::capability::provider_registry::OwnedResourceExpiry;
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
    id: CapabilityId,
    generation: super::ChannelInstanceGeneration,
    expiry: OwnedResourceExpiry,
) -> OwnedResource {
    static CONTRACT: LazyLock<ResourceContract> = LazyLock::new(|| {
        ResourceContract::operator(instance_schema(), ResourceOrder::ChannelInstance)
    });
    OwnedResource::new(id, &CONTRACT, ResourceSource::Channel(generation)).with_expiry(expiry)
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

pub(crate) fn registration() -> OwnedResource {
    static CONTRACT: LazyLock<ResourceContract> =
        LazyLock::new(|| ResourceContract::operator(schema(), ResourceOrder::ChannelService));
    OwnedResource::new(channel_service_id(), &CONTRACT, ResourceSource::Static)
}
