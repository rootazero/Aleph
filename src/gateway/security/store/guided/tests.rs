use super::super::{current_timestamp_ms, SecurityStore};
use crate::approval::guided::{
    coordinator::*, AuthorizationIntent, Consent, Policy, RefusalKey, Resource,
};
use crate::approval::CallIdentity;
use crate::config::types::policies::PanelIngress;
use crate::gateway::execution_engine::shell_authority::VerifiedOrigin;
use aleph_desktop::shell_auth::{
    Artifact, HostBinding, InstallPlan, InstallPrivileges, NativeRequest, NativeTarget,
    PackageTrust, TargetLabel,
};
use rusqlite::params;
use std::sync::Barrier;
use uuid::Uuid;

pub(crate) fn fixture() -> (tempfile::TempDir, SecurityStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = SecurityStore::open(dir.path().join("security.db")).unwrap();
    let db = store.conn.lock().unwrap();
    for user in ["alice", "operator", "other"] {
        db.execute(
            "INSERT INTO users(user_id,display_name,role,created_at) VALUES(?1,?1,'admin',0)",
            [user],
        )
        .unwrap();
    }
    for (device, user) in [
        ("alice", "alice"),
        ("operator", "operator"),
        ("second", "operator"),
        ("other", "other"),
    ] {
        db.execute(
            "INSERT INTO devices(device_id,device_name,device_type,public_key,fingerprint,created_at,approved_at,user_id)
             VALUES(?1,?1,'panel',randomblob(32),?1,0,0,?2)",
            params![device,user],
        ).unwrap();
        db.execute(
            "INSERT INTO tokens(token_id,device_id,token_hash,role,scopes,issued_at,expires_at)
             VALUES(?1,?1,?1,'operator','[]',0,?2)",
            params![device, current_timestamp_ms() + 600_000],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO shell_operator_bindings(installation,requester_id,purpose_kind,target,account,scopes,
            operator_id,os_account_incarnation,created_at_ms)
         VALUES(?1,'alice','install','','','[]','operator','os',0)",
        [[1u8;32]],
    ).unwrap();
    drop(db);
    (dir, store)
}

pub(crate) fn origin() -> VerifiedOrigin {
    VerifiedOrigin::fixture(PanelIngress::DesktopIpc)
}

pub(crate) fn actor(store: &SecurityStore, name: &str) -> Actor {
    Actor::from_connection(store, name, name).unwrap()
}

pub(crate) fn context<'a>(store: &'a SecurityStore, name: &str) -> Coordinator<'a> {
    context_with(store, name, "")
}

fn call(name: &str) -> CallIdentity {
    CallIdentity {
        turn_id: Uuid::nil(),
        call_id: name.into(),
    }
}

pub(crate) fn install_target(change: &str) -> NativeTarget {
    let label = |s: &str| TargetLabel::new(s).unwrap();
    let binding = HostBinding::new("host", "operator")
        .unwrap()
        .with_identity(
            if change == "device" { [2; 32] } else { [1; 32] },
            if change == "account" { "other" } else { "os" },
        )
        .unwrap();
    NativeTarget {
        binding: binding.clone(),
        operation: NativeRequest::Install(Box::new(InstallPlan {
            binding,
            installer: [1; 32],
            destination: label("apps"),
            privileges: InstallPrivileges::System,
            source: label("system"),
            trust: PackageTrust::Signed([3; 32]),
            package: Artifact {
                name: label("git"),
                version: label(if change == "version" { "2" } else { "1" }),
                digest: [5; 32],
                scripts: vec![],
            },
            dependencies: vec![],
        })),
    }
}

pub(crate) fn context_with<'a>(
    store: &'a SecurityStore,
    name: &str,
    change: &str,
) -> Coordinator<'a> {
    let target = install_target(change);
    let intent = AuthorizationIntent {
        id: name.into(),
        tenant: if change == "coordinated" {
            "personal:alice"
        } else {
            "tenant"
        }
        .into(),
        session: "session".into(),
        step: if change == "coordinated" {
            "step"
        } else {
            name
        }
        .into(),
        call: name.into(),
        tool: "bash".into(),
        ingress: PanelIngress::DesktopIpc,
        operator: "operator".into(),
        purpose: "install".into(),
        scope: if change == "scope" {
            "different"
        } else {
            "package"
        }
        .into(),
        target_digest: [2; 32],
        key: RefusalKey {
            root: "root".into(),
            requester: "alice".into(),
            device: [1; 32],
            resource: Resource::Install("git".into()),
        },
        refused_key: None,
        policy: if change == "policy" {
            Policy::Ordinary
        } else {
            Policy::RequireConsent
        },
        available: true,
        requester_choice: Consent::Pending,
        operator_choice: Consent::Pending,
    };
    Coordinator::new(
        store,
        intent,
        target,
        call(name),
        1,
        if change == "provider" { 2 } else { 1 },
    )
}

fn remaining(store: &SecurityStore) -> i64 {
    store
        .conn
        .lock()
        .unwrap()
        .query_row("SELECT remaining FROM guided_delegations", [], |r| r.get(0))
        .unwrap()
}

pub(crate) fn ready(
    c: &Coordinator<'_>,
    store: &SecurityStore,
    delegation: Uuid,
) -> (AttemptId, Revision) {
    let id = c.begin(&origin(), None, &[delegation]).unwrap();
    assert!(c.claim_for_test(id, 0, &origin()).is_err());
    assert!(c
        .decide(id, 0, &actor(store, "other"), Choice::Approve)
        .is_err());
    let view = c
        .decide(id, 0, &actor(store, "operator"), Choice::Approve)
        .unwrap();
    assert!(c.claim_for_test(id, 0, &origin()).is_err());
    (id, view.revision)
}

#[test]
fn guided_last_use_race() {
    let (dir, a) = fixture();
    let b = SecurityStore::open(dir.path().join("security.db")).unwrap();
    let one = context(&a, "one");
    let two = context(&b, "two");
    let delegation = one
        .issue(&actor(&a, "alice"), Delegation::default())
        .unwrap();
    let i = one.begin(&origin(), None, &[delegation]).unwrap();
    let j = two.begin(&origin(), None, &[delegation]).unwrap();
    let gate = Barrier::new(2);
    let approve = |c: &Coordinator<'_>, id, device: Actor| {
        gate.wait();
        let view = c.decide(id, 0, &device, Choice::Approve);
        gate.wait();
        c.claim_for_test(id, view.unwrap().revision, &origin())
    };
    let claims = std::thread::scope(|scope| {
        let first = scope.spawn(|| approve(&one, i, actor(&a, "operator")));
        let second = approve(&two, j, actor(&b, "second"));
        [first.join().unwrap(), second]
    });
    assert_eq!(claims.iter().filter(|v| v.is_ok()).count(), 1);
    assert_eq!(remaining(&a), 0);
    assert_eq!(
        a.conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM guided_events WHERE kind='SubmissionRecorded'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn guided_delegation_limits() {
    use std::time::Duration;
    let default = Delegation::default();
    assert_eq!((default.uses, default.ttl.as_secs()), (1, 3600));
    let (_dir, store) = fixture();
    let c = context(&store, "one");
    let owner = actor(&store, "alice");
    for (uses, secs) in [(0, 1), (11, 1), (1, 0), (1, 86401)] {
        assert!(c
            .issue(
                &owner,
                Delegation {
                    uses,
                    ttl: Duration::from_secs(secs)
                }
            )
            .is_err());
    }
    assert!(c.issue(&actor(&store, "other"), default).is_err());
    for resource in [
        Resource::Login {
            service: "github.com".into(),
            account: "alice".into(),
        },
        Resource::ShellAccess("ssh".into()),
        Resource::Unlock("key".into()),
        Resource::Ssh {
            host: "server".into(),
            account: "alice".into(),
        },
    ] {
        assert!(!delegable(&resource, Policy::RequireConsent));
    }
    let d = c.issue(&owner, default).unwrap();
    let (id, r) = ready(&c, &store, d);
    assert!(c.revoke(&actor(&store, "operator"), d).is_err());
    c.revoke(&owner, d).unwrap();
    assert!(c.claim_for_test(id, r, &origin()).is_err());
    assert_eq!(remaining(&store), 1);
    assert!(c
        .issue(
            &owner,
            Delegation {
                uses: 10,
                ttl: Duration::from_secs(86400)
            }
        )
        .is_ok());
}

#[test]
fn guided_rollback_and_revocation() {
    for sql in [
        "UPDATE guided_delegations SET expires_at_ms=0",
        "UPDATE devices SET revoked_at=1 WHERE device_id='operator'",
        "UPDATE devices SET user_id='other' WHERE device_id='alice'",
        "UPDATE tokens SET revoked_at=1 WHERE device_id='alice'",
        "UPDATE shell_operator_bindings SET revoked_at_ms=1",
        "UPDATE guided_attempts SET binding_generation=2",
        "UPDATE guided_attempts SET provider_generation=2",
        "UPDATE guided_attempts SET expires_at_ms=0",
        "CREATE TRIGGER fail_event BEFORE INSERT ON guided_events BEGIN SELECT RAISE(ABORT,'rollback'); END;",
    ] {
        let (_dir, store) = fixture();
        let c = context(&store, "a");
        let d = c.issue(&actor(&store, "alice"), Delegation::default()).unwrap();
        let (id, r) = ready(&c, &store, d);
        store.conn.lock().unwrap().execute_batch(sql).unwrap();
        assert!(c.claim_for_test(id, r, &origin()).is_err(), "{sql}");
        assert_eq!(remaining(&store), 1);
        if sql.starts_with("CREATE TRIGGER") {
            store.conn.lock().unwrap().execute_batch("DROP TRIGGER fail_event").unwrap();
            c.claim_for_test(id,r,&origin()).unwrap();
            assert_eq!(remaining(&store), 0);
        }
    }
}

#[test]
fn guided_refusal_survives_reopen() {
    let (dir, store) = fixture();
    let c = context(&store, "a");
    let id = c.begin(&origin(), None, &[]).unwrap();
    assert!(c.begin(&origin(), None, &[]).is_err());
    c.decide(id, 0, &actor(&store, "alice"), Choice::Refuse)
        .unwrap();
    drop(c);
    drop(store);
    let reopened = SecurityStore::open(dir.path().join("security.db")).unwrap();
    assert!(matches!(
        context_with(&reopened, "changed", "version").begin(&origin(), None, &[]),
        Err(GrantError::Refused)
    ));
}

#[test]
fn guided_upgrade_v22_and_cleanup() {
    let (dir, old) = fixture();
    let path = dir.path().join("security.db");
    old.conn
        .lock()
        .unwrap()
        .execute_batch(
            "DROP TABLE guided_intent_context;
            DROP TABLE guided_events;
            DROP TABLE guided_decisions;
            DROP TABLE guided_delegations;
            DROP TABLE guided_refusals;
            DROP TABLE guided_attempts;
            DROP TABLE guided_intents;
            PRAGMA user_version=22;",
        )
        .unwrap();
    drop(old);
    for _ in 0..2 {
        let store = SecurityStore::open(&path).unwrap();
        assert_eq!(
            store.get_schema_version().unwrap(),
            super::super::SCHEMA_VERSION
        );
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM guided_delegations", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    let store = SecurityStore::open(&path).unwrap();
    let c = context(&store, "upgrade");
    assert!(c
        .begin(&origin(), Some(current_timestamp_ms() - 1), &[])
        .is_err());
    let d = c
        .issue(&actor(&store, "alice"), Delegation::default())
        .unwrap();
    let (id, r) = ready(&c, &store, d);
    store.conn.lock().unwrap().execute_batch("UPDATE guided_attempts SET expires_at_ms=0; UPDATE guided_delegations SET expires_at_ms=0;").unwrap();
    store.cleanup_guided().unwrap();
    store.cleanup_guided().unwrap();
    assert!(c.claim_for_test(id, r, &origin()).is_err());
    let db = store.conn.lock().unwrap();
    assert!(db.query_row("SELECT status='Unavailable' AND revoked_at_ms IS NOT NULL FROM guided_attempts CROSS JOIN guided_delegations",[],|r|r.get::<_,bool>(0)).unwrap());
    assert_eq!(
        SecurityStore::in_memory().unwrap().cleanup_guided(),
        Err(GrantError::Storage)
    );
}

#[test]
fn guided_exact_scope_and_live_call() {
    let (_dir, store) = fixture();
    let first = context(&store, "a");
    let d = first
        .issue(&actor(&store, "alice"), Delegation::default())
        .unwrap();
    for change in [
        "version", "device", "account", "provider", "policy", "scope",
    ] {
        let other = context_with(&store, "other", change);
        assert!(other.begin(&origin(), None, &[d]).is_err(), "{change}");
    }
    let (id, r) = ready(&first, &store, d);
    assert!(context(&store, "a")
        .claim_for_test(id, r, &origin())
        .is_err());
    assert!(first
        .claim_for_test(id, r, &VerifiedOrigin::fixture(PanelIngress::GatewayPanel))
        .is_err());
    let grant = first.claim_for_test(id, r, &origin()).unwrap();
    assert_eq!(grant.consume(&call("a")).unwrap().action_id, id.to_string());
    assert!(first.claim_for_test(id, r, &origin()).is_err());
}

#[test]
fn guided_only_issuer_decides_and_exact_revision_wins() {
    let (_dir, store) = fixture();
    let c = context(&store, "manual");
    let operator = actor(&store, "operator");
    let d = c.issue(&operator, Delegation::default()).unwrap();
    let id = c.begin(&origin(), None, &[d]).unwrap();
    assert!(matches!(
        c.claim_for_test(id, 0, &origin()),
        Err(GrantError::Unauthorized)
    ));
    let view = c
        .decide(id, 0, &actor(&store, "alice"), Choice::Approve)
        .unwrap();
    assert!(matches!(
        c.decide(id, 0, &operator, Choice::Refuse),
        Err(GrantError::Stale)
    ));
    c.claim_for_test(id, view.revision, &origin()).unwrap();
    assert_eq!(remaining(&store), 0);
    assert!(Actor::from_connection(&store, "alice", "operator").is_err());
}

#[test]
fn guided_original_card_reapply_after_restart() {
    let (dir, store) = fixture();
    let c = context(&store, "original");
    let id = c.begin(&origin(), None, &[]).unwrap();
    c.decide(id, 0, &actor(&store, "alice"), Choice::Refuse)
        .unwrap();
    assert_eq!(c.refused_card(id).unwrap().revision, 1);
    drop(c);
    drop(store);
    let store = SecurityStore::open(dir.path().join("security.db")).unwrap();
    let alice = actor(&store, "alice");
    let c = context(&store, "original");
    assert!(c
        .reapply_from_card(id, &actor(&store, "other"), &origin(), None)
        .is_err());
    assert!(c
        .reapply_from_card(Uuid::new_v4(), &alice, &origin(), None)
        .is_err());
    assert!(context(&store, "another")
        .reapply_from_card(id, &alice, &origin(), None)
        .is_err());
    let (fresh, next) = c.reapply_from_card(id, &alice, &origin(), None).unwrap();
    assert_ne!(next, id);
    assert!(c.reapply_from_card(id, &alice, &origin(), None).is_err());
    assert!(fresh.claim_for_test(next, 0, &origin()).is_err());
    fresh.decide(next, 0, &alice, Choice::Approve).unwrap();
    fresh
        .decide(next, 1, &actor(&store, "operator"), Choice::Approve)
        .unwrap();
    fresh.claim_for_test(next, 2, &origin()).unwrap();
    assert!(matches!(
        context_with(&store, "changed", "version").begin(&origin(), None, &[]),
        Err(GrantError::Refused)
    ));
    assert_eq!(
        store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT intent FROM guided_refusals", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "original"
    );
}

#[test]
fn guided_expiry_reuses_only_immutable_unsubmitted_intent() {
    let (_dir, store) = fixture();
    let c = context(&store, "same");
    let old = c.begin(&origin(), None, &[]).unwrap();
    store
        .conn
        .lock()
        .unwrap()
        .execute_batch("UPDATE guided_attempts SET expires_at_ms=0")
        .unwrap();
    store.cleanup_guided().unwrap();
    assert!(context_with(&store, "same", "version")
        .begin(&origin(), None, &[])
        .is_err());
    let c = context(&store, "same");
    let new = c.begin(&origin(), None, &[]).unwrap();
    assert_ne!(new, old);
    assert!(c.begin(&origin(), None, &[]).is_err());
    c.decide(new, 0, &actor(&store, "alice"), Choice::Approve)
        .unwrap();
    c.decide(new, 1, &actor(&store, "operator"), Choice::Approve)
        .unwrap();
    let guard = store
        .try_shell_account_guard("alice", "alice", "alice", super::super::UserRole::Admin)
        .unwrap()
        .unwrap();
    assert!(store.conn.try_lock().is_err());
    c.claim(new, 2, &origin(), &guard).unwrap();
    assert!(guard.role_at_effect().is_none());
    drop(guard);
    store.conn.lock().unwrap().execute_batch("UPDATE guided_attempts SET phase='Observed',status='Unavailable',expires_at_ms=0 WHERE phase='SubmissionRecorded'").unwrap();
    assert!(context(&store, "same").begin(&origin(), None, &[]).is_err());
}

#[test]
fn guided_claim_requires_the_same_store_and_account_reservation() {
    let (_dir, store) = fixture();
    let (_other_dir, other) = fixture();
    let c = context(&store, "guard");
    let d = c
        .issue(&actor(&store, "alice"), Delegation::default())
        .unwrap();
    let (id, r) = ready(&c, &store, d);
    for (db, user) in [(&other, "alice"), (&store, "other")] {
        let guard = db
            .try_shell_account_guard(user, user, user, super::super::UserRole::Admin)
            .unwrap()
            .unwrap();
        assert!(matches!(
            c.claim(id, r, &origin(), &guard),
            Err(GrantError::Unauthorized)
        ));
    }
    assert_eq!(remaining(&store), 1);
    let guard = store
        .try_shell_account_guard("alice", "alice", "alice", super::super::UserRole::Admin)
        .unwrap()
        .unwrap();
    let binding = guard
        .operator_binding(&super::super::BindingKey {
            installation: [1; 32],
            requester: "alice".into(),
            purpose: super::super::Purpose::Install,
        })
        .unwrap();
    guard
        .try_with_binding(&binding, || c.claim(id, r, &origin(), &guard))
        .unwrap()
        .unwrap();
    assert!(guard.role_at_effect().is_none());
    assert!(c.claim(id, r, &origin(), &guard).is_err());
    drop(guard);
    assert_eq!(remaining(&store), 0);
}

#[test]
fn guided_refusal_on_reapplication_keeps_both_decisions() {
    let (_dir, store) = fixture();
    let c = context(&store, "first");
    let alice = actor(&store, "alice");
    let id = c.begin(&origin(), None, &[]).unwrap();
    c.decide(id, 0, &alice, Choice::Refuse).unwrap();
    let (fresh, next) = c.reapply_from_card(id, &alice, &origin(), None).unwrap();
    fresh
        .decide(next, 0, &actor(&store, "operator"), Choice::Refuse)
        .unwrap();
    assert!(fresh.claim_for_test(next, 1, &origin()).is_err());
    assert!(c.reapply_from_card(id, &alice, &origin(), None).is_err());
    assert!(fresh
        .reapply_from_card(next, &alice, &origin(), None)
        .is_err());
    assert_eq!(
        store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM guided_decisions WHERE choice='Refused'",
                [],
                |r| r.get::<_, u32>(0)
            )
            .unwrap(),
        2
    );
    assert!(matches!(
        context(&store, "auto").begin(&origin(), None, &[]),
        Err(GrantError::Refused)
    ));
}

#[test]
fn guided_upgrade_v23_preserves_original_refused_card() {
    let (dir, store) = fixture();
    let c = context(&store, "v23");
    let id = c.begin(&origin(), None, &[]).unwrap();
    c.decide(id, 0, &actor(&store, "alice"), Choice::Refuse)
        .unwrap();
    drop(c);
    store
        .conn
        .lock()
        .unwrap()
        .execute_batch("DROP TABLE guided_intent_context; PRAGMA user_version=23;")
        .unwrap();
    drop(store);
    let store = SecurityStore::open(dir.path().join("security.db")).unwrap();
    let c = context(&store, "v23");
    assert!(matches!(
        c.begin(&origin(), None, &[]),
        Err(GrantError::Refused)
    ));
    c.reapply_from_card(id, &actor(&store, "alice"), &origin(), None)
        .unwrap();
}

#[test]
fn guided_expired_reapplication_retries_only_from_original_card() {
    let (dir, store) = fixture();
    let c = context(&store, "original");
    let alice = actor(&store, "alice");
    let operator = actor(&store, "operator");
    let card = c.begin(&origin(), None, &[]).unwrap();
    c.decide(card, 0, &alice, Choice::Refuse).unwrap();
    let (fresh, old) = c.reapply_from_card(card, &alice, &origin(), None).unwrap();
    fresh.decide(old, 0, &alice, Choice::Approve).unwrap();
    fresh.decide(old, 1, &operator, Choice::Approve).unwrap();
    let expire = || {
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch("UPDATE guided_attempts SET expires_at_ms=0 WHERE phase='NotSubmitted'")
            .unwrap();
        store.cleanup_guided().unwrap();
    };
    expire();
    assert!(matches!(
        fresh.begin(&origin(), None, &[]),
        Err(GrantError::Refused)
    ));
    assert!(c
        .reapply_from_card(card, &operator, &origin(), None)
        .is_err());
    store
        .conn
        .lock()
        .unwrap()
        .execute_batch(
            "UPDATE guided_intent_context SET call='changed' WHERE original_card IS NOT NULL",
        )
        .unwrap();
    assert!(c.reapply_from_card(card, &alice, &origin(), None).is_err());
    store
        .conn
        .lock()
        .unwrap()
        .execute_batch(
            "UPDATE guided_intent_context SET call=(SELECT call FROM guided_intent_context
         WHERE intent='original') WHERE original_card IS NOT NULL",
        )
        .unwrap();
    let other = SecurityStore::open(dir.path().join("security.db")).unwrap();
    let second = context(&other, "original");
    let gate = Barrier::new(2);
    let retry = |coordinator: &Coordinator<'_>| {
        gate.wait();
        coordinator
            .reapply_from_card(card, &alice, &origin(), None)
            .is_ok()
    };
    std::thread::scope(|scope| {
        let first = scope.spawn(|| retry(&c));
        let other = retry(&second);
        assert_ne!(first.join().unwrap(), other);
    });
    expire();
    let (retry, new) = c.reapply_from_card(card, &alice, &origin(), None).unwrap();
    assert_ne!(new, old);
    let same_intent: bool = store.conn.lock().unwrap().query_row(
        "SELECT a.intent=b.intent FROM guided_attempts a, guided_attempts b WHERE a.id=?1 AND b.id=?2",
        params![old.to_string(), new.to_string()], |row| row.get(0),
    ).unwrap();
    assert!(same_intent);
    assert!(retry.claim_for_test(new, 0, &origin()).is_err());
    retry.decide(new, 0, &operator, Choice::Approve).unwrap();
    assert!(retry.claim_for_test(new, 1, &origin()).is_err());
    retry.decide(new, 1, &alice, Choice::Approve).unwrap();
    retry.claim_for_test(new, 2, &origin()).unwrap();
    store.conn.lock().unwrap().execute_batch("UPDATE guided_attempts SET phase='Observed',status='Unavailable',expires_at_ms=0 WHERE phase='SubmissionRecorded'").unwrap();
    assert!(c.reapply_from_card(card, &alice, &origin(), None).is_err());
    assert!(matches!(
        c.begin(&origin(), None, &[]),
        Err(GrantError::Refused)
    ));
}

#[test]
fn shell_guided_actor_scope() {
    let (_dir, store) = fixture();
    let c = context(&store, "scope");
    let id = c.begin(&origin(), None, &[]).unwrap();
    let requester = actor(&store, "alice");
    let foreign_view = c.project_view(&actor(&store, "other"), id).ok();
    assert!(foreign_view.is_none());
    assert!(c.project_view(&requester, id).unwrap().can_decide);
    let grant = c
        .issue_for_card(&requester, id, 0, Delegation::default())
        .unwrap();
    assert!(c
        .issue_for_card(&requester, id, 0, Delegation::default())
        .is_err());
    assert!(store
        .list_guided(&actor(&store, "other"))
        .unwrap()
        .is_empty());
    assert!(c.revoke(&actor(&store, "other"), grant).is_err());
    c.revoke(&requester, grant).unwrap();
    assert!(store.list_guided(&requester).unwrap().is_empty());
    c.decide(id, 1, &requester, Choice::Approve).unwrap();
    assert!(c.decide(id, 0, &requester, Choice::Approve).is_err());
    assert!(!c.project_view(&requester, id).unwrap().can_decide);
    assert!(
        c.project_view(&actor(&store, "operator"), id)
            .unwrap()
            .can_decide
    );
    let launches = usize::from(c.claim_for_test(id, 2, &origin()).is_ok());
    assert_eq!(launches, 0);
}

#[test]
fn shell_guided_live_delegation_rechecks_revocation_before_release() {
    let (_dir, store) = fixture();
    let first = context(&store, "first");
    let own = actor(&store, "alice");
    let delegated = first.issue(&own, Delegation::default()).unwrap();
    let id = first.begin(&origin(), None, &[]).unwrap();
    assert!(!first.ready_for_release(id, true).unwrap());
    assert!(!first.project_view(&own, id).unwrap().can_decide);
    first
        .decide(id, 0, &actor(&store, "operator"), Choice::Approve)
        .unwrap();
    assert!(first.ready_for_release(id, false).unwrap());
    first.revoke(&own, delegated).unwrap();
    let guard = store
        .try_shell_account_guard("alice", "alice", "alice", super::super::UserRole::Admin)
        .unwrap()
        .unwrap();
    assert!(first.record_approved_submission(id, &guard).is_err());
    drop(guard);
    let second = context(&store, "second");
    let id = second.begin(&origin(), None, &[]).unwrap();
    assert!(!second.ready_for_release(id, true).unwrap());
    second.decide(id, 0, &own, Choice::Approve).unwrap();
    assert!(!second.ready_for_release(id, false).unwrap());
    second
        .decide(id, 1, &actor(&store, "operator"), Choice::Approve)
        .unwrap();
    assert!(second.ready_for_release(id, false).unwrap());
    let guard = store
        .try_shell_account_guard("alice", "alice", "alice", super::super::UserRole::Admin)
        .unwrap()
        .unwrap();
    second.record_approved_submission(id, &guard).unwrap();
    assert!(second.record_approved_submission(id, &guard).is_err());
    drop(guard);
    assert!(store.guided_verifications(&own).unwrap().is_empty());
    store
        .record_guided_event(id, crate::approval::guided::Event::Disconnected)
        .unwrap();
    assert_eq!(store.guided_verifications(&own).unwrap()[0].id, id);
    assert!(store
        .guided_verifications(&actor(&store, "other"))
        .unwrap()
        .is_empty());
}

#[test]
fn shell_guided_recorded_refusal_survives_legacy_wait_completion() {
    use crate::approval::guided::{Event, Observation};
    let (_dir, store) = fixture();
    let coordinator = context(&store, "wait");
    let id = coordinator.begin(&origin(), None, &[]).unwrap();
    let refused = coordinator
        .decide(id, 0, &actor(&store, "operator"), Choice::Refuse)
        .unwrap();
    store
        .record_guided_event(id, Event::Refused(Observation::NotExecuted))
        .unwrap();
    assert_eq!(
        store.guided_identity(id).unwrap().revision,
        refused.revision
    );
    assert!(coordinator
        .claim_for_test(id, refused.revision, &origin())
        .is_err());
}

#[test]
fn shell_guided_inventory_before_approval_requires_live_requester_and_operator() {
    use super::super::UserRole;
    for variant in ["verified", "other", "demoted", "rebound", "submission"] {
        let (_dir, store) = fixture();
        let context = context(&store, "inventory");
        let id = context.begin(&origin(), None, &[]).unwrap();
        let user = if variant == "other" { "other" } else { "alice" };
        if variant == "demoted" {
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE users SET role='member' WHERE user_id='operator'",
                    [],
                )
                .unwrap();
        }
        if variant == "rebound" {
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE shell_operator_bindings SET os_account_incarnation='changed'",
                    [],
                )
                .unwrap();
        }
        let guard = store
            .try_shell_account_guard(user, user, user, UserRole::Admin)
            .unwrap()
            .unwrap();
        let result = if variant == "submission" {
            context.record_approved_submission(id, &guard)
        } else {
            context.record_verified_preflight(id, &guard)
        };
        drop(guard);
        assert_eq!(result.is_ok(), variant == "verified", "{variant}");
        let db = store.conn.lock().unwrap();
        let state: (bool, i64, i64) = db
            .query_row(
                "SELECT phase='Observed' AND status='Verified',
                (SELECT count(*) FROM guided_decisions WHERE attempt=?1),
                (SELECT count(*) FROM guided_events WHERE attempt=?1 AND kind='Resume')
             FROM guided_attempts WHERE id=?1",
                [id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            state,
            (variant == "verified", 0, i64::from(variant == "verified"))
        );
    }
}

#[test]
fn shell_guided_verified_inventory_does_not_consume_delegation() {
    let (_dir, store) = fixture();
    let context = context(&store, "inventory");
    let own = actor(&store, "alice");
    context.issue(&own, Delegation::default()).unwrap();
    let id = context.begin(&origin(), None, &[]).unwrap();
    assert!(!context.ready_for_release(id, true).unwrap());
    context
        .decide(id, 0, &actor(&store, "operator"), Choice::Approve)
        .unwrap();
    let guard = store
        .try_shell_account_guard("alice", "alice", "alice", super::super::UserRole::Admin)
        .unwrap()
        .unwrap();
    context.record_verified_preflight(id, &guard).unwrap();
    assert!(context.record_approved_submission(id, &guard).is_err());
    drop(guard);
    assert_eq!(remaining(&store), 1);
    let settled: bool = store
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT phase='Observed' AND status='Verified'
         AND NOT EXISTS(SELECT 1 FROM guided_events WHERE attempt=?1 AND kind='SubmissionRecorded')
         AND (SELECT count(*) FROM guided_events WHERE attempt=?1 AND kind='Resume')=1
         FROM guided_attempts WHERE id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(settled);
}

#[test]
fn guided_waiting_cancel_is_not_a_refusal() {
    let (_dir, store) = fixture();
    let c = context(&store, "cancel");
    let id = c.begin(&origin(), None, &[]).unwrap();
    let requester = actor(&store, "alice");
    c.decide(id, 0, &requester, Choice::Approve).unwrap();
    assert!(c.decide(id, 0, &requester, Choice::Cancel).is_err());
    assert!(c
        .decide(id, 1, &actor(&store, "other"), Choice::Cancel)
        .is_err());
    c.decide(id, 1, &requester, Choice::Cancel).unwrap();
    store
        .record_guided_event(id, crate::approval::guided::Event::Disconnected)
        .unwrap();
    assert!(c.refused_card(id).is_err());
    assert!(c.project_view(&requester, id).is_err());
    assert!(c
        .reapply_from_card(id, &requester, &origin(), None)
        .is_err());
    assert!(context(&store, "fresh").begin(&origin(), None, &[]).is_ok());
}

#[test]
fn guided_audit_keeps_public_target_and_revocation() {
    let (_dir, store) = fixture();
    let c = context(&store, "audit");
    let id = c.begin(&origin(), None, &[]).unwrap();
    let requester = actor(&store, "alice");
    let grant = c
        .issue_for_card(&requester, id, 0, Delegation::default())
        .unwrap();
    c.revoke(&requester, grant).unwrap();
    let history = store.guided_audit(&requester).unwrap();
    assert_eq!(history[0]["state"], "revoked");
    assert!(history[0]["impact"].as_str().unwrap().contains("git"));
    assert_eq!(history[0]["device"].as_str().unwrap().len(), 64);
    assert!(store
        .guided_audit(&actor(&store, "other"))
        .unwrap()
        .is_empty());
}

#[test]
fn guided_device_choice_cancel_survives_restart_and_requires_original_requester() {
    let (dir, store) = fixture();
    let git = Resource::Install("git".into());
    let id = Uuid::new_v4();
    let open = |store: &SecurityStore, root: &str, resource: &Resource| {
        store.begin_device_choice(
            Uuid::new_v4(),
            root,
            "alice",
            resource,
            "session",
            "Install",
            current_timestamp_ms() + 60000,
        )
    };
    store
        .begin_device_choice(
            id,
            "root",
            "alice",
            &git,
            "session",
            "Install",
            current_timestamp_ms() + 60000,
        )
        .unwrap();
    assert!(open(&store, "root", &git).is_err());
    assert!(store
        .cancel_device_choice(id, &actor(&store, "operator"))
        .is_err());
    store
        .cancel_device_choice(id, &actor(&store, "alice"))
        .unwrap();
    store.close_device_choice(id).unwrap();
    drop(store);
    let store = SecurityStore::open(dir.path().join("security.db")).unwrap();
    let alice = actor(&store, "alice");
    let other = actor(&store, "other");
    assert!(store
        .cancelled_device_choices(&other, None)
        .unwrap()
        .is_empty());
    let cards = store.cancelled_device_choices(&alice, Some(id)).unwrap();
    assert_eq!(
        cards,
        vec![(id.to_string(), "session".to_owned(), "Install".to_owned())]
    );
    assert!(matches!(
        open(&store, "root", &git),
        Err(GrantError::Refused)
    ));
    assert!(matches!(
        context_with(&store, "later", "version").begin(&origin(), None, &[]),
        Err(GrantError::Refused)
    ));
    open(&store, "new-task", &git).unwrap();
    open(&store, "root", &Resource::Install("other".into())).unwrap();
    assert!(store.reapply_device_choice(id, &other, "session").is_err());
    assert!(store
        .reapply_device_choice(id, &alice, "other-session")
        .is_err());
    store.reapply_device_choice(id, &alice, "session").unwrap();
    assert!(store.reapply_device_choice(id, &alice, "session").is_err());
    open(&store, "root", &git).unwrap();
}

#[test]
fn guided_device_choice_expiry_and_old_card_cannot_cancel_a_new_request() {
    let (_dir, store) = fixture();
    let open = |id| {
        store.begin_device_choice(
            id,
            "root",
            "alice",
            &Resource::Install("git".into()),
            "session",
            "Install git",
            current_timestamp_ms() + 60000,
        )
    };
    let id = Uuid::new_v4();
    open(id).unwrap();
    store
        .conn
        .lock()
        .unwrap()
        .execute("UPDATE guided_device_choices SET expires_at_ms=0", [])
        .unwrap();
    let alice = actor(&store, "alice");
    assert!(store.cancel_device_choice(id, &alice).is_err());
    let next = Uuid::new_v4();
    open(next).unwrap();
    store.close_device_choice(id).unwrap();
    assert!(store.cancel_device_choice(id, &alice).is_err());
    store.cancel_device_choice(next, &alice).unwrap();
    assert!(store.cancel_device_choice(next, &alice).is_err());
    store.cleanup_guided().unwrap();
    assert!(store.device_choice_cancelled(next).unwrap());
}
