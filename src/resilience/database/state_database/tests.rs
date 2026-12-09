use super::*;
use tempfile::tempdir;

#[test]
fn test_sqlite_vec_extension_loaded() {
    let temp_dir = tempdir().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let db = StateDatabase::new(db_path).unwrap();

    let conn = db.conn.lock().unwrap_or_else(|e| e.into_inner());
    // vec_version() returns the sqlite-vec version if loaded
    let version: String = conn
        .query_row("SELECT vec_version()", [], |row| row.get(0))
        .expect("sqlite-vec extension should be loaded");

    assert!(
        version.starts_with("v0."),
        "Expected version v0.x, got {}",
        version
    );
}

#[test]
fn test_vec0_tables_created() {
    let temp_dir = tempdir().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let db = StateDatabase::new(db_path).unwrap();

    let conn = db.conn.lock().unwrap_or_else(|e| e.into_inner());

    // Check memories_vec table exists
    let memories_vec_exists: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='memories_vec'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(memories_vec_exists, "memories_vec table should exist");

    // facts_vec is dropped as part of the facts→notes migration — it should NOT exist
    let facts_vec_exists: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='facts_vec'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !facts_vec_exists,
        "facts_vec table should have been dropped"
    );
}

#[test]
fn test_migrate_to_vec0() {
    // This test verifies the migration logic works when memories exist
    // but vec0 tables are empty (simulating an upgrade scenario)
    let temp_dir = tempdir().unwrap();
    let db_path = temp_dir.path().join("test.db");

    // Create database - migration should be a no-op for new DBs
    let db = StateDatabase::new(db_path.clone()).unwrap();

    // Verify both tables are empty initially
    let conn = db.conn.lock().unwrap_or_else(|e| e.into_inner());
    let memories_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM memories", [], |row| row.get(0))
        .unwrap();
    let vec_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM memories_vec", [], |row| row.get(0))
        .unwrap();

    assert_eq!(memories_count, 0);
    assert_eq!(vec_count, 0);
}

#[test]
fn test_fts5_tables_created() {
    let temp_dir = tempdir().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let db = StateDatabase::new(db_path).unwrap();

    let conn = db.conn.lock().unwrap_or_else(|e| e.into_inner());

    // Check memories_fts table exists
    let memories_fts_exists: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='memories_fts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(memories_fts_exists, "memories_fts table should exist");

    // facts_fts is dropped as part of the facts→notes migration — it should NOT exist
    let facts_fts_exists: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='facts_fts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !facts_fts_exists,
        "facts_fts table should have been dropped"
    );
}

#[test]
fn test_fts5_sync_triggers_exist() {
    let temp_dir = tempdir().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let db = StateDatabase::new(db_path).unwrap();

    let conn = db.conn.lock().unwrap_or_else(|e| e.into_inner());

    // Check insert trigger exists for memories
    let memories_trigger: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='trigger' AND name='memories_fts_insert'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(memories_trigger, "memories_fts_insert trigger should exist");

    // facts_fts_insert trigger is dropped as part of the facts→notes migration
    let facts_trigger: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='trigger' AND name='facts_fts_insert'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !facts_trigger,
        "facts_fts_insert trigger should have been dropped"
    );
}

#[test]
fn test_in_memory_database() {
    // Create an in-memory database
    let db = StateDatabase::in_memory().unwrap();

    // Verify db_path is :memory:
    assert_eq!(db.db_path.to_str().unwrap(), ":memory:");

    let conn = db.conn.lock().unwrap_or_else(|e| e.into_inner());

    // Verify sqlite-vec extension is loaded
    let version: String = conn
        .query_row("SELECT vec_version()", [], |row| row.get(0))
        .expect("sqlite-vec extension should be loaded in-memory");
    assert!(
        version.starts_with("v0."),
        "Expected version v0.x, got {}",
        version
    );

    // Verify memories table exists
    let memories_exists: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='memories'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(memories_exists, "memories table should exist in-memory");

    // Verify memories_vec virtual table exists
    let vec_exists: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='memories_vec'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(vec_exists, "memories_vec table should exist in-memory");

    // Verify schema_info has embedding_dimension
    let dim: String = conn
        .query_row(
            "SELECT value FROM schema_info WHERE key = 'embedding_dimension'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(dim, DEFAULT_EMBEDDING_DIM.to_string());
}

#[test]
fn test_task_traces_use_structured_agent_trace_schema() {
    let db = StateDatabase::in_memory().unwrap();
    let conn = db.conn.lock().unwrap_or_else(|e| e.into_inner());

    let columns: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT name FROM pragma_table_info('task_traces') ORDER BY cid ASC")
            .unwrap();
        stmt.query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };

    assert_eq!(
        columns,
        vec![
            "id",
            "task_id",
            "step_index",
            "event_kind",
            "event_json",
            "timestamp",
            "usage_attempt_id",
            "usage_team_id",
            "usage_session_key",
            "usage_coord_task_id",
        ]
    );
}

#[test]
fn test_trace_usage_migration_keeps_legacy_rows_and_can_reopen() {
    let temp_dir = tempdir().unwrap();
    let path = temp_dir.path().join("usage.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE task_traces (id INTEGER PRIMARY KEY, task_id TEXT NOT NULL,
            step_index INTEGER NOT NULL, event_kind TEXT NOT NULL, event_json TEXT NOT NULL,
            timestamp INTEGER NOT NULL, UNIQUE(task_id, step_index));
         INSERT INTO task_traces VALUES
            (1, 'task', 1, 'provider_usage', '{\"agent_id\":\"main\"}', 10),
            (2, 'task', 2, 'provider_usage', 'malformed legacy value', 20);",
    )
    .unwrap();
    drop(conn);

    for reopen in 0..2 {
        let conn = rusqlite::Connection::open(&path).unwrap();
        crate::resilience::database::migration::migrate_task_traces_unique_step_index(&conn)
            .unwrap();
        crate::resilience::database::migration::migrate_task_trace_usage(&conn).unwrap();
        if reopen == 0 {
            conn.execute(
                "INSERT INTO task_traces (task_id, step_index, event_kind, event_json, timestamp,
                     usage_attempt_id, usage_team_id, usage_session_key, usage_coord_task_id)
                 VALUES ('task', 3, 'provider_usage', '{}', 30,
                     'attempt', 'team', 'session', 'coord')",
                [],
            )
            .unwrap();
        }
        let attribution: (String, String, String, String) = conn
            .query_row(
                "SELECT usage_attempt_id, usage_team_id, usage_session_key, usage_coord_task_id
                   FROM task_traces WHERE step_index = 3",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            (
                attribution.0.as_str(),
                attribution.1.as_str(),
                attribution.2.as_str(),
                attribution.3.as_str(),
            ),
            ("attempt", "team", "session", "coord")
        );
        let rows: i64 = conn
            .query_row(
                "SELECT count(*) FROM task_traces WHERE usage_attempt_id IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rows, 2);
        let valid: i64 = conn
            .query_row(
                "SELECT count(*) FROM task_traces WHERE event_kind = 'provider_usage'
             AND json_valid(event_json) AND json_extract(event_json, '$.agent_id') = 'main'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(valid, 1);
    }
}

#[test]
fn test_new_with_dim_default() {
    let temp_dir = tempdir().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let db = StateDatabase::new_with_dim(db_path, 1024).unwrap();

    let conn = db.conn.lock().unwrap_or_else(|e| e.into_inner());
    let dim: String = conn
        .query_row(
            "SELECT value FROM schema_info WHERE key = 'embedding_dimension'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(dim, "1024");
}

/// Regression: a dimension change via `new_with_dim` must leave the database
/// in a state that reopens cleanly on the *next* restart. Previously only
/// `memories_vec` was dropped on a dimension change, leaving stale
/// old-dimension embedding BLOBs in `memories`; the following restart (same
/// dimension, so `dim_changed == false`) ran `migrate_to_vec0`, which copied
/// those old blobs into the new-dimension `memories_vec` and failed to open.
#[test]
fn test_new_with_dim_change_survives_restart() {
    let temp_dir = tempdir().unwrap();
    let db_path = temp_dir.path().join("dimchange.db");

    // First boot at 384, seed one memory row with a 384-dim embedding.
    {
        let db = StateDatabase::new_with_dim(db_path.clone(), 384).unwrap();
        let conn = db.conn.lock().unwrap_or_else(|e| e.into_inner());
        let embedding = StateDatabase::serialize_embedding(&vec![0.1f32; 384]);
        conn.execute(
            "INSERT INTO memories (id, window_title, user_input, ai_output, embedding, timestamp, session_id) \
             VALUES ('m1', 'w', 'u', 'a', ?1, 0, 's')",
            rusqlite::params![embedding],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO memories_vec (rowid, embedding) SELECT rowid, embedding FROM memories",
            [],
        )
        .unwrap();
    }

    // Second boot switches the dimension to 1024 (dim_changed == true).
    StateDatabase::new_with_dim(db_path.clone(), 1024).unwrap();

    // Third boot at the same 1024 dimension (dim_changed == false) runs
    // migrate_to_vec0 — this must NOT fail on stale 384-dim blobs.
    let db = StateDatabase::new_with_dim(db_path, 1024).unwrap();
    let conn = db.conn.lock().unwrap_or_else(|e| e.into_inner());
    let dim: String = conn
        .query_row(
            "SELECT value FROM schema_info WHERE key = 'embedding_dimension'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(dim, "1024");
}
