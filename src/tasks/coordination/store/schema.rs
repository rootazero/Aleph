//! Schema migration for coordinated tasks.
//!
//! Sync function over `&rusqlite::Connection` so the caller owns the
//! `tokio::sync::Mutex` lock acquisition (see [`super::SqliteCoordTaskStore::migrate`]).
//!
//! Also handles legacy schema cleanup: earlier versions stored team data
//! in `coord_teams` / `coord_team_members` tables inside this database and
//! added a `FOREIGN KEY (team_id) REFERENCES coord_teams(id)` on
//! `coord_tasks`.  Team management has since moved to a separate `teams.db`
//! via `TeamStore`, so the FK now causes inserts to fail.  When the legacy
//! tables are detected we rebuild `coord_tasks` without the stale FK.

use rusqlite::Connection;

use super::helpers::db_err;

pub(super) fn migrate(conn: &Connection) -> crate::error::Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(db_err)?;

    super::archive::migrate(conn)?;
    guided_schema(conn).map_err(db_err)?;

    // --- Legacy schema migration -------------------------------------------
    // Detect old `coord_teams` table whose FK on `coord_tasks.team_id`
    // blocks inserts (teams now live in teams.db).
    let has_legacy: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='coord_teams'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0i64)
        > 0;

    if has_legacy {
        // Must disable FK checks while we recreate the table, otherwise
        // the data copy itself could trip the stale constraint.
        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .map_err(db_err)?;

        let migration_result = conn.execute_batch(
            r#"
            BEGIN;

            -- Rebuild coord_tasks without the stale FK to coord_teams
            CREATE TABLE coord_tasks_new (
                id TEXT PRIMARY KEY,
                team_id TEXT,
                subject TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'pending',
                owner TEXT,
                priority TEXT NOT NULL DEFAULT 'normal',
                result TEXT,
                metadata TEXT NOT NULL DEFAULT '{}',
                created_at INTEGER NOT NULL,
                started_at INTEGER,
                completed_at INTEGER
            );
            -- Explicit column list: a positional `SELECT *` breaks if the source
            -- table picked up extra columns (e.g. the locked_by/locked_at locking
            -- ALTERs) before this rebuild ran, supplying more values than the
            -- 12-column target accepts.
            INSERT INTO coord_tasks_new
                (id, team_id, subject, description, status, owner, priority,
                 result, metadata, created_at, started_at, completed_at)
            SELECT
                id, team_id, subject, description, status, owner, priority,
                result, metadata, created_at, started_at, completed_at
            FROM coord_tasks;
            DROP TABLE coord_tasks;
            ALTER TABLE coord_tasks_new RENAME TO coord_tasks;

            -- Drop legacy team tables that are no longer used
            DROP TABLE IF EXISTS coord_team_members;
            DROP TABLE IF EXISTS coord_teams;

            COMMIT;
            "#,
        );

        if let Err(e) = migration_result {
            // The half-applied rebuild must be rolled back AND foreign-key
            // enforcement restored before this connection is used again.
            //
            // Two separate batches on purpose: `PRAGMA foreign_keys = ON` is a
            // no-op inside an open transaction, so it must not share a batch
            // with the `ROLLBACK` that closes it. And neither result may be
            // discarded — a connection left with `foreign_keys = OFF` accepts
            // orphan rows for the rest of its life, silently, with every
            // later write claiming the FK was enforced.
            let rollback_err = conn
                .execute_batch("ROLLBACK;")
                .err()
                .map(|err| err.to_string());
            let restore_err = conn
                .execute_batch("PRAGMA foreign_keys = ON;")
                .err()
                .map(|err| err.to_string());
            // Read the EFFECTIVE state back: the PRAGMA is silently ignored
            // while a transaction is still open, so a swallowed ROLLBACK
            // failure would leave FK enforcement off with no error at all.
            let fk_state =
                match conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0)) {
                    Ok(1) => "restored".to_string(),
                    Ok(0) => "still disabled".to_string(),
                    Ok(other) => format!("unexpected value {other}"),
                    Err(err) => format!("unknown ({err})"),
                };
            return Err(db_err(format!(
                "legacy coord_tasks migration failed: {e}; rollback: {}; foreign_keys restore: \
                 {}; foreign_keys state: {fk_state}",
                rollback_err.as_deref().unwrap_or("ok"),
                restore_err.as_deref().unwrap_or("ok"),
            )));
        }

        // Re-enable FK enforcement
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(db_err)?;

        tracing::info!("coord_tasks: migrated away from legacy coord_teams FK");
    }

    // --- Standard schema ---------------------------------------------------
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS coord_tasks (
            id TEXT PRIMARY KEY,
            team_id TEXT,
            subject TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'pending',
            owner TEXT,
            priority TEXT NOT NULL DEFAULT 'normal',
            result TEXT,
            metadata TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            started_at INTEGER,
            completed_at INTEGER
        );

        -- Keep the initial ordered launch binding after team task deletion,
        -- so a stale retry cannot recreate a deleted run.
        CREATE TABLE IF NOT EXISTS coord_workflow_runs (
            run_id TEXT PRIMARY KEY NOT NULL,
            request_digest BLOB NOT NULL
        );

        CREATE TABLE IF NOT EXISTS coord_launch_requests (
            principal TEXT NOT NULL,
            session TEXT NOT NULL,
            request_id TEXT NOT NULL,
            authorization_digest TEXT NOT NULL,
            expires_at INTEGER NOT NULL,
            confirmed_at INTEGER,
            state TEXT NOT NULL CHECK (state IN ('pending','declined','consumed')),
            PRIMARY KEY(principal,session,request_id)
        );

        CREATE TABLE IF NOT EXISTS coord_runs (
            run_id TEXT PRIMARY KEY NOT NULL REFERENCES coord_workflow_runs(run_id),
            principal TEXT NOT NULL,
            session TEXT NOT NULL,
            request_id TEXT NOT NULL,
            spec TEXT NOT NULL,
            UNIQUE(principal, session, request_id)
        );

        -- Retain the original receipt even after task deletion. A replay
        -- must fail on a missing task instead of starting it again.
        CREATE TABLE IF NOT EXISTS coord_run_steps (
            run_id TEXT NOT NULL REFERENCES coord_runs(run_id),
            step_id TEXT NOT NULL,
            position INTEGER NOT NULL,
            task_id TEXT NOT NULL UNIQUE,
            PRIMARY KEY(run_id, step_id),
            UNIQUE(run_id, position)
        );

        CREATE TABLE IF NOT EXISTS coord_task_dependencies (
            task_id TEXT NOT NULL,
            depends_on TEXT NOT NULL,
            PRIMARY KEY (task_id, depends_on),
            FOREIGN KEY (task_id) REFERENCES coord_tasks(id) ON DELETE CASCADE,
            FOREIGN KEY (depends_on) REFERENCES coord_tasks(id) ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_coord_tasks_team_status ON coord_tasks(team_id, status);
        CREATE INDEX IF NOT EXISTS idx_coord_tasks_owner ON coord_tasks(owner);
        -- B6-03: index on coord_task_dependencies(depends_on). The edge
        -- table's only prior index is the implicit PK (task_id, depends_on),
        -- which by the leftmost-prefix rule cannot serve any lookup keyed on
        -- depends_on. Three production paths are keyed exactly that way:
        --   * deps::get_dependents  WHERE depends_on = ?1
        --   * deps::get_newly_unblocked  JOIN ... WHERE d.depends_on = ?1
        --     (runs on every task completion)
        --   * FK child scan for delete_team_tasks (O(deleted_tasks x total_edges))
        -- NOTE: `--`, not `//`. This is a SQL string, not Rust: `//` made
        -- `execute_batch` fail with `near "/": syntax error` at the FIRST
        -- statement, so the WHOLE migration aborted: every coord-task table
        -- went missing, teams and workflows were dead at runtime,
        -- every `CoordTaskStore::new` returned Err, boot took its supported
        -- warn-and-continue degradation path so the coordination-task subsystem
        -- went dark with no error a user could see — and 133 lib tests
        -- failed. A comment syntax error is a migration outage.
        CREATE INDEX IF NOT EXISTS idx_coord_task_deps_depends_on
            ON coord_task_dependencies(depends_on);
        "#,
    )
    .map_err(db_err)?;

    // --- Add task locking columns (idempotent) ---
    // `add_column_if_missing` inspects PRAGMA table_info and issues ONE
    // ALTER per missing column. The previous bespoke probe ("prepare a
    // SELECT against locked_by") plus a two-statement `execute_batch` could
    // half-apply: the batch is not a transaction, so a failure between the
    // two ALTERs left `locked_by` present and `locked_at` missing — and the
    // probe then reported "has locked_by" on every later boot and never
    // added the missing half. Checking each column independently makes the
    // next boot self-heal whatever the previous one left behind.
    add_column_if_missing(conn, "coord_launch_requests", "preview", "TEXT")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS coord_run_controls(
        run_id TEXT NOT NULL REFERENCES coord_runs(run_id), request_id TEXT NOT NULL,
        action TEXT NOT NULL, PRIMARY KEY(run_id,request_id));
        CREATE TABLE IF NOT EXISTS coord_run_pauses(
        run_id TEXT NOT NULL REFERENCES coord_runs(run_id), task_id TEXT NOT NULL,
        prior TEXT NOT NULL, PRIMARY KEY(run_id,task_id));",
    )
    .map_err(db_err)?;
    add_column_if_missing(conn, "coord_launch_requests", "confirmed_at", "INTEGER")?;
    add_column_if_missing(conn, "coord_tasks", "locked_by", "TEXT")?;
    add_column_if_missing(conn, "coord_tasks", "locked_at", "INTEGER")?;
    add_column_if_missing(conn, "coord_run_pauses", "source", "TEXT")?;
    add_column_if_missing(conn, "coord_tasks", "claim_id", "TEXT")?;
    for column in [
        "root",
        "principal",
        "scope",
        "message_id",
        "revision",
        "snapshot",
        "task_ids",
    ] {
        add_column_if_missing(conn, "coord_workflow_runs", column, "TEXT")?;
    }
    add_column_if_missing(
        conn,
        "coord_workflow_runs",
        "awaiting_loop",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    conn.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS coord_launch_identity ON coord_workflow_runs(root, principal, scope, message_id) WHERE root IS NOT NULL;").map_err(db_err)?;
    migrate_scope(conn)?;
    // A later task-level pause must not inherit an earlier run pause.
    conn.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS coord_release_run_pause
        AFTER UPDATE OF status ON coord_tasks WHEN OLD.status='paused' AND NEW.status!='paused'
        BEGIN DELETE FROM coord_run_pauses WHERE task_id=NEW.id; END;",
    )
    .map_err(db_err)?;

    // --- Per-attempt run history (additive) ---
    // Captures each dispatcher claim so the panel drawer can show what
    // each attempt did, even after the task itself reaches a terminal
    // state. Older databases get the table at first migration.
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS coord_task_runs (
            id         TEXT PRIMARY KEY,
            task_id    TEXT NOT NULL,
            agent_id   TEXT NOT NULL,
            started_at INTEGER NOT NULL,
            ended_at   INTEGER,
            status     TEXT NOT NULL,
            summary    TEXT,
            error      TEXT,
            FOREIGN KEY (task_id) REFERENCES coord_tasks(id) ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_coord_task_runs_task
            ON coord_task_runs(task_id, started_at);
        "#,
    )
    .map_err(db_err)?;

    // NULL on pre-migration attempts means unknown, never proof of non-delivery.
    add_column_if_missing(conn, "coord_task_runs", "dispatch_phase", "TEXT")?;
    add_column_if_missing(conn, "coord_task_runs", "dispatch_result", "TEXT")?;

    // Phase C — step-level review fields on the per-attempt history.
    // Additive: existing dbs get NULL on these columns, matching the
    // "no review recorded" semantic. Idempotent via PRAGMA introspection.
    add_column_if_missing(conn, "coord_task_runs", "review_verdict", "TEXT")?;
    add_column_if_missing(conn, "coord_task_runs", "reviewer_kind", "TEXT")?;
    add_column_if_missing(conn, "coord_task_runs", "reviewer_id", "TEXT")?;

    // --- Per-task comments (additive) ---
    // Free-text handoff notes; permanent (no TTL) so they survive across
    // retries. MessageStore is intentionally not reused — it carries
    // inbox/TTL semantics that don't fit a comment thread.
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS coord_task_comments (
            id         TEXT PRIMARY KEY,
            task_id    TEXT NOT NULL,
            author     TEXT NOT NULL,
            body       TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            FOREIGN KEY (task_id) REFERENCES coord_tasks(id) ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_coord_task_comments_task
            ON coord_task_comments(task_id, created_at);
        "#,
    )
    .map_err(db_err)?;

    // --- Team snapshots (additive) ---
    // Point-in-time JSON bundles of a team's config + members + tasks +
    // recent events. Stored here (not teams.db) so the snapshot read path
    // shares one DB lock with the bulk content (tasks). Restore is
    // dry-run by default in the tool layer.
    //
    // Inspired by ClawTeam's SnapshotManager. No FK to coord_tasks —
    // snapshots are deliberately decoupled from current task lifecycle
    // (deleting a task must not delete historical snapshots referencing it).
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS coord_team_snapshots (
            id         TEXT PRIMARY KEY,
            team_id    TEXT NOT NULL,
            tag        TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL,
            size_bytes INTEGER NOT NULL,
            payload    TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_coord_team_snapshots_team
            ON coord_team_snapshots(team_id, created_at DESC);
        "#,
    )
    .map_err(db_err)?;

    // --- Exit journals (R3 — ClawTeam parity) ---
    // One journal per task (PRIMARY KEY on task_id). UPSERT lets an agent
    // rewrite its journal during retries — only the latest snapshot is
    // canonical. Older runs are preserved in `coord_task_runs`.
    //
    // List-fields (decisions / artifacts_ref / next_steps) are stored as
    // JSON arrays of strings. SQLite has no native array; we serialise +
    // parse at the store boundary so the public type stays Rust-native.
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS coord_task_journals (
            task_id        TEXT PRIMARY KEY,
            agent_id       TEXT NOT NULL,
            summary        TEXT NOT NULL,
            decisions      TEXT NOT NULL DEFAULT '[]',
            artifacts_ref  TEXT NOT NULL DEFAULT '[]',
            next_steps     TEXT NOT NULL DEFAULT '[]',
            confidence     INTEGER,
            created_at     INTEGER NOT NULL,
            FOREIGN KEY (task_id) REFERENCES coord_tasks(id) ON DELETE CASCADE
        );
        "#,
    )
    .map_err(db_err)?;

    // `updated_at` records the LAST WRITE of a journal; `created_at` keeps
    // its original meaning (the insert time of the first journal for the
    // task). Before this column existed, the UPSERT overwrote `created_at`
    // with every rewrite, so a journal's "created" timestamp silently
    // became "last written" and the age of a long-running task's journal
    // could not be told from the age of a fresh one.
    add_column_if_missing(conn, "coord_task_journals", "updated_at", "INTEGER")?;

    // Upgrade only bound personal steps. Legacy tasks may carry identical
    // workflow metadata, but have no authoritative run association.
    conn.execute(
        "UPDATE coord_tasks SET metadata=json_set(metadata,'$.managed_by',?1)
         WHERE id IN (SELECT s.task_id FROM coord_run_steps s JOIN coord_runs r USING(run_id)
                      WHERE json_type(r.spec,'$.target.personal')='object')
           AND team_id IS NULL AND CASE WHEN json_valid(metadata)
               THEN json_extract(metadata,'$.managed_by')=?2 ELSE 0 END",
        [
            super::runs_graph::PERSONAL_DISPATCHER,
            super::super::MANAGED_BY_DISPATCHER,
        ],
    )
    .map_err(db_err)?;

    super::workflow_settlement::migrate(conn)
}

/// Legacy team IDs are authoritative. Historical metadata (including
/// `origin_session`) was editable and cannot prove a session binding.
fn migrate_scope(conn: &Connection) -> crate::error::Result<()> {
    let tx = conn.unchecked_transaction().map_err(db_err)?;
    add_column_if_missing(&tx, "coord_tasks", "scope_root", "TEXT")?;
    add_column_if_missing(&tx, "coord_tasks", "scope_run", "TEXT")?;
    let installed: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('coord_tasks') WHERE name = 'scope_step')",
        [], |row| row.get(0),
    ).map_err(db_err)?;
    if !installed {
        tx.execute_batch(
            "ALTER TABLE coord_tasks ADD COLUMN scope_step TEXT CHECK (
                (scope_root IS NULL OR (team_id IS NULL AND length(trim(scope_root)) > 0)) AND
                ((scope_run IS NULL AND scope_step IS NULL) OR
                 (scope_root IS NOT NULL AND scope_run IS NOT NULL AND scope_step IS NOT NULL AND
                  length(trim(scope_run)) > 0 AND length(trim(scope_step)) > 0))
            );",
        )
        .map_err(db_err)?;
    }
    tx.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_coord_task_step
            ON coord_tasks(scope_root, scope_run, scope_step) WHERE scope_run IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_coord_task_session
            ON coord_tasks(scope_root, scope_run, status) WHERE scope_root IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_workflow_ready ON coord_tasks(scope_run, scope_root)
            WHERE team_id IS NULL AND scope_run IS NOT NULL AND status IN ('pending', 'in_progress');
         CREATE TRIGGER IF NOT EXISTS coord_task_scope_immutable
            BEFORE UPDATE OF team_id, scope_root, scope_run, scope_step ON coord_tasks
            WHEN OLD.team_id IS NOT NEW.team_id OR OLD.scope_root IS NOT NEW.scope_root
              OR OLD.scope_run IS NOT NEW.scope_run OR OLD.scope_step IS NOT NEW.scope_step
            BEGIN SELECT RAISE(ABORT, 'immutable task scope'); END;
         CREATE TRIGGER IF NOT EXISTS coord_task_edge_scope
            BEFORE INSERT ON coord_task_dependencies
            WHEN NOT EXISTS (
                SELECT 1 FROM coord_tasks c JOIN coord_tasks p ON p.id = NEW.depends_on
                WHERE c.id = NEW.task_id AND c.team_id IS p.team_id
                  AND c.scope_root IS p.scope_root AND c.scope_run IS p.scope_run
            )
            BEGIN SELECT RAISE(ABORT, 'dependency is unavailable'); END;
         CREATE TRIGGER IF NOT EXISTS coord_task_edge_immutable
            BEFORE UPDATE OF task_id, depends_on ON coord_task_dependencies
            WHEN OLD.task_id IS NOT NEW.task_id OR OLD.depends_on IS NOT NEW.depends_on
            BEGIN SELECT RAISE(ABORT, 'immutable task dependency'); END;",
    )
    .map_err(db_err)?;
    // Edges and scopes are immutable after creation. Snapshot legacy violations
    // once, with a foreign key only to the child so deleting a foreign parent
    // can never turn a hidden dependency into permission to run.
    let quarantined: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='coord_quarantined_edges')",
        [], |row| row.get(0),
    ).map_err(db_err)?;
    if !quarantined {
        tx.execute_batch(
            "CREATE TABLE coord_quarantined_edges (
                task_id TEXT NOT NULL REFERENCES coord_tasks(id) ON DELETE CASCADE,
                depends_on TEXT NOT NULL,
                PRIMARY KEY (task_id, depends_on)
             ) WITHOUT ROWID;
             INSERT INTO coord_quarantined_edges
                SELECT d.task_id, d.depends_on FROM coord_task_dependencies d
                JOIN coord_tasks c ON c.id = d.task_id
                LEFT JOIN coord_tasks p ON p.id = d.depends_on
                WHERE p.id IS NULL OR c.team_id IS NOT p.team_id
                   OR c.scope_root IS NOT p.scope_root OR c.scope_run IS NOT p.scope_run;
             DROP VIEW IF EXISTS coord_scoped_edges;
             CREATE VIEW coord_scoped_edges AS
                SELECT d.rowid AS edge_order, d.task_id, d.depends_on
                FROM coord_task_dependencies d
                WHERE NOT EXISTS (SELECT 1 FROM coord_quarantined_edges q
                    WHERE q.task_id = d.task_id AND q.depends_on = d.depends_on)
                UNION ALL
                SELECT NULL, task_id, NULL FROM coord_quarantined_edges;",
        )
        .map_err(db_err)?;
    }
    // Local database operators can diagnose migration gaps without disclosing rows to sessions.
    tx.execute_batch(
        "CREATE VIEW IF NOT EXISTS coord_scope_diagnostics AS
            SELECT (SELECT count(*) FROM coord_tasks WHERE team_id IS NULL AND scope_root IS NULL)
                AS unattributed_tasks,
                (SELECT count(*) FROM coord_quarantined_edges) AS quarantined_edges;",
    )
    .map_err(db_err)?;
    tx.commit().map_err(db_err)
}

/// Idempotently add a column to an existing table.
///
/// `SQLite` raises on duplicate columns, so we inspect `PRAGMA table_info`
/// first instead of relying on error-string matching. Used by Phase C
/// (step-review fields) and any future additive migration.
pub(super) fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    type_decl: &str,
) -> crate::error::Result<()> {
    fn is_safe_identifier(s: &str) -> bool {
        !s.is_empty()
            && s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    }
    fn is_safe_type_decl(s: &str) -> bool {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_() ".contains(c))
    }
    if !is_safe_identifier(table) || !is_safe_identifier(column) || !is_safe_type_decl(type_decl) {
        return Err(crate::error::AlephError::invalid_input(format!(
            "Unsafe identifier for migration: table={table}, column={column}, type={type_decl}"
        )));
    }

    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(db_err)?;
    let exists = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(db_err)?
        .filter_map(Result::ok)
        .any(|name| name == column);
    if !exists {
        let sql = format!("ALTER TABLE {table} ADD COLUMN {column} {type_decl}");
        conn.execute(&sql, []).map_err(db_err)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole schema has to apply to an empty database.
    ///
    /// `execute_batch` parses the entire literal, so ONE bad character in a
    /// comment near the end kills the FIRST statement and nothing is created.
    /// That is what a stray Rust-style `//` did (`near "/": syntax error`):
    /// every `CoordTaskStore::new` returned `Err`, boot took its supported
    /// warn-and-continue path, and the coordination-task subsystem went dark
    /// with nothing a user could see — while the compiler was perfectly happy,
    /// because the SQL is just a string to it.
    ///
    /// Cheap enough to keep forever: an in-memory connection and one call.
    #[test]
    fn the_schema_applies_to_an_empty_database() {
        let conn = Connection::open_in_memory().expect("in-memory sqlite");
        migrate(&conn).expect("the coord schema must apply cleanly");
    }

    /// Re-running it must be a no-op, not a second failure: `migrate` runs on
    /// every open, and the ALTER-based column additions below the batch are
    /// guarded by probes rather than by `IF NOT EXISTS`.
    #[test]
    fn the_schema_is_idempotent() {
        let conn = Connection::open_in_memory().expect("in-memory sqlite");
        migrate(&conn).expect("first apply");
        migrate(&conn).expect("second apply must be a no-op");
    }

    #[test]
    fn launch_round1_migration_keeps_old_previews_unconfirmed() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE coord_launch_requests (
            principal TEXT, session TEXT, request_id TEXT, authorization_digest TEXT,
            expires_at INTEGER, state TEXT, PRIMARY KEY(principal,session,request_id));
            INSERT INTO coord_launch_requests VALUES ('a','s','r','d',0,'pending');",
        )
        .unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        let confirmed: Option<u64> = conn
            .query_row(
                "SELECT confirmed_at FROM coord_launch_requests WHERE state='pending'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(confirmed, None);
    }

    /// No SQL literal in this file may carry a Rust line comment.
    ///
    /// The direct tests above prove the schema parses *today*; this one names
    /// the specific mistake, so the next person who explains an index in a
    /// `r#"…"#` block finds out at `cargo test` rather than at boot. Reads the
    /// source with `\r` stripped first — CLAUDE.md §10: a source-level guard
    /// that anchors on `\n` matches nothing in this CRLF checkout while passing
    /// on CI's LF, which looks like a platform quirk and is really a blind spot.
    #[test]
    fn no_sql_literal_carries_a_rust_line_comment() {
        let src = std::fs::read_to_string(file!())
            .or_else(|_| {
                std::fs::read_to_string(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/src/tasks/coordination/store/schema.rs"
                ))
            })
            .expect("this file is readable")
            .replace('\r', "");

        // Every `r#"…"#` literal in the file; the SQL lives in exactly these.
        let mut checked = 0usize;
        for (i, chunk) in src.split("r#\"").enumerate().skip(1) {
            let body = chunk.split("\"#").next().unwrap_or("");
            checked += 1;
            for line in body.lines() {
                assert!(
                    !line.trim_start().starts_with("//"),
                    "raw string literal #{i} contains a Rust line comment: {line:?}. \
                     SQLite's line comment is `--`; `//` is a syntax error that fails \
                     the entire batch."
                );
            }
        }
        assert!(
            checked > 0,
            "found no r#\"…\"# literals — the migrations moved and this guard is blind"
        );
    }
}

pub(super) fn guided_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS guided_steps(
 attempt TEXT PRIMARY KEY,tenant TEXT NOT NULL,requester TEXT NOT NULL,session TEXT NOT NULL,
 root TEXT NOT NULL,step TEXT NOT NULL,task_id TEXT,expires_at_ms INTEGER NOT NULL,
 state TEXT NOT NULL DEFAULT 'waiting',revision INTEGER,
 UNIQUE(tenant,requester,session,root,step));
 CREATE TABLE IF NOT EXISTS guided_claims(
 task_id TEXT PRIMARY KEY, claim TEXT NOT NULL, child TEXT NOT NULL, target BLOB NOT NULL);",
    )
}
