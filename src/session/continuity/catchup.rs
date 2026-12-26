//! Incremental, owner-only recovery publication. Source commits remain the
//! durable queue. Notifications merely shorten the delay before another scan.
use super::{
    export::{invalid, storage},
    replica::{self, Generation, Manifest, Protection},
    revocation::{self, Local},
    FileRecoverySource, Position, RecoverySource, ScopeKey, Source,
};
use crate::{
    gateway::{security::store::OWNER_USER_ID, session_projector::MessageProjector},
    session::{store::SqliteEventStore, SessionError, SessionEventStore, SessionId},
    utils::sqlite_open::{open_sqlite_readonly, open_sqlite_safe},
};
use rusqlite::{Connection, OptionalExtension};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use tokio::sync::Notify;

const PAGE: u32 = 256;
const MAX_BATCH_BYTES: usize = 1024 * 1024;
const DELAY: Duration = Duration::from_millis(250);
type Result<T> = std::result::Result<T, SessionError>;

#[derive(Default, Debug)]
pub struct BackfillReport {
    pub writes: usize,
    pub failed: usize,
}

pub(super) fn corrupt(path: &Path) -> bool {
    match open_sqlite_readonly(path).and_then(|db| {
        db.query_row("SELECT count(*) FROM sqlite_schema", [], |r| {
            r.get::<_, u64>(0)
        })
    }) {
        Ok(_) => false,
        Err(e) => matches!(
            e.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
        ),
    }
}

/// Resolve before opening any writer. Rescue never constructs a scheduler or
/// a replacement database. Content is available via the authorized reader.
pub fn startup_primary(original: &Path) -> Result<PathBuf> {
    let root = original.with_file_name("recovery");
    if !original.try_exists().map_err(storage)? {
        if original
            .with_file_name("recovery-authority")
            .try_exists()
            .map_err(storage)?
        {
            return Err(invalid());
        }
        return Ok(original.to_owned());
    }
    if corrupt(original) {
        use super::inspect::{query_local, Action, Filter};
        let verified = query_local(&root, Action::Inspect, Filter::default())
            .ok()
            .and_then(|out| {
                Some(
                    out["results"]
                        .as_array()?
                        .iter()
                        .filter(|row| {
                            row["verified_end"]
                                .as_array()
                                .is_some_and(|v| !v.is_empty())
                        })
                        .count(),
                )
            })
            .unwrap_or_default();
        let detail = if verified > 0 {
            format!(", verified sessions={verified}")
        } else {
            String::new()
        };
        return Err(storage(format!(
            "sessions.db damaged, read-only recovery{detail}. Use aleph-server recovery inspect"
        )));
    }
    let mut path = super::restore::selected_primary(&root)?;
    if path == original && root.try_exists().map_err(storage)? {
        let db = open_sqlite_readonly(original).map_err(storage)?;
        let empty = !db
            .table_exists(None, "session_events_fts")
            .map_err(storage)?
            || !db
                .query_row("SELECT EXISTS(SELECT 1 FROM session_events_fts)", [], |r| {
                    r.get::<_, bool>(0)
                })
                .map_err(storage)?;
        if empty && db.table_exists(None,"session_events").map_err(storage)? && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_events WHERE retired_at IS NULL AND event_type='user_message')",[],|r|r.get::<_,bool>(0)).map_err(storage)? {
            if let Ok((_,scopes))=Local::offline(&root) {
                if let Some((scope,_))=scopes.first() {
                    // T09 freezes and compares every scope before it can move
                    // the pointer. Readability alone never selects a copy.
                    if let Err(error)=super::restore::restore_local(&root,scope) {
                        tracing::warn!(%error,"recovery search rebuild deferred");
                    }
                    path=super::restore::selected_primary(&root)?;
                }
            }
        }
    }
    if path != original {
        revocation::rebind_selected(&root)?;
    }
    Ok(path)
}

pub(crate) fn install_writer(conn: &Connection) -> rusqlite::Result<()> {
    conn.create_scalar_function(
        "aleph_recovery_writer",
        0,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
        |_| Ok(1_i64),
    )
}

fn protect_writes(conn: &Connection) -> Result<()> {
    // Old executables cannot resolve this connection-local function. Guard
    // mutations even after publication is switched off.
    for table in [
        "session_events",
        "session_retire_generations",
        "session_continuity_scopes",
        "session_continuity_batches",
        "sessions",
    ] {
        if table == "sessions" && !conn.table_exists(None, table).map_err(storage)? {
            continue;
        }
        for op in ["INSERT", "UPDATE", "DELETE"] {
            conn.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS recovery_v1_{table}_{op} BEFORE {op} ON {table} WHEN aleph_recovery_writer()<>1 BEGIN SELECT RAISE(ABORT,'unsupported recovery writer'); END")).map_err(storage)?;
        }
    }
    Ok(())
}

fn owner(scope: &ScopeKey) -> bool {
    scope.owner == OWNER_USER_ID && scope.workspace == format!("personal:{OWNER_USER_ID}")
}

pub async fn catch_up(
    source: &dyn RecoverySource,
    root: &Path,
    scope: &ScopeKey,
) -> Result<Manifest> {
    let local = Local::open(root, false)?;
    let db = open_sqlite_readonly(&super::restore::selected_primary(root)?).map_err(storage)?;
    let protection = Protection::Encrypted(&local.key);
    let mut state = Generation::reader(root, scope, protection)?.manifest(scope)?;
    follow(
        source,
        Source::Session,
        root,
        scope,
        &db,
        protection,
        &mut state,
    )
    .await?;
    state.ok_or_else(invalid)
}

async fn follow(
    source: &dyn RecoverySource,
    kind: Source,
    root: &Path,
    scope: &ScopeKey,
    db: &Connection,
    protection: Protection<'_>,
    state: &mut Option<Manifest>,
) -> Result<()> {
    let (mut head, closed) = revocation::head(db, scope)?;
    if closed || !owner(scope) {
        return Err(invalid());
    }
    let mut after = state
        .iter()
        .flat_map(|m| &m.covered)
        .find(|p| p.source == kind)
        .copied()
        .unwrap_or(Position {
            source: kind,
            commit: 0,
            visibility: if kind == Source::Session {
                0
            } else {
                head.visibility
            },
        });
    if kind != Source::Session && after.visibility != head.visibility {
        return Err(invalid());
    }
    if kind == Source::Session && after.commit != 0 {
        // Published prefixes use the current visibility. The native cursor
        // must retain the original visibility of this exact source batch.
        if after.visibility != head.visibility || after.commit > head.commit {
            return Err(invalid());
        }
        let cursor = super::export::verify_scope(db, scope)?;
        after.visibility = db.query_row(
            "SELECT visibility FROM session_continuity_batches WHERE scope_cursor=?1 AND commit_id=?2",
            rusqlite::params![cursor,after.commit], |row| row.get(0),
        ).map_err(storage)?;
    }
    loop {
        let mut page = source.read_page(scope, after, PAGE).await?;
        if page.is_empty() {
            if kind == Source::Session && after != head {
                return Err(invalid());
            }
            break;
        }
        let mut bytes = 0;
        let mut end = 0;
        for record in &page {
            if record.at.source != kind
                || record.at.commit <= after.commit
                || &record.scope != scope
            {
                return Err(invalid());
            }
            if end > 0 && bytes >= MAX_BATCH_BYTES && record.at != page[end - 1].at {
                break;
            }
            bytes += serde_json::to_vec(record)?.len();
            end += 1;
        }
        page.truncate(end);
        let next = page.last().ok_or_else(invalid)?.at;
        if kind == Source::Session {
            let cuts = page.chunk_by(|a, b| a.at == b.at).count() as u32;
            let tx = db.unchecked_transaction().map_err(storage)?;
            let (current, closed) = revocation::head(&tx, scope)?;
            if closed
                || current.visibility != head.visibility
                || current.commit < head.commit
                || super::export::session_page(&tx, scope, after, cuts)? != page
            {
                return Err(invalid());
            }
            // An append can advance the cut without invalidating this prefix.
            head = current;
            for record in &mut page {
                record.at.visibility = head.visibility;
            }
        }
        *state = Some(replica::append(
            root,
            state.as_ref(),
            &page,
            protection,
            &|_| Ok(()),
        )?);
        after = next;
        if kind == Source::Session && after == head {
            break;
        }
    }
    Ok(())
}

async fn publish_scope(
    store: &SqliteEventStore,
    root: &Path,
    scope: &ScopeKey,
    db: &Connection,
) -> Result<bool> {
    let (head, closed) = revocation::head(db, scope)?;
    if closed {
        return Err(invalid());
    }
    let incarnation = scope.incarnation.to_string();
    let mut errors = std::collections::HashSet::new();
    {
        let mut query = db
            .prepare("SELECT source FROM session_continuity_errors WHERE incarnation=?1")
            .map_err(storage)?;
        for source in query
            .query_map([&incarnation], |r| r.get::<_, String>(0))
            .map_err(storage)?
        {
            errors.insert(source.map_err(storage)?);
        }
    }
    let mut current = Source::Session;
    let mut completed = Vec::new();
    let result = async {
        let local = Local::open(root, false)?;
        let protection = Protection::Encrypted(&local.key);
        let mut state = Generation::reader(root, scope, protection)?.manifest(scope)?;
        let before = state.clone();
        follow(
            store,
            Source::Session,
            root,
            scope,
            db,
            protection,
            &mut state,
        )
        .await?;
        completed.push(current);
        let data = root.parent().ok_or_else(invalid)?;
        for (kind, dir) in [
            (Source::Queue, "busy_queue"),
            (Source::Child, "background_subagents"),
            (Source::Process, "background_processes"),
        ] {
            current = kind;
            let source = FileRecoverySource::new(data.join(dir), kind)?;
            follow(&source, kind, root, scope, db, protection, &mut state).await?;
            completed.push(kind);
        }
        current = Source::Task;
        let path = data.join("coord.db");
        if path.try_exists().map_err(storage)? {
            let conn = open_sqlite_readonly(&path).map_err(storage)?;
            if conn
                .table_exists(None, "coord_recovery_batches")
                .map_err(storage)?
            {
                let tasks = crate::tasks::coordination::store::SqliteCoordTaskStore::new(conn);
                follow(
                    &tasks,
                    Source::Task,
                    root,
                    scope,
                    db,
                    protection,
                    &mut state,
                )
                .await?;
            }
        }
        completed.push(current);
        Ok(before != state)
    }
    .await;
    // Keep the last good manifest readable. An error belongs only to the
    // source that failed, and only a successful retry of that source clears it.
    for kind in completed {
        let source = serde_json::to_string(&kind)?;
        if errors.contains(&source) {
            db.execute("DELETE FROM session_continuity_errors WHERE incarnation=?1 AND source=?2 AND visibility<=?3",rusqlite::params![incarnation,source,head.visibility]).map_err(storage)?;
        }
    }
    if let Err(error) = &result {
        let code = if replica::is_limit(error) {
            replica::LIMIT_EXCEEDED
        } else {
            "replica_publication_failed"
        };
        db.execute("INSERT INTO session_continuity_errors VALUES (?1,?2,?3,?4)
           ON CONFLICT(incarnation,source) DO UPDATE SET error_code=excluded.error_code,visibility=excluded.visibility
           WHERE excluded.visibility>visibility OR (excluded.visibility=visibility AND excluded.error_code<>error_code)",
           rusqlite::params![incarnation,serde_json::to_string(&current)?,head.visibility,code]).map_err(storage)?;
    }
    result
}

// Bound memory even when the most recently used file session has an old cursor.
fn file_priority_scopes(db: &Connection) -> Result<Vec<(u64, ScopeKey, Position)>> {
    let mut ranked = std::collections::BTreeMap::new();
    let mut recent = None;
    let mut after = None;
    let mut evidence = db
        .prepare(
            "SELECT
        (SELECT event_type FROM session_events WHERE session_id=?1 AND retired_at IS NULL
        AND event_type IN ('run_started','run_finished','user_message') ORDER BY seq DESC LIMIT 1),
        (SELECT COUNT(*) FROM session_events WHERE session_id=?1 AND retired_at IS NULL
        AND event_type IN ('user_message','assistant_message'))",
        )
        .map_err(storage)?;
    loop {
        let items = super::page(db, after, PAGE).map_err(storage)?;
        if items.is_empty() {
            break;
        }
        for item in items {
            let (cursor, scope, at) = &item;
            after = Some(*cursor);
            if !owner(scope) {
                continue;
            }
            let Some((_, attr, metadata)) = revocation::file_session(db, &scope.session) else {
                continue;
            };
            if attr.owner_user_id != scope.owner || attr.scope.render() != scope.workspace {
                continue;
            }
            let (last, messages): (Option<String>, i64) = evidence
                .query_row([serde_json::to_string(&scope.session)?], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(storage)?;
            let active = matches!(last.as_deref(), Some("run_started" | "user_message"));
            let activity = (metadata.last_active_at, at.commit);
            if recent.as_ref().is_none_or(|(key, _)| *key < activity) {
                recent = Some((activity, item.clone()));
            }
            ranked.insert((active, messages > metadata.message_count, activity), item);
            if ranked.len() > PAGE as usize {
                ranked.pop_first();
            }
        }
    }
    let Some((_, latest)) = recent else {
        return Ok(vec![]);
    };
    let first = latest.0;
    Ok(std::iter::once(latest)
        .chain(ranked.into_values().rev().filter(|r| r.0 != first))
        .take(PAGE as usize)
        .collect())
}

fn priority_scopes(db: &Connection) -> Result<Vec<(u64, ScopeKey, Position)>> {
    let mut priority = Vec::new();
    if !db.table_exists(None, "sessions").map_err(storage)? {
        return file_priority_scopes(db);
    }
    let query = "SELECT c.cursor FROM session_continuity_scopes c JOIN sessions s ON s.id=c.session_row
            WHERE c.owner=?1 ORDER BY s.last_active_at=(SELECT max(last_active_at) FROM sessions WHERE owner_user_id=?1) DESC,
            (SELECT event_type FROM session_events e WHERE e.session_id=c.session_id AND e.retired_at IS NULL
             AND e.event_type IN ('run_started','run_finished','user_message') ORDER BY seq DESC LIMIT 1) IN ('run_started','user_message') DESC,
            EXISTS (SELECT 1 FROM session_events e WHERE e.session_id=c.session_id AND e.retired_at IS NULL
             AND e.event_type IN ('user_message','assistant_message') AND NOT EXISTS (
               SELECT 1 FROM messages m WHERE m.session_key=s.key AND m.source_seq=e.seq)) DESC,
            s.last_active_at DESC,c.cursor LIMIT 256";
    {
        let mut stmt = db.prepare(query).map_err(storage)?;
        for cursor in stmt
            .query_map([OWNER_USER_ID], |row| row.get::<_, u64>(0))
            .map_err(storage)?
        {
            let cursor = cursor.map_err(storage)?;
            if let Some(item) = super::page(db, cursor.checked_sub(1), 1)
                .map_err(storage)?
                .into_iter()
                .next()
                .filter(|p| p.0 == cursor)
            {
                priority.push(item);
            }
        }
    }
    Ok(priority)
}

async fn publish_one(
    store: &SqliteEventStore,
    root: &Path,
    db: &mut Connection,
    scope: &ScopeKey,
    report: &mut BackfillReport,
) {
    let result = async {
        revocation::prepare(db, root, scope)?;
        publish_scope(store, root, scope, db).await
    }
    .await;
    match result {
        Ok(true) => report.writes += 1,
        Ok(false) => (),
        Err(error) => {
            tracing::warn!(%error, "recovery publication deferred");
            report.failed += 1;
        }
    }
}

pub async fn backfill(
    store: &SqliteEventStore,
    root: &Path,
    enabled: bool,
    projector: Option<&MessageProjector>,
) -> Result<BackfillReport> {
    let path = super::restore::selected_primary(root)?;
    let mut db = open_sqlite_safe(&path).map_err(storage)?;
    db.execute_batch("PRAGMA synchronous=FULL; PRAGMA fullfsync=ON")
        .map_err(storage)?;
    let mut report = BackfillReport::default();
    if enabled {
        let tx = db.transaction().map_err(storage)?;
        protect_writes(&tx)?;
        tx.commit().map_err(storage)?;
    }
    for scope in revocation::pending(root)? {
        if let Err(error) = revocation::reconcile(&mut db, &scope) {
            tracing::warn!(%error,"recovery cleanup remains pending");
            report.failed += 1;
        }
    }
    if !db.table_exists(None,"sessions").map_err(storage)? && db.query_row("SELECT EXISTS(SELECT 1 FROM session_continuity_scopes WHERE session_id IS NOT NULL AND session_row IS NULL)",[],|r|r.get::<_,bool>(0)).map_err(storage)? {
        tracing::warn!("recovery unavailable for sessions without verified file metadata");
    }
    let mut priority = priority_scopes(&db).unwrap_or_else(|error| {
        tracing::warn!(%error, "recovery priority unavailable, scanning by cursor");
        Vec::new()
    });
    let mut after = None;
    let skip: std::collections::HashSet<_> = priority.iter().map(|p| p.0).collect();
    let mut first = true;
    loop {
        let page = if first {
            std::mem::take(&mut priority)
        } else {
            store.continuity_page(after, PAGE).await?
        };
        if !first && page.is_empty() {
            break;
        }
        for (cursor, scope, _) in page {
            if !first {
                after = Some(cursor);
                if skip.contains(&cursor) {
                    continue;
                }
            }
            if !owner(&scope) {
                continue;
            }
            if let Some(projector) = projector {
                if projector.request_repair(&scope.session).await.errored {
                    report.failed += 1;
                }
            }
            if !enabled {
                continue;
            }
            publish_one(store, root, &mut db, &scope, &mut report).await;
        }
        first = false;
        tokio::task::yield_now().await;
    }
    Ok(report)
}

#[derive(Default)]
struct Pending {
    ids: std::collections::HashSet<SessionId>,
    all: bool,
    stop: bool,
}

#[derive(Clone, Default)]
pub(crate) struct Wake {
    pending: Arc<std::sync::Mutex<Pending>>,
    dirty: Arc<Notify>,
    flush: Arc<Notify>,
}

impl Wake {
    pub(crate) fn request(&self, id: &SessionId, urgent: bool) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.ids.len() >= PAGE as usize {
            pending.all = true;
        } else {
            pending.ids.insert(id.clone());
        }
        if urgent || pending.all {
            self.flush.notify_one();
        }
        self.dirty.notify_one();
    }
}

pub(crate) fn notify(id: &SessionId) {
    if let Some(store) = crate::session::store::global_session_event_store() {
        if let Some(wake) = store.recovery_store().and_then(|db| db.recovery_wake.get()) {
            wake.request(id, false);
        }
    }
}

pub struct Publisher {
    wake: Wake,
    handle: tokio::task::JoinHandle<()>,
}
impl Publisher {
    pub fn start(
        store: Arc<dyn SessionEventStore>,
        root: PathBuf,
        enabled: bool,
        projector: Option<Arc<MessageProjector>>,
    ) -> Option<Self> {
        let wake = Wake::default();
        store
            .recovery_store()?
            .recovery_wake
            .set(wake.clone())
            .ok()?;
        let worker = wake.clone();
        let handle = tokio::spawn(async move {
            let mut boot = true;
            loop {
                if !boot {
                    worker.dirty.notified().await;
                    tokio::select! { _=tokio::time::sleep(DELAY)=>(), _=worker.flush.notified()=>() }
                }
                let batch =
                    std::mem::take(&mut *worker.pending.lock().unwrap_or_else(|e| e.into_inner()));
                let stop = batch.stop;
                let store = store.clone();
                let root = root.clone();
                let projector = projector.clone();
                let runtime = tokio::runtime::Handle::current();
                let result = tokio::task::spawn_blocking(move || {
                    runtime.block_on(async move {
                        let db = store.recovery_store().ok_or_else(invalid)?;
                        if boot || batch.all || stop {
                            backfill(
                                db,
                                &root,
                                enabled,
                                if boot { projector.as_deref() } else { None },
                            )
                            .await
                        } else {
                            refresh(db, &root, enabled, batch.ids).await
                        }
                    })
                })
                .await;
                match result {
                    Ok(Ok(report)) if report.failed == 0 => {
                        tracing::debug!(writes = report.writes, "recovery caught up")
                    }
                    Ok(Ok(report)) => {
                        tracing::warn!(failed = report.failed, "recovery coverage incomplete")
                    }
                    Ok(Err(error)) => tracing::warn!(%error,"recovery scan deferred"),
                    Err(error) => tracing::warn!(%error,"recovery worker interrupted"),
                }
                if stop {
                    // Commits can arrive while the shutdown sweep is in flight.
                    let mut pending = worker.pending.lock().unwrap_or_else(|e| e.into_inner());
                    if pending.ids.is_empty() && !pending.all {
                        break;
                    }
                    pending.stop = true;
                    worker.flush.notify_one();
                }
                boot = false;
            }
        });
        Some(Self { wake, handle })
    }
    pub async fn shutdown(self) {
        self.wake
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop = true;
        self.wake.flush.notify_one();
        self.wake.dirty.notify_one();
        if let Err(error) = self.handle.await {
            tracing::warn!(%error,"recovery shutdown flush failed");
        }
    }
}

async fn refresh(
    store: &SqliteEventStore,
    root: &Path,
    enabled: bool,
    ids: std::collections::HashSet<SessionId>,
) -> Result<BackfillReport> {
    let mut db = open_sqlite_safe(&super::restore::selected_primary(root)?).map_err(storage)?;
    db.execute_batch("PRAGMA synchronous=FULL; PRAGMA fullfsync=ON")
        .map_err(storage)?;
    let mut report = BackfillReport::default();
    for scope in revocation::pending(root)? {
        if ids.contains(&scope.session) && revocation::reconcile(&mut db, &scope).is_err() {
            report.failed += 1;
        }
    }
    if enabled {
        for id in ids {
            let cursor: Option<u64> = db
                .query_row(
                    "SELECT cursor FROM session_continuity_scopes WHERE session_id=?1",
                    [serde_json::to_string(&id)?],
                    |r| r.get(0),
                )
                .optional()
                .map_err(storage)?;
            let Some(cursor) = cursor else { continue };
            let Some((current, scope, _)) = super::page(&db, cursor.checked_sub(1), 1)
                .map_err(storage)?
                .pop()
            else {
                continue;
            };
            if cursor != current || scope.session != id || !owner(&scope) {
                continue;
            }
            publish_one(store, root, &mut db, &scope, &mut report).await;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::session_store::{
        file_backend::{FileSessionStore, FileSessionStoreConfig},
        SessionStore,
    };
    use crate::session::{
        events::{Durability, RunOutcome, SessionEvent},
        store::migrate_add_session_events,
    };

    #[tokio::test]
    async fn file_priority_keeps_an_older_interruption_in_the_first_256_scopes() {
        use crate::scope::{with_scope, ScopeAttribution};
        let home = tempfile::tempdir().unwrap();
        use std::os::unix::fs::PermissionsExt;
        let home = home.path().canonicalize().unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        let files = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: home.join("sessions"),
            ..Default::default()
        })
        .unwrap();
        let path = home.join("sessions.db");
        let db = open_sqlite_safe(&path).unwrap();
        migrate_add_session_events(&db).unwrap();
        let store = SqliteEventStore::new(db);
        for index in 0..=256 {
            let id = SessionId::main(format!("priority-{index}"));
            with_scope(
                Some(ScopeAttribution::personal(OWNER_USER_ID)),
                files.get_or_create(&id),
            )
            .await
            .unwrap();
            let at = crate::session::events::now_ms();
            let mut batch = vec![(
                SessionEvent::RunStarted {
                    run_id: "run".into(),
                    at,
                    workspace_evidence: None,
                    project_root: None,
                    envelope: None,
                    telecom_provenance: crate::gateway::telecom::PersistedTelecomMarker::Ordinary,
                },
                at,
            )];
            if index > 0 {
                batch.push((
                    SessionEvent::RunFinished {
                        run_id: "run".into(),
                        at,
                        outcome: RunOutcome::Completed,
                    },
                    at,
                ));
            }
            store
                .append_batch(&id, 1, &batch, None, Durability::Normal)
                .await
                .unwrap();
        }
        let priority = priority_scopes(&open_sqlite_safe(&path).unwrap()).unwrap();
        assert_eq!(priority.len(), 256);
        assert!(priority
            .iter()
            .any(|(_, scope, _)| scope.session == SessionId::main("priority-0")));
    }
}
