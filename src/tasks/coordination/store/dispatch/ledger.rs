//! One durable handoff per claim. Presence closes the automatic send window,
//! even when Core dies before the Subagents provider records its own intent.
use rusqlite::{params, Connection, OptionalExtension};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchRef {
    pub root: String,
    pub run: String,
    pub step: String,
    pub attempt: u32,
    pub parent_session: String,
    pub dispatch_id: String,
}

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS coord_workflow_dispatches (
        dispatch_id TEXT PRIMARY KEY,
        root TEXT NOT NULL, run TEXT NOT NULL, step TEXT NOT NULL,
        task_id TEXT NOT NULL, attempt INTEGER NOT NULL CHECK(attempt > 0),
        parent_session TEXT NOT NULL, child_session TEXT NOT NULL,
        phase TEXT NOT NULL DEFAULT 'dispatching',
        UNIQUE(root, run, step, attempt)
    );
    CREATE INDEX IF NOT EXISTS coord_dispatch_child ON coord_workflow_dispatches(child_session);",
    )
}

pub(super) fn lookup(conn: &Connection, id: &str) -> rusqlite::Result<Option<DispatchRef>> {
    conn.query_row(
        "SELECT root, run, step, attempt, parent_session, dispatch_id
        FROM coord_workflow_dispatches WHERE dispatch_id = ?1",
        [id],
        |row| {
            Ok(DispatchRef {
                root: row.get(0)?,
                run: row.get(1)?,
                step: row.get(2)?,
                attempt: row.get(3)?,
                parent_session: row.get(4)?,
                dispatch_id: row.get(5)?,
            })
        },
    )
    .optional()
}

pub(super) fn reserve(
    conn: &Connection,
    dispatch: &DispatchRef,
    task: &str,
    child: &str,
) -> rusqlite::Result<bool> {
    Ok(conn.execute(
        "INSERT INTO coord_workflow_dispatches
        (dispatch_id, root, run, step, attempt, parent_session, task_id, child_session)
        SELECT ?1, ?2, ?3, ?4, ?5, ?6, id, ?8 FROM coord_tasks
        WHERE id = ?7 AND claim_id = ?1 AND status = 'in_progress'
        AND json_extract(metadata, '$.paused_from') IS NULL
        ON CONFLICT DO NOTHING",
        params![
            dispatch.dispatch_id,
            dispatch.root,
            dispatch.run,
            dispatch.step,
            dispatch.attempt,
            dispatch.parent_session,
            task,
            child
        ],
    )? == 1)
}

pub(super) fn current(conn: &Connection, dispatch: &DispatchRef) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM coord_workflow_dispatches d JOIN coord_tasks t
        ON d.task_id = t.id AND d.dispatch_id = t.claim_id WHERE d.dispatch_id = ?1
        AND d.root = ?2 AND d.run = ?3 AND d.step = ?4 AND d.attempt = ?5 AND t.status = 'in_progress')",
        params![dispatch.dispatch_id, dispatch.root, dispatch.run, dispatch.step, dispatch.attempt], |row| row.get(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    fn setup(conn: &Connection) -> DispatchRef {
        migrate(conn).unwrap();
        migrate(conn).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        conn.execute_batch("CREATE TABLE coord_tasks(id TEXT, status TEXT, claim_id TEXT, metadata TEXT NOT NULL DEFAULT '{}');")
            .unwrap();
        conn.execute(
            "INSERT INTO coord_tasks(id, status, claim_id) VALUES ('task', 'in_progress', ?1)",
            [&id],
        )
        .unwrap();
        DispatchRef {
            root: "root".into(),
            run: "run".into(),
            step: "a".into(),
            attempt: 1,
            parent_session: "root".into(),
            dispatch_id: id,
        }
    }

    #[test]
    fn scheduler_crash_windows() {
        let db = tempfile::NamedTempFile::new().unwrap();
        let open = || Connection::open(db.path()).unwrap();
        let dispatch = setup(&open());
        assert!(lookup(&open(), &dispatch.dispatch_id).unwrap().is_none());
        assert!(reserve(&open(), &dispatch, "task", "child").unwrap());
        let observed = lookup(&open(), &dispatch.dispatch_id).unwrap().unwrap();
        assert_eq!(observed, dispatch);
        let sends_after_unknown =
            usize::from(reserve(&open(), &dispatch, "task", "child").unwrap());
        assert_eq!(sends_after_unknown, 0);
        open()
            .execute(
                "UPDATE coord_tasks SET status = 'cancelled', claim_id = NULL",
                [],
            )
            .unwrap();
        assert!(!current(&open(), &dispatch).unwrap());
        assert!(!reserve(&open(), &dispatch, "task", "child").unwrap());
    }

    #[test]
    fn scheduler_paused_claim_cannot_be_reserved_after_restart() {
        let db = tempfile::NamedTempFile::new().unwrap();
        let open = || Connection::open(db.path()).unwrap();
        let dispatch = setup(&open());
        let pause = || {
            open()
                .execute(
                    r#"UPDATE coord_tasks SET metadata = '{"paused_from":"in_progress"}'"#,
                    [],
                )
                .unwrap()
        };
        pause();
        assert!(!reserve(&open(), &dispatch, "task", "child").unwrap());
        assert!(lookup(&open(), &dispatch.dispatch_id).unwrap().is_none());
        open()
            .execute("UPDATE coord_tasks SET metadata = '{}'", [])
            .unwrap();
        assert!(reserve(&open(), &dispatch, "task", "child").unwrap());
        pause();
        assert!(current(&open(), &dispatch).unwrap());
    }

    #[test]
    fn scheduler_competing_connections() {
        let db = tempfile::NamedTempFile::new().unwrap();
        let dispatch = setup(&Connection::open(db.path()).unwrap());
        let barrier = Arc::new(Barrier::new(2));
        let mut workers = Vec::new();
        for _ in 0..2 {
            let conn = Connection::open(db.path()).unwrap();
            let dispatch = dispatch.clone();
            let start = barrier.clone();
            workers.push(std::thread::spawn(move || {
                start.wait();
                usize::from(reserve(&conn, &dispatch, "task", "child").unwrap())
            }));
        }
        assert_eq!(
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .sum::<usize>(),
            1
        );
    }
}
