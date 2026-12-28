//! Admin projection of the published roster. Only Core can bind a grant to a mount.
use super::types::{ModelPolicyView, UpdateModelPolicy};
use crate::config::{
    types::{FallbackProviderToml, ManualGrant, ModelGrant},
    Config,
};
use crate::orchestrator::deps_builder::provider_chain::{fallback_preferences, FallbackScope};
use crate::providers::model_catalog::ModelStatus;
use crate::providers::model_policy::ModelHealth;
use crate::providers::session_model_handle::SelectableModelsSnapshot;
use aleph_protocol::providers::{
    FallbackChoice, GrantBinding, GrantScope, LegacyGrantIssue, ModelTarget, PolicyIssue,
    RoutingMode,
};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub(super) fn view(config: &Config, snapshot: &SelectableModelsSnapshot) -> ModelPolicyView {
    let saved = config.fallback_provider.clone().unwrap_or_default();
    let primary = snapshot.policy_primary(config);
    let choices: Vec<_> = snapshot
        .choices()
        .into_iter()
        .map(|row| ModelTarget {
            provider: row.provider,
            model: row.model,
        })
        .collect();
    let mut digest = Sha256::new();
    // Include the live identities so a replacement between viewing and granting
    // requires a new explicit choice. Never return the identities themselves.
    digest.update(
        serde_json::to_vec(&(&saved, &config.general.fallback_providers, &primary))
            .expect("serializable policy"),
    );
    for target in &choices {
        digest.update(
            serde_json::to_vec(&(target, snapshot.mount(&target.provider)))
                .expect("serializable target"),
        );
    }
    let candidates = primary
        .as_ref()
        .map(|origin| {
            snapshot
                .fallback_targets(origin, &Default::default(), false, false)
                .1
        })
        .unwrap_or_default();
    let mut invalid = vec![];
    let mut check = |scope, target: &ModelTarget, granted: Option<&str>| {
        let record = snapshot.record(target);
        let reason = match snapshot.mount(&target.provider) {
            _ if record.is_none() => "unknown",
            _ if record.is_some_and(|row| row.lifecycle.status == ModelStatus::Deprecated) => {
                "deprecated"
            }
            None => "unavailable",
            Some(mount) if granted != Some(mount) => "mount_changed",
            _ if scope == GrantScope::Manual && primary.as_ref() == Some(target) => "primary",
            _ if snapshot.model_health(target) == ModelHealth::Cooling => "cooling",
            _ => return,
        };
        invalid.push(PolicyIssue {
            binding: GrantBinding {
                scope,
                target: target.clone(),
            },
            reason: reason.into(),
        });
    };
    let manual = saved.manual_grants.as_deref().unwrap_or_default();
    let mut legacy = vec![];
    let mut legacy_invalid = vec![];
    let selection = match fallback_preferences(config) {
        FallbackScope::Legacy(names) => {
            for name in &names {
                let provider = snapshot.legacy_provider(name).unwrap_or(name);
                let models = snapshot.ladder(provider);
                digest
                    .update(serde_json::to_vec(&(provider, models)).expect("serializable ladder"));
                let grant = manual
                    .iter()
                    .find(|g| g.provider == provider && g.model.is_none());
                let reason = match snapshot.mount(provider) {
                    _ if models.is_empty() => "unknown",
                    None => "unavailable",
                    Some(mount) if grant.map(|g| g.mount.as_str()) != Some(mount) => {
                        "mount_changed"
                    }
                    Some(mount) => {
                        for model in models {
                            let target = ModelTarget {
                                provider: provider.to_owned(),
                                model: model.clone(),
                            };
                            check(GrantScope::Manual, &target, Some(mount));
                        }
                        continue;
                    }
                };
                legacy_invalid.push(LegacyGrantIssue {
                    provider: provider.to_owned(),
                    models: models.to_vec(),
                    reason: reason.into(),
                });
            }
            legacy = names;
            None
        }
        FallbackScope::Ordered(targets) => {
            for target in &targets {
                let grant = manual.iter().find(|g| {
                    g.provider == target.provider && g.model.as_ref() == Some(&target.model)
                });
                check(GrantScope::Manual, target, grant.map(|g| g.mount.as_str()));
            }
            Some(FallbackChoice::Ordered(targets))
        }
        _ => Some(FallbackChoice::Automatic),
    };
    for (scope, grants) in [
        (GrantScope::Automatic, &saved.automatic_grants),
        (GrantScope::Delegation, &saved.delegation_grants),
    ] {
        for grant in grants {
            check(scope, &grant.target, Some(&grant.mount));
        }
    }
    ModelPolicyView {
        policy: UpdateModelPolicy {
            version: hex::encode(digest.finalize()),
            mode: saved.mode.unwrap_or(RoutingMode::Auto),
            selection,
            excluded: saved.excluded,
            notes: saved.notes,
            automatic_grants: saved
                .automatic_grants
                .into_iter()
                .map(|g| g.target)
                .collect(),
            delegation_grants: saved
                .delegation_grants
                .into_iter()
                .map(|g| g.target)
                .collect(),
            rebind: vec![],
            legacy_rebind: vec![],
        },
        primary,
        choices,
        candidates,
        invalid,
        legacy,
        legacy_invalid,
    }
}

pub(super) fn apply(
    config: &Config,
    snapshot: &SelectableModelsSnapshot,
    edit: UpdateModelPolicy,
) -> Result<FallbackProviderToml, &'static str> {
    let current = view(config, snapshot);
    if current.policy.version != edit.version {
        return Err("Model policy changed. Reload before saving.");
    }
    let mut saved = config.fallback_provider.clone().unwrap_or_default();
    if !edit.legacy_rebind.is_empty() && edit.selection.is_some() {
        return Err("Provider grants require a legacy fallback list.");
    }
    let mut rebind = edit.rebind;
    let mut bind = |scope, target: &ModelTarget, previous: Option<&str>, existing: bool| {
        if let Some(index) = rebind
            .iter()
            .position(|b| b.scope == scope && b.target == *target)
        {
            rebind.swap_remove(index);
        } else if existing {
            return Ok(previous.map(str::to_owned));
        }
        snapshot
            .mount_grant(target)
            .map(|grant| Some(grant.mount))
            .ok_or("Model is unavailable. Reload before granting access.")
    };
    let mut manual = saved.manual_grants.take().unwrap_or_default();
    match &edit.selection {
        Some(FallbackChoice::Ordered(targets)) => {
            let previous = match &current.policy.selection {
                Some(FallbackChoice::Ordered(list)) => list.as_slice(),
                _ => &[],
            };
            let mut grants = vec![];
            let mut seen = HashSet::new();
            for target in targets.iter().filter(|t| seen.insert(*t)) {
                let old = manual.iter().find(|g| {
                    g.provider == target.provider && g.model.as_ref() == Some(&target.model)
                });
                if let Some(mount) = bind(
                    GrantScope::Manual,
                    target,
                    old.map(|g| g.mount.as_str()),
                    previous.contains(target),
                )? {
                    grants.push(ManualGrant {
                        provider: target.provider.clone(),
                        model: Some(target.model.clone()),
                        mount,
                    });
                }
            }
            manual = grants;
        }
        Some(FallbackChoice::Automatic) => manual.clear(),
        None if !current.legacy.is_empty() => {
            for provider in edit.legacy_rebind {
                if !current
                    .legacy_invalid
                    .iter()
                    .any(|issue| issue.provider == provider && issue.reason == "mount_changed")
                {
                    return Err("Unknown provider grant to rebind.");
                }
                let mount = snapshot.mount(&provider).ok_or("Provider unavailable.")?;
                manual.retain(|g| g.provider != provider || g.model.is_some());
                manual.push(ManualGrant {
                    provider,
                    model: None,
                    mount: mount.to_owned(),
                });
            }
        }
        None => return Err("Select automatic or manual order."),
    }
    let mut update = |scope, previous: &[ModelGrant], targets: Vec<ModelTarget>| {
        let mut grants = vec![];
        let mut seen = HashSet::new();
        for target in targets.into_iter().filter(|t| seen.insert(t.clone())) {
            let old = previous.iter().find(|g| g.target == target);
            if let Some(mount) = bind(scope, &target, old.map(|g| g.mount.as_str()), old.is_some())?
            {
                grants.push(ModelGrant { target, mount });
            }
        }
        Ok::<_, &'static str>(grants)
    };
    saved.automatic_grants = update(
        GrantScope::Automatic,
        &saved.automatic_grants,
        edit.automatic_grants,
    )?;
    saved.delegation_grants = update(
        GrantScope::Delegation,
        &saved.delegation_grants,
        edit.delegation_grants,
    )?;
    if !rebind.is_empty() {
        return Err("Unknown grant to rebind.");
    }
    saved.manual_grants = Some(manual);
    saved.mode = Some(edit.mode);
    saved.selection = edit.selection;
    saved.excluded = edit.excluded;
    saved.notes = edit.notes;
    Ok(saved)
}
