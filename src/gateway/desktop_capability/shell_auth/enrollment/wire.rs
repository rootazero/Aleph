use super::{admit_verified_enrollment, EnrollmentGeneration};
use crate::capability::computer_use::ComputerUseAdmission;
use crate::gateway::security::store::{Binding, BindingError, SecurityStore};
use aleph_desktop::shell_auth::enrollment::{
    BindingAction, EnrollmentChannel, EnrollmentOffer, LocalShellHost, NativeEnrollmentIntent,
    RestrictedShellCatalog, ENROLLMENT_TIMEOUT, MAX_CREDENTIAL,
};
use aleph_desktop::shell_auth::identity::IdentityError;
use aleph_desktop::shell_auth::{HostBinding, OperatorSession};
use std::sync::Arc;
use std::time::Instant;
use zeroize::Zeroizing;

/// Admit one Core-selected scope on the launcher-authenticated connection.
/// The channel owns the endpoint and original deadline through commit.
pub async fn admit_local_enrollment(
    store: Arc<SecurityStore>,
    channel: EnrollmentChannel,
    host: Arc<LocalShellHost>,
    catalog: Arc<dyn RestrictedShellCatalog>,
) -> Result<(), BindingError> {
    let _cancel_waiter = channel.cancel_on_drop();
    let retired = channel
        .peer()
        .enrollment_lifetime()
        .map_err(transport_error)?;
    let _retire = retired.clone().drop_guard();
    let scope = catalog.scope(channel.peer()).map_err(transport_error)?;
    let provider = crate::config::live_apply::computer_use_provider().ok_or(BindingError::Stale)?;
    let attached: Arc<dyn aleph_desktop::platform::ShellAuthCapability> = host.clone();
    if !provider
        .shell_host
        .as_ref()
        .is_some_and(|h| Arc::ptr_eq(h, &attached))
    {
        return Err(BindingError::Unauthorized);
    }
    // A bundled provider may still be cold when its private launcher connects.
    let pin = provider
        .clone()
        .acquire(retired.clone(), channel.deadline().into())
        .await
        .map_err(|_| BindingError::Stale)?;
    let generation_retired = provider
        .native_retirement(pin.generation())
        .ok_or(BindingError::Stale)?;
    let generation = EnrollmentGeneration {
        call: pin.clone(),
        retired: generation_retired.clone(),
    };
    let database = store.clone();
    let intent = scope.clone();
    let (binding, channel) =
        tokio::task::spawn_blocking(move || run(database, channel, intent, generation))
            .await
            .map_err(|_| BindingError::Stale)??;
    if matches!(scope.clone().into_scope().0, BindingAction::Revoke { .. }) {
        return Ok(());
    }
    let peer = channel.peer();
    let identity = HostBinding::new(
        &format!("local-{}", binding.generation),
        &binding.operator_id,
    )
    .and_then(|b| b.with_identity(binding.key.installation, &binding.os_account_incarnation))
    .and_then(|b| OperatorSession::new(b, peer.session()))
    .ok_or(BindingError::Unauthorized)?;
    let operations = catalog
        .connect(
            peer.clone(),
            &identity,
            &binding.key.requester,
            retired.clone(),
        )
        .map_err(transport_error)?;
    store.check_shell_binding(&binding)?;
    if generation_retired.is_cancelled() {
        return Err(BindingError::Stale);
    }
    let original = binding.clone();
    let database = store.clone();
    host.activate(
        &channel,
        scope,
        identity,
        operations,
        retired.clone(),
        move || database.check_shell_binding(&original).is_ok(),
    )
    .map_err(transport_error)?;
    // This task owns the channel and generation until the original binding retires.
    // The Shell account transaction also checks that exact generation at every effect.
    loop {
        tokio::select! {
            _ = generation_retired.cancelled() => break,
            _ = retired.cancelled() => break,
            _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {
                let store = store.clone();
                let binding = binding.clone();
                let peer = peer.clone();
                tokio::task::spawn_blocking(move || {
                    peer.revalidate().map_err(transport_error)?;
                    store.check_shell_binding(&binding)
                }).await.map_err(|_| BindingError::Stale)??;
            }
        }
    }
    drop(pin);
    Ok(())
}

fn run(
    store: Arc<SecurityStore>,
    mut channel: EnrollmentChannel,
    scope: NativeEnrollmentIntent,
    generation: EnrollmentGeneration,
) -> Result<(Binding, EnrollmentChannel), BindingError> {
    let deadline = channel.deadline();
    let started = deadline
        .checked_sub(ENROLLMENT_TIMEOUT)
        .ok_or(BindingError::Stale)?;
    if Instant::now() >= deadline {
        return Err(BindingError::Stale);
    }
    channel.peer().revalidate().map_err(transport_error)?;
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
    Ok((binding, channel))
}

fn transport_error(error: IdentityError) -> BindingError {
    match error {
        IdentityError::Retired => BindingError::Stale,
        _ => BindingError::Unauthorized,
    }
}
