use super::{admit_verified_enrollment, EnrollmentGeneration};
use crate::gateway::security::store::{Binding, BindingError, SecurityStore};
use aleph_desktop::shell_auth::enrollment::{
    EnrollmentChannel, EnrollmentOffer, NativeEnrollmentIntent, ENROLLMENT_TIMEOUT, MAX_CREDENTIAL,
};
use aleph_desktop::shell_auth::identity::IdentityError;
use std::sync::Arc;
use std::time::Instant;
use zeroize::Zeroizing;

/// Admit one Core-selected scope on the launcher-authenticated connection.
/// The channel owns the endpoint and original deadline through commit.
pub(crate) async fn admit_local_enrollment(
    store: Arc<SecurityStore>,
    channel: EnrollmentChannel,
    scope: NativeEnrollmentIntent,
) -> Result<Binding, BindingError> {
    let _cancel_waiter = channel.cancel_on_drop();
    tokio::task::spawn_blocking(move || run(store, channel, scope))
        .await
        .map_err(|_| BindingError::Stale)?
}

fn run(
    store: Arc<SecurityStore>,
    mut channel: EnrollmentChannel,
    scope: NativeEnrollmentIntent,
) -> Result<Binding, BindingError> {
    let deadline = channel.deadline();
    let started = deadline
        .checked_sub(ENROLLMENT_TIMEOUT)
        .ok_or(BindingError::Stale)?;
    if Instant::now() >= deadline {
        return Err(BindingError::Stale);
    }
    channel.peer().revalidate().map_err(transport_error)?;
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
        scope.clone(),
    );
    channel
        .send_offer(&offer, &is_retired)
        .map_err(transport_error)?;

    channel
        .confirm_intent(&scope, &is_retired)
        .map_err(transport_error)?;
    let session = {
        let mut credential = Zeroizing::new([0; MAX_CREDENTIAL]);
        let credential = channel
            .receive_credential(&mut credential, &is_retired)
            .map_err(transport_error)?;
        admit_verified_enrollment(store, Arc::clone(channel.peer()), generation, credential)?
    };
    if session.operator != scope.operator() {
        return Err(BindingError::Unauthorized);
    }
    // This runs on the blocking transport worker. Drain ordinary desktop work
    // only after authenticating both ends and the operator, with no store lock.
    let _isolation = tokio::runtime::Handle::current().block_on(session.link.isolate(deadline))?;
    session
        .store
        .check_enrollment_device(&session.device, &session.operator)?;
    if !session.link.try_with_current(&mut || true) {
        return Err(BindingError::Stale);
    }
    channel.admit_device(&is_retired).map_err(transport_error)?;
    let public_key = channel.receive_key(&is_retired).map_err(transport_error)?;
    let enrollment = session.begin(public_key, scope, started)?;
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
