//! Zahir publication and dispatch admission for configured search providers.

use super::{SearchCapabilities, SearchOptions, SearchProvider, SearchRegistry, SearchResult};
use crate::capability::descriptor::CapabilityId;
use crate::capability::owned_resource::{
    OwnedResource, ResourceContract, ResourceOrder, ResourceSource,
};
use crate::capability::ownership::{OwnershipTree, RegistrationToken};
use crate::capability::provider::ProviderHandle;
use crate::error::{AlephError, Result};
use crate::sync_primitives::Arc;
use async_trait::async_trait;
use serde_json::{json, Value};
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

pub(super) fn registrations(registry: &SearchRegistry) -> Vec<OwnedResource> {
    static CONTRACT: LazyLock<ResourceContract> = LazyLock::new(|| {
        ResourceContract::operator(search_provider_schema(), ResourceOrder::Search)
    });
    registry
        .provider_names()
        .map(|name| {
            OwnedResource::new(
                CapabilityId {
                    namespace: SEARCH_PROVIDER_NAMESPACE.into(),
                    name: name.to_owned(),
                },
                &CONTRACT,
                ResourceSource::Static,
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
