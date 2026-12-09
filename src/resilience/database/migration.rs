/// Database migration logic for resilience storage.
///
/// This module provides idempotent migration functions for evolving the
/// resilience database schema over time. Migrations are safe to run multiple
/// times and prefer preserving existing data where feasible.
use crate::error::AlephError;
use aleph_protocol::{AgentTraceEvent, AgentTraceTextKind};
use rusqlite::Connection;
use serde_json::Value;

/// Execute a migration body inside an atomic SQLite savepoint.
///
/// On success, releases the savepoint. On failure, rolls back changes and
/// immediately releases the savepoint so no dangling transaction or savepoint
/// leaks into subsequent connection operations.
fn with_savepoint<F, R>(conn: &Connection, name: &str, f: F) -> Result<R, AlephError>
where
    F: FnOnce() -> Result<R, AlephError>,
{
    conn.execute_batch(&format!("SAVEPOINT {name}"))
        .map_err(|e| AlephError::config(format!("Failed to begin savepoint {name}: {e}")))?;

    match f() {
        Ok(val) => {
            conn.execute_batch(&format!("RELEASE {name}"))
                .map_err(|e| {
                    AlephError::config(format!("Failed to commit savepoint {name}: {e}"))
                })?;
            Ok(val)
        }
        Err(err) => {
            if let Err(rollback_err) =
                conn.execute_batch(&format!("ROLLBACK TO {name}; RELEASE {name};"))
            {
                tracing::warn!(error = %rollback_err, "Rollback and release of savepoint {name} failed");
            }
            Err(err)
        }
    }
}

/// Migrate `task_traces` from legacy flat role/content storage to structured
/// `AgentTraceEvent` storage.
///
/// The legacy schema stored a best-effort `role` plus arbitrary `content_json`.
/// The new schema stores a stable `event_kind` alongside the full serialized
/// `AgentTraceEvent`, making replay consume the same structured facts as live
/// panels/debug tools.
pub fn migrate_task_traces_to_agent_trace(conn: &Connection) -> Result<(), AlephError> {
    with_savepoint(conn, "migration_task_traces_agent_trace", || {
        migrate_task_traces_body(conn)
    })
}

/// Add optional internal attribution to the existing trace lifecycle.
pub fn migrate_task_trace_usage(conn: &Connection) -> Result<(), AlephError> {
    with_savepoint(conn, "migration_task_trace_usage", || {
        for column in [
            "usage_attempt_id",
            "usage_team_id",
            "usage_session_key",
            "usage_coord_task_id",
        ] {
            if !task_traces_has_column(conn, column)? {
                conn.execute_batch(&format!("ALTER TABLE task_traces ADD COLUMN {column} TEXT"))
                    .map_err(|error| {
                        AlephError::config(format!(
                            "Failed to add trace usage attribution: {error}"
                        ))
                    })?;
            }
        }
        conn.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_trace_usage_attempt ON task_traces(usage_attempt_id)
                 WHERE usage_attempt_id IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_trace_usage_team_time ON task_traces(usage_team_id, timestamp)
                 WHERE usage_team_id IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_trace_usage_agent_time
                 ON task_traces(json_extract(event_json, '$.agent_id'), timestamp)
                 WHERE event_kind = 'provider_usage' AND json_valid(event_json);",
        ).map_err(|error| AlephError::config(format!("Failed to index trace usage attribution: {error}")))?;
        Ok(())
    })
}

fn task_traces_table_exists(conn: &Connection) -> Result<bool, AlephError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='task_traces'",
            [],
            |row| row.get(0),
        )
        .map_err(|e| AlephError::config(format!("Failed to check task_traces table: {e}")))?;
    Ok(count > 0)
}

fn task_traces_has_column(conn: &Connection, column: &str) -> Result<bool, AlephError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('task_traces') WHERE name = ?1",
            [column],
            |row| row.get(0),
        )
        .map_err(|e| AlephError::config(format!("Failed to inspect task_traces columns: {e}")))?;
    Ok(count > 0)
}

fn count_orphaned_legacy_traces(conn: &Connection) -> Result<i64, AlephError> {
    conn.query_row(
        "SELECT COUNT(*) FROM task_traces_legacy \
         WHERE task_id NOT IN (SELECT id FROM agent_tasks)",
        [],
        |row| row.get(0),
    )
    .map_err(|e| AlephError::config(format!("Failed to count orphaned legacy traces: {e}")))
}

struct LegacyTrace {
    id: i64,
    task_id: String,
    step_index: u32,
    role: String,
    content_json: String,
    timestamp: i64,
}

fn load_legacy_traces(conn: &Connection) -> Result<Vec<LegacyTrace>, AlephError> {
    let mut select = conn
        .prepare(
            r#"
            SELECT id, task_id, step_index, role, content_json, timestamp
            FROM task_traces_legacy
            WHERE task_id IN (SELECT id FROM agent_tasks)
            ORDER BY id ASC
            "#,
        )
        .map_err(|e| AlephError::config(format!("Failed to prepare legacy trace query: {e}")))?;

    let rows = select
        .query_map([], |row| {
            Ok(LegacyTrace {
                id: row.get(0)?,
                task_id: row.get(1)?,
                step_index: row.get(2)?,
                role: row.get(3)?,
                content_json: row.get(4)?,
                timestamp: row.get(5)?,
            })
        })
        .map_err(|e| AlephError::config(format!("Failed to load legacy traces: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| AlephError::config(format!("Failed to collect legacy traces: {e}")))?;

    Ok(rows)
}

fn insert_migrated_traces(conn: &Connection, traces: &[LegacyTrace]) -> Result<(), AlephError> {
    let mut insert = conn
        .prepare(
            r#"
            INSERT INTO task_traces (id, task_id, step_index, event_kind, event_json, timestamp)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            "#,
        )
        .map_err(|e| AlephError::config(format!("Failed to prepare migrated trace insert: {e}")))?;

    for trace in traces {
        let event = legacy_trace_to_agent_trace(trace.step_index, &trace.role, &trace.content_json);
        let event_json = serde_json::to_string(&event)
            .map_err(|e| AlephError::config(format!("Failed to serialize migrated trace: {e}")))?;

        insert
            .execute(rusqlite::params![
                trace.id,
                trace.task_id,
                trace.step_index,
                event.kind(),
                event_json,
                trace.timestamp
            ])
            .map_err(|e| AlephError::config(format!("Failed to insert migrated trace: {e}")))?;
    }

    Ok(())
}

fn migrate_task_traces_body(conn: &Connection) -> Result<(), AlephError> {
    if !task_traces_table_exists(conn)? {
        return Ok(());
    }

    if task_traces_has_column(conn, "event_json")? && task_traces_has_column(conn, "event_kind")? {
        return Ok(());
    }

    conn.execute_batch(
        r#"
        ALTER TABLE task_traces RENAME TO task_traces_legacy;
        CREATE TABLE task_traces (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            task_id TEXT NOT NULL,
            step_index INTEGER NOT NULL CHECK (step_index >= 0),
            event_kind TEXT NOT NULL,
            event_json TEXT NOT NULL,
            timestamp INTEGER NOT NULL,
            FOREIGN KEY(task_id) REFERENCES agent_tasks(id) ON DELETE RESTRICT,
            UNIQUE(task_id, step_index)
        );
        "#,
    )
    .map_err(|e| AlephError::config(format!("Failed to recreate task_traces table: {e}")))?;

    // Legacy DBs predate strict FK enforcement; a trace whose parent
    // `agent_tasks` row was later removed would violate the new table's
    // FOREIGN KEY on insert and abort the whole migration (and thus startup,
    // since `new()` propagates the error). Such orphans are useless for replay
    // anyway. Count them for visibility, then skip them via the SELECT filter
    // below so the migration is robust on real-world databases.
    let orphan_count = count_orphaned_legacy_traces(conn)?;
    if orphan_count > 0 {
        tracing::warn!(
            orphan_count,
            "Skipping orphaned task_traces rows with no surviving agent_tasks parent during migration"
        );
    }

    let legacy_rows = load_legacy_traces(conn)?;
    insert_migrated_traces(conn, &legacy_rows)?;

    conn.execute_batch(
        r#"
        DROP TABLE task_traces_legacy;
        CREATE INDEX IF NOT EXISTS idx_task_traces_task ON task_traces(task_id, step_index);
        "#,
    )
    .map_err(|e| AlephError::config(format!("Failed to finalize task_traces migration: {e}")))?;

    Ok(())
}

/// Migrate to add `UNIQUE(task_id, step_index)` and `CHECK (step_index >= 0)`
/// to `task_traces`.
///
/// The new-column DDL in `schema.rs` already includes both constraints for
/// fresh databases. This migration back-fills them on databases that were
/// created before the constraints existed. A DB that already has the
/// constraint (idempotent re-run) is detected via the `sqlite_master`
/// index list and skipped.
///
/// `task_traces` may carry duplicate `(task_id, step_index)` rows from
/// earlier code that did not enforce the invariant — Shadow Replay would
/// re-apply the same event in such cases. We deduplicate by keeping the
/// lowest `id` (the earliest inserted row) before adding the constraint,
/// so the migration is safe to run on real-world databases.
///
/// # Safety
/// - Uses savepoint for atomic migration
/// - Idempotent: skips if the constraint already exists
pub fn migrate_task_traces_unique_step_index(conn: &Connection) -> Result<(), AlephError> {
    with_savepoint(conn, "migration_task_traces_unique_step", || {
        let table_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='task_traces'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| AlephError::config(format!("Failed to check task_traces table: {e}")))?;

        if table_exists == 0 {
            // Schema bootstrap path; nothing to migrate.
            return Ok(());
        }

        // SQLite does not store SQL text for indexes created by table constraints.
        // Discover the unique key by its columns to avoid rebuilding on every boot.
        let constraint_exists: bool = conn
            .query_row(
                "SELECT EXISTS (
                    SELECT 1 FROM pragma_index_list('task_traces') AS indexes
                    JOIN pragma_index_info(indexes.name) AS columns
                    WHERE indexes.[unique] = 1 AND indexes.partial = 0
                    GROUP BY indexes.name
                    HAVING COUNT(*) = 2
                        AND SUM(columns.seqno = 0 AND columns.name = 'task_id') = 1
                        AND SUM(columns.seqno = 1 AND columns.name = 'step_index') = 1
                )",
                [],
                |row| row.get(0),
            )
            .map_err(|e| AlephError::config(format!("Failed to check UNIQUE constraint: {e}")))?;

        if constraint_exists {
            return Ok(());
        }

        // Deduplicate any pre-existing duplicate (task_id, step_index) pairs by
        // keeping the smallest `id` per pair. SQLite ships no row_number(); the
        // MIN(id) per group + self-join gives us a delete set.
        let deleted = conn
            .execute(
                r#"
                DELETE FROM task_traces
                 WHERE id NOT IN (
                     SELECT MIN(id) FROM task_traces GROUP BY task_id, step_index
                 )
                "#,
                [],
            )
            .map_err(|e| {
                AlephError::config(format!(
                    "Failed to dedupe task_traces before adding UNIQUE constraint: {e}"
                ))
            })?;
        if deleted > 0 {
            tracing::warn!(
                deleted,
                "Removed duplicate (task_id, step_index) rows from task_traces before adding UNIQUE constraint"
            );
        }

        // SQLite cannot ALTER TABLE … ADD CONSTRAINT; rebuild the table with the
        // UNIQUE / CHECK constraints in place, then re-apply the index.
        conn.execute_batch(
            r#"
            CREATE TABLE task_traces_new (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id TEXT NOT NULL,
                step_index INTEGER NOT NULL CHECK (step_index >= 0),
                event_kind TEXT NOT NULL,
                event_json TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                FOREIGN KEY(task_id) REFERENCES agent_tasks(id) ON DELETE RESTRICT,
                UNIQUE(task_id, step_index)
            );
            INSERT INTO task_traces_new
                (id, task_id, step_index, event_kind, event_json, timestamp)
            SELECT id, task_id, step_index, event_kind, event_json, timestamp
              FROM task_traces;
            DROP TABLE task_traces;
            ALTER TABLE task_traces_new RENAME TO task_traces;
            CREATE INDEX IF NOT EXISTS idx_task_traces_task ON task_traces(task_id, step_index);
            "#,
        )
        .map_err(|e| {
            AlephError::config(format!(
                "Failed to add UNIQUE(task_id, step_index) to task_traces: {e}"
            ))
        })?;

        tracing::info!(
            "Added UNIQUE(task_id, step_index) and CHECK(step_index >= 0) to task_traces"
        );
        Ok(())
    })
}

/// Migrate to add `channel_offsets` table for persistent polling offset tracking.
///
/// Stores the last processed `update_id` per channel so that restarts resume
/// from where they left off instead of dropping or re-processing updates.
///
/// # Safety
/// - Uses IF NOT EXISTS for idempotent table creation
/// - Uses savepoint for atomic migration
pub fn migrate_add_channel_offsets(conn: &Connection) -> Result<(), AlephError> {
    with_savepoint(conn, "migration_channel_offsets", || {
        let table_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='channel_offsets'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| {
                AlephError::config(format!("Failed to check channel_offsets table: {e}"))
            })?;

        if table_exists == 0 {
            conn.execute_batch(
                r#"
                CREATE TABLE channel_offsets (
                    channel_id TEXT PRIMARY KEY,
                    bot_id TEXT NOT NULL,
                    last_update_id INTEGER NOT NULL DEFAULT 0,
                    updated_at INTEGER NOT NULL
                )
                "#,
            )
            .map_err(|e| {
                AlephError::config(format!("Failed to create channel_offsets table: {e}"))
            })?;

            tracing::info!("Created channel_offsets table");
        } else {
            tracing::debug!("channel_offsets table already exists, skipping creation");
        }

        Ok(())
    })
}

/// Migrate to add `sticker_descriptions` table for Telegram sticker cache.
///
/// Stores LLM-generated descriptions of stickers so they can be reused
/// without re-running vision inference.
///
/// # Safety
/// - Uses IF NOT EXISTS for idempotent table creation
/// - Uses savepoint for atomic migration
pub fn migrate_add_sticker_descriptions(conn: &Connection) -> Result<(), AlephError> {
    with_savepoint(conn, "migration_sticker_descriptions", || {
        let table_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='sticker_descriptions'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| AlephError::config(format!("Failed to check sticker_descriptions table: {e}")))?;

        if table_exists == 0 {
            conn.execute_batch(
                r#"
                CREATE TABLE sticker_descriptions (
                    file_unique_id TEXT PRIMARY KEY,
                    description TEXT NOT NULL,
                    cached_at TEXT NOT NULL
                )
                "#,
            )
            .map_err(|e| {
                AlephError::config(format!("Failed to create sticker_descriptions table: {e}"))
            })?;

            tracing::info!("Created sticker_descriptions table");
        } else {
            tracing::debug!("sticker_descriptions table already exists, skipping creation");
        }

        Ok(())
    })
}

fn legacy_trace_to_agent_trace(step_index: u32, role: &str, content_json: &str) -> AgentTraceEvent {
    let iteration = step_index as usize;
    let text = extract_legacy_trace_text(content_json);

    match role {
        "tool" => AgentTraceEvent::ToolSummary {
            iteration,
            summary: text,
        },
        _ => AgentTraceEvent::TextEmitted {
            iteration,
            stream: AgentTraceTextKind::Final,
            text,
            assistant_source_seq: None,
        },
    }
}

fn extract_legacy_trace_text(content_json: &str) -> String {
    match serde_json::from_str::<Value>(content_json) {
        Ok(Value::String(text)) => text,
        Ok(Value::Object(map)) => {
            let text = ["content", "text", "output", "message", "result"]
                .iter()
                .find_map(|key| map.get(*key).and_then(Value::as_str))
                .map(std::borrow::ToOwned::to_owned);
            text.unwrap_or_else(|| Value::Object(map).to_string())
        }
        Ok(value) => value.to_string(),
        Err(_) => content_json.to_string(),
    }
}

/// Migrate to add `owner_user_id` column to `group_chat_sessions`.
///
/// Group chat sessions were originally created without persisting the P1
/// ownership stamp that `GroupChatSession::new` reads from
/// `crate::scope::current_scope()`. The stamp was held in memory only and
/// silently lost on daemon restart, breaking
/// `stamped_owner_visible`-style visibility queries that fall through to the
/// operator-default branch when `owner_user_id IS NULL`.
///
/// This migration adds the column if absent. Existing rows are backfilled with
/// `NULL`, which keeps the operator-default visibility behavior for legacy
/// sessions — the same behavior they had before, so this is non-breaking.
///
/// # Safety
/// - Uses savepoint for atomic migration
/// - Idempotent: skips if column already exists
pub fn migrate_add_group_chat_owner(conn: &Connection) -> Result<(), AlephError> {
    with_savepoint(conn, "migration_group_chat_owner", || {
        let column_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('group_chat_sessions') WHERE name='owner_user_id'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| {
                AlephError::config(format!(
                    "Failed to check group_chat_sessions.owner_user_id column: {e}"
                ))
            })?;

        if column_exists == 0 {
            conn.execute_batch("ALTER TABLE group_chat_sessions ADD COLUMN owner_user_id TEXT")
                .map_err(|e| {
                    AlephError::config(format!(
                        "Failed to add owner_user_id column to group_chat_sessions: {e}"
                    ))
                })?;

            tracing::info!("Added owner_user_id column to group_chat_sessions");
        } else {
            tracing::debug!("group_chat_sessions.owner_user_id already exists, skipping");
        }

        Ok(())
    })
}

/// Migrate to add `adjudicated_at_ms` column to `agent_tasks`.
///
/// The resume coordinator examines every Main-lane `interrupted` row once —
/// did its seed reach the session log, or was the user's message lost before
/// it was recorded? — and stamps the row with when it decided, whatever it
/// decided. Without the stamp the question is re-asked on every boot and a
/// lost-input notice is re-written each time.
///
/// Existing rows are backfilled with `NULL`, so a database upgraded past this
/// point adjudicates its historical orphans exactly once on the next boot;
/// the coordinator's age window bounds how far back that reaches.
///
/// # Safety
/// - Uses savepoint for atomic migration
/// - Idempotent: skips if column already exists
pub fn migrate_add_agent_tasks_adjudicated_at(conn: &Connection) -> Result<(), AlephError> {
    with_savepoint(conn, "migration_agent_tasks_adjudicated", || {
        let column_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('agent_tasks') WHERE name='adjudicated_at_ms'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| {
                AlephError::config(format!(
                    "Failed to check agent_tasks.adjudicated_at_ms column: {e}"
                ))
            })?;

        if column_exists == 0 {
            conn.execute_batch("ALTER TABLE agent_tasks ADD COLUMN adjudicated_at_ms INTEGER")
                .map_err(|e| {
                    AlephError::config(format!(
                        "Failed to add adjudicated_at_ms column to agent_tasks: {e}"
                    ))
                })?;

            tracing::info!("Added adjudicated_at_ms column to agent_tasks");
        } else {
            tracing::debug!("agent_tasks.adjudicated_at_ms already exists, skipping");
        }

        Ok(())
    })
}

/// Migrate to add `interrupted_by_restart_at_ms` column to `agent_tasks`.
///
/// `status = 'interrupted'` has two writers: boot's `reconcile_orphaned_tasks`
/// (the process that owned the row died mid-flight) and the engine's cancel
/// arm (the user stopped the run). Only the first kind can have lost its seed,
/// but the §8.2(b) adjudication selected by `status` and told a user whose
/// run was cancelled before its seed that their message was lost and should be
/// re-sent. The reconcile now stamps this column in the same UPDATE that flips
/// the status, and the adjudication selects by the stamp.
///
/// Existing rows are backfilled with `NULL`: an `interrupted` row written
/// before this column cannot say which writer it had, and "not by a restart"
/// is the reading that writes no false sentence. Rows a previous boot already
/// adjudicated carry `adjudicated_at_ms` and were never re-examined anyway.
///
/// # Safety
/// - Uses savepoint for atomic migration
/// - Idempotent: skips if column already exists
pub fn migrate_add_agent_tasks_interrupted_by_restart(conn: &Connection) -> Result<(), AlephError> {
    with_savepoint(conn, "migration_agent_tasks_interrupted_by_restart", || {
        let column_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('agent_tasks') WHERE name='interrupted_by_restart_at_ms'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| {
                AlephError::config(format!(
                    "Failed to check agent_tasks.interrupted_by_restart_at_ms column: {e}"
                ))
            })?;

        if column_exists == 0 {
            conn.execute_batch(
                "ALTER TABLE agent_tasks ADD COLUMN interrupted_by_restart_at_ms INTEGER",
            )
            .map_err(|e| {
                AlephError::config(format!(
                    "Failed to add interrupted_by_restart_at_ms column to agent_tasks: {e}"
                ))
            })?;

            tracing::info!("Added interrupted_by_restart_at_ms column to agent_tasks");
        } else {
            tracing::debug!("agent_tasks.interrupted_by_restart_at_ms already exists, skipping");
        }

        Ok(())
    })
}

/// Migrate to add `partition` to `memory_events` (r11 D7).
///
/// `fact_id` alone never said WHOSE fact a row describes: a note-path-keyed
/// stream (`note_manage`'s `category/filename`) is shared by every partition
/// that has a note at that path, and `memory_timeline` returned whatever the
/// id matched — knowing a fact id was enough to read another principal's
/// history. The column records the partition the fact lives under; per-caller
/// readers filter on it.
///
/// Existing rows keep `NULL` here; `backfill_memory_events_partition`
/// attributes what it can.
///
/// The `(partition, fact_id)` index is created HERE and not in `schema_sql`:
/// `schema_sql` runs before migrations, and on a pre-column database an index
/// naming `partition` would fail the whole boot.
///
/// # Safety
/// - Uses savepoint for atomic migration
/// - Idempotent: skips the column when present; the index is `IF NOT EXISTS`
pub fn migrate_add_memory_events_partition(conn: &Connection) -> Result<(), AlephError> {
    with_savepoint(conn, "migration_memory_events_partition", || {
        let column_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('memory_events') WHERE name='partition'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| {
                AlephError::config(format!(
                    "Failed to check memory_events.partition column: {e}"
                ))
            })?;

        if column_exists == 0 {
            conn.execute_batch("ALTER TABLE memory_events ADD COLUMN partition TEXT")
                .map_err(|e| {
                    AlephError::config(format!(
                        "Failed to add partition column to memory_events: {e}"
                    ))
                })?;
            tracing::info!("Added partition column to memory_events");
        } else {
            tracing::debug!("memory_events.partition already exists, skipping");
        }

        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_me_partition_fact ON memory_events(partition, fact_id)",
        )
        .map_err(|e| AlephError::config(format!("Failed to create idx_me_partition_fact: {e}")))?;

        Ok(())
    })
}

/// Attribute legacy `memory_events` rows to the partition their fact lives in.
///
/// The fact's own partition is the `agent` its creation event recorded
/// (`NoteCreated` / legacy `FactCreated`): `note_manage` writes the resolved
/// partition there and `MemoryCommandHandler::create_fact` projects the note
/// into `memory_dir/<agent>/`. There is no facts table to join —
/// `memory_facts` was dropped (`drop_obsolete_tables`) and the notes index is
/// in a different database file — so the creation event IS the record.
///
/// Only a fact whose creation events all name ONE partition is attributed. A
/// note-path id two principals both created (`preferences/lang`) has rows
/// nobody can tell apart after the fact, and a guess hands one user's history
/// to the other; those rows, rows whose fact has no creation event, and rows
/// whose creation JSON does not parse all stay `NULL`, and who may read a
/// NULL row is `visibility::unattributed_memory_events_for`'s decision.
///
/// Runs on every boot and touches only `partition IS NULL`, so it is
/// idempotent and still reaches a database that ran the column migration in
/// an earlier build. The probe keeps a database with no NULL row to one
/// lookup; once any row stays unattributable, every boot runs the UPDATE's
/// grouping scan again (it attributes nothing new, but it is not free).
pub fn backfill_memory_events_partition(conn: &Connection) -> Result<usize, AlephError> {
    let pending: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM memory_events WHERE partition IS NULL)",
            [],
            |row| row.get(0),
        )
        .map_err(|e| {
            AlephError::config(format!(
                "Failed to probe unattributed memory_events rows: {e}"
            ))
        })?;
    if pending == 0 {
        return Ok(0);
    }
    let attributed = conn
        .execute(
            r#"
            UPDATE memory_events
            SET partition = (
                SELECT json_extract(c.event_json, '$.agent')
                FROM memory_events AS c
                WHERE c.fact_id = memory_events.fact_id
                  AND c.event_type IN ('NoteCreated', 'FactCreated')
                LIMIT 1
            )
            WHERE partition IS NULL
              AND fact_id IN (
                SELECT fact_id
                FROM memory_events
                WHERE event_type IN ('NoteCreated', 'FactCreated')
                GROUP BY fact_id
                HAVING COUNT(*) = COUNT(
                           CASE WHEN json_valid(event_json)
                                THEN json_extract(event_json, '$.agent')
                           END)
                   AND COUNT(DISTINCT
                           CASE WHEN json_valid(event_json)
                                THEN json_extract(event_json, '$.agent')
                           END) = 1
              )
            "#,
            [],
        )
        .map_err(|e| {
            AlephError::config(format!("Failed to backfill memory_events.partition: {e}"))
        })?;
    if attributed > 0 {
        tracing::info!(
            attributed,
            "Attributed legacy memory_events rows to their fact's partition"
        );
    }
    Ok(attributed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::{AgentTraceEvent, AgentTraceTextKind};
    use rusqlite::Connection;

    #[test]
    fn test_migrate_task_traces_to_agent_trace() {
        let conn = Connection::open_in_memory().unwrap();

        conn.execute_batch(
            r#"
            CREATE TABLE agent_tasks (
                id TEXT PRIMARY KEY
            );
            CREATE TABLE task_traces (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id TEXT NOT NULL,
                step_index INTEGER NOT NULL,
                role TEXT NOT NULL,
                content_json TEXT NOT NULL,
                timestamp INTEGER NOT NULL
            );
            INSERT INTO agent_tasks (id) VALUES ('task-1');
            INSERT INTO task_traces (task_id, step_index, role, content_json, timestamp)
            VALUES
                ('task-1', 0, 'assistant', '{"content":"hello"}', 123),
                ('task-1', 1, 'tool', '{"output":"search complete"}', 124);
            "#,
        )
        .unwrap();

        migrate_task_traces_to_agent_trace(&conn).unwrap();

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
                "timestamp"
            ]
        );

        let rows: Vec<(String, String)> = {
            let mut stmt = conn
                .prepare("SELECT event_kind, event_json FROM task_traces ORDER BY id ASC")
                .unwrap();
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };

        assert_eq!(rows[0].0, "text_emitted");
        assert_eq!(
            serde_json::from_str::<AgentTraceEvent>(&rows[0].1).unwrap(),
            AgentTraceEvent::TextEmitted {
                iteration: 0,
                stream: AgentTraceTextKind::Final,
                text: "hello".to_string(),
                assistant_source_seq: None,
            }
        );

        assert_eq!(rows[1].0, "tool_summary");
        assert_eq!(
            serde_json::from_str::<AgentTraceEvent>(&rows[1].1).unwrap(),
            AgentTraceEvent::ToolSummary {
                iteration: 1,
                summary: "search complete".to_string(),
            }
        );

        migrate_task_traces_to_agent_trace(&conn).unwrap();
    }

    /// The pre-D7 `memory_events` shape, byte-for-byte what `schema_sql`
    /// created before the `partition` column existed.
    fn legacy_memory_events(conn: &Connection) {
        conn.execute_batch(
            r#"
            CREATE TABLE memory_events (
                id             INTEGER PRIMARY KEY AUTOINCREMENT,
                fact_id        TEXT NOT NULL,
                seq            INTEGER NOT NULL,
                event_type     TEXT NOT NULL,
                event_json     TEXT NOT NULL,
                actor          TEXT NOT NULL,
                tier           TEXT NOT NULL,
                timestamp      INTEGER NOT NULL,
                correlation_id TEXT,
                UNIQUE(fact_id, seq)
            );
            "#,
        )
        .unwrap();
    }

    #[test]
    fn memory_events_partition_migration_adds_the_column_and_index_once() {
        let conn = Connection::open_in_memory().unwrap();
        legacy_memory_events(&conn);
        conn.execute(
            "INSERT INTO memory_events (fact_id, seq, event_type, event_json, actor, tier, timestamp) \
             VALUES ('f', 1, 'NoteCreated', '{}', 'agent', 'skeleton', 0)",
            [],
        )
        .unwrap();

        migrate_add_memory_events_partition(&conn).unwrap();
        migrate_add_memory_events_partition(&conn).expect("a second run is a no-op");

        let has_column: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('memory_events') WHERE name = 'partition'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_column, 1);
        let index_columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_index_info('idx_me_partition_fact') ORDER BY seqno")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            index_columns,
            vec!["partition".to_string(), "fact_id".to_string()]
        );
        let legacy: Option<String> = conn
            .query_row(
                "SELECT partition FROM memory_events WHERE fact_id = 'f'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            legacy, None,
            "the column migration attributes nothing — that is the backfill's job (T13b)"
        );
    }

    #[test]
    fn backfill_attributes_only_facts_with_one_unambiguous_creator() {
        let conn = Connection::open_in_memory().unwrap();
        legacy_memory_events(&conn);
        conn.execute_batch(
            r#"
            INSERT INTO memory_events (fact_id, seq, event_type, event_json, actor, tier, timestamp) VALUES
              ('solo', 1, 'NoteCreated', '{"type":"NoteCreated","agent":"main__u-alice"}', 'agent', 'skeleton', 0),
              ('solo', 2, 'NoteContentUpdated', '{"type":"NoteContentUpdated"}', 'agent', 'skeleton', 0),
              ('legacy-tag', 1, 'FactCreated', '{"type":"FactCreated","agent":"main"}', 'migration', 'skeleton', 0),
              ('shared', 1, 'NoteCreated', '{"type":"NoteCreated","agent":"main__u-alice"}', 'agent', 'skeleton', 0),
              ('shared', 2, 'NoteCreated', '{"type":"NoteCreated","agent":"main__u-bob"}', 'agent', 'skeleton', 0),
              ('shared', 3, 'NoteContentUpdated', '{"type":"NoteContentUpdated"}', 'agent', 'skeleton', 0),
              ('orphan', 1, 'NoteContentUpdated', '{"type":"NoteContentUpdated"}', 'agent', 'skeleton', 0),
              ('garbled', 1, 'NoteCreated', 'not json', 'agent', 'skeleton', 0),
              ('garbled', 2, 'NoteContentUpdated', '{}', 'agent', 'skeleton', 0);
            "#,
        )
        .unwrap();
        migrate_add_memory_events_partition(&conn).unwrap();

        assert_eq!(backfill_memory_events_partition(&conn).unwrap(), 3);
        let rows: Vec<(String, i64, Option<String>)> = conn
            .prepare("SELECT fact_id, seq, partition FROM memory_events ORDER BY fact_id, seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let alice = Some("main__u-alice".to_string());
        assert_eq!(
            rows,
            vec![
                ("garbled".into(), 1, None),
                ("garbled".into(), 2, None),
                ("legacy-tag".into(), 1, Some("main".to_string())),
                ("orphan".into(), 1, None),
                ("shared".into(), 1, None),
                ("shared".into(), 2, None),
                ("shared".into(), 3, None),
                ("solo".into(), 1, alice.clone()),
                ("solo".into(), 2, alice),
            ],
            "only a fact whose creation events name ONE partition is attributed"
        );
        assert_eq!(
            backfill_memory_events_partition(&conn).unwrap(),
            0,
            "idempotent"
        );
    }
}
