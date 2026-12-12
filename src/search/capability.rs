//! Zahir publication and dispatch admission for configured search providers.

use super::{SearchCapabilities, SearchOptions, SearchProvider, SearchRegistry, SearchResult};
use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacets, CapabilityId, CapabilityKind, CapabilityRevision,
    SchemaRef,
};
use crate::capability::ownership::{LifetimeScope, OwnerRef, OwnershipTree, RegistrationToken};
use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
};
use crate::capability::provider_registry::ProviderRegistration;
use crate::error::{AlephError, Result};
use crate::sync_primitives::Arc;
use async_trait::async_trait;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

pub const SEARCH_PROVIDER_NAMESPACE: &str = "aleph/search/providers";

pub(crate) fn search_provider_schema() -> &'static Value {
    static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
        json!({
            "contract": "SearchProvider",
            "contract_version": 1,
            "operation": "search",
            "transport": "core"
        })
    });
    &SCHEMA
}

pub(super) fn registrations(registry: &SearchRegistry) -> Vec<ProviderRegistration> {
    static FINGERPRINT: LazyLock<[u8; 32]> = LazyLock::new(|| {
        let schema = serde_json::to_vec(search_provider_schema()).expect("static Search schema");
        Sha256::digest(schema).into()
    });

    registry
        .provider_names()
        .map(|name| {
            let id = CapabilityId {
                namespace: SEARCH_PROVIDER_NAMESPACE.into(),
                name: name.to_owned(),
            };
            let provider = ProviderHandle::new(ProviderLifecycle::ready(
                ProviderId::new(format!("{SEARCH_PROVIDER_NAMESPACE}/{name}"))
                    .expect("nonempty provider namespace"),
                ProviderTransport::InProcess,
            ));
            ProviderRegistration::new(
                CapabilityDescriptor {
                    id,
                    kind: CapabilityKind::Resource,
                    schema: SchemaRef {
                        version: 1,
                        fingerprint: *FINGERPRINT,
                    },
                    revision: CapabilityRevision(0),
                    lifetime: LifetimeScope::Runtime,
                    owner: OwnerRef::Runtime,
                    visibility: Default::default(),
                    services: Vec::new(),
                    metadata: Default::default(),
                    facets: CapabilityFacets::new(),
                },
                provider,
            )
        })
        .collect()
}

pub(super) struct BoundSearchProvider {
    pub(super) inner: Arc<dyn SearchProvider>,
    pub(super) tree: Arc<OwnershipTree>,
    pub(super) binding: RegistrationToken,
    pub(super) provider: ProviderHandle,
    pub(super) generation: u64,
}

#[async_trait]
impl SearchProvider for BoundSearchProvider {
    async fn search(&self, query: &str, options: &SearchOptions) -> Result<Vec<SearchResult>> {
        self.tree
            .with_active_registration(&self.binding, || {
                self.provider.acquire_call(self.generation)
            })
            .ok_or_else(|| {
                AlephError::provider("Search provider changed. Resolve it again before retrying.")
            })?
            .map_err(|error| AlephError::provider(error.to_string()))?;
        self.inner.search(query, options).await
    }

    fn name(&self) -> &str {
        self.inner.name()
    }

    fn is_available(&self) -> bool {
        self.inner.is_available()
    }

    fn capabilities(&self, options: &SearchOptions) -> SearchCapabilities {
        self.inner.capabilities(options)
    }
}
