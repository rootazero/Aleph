use super::*;
use serde_json::json;

fn label(s: &str) -> TargetLabel {
    TargetLabel::new(s).unwrap()
}

#[test]
fn host_targets_must_match_the_approved_binding_and_fresh_observation() {
    let target = NativeTarget {
        binding: plan().binding.clone(),
        operation: NativeRequest::Install(Box::new(plan())),
    };
    assert!(target.valid());
    let mut changed = target.clone();
    changed.binding = HostBinding::new("other", "operator").unwrap();
    assert!(!changed.valid());
    assert!(!target.verifies(&verified_unlock()));
    assert!(target.verifies(&installed(plan())));
    let mut different = plan();
    different.package.scripts.push([7; 32]);
    assert!(!target.verifies(&installed(different)));
}

fn local_session() -> OperatorSession {
    let binding = HostBinding::new("local", "alice")
        .unwrap()
        .with_identity([1; 32], "alice-incarnation")
        .unwrap();
    OperatorSession::new(binding, "login-1").unwrap()
}

fn unlock_target() -> NativeTarget {
    NativeTarget {
        binding: local_session().binding().clone(),
        operation: NativeRequest::Unlock {
            purpose: label("fixture"),
        },
    }
}

pub(super) fn released(
    target: &NativeTarget,
    operator: &OperatorSession,
) -> ReleasedProtectedOperation {
    let deadline = Instant::now() + Duration::from_secs(5);
    let (release, waiting) = target
        .protected_rendezvous(operator, deadline, Default::default(), Default::default())
        .unwrap();
    deliver(release, waiting, deadline)
}

fn deliver(
    mut release: NativeRelease,
    waiting: WaitingProtectedOperation,
    deadline: Instant,
) -> ReleasedProtectedOperation {
    let waiter = std::thread::spawn(move || waiting.wait());
    while !release.is_waiting() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(release.try_release_before(deadline));
    assert!(!release.try_release_before(deadline));
    waiter.join().unwrap().unwrap()
}

#[test]
fn cancelling_while_the_sender_holds_release_wakes_the_key_worker() {
    let deadline = Instant::now() + Duration::from_secs(4);
    let cancel = tokio_util::sync::CancellationToken::new();
    let (release, waiting) = unlock_target()
        .protected_rendezvous(
            &local_session(),
            deadline,
            cancel.clone(),
            Default::default(),
        )
        .unwrap();
    let (done, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _ = done.send(waiting.wait().is_none());
    });
    while !release.is_waiting() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    cancel.cancel();
    let closed = rx.recv_timeout(Duration::from_secs(1));
    drop(release);
    worker.join().unwrap();
    assert_eq!(closed, Ok(true));
}

#[cfg(all(target_os = "macos", feature = "local-shell-auth"))]
#[test]
fn retiring_local_authority_invalidates_the_already_delivered_proof() {
    let deadline = Instant::now() + Duration::from_secs(3);
    let (mut release, mut wait) = unlock_target()
        .protected_rendezvous(
            &local_session(),
            deadline,
            Default::default(),
            Default::default(),
        )
        .unwrap();
    let owner = tokio_util::sync::CancellationToken::new();
    let active = owner.clone();
    wait.bind_console(&mut release, move || !active.is_cancelled());
    let proof = finish_unlock(deliver(release, wait, deadline));
    assert!(proof.is_current());
    owner.cancel();
    assert!(!proof.is_current());
    assert!(!unlock_target().verifies(&proof));
}

fn verified_unlock() -> NativeProof {
    finish_unlock(released(&unlock_target(), &local_session()))
}

fn finish_unlock(released: ReleasedProtectedOperation) -> NativeProof {
    let operator = local_session();
    let purpose = label("fixture");
    let authentication = ProtectedKeyAuthentication {
        operator: &operator,
        purpose: &purpose,
        reauthenticated_at: Instant::now(),
    };
    released
        .use_protected_key(
            &authentication,
            live,
            |approved| approved == &purpose,
            || {
                let now = Instant::now();
                Some(ProtectedKeyReadback {
                    operator: &operator,
                    purpose: &purpose,
                    used_at: now,
                    plaintext_fallback: false,
                })
            },
        )
        .unwrap()
}

fn live(action: &mut dyn FnMut() -> bool) -> bool {
    action()
}

#[test]
fn unlock_evidence_cannot_cross_hosts_accounts_or_purposes() {
    let target = unlock_target();
    let proof = verified_unlock();
    assert!(target.verifies(&proof));
    assert_eq!(
        unlock_target().preflight(Observation::Present(proof)),
        std::ops::ControlFlow::Break(NativeStatus::Unknown)
    );
    let proof = verified_unlock();
    for (host, user) in [("other", "alice"), ("local", "bob")] {
        let mut changed = target.clone();
        changed.binding = HostBinding::new(host, user).unwrap();
        assert!(!changed.verifies(&proof));
    }
    let mut different = target;
    different.operation = NativeRequest::Unlock {
        purpose: label("other"),
    };
    assert!(!different.verifies(&proof));
}

#[test]
fn unlock_requires_current_session_and_fresh_protected_key_use() {
    let target = unlock_target();
    let operator = local_session();
    let changed_session = OperatorSession::new(operator.binding().clone(), "login-2").unwrap();
    let started_earlier = Instant::now() - Duration::from_secs(1);
    for failure in [
        "session",
        "purpose",
        "authentication",
        "use",
        "future",
        "fallback",
    ] {
        let released = released(&target, &operator);
        let purpose = label(if failure == "purpose" {
            "other"
        } else {
            "fixture"
        });
        let authentication = ProtectedKeyAuthentication {
            operator: &operator,
            purpose: &purpose,
            reauthenticated_at: if failure == "authentication" {
                started_earlier
            } else {
                Instant::now()
            },
        };
        let used = std::cell::Cell::new(false);
        let proof = released.use_protected_key(
            &authentication,
            live,
            |_| {
                used.set(true);
                true
            },
            || {
                let now = Instant::now();
                Some(ProtectedKeyReadback {
                    operator: if failure == "session" {
                        &changed_session
                    } else {
                        &operator
                    },
                    purpose: &purpose,
                    used_at: match failure {
                        "use" => started_earlier,
                        "future" => now + Duration::from_secs(1),
                        _ => now,
                    },
                    plaintext_fallback: failure == "fallback",
                })
            },
        );
        assert!(proof.is_none(), "{failure}");
        assert_eq!(used.get(), !matches!(failure, "authentication" | "purpose"));
    }
}

#[test]
fn protected_use_never_crosses_revocation_or_an_unreleased_rendezvous() {
    let target = unlock_target();
    let operator = local_session();
    let purpose = label("fixture");
    let deadline = Instant::now() + Duration::from_secs(5);
    let cancel = tokio_util::sync::CancellationToken::new();
    let retired = tokio_util::sync::CancellationToken::new();
    let create = || {
        target
            .protected_rendezvous(&operator, deadline, cancel.clone(), retired.clone())
            .unwrap()
    };
    let (mut release, waiting) = create();
    assert!(!release.try_release_before(deadline));
    assert!(waiting.wait().is_none());
    let (release, waiting) = create();
    drop(release);
    assert!(waiting.wait().is_none());
    let (release, waiting) = create();
    let released = deliver(release, waiting, deadline);
    let authentication = ProtectedKeyAuthentication {
        operator: &operator,
        purpose: &purpose,
        reauthenticated_at: Instant::now(),
    };
    cancel.cancel();
    assert!(released
        .use_protected_key(
            &authentication,
            live,
            |_| panic!("revoked use"),
            || panic!("revoked readback")
        )
        .is_none());
    assert!(matches!(
        target.protected_rendezvous(&operator, deadline, cancel, retired),
        Err(NativeStatus::Denied)
    ));
}

#[test]
fn only_confirmed_absence_allows_a_new_operation() {
    use std::ops::ControlFlow::{Break, Continue};
    let target = NativeTarget {
        binding: plan().binding.clone(),
        operation: NativeRequest::Install(Box::new(plan())),
    };
    assert_eq!(
        target.preflight(Observation::Unknown),
        Break(NativeStatus::Unknown)
    );
    assert_eq!(target.preflight(Observation::Absent), Continue(()));
    assert_eq!(
        target.preflight(Observation::Present(installed(plan()))),
        Break(NativeStatus::Verified)
    );
    let mut different = plan();
    different.package.version = label("1.3");
    assert_eq!(
        target.preflight(Observation::Present(installed(different))),
        Break(NativeStatus::Unknown)
    );
}

fn plan() -> InstallPlan {
    let package = |name: &str| Artifact {
        name: label(name),
        version: label("1.2"),
        digest: [2; 32],
        scripts: vec![[3; 32]],
    };
    InstallPlan {
        binding: HostBinding::new("host", "operator").unwrap(),
        installer: [1; 32],
        destination: label("system-volume"),
        privileges: InstallPrivileges::System,
        source: label("vendor"),
        trust: PackageTrust::Signed([4; 32]),
        package: package("fixture"),
        dependencies: vec![package("library")],
    }
}

fn installed(plan: InstallPlan) -> NativeProof {
    let mut readback = inventory();
    readback.packages[1] = plan.package.clone();
    plan.installed_proof(&readback)
        .unwrap_or_else(|| panic!("incomplete installation"))
}

#[cfg(all(target_os = "linux", feature = "local-shell-auth"))]
#[test]
fn retired_development_inventory_is_no_longer_a_valid_receipt() {
    let plan = plan();
    let target = NativeTarget {
        binding: plan.binding.clone(),
        operation: NativeRequest::Install(Box::new(plan.clone())),
    };
    let mut proof = installed(plan);
    let NativeProof::Installed(verified) = &mut proof else {
        panic!()
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    verified.temporary = Some(cancel.clone());
    assert!(target.verifies(&proof));
    cancel.cancel();
    assert!(!proof.is_current());
    assert!(!target.verifies(&proof));
}

fn inventory() -> InstalledInventory {
    InstalledInventory {
        destination: label("system-volume"),
        privileges: InstallPrivileges::System,
        installer: [1; 32],
        source: label("vendor"),
        trust: PackageTrust::Signed([4; 32]),
        packages: ["library", "fixture"]
            .map(|name| Artifact {
                name: label(name),
                version: label("1.2"),
                digest: [2; 32],
                scripts: vec![[3; 32]],
            })
            .into(),
    }
}

#[test]
fn shell_auth_same_version_is_not_an_artifact_identity() {
    for change in [
        (|p: &mut InstallPlan| p.package.digest[0] ^= 1) as fn(&mut InstallPlan),
        |p| p.dependencies[0].digest[0] ^= 1,
        |p| p.dependencies[0].scripts[0][0] ^= 1,
        |p| p.source = label("other"),
        |p| p.trust = PackageTrust::SystemRepository([4; 32]),
        |p| p.installer[0] ^= 1,
    ] {
        let mut changed = plan();
        change(&mut changed);
        assert!(changed.installed_proof(&inventory()).is_none());
    }
}

#[test]
fn independent_install_readback_must_cover_every_artifact_once() {
    let approved = plan();
    assert!(approved.clone().installed_proof(&inventory()).is_some());
    for change in [
        (|i: &mut InstalledInventory| {
            i.packages.clear();
        }) as fn(&mut InstalledInventory),
        |i| {
            i.packages.remove(0);
        },
        |i| i.packages[0].version = label("1.3"),
        |i| i.packages[0] = i.packages[1].clone(),
        |i| i.packages.push(i.packages[1].clone()),
        |i| i.destination = label("other"),
        |i| i.privileges = InstallPrivileges::CurrentUser,
    ] {
        let mut observed = inventory();
        change(&mut observed);
        assert!(approved.clone().installed_proof(&observed).is_none());
    }
}

#[test]
fn approval_discloses_the_exact_host_transaction_and_access() {
    let target = |plan: InstallPlan| NativeTarget {
        binding: plan.binding.clone(),
        operation: NativeRequest::Install(Box::new(plan)),
    };
    let mut current = plan();
    let original = target(current.clone()).approval_summary().unwrap();
    for part in [
        "host",
        "vendor",
        "fixture 1.2",
        "library 1.2",
        "destination system-volume",
        "privileges system",
        "scripts",
        &"03".repeat(32),
    ] {
        assert!(original.contains(part), "{part}");
    }
    current.dependencies[0].scripts[0][31] ^= 1;
    assert_ne!(
        original,
        target(current.clone()).approval_summary().unwrap()
    );
    current.dependencies[0].scripts = vec![[3; 32]; 64];
    current.package.scripts = vec![[3; 32]; 64];
    assert!(target(current).approval_summary().is_none());
    let login = NativeTarget {
        binding: HostBinding::new("workstation", "local").unwrap(),
        operation: NativeRequest::GitHubLogin {
            host: label("github.com"),
            account: label("alice"),
            executable_digest: [2; 32],
            profile_digest: [1; 32],
            scopes: vec![label("read:org"), label("repo")],
        },
    };
    let summary = login.approval_summary().unwrap();
    for part in ["workstation", "alice", "github.com", "read:org", "repo"] {
        assert!(summary.contains(part));
    }
}

#[test]
fn install_consent_covers_the_complete_resolved_transaction() {
    let approved = plan();
    assert!(approved.permits(&plan()));
    let changes: [fn(&mut InstallPlan); 10] = [
        |p| p.destination = label("other-volume"),
        |p| p.privileges = InstallPrivileges::CurrentUser,
        |p: &mut InstallPlan| p.package.scripts.clear(),
        |p| p.dependencies[0].digest[1] ^= 1,
        |p| p.dependencies.push(p.package.clone()),
        |p| p.source = label("other"),
        |p| p.trust = PackageTrust::SystemRepository([2; 32]),
        |p| p.binding = HostBinding::new("other", "operator").unwrap(),
        |p| p.installer[1] ^= 1,
        |p| p.package.version = label("1.3"),
    ];
    for change in changes {
        let mut changed = plan();
        change(&mut changed);
        assert!(!approved.permits(&changed));
    }
    let mut invalid = plan();
    invalid.dependencies.push(invalid.package.clone());
    assert!(!invalid.permits(&invalid));
    let mut invalid = plan();
    invalid.installer = [0; 32];
    assert!(!invalid.permits(&invalid));
}

fn github_target() -> NativeTarget {
    NativeTarget {
        binding: local_session().binding().clone(),
        operation: NativeRequest::GitHubLogin {
            host: label("github.com"),
            account: label("alice"),
            scopes: vec![label("read:org")],
            executable_digest: [2; 32],
            profile_digest: [7; 32],
        },
    }
}

const GITHUB_STATUS: &[u8] = br#"{"hosts":{"github.com":[{"state":"success","active":true,"host":"github.com","login":"alice","tokenSource":"keyring","scopes":"read:org","gitProtocol":"https"}]}}"#;

fn github_grant() -> GitHubGrantReadback<'static> {
    GitHubGrantReadback {
        host: "github.com",
        login: "Alice",
        scopes: &["read:org"],
        expires_at: None,
        observed_at: Instant::now(),
    }
}

fn github_readback(operator: &OperatorSession) -> GitHubReadback<'_> {
    let store_observed_at = Instant::now();
    GitHubReadback {
        operator,
        service: github_grant(),
        executable_digest: [2; 32],
        protected_profile: Some([7; 32]),
        store_observed_at,
        plaintext_fallback: false,
    }
}

#[test]
fn github_readback_binds_service_account_and_protected_profile() {
    let target = github_target();
    let operator = local_session();
    let readback = github_readback(&operator);
    let proof = target.account_proof(GITHUB_STATUS, &readback).unwrap();
    assert!(!target.verifies(&proof));
    assert_eq!(
        target.preflight(Observation::Present(proof)),
        std::ops::ControlFlow::Break(NativeStatus::Verified)
    );
    for service in [
        GitHubGrantReadback {
            host: "other",
            ..readback.service
        },
        GitHubGrantReadback {
            login: "other",
            ..readback.service
        },
        GitHubGrantReadback {
            scopes: &["repo"],
            ..readback.service
        },
        GitHubGrantReadback {
            expires_at: Some(chrono::Utc::now() - chrono::Duration::seconds(1)),
            ..readback.service
        },
    ] {
        assert!(target
            .account_proof(
                GITHUB_STATUS,
                &GitHubReadback {
                    service,
                    ..readback
                }
            )
            .is_none());
    }
    for changed in [
        GitHubReadback {
            executable_digest: [3; 32],
            ..readback
        },
        GitHubReadback {
            protected_profile: None,
            ..readback
        },
        GitHubReadback {
            protected_profile: Some([8; 32]),
            ..readback
        },
        GitHubReadback {
            plaintext_fallback: true,
            ..readback
        },
    ] {
        assert!(target.account_proof(GITHUB_STATUS, &changed).is_none());
    }
}

#[test]
fn github_login_opens_only_the_official_url_and_requires_guarded_storage_and_fresh_readback() {
    use std::cell::Cell;
    const DEVICE_URL: &str = "https://github.com/login/device";
    let target = github_target();
    let operator = local_session();
    let opened = Cell::new(0);
    let saved = Cell::new(0);
    let open = |_: &str| {
        opened.set(opened.get() + 1);
        true
    };
    let save = |profile: &[u8; 32]| {
        assert_eq!(profile, &[7; 32]);
        saved.set(saved.get() + 1);
        true
    };
    let current = |action: &mut dyn FnMut() -> bool| {
        let started = action();
        assert!(!action());
        started
    };
    let revoked = |_: &mut dyn FnMut() -> bool| false;

    for url in [
        "https://github.com.evil/login/device",
        "https://github.com/login/device?code=private",
        "http://github.com/login/device",
    ] {
        assert!(released(&target, &operator)
            .begin_github(url, &[2; 32], &[7; 32], current, open)
            .is_none());
    }
    assert!(released(&target, &operator)
        .begin_github(DEVICE_URL, &[3; 32], &[7; 32], current, open)
        .is_none());
    assert!(released(&target, &operator)
        .begin_github(DEVICE_URL, &[2; 32], &[8; 32], current, open)
        .is_none());
    assert!(released(&target, &operator)
        .begin_github(DEVICE_URL, &[2; 32], &[7; 32], revoked, open)
        .is_none());
    assert_eq!(opened.get(), 0);
    let begin = || {
        released(&target, &operator)
            .begin_github(DEVICE_URL, &[2; 32], &[7; 32], current, open)
            .unwrap()
    };
    assert!(begin().save(&github_grant(), revoked, save).is_err());
    let login = begin();
    let grant = GitHubGrantReadback {
        scopes: &["read:org", "repo"],
        ..github_grant()
    };
    assert!(login.save(&grant, current, save).is_err());
    assert_eq!(saved.get(), 0);

    let login = begin();
    let old_readback = github_readback(&operator);
    let pending = login.save(&github_grant(), current, save).unwrap();
    assert!(pending.verify(GITHUB_STATUS, &old_readback).is_none());

    let login = begin();
    let pending = login.save(&github_grant(), current, save).unwrap();
    let proof = pending
        .verify(GITHUB_STATUS, &github_readback(&operator))
        .unwrap();
    assert!(target.verifies(&proof));
    assert_eq!(
        target.preflight(Observation::Present(proof)),
        std::ops::ControlFlow::Break(NativeStatus::Unknown)
    );
    assert_eq!(saved.get(), 2);
    assert_eq!(opened.get(), 4);
}

#[test]
fn github_requires_an_active_secure_account_and_independent_scope_evidence() {
    let status = json!({"state":"success", "active":true, "login":"Alice", "host":"github.com", "tokenSource":"keyring", "scopes":"repo, read:org", "gitProtocol":"https", "refreshable":false});
    let accepts = |entries: serde_json::Value| {
        verify_account(
            &serde_json::to_vec(&json!({"hosts":{"github.com":entries}})).unwrap(),
            "github.com",
            "alice",
            &["repo", "read:org"],
        )
    };
    assert!(accepts(json!([status])));
    let mut omitted = status.clone();
    omitted.as_object_mut().unwrap().remove("refreshable");
    assert!(accepts(json!([omitted])));
    omitted.as_object_mut().unwrap().remove("scopes");
    assert!(!accepts(json!([omitted])));
    assert!(!accepts(json!([])));
    assert!(!accepts(json!([status, status])));
    assert!(!verify_account(
        br#"{"hosts":{}}"#,
        "github.com",
        "alice",
        &["repo"]
    ));
    for (k, v) in [
        ("active", json!(false)),
        ("state", json!("error")),
        ("login", json!("other")),
        ("scopes", json!("repo:status,read:org")),
        ("scopes", json!("repo,read:org,repo")),
        ("scopes", json!("repo,,read:org")),
        ("scopes", json!("repo,read:org,unknown value")),
        ("host", json!("github.com.invalid")),
        ("tokenSource", json!("hosts.yml")),
        ("tokenSource", json!("GH_TOKEN")),
        ("token", json!("PRIVATE_CANARY")),
        ("tokenExpiresAt", json!("2000-01-01T00:00:00Z")),
        ("tokenExpiresAt", json!("invalid")),
    ] {
        let mut bad = status.clone();
        bad[k] = v;
        assert!(!accepts(json!([bad])), "{k}");
    }
}
