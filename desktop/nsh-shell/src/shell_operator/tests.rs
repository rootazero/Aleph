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
        review: Review::new(
            &intent,
            "account-93".into(),
            "verified-archive".into(),
            NonZeroU64::new(14).unwrap(),
        ),
        intent,
        view_closed: CancellationToken::new(),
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
        menu(&[enroll, inspect, revoke], || {}, || true).unwrap()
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
    let permit = selection.take().unwrap();
    assert!(second_menu.take().is_none());
    assert!(menu(&[selection, second_menu], || {}, || true).is_none());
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
    assert!(menu(&[retired.clone(), expired.clone()], || {}, || true).is_none());
    assert!(retired.take().is_none());
    assert!(expired.take().is_none());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(expiry_calls.load(Ordering::Relaxed), 0);

    let (selected, cancel, calls) = fixture(
        BindingAction::Enroll,
        EnrollmentPurpose::Install,
        Instant::now() + Duration::from_secs(60),
    );
    let permit = selected.take().unwrap();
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
    assert!(selected.take().unwrap()().is_ok());
    assert!(retired.is_cancelled());
    selected.cancel_offer();
    assert!(callback.can_report(true));
    assert!(!callback.can_report(false));
    selected.retire();
    assert!(!callback.can_report(true));
}
