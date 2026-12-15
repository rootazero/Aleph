//! Source-local, serialized publication of live provider identities.

use super::{
    descriptor::CapabilityId,
    facade::BackendSourceEvidence,
    owned_resource::{OwnedDelta, OwnedResource, ResourceContract, ResourceOrder, ResourceSource},
    ownership::{OwnershipTree, RegistrationToken, VisibilityScope},
    policy_runtime::{CapabilityCallContext, RunningCapabilityCall},
    provider::ProviderHandle,
    zahir_facade::ZahirFacade,
};
use crate::{
    error::AlephError,
    sync_primitives::{Arc, Mutex, PoisonError},
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub(crate) struct ResourceSpec {
    name: String,
    revision: Uuid,
    status: Value,
}

impl ResourceSpec {
    pub(crate) fn new(name: impl Into<String>, revision: Uuid, status: Value) -> Self {
        Self {
            name: name.into(),
            revision,
            status,
        }
    }
}

#[derive(Clone)]
pub(crate) struct ResourceLease(Arc<Binding>);

type Publish<'a> = dyn FnMut(&Arc<OwnershipTree>, &[RegistrationToken]) + 'a;

trait ResourceAuthority: Send + Sync {
    fn begin(&self, binding: &Binding) -> crate::error::Result<RunningCapabilityCall>;
    fn replace(&self, delta: OwnedDelta<'_>, publish: &mut Publish<'_>) -> Result<(), String>;
}

struct Binding {
    facade: Arc<dyn ResourceAuthority>,
    tree: Arc<OwnershipTree>,
    provider: ProviderHandle,
    token: RegistrationToken,
    revision: Uuid,
    status: Arc<Value>,
}

impl ResourceLease {
    pub(crate) fn admit(&self) -> crate::error::Result<()> {
        self.begin().map(drop)
    }

    pub(crate) fn begin(&self) -> crate::error::Result<RunningCapabilityCall> {
        self.0.facade.begin(&self.0)
    }
}

impl ResourceAuthority for ZahirFacade {
    fn replace(&self, delta: OwnedDelta<'_>, publish: &mut Publish<'_>) -> Result<(), String> {
        self.replace_owned_resources(delta, publish).map(drop)
    }

    fn begin(&self, binding: &Binding) -> crate::error::Result<RunningCapabilityCall> {
        let id = binding.token.capability();
        let call = CapabilityCallContext::for_current_turn(format!("{}/{}", id.namespace, id.name));
        let visibility = VisibilityScope {
            principal: call.principal().map(str::to_owned),
            workspace: call.workspace().map(str::to_owned),
            ..Default::default()
        };
        let denied = || AlephError::PermissionDenied {
            message: "Provider binding expired or access denied".into(),
            suggestion: None,
        };
        let lease = self
            .resolve_public_resource_for_call(id, &visibility)
            .map_err(|_| denied())?;
        let BackendSourceEvidence::Provider {
            provider_id,
            provider_generation,
        } = &lease.source
        else {
            return Err(denied());
        };
        if *provider_id != binding.provider.provider_id()
            || binding.tree.registration_generation(&binding.token) != Some(lease.owner_generation)
        {
            return Err(denied());
        }
        let admission = self
            .admit_provider_policy_for_call(&lease, &binding.provider, *provider_generation, &call)
            .map_err(|_| denied())?;
        binding
            .tree
            .with_current_registration(&binding.token, lease.owner_generation, || {
                binding.provider.acquire_call(*provider_generation)
            })
            .ok_or_else(denied)?
            .map_err(|_| denied())?;
        Ok(admission)
    }
}

/// The source owns both this set and the runtime snapshot. The callback may
/// swap prepared routes but must never perform I/O or re-enter the registry.
pub(crate) struct ResourceSet {
    facade: Arc<dyn ResourceAuthority>,
    namespace: &'static str,
    contract: ResourceContract,
    bindings: Mutex<HashMap<String, ResourceLease>>,
}

impl ResourceSet {
    pub(crate) fn new(
        facade: Arc<ZahirFacade>,
        namespace: &'static str,
        contract: &'static str,
    ) -> Self {
        Self {
            facade,
            namespace,
            contract: ResourceContract::operator(
                &json!({"contract":contract,"contract_version":1,"transport":"core"}),
                ResourceOrder::Provider,
            ),
            bindings: Mutex::default(),
        }
    }

    pub(crate) fn publish(
        &self,
        entries: Vec<ResourceSpec>,
        commit: impl FnOnce(&HashMap<String, ResourceLease>),
    ) -> Result<(), String> {
        self.publish_retiring(entries, None, commit)
    }

    pub(crate) fn publish_retiring(
        &self,
        entries: Vec<ResourceSpec>,
        dependent: Option<&Self>,
        commit: impl FnOnce(&HashMap<String, ResourceLease>),
    ) -> Result<(), String> {
        if dependent.is_some_and(|other| {
            !Arc::ptr_eq(&self.facade, &other.facade) || self.namespace >= other.namespace
        }) {
            return Err(
                "Expected distinct resource sets in namespace order under one authority".into(),
            );
        }
        let mut current = self.bindings.lock().unwrap_or_else(PoisonError::into_inner);
        let mut withdrawn = dependent.map(|other| {
            other
                .bindings
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        });
        let mut names = HashSet::with_capacity(entries.len());
        let mut next = HashMap::with_capacity(entries.len());
        let mut installing = Vec::new();
        let mut pending = HashMap::new();
        for spec in entries {
            if spec.name.trim().is_empty() || !names.insert(spec.name.clone()) {
                return Err("Empty or duplicate provider identity".into());
            }
            if let Some(binding) = current
                .get(&spec.name)
                .filter(|b| b.0.revision == spec.revision && *b.0.status == spec.status)
            {
                next.insert(spec.name, binding.clone());
                continue;
            }
            let status = Arc::new(spec.status);
            let resource = OwnedResource::new(
                CapabilityId {
                    namespace: self.namespace.into(),
                    name: spec.name.clone(),
                },
                &self.contract,
                ResourceSource::Status(status.clone()),
            );
            pending.insert(
                spec.name,
                (
                    spec.revision,
                    status,
                    resource.registration().provider.clone(),
                ),
            );
            installing.push(resource);
        }
        let (retained, mut retiring): (Vec<_>, Vec<_>) = current
            .values()
            .map(|b| b.0.token.clone())
            .partition(|token| next.contains_key(&token.capability().name));
        if let Some(leases) = &withdrawn {
            retiring.extend(leases.values().map(|lease| lease.0.token.clone()));
        }
        let mut commit = Some(commit);
        self.facade.replace(
            OwnedDelta {
                retained: &retained,
                retiring: &retiring,
                installing,
            },
            &mut |tree, tokens| {
                for token in tokens {
                    let name = &token.capability().name;
                    let (revision, status, provider) =
                        pending.remove(name).expect("prepared provider");
                    next.insert(
                        name.clone(),
                        ResourceLease(Arc::new(Binding {
                            facade: self.facade.clone(),
                            tree: tree.clone(),
                            provider,
                            token: token.clone(),
                            revision,
                            status,
                        })),
                    );
                }
                if let Some(leases) = &mut withdrawn {
                    leases.clear();
                }
                commit.take().expect("single commit")(&next);
                *current = std::mem::take(&mut next);
            },
        )?;
        if let Some(commit) = commit {
            // The final catalog revision can only withdraw existing authority.
            debug_assert!(pending.is_empty());
            if let Some(leases) = &mut withdrawn {
                leases.clear();
            }
            commit(&next);
            *current = next;
        }
        Ok(())
    }

    pub(crate) fn revoke(&self, name: &str) {
        let mut current = self.bindings.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(binding) = current.get(name) {
            if let Err(error) = self.facade.replace(
                OwnedDelta::withdraw(std::slice::from_ref(&binding.0.token)),
                &mut |_, _| {},
            ) {
                tracing::error!(%error,"Provider withdrawal failed");
                return;
            }
            current.remove(name);
        }
    }
}

impl Drop for ResourceSet {
    fn drop(&mut self) {
        let tokens: Vec<_> = self
            .bindings
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .map(|b| b.0.token.clone())
            .collect();
        if !tokens.is_empty() {
            if let Err(error) = self
                .facade
                .replace(OwnedDelta::withdraw(&tokens), &mut |_, _| {})
            {
                tracing::error!(%error,"Provider teardown failed");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::{
        facade::{Scope, Zahir},
        ownership::OwnershipTree,
    };

    #[test]
    fn withdrawing_a_dependent_is_part_of_the_saved_update() {
        let tree = Arc::new(OwnershipTree::new());
        let facade = ZahirFacade::new(Default::default(), tree.clone());
        let saved = ResourceSet::new(facade.clone(), "test/config", "Config");
        let live = ResourceSet::new(facade, "test/runtime", "Active");
        let spec = || ResourceSpec::new("one", Uuid::new_v4(), json!({}));
        saved.publish(vec![spec()], |_| {}).unwrap();
        let mut lease = None;
        live.publish(vec![spec()], |map| lease = Some(map["one"].clone()))
            .unwrap();
        let mut events = tree.subscribe_changes();
        saved
            .publish_retiring(vec![spec()], Some(&live), |_| {})
            .unwrap();
        assert!(lease.unwrap().admit().is_err());
        assert!(matches!(
            events.try_recv(),
            Ok(crate::capability::ownership::OwnershipChange::SourceBindingsChanged)
        ));
        assert!(events.try_recv().is_err());
        live.publish(vec![spec()], |_| {}).unwrap();
    }

    #[test]
    fn retired_binding_stays_dead_after_a_b_a() {
        let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
        let set = ResourceSet::new(facade, "test/models", "Model");
        let first = Uuid::from_u128(1);
        let second = Uuid::from_u128(2);
        let unchanged = Uuid::from_u128(3);
        let publish = |revision| {
            let entries = vec![
                ResourceSpec::new("one", revision, json!({"state":"ready"})),
                ResourceSpec::new("sibling", unchanged, json!({"state":"ready"})),
            ];
            let mut captured = None;
            set.publish(entries, |map| {
                captured = Some((map["one"].clone(), map["sibling"].clone()));
            })
            .unwrap();
            captured.unwrap()
        };

        let (old_a, sibling) = publish(first);
        assert!(old_a.begin().is_ok());
        let (b, _) = publish(second);
        assert!(old_a.admit().is_err());
        assert!(b.begin().is_ok());
        set.revoke("one");
        assert!(b.admit().is_err());

        let (fresh_a, _) = publish(first);
        assert!(old_a.begin().is_err());
        assert!(b.begin().is_err());
        assert!(fresh_a.begin().is_ok());
        assert!(sibling.begin().is_ok());
    }

    #[test]
    fn replay_retains_admission_and_recreation_fences_old_references() {
        let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
        let set = ResourceSet::new(facade.clone(), "test/models", "Model");
        let first = uuid::Uuid::new_v4();
        let spec = |id| ResourceSpec::new("one", id, json!({"state":"ready"}));
        let mut captured = None;
        set.publish(vec![spec(first)], |map| captured = Some(map["one"].clone()))
            .unwrap();
        let old = captured.unwrap();
        set.publish(vec![spec(first)], |_| {}).unwrap();
        assert!(old.admit().is_ok());
        assert!(set
            .publish(vec![spec(first), spec(first)], |_| panic!())
            .is_err());
        assert!(old.admit().is_ok());
        set.revoke("one");
        assert!(old.admit().is_err());
        set.publish(vec![spec(first)], |_| {}).unwrap();
        assert!(old.admit().is_err());
        drop(set);
        assert!(facade
            .describe(Scope {
                namespace: Some("test/models".into()),
                ..Default::default()
            })
            .capabilities
            .is_empty());
    }
}
