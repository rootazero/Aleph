//! Resolve policy once per request. A later publication can veto a dial but
//! cannot add a target or change the order of this request.

use super::*;
use crate::media::processor::delegation::{AttachmentError, DelegatedAttachments};
use crate::providers::capability_gate::{capability_gate, GateOutcome};
use crate::providers::message::UnifiedMessage;
use crate::providers::model_catalog::ModelStatus;
use crate::providers::model_policy::{DelegationFailure, EligibilityError, ModelHealth, Purpose};
use crate::providers::session_model_handle::{
    selectable_models, ModelCatalog, SelectableModelsSnapshot,
};
use aleph_protocol::providers::ModelTarget;

pub(super) struct Delegation {
    parent: ModelTarget,
    target: ModelTarget,
    snapshot: Arc<SelectableModelsSnapshot>,
    catalog: ModelCatalog,
    local_only: bool,
    pub(super) attachments: Option<DelegatedAttachments>,
    // The harness erases provider errors to strings before returning to the child owner.
    failure: std::sync::OnceLock<DelegationFailure>,
}

pub(super) struct RequestPolicy {
    delegation: Option<Arc<Delegation>>,
    snapshot: Arc<SelectableModelsSnapshot>,
    origin: ModelTarget,
    purpose: Purpose,
    local_only: bool,
}

impl RequestPolicy {
    fn reject(&self, kind: EligibilityError) -> AlephError {
        if let Some(binding) = &self.delegation {
            let _ = binding.failure.set(DelegationFailure::Eligibility(kind));
        }
        let message = match kind {
            EligibilityError::CapabilityMismatch => "model capability mismatch",
            EligibilityError::Unauthorized => "model authorization withdrawn",
            EligibilityError::Unknown => "unknown model",
            EligibilityError::Unavailable => "model policy unavailable",
            EligibilityError::Cooling => "model cooling down",
        };
        AlephError::provider(message)
    }

    pub(super) fn exhausted(
        &self,
        reason: Option<FailoverReason>,
        last_error: Option<AlephError>,
    ) -> AlephError {
        if let Some(error) = last_error {
            if let (Some(binding), Some(reason)) = (&self.delegation, reason) {
                let _ = binding.failure.set(DelegationFailure::Service(reason));
            }
            return error;
        }
        if let Some(binding) = &self.delegation {
            let kind = match reason {
                Some(FailoverReason::Cooling | FailoverReason::CircuitOpen) => {
                    EligibilityError::Cooling
                }
                _ => EligibilityError::Unavailable,
            };
            let _ = binding.failure.set(DelegationFailure::Eligibility(kind));
        }
        AlephError::ProviderError {
            message: format!(
                "model {}/{} unavailable or cooling down",
                self.origin.provider, self.origin.model
            ),
            suggestion: Some("Retry after the model recovers".into()),
        }
    }

    fn attachment_error(&self, error: AttachmentError) -> AlephError {
        self.reject(match error {
            AttachmentError::Model(kind) => kind,
            AttachmentError::Unavailable => EligibilityError::Unavailable,
            _ => EligibilityError::Unauthorized,
        })
    }

    pub(super) async fn attach_images(
        &self,
        messages: &[UnifiedMessage],
    ) -> Result<Vec<UnifiedMessage>> {
        let binding = self
            .delegation
            .as_ref()
            .ok_or_else(|| self.reject(EligibilityError::Unauthorized))?;
        let attachments = binding
            .attachments
            .as_ref()
            .ok_or_else(|| self.reject(EligibilityError::Unauthorized))?;
        let mut request = messages.to_vec();
        let task = request
            .iter_mut()
            .rev()
            .find(|message| message.is_user())
            .ok_or_else(|| self.reject(EligibilityError::CapabilityMismatch))?;
        let images = attachments
            .read(&binding.target)
            .await
            .map_err(|error| self.attachment_error(error))?;
        task.content_blocks_mut().extend(images);
        Ok(request)
    }

    pub(super) async fn allows(
        &self,
        node: &FailoverNode,
        model: &str,
        req: &RequestRequirements,
    ) -> Result<bool> {
        let target = ModelTarget {
            provider: node.name.clone(),
            model: model.to_owned(),
        };
        let (current, health) = loop {
            let current = match &self.delegation {
                Some(binding) => binding.catalog.snapshot(),
                None => selectable_models(),
            }
            .ok_or_else(|| self.reject(EligibilityError::Unavailable))?;
            let status = current.model_health(&target);
            if status != ModelHealth::Busy {
                break (current, status);
            }
            if let Some(tables) = &current.health {
                tables.wait_readable().await;
            }
        };
        let denied = || self.reject(EligibilityError::Unauthorized);
        let origin = self
            .delegation
            .as_ref()
            .map_or(&self.origin, |binding| &binding.parent);
        if self.snapshot.mount(&origin.provider) != current.mount(&origin.provider)
            || self.snapshot.mount(&target.provider) != current.mount(&target.provider)
            || !current.matches_transport(&node.name, node.provider.as_ref())
        {
            return Err(denied());
        }
        if let Some(attachments) = self
            .delegation
            .as_ref()
            .and_then(|binding| binding.attachments.as_ref())
        {
            attachments
                .validate(&target)
                .map_err(|error| self.attachment_error(error))?;
        }
        if self.purpose == Purpose::Delegation || target != self.origin {
            return match current.eligible_except_health(
                origin,
                &target,
                self.purpose,
                req,
                self.local_only,
            ) {
                Ok(()) if self.delegation.is_some() && health == ModelHealth::Cooling => {
                    Err(self.reject(EligibilityError::Cooling))
                }
                Ok(()) => Ok(health != ModelHealth::Cooling),
                Err(kind) if self.delegation.is_some() => Err(self.reject(kind)),
                Err(EligibilityError::Unavailable | EligibilityError::Unknown) => Ok(false),
                Err(_) => Err(denied()),
            };
        }
        if self.local_only && !current.is_local_mount(&node.name) {
            return Err(denied());
        }
        // Only a Strict custom ID may enter the plan outside the roster.
        if self.snapshot.record(&target).is_none() {
            return Ok(health != ModelHealth::Cooling);
        }
        let record = current.record(&target).ok_or_else(denied)?;
        if record
            .capabilities
            .is_some_and(|caps| capability_gate(req, &caps) != GateOutcome::Keep)
        {
            return Err(AlephError::provider("model capability mismatch"));
        }
        Ok(record.lifecycle.status != ModelStatus::Deprecated && health != ModelHealth::Cooling)
    }
}

impl FailoverProvider {
    pub(crate) fn delegated_route(
        &self,
        parent: ModelTarget,
        target: &ModelTarget,
        snapshot: Arc<SelectableModelsSnapshot>,
        attachments: Option<DelegatedAttachments>,
        local_only: bool,
    ) -> Option<Arc<Self>> {
        let transport = self.exact_transport(&target.provider)?;
        if !snapshot.matches_transport(&target.provider, transport.as_ref()) {
            return None;
        }
        let mut route = self.with_frozen_primary(transport);
        route.strict = true;
        route.delegation = Some(Arc::new(Delegation {
            parent,
            target: target.clone(),
            snapshot,
            catalog: ModelCatalog::current(),
            local_only,
            attachments,
            failure: std::sync::OnceLock::new(),
        }));
        Some(Arc::new(route))
    }

    pub(crate) fn delegation_local_only(&self) -> bool {
        self.delegation
            .as_ref()
            .is_some_and(|binding| binding.local_only)
    }

    pub(crate) fn delegation_failure(&self) -> Option<DelegationFailure> {
        self.delegation.as_ref()?.failure.get().copied()
    }

    fn transport_for(&self, name: &str, primary: &FailoverNode) -> Option<Arc<dyn AiProvider>> {
        if name == primary.name {
            return Some(primary.provider.clone());
        }
        if let Some(live) = self.fallback_registry.provider_by_name(name) {
            return Some(live);
        }
        if !self.fallback_registry.provider_names().is_empty() {
            return None;
        }
        if let Some((_, mount)) = self
            .renewable_fallback
            .as_ref()
            .filter(|(key, _)| key == name)
        {
            return Some(mount.current());
        }
        let default = self.fallback_registry.current();
        if default.name() == name {
            return Some(default);
        }
        self.fallbacks
            .iter()
            .find(|node| node.name == name)
            .map(|node| node.provider.clone())
    }

    fn primary_target(
        &self,
        primary: &dyn AiProvider,
        requested: Option<&str>,
        snapshot: &SelectableModelsSnapshot,
    ) -> Result<ModelTarget> {
        let name = primary
            .serving_provider_hint()
            .map_or_else(|| primary.name().to_owned(), Cow::into_owned);
        let model = requested
            .map(str::to_owned)
            .or_else(|| primary.serving_model_hint().map(Cow::into_owned))
            .or_else(|| self.model_catalog.get(&name)?.first().cloned())
            .or_else(|| snapshot.ladder(&name).first().cloned())
            .ok_or_else(|| AlephError::provider("primary model unavailable"))?;
        let origin = ModelTarget {
            provider: name,
            model,
        };
        if !snapshot.matches_transport(&origin.provider, primary)
            || (!self.strict && snapshot.record(&origin).is_none())
        {
            return Err(AlephError::provider("primary model unavailable"));
        }
        Ok(origin)
    }

    pub(crate) fn policy_primary(
        &self,
        snapshot: &SelectableModelsSnapshot,
    ) -> Option<ModelTarget> {
        self.primary_target(self.primary.current().as_ref(), None, snapshot)
            .ok()
    }

    pub(super) fn candidates(
        &self,
        requested: Option<&str>,
        req: &RequestRequirements,
        local_only: bool,
    ) -> Result<CandidatePlan> {
        let primary = self.primary.current();
        if let Some(binding) = &self.delegation {
            let name = primary
                .serving_provider_hint()
                .map_or_else(|| primary.name().to_owned(), Cow::into_owned);
            if name != binding.target.provider || requested != Some(&binding.target.model) {
                return Err(AlephError::provider("delegated model binding changed"));
            }
            return Ok(CandidatePlan {
                candidates: vec![(
                    FailoverNode {
                        name,
                        models: vec![binding.target.model.clone()],
                        provider: primary,
                    },
                    SlotKind::Primary,
                )],
                policy: Some(RequestPolicy {
                    snapshot: binding.snapshot.clone(),
                    origin: binding.target.clone(),
                    purpose: Purpose::Delegation,
                    delegation: Some(binding.clone()),
                    // Compaction and retries may not carry the harness metadata.
                    local_only: local_only || binding.local_only,
                }),
            });
        }
        let Some(snapshot) = selectable_models() else {
            if self.require_publication || local_only {
                return Err(AlephError::provider("model policy unavailable"));
            }
            return Ok(self.standalone_candidates(primary));
        };
        let origin = self.primary_target(primary.as_ref(), requested, &snapshot)?;
        let primary = FailoverNode {
            name: origin.provider.clone(),
            models: vec![origin.model.clone()],
            provider: primary,
        };
        let (purpose, targets) = snapshot.fallback_targets(&origin, req, local_only, self.strict);
        let mut candidates = Vec::with_capacity(1 + targets.len());
        candidates.push((primary, SlotKind::Primary));
        for target in targets {
            let Some(provider) = self.transport_for(&target.provider, &candidates[0].0) else {
                continue;
            };
            if snapshot.matches_transport(&target.provider, provider.as_ref()) {
                candidates.push((
                    FailoverNode {
                        name: target.provider,
                        models: vec![target.model],
                        provider,
                    },
                    SlotKind::Fallback,
                ));
            }
        }
        Ok(CandidatePlan {
            candidates,
            policy: Some(RequestPolicy {
                delegation: None,
                snapshot,
                origin,
                purpose,
                local_only,
            }),
        })
    }
}
