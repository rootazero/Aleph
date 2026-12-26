//! Local OS evidence for the private Shell authorization transport.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
pub(super) mod release;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use platform::launch_peer_pid;
#[cfg(all(test, target_os = "macos"))]
pub(super) use unix::check_socket;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "linux")]
pub use linux::polkit_available;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
use windows as platform;

#[cfg(all(target_os = "linux", feature = "local-shell-auth"))]
pub(crate) use linux::{local_operator, temporary};
#[cfg(all(target_os = "macos", feature = "local-shell-auth"))]
pub use macos::keys::local::LocalKeyConsent;
pub(super) use platform::install_peer;
pub use release::VerifiedRelease;
#[cfg(windows)]
pub(super) use windows::elevated;

use super::enrollment::{EnrollmentChallenge, HostProof};
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityError {
    PlatformUnavailable,
    ReleaseUnverified,
    EndpointUnverified,
    PeerClosed,
    ImageUnverified,
    InstallUntrusted,
    DesktopUnavailable,
    AccountUnverified,
    KeyUnavailable,
    InvalidProof,
    Retired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PeerRole {
    Core,
    Host,
    Provider,
    Helper,
    Installer,
    Payload,
}

#[derive(PartialEq, Eq)]
struct Observation {
    local_process: [u8; 32],
    peer_process: [u8; 32],
    install_root: PathBuf,
    account: [u8; 32],
    session: [u8; 32],
    #[cfg(target_os = "linux")]
    linux: linux::Scope,
}

#[cfg(unix)]
pub type LocalEndpoint<'a> = &'a std::os::unix::net::UnixStream;
#[cfg(windows)]
#[derive(Clone, Copy)]
pub enum LocalEndpoint<'a> {
    /// The private listener holds the process object from launch before accepting the pipe.
    Server {
        pipe: std::os::windows::io::BorrowedHandle<'a>,
        expected_peer: std::os::windows::io::BorrowedHandle<'a>,
    },
    /// The private client inherits its expected server process object from the trusted launcher.
    Client {
        pipe: std::os::windows::io::BorrowedHandle<'a>,
        expected_peer: std::os::windows::io::BorrowedHandle<'a>,
    },
}

/// Evidence bound to the private transport's endpoint and cancellation lifetime.
/// Construct independently at both ends, using reversed roles and the same fresh Core nonce.
/// Keep I/O on that exact endpoint. Its owner must cancel `retired` before closing,
/// handing off, or reusing the transport, including reconnecting a listening pipe.
pub struct VerifiedLocalPeer {
    endpoint: platform::Endpoint,
    release: Arc<VerifiedRelease>,
    local: PeerRole,
    remote: PeerRole,
    observation: Observation,
    connection: String,
    account: String,
    session: String,
    retired: CancellationToken,
}

impl VerifiedLocalPeer {
    pub fn verify(
        endpoint: LocalEndpoint<'_>,
        release: Arc<VerifiedRelease>,
        local: PeerRole,
        remote: PeerRole,
        connection_nonce: [u8; 32],
        retired: CancellationToken,
    ) -> Result<Self, IdentityError> {
        if retired.is_cancelled() {
            return Err(IdentityError::Retired);
        }
        if connection_nonce == [0; 32] || !allowed_edge(local, remote) {
            return Err(IdentityError::EndpointUnverified);
        }
        let endpoint = platform::Endpoint::new(endpoint)?;
        let observation = endpoint.observe(&release, local, remote)?;
        let processes = if local < remote {
            [observation.local_process, observation.peer_process]
        } else {
            [observation.peer_process, observation.local_process]
        };
        let connection = label(
            "link",
            &[
                &connection_nonce,
                &processes[0],
                &processes[1],
                &observation.session,
                &release.archive_fingerprint(),
            ],
        );
        let account = format_label("account", observation.account);
        let session = format_label("session", observation.session);
        if retired.is_cancelled() {
            return Err(IdentityError::Retired);
        }
        Ok(Self {
            endpoint,
            release,
            local,
            remote,
            observation,
            connection,
            account,
            session,
            retired,
        })
    }

    pub(super) fn retain_host_link(
        &mut self,
        owner: CancellationToken,
    ) -> Result<(), IdentityError> {
        if (self.local, self.remote) != (PeerRole::Host, PeerRole::Core) || owner.is_cancelled() {
            return Err(IdentityError::Retired);
        }
        self.revalidate()?;
        self.retired = owner.child_token();
        Ok(())
    }

    pub fn connection(&self) -> &str {
        &self.connection
    }
    pub fn account(&self) -> &str {
        &self.account
    }
    pub fn session(&self) -> &str {
        &self.session
    }

    pub(crate) fn archive_fingerprint(&self) -> [u8; 32] {
        self.release.archive_fingerprint()
    }

    /// Reread process, installation and desktop evidence after each wait and before a privileged step.
    pub fn revalidate(&self) -> Result<(), IdentityError> {
        if self.retired.is_cancelled() {
            return Err(IdentityError::Retired);
        }
        let current = self
            .endpoint
            .observe(&self.release, self.local, self.remote)?;
        if current != self.observation {
            return Err(IdentityError::EndpointUnverified);
        }
        if self.retired.is_cancelled() {
            return Err(IdentityError::Retired);
        }
        Ok(())
    }

    /// A challenge may only be issued to a currently authenticated host. Link retirement
    /// propagates to pending Core transactions without giving them control of the link.
    pub fn enrollment_lifetime(&self) -> Result<CancellationToken, IdentityError> {
        self.require_host()?;
        self.revalidate()?;
        Ok(self.retired.child_token())
    }

    fn require_host(&self) -> Result<(), IdentityError> {
        if (self.local, self.remote) != (PeerRole::Core, PeerRole::Host) {
            return Err(IdentityError::EndpointUnverified);
        }
        Ok(())
    }

    /// Validate first enrollment possession on the authenticated Core-to-host transport.
    /// Core owns nonce freshness, operator policy, replay protection, binding, and revocation.
    pub fn verify_host_proof(
        &self,
        challenge: &EnrollmentChallenge,
        public_key: [u8; 65],
        proof: &HostProof,
    ) -> Result<(), IdentityError> {
        self.require_host()?;
        let message = self.enrollment_message(challenge, &public_key)?;
        self.revalidate()?;
        verify_enrollment_signature(&message, &public_key, &proof.signature)?;
        #[cfg(target_os = "linux")]
        if self.linux_key(false)?.public_key() != public_key {
            return Err(IdentityError::InvalidProof);
        }
        self.revalidate()
    }

    /// Open or create the host's platform-protected enrollment key on demand.
    pub(super) fn installation_key(
        &self,
        create: bool,
    ) -> Result<InstallationKey<'_>, IdentityError> {
        if (self.local, self.remote) != (PeerRole::Host, PeerRole::Core) {
            return Err(IdentityError::EndpointUnverified);
        }
        self.revalidate()?;
        #[cfg(target_os = "linux")]
        let key = self.linux_key(create)?;
        #[cfg(not(target_os = "linux"))]
        let key = platform::Key::open_for_account(self.observation.account, create)?;
        self.revalidate()?;
        Ok(InstallationKey { peer: self, key })
    }

    #[cfg(target_os = "linux")]
    fn linux_key(&self, create: bool) -> Result<platform::Key, IdentityError> {
        platform::Key::open(
            &self.release,
            &self.observation,
            self.endpoint.socket(),
            create,
        )
    }

    fn enrollment_message(
        &self,
        challenge: &EnrollmentChallenge,
        public_key: &[u8; 65],
    ) -> Result<Vec<u8>, IdentityError> {
        if challenge.os_account != self.account
            || challenge.session != self.session
            || challenge.connection != self.connection
            || challenge.installation != release::sha256(public_key)
        {
            return Err(IdentityError::InvalidProof);
        }
        challenge.signing_bytes().ok_or(IdentityError::InvalidProof)
    }
}

/// The platform handle never exports private material. The key is scoped to an OS account incarnation.
pub struct InstallationKey<'a> {
    peer: &'a VerifiedLocalPeer,
    key: platform::Key,
}

impl InstallationKey<'_> {
    pub fn public_key(&self) -> Result<[u8; 65], IdentityError> {
        self.peer.revalidate()?;
        let key = self.current_public_key()?;
        self.peer.revalidate()?;
        Ok(key)
    }

    #[cfg(target_os = "linux")]
    fn current_public_key(&self) -> Result<[u8; 65], IdentityError> {
        let current = self.peer.linux_key(false)?;
        if current != self.key {
            return Err(IdentityError::Retired);
        }
        Ok(current.public_key())
    }

    #[cfg(not(target_os = "linux"))]
    fn current_public_key(&self) -> Result<[u8; 65], IdentityError> {
        self.key.public_key()
    }

    /// Sign typed enrollment data through platform consent. The private caller keeps capture isolated.
    pub(super) fn sign_enrollment(
        &self,
        challenge: &EnrollmentChallenge,
        deadline: std::time::Instant,
    ) -> Result<HostProof, IdentityError> {
        if std::time::Instant::now() >= deadline {
            return Err(IdentityError::Retired);
        }
        self.peer.revalidate()?;
        let public = self.current_public_key()?;
        let message = self.peer.enrollment_message(challenge, &public)?;
        #[cfg(target_os = "linux")]
        let signature = self.key.sign(
            &self.peer.release,
            &self.peer.observation,
            self.peer.endpoint.socket(),
            challenge,
        )?;
        #[cfg(target_os = "macos")]
        let signature = self.key.sign(challenge, &message, deadline, || {
            !self.peer.retired.is_cancelled() && self.peer.endpoint.connected()
        })?;
        #[cfg(target_os = "windows")]
        let signature = self.key.sign(&message)?;
        verify_enrollment_signature(&message, &public, &signature)?;
        if self.current_public_key()? != public {
            return Err(IdentityError::Retired);
        }
        self.peer.revalidate()?;
        Ok(HostProof { signature })
    }

    /// Retire the persistent key before opening a replacement. Core separately revokes its bindings.
    pub fn invalidate(self) -> Result<(), IdentityError> {
        self.peer.revalidate()?;
        #[cfg(target_os = "linux")]
        return self.key.invalidate(
            &self.peer.release,
            &self.peer.observation,
            self.peer.endpoint.socket(),
        );
        #[cfg(not(target_os = "linux"))]
        self.key.invalidate()
    }
}

fn verify_enrollment_signature(
    message: &[u8],
    public_key: &[u8; 65],
    signature: &[u8],
) -> Result<(), IdentityError> {
    if public_key[0] != 4 || !(8..=72).contains(&signature.len()) {
        return Err(IdentityError::InvalidProof);
    }
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_ASN1, public_key)
        .verify(message, signature)
        .map_err(|_| IdentityError::InvalidProof)
}

fn allowed_edge(local: PeerRole, remote: PeerRole) -> bool {
    use PeerRole::*;
    matches!(
        (local, remote),
        (Core, Host)
            | (Host, Core)
            | (Core, Provider)
            | (Provider, Core)
            | (Host, Provider)
            | (Provider, Host)
            | (Provider, Helper)
            | (Helper, Provider)
    )
}

fn fingerprint(domain: &str, components: &[&[u8]]) -> [u8; 32] {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    hash.update(b"aleph.shell.platform.v1\0");
    hash.update(domain.as_bytes());
    hash.update(b"\0");
    for component in components {
        hash.update(&(component.len() as u64).to_be_bytes());
        hash.update(component);
    }
    hash.finish().as_ref().try_into().expect("SHA-256 length")
}

fn label(domain: &str, components: &[&[u8]]) -> String {
    format_label(domain, fingerprint(domain, components))
}

fn format_label(domain: &str, hash: [u8; 32]) -> String {
    use std::fmt::Write as _;
    let mut value = format!("{domain}-");
    for byte in hash {
        write!(value, "{byte:02x}").expect("writing to a string");
    }
    value
}
