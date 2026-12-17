use super::*;

#[test]
fn archive_delete_race() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let generation = uuid::Uuid::new_v4().to_string();
    let id = format!("wf:{generation}:chunk");
    let mut db = Connection::open(&db_path).unwrap();
    migrate(&db).unwrap();
    let tx = db.transaction().unwrap();
    mark_deleted(&tx, &id).unwrap();
    tx.rollback().unwrap();
    assert!(!deleted(&db, &generation).unwrap());
    let tx = db.transaction().unwrap();
    mark_deleted(&tx, &id).unwrap();
    let pending = std::thread::spawn(move || {
        let mut other = Connection::open(db_path).unwrap();
        let tx = other
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        deleted(&tx, &generation).unwrap()
    });
    tx.commit().unwrap();
    assert!(pending.join().unwrap());
    assert!(generation_of("ordinary").is_none());
    assert!(!deleted(&db, "other-run").unwrap());
}
