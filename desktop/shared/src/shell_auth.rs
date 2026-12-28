//! Typed data and one-use rendezvous for a trusted local Shell executor.

pub mod enrollment;
mod github;
pub mod identity;
#[cfg(test)]
mod identity_tests;
pub mod install;
mod proof;
mod protected_use;
mod ssh;
pub use github::{GitHubGrantReadback, GitHubReadback, PendingGitHubReadback, ReleasedGitHubLogin};
pub use proof::{
    verify_account, Artifact, InstallPlan, InstallPrivileges, InstalledInventory, PackageTrust,
};
#[cfg(windows)]
pub use protected_use::fixed::{FixedKeyApproval, FixedKeyConsumer};
pub use protected_use::{
    ProtectedKeyAuthentication, ProtectedKeyReadback, ReleasedProtectedOperation,
    WaitingProtectedOperation,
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
    SshConnect {
        host: TargetLabel,
        account: TargetLabel,
    },
    GitHubLogin {
        host: TargetLabel,
        account: TargetLabel,
        executable_digest: [u8; 32],
        profile_digest: [u8; 32],
        scopes: Vec<TargetLabel>,
    },
    Unlock {
        purpose: TargetLabel,
    },
}

impl NativeRequest {
    /// These workers may report an explicit refusal before creating a release.
    pub fn can_refuse_before_release(&self) -> bool {
        matches!(self, Self::Install(_) | Self::Unlock { .. })
    }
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
    Account(github::VerifiedAccount),
    Connected(ssh::VerifiedConnection),
    Unlocked(protected_use::VerifiedKeyUse),
}

impl NativeProof {
    /// Recheck the lifetime of an already matched proof at receipt publication.
    pub fn is_current(&self) -> bool {
        match self {
            Self::Installed(installation) => installation.current(),
            Self::Account(account) => account.is_current(),
            Self::Connected(connection) => connection.current(),
            Self::Unlocked(key) => key.is_current(),
        }
    }
}

/// An unavailable or ambiguous read must never trigger a second external grant.
#[allow(
    clippy::large_enum_variant,
    reason = "Boxing NativeProof would change the public Observation::Present constructor"
)]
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
                executable_digest,
                profile_digest,
            } => {
                let scopes = scopes
                    .iter()
                    .map(TargetLabel::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(
                    text,
                    "Authorize GitHub CLI for {} on {} with scopes {} (executable {}, profile {}).",
                    account.as_str(),
                    host.as_str(),
                    scopes,
                    digest(executable_digest),
                    digest(profile_digest)
                )
                .ok()?;
            }
            NativeRequest::SshConnect { host, account } => {
                write!(text, "Check SSH connectivity for {} on {} once using the system agent. No remote command or forwarding.", account.as_str(), host.as_str()).ok()?;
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
    pub fn preflight(
        &self,
        observation: impl std::borrow::Borrow<Observation>,
    ) -> std::ops::ControlFlow<NativeStatus> {
        use std::ops::ControlFlow::{Break, Continue};
        match observation.borrow() {
            Observation::Present(value) => {
                let verified = match value {
                    NativeProof::Account(account) => account.matches(self, false),
                    NativeProof::Installed(_) => self.verifies(value),
                    NativeProof::Connected(_) | NativeProof::Unlocked(_) => false,
                };
                Break(if verified {
                    NativeStatus::Verified
                } else {
                    NativeStatus::Unknown
                })
            }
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
                executable_digest,
                profile_digest,
                scopes,
            } => {
                host.as_str() == "github.com"
                    && proof::github_login(account.as_str())
                    && *executable_digest != [0; 32]
                    && *profile_digest != [0; 32]
                    && proof::distinct_scopes(scopes.iter().map(TargetLabel::as_str), 32).is_some()
            }
            NativeRequest::SshConnect { host, account } => {
                ssh::valid(host.as_str(), account.as_str())
            }
            NativeRequest::Unlock { .. } => true,
        }
    }

    pub fn verifies(&self, proof: &NativeProof) -> bool {
        self.valid()
            && match (&self.operation, proof) {
                (NativeRequest::Install(approved), NativeProof::Installed(actual)) => {
                    actual.current() && approved.permits(&actual.plan)
                }
                (NativeRequest::GitHubLogin { .. }, NativeProof::Account(account)) => {
                    account.matches(self, true)
                }
                (NativeRequest::SshConnect { .. }, NativeProof::Connected(connection)) => {
                    connection.matches(self)
                }
                (NativeRequest::Unlock { .. }, NativeProof::Unlocked(key_use)) => {
                    key_use.matches(self)
                }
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
    Released(ReleaseWindow),
    Closed,
}

#[derive(Clone, Copy)]
struct ReleaseWindow {
    released_at: Instant,
    deadline: Instant,
}

struct Rendezvous {
    state: Mutex<RendezvousState>,
    wake: Condvar,
}

/// The release is consumed even if the trusted executor has already left.
pub struct NativeRelease {
    rendezvous: Arc<Rendezvous>,
    attempted: bool,
    protection: Option<protected_use::Protection>,
    refusal: Option<tokio::sync::oneshot::Receiver<()>>,
}

impl NativeRelease {
    /// Only an authenticated refusal can cross retirement. This cannot authorize a release.
    pub fn take_refusal(&mut self) -> Option<tokio::sync::oneshot::Receiver<()>> {
        self.refusal.take()
    }
    fn refusal_sender(&mut self) -> tokio::sync::oneshot::Sender<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.refusal = Some(receiver);
        sender
    }
    pub fn is_waiting(&self) -> bool {
        self.protection.as_ref().is_none_or(protected_use::Protection::current)
            && self.rendezvous.state.try_lock().is_ok_and(|state| {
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
        let release = match *state {
            RendezvousState::Waiting(waiting_until) => {
                let deadline = deadline.min(waiting_until);
                (now < deadline
                    && self
                        .protection
                        .as_ref()
                        .is_none_or(protected_use::Protection::current))
                .then_some(ReleaseWindow {
                    released_at: now,
                    deadline,
                })
            }
            _ => None,
        };
        *state = release.map_or(RendezvousState::Closed, RendezvousState::Released);
        self.rendezvous.wake.notify_one();
        release.is_some()
    }
}

impl Drop for NativeRelease {
    fn drop(&mut self) {
        let mut state = self.rendezvous.state.lock().unwrap();
        if !matches!(*state, RendezvousState::Released(_)) {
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
        Instant::now()
            .checked_add(timeout)
            .and_then(|deadline| self.wait_until(deadline))
            .is_some()
    }

    fn wait_until(self, deadline: Instant) -> Option<ReleaseWindow> {
        self.wait_while_current(deadline, None)
    }

    fn wait_while_current(
        self,
        deadline: Instant,
        protection: Option<&protected_use::Protection>,
    ) -> Option<ReleaseWindow> {
        let mut state = self.0.state.lock().unwrap();
        if !matches!(*state, RendezvousState::Initial) {
            return None;
        }
        *state = RendezvousState::Waiting(deadline);
        while matches!(*state, RendezvousState::Waiting(_)) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || protection.is_some_and(|p| !p.current()) {
                *state = RendezvousState::Closed;
                return None;
            }
            // A cancelled caller can retain its sender without notifying the condvar.
            let interval = if protection.is_some() {
                remaining.min(Duration::from_millis(50))
            } else {
                remaining
            };
            state = self.0.wake.wait_timeout(state, interval).unwrap().0;
        }
        match *state {
            RendezvousState::Released(window) => Some(window),
            _ => None,
        }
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
            protection: None,
            refusal: None,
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

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
pub mod native;
