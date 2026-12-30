//! Core-owned registry for provider-shaped capabilities.
//!
//! This registry stores descriptors and lifecycle handles. Source owners run
//! their resources and publish lifecycle transitions.

use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
    CapabilityRevision, SchemaRef,
};
use crate::capability::facade::{ResolveError, Scope};
use crate::capability::owned_resource::{OwnedDelta, ResourceBinding};
pub(crate) use crate::capability::ownership::OwnedResourceExpiry;
use crate::capability::ownership::{
    LifetimeScope, OwnerRef, OwnershipTree, RegisterError, RegistrationToken, SourcePrerequisites,
    VisibilityScope,
};
use crate::capability::provider::{ProviderCallError, ProviderHandle, ProviderId};
use crate::sync_primitives::{Arc, PoisonError, RwLock};
use std::collections::{HashMap, HashSet};
use tokio::sync::broadcast;

pub(crate) const SKILL_NAMESPACE: &str = "skill";

pub fn skill_catalog_id() -> CapabilityId {
    CapabilityId {
        namespace: SKILL_NAMESPACE.into(),
        name: "catalog".into(),
    }
}

/// A skill's stable source identity. The length prefix disambiguates root
/// identities that themselves contain the separator.
pub fn skill_source_id(root_identity: &str, skill_id: &str) -> CapabilityId {
    CapabilityId {
        namespace: SKILL_NAMESPACE.into(),
        name: format!("{}:{root_identity}:{skill_id}", root_identity.len()),
    }
}

fn is_skill_source_id(id: &CapabilityId) -> bool {
    let Some((length, identity)) = id.name.split_once(':') else {
        return false;
    };
    let Ok(root_length) = length.parse::<usize>() else {
        return false;
    };
    let Some((root, suffix)) = identity.split_at_checked(root_length) else {
        return false;
    };
    let Some(skill) = suffix.strip_prefix(':') else {
        return false;
    };
    !root.is_empty() && !skill.is_empty() && *id == skill_source_id(root, skill)
}

#[derive(Clone)]
pub struct ProviderRegistration {
    pub(crate) collaboration: Option<super::collaboration::Contract>,
    pub descriptor: CapabilityDescriptor,
    pub provider: ProviderHandle,
    pub owner: OwnerRef,
    pub visibility: VisibilityScope,
    owned_resource_expiry: Option<OwnedResourceExpiry>,
}

impl ProviderRegistration {
    #[must_use]
    pub fn new(descriptor: CapabilityDescriptor, provider: ProviderHandle) -> Self {
        Self {
            collaboration: None,
            owner: descriptor.owner.clone(),
            visibility: descriptor.visibility.clone(),
            descriptor,
            provider,
            owned_resource_expiry: None,
        }
    }

    pub(crate) fn with_owned_resource_expiry(mut self, expiry: OwnedResourceExpiry) -> Self {
        self.owned_resource_expiry = Some(expiry);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderRegistryError {
    #[error("provider capability is already registered: {0:?}")]
    Duplicate(CapabilityId),
    #[error("Skill registration requires the scoped catalog API")]
    SkillCatalogRequired,
    #[error("collaboration source requires a mounted handler registry")]
    CollaborationMountRequired,
    #[error("collaboration drain failed: {0}")]
    CollaborationDrain(String),
    #[error("collaboration source cannot acquire ownership: {0:?}")]
    OwnershipConflict(CapabilityId),
}

#[derive(Debug, thiserror::Error)]
pub enum SkillCatalogError {
    #[error("Skills provider is unavailable")]
    Unavailable,
    #[error("Skills provider is already registered")]
    DuplicateProvider,
    #[error("invalid Skill descriptor: {0:?}")]
    InvalidDescriptor(CapabilityId),
    #[error("Skill catalog contains a duplicate descriptor: {0:?}")]
    DuplicateDescriptor(CapabilityId),
    #[error("Skill catalog cannot replace an independently owned binding")]
    OwnershipConflict,
    #[error("Skill catalog ownership rejected: {0:?}")]
    Ownership(RegisterError),
    #[error("provider registry revision exhausted")]
    RevisionExhausted,
    #[error(transparent)]
    Provider(#[from] ProviderCallError),
}

#[derive(Clone)]
pub(crate) struct SkillBinding {
    pub(crate) registration: RegistrationToken,
    // Catalog descriptors track the lifecycle itself. Item descriptors belong
    // to the generation that produced their observation.
    pub(crate) provider_generation: Option<u64>,
}

#[derive(Clone)]
pub(crate) struct ProviderEntry {
    pub(crate) collaboration: Option<Arc<super::collaboration::Binding>>,
    pub(crate) descriptor: CapabilityDescriptor,
    pub(crate) provider: ProviderHandle,
    pub(crate) owner: OwnerRef,
    pub(crate) visibility: VisibilityScope,
    pub(crate) provider_id: ProviderId,
    pub(crate) skill_binding: Option<SkillBinding>,
    pub(crate) resource_binding: Option<ResourceBinding>,
    owned_resource_expiry: Option<OwnedResourceExpiry>,
}

impl ProviderEntry {
    pub(crate) fn owned_resource_expired(&self) -> bool {
        self.owned_resource_expiry
            .as_ref()
            .is_some_and(OwnedResourceExpiry::is_expired)
    }

    fn new(registration: ProviderRegistration, provider_id: ProviderId) -> Self {
        Self {
            collaboration: None,
            descriptor: registration.descriptor,
            provider: registration.provider,
            owner: registration.owner,
            visibility: registration.visibility,
            provider_id,
            skill_binding: None,
            resource_binding: None,
            owned_resource_expiry: registration.owned_resource_expiry,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProviderKey {
    id: CapabilityId,
    skill_scope: Option<VisibilityScope>,
}

impl ProviderKey {
    fn global(id: &CapabilityId) -> Self {
        Self {
            id: id.clone(),
            skill_scope: None,
        }
    }

    fn skill(id: &CapabilityId, visibility: &VisibilityScope) -> Self {
        Self {
            id: id.clone(),
            skill_scope: Some(visibility.clone()),
        }
    }
}

#[derive(Default)]
struct ProviderRegistryState {
    entries: HashMap<ProviderKey, ProviderEntry>,
    revision: u64,
}

/// A live notification for complete catalog publication or withdrawal.
#[derive(Clone)]
pub(crate) struct SkillPublication {
    scopes: HashSet<VisibilityScope>,
}

impl SkillPublication {
    pub(crate) fn scope_includes_skills(scope: &Scope) -> bool {
        scope.kind.is_none_or(|kind| kind == CapabilityKind::Skill)
            && scope
                .namespace
                .as_deref()
                .is_none_or(|name| name == SKILL_NAMESPACE)
    }

    pub(crate) fn affects(&self, scope: &Scope) -> bool {
        Self::scope_includes_skills(scope) && self.scopes.contains(&scope.visibility)
    }
}

/// The one Core authority for provider-shaped capability registrations.
#[derive(Clone)]
pub struct ProviderRegistry {
    state: Arc<RwLock<ProviderRegistryState>>,
    skill_changes: broadcast::Sender<SkillPublication>,
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        let (skill_changes, _) = broadcast::channel(16);
        Self {
            state: Arc::default(),
            skill_changes,
        }
    }
}

impl ProviderRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &self,
        registration: ProviderRegistration,
    ) -> Result<(), ProviderRegistryError> {
        if registration.collaboration.is_some() {
            return Err(ProviderRegistryError::CollaborationMountRequired);
        }
        if registration.descriptor.kind == CapabilityKind::Skill
            || registration.descriptor.id.namespace == SKILL_NAMESPACE
        {
            return Err(ProviderRegistryError::SkillCatalogRequired);
        }
        let key = ProviderKey::global(&registration.descriptor.id);
        let provider_id = registration.provider.provider_id();
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        if state.entries.contains_key(&key) {
            return Err(ProviderRegistryError::Duplicate(registration.descriptor.id));
        }
        state
            .entries
            .insert(key, ProviderEntry::new(registration, provider_id));
        state.revision = state.revision.saturating_add(1);
        Ok(())
    }

    pub(crate) fn publish_collaboration(
        &self,
        tree: &OwnershipTree,
        mut registration: ProviderRegistration,
        operations: Vec<super::collaboration::Operation>,
    ) -> Result<(), ProviderRegistryError> {
        let id = registration.descriptor.id.clone();
        let key = ProviderKey::global(&id);
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let contract = registration
            .collaboration
            .take()
            .expect("collaboration source");
        let old = state.entries.get(&key);
        let tokens = match old {
            Some(entry) => std::slice::from_ref(
                &entry
                    .collaboration
                    .as_ref()
                    .ok_or_else(|| ProviderRegistryError::Duplicate(id.clone()))?
                    .token,
            ),
            None => &[],
        };
        let mut issued = tree
            .replace_source_bindings(
                tokens,
                tokens.first(),
                [(
                    id.clone(),
                    registration.owner.clone(),
                    registration.descriptor.lifetime,
                    registration.visibility.clone(),
                )],
            )
            .ok()
            .flatten()
            .ok_or_else(|| ProviderRegistryError::OwnershipConflict(id.clone()))?;
        if let Some(entry) = old {
            // A replacement has already drained the previous runtime.
            let binding = entry.collaboration.as_ref().expect("checked source");
            binding.withdrawn.cancel();
            binding.retired.cancel();
        }
        state.revision = state.revision.saturating_add(1);
        registration.descriptor.revision = CapabilityRevision(state.revision);
        let provider_id = registration.provider.provider_id();
        let mut entry = ProviderEntry::new(registration, provider_id);
        entry.collaboration = Some(Arc::new(super::collaboration::Binding {
            contract,
            operations,
            token: issued.pop().expect("one source"),
            withdrawn: Default::default(),
            retired: Default::default(),
            roundtable: Default::default(),
            calls: Default::default(),
            apply: Default::default(),
            runtime: Default::default(),
            stop_error: Default::default(),
        }));
        state.entries.insert(key, entry);
        drop(state);
        tree.notify_source_bindings_changed();
        Ok(())
    }

    pub(crate) fn withdraw_collaboration(
        &self,
        tree: &OwnershipTree,
        id: &CapabilityId,
        token: &RegistrationToken,
    ) -> bool {
        let key = ProviderKey::global(id);
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = state.entries.get(&key).filter(|e| {
            e.collaboration
                .as_ref()
                .is_some_and(|binding| &binding.token == token)
        }) else {
            return false;
        };
        let Some(binding) = &entry.collaboration else {
            return false;
        };
        if !matches!(
            tree.replace_source_bindings(
                std::slice::from_ref(&binding.token),
                Some(&binding.token),
                []
            ),
            Ok(Some(_))
        ) {
            return false;
        }
        // The synchronous close/unregister path only unpublishes the entry.
        // The pending drain orders runtime retirement against SQLite commits.
        binding.withdrawn.cancel();
        state.entries.remove(&key);
        state.revision = state.revision.saturating_add(1);
        drop(state);
        tree.notify_source_bindings_changed();
        true
    }

    /// Commit host-owned Resources and their bindings as one publication.
    pub(crate) fn replace_owned_resources(
        &self,
        tree: &OwnershipTree,
        delta: OwnedDelta<'_>,
        publish: impl FnOnce(&[RegistrationToken]),
    ) -> Result<Vec<RegistrationToken>, String> {
        let OwnedDelta {
            retained,
            retiring,
            installing,
        } = delta;
        let mut expected = HashSet::with_capacity(retained.len() + retiring.len());
        for token in retained.iter().chain(retiring) {
            if !expected.insert(token.capability()) {
                return Err("Duplicate expected Resource binding".into());
            }
        }
        let mut ids = HashSet::with_capacity(installing.len());
        let mut pending = Vec::with_capacity(installing.len());
        let mut registrations = Vec::with_capacity(installing.len());
        for resource in installing {
            let descriptor = &resource.registration.descriptor;
            registrations.push((
                descriptor.id.clone(),
                descriptor.owner.clone(),
                descriptor.lifetime,
                descriptor.visibility.clone(),
            ));
            let provider_id = resource.registration.provider.provider_id();
            pending.push((
                ProviderEntry::new(resource.registration, provider_id),
                resource.contract,
                resource.source,
            ));
        }

        // Late cleanup is idempotent. A mixed publication must prove ownership
        // of every input, including entries it intends to replace or remove.
        let cleanup = retained.is_empty() && pending.is_empty();
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let current = |token: &RegistrationToken| {
            state
                .entries
                .get(&ProviderKey::global(token.capability()))
                .filter(|entry| {
                    entry
                        .resource_binding
                        .as_ref()
                        .is_some_and(|binding| binding.token == *token)
                })
        };
        let mut expiries = Vec::new();
        for token in retained {
            let Some(entry) = current(token).filter(|entry| !entry.owned_resource_expired()) else {
                return Err("Stale retained Resource binding".into());
            };
            expiries.extend(entry.owned_resource_expiry.iter().cloned());
        }
        let mut previous = HashMap::with_capacity(retiring.len());
        for token in retiring {
            if current(token).is_some() {
                previous.insert(token.capability(), token);
            } else if !cleanup {
                return Err("Stale retiring Resource binding".into());
            }
        }
        // Preserve input order when a duplicate precedes an invalid descriptor.
        for (entry, _, _) in &pending {
            let descriptor = &entry.descriptor;
            if descriptor.kind != CapabilityKind::Resource
                || descriptor.id.namespace == SKILL_NAMESPACE
                || descriptor.owner != entry.owner
                || descriptor.visibility != entry.visibility
            {
                return Err("Invalid owned Resource descriptor".into());
            }
            if !ids.insert(descriptor.id.clone())
                || (!previous.contains_key(&descriptor.id)
                    && state
                        .entries
                        .contains_key(&ProviderKey::global(&descriptor.id)))
            {
                return Err(ProviderRegistryError::Duplicate(descriptor.id.clone()).to_string());
            }
        }
        for (entry, _, _) in &pending {
            if entry.owned_resource_expired() {
                return Err("Expired Resource candidate".into());
            }
            expiries.extend(entry.owned_resource_expiry.iter().cloned());
        }
        let changed = !previous.is_empty() || !pending.is_empty();
        let next = state.revision.checked_add(1);
        if next.is_none() && !pending.is_empty() {
            return Err("Resource revision exhausted".into());
        }
        let (bindings, withdrew) = tree
            .replace_source_bindings_checked(
                previous.values().copied(),
                SourcePrerequisites::Retained(retained, &expiries),
                registrations,
                |bindings| {
                    if changed {
                        // At the revision ceiling only the authority withdrawal can commit.
                        let Some(revision) = next else { return };
                        state.revision = revision;
                        for id in previous.keys() {
                            if !ids.contains(*id) {
                                state.entries.remove(&ProviderKey::global(id));
                            }
                        }
                        for ((mut entry, contract, source), token) in
                            pending.into_iter().zip(bindings)
                        {
                            // A zero revision requests catalog assignment. Preserve explicit
                            // revisions supplied by an existing provider registration.
                            if entry.descriptor.revision == CapabilityRevision(0) {
                                entry.descriptor.revision = CapabilityRevision(revision);
                            }
                            entry.resource_binding = Some(ResourceBinding {
                                token: token.clone(),
                                contract,
                                source,
                            });
                            state
                                .entries
                                .insert(ProviderKey::global(token.capability()), entry);
                        }
                    } else if !retiring.is_empty() {
                        return;
                    }
                    publish(bindings);
                },
            )
            .map_err(|error| error.to_string())?;
        drop(state);
        if changed && (next.is_some() || withdrew) {
            tree.notify_source_bindings_changed();
        }
        Ok(bindings)
    }

    pub(crate) fn entry(&self, id: &CapabilityId) -> Option<ProviderEntry> {
        self.with_entry(id, |entry| entry.cloned())
    }

    pub(crate) fn with_entry<T>(
        &self,
        id: &CapabilityId,
        read: impl FnOnce(Option<&ProviderEntry>) -> T,
    ) -> T {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        read(state.entries.get(&ProviderKey::global(id)))
    }

    pub(crate) fn skill_entry(
        &self,
        id: &CapabilityId,
        visibility: &VisibilityScope,
    ) -> Result<ProviderEntry, ResolveError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let key = if *id == skill_catalog_id() && *visibility == VisibilityScope::default() {
            ProviderKey::global(id)
        } else {
            ProviderKey::skill(id, visibility)
        };
        state.entries.get(&key).cloned().ok_or_else(|| {
            if state.entries.keys().any(|entry| entry.id == *id) {
                ResolveError::NotVisible
            } else {
                ResolveError::Unknown
            }
        })
    }

    pub(crate) fn entries(&self) -> Vec<ProviderEntry> {
        self.map_entries(|entry| Some(entry.clone()))
    }

    /// Observe one provider catalogue cut while checking its owned bindings.
    pub(crate) fn map_entries<T>(&self, map: impl FnMut(&ProviderEntry) -> Option<T>) -> Vec<T> {
        self.state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .values()
            .filter(|entry| entry.skill_binding.is_none())
            .filter_map(map)
            .collect()
    }

    pub(crate) fn map_skill_entries<T>(
        &self,
        visibility: &VisibilityScope,
        map: impl FnMut(&ProviderEntry) -> Option<T>,
    ) -> Vec<T> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        state
            .entries
            .values()
            .filter(|entry| entry.skill_binding.is_some() && &entry.visibility == visibility)
            .filter_map(map)
            .collect()
    }

    pub(crate) fn subscribe_skill_changes(&self) -> broadcast::Receiver<SkillPublication> {
        self.skill_changes.subscribe()
    }

    pub(crate) fn register_skills_provider(
        &self,
        tree: &OwnershipTree,
        provider: ProviderHandle,
    ) -> Result<(), SkillCatalogError> {
        let provider_id = provider.provider_id();
        let id = skill_catalog_id();
        let key = ProviderKey::global(&id);
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        if state.entries.contains_key(&key) {
            return Err(SkillCatalogError::DuplicateProvider);
        }
        let revision = Self::next_revision(&state)?;
        let mut tokens = tree
            .replace_source_bindings(
                &[],
                None,
                [(
                    id.clone(),
                    OwnerRef::Runtime,
                    LifetimeScope::Runtime,
                    VisibilityScope::default(),
                )],
            )
            .map_err(SkillCatalogError::Ownership)?
            .ok_or(SkillCatalogError::OwnershipConflict)?;
        let registration = tokens
            .pop()
            .expect("catalog registration returns one binding");
        let descriptor = CapabilityDescriptor {
            id,
            kind: CapabilityKind::Skill,
            schema: SchemaRef {
                version: 1,
                fingerprint: [0; 32],
            },
            revision: CapabilityRevision(revision),
            lifetime: LifetimeScope::Runtime,
            visibility: VisibilityScope::default(),
            owner: OwnerRef::Runtime,
            services: Vec::new(),
            metadata: Default::default(),
            facets: CapabilityFacets::new().with(CapabilityFacet::ProviderLifecycle),
        };
        let mut entry =
            ProviderEntry::new(ProviderRegistration::new(descriptor, provider), provider_id);
        entry.skill_binding = Some(SkillBinding {
            registration,
            provider_generation: None,
        });
        state.entries.insert(key, entry);
        self.commit_revision(&mut state, revision, [VisibilityScope::default()].into());
        Ok(())
    }

    pub(crate) fn publish_skill_catalog(
        &self,
        tree: &OwnershipTree,
        visibility: &VisibilityScope,
        provider_generation: u64,
        descriptors: Vec<CapabilityDescriptor>,
    ) -> Result<u64, SkillCatalogError> {
        let catalog_id = skill_catalog_id();
        let mut seen = HashSet::new();
        for descriptor in &descriptors {
            if descriptor.kind != CapabilityKind::Skill
                || !is_skill_source_id(&descriptor.id)
                || &descriptor.visibility != visibility
                || descriptor.supports(CapabilityFacet::ProviderLifecycle)
            {
                return Err(SkillCatalogError::InvalidDescriptor(descriptor.id.clone()));
            }
            if !seen.insert(&descriptor.id) {
                return Err(SkillCatalogError::DuplicateDescriptor(
                    descriptor.id.clone(),
                ));
            }
        }
        let catalog = self
            .entry(&catalog_id)
            .ok_or(SkillCatalogError::Unavailable)?;
        let binding = catalog
            .skill_binding
            .as_ref()
            .expect("registered Skills catalog binding");
        // Order: provider lifecycle -> provider registry -> ownership tree.
        catalog.provider.with_snapshot(|lifecycle| {
            lifecycle.acquire_call(provider_generation)?;
            let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
            let previous = Self::skill_keys(&state, Some(visibility), None);
            let changed = !previous.is_empty() || !descriptors.is_empty();
            let revision = if changed {
                Self::next_revision(&state)?
            } else {
                state.revision
            };
            let mut tokens = tree
                .replace_source_bindings(
                    &Self::registrations(&state, &previous),
                    Some(&binding.registration),
                    descriptors.iter().map(|descriptor| {
                        (
                            descriptor.id.clone(),
                            descriptor.owner.clone(),
                            descriptor.lifetime,
                            visibility.clone(),
                        )
                    }),
                )
                .map_err(SkillCatalogError::Ownership)?
                .ok_or(SkillCatalogError::OwnershipConflict)?
                .into_iter()
                .map(|token| (token.capability().clone(), token))
                .collect::<HashMap<_, _>>();
            for key in previous {
                state.entries.remove(&key);
            }
            for mut descriptor in descriptors {
                let key = ProviderKey::skill(&descriptor.id, visibility);
                let registration = tokens
                    .remove(&descriptor.id)
                    .expect("one binding per Skill");
                descriptor.revision = CapabilityRevision(revision);
                let mut entry = ProviderEntry::new(
                    ProviderRegistration::new(descriptor, catalog.provider.clone()),
                    catalog.provider_id.clone(),
                );
                entry.skill_binding = Some(SkillBinding {
                    registration,
                    provider_generation: Some(provider_generation),
                });
                state.entries.insert(key, entry);
            }
            if changed {
                self.commit_revision(&mut state, revision, [visibility.clone()].into());
            }
            Ok(revision)
        })
    }

    pub(crate) fn withdraw_skill_catalogs(
        &self,
        tree: &OwnershipTree,
        provider_generation: u64,
        visibility: Option<&VisibilityScope>,
    ) -> Result<u64, SkillCatalogError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let previous = Self::skill_keys(&state, visibility, Some(provider_generation));
        if previous.is_empty() {
            return Ok(state.revision);
        }
        let revision = Self::next_revision(&state)?;
        tree.replace_source_bindings(&Self::registrations(&state, &previous), None, [])
            .expect("withdrawal allocates no binding generations")
            .expect("withdrawal claims no new bindings");
        let scopes = previous
            .into_iter()
            .filter_map(|key| {
                state.entries.remove(&key);
                key.skill_scope
            })
            .collect();
        self.commit_revision(&mut state, revision, scopes);
        Ok(revision)
    }

    fn skill_keys(
        state: &ProviderRegistryState,
        visibility: Option<&VisibilityScope>,
        provider_generation: Option<u64>,
    ) -> Vec<ProviderKey> {
        state
            .entries
            .iter()
            .filter_map(|(key, entry)| {
                let scope = key.skill_scope.as_ref()?;
                let generation = entry.skill_binding.as_ref()?.provider_generation?;
                (visibility.is_none_or(|requested| requested == scope)
                    && provider_generation.is_none_or(|requested| requested == generation))
                .then(|| key.clone())
            })
            .collect()
    }

    fn registrations(
        state: &ProviderRegistryState,
        keys: &[ProviderKey],
    ) -> Vec<RegistrationToken> {
        keys.iter()
            .map(|key| {
                state.entries[key]
                    .skill_binding
                    .as_ref()
                    .expect("Skill binding")
                    .registration
                    .clone()
            })
            .collect()
    }

    fn next_revision(state: &ProviderRegistryState) -> Result<u64, SkillCatalogError> {
        state
            .revision
            .checked_add(1)
            .ok_or(SkillCatalogError::RevisionExhausted)
    }

    fn commit_revision(
        &self,
        state: &mut ProviderRegistryState,
        revision: u64,
        scopes: HashSet<VisibilityScope>,
    ) {
        state.revision = revision;
        let _ = self.skill_changes.send(SkillPublication { scopes });
    }

    #[must_use]
    pub fn revision(&self) -> u64 {
        self.state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::descriptor::{
        CapabilityFacet, CapabilityFacets, CapabilityKind, CapabilityRevision, ProjectionMetadata,
        SchemaRef,
    };
    use crate::capability::ownership::{LifetimeScope, OwnerRef};
    use crate::capability::provider::{ProviderLifecycle, ProviderTransport};

    impl ProviderRegistry {
        pub(crate) fn exhaust_revision_for_test(&self) {
            self.state.write().unwrap().revision = u64::MAX;
        }
    }

    #[test]
    fn mixed_replacement_retires_old_scope_and_preserves_new_bindings() {
        use crate::gateway::{network_access as network, security::authorization as auth};
        let registry = ProviderRegistry::new();
        let tree = OwnershipTree::new();
        let old = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![network::registration(), auth::registration()],
                },
                |_| {},
            )
            .unwrap();
        let mut moved = network::registration();
        let scope = VisibilityScope {
            principal: Some("new".into()),
            ..Default::default()
        };
        moved.registration.descriptor.visibility = scope.clone();
        moved.registration.visibility = scope.clone();
        let mut added = auth::registration();
        added.registration.descriptor.id.name = "new-item".into();
        let added_id = added.registration.descriptor.id.clone();
        let mut events = tree.subscribe_changes();
        let current = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &old,
                    installing: vec![moved, added],
                },
                |_| {},
            )
            .unwrap();
        assert_eq!(
            registry
                .entry(&network::capability_id())
                .unwrap()
                .visibility,
            scope
        );
        assert!(registry.entry(&auth::capability_id()).is_none());
        assert!(registry.entry(&added_id).is_some());
        assert!(old
            .iter()
            .all(|token| tree.registration_generation(token).is_none()));
        registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &old,
                    installing: vec![],
                },
                |_| {},
            )
            .unwrap();
        assert!(current
            .iter()
            .all(|token| tree.registration_generation(token).is_some()));
        assert_eq!(registry.revision(), 2);
        events.try_recv().unwrap();
        assert!(events.is_empty());
    }

    #[test]
    fn scope_conflict_rolls_back_the_entire_replacement() {
        use crate::gateway::{network_access as network, security::authorization as auth};
        let registry = ProviderRegistry::new();
        let tree = OwnershipTree::new();
        let old = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![network::registration(), auth::registration()],
                },
                |_| {},
            )
            .unwrap();
        let scope = VisibilityScope {
            principal: Some("occupied".into()),
            ..Default::default()
        };
        tree.register(
            auth::capability_id(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            scope.clone(),
        )
        .unwrap();
        let mut moved = auth::registration();
        moved.registration.descriptor.visibility = scope.clone();
        moved.registration.visibility = scope;
        let events = tree.subscribe_changes();
        let error = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &old,
                    installing: vec![network::registration(), moved],
                },
                |_| panic!("published a conflicting batch"),
            )
            .unwrap_err();
        assert!(error.contains(&auth::capability_id().name), "{error}");
        assert!(events.is_empty());
        assert_eq!(registry.revision(), 1);
        for token in old {
            assert!(tree.registration_generation(&token).is_some());
            let entry = registry.entry(token.capability()).unwrap();
            assert_eq!(entry.resource_binding.unwrap().token, token);
            assert_eq!(entry.descriptor.revision, CapabilityRevision(1));
        }
    }

    #[test]
    fn owned_batch_stale_retained_aborts() {
        use crate::gateway::{network_access as network, security::authorization as auth};
        for case in [
            "stale",
            "stale retiring",
            "revoked",
            "foreign",
            "expired",
            "expired candidate",
            "duplicate",
            "overlap",
            "conflict",
            "exhausted",
        ] {
            let registry = ProviderRegistry::new();
            let tree = OwnershipTree::new();
            let expiry = OwnedResourceExpiry::default();
            let keep = registry
                .replace_owned_resources(
                    &tree,
                    OwnedDelta {
                        retained: &[],
                        retiring: &[],
                        installing: vec![network::registration().with_expiry(expiry.clone())],
                    },
                    |_| {},
                )
                .unwrap();
            let old = registry
                .replace_owned_resources(
                    &tree,
                    OwnedDelta {
                        retained: &keep,
                        retiring: &[],
                        installing: vec![auth::registration()],
                    },
                    |_| {},
                )
                .unwrap();
            let mut retained = keep.clone();
            let mut installing = vec![auth::registration()];
            match case {
                "stale" => assert!(tree.rollback_if_matches(&keep[0])),
                "stale retiring" => assert!(tree.rollback_if_matches(&old[0])),
                "revoked" => assert!(tree.revoke(keep[0].capability())),
                "foreign" => tree
                    .register(
                        network::capability_id(),
                        OwnerRef::Run(crate::capability::ownership::RunId("other".into())),
                        LifetimeScope::Runtime,
                        Default::default(),
                    )
                    .unwrap(),
                "expired" => expiry.expire(),
                "expired candidate" => {
                    let candidate = OwnedResourceExpiry::default();
                    candidate.expire();
                    installing = vec![auth::registration().with_expiry(candidate)];
                }
                "duplicate" => retained.push(keep[0].clone()),
                "overlap" => retained.push(old[0].clone()),
                "conflict" => installing.push(network::registration()),
                "exhausted" => registry.exhaust_revision_for_test(),
                _ => unreachable!(),
            }
            let revision_before = registry.revision();
            let generation = tree.registration_generation(&old[0]);
            let events = tree.subscribe_changes();
            let mut publishes = 0;
            let result = registry.replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &retained,
                    retiring: &old,
                    installing,
                },
                |_| publishes += 1,
            );
            assert!(result.is_err(), "{case}");
            let revision_after = registry.revision();
            assert_eq!(revision_after, revision_before);
            assert_eq!(publishes, 0);
            assert_eq!(tree.registration_generation(&old[0]), generation);
            assert!(events.is_empty());
        }
    }

    #[test]
    fn owned_batch_expiry_while_waiting_for_tree_aborts() {
        use crate::capability::ownership::BEFORE_SOURCE_LOCK;
        use crate::gateway::{network_access as network, security::authorization as auth};
        for expire_retained in [true, false] {
            let registry = ProviderRegistry::new();
            let tree = OwnershipTree::new();
            let retained = OwnedResourceExpiry::default();
            let candidate = OwnedResourceExpiry::default();
            let old = registry
                .replace_owned_resources(
                    &tree,
                    OwnedDelta {
                        retained: &[],
                        retiring: &[],
                        installing: vec![
                            network::registration().with_expiry(retained.clone()),
                            auth::registration(),
                        ],
                    },
                    |_| {},
                )
                .unwrap();
            let revision = registry.revision();
            let generation = tree.registration_generation(&old[1]).unwrap();
            let events = tree.subscribe_changes();
            let mut publishes = 0;
            let (reached, waiting) = crate::sync_primitives::mpsc::channel();
            let result = std::thread::scope(|scope| {
                let update = tree
                    .with_current_binding(
                        old[1].capability(),
                        &Default::default(),
                        generation,
                        &OwnerRef::Runtime,
                        &LifetimeScope::Runtime,
                        || {
                            let update = scope.spawn(|| {
                                BEFORE_SOURCE_LOCK
                                    .set(Some(Box::new(move || reached.send(()).unwrap())));
                                registry.replace_owned_resources(
                                    &tree,
                                    OwnedDelta {
                                        retained: &old[..1],
                                        retiring: &old[1..],
                                        installing: vec![
                                            auth::registration().with_expiry(candidate.clone())
                                        ],
                                    },
                                    |_| publishes += 1,
                                )
                            });
                            waiting
                                .recv_timeout(std::time::Duration::from_secs(5))
                                .unwrap();
                            if expire_retained {
                                retained.expire();
                            } else {
                                candidate.expire();
                            }
                            update
                        },
                    )
                    .unwrap();
                update.join().unwrap()
            });
            assert!(result.is_err(), "expire_retained={expire_retained}");
            assert_eq!(registry.revision(), revision);
            assert_eq!(publishes, 0);
            assert_eq!(tree.registration_generation(&old[1]), Some(generation));
            assert!(events.is_empty());
        }
    }

    #[test]
    fn owned_batch_tombstone_allows_unrelated_replacement() {
        use crate::gateway::{network_access as network, security::authorization as auth};
        let registry = ProviderRegistry::new();
        let tree = OwnershipTree::new();
        let old = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![network::registration(), auth::registration()],
                },
                |_| {},
            )
            .unwrap();
        assert!(tree.revoke(&network::capability_id()));
        let current = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &old,
                    installing: vec![auth::registration()],
                },
                |_| {},
            )
            .unwrap();
        assert!(tree.is_revoked(&network::capability_id()));
        assert!(registry.entry(&network::capability_id()).is_none());
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].capability(), &auth::capability_id());
        assert!(tree.registration_generation(&current[0]).is_some());
    }

    #[test]
    fn owned_batch_one_notification() {
        use crate::gateway::{network_access as network, security::authorization as auth};
        let registry = ProviderRegistry::new();
        let tree = OwnershipTree::new();
        let keep = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![network::registration()],
                },
                |_| {},
            )
            .unwrap();
        let old = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &keep,
                    retiring: &[],
                    installing: vec![auth::registration()],
                },
                |_| {},
            )
            .unwrap();
        let before = registry.revision();
        let mut changes = tree.subscribe_changes();
        let mut publishes = 0;
        let installing: Vec<_> = (0..16)
            .map(|i| {
                let mut resource = auth::registration();
                if i != 0 {
                    resource.registration.descriptor.id.name = format!("new-{i}");
                }
                resource
            })
            .collect();
        let expected: Vec<_> = installing
            .iter()
            .map(|item| item.registration().descriptor.id.clone())
            .collect();
        let current = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &keep,
                    retiring: &old,
                    installing,
                },
                |bindings| {
                    assert!(changes.is_empty());
                    assert!(bindings
                        .iter()
                        .map(RegistrationToken::capability)
                        .eq(&expected));
                    publishes += 1;
                },
            )
            .unwrap();
        assert!(current
            .iter()
            .map(RegistrationToken::capability)
            .eq(&expected));
        assert_eq!(publishes, 1);
        let revision_delta = registry.revision() - before;
        let events = changes.len();
        assert_eq!((revision_delta, events), (1, 1));
        changes.try_recv().unwrap();
        assert!(tree.registration_generation(&old[0]).is_none());
        assert!(tree.registration_generation(&keep[0]).is_some());
        assert_eq!(
            registry
                .entry(keep[0].capability())
                .unwrap()
                .descriptor
                .revision,
            CapabilityRevision(1)
        );
        let before = registry.revision();
        let routes = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &keep,
                    retiring: &[],
                    installing: vec![],
                },
                |_| publishes += 1,
            )
            .unwrap();
        assert!(routes.is_empty());
        assert_eq!(publishes, 2);
        let revision_delta = registry.revision() - before;
        let events = changes.len();
        assert_eq!((revision_delta, events), (0, 0));
    }

    #[test]
    fn owned_batch_error_priority_and_notifications() {
        use crate::gateway::network_access as network;
        let registry = ProviderRegistry::new();
        let tree = OwnershipTree::new();
        let mut changes = tree.subscribe_changes();
        let mut callbacks = 0;
        registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![],
                },
                |_| callbacks += 1,
            )
            .unwrap();
        assert_eq!(callbacks, 1);
        assert!(changes.is_empty());
        let tokens = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![network::registration()],
                },
                |_| {
                    assert!(changes.is_empty());
                    callbacks += 1;
                },
            )
            .unwrap();
        changes.try_recv().unwrap();
        assert!(changes.is_empty());
        let mut invalid = network::registration();
        invalid.registration.descriptor.id.namespace = SKILL_NAMESPACE.into();
        let error = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![network::registration(), invalid],
                },
                |_| callbacks += 1,
            )
            .unwrap_err();
        assert_eq!(
            error,
            ProviderRegistryError::Duplicate(tokens[0].capability().clone()).to_string()
        );
        assert_eq!(callbacks, 2);
        assert_eq!(registry.revision(), 1);
        assert!(changes.is_empty());
        assert!(tree.registration_generation(&tokens[0]).is_some());
    }

    #[test]
    fn owned_batch_preflight_and_late_retirement() {
        use crate::gateway::{network_access as network, security::authorization as auth};
        for case in [
            "conflict",
            "duplicate",
            "revoked",
            "disposed",
            "exhausted",
            "replace",
        ] {
            let registry = ProviderRegistry::new();
            let tree = OwnershipTree::new();
            let old = registry
                .replace_owned_resources(
                    &tree,
                    OwnedDelta {
                        retained: &[],
                        retiring: &[],
                        installing: vec![network::registration()],
                    },
                    |_| {},
                )
                .unwrap();
            let mut batch = vec![network::registration(), auth::registration()];
            match case {
                "conflict" => tree
                    .register(
                        auth::capability_id(),
                        OwnerRef::Runtime,
                        LifetimeScope::Runtime,
                        Default::default(),
                    )
                    .unwrap(),
                "duplicate" => batch.push(auth::registration()),
                "revoked" => {
                    tree.revoke(&auth::capability_id());
                }
                "disposed" => {
                    tree.dispose(LifetimeScope::Runtime);
                }
                "exhausted" => tree.exhaust_generation_for_test(),
                _ => {}
            }
            let previous = tree.registration_generation(&old[0]);
            let mut events = tree.subscribe_changes();
            let result = registry.replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &old,
                    installing: batch,
                },
                |_| assert_eq!(case, "replace"),
            );
            if case != "replace" {
                let message = result.unwrap_err();
                if case == "conflict" {
                    assert!(message.contains(&auth::capability_id().name), "{message}");
                }
                assert_eq!(registry.revision(), 1);
                assert_eq!(tree.registration_generation(&old[0]), previous);
                assert_eq!(registry.entries().len(), 1);
            } else {
                let current = result.unwrap();
                events.try_recv().unwrap();
                registry
                    .replace_owned_resources(
                        &tree,
                        OwnedDelta {
                            retained: &[],
                            retiring: &old,
                            installing: vec![],
                        },
                        |_| {},
                    )
                    .unwrap();
                assert_eq!(registry.revision(), 2);
                assert_eq!(registry.entries().len(), 2);
                for token in current {
                    assert!(tree.registration_generation(&token).is_some());
                    assert_eq!(
                        registry
                            .entry(token.capability())
                            .unwrap()
                            .descriptor
                            .revision,
                        CapabilityRevision(2)
                    );
                }
            }
            assert!(events.is_empty());
        }
    }

    #[test]
    fn foreign_tree_token_cannot_retire_local_binding() {
        use crate::capability::ownership::BoundRevoke;

        let fresh = || {
            let tree = OwnershipTree::new();
            let registry = ProviderRegistry::new();
            let tokens = registry
                .replace_owned_resources(
                    &tree,
                    OwnedDelta {
                        retained: &[],
                        retiring: &[],
                        installing: vec![crate::gateway::network_access::registration()],
                    },
                    |_| {},
                )
                .unwrap();
            (tree, registry, tokens)
        };
        let (issuer, _, foreign) = fresh();
        let (tree, registry, local) = fresh();
        let before = tree.registration_generation(&local[0]).unwrap();
        let changes = tree.subscribe_changes();
        let lookup = tree.registration_generation(&foreign[0]);
        let admitted = tree.with_current_registration(&foreign[0], before, || ());
        registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &foreign,
                    installing: vec![],
                },
                |_| {},
            )
            .unwrap();
        let remaining = tree.registration_generation(&local[0]);
        drop(issuer);
        let (another, _, _) = fresh();
        let revoked = another.revoke_registration(&foreign[0]);
        let (last, _, _) = fresh();
        let rolled_back = last.rollback_if_matches(&foreign[0]);
        assert_eq!(
            (lookup, admitted, remaining, revoked, rolled_back),
            (None, None, Some(before), BoundRevoke::NotBound, false)
        );
        assert!(changes.is_empty());
        registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &local,
                    installing: vec![],
                },
                |_| {},
            )
            .unwrap();
        assert_eq!(tree.registration_generation(&local[0]), None);
        assert!(!changes.is_empty());
    }

    #[test]
    fn owned_batch_cannot_retire_another_registry_binding() {
        let tree = OwnershipTree::new();
        let registry = ProviderRegistry::new();
        let other = ProviderRegistry::new();
        let tokens = other
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![crate::gateway::network_access::registration()],
                },
                |_| {},
            )
            .unwrap();
        let before = tree.registration_generation(&tokens[0]).unwrap();
        let changes = tree.subscribe_changes();
        assert!(registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &tokens,
                    retiring: &[],
                    installing: vec![],
                },
                |_| panic!("foreign routing")
            )
            .is_err());
        registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &tokens,
                    installing: vec![],
                },
                |_| {},
            )
            .unwrap();
        assert_eq!(tree.registration_generation(&tokens[0]), Some(before));
        assert!(changes.is_empty());
        assert!(registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &tokens,
                    installing: vec![crate::gateway::network_access::registration()]
                },
                |_| panic!("foreign replacement")
            )
            .is_err());
        assert_eq!(tree.registration_generation(&tokens[0]), Some(before));
        assert_eq!(registry.revision(), 0);
        assert!(changes.is_empty());
    }

    #[test]
    fn owned_batch_revision_exhaustion_is_fail_closed() {
        let registry = ProviderRegistry::new();
        let tree = OwnershipTree::new();
        registry.state.write().unwrap().revision = u64::MAX - 1;
        let batch = || {
            vec![
                crate::gateway::network_access::registration(),
                crate::gateway::security::authorization::registration(),
            ]
        };
        let tokens = registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: batch(),
                },
                |_| {},
            )
            .unwrap();
        assert_eq!(registry.revision(), u64::MAX);
        let mut events = tree.subscribe_changes();
        assert!(registry
            .replace_owned_resources(
                &tree,
                OwnedDelta {
                    retained: &[],
                    retiring: &tokens,
                    installing: batch()
                },
                |_| panic!("published exhausted revision")
            )
            .is_err());
        assert!(events.is_empty());
        assert!(tokens
            .iter()
            .all(|token| tree.registration_generation(token).is_some()));
        for attempt in 0..2 {
            registry
                .replace_owned_resources(
                    &tree,
                    OwnedDelta {
                        retained: &[],
                        retiring: &tokens,
                        installing: vec![],
                    },
                    |_| panic!("republished the final catalog"),
                )
                .unwrap();
            assert_eq!(registry.entries().len(), tokens.len());
            for token in &tokens {
                assert!(tree.registration_generation(token).is_none());
                let entry = registry.entry(token.capability()).unwrap();
                assert_eq!(entry.resource_binding.unwrap().token, *token);
                assert_eq!(entry.descriptor.revision, CapabilityRevision(u64::MAX));
            }
            if attempt == 0 {
                events.try_recv().unwrap();
            }
        }
        assert!(events.is_empty());
        assert_eq!(registry.revision(), u64::MAX);
    }

    #[test]
    fn registration_preserves_provider_identity_and_revision() {
        let provider = ProviderHandle::new(ProviderLifecycle::ready(
            ProviderId::new("test/provider").unwrap(),
            ProviderTransport::InProcess,
        ));
        let descriptor = CapabilityDescriptor {
            id: CapabilityId {
                namespace: "aleph/resources".into(),
                name: "test".into(),
            },
            kind: CapabilityKind::Resource,
            schema: SchemaRef {
                version: 1,
                fingerprint: [0; 32],
            },
            revision: CapabilityRevision(0),
            lifetime: LifetimeScope::Runtime,
            visibility: VisibilityScope::default(),
            owner: OwnerRef::Runtime,
            services: Vec::new(),
            metadata: ProjectionMetadata::default(),
            facets: CapabilityFacets::new().with(CapabilityFacet::ProviderLifecycle),
        };
        let registry = ProviderRegistry::new();
        registry
            .register(ProviderRegistration::new(
                descriptor.clone(),
                provider.clone(),
            ))
            .unwrap();
        let entry = registry.entry(&descriptor.id).unwrap();
        assert_eq!(entry.provider_id.as_str(), "test/provider");
        assert_eq!(entry.provider.snapshot().1, 1);
        assert_eq!(registry.revision(), 1);
    }
}
