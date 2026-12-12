//! Core-side admission for local operator enrollment.

use crate::gateway::security::{
    crypto::generate_secret,
    store::{
        BindingError, BindingKey, EnrollmentValidity, Purpose, SecurityStore, VerifiedEnrollment,
    },
};
use aleph_desktop::shell_auth::enrollment::{EnrollmentChallenge, EnrollmentPurpose, HostProof};
use ring::{digest, signature};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// No deserializer. The authenticated desktop transport owns the session lifetime.
pub(super) struct VerifiedPeer {
    public_key: [u8; 65],
    operator: String,
    os_account: String,
    session: String,
    connection: String,
    generation: u64,
    retired: CancellationToken,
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
    pub(super) fn issue(
        store: &SecurityStore,
        key: BindingKey,
        peer: VerifiedPeer,
        now: Instant,
    ) -> Result<Self, BindingError> {
        if key.installation != peer.installation() || peer.retired.is_cancelled() {
            return Err(BindingError::Unauthorized);
        }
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
                    account: account.to_ascii_lowercase(),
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
            epoch: store.enrollment_epoch()?,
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
        let message = challenge
            .signing_bytes()
            .ok_or(BindingError::Unauthorized)?;
        signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, self.peer.public_key)
            .verify(&message, &proof.signature)
            .map_err(|_| BindingError::Unauthorized)?;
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
                epoch: self.epoch,
                deadline: self.issued + Duration::from_secs(60),
                retired: self.peer.retired,
            },
        )))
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
        let rng = SystemRandom::new();
        let algorithm = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let key = EcdsaKeyPair::generate_pkcs8(algorithm, &rng).unwrap();
        let signer = EcdsaKeyPair::from_pkcs8(algorithm, key.as_ref(), &rng).unwrap();
        let peer = VerifiedPeer {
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
        let pending =
            PendingEnrollment::issue(&SecurityStore::in_memory().unwrap(), key, peer, now).unwrap();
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
