//! Core-side admission for local operator enrollment.

use crate::gateway::security::store::{Binding, EnrollmentDevice};
use crate::gateway::security::{
    crypto::generate_secret,
    store::{
        BindingError, BindingKey, EnrollmentValidity, Purpose, SecurityStore, VerifiedEnrollment,
    },
};
use aleph_desktop::shell_auth::enrollment::{
    BindingAction, EnrollmentChallenge, EnrollmentPurpose, HostProof,
};
use aleph_desktop::shell_auth::identity::VerifiedLocalPeer;
use ring::digest;
#[cfg(test)]
use ring::signature;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// No deserializer. The authenticated desktop transport owns the session lifetime.
struct VerifiedPeer {
    source: PeerSource,
    device: EnrollmentDevice,
    public_key: [u8; 65],
    operator: String,
    os_account: String,
    session: String,
    connection: String,
    generation: u64,
    retired: CancellationToken,
}

enum PeerSource {
    Live(Arc<VerifiedLocalPeer>),
    #[cfg(test)]
    Fixture,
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

/// The pending request is owned by the local call. A failed verification consumes it too.
pub(super) struct PendingEnrollment {
    peer: VerifiedPeer,
    challenge: EnrollmentChallenge,
    issued: Instant,
    epoch: [u8; 32],
}

impl PendingEnrollment {
    /// Only the private desktop transport can supply both halves of this operation.
    /// The paired principal must have authenticated on this exact OS-verified link.
    pub(crate) fn begin_local(
        principal: super::super::PairedDesktopPrincipal,
        host: Arc<VerifiedLocalPeer>,
        public_key: [u8; 65],
        generation: u64,
        requester: String,
        purpose: Purpose,
        operation: BindingAction,
    ) -> Result<LocalEnrollment, BindingError> {
        if principal.connection_id != host.connection() {
            return Err(BindingError::Unauthorized);
        }
        let retired = host
            .enrollment_lifetime()
            .map_err(|_| BindingError::Unauthorized)?;
        let peer = VerifiedPeer {
            public_key,
            operator: principal.user_id,
            os_account: host.account().to_owned(),
            session: host.session().to_owned(),
            connection: principal.connection_id,
            generation,
            retired,
            device: EnrollmentDevice::Paired {
                token: principal.token_id,
                device: principal.device_id,
            },
            source: PeerSource::Live(host),
        };
        let key = BindingKey {
            installation: peer.installation(),
            requester,
            purpose,
        };
        let pending = Self::issue_action(&principal.store, key, peer, operation, Instant::now())?;
        Ok(LocalEnrollment {
            store: principal.store,
            pending,
        })
    }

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
        if key.installation != peer.installation() || peer.retired.is_cancelled() {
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
        let purpose = match key.purpose {
            Purpose::Install => EnrollmentPurpose::Install,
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
        if !now
            .checked_duration_since(self.issued)
            .is_some_and(|age| age < Duration::from_secs(60))
            || self.peer.retired.is_cancelled()
        {
            return Err(BindingError::Stale);
        }
        let challenge = self.challenge;
        match &self.peer.source {
            PeerSource::Live(host) => host
                .verify_host_proof(&challenge, self.peer.public_key, &proof)
                .map_err(|_| BindingError::Unauthorized)?,
            #[cfg(test)]
            PeerSource::Fixture => {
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
                deadline: self.issued + Duration::from_secs(60),
                retired: self.peer.retired,
            },
        )))
    }
}

pub(crate) struct LocalEnrollment {
    store: Arc<SecurityStore>,
    pending: PendingEnrollment,
}

impl LocalEnrollment {
    pub(crate) fn challenge(&self) -> &EnrollmentChallenge {
        self.pending.challenge()
    }

    pub(crate) fn finish(self, proof: HostProof) -> Result<Binding, BindingError> {
        let operation = self.pending.challenge.operation;
        let proof = self.pending.consume(proof, Instant::now())?;
        let binding = match operation {
            BindingAction::Enroll => self.store.enroll_operator(proof)?,
            BindingAction::Inspect | BindingAction::Revoke { .. } => {
                self.store.manage_operator(proof)?
            }
        };
        Ok(binding)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING},
    };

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
            source: PeerSource::Fixture,
            device: EnrollmentDevice::Fixture,
            public_key: signer.public_key().as_ref().try_into().unwrap(),
            operator: "alice".into(),
            os_account: "uid-1".into(),
            session: "local-1".into(),
            connection: "conn-1".into(),
            generation: 2,
            retired: CancellationToken::new(),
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

    #[test]
    fn shell_operator_challenge_drops_retired_replayed_and_substituted_responses() {
        let now = Instant::now();
        let (pending, proof) = fixture(now);
        pending.peer.retired.cancel();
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
