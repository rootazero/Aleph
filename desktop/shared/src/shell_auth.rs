//! Typed data and one-use rendezvous for a trusted local Shell executor.

pub mod enrollment;
pub mod identity;
pub mod install;
#[cfg(test)]
mod identity_tests;
mod proof;
pub use proof::{
    verify_account, Artifact, InstallPlan, InstallPrivileges, InstalledInventory, PackageTrust,
};

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostBinding {
    host: TargetLabel,
    operator: TargetLabel,
    identity: Option<([u8; 32], TargetLabel)>,
}

impl HostBinding {
    /// The caller supplies the host and OS account from a verified local binding.
    pub fn new(host: &str, operator: &str) -> Option<Self> {
        Some(Self {
            host: TargetLabel::new(host)?,
            operator: TargetLabel::new(operator)?,
            identity: None,
        })
    }

    /// Only the authenticated host adapter supplies this pair. A display name
    /// alone is insufficient to select an enrollment.
    pub fn with_identity(mut self, installation: [u8; 32], account: &str) -> Option<Self> {
        if installation == [0; 32] {
            return None;
        }
        self.identity = Some((installation, TargetLabel::new(account)?));
        Some(self)
    }
    pub fn identity(&self) -> Option<([u8; 32], &str)> {
        self.identity.as_ref().map(|(key, id)| (*key, id.as_str()))
    }
    pub fn host(&self) -> &str {
        self.host.as_str()
    }

    pub fn operator(&self) -> &str {
        self.operator.as_str()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperatorSession {
    binding: HostBinding,
    session: TargetLabel,
}

impl OperatorSession {
    /// The session identifies a live OS login, including its generation.
    pub fn new(binding: HostBinding, session: &str) -> Option<Self> {
        Some(Self {
            binding,
            session: TargetLabel::new(session)?,
        })
    }

    pub fn binding(&self) -> &HostBinding {
        &self.binding
    }

    pub fn session(&self) -> &str {
        self.session.as_str()
    }
}

pub fn resolve_operator(
    binding: &HostBinding,
    sessions: &[OperatorSession],
) -> Result<OperatorSession, NativeStatus> {
    let mut matches = sessions
        .iter()
        .filter(|session| session.binding() == binding);
    let operator = matches.next().ok_or(NativeStatus::NeedsOperator)?;
    if matches.next().is_some() {
        return Err(NativeStatus::NeedsOperator);
    }
    Ok(operator.clone())
}

/// A bounded identifier suitable for display. Never holds platform output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetLabel(String);

impl TargetLabel {
    pub fn new(value: &str) -> Option<Self> {
        (!value.is_empty()
            && value.len() <= 128
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-_:@+".contains(&byte)))
        .then(|| Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeRequest {
    Install(Box<InstallPlan>),
    GitHubLogin {
        host: TargetLabel,
        account: TargetLabel,
        profile_digest: [u8; 32],
        scopes: Vec<TargetLabel>,
    },
    Unlock {
        purpose: TargetLabel,
    },
}

/// Only an authenticated desktop source can offer a concrete target.
#[derive(Clone, PartialEq, Eq)]
pub struct NativeTarget {
    pub binding: HostBinding,
    pub operation: NativeRequest,
}

/// The host must complete a fresh observation after release. No process output crosses this seam.
pub enum NativeProof {
    Installed(proof::VerifiedInstall),
    Account(VerifiedAccount),
    Unlocked {
        binding: HostBinding,
        purpose: TargetLabel,
    },
}

pub struct VerifiedAccount(NativeTarget);

/// Read the authenticated service and OS credential store independently of CLI status.
/// Never construct from tool arguments, events, or a WebView payload.
pub struct GitHubReadback<'a> {
    pub host: &'a str,
    pub service_login: &'a str,
    pub service_scopes: &'a [&'a str],
    pub protected_profile: Option<[u8; 32]>,
    pub plaintext_fallback: bool,
}

/// An unavailable or ambiguous read must never trigger a second external grant.
pub enum Observation {
    Unknown,
    Absent,
    Present(NativeProof),
}

impl NativeTarget {
    /// Build the entire one-use card from the same immutable target used at release.
    /// If the operator cannot review the full transaction, do not offer it.
    pub fn approval_summary(&self) -> Option<String> {
        use std::fmt::Write;
        const MAX_REVIEW_BYTES: usize = 8192;
        fn digest(bytes: &[u8; 32]) -> String {
            bytes.iter().map(|b| format!("{b:02x}")).collect()
        }
        if !self.valid() {
            return None;
        }
        let mut text = format!("On {}: ", self.binding.host());
        match &self.operation {
            NativeRequest::Install(plan) => {
                let (kind, root) = match &plan.trust {
                    PackageTrust::SystemRepository(root) => ("system repository", root),
                    PackageTrust::Signed(root) => ("signer", root),
                };
                write!(
                    text,
                    "Install from {} (destination {}, privileges {}, {kind} {}, installer {}).",
                    plan.source.as_str(),
                    plan.destination.as_str(),
                    plan.privileges.label(),
                    digest(root),
                    digest(&plan.installer)
                )
                .ok()?;
                for (idx, artifact) in std::iter::once(&plan.package)
                    .chain(&plan.dependencies)
                    .enumerate()
                {
                    let role = if idx == 0 { "Package" } else { "Dependency" };
                    write!(
                        text,
                        " {role} {} {} (SHA-256 {}, {} scripts",
                        artifact.name.as_str(),
                        artifact.version.as_str(),
                        digest(&artifact.digest),
                        artifact.scripts.len()
                    )
                    .ok()?;
                    for script in &artifact.scripts {
                        write!(text, " {}", digest(script)).ok()?;
                    }
                    text.push_str(").");
                    if text.len() > MAX_REVIEW_BYTES {
                        return None;
                    }
                }
            }
            NativeRequest::GitHubLogin {
                host,
                account,
                scopes,
                profile_digest,
            } => {
                let scopes = scopes
                    .iter()
                    .map(TargetLabel::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(
                    text,
                    "Authorize GitHub CLI for {} on {} with scopes {} (profile {}).",
                    account.as_str(),
                    host.as_str(),
                    scopes,
                    digest(profile_digest)
                )
                .ok()?;
            }
            NativeRequest::Unlock { purpose } => {
                write!(
                    text,
                    "Request system credential access for {}.",
                    purpose.as_str()
                )
                .ok()?;
            }
        }
        Some(text)
    }

    /// Continue only for a verified target known to require the effect.
    pub fn preflight(&self, observation: Observation) -> std::ops::ControlFlow<NativeStatus> {
        use std::ops::ControlFlow::{Break, Continue};
        match observation {
            Observation::Present(value) if self.verifies(&value) => Break(NativeStatus::Verified),
            Observation::Absent if self.valid() => Continue(()),
            _ => Break(NativeStatus::Unknown),
        }
    }

    pub fn valid(&self) -> bool {
        match &self.operation {
            NativeRequest::Install(plan) => plan.binding == self.binding && plan.permits(plan),
            NativeRequest::GitHubLogin {
                host,
                account,
                profile_digest,
                scopes,
            } => {
                host.as_str() == "github.com"
                    && proof::github_login(account.as_str())
                    && *profile_digest != [0; 32]
                    && proof::distinct_scopes(scopes.iter().map(TargetLabel::as_str), 32).is_some()
            }
            NativeRequest::Unlock { .. } => true,
        }
    }

    pub fn account_proof(
        &self,
        private_status: &[u8],
        readback: &GitHubReadback<'_>,
    ) -> Option<NativeProof> {
        let NativeRequest::GitHubLogin {
            host,
            account,
            scopes,
            profile_digest,
        } = &self.operation
        else {
            return None;
        };
        if !self.valid()
            || readback.plaintext_fallback
            || readback.protected_profile != Some(*profile_digest)
            || readback.host != host.as_str()
            || !readback
                .service_login
                .eq_ignore_ascii_case(account.as_str())
        {
            return None;
        }
        let grants = proof::distinct_scopes(readback.service_scopes.iter().copied(), 64)?;
        if scopes.iter().any(|scope| !grants.contains(scope.as_str())) {
            return None;
        }
        let required: Vec<_> = scopes.iter().map(TargetLabel::as_str).collect();
        verify_account(private_status, host.as_str(), account.as_str(), &required)
            .then(|| NativeProof::Account(VerifiedAccount(self.clone())))
    }

    pub fn verifies(&self, proof: &NativeProof) -> bool {
        self.valid()
            && match (&self.operation, proof) {
                (NativeRequest::Install(approved), NativeProof::Installed(actual)) => {
                    approved.permits(&actual.0)
                }
                (NativeRequest::GitHubLogin { .. }, NativeProof::Account(account)) => {
                    &account.0 == self
                }
                (
                    NativeRequest::Unlock { purpose },
                    NativeProof::Unlocked {
                        binding,
                        purpose: actual,
                    },
                ) => &self.binding == binding && purpose == actual,
                _ => false,
            }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeStatus {
    NeedsOperator,
    AwaitingConsent,
    Verifying,
    Verified,
    Denied,
    Unavailable,
    Unknown,
}

impl NativeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NeedsOperator => "needs_operator",
            Self::AwaitingConsent => "awaiting_consent",
            Self::Verifying => "verifying",
            Self::Verified => "verified",
            Self::Denied => "denied",
            Self::Unavailable => "unavailable",
            Self::Unknown => "unknown",
        }
    }
}

enum RendezvousState {
    Initial,
    Waiting(Instant),
    Released,
    Closed,
}

struct Rendezvous {
    state: Mutex<RendezvousState>,
    wake: Condvar,
}

/// The release is consumed even if the trusted executor has already left.
pub struct NativeRelease {
    rendezvous: Arc<Rendezvous>,
    attempted: bool,
}

impl NativeRelease {
    pub fn is_waiting(&self) -> bool {
        self.rendezvous.state.try_lock().is_ok_and(|state| {
            matches!(*state, RendezvousState::Waiting(deadline) if deadline > Instant::now())
        })
    }

    pub fn try_release_before(&mut self, deadline: Instant) -> bool {
        if std::mem::replace(&mut self.attempted, true) {
            return false;
        }
        let Ok(mut state) = self.rendezvous.state.try_lock() else {
            return false;
        };
        let now = Instant::now();
        let allowed =
            now < deadline && matches!(*state, RendezvousState::Waiting(waiting) if now < waiting);
        *state = if allowed {
            RendezvousState::Released
        } else {
            RendezvousState::Closed
        };
        self.rendezvous.wake.notify_one();
        allowed
    }
}

impl Drop for NativeRelease {
    fn drop(&mut self) {
        let mut state = self.rendezvous.state.lock().unwrap();
        if !matches!(*state, RendezvousState::Released) {
            *state = RendezvousState::Closed;
        }
        self.rendezvous.wake.notify_one();
    }
}

pub struct WaitingNativeExecutor(Arc<Rendezvous>);

impl WaitingNativeExecutor {
    /// Call after binding the helper and obtaining local consent. Timeout and
    /// disconnect both discard the attempt and require fresh authorization.
    pub fn wait(self, timeout: Duration) -> bool {
        let Some(deadline) = Instant::now().checked_add(timeout) else {
            return false;
        };
        let mut state = self.0.state.lock().unwrap();
        if !matches!(*state, RendezvousState::Initial) {
            return false;
        }
        *state = RendezvousState::Waiting(deadline);
        while matches!(*state, RendezvousState::Waiting(_)) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                *state = RendezvousState::Closed;
                return false;
            }
            state = self.0.wake.wait_timeout(state, remaining).unwrap().0;
        }
        matches!(*state, RendezvousState::Released)
    }
}

/// Release requires the receiver to have entered its wait. The condition
/// variable publishes that wait atomically with releasing the state lock.
pub fn native_rendezvous() -> (NativeRelease, WaitingNativeExecutor) {
    let rendezvous = Arc::new(Rendezvous {
        state: Mutex::new(RendezvousState::Initial),
        wake: Condvar::new(),
    });
    (
        NativeRelease {
            rendezvous: Arc::clone(&rendezvous),
            attempted: false,
        },
        WaitingNativeExecutor(rendezvous),
    )
}

#[cfg(test)]
#[path = "shell_auth/proof_tests.rs"]
mod proof_tests;

#[cfg(test)]
#[path = "shell_auth/tests.rs"]
mod tests;
