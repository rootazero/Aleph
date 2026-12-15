use super::*;

fn shell_operator_key() -> BindingKey {
    BindingKey {
        installation: [7; 32],
        requester: "requester".into(),
        purpose: Purpose::Install,
    }
}

fn shell_operator_test_proof(
    store: &SecurityStore,
    key: &BindingKey,
    actor: &str,
) -> VerifiedEnrollment {
    VerifiedEnrollment::new_for_test(
        store.enrollment_epoch().unwrap(),
        key.clone(),
        actor.into(),
        "os-account-incarnation".into(),
    )
}

fn shell_operator_add_users(store: &SecurityStore) {
    for (id, role) in [
        ("operator", UserRole::Admin),
        ("other-operator", UserRole::Admin),
        ("requester", UserRole::Member),
    ] {
        store.create_user(id, id, role).unwrap();
    }
}

#[test]
fn shell_operator_management_survives_catalog_removal_without_crossing_accounts() {
    let store = SecurityStore::in_memory().unwrap();
    shell_operator_add_users(&store);
    let account = "os-account-incarnation";
    let list = |id, actor, os| store.operator_bindings(id, actor, os).unwrap();
    assert!(!store.has_local_bindings(account, None).unwrap());
    let mut expected = Vec::new();
    for purpose in [
        Purpose::Install,
        Purpose::Unlock("fixture".into()),
        Purpose::Login {
            host: "github.com".into(),
            account: "alice".into(),
            scopes: vec!["read:org".into()],
        },
    ] {
        let key = BindingKey {
            purpose,
            ..shell_operator_key()
        };
        expected.push(
            store
                .enroll_operator(shell_operator_test_proof(&store, &key, "operator"))
                .unwrap(),
        );
    }
    assert_eq!(list([7; 32], "operator", account), expected);
    assert!(list([8; 32], "operator", account).is_empty());
    assert!(list([7; 32], "other-operator", account).is_empty());
    assert!(list([7; 32], "operator", "new-os-account").is_empty());
    assert!(store.has_local_bindings(account, None).unwrap());
    assert!(store.has_local_bindings(account, Some("operator")).unwrap());
    assert!(!store
        .has_local_bindings(account, Some("other-operator"))
        .unwrap());
    assert!(!store.has_local_bindings("new-os-account", None).unwrap());
    let first = expected.remove(0);
    store
        .revoke_operator(&first.key, first.generation, "operator")
        .unwrap();
    assert_eq!(list([7; 32], "operator", account), expected);
    for binding in expected {
        store
            .revoke_operator(&binding.key, binding.generation, "operator")
            .unwrap();
    }
    assert!(!store.has_local_bindings(account, None).unwrap());
}

#[test]
fn shell_operator_menu_restricts_existing_binding_to_its_operator_account_and_generation() {
    let store = SecurityStore::in_memory().unwrap();
    shell_operator_add_users(&store);
    let key = shell_operator_key();
    assert!(store.can_enroll(&key, "operator").unwrap());
    let binding = store
        .enroll_operator(shell_operator_test_proof(&store, &key, "operator"))
        .unwrap();
    assert!(!store.can_enroll(&key, "operator").unwrap());
    assert!(!store.can_enroll(&key, "other-operator").unwrap());
    let owned = store
        .operator_bindings(key.installation, "operator", "os-account-incarnation")
        .unwrap();
    assert_eq!(owned, [binding]);
}

#[test]
fn shell_operator_account_recreation_retires_binding_and_pending_proof() {
    for id in ["requester", "operator"] {
        let store = SecurityStore::in_memory().unwrap();
        shell_operator_add_users(&store);
        let key = shell_operator_key();
        let grant = |key| shell_operator_test_proof(&store, key, "operator");
        store.enroll_operator(grant(&key)).unwrap();
        let mut next = key.clone();
        next.purpose = Purpose::Unlock("git".into());
        let pending = grant(&next);
        {
            let conn = store.conn.lock().unwrap();
            conn.execute("DELETE FROM users WHERE user_id = ?1", [id])
                .unwrap();
        }
        let role = if id == "operator" {
            UserRole::Admin
        } else {
            UserRole::Member
        };
        store.create_user(id, id, role).unwrap();
        assert_eq!(store.enroll_operator(pending), Err(BindingError::Stale));
        assert!(store.enroll_operator(grant(&key)).is_ok());
    }
}

#[test]
fn shell_operator_device_retirement_during_consent_cannot_publish_binding() {
    let store = SecurityStore::in_memory().unwrap();
    shell_operator_add_users(&store);
    let key = shell_operator_key();
    {
        let conn = store.conn.lock().unwrap();
        conn.execute("INSERT INTO devices (device_id,device_name,device_type,public_key,fingerprint,created_at,approved_at,user_id) VALUES ('d','desktop','panel',x'00','f',0,0,'operator')", []).unwrap();
        conn.execute("INSERT INTO tokens (token_id,device_id,token_hash,role,scopes,issued_at,expires_at) VALUES ('t','d','h','admin','[]',0,?1)", [current_timestamp_ms() + 60000]).unwrap();
    }
    let issue = || shell_operator_test_proof(&store, &key, "operator").for_device("t", "d");
    let proof = issue();
    assert!(store.revoke_device_token("t").unwrap());
    assert_eq!(
        store.enroll_operator(proof),
        Err(BindingError::Unauthorized)
    );
    assert!(store
        .enroll_operator(shell_operator_test_proof(&store, &key, "operator"))
        .is_ok());
}

#[test]
fn shell_operator_unused_proof_cannot_survive_revocation() {
    let store = SecurityStore::in_memory().unwrap();
    shell_operator_add_users(&store);
    let key = shell_operator_key();
    let delayed = shell_operator_test_proof(&store, &key, "operator");
    let binding = store
        .enroll_operator(shell_operator_test_proof(&store, &key, "operator"))
        .unwrap();
    store
        .revoke_operator(&key, binding.generation, "operator")
        .unwrap();
    assert_eq!(store.enroll_operator(delayed), Err(BindingError::Stale));
}

#[test]
fn shell_operator_unused_proof_cannot_survive_role_restoration() {
    let store = SecurityStore::in_memory().unwrap();
    shell_operator_add_users(&store);
    let delayed = shell_operator_test_proof(&store, &shell_operator_key(), "operator");
    for role in [UserRole::Member, UserRole::Admin] {
        store
            .update_user("operator", None, Some(role), None)
            .unwrap();
    }
    assert_eq!(store.enroll_operator(delayed), Err(BindingError::Stale));
}

fn shell_operator_effect_fixture() -> (SecurityStore, Binding) {
    let store = SecurityStore::in_memory().unwrap();
    shell_operator_add_users(&store);
    store
        .upsert_device(&DeviceUpsertData {
            device_id: "device",
            device_name: "Panel",
            device_type: Some(crate::gateway::security::PANEL_DEVICE_TYPE),
            public_key: b"test",
            fingerprint: "device",
            role: "member",
            scopes: &[],
            user_id: Some("requester"),
        })
        .unwrap();
    store
        .issue_device_token(
            "token",
            "device",
            "hash",
            "member",
            &[],
            current_timestamp_ms() + 60_000,
        )
        .unwrap();
    let binding = store
        .enroll_operator(shell_operator_test_proof(
            &store,
            &shell_operator_key(),
            "operator",
        ))
        .unwrap();
    (store, binding)
}

#[test]
fn shell_operator_revoke_before_release() {
    let (store, binding) = shell_operator_effect_fixture();
    let guard = || {
        store
            .try_shell_account_guard("token", "device", "requester", UserRole::Member)
            .unwrap()
            .unwrap()
    };
    let mut releases = 0;
    let mut changed = binding.clone();
    changed.os_account_incarnation.push('x');
    assert!(guard()
        .try_with_binding(&changed, || releases += 1)
        .is_err());
    assert_eq!(guard().operator_binding(&binding.key).unwrap(), binding);
    store
        .revoke_operator(&binding.key, binding.generation, "operator")
        .unwrap();
    let new = store
        .enroll_operator(shell_operator_test_proof(&store, &binding.key, "operator"))
        .unwrap();
    assert!(guard()
        .try_with_binding(&binding, || releases += 1)
        .is_err());
    assert_eq!(releases, 0);
    guard().try_with_binding(&new, || releases += 1).unwrap();
    assert_eq!(releases, 1);
}

#[test]
fn shell_operator_revoke_before_publication() {
    use aleph_desktop::shell_auth::NativeStatus;
    let (store, binding) = shell_operator_effect_fixture();
    let guard = || {
        store
            .try_shell_account_guard("token", "device", "requester", UserRole::Member)
            .unwrap()
            .unwrap()
    };
    guard().try_with_binding(&binding, || ()).unwrap();
    store
        .revoke_operator(&binding.key, binding.generation, "operator")
        .unwrap();
    let status = guard()
        .try_with_binding(&binding, || NativeStatus::Verified)
        .unwrap_or(NativeStatus::Unknown);
    assert_eq!(status, NativeStatus::Unknown);
}

#[test]
fn shell_operator_unique_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("security.db");
    for path in [None, Some(path)] {
        let open = || match &path {
            Some(path) => SecurityStore::open(path).unwrap(),
            None => SecurityStore::in_memory().unwrap(),
        };
        let mut store = open();
        shell_operator_add_users(&store);
        let key = shell_operator_key();
        for actor in ["requester", "unknown"] {
            assert_eq!(
                store.enroll_operator(shell_operator_test_proof(&store, &key, actor)),
                Err(BindingError::Unauthorized)
            );
        }
        let first = store
            .enroll_operator(shell_operator_test_proof(&store, &key, "operator"))
            .unwrap();
        if path.is_some() {
            drop(store);
            store = open();
        }
        let second =
            store.enroll_operator(shell_operator_test_proof(&store, &key, "other-operator"));
        assert_eq!(second, Err(BindingError::Occupied));
        for actor in ["requester", "other-operator", "unknown"] {
            assert_eq!(
                store.revoke_operator(&key, first.generation, actor),
                Err(BindingError::Unauthorized)
            );
        }
        store
            .revoke_operator(&key, first.generation, "operator")
            .unwrap();
        if path.is_some() {
            drop(store);
            store = open();
        }
        let reenrolled = store
            .enroll_operator(shell_operator_test_proof(&store, &key, "other-operator"))
            .unwrap();
        assert!(reenrolled.generation > first.generation);
        assert_eq!(
            store.revoke_operator(&key, first.generation, "other-operator"),
            Err(BindingError::Stale)
        );
        assert_eq!(
            store.revoke_operator(&key, reenrolled.generation, "operator"),
            Err(BindingError::Unauthorized)
        );
        assert_eq!(
            store.enroll_operator(shell_operator_test_proof(&store, &key, "operator")),
            Err(BindingError::Occupied)
        );
        let conn = store.conn.lock().unwrap();
        let old_revoked: bool = conn
            .query_row(
                "SELECT revoked_at_ms IS NOT NULL FROM shell_operator_bindings WHERE generation = ?1",
                [first.generation],
                |row| row.get(0),
            )
            .unwrap();
        assert!(old_revoked);
    }
}

#[test]
fn shell_operator_unique_principal_changes_revoke_across_connections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("security.db");
    let store = SecurityStore::open(&path).unwrap();
    let admin = SecurityStore::open(&path).unwrap();
    shell_operator_add_users(&store);
    let key = shell_operator_key();
    for (principal, role, status) in [
        ("operator", None, Some(UserStatus::Deactivated)),
        ("requester", None, Some(UserStatus::Deactivated)),
        ("operator", Some(UserRole::Member), None),
    ] {
        let first = store
            .enroll_operator(shell_operator_test_proof(&store, &key, "operator"))
            .unwrap();
        admin.update_user(principal, None, role, status).unwrap();
        assert_eq!(
            store.enroll_operator(shell_operator_test_proof(&store, &key, "operator")),
            Err(BindingError::Unauthorized)
        );
        admin
            .update_user(
                principal,
                None,
                role.map(|_| UserRole::Admin),
                status.map(|_| UserStatus::Active),
            )
            .unwrap();
        assert_eq!(
            store.revoke_operator(&key, first.generation, "operator"),
            Err(BindingError::Stale)
        );
    }
}

#[test]
fn shell_operator_unique_login_account_scope_and_canonical_grant() {
    let store = SecurityStore::in_memory().unwrap();
    shell_operator_add_users(&store);
    let key = |account: &str, scopes: &[&str]| BindingKey {
        purpose: Purpose::Login {
            host: "github.com".into(),
            account: account.into(),
            scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
        },
        ..shell_operator_key()
    };
    let first = store
        .enroll_operator(shell_operator_test_proof(
            &store,
            &key("alice", &["repo", "read:user", "repo"]),
            "operator",
        ))
        .unwrap();
    assert_eq!(first.key, key("alice", &["read:user", "repo"]));
    let persisted: String = store
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT scopes FROM shell_operator_bindings WHERE generation = ?1",
            [first.generation],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(persisted, r#"["read:user","repo"]"#);
    assert_eq!(
        store.enroll_operator(shell_operator_test_proof(
            &store,
            &key("alice", &["read:user"]),
            "other-operator"
        )),
        Err(BindingError::Occupied)
    );
    assert!(store
        .enroll_operator(shell_operator_test_proof(
            &store,
            &key("bob", &["read:user", "repo"]),
            "operator"
        ))
        .is_ok());
}

#[test]
fn shell_operator_unique_concurrent_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("security.db");
    let store = SecurityStore::open(&path).unwrap();
    shell_operator_add_users(&store);
    let key = shell_operator_key();
    let generation = store
        .enroll_operator(shell_operator_test_proof(&store, &key, "operator"))
        .unwrap()
        .generation;
    let other = SecurityStore::open(&path).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let (first, second) = std::thread::scope(|scope| {
        let revoke = |handle: &SecurityStore| {
            barrier.wait();
            handle.revoke_operator(&key, generation, "operator")
        };
        let first = scope.spawn(move || revoke(&store));
        let second = revoke(&other);
        (first.join().unwrap(), second)
    });
    assert!(matches!(
        (first, second),
        (Ok(()), Err(BindingError::Stale)) | (Err(BindingError::Stale), Ok(()))
    ));
}

#[test]
fn shell_operator_unique_migrates_existing_v19_users() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("security.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA user_version = 19;
         CREATE TABLE users (
             user_id TEXT PRIMARY KEY, display_name TEXT NOT NULL,
             role TEXT NOT NULL, status TEXT NOT NULL, created_at INTEGER NOT NULL
         );
         INSERT INTO users VALUES ('operator', 'Existing Operator', 'admin', 'active', 1);
         INSERT INTO users VALUES ('requester', 'Existing Requester', 'member', 'active', 2);
         CREATE TABLE devices (user_id TEXT, device_type TEXT);",
    )
    .unwrap();
    drop(conn);

    let store = SecurityStore::open(&path).unwrap();
    let key = shell_operator_key();
    let first = store
        .enroll_operator(shell_operator_test_proof(&store, &key, "operator"))
        .unwrap();
    assert_eq!(store.get_schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(store.get_user("operator").unwrap().unwrap().created_at, 1);
    store.set_schema_version(19).unwrap();
    store.migrate().unwrap();
    store
        .conn
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER shell_operator_on_user_delete; PRAGMA user_version = 20;")
        .unwrap();
    store.migrate().unwrap();
    assert_eq!(store.get_schema_version().unwrap(), SCHEMA_VERSION);
    store
        .revoke_operator(&key, first.generation, "operator")
        .unwrap();
    let pending = shell_operator_test_proof(&store, &key, "operator");
    store
        .conn
        .lock()
        .unwrap()
        .execute("DELETE FROM users WHERE user_id = 'requester'", [])
        .unwrap();
    store
        .create_user("requester", "New requester", UserRole::Member)
        .unwrap();
    assert_eq!(store.enroll_operator(pending), Err(BindingError::Stale));
}

#[test]
fn v14_retry_preserves_master_token_when_identity_columns_already_exist() {
    let store = SecurityStore::in_memory().unwrap();
    store
        .set_shared_token_with_secret("synthetic-hash", &[7; 32], Some("synthetic-master"))
        .unwrap();
    // A partial upgrade can finish ALTERs without advancing the schema version.
    store.set_schema_version(13).unwrap();
    store
        .migrate()
        .expect("existing columns must not force an in-memory fallback");
    assert_eq!(
        store.get_shared_token_plaintext().unwrap().as_deref(),
        Some("synthetic-master")
    );
    assert_eq!(store.get_schema_version().unwrap(), SCHEMA_VERSION);
}

#[test]
fn test_schema_migration() {
    let store = SecurityStore::in_memory().unwrap();
    assert_eq!(store.get_schema_version().unwrap(), SCHEMA_VERSION);
}

/// The half a fresh store can never exercise: an EXISTING `security_audit_log`
/// has to gain `actor_user`, or every `ScopedContentRead` the trace handlers
/// emit dies in the drain with `no such column` — logged once at `error!` and
/// otherwise silent, which is precisely the failure mode an audit trail must
/// not have.
#[test]
fn v15_adds_the_audit_actor_column_to_a_pre_v15_store() {
    let store = SecurityStore::in_memory().unwrap();
    {
        let conn = store.conn.lock().unwrap_or_else(|e| e.into_inner());
        // The historical shape, inlined on purpose: it is what the constant
        // USED to say, so it cannot be sourced from the constant.
        conn.execute_batch(
            "DROP TABLE security_audit_log;
             CREATE TABLE security_audit_log (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 timestamp INTEGER NOT NULL DEFAULT (strftime('%s', 'now')),
                 event_type TEXT NOT NULL,
                 severity TEXT NOT NULL,
                 source_ip TEXT,
                 session_id TEXT,
                 detail TEXT NOT NULL
             );",
        )
        .unwrap();
        assert!(
            conn.prepare("SELECT actor_user FROM security_audit_log LIMIT 0")
                .is_err(),
            "the fixture must start WITHOUT the column or this test proves nothing"
        );
    }
    store.set_schema_version(14).unwrap();

    store.migrate().unwrap();

    store
        .insert_audit_entry(&crate::security::audit::AuditEntry::scoped_content_read(
            "u-bob",
            None,
            "trace.get",
        ))
        .unwrap();
    let conn = store.conn.lock().unwrap_or_else(|e| e.into_inner());
    let actor: Option<String> = conn
        .query_row("SELECT actor_user FROM security_audit_log", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(actor.as_deref(), Some("u-bob"));
}

/// …and the other half: a store created from scratch already has the column
/// (v7 builds the table from the current `AUDIT_LOG_SCHEMA`), so the v15 arm
/// must probe rather than trust the version gate. Without the probe this is a
/// `duplicate column name` on every FIRST boot — the version gate alone is
/// what v14's two ALTERs could rely on and this one cannot.
#[test]
fn v15_is_idempotent_when_the_column_is_already_there() {
    let store = SecurityStore::in_memory().unwrap();
    store.set_schema_version(14).unwrap();
    store
        .migrate()
        .expect("re-running v15 over an existing column must not be an error");
    assert_eq!(store.get_schema_version().unwrap(), SCHEMA_VERSION);
}

/// The v16 twin, and the one migration in this file with **rows already in the
/// table**. A fresh store cannot exercise it: `IDENTITY_SCHEMA` now carries
/// `principal`, so every from-scratch install gets the column for free and the
/// path that matters — an installation that has been recording since before it
/// existed — is exactly the one an isolated fixture never reaches.
///
/// Two things have to hold, and the second is the one worth the test: the
/// column arrives, AND the rows that were already there survive with NULL.
/// A `principal`-less row is what every pre-v16 record is, and `NULL` is the
/// value the preimage treats as "contributes no bytes" — so this is also what
/// keeps those rows verifying under the signatures they were written with.
#[test]
fn v16_adds_the_ledger_principal_column_to_a_store_that_already_has_records() {
    let store = SecurityStore::in_memory().unwrap();
    {
        let conn = store.conn.lock().unwrap_or_else(|e| e.into_inner());
        // The historical shape, inlined on purpose — it is what the constant
        // USED to say, so it cannot be sourced from the constant.
        conn.execute_batch(
            "DROP TABLE agent_ledger;
             CREATE TABLE agent_ledger (
                 agent_id   TEXT NOT NULL,
                 seq        INTEGER NOT NULL,
                 prev_hash  BLOB,
                 hash       BLOB NOT NULL,
                 signature  BLOB NOT NULL,
                 signer_fp  TEXT NOT NULL,
                 action     TEXT NOT NULL,
                 target     TEXT NOT NULL,
                 outcome    TEXT NOT NULL,
                 args_fp    TEXT,
                 detail     TEXT NOT NULL,
                 at_ms      INTEGER NOT NULL,
                 PRIMARY KEY (agent_id, seq)
             );
             INSERT INTO agent_ledger
                 (agent_id, seq, prev_hash, hash, signature, signer_fp, action, target,
                  outcome, args_fp, detail, at_ms)
             VALUES ('main', 1, NULL, x'00', x'00', 'fp', 'tool_call', 'bash',
                     'ok', NULL, 'pre-existing row', 1);",
        )
        .unwrap();
        assert!(
            conn.prepare("SELECT principal FROM agent_ledger LIMIT 0")
                .is_err(),
            "the fixture must start WITHOUT the column or this test proves nothing"
        );
    }
    store.set_schema_version(15).unwrap();

    store.migrate().unwrap();

    let conn = store.conn.lock().unwrap_or_else(|e| e.into_inner());
    let (detail, principal): (String, Option<String>) = conn
        .query_row(
            "SELECT detail, principal FROM agent_ledger WHERE agent_id='main' AND seq=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("the row written before the column existed must still be there");
    assert_eq!(detail, "pre-existing row");
    assert_eq!(
        principal, None,
        "an existing row must read as naming nobody, which is what its signature covers"
    );
}

/// …and the other half, same shape as v15's: a store created from scratch
/// already has the column (an earlier arm ran `IDENTITY_SCHEMA`, which now
/// carries it), so the v16 arm must probe rather than trust the version gate.
/// Without the probe this is `duplicate column name` on every FIRST boot.
#[test]
fn v16_is_idempotent_when_the_ledger_column_is_already_there() {
    let store = SecurityStore::in_memory().unwrap();
    store.set_schema_version(15).unwrap();
    store
        .migrate()
        .expect("re-running v16 over an existing column must not be an error");
    assert_eq!(store.get_schema_version().unwrap(), SCHEMA_VERSION);
}

/// Proves the v17 arm actually runs `migrate()` from a pre-v17 state and
/// leaves a real, usable table behind — not just that a store already at
/// `SCHEMA_VERSION` happens to have one (a fresh `in_memory()` store would
/// pass that trivially even if this arm's SQL were never reached).
#[test]
fn v17_creates_the_spend_ledger_table_from_a_pre_v17_store() {
    let store = SecurityStore::in_memory().unwrap();
    store.set_schema_version(16).unwrap();
    {
        // `in_memory()` already ran every arm, including v17 — drop what it
        // built so this store is genuinely pre-v17, not just labeled as one.
        let conn = store.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute("DROP TABLE spend_ledger", []).unwrap();
        assert!(
            conn.prepare("SELECT 1 FROM spend_ledger LIMIT 0").is_err(),
            "the fixture must start WITHOUT the table or this test proves nothing"
        );
    }

    store.migrate().unwrap();

    {
        let conn = store.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO spend_ledger \
             (principal_id, period_start, usd, unpriced_calls, partial_calls, updated_at) \
             VALUES ('u-bob', 1000, 1.5, 0, 0, 1000)",
            [],
        )
        .expect("the v17 arm must have created spend_ledger");
        let usd: f64 = conn
            .query_row(
                "SELECT usd FROM spend_ledger WHERE principal_id = 'u-bob' AND period_start = 1000",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(usd, 1.5);
        // `conn`'s guard must drop before `get_schema_version()` below takes
        // the same non-reentrant lock, or this test deadlocks itself.
    }
    assert_eq!(store.get_schema_version().unwrap(), SCHEMA_VERSION);
}

/// A store that has been pairing devices since before revocation existed must
/// gain `revoked_at`, or the deactivation sweep's fourth leg dies with
/// `no such column` — best-effort, so it would be logged once and otherwise
/// silent while every burned ticket stayed redeemable.
#[test]
fn v18_adds_the_ticket_revocation_column_to_a_pre_v18_store() {
    let store = SecurityStore::in_memory().unwrap();
    {
        let conn = store.conn.lock().unwrap_or_else(|e| e.into_inner());
        // The historical shape, inlined on purpose (as v15's fixture is): it
        // is what the table used to be, so it cannot be sourced from the
        // constant that describes what it is now.
        conn.execute_batch(
            "DROP TABLE bootstrap_tickets;
             CREATE TABLE bootstrap_tickets (
                 code                    TEXT PRIMARY KEY,
                 created_at              INTEGER NOT NULL,
                 expires_at              INTEGER NOT NULL,
                 consumed_at             INTEGER,
                 consumed_by_device_id   TEXT,
                 user_id                 TEXT
             );",
        )
        .unwrap();
        assert!(
            conn.prepare("SELECT revoked_at FROM bootstrap_tickets LIMIT 0")
                .is_err(),
            "the fixture must start WITHOUT the column or this test proves nothing"
        );
    }
    store.set_schema_version(17).unwrap();

    store.migrate().unwrap();

    store
        .create_bootstrap_ticket("bt-legacy", 60_000, Some("u-alice"))
        .unwrap();
    assert_eq!(
        store.revoke_bootstrap_tickets_for_user("u-alice").unwrap(),
        1,
        "the v18 arm must have created revoked_at"
    );
    assert_eq!(store.get_schema_version().unwrap(), SCHEMA_VERSION);
}

/// …and the re-entrant half: `migrate()` re-run over a store that already has
/// the column must not abort with `duplicate column name`. Without the probe
/// this test is red and it takes every later arm down with it.
#[test]
fn v18_is_idempotent_when_the_ticket_column_is_already_there() {
    let store = SecurityStore::in_memory().unwrap();
    store.set_schema_version(17).unwrap();
    store
        .migrate()
        .expect("re-running v18 over an existing column must not be an error");
    assert_eq!(store.get_schema_version().unwrap(), SCHEMA_VERSION);
}

/// A store that was already handing out pairing tickets before the handle
/// column existed must come out of the upgrade with every outstanding one
/// still addressable. The `ALTER` alone is not enough: a live row left with a
/// NULL `ticket_id` fails `list_bootstrap_tickets` outright — the listing
/// deliberately does not filter such a row away (silently omitting a
/// still-redeemable credential is the wrong direction to fail in), so an
/// operator upgrading a real database would lose BOTH `pair --list` and
/// `gateway.ticket.list` and be left in exactly the "a live credential nothing
/// can cancel" state this family exists to remove.
#[test]
fn v19_backfills_a_ticket_outstanding_across_the_upgrade() {
    let store = SecurityStore::in_memory().unwrap();
    let now = current_timestamp_ms();
    {
        let conn = store.conn.lock().unwrap_or_else(|e| e.into_inner());
        // The historical v18 shape, inlined on purpose (as v15's and v18's
        // fixtures are): it is what the table used to be, so it cannot be
        // sourced from the constant that describes what it is now.
        conn.execute_batch(
            "DROP TABLE bootstrap_tickets;
             CREATE TABLE bootstrap_tickets (
                 code                    TEXT PRIMARY KEY,
                 created_at              INTEGER NOT NULL,
                 expires_at              INTEGER NOT NULL,
                 consumed_at             INTEGER,
                 consumed_by_device_id   TEXT,
                 user_id                 TEXT,
                 revoked_at              INTEGER
             );",
        )
        .unwrap();
        assert!(
            conn.prepare("SELECT ticket_id FROM bootstrap_tickets LIMIT 0")
                .is_err(),
            "the fixture must start WITHOUT the column or this test proves nothing"
        );
        // TWO still-live legacy rows, not one: the arm builds a UNIQUE index
        // over the values it backfills, and a single row can never collide.
        // Raw inserts — `create_bootstrap_ticket` writes a `ticket_id` itself,
        // so minting through it would produce no legacy row at all.
        conn.execute(
            "INSERT INTO bootstrap_tickets (code, created_at, expires_at, user_id) \
             VALUES ('legacy-bound', ?1, ?2, 'u-alice')",
            rusqlite::params![now - 2_000, now + 600_000],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bootstrap_tickets (code, created_at, expires_at, user_id) \
             VALUES ('legacy-unbound', ?1, ?2, NULL)",
            rusqlite::params![now - 1_000, now + 600_000],
        )
        .unwrap();
    }
    store.set_schema_version(18).unwrap();

    store.migrate().unwrap();

    // Assert the EFFECT the operator depends on, not the column's presence.
    let listed = store
        .list_bootstrap_tickets()
        .expect("a NULL ticket_id fails the whole call, so the backfill must have run");
    assert_eq!(
        listed.len(),
        2,
        "both legacy rows were still redeemable and must survive as addressable rows"
    );
    assert!(
        listed.iter().all(|t| !t.ticket_id.is_empty()),
        "a backfilled row must carry a usable handle, not an empty string"
    );
    assert_ne!(
        listed[0].ticket_id, listed[1].ticket_id,
        "the backfill must mint a DISTINCT handle per row, or the UNIQUE index \
         the same arm builds over them cannot be created and migrate() aborts"
    );
    assert!(
        store.revoke_bootstrap_ticket(&listed[0].ticket_id).unwrap(),
        "the handle the listing hands out must be the one revocation accepts"
    );
    assert_eq!(store.get_schema_version().unwrap(), SCHEMA_VERSION);
}

/// …and the re-entrant half: `migrate()` re-run over a store that already has
/// `ticket_id` must not abort with `duplicate column name`. Named for v19 so a
/// typo in this arm's probe fails here, instead of taking every later arm —
/// and somebody else's test — down with it.
#[test]
fn v19_is_idempotent_when_the_handle_column_is_already_there() {
    let store = SecurityStore::in_memory().unwrap();
    store.set_schema_version(18).unwrap();
    store
        .migrate()
        .expect("re-running v19 over an existing column must not be an error");
    assert_eq!(store.get_schema_version().unwrap(), SCHEMA_VERSION);
}

#[test]
fn test_device_crud() {
    let store = SecurityStore::in_memory().unwrap();

    store
        .upsert_device(&DeviceUpsertData {
            device_id: "dev-1",
            device_name: "Test Device",
            device_type: Some("macos"),
            public_key: &[1u8; 32],
            fingerprint: "abc123",
            role: "operator",
            scopes: &["*".to_string()],
            user_id: None,
        })
        .unwrap();

    let devices = store.list_devices().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].device_name, "Test Device");
    assert_eq!(devices[0].fingerprint, "abc123");

    let by_fp = store.get_device_by_fingerprint("abc123").unwrap().unwrap();
    assert_eq!(by_fp.device_id, "dev-1");

    assert!(store.revoke_device("dev-1").unwrap());
    assert!(!store.is_device_approved("dev-1").unwrap());
}
