use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::super::{CoordTaskFilter, TaskObservation, TaskObservationCut};
use super::{crud, helpers::db_err};

const RETAINED_CHANGES: i64 = 256;
const BOARD_WINDOW: usize = 256;

pub(super) fn migrate(conn: &Connection) -> crate::error::Result<()> {
    let tx = conn.unchecked_transaction().map_err(db_err)?;
    tx.execute_batch(&format!(
        r#"
        CREATE TABLE IF NOT EXISTS coord_task_observation_epoch (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            epoch BLOB NOT NULL CHECK (length(epoch) = 16)
        );
        INSERT OR IGNORE INTO coord_task_observation_epoch VALUES (1, randomblob(16));

        CREATE TABLE IF NOT EXISTS coord_task_observation_heads (
            team_id TEXT PRIMARY KEY,
            revision INTEGER NOT NULL CHECK (revision > 0)
        );
        CREATE TABLE IF NOT EXISTS coord_task_observation_changes (
            team_id TEXT NOT NULL,
            revision INTEGER NOT NULL,
            task_id TEXT NOT NULL,
            PRIMARY KEY (team_id, revision)
        ) WITHOUT ROWID;

        CREATE VIEW IF NOT EXISTS coord_task_observation_notice AS
            SELECT team_id, task_id FROM coord_task_observation_changes;
        CREATE TRIGGER IF NOT EXISTS coord_task_observation_record
        INSTEAD OF INSERT ON coord_task_observation_notice
        WHEN NEW.team_id IS NOT NULL
        BEGIN
            INSERT INTO coord_task_observation_heads (team_id, revision) VALUES (NEW.team_id, 1)
                ON CONFLICT(team_id) DO UPDATE SET revision = revision + 1;
            INSERT INTO coord_task_observation_changes (team_id, revision, task_id)
                SELECT team_id, revision, NEW.task_id FROM coord_task_observation_heads
                WHERE team_id = NEW.team_id;
            DELETE FROM coord_task_observation_changes
                WHERE team_id = NEW.team_id AND revision <= (
                    SELECT revision - {RETAINED_CHANGES} FROM coord_task_observation_heads
                    WHERE team_id = NEW.team_id
                );
        END;

        CREATE TRIGGER IF NOT EXISTS coord_task_observation_insert AFTER INSERT ON coord_tasks
        BEGIN
            INSERT INTO coord_task_observation_notice VALUES (NEW.team_id, NEW.id);
        END;
        DROP TRIGGER IF EXISTS coord_task_observation_update;
        CREATE TRIGGER IF NOT EXISTS coord_task_observation_scoped_update AFTER UPDATE ON coord_tasks
        BEGIN
            INSERT INTO coord_task_observation_notice VALUES (NEW.team_id, NEW.id);
            INSERT INTO coord_task_observation_notice
                SELECT OLD.team_id, OLD.id WHERE OLD.team_id IS NOT NEW.team_id;
            INSERT INTO coord_task_observation_notice
                SELECT child.team_id, child.id FROM coord_scoped_edges edge
                JOIN coord_tasks child ON child.id = edge.task_id
                WHERE edge.depends_on = NEW.id AND OLD.status IS NOT NEW.status;
        END;
        CREATE TRIGGER IF NOT EXISTS coord_task_observation_delete AFTER DELETE ON coord_tasks
        BEGIN
            INSERT INTO coord_task_observation_notice VALUES (OLD.team_id, OLD.id);
        END;

        -- The FK cascade on parent deletion also changes surviving children's dependency lists.
        CREATE TRIGGER IF NOT EXISTS coord_task_observation_edge_insert
        AFTER INSERT ON coord_task_dependencies
        BEGIN
            INSERT INTO coord_task_observation_notice
                SELECT team_id, id FROM coord_tasks WHERE id = NEW.task_id;
        END;
        DROP TRIGGER IF EXISTS coord_task_observation_edge_delete;
        CREATE TRIGGER IF NOT EXISTS coord_task_observation_scoped_edge_delete
        AFTER DELETE ON coord_task_dependencies
        WHEN NOT EXISTS (SELECT 1 FROM coord_quarantined_edges
                         WHERE task_id = OLD.task_id AND depends_on = OLD.depends_on)
        BEGIN
            INSERT INTO coord_task_observation_notice
                SELECT team_id, id FROM coord_tasks WHERE id = OLD.task_id;
        END;
        "#
    ))
    .map_err(db_err)?;
    tx.commit().map_err(db_err)
}

pub(super) fn cut(tx: &Transaction<'_>, team_id: &str) -> crate::error::Result<TaskObservationCut> {
    let epoch = tx
        .query_row(
            "SELECT epoch FROM coord_task_observation_epoch WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    let revision = tx
        .query_row(
            "SELECT revision FROM coord_task_observation_heads WHERE team_id = ?1",
            [team_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?
        .unwrap_or(0);
    Ok(TaskObservationCut { epoch, revision })
}

pub(super) fn read(
    tx: &Transaction<'_>,
    team_id: &str,
    after: Option<TaskObservationCut>,
) -> crate::error::Result<TaskObservation> {
    let cut = cut(tx, team_id)?;
    let mut changed_task_ids = Vec::new();
    if let Some(after) = after {
        if after.epoch != cut.epoch
            || after.revision < 0
            || after.revision > cut.revision
            || cut.revision - after.revision > RETAINED_CHANGES
        {
            return Ok(TaskObservation::ResyncRequired);
        }
        if after == cut {
            return Ok(TaskObservation::Unchanged { cut });
        }
        let mut statement = tx
            .prepare_cached(
                "SELECT revision, task_id FROM coord_task_observation_changes
                 WHERE team_id = ?1 AND revision > ?2 AND revision <= ?3 ORDER BY revision",
            )
            .map_err(db_err)?;
        let mut rows = statement
            .query(params![team_id, after.revision, cut.revision])
            .map_err(db_err)?;
        let mut expected = after.revision;
        while let Some(row) = rows.next().map_err(db_err)? {
            expected += 1;
            let revision: i64 = row.get(0).map_err(db_err)?;
            if expected != revision {
                return Ok(TaskObservation::ResyncRequired);
            }
            changed_task_ids.push(row.get(1).map_err(db_err)?);
        }
        if expected != cut.revision {
            return Ok(TaskObservation::ResyncRequired);
        }
        changed_task_ids.sort_unstable();
        changed_task_ids.dedup();
    }
    let (mut tasks, _) = crud::list_tasks_at(
        tx,
        CoordTaskFilter {
            team_id: Some(team_id.to_owned()),
            ..Default::default()
        },
        BOARD_WINDOW + 1,
    )?;
    let truncated = tasks.len() > BOARD_WINDOW;
    tasks.truncate(BOARD_WINDOW);
    Ok(TaskObservation::Snapshot {
        cut,
        tasks,
        truncated,
        changed_task_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::coordination::store::SqliteCoordTaskStore;
    use crate::tasks::coordination::{
        CoordTask, CoordTaskStatus, CoordTaskStore, CoordTaskUpdate, NewCoordTask, Priority,
    };

    async fn create(
        store: &SqliteCoordTaskStore,
        team: &str,
        blocked_by: Vec<String>,
    ) -> CoordTask {
        store
            .create_task(NewCoordTask {
                team_id: Some(team.into()),
                subject: "observe".into(),
                description: String::new(),
                owner: None,
                priority: Priority::Normal,
                blocked_by,
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn task_observation_tracks_dependencies_and_fails_closed_outside_retention() {
        let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        store.migrate().await.unwrap();
        let parent = create(&store, "child-team", vec![]).await;
        let child = create(&store, "child-team", vec![parent.id.clone()]).await;
        let TaskObservation::Snapshot { cut, tasks, .. } = store
            .read_task_observation("child-team", None)
            .await
            .unwrap()
        else {
            panic!("expected an initial task board");
        };
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[1].status, CoordTaskStatus::Blocked);

        create(&store, "separate-team", vec![]).await;
        assert!(matches!(
            store
                .read_task_observation("child-team", Some(cut))
                .await
                .unwrap(),
            TaskObservation::Unchanged { .. }
        ));
        {
            let handle = store.connection_handle();
            let mut conn = handle.lock().await;
            let tx = conn.transaction().unwrap();
            tx.execute(
                "UPDATE coord_tasks SET status = 'completed' WHERE id = ?1",
                [&parent.id],
            )
            .unwrap();
            tx.rollback().unwrap();
        }
        assert!(matches!(
            store
                .read_task_observation("child-team", Some(cut))
                .await
                .unwrap(),
            TaskObservation::Unchanged { .. }
        ));
        store
            .update_task(
                &parent.id,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Completed),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let TaskObservation::Snapshot {
            cut: next,
            tasks,
            changed_task_ids,
            ..
        } = store
            .read_task_observation("child-team", Some(cut))
            .await
            .unwrap()
        else {
            panic!("expected a new snapshot when a dependency changes");
        };
        assert!(changed_task_ids.contains(&child.id));
        assert!(changed_task_ids.contains(&parent.id));
        assert_eq!(tasks[1].status, CoordTaskStatus::Pending);
        assert!(next.revision > cut.revision);

        store
            .conn
            .lock()
            .await
            .execute("DELETE FROM coord_tasks WHERE id = ?1", [&parent.id])
            .unwrap();
        let TaskObservation::Snapshot {
            cut: newest,
            tasks,
            changed_task_ids,
            ..
        } = store
            .read_task_observation("child-team", Some(next))
            .await
            .unwrap()
        else {
            panic!("expected a new snapshot when a dependency is deleted");
        };
        assert!(changed_task_ids.contains(&child.id));
        assert!(changed_task_ids.contains(&parent.id));
        assert!(tasks[0].dependencies.is_empty());
        {
            let handle = store.connection_handle();
            let mut conn = handle.lock().await;
            let tx = conn.transaction().unwrap();
            for revision in 0..=RETAINED_CHANGES {
                tx.execute(
                    "UPDATE coord_tasks SET locked_at = ?1 WHERE id = ?2",
                    params![revision, child.id],
                )
                .unwrap();
            }
            tx.commit().unwrap();
            let retained: i64 = conn.query_row(
                "SELECT count(*) FROM coord_task_observation_changes WHERE team_id = 'child-team'",
                [], |row| row.get(0),
            ).unwrap();
            assert_eq!(retained, RETAINED_CHANGES);
        }
        assert!(matches!(
            store
                .read_task_observation("child-team", Some(newest))
                .await
                .unwrap(),
            TaskObservation::ResyncRequired
        ));
    }
    #[tokio::test]
    async fn legacy_cross_team_observation_tracks_dependencies_and_fails_closed_outside_retention()
    {
        let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        store.migrate().await.unwrap();
        let parent = create(&store, "parent-team", vec![]).await;
        let child = create(&store, "child-team", vec![]).await;
        store.connection_handle().lock().await.execute_batch("DROP TRIGGER coord_task_edge_scope; DROP VIEW coord_scoped_edges; DROP TABLE coord_quarantined_edges;").unwrap();
        // Legacy edges must not affect the child board after migration.
        store
            .connection_handle()
            .lock()
            .await
            .execute(
                "INSERT INTO coord_task_dependencies(task_id, depends_on) VALUES (?1, ?2)",
                [&child.id, &parent.id],
            )
            .unwrap();
        store.migrate().await.unwrap();
        store.migrate().await.unwrap();
        let TaskObservation::Snapshot { cut, tasks, .. } = store
            .read_task_observation("child-team", None)
            .await
            .unwrap()
        else {
            panic!("expected an initial task board");
        };
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].status, CoordTaskStatus::Blocked);
        assert!(tasks[0].dependencies.is_empty());

        create(&store, "separate-team", vec![]).await;
        assert!(matches!(
            store
                .read_task_observation("child-team", Some(cut))
                .await
                .unwrap(),
            TaskObservation::Unchanged { .. }
        ));
        {
            let handle = store.connection_handle();
            let mut conn = handle.lock().await;
            let tx = conn.transaction().unwrap();
            tx.execute(
                "UPDATE coord_tasks SET status = 'completed' WHERE id = ?1",
                [&parent.id],
            )
            .unwrap();
            tx.rollback().unwrap();
        }
        assert!(matches!(
            store
                .read_task_observation("child-team", Some(cut))
                .await
                .unwrap(),
            TaskObservation::Unchanged { .. }
        ));
        store
            .update_task(
                &parent.id,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Completed),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        for deleted in [false, true] {
            if deleted {
                store.delete_team_tasks("parent-team").await.unwrap();
            }
            assert!(matches!(
                store
                    .read_task_observation("child-team", Some(cut))
                    .await
                    .unwrap(),
                TaskObservation::Unchanged { .. }
            ));
            let current = store.get_task(&child.id).await.unwrap().unwrap();
            assert!(current.dependencies.is_empty());
            assert_eq!(current.status, CoordTaskStatus::Blocked);
            assert!(store
                .claim_scheduled_task(&current, crate::tasks::coordination::ScheduledClaim::Run)
                .await
                .unwrap()
                .is_none());
        }
        {
            let handle = store.connection_handle();
            let mut conn = handle.lock().await;
            let tx = conn.transaction().unwrap();
            for revision in 0..=RETAINED_CHANGES {
                tx.execute(
                    "UPDATE coord_tasks SET locked_at = ?1 WHERE id = ?2",
                    params![revision, child.id],
                )
                .unwrap();
            }
            tx.commit().unwrap();
            let retained: i64 = conn.query_row(
                "SELECT count(*) FROM coord_task_observation_changes WHERE team_id = 'child-team'",
                [], |row| row.get(0),
            ).unwrap();
            assert_eq!(retained, RETAINED_CHANGES);
        }
        assert!(matches!(
            store
                .read_task_observation("child-team", Some(cut))
                .await
                .unwrap(),
            TaskObservation::ResyncRequired
        ));
    }
}
