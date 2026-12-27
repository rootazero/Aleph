//! Offline, whole-file repair. A public projection cannot recreate a native event.
use super::{
    export::{mask_message, session_page, storage},
    inspect::{inspect, with_local_access, Inspection, RecoveryAccess},
    replica::{directory, locked, sync},
    Position, PublicFact, ScopeKey, Source,
};
use crate::{
    session::{
        events::SessionEvent,
        projection::project_row,
        reduction::reduce_run,
        store::{decode_row, event_type_tag, extract_turn_id, render_event_text, DecodedRow},
        SessionError,
    },
    tools::result_store::ToolResultStore,
    utils::sqlite_open::open_sqlite_readonly,
};
use rusqlite::{params, types::ValueRef, Connection, OpenFlags, TransactionBehavior};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub use super::policy::Readiness;

pub fn assess(report: &Inspection, authoritative: &[Position]) -> Readiness {
    let Some(first) = report.verified.first() else {
        return Readiness::default();
    };
    let mut tails = Vec::<Position>::new();
    for row in &report.verified {
        if row.scope != first.scope || row.version != 1 || row.at.commit == 0 {
            return Readiness::default();
        }
        if let Some(tail) = tails.iter_mut().find(|p| p.source == row.at.source) {
            if row.at.commit < tail.commit || row.at.visibility < tail.visibility {
                return Readiness::default();
            }
            *tail = row.at;
        } else {
            tails.push(row.at);
        }
    }
    let history_complete = report.gaps.is_empty()
        && report.orphans.is_empty()
        && report.diagnostics.is_empty()
        && tails.iter().any(|p| p.source == Source::Session)
        && report
            .verified
            .iter()
            .all(|r| !matches!(&r.payload, PublicFact::Boundary {event} if event == "skipped"));
    let authority_complete = history_complete
        && tails.len() == authoritative.len()
        && tails.iter().all(|tail| authoritative.contains(tail))
        && tails.as_slice() == report.read_back.as_slice();
    Readiness {
        history_complete,
        authority_complete,
        protocol_ready: authority_complete
            && report
                .verified
                .iter()
                .any(|row| matches!(row.payload, PublicFact::Message { .. })),
    }
}

pub fn restore_local(root: &Path, scope: &ScopeKey) -> Result<Readiness, SessionError> {
    with_local_access(root, |access| restore(root, scope, access))
}

pub fn restore(
    root: &Path,
    scope: &ScopeKey,
    access: &RecoveryAccess<'_>,
) -> Result<Readiness, SessionError> {
    let mut report = inspect(root, scope, access)?;
    let readable = assess(&report, &[]);
    if !readable.history_complete {
        return Ok(readable);
    }
    let original = root.with_file_name("sessions.db");
    let Ok(mut db) = Connection::open_with_flags(
        &original,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    ) else {
        return Ok(readable);
    };
    db.execute_batch("PRAGMA synchronous=FULL; PRAGMA fullfsync=ON;")
        .map_err(storage)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    if tx
        .table_exists(None, "session_restore_target")
        .map_err(storage)?
    {
        return Ok(readable);
    }
    // A closed or unattributed generation cannot be silently omitted by page().
    let Ok(heads) = heads(&tx) else {
        return Ok(readable);
    };
    let Some((_, _, head)) = heads.iter().find(|(_, s, _)| s == scope) else {
        return Ok(readable);
    };
    if !verified(root, &tx, &heads, access)? || !copy_permitted(&tx)? {
        return Ok(readable);
    }

    let staging = root.with_file_name("restored-sessions");
    let dir = directory(&staging, true)?;
    // No pointer exists and we own the sole writer reservation. Only named
    // copies left before commit can be discarded, never an active target.
    for entry in std::fs::read_dir(&staging).map_err(storage)? {
        let entry = entry.map_err(storage)?;
        let name = entry.file_name();
        let Some(suffix) = name.to_str().and_then(|n| n.strip_prefix(COPY_PREFIX)) else {
            continue;
        };
        if Uuid::parse_str(suffix).is_ok() && entry.file_type().map_err(storage)?.is_dir() {
            directory(&entry.path(), false)?;
            for file in [
                "sessions.db",
                "sessions.db-wal",
                "sessions.db-shm",
                "sessions.db-journal",
            ] {
                if let Err(e) = std::fs::remove_file(entry.path().join(file)) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Err(storage(e));
                    }
                }
            }
            std::fs::remove_dir(entry.path()).map_err(storage)?;
        }
    }
    let id = Uuid::new_v4();
    let candidate = staging.join(format!("{COPY_PREFIX}{id}"));
    let candidate_dir = directory(&candidate, true)?;
    let path = candidate.join("sessions.db");
    // Copy only authoritative rows. Old FTS segments can contain deleted terms
    // even after their visible content has been overwritten.
    let mut copy = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(storage)?;
    copy.execute_batch("PRAGMA synchronous=FULL; PRAGMA fullfsync=ON;")
        .map_err(storage)?;
    let mut source = url::Url::from_file_path(&original).map_err(|_| locked())?;
    source.set_query(Some("mode=ro"));
    copy.execute("ATTACH DATABASE ?1 AS original", [source.as_str()])
        .map_err(storage)?;
    let repair = copy.transaction().map_err(storage)?;
    rebuild_database(&tx, &repair)?;
    repair.commit().map_err(storage)?;
    drop(copy);
    sync(&candidate_dir)?;
    sync(&dir)?;
    let copy = open_sqlite_readonly(&path).map_err(storage)?;
    if heads != self::heads(&copy)?
        || !verified(root, &copy, &heads, access)?
        || !matches_source(&copy, &original)?
        || !copy_permitted(&copy)?
        || !copy
            .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .map_err(storage)?
            .eq("ok")
        || copy
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
                [],
                |r| r.get::<_, bool>(0),
            )
            .map_err(storage)?
    {
        return Ok(readable);
    }
    report.read_back = Some(*head);
    let ready = assess(&report, &[*head]);
    if !ready.authority_complete {
        return Ok(readable);
    }
    let meta = path.symlink_metadata().map_err(storage)?;
    tx.execute_batch("CREATE TABLE session_restore_target(singleton INTEGER PRIMARY KEY CHECK(singleton=1), generation TEXT NOT NULL, instance TEXT NOT NULL, dev INTEGER NOT NULL, ino INTEGER NOT NULL)").map_err(storage)?;
    tx.execute(
        "INSERT INTO session_restore_target VALUES(1,?1,?2,?3,?4)",
        params![
            id.to_string(),
            scope.instance.to_string(),
            meta.dev() as i64,
            meta.ino() as i64
        ],
    )
    .map_err(storage)?;
    fence(&tx)?;
    #[cfg(feature = "test-helpers")]
    if std::env::var("ALEPH_TEST_RESTORE_CUT").as_deref() == Ok("before_commit") {
        println!("RESTORE before_commit");
        loop {
            std::thread::park();
        }
    }
    tx.commit().map_err(storage)?;
    if selected_primary(root)? != path {
        return Err(locked());
    }
    Ok(ready)
}

const COPY_PREFIX: &str = ".session-rebuild-";
type Head = (u64, ScopeKey, Position);

fn heads(db: &Connection) -> Result<Vec<Head>, SessionError> {
    let heads = super::page(db, None, u32::MAX).map_err(storage)?;
    let count: i64 = db
        .query_row("SELECT count(*) FROM session_continuity_scopes", [], |r| {
            r.get(0)
        })
        .map_err(storage)?;
    let unbound: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_events e
         LEFT JOIN session_continuity_scopes c ON c.session_id=e.session_id
         WHERE c.cursor IS NULL OR e.seq <= 0 OR e.seq > COALESCE(
             (SELECT MAX(last_seq) FROM session_continuity_batches WHERE scope_cursor=c.cursor),0))",
        [], |r| r.get(0)).map_err(storage)?;
    if count != heads.len() as i64 || unbound {
        return Err(locked());
    }
    Ok(heads)
}

fn verified(
    root: &Path,
    db: &Connection,
    heads: &[Head],
    access: &RecoveryAccess<'_>,
) -> Result<bool, SessionError> {
    for (_, scope, head) in heads {
        let checked = inspect(root, scope, access)?;
        let start = Position {
            source: Source::Session,
            commit: 0,
            visibility: 0,
        };
        let Ok(mut rows) = session_page(db, scope, start, u32::MAX) else {
            return Ok(false);
        };
        if rows.last().map(|r| r.at) != Some(*head) {
            return Ok(false);
        }
        // Reconciliation republishes each original commit at the current
        // visibility after applying retirements, without changing commit IDs.
        for row in &mut rows {
            row.at.visibility = head.visibility;
        }
        if rows != checked.verified || !assess(&checked, &[*head]).history_complete {
            return Ok(false);
        }
        if !valid_rows(db, scope)? {
            return Ok(false);
        }
        for row in rows {
            // External artifacts, unresolved causal references and other
            // journals need independent native evidence before promotion.
            if !row.dependencies.is_empty()
                || !matches!(
                    row.payload,
                    PublicFact::Message { .. }
                        | PublicFact::Retired
                        | PublicFact::Turn { .. }
                        | PublicFact::Run { .. }
                )
            {
                return Ok(false);
            }
        }
    }
    valid_projections(db)
}

// A rewind commits retirement before deleting projected messages. Rebuilding
// the external-content FTS index in that interval would expose withdrawn text.
fn valid_projections(db: &Connection) -> Result<bool, SessionError> {
    let mut stmt = db
        .prepare(
            "SELECT m.role, m.content, e.seq, e.created_at, e.payload_json
         FROM messages m
         LEFT JOIN sessions s ON s.key=m.session_key
         LEFT JOIN session_continuity_scopes c ON c.session_row=s.id
         LEFT JOIN session_events e ON e.session_id=c.session_id
             AND e.seq=m.source_seq AND e.retired_at IS NULL
         WHERE m.source_seq IS NOT NULL",
        )
        .map_err(storage)?;
    let mut rows = stmt.query([]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        let Some(seq) = row.get::<_, Option<u64>>(2).map_err(storage)? else {
            return Ok(false);
        };
        let DecodedRow::Event(record) = decode_row(
            seq,
            row.get(3).map_err(storage)?,
            &row.get::<_, String>(4).map_err(storage)?,
        ) else {
            return Ok(false);
        };
        let Some(projected) = project_row(&record.event) else {
            return Ok(false);
        };
        if projected.role != row.get::<_, String>(0).map_err(storage)?
            || projected.text != row.get::<_, String>(1).map_err(storage)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

// Check precisely the application tables that will be copied, including
// retained payloads. SQLite's derived indexes are rebuilt, never imported.
fn copy_permitted(db: &Connection) -> Result<bool, SessionError> {
    // Unknown virtual tables require their own reconstruction contract.
    let unknown: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_list WHERE schema='main' AND
         ((type='virtual' AND name NOT IN ('messages_fts','session_events_fts')) OR
          (type='table' AND name IN ('messages_fts','session_events_fts'))))",
            [],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if unknown {
        return Ok(false);
    }
    for name in tables(db, false)? {
        let table = identifier(&name);
        let mut statement = db
            .prepare(&format!("SELECT * FROM main.{table}"))
            .map_err(storage)?;
        let columns = statement.column_count();
        let mut rows = statement.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            for column in 0..columns {
                let bytes = match row.get_ref(column).map_err(storage)? {
                    ValueRef::Text(text) | ValueRef::Blob(text) => text,
                    _ => continue,
                };
                let Ok(text) = std::str::from_utf8(bytes) else {
                    return Ok(false);
                };
                if mask_message(text) != text || ToolResultStore::protected_body(text) {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

fn valid_rows(db: &Connection, scope: &ScopeKey) -> Result<bool, SessionError> {
    let mut statement = db
        .prepare(
            "SELECT seq, created_at, payload_json, turn_id, event_type, retired_at IS NOT NULL
         FROM session_events WHERE session_id=?1 ORDER BY seq",
        )
        .map_err(storage)?;
    let mut rows = statement
        .query([serde_json::to_string(&scope.session)?])
        .map_err(storage)?;
    let mut active = Vec::new();
    let mut open_run = None;
    while let Some(row) = rows.next().map_err(storage)? {
        let raw: String = row.get(2).map_err(storage)?;
        let DecodedRow::Event(record) = decode_row(
            row.get(0).map_err(storage)?,
            row.get(1).map_err(storage)?,
            &raw,
        ) else {
            return Ok(false);
        };
        if extract_turn_id(&record.event).map(|id| id.to_string())
            != row.get::<_, Option<String>>(3).map_err(storage)?
            || event_type_tag(&record.event) != row.get::<_, String>(4).map_err(storage)?
        {
            return Ok(false);
        }
        // Retired rows are still copied. Only native shapes with verifiable
        // inputs can be retained, even though they are excluded from replay.
        match &record.event {
            SessionEvent::AssistantMessage { content, .. }
            | SessionEvent::UserMessage {
                content,
                synthetic: false,
                ..
            } => {
                if content.thinking.is_some()
                    || content.thinking_signature.is_some()
                    || !content.blocks.is_empty()
                    || mask_message(&content.text) != content.text
                {
                    return Ok(false);
                }
            }
            SessionEvent::SystemMessage { content, .. } => {
                if mask_message(content) != *content {
                    return Ok(false);
                }
            }
            // Wake ownership lives outside this database. An absent public
            // source_run_id cannot establish the native wake identity.
            SessionEvent::SeedProvenance {
                loop_wakeup: None,
                source_run_id: None,
                ..
            }
            | SessionEvent::TurnStarted { .. }
            | SessionEvent::RunStarted { .. }
            | SessionEvent::RunFinished { .. } => (),
            _ => return Ok(false),
        }
        if row.get::<_, bool>(5).map_err(storage)? {
            continue;
        }
        match &record.event {
            SessionEvent::RunStarted { run_id, .. } => open_run = Some(run_id.clone()),
            SessionEvent::RunFinished { run_id, .. } => {
                if open_run.take().is_some_and(|id| id != *run_id) {
                    return Ok(false);
                }
            }
            _ => (),
        }
        active.push(record);
    }
    Ok(reduce_run(&active).is_ok_and(|run| run.contradictions.is_empty()))
}

fn rebuild_search(db: &Connection) -> Result<(), SessionError> {
    let mut statement = db.prepare("SELECT seq,created_at,payload_json,session_id,event_type FROM session_events WHERE retired_at IS NULL").map_err(storage)?;
    let mut rows = statement.query([]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        let seq: u64 = row.get(0).map_err(storage)?;
        let time: i64 = row.get(1).map_err(storage)?;
        let DecodedRow::Event(record) =
            decode_row(seq, time, &row.get::<_, String>(2).map_err(storage)?)
        else {
            return Err(locked());
        };
        if let Some(text) = render_event_text(&record.event) {
            db.execute(
                "INSERT INTO session_events_fts (body,session_id,seq,event_type,created_at)
                 VALUES(?1,?2,?3,?4,?5)",
                params![
                    text,
                    row.get::<_, String>(3).map_err(storage)?,
                    seq,
                    row.get::<_, String>(4).map_err(storage)?,
                    time
                ],
            )
            .map_err(storage)?;
        }
    }
    Ok(())
}

fn identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn tables(db: &Connection, include_shadows: bool) -> Result<Vec<String>, SessionError> {
    let mut statement = db
        .prepare(
            "SELECT name FROM pragma_table_list WHERE schema='main'
         AND (type='table' OR (?1 AND type='shadow')) AND name NOT GLOB 'sqlite_*'",
        )
        .map_err(storage)?;
    let names = statement
        .query_map([include_shadows], |r| r.get::<_, String>(0))
        .map_err(storage)?;
    names.map(|name| name.map_err(storage)).collect()
}

fn rebuild_database(source: &Connection, dest: &Connection) -> Result<(), SessionError> {
    // Table enumeration has no dependency order. Create the entire schema
    // first and validate foreign keys once all parent rows are present.
    dest.execute_batch("PRAGMA defer_foreign_keys=ON;")
        .map_err(storage)?;
    let names = tables(source, false)?;
    for name in &names {
        let create: String = source
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1",
                [name],
                |r| r.get(0),
            )
            .map_err(storage)?;
        dest.execute(&create, []).map_err(storage)?;
    }
    for name in names {
        // Preserve implicit rowids as well as declared primary keys. Generated
        // columns are recomputed by SQLite, just as on an ordinary insertion.
        let mut stmt = source
            .prepare("SELECT name FROM pragma_table_xinfo(?1) WHERE hidden=0 ORDER BY cid")
            .map_err(storage)?;
        let mut columns = stmt
            .query_map([&name], |row| row.get::<_, String>(0))
            .map_err(storage)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage)?;
        let without_rowid: bool = source
            .query_row(
                "SELECT wr FROM pragma_table_list WHERE schema='main' AND name=?1",
                [&name],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if !without_rowid {
            let alias = ["rowid", "_rowid_", "oid"]
                .into_iter()
                .find(|alias| !columns.iter().any(|name| name.eq_ignore_ascii_case(alias)))
                .ok_or_else(locked)?;
            columns.push(alias.to_owned());
        }
        let list = columns
            .iter()
            .map(|s| identifier(s))
            .collect::<Vec<_>>()
            .join(",");
        let table = identifier(&name);
        dest.execute(
            &format!("INSERT INTO main.{table} ({list}) SELECT {list} FROM original.{table}"),
            [],
        )
        .map_err(storage)?;
    }
    if source
        .table_exists(None, "sqlite_sequence")
        .map_err(storage)?
    {
        dest.execute_batch(
            "DELETE FROM main.sqlite_sequence;
             INSERT INTO main.sqlite_sequence SELECT * FROM original.sqlite_sequence;",
        )
        .map_err(storage)?;
    }
    for pragma in ["user_version", "application_id"] {
        let value: i64 = source
            .pragma_query_value(None, pragma, |r| r.get(0))
            .map_err(storage)?;
        dest.pragma_update(None, pragma, value).map_err(storage)?;
    }
    crate::session::store::migrate_add_session_events_fts(dest).map_err(storage)?;
    rebuild_search(dest)?;
    dest.execute_batch(
        "CREATE VIRTUAL TABLE messages_fts USING fts5(content, content=messages, content_rowid=id);
         INSERT INTO messages_fts(messages_fts) VALUES('rebuild');",
    )
    .map_err(storage)?;
    // Install triggers only after loading the rows so no business side effect
    // can be replayed. SQLite creates implicit indexes with their tables.
    let mut statement = source
        .prepare(
            "SELECT sql FROM sqlite_schema WHERE type IN ('index','view','trigger')
         AND sql IS NOT NULL ORDER BY CASE type WHEN 'index' THEN 1 WHEN 'view' THEN 2 ELSE 3 END",
        )
        .map_err(storage)?;
    let definitions = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(storage)?;
    for ddl in definitions {
        dest.execute(&ddl.map_err(storage)?, []).map_err(storage)?;
    }
    Ok(())
}

fn matches_source(copy: &Connection, original: &Path) -> Result<bool, SessionError> {
    copy.execute(
        "ATTACH DATABASE ?1 AS original",
        [original.to_str().ok_or_else(locked)?],
    )
    .map_err(storage)?;
    for name in tables(copy, false)? {
        let table = identifier(&name);
        let sql = format!("SELECT (SELECT count(*) FROM main.{table})=(SELECT count(*) FROM original.{table}) AND NOT EXISTS(SELECT * FROM main.{table} EXCEPT SELECT * FROM original.{table}) AND NOT EXISTS(SELECT * FROM original.{table} EXCEPT SELECT * FROM main.{table})");
        if !copy
            .query_row(&sql, [], |r| r.get::<_, bool>(0))
            .map_err(storage)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

// The switch and write barrier share the same durable SQLite commit. Existing
// prepared statements are invalidated by the schema change. Include FTS shadow
// tables and the pointer itself, so a late writer cannot roll back the choice.
fn fence(db: &Connection) -> Result<(), SessionError> {
    for (i, name) in tables(db, true)?.into_iter().enumerate() {
        let table = identifier(&name);
        for op in ["INSERT", "UPDATE", "DELETE"] {
            db.execute_batch(&format!("CREATE TRIGGER restore_fence_{i}_{op} BEFORE {op} ON {table} BEGIN SELECT RAISE(ABORT,'retired primary'); END;")).map_err(storage)?;
        }
    }
    Ok(())
}

/// Resolve the physical database only. A new file must still obtain fresh
/// local authorization. Missing or replaced targets never fall back silently.
pub fn selected_primary(root: &Path) -> Result<PathBuf, SessionError> {
    open_selected_primary(root).map(|(path, _)| path)
}

pub(super) fn open_selected_primary(root: &Path) -> Result<(PathBuf, Connection), SessionError> {
    let original = root.with_file_name("sessions.db");
    let old = open_sqlite_readonly(&original).map_err(storage)?;
    if !old
        .table_exists(None, "session_restore_target")
        .map_err(storage)?
    {
        return Ok((original, old));
    }
    let (id, instance, dev, ino): (String, String, i64, i64) = old
        .query_row(
            "SELECT generation,t.instance,dev,ino FROM session_restore_target t
         JOIN session_continuity_instance i ON i.instance=t.instance WHERE t.singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(storage)?;
    let id = Uuid::parse_str(&id).map_err(storage)?;
    let dir = root
        .with_file_name("restored-sessions")
        .join(format!("{COPY_PREFIX}{id}"));
    directory(&dir, false)?;
    let path = dir.join("sessions.db");
    let meta = path.symlink_metadata().map_err(storage)?;
    if !meta.is_file() || meta.nlink() != 1 || (meta.dev() as i64, meta.ino() as i64) != (dev, ino)
    {
        return Err(locked());
    }
    let current = open_sqlite_readonly(&path).map_err(storage)?;
    if current
        .query_row(
            "SELECT instance FROM session_continuity_instance WHERE singleton=1",
            [],
            |r| r.get::<_, String>(0),
        )
        .map_err(storage)?
        != instance
    {
        return Err(locked());
    }
    Ok((path, current))
}
