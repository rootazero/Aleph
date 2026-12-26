use super::{admit_verified_enrollment, EnrollmentGeneration, LocalEnrollmentSession};
use crate::gateway::security::store::{Binding, BindingError, SecurityStore};
use crate::gateway::security::{
    store::{BindingKey, Purpose, UserStatus},
    GatewayAuthorization,
};
use aleph_desktop::shell_auth::enrollment::{
    EnrollmentChannel, EnrollmentOffer, NativeEnrollmentIntent, ENROLLMENT_TIMEOUT, MAX_CREDENTIAL,
    MAX_ENROLLMENT_CHOICES,
};
use aleph_desktop::shell_auth::identity::IdentityError;
use aleph_desktop::{
    platform::ShellAuthCapability,
    shell_auth::{enrollment::BindingAction, NativeTarget, OperatorSession},
};
use std::sync::Arc;
use std::time::Instant;
use zeroize::Zeroizing;

pub async fn admit_local_enrollment(
    authorization: GatewayAuthorization,
    channel: EnrollmentChannel,
    lifetime: Arc<super::EnrollmentLifetime>,
) -> Result<Binding, BindingError> {
    let store = authorization.store.ok_or(BindingError::Unauthorized)?;
    let devices = authorization.devices.ok_or(BindingError::Unauthorized)?;
    if !Arc::ptr_eq(&store, devices.store()) {
        return Err(BindingError::Unauthorized);
    }
    let cancel_waiter = channel.cancel_on_drop();
    tokio::task::spawn_blocking(move || run(store, channel, lifetime))
        .await
        .map_err(|_| BindingError::Stale)
        .and_then(|result| {
            if result.is_ok() {
                cancel_waiter.disarm();
            }
            result
        })
}

struct Choice {
    intent: NativeEnrollmentIntent,
    target: Option<NativeTarget>,
}

fn unique_session<'a>(
    sessions: &'a [OperatorSession],
    link: &str,
    operator: &str,
) -> Result<&'a OperatorSession, BindingError> {
    match sessions {
        [session] if session.session() == link && session.binding().operator() == operator => {
            Ok(session)
        }
        _ => Err(BindingError::Unauthorized),
    }
}

fn choices(
    session: &LocalEnrollmentSession,
    issuer: Option<&dyn ShellAuthCapability>,
    operator: &OperatorSession,
    account: &str,
) -> Result<Vec<Choice>, BindingError> {
    let mut choices = Vec::new();
    if let Some((installation, owner)) = operator.binding().identity() {
        if owner != account {
            return Err(BindingError::Unauthorized);
        }
        for binding in session
            .store
            .operator_bindings(installation, &session.operator, account)?
        {
            let generation = binding
                .generation
                .try_into()
                .map_err(|_| BindingError::Stale)?;
            for action in [
                BindingAction::Inspect,
                BindingAction::Revoke {
                    binding_generation: generation,
                },
            ] {
                let intent = NativeEnrollmentIntent::new(
                    action,
                    session.operator.clone(),
                    binding.key.requester.clone(),
                    binding.key.purpose.clone().enrollment(),
                )
                .ok_or(BindingError::Unauthorized)?;
                choices.push(Choice {
                    intent,
                    target: None,
                });
            }
        }
    }
    let Some(issuer) = issuer else {
        session
            .store
            .check_enrollment_device(&session.device, &session.operator)?;
        return Ok(choices);
    };
    let management = choices.len();
    'users: for user in session
        .store
        .list_users()?
        .into_iter()
        .filter(|u| u.status == UserStatus::Active)
    {
        let targets = issuer.targets(&user.user_id);
        if targets.len() > MAX_ENROLLMENT_CHOICES {
            choices.truncate(management);
            break;
        }
        for target in targets {
            if &target.binding != operator.binding()
                || !target.valid()
                || target.approval_summary().is_none()
            {
                continue;
            }
            let purpose = Purpose::for_target(&target);
            if let Some((installation, _)) = target.binding.identity() {
                let key = BindingKey {
                    installation,
                    requester: user.user_id.clone(),
                    purpose: purpose.clone(),
                };
                if !session.store.can_enroll(&key, &session.operator)? {
                    continue;
                }
            }
            let intent = NativeEnrollmentIntent::new(
                BindingAction::Enroll,
                session.operator.clone(),
                user.user_id.clone(),
                purpose.enrollment(),
            )
            .ok_or(BindingError::Unauthorized)?;
            if choices.len() == MAX_ENROLLMENT_CHOICES || choices.iter().any(|c| c.intent == intent)
            {
                choices.truncate(management);
                break 'users;
            }
            choices.push(Choice {
                intent,
                target: Some(target),
            });
        }
    }
    session
        .store
        .check_enrollment_device(&session.device, &session.operator)?;
    Ok(choices)
}

fn run(
    store: Arc<SecurityStore>,
    mut channel: EnrollmentChannel,
    lifetime: Arc<super::EnrollmentLifetime>,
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
    let issuer = provider.shell_host.as_ref();
    let install = issuer.and_then(|host| host.install_host());
    #[cfg(target_os = "macos")]
    if issuer.is_none() && !store.has_local_bindings(channel.peer().account(), None)? {
        return Err(BindingError::Unauthorized);
    }
    #[cfg(target_os = "macos")]
    {
        if !provider.snapshot().intent.enabled {
            return Err(BindingError::Stale);
        }
        channel
            .signal_reopen_available(&|| lifetime.retired.is_cancelled())
            .map_err(transport_error)?;
    }
    let generation = EnrollmentGeneration::acquire(&provider);
    #[cfg(target_os = "macos")]
    let generation = generation.or_else(|error| {
        let lease = provider.cold_management().ok_or(error)?;
        Ok::<_, BindingError>(EnrollmentGeneration {
            retired: lease.retired.clone(),
            call: super::EnrollmentCall::Management(lease),
        })
    });
    let generation = generation?;
    let revision_retired = generation.retired.clone();
    let is_retired = || revision_retired.is_cancelled();
    let exact_generation = generation.call.generation();
    match issuer {
        Some(_) if install.is_some() => channel.signal_install_ready(&is_retired),
        Some(_) => channel.signal_local_ready(&is_retired),
        #[cfg(target_os = "macos")]
        None => channel.signal_management_ready(&is_retired),
        #[cfg(not(target_os = "macos"))]
        None => return Err(BindingError::Unauthorized),
    }
    .map_err(transport_error)?;
    let mut session = {
        let mut credential = Zeroizing::new([0; MAX_CREDENTIAL]);
        let credential = channel
            .receive_credential(&mut credential, &is_retired)
            .map_err(transport_error)?;
        admit_verified_enrollment(store, Arc::clone(channel.peer()), generation, credential)?
    };
    let runtime = tokio::runtime::Handle::current();
    let preview = if let Some(host) = install {
        let mut binding =
            aleph_desktop::shell_auth::HostBinding::new("localhost", &session.operator)
                .ok_or(BindingError::Unauthorized)?;
        if let Some(public) = channel
            .existing_installation(&is_retired)
            .map_err(transport_error)?
        {
            let installation = ring::digest::digest(&ring::digest::SHA256, &public);
            binding = binding
                .with_identity(
                    installation.as_ref().try_into().expect("SHA-256"),
                    channel.peer().account(),
                )
                .ok_or(BindingError::Unauthorized)?;
        }
        let operator = OperatorSession::new(binding, channel.peer().session())
            .ok_or(BindingError::Unauthorized)?;
        Some(host.preview(&channel, operator).map_err(transport_error)?)
    } else {
        None
    };
    let issuer = preview.as_ref().or(issuer);
    let operator = match issuer {
        Some(issuer) => {
            let sessions = runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = session.link.cancelled() => Err(BindingError::Stale),
                    _ = tokio::time::sleep_until(deadline.into()) => Err(BindingError::Stale),
                    result = issuer.verified_sessions() => result.map_err(|_| BindingError::Unauthorized),
                }
            })?;
            unique_session(&sessions, channel.peer().session(), &session.operator)?.clone()
        }
        #[cfg(target_os = "macos")]
        None => {
            if !session
                .store
                .has_local_bindings(channel.peer().account(), Some(&session.operator))?
            {
                return Err(BindingError::Unauthorized);
            }
            channel.admit_device(&is_retired).map_err(transport_error)?;
            let public = channel.receive_key(&is_retired).map_err(transport_error)?;
            channel.peer().revalidate().map_err(transport_error)?;
            let installation = ring::digest::digest(&ring::digest::SHA256, &public);
            let binding =
                aleph_desktop::shell_auth::HostBinding::new("localhost", &session.operator)
                    .and_then(|b| {
                        b.with_identity(
                            installation.as_ref().try_into().expect("SHA-256"),
                            channel.peer().account(),
                        )
                    })
                    .ok_or(BindingError::Unauthorized)?;
            OperatorSession::new(binding, channel.peer().session())
                .ok_or(BindingError::Unauthorized)?
        }
        #[cfg(not(target_os = "macos"))]
        None => return Err(BindingError::Unauthorized),
    };
    let offered = choices(
        &session,
        issuer.map(AsRef::as_ref),
        &operator,
        channel.peer().account(),
    )?;
    let mut intents = offered.iter().map(|choice| choice.intent.clone());
    let offer = EnrollmentOffer::new(
        channel.peer(),
        exact_generation
            .try_into()
            .map_err(|_| BindingError::Stale)?,
        intents.next().ok_or(BindingError::Unauthorized)?,
    )
    .with_choices(intents.collect())
    .map_err(transport_error)?;
    channel.peer().revalidate().map_err(transport_error)?;
    channel
        .send_offer(&offer, &is_retired)
        .map_err(transport_error)?;
    let scope = channel
        .receive_selection(&offer, &is_retired)
        .map_err(transport_error)?;
    let choice = offered
        .into_iter()
        .find(|c| c.intent == scope)
        .ok_or(BindingError::Unauthorized)?;
    let (action, requester, _) = scope.clone().into_scope();
    if (action == BindingAction::Enroll) != choice.target.is_some() {
        return Err(BindingError::Unauthorized);
    }
    match &mut session.link.source {
        super::PeerSource::Live { selected, .. } => {
            *selected = Some(Box::new(super::SelectedOperator {
                lifetime,
                authority: match issuer {
                    Some(issuer) => super::SelectionAuthority::Catalog {
                        issuer: Arc::clone(issuer),
                        session: operator.clone(),
                        requester: requester.clone(),
                        enrollment_target: choice.target.as_ref().map(|t| t.operation.clone()),
                    },
                    #[cfg(target_os = "macos")]
                    None if action != BindingAction::Enroll => {
                        super::SelectionAuthority::ExistingInstallation(
                            operator
                                .binding()
                                .identity()
                                .ok_or(BindingError::Unauthorized)?
                                .0,
                        )
                    }
                    None => return Err(BindingError::Unauthorized),
                },
            }));
        }
        #[cfg(test)]
        super::PeerSource::Fixture(_) => return Err(BindingError::Unauthorized),
    }
    let current = || {
        if is_retired() || Instant::now() >= deadline {
            return false;
        }
        let Some(target) = &choice.target else {
            return true;
        };
        let Some(issuer) = issuer else {
            return false;
        };
        let mut candidates = issuer
            .targets(&requester)
            .into_iter()
            .filter(|t| Purpose::for_target(t) == Purpose::for_target(target));
        candidates.next().as_ref() == Some(target) && candidates.next().is_none()
    };
    // This runs on the blocking transport worker. Drain ordinary desktop work
    // only after authenticating both ends and the operator, with no store lock.
    let isolation = runtime.block_on(session.link.isolate(deadline))?;
    session
        .store
        .check_enrollment_device(&session.device, &session.operator)?;
    let surface = aleph_desktop::platform::EnrollmentSurface::new(
        isolation.clone(),
        session.link.retired.clone(),
        revision_retired.clone(),
        deadline,
    );
    let owner = Arc::downgrade(&surface);
    let mut pending = Some(surface);
    if !current()
        || !session.link.try_with_current(&mut || {
            pending.take().is_some_and(|surface| {
                #[cfg(target_os = "macos")]
                {
                    channel.protect_signing(surface).is_ok()
                }
                #[cfg(not(target_os = "macos"))]
                {
                    issuer.is_some_and(|issuer| {
                        issuer
                            .protect_enrollment(&operator, channel.peer().connection(), surface)
                            .is_ok()
                    })
                }
            })
        })
        || pending.is_some()
    {
        return Err(BindingError::Stale);
    }
    let stopped = || is_retired() || owner.strong_count() == 0;
    channel.admit_device(&stopped).map_err(transport_error)?;
    let public_key = channel.receive_key(&stopped).map_err(transport_error)?;
    if operator.binding().identity().is_some_and(|(expected, _)| {
        ring::digest::digest(&ring::digest::SHA256, &public_key).as_ref() != expected
    }) || !current()
    {
        return Err(BindingError::Stale);
    }
    let store = session.store.clone();
    let enrollment = session.begin(public_key, scope.clone(), started)?;
    channel
        .send_challenge(enrollment.challenge(), &stopped)
        .map_err(transport_error)?;
    let binding = enrollment.finish(|link| {
        let proof = channel
            .receive_proof(&|| stopped() || link.is_retired())
            .map_err(transport_error)?;
        if !current() {
            return Err(BindingError::Stale);
        }
        Ok(proof)
    })?;
    // The store owns the committed result even if the host loses its receipt.
    if let Some(generation) = std::num::NonZeroU64::new(binding.generation) {
        if channel.acknowledge_commit(generation).is_ok() {
            if let Some(host) = install.filter(|_| !matches!(action, BindingAction::Revoke { .. }))
            {
                channel.finish_signing();
                let bound = operator
                    .binding()
                    .clone()
                    .with_identity(binding.key.installation, channel.peer().account())
                    .ok_or(BindingError::Unauthorized)?;
                let verified = OperatorSession::new(bound, channel.peer().session())
                    .ok_or(BindingError::Unauthorized)?;
                let original = binding.clone();
                host.activate(channel, scope, verified, move || {
                    !revision_retired.is_cancelled() && store.check_shell_binding(&original).is_ok()
                })
                .map_err(transport_error)?;
            }
        }
    }
    Ok(binding)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_desktop::shell_auth::HostBinding;

    #[test]
    fn local_enrollment_requires_one_live_session_matching_the_private_link() {
        let binding = HostBinding::new("desktop", "operator").unwrap();
        let operator = OperatorSession::new(binding, "login-17").unwrap();
        let one = std::slice::from_ref(&operator);
        assert!(unique_session(one, "login-17", "operator").is_ok());
        assert!(unique_session(one, "login-18", "operator").is_err());
        assert!(unique_session(one, "login-17", "other").is_err());
        assert!(unique_session(&[], "login-17", "operator").is_err());
        assert!(unique_session(&[operator.clone(), operator], "login-17", "operator").is_err());
    }
}

fn transport_error(error: IdentityError) -> BindingError {
    match error {
        IdentityError::Retired => BindingError::Stale,
        _ => BindingError::Unauthorized,
    }
}
