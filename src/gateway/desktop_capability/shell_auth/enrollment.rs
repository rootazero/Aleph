//! Core-side admission for local operator enrollment.

use crate::capability::computer_use::ComputerUseCall;
use crate::gateway::desktop_capability::provider::ComputerUseProvider;
use crate::gateway::security::store::{Binding, EnrollmentDevice};
use crate::gateway::security::{
    crypto::generate_secret,
    store::{
        BindingError, BindingKey, EnrollmentValidity, Purpose, SecurityStore, VerifiedEnrollment,
    },
};
use aleph_desktop::shell_auth::enrollment::{
    BindingAction, EnrollmentChallenge, EnrollmentPurpose, HostProof, NativeEnrollmentIntent,
    ENROLLMENT_TIMEOUT,
};
use aleph_desktop::shell_auth::identity::VerifiedLocalPeer;
use ring::digest;
#[cfg(test)]
use ring::signature;
#[cfg(test)]
use std::future::Future;
use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod wire;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub use wire::admit_local_enrollment;

struct EnrollmentGeneration {
    call: EnrollmentCall,
    retired: CancellationToken,
}

enum EnrollmentCall {
    Ready(ComputerUseCall),
    #[cfg(target_os = "macos")]
    Management(crate::gateway::desktop_capability::provider::ColdManagement),
}

impl EnrollmentCall {
    fn generation(&self) -> u64 {
        match self {
            Self::Ready(call) => call.generation(),
            #[cfg(target_os = "macos")]
            Self::Management(call) => call.generation,
        }
    }
    fn try_claim_native(&self, commit: &mut dyn FnMut() -> bool) -> bool {
        match self {
            Self::Ready(call) => call.try_claim_native(commit),
            #[cfg(target_os = "macos")]
            Self::Management(call) => call.claim(commit),
        }
    }
    async fn isolate(
        &self,
    ) -> Result<aleph_desktop::platform::ShellConsentIsolation, BindingError> {
        match self {
            Self::Ready(call) => call
                .runtime()
                .isolate_shell_consent()
                .await
                .map_err(|_| BindingError::Stale),
            #[cfg(target_os = "macos")]
            Self::Management(call) => Ok(Arc::new(call.automation.clone().write_owned().await)),
        }
    }
}

impl EnrollmentGeneration {
    fn acquire(provider: &Arc<ComputerUseProvider>) -> Result<Self, BindingError> {
        let call = provider.try_acquire_ready().ok_or(BindingError::Stale)?;
        let retired = provider
            .native_retirement(call.generation())
            .ok_or(BindingError::Stale)?;
        Ok(Self {
            call: EnrollmentCall::Ready(call),
            retired,
        })
    }
}

pub(crate) struct EnrollmentLink {
    source: PeerSource,
    retired: CancellationToken,
}

#[derive(Default)]
pub struct EnrollmentLifetime {
    commit: std::sync::Mutex<()>,
    retired: CancellationToken,
}

impl EnrollmentLifetime {
    pub fn child_token(&self) -> CancellationToken {
        self.retired.child_token()
    }

    pub fn retire(&self) {
        let _guard = self
            .commit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.retired.cancel();
    }

    fn commit<T>(
        &self,
        write: impl FnOnce() -> Result<T, BindingError>,
    ) -> Result<T, BindingError> {
        let _guard = self.commit.lock().map_err(|_| BindingError::Stale)?;
        if self.retired.is_cancelled() {
            return Err(BindingError::Stale);
        }
        write()
    }
}

struct SelectedOperator {
    lifetime: Arc<EnrollmentLifetime>,
    authority: SelectionAuthority,
}

enum SelectionAuthority {
    Catalog {
        issuer: Arc<dyn aleph_desktop::platform::ShellAuthCapability>,
        session: aleph_desktop::shell_auth::OperatorSession,
        requester: String,
        enrollment_target: Option<aleph_desktop::shell_auth::NativeRequest>,
    },
    #[cfg(target_os = "macos")]
    ExistingInstallation([u8; 32]),
}

enum PeerSource {
    Live {
        host: Arc<VerifiedLocalPeer>,
        generation: EnrollmentGeneration,
        selected: Option<Box<SelectedOperator>>,
    },
    #[cfg(test)]
    Fixture(Option<EnrollmentGeneration>),
}

impl EnrollmentLink {
    #[cfg(test)]
    pub(crate) fn fixture() -> Self {
        Self {
            source: PeerSource::Fixture(None),
            retired: CancellationToken::new(),
        }
    }

    fn generation(&self) -> Option<&EnrollmentGeneration> {
        match &self.source {
            PeerSource::Live { generation, .. } => Some(generation),
            #[cfg(test)]
            PeerSource::Fixture(generation) => generation.as_ref(),
        }
    }

    pub(crate) fn commit(
        &self,
        write: impl FnOnce() -> Result<(), BindingError>,
    ) -> Result<(), BindingError> {
        match &self.source {
            PeerSource::Live {
                selected: Some(operator),
                ..
            } => operator.lifetime.commit(write),
            PeerSource::Live { selected: None, .. } => Err(BindingError::Stale),
            #[cfg(test)]
            PeerSource::Fixture(_) => write(),
        }
    }

    pub(crate) fn is_retired(&self) -> bool {
        self.retired.is_cancelled()
            || self
                .generation()
                .is_some_and(|generation| generation.retired.is_cancelled())
    }

    async fn isolate(
        &self,
        deadline: Instant,
    ) -> Result<aleph_desktop::platform::ShellConsentIsolation, BindingError> {
        let generation = self.generation().ok_or(BindingError::Stale)?;
        if Instant::now() >= deadline || self.is_retired() {
            return Err(BindingError::Stale);
        }
        let guard = tokio::select! {
            biased;
            _ = self.cancelled() => return Err(BindingError::Stale),
            _ = tokio::time::sleep_until(deadline.into()) => return Err(BindingError::Stale),
            result = generation.call.isolate() => result?,
        };
        if Instant::now() >= deadline || self.is_retired() {
            return Err(BindingError::Stale);
        }
        Ok(guard)
    }

    async fn cancelled(&self) {
        if let Some(generation) = self.generation() {
            tokio::select! {
                _ = self.retired.cancelled() => {},
                _ = generation.retired.cancelled() => {},
            }
        } else {
            self.retired.cancelled().await;
        }
    }

    pub(crate) fn try_with_current(&self, effect: &mut dyn FnMut() -> bool) -> bool {
        let mut guarded = || {
            if self.is_retired() {
                return false;
            }
            match &self.source {
                PeerSource::Live { host, .. } if host.revalidate().is_err() => false,
                PeerSource::Live {
                    selected: Some(selected),
                    ..
                } => match &selected.authority {
                    SelectionAuthority::Catalog {
                        issuer,
                        session,
                        requester,
                        enrollment_target,
                    } => match enrollment_target {
                        Some(operation) => {
                            issuer.try_with_operator(session, requester, operation, effect)
                        }
                        None => issuer.try_with_management_session(session, effect),
                    },
                    // The private peer was just revalidated. Only management of the
                    // original key may use this path, even when a catalog returns.
                    #[cfg(target_os = "macos")]
                    SelectionAuthority::ExistingInstallation(_) => effect(),
                },
                _ => effect(),
            }
        };
        if let Some(generation) = self.generation() {
            generation.call.try_claim_native(&mut guarded)
        } else {
            guarded()
        }
    }
}

/// The private peer and capability pin remain with the pending proof until commit.
struct VerifiedPeer {
    link: EnrollmentLink,
    device: EnrollmentDevice,
    public_key: [u8; 65],
    operator: String,
    os_account: String,
    session: String,
    connection: String,
    generation: u64,
}

impl VerifiedPeer {
    fn installation(&self) -> [u8; 32] {
        digest::digest(&digest::SHA256, &self.public_key)
            .as_ref()
            .try_into()
            .expect("SHA-256 length")
    }
}

pub(crate) struct VerifiedEnrollmentData(BindingKey, String, String, EnrollmentValidity);

impl VerifiedEnrollmentData {
    pub(crate) fn into_parts(self) -> (BindingKey, String, String, EnrollmentValidity) {
        (self.0, self.1, self.2, self.3)
    }
}

/// Admit the paired credential received on this exact private Core-to-host endpoint.
/// The transport must hand Core its own verified peer and credential from that
/// endpoint. A Gateway connection ID or a claimed account cannot enter this path.
fn admit_verified_enrollment(
    store: Arc<SecurityStore>,
    host: Arc<VerifiedLocalPeer>,
    generation: EnrollmentGeneration,
    credential: &str,
) -> Result<LocalEnrollmentSession, BindingError> {
    let retired = host
        .enrollment_lifetime()
        .map_err(|_| BindingError::Unauthorized)?;
    let link = EnrollmentLink {
        source: PeerSource::Live {
            host,
            generation,
            selected: None,
        },
        retired,
    };
    let (device, operator) = store.authenticate_enrollment_device(credential)?;
    if !link.try_with_current(&mut || true) {
        return Err(BindingError::Stale);
    }
    Ok(LocalEnrollmentSession {
        store,
        link,
        device,
        operator,
    })
}

/// Single-use, process-local admission. Only its authenticated peer can sign
/// the ensuing challenge, which includes the operator and exact link identity.
struct LocalEnrollmentSession {
    store: Arc<SecurityStore>,
    link: EnrollmentLink,
    device: EnrollmentDevice,
    operator: String,
}

impl LocalEnrollmentSession {
    fn begin(
        self,
        public_key: [u8; 65],
        intent: NativeEnrollmentIntent,
        started: Instant,
    ) -> Result<LocalEnrollment, BindingError> {
        if self.operator != intent.operator() {
            return Err(BindingError::Unauthorized);
        }
        let (operation, requester, purpose) = intent.clone().into_scope();
        let purpose = match purpose {
            EnrollmentPurpose::Install => Purpose::Install,
            EnrollmentPurpose::SshConnect { host, account } => {
                Purpose::SshConnect { host, account }
            }
            EnrollmentPurpose::Unlock { purpose } => Purpose::Unlock(purpose),
            EnrollmentPurpose::Login {
                host,
                account,
                scopes,
            } => Purpose::Login {
                host,
                account,
                scopes,
            },
        };
        let (host, generation) = match &self.link.source {
            PeerSource::Live {
                host,
                generation,
                selected: Some(_),
            } => (host, generation),
            PeerSource::Live { selected: None, .. } => return Err(BindingError::Unauthorized),
            #[cfg(test)]
            PeerSource::Fixture(_) => return Err(BindingError::Unauthorized),
        };
        #[cfg(target_os = "macos")]
        if let PeerSource::Live {
            selected: Some(selected),
            ..
        } = &self.link.source
        {
            if let SelectionAuthority::ExistingInstallation(expected) = &selected.authority {
                if operation == BindingAction::Enroll
                    || digest::digest(&digest::SHA256, &public_key).as_ref() != expected
                {
                    return Err(BindingError::Unauthorized);
                }
            }
        }
        let exact_generation = generation.call.generation();
        let peer = VerifiedPeer {
            public_key,
            operator: self.operator,
            os_account: host.account().to_owned(),
            session: host.session().to_owned(),
            connection: host.connection().to_owned(),
            generation: exact_generation,
            device: self.device,
            link: self.link,
        };
        let key = BindingKey {
            installation: peer.installation(),
            requester,
            purpose,
        };
        let pending = PendingEnrollment::issue_action(&self.store, key, peer, operation, started)?;
        if !intent.matches(pending.challenge(), exact_generation) {
            return Err(BindingError::Unauthorized);
        }
        Ok(LocalEnrollment {
            store: self.store,
            pending,
        })
    }
}

/// The pending request is owned by the local call. A failed verification consumes it too.
struct PendingEnrollment {
    peer: VerifiedPeer,
    challenge: EnrollmentChallenge,
    issued: Instant,
    epoch: [u8; 32],
}

fn within_window(start: Instant, now: Instant) -> bool {
    now.checked_duration_since(start)
        .is_some_and(|age| age < ENROLLMENT_TIMEOUT)
}

impl PendingEnrollment {
    #[cfg(test)]
    fn issue(
        store: &SecurityStore,
        key: BindingKey,
        peer: VerifiedPeer,
        now: Instant,
    ) -> Result<Self, BindingError> {
        Self::issue_action(store, key, peer, BindingAction::Enroll, now)
    }

    fn issue_action(
        store: &SecurityStore,
        mut key: BindingKey,
        peer: VerifiedPeer,
        operation: BindingAction,
        now: Instant,
    ) -> Result<Self, BindingError> {
        if !within_window(now, Instant::now()) {
            return Err(BindingError::Stale);
        }
        if key.installation != peer.installation() || !peer.link.try_with_current(&mut || true) {
            return Err(BindingError::Unauthorized);
        }
        if let Purpose::Login {
            account, scopes, ..
        } = &mut key.purpose
        {
            account.make_ascii_lowercase();
            scopes.sort_unstable();
            scopes.dedup();
        }
        let epoch = store.begin_enrollment(
            &key,
            &peer.operator,
            &peer.device,
            operation,
            &peer.os_account,
        )?;
        if !peer.link.try_with_current(&mut || true) || !within_window(now, Instant::now()) {
            return Err(BindingError::Stale);
        }
        let purpose = match key.purpose {
            Purpose::Install => EnrollmentPurpose::Install,
            Purpose::SshConnect { host, account } => {
                EnrollmentPurpose::SshConnect { host, account }
            }
            Purpose::Unlock(purpose) => EnrollmentPurpose::Unlock { purpose },
            Purpose::Login {
                host,
                account,
                scopes,
            } => EnrollmentPurpose::Login {
                host,
                account,
                scopes,
            },
        };
        let challenge = EnrollmentChallenge {
            operation,
            nonce: generate_secret(),
            installation: key.installation,
            generation: peer.generation,
            operator: peer.operator.clone(),
            requester: key.requester,
            os_account: peer.os_account.clone(),
            session: peer.session.clone(),
            connection: peer.connection.clone(),
            purpose,
        };
        challenge
            .signing_bytes()
            .ok_or(BindingError::Unauthorized)?;
        Ok(Self {
            peer,
            challenge,
            issued: now,
            epoch,
        })
    }

    pub(super) fn challenge(&self) -> &EnrollmentChallenge {
        &self.challenge
    }

    pub(super) fn consume(
        self,
        proof: HostProof,
        now: Instant,
    ) -> Result<VerifiedEnrollment, BindingError> {
        if !within_window(self.issued, now) || self.peer.link.is_retired() {
            return Err(BindingError::Stale);
        }
        let challenge = self.challenge;
        match &self.peer.link.source {
            PeerSource::Live { host, .. } => host
                .verify_host_proof(&challenge, self.peer.public_key, &proof)
                .map_err(|_| BindingError::Unauthorized)?,
            #[cfg(test)]
            PeerSource::Fixture(_) => {
                let message = challenge
                    .signing_bytes()
                    .ok_or(BindingError::Unauthorized)?;
                signature::UnparsedPublicKey::new(
                    &signature::ECDSA_P256_SHA256_ASN1,
                    self.peer.public_key,
                )
                .verify(&message, &proof.signature)
                .map_err(|_| BindingError::Unauthorized)?;
            }
        }
        let purpose = match challenge.purpose {
            EnrollmentPurpose::Install => Purpose::Install,
            EnrollmentPurpose::SshConnect { host, account } => {
                Purpose::SshConnect { host, account }
            }
            EnrollmentPurpose::Unlock { purpose } => Purpose::Unlock(purpose),
            EnrollmentPurpose::Login {
                host,
                account,
                scopes,
            } => Purpose::Login {
                host,
                account,
                scopes,
            },
        };
        let key = BindingKey {
            installation: challenge.installation,
            requester: challenge.requester,
            purpose,
        };
        Ok(VerifiedEnrollment::from_verified(VerifiedEnrollmentData(
            key,
            challenge.operator,
            challenge.os_account,
            EnrollmentValidity {
                operation: challenge.operation,
                device: self.peer.device,
                epoch: self.epoch,
                deadline: self.issued + ENROLLMENT_TIMEOUT,
                link: self.peer.link,
            },
        )))
    }
}

struct LocalEnrollment {
    store: Arc<SecurityStore>,
    pending: PendingEnrollment,
}

impl LocalEnrollment {
    fn challenge(&self) -> &EnrollmentChallenge {
        self.pending.challenge()
    }

    #[cfg(test)]
    async fn finish_waiting(
        self,
        reply: impl Future<Output = Result<HostProof, BindingError>>,
    ) -> Result<Binding, BindingError> {
        let deadline = self.pending.issued + ENROLLMENT_TIMEOUT;
        let proof = tokio::select! {
            biased;
            _ = self.pending.peer.link.cancelled() => return Err(BindingError::Stale),
            _ = tokio::time::sleep_until(deadline.into()) => return Err(BindingError::Stale),
            reply = reply => reply?,
        };
        self.finish(|_| Ok(proof))
    }

    fn finish(
        self,
        receive: impl FnOnce(&EnrollmentLink) -> Result<HostProof, BindingError>,
    ) -> Result<Binding, BindingError> {
        let proof = receive(&self.pending.peer.link)?;
        let operation = self.pending.challenge.operation;
        let proof = self.pending.consume(proof, Instant::now())?;
        match operation {
            BindingAction::Enroll => self.store.enroll_operator(proof),
            BindingAction::Inspect | BindingAction::Revoke { .. } => {
                self.store.manage_operator(proof)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::computer_use::{
        ComputerUseAdmission, ComputerUseError, ComputerUseResidual, ComputerUseRuntime,
    };
    use crate::gateway::desktop_capability::provider::{ComputerUseDriver, ComputerUseIntent};
    use ring::{
        rand::SystemRandom,
        signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING},
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    fn fixture(now: Instant) -> (PendingEnrollment, HostProof) {
        let store = SecurityStore::in_memory().unwrap();
        use crate::gateway::security::store::UserRole;
        store
            .create_user("alice", "Alice", UserRole::Admin)
            .unwrap();
        store.create_user("bob", "Bob", UserRole::Member).unwrap();
        fixture_for(&store, now)
    }

    fn fixture_for(store: &SecurityStore, now: Instant) -> (PendingEnrollment, HostProof) {
        let rng = SystemRandom::new();
        let algorithm = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let key = EcdsaKeyPair::generate_pkcs8(algorithm, &rng).unwrap();
        let signer = EcdsaKeyPair::from_pkcs8(algorithm, key.as_ref(), &rng).unwrap();
        signed_action(store, now, &signer, BindingAction::Enroll).unwrap()
    }

    fn signed_action(
        store: &SecurityStore,
        now: Instant,
        signer: &EcdsaKeyPair,
        operation: BindingAction,
    ) -> Result<(PendingEnrollment, HostProof), BindingError> {
        let rng = SystemRandom::new();
        let peer = VerifiedPeer {
            link: EnrollmentLink::fixture(),
            device: EnrollmentDevice::Fixture(None),
            public_key: signer.public_key().as_ref().try_into().unwrap(),
            operator: "alice".into(),
            os_account: "uid-1".into(),
            session: "local-1".into(),
            connection: "conn-1".into(),
            generation: 2,
        };
        let key = BindingKey {
            installation: peer.installation(),
            requester: "bob".into(),
            purpose: Purpose::Install,
        };
        let pending = PendingEnrollment::issue_action(store, key, peer, operation, now)?;
        let signature = signer
            .sign(&rng, &pending.challenge().signing_bytes().unwrap())
            .unwrap();
        Ok((
            pending,
            HostProof {
                signature: signature.as_ref().to_owned(),
            },
        ))
    }

    #[test]
    fn shell_operator_shutdown_and_binding_commit_share_one_boundary() {
        let lifetime = EnrollmentLifetime::default();
        let child = lifetime.child_token();
        lifetime
            .commit(|| {
                assert!(lifetime.commit.try_lock().is_err());
                assert!(!child.is_cancelled());
                Ok(())
            })
            .unwrap();
        lifetime.retire();
        assert!(child.is_cancelled());
        assert!(matches!(
            lifetime.commit::<()>(|| panic!("retired write")),
            Err(BindingError::Stale)
        ));
    }

    #[test]
    fn shell_operator_never_issues_a_challenge_after_the_launch_deadline() {
        let pending = fixture(Instant::now()).0;
        let store = SecurityStore::in_memory().unwrap();
        use crate::gateway::security::store::UserRole;
        store
            .create_user("alice", "Alice", UserRole::Admin)
            .unwrap();
        store.create_user("bob", "Bob", UserRole::Member).unwrap();
        let key = BindingKey {
            installation: pending.peer.installation(),
            requester: "bob".into(),
            purpose: Purpose::Install,
        };
        assert!(matches!(
            PendingEnrollment::issue(
                &store,
                key,
                pending.peer,
                Instant::now() - ENROLLMENT_TIMEOUT
            ),
            Err(BindingError::Stale)
        ));
    }

    #[test]
    fn shell_operator_does_not_prompt_for_ineligible_or_occupied_scope() {
        use crate::gateway::security::store::UserRole;
        let now = Instant::now();
        let store = SecurityStore::in_memory().unwrap();
        let issue = |peer: VerifiedPeer| {
            let key = BindingKey {
                installation: peer.installation(),
                requester: "bob".into(),
                purpose: Purpose::Install,
            };
            PendingEnrollment::issue(&store, key, peer, now)
        };
        assert!(matches!(
            issue(fixture(now).0.peer),
            Err(BindingError::Unauthorized)
        ));
        store
            .create_user("alice", "Alice", UserRole::Admin)
            .unwrap();
        assert!(matches!(
            issue(fixture(now).0.peer),
            Err(BindingError::Unauthorized)
        ));
        store.create_user("bob", "Bob", UserRole::Member).unwrap();
        let (pending, proof) = fixture_for(&store, now);
        let mut peer = fixture(now).0.peer;
        peer.public_key = pending.peer.public_key;
        let binding = store
            .enroll_operator(pending.consume(proof, now).unwrap())
            .unwrap();
        assert!(matches!(issue(peer), Err(BindingError::Occupied)));
        let mut member = fixture(now).0.peer;
        member.operator = "bob".into();
        assert!(matches!(issue(member), Err(BindingError::Unauthorized)));
        store
            .revoke_operator(&binding.key, binding.generation, "alice")
            .unwrap();
        assert!(issue(fixture(now).0.peer).is_ok());
    }

    #[test]
    fn shell_operator_enrollment_proof_cannot_revoke_an_existing_binding() {
        let store = SecurityStore::in_memory().unwrap();
        use crate::gateway::security::store::UserRole;
        store
            .create_user("alice", "Alice", UserRole::Admin)
            .unwrap();
        store.create_user("bob", "Bob", UserRole::Member).unwrap();
        let now = Instant::now();
        let (pending, signature) = fixture_for(&store, now);
        let verified = pending.consume(signature, now).unwrap();
        let grant = store.enroll_operator(verified).unwrap();
        let (unrelated, proof) = fixture_for(&store, now);
        let unrelated = unrelated.consume(proof, now).unwrap();
        assert_eq!(
            store.manage_operator(unrelated),
            Err(BindingError::Unauthorized)
        );
        store
            .revoke_operator(&grant.key, grant.generation, "alice")
            .unwrap();
    }

    #[test]
    fn shell_operator_signed_inspect_and_revoke_are_bound_to_action_and_generation() {
        use crate::gateway::security::store::UserRole;
        let store = SecurityStore::in_memory().unwrap();
        store
            .create_user("alice", "Alice", UserRole::Admin)
            .unwrap();
        store.create_user("bob", "Bob", UserRole::Member).unwrap();
        let now = Instant::now();
        let rng = SystemRandom::new();
        let algorithm = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let key = EcdsaKeyPair::generate_pkcs8(algorithm, &rng).unwrap();
        let signer = EcdsaKeyPair::from_pkcs8(algorithm, key.as_ref(), &rng).unwrap();
        let issue = |op| signed_action(&store, now, &signer, op);
        let verify = |op| {
            let (p, s) = issue(op).unwrap();
            p.consume(s, now).unwrap()
        };
        let grant = store
            .enroll_operator(verify(BindingAction::Enroll))
            .unwrap();
        let revoke = BindingAction::Revoke {
            binding_generation: grant.generation.try_into().unwrap(),
        };
        let inspect = BindingAction::Inspect;
        assert_eq!(store.manage_operator(verify(inspect)).unwrap(), grant);
        let (mut changed, proof) = issue(inspect).unwrap();
        changed.challenge.operation = revoke;
        assert!(matches!(
            changed.consume(proof, now),
            Err(BindingError::Unauthorized)
        ));
        assert_eq!(
            store.enroll_operator(verify(revoke)),
            Err(BindingError::Unauthorized)
        );
        let outstanding = verify(revoke);
        assert_eq!(store.manage_operator(verify(revoke)).unwrap(), grant);
        assert!(matches!(issue(inspect), Err(BindingError::Stale)));
        let next = store
            .enroll_operator(verify(BindingAction::Enroll))
            .unwrap();
        assert_ne!(next.generation, grant.generation);
        assert_eq!(store.check_shell_binding(&grant), Err(BindingError::Stale));
        assert!(store.check_shell_binding(&next).is_ok());
        assert!(matches!(issue(revoke), Err(BindingError::Stale)));
        assert_eq!(store.manage_operator(outstanding), Err(BindingError::Stale));
        assert_eq!(store.manage_operator(verify(inspect)).unwrap(), next);
    }

    #[test]
    fn shell_operator_signed_challenge_commits_only_to_its_live_store() {
        use crate::gateway::security::store::UserRole;
        let now = Instant::now();
        let store = SecurityStore::in_memory().unwrap();
        let other = SecurityStore::in_memory().unwrap();
        for db in [&store, &other] {
            db.create_user("alice", "Alice", UserRole::Admin).unwrap();
            db.create_user("bob", "Bob", UserRole::Member).unwrap();
        }
        let grant = || {
            let (pending, proof) = fixture_for(&store, now);
            let installation = pending.challenge().installation;
            (installation, pending.consume(proof, now).unwrap())
        };
        let (_, misplaced) = grant();
        assert!(matches!(
            other.enroll_operator(misplaced),
            Err(BindingError::Stale)
        ));
        let (_, delayed) = grant();
        let (installation, current) = grant();
        let binding = store.enroll_operator(current).unwrap();
        assert_eq!(binding.key.installation, installation);
        assert_eq!(binding.key.purpose, Purpose::Install);
        assert_eq!(binding.key.requester, "bob");
        assert_eq!(binding.operator_id, "alice");
        assert_eq!(binding.os_account_incarnation, "uid-1");
        store
            .revoke_operator(&binding.key, binding.generation, "alice")
            .unwrap();
        assert!(matches!(
            store.enroll_operator(delayed),
            Err(BindingError::Stale)
        ));
    }

    #[test]
    fn shell_policy_host_retirement_rejects_remote_replay_and_expiry() {
        use crate::gateway::security::store::UserRole;
        let store = SecurityStore::in_memory().unwrap();
        store
            .create_user("alice", "Alice", UserRole::Admin)
            .unwrap();
        store.create_user("bob", "Bob", UserRole::Member).unwrap();
        let now = Instant::now();
        let rejected = |pending: PendingEnrollment, proof: HostProof, at| {
            usize::from(
                pending
                    .consume(proof, at)
                    .and_then(|v| store.enroll_operator(v))
                    .is_ok(),
            )
        };
        let (mut remote, proof) = fixture_for(&store, now);
        remote.challenge.connection = "panel-connection".into();
        let remote_enrollments = rejected(remote, proof, now);
        assert_eq!(remote_enrollments, 0);
        let (stale, proof) = fixture_for(&store, now);
        let (other, _) = fixture_for(&store, now);
        let replay = HostProof {
            signature: proof.signature.clone(),
        };
        let (late, late_proof) = fixture_for(&store, now);
        stale.peer.link.retired.cancel();
        let released = rejected(stale, proof, now)
            + rejected(other, replay, now)
            + rejected(late, late_proof, now + ENROLLMENT_TIMEOUT);
        assert_eq!(released, 0);
    }

    #[test]
    fn shell_operator_challenge_accepts_once_before_deadline() {
        let now = Instant::now();
        let (pending, proof) = fixture(now);
        let slot = std::sync::Mutex::new(Some(pending));
        let claim = || {
            slot.lock().unwrap().take().is_some_and(|p| {
                p.consume(
                    HostProof {
                        signature: proof.signature.clone(),
                    },
                    now + Duration::from_secs(59),
                )
                .is_ok()
            })
        };
        std::thread::scope(|scope| {
            let first = scope.spawn(claim);
            let second = scope.spawn(claim);
            assert_ne!(first.join().unwrap(), second.join().unwrap());
        });
        let (late, proof) = fixture(now);
        assert!(late.consume(proof, now + Duration::from_secs(60)).is_err());
    }

    #[tokio::test]
    async fn local_enrollment_never_holds_store_locks_while_waiting_for_host() {
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        use crate::gateway::security::store::UserRole;
        store
            .create_user("alice", "Alice", UserRole::Admin)
            .unwrap();
        store.create_user("bob", "Bob", UserRole::Member).unwrap();
        let (pending, proof) = fixture_for(&store, Instant::now());
        let enrollment = LocalEnrollment {
            store: Arc::clone(&store),
            pending,
        };
        let (waiting, started) = tokio::sync::oneshot::channel();
        let (release, response) = tokio::sync::oneshot::channel();
        let finish = tokio::spawn(enrollment.finish_waiting(async {
            waiting.send(()).unwrap();
            response.await.map_err(|_| BindingError::Stale)
        }));
        started.await.unwrap();
        assert!(store.conn.try_lock().is_ok());
        store
            .update_user("alice", None, Some(UserRole::Member), None)
            .unwrap();
        store
            .update_user("alice", None, Some(UserRole::Admin), None)
            .unwrap();
        release.send(proof).ok().unwrap();
        assert_eq!(finish.await.unwrap(), Err(BindingError::Stale));
    }

    #[tokio::test]
    async fn local_enrollment_provider_retirement_stops_wait_and_rolls_back_verified_proof() {
        use crate::gateway::security::store::UserRole;

        let driver = Arc::new(NativeDriver::default());
        let provider = Arc::new(ComputerUseProvider::new(
            driver.clone(),
            ComputerUseIntent::default(),
        ));
        assert!(matches!(
            EnrollmentGeneration::acquire(&provider),
            Err(BindingError::Stale)
        ));
        let first = provider
            .clone()
            .acquire(
                CancellationToken::new(),
                tokio::time::Instant::now() + Duration::from_secs(2),
            )
            .await
            .unwrap();
        let generation = first.generation();
        drop(first);
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        store
            .create_user("alice", "Alice", UserRole::Admin)
            .unwrap();
        store.create_user("bob", "Bob", UserRole::Member).unwrap();
        let with_generation = || EnrollmentLink {
            source: PeerSource::Fixture(Some(EnrollmentGeneration::acquire(&provider).unwrap())),
            retired: CancellationToken::new(),
        };
        let (mut pending, proof) = fixture_for(&store, Instant::now());
        pending.peer.link = with_generation();
        let verified = pending.consume(proof, Instant::now()).unwrap();
        driver.native_unavailable.store(true, Ordering::SeqCst);
        assert_eq!(store.enroll_operator(verified), Err(BindingError::Stale));
        driver.native_unavailable.store(false, Ordering::SeqCst);

        let (mut pending, proof) = fixture_for(&store, Instant::now());
        pending.peer.link = with_generation();
        let verified = pending.consume(proof, Instant::now()).unwrap();
        let (mut pending, _) = fixture_for(&store, Instant::now());
        pending.peer.link = with_generation();
        let enrollment = LocalEnrollment {
            store: Arc::clone(&store),
            pending,
        };
        let (waiting, started) = tokio::sync::oneshot::channel();
        let finish = tokio::spawn(enrollment.finish_waiting(async {
            waiting.send(()).unwrap();
            std::future::pending().await
        }));
        started.await.unwrap();
        let replacement = provider.clone();
        let replace = tokio::spawn(async move {
            replacement
                .reconcile(ComputerUseIntent {
                    enabled: true,
                    revision: Some("replacement".into()),
                })
                .await
                .unwrap();
        });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), finish)
                .await
                .unwrap()
                .unwrap(),
            Err(BindingError::Stale)
        );
        assert_eq!(store.enroll_operator(verified), Err(BindingError::Stale));
        let binding_count: u64 = store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM shell_operator_bindings", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(binding_count, 0);
        tokio::time::timeout(Duration::from_secs(2), replace)
            .await
            .unwrap()
            .unwrap();
        let replacement = EnrollmentGeneration::acquire(&provider).unwrap();
        assert_ne!(replacement.call.generation(), generation);
    }

    #[tokio::test]
    async fn local_enrollment_drains_automation_and_cancels_before_key_access() {
        let driver = Arc::new(NativeDriver::default());
        let provider = Arc::new(ComputerUseProvider::new(
            driver.clone(),
            ComputerUseIntent::default(),
        ));
        let deadline = Instant::now() + Duration::from_secs(2);
        let first = provider
            .clone()
            .acquire(CancellationToken::new(), deadline.into())
            .await
            .unwrap();
        drop(first);
        let link = EnrollmentLink {
            source: PeerSource::Fixture(Some(EnrollmentGeneration::acquire(&provider).unwrap())),
            retired: CancellationToken::new(),
        };
        let automation = driver.automation.read().await;
        let pending = link.isolate(deadline);
        tokio::pin!(pending);
        tokio::select! { biased; _ = &mut pending => panic!("did not drain"), _ = tokio::task::yield_now() => {} }
        link.retired.cancel();
        assert!(matches!(pending.await, Err(BindingError::Stale)));
        drop(automation);
        let link = EnrollmentLink {
            source: PeerSource::Fixture(Some(EnrollmentGeneration::acquire(&provider).unwrap())),
            retired: CancellationToken::new(),
        };
        assert!(matches!(
            link.isolate(Instant::now()).await,
            Err(BindingError::Stale)
        ));
        let held = link.isolate(deadline).await.unwrap();
        assert!(driver.automation.try_read().is_err());
        drop(held);
        assert!(driver.automation.try_read().is_ok());
    }

    #[derive(Clone, Default)]
    struct NativeDriver {
        automation: Arc<tokio::sync::RwLock<()>>,
        native_unavailable: Arc<AtomicBool>,
    }

    #[async_trait::async_trait]
    impl ComputerUseDriver for NativeDriver {
        async fn start(
            &self,
            _generation: u64,
            _revision: Option<&str>,
            _stop: CancellationToken,
        ) -> Result<Arc<dyn ComputerUseRuntime>, ComputerUseError> {
            Ok(Arc::new(self.clone()))
        }
    }

    #[async_trait::async_trait]
    impl ComputerUseRuntime for NativeDriver {
        fn revision(&self) -> &str {
            "fixture"
        }

        async fn isolate_shell_consent(
            &self,
        ) -> Result<aleph_desktop::platform::ShellConsentIsolation, ComputerUseError> {
            Ok(Arc::new(self.automation.clone().write_owned().await))
        }

        fn is_native_serving(&self) -> bool {
            !self.native_unavailable.load(Ordering::SeqCst)
        }

        async fn retire(&self, _deadline: tokio::time::Instant) -> Result<(), ComputerUseResidual> {
            Ok(())
        }
    }

    #[test]
    fn shell_operator_challenge_drops_retired_replayed_and_substituted_responses() {
        let now = Instant::now();
        let (pending, proof) = fixture(now);
        pending.peer.link.retired.cancel();
        assert!(pending.consume(proof, now).is_err());
        let (_, proof) = fixture(now);
        let (pending, _) = fixture(now);
        assert!(pending.consume(proof, now).is_err());
        let (mut pending, proof) = fixture(now);
        pending.challenge.purpose = EnrollmentPurpose::Unlock {
            purpose: "secret".into(),
        };
        assert!(pending.consume(proof, now).is_err());
    }
}
