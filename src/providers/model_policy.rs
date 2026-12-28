use aleph_protocol::providers::ModelTarget;
use serde::Serialize;

use crate::config::types::{ManualGrant, ModelGrant, ModelNote};
use crate::config::Config;
use crate::orchestrator::deps_builder::provider_chain::{resolve_fallback_scope, FallbackScope};
use crate::providers::capability_gate::{capability_gate, GateOutcome, RequestRequirements};
use crate::providers::model_catalog::{EndpointKind, ModelStatus};
use crate::providers::route_witness::FailoverReason;
use crate::providers::session_model_handle::SelectableModelsSnapshot;

/// A request may further restrict the published endpoint permissions.
pub(crate) fn local_only(metadata: Option<&std::collections::HashMap<String, String>>) -> bool {
    metadata
        .and_then(|values| values.get("local_only"))
        .is_some_and(|value| value == "true")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    AutomaticFallback,
    ManualFallback,
    Delegation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EligibilityError {
    Unknown,
    Unavailable,
    Unauthorized,
    Cooling,
    CapabilityMismatch,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum DelegationFailure {
    Eligibility(EligibilityError),
    Service(FailoverReason),
}

impl DelegationFailure {
    pub(crate) fn retryable(self) -> bool {
        matches!(
            self,
            Self::Eligibility(EligibilityError::Cooling | EligibilityError::Unavailable)
                | Self::Service(
                    FailoverReason::RateLimited
                        | FailoverReason::Timeout
                        | FailoverReason::ServiceUnavailable
                )
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelHealth {
    Unknown,
    Healthy,
    Cooling,
    HalfOpen,
    Busy,
}

#[derive(Clone)]
pub(crate) struct ModelMount {
    pub identity: String,
    pub base_url: Option<String>,
    pub protocol: String,
}

impl std::fmt::Debug for ModelMount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelMount").finish_non_exhaustive()
    }
}

impl ModelMount {
    pub fn new(provider: &str, base: Option<&str>, protocol: &str, key: Option<&str>) -> Self {
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        digest.update(b"aleph:model-mount:v1");
        let base_url = base.filter(|url| !url.is_empty());
        let credential = key.unwrap_or_default();
        let scope = if base_url.is_none() || credential.is_empty() {
            provider
        } else {
            ""
        };
        for value in [scope, base_url.unwrap_or_default(), protocol, credential] {
            digest.update((value.len() as u64).to_be_bytes());
            digest.update(value.as_bytes());
        }
        Self {
            identity: hex::encode(digest.finalize()),
            base_url: base_url.map(str::to_owned),
            protocol: protocol.to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ModelPolicy {
    pub(crate) scope: Option<FallbackScope>,
    automatic: Vec<ModelGrant>,
    pub(super) manual: Vec<ManualGrant>,
    delegation: Vec<ModelGrant>,
    excluded: Vec<ModelTarget>,
    notes: Vec<ModelNote>,
}

impl ModelPolicy {
    pub(crate) fn from_config(config: &Config) -> Self {
        let policy = config.fallback_provider.clone().unwrap_or_default();
        Self {
            scope: Some(resolve_fallback_scope(config)),
            automatic: policy.automatic_grants,
            manual: policy.manual_grants.unwrap_or_default(),
            delegation: policy.delegation_grants,
            excluded: policy.excluded,
            notes: policy.notes,
        }
    }
}

impl SelectableModelsSnapshot {
    pub fn mount_grant(&self, target: &ModelTarget) -> Option<ModelGrant> {
        self.record(target)?;
        Some(ModelGrant {
            target: target.clone(),
            mount: self.mount(&target.provider)?.to_owned(),
        })
    }

    pub(crate) fn note(&self, target: &ModelTarget) -> Option<&ModelNote> {
        self.policy.notes.iter().find(|note| note.target == *target)
    }

    pub fn model_health(&self, target: &ModelTarget) -> ModelHealth {
        self.health.as_ref().map_or(ModelHealth::Unknown, |health| {
            health.status(&target.provider, &target.model)
        })
    }

    pub fn eligible(
        &self,
        origin: &ModelTarget,
        target: &ModelTarget,
        purpose: Purpose,
    ) -> Result<(), EligibilityError> {
        self.eligible_for(
            origin,
            target,
            purpose,
            &RequestRequirements::default(),
            false,
        )
    }

    pub fn eligible_for(
        &self,
        origin: &ModelTarget,
        target: &ModelTarget,
        purpose: Purpose,
        requirements: &RequestRequirements,
        local_only: bool,
    ) -> Result<(), EligibilityError> {
        self.eligible_except_health(origin, target, purpose, requirements, local_only)?;
        use EligibilityError::*;
        match self.model_health(target) {
            ModelHealth::Cooling => Err(Cooling),
            ModelHealth::Busy => Err(Unavailable),
            _ => Ok(()),
        }
    }

    // The walk waits for the health tables at dispatch. Preview callers use
    // the nonblocking status above and can report a busy table immediately.
    pub(crate) fn eligible_except_health(
        &self,
        origin: &ModelTarget,
        target: &ModelTarget,
        purpose: Purpose,
        requirements: &RequestRequirements,
        local_only: bool,
    ) -> Result<(), EligibilityError> {
        use EligibilityError::*;
        self.record(origin).ok_or(Unknown)?;
        let record = self.record(target).ok_or(Unknown)?;
        let source = self.mount(&origin.provider).ok_or(Unavailable)?;
        let mount = self.mount(&target.provider).ok_or(Unavailable)?;
        if record.lifecycle.status == ModelStatus::Deprecated {
            return Err(Unavailable);
        }
        if local_only && record.endpoint != EndpointKind::Local {
            return Err(Unauthorized);
        }
        let authorized = |grants: &[ModelGrant]| {
            source == mount
                || grants
                    .iter()
                    .any(|grant| grant.target == *target && grant.mount == mount)
        };
        let allowed = match purpose {
            Purpose::Delegation => authorized(&self.policy.delegation),
            Purpose::AutomaticFallback => {
                origin != target
                    && matches!(self.policy.scope, Some(FallbackScope::Automatic))
                    && !self.policy.excluded.contains(target)
                    && authorized(&self.policy.automatic)
            }
            Purpose::ManualFallback => {
                let granted = |model: Option<&str>| {
                    self.policy.manual.iter().any(|grant| {
                        grant.provider == target.provider
                            && grant.model.as_deref() == model
                            && grant.mount == mount
                    })
                };
                origin != target
                    && match &self.policy.scope {
                        Some(FallbackScope::Ordered(targets)) => {
                            targets.contains(target)
                                && (source == mount || granted(Some(&target.model)))
                        }
                        Some(FallbackScope::Legacy(names)) => {
                            source == mount
                                || (names
                                    .iter()
                                    .any(|name| name.eq_ignore_ascii_case(&target.provider))
                                    && granted(None))
                        }
                        _ => false,
                    }
            }
        };
        if !allowed {
            return Err(Unauthorized);
        }
        if !requirements.is_unconstrained()
            && !record
                .capabilities
                .is_some_and(|caps| capability_gate(requirements, &caps) == GateOutcome::Keep)
        {
            return Err(CapabilityMismatch);
        }
        Ok(())
    }
}
