use super::{admit_verified_enrollment, EnrollmentGeneration};
use crate::gateway::security::store::{Binding, BindingError, SecurityStore};
use aleph_desktop::shell_auth::enrollment::{
    EnrollmentChannel, EnrollmentEndpoint, EnrollmentOffer, ENROLLMENT_TIMEOUT, MAX_CREDENTIAL,
};
use aleph_desktop::shell_auth::identity::{IdentityError, VerifiedRelease};
use std::sync::Arc;
use std::time::Instant;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

/// Admit one enrollment on the dedicated connected stream obtained by the private
/// launcher. The launcher shares the fresh Core nonce with the host and retires
/// the supplied token before closing or handing off either endpoint.
pub(crate) async fn admit_local_enrollment(
    store: Arc<SecurityStore>,
    stream: EnrollmentEndpoint,
    release: Arc<VerifiedRelease>,
    nonce: [u8; 32],
    retired: CancellationToken,
) -> Result<Binding, BindingError> {
    let started = Instant::now();
    let retired = retired.child_token();
    let _cancel_waiter = retired.clone().drop_guard();
    tokio::task::spawn_blocking(move || run(store, stream, release, nonce, retired, started))
        .await
        .map_err(|_| BindingError::Stale)?
}

fn run(
    store: Arc<SecurityStore>,
    stream: EnrollmentEndpoint,
    release: Arc<VerifiedRelease>,
    nonce: [u8; 32],
    retired: CancellationToken,
    started: Instant,
) -> Result<Binding, BindingError> {
    let mut channel = EnrollmentChannel::open_core(
        stream,
        release,
        nonce,
        retired,
        started + ENROLLMENT_TIMEOUT,
    )
    .map_err(transport_error)?;
    let provider = crate::config::live_apply::computer_use_provider().ok_or(BindingError::Stale)?;
    let generation = EnrollmentGeneration::acquire(&provider)?;
    let revision_retired = generation.retired.clone();
    let is_retired = || revision_retired.is_cancelled();
    let exact_generation = generation.call.generation();
    let offer = EnrollmentOffer::new(
        channel.peer(),
        exact_generation
            .try_into()
            .map_err(|_| BindingError::Stale)?,
    );
    channel
        .send_offer(&offer, &is_retired)
        .map_err(transport_error)?;

    let intent = channel
        .receive_intent(&is_retired)
        .map_err(transport_error)?;
    let session = {
        let mut credential = Zeroizing::new([0; MAX_CREDENTIAL]);
        let credential = channel
            .receive_credential(&mut credential, &is_retired)
            .map_err(transport_error)?;
        admit_verified_enrollment(store, Arc::clone(channel.peer()), generation, credential)?
    };
    if session.operator != intent.operator() {
        return Err(BindingError::Unauthorized);
    }
    // This runs on the blocking transport worker. Drain ordinary desktop work
    // only after authenticating both ends and the operator, with no store lock.
    let _isolation = tokio::runtime::Handle::current()
        .block_on(session.link.isolate(started + ENROLLMENT_TIMEOUT))?;
    session
        .store
        .check_enrollment_device(&session.device, &session.operator)?;
    if !session.link.try_with_current(&mut || true) {
        return Err(BindingError::Stale);
    }
    channel.admit_device(&is_retired).map_err(transport_error)?;
    let public_key = channel.receive_key(&is_retired).map_err(transport_error)?;
    let enrollment = session.begin(public_key, intent, started)?;
    channel
        .send_challenge(enrollment.challenge(), &is_retired)
        .map_err(transport_error)?;
    let binding = enrollment.finish(|link| {
        channel
            .receive_proof(&|| link.is_retired())
            .map_err(transport_error)
    })?;
    // The store owns the committed result even if the host loses its receipt.
    if let Some(generation) = std::num::NonZeroU64::new(binding.generation) {
        let _ = channel.acknowledge_commit(generation);
    }
    Ok(binding)
}

fn transport_error(error: IdentityError) -> BindingError {
    match error {
        IdentityError::Retired => BindingError::Stale,
        _ => BindingError::Unauthorized,
    }
}
