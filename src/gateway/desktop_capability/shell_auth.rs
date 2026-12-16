//! Core-owned routing for native consent. The waiting helper owns the effect.

pub(crate) mod enrollment;
#[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "local-shell-auth"))]
pub(super) mod local;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use aleph_desktop::{
    platform::{ConsentResponse, ShellAuthCapability, ShellConsentIsolation},
    shell_auth::{
        resolve_operator, HostBinding, NativeProof, NativeRelease, NativeRequest, NativeStatus,
        Observation, OperatorSession,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::Notify,
    time::{timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::capability::computer_use::ComputerUseCall;

use super::provider::{ComputerUseProvider, NativeAdmissionError};

const MAX_HANDOFFS: usize = 64;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NativeOrigin {
    PairedPanel,
    #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "local-shell-auth"))]
    LocalDevelopment,
    LocalDesktop,
}

impl From<crate::config::types::policies::PanelIngress> for NativeOrigin {
    fn from(ingress: crate::config::types::policies::PanelIngress) -> Self {
        use crate::config::types::policies::PanelIngress;
        match ingress {
            PanelIngress::DesktopIpc => Self::LocalDesktop,
            PanelIngress::GatewayPanel => Self::PairedPanel,
        }
    }
}

/// Created only by the live Shell policy route after admission. The requester
/// is the verified Aleph account eligible to see recovery.
pub(crate) struct NativeHandoffRequest {
    pub(crate) action_id: String,
    pub(crate) session_key: String,
    pub(crate) paired_requester: String,
    pub(crate) origin: NativeOrigin,
    pub(crate) binding: HostBinding,
    pub(crate) operation: NativeRequest,
}

#[derive(Default)]
pub(super) struct NativeHandoffs(Mutex<HashMap<Uuid, Arc<Entry>>>);

struct Entry {
    id: Uuid,
    request: NativeHandoffRequest,
    deadline: Instant,
    status: Mutex<NativeStatus>,
    retry: Notify,
    cancel: CancellationToken,
}

impl Entry {
    fn set_status(&self, status: NativeStatus) -> bool {
        let mut current = self.status.lock().unwrap();
        if *current == NativeStatus::Denied {
            return false;
        }
        *current = status;
        true
    }

    fn fail_before_release(&self, reason: NativeStatus) -> NativeStatus {
        let mut current = self.status.lock().unwrap();
        let status = if *current == NativeStatus::Denied
            || self.cancel.is_cancelled()
            || Instant::now() >= self.deadline
        {
            NativeStatus::Denied
        } else {
            reason
        };
        *current = status;
        drop(current);
        self.cancel.cancel();
        status
    }

    fn visible_to(&self, caller: &str) -> bool {
        self.deadline > Instant::now() && self.request.paired_requester == caller
    }

    fn visible_status(&self) -> NativeStatus {
        let status = *self.status.lock().unwrap();
        if self.cancel.is_cancelled()
            && matches!(
                status,
                NativeStatus::NeedsOperator | NativeStatus::AwaitingConsent
            )
        {
            NativeStatus::Denied
        } else {
            status
        }
    }
}

#[derive(Serialize)]
pub(crate) struct NativeApprovalCard {
    id: Uuid,
    pub(crate) session_key: String,
    host: String,
    requester: String,
    target: String,
    impact: &'static str,
    operation: &'static str,
    source: String,
    scope: String,
    origin: NativeOrigin,
    status: &'static str,
}

impl std::fmt::Debug for NativeApprovalCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeApprovalCard")
            .field("operation", &self.operation)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NativeControl {
    Retry,
    Cancel,
}

impl NativeHandoffs {
    fn insert(
        &self,
        request: NativeHandoffRequest,
        deadline: Instant,
        requester: &CancellationToken,
    ) -> Result<Arc<Entry>, NativeStatus> {
        let mut entries = self.0.lock().unwrap();
        entries.retain(|_, entry| entry.deadline > Instant::now() || Arc::strong_count(entry) > 1);
        if entries.len() >= MAX_HANDOFFS
            || entries.values().any(|entry| {
                entry.request.action_id == request.action_id
                    && entry.request.session_key == request.session_key
            })
        {
            return Err(NativeStatus::Unavailable);
        }
        let entry = Arc::new(Entry {
            id: Uuid::new_v4(),
            request,
            deadline,
            status: Mutex::new(NativeStatus::NeedsOperator),
            retry: Notify::new(),
            cancel: requester.child_token(),
        });
        entries.insert(entry.id, Arc::clone(&entry));
        Ok(entry)
    }

    pub(crate) fn cards(&self, caller: &str) -> Vec<NativeApprovalCard> {
        self.0
            .lock()
            .unwrap()
            .values()
            .filter(|entry| entry.visible_to(caller))
            .map(|entry| {
                // Only public target labels belong on the requester's recovery card.
                let (operation, source, target, scope, impact) = match &entry.request.operation {
                    NativeRequest::Install(plan) => (
                        "install",
                        plan.source.as_str().to_owned(),
                        format!(
                            "{} {}",
                            plan.package.name.as_str(),
                            plan.package.version.as_str()
                        ),
                        format!(
                            "{} · {} privileges · {} dependencies · {} scripts",
                            plan.destination.as_str(),
                            plan.privileges.label(),
                            plan.dependencies.len(),
                            plan.package.scripts.len()
                                + plan
                                    .dependencies
                                    .iter()
                                    .map(|p| p.scripts.len())
                                    .sum::<usize>()
                        ),
                        "Install the specified version and run the disclosed package scripts",
                    ),
                    NativeRequest::GitHubLogin {
                        host,
                        account,
                        scopes,
                        ..
                    } => (
                        "github_login",
                        host.as_str().to_owned(),
                        account.as_str().to_owned(),
                        scopes
                            .iter()
                            .map(|scope| scope.as_str())
                            .collect::<Vec<_>>()
                            .join(", "),
                        "Authorize the listed permissions for this GitHub account",
                    ),
                    NativeRequest::Unlock { purpose } => (
                        "unlock",
                        "System credential store".to_owned(),
                        purpose.as_str().to_owned(),
                        "One system credential operation".to_owned(),
                        "Allow access for this purpose only",
                    ),
                };
                NativeApprovalCard {
                    id: entry.id,
                    session_key: entry.request.session_key.clone(),
                    host: entry.request.binding.host().to_owned(),
                    requester: entry.request.paired_requester.clone(),
                    target,
                    impact,
                    operation,
                    source,
                    scope,
                    origin: entry.request.origin,
                    status: entry.visible_status().as_str(),
                }
            })
            .collect()
    }

    fn entry_for(&self, caller: &str, id: Uuid) -> Option<Arc<Entry>> {
        let entry = self.0.lock().unwrap().get(&id)?.clone();
        entry.visible_to(caller).then_some(entry)
    }

    pub(crate) fn control(&self, caller: &str, id: Uuid, action: NativeControl) -> bool {
        let Some(entry) = self.entry_for(caller, id) else {
            return false;
        };
        if entry.cancel.is_cancelled() {
            return false;
        }
        let mut status = entry.status.lock().unwrap();
        match (action, *status) {
            (NativeControl::Retry, NativeStatus::NeedsOperator) => entry.retry.notify_one(),
            (
                NativeControl::Cancel,
                NativeStatus::NeedsOperator | NativeStatus::AwaitingConsent,
            ) => {
                *status = NativeStatus::Denied;
                entry.cancel.cancel();
            }
            _ => return false,
        }
        true
    }
}

pub(crate) fn native_cards(caller: &str) -> (Vec<NativeApprovalCard>, bool) {
    crate::config::live_apply::computer_use_provider().map_or_else(
        || (Vec::new(), false),
        |provider| {
            (
                provider.native.cards(caller),
                provider.shell_host.is_some() && provider.snapshot().ready,
            )
        },
    )
}

pub(crate) fn native_request_session(caller: &str, id: Uuid) -> Option<String> {
    let provider = crate::config::live_apply::computer_use_provider()?;
    Some(
        provider
            .native
            .entry_for(caller, id)?
            .request
            .session_key
            .clone(),
    )
}

pub(crate) fn native_control(caller: &str, id: Uuid, action: NativeControl) -> bool {
    crate::config::live_apply::computer_use_provider()
        .is_some_and(|provider| provider.native.control(caller, id, action))
}

pub(crate) struct ReadyShellHost {
    provider: Arc<ComputerUseProvider>,
    host: Arc<dyn ShellAuthCapability>,
    call: ComputerUseCall,
}

pub(crate) struct NativePublication {
    provider: std::sync::Weak<ComputerUseProvider>,
    generation: u64,
}

impl ReadyShellHost {
    pub(crate) fn publish_approval<T>(
        &self,
        publish: impl FnOnce() -> T,
    ) -> Result<T, NativeAdmissionError> {
        crate::config::live_apply::with_current_computer_use(|current| {
            self.publish_from(current, publish)
        })
    }

    fn publish_from<T>(
        &self,
        current: &Arc<ComputerUseProvider>,
        publish: impl FnOnce() -> T,
    ) -> Result<T, NativeAdmissionError> {
        if !Arc::ptr_eq(&self.provider, current) {
            return Err(NativeAdmissionError::Stale);
        }
        current.with_native_generation(self.call.generation(), publish)
    }

    pub(crate) fn publication(&self) -> NativePublication {
        NativePublication {
            provider: Arc::downgrade(&self.provider),
            generation: self.call.generation(),
        }
    }

    pub(crate) fn matches(&self, published: &NativePublication) -> bool {
        published.generation == self.call.generation()
            && published.provider.ptr_eq(&Arc::downgrade(&self.provider))
    }

    fn capture(provider: &Arc<ComputerUseProvider>) -> Option<Self> {
        let host = provider.shell_host.clone()?;
        let call = provider.try_acquire_ready()?;
        call.try_claim_native(&mut || true).then(|| Self {
            provider: provider.clone(),
            host,
            call,
        })
    }

    pub(crate) fn targets(&self, requester: &str) -> Vec<aleph_desktop::shell_auth::NativeTarget> {
        let targets = self.host.targets(requester);
        if self.call.try_claim_native(&mut || true) {
            targets
        } else {
            Vec::new()
        }
    }
}

pub(crate) fn shell_host() -> Option<ReadyShellHost> {
    ReadyShellHost::capture(&crate::config::live_apply::computer_use_provider()?)
}

pub(crate) async fn prepare_native(
    expected: &ReadyShellHost,
    request: NativeHandoffRequest,
    deadline: Instant,
    cancel: CancellationToken,
) -> Result<PendingConsent, NativeStatus> {
    let provider =
        crate::config::live_apply::computer_use_provider().ok_or(NativeStatus::Unavailable)?;
    if !Arc::ptr_eq(&provider, &expected.provider) {
        return Err(NativeStatus::Unavailable);
    }
    prepare_for(expected, request, deadline, cancel).await
}

async fn prepare_for(
    expected: &ReadyShellHost,
    request: NativeHandoffRequest,
    deadline: Instant,
    cancel: CancellationToken,
) -> Result<PendingConsent, NativeStatus> {
    let provider = &expected.provider;
    let retired = provider
        .native_retirement(expected.call.generation())
        .ok_or(NativeStatus::Unavailable)?;
    if cancel.is_cancelled() || deadline <= Instant::now() {
        return Err(NativeStatus::Denied);
    }
    let entry = provider.native.insert(request, deadline, &cancel)?;
    let cancel_on_drop = entry.cancel.clone().drop_guard();
    let waiting = prepare(expected, Arc::clone(&entry), retired.clone());
    let result = tokio::select! {
        biased;
        _ = entry.cancel.cancelled() => Err(NativeStatus::Denied),
        _ = retired.cancelled() => Err(NativeStatus::Unavailable),
        result = timeout_at(deadline, waiting) => result.unwrap_or_else(|_| {
            Err(match entry.visible_status() {
                NativeStatus::NeedsOperator => NativeStatus::NeedsOperator,
                _ => NativeStatus::Denied,
            })
        }),
    };
    if let Err(status) = &result {
        entry.set_status(*status);
    } else {
        cancel_on_drop.disarm();
    }
    result
}

async fn prepare(
    expected: &ReadyShellHost,
    entry: Arc<Entry>,
    retired: CancellationToken,
) -> Result<PendingConsent, NativeStatus> {
    let host = expected.host.clone();
    let call = expected.call.clone();
    let (operator, isolation) = loop {
        let resolved = match host.verified_sessions().await {
            Ok(sessions) => resolve_operator(&entry.request.binding, &sessions),
            Err(status) => Err(status),
        };
        match resolved {
            Ok(operator) => {
                let isolation = call
                    .runtime()
                    .isolate_shell_consent()
                    .await
                    .map_err(|_| NativeStatus::Unavailable)?;
                // The interactive session may have changed while ordinary work drained.
                let sessions = host
                    .verified_sessions()
                    .await
                    .map_err(|_| NativeStatus::Unavailable)?;
                if resolve_operator(&entry.request.binding, &sessions)
                    .ok()
                    .as_ref()
                    == Some(&operator)
                {
                    break (operator, isolation);
                }
            }
            Err(NativeStatus::NeedsOperator) => {}
            Err(_) => return Err(NativeStatus::Unavailable),
        }
        entry.retry.notified().await;
    };
    if !entry.set_status(NativeStatus::AwaitingConsent) {
        return Err(NativeStatus::Denied);
    }
    let target = aleph_desktop::shell_auth::NativeTarget {
        binding: entry.request.binding.clone(),
        operation: entry.request.operation.clone(),
    };
    let observed = tokio::select! {
        biased;
        _ = retired.cancelled() => return Err(NativeStatus::Unavailable),
        result = host.observe(&target) => result,
    };
    if !operator_current(&call, &*host, &operator, &entry) {
        return Err(NativeStatus::Unavailable);
    }
    let preflight = match target.preflight(&observed) {
        std::ops::ControlFlow::Break(NativeStatus::Verified) => {
            if !entry.set_status(NativeStatus::Verifying) {
                return Err(NativeStatus::Denied);
            }
            let Observation::Present(proof) = observed else {
                return Err(NativeStatus::Unknown);
            };
            Some(proof)
        }
        std::ops::ControlFlow::Break(status) => return Err(status),
        std::ops::ControlFlow::Continue(()) => None,
    };
    Ok(PendingConsent {
        ready: ReadyNativeHandoff {
            entry,
            host,
            operator,
            call,
            retired,
            release: None,
            preflight,
            attempted: false,
            _isolation: isolation,
        },
    })
}

pub(crate) struct PendingConsent {
    ready: ReadyNativeHandoff,
}

pub(crate) struct ConsentWait {
    ready: ReadyNativeHandoff,
    response: Option<ConsentResponse>,
}

impl PendingConsent {
    /// Only called synchronously inside the live requester and binding transaction.
    pub(crate) fn begin(self) -> Result<ConsentWait, NativeStatus> {
        let ready = self.ready;
        let entry = &ready.entry;
        let mut response = None;
        if ready.preflight.is_none() {
            let started = ready.call.try_claim_native(&mut || {
                let Ok(status) = entry.status.try_lock() else {
                    return false;
                };
                if *status != NativeStatus::AwaitingConsent {
                    return false;
                }
                ready.host.try_with_operator(
                    &ready.operator,
                    &entry.request.paired_requester,
                    &entry.request.operation,
                    &mut || {
                        if response.is_some()
                            || ready.retired.is_cancelled()
                            || entry.cancel.is_cancelled()
                            || Instant::now() >= entry.deadline
                        {
                            return false;
                        }
                        response = Some(ready.host.begin_consent(
                            &ready.operator,
                            &entry.request.operation,
                            Arc::clone(&ready._isolation),
                            entry.cancel.clone(),
                            ready.retired.clone(),
                        ));
                        true
                    },
                )
            });
            if !started || response.is_none() {
                return Err(entry.fail_before_release(NativeStatus::Unavailable));
            }
        }
        Ok(ConsentWait { ready, response })
    }
}

impl ConsentWait {
    pub(crate) async fn wait(mut self) -> Result<ReadyNativeHandoff, NativeStatus> {
        if let Some(response) = self.response.take() {
            let entry = &self.ready.entry;
            let result = tokio::select! {
                biased;
                _ = entry.cancel.cancelled() => Err(NativeStatus::Denied),
                _ = self.ready.retired.cancelled() => Err(NativeStatus::Unavailable),
                result = timeout_at(entry.deadline, response) => result.unwrap_or(Err(NativeStatus::Denied)),
            };
            match result {
                Ok(release) if release.is_waiting() && self.ready.is_current() => {
                    self.ready.release = Some(release);
                }
                other => {
                    let status = match other {
                        Err(status @ (NativeStatus::Denied | NativeStatus::Unknown)) => status,
                        _ => NativeStatus::Unavailable,
                    };
                    return Err(entry.fail_before_release(status));
                }
            }
        }
        Ok(self.ready)
    }
}

// A private observation for one OS login cannot certify a later login.
fn operator_current(
    call: &ComputerUseCall,
    host: &dyn ShellAuthCapability,
    operator: &OperatorSession,
    entry: &Entry,
) -> bool {
    call.try_claim_native(&mut || {
        host.try_with_operator(
            operator,
            &entry.request.paired_requester,
            &entry.request.operation,
            &mut || !entry.cancel.is_cancelled() && Instant::now() < entry.deadline,
        )
    })
}

pub(crate) struct ReadyNativeHandoff {
    entry: Arc<Entry>,
    host: Arc<dyn ShellAuthCapability>,
    operator: OperatorSession,
    call: ComputerUseCall,
    retired: CancellationToken,
    release: Option<NativeRelease>,
    preflight: Option<NativeProof>,
    attempted: bool,
    _isolation: ShellConsentIsolation,
}

impl ReadyNativeHandoff {
    fn is_current(&self) -> bool {
        !self.retired.is_cancelled()
            && operator_current(&self.call, &*self.host, &self.operator, &self.entry)
    }

    pub(crate) fn requires_release(&self) -> bool {
        self.release.is_some()
    }

    pub(crate) async fn observe(mut self) -> Option<ObservedNativeHandoff> {
        use aleph_desktop::shell_auth::NativeTarget;
        if self.entry.visible_status() != NativeStatus::Verifying || !self.is_current() {
            return None;
        }
        let proof = if self.requires_release() {
            let target = NativeTarget {
                binding: self.entry.request.binding.clone(),
                operation: self.entry.request.operation.clone(),
            };
            let observation = tokio::select! {
                biased;
                _ = self.entry.cancel.cancelled() => return None,
                _ = self.retired.cancelled() => return None,
                result = timeout_at(self.entry.deadline, self.host.observe(&target)) => result,
            };
            let Ok(Observation::Present(value)) = observation else {
                return None;
            };
            if !target.verifies(&value) || !self.is_current() {
                return None;
            }
            value
        } else {
            self.preflight.take()?
        };
        Some(ObservedNativeHandoff(self, proof))
    }

    /// The caller's live Shell attempt checks its external cancellation token.
    /// This path also checks native cancellation, generation and operator proof.
    /// It performs no async handoff, blocking lock acquisition or permit buffering.
    pub(crate) fn try_release(&mut self) -> bool {
        if std::mem::replace(&mut self.attempted, true) {
            return false;
        }
        let Some(release) = self.release.as_mut() else {
            return false;
        };
        self.call.try_claim_native(&mut || {
            let Ok(mut status) = self.entry.status.try_lock() else {
                return false;
            };
            if *status != NativeStatus::AwaitingConsent || self.entry.deadline <= Instant::now() {
                return false;
            }
            let mut delivered = false;
            let requester = &self.entry.request.paired_requester;
            self.host.try_with_operator(
                &self.operator,
                requester,
                &self.entry.request.operation,
                &mut || {
                    if self.entry.cancel.is_cancelled() {
                        return false;
                    }
                    delivered |= release.try_release_before(self.entry.deadline.into_std());
                    delivered
                },
            );
            if delivered {
                *status = NativeStatus::Verifying;
            }
            delivered
        })
    }
}

/// Only the live requester commit may turn private evidence into a receipt.
/// Dropping an uncommitted observation leaves both audiences with Unknown.
pub(crate) struct ObservedNativeHandoff(ReadyNativeHandoff, NativeProof);

impl ObservedNativeHandoff {
    pub(crate) fn publish(&self) -> NativeStatus {
        let ready = &self.0;
        let entry = &ready.entry;
        let mut result = NativeStatus::Unknown;
        ready.call.try_claim_native(&mut || {
            let Ok(mut status) = entry.status.try_lock() else {
                return false;
            };
            if *status != NativeStatus::Verifying {
                return false;
            }
            ready.host.try_with_operator(
                &ready.operator,
                &entry.request.paired_requester,
                &entry.request.operation,
                &mut || {
                    if entry.cancel.is_cancelled()
                        || Instant::now() >= entry.deadline
                        || !self.1.is_current()
                    {
                        return false;
                    }
                    *status = NativeStatus::Verified;
                    result = NativeStatus::Verified;
                    true
                },
            )
        });
        result
    }
}

#[cfg(test)]
#[path = "shell_auth/tests.rs"]
mod tests;

impl Drop for ReadyNativeHandoff {
    fn drop(&mut self) {
        let mut status = self.entry.status.lock().unwrap();
        // Abandoning verification also ends any outstanding host work for this attempt.
        let cancel = matches!(
            *status,
            NativeStatus::AwaitingConsent | NativeStatus::Verifying
        );
        *status = match *status {
            NativeStatus::AwaitingConsent => NativeStatus::Denied,
            NativeStatus::Verifying => NativeStatus::Unknown,
            terminal => terminal,
        };
        drop(status);
        if cancel {
            self.entry.cancel.cancel();
        }
    }
}
