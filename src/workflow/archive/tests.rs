use super::*;

#[test]
fn archive_chunk_crash() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coord.db");
    let db = Connection::open(&path).unwrap();
    store::migrate(&db).unwrap();
    ArchiveTarget::admit(&db, "r", "root", "project", true).unwrap();
    let dispatch = uuid::Uuid::new_v4().to_string();
    bind_dispatch(&db, "r", "step", 1, &dispatch).unwrap();
    store::register(&db, "root", Some(&dispatch), None, "child", "turn").unwrap();
    let text = format!("{}记忆🚀", "x".repeat(CHUNK_BYTES - 1));
    let expected_utf8 = text.as_bytes();
    let mut writes = std::collections::BTreeMap::new();
    for _ in 0..2 {
        let reopened = Connection::open(&path).unwrap();
        let info = store::lineage(&reopened, "child").unwrap().unwrap();
        assert_eq!(info.next_seq, 0);
        for (part, chunk) in parts(&text).enumerate() {
            let id = info.chunk_id(12, part);
            writes.entry((part, id)).or_insert(chunk);
        }
        // Simulate a crash before the SQLite checkpoint.
    }
    let joined_bytes: Vec<u8> = writes.values().flat_map(|s| s.bytes()).collect();
    assert_eq!(joined_bytes, expected_utf8);
    assert_eq!(writes.len(), 2);
    let duplicate_ids = writes.len() - 2;
    let leaked_markers = usize::from(store::lineage(&db, "not-a-child").unwrap().is_some());
    store::stop(&db, "r", ArchiveState::Deleted).unwrap();
    store::checkpoint(&db, "child", 13, ArchiveState::Saved).unwrap();
    drop(db);
    let db = Connection::open(&path).unwrap();
    let resurrected_rows = usize::from(run_state(&db, "r").unwrap() != ArchiveState::Deleted);
    assert_eq!((duplicate_ids, leaked_markers, resurrected_rows), (0, 0, 0));
}
