//! Core-side admission for local operator enrollment.

use crate::gateway::security::store::{Binding, EnrollmentDevice};
use crate::gateway::security::{
    crypto::generate_secret,
    store::{
        BindingError, BindingKey, EnrollmentValidity, Purpose, SecurityStore, VerifiedEnrollment,
    },
};
use aleph_desktop::shell_auth::enrollment::{EnrollmentChallenge, EnrollmentPurpose, HostProof};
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
        let pending = Self::issue(&principal.store, key, peer, Instant::now())?;
        Ok(LocalEnrollment {
            store: principal.store,
            pending,
        })
    }

    fn issue(
        store: &SecurityStore,
        mut key: BindingKey,
        peer: VerifiedPeer,
        now: Instant,
    ) -> Result<Self, BindingError> {
        if key.installation != peer.installation() || peer.retired.is_cancelled() {
            return Err(BindingError::Unauthorized);
        }
        if let Purpose::Login { account, .. } = &mut key.purpose {
            account.make_ascii_lowercase();
        }
        let epoch = store.begin_enrollment(&key, &peer.operator, &peer.device)?;
        let purpose = match key.purpose {
            Purpose::Install => EnrollmentPurpose::Install,
            Purpose::Unlock(purpose) => EnrollmentPurpose::Unlock { purpose },
            Purpose::Login {
                host,
                account,
                mut scopes,
            } => {
                scopes.sort_unstable();
                scopes.dedup();
                EnrollmentPurpose::Login {
                    host,
                    account,
                    scopes,
                }
            }
        };
        let challenge = EnrollmentChallenge {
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
        let proof = self.pending.consume(proof, Instant::now())?;
        self.store.enroll_operator(proof)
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
        let pending = PendingEnrollment::issue(store, key, peer, now).unwrap();
        let signature = signer
            .sign(&rng, &pending.challenge().signing_bytes().unwrap())
            .unwrap();
        (
            pending,
            HostProof {
                signature: signature.as_ref().to_owned(),
            },
        )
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
