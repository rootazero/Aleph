//! Core-owned routing for native consent. The waiting helper owns the effect.

pub(crate) mod enrollment;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use aleph_desktop::{
    platform::{ConsentResponse, ShellAuthCapability, ShellConsentIsolation},
    shell_auth::{
        resolve_operator, HostBinding, NativeRelease, NativeRequest, NativeStatus, OperatorSession,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::Notify,
    time::{timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::capability::computer_use::{ComputerUseAdmission, ComputerUseCall};

use super::provider::ComputerUseProvider;

const MAX_HANDOFFS: usize = 64;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NativeOrigin {
    PairedPanel,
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
        |provider| (provider.native.cards(caller), provider.shell_host.is_some()),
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

/// Resolve the operator and preflight the target without starting consent.
/// Call only after the Shell route admits this exact action and target.
pub(crate) async fn prepare_native(
    expected: &Arc<dyn ShellAuthCapability>,
    request: NativeHandoffRequest,
    deadline: Instant,
    cancel: CancellationToken,
) -> Result<PendingConsent, NativeStatus> {
    let provider =
        crate::config::live_apply::computer_use_provider().ok_or(NativeStatus::Unavailable)?;
    if !provider
        .shell_host
        .as_ref()
        .is_some_and(|host| Arc::ptr_eq(host, expected))
    {
        return Err(NativeStatus::Unavailable);
    }
    prepare_for(&provider, request, deadline, cancel).await
}

async fn prepare_for(
    provider: &Arc<ComputerUseProvider>,
    request: NativeHandoffRequest,
    deadline: Instant,
    cancel: CancellationToken,
) -> Result<PendingConsent, NativeStatus> {
    if cancel.is_cancelled() || deadline <= Instant::now() {
        return Err(NativeStatus::Denied);
    }
    let entry = provider.native.insert(request, deadline, &cancel)?;
    let cancel_on_drop = entry.cancel.clone().drop_guard();
    let waiting = prepare(provider, Arc::clone(&entry));
    let result = tokio::select! {
        biased;
        _ = entry.cancel.cancelled() => Err(NativeStatus::Denied),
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
    provider: &Arc<ComputerUseProvider>,
    entry: Arc<Entry>,
) -> Result<PendingConsent, NativeStatus> {
    let host = provider
        .shell_host
        .clone()
        .ok_or(NativeStatus::Unavailable)?;
    let (operator, call, isolation) = loop {
        let resolved = match host.verified_sessions().await {
            Ok(sessions) => resolve_operator(&entry.request.binding, &sessions),
            Err(status) => Err(status),
        };
        match resolved {
            Ok(operator) => {
                let call = Arc::clone(provider)
                    .acquire(entry.cancel.clone(), entry.deadline)
                    .await
                    .map_err(|_| NativeStatus::Unavailable)?;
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
                    break (operator, call, isolation);
                }
            }
            Err(NativeStatus::NeedsOperator) => {}
            Err(_) => return Err(NativeStatus::Unavailable),
        }
        entry.retry.notified().await;
    };
    let retired = provider
        .native_retirement(call.generation())
        .ok_or(NativeStatus::Unavailable)?;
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
    let needs_consent = match target.preflight(observed) {
        std::ops::ControlFlow::Break(NativeStatus::Verified) => {
            if !entry.set_status(NativeStatus::Verifying) {
                return Err(NativeStatus::Denied);
            }
            false
        }
        std::ops::ControlFlow::Break(status) => return Err(status),
        std::ops::ControlFlow::Continue(()) => true,
    };
    Ok(PendingConsent {
        ready: ReadyNativeHandoff {
            entry,
            host,
            operator,
            call,
            retired,
            release: None,
            attempted: false,
            _isolation: isolation,
        },
        needs_consent,
    })
}

pub(crate) struct PendingConsent {
    ready: ReadyNativeHandoff,
    needs_consent: bool,
}

pub(crate) struct ConsentWait {
    ready: ReadyNativeHandoff,
    response: Option<ConsentResponse>,
}

impl PendingConsent {
    /// Only called synchronously inside the live requester and binding transaction.
    pub(crate) fn begin(self) -> Result<ConsentWait, NativeStatus> {
        let Self {
            ready,
            needs_consent,
        } = self;
        let entry = &ready.entry;
        let mut response = None;
        if needs_consent {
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

    pub(crate) async fn observe(self) -> Option<ObservedNativeHandoff> {
        use aleph_desktop::shell_auth::{NativeTarget, Observation};
        if self.entry.visible_status() != NativeStatus::Verifying || !self.is_current() {
            return None;
        }
        if self.requires_release() {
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
            if !matches!(observation, Ok(Observation::Present(value)) if target.verifies(&value))
                || !self.is_current()
            {
                return None;
            }
        }
        Some(ObservedNativeHandoff(self))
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
pub(crate) struct ObservedNativeHandoff(ReadyNativeHandoff);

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
                    if entry.cancel.is_cancelled() || Instant::now() >= entry.deadline {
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
