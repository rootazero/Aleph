use super::{EnrollmentChallenge, HostProof, NativeEnrollmentIntent, ENROLLMENT_TIMEOUT};
use crate::shell_auth::identity::{IdentityError, PeerRole, VerifiedLocalPeer, VerifiedRelease};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
use unix as transport;
#[cfg(windows)]
use windows as transport;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
pub use transport::EnrollmentEndpoint;

const IO_INTERVAL: Duration = Duration::from_millis(50);
const MAX_JSON: usize = 8192;
pub const MAX_CREDENTIAL: usize = 256;
const COMMITTED: u8 = 1;
const DEVICE_ADMITTED: u8 = 2;
const WIRE_VERSION: u8 = 2;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollmentOffer {
    version: u8,
    connection: String,
    generation: NonZeroU64,
}

impl EnrollmentOffer {
    pub fn new(peer: &VerifiedLocalPeer, generation: NonZeroU64) -> Self {
        Self {
            version: WIRE_VERSION,
            connection: peer.connection().to_owned(),
            generation,
        }
    }
}

/// Owns the dedicated stream and its matching kernel peer evidence for one exchange.
/// The trusted launcher must supply the same fresh Core nonce to both processes.
pub struct EnrollmentChannel {
    peer: Arc<VerifiedLocalPeer>,
    wire: Wire,
}

impl EnrollmentChannel {
    pub fn open_core(
        stream: EnrollmentEndpoint,
        release: Arc<VerifiedRelease>,
        nonce: [u8; 32],
        retired: CancellationToken,
        deadline: Instant,
    ) -> Result<Self, IdentityError> {
        Self::open(
            stream,
            release,
            nonce,
            retired,
            deadline,
            PeerRole::Core,
            PeerRole::Host,
        )
    }

    fn open(
        stream: EnrollmentEndpoint,
        release: Arc<VerifiedRelease>,
        nonce: [u8; 32],
        retired: CancellationToken,
        deadline: Instant,
        local: PeerRole,
        remote: PeerRole,
    ) -> Result<Self, IdentityError> {
        let wire = Wire {
            stream,
            retired,
            deadline,
        };
        wire.check(&|| false)?;
        let peer = Arc::new(VerifiedLocalPeer::verify(
            transport::identity_endpoint(&wire.stream)?,
            release,
            local,
            remote,
            nonce,
            wire.retired.clone(),
        )?);
        Ok(Self { peer, wire })
    }

    pub fn peer(&self) -> &Arc<VerifiedLocalPeer> {
        &self.peer
    }

    pub fn send_offer(
        &mut self,
        offer: &EnrollmentOffer,
        retired: &impl Fn() -> bool,
    ) -> Result<(), IdentityError> {
        self.wire.send_json(offer, retired)
    }

    pub fn receive_intent(
        &mut self,
        retired: &impl Fn() -> bool,
    ) -> Result<NativeEnrollmentIntent, IdentityError> {
        let intent: NativeEnrollmentIntent = self.wire.receive_json(retired)?;
        if !intent.is_valid() {
            return Err(IdentityError::InvalidProof);
        }
        Ok(intent)
    }

    pub fn admit_device(&self, retired: &impl Fn() -> bool) -> Result<(), IdentityError> {
        self.peer.revalidate()?;
        self.wire.send(&[DEVICE_ADMITTED], retired)
    }

    pub fn receive_key(&mut self, retired: &impl Fn() -> bool) -> Result<[u8; 65], IdentityError> {
        let mut public = [0; 65];
        if self.wire.receive(&mut public, retired)? != public.len() || public[0] != 4 {
            return Err(IdentityError::InvalidProof);
        }
        Ok(public)
    }

    /// Reads directly into the caller's zeroizing buffer, including on partial read failure.
    pub fn receive_credential<'a>(
        &mut self,
        buffer: &'a mut [u8; MAX_CREDENTIAL],
        retired: &impl Fn() -> bool,
    ) -> Result<&'a str, IdentityError> {
        self.peer.revalidate()?;
        let count = self.wire.receive(buffer, retired)?;
        std::str::from_utf8(&buffer[..count]).map_err(|_| IdentityError::InvalidProof)
    }

    pub fn send_challenge(
        &mut self,
        challenge: &EnrollmentChallenge,
        retired: &impl Fn() -> bool,
    ) -> Result<(), IdentityError> {
        self.wire.send_json(challenge, retired)
    }

    pub fn receive_proof(
        &mut self,
        retired: &impl Fn() -> bool,
    ) -> Result<HostProof, IdentityError> {
        let mut signature = [0; 72];
        let len = self.wire.receive(&mut signature, retired)?;
        if len < 8 {
            return Err(IdentityError::InvalidProof);
        }
        Ok(HostProof {
            signature: signature[..len].to_vec(),
        })
    }

    pub fn acknowledge_commit(&mut self, generation: NonZeroU64) -> Result<(), IdentityError> {
        let mut receipt = [COMMITTED; 9];
        receipt[1..].copy_from_slice(&generation.get().to_be_bytes());
        self.wire.send(&receipt, &|| false)
    }
}

/// Run on the signed host's native worker with intent captured locally and the existing
/// paired device credential borrowed from native storage. This takes the dedicated endpoint.
/// An error after sending proof leaves the outcome unknown if the commit receipt was lost.
pub fn serve_local_enrollment(
    stream: EnrollmentEndpoint,
    release: Arc<VerifiedRelease>,
    nonce: [u8; 32],
    retired: CancellationToken,
    expected_generation: NonZeroU64,
    intent: NativeEnrollmentIntent,
    credential: &str,
) -> Result<NonZeroU64, IdentityError> {
    HostEnrollment::open(
        stream,
        release,
        nonce,
        retired,
        Instant::now() + ENROLLMENT_TIMEOUT,
    )?
    .complete(expected_generation, intent, credential)
}

/// A private menu offer owns the same verified endpoint and deadline through selection.
pub struct HostEnrollment(EnrollmentChannel);

impl HostEnrollment {
    pub fn open(
        stream: EnrollmentEndpoint,
        release: Arc<VerifiedRelease>,
        nonce: [u8; 32],
        retired: CancellationToken,
        deadline: Instant,
    ) -> Result<Self, IdentityError> {
        EnrollmentChannel::open(
            stream,
            release,
            nonce,
            retired.child_token(),
            deadline.min(Instant::now() + ENROLLMENT_TIMEOUT),
            PeerRole::Host,
            PeerRole::Core,
        )
        .map(Self)
    }

    pub fn account(&self) -> &str {
        self.0.peer.account()
    }

    pub fn complete(
        self,
        expected_generation: NonZeroU64,
        intent: NativeEnrollmentIntent,
        credential: &str,
    ) -> Result<NonZeroU64, IdentityError> {
        let channel = self.0;
        channel.wire.check(&|| false)?;
        channel.peer.revalidate()?;
        if !intent.is_valid() || !(1..=MAX_CREDENTIAL).contains(&credential.len()) {
            return Err(IdentityError::InvalidProof);
        }
        let current = || false;
        channel
            .wire
            .receive_offer(channel.peer.connection(), expected_generation)?;
        channel.wire.send_json(&intent, &current)?;
        channel.peer.revalidate()?;
        channel.wire.send(credential.as_bytes(), &current)?;
        let key = channel.wire.open_admitted_key(intent.operation, |create| {
            channel.peer.installation_key(create)
        })?;
        channel.wire.send(&key.public_key()?, &current)?;

        let challenge: EnrollmentChallenge = channel.wire.receive_json(&current)?;
        channel.wire.check(&current)?;
        if !intent.matches(&challenge, expected_generation.get()) {
            return Err(IdentityError::InvalidProof);
        }
        let proof = key.sign_enrollment(&challenge)?;
        channel.wire.send(&proof.signature, &current)?;

        channel.wire.receipt(challenge.operation)
    }
}

struct Wire {
    stream: EnrollmentEndpoint,
    retired: CancellationToken,
    deadline: Instant,
}

impl Wire {
    fn receive_offer(
        &self,
        connection: &str,
        expected_generation: NonZeroU64,
    ) -> Result<(), IdentityError> {
        let offer: EnrollmentOffer = self.receive_json(&|| false)?;
        if offer.version != WIRE_VERSION || offer.connection != connection {
            return Err(IdentityError::InvalidProof);
        }
        if offer.generation != expected_generation {
            return Err(IdentityError::Retired);
        }
        Ok(())
    }

    fn open_admitted_key<T>(
        &self,
        action: super::BindingAction,
        open: impl FnOnce(bool) -> Result<T, IdentityError>,
    ) -> Result<T, IdentityError> {
        let mut ack = [0];
        self.receive(&mut ack, &|| false)?;
        if ack != [DEVICE_ADMITTED] {
            return Err(IdentityError::InvalidProof);
        }
        open(action == super::BindingAction::Enroll)
    }

    // This is the database binding generation, distinct from the provider's offer.
    fn receipt(&self, operation: super::BindingAction) -> Result<NonZeroU64, IdentityError> {
        let mut frame = [0; 9];
        if self.receive(&mut frame, &|| false)? != frame.len() || frame[0] != COMMITTED {
            return Err(IdentityError::InvalidProof);
        }
        let generation = NonZeroU64::new(u64::from_be_bytes(frame[1..].try_into().unwrap()))
            .ok_or(IdentityError::InvalidProof)?;
        if matches!(operation, super::BindingAction::Revoke { binding_generation } if binding_generation != generation)
        {
            return Err(IdentityError::InvalidProof);
        }
        Ok(generation)
    }

    fn check(&self, retired: &impl Fn() -> bool) -> Result<Duration, IdentityError> {
        if self.retired.is_cancelled() || retired() {
            return Err(IdentityError::Retired);
        }
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(IdentityError::Retired);
        }
        Ok(remaining.min(IO_INTERVAL))
    }

    fn transfer(
        &self,
        mut len: usize,
        retired: &impl Fn() -> bool,
        mut io: impl FnMut() -> Result<usize, IdentityError>,
    ) -> Result<(), IdentityError> {
        while len != 0 {
            let count = io()?;
            if count == 0 {
                return Err(IdentityError::EndpointUnverified);
            }
            len -= count;
        }
        self.check(retired)?;
        Ok(())
    }

    fn receive(
        &self,
        bytes: &mut [u8],
        retired: &impl Fn() -> bool,
    ) -> Result<usize, IdentityError> {
        let read = |mut output: &mut [u8]| {
            self.transfer(output.len(), retired, || {
                let count = transport::read(&self.stream, output, || self.check(retired))?;
                output = std::mem::take(&mut output).split_at_mut(count).1;
                Ok(count)
            })
        };
        let mut header = [0; 2];
        read(&mut header)?;
        let len = usize::from(u16::from_be_bytes(header));
        if len == 0 || len > bytes.len() {
            return Err(IdentityError::InvalidProof);
        }
        read(&mut bytes[..len])?;
        Ok(len)
    }

    fn send(&self, bytes: &[u8], retired: &impl Fn() -> bool) -> Result<(), IdentityError> {
        let write = |mut input: &[u8]| {
            self.transfer(input.len(), retired, || {
                let count = transport::write(&self.stream, input, || self.check(retired))?;
                input = &input[count..];
                Ok(count)
            })
        };
        let len = u16::try_from(bytes.len()).map_err(|_| IdentityError::InvalidProof)?;
        if len == 0 {
            return Err(IdentityError::InvalidProof);
        }
        write(&len.to_be_bytes())?;
        write(bytes)
    }

    fn send_json(
        &self,
        value: &impl Serialize,
        retired: &impl Fn() -> bool,
    ) -> Result<(), IdentityError> {
        let bytes = serde_json::to_vec(value).map_err(|_| IdentityError::InvalidProof)?;
        if bytes.len() > MAX_JSON {
            return Err(IdentityError::InvalidProof);
        }
        self.send(&bytes, retired)
    }

    fn receive_json<T: DeserializeOwned>(
        &self,
        retired: &impl Fn() -> bool,
    ) -> Result<T, IdentityError> {
        let mut bytes = [0; MAX_JSON];
        let len = self.receive(&mut bytes, retired)?;
        serde_json::from_slice(&bytes[..len]).map_err(|_| IdentityError::InvalidProof)
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.retired.cancel();
        #[cfg(unix)]
        transport::shutdown(&self.stream);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::Shutdown;

    fn pair(deadline: Instant) -> (Wire, EnrollmentEndpoint) {
        let (stream, other) = EnrollmentEndpoint::pair().unwrap();
        (
            Wire {
                stream,
                retired: CancellationToken::new(),
                deadline,
            },
            other,
        )
    }

    #[test]
    fn enrollment_wire_rejects_a_changed_generation_before_sending_intent() {
        let (wire, mut core) = pair(Instant::now() + Duration::from_secs(1));
        let offer = EnrollmentOffer {
            version: WIRE_VERSION,
            connection: "link-1".into(),
            generation: NonZeroU64::new(4).unwrap(),
        };
        let encoded = serde_json::to_vec(&offer).unwrap();
        core.write_all(&(encoded.len() as u16).to_be_bytes())
            .unwrap();
        core.write_all(&encoded).unwrap();
        assert!(matches!(
            wire.receive_offer("link-1", NonZeroU64::new(3).unwrap()),
            Err(IdentityError::Retired)
        ));
        core.set_nonblocking(true).unwrap();
        assert_eq!(
            core.read(&mut [0; 1]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn enrollment_wire_requires_device_admission_before_key_access() {
        use super::super::BindingAction::*;
        for action in [
            Inspect,
            Revoke {
                binding_generation: NonZeroU64::MIN,
            },
            Enroll,
        ] {
            for response in [0, COMMITTED, DEVICE_ADMITTED] {
                let (wire, mut peer) = pair(Instant::now() + Duration::from_secs(1));
                peer.write_all(&[0, 1, response]).unwrap();
                let mut requests = Vec::new();
                let opened = wire.open_admitted_key(action, |create| {
                    requests.push(create);
                    Ok(())
                });
                if response == DEVICE_ADMITTED {
                    assert!(opened.is_ok());
                    assert_eq!(requests, [action == Enroll]);
                } else {
                    assert!(opened.is_err());
                    assert!(requests.is_empty());
                }
            }
        }
        assert!(
            serde_json::from_str::<EnrollmentOffer>(r#"{"connection":"old","generation":1}"#)
                .is_err()
        );
    }

    #[test]
    fn enrollment_wire_receipt_returns_the_committed_binding_generation_only() {
        use super::super::BindingAction::*;
        let generation = NonZeroU64::new(37).unwrap();
        let revoke = Revoke {
            binding_generation: generation,
        };
        for (operation, value, expected) in [
            (Enroll, 37u64, Some(generation)),
            (Inspect, 37, Some(generation)),
            (revoke, 37, Some(generation)),
            (revoke, 38, None),
            (Inspect, 0, None),
        ] {
            let (wire, mut other) = pair(Instant::now() + Duration::from_secs(2));
            other.write_all(&[0, 9, 1]).unwrap();
            other.write_all(&value.to_be_bytes()).unwrap();
            assert_eq!(wire.receipt(operation).ok(), expected);
        }
        for frame in [&[0, 1, 1][..], &[0, 9, 0, 0, 0, 0, 0, 0, 0, 0, 37], &[]] {
            let (wire, mut other) = pair(Instant::now() + Duration::from_secs(2));
            other.write_all(frame).unwrap();
            drop(other);
            assert!(wire.receipt(Inspect).is_err());
        }
    }

    #[test]
    fn enrollment_wire_rejects_oversized_frame_without_waiting_for_body() {
        let (wire, mut other) = pair(Instant::now() + Duration::from_secs(2));
        other
            .write_all(&((MAX_CREDENTIAL + 1) as u16).to_be_bytes())
            .unwrap();
        let mut buffer = [0; MAX_CREDENTIAL];
        assert_eq!(
            wire.receive(&mut buffer, &|| false),
            Err(IdentityError::InvalidProof)
        );
        assert_eq!(buffer, [0; MAX_CREDENTIAL]);
    }

    #[test]
    fn enrollment_wire_rejects_truncated_frame_and_retires_endpoint() {
        let (wire, mut other) = pair(Instant::now() + Duration::from_secs(2));
        let retired = wire.retired.clone();
        other.write_all(&[0, 4, 1, 2]).unwrap();
        other.shutdown(Shutdown::Write).unwrap();
        assert_eq!(
            wire.receive(&mut [0; 4], &|| false),
            Err(IdentityError::EndpointUnverified)
        );
        drop(wire);
        assert!(retired.is_cancelled());
    }

    #[test]
    fn enrollment_wire_bounds_a_partial_frame_by_the_absolute_deadline() {
        let (wire, mut other) = pair(Instant::now() + Duration::from_millis(100));
        other.write_all(&[0, 4, 1, 2]).unwrap();
        assert_eq!(
            wire.receive(&mut [0; 4], &|| false),
            Err(IdentityError::Retired)
        );
    }

    #[test]
    fn enrollment_wire_rechecks_retirement_during_a_partial_frame() {
        let (wire, mut other) = pair(Instant::now() + Duration::from_secs(2));
        let retired = CancellationToken::new();
        other.write_all(&[0, 4, 1, 2]).unwrap();
        std::thread::scope(|scope| {
            let received = scope.spawn(|| wire.receive(&mut [0; 4], &|| retired.is_cancelled()));
            std::thread::sleep(Duration::from_millis(20));
            retired.cancel();
            assert_eq!(received.join().unwrap(), Err(IdentityError::Retired));
        });
        assert!(Instant::now() < wire.deadline);
    }

    #[test]
    fn enrollment_wire_round_trips_a_bounded_frame() {
        let (wire, mut other) = pair(Instant::now() + Duration::from_secs(2));
        let message = b"typed-frame-data";
        wire.send(message, &|| false).unwrap();
        let mut received = [0; 2 + 16];
        other.read_exact(&mut received).unwrap();
        assert_eq!(&received[..2], &16u16.to_be_bytes());
        assert_eq!(&received[2..], message);
        other.write_all(&received).unwrap();
        let mut payload = [0; 16];
        assert_eq!(wire.receive(&mut payload, &|| false), Ok(message.len()));
        assert_eq!(&payload, message);
    }
}
