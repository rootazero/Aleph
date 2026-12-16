//! A single authenticated local desktop launch. Rebinding requires a new launch.
use super::{EnrollmentChannel, EnrollmentPurpose, NativeEnrollmentIntent};
use crate::{
    platform::{ConsentResponse, ShellAuthCapability, ShellConsentIsolation},
    shell_auth::{
        identity::IdentityError, resolve_operator, NativeRequest, NativeStatus, NativeTarget,
        Observation, OperatorSession,
    },
};
use std::sync::{Arc, OnceLock};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub struct LocalShellHost {
    active: OnceLock<ActiveHost>,
}

struct ActiveHost {
    operator: OperatorSession,
    requester: String,
    purpose: EnrollmentPurpose,
    operations: Arc<dyn ShellAuthCapability>,
    retired: CancellationToken,
    current: Box<dyn Fn() -> bool + Send + Sync>,
    bound: Box<dyn Fn() -> bool + Send + Sync>,
}

impl LocalShellHost {
    /// Called by Core after the signed enrollment or inspection commits. The launcher
    /// keeps the original channel alive and cancels the lease on binding withdrawal.
    pub fn activate(
        &self,
        channel: &EnrollmentChannel,
        intent: NativeEnrollmentIntent,
        operator: OperatorSession,
        operations: Arc<dyn ShellAuthCapability>,
        retired: CancellationToken,
        bound: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<(), IdentityError> {
        let peer = Arc::clone(channel.peer());
        peer.enrollment_lifetime()?;
        if operator.binding().operator() != intent.operator()
            || operator.binding().identity().map(|(_, a)| a) != Some(peer.account())
            || operator.session() != peer.session()
            || retired.is_cancelled()
            || !intent.is_valid()
            || matches!(intent.operation, super::BindingAction::Revoke { .. })
        {
            return Err(IdentityError::InvalidProof);
        }
        let (_, requester, purpose) = intent.into_scope();
        self.active
            .set(ActiveHost {
                operator,
                requester,
                purpose,
                operations,
                retired,
                current: Box::new(move || peer.revalidate().is_ok()),
                bound: Box::new(bound),
            })
            .map_err(|_| IdentityError::Retired)
    }

    // Discovery and observation run outside Core's account transaction. Release
    // already holds that transaction and must never reacquire the database lock.
    fn bound(&self) -> Option<&ActiveHost> {
        let active = self.live()?;
        if !(active.bound)() {
            active.retired.cancel();
            return None;
        }
        Some(active)
    }

    fn live(&self) -> Option<&ActiveHost> {
        let active = self.active.get()?;
        if active.retired.is_cancelled() || !(active.current)() {
            active.retired.cancel();
            return None;
        }
        Some(active)
    }
}

impl ActiveHost {
    fn matches(&self, target: &NativeTarget) -> bool {
        if &target.binding != self.operator.binding() || !target.valid() {
            return false;
        }
        match (&self.purpose, &target.operation) {
            (EnrollmentPurpose::Install, NativeRequest::Install(_)) => true,
            (EnrollmentPurpose::Unlock { purpose }, NativeRequest::Unlock { purpose: key }) => {
                purpose == key.as_str()
            }
            (
                EnrollmentPurpose::Login {
                    host,
                    account,
                    scopes,
                },
                NativeRequest::GitHubLogin {
                    host: h,
                    account: a,
                    scopes: s,
                    ..
                },
            ) => {
                host == h.as_str()
                    && account.eq_ignore_ascii_case(a.as_str())
                    && scopes.len() == s.len()
                    && s.iter()
                        .all(|v| scopes.iter().any(|expected| expected == v.as_str()))
            }
            _ => false,
        }
    }

    fn contains(&self, operation: &NativeRequest) -> bool {
        self.operations
            .targets(&self.requester)
            .iter()
            .filter(|t| &t.operation == operation && self.matches(t))
            .count()
            == 1
    }
}

#[async_trait::async_trait]
impl ShellAuthCapability for LocalShellHost {
    fn targets(&self, requester: &str) -> Vec<NativeTarget> {
        let Some(active) = self.bound().filter(|a| a.requester == requester) else {
            return Vec::new();
        };
        let mut targets = active.operations.targets(requester);
        targets.retain(|t| {
            active.matches(t)
                && self.try_with_operator(&active.operator, requester, &t.operation, &mut || true)
        });
        targets
    }

    async fn verified_sessions(&self) -> Result<Vec<OperatorSession>, NativeStatus> {
        let active = self.bound().ok_or(NativeStatus::Unavailable)?;
        let sessions = active.operations.verified_sessions().await?;
        let operator = resolve_operator(active.operator.binding(), &sessions)?;
        if operator != active.operator || self.bound().is_none() {
            return Err(NativeStatus::Unavailable);
        }
        Ok(vec![operator])
    }

    async fn observe(&self, target: &NativeTarget) -> Observation {
        let Some(active) = self
            .bound()
            .filter(|a| a.matches(target) && a.contains(&target.operation))
        else {
            return Observation::Unknown;
        };
        let observation = active.operations.observe(target).await;
        if self.bound().is_some() {
            observation
        } else {
            Observation::Unknown
        }
    }

    fn begin_consent(
        &self,
        operator: &OperatorSession,
        operation: &NativeRequest,
        isolation: ShellConsentIsolation,
        cancel: CancellationToken,
        generation_retired: CancellationToken,
    ) -> ConsentResponse {
        let Some(active) = self
            .live()
            .filter(|a| &a.operator == operator && a.contains(operation))
        else {
            return Box::pin(async { Err(NativeStatus::Unavailable) });
        };
        if cancel.is_cancelled() || generation_retired.is_cancelled() {
            return Box::pin(async { Err(NativeStatus::Denied) });
        }
        let retired = active.retired.clone();
        let response = active.operations.begin_consent(
            operator,
            operation,
            isolation,
            cancel.clone(),
            generation_retired,
        );
        Box::pin(async move {
            tokio::select! {
                biased;
                _ = retired.cancelled() => {cancel.cancel(); Err(NativeStatus::Unavailable)}
                result = response => result,
            }
        })
    }

    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        requester: &str,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        let Some(active) = self.live().filter(|a| {
            &a.operator == operator && a.requester == requester && a.contains(operation)
        }) else {
            return false;
        };
        let mut once = Some(release);
        active
            .operations
            .try_with_operator(operator, requester, operation, &mut || {
                self.live().is_some() && once.take().is_some_and(|effect| effect())
            })
    }
}

#[cfg(test)]
mod tests;

/// Only the private launcher can supply this catalog. The paired requester and
/// exact purpose are selected before the native enrollment offer is displayed.
pub trait RestrictedShellCatalog: Send + Sync {
    fn scope(
        &self,
        peer: &super::super::identity::VerifiedLocalPeer,
    ) -> Result<NativeEnrollmentIntent, IdentityError>;
    fn connect(
        &self,
        peer: Arc<super::super::identity::VerifiedLocalPeer>,
        operator: &OperatorSession,
        requester: &str,
        retired: CancellationToken,
    ) -> Result<Arc<dyn ShellAuthCapability>, IdentityError>;
}
