//! Single-process development route. No remote request, persistent user, or published target.
use super::*;
use crate::capability::computer_use::ComputerUseAdmission;
use crate::gateway::desktop_capability::provider::ComputerUseIntent;
use aleph_desktop::shell_auth::enrollment::ENROLLMENT_TIMEOUT;
#[cfg(target_os = "macos")]
use aleph_desktop::shell_auth::identity::LocalKeyConsent as LocalConsent;
#[cfg(target_os = "linux")]
use aleph_desktop::shell_auth::install::LocalInstallConsent as LocalConsent;
use tokio_util::task::TaskTracker;

pub async fn local_consent_check(interactive: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let provider = Arc::new(ComputerUseProvider::bundled(
        exe,
        ComputerUseIntent::default(),
    ));
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + ENROLLMENT_TIMEOUT;
    let workers = TaskTracker::new();
    let result = tokio::select! {
        biased;
        _ = tokio::signal::ctrl_c() => Err("Cancelled by console".to_owned()),
        _ = tokio::time::sleep_until(deadline) => Err("Local authorization timed out".to_owned()),
        result = verify(&provider, interactive, deadline, &cancel, &workers) => result,
    };
    cancel.cancel();
    workers.close();
    workers.wait().await;
    provider
        .shutdown()
        .await
        .map_err(|e| format!("Provider did not shut down cleanly ({e:?})"))?;
    result
}

async fn verify(
    provider: &Arc<ComputerUseProvider>,
    interactive: bool,
    deadline: Instant,
    cancel: &CancellationToken,
    workers: &TaskTracker,
) -> Result<(), String> {
    let call = provider
        .clone()
        .acquire(cancel.clone(), deadline)
        .await
        .map_err(|e| format!("Computer Use Provider unavailable ({e:?})"))?;
    let retired = provider
        .native_retirement(call.generation())
        .ok_or("Provider retired")?;
    let surface = call
        .runtime()
        .isolate_shell_consent()
        .await
        .map_err(|e| format!("Input release failed ({e:?})"))?;
    let enrollment = tokio::select! {
        biased;
        _ = retired.cancelled() => return Err("Provider retired".into()),
        result = LocalConsent::enroll(interactive, surface, cancel.child_token(), workers) => result,
    };
    let host = Arc::new(enrollment.map_err(|err| format!("Local enrollment refused ({err:?})"))?);
    if !interactive {
        return Err("Unexpected silent enrollment".into());
    }
    let sessions = host.verified_sessions().await.map_err(|s| s.as_str())?;
    let [operator] = sessions.as_slice() else {
        return Err("Console identity unavailable".into());
    };
    let requester = operator.binding().operator();
    let ready = ReadyShellHost {
        provider: provider.clone(),
        call,
        host,
    };
    let targets = ready.targets(requester);
    let [target] = targets.as_slice() else {
        return Err("Missing or ambiguous local purpose".into());
    };
    let request = NativeHandoffRequest {
        action_id: Uuid::new_v4().to_string(),
        session_key: operator.session().to_owned(),
        paired_requester: requester.to_owned(),
        origin: NativeOrigin::LocalDevelopment,
        binding: target.binding.clone(),
        operation: target.operation.clone(),
    };
    let pending = prepare_for(&ready, request, deadline, cancel.clone())
        .await
        .map_err(|s| s.as_str())?;
    let mut handoff = pending
        .begin()
        .map_err(|s| s.as_str())?
        .wait()
        .await
        .map_err(|s| s.as_str())?;
    if !handoff.try_release() {
        return Err("Local release refused".into());
    }
    let observed = handoff
        .observe()
        .await
        .ok_or("No independent operation receipt")?;
    let status = observed.publish();
    if status != NativeStatus::Verified {
        return Err(status.as_str().into());
    }
    cancel.cancel();
    if observed.1.is_current() || !ready.targets(requester).is_empty() {
        return Err("Local receipt still live after cancellation".into());
    }
    Ok(())
}
