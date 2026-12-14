use super::*;
use std::time::Duration;

fn session(operator: &str, id: &str) -> OperatorSession {
    OperatorSession::new(HostBinding::new("host-a", operator).unwrap(), id).unwrap()
}

#[test]
fn shell_auth_resolves_only_one_verified_desktop_for_the_bound_operator() {
    let binding = HostBinding::new("host-a", "operator").unwrap();
    let local = session("operator", "session-1");
    let other = session("other", "session-2");
    assert_eq!(
        resolve_operator(&binding, &[other.clone(), local.clone()]),
        Ok(local.clone())
    );
    assert_eq!(
        resolve_operator(&binding, &[other]),
        Err(NativeStatus::NeedsOperator)
    );
    assert_eq!(
        resolve_operator(&binding, &[local, session("operator", "session-3")]),
        Err(NativeStatus::NeedsOperator)
    );
}

#[test]
fn shell_auth_release_cannot_queue_or_be_replayed() {
    let (mut release, waiting) = native_rendezvous();
    assert!(!release.try_release_before(Instant::now() + Duration::from_secs(1)));
    assert!(!waiting.wait(Duration::from_secs(1)));
    assert!(!release.try_release_before(Instant::now() + Duration::from_secs(1)));

    let (mut release, waiting) = native_rendezvous();
    let executing = std::thread::spawn(move || waiting.wait(Duration::from_secs(2)));
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if matches!(
            *release.rendezvous.state.lock().unwrap(),
            RendezvousState::Waiting(_)
        ) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(release.try_release_before(Instant::now() + Duration::from_secs(1)));
    assert!(executing.join().unwrap());
    assert!(!release.try_release_before(Instant::now() + Duration::from_secs(1)));
}

#[test]
fn shell_auth_release_fails_on_contention_and_expiry() {
    let (mut release, waiting) = native_rendezvous();
    let lock = waiting.0.state.lock().unwrap();
    assert!(!release.try_release_before(Instant::now() + Duration::from_secs(1)));
    drop(lock);
    assert!(!release.try_release_before(Instant::now() + Duration::from_secs(1)));
    drop(release);
    assert!(!waiting.wait(Duration::ZERO));

    let (mut release, waiting) = native_rendezvous();
    assert!(!waiting.wait(Duration::ZERO));
    assert!(!release.try_release_before(Instant::now() + Duration::from_secs(1)));
}
