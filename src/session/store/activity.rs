//! Personal receipts for effective run boundaries. A recovery closer can also
//! be an intermediate split, so the terminal event alone is not a receipt.

use super::*;
use crate::session::events::RunOutcome;
use aleph_protocol::OutcomeKind;

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let installed: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_activity')",
        [],
        |r| r.get(0),
    )?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_activity (
            session_id TEXT PRIMARY KEY NOT NULL,
            generation TEXT NOT NULL DEFAULT (lower(hex(randomblob(16)))),
            quiet_through INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS session_outcome_receipts (
            user_id TEXT NOT NULL, session_id TEXT NOT NULL,
            generation TEXT NOT NULL, run_id TEXT NOT NULL, seq INTEGER NOT NULL,
            PRIMARY KEY(user_id, session_id)
         );
         CREATE TRIGGER IF NOT EXISTS session_activity_finish AFTER INSERT ON session_events
         WHEN NEW.event_type = 'run_finished'
         BEGIN
            INSERT OR IGNORE INTO session_activity(session_id) VALUES(NEW.session_id);
         END;
         CREATE TRIGGER IF NOT EXISTS session_activity_delete AFTER DELETE ON session_events
         WHEN OLD.event_type IN ('run_started','run_finished')
         BEGIN
            UPDATE session_activity SET generation=lower(hex(randomblob(16))),
                quiet_through=COALESCE((SELECT MAX(seq) FROM session_events
                    WHERE session_id=OLD.session_id AND retired_at IS NULL AND event_type='run_finished'),0)
            WHERE session_id=OLD.session_id;
         END;",
    )?;
    if !installed {
        conn.execute(
            "INSERT INTO session_activity(session_id,quiet_through)
             SELECT session_id, MAX(seq) FROM session_events
             WHERE event_type='run_finished' AND retired_at IS NULL GROUP BY session_id",
            [],
        )?;
    }
    Ok(())
}

pub(super) fn retire(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE session_activity SET generation=lower(hex(randomblob(16))),
         quiet_through=COALESCE((SELECT MAX(seq) FROM session_events
            WHERE session_id=?1 AND retired_at IS NULL AND event_type='run_finished'),0)
         WHERE session_id=?1",
        [id],
    )?;
    Ok(())
}

fn silence(conn: &Connection, id: &str, seq: i64) -> Result<(), SessionError> {
    conn.execute(
        "INSERT INTO session_activity(session_id, quiet_through) VALUES (?1, ?2)
         ON CONFLICT(session_id) DO UPDATE SET quiet_through=MAX(quiet_through,excluded.quiet_through)",
        params![id,seq],
    ).map_err(recovery_sql_error)?;
    Ok(())
}

pub(super) fn record_batch(
    conn: &Connection,
    id: &str,
    rows: &[EncodedRow],
    effect: Option<BatchEffect>,
) -> Result<(), SessionError> {
    if matches!(effect, Some(BatchEffect::SplitClose)) {
        let [close] = rows else {
            return Err(SessionError::Storage(
                "expected a single split closer".into(),
            ));
        };
        if close.event_type != "run_finished" {
            return Err(SessionError::Storage("invalid split closer".into()));
        }
        return silence(conn, id, close.seq);
    }
    // A compaction split copies a tail and ends its seed batch with the inherited
    // opener. Ordinary forks write the fork marker separately and do not qualify.
    let [fork, .., opener] = rows else {
        return Ok(());
    };
    if fork.event_type != "session_forked" || opener.event_type != "run_started" {
        return Ok(());
    }
    let SessionEvent::SessionForked {
        parent_session_id, ..
    } = serde_json::from_str(&fork.payload)?
    else {
        unreachable!()
    };
    let SessionEvent::RunStarted { run_id, .. } = serde_json::from_str(&opener.payload)? else {
        unreachable!()
    };
    if let Some(parent) = storage_id(&parent_session_id)? {
        if let Some(end) = terminal(&read_markers(conn, &parent)?) {
            if end.kind == OutcomeKind::Completed && end.run_id == run_id {
                return silence(conn, &parent, end.seq);
            }
        }
    }
    // A torn or unrecognizable lineage cannot prove a second completion.
    silence(conn, id, opener.seq)
}

struct Terminal<'a> {
    run_id: &'a str,
    kind: OutcomeKind,
    outcome: RunOutcome,
    start: i64,
    seq: i64,
}

fn terminal(markers: &MarkerSlice) -> Option<Terminal<'_>> {
    let (last, before) = markers.as_ref().ok()?.split_last()?;
    let SessionEvent::RunFinished {
        run_id, outcome, ..
    } = &last.event
    else {
        return None;
    };
    let kind = match outcome {
        RunOutcome::Completed => OutcomeKind::Completed,
        RunOutcome::Errored | RunOutcome::Abandoned => OutcomeKind::Failed,
        RunOutcome::Cancelled => return None,
    };
    let previous = before
        .iter()
        .rev()
        .find(|m| !matches!(m.event, SessionEvent::ResumeAttempted { .. }));
    let start = match previous {
        Some(SessionEventRecord {
            event: SessionEvent::RunStarted { run_id: open, .. },
            seq,
            ..
        }) if open == run_id => *seq,
        Some(SessionEventRecord {
            event: SessionEvent::RunStarted { .. },
            ..
        }) => return None,
        _ if *outcome == RunOutcome::Abandoned => last.seq,
        _ => return None,
    };
    Some(Terminal {
        run_id,
        kind,
        outcome: *outcome,
        start: i64::try_from(start).ok()?,
        seq: i64::try_from(last.seq).ok()?,
    })
}

fn storage_id(key: &str) -> Result<Option<String>, SessionError> {
    SessionId::from_key_string(key)
        .filter(|id| id.to_key_string() == key)
        .as_ref()
        .map(session_id_to_string)
        .transpose()
}

fn read_markers(conn: &Connection, id: &str) -> Result<MarkerSlice, SessionError> {
    let tags = MARKER_EVENT_TYPES.join("','");
    let mut stmt = conn
        .prepare_cached(&format!(
            "SELECT seq,created_at,payload_json FROM session_events
        WHERE session_id=?1 AND retired_at IS NULL AND event_type IN ('{tags}') ORDER BY seq"
        ))
        .map_err(recovery_sql_error)?;
    let rows = stmt
        .query_map([id], |row| {
            let seq: i64 = row.get(0)?;
            Ok(decode_row(
                seq.try_into()
                    .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, seq))?,
                row.get(1)?,
                &row.get::<_, String>(2)?,
            ))
        })
        .map_err(recovery_sql_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(recovery_sql_error)?;
    Ok(fold_strict(rows))
}

pub(super) fn unread(
    conn: &Connection,
    user: &str,
    markers: &HashMap<String, MarkerSlice>,
) -> Result<HashMap<String, SessionOutcome>, SessionError> {
    if user.trim().is_empty() {
        return Err(SessionError::Storage("missing receipt owner".into()));
    }
    let mut candidates = Vec::new();
    let mut keys = Vec::new();
    for (key, slice) in markers {
        if let Some(end) = terminal(slice) {
            if let Some(id) = storage_id(key)? {
                keys.push((id, end.start, end.seq, end.run_id, end.outcome));
                candidates.push((key, end));
            }
        }
    }
    let mut out = HashMap::new();
    if candidates.is_empty() {
        return Ok(out);
    }
    // The list already decoded every marker. One indexed join checks the live
    // boundary and all personal receipts without reloading any transcripts.
    let mut stmt = conn
        .prepare_cached(
            "SELECT k.key,a.generation FROM json_each(?1) k
         JOIN session_activity a ON a.session_id=json_extract(k.value,'$[0]')
         LEFT JOIN session_outcome_receipts r ON r.user_id=?2 AND r.session_id=a.session_id
            AND r.generation=a.generation AND r.seq=json_extract(k.value,'$[2]')
            AND r.run_id=json_extract(k.value,'$[3]')
         WHERE r.seq IS NULL AND a.quiet_through < json_extract(k.value,'$[1]')
            AND (json_extract(k.value,'$[2]'),json_extract(k.value,'$[3]'),json_extract(k.value,'$[4]')) = (
                SELECT seq, CASE WHEN json_valid(payload_json) THEN json_extract(payload_json,'$.run_id') END,
                       CASE WHEN json_valid(payload_json) THEN json_extract(payload_json,'$.outcome') END
                FROM session_events WHERE session_id=a.session_id AND retired_at IS NULL
                   AND event_type IN ('run_started','run_finished') ORDER BY seq DESC LIMIT 1)",
        )
        .map_err(recovery_sql_error)?;
    let mut rows = stmt
        .query(params![serde_json::to_string(&keys)?, user])
        .map_err(recovery_sql_error)?;
    while let Some(row) = rows.next().map_err(recovery_sql_error)? {
        let index = row.get::<_, u32>(0).map_err(recovery_sql_error)? as usize;
        let (key, end) = &candidates[index];
        out.insert(
            (*key).clone(),
            SessionOutcome {
                kind: end.kind,
                result: OutcomeRef {
                    generation: row.get(1).map_err(recovery_sql_error)?,
                    run_id: end.run_id.to_owned(),
                    seq: end.seq.to_string(),
                },
            },
        );
    }
    Ok(out)
}

pub(super) fn current(
    conn: &Connection,
    user: &str,
    key: &str,
) -> Result<Option<SessionOutcome>, SessionError> {
    let Some(id) = storage_id(key)? else {
        return Ok(None);
    };
    let markers = HashMap::from([(key.to_owned(), read_markers(conn, &id)?)]);
    Ok(unread(conn, user, &markers)?.remove(key))
}

pub(super) fn acknowledge(
    conn: &Connection,
    user: &str,
    key: &str,
    result: &OutcomeRef,
) -> Result<bool, SessionError> {
    let Some(live) = current(conn, user, key)? else {
        return Ok(false);
    };
    if &live.result != result {
        return Ok(false);
    }
    let Some(id) = storage_id(key)? else {
        return Ok(false);
    };
    conn.execute(
        "INSERT INTO session_outcome_receipts(user_id,session_id,generation,run_id,seq)
         VALUES(?1,?2,?3,?4,?5) ON CONFLICT(user_id,session_id) DO UPDATE SET
         generation=excluded.generation,run_id=excluded.run_id,seq=excluded.seq",
        params![user, id, result.generation, result.run_id, result.seq],
    )
    .map_err(recovery_sql_error)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::telecom::persisted_marker::PersistedTelecomMarker;
    use crate::session::events::RunOutcome;

    fn open(conn: Connection) -> SqliteEventStore {
        migrate_add_session_events(&conn).unwrap();
        SqliteEventStore::new(conn)
    }

    fn start(id: &str) -> SessionEvent {
        SessionEvent::RunStarted {
            run_id: id.into(),
            at: 1,
            project_root: None,
            workspace_evidence: None,
            envelope: None,
            telecom_provenance: PersistedTelecomMarker::Ordinary,
        }
    }
    fn finish(id: &str, outcome: RunOutcome) -> SessionEvent {
        SessionEvent::RunFinished {
            run_id: id.into(),
            outcome,
            at: 2,
        }
    }
    async fn turn(
        store: &SqliteEventStore,
        sid: &SessionId,
        seq: u64,
        id: &str,
        outcome: RunOutcome,
    ) {
        store.append(sid, seq, &start(id), 1).await.unwrap();
        store
            .append(sid, seq + 1, &finish(id, outcome), 2)
            .await
            .unwrap();
    }
    async fn markers(store: &SqliteEventStore) -> HashMap<String, MarkerSlice> {
        store
            .load_run_markers()
            .await
            .unwrap()
            .into_iter()
            .map(|(id, events)| (id.to_key_string(), events))
            .collect()
    }
    async fn unread(store: &SqliteEventStore, key: &str) -> Option<SessionOutcome> {
        let rows = store
            .unread_outcomes("alice", &markers(store).await)
            .await
            .unwrap();
        let history = store.unread_outcome("alice", key).await.unwrap();
        assert_eq!(rows.get(key), history.as_ref());
        history
    }

    #[tokio::test]
    async fn activity_receipt_matches_live_finish() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.sqlite");
        let store = open(Connection::open(&path).unwrap());
        let sid = SessionId::ephemeral("test");
        let key = sid.to_key_string();
        turn(&store, &sid, 1, "a", RunOutcome::Completed).await;
        let old = unread(&store, &key).await.unwrap();
        assert_eq!(old.kind, OutcomeKind::Completed);
        let stale = markers(&store).await;
        store.append(&sid, 3, &start("b"), 3).await.unwrap();
        assert_eq!(unread(&store, &key).await, None);
        assert!(store
            .unread_outcomes("alice", &stale)
            .await
            .unwrap()
            .is_empty());
        store
            .append(&sid, 4, &finish("b", RunOutcome::Errored), 4)
            .await
            .unwrap();
        drop(store);
        let store = open(Connection::open(&path).unwrap());
        let new = unread(&store, &key).await.unwrap();
        assert_eq!(new.kind, OutcomeKind::Failed);
        assert_eq!(new.result.seq, "4");
        assert!(!store
            .acknowledge_outcome("alice", &key, &old.result)
            .await
            .unwrap());
        assert_eq!(unread(&store, &key).await, Some(new.clone()));
        assert!(store
            .acknowledge_outcome("alice", &key, &new.result)
            .await
            .unwrap());
        assert!(!store
            .acknowledge_outcome("alice", &key, &new.result)
            .await
            .unwrap());
        drop(store);
        let store = open(Connection::open(&path).unwrap());
        assert_eq!(unread(&store, &key).await, None);
        assert_eq!(store.unread_outcome("bob", &key).await.unwrap(), Some(new));
    }

    #[tokio::test]
    async fn activity_upgrade_seeds_existing_finishes_once() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE session_events(session_id TEXT, seq INTEGER, turn_id TEXT, event_type TEXT, payload_json TEXT, created_at INTEGER, PRIMARY KEY(session_id,seq));").unwrap();
        let old = SessionId::ephemeral("old");
        let pending = SessionId::ephemeral("pending");
        for (sid, seq, event) in [
            (&old, 1, start("a")),
            (&old, 2, finish("a", RunOutcome::Completed)),
            (&pending, 1, start("b")),
        ] {
            conn.execute(
                "INSERT INTO session_events VALUES (?1,?2,NULL,?3,?4,1)",
                params![
                    session_id_to_string(sid).unwrap(),
                    seq,
                    event_type_tag(&event),
                    encode_row(&event).unwrap()
                ],
            )
            .unwrap();
        }
        let store = open(conn);
        assert_eq!(unread(&store, &old.to_key_string()).await, None);
        store
            .append(&pending, 2, &finish("b", RunOutcome::Completed), 2)
            .await
            .unwrap();
        migrate_add_session_events(&*store.conn.lock().await).unwrap();
        assert!(unread(&store, &pending.to_key_string()).await.is_some());
    }

    #[tokio::test]
    async fn activity_cancel_abandon_and_invalid_markers() {
        let store = open(Connection::open_in_memory().unwrap());
        let sid = SessionId::ephemeral("test");
        let key = sid.to_key_string();
        turn(&store, &sid, 1, "a", RunOutcome::Completed).await;
        turn(&store, &sid, 3, "cancel", RunOutcome::Cancelled).await;
        assert_eq!(unread(&store, &key).await, None);
        store
            .append(&sid, 5, &finish("orphan", RunOutcome::Completed), 5)
            .await
            .unwrap();
        assert_eq!(unread(&store, &key).await, None);
        store.append(&sid, 6, &start("x"), 6).await.unwrap();
        store
            .append(&sid, 7, &finish("y", RunOutcome::Errored), 7)
            .await
            .unwrap();
        assert_eq!(unread(&store, &key).await, None);
        let abandoned = SessionId::ephemeral("abandoned");
        let run = format!("abandoned-{}", uuid::Uuid::new_v4());
        store
            .append(&abandoned, 1, &finish(&run, RunOutcome::Abandoned), 1)
            .await
            .unwrap();
        store
            .insert_raw_row_for_test(&sid, 8, "run_finished", "{}")
            .await;
        let key2 = abandoned.to_key_string();
        assert_eq!(unread(&store, &key).await, None);
        let outcome = unread(&store, &key2).await.unwrap();
        assert_eq!(outcome.kind, OutcomeKind::Failed);
        let mut selected = markers(&store).await;
        selected.remove(&key2);
        assert!(store
            .unread_outcomes("alice", &selected)
            .await
            .unwrap()
            .is_empty());
        assert!(store
            .acknowledge_outcome("alice", &key2, &outcome.result)
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn activity_split_and_rewind() {
        let store = open(Connection::open_in_memory().unwrap());
        let parent = SessionId::ephemeral("parent");
        let child = SessionId::ephemeral("child");
        let key = parent.to_key_string();
        store.append(&parent, 1, &start("split"), 1).await.unwrap();
        let close = [(finish("split", RunOutcome::Completed), 2)];
        store
            .append_batch_with_effect(
                &parent,
                2,
                &close,
                Some(BatchEffect::SplitClose),
                Durability::Barrier,
            )
            .await
            .unwrap();
        assert_eq!(unread(&store, &key).await, None);
        store
            .append_batch(
                &child,
                1,
                &[
                    (
                        SessionEvent::SessionForked {
                            parent_session_id: key.clone(),
                            at: 2,
                        },
                        2,
                    ),
                    (start("split"), 2),
                ],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        store
            .append(&child, 3, &finish("split", RunOutcome::Completed), 3)
            .await
            .unwrap();
        assert_eq!(unread(&store, &key).await, None);
        let child_key = child.to_key_string();
        let result = unread(&store, &child_key).await.unwrap();
        assert_eq!(result.result.run_id, "split");
        assert!(!store
            .acknowledge_outcome("alice", &key, &result.result)
            .await
            .unwrap());
        turn(&store, &child, 4, "next", RunOutcome::Completed).await;
        store.retire_from(&child, 4).await.unwrap();
        assert_eq!(unread(&store, &child_key).await, None);
        assert!(!store
            .acknowledge_outcome("alice", &child_key, &result.result)
            .await
            .unwrap());
        store.retire_from(&child, 1).await.unwrap();
        turn(&store, &child, 6, "split", RunOutcome::Completed).await;
        let recreated = unread(&store, &child_key).await.unwrap();
        assert_ne!(result.result.generation, recreated.result.generation);
        let mut wrong = recreated.result.clone();
        wrong.generation = result.result.generation;
        assert!(!store
            .acknowledge_outcome("alice", &child_key, &wrong)
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn activity_compensation_reopens_parent() {
        let store = open(Connection::open_in_memory().unwrap());
        let parent = SessionId::ephemeral("parent");
        let key = parent.to_key_string();
        store.append(&parent, 1, &start("split"), 1).await.unwrap();
        store
            .append_batch_with_effect(
                &parent,
                2,
                &[(finish("split", RunOutcome::Completed), 2)],
                Some(BatchEffect::SplitClose),
                Durability::Barrier,
            )
            .await
            .unwrap();
        store.append(&parent, 3, &start("split"), 3).await.unwrap();
        assert_eq!(unread(&store, &key).await, None);
        store
            .append(&parent, 4, &finish("split", RunOutcome::Errored), 4)
            .await
            .unwrap();
        assert_eq!(
            unread(&store, &key).await.unwrap().kind,
            OutcomeKind::Failed
        );
    }

    #[tokio::test]
    async fn activity_rollback_and_duplicate_receipts() {
        let store = open(Connection::open_in_memory().unwrap());
        let sid = SessionId::ephemeral("test");
        let key = sid.to_key_string();
        turn(&store, &sid, 1, "a", RunOutcome::Completed).await;
        let outcome = unread(&store, &key).await.unwrap();
        store
            .conn
            .lock()
            .await
            .execute_batch(
                "CREATE TRIGGER refuse_receipt BEFORE INSERT ON session_outcome_receipts
             BEGIN SELECT RAISE(ABORT, 'disk error'); END;",
            )
            .unwrap();
        assert!(store
            .acknowledge_outcome("alice", &key, &outcome.result)
            .await
            .is_err());
        assert_eq!(unread(&store, &key).await, Some(outcome.clone()));
        store
            .conn
            .lock()
            .await
            .execute_batch("DROP TRIGGER refuse_receipt")
            .unwrap();
        let (a, b) = tokio::join!(
            store.acknowledge_outcome("alice", &key, &outcome.result),
            store.acknowledge_outcome("alice", &key, &outcome.result)
        );
        assert_ne!(a.unwrap(), b.unwrap());
        assert_eq!(unread(&store, &key).await, None);
    }

    #[tokio::test]
    async fn activity_reused_sequences_do_not_reuse_identity() {
        let store = open(Connection::open_in_memory().unwrap());
        let sid = SessionId::ephemeral("test");
        let key = sid.to_key_string();
        turn(&store, &sid, 1, "a", RunOutcome::Completed).await;
        let outcome = unread(&store, &key).await.unwrap();
        let stale = markers(&store).await;
        assert!(store
            .acknowledge_outcome("alice", &key, &outcome.result)
            .await
            .unwrap());
        store
            .insert_raw_row_for_test(&sid, 3, "assistant_message", "{}")
            .await;
        store
            .conn
            .lock()
            .await
            .execute("DELETE FROM session_events", [])
            .unwrap();
        turn(&store, &sid, 1, "a", RunOutcome::Errored).await;
        let current = unread(&store, &key).await.unwrap();
        assert_ne!(current.result.generation, outcome.result.generation);
        assert!(!store
            .acknowledge_outcome("alice", &key, &outcome.result)
            .await
            .unwrap());
        assert!(store
            .unread_outcomes("alice", &stale)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn activity_unrelated_fork_cannot_steal_completion() {
        let store = open(Connection::open_in_memory().unwrap());
        let parent = SessionId::ephemeral("parent");
        let child = SessionId::ephemeral("child");
        let key = parent.to_key_string();
        turn(&store, &parent, 1, "a", RunOutcome::Completed).await;
        store
            .append_batch(
                &child,
                1,
                &[
                    (
                        SessionEvent::SessionForked {
                            parent_session_id: key.clone(),
                            at: 2,
                        },
                        2,
                    ),
                    (start("b"), 2),
                ],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        store
            .append(&child, 3, &finish("b", RunOutcome::Completed), 3)
            .await
            .unwrap();
        assert!(unread(&store, &key).await.is_some());
        assert_eq!(unread(&store, &child.to_key_string()).await, None);
        turn(&store, &child, 4, "c", RunOutcome::Completed).await;
        assert!(unread(&store, &child.to_key_string()).await.is_some());
    }
}
