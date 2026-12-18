use super::MarkdownSessionStore;
use crate::memory::store::raw_memory::{
    RawMemory, RawMemorySource, RawMemoryStore, CORRECTION_PATH_PREFIX,
};

fn raw(id: &str, created_at: i64, agent: &str, path: &str) -> RawMemory {
    let mut raw = RawMemory::new(
        "Hello 世界 %/_\\\n---\n終わり\n".into(),
        RawMemorySource::Transcript,
    )
    .with_agent(agent)
    .with_session("session-a")
    .with_path(path);
    raw.id = id.into();
    raw.created_at = created_at;
    raw
}

#[tokio::test]
async fn raw_memory_archive_generation_survives_reopen_and_delayed_writes() {
    let dir = tempfile::tempdir().unwrap();
    let generation = uuid::Uuid::new_v4().to_string();
    let removed = raw(&format!("wf:{generation}:a"), 1, "owner", "before");
    let delayed = raw(&format!("wf:{generation}:b"), 2, "owner", "late");
    let first = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let concurrent = MarkdownSessionStore::new(dir.path()).await.unwrap();
    first.insert_raw_memory(&removed).await.unwrap();
    assert!(!first.remove_raw(&removed.id, "other").await.unwrap());
    assert!(!concurrent.workflow_deleted(&generation).await.unwrap());
    assert!(first.remove_raw(&removed.id, "owner").await.unwrap());
    concurrent
        .insert_raw_memory_or_ignore(&delayed)
        .await
        .unwrap();
    drop((first, concurrent));
    let reopened = MarkdownSessionStore::new(dir.path()).await.unwrap();
    reopened
        .insert_raw_memory_or_ignore(&removed)
        .await
        .unwrap();
    let resurrected_rows = reopened
        .get_raws_by_ids("owner", &[removed.id, delayed.id])
        .await
        .unwrap()
        .len();
    assert_eq!(resurrected_rows, 0);
    assert!(reopened.workflow_deleted(&generation).await.unwrap());
}

#[tokio::test]
async fn archive_chunk_batch_rolls_back_then_retries_and_deletes_together() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let generation = uuid::Uuid::new_v4().to_string();
    let chunk = |part: usize, content: &str| {
        let mut row = RawMemory::new(
            content.into(),
            RawMemorySource::Delegation {
                child_agent_id: "child".into(),
            },
        )
        .with_agent("owner")
        .with_session("root");
        row.id = format!("wf:{generation}:{part}");
        row
    };
    store
        .db
        .lock()
        .await
        .execute_batch(
            "CREATE TEMP TRIGGER abort_tail BEFORE INSERT ON raw_memory_index
         WHEN NEW.id GLOB 'wf:*:1' BEGIN SELECT RAISE(ABORT, 'tail failure'); END;",
        )
        .unwrap();
    let first = chunk(0, "first");
    assert!(store
        .insert_workflow_event(vec![first.clone(), chunk(1, "tail")])
        .await
        .is_err());
    assert!(!store.workflow_event_recorded(&first.id).await.unwrap());
    assert!(store.raw_owner(&first.id).await.unwrap().is_none());
    store
        .db
        .lock()
        .await
        .execute_batch("DROP TRIGGER abort_tail")
        .unwrap();
    let rows = vec![chunk(0, "replacement"), chunk(1, "new"), chunk(2, "end")];
    let ids: Vec<_> = rows.iter().map(|row| row.id.clone()).collect();
    store.insert_workflow_event(rows.clone()).await.unwrap();
    let (path, _) = deletion_paths(&store, &ids[2]).await;
    let hidden = path.with_extension("hidden");
    std::fs::rename(&path, &hidden).unwrap();
    assert!(store.remove_raw(&ids[1], "owner").await.is_err());
    std::fs::rename(&hidden, &path).unwrap();
    let saved = store.get_raws_by_ids("owner", &ids).await.unwrap();
    assert_eq!(saved.len(), rows.len());
    assert!(saved.iter().any(|row| row.content == "replacement"));
    assert!(store.remove_raw(&ids[1], "owner").await.unwrap());
    let other = MarkdownSessionStore::new(dir.path()).await.unwrap();
    assert!(other.workflow_event_recorded(&ids[0]).await.unwrap());
    assert!(!other.workflow_deleted(&generation).await.unwrap());
    other.insert_workflow_event(rows).await.unwrap();
    other.insert_raw_memory_or_ignore(&first).await.unwrap();
    assert!(other
        .get_raws_by_ids("owner", &ids)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn memory_connection_closes_while_raw_archival_continues() {
    use crate::memory::notes::store::NoteStore;
    use crate::memory::store::sqlite::SqliteMemoryBackend;

    let dir = tempfile::tempdir().unwrap();
    let backend = SqliteMemoryBackend::new(dir.path()).unwrap();
    let raw_store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let before = raw("before-close", 1, "owner", "raw-before");
    raw_store.insert_raw_memory(&before).await.unwrap();
    backend.close().unwrap();

    let after = raw("after-close", 2, "owner", "raw-after");
    raw_store.insert_raw_memory(&after).await.unwrap();
    let retained = raw_store
        .find_by_path("raw-after", "owner")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retained.content, after.content);
    assert_eq!(
        raw_store.raw_owner(&before.id).await.unwrap().as_deref(),
        Some("owner")
    );
    let integrity: String = raw_store
        .db
        .lock()
        .await
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");

    let replacement = SqliteMemoryBackend::new(dir.path()).unwrap();
    assert_eq!(replacement.count_all_notes().await.unwrap(), 0);
    replacement.close().unwrap();
    backend.close().unwrap();
    assert!(
        backend.count_all_notes().await.is_err(),
        "replacement must not reopen the original Memory backend"
    );
}

fn ids(rows: &[RawMemory]) -> Vec<&str> {
    rows.iter().map(|row| row.id.as_str()).collect()
}

async fn deletion_paths(
    store: &MarkdownSessionStore,
    id: &str,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let (agent, file_id): (String, String) = store
        .db
        .lock()
        .await
        .query_row(
            "SELECT agent_id, file_id FROM raw_memory_index WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let filename = format!("{}.md", uuid::Uuid::parse_str(&file_id).unwrap().simple());
    (
        store
            .base_dir
            .join("raw/memories")
            .join(super::utils::compute_sha256(agent.as_bytes()))
            .join(&filename),
        store.base_dir.join("raw/recovery").join(filename),
    )
}

#[tokio::test]
async fn raw_dashboard_page_returns_page_and_count_from_one_snapshot() {
    static READER_BLOCKED: tokio::sync::Notify = tokio::sync::Notify::const_new();

    let dir = tempfile::tempdir().unwrap();
    let reader = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let writer = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let owner = vec!["owner".to_string()];
    let first = raw("first", 2, "owner", "first");
    let second = raw("second", 2, "owner", "second");
    let mut old = raw("old", 1, "owner", "old");
    old.content = "different content".into();
    let other = raw("other", 3, "other", "other");
    let mut telemetry = raw("telemetry", 4, "owner", "telemetry");
    telemetry.source = RawMemorySource::ToolInvocation {
        tool_name: "example".into(),
        success: true,
        duration_ms: 1,
    };
    for record in [&first, &second, &old, &other, &telemetry] {
        writer.insert_raw_memory(record).await.unwrap();
    }

    let before = reader
        .raw_dashboard_page(Some(&owner), None, 2, 0)
        .await
        .unwrap();
    assert_eq!(
        (ids(&before.memories), before.total),
        (vec!["first", "second"], 3)
    );
    let matches = reader
        .raw_dashboard_page(Some(&owner), Some(" hELLo "), 1, 1)
        .await
        .unwrap();
    assert_eq!((ids(&matches.memories), matches.total), (vec!["second"], 2));
    let all_matches = reader
        .raw_dashboard_page(None, Some("hello"), 1, 0)
        .await
        .unwrap();
    assert_eq!(
        (ids(&all_matches.memories), all_matches.total),
        (vec!["other"], 3)
    );
    let empty_scope = reader
        .raw_dashboard_page(Some(&[]), None, 10, 0)
        .await
        .unwrap();
    assert!(empty_scope.memories.is_empty());
    assert_eq!(empty_scope.total, 0);
    for (limit, offset) in [(0, 0), (1, 3), (1, usize::MAX)] {
        let browse = reader
            .raw_dashboard_page(Some(&owner), Some("  "), limit, offset)
            .await
            .unwrap();
        assert!(browse.memories.is_empty());
        assert_eq!(browse.total, 3);
        let search = reader
            .raw_dashboard_page(Some(&owner), Some("HELLO"), limit, offset)
            .await
            .unwrap();
        assert!(search.memories.is_empty());
        assert_eq!(search.total, 2);
    }

    reader
        .db
        .lock()
        .await
        .busy_handler(Some(|_| {
            READER_BLOCKED.notify_one();
            std::thread::sleep(std::time::Duration::from_millis(1));
            true
        }))
        .unwrap();
    let (body, tombstone) = deletion_paths(&writer, &first.id).await;
    std::fs::create_dir_all(tombstone.parent().unwrap()).unwrap();
    let mut writer_db = writer.db.lock().await;
    let deletion = writer_db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    assert_eq!(
        deletion
            .execute("DELETE FROM raw_memory_index WHERE id = ?1", [&first.id])
            .unwrap(),
        1
    );
    // The index still exposes the old row to a deferred reader, but its body
    // has already moved as it would during remove_raw before commit.
    std::fs::rename(body, tombstone).unwrap();
    let read = reader.raw_dashboard_page(Some(&owner), None, 2, 0);
    tokio::pin!(read);
    let completed_while_deleting = tokio::select! {
        () = READER_BLOCKED.notified() => None,
        result = &mut read => Some(result),
        () = tokio::time::sleep(std::time::Duration::from_secs(5)) => {
            panic!("the page read did not reach the pending deletion");
        }
    };
    deletion.commit().unwrap();
    let during_deletion = match completed_while_deleting {
        Some(result) => result,
        None => read.await,
    }
    .unwrap();
    let observed = (ids(&during_deletion.memories), during_deletion.total);
    assert!(
        observed == (vec!["first", "second"], 3) || observed == (vec!["second", "old"], 2),
        "page and count disagree during deletion: {observed:?}"
    );
}

#[tokio::test]
async fn raw_dashboard_page_browse_reads_only_requested_bodies() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let skipped = raw("skipped", 2, "owner", "skipped");
    let retained = raw("retained", 1, "owner", "retained");
    store.insert_raw_memory(&skipped).await.unwrap();
    store.insert_raw_memory(&retained).await.unwrap();
    let (body, _) = deletion_paths(&store, &skipped.id).await;
    std::fs::remove_file(body).unwrap();

    let page = store
        .raw_dashboard_page(None, None, usize::MAX, 1)
        .await
        .unwrap();
    assert_eq!((ids(&page.memories), page.total), (vec!["retained"], 2));
    assert!(store.raw_dashboard_page(None, None, 1, 0).await.is_err());
    assert!(store
        .raw_dashboard_page(None, Some("hello"), 1, 0)
        .await
        .is_err());
}

#[tokio::test]
async fn raw_memory_path_uniqueness_is_installed_on_existing_metadata_db() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let original = raw("original", 1, "owner", "shared/path");
    store.insert_raw_memory(&original).await.unwrap();
    // Simulate metadata.db created before the partial unique index existed.
    store
        .db
        .lock()
        .await
        .execute_batch("DROP INDEX IF EXISTS idx_raw_memory_agent_path_unique")
        .unwrap();
    drop(store);

    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let mut duplicate = raw("duplicate", 2, "owner", "shared/path");
    duplicate.content = "must not overwrite".into();
    let error = store.insert_raw_memory(&duplicate).await.unwrap_err();
    assert!(error.to_string().contains("UNIQUE constraint failed"));
    store.insert_raw_memory_or_ignore(&duplicate).await.unwrap();
    assert_eq!(store.raw_owner(&duplicate.id).await.unwrap(), None);
    let retained = store
        .find_by_path("shared/path", "owner")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(&retained).unwrap(),
        serde_json::to_value(&original).unwrap()
    );

    let other = raw("other", 3, "other-owner", "shared/path");
    store.insert_raw_memory(&other).await.unwrap();
    assert_eq!(
        store
            .find_by_path("shared/path", "other-owner")
            .await
            .unwrap()
            .unwrap()
            .id,
        other.id
    );
    for id in ["null-one", "null-two"] {
        let mut record = raw(id, 4, "owner", "unused");
        record.path = None;
        store.insert_raw_memory(&record).await.unwrap();
        assert_eq!(store.raw_owner(id).await.unwrap().as_deref(), Some("owner"));
    }
}

#[tokio::test]
async fn raw_memory_reopen_recovers_rolled_back_delete_and_cleans_committed_tombstone() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let kept = raw("keep", 1, "../owner", "one");
    let removed = raw("remove", 2, "other", "two");
    store.insert_raw_memory(&kept).await.unwrap();
    store.insert_raw_memory(&removed).await.unwrap();
    store
        .mark_raw_as_processed(std::slice::from_ref(&kept.id))
        .await
        .unwrap();
    let (kept_path, kept_backup) = deletion_paths(&store, &kept.id).await;
    let (removed_path, removed_backup) = deletion_paths(&store, &removed.id).await;
    std::fs::create_dir_all(kept_backup.parent().unwrap()).unwrap();
    let original = std::fs::read(&kept_path).unwrap();

    // Simulate process death after the move, before SQLite commit. Closing this
    // connection rolls back the uncommitted DELETE, leaving a missing body.
    {
        let mut db = store.db.lock().await;
        let tx = db.transaction().unwrap();
        tx.execute("DELETE FROM raw_memory_index WHERE id = 'keep'", [])
            .unwrap();
        std::fs::rename(&kept_path, &kept_backup).unwrap();
    }
    // Simulate process death after commit, before tombstone cleanup.
    std::fs::rename(&removed_path, &removed_backup).unwrap();
    store
        .db
        .lock()
        .await
        .execute("DELETE FROM raw_memory_index WHERE id = 'remove'", [])
        .unwrap();
    drop(store);
    // Recovery also recreates an empty owner directory removed after the move.
    std::fs::remove_dir(kept_path.parent().unwrap()).unwrap();
    assert!(!kept_path.exists());
    assert!(kept_backup.exists());
    assert!(removed_backup.exists());

    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    assert_eq!(std::fs::read(&kept_path).unwrap(), original);
    assert!(!kept_backup.exists());
    assert!(!removed_path.exists());
    assert!(!removed_backup.exists());
    let rows = store
        .get_raws_by_ids(&kept.agent_id, std::slice::from_ref(&kept.id))
        .await
        .unwrap();
    assert_eq!(ids(&rows), ["keep"]);
    assert_eq!(rows[0].content, kept.content);
    assert!(rows[0].is_processed);
    assert_eq!(store.raw_owner(&removed.id).await.unwrap(), None);
    // Owner denial must not move or delete any body, including after recovery.
    assert!(!store.remove_raw(&kept.id, "other").await.unwrap());
    assert_eq!(std::fs::read(&kept_path).unwrap(), original);
    assert!(!kept_backup.exists());
    drop(store);

    // Recovery is idempotent; normal owner-authorized deletion still works.
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    assert!(store.remove_raw(&kept.id, &kept.agent_id).await.unwrap());
    assert_eq!(store.raw_owner(&kept.id).await.unwrap(), None);
    assert!(!kept_path.exists());
    assert!(!kept_backup.exists());
    assert!(!store.remove_raw(&kept.id, &kept.agent_id).await.unwrap());
}

#[tokio::test]
async fn raw_memory_commit_failure_restores_body_immediately_and_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let record = raw("commit-failure", 1, "owner", "one");
    store.insert_raw_memory(&record).await.unwrap();
    let (path, backup) = deletion_paths(&store, &record.id).await;
    let original = std::fs::read(&path).unwrap();
    // A deferred FK fails only at COMMIT, after the real deletion path moved
    // the Markdown body. No production fault hook or schema change is needed.
    store
        .db
        .lock()
        .await
        .execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE delete_guard (id TEXT PRIMARY KEY);
             CREATE TABLE delete_pending (
                 id TEXT REFERENCES delete_guard(id) DEFERRABLE INITIALLY DEFERRED
             );
             CREATE TRIGGER fail_raw_delete AFTER DELETE ON raw_memory_index
             BEGIN INSERT INTO delete_pending VALUES (OLD.id); END;",
        )
        .unwrap();
    let error = store
        .remove_raw(&record.id, &record.agent_id)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("FOREIGN KEY constraint failed"));
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(!backup.exists());
    assert_eq!(
        store.raw_owner(&record.id).await.unwrap().as_deref(),
        Some("owner")
    );
    assert_eq!(
        store
            .get_raws_by_ids("owner", std::slice::from_ref(&record.id))
            .await
            .unwrap()[0]
            .content,
        record.content
    );
    drop(store);
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(!backup.exists());
    assert_eq!(
        store.raw_owner(&record.id).await.unwrap().as_deref(),
        Some("owner")
    );
    store
        .db
        .lock()
        .await
        .execute_batch("DROP TRIGGER fail_raw_delete")
        .unwrap();
    assert!(store
        .remove_raw(&record.id, &record.agent_id)
        .await
        .unwrap());
    assert!(!path.exists());
    assert!(!backup.exists());
}

#[tokio::test]
async fn raw_memory_markdown_round_trip_and_file_backed_search() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let mut record = raw("one", 1, "main", "aleph://transcript/one");
    record.source = RawMemorySource::Delegation {
        child_agent_id: "child: \"中文\"\n---".into(),
    };
    record.attachment_text = Some("附件\n---\n%/_\\\u{0}".into());
    store.insert_raw_memory(&record).await.unwrap();

    let rows = store
        .get_raws_by_ids("main", &["one".into()])
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&rows[0]).unwrap(),
        serde_json::to_value(&record).unwrap()
    );
    assert!(store
        .get_raws_by_ids("other", &["one".into()])
        .await
        .unwrap()
        .is_empty());
    assert!(store.get_raws_by_ids("main", &[]).await.unwrap().is_empty());
    let found = store
        .search_raw_by_path_prefix("aleph://transcript/", "main", "hELLo 世界 %/_\\", 1)
        .await
        .unwrap();
    assert_eq!(ids(&found), ["one"]);
    assert!(store
        .search_raw_by_path_prefix("", "main", "世間", 1)
        .await
        .unwrap()
        .is_empty());

    // Editing only the Markdown body must change reads/search, not an SQLite copy.
    let agent_dir = std::fs::read_dir(dir.path().join("raw/memories"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let file = std::fs::read_dir(agent_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let markdown = std::fs::read_to_string(&file).unwrap();
    assert!(markdown.starts_with("---\n"));
    assert!(markdown.ends_with(&record.content));
    std::fs::write(
        &file,
        markdown.strip_suffix(&record.content).unwrap().to_owned() + "Edited 正文\n",
    )
    .unwrap();
    assert!(store
        .search_raw_by_path_prefix("", "main", "hello", 10)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .find_by_path("aleph://transcript/one", "main")
            .await
            .unwrap()
            .unwrap()
            .content,
        "Edited 正文\n"
    );
    assert!(store
        .find_by_path("aleph://transcript/one/", "main")
        .await
        .unwrap()
        .is_none());
    assert!(store
        .find_by_path("aleph://transcript/one", "other")
        .await
        .unwrap()
        .is_none());

    let db = store.db.lock().await;
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'raw_memories'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    let mut stmt = db.prepare("PRAGMA table_info(raw_memory_index)").unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |r| r.get(1))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(!columns
        .iter()
        .any(|c| c == "content" || c == "attachment_text"));
}

#[tokio::test]
async fn raw_memory_pending_counts_order_and_processed_state_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    for record in [
        raw("new", 30, "z", "p/new"),
        raw("old", 10, "z", "p/old"),
        raw("other", 20, "a", "p/other"),
    ] {
        store.insert_raw_memory(&record).await.unwrap();
    }
    assert_eq!(store.unprocessed_agent_ids().await.unwrap(), ["a", "z"]);
    assert_eq!(store.count_unprocessed("z").await.unwrap(), 2);
    assert_eq!(store.count_unprocessed("missing").await.unwrap(), 0);
    assert_eq!(
        ids(&store.get_unprocessed_raw_memories("z", 1).await.unwrap()),
        ["old"]
    );
    assert!(store
        .get_unprocessed_raw_memories("z", 0)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(store.mark_raw_as_processed(&[]).await.unwrap(), 0);
    assert_eq!(
        store
            .mark_raw_as_processed(&["old".into(), "new".into(), "missing".into()])
            .await
            .unwrap(),
        2
    );
    // SQLite's matched-row count includes already processed IDs.
    assert_eq!(
        store.mark_raw_as_processed(&["old".into()]).await.unwrap(),
        1
    );
    drop(store);
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    assert_eq!(store.count_unprocessed("z").await.unwrap(), 0);
    assert_eq!(store.unprocessed_agent_ids().await.unwrap(), ["a"]);
    assert!(store
        .get_unprocessed_raw_memories("z", 10)
        .await
        .unwrap()
        .is_empty());
    let rows = store.get_raw_by_path_prefix("p/", "z", 10).await.unwrap();
    assert_eq!(ids(&rows), ["old", "new"]);
    assert!(rows.iter().all(|r| r.is_processed));
}

#[tokio::test]
async fn raw_memory_prefix_since_and_search_are_literal_and_limit_after_filtering() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    for record in [
        raw("new", 30, "main", "p%/_\\new"),
        raw("old", 10, "main", "p%/_\\old"),
        raw("middle", 20, "main", "p%/_\\middle"),
        raw("wildcard", 40, "main", "pXX/X\\wrong"),
        raw("other", 50, "other", "p%/_\\other"),
    ] {
        store.insert_raw_memory(&record).await.unwrap();
    }
    assert_eq!(
        ids(&store
            .get_raw_by_path_prefix("p%/_\\", "main", 10)
            .await
            .unwrap()),
        ["old", "middle", "new"]
    );
    assert_eq!(
        ids(&store
            .get_raw_by_path_prefix_since("p%/_\\", "main", 10, 1)
            .await
            .unwrap()),
        ["middle"]
    );
    assert_eq!(
        ids(&store
            .search_raw_by_path_prefix("p%/_\\", "main", "%/_\\", 1)
            .await
            .unwrap()),
        ["new"]
    );
    assert!(store
        .search_raw_by_path_prefix("", "main", "", 0)
        .await
        .unwrap()
        .is_empty());
    let mut recent = raw("latest-match", 2000, "main", "p%/_\\recent");
    recent.content = "unique needle".into();
    store.insert_raw_memory(&recent).await.unwrap();
    assert_eq!(
        ids(&store
            .search_raw_by_path_prefix("p%/_\\", "main", "needle", 1)
            .await
            .unwrap()),
        ["latest-match"]
    );
}

fn correction(id: &str, timestamp: i64, corpus: &str) -> RawMemory {
    raw(
        id,
        timestamp,
        corpus,
        &format!("{CORRECTION_PATH_PREFIX}{id}"),
    )
}

#[tokio::test]
async fn correction_pages_do_not_lose_late_rows_at_the_legacy_timestamp() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    for record in [
        correction("old", 9, "main"),
        correction("consumed", 10, "main"),
        correction("backlog", 11, "main"),
        correction("backlog-tie", 11, "main"),
        correction("other-corpus", 1, "other"),
        raw("non-correction", 11, "main", "aleph://session/actual"),
    ] {
        store.insert_raw_memory(&record).await.unwrap();
    }
    // Reopen a pre-feed metadata database over the same real Markdown bodies.
    store
        .db
        .lock()
        .await
        .execute_batch(
            "DROP TRIGGER append_raw_correction;
             DROP TRIGGER delete_raw_correction;
             DROP TABLE raw_correction_fences;
             DROP TABLE raw_correction_sequence;",
        )
        .unwrap();
    drop(store);
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    assert!(store.correction_page("main", 0, 1).await.unwrap().is_none());
    store
        .activate_correction_feed("main", Some(10))
        .await
        .unwrap();
    store.activate_correction_feed("other", None).await.unwrap();
    let first = store.correction_page("main", 0, 1).await.unwrap().unwrap();
    assert_eq!(first[0].raw.id, "backlog");
    let other = store.correction_page("other", 0, 2).await.unwrap().unwrap();
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].raw.id, "other-corpus");

    for record in [
        correction("same-second", 11, "main"),
        correction("same-second-two", 11, "main"),
        correction("same-second-three", 11, "main"),
        correction("backdated", 8, "main"),
        correction("removed", 14, "main"),
    ] {
        store.insert_raw_memory(&record).await.unwrap();
    }
    store
        .insert_raw_memory_or_ignore(&correction("same-second", 11, "main"))
        .await
        .unwrap();
    let before_delete = store.correction_page("main", 0, 20).await.unwrap().unwrap();
    let removed_seq = before_delete.last().unwrap().seq;
    assert_eq!(before_delete.last().unwrap().raw.id, "removed");
    assert!(store.remove_raw("removed", "main").await.unwrap());
    drop(store);

    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    store.activate_correction_feed("main", None).await.unwrap();
    store
        .insert_raw_memory(&correction("later", 0, "main"))
        .await
        .unwrap();
    let mut after = first[0].seq;
    let mut seen = Vec::new();
    loop {
        let page = store
            .correction_page("main", after, 2)
            .await
            .unwrap()
            .unwrap();
        if page.is_empty() {
            break;
        }
        assert!(page.len() <= 2);
        for hit in page {
            assert!(hit.seq > after);
            after = hit.seq;
            seen.push(hit.raw.id);
        }
    }
    assert!(
        after > removed_seq,
        "deleting the high-water row must not reuse its sequence"
    );
    assert_eq!(
        seen,
        [
            "backlog-tie",
            "same-second",
            "same-second-two",
            "same-second-three",
            "backdated",
            "later"
        ]
    );
    let replay = store.correction_page("main", 0, 1).await.unwrap().unwrap();
    assert_eq!(
        replay[0].raw.id, "backlog",
        "repeated activation cannot reopen legacy rows"
    );
    assert_eq!(replay[0].seq, first[0].seq);
}

#[tokio::test]
async fn correction_page_fails_if_a_selected_body_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    for id in ["before", "corrupt", "after"] {
        store
            .insert_raw_memory(&correction(id, 10, "main"))
            .await
            .unwrap();
    }
    store.activate_correction_feed("main", None).await.unwrap();
    let (path, _) = deletion_paths(&store, "corrupt").await;
    let original = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"not raw memory Markdown").unwrap();
    assert!(store.correction_page("main", 0, 3).await.is_err());
    std::fs::remove_file(&path).unwrap();
    assert!(store.correction_page("main", 0, 3).await.is_err());
    std::fs::write(path, original).unwrap();
    let page = store.correction_page("main", 0, 3).await.unwrap().unwrap();
    assert_eq!(
        page.iter()
            .map(|hit| hit.raw.id.as_str())
            .collect::<Vec<_>>(),
        ["before", "corrupt", "after"]
    );
}

#[tokio::test]
async fn raw_memory_session_and_source_queries_include_processed_and_source_details() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let mut first = raw("first", 10, "main", "one");
    first.source = RawMemorySource::Delegation {
        child_agent_id: "child-a".into(),
    };
    first.is_processed = true;
    let mut second = raw("second", 20, "main", "two");
    second.source = RawMemorySource::Delegation {
        child_agent_id: "child-b".into(),
    };
    let mut third = raw("third", 30, "main", "three");
    third.session_id = Some("session-b".into());
    for record in [&second, &third, &first, &raw("other", 1, "other", "one")] {
        store.insert_raw_memory(record).await.unwrap();
    }
    for (limit, expected) in [
        (0, &[][..]),
        (1, &["first"][..]),
        (3, &["first", "second"][..]),
    ] {
        assert_eq!(
            store
                .get_raw_ids_by_session("main", "session-a", limit)
                .await
                .unwrap(),
            expected
        );
    }
    assert!(store
        .get_raw_ids_by_session("main", "unknown", 3)
        .await
        .unwrap()
        .is_empty());
    let rows = store
        .get_raw_by_source(
            RawMemorySource::Delegation {
                child_agent_id: "ignored-detail".into(),
            },
            "main",
            10,
        )
        .await
        .unwrap();
    assert_eq!(ids(&rows), ["second", "first"]);
    assert_eq!(rows[0].source, second.source);
    assert!(rows[1].is_processed);
    assert_eq!(
        ids(&store
            .get_raw_by_source(first.source.clone(), "main", 1)
            .await
            .unwrap()),
        ["second"]
    );
    let rows = store
        .get_raws_by_ids(
            "main",
            &[
                "third".into(),
                "first".into(),
                "third".into(),
                "other".into(),
            ],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(ids(&rows).contains(&"first"));
    assert!(ids(&rows).contains(&"third"));
}

#[tokio::test]
async fn raw_memory_duplicates_do_not_overwrite_and_unsafe_ids_stay_inside_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let original = raw("../../outside:ID\\file", 1, "../agent/C:\\bad", "one");
    store.insert_raw_memory(&original).await.unwrap();
    let mut duplicate = original.clone();
    duplicate.content = "must not overwrite".into();
    duplicate.agent_id = "other".into();
    assert!(store.insert_raw_memory(&duplicate).await.is_err());
    store.insert_raw_memory_or_ignore(&duplicate).await.unwrap();
    let rows = store
        .get_raws_by_ids(&original.agent_id, std::slice::from_ref(&original.id))
        .await
        .unwrap();
    assert_eq!(rows[0].content, original.content);
    assert!(store
        .get_raws_by_ids("other", std::slice::from_ref(&original.id))
        .await
        .unwrap()
        .is_empty());
    let root = dir.path().join("raw/memories");
    let agent_dirs: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(agent_dirs.len(), 1);
    let files: Vec<_> = std::fs::read_dir(agent_dirs[0].path())
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path().extension().unwrap(), "md");
    assert!(files[0]
        .path()
        .canonicalize()
        .unwrap()
        .starts_with(dir.path().canonicalize().unwrap()));
    std::fs::remove_file(files[0].path()).unwrap();
    assert!(store
        .get_raws_by_ids(&original.agent_id, &[original.id])
        .await
        .is_err());
}

#[tokio::test]
async fn raw_memory_concurrent_store_instances_keep_one_complete_winner() {
    let dir = tempfile::tempdir().unwrap();
    let first = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let second = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let left = raw("race", 1, "left", "one");
    let mut right = raw("race", 2, "right", "two");
    right.content = "right winner".into();
    let (a, b) = tokio::join!(
        first.insert_raw_memory_or_ignore(&left),
        second.insert_raw_memory_or_ignore(&right)
    );
    a.unwrap();
    b.unwrap();
    let left_rows = first
        .get_raws_by_ids("left", &["race".into()])
        .await
        .unwrap();
    let right_rows = second
        .get_raws_by_ids("right", &["race".into()])
        .await
        .unwrap();
    assert_eq!(left_rows.len() + right_rows.len(), 1);
    let winner = left_rows.first().or_else(|| right_rows.first()).unwrap();
    assert_eq!(
        serde_json::to_value(winner).unwrap(),
        serde_json::to_value(if left_rows.is_empty() { &right } else { &left }).unwrap()
    );
}

#[tokio::test]
async fn path_search_skips_damage_pending_read_reports_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let mut older = raw("older", 1, "main", "recall/older");
    older.content = "only older matches".into();
    store.insert_raw_memory(&older).await.unwrap();
    store
        .insert_raw_memory(&raw("broken", 2, "main", "recall/broken"))
        .await
        .unwrap();
    std::fs::write(deletion_paths(&store, "broken").await.0, "broken body").unwrap();
    assert_eq!(
        ids(&store
            .search_raw_by_path_prefix("recall/", "main", "only older", 1)
            .await
            .unwrap()),
        ["older"]
    );
    assert!(store.get_unprocessed_raw_memories("main", 2).await.is_err());
    assert!(store
        .get_raws_by_ids("main", &["broken".into()])
        .await
        .is_err());
}

#[tokio::test]
async fn correction_upgrade_preserves_existing_sequence_and_fence() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    store
        .insert_raw_memory(&correction("historical", 9, "main"))
        .await
        .unwrap();
    store
        .activate_correction_feed("main", Some(10))
        .await
        .unwrap();
    store
        .insert_raw_memory(&correction("live", 1, "main"))
        .await
        .unwrap();
    let page = store.correction_page("main", 0, 10).await.unwrap().unwrap();
    assert_eq!(page[0].raw.id, "live");
    let original_seq = page[0].seq;
    store
        .db
        .lock()
        .await
        .execute_batch("ALTER TABLE raw_correction_sequence DROP COLUMN legacy_distilled")
        .unwrap();
    drop(store);

    for _ in 0..2 {
        let reopened = MarkdownSessionStore::new(dir.path()).await.unwrap();
        let page = reopened
            .correction_page("main", 0, 10)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].seq, original_seq);
        assert_eq!(page[0].raw.id, "live");
    }
    let reopened = MarkdownSessionStore::new(dir.path()).await.unwrap();
    reopened
        .insert_raw_memory(&correction("later", 0, "main"))
        .await
        .unwrap();
    let page = reopened
        .correction_page("main", original_seq, 10)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page[0].raw.id, "later");
    assert!(page[0].seq > original_seq);
}

fn session_batch(agent: &str, seqs: &[u64]) -> RawMemory {
    let mut batch = RawMemory::new(
        String::new(),
        RawMemorySource::SessionEnd {
            reason: crate::memory::store::raw_memory::SessionEndReason::Disconnect,
        },
    )
    .with_agent(agent)
    .with_session("agent:a:main:s2");
    for &seq in seqs {
        batch.push_session_line(&format!("user: 消息 {seq}\n🙂"), Some(seq));
    }
    batch
}

#[tokio::test]
async fn view_memory_sources_atomic_overlap_survives_processing_restart_and_removal() {
    let dir = tempfile::tempdir().unwrap();
    let first = session_batch("a", &[1, 2]);
    {
        let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
        store.insert_raw_memory(&first).await.unwrap();
        store
            .mark_raw_as_processed(&[first.id.clone()])
            .await
            .unwrap();
        store
            .insert_raw_memory(&session_batch("a", &[1, 2]))
            .await
            .unwrap();
        assert_eq!(store.count_unprocessed("a").await.unwrap(), 0);
        assert!(!store.remove_raw(&first.id, "b").await.unwrap());
        assert!(store.remove_raw(&first.id, "a").await.unwrap());
        assert!(store
            .source_keys_for_raw_ids("a", std::slice::from_ref(&first.id))
            .await
            .unwrap()
            .is_empty());
    }
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    store
        .insert_raw_memory_or_ignore(&session_batch("a", &[2, 3, 3]))
        .await
        .unwrap();
    let rows = store.get_unprocessed_raw_memories("a", 8).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].content, "user: 消息 3\n🙂");
    assert!(rows[0].valid_source_spans());
    assert_eq!(rows[0].source_keys.len(), 1);
    store
        .insert_raw_memory(&session_batch("b", &[1, 2]))
        .await
        .unwrap();
    assert_eq!(store.count_unprocessed("b").await.unwrap(), 1);
    let mut mixed = session_batch("a", &[1]);
    mixed.push_session_line("assistant: legacy", None);
    mixed.push_session_line("user: again", Some(2));
    mixed.push_session_line("user: last", Some(4));
    store.insert_raw_memory(&mixed).await.unwrap();
    let rows = store.get_raws_by_ids("a", &[mixed.id]).await.unwrap();
    assert_eq!(rows[0].content, "assistant: legacy\nuser: last");
    assert_eq!(rows[0].source_keys[0].seq, 4);
    assert!(rows[0].valid_source_spans());
}

#[tokio::test]
async fn view_memory_sources_concurrent_connections_and_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let left = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let right = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let a = session_batch("a", &[1, 2]);
    let b = session_batch("a", &[2, 3]);
    let (one, two) = tokio::join!(left.insert_raw_memory(&a), right.insert_raw_memory(&b));
    one.unwrap();
    two.unwrap();
    let rows = left.get_unprocessed_raw_memories("a", 8).await.unwrap();
    let mut seqs: Vec<_> = rows
        .iter()
        .flat_map(|r| r.source_keys.iter().map(|k| k.seq))
        .collect();
    seqs.sort_unstable();
    assert_eq!(seqs, [1, 2, 3]);
    let failing = session_batch("a", &[4]);
    left.db.lock().await.execute_batch("CREATE TRIGGER fail_capture BEFORE INSERT ON raw_memory_index BEGIN SELECT RAISE(ABORT, 'blocked'); END;").unwrap();
    assert!(left.insert_raw_memory(&failing).await.is_err());
    left.db
        .lock()
        .await
        .execute_batch("DROP TRIGGER fail_capture")
        .unwrap();
    right.insert_raw_memory(&failing).await.unwrap();
    assert_eq!(left.count_unprocessed("a").await.unwrap(), 3);
}

#[tokio::test]
async fn view_memory_sources_indivisible_replay_and_invalid_overlap_do_not_consume_new_claims() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let mut first = session_batch("a", &[1]);
    first.source = RawMemorySource::Attachment;
    first.attachment_text = Some("already authorized".into());
    first.source_spans.clear();
    store.insert_raw_memory(&first).await.unwrap();
    store.insert_raw_memory(&first).await.unwrap();
    let mut invalid = session_batch("a", &[1, 2]);
    invalid.source_spans.clear();
    assert!(store.insert_raw_memory(&invalid).await.is_err());
    let mut valid = session_batch("a", &[1, 2]);
    store.insert_raw_memory(&valid).await.unwrap();
    let rows = store
        .get_raws_by_ids("a", &[valid.id.clone()])
        .await
        .unwrap();
    assert_eq!(rows[0].source_keys, valid.source_keys[1..]);
    valid.source_keys[0].session = "agent:a:main:s3".into();
    assert!(store.insert_raw_memory(&valid).await.is_err());
    let mut branch = session_batch("a", &[1, 2]);
    for key in &mut branch.source_keys {
        key.branch = "child".into();
    }
    store.insert_raw_memory(&branch).await.unwrap();
    let rows = store.get_raws_by_ids("a", &[branch.id]).await.unwrap();
    assert_eq!(rows[0].source_keys.len(), 2);
    assert_eq!(store.count_unprocessed("a").await.unwrap(), 3);
}

#[tokio::test]
async fn view_memory_sources_ignored_index_conflict_and_queue_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let first = session_batch("a", &[1]);
    store.insert_raw_memory(&first).await.unwrap();
    let mut second = session_batch("a", &[2]);
    second.id.clone_from(&first.id);
    store.insert_raw_memory_or_ignore(&second).await.unwrap();
    assert_eq!(store.count_unprocessed("a").await.unwrap(), 1);
    store
        .mark_raw_as_processed(std::slice::from_ref(&first.id))
        .await
        .unwrap();
    store
        .db
        .lock()
        .await
        .execute("DELETE FROM raw_memory_index WHERE is_processed = 1", [])
        .unwrap();
    drop(store);
    let store = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let retained = store
        .source_keys_for_raw_ids("a", std::slice::from_ref(&first.id))
        .await
        .unwrap();
    assert_eq!(retained[&first.id], first.source_keys);
    assert!(store
        .source_keys_for_raw_ids("b", std::slice::from_ref(&first.id))
        .await
        .unwrap()
        .is_empty());
    store
        .insert_raw_memory(&session_batch("a", &[1, 2]))
        .await
        .unwrap();
    let rows = store.get_unprocessed_raw_memories("a", 8).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source_keys, second.source_keys);
    assert_eq!(rows[0].content, second.content);
}
