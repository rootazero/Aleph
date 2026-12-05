use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use serde_json::{json, Value};
use tempfile::TempDir;

use super::*;

const SESSION: &str = "agent:main:code";
const OPERATION: &str = "launch-batch-1";
const FINGERPRINT: &str = "sha256:request-one";

fn fixture() -> (TempDir, FileOperationReceiptStore) {
    let directory = tempfile::tempdir().expect("temporary receipt root");
    let store = FileOperationReceiptStore::new(directory.path().join("receipts"));
    (directory, store)
}

fn key<'a>(operation_id: &'a str) -> OperationKey<'a> {
    OperationKey::new(SESSION, operation_id)
}

fn claimed(claim: Claim) -> OperationReceipt {
    match claim {
        Claim::Claimed(receipt) => receipt,
        Claim::Existing(receipt) => panic!("expected a new claim, got {receipt:?}"),
    }
}

#[test]
fn missing_status_is_none_and_claim_persists_pending_status() {
    let (_directory, store) = fixture();
    assert_eq!(store.status(key(OPERATION)).expect("missing status"), None);

    let status = json!({"workers": [{"id": "a", "state": "launching"}]});
    let receipt = claimed(
        store
            .claim(key(OPERATION), FINGERPRINT, status.clone())
            .expect("claim"),
    );

    assert_eq!(receipt.session_key, SESSION);
    assert_eq!(receipt.operation_id, OPERATION);
    assert_eq!(receipt.request_fingerprint, FINGERPRINT);
    assert_eq!(receipt.revision, 0);
    assert_eq!(receipt.state, ReceiptState::Pending);
    assert_eq!(receipt.status, status);
    assert_eq!(
        store.status(key(OPERATION)).expect("stored status"),
        Some(receipt)
    );
}

#[test]
fn restart_returns_existing_pending_receipt_without_authorizing_another_effect() {
    let (directory, store) = fixture();
    let root = directory.path().join("receipts");
    let original = claimed(
        store
            .claim(key(OPERATION), FINGERPRINT, json!({"launch": "started"}))
            .expect("first claim"),
    );
    drop(store);

    let reopened = FileOperationReceiptStore::new(root);
    let retry = reopened
        .claim(key(OPERATION), FINGERPRINT, json!({"launch": "started"}))
        .expect("retry claim");
    match retry {
        Claim::Existing(receipt) => {
            assert_eq!(receipt, original);
            assert_eq!(receipt.state, ReceiptState::Pending);
        }
        Claim::Claimed(receipt) => panic!("restart duplicated the launch claim: {receipt:?}"),
    }
}

#[test]
fn same_identity_with_a_different_fingerprint_is_rejected_without_mutation() {
    let (_directory, store) = fixture();
    let original = claimed(
        store
            .claim(key(OPERATION), FINGERPRINT, json!({"attempt": 1}))
            .expect("first claim"),
    );

    let error = store
        .claim(
            key(OPERATION),
            "sha256:different-request",
            json!({"attempt": 2}),
        )
        .expect_err("different request must not share the identity");
    assert!(matches!(error, ReceiptError::FingerprintMismatch));
    assert_eq!(
        store.status(key(OPERATION)).expect("status after conflict"),
        Some(original)
    );
}

#[test]
fn concurrent_claims_have_exactly_one_effect_owner() {
    let (directory, store) = fixture();
    let store = Arc::new(store);
    let effects = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(8));
    let mut threads = Vec::new();

    for _ in 0..8 {
        let store = Arc::clone(&store);
        let effects = Arc::clone(&effects);
        let barrier = Arc::clone(&barrier);
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            let claim = store
                .claim(key(OPERATION), FINGERPRINT, json!({"pending": true}))
                .expect("concurrent claim");
            if matches!(claim, Claim::Claimed(_)) {
                effects.fetch_add(1, Ordering::SeqCst);
            }
            claim.into_receipt()
        }));
    }

    let receipts: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().expect("claimant thread"))
        .collect();
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    assert!(receipts.iter().all(|receipt| receipt == &receipts[0]));

    let reopened = FileOperationReceiptStore::new(directory.path().join("receipts"));
    assert_eq!(
        reopened.status(key(OPERATION)).expect("durable receipt"),
        Some(receipts[0].clone())
    );
}

#[test]
fn compare_and_transition_rejects_stale_writers() {
    let (_directory, store) = fixture();
    let receipt = claimed(
        store
            .claim(key(OPERATION), FINGERPRINT, json!({"step": "claimed"}))
            .expect("claim"),
    );
    let current = store
        .compare_and_transition(
            key(OPERATION),
            FINGERPRINT,
            receipt.revision,
            ReceiptState::Pending,
            json!({"step": "published", "candidate": "artifact-1"}),
        )
        .expect("first transition");
    assert_eq!(current.revision, 1);

    let error = store
        .compare_and_transition(
            key(OPERATION),
            FINGERPRINT,
            receipt.revision,
            ReceiptState::Pending,
            json!({"step": "stale overwrite"}),
        )
        .expect_err("stale writer must lose");
    assert!(matches!(
        error,
        ReceiptError::RevisionMismatch {
            expected: 0,
            actual: 1
        }
    ));
    assert_eq!(
        store
            .status(key(OPERATION))
            .expect("status")
            .map(|r| r.status),
        Some(json!({"step": "published", "candidate": "artifact-1"}))
    );
}

#[test]
fn concurrent_compare_and_transition_has_one_winner() {
    let (_directory, store) = fixture();
    claimed(
        store
            .claim(key(OPERATION), FINGERPRINT, Value::Null)
            .expect("claim"),
    );
    let store = Arc::new(store);
    let barrier = Arc::new(Barrier::new(2));
    let mut threads = Vec::new();

    for worker in ["a", "b"] {
        let store = Arc::clone(&store);
        let barrier = Arc::clone(&barrier);
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            store.compare_and_transition(
                key(OPERATION),
                FINGERPRINT,
                0,
                ReceiptState::Pending,
                json!({"winner": worker}),
            )
        }));
    }

    let results: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().expect("transition thread"))
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(results.iter().filter(|result| result.is_err()).count(), 1);
    assert!(results.iter().any(|result| matches!(
        result,
        Err(ReceiptError::RevisionMismatch {
            expected: 0,
            actual: 1
        })
    )));
    let final_receipt = store
        .status(key(OPERATION))
        .expect("status")
        .expect("receipt");
    assert_eq!(final_receipt.revision, 1);
    assert!(
        final_receipt.status == json!({"winner": "a"})
            || final_receipt.status == json!({"winner": "b"})
    );
}

#[test]
fn settlement_is_durable_and_terminal() {
    let (directory, store) = fixture();
    let receipt = claimed(
        store
            .claim(key(OPERATION), FINGERPRINT, json!("launching"))
            .expect("claim"),
    );
    let final_status = json!({
        "result": "uncertain",
        "expected_tree": "0123456789abcdef",
        "candidate_retained": true,
        "details": [null, 42, "明"]
    });
    let settled = store
        .settle(
            key(OPERATION),
            FINGERPRINT,
            receipt.revision,
            final_status.clone(),
        )
        .expect("settle");
    assert_eq!(settled.state, ReceiptState::Settled);
    assert_eq!(settled.revision, 1);
    assert_eq!(settled.status, final_status);

    let error = store
        .compare_and_transition(
            key(OPERATION),
            FINGERPRINT,
            settled.revision,
            ReceiptState::Settled,
            json!({"result": "overwritten"}),
        )
        .expect_err("terminal result must be immutable");
    assert!(matches!(
        error,
        ReceiptError::AlreadySettled { revision: 1 }
    ));

    let reopened = FileOperationReceiptStore::new(directory.path().join("receipts"));
    assert_eq!(
        reopened.status(key(OPERATION)).expect("reopened status"),
        Some(settled)
    );
}

#[test]
fn every_mutation_validates_the_request_fingerprint() {
    let (_directory, store) = fixture();
    claimed(
        store
            .claim(key(OPERATION), FINGERPRINT, Value::Null)
            .expect("claim"),
    );
    let error = store
        .settle(key(OPERATION), "sha256:wrong", 0, json!({"done": true}))
        .expect_err("wrong fingerprint must not settle");
    assert!(matches!(error, ReceiptError::FingerprintMismatch));
    assert_eq!(
        store
            .status(key(OPERATION))
            .expect("status")
            .expect("receipt")
            .state,
        ReceiptState::Pending
    );
}

#[test]
fn sessions_are_independent_for_the_same_operation_id() {
    let (_directory, store) = fixture();
    let first = claimed(
        store
            .claim(
                OperationKey::new("session-a", OPERATION),
                FINGERPRINT,
                json!("a"),
            )
            .expect("session A"),
    );
    let second = claimed(
        store
            .claim(
                OperationKey::new("session-b", OPERATION),
                FINGERPRINT,
                json!("b"),
            )
            .expect("session B"),
    );
    assert_eq!(first.status, json!("a"));
    assert_eq!(second.status, json!("b"));
}

#[test]
fn hostile_and_long_identity_segments_stay_inside_the_receipt_root() {
    let (directory, store) = fixture();
    let root = directory.path().join("receipts");
    let hostile_session = "../../outside/明\\session";
    let hostile_operation = format!("../../../escaped/..\\CON:{}", "x".repeat(8192));
    let hostile_key = OperationKey::new(hostile_session, &hostile_operation);

    let receipt = claimed(
        store
            .claim(hostile_key, FINGERPRINT, json!({"safe": true}))
            .expect("hostile identity claim"),
    );
    assert_eq!(receipt.operation_id, hostile_operation);
    assert!(store.receipt_path(hostile_key).starts_with(&root));
    assert!(store.lock_path(hostile_key).starts_with(&root));
    assert!(!directory.path().join("outside").exists());
    assert!(!directory.path().join("escaped").exists());

    let file_name = store
        .receipt_path(hostile_key)
        .file_name()
        .expect("receipt file name")
        .to_string_lossy()
        .into_owned();
    assert_eq!(file_name.len(), 64 + ".json".len());
    assert_eq!(
        store.status(hostile_key).expect("hostile status"),
        Some(receipt)
    );
}

#[test]
fn swapped_receipt_cannot_impersonate_another_identity() {
    let (_directory, store) = fixture();
    let receipt = claimed(
        store
            .claim(key(OPERATION), FINGERPRINT, Value::Null)
            .expect("claim"),
    );
    let other = OperationKey::new(SESSION, "other-operation");
    fs::create_dir_all(store.session_dir(other.session_key)).expect("other session directory");
    write_receipt(&store.receipt_path(other), &receipt).expect("inject swapped receipt");

    let error = store
        .status(other)
        .expect_err("identity mismatch must be visible");
    assert!(matches!(error, ReceiptError::IdentityMismatch));
}
