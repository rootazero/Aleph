//! Authenticated Desktop Capability dispatch through the canonical tool registry.

pub mod provider;

mod dispatch;
mod session;
mod shell_auth;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub use shell_auth::enrollment::admit_local_enrollment;
pub use shell_auth::enrollment::EnrollmentLifetime;
pub(crate) use shell_auth::enrollment::{EnrollmentLink, VerifiedEnrollmentData};
pub(crate) use shell_auth::{
    native_cards, native_control, native_request_session, prepare_native, NativeApprovalCard,
    NativeControl, NativeHandoffRequest, NativeOrigin,
};

pub(crate) fn shell_host() -> Option<Arc<dyn aleph_desktop::platform::ShellAuthCapability>> {
    crate::config::live_apply::computer_use_provider()?
        .shell_host
        .clone()
}
#[cfg(test)]
mod tests;

use std::future::Future;
use std::sync::Arc;

use aleph_protocol::desktop_capability::DesktopErrorCode;
use tokio::time::Instant;

use crate::builtin_tools::desktop::operator_approval::DesktopApprovalCapture;
use crate::capability::{ownership::OwnerRef, policy_runtime::CapabilityCallContext};
use crate::gateway::{caller_identity, security::store::UserRole, security::SecurityStore};

pub use dispatch::register_handlers;

use self::session::{DesktopActionTicket, DesktopSession};

#[derive(Clone)]
pub(crate) struct PairedDesktopPrincipal {
    pub(crate) store: Arc<SecurityStore>,
    pub(crate) token_id: String,
    pub(crate) device_id: String,
    pub(crate) user_id: String,
    pub(crate) connection_id: String,
}

impl PairedDesktopPrincipal {
    fn with_active<T>(&self, operation: impl FnOnce() -> T) -> Result<T, DesktopErrorCode> {
        self.store
            .with_active_device_principal(&self.token_id, &self.device_id, |user, role| {
                (user == self.user_id && role == UserRole::Admin).then(operation)
            })
            .ok()
            .flatten()
            .flatten()
            .ok_or(DesktopErrorCode::PairingRequired)
    }
}

tokio::task_local! {
    pub(crate) static PAIRED_DESKTOP_PRINCIPAL: Option<PairedDesktopPrincipal>;
    pub(crate) static DESKTOP_INVOCATION: Option<DesktopInvocation>;
}

fn current_paired_desktop_principal() -> Option<PairedDesktopPrincipal> {
    let principal = PAIRED_DESKTOP_PRINCIPAL.try_with(Clone::clone).ok()??;
    let user = caller_identity::current_caller_verified_user()?;
    (user == principal.user_id
        && caller_identity::current_caller_role().as_deref() == Some("operator"))
    .then_some(principal)
}

fn session_namespace(id: &str) -> String {
    format!("desktop-rpc:{id}")
}

#[derive(Clone)]
pub(crate) struct DesktopInvocation {
    principal: PairedDesktopPrincipal,
    session: Option<DesktopSession>,
    ticket: Option<DesktopActionTicket>,
    capture: Option<DesktopApprovalCapture>,
}

impl DesktopInvocation {
    pub(crate) fn session_key(&self) -> Option<String> {
        self.session
            .as_ref()
            .map(|session| session_namespace(&session.id))
    }

    pub(crate) fn capability_context(&self, call_id: &str) -> CapabilityCallContext {
        CapabilityCallContext::from_trusted_parts(
            OwnerRef::Runtime,
            Some(self.principal.user_id.clone()),
            self.session_key(),
            None,
            Some(self.principal.connection_id.clone()),
            call_id.into(),
        )
    }

    pub(crate) fn is_mutation(&self) -> bool {
        self.ticket.is_some()
    }

    pub(crate) fn escape_allows(&self, generation: Option<u64>) -> bool {
        self.ticket
            .as_ref()
            .is_none_or(|ticket| ticket.escape_allows(generation))
    }

    pub(crate) fn approval_window(&self) -> Option<(tokio_util::sync::CancellationToken, Instant)> {
        let ticket = self.ticket.as_ref()?;
        Some((ticket.approval_cancel.clone(), ticket.deadline))
    }

    pub(crate) fn publish_snapshot<T, E>(
        &self,
        has_native_references: bool,
        operation: impl FnOnce() -> Result<T, E>,
    ) -> Result<Result<T, E>, DesktopErrorCode> {
        let provider = has_native_references
            .then(crate::capability::computer_use::current_call)
            .flatten();
        self.principal.with_active(|| {
            self.session
                .as_ref()
                .ok_or(DesktopErrorCode::SessionUnavailable)?
                .publish_snapshot(provider, operation)
        })?
    }

    pub(crate) fn claim_submission(&self) -> Result<(), DesktopErrorCode> {
        let ticket = self
            .ticket
            .as_ref()
            .ok_or(DesktopErrorCode::PermissionDenied)?;
        let capture = self
            .capture
            .as_ref()
            .ok_or(DesktopErrorCode::PermissionDenied)?;
        let result = capture
            .validate_submission()
            .map_err(|_| DesktopErrorCode::PermissionDenied)
            .and_then(|()| self.principal.with_active(|| ticket.claim_submission())?);
        if let Err(code) = result {
            ticket.refuse_before_submission(dispatch::command_error(code));
        }
        result
    }
}

pub(crate) fn scope_desktop_invocation<F: Future>(
    invocation: Option<DesktopInvocation>,
    capture: Option<DesktopApprovalCapture>,
    future: F,
) -> impl Future<Output = F::Output> {
    let invocation = invocation.map(|mut invocation| {
        invocation.capture = capture;
        invocation
    });
    DESKTOP_INVOCATION.scope(invocation, future)
}

pub(crate) fn current_desktop_invocation() -> Option<DesktopInvocation> {
    DESKTOP_INVOCATION.try_with(Clone::clone).ok().flatten()
}
