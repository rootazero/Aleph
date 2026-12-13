//! Zahir publication and dispatch admission for configured search providers.

use super::{SearchCapabilities, SearchOptions, SearchProvider, SearchRegistry, SearchResult};
use crate::capability::descriptor::CapabilityId;
use crate::capability::facade::{BackendLease, BackendSourceEvidence, ResolveError};
use crate::capability::owned_resource::{
    OwnedResource, ResourceContract, ResourceOrder, ResourceSource,
};
use crate::capability::ownership::{OwnershipTree, RegistrationToken, VisibilityScope};
use crate::capability::policy_runtime::CapabilityCallContext;
use crate::capability::provider::ProviderHandle;
use crate::capability::zahir_facade::ZahirFacade;
use crate::error::{AlephError, Result};
use crate::sync_primitives::Arc;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

tokio::task_local! {
    pub(crate) static SEARCH_VISIBILITY: VisibilityScope;
    pub(crate) static SEARCH_CALL: CapabilityCallContext;
    pub(super) static SEARCH_LEASE: BackendLease;
}

pub(crate) fn invocation_visibility() -> VisibilityScope {
    let mut scope = SEARCH_VISIBILITY.try_with(Clone::clone).unwrap_or_default();
    let context = call_context();
    if scope.principal.is_none() {
        scope.principal = context.principal().map(str::to_owned);
    }
    if scope.workspace.is_none() {
        scope.workspace = context.workspace().map(str::to_owned);
    }
    // The ingress retains the routing session key in CapabilityCallContext.
    // VisibilityScope::session is an ACP session key for exact bindings.
    scope
}

fn call_context() -> CapabilityCallContext {
    SEARCH_CALL
        .try_with(Clone::clone)
        .unwrap_or_else(|_| CapabilityCallContext::for_current_turn("search"))
}

pub(super) fn permits_provider(scope: &VisibilityScope, name: &str) -> bool {
    scope.permits("Resource", name)
}

pub(super) fn stale_provider() -> AlephError {
    AlephError::Validation("Search provider changed. Resolve it again before retrying.".into())
}

pub(super) fn permission_denied(message: impl Into<String>) -> AlephError {
    AlephError::PermissionDenied {
        message: message.into(),
        suggestion: None,
    }
}

pub(super) fn resolve_error(error: ResolveError) -> AlephError {
    match error {
        ResolveError::NotVisible | ResolveError::Revoked => {
            permission_denied("Search provider is outside the call scope or was revoked")
        }
        ResolveError::StaleOwner | ResolveError::StaleProvider => stale_provider(),
        ResolveError::Unknown | ResolveError::DependencyUnavailable { .. } => {
            AlephError::NoProviderAvailable {
                suggestion: Some("Check the current search provider catalogue".into()),
            }
        }
    }
}

pub(super) fn is_admission_error(error: &AlephError) -> bool {
    matches!(
        error,
        AlephError::Validation(_)
            | AlephError::PermissionDenied { .. }
            | AlephError::NoProviderAvailable { .. }
    )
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
            return Err(stale_provider());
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

pub(super) const TYPES: &str = "aleph/search/types";
pub(super) const FALLBACKS: &str = "aleph/search/fallbacks";

pub(super) fn registrations(
    registry: &SearchRegistry,
    retained: &[RegistrationToken],
    publish_types: bool,
) -> Vec<OwnedResource> {
    static CONTRACT: LazyLock<ResourceContract> = LazyLock::new(|| {
        ResourceContract::operator(search_provider_schema(), ResourceOrder::Search)
    });
    static TYPE: LazyLock<ResourceContract> = LazyLock::new(|| {
        ResourceContract::operator(
            &json!({"contract":"SearchProviderType","contract_version":1}),
            ResourceOrder::Search,
        )
    });
    static FALLBACK: LazyLock<ResourceContract> = LazyLock::new(|| {
        ResourceContract::operator(
            &json!({"contract":"SearchFallback","contract_version":1,"operation":"automatic"}),
            ResourceOrder::Search,
        )
    });
    let mut entries = Vec::new();
    let retained: std::collections::HashSet<_> = retained
        .iter()
        .map(|t| {
            let id = t.capability();
            (id.namespace.as_str(), id.name.as_str())
        })
        .collect();
    let mut add = |namespace: &str, name: &str, contract: &ResourceContract, status: Value| {
        entries.push(OwnedResource::new(
            CapabilityId {
                namespace: namespace.into(),
                name: name.into(),
            },
            contract,
            ResourceSource::Status(Arc::new(status)),
        ));
    };
    if publish_types {
        for kind in super::ProviderFactoryRegistry::with_defaults().known_provider_types() {
            add(
                TYPES,
                kind,
                &TYPE,
                json!({"provider_type":kind,"configurable":true}),
            );
        }
    }
    let automatic = super::registry::WEB_FETCH_FALLBACK_NAME;
    if registry.has_web_fetch_fallback() && !retained.contains(&(FALLBACKS, automatic)) {
        add(
            FALLBACKS,
            automatic,
            &FALLBACK,
            json!({"state":"ready","automatic_only":true}),
        );
    }
    let options = registry.default_options();
    for name in registry
        .provider_names()
        .filter(|name| !retained.contains(&(SEARCH_PROVIDER_NAMESPACE, *name)))
    {
        let provider = registry.get_provider(name).expect("registered provider");
        let capabilities = provider.capabilities(&options);
        add(
            SEARCH_PROVIDER_NAMESPACE,
            name,
            &CONTRACT,
            json!({
                "provider_type": provider.name(),
                "state": if provider.is_available() { "ready" } else { "unavailable" },
                "supports": {"domain_filter": capabilities.domain_filter,"recency": capabilities.recency,"full_content": capabilities.full_content}
            }),
        );
    }
    entries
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
            Err(_) => self
                .facade
                .resolve_public_resource_for_call(id, &invocation_visibility())
                .map_err(resolve_error)?,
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
        if self.tree.registration_generation(&self.binding) != Some(lease.owner_generation) {
            return Err(stale_provider());
        }
        let _policy_admission = self
            .facade
            .admit_provider_policy_for_call(
                &lease,
                &self.provider,
                *provider_generation,
                &call_context(),
            )
            .map_err(|error| {
                permission_denied(format!("Search provider policy denied invocation: {error}"))
            })?;
        self.tree
            .with_current_registration(&self.binding, lease.owner_generation, || {
                self.provider.acquire_call(*provider_generation)
            })
            .ok_or_else(stale_provider)?
            .map_err(|_| stale_provider())?;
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
