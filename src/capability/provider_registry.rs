//! Core-owned registry for provider-shaped capabilities.
//!
//! This registry stores descriptors and lifecycle handles. Source owners run
//! their resources and publish lifecycle transitions.

use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
    CapabilityRevision, SchemaRef,
};
use crate::capability::facade::{ResolveError, Scope};
use crate::capability::ownership::{
    LifetimeScope, OwnerRef, OwnershipTree, RegisterError, RegistrationToken, VisibilityScope,
};
use crate::capability::provider::{ProviderCallError, ProviderHandle, ProviderId};
use crate::sync_primitives::{Arc, PoisonError, RwLock};
use std::collections::{hash_map::Entry, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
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

/// A source-owned retirement marker for an owned Resource publication.
#[derive(Clone, Debug, Default)]
pub(crate) struct OwnedResourceExpiry(Arc<AtomicBool>);

impl OwnedResourceExpiry {
    pub(crate) fn expire(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn is_expired(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl PartialEq for OwnedResourceExpiry {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for OwnedResourceExpiry {}

#[derive(Clone)]
pub struct ProviderRegistration {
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
    pub(crate) descriptor: CapabilityDescriptor,
    pub(crate) provider: ProviderHandle,
    pub(crate) owner: OwnerRef,
    pub(crate) visibility: VisibilityScope,
    pub(crate) provider_id: ProviderId,
    pub(crate) skill_binding: Option<SkillBinding>,
    pub(crate) resource_binding: Option<crate::capability::owned_resource::ResourceBinding>,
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

    /// Commit host-owned Resources and their bindings as one publication.
    pub(crate) fn replace_owned_resources(
        &self,
        tree: &OwnershipTree,
        previous: &[RegistrationToken],
        registrations: Vec<crate::capability::owned_resource::OwnedResource>,
        publish: impl FnOnce(&[RegistrationToken]),
    ) -> Result<Vec<RegistrationToken>, String> {
        let mut retiring = HashMap::with_capacity(previous.len());
        let mut pending = HashMap::with_capacity(registrations.len());
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        for token in previous {
            if state
                .entries
                .get(&ProviderKey::global(token.capability()))
                .and_then(|entry| entry.resource_binding.as_ref())
                .map(|binding| &binding.token)
                == Some(token)
            {
                retiring.insert(token.capability(), token);
            }
        }
        for resource in registrations {
            let descriptor = &resource.registration.descriptor;
            if descriptor.kind != CapabilityKind::Resource
                || descriptor.id.namespace == SKILL_NAMESPACE
            {
                return Err("Invalid owned Resource descriptor".into());
            }
            if !retiring.contains_key(&descriptor.id)
                && state
                    .entries
                    .contains_key(&ProviderKey::global(&descriptor.id))
            {
                return Err(ProviderRegistryError::Duplicate(descriptor.id.clone()).to_string());
            }
            match pending.entry(descriptor.id.clone()) {
                Entry::Vacant(slot) => {
                    slot.insert(resource);
                }
                Entry::Occupied(slot) => {
                    return Err(ProviderRegistryError::Duplicate(slot.key().clone()).to_string())
                }
            }
        }
        let changed = !retiring.is_empty() || !pending.is_empty();
        let next = state.revision.checked_add(1);
        if next.is_none() && !pending.is_empty() {
            return Err("Resource revision exhausted".into());
        }
        let (bindings, withdrew) = tree
            .replace_source_bindings_checked(
                retiring.values().copied(),
                None,
                pending.values().map(|resource| {
                    let descriptor = &resource.registration.descriptor;
                    (
                        descriptor.id.clone(),
                        descriptor.owner.clone(),
                        descriptor.lifetime,
                        descriptor.visibility.clone(),
                    )
                }),
            )
            .map_err(|error| error.to_string())?;
        let Some(revision) = next else {
            drop(state);
            if withdrew {
                tree.notify_source_bindings_changed();
            }
            return Ok(bindings);
        };
        if changed {
            state.revision = revision;
        }
        let revision = CapabilityRevision(state.revision);
        for id in retiring.into_keys() {
            if !pending.contains_key(id) {
                state.entries.remove(&ProviderKey::global(id));
            }
        }
        for binding in &bindings {
            let (id, resource) = pending
                .remove_entry(binding.capability())
                .expect("registered Resource");
            let mut registration = resource.registration;
            registration.descriptor.revision = revision;
            let provider_id = registration.provider.provider_id();
            let mut entry = ProviderEntry::new(registration, provider_id);
            entry.resource_binding = Some(crate::capability::owned_resource::ResourceBinding {
                token: binding.clone(),
                contract: resource.contract,
                source: resource.source,
            });
            state.entries.insert(
                ProviderKey {
                    id,
                    skill_scope: None,
                },
                entry,
            );
        }
        publish(&bindings);
        drop(state);
        if changed {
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
                &[],
                vec![network::registration(), auth::registration()],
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
            .replace_owned_resources(&tree, &old, vec![moved, added], |_| {})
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
            .replace_owned_resources(&tree, &old, vec![], |_| {})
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
                &[],
                vec![network::registration(), auth::registration()],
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
            .replace_owned_resources(&tree, &old, vec![network::registration(), moved], |_| {
                panic!("published a conflicting batch")
            })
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
    fn owned_batch_error_priority_and_notifications() {
        use crate::gateway::network_access as network;
        let registry = ProviderRegistry::new();
        let tree = OwnershipTree::new();
        let mut changes = tree.subscribe_changes();
        let mut callbacks = 0;
        registry
            .replace_owned_resources(&tree, &[], vec![], |_| callbacks += 1)
            .unwrap();
        assert_eq!(callbacks, 1);
        assert!(changes.is_empty());
        let tokens = registry
            .replace_owned_resources(&tree, &[], vec![network::registration()], |_| {
                assert!(changes.is_empty());
                callbacks += 1;
            })
            .unwrap();
        changes.try_recv().unwrap();
        assert!(changes.is_empty());
        let mut invalid = network::registration();
        invalid.registration.descriptor.id.namespace = SKILL_NAMESPACE.into();
        let error = registry
            .replace_owned_resources(&tree, &[], vec![network::registration(), invalid], |_| {
                callbacks += 1
            })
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
                .replace_owned_resources(&tree, &[], vec![network::registration()], |_| {})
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
            let result = registry
                .replace_owned_resources(&tree, &old, batch, |_| assert_eq!(case, "replace"));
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
                    .replace_owned_resources(&tree, &old, vec![], |_| {})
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
                    &[],
                    vec![crate::gateway::network_access::registration()],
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
            .replace_owned_resources(&tree, &foreign, vec![], |_| {})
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
            .replace_owned_resources(&tree, &local, vec![], |_| {})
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
                &[],
                vec![crate::gateway::network_access::registration()],
                |_| {},
            )
            .unwrap();
        let before = tree.registration_generation(&tokens[0]).unwrap();
        let changes = tree.subscribe_changes();
        registry
            .replace_owned_resources(&tree, &tokens, vec![], |_| {})
            .unwrap();
        assert_eq!(tree.registration_generation(&tokens[0]), Some(before));
        assert!(changes.is_empty());
        assert!(registry
            .replace_owned_resources(
                &tree,
                &tokens,
                vec![crate::gateway::network_access::registration()],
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
            .replace_owned_resources(&tree, &[], batch(), |_| {})
            .unwrap();
        assert_eq!(registry.revision(), u64::MAX);
        let mut events = tree.subscribe_changes();
        assert!(registry
            .replace_owned_resources(&tree, &tokens, batch(), |_| panic!(
                "published exhausted revision"
            ))
            .is_err());
        assert!(events.is_empty());
        assert!(tokens
            .iter()
            .all(|token| tree.registration_generation(token).is_some()));
        for attempt in 0..2 {
            registry
                .replace_owned_resources(&tree, &tokens, vec![], |_| {
                    panic!("republished the final catalog")
                })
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
