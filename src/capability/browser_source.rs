//! The source-owned Browser lifecycle capability.

use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
    CapabilityRevision, ProjectionMetadata, SchemaRef,
};
use crate::capability::ownership::{LifetimeScope, OwnerRef, VisibilityScope};
use crate::capability::provider_registry::ProviderRegistration;
use crate::gateway::browser_provider::{BrowserProviderRuntime, BrowserProviderSnapshot};

pub fn browser_provider_id() -> CapabilityId {
    CapabilityId {
        namespace: "aleph/resources".into(),
        name: "browser.runtime".into(),
    }
}

#[derive(Clone)]
pub struct BrowserCapabilitySource {
    runtime: BrowserProviderRuntime,
}

impl BrowserCapabilitySource {
    pub fn new(runtime: BrowserProviderRuntime) -> Self {
        Self { runtime }
    }

    pub fn runtime(&self) -> &BrowserProviderRuntime {
        &self.runtime
    }

    pub fn snapshot(&self) -> BrowserProviderSnapshot {
        self.runtime.snapshot()
    }

    pub fn subscribe(&self) -> watch::Receiver<BrowserProviderSnapshot> {
        self.runtime.subscribe()
    }

    /// This registration carries metadata only. Authorized Browser entry points
    /// own activation and use the same provider handle for generation evidence.
    pub fn provider_registration(&self) -> ProviderRegistration {
        ProviderRegistration::new(
            CapabilityDescriptor {
                id: browser_provider_id(),
                kind: CapabilityKind::Resource,
                schema: SchemaRef {
                    version: 1,
                    fingerprint: Sha256::digest(b"aleph.browser.runtime.v1").into(),
                },
                revision: CapabilityRevision(0),
                lifetime: LifetimeScope::Runtime,
                visibility: VisibilityScope::default(),
                owner: OwnerRef::Runtime,
                services: Vec::new(),
                metadata: ProjectionMetadata::default(),
                facets: CapabilityFacets::new().with(CapabilityFacet::ProviderLifecycle),
            },
            self.runtime.provider_handle(),
        )
    }
}
