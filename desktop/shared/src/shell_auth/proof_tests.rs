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
    assert!(!target.verifies(&NativeProof::Unlocked {
        binding: target.binding.clone(),
        purpose: label("fixture")
    }));
    assert!(target.verifies(&installed(plan())));
    let mut different = plan();
    different.package.scripts.push([7; 32]);
    assert!(!target.verifies(&installed(different)));
}

#[test]
fn unlock_evidence_cannot_cross_hosts_or_accounts() {
    let target = NativeTarget {
        binding: HostBinding::new("local", "alice").unwrap(),
        operation: NativeRequest::Unlock {
            purpose: label("fixture"),
        },
    };
    let proof = NativeProof::Unlocked {
        binding: target.binding.clone(),
        purpose: label("fixture"),
    };
    assert!(target.verifies(&proof));
    for (host, user) in [("other", "alice"), ("local", "bob")] {
        let mut changed = target.clone();
        changed.binding = HostBinding::new(host, user).unwrap();
        assert!(!changed.verifies(&proof));
    }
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

#[test]
fn github_readback_binds_service_account_and_protected_profile() {
    let target = NativeTarget {
        binding: HostBinding::new("local", "operator").unwrap(),
        operation: NativeRequest::GitHubLogin {
            host: label("github.com"),
            account: label("alice"),
            scopes: vec![label("read:org")],
            profile_digest: [7; 32],
        },
    };
    let status = br#"{"hosts":{"github.com":[{"state":"success","active":true,"host":"github.com","login":"alice","tokenSource":"keyring","scopes":"read:org","gitProtocol":"https"}]}}"#;
    let readback = GitHubReadback {
        host: "github.com",
        service_login: "Alice",
        service_scopes: &["read:org"],
        protected_profile: Some([7; 32]),
        plaintext_fallback: false,
    };
    let proof = target.account_proof(status, &readback).unwrap();
    assert!(target.verifies(&proof));
    for changed in [
        GitHubReadback {
            host: "other",
            ..readback
        },
        GitHubReadback {
            service_login: "other",
            ..readback
        },
        GitHubReadback {
            service_scopes: &["repo"],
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
        assert!(target.account_proof(status, &changed).is_none());
    }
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
