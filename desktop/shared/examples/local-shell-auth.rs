//! Development-only, console-bound hardware key use. No Gateway registration.
#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("macOS Secure Enclave required");
    std::process::exit(2);
}

#[cfg(target_os = "macos")]
#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    use aleph_desktop::{
        platform::ShellAuthCapability,
        shell_auth::{identity::LocalKeyConsent, resolve_operator, Observation},
    };
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    use tokio_util::sync::CancellationToken;
    let interactive = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [flag] if flag == "--authorize-once" => true,
        [flag] if flag == "--non-interactive" => false,
        _ => {
            eprintln!("Expected --authorize-once or --non-interactive");
            return 2.into();
        }
    };
    let gate = Arc::new(tokio::sync::RwLock::new(()));
    let isolation = Arc::new(gate.write_owned().await);
    let retired = CancellationToken::new();
    let _retire = retired.clone().drop_guard();
    let deadline = Instant::now() + Duration::from_secs(60);
    let unexpected = std::cell::Cell::new(false);
    let run = async {
        let host = LocalKeyConsent::enroll(interactive, isolation.clone(), retired.clone())
            .await
            .map_err(|e| {
                eprintln!("enrollment declined or unavailable ({e:?})");
            })
            .ok()?;
        if !interactive {
            unexpected.set(true);
            return None;
        }
        let sessions = host.verified_sessions().await.ok()?;
        let [session] = sessions.as_slice() else {
            return None;
        };
        let requester = session.binding().operator();
        let targets = host.targets(requester);
        let [target] = targets.as_slice() else {
            return None;
        };
        let operator = resolve_operator(&target.binding, &sessions).ok()?;
        if !matches!(host.observe(target).await, Observation::Absent) {
            return None;
        }
        let mut consent = None;
        let cancel = CancellationToken::new();
        let _cancel = cancel.clone().drop_guard();
        if !host.try_with_operator(&operator, requester, &target.operation, &mut || {
            consent = Some(host.begin_consent(
                &operator,
                &target.operation,
                isolation.clone(),
                cancel.clone(),
                retired.clone(),
            ));
            true
        }) {
            return None;
        }
        let mut release = consent?.await.ok()?;
        if !host.try_with_operator(&operator, requester, &target.operation, &mut || {
            release.try_release_before(deadline)
        }) {
            return None;
        }
        let Observation::Present(proof) = host.observe(target).await else {
            return None;
        };
        if !host.try_with_operator(&operator, requester, &target.operation, &mut || {
            target.verifies(&proof) && proof.is_current()
        }) {
            return None;
        }
        retired.cancel();
        (host.targets(requester).is_empty() && !proof.is_current()).then_some(())
    };
    if matches!(
        tokio::time::timeout_at(deadline.into(), run).await,
        Ok(Some(()))
    ) {
        println!("local-key-proof verified and retired");
        0.into()
    } else if unexpected.get() {
        eprintln!("unexpected silent enrollment");
        3.into()
    } else {
        eprintln!("no verified proof");
        1.into()
    }
}
