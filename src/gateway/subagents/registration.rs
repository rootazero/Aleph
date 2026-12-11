use sha2::{Digest, Sha256};

use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
    CapabilityRevision, ProjectionMetadata, SchemaRef,
};
use crate::capability::ownership::{LifetimeScope, OwnerRef, VisibilityScope};
use crate::capability::provider::ProviderHandle;
use crate::capability::provider_registry::ProviderRegistration;

pub(super) fn registration(provider: ProviderHandle) -> ProviderRegistration {
    ProviderRegistration::new(
        CapabilityDescriptor {
            id: CapabilityId {
                namespace: "aleph/agents".into(),
                name: "subagents".into(),
            },
            kind: CapabilityKind::Agent,
            schema: SchemaRef {
                version: 1,
                fingerprint: Sha256::digest(b"aleph.agents.subagents.v1").into(),
            },
            revision: CapabilityRevision(0),
            lifetime: LifetimeScope::Runtime,
            visibility: VisibilityScope::default(),
            owner: OwnerRef::Runtime,
            services: Vec::new(),
            metadata: ProjectionMetadata::default(),
            facets: CapabilityFacets::new().with(CapabilityFacet::ProviderLifecycle),
        },
        provider,
    )
}
