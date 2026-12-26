#[cfg(windows)]
use super::EnrollmentEndpoint;
use super::{IdentityError, PeerRole, VerifiedLocalPeer, VerifiedRelease, Wire};
#[cfg(unix)]
use crate::shell_auth::identity::launch_peer_pid;
#[cfg(windows)]
fn launch_peer_pid(stream: &EnrollmentEndpoint) -> Result<u32, IdentityError> {
    stream.launch_pid()
}
use ring::rand::{SecureRandom, SystemRandom};
use std::sync::Arc;

const LAUNCH_VERSION: u8 = 1;
const NONCE_SIZE: usize = 32;

pub(super) fn open_core(
    wire: &Wire,
    host_pid: u32,
    load_release: impl FnOnce() -> Result<Arc<VerifiedRelease>, IdentityError>,
) -> Result<Arc<VerifiedLocalPeer>, IdentityError> {
    check_peer(wire, host_pid)?;
    let release = load_release()?;
    let mut nonce = [0; NONCE_SIZE];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| IdentityError::EndpointUnverified)?;
    let peer = wire.authenticate(release, nonce, PeerRole::Core, PeerRole::Host)?;
    let mut frame = [LAUNCH_VERSION; 1 + NONCE_SIZE];
    frame[1..].copy_from_slice(&nonce);
    wire.send(&frame, &|| false)?;
    receive_confirmation(wire, &peer)?;
    peer.revalidate()?;
    wire.send(peer.connection().as_bytes(), &|| false)?;
    Ok(peer)
}

pub(super) fn open_host(
    wire: &Wire,
    release: Arc<VerifiedRelease>,
    core_pid: u32,
) -> Result<Arc<VerifiedLocalPeer>, IdentityError> {
    check_peer(wire, core_pid)?;
    let mut frame = [0; 1 + NONCE_SIZE];
    if wire.receive(&mut frame, &|| false)? != frame.len() || frame[0] != LAUNCH_VERSION {
        return Err(IdentityError::EndpointUnverified);
    }
    let nonce = frame[1..].try_into().expect("fixed-size nonce frame");
    let peer = wire.authenticate(release, nonce, PeerRole::Host, PeerRole::Core)?;
    wire.send(peer.connection().as_bytes(), &|| false)?;
    receive_confirmation(wire, &peer)?;
    Ok(peer)
}

fn check_peer(wire: &Wire, expected: u32) -> Result<(), IdentityError> {
    wire.check(&|| false)?;
    if expected <= 1 || launch_peer_pid(&wire.stream)? != expected {
        return Err(IdentityError::EndpointUnverified);
    }
    super::transport::identity_endpoint(&wire.stream)?;
    Ok(())
}

fn receive_confirmation(wire: &Wire, peer: &VerifiedLocalPeer) -> Result<(), IdentityError> {
    let mut response = [0; 128];
    let len = wire.receive(&mut response, &|| false)?;
    if response[..len] != *peer.connection().as_bytes() {
        return Err(IdentityError::EndpointUnverified);
    }
    Ok(())
}
