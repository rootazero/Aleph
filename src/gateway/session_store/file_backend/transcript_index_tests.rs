use super::*;
use crate::session::projection::row_id;
use std::sync::atomic::Ordering;

fn projected(key: &SessionKey, seq: u64) -> MessageRecord {
    MessageRecord {
        id: row_id(&key.to_key_string(), seq),
        role: "assistant".into(),
        content: format!("message {seq}"),
        timestamp: 1_700_000_000_000 + seq as i64,
        metadata: None,
        input_tokens: 0,
        output_tokens: 0,
        tool_call_id: None,
        tool_name: None,
    }
}

fn store(temp: &tempfile::TempDir) -> FileSessionStore {
    FileSessionStore::new(FileSessionStoreConfig {
        base_dir: temp.path().to_owned(),
        ..Default::default()
    })
    .unwrap()
}

#[tokio::test]
async fn projected_appends_parse_once_and_retries_repair_failed_metadata_commit() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(&temp);
    let key = SessionKey::main("indexed-append");
    store.get_or_create(&key).await.unwrap();
    for seq in 1..=32 {
        store
            .append_message(&key, projected(&key, seq))
            .await
            .unwrap();
    }
    assert_eq!(store.transcript_reads.load(Ordering::Relaxed), 1);
    meta::failpoint::fail_next_write(&store.metadata_path(&key.to_key_string()));
    assert!(store
        .append_message(&key, projected(&key, 33))
        .await
        .is_err());
    assert_eq!(
        store
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .message_count,
        32
    );
    store
        .append_message(&key, projected(&key, 33))
        .await
        .unwrap();
    store
        .append_message(&key, projected(&key, 1))
        .await
        .unwrap();
    assert_eq!(store.transcript_reads.load(Ordering::Relaxed), 1);
    assert_eq!(
        store
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .message_count,
        33
    );
    assert_eq!(store.get_history(&key, None).await.unwrap().len(), 33);
    drop(store);
    let reopened = self::store(&temp);
    reopened
        .append_message(&key, projected(&key, 33))
        .await
        .unwrap();
    assert_eq!(
        reopened
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .message_count,
        33
    );
    assert_eq!(reopened.get_history(&key, None).await.unwrap().len(), 33);
}

#[tokio::test]
async fn projected_append_index_tracks_rewrites_truncation_reset_and_archive() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(&temp);
    let key = SessionKey::main("indexed-rewrite");
    store.get_or_create(&key).await.unwrap();
    for seq in 1..=3 {
        store
            .append_message(&key, projected(&key, seq))
            .await
            .unwrap();
    }
    store
        .stamp_and_bill_in_range(&key, 0, 4, &serde_json::json!({"run_id":"indexed"}), None)
        .await
        .unwrap();
    store
        .append_message(&key, projected(&key, 3))
        .await
        .unwrap();
    assert_eq!(store.get_history(&key, None).await.unwrap().len(), 3);
    store.truncate_messages(&key, 1).await.unwrap();
    store
        .append_message(&key, projected(&key, 2))
        .await
        .unwrap();
    assert_eq!(store.get_history(&key, None).await.unwrap().len(), 2);
    store.delete_messages_from_seq(&key, 2).await.unwrap();
    store
        .append_message(&key, projected(&key, 2))
        .await
        .unwrap();
    assert_eq!(store.get_history(&key, None).await.unwrap().len(), 2);
    assert_eq!(
        store
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .message_count,
        2
    );
    store.reset_session(&key).await.unwrap();
    store
        .append_message(&key, projected(&key, 1))
        .await
        .unwrap();
    assert_eq!(store.get_history(&key, None).await.unwrap().len(), 1);
    assert_eq!(
        store
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .message_count,
        1
    );
    store.delete_session(&key).await.unwrap();
    store.get_or_create(&key).await.unwrap();
    store
        .append_message(&key, projected(&key, 1))
        .await
        .unwrap();
    assert_eq!(store.get_history(&key, None).await.unwrap().len(), 1);
    assert_eq!(
        store
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .message_count,
        1
    );
}

#[tokio::test]
async fn raw_transcript_appends_invalidate_projected_index() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(&temp);
    let key = SessionKey::main("indexed-import");
    store.get_or_create(&key).await.unwrap();
    store
        .append_message(&key, projected(&key, 1))
        .await
        .unwrap();
    store
        .append_transcript(&key.to_key_string(), &projected(&key, 2))
        .await
        .unwrap();
    store
        .append_message(&key, projected(&key, 2))
        .await
        .unwrap();
    assert_eq!(
        store
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .message_count,
        2
    );
    assert_eq!(store.get_history(&key, None).await.unwrap().len(), 2);
}
