use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

fn fixture(
    action: BindingAction,
    purpose: EnrollmentPurpose,
    expires: Instant,
) -> (
    NativeEnrollmentSelection,
    CancellationToken,
    Arc<AtomicUsize>,
) {
    let intent =
        NativeEnrollmentIntent::new(action, "operator-71".into(), "requester-82".into(), purpose)
            .unwrap();
    let retired = CancellationToken::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let execute = Arc::clone(&calls);
    let selection = NativeEnrollmentSelection {
        choice: Some((
            Review::new(
                &intent,
                "account-93".into(),
                "verified-archive".into(),
                NonZeroU64::new(14).unwrap(),
            ),
            intent,
        )),
        view_closed: CancellationToken::new(),
        reopen: None,
        retired: retired.clone(),
        permit: Arc::new(Mutex::new(Some(Permit {
            retired: retired.clone(),
            retire_on_drop: retired.clone().drop_guard(),
            expires,
            execute: Box::new(move |_| {
                execute.fetch_add(1, Ordering::Relaxed);
                Ok(NonZeroU64::new(27).unwrap())
            }),
        }))),
    };
    (selection, retired, calls)
}

#[test]
fn shell_authority_menu_renders_exact_enroll_inspect_and_revoke_scopes() {
    let expires = Instant::now() + Duration::from_secs(60);
    let (enroll, _, _) = fixture(BindingAction::Enroll, EnrollmentPurpose::Install, expires);
    let (inspect, _, _) = fixture(
        BindingAction::Inspect,
        EnrollmentPurpose::Unlock {
            purpose: "signing-key".into(),
        },
        expires,
    );
    let (revoke, _, _) = fixture(
        BindingAction::Revoke {
            binding_generation: NonZeroU64::new(27).unwrap(),
        },
        EnrollmentPurpose::Login {
            host: "github.com".into(),
            account: "Exact-Account".into(),
            scopes: vec!["read:user".into(), "public_repo".into(), "read:user".into()],
        },
        expires,
    );
    let rendered = format!(
        "{:?}",
        menu(
            aleph_i18n::Locale::En,
            nsh_core::element::reactive::Owner::detached(),
            &[enroll, inspect, revoke],
            |_| {},
            || {},
            || true
        )
        .unwrap()
    );
    for label in [
        "Shell Authority",
        "Enroll binding",
        "Inspect binding",
        "Revoke binding",
        "Operator: operator-71",
        "Requester: requester-82",
        "Local OS account: account-93",
        "Local release SHA-256: verified-archive",
        "Provider generation: 14",
        "Purpose: Software installation",
        "Target: This desktop installation",
        "Purpose: Unlock protected credentials",
        "Credential purpose: signing-key",
        "Purpose: Sign in to GitHub",
        "Target: exact-account at github.com",
        "Scope: public_repo",
        "Scope: read:user",
        "Binding generation: 27",
    ] {
        assert!(rendered.contains(label), "native menu missing {label}");
    }
    assert_eq!(rendered.matches("Binding generation: 27").count(), 1);
    assert_eq!(rendered.matches("Scope: read:user").count(), 1);
}

#[test]
fn shell_authority_menu_selection_is_shared_once_and_hidden_after_use() {
    let (selection, _, calls) = fixture(
        BindingAction::Inspect,
        EnrollmentPurpose::Install,
        Instant::now() + Duration::from_secs(60),
    );
    let second_menu = selection.clone();
    assert!(selection.take(false).is_none());
    let permit = selection.take(true).unwrap();
    assert!(second_menu.take(true).is_none());
    assert!(menu(
        aleph_i18n::Locale::En,
        nsh_core::element::reactive::Owner::detached(),
        &[selection, second_menu],
        |_| {},
        || {},
        || true
    )
    .is_none());
    assert_eq!(permit().unwrap().get(), 27);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn shell_authority_menu_hides_retired_and_expired_offers_and_blocks_stale_clicks() {
    let (retired, cancel, calls) = fixture(
        BindingAction::Enroll,
        EnrollmentPurpose::Install,
        Instant::now() + Duration::from_secs(60),
    );
    let (expired, _, expiry_calls) = fixture(
        BindingAction::Inspect,
        EnrollmentPurpose::Install,
        Instant::now(),
    );
    cancel.cancel();
    assert!(menu(
        aleph_i18n::Locale::En,
        nsh_core::element::reactive::Owner::detached(),
        &[retired.clone(), expired.clone()],
        |_| {},
        || {},
        || true
    )
    .is_none());
    assert!(retired.take(true).is_none());
    assert!(expired.take(true).is_none());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(expiry_calls.load(Ordering::Relaxed), 0);

    let (selected, cancel, calls) = fixture(
        BindingAction::Enroll,
        EnrollmentPurpose::Install,
        Instant::now() + Duration::from_secs(60),
    );
    let permit = selected.take(true).unwrap();
    selected.retire();
    assert!(cancel.is_cancelled());
    assert_eq!(permit(), Err(IdentityError::Retired));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[test]
fn shell_authority_only_reports_to_the_original_local_view() {
    let (selected, retired, _) = fixture(
        BindingAction::Inspect,
        EnrollmentPurpose::Install,
        Instant::now() + Duration::from_secs(60),
    );
    let callback = selected.clone();
    assert!(selected.take(true).unwrap()().is_ok());
    assert!(retired.is_cancelled());
    selected.cancel_offer();
    assert!(callback.can_report(true));
    assert!(!callback.can_report(false));
    selected.retire();
    assert!(!callback.can_report(true));
}

#[test]
fn shell_authority_reopen_requires_a_fresh_exchange_and_a_live_local_view() {
    let (mut old, _, calls) = fixture(
        BindingAction::Inspect,
        EnrollmentPurpose::Install,
        Instant::now() + Duration::from_secs(60),
    );
    let owner = CancellationToken::new();
    let (next, _, fresh_calls) = fixture(
        BindingAction::Enroll,
        EnrollmentPurpose::Install,
        Instant::now() + Duration::from_secs(60),
    );
    old.allow_reopen(owner.clone(), move |_| Ok(vec![next.clone()]));
    assert!(old.take_reopen().is_none());
    let stale = old.clone();
    let pending = old.take(true).unwrap();
    assert!(old.take_reopen().is_none());
    pending().unwrap();
    let reopen = old
        .take_reopen()
        .expect("consumed menu must support explicit reopening");
    assert!(stale.take_reopen().is_none());
    assert!(stale.take(true).is_none());
    let fresh = reopen().unwrap().pop().unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(fresh_calls.load(Ordering::Relaxed), 0);
    fresh.take(true).unwrap()().unwrap();
    assert_eq!(fresh_calls.load(Ordering::Relaxed), 1);
    for close_view in [true, false] {
        let (mut old, cancel, _) = fixture(
            BindingAction::Inspect,
            EnrollmentPurpose::Install,
            Instant::now(),
        );
        cancel.cancel();
        old.allow_reopen(owner.clone(), |_| panic!("stale reopen"));
        let run = old.take_reopen().unwrap();
        if close_view {
            old.retire()
        } else {
            owner.cancel()
        }
        assert!(matches!(run(), Err(IdentityError::Retired)));
    }
}

#[test]
fn retiring_a_menu_drops_the_idle_rendezvous_even_if_a_stale_callback_survives() {
    let (mut old, ended, _) = fixture(
        BindingAction::Inspect,
        EnrollmentPurpose::Install,
        Instant::now(),
    );
    let owner = CancellationToken::new();
    let listener = Arc::new(());
    let held = listener.clone();
    old.allow_reopen(owner.clone(), move |_| {
        let _ = &held;
        panic!("must not reconnect")
    });
    ended.cancel();
    let callback = old.clone();
    assert!(callback.can_reopen());
    old.retire();
    assert_eq!(Arc::strong_count(&listener), 1);
    assert!(!owner.is_cancelled());
    assert!(!callback.can_reopen());
}

#[test]
fn shell_result_lives_through_menu_refresh_and_ends_with_the_window() {
    use nsh_core::element::reactive::{create_root, effect, signal, Owner, Runtime};
    let runtime = Runtime::default();
    let _entry = runtime.enter();
    let active = CancellationToken::new();
    let observed = active.clone();
    let (window, revision) = create_root(|| {
        let revision = signal(0_u32);
        let window = Owner::current();
        effect(move || {
            if revision.get() == 0 {
                let result = observed.clone();
                in_window(window, move || {
                    nsh_core::prelude::cleanup(move || result.cancel())
                });
            }
        });
        revision
    });
    revision.set(1);
    assert!(
        !active.is_cancelled(),
        "refresh cancelled an in-flight menu result"
    );
    window.dispose();
    assert!(active.is_cancelled());
}

#[test]
fn first_window_report_preserves_the_launch_choice_and_ignores_motion() {
    use nsh_core::element::reactive::{create_root, effect, signal, Runtime};
    let runtime = Runtime::default();
    let _entry = runtime.enter();
    let (choice, retired, _) = fixture(
        BindingAction::Inspect,
        EnrollmentPurpose::Install,
        Instant::now() + Duration::from_secs(60),
    );
    let calls = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = calls.clone();
    let callback = choice.clone();
    let (root, state) = create_root(|| {
        let state = signal(None::<(bool, u32)>);
        let visible = menu_visibility(move || state.get().map(|v| v.0));
        let group = std::cell::RefCell::new(vec![callback]);
        effect(move || {
            count.set(count.get() + 1);
            let _ = active_menu(&mut group.borrow_mut(), true, visible.get());
        });
        state
    });
    assert!(!retired.is_cancelled(), "first report not received yet");
    state.set(Some((true, 1)));
    let shown = calls.get();
    state.set(Some((true, 2)));
    assert_eq!(calls.get(), shown, "motion reinstalled the menu");
    assert!(!retired.is_cancelled());
    state.set(Some((false, 2)));
    assert!(retired.is_cancelled());
    root.dispose();
}

#[test]
fn hiding_then_showing_the_window_rejects_the_previous_exchange() {
    let (mut old, ended, _) = fixture(
        BindingAction::Inspect,
        EnrollmentPurpose::Install,
        Instant::now(),
    );
    ended.cancel();
    old.allow_reopen(CancellationToken::new(), |_| panic!("stale callback"));
    let mut group = vec![old.clone()];
    let queued = old.take_reopen().unwrap();
    assert!(!active_menu(&mut group, true, Some(false)));
    assert!(active_menu(&mut group, true, Some(true)));
    assert!(!old.can_report(true));
    assert!(matches!(queued(), Err(IdentityError::Retired)));
    assert!(group[0].can_reopen());
}

#[test]
fn leaving_during_reopen_cancels_before_loading_the_local_credential() {
    let (mut old, ended, _) = fixture(
        BindingAction::Inspect,
        EnrollmentPurpose::Install,
        Instant::now(),
    );
    let leave = old.clone();
    let (ready, wait) = std::sync::mpsc::channel();
    let (resume, go) = std::sync::mpsc::channel();
    old.allow_reopen(CancellationToken::new(), move |attempt| {
        ready.send(()).unwrap();
        go.recv().unwrap();
        assert!(attempt.is_cancelled(), "transport survived view departure");
        Err(IdentityError::Retired)
    });
    ended.cancel();
    let action = old.take_reopen().unwrap();
    let running = std::thread::spawn(action);
    wait.recv().unwrap();
    let parked = old.park();
    old.retire();
    resume.send(()).unwrap();
    assert!(matches!(
        running.join().unwrap(),
        Err(IdentityError::Retired)
    ));
    assert!(!leave.can_report(true));
    let returned = parked.expect("the launch survives a cancelled exchange");
    assert!(returned.take(true).is_none());
    assert!(returned.take_reopen().is_some());
}

#[test]
fn returning_local_keeps_only_the_right_to_request_a_fresh_exchange() {
    let (mut old, _, calls) = fixture(
        BindingAction::Enroll,
        EnrollmentPurpose::Install,
        Instant::now() + Duration::from_secs(60),
    );
    let owner = CancellationToken::new();
    old.allow_reopen(owner.clone(), |_| Err(IdentityError::PlatformUnavailable));
    let returned = old.park().unwrap();
    assert!(!old.can_report(true));
    assert!(old.take_reopen().is_none());
    assert!(old.take(true).is_none() && returned.take(true).is_none());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(returned.can_reopen());
    owner.cancel();
    assert!(returned.take_reopen().is_none());
}

#[test]
fn protected_store_recovery_requires_a_new_explicit_exchange() {
    let mut group = NativeEnrollmentSelection::after_ready(Err(IdentityError::AccountUnverified))
        .expect("only a new request should remain");
    let owner = CancellationToken::new();
    let (fresh, _, calls) = fixture(
        BindingAction::Inspect,
        EnrollmentPurpose::Install,
        Instant::now() + Duration::from_secs(60),
    );
    let retry = &mut group[0];
    retry.allow_reopen(owner.clone(), move |_| Ok(vec![fresh.clone()]));
    assert!(retry.take(true).is_none());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let new = retry.take_reopen().unwrap()().unwrap();
    new[0].take(true).unwrap()().unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    owner.cancel();
    assert!(retry.take_reopen().is_none());
    assert!(NativeEnrollmentSelection::after_ready(Err(IdentityError::InvalidProof)).is_err());
    assert!(NativeEnrollmentSelection::after_ready(Err(IdentityError::Retired)).is_err());
    let unlock = NativeEnrollmentSelection::check_unlock;
    assert_eq!(unlock(false, Instant::now()), Err(IdentityError::Retired));
    let expired =
        NativeEnrollmentSelection::after_ready(unlock(true, Instant::now()).map(|_| vec![]))
            .expect("a late unlock permits only a new exchange");
    assert!(expired[0].take(true).is_none());
}

#[test]
fn shell_guided_actor_scope_retires_private_selection() {
    let (selection, retired, launches) = fixture(
        BindingAction::Enroll,
        EnrollmentPurpose::Install,
        Instant::now() + Duration::from_secs(30),
    );
    retired.cancel();
    assert!(selection.take(true).is_none());
    assert_eq!(launches.load(Ordering::SeqCst), 0);
}
