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
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod launch;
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
const WIRE_VERSION: u8 = 5;
const MAX_OFFER: usize = MAX_JSON * super::MAX_ENROLLMENT_CHOICES;
const INSTALL_READY: [u8; 2] = [WIRE_VERSION, 6];
const LOCAL_READY: [u8; 2] = [WIRE_VERSION, 3];
#[cfg(target_os = "macos")]
const MANAGEMENT_READY: [u8; 2] = [WIRE_VERSION, 4];
#[cfg(target_os = "macos")]
const REOPEN_AVAILABLE: [u8; 2] = [WIRE_VERSION, 5];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollmentOffer {
    version: u8,
    connection: String,
    generation: NonZeroU64,
    intent: NativeEnrollmentIntent,
    #[serde(default)]
    alternatives: Vec<NativeEnrollmentIntent>,
}

impl EnrollmentOffer {
    pub fn new(
        peer: &VerifiedLocalPeer,
        generation: NonZeroU64,
        intent: NativeEnrollmentIntent,
    ) -> Self {
        Self {
            version: WIRE_VERSION,
            connection: peer.connection().to_owned(),
            generation,
            intent,
            alternatives: Vec::new(),
        }
    }

    pub fn with_choices(
        mut self,
        alternatives: Vec<NativeEnrollmentIntent>,
    ) -> Result<Self, IdentityError> {
        self.alternatives = alternatives;
        self.validate()?;
        Ok(self)
    }

    fn choices(&self) -> impl Iterator<Item = &NativeEnrollmentIntent> {
        std::iter::once(&self.intent).chain(&self.alternatives)
    }

    fn validate(&self) -> Result<(), IdentityError> {
        if self.version != WIRE_VERSION
            || self.alternatives.len() >= super::MAX_ENROLLMENT_CHOICES
            || self.choices().enumerate().any(|(i, intent)| {
                !intent.is_valid()
                    || intent.operator() != self.intent.operator()
                    || self.choices().take(i).any(|prior| prior == intent)
            })
        {
            return Err(IdentityError::InvalidProof);
        }
        Ok(())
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
            deadline.min(Instant::now() + ENROLLMENT_TIMEOUT),
            PeerRole::Core,
            PeerRole::Host,
        )
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub fn open_launched_core(
        stream: EnrollmentEndpoint,
        retired: CancellationToken,
        deadline: Instant,
    ) -> Result<Self, IdentityError> {
        let wire = Wire::new(
            stream,
            retired,
            deadline.min(Instant::now() + ENROLLMENT_TIMEOUT),
        );
        #[cfg(windows)]
        let parent = wire.stream.launch_pid()?;
        #[cfg(unix)]
        let parent = unsafe { libc::getppid() };
        let peer = launch::open_core(&wire, parent as u32, || {
            #[cfg(windows)]
            let release = VerifiedRelease::from_windows_installation(PeerRole::Core);
            #[cfg(unix)]
            let release = VerifiedRelease::from_unix_installation(PeerRole::Core);
            release.map(Arc::new)
        })?;
        Ok(Self { peer, wire })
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
        let wire = Wire::new(stream, retired, deadline);
        let peer = wire.authenticate(release, nonce, local, remote)?;
        Ok(Self { peer, wire })
    }

    pub fn peer(&self) -> &Arc<VerifiedLocalPeer> {
        &self.peer
    }

    pub fn deadline(&self) -> Instant {
        self.wire.deadline
    }

    /// Retire the connection if an owning operation stops waiting for the exchange.
    pub fn cancel_on_drop(&self) -> tokio_util::sync::DropGuard {
        self.wire.retired.clone().drop_guard()
    }

    #[cfg(target_os = "macos")]
    pub fn protect_signing(
        &mut self,
        surface: Arc<crate::platform::EnrollmentSurface>,
    ) -> Result<(), IdentityError> {
        self.peer.enrollment_lifetime()?;
        self.wire.protect(surface)
    }

    #[cfg(target_os = "macos")]
    pub fn signal_reopen_available(
        &self,
        retired: &impl Fn() -> bool,
    ) -> Result<(), IdentityError> {
        self.peer.revalidate()?;
        self.wire.send(&REOPEN_AVAILABLE, retired)?;
        let mut ack = [0; 2];
        if self.wire.receive(&mut ack, retired)? != ack.len() || ack != REOPEN_AVAILABLE {
            return Err(IdentityError::InvalidProof);
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn signal_management_ready(
        &self,
        retired: &impl Fn() -> bool,
    ) -> Result<(), IdentityError> {
        self.peer.revalidate()?;
        self.wire.send(&MANAGEMENT_READY, retired)
    }

    pub fn signal_install_ready(&self, retired: &impl Fn() -> bool) -> Result<(), IdentityError> {
        self.peer.revalidate()?;
        self.wire.send(&INSTALL_READY, retired)
    }
    pub fn existing_installation(
        &self,
        retired: &impl Fn() -> bool,
    ) -> Result<Option<[u8; 65]>, IdentityError> {
        self.admit_device(retired)?;
        let mut public = [0; 65];
        match self.wire.receive(&mut public, retired)? {
            1 if public[0] == 0 => Ok(None),
            65 if public[0] == 4 => Ok(Some(public)),
            _ => Err(IdentityError::InvalidProof),
        }
    }
    pub fn finish_signing(&mut self) {
        #[cfg(all(unix, any(test, target_os = "macos")))]
        if let Some(done) = self.wire.signing.take() {
            let _ = done.send(());
        }
    }
    pub fn signal_local_ready(&self, retired: &impl Fn() -> bool) -> Result<(), IdentityError> {
        self.peer.revalidate()?;
        self.wire.send(&LOCAL_READY, retired)
    }

    pub fn receive_selection(
        &self,
        offer: &EnrollmentOffer,
        retired: &impl Fn() -> bool,
    ) -> Result<NativeEnrollmentIntent, IdentityError> {
        self.peer.revalidate()?;
        if offer.connection != self.peer.connection() {
            return Err(IdentityError::InvalidProof);
        }
        self.wire.receive_selection(offer, retired)
    }

    pub fn send_offer(
        &mut self,
        offer: &EnrollmentOffer,
        retired: &impl Fn() -> bool,
    ) -> Result<(), IdentityError> {
        self.wire.send_offer(offer, retired)
    }

    pub fn confirm_intent(
        &self,
        expected: &NativeEnrollmentIntent,
        retired: &impl Fn() -> bool,
    ) -> Result<(), IdentityError> {
        self.wire.confirm_intent(expected, retired)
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
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub fn open_launched(
        stream: EnrollmentEndpoint,
        release: Arc<VerifiedRelease>,
        child: u32,
        retired: CancellationToken,
        deadline: Instant,
    ) -> Result<Self, IdentityError> {
        let wire = Wire::new(
            stream,
            retired,
            deadline.min(Instant::now() + ENROLLMENT_TIMEOUT),
        );
        let peer = launch::open_host(&wire, release, child)?;
        Ok(Self(EnrollmentChannel { peer, wire }))
    }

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
        let offer = self.wait_for_local_menu()?.local_menu(credential)?;
        if offer.generation() != expected_generation {
            return Err(IdentityError::Retired);
        }
        if offer.choices().ne(std::iter::once(&intent)) {
            return Err(IdentityError::InvalidProof);
        }
        offer.select(intent)
    }

    pub fn wait_for_local_menu(self) -> Result<ReadyHostEnrollment, IdentityError> {
        self.wait_for_menu_or_retry()?
            .ok_or(IdentityError::PlatformUnavailable)
    }

    pub fn wait_for_menu_or_retry(self) -> Result<Option<ReadyHostEnrollment>, IdentityError> {
        let mode = self.0.wire.menu_mode(|| self.0.peer.revalidate())?;
        Ok(mode.map(|mode| ReadyHostEnrollment(self, mode)))
    }

    pub fn lifetime(&self) -> (CancellationToken, Instant) {
        (self.0.wire.retired.clone(), self.0.wire.deadline)
    }

    fn sign_admitted(
        channel: EnrollmentChannel,
        generation: NonZeroU64,
        intent: NativeEnrollmentIntent,
        owner: Option<CancellationToken>,
    ) -> Result<NonZeroU64, IdentityError> {
        let current = || false;
        let key = channel.wire.open_admitted_key(intent.operation, |create| {
            channel.peer.installation_key(create)
        })?;
        channel.wire.send(&key.public_key()?, &current)?;

        let challenge: EnrollmentChallenge = channel.wire.receive_json(&current)?;
        channel.wire.check(&current)?;
        if !intent.matches(&challenge, generation.get()) {
            return Err(IdentityError::InvalidProof);
        }
        channel.peer.revalidate()?;
        let proof = key.sign_enrollment(&challenge, channel.deadline())?;
        channel.wire.send(&proof.signature, &current)?;

        let receipt = channel.wire.receipt(challenge.operation)?;
        if let Some(owner) = owner.filter(|_| {
            !matches!(challenge.operation, super::BindingAction::Revoke { .. })
                && matches!(
                    intent.purpose,
                    super::EnrollmentPurpose::Install
                        | super::EnrollmentPurpose::Login { .. }
                        | super::EnrollmentPurpose::SshConnect { .. }
                )
        }) {
            // The UI permit retires immediately after selection. Only the live launch
            // can own the authenticated link after the committed receipt.
            drop(key);
            let mut channel = channel;
            Arc::get_mut(&mut channel.peer)
                .ok_or(IdentityError::Retired)?
                .retain_host_link(owner.clone())?;
            std::thread::Builder::new()
                .name("install-link".into())
                .spawn(move || {
                    while !owner.is_cancelled() && channel.peer.revalidate().is_ok() {
                        std::thread::sleep(Duration::from_secs(1));
                    }
                    drop(channel);
                })
                .map_err(|_| IdentityError::Retired)?;
        }
        Ok(receipt)
    }
}

pub struct HostEnrollmentMenu {
    owner: Option<CancellationToken>,
    host: HostEnrollment,
    offer: EnrollmentOffer,
}

impl HostEnrollmentMenu {
    pub fn choices(&self) -> impl Iterator<Item = &NativeEnrollmentIntent> {
        self.offer.choices()
    }
    pub fn generation(&self) -> NonZeroU64 {
        self.offer.generation
    }
    pub fn account(&self) -> &str {
        self.host.account()
    }
    pub fn archive_fingerprint(&self) -> [u8; 32] {
        self.host.0.peer.archive_fingerprint()
    }
    pub fn lifetime(&self) -> (CancellationToken, Instant) {
        self.host.lifetime()
    }
    pub fn select(self, intent: NativeEnrollmentIntent) -> Result<NonZeroU64, IdentityError> {
        if !self.offer.choices().any(|choice| choice == &intent) {
            return Err(IdentityError::InvalidProof);
        }
        let channel = self.host.0;
        channel.peer.revalidate()?;
        channel.wire.send_json(&intent, &|| false)?;
        HostEnrollment::sign_admitted(channel, self.offer.generation, intent, self.owner)
    }
}

/// Only a verified Core ready frame permits sending a local device credential.
pub struct ReadyHostEnrollment(HostEnrollment, MenuMode);

enum MenuMode {
    Install,
    Catalog,
    #[cfg(target_os = "macos")]
    Management,
}

impl ReadyHostEnrollment {
    pub fn local_menu(self, credential: &str) -> Result<HostEnrollmentMenu, IdentityError> {
        self.menu_for_launch(credential, None)
    }
    pub fn menu_for_launch(
        self,
        credential: &str,
        owner: Option<CancellationToken>,
    ) -> Result<HostEnrollmentMenu, IdentityError> {
        let channel = &self.0 .0;
        if !(1..=MAX_CREDENTIAL).contains(&credential.len()) {
            return Err(IdentityError::InvalidProof);
        }
        channel.peer.revalidate()?;
        channel.wire.send(credential.as_bytes(), &|| false)?;
        let owner = owner.filter(|_| matches!(self.1, MenuMode::Install));
        let offer = match self.1 {
            MenuMode::Install => {
                let public = channel.wire.open_admitted_key(
                    super::BindingAction::Inspect,
                    |_| match channel.peer.installation_key(false) {
                        Ok(key) => key.public_key().map(Some),
                        Err(IdentityError::KeyUnavailable) => Ok(None),
                        Err(e) => Err(e),
                    },
                )?;
                channel
                    .wire
                    .send(public.as_ref().map_or(&[0][..], |key| &key[..]), &|| false)?;
                channel.wire.receive_offer(channel.peer.connection())?
            }
            MenuMode::Catalog => channel.wire.receive_offer(channel.peer.connection())?,
            #[cfg(target_os = "macos")]
            MenuMode::Management => {
                let public = channel
                    .wire
                    .open_admitted_key(super::BindingAction::Inspect, |_| {
                        channel.peer.installation_key(false)?.public_key()
                    })?;
                channel.wire.send(&public, &|| false)?;
                channel.wire.management_offer(channel.peer.connection())?
            }
        };
        channel.peer.revalidate()?;
        Ok(HostEnrollmentMenu {
            owner,
            host: self.0,
            offer,
        })
    }
}

struct Wire {
    stream: EnrollmentEndpoint,
    retired: CancellationToken,
    deadline: Instant,
    #[cfg(all(unix, any(test, target_os = "macos")))]
    signing: Option<std::sync::mpsc::Sender<()>>,
}

impl Wire {
    fn menu_mode(
        &self,
        verify: impl Fn() -> Result<(), IdentityError>,
    ) -> Result<Option<MenuMode>, IdentityError> {
        let receive = || {
            let mut frame = [0; 2];
            if self.receive(&mut frame, &|| false)? != frame.len() {
                return Err(IdentityError::InvalidProof);
            }
            Ok(frame)
        };
        let ready = receive()?;
        verify()?;
        #[cfg(target_os = "macos")]
        let ready = if ready == REOPEN_AVAILABLE {
            let ready = self
                .send(&REOPEN_AVAILABLE, &|| false)
                .and_then(|()| receive())
                .and_then(|frame| match frame {
                    INSTALL_READY | LOCAL_READY | MANAGEMENT_READY => verify().map(|()| frame),
                    _ => Err(IdentityError::InvalidProof),
                });
            match ready {
                Err(IdentityError::PeerClosed) => {
                    self.check(&|| false)?;
                    return Ok(None);
                }
                other => other?,
            }
        } else {
            ready
        };
        let mode = match ready {
            INSTALL_READY => MenuMode::Install,
            LOCAL_READY => MenuMode::Catalog,
            #[cfg(target_os = "macos")]
            MANAGEMENT_READY => MenuMode::Management,
            _ => return Err(IdentityError::InvalidProof),
        };
        Ok(Some(mode))
    }

    fn new(stream: EnrollmentEndpoint, retired: CancellationToken, deadline: Instant) -> Self {
        Self {
            stream,
            retired,
            deadline,
            #[cfg(all(unix, any(test, target_os = "macos")))]
            signing: None,
        }
    }

    #[cfg(all(unix, any(test, target_os = "macos")))]
    fn protect(
        &mut self,
        surface: Arc<crate::platform::EnrollmentSurface>,
    ) -> Result<(), IdentityError> {
        self.check(&|| false)?;
        if self.signing.is_some() {
            return Err(IdentityError::Retired);
        }
        self.signing = Some(transport::watch_signing(&self.stream, surface)?);
        Ok(())
    }

    fn confirm_intent(
        &self,
        expected: &NativeEnrollmentIntent,
        retired: &impl Fn() -> bool,
    ) -> Result<(), IdentityError> {
        let intent: NativeEnrollmentIntent = self.receive_json(retired)?;
        if !intent.is_valid() || &intent != expected {
            return Err(IdentityError::InvalidProof);
        }
        Ok(())
    }

    fn authenticate(
        &self,
        release: Arc<VerifiedRelease>,
        nonce: [u8; 32],
        local: PeerRole,
        remote: PeerRole,
    ) -> Result<Arc<VerifiedLocalPeer>, IdentityError> {
        self.check(&|| false)?;
        let peer = VerifiedLocalPeer::verify(
            transport::identity_endpoint(&self.stream)?,
            release,
            local,
            remote,
            nonce,
            self.retired.clone(),
        )?;
        self.check(&|| false)?;
        Ok(Arc::new(peer))
    }

    fn send_offer(
        &self,
        offer: &EnrollmentOffer,
        retired: &impl Fn() -> bool,
    ) -> Result<(), IdentityError> {
        offer.validate()?;
        let bytes = serde_json::to_vec(offer).map_err(|_| IdentityError::InvalidProof)?;
        if bytes.len() > MAX_OFFER {
            return Err(IdentityError::InvalidProof);
        }
        self.send(&(bytes.len() as u32).to_be_bytes(), retired)?;
        for part in bytes.chunks(MAX_JSON) {
            self.send(part, retired)?;
        }
        Ok(())
    }

    #[cfg(any(test, target_os = "macos"))]
    fn management_offer(&self, connection: &str) -> Result<EnrollmentOffer, IdentityError> {
        let offer = self.receive_offer(connection)?;
        if offer
            .choices()
            .any(|intent| intent.operation == super::BindingAction::Enroll)
        {
            return Err(IdentityError::InvalidProof);
        }
        Ok(offer)
    }

    fn receive_offer(&self, connection: &str) -> Result<EnrollmentOffer, IdentityError> {
        let mut header = [0; 4];
        if self.receive(&mut header, &|| false)? != header.len() {
            return Err(IdentityError::InvalidProof);
        }
        let len = u32::from_be_bytes(header) as usize;
        if !(1..=MAX_OFFER).contains(&len) {
            return Err(IdentityError::InvalidProof);
        }
        let mut bytes = vec![0; len];
        for part in bytes.chunks_mut(MAX_JSON) {
            if self.receive(part, &|| false)? != part.len() {
                return Err(IdentityError::InvalidProof);
            }
        }
        let offer: EnrollmentOffer =
            serde_json::from_slice(&bytes).map_err(|_| IdentityError::InvalidProof)?;
        offer.validate()?;
        if offer.connection != connection {
            return Err(IdentityError::InvalidProof);
        }
        Ok(offer)
    }

    fn receive_selection(
        &self,
        offer: &EnrollmentOffer,
        retired: &impl Fn() -> bool,
    ) -> Result<NativeEnrollmentIntent, IdentityError> {
        offer.validate()?;
        let intent: NativeEnrollmentIntent = self.receive_json(retired)?;
        if !offer.choices().any(|choice| choice == &intent) {
            return Err(IdentityError::InvalidProof);
        }
        Ok(intent)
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
        let read = |mut output: &mut [u8], header: bool| {
            let initial = output.len();
            self.transfer(initial, retired, || {
                let count = transport::read(&self.stream, output, || self.check(retired))?;
                if count == 0 {
                    return Err(if header && output.len() == initial {
                        IdentityError::PeerClosed
                    } else {
                        IdentityError::InvalidProof
                    });
                }
                output = std::mem::take(&mut output).split_at_mut(count).1;
                Ok(count)
            })
        };
        let mut header = [0; 2];
        read(&mut header, true)?;
        let len = usize::from(u16::from_be_bytes(header));
        if len == 0 || len > bytes.len() {
            return Err(IdentityError::InvalidProof);
        }
        read(&mut bytes[..len], false)?;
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
        #[cfg(all(unix, any(test, target_os = "macos")))]
        if self.signing.is_some() {
            // Keep the read half alive until the host leaves its synchronous signing call.
            let _ = self.stream.shutdown(std::net::Shutdown::Write);
            return;
        }
        #[cfg(unix)]
        transport::shutdown(&self.stream);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::Shutdown;

    #[cfg(unix)]
    #[test]
    fn enrollment_launch_rejects_an_unexpected_kernel_peer_before_sending_nonce() {
        let (wire, mut peer) = pair(Instant::now() + Duration::from_secs(1));
        let unexpected_pid = u32::MAX;
        let result = launch::open_core(&wire, unexpected_pid, || panic!("unexpected peer"));
        assert_eq!(result.err(), Some(IdentityError::EndpointUnverified));
        peer.set_nonblocking(true).unwrap();
        assert_eq!(
            peer.read(&mut [0; 1]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(wire);
        assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn enrollment_launch_sends_no_nonce_to_a_live_unverified_child() {
        use std::os::unix::net::UnixListener;
        use std::process::{Command, Stdio};

        let directory = tempfile::tempdir_in(if cfg!(target_os = "macos") {
            "/private/tmp"
        } else {
            "/tmp"
        })
        .unwrap();
        let socket = directory.path().join("enrollment.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut child = Command::new("/usr/bin/nc")
            .args(["-d", "-w", "3", "-U"])
            .arg(&socket)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let accepted = loop {
            match listener.accept() {
                Ok((stream, _)) => break Some(stream),
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break None,
            }
        };
        let result = accepted.map(|stream| {
            let pid = crate::shell_auth::identity::launch_peer_pid(&stream);
            let wire = Wire::new(stream, CancellationToken::new(), deadline);
            let authenticated = launch::open_core(&wire, child.id(), || {
                Ok(Arc::new(VerifiedRelease::untrusted_fixture()))
            })
            .is_ok();
            (pid, authenticated)
        });
        if result.is_none() {
            let _ = child.kill();
        }
        let child_pid = child.id();
        let output = child.wait_with_output().unwrap();
        assert_eq!(result, Some((Ok(child_pid), false)));
        assert!(output.stdout.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn enrollment_launch_rejects_an_expired_link_before_reading_the_nonce() {
        let (wire, _peer) = pair(Instant::now());
        let release = Arc::new(VerifiedRelease::untrusted_fixture());
        let result = launch::open_host(&wire, release, std::process::id());
        assert_eq!(result.err(), Some(IdentityError::Retired));
    }

    fn pair(deadline: Instant) -> (Wire, EnrollmentEndpoint) {
        let (stream, other) = EnrollmentEndpoint::pair().unwrap();
        (Wire::new(stream, CancellationToken::new(), deadline), other)
    }

    #[tokio::test]
    async fn macos_enrollment_keeps_isolation_after_core_cancels_until_host_returns() {
        use crate::platform::EnrollmentSurface;
        let gate = Arc::new(tokio::sync::RwLock::new(()));
        let (mut core, mut host) = pair(Instant::now() + Duration::from_secs(2));
        let retired = core.retired.clone();
        let surface = EnrollmentSurface::new(
            Arc::new(gate.clone().write_owned().await),
            retired.clone(),
            CancellationToken::new(),
            core.deadline,
        );
        host.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        core.protect(surface).unwrap();
        retired.cancel();
        drop(core);
        assert_eq!(host.read(&mut [0]).unwrap(), 0);
        assert!(gate.try_read().is_err(), "host still owns the signing call");
        host.write_all(b"late response").unwrap();
        assert!(gate.try_read().is_err());
        drop(host);
        let _released = tokio::time::timeout(Duration::from_secs(2), gate.read())
            .await
            .unwrap();
    }

    fn send_raw_offer(core: &mut EnrollmentEndpoint, bytes: &[u8]) {
        core.write_all(&4u16.to_be_bytes()).unwrap();
        core.write_all(&(bytes.len() as u32).to_be_bytes()).unwrap();
        core.write_all(&(bytes.len() as u16).to_be_bytes()).unwrap();
        core.write_all(bytes).unwrap();
    }

    #[test]
    fn enrollment_rejects_an_oversized_menu_before_reading_any_choices() {
        let (wire, mut core) = pair(Instant::now() + Duration::from_secs(1));
        core.write_all(&4u16.to_be_bytes()).unwrap();
        core.write_all(&((MAX_OFFER + 1) as u32).to_be_bytes())
            .unwrap();
        assert!(matches!(
            wire.receive_offer("link-1"),
            Err(IdentityError::InvalidProof)
        ));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn busy_management_retry_checks_peer_without_requesting_a_credential() {
        for valid in [true, false] {
            let (host, mut core) = pair(Instant::now() + Duration::from_secs(1));
            core.write_all(&[0, 2, WIRE_VERSION, 5]).unwrap();
            core.shutdown(Shutdown::Write).unwrap();
            let result = host.menu_mode(|| {
                if valid {
                    Ok(())
                } else {
                    Err(IdentityError::EndpointUnverified)
                }
            });
            drop(host);
            let mut bytes = Vec::new();
            core.read_to_end(&mut bytes).unwrap();
            if valid {
                assert!(matches!(result, Ok(None)));
                assert_eq!(bytes, [0, 2, WIRE_VERSION, 5]);
            } else {
                assert!(matches!(result, Err(IdentityError::EndpointUnverified)));
                assert!(bytes.is_empty());
            }
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn verified_reopen_survives_a_transition_during_the_ready_frame() {
        let (host, mut core) = pair(Instant::now() + Duration::from_secs(1));
        core.write_all(&[0, 2, WIRE_VERSION, 5]).unwrap();
        let closing = std::cell::RefCell::new(Some(core));
        let acknowledged = host.menu_mode(|| {
            drop(closing.borrow_mut().take());
            Ok(())
        });
        assert!(
            matches!(acknowledged, Ok(None)),
            "closed before the acknowledgement"
        );

        let (host, core) = pair(Instant::now() + Duration::from_secs(1));
        drop(core);
        assert_eq!(
            host.send(b"test", &|| false),
            Err(IdentityError::PeerClosed)
        );
        assert_eq!(host.send(b"test", &|| true), Err(IdentityError::Retired));

        let frame = [0, 2, WIRE_VERSION, 4];
        for count in 0..=frame.len() {
            let (host, mut core) = pair(Instant::now() + Duration::from_secs(1));
            core.write_all(&frame[..count]).unwrap();
            drop(core);
            let mut received = [0; 2];
            let read = host.receive(&mut received, &|| false);
            match count {
                0 => assert_eq!(read, Err(IdentityError::PeerClosed)),
                n if n == frame.len() => assert_eq!(read, Ok(2)),
                _ => assert_eq!(read, Err(IdentityError::InvalidProof)),
            }
        }
        let (host, mut core) = pair(Instant::now() + Duration::from_secs(1));
        core.write_all(&[0, 2, WIRE_VERSION, 5]).unwrap();
        core.write_all(&frame).unwrap();
        let first = std::cell::Cell::new(true);
        let rejected = host.menu_mode(|| {
            first
                .replace(false)
                .then_some(())
                .ok_or(IdentityError::EndpointUnverified)
        });
        assert!(matches!(rejected, Err(IdentityError::EndpointUnverified)));
        for (kind, expected) in [
            (4, IdentityError::EndpointUnverified),
            (99, IdentityError::InvalidProof),
        ] {
            let (host, mut core) = pair(Instant::now() + Duration::from_secs(1));
            core.write_all(&[0, 2, WIRE_VERSION, 5, 0, 2, WIRE_VERSION, kind])
                .unwrap();
            let first = std::cell::Cell::new(true);
            let rejected = host.menu_mode(|| {
                if first.replace(false) {
                    return Ok(());
                }
                core.shutdown(Shutdown::Write).unwrap();
                Err(IdentityError::EndpointUnverified)
            });
            assert_eq!(rejected.err(), Some(expected));
        }
        let (host, mut core) = pair(Instant::now() + Duration::from_secs(1));
        core.write_all(&[0, 2, WIRE_VERSION, 5]).unwrap();
        core.write_all(&frame).unwrap();
        let initial = std::cell::Cell::new(true);
        let closed = host.menu_mode(|| {
            if !initial.replace(false) {
                core.shutdown(Shutdown::Write).unwrap();
            }
            crate::shell_auth::identity::check_socket(&host.stream)
        });
        assert!(matches!(closed, Ok(None)), "closed after a complete frame");
        drop(host);
        let mut bytes = Vec::new();
        core.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, [0, 2, WIRE_VERSION, 5]);
        for count in 0..=frame.len() {
            let (host, mut core) = pair(Instant::now() + Duration::from_secs(1));
            core.write_all(&[0, 2, WIRE_VERSION, 5]).unwrap();
            core.write_all(&frame[..count]).unwrap();
            core.shutdown(Shutdown::Write).unwrap();
            let mode = host.menu_mode(|| Ok(()));
            match count {
                0 => assert!(matches!(mode, Ok(None))),
                n if n == frame.len() => assert!(matches!(mode, Ok(Some(MenuMode::Management)))),
                _ => assert!(matches!(mode, Err(IdentityError::InvalidProof))),
            }
            drop(host);
            let mut bytes = Vec::new();
            core.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, [0, 2, WIRE_VERSION, 5]);
        }
    }

    #[test]
    fn management_connection_rejects_enrollment_hidden_in_alternatives() {
        let mut inspect = enrollment_intent("alice");
        inspect.operation = super::super::BindingAction::Inspect;
        for (other, valid) in [(None, true), (Some(enrollment_intent("bob")), false)] {
            let (host, mut core) = pair(Instant::now() + Duration::from_secs(1));
            let offer = EnrollmentOffer {
                version: WIRE_VERSION,
                connection: "link-1".into(),
                generation: NonZeroU64::new(4).unwrap(),
                intent: inspect.clone(),
                alternatives: other.into_iter().collect(),
            };
            send_raw_offer(&mut core, &serde_json::to_vec(&offer).unwrap());
            assert_eq!(host.management_offer("link-1").is_ok(), valid);
        }
    }

    #[test]
    fn enrollment_choices_accept_distinct_scopes_on_the_original_link() {
        let (wire, mut core) = pair(Instant::now() + Duration::from_secs(1));
        let bytes = serde_json::to_vec(&serde_json::json!({
            "connection": "link-1", "generation": 4, "version": WIRE_VERSION,
            "intent": enrollment_intent("alice"), "alternatives": [enrollment_intent("bob")],
        }))
        .unwrap();
        send_raw_offer(&mut core, &bytes);
        assert!(wire.receive_offer("link-1").is_ok());
    }

    #[test]
    fn enrollment_delivers_every_choice_across_bounded_frames() {
        let deadline = Instant::now() + Duration::from_secs(2);
        let (wire, stream) = pair(deadline);
        let peer = Wire::new(stream, CancellationToken::new(), deadline);
        let offer = EnrollmentOffer {
            version: WIRE_VERSION,
            connection: "link-1".into(),
            generation: NonZeroU64::new(4).unwrap(),
            intent: enrollment_intent("first"),
            alternatives: (1..64)
                .map(|i| enrollment_intent(&format!("requester-{i:064}")))
                .collect(),
        };
        offer.validate().unwrap();
        assert!(serde_json::to_vec(&offer).unwrap().len() > MAX_JSON);
        std::thread::scope(|scope| {
            let sender = scope.spawn(|| peer.send_offer(&offer, &|| false));
            let received = wire.receive_offer("link-1");
            sender.join().unwrap().unwrap();
            assert!(received.unwrap().choices().eq(offer.choices()));
        });
    }

    #[test]
    fn enrollment_choices_reject_ambiguous_local_selection() {
        let (wire, mut core) = pair(Instant::now() + Duration::from_secs(1));
        let intent = enrollment_intent("bob");
        let bytes = serde_json::to_vec(&serde_json::json!({
            "connection": "link-1", "generation": 4, "version": WIRE_VERSION,
            "intent": intent, "alternatives": [intent],
        }))
        .unwrap();
        send_raw_offer(&mut core, &bytes);
        assert!(matches!(
            wire.receive_offer("link-1"),
            Err(IdentityError::InvalidProof)
        ));
    }

    #[test]
    fn enrollment_wire_uses_the_scope_and_generation_from_the_matching_core_offer() {
        let (wire, mut core) = pair(Instant::now() + Duration::from_secs(1));
        let intent = enrollment_intent("requester");
        let offer = EnrollmentOffer {
            version: WIRE_VERSION,
            connection: "link-1".into(),
            generation: NonZeroU64::new(4).unwrap(),
            intent: intent.clone(),
            alternatives: Vec::new(),
        };
        let encoded = serde_json::to_vec(&offer).unwrap();
        send_raw_offer(&mut core, &encoded);
        let received = wire.receive_offer("link-1").unwrap();
        assert_eq!(received.generation, offer.generation);
        assert!(received.intent == intent);
        send_raw_offer(&mut core, &encoded);
        assert!(matches!(
            wire.receive_offer("other-link"),
            Err(IdentityError::InvalidProof)
        ));
        core.set_nonblocking(true).unwrap();
        assert_eq!(
            core.read(&mut [0; 1]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    fn enrollment_intent(requester: &str) -> NativeEnrollmentIntent {
        use super::super::{BindingAction, EnrollmentPurpose};

        NativeEnrollmentIntent::new(
            BindingAction::Enroll,
            "operator".into(),
            requester.into(),
            EnrollmentPurpose::Install,
        )
        .unwrap()
    }

    #[test]
    fn enrollment_wire_rejects_an_intent_outside_the_core_scope() {
        let (wire, peer) = pair(Instant::now() + Duration::from_secs(1));
        let peer = Wire::new(peer, CancellationToken::new(), wire.deadline);
        peer.send_json(&enrollment_intent("other"), &|| false)
            .unwrap();
        assert_eq!(
            wire.confirm_intent(&enrollment_intent("requester"), &|| false),
            Err(IdentityError::InvalidProof)
        );
        peer.send_json(&enrollment_intent("requester"), &|| false)
            .unwrap();
        assert_eq!(
            wire.confirm_intent(&enrollment_intent("requester"), &|| false),
            Ok(())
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
            Err(IdentityError::InvalidProof)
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
