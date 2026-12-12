//! Zahir publication and dispatch admission for configured search providers.

use super::{SearchCapabilities, SearchOptions, SearchProvider, SearchRegistry, SearchResult};
use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacets, CapabilityId, CapabilityKind, CapabilityRevision,
    SchemaRef,
};
use crate::capability::facade::{BackendLease, BackendSourceEvidence, Reference, Zahir};
use crate::capability::ownership::{
    LifetimeScope, OwnerRef, OwnershipTree, RegistrationToken, VisibilityScope,
};
use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
};
use crate::capability::provider_registry::ProviderRegistration;
use crate::capability::zahir_facade::ZahirFacade;
use crate::error::{AlephError, Result};
use crate::sync_primitives::Arc;
use async_trait::async_trait;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

tokio::task_local! {
    pub(crate) static SEARCH_VISIBILITY: VisibilityScope;
    pub(super) static SEARCH_LEASE: BackendLease;
}

pub(crate) fn invocation_visibility() -> VisibilityScope {
    SEARCH_VISIBILITY
        .try_with(Clone::clone)
        .unwrap_or_else(|_| {
            let context =
                crate::capability::policy_runtime::CapabilityCallContext::for_current_turn(
                    "search",
                );
            VisibilityScope {
                principal: context.principal().map(str::to_owned),
                workspace: context.workspace().map(str::to_owned),
                session: context
                    .session_key()
                    .and_then(crate::routing::SessionKey::from_key_string),
                ..VisibilityScope::default()
            }
        })
}

pub(super) fn permits_provider(scope: &VisibilityScope, name: &str) -> bool {
    scope
        .allowed_ids
        .as_ref()
        .is_none_or(|ids| ids.iter().any(|id| id == name))
        && scope
            .allowed_kinds
            .as_ref()
            .is_none_or(|kinds| kinds.iter().any(|kind| kind == "Resource"))
}

pub(super) struct SearchPublication {
    gate: Arc<Mutex<()>>,
    retired: AtomicBool,
}

impl SearchPublication {
    pub(super) fn new(gate: Arc<Mutex<()>>) -> Self {
        Self {
            gate,
            retired: AtomicBool::new(false),
        }
    }

    pub(super) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }

    pub(super) fn admit(&self) -> Result<()> {
        let _commit = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        if self.retired.load(Ordering::Acquire) {
            return Err(AlephError::Validation(
                "Search providers changed. Resolve them again before retrying.".into(),
            ));
        }
        Ok(())
    }
}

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
    pub(super) facade: Arc<ZahirFacade>,
}

#[async_trait]
impl SearchProvider for BoundSearchProvider {
    async fn search(&self, query: &str, options: &SearchOptions) -> Result<Vec<SearchResult>> {
        let id = self.binding.capability();
        let lease = match SEARCH_LEASE.try_with(Clone::clone) {
            Ok(lease) => lease,
            Err(_) => {
                if !permits_provider(&invocation_visibility(), &id.name) {
                    return Err(AlephError::Validation(
                        "Search provider is outside the call scope".into(),
                    ));
                }
                self.facade
                    .resolve(Reference {
                        id: id.clone(),
                        visibility: VisibilityScope::default(),
                    })
                    .map_err(|error| {
                        AlephError::Validation(format!(
                            "Search provider cannot be resolved: {error:?}"
                        ))
                    })?
            }
        };
        let BackendSourceEvidence::Provider {
            provider_id,
            provider_generation,
        } = &lease.source
        else {
            return Err(AlephError::Validation(
                "Expected a Search provider lease".into(),
            ));
        };
        if lease.descriptor.id != *id || *provider_id != self.provider.provider_id() {
            return Err(AlephError::Validation(
                "Expected the current Search provider lease".into(),
            ));
        }
        self.tree
            .with_current_registration(&self.binding, lease.owner_generation, || {
                self.provider.acquire_call(*provider_generation)
            })
            .ok_or_else(|| {
                AlephError::Validation(
                    "Search provider changed. Resolve it again before retrying.".into(),
                )
            })?
            .map_err(|error| AlephError::Validation(error.to_string()))?;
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
