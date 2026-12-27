//! Read-only, incarnation-scoped facts for the live session handlers.

use super::{Position, ScopeKey, Source};
use crate::agents::background_persistence::PersistedRun;
use crate::session::SessionId;
use crate::utils::sqlite_open::open_sqlite_readonly;
use aleph_protocol::sessions::{RecoveryChild, RecoveryRevision, RecoveryTask, SourceLag};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Head {
    pub scope: ScopeKey,
    pub at: Position,
    pub(super) root: Option<PathBuf>,
    cursor: u64,
    source_mask: Option<u8>,
    errors: Vec<(Source, String)>,
}

pub(crate) fn head(db: &Connection, id: &SessionId) -> Option<Head> {
    let raw = serde_json::to_string(id).ok()?;
    let (cursor, source_mask): (u64, Option<u8>) = db
        .query_row(
            "SELECT cursor,source_mask FROM session_continuity_scopes WHERE session_id=?1",
            [raw],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    let (found, scope, at) = super::page(db, cursor.checked_sub(1), 1).ok()?.pop()?;
    #[cfg(unix)]
    let root = super::revocation::root_for(db).ok();
    #[cfg(not(unix))]
    let root = db.path().map(|p| Path::new(p).with_file_name("recovery"));
    let mut errors = Vec::new();
    let mut query = db.prepare("SELECT source,error_code FROM session_continuity_errors WHERE incarnation=?1 AND visibility=?2 ORDER BY source").ok()?;
    let mut rows = query
        .query(params![scope.incarnation.to_string(), at.visibility])
        .ok()?;
    while let Some(row) = rows.next().ok()? {
        let source = serde_json::from_str(&row.get::<_, String>(0).ok()?).ok()?;
        let code = row.get::<_, String>(1).ok()?;
        if matches!(
            code.as_str(),
            "replica_limit_exceeded" | "replica_publication_failed"
        ) {
            errors.push((source, code));
        }
    }
    (found == cursor && &scope.session == id).then_some(Head {
        errors,
        scope,
        at,
        root,
        cursor,
        source_mask,
    })
}

#[derive(Default)]
pub(crate) struct Facts {
    pub attempts: Vec<MemberAttempt>,
    pub revision: RecoveryRevision,
    pub tasks: Vec<RecoveryTask>,
    pub children: Vec<RecoveryChild>,
    pub lag: Vec<SourceLag>,
    pub incomplete: bool,
}

#[cfg(unix)]
fn covered(root: &Path, scope: &ScopeKey) -> Option<Vec<Position>> {
    use super::{
        replica::{Generation, Protection},
        revocation::Local,
    };
    let owner = crate::gateway::security::store::OWNER_USER_ID;
    if scope.owner != owner || scope.workspace != format!("personal:{owner}") || !root.exists() {
        return None;
    }
    let local = Local::open(root, false).ok()?;
    let generation = Generation::reader(root, scope, Protection::Encrypted(&local.key)).ok()?;
    Some(generation.manifest(scope).ok()??.covered)
}

#[cfg(not(unix))]
fn covered(_: &Path, _: &ScopeKey) -> Option<Vec<Position>> {
    None
}

type Read<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) struct MemberAttempt {
    pub index: usize,
    pub agent: String,
    pub run: String,
}

fn tasks(
    path: &Path,
    scope: &str,
    actor: &str,
) -> Read<(u64, Vec<RecoveryTask>, Vec<MemberAttempt>)> {
    if !path.try_exists()? {
        return Ok(Default::default());
    }
    let mut conn = open_sqlite_readonly(path)?;
    let tx = conn.transaction()?;
    if !tx.table_exists(None, "coord_recovery_batches")? {
        return Ok(Default::default());
    }
    let commit = tx.query_row(
        "SELECT COALESCE(MAX(commit_id),0) FROM coord_recovery_batches WHERE scope=?1",
        [scope],
        |r| r.get(0),
    )?;
    let mut stmt = tx.prepare(
        "SELECT t.id, t.status, p.id, t.team_id,
            COALESCE(r.id, CASE WHEN t.team_id IS NOT NULL AND t.owner IS NOT NULL
              AND json_type(t.metadata, '$.direct_member_run_id')='text'
              AND NOT EXISTS(SELECT 1 FROM coord_task_runs x WHERE x.task_id=t.id)
              THEN json_extract(t.metadata, '$.direct_member_run_id') END),
            COALESCE(r.agent_id,t.owner), r.status FROM coord_tasks t
        LEFT JOIN coord_task_runs r ON r.rowid=(SELECT r2.rowid FROM coord_task_runs r2
            WHERE r2.task_id=t.id AND r2.dispatch_phase='sent' ORDER BY r2.rowid DESC LIMIT 1)
        LEFT JOIN coord_task_dependencies d ON d.task_id=t.id
        LEFT JOIN coord_tasks p ON p.id=d.depends_on AND p.recovery_scope=t.recovery_scope
        WHERE t.recovery_scope=?1 ORDER BY t.id,p.id",
    )?;
    let mut rows = stmt.query([scope])?;
    let mut tasks: Vec<RecoveryTask> = vec![];
    let mut attempts = Vec::new();
    let mut teams = None;
    while let Some(row) = rows.next()? {
        let task_id = row.get::<_, String>(0)?;
        if tasks.last().is_none_or(|t| t.task_id != task_id) {
            if let Some(team) = row.get::<_, Option<String>>(3)? {
                if teams.is_none() {
                    teams = Some(open_sqlite_readonly(&path.with_file_name("teams.db"))?);
                }
                let allowed = teams.as_ref().unwrap().query_row(
                    "SELECT owner_user_id,scope_id FROM teams WHERE id=?1",
                    [team],
                    |r| {
                        let owner = r.get::<_, Option<String>>(0)?;
                        let workspace = r.get::<_, Option<String>>(1)?;
                        Ok(crate::gateway::visibility::owner_and_scope_visible_to(
                            owner.as_deref(),
                            workspace.as_deref(),
                            actor,
                        ))
                    },
                );
                if !allowed.unwrap_or(false) {
                    continue;
                }
            }
            if let Some(run) = row.get(4)? {
                attempts.push(MemberAttempt {
                    index: tasks.len(),
                    agent: row.get(5)?,
                    run,
                });
            }
            let status = row.get::<_, String>(1)?;
            crate::tasks::coordination::CoordTaskStatus::from_stored(&status)
                .ok_or("invalid status")?;
            tasks.push(RecoveryTask {
                run: None,
                run_status: row.get(6)?,
                task_id,
                status,
                dependencies: vec![],
            });
        }
        if let Some(parent) = row.get(2)? {
            tasks.last_mut().unwrap().dependencies.push(parent);
        }
    }
    let visible = tasks
        .iter()
        .map(|task| task.task_id.clone())
        .collect::<std::collections::HashSet<_>>();
    for task in &mut tasks {
        task.dependencies.retain(|id| visible.contains(id));
    }
    Ok((commit, tasks, attempts))
}

fn files(
    dir: &Path,
    source: Source,
    scope: &str,
    session: &str,
    instance: Option<uuid::Uuid>,
) -> Read<(u64, Vec<RecoveryChild>)> {
    let log = dir.join(super::export::FILE_LOG);
    if !log.try_exists()? {
        return Ok(Default::default());
    }
    let mut conn = open_sqlite_readonly(&log)?;
    let tx = conn.transaction()?;
    let kind = serde_json::to_string(&source)?;
    let (commit, pending): (u64, bool) = tx.query_row(
        "SELECT COALESCE(MAX(commit_id),0),COALESCE(MAX(pending),0)
         FROM changes WHERE scope=?1 AND source=?2",
        params![scope, kind],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if pending {
        return Err("pending write".into());
    }
    let mut children = vec![];
    if source == Source::Child {
        let mut stmt = tx.prepare("SELECT c.native_id,c.entry,c.token FROM changes c JOIN
            (SELECT native_id,MAX(commit_id) AS last FROM changes WHERE scope=?1 AND source=?2 GROUP BY native_id) h
            ON c.native_id=h.native_id AND c.commit_id=h.last
            WHERE c.scope=?1 AND c.source=?2 AND c.removed=0 ORDER BY c.native_id")?;
        let mut rows = stmt.query(params![scope, kind])?;
        while let Some(row) = rows.next()? {
            let entry = row.get::<_, String>(1)?;
            if Path::new(&entry).file_name().and_then(|s| s.to_str()) != Some(entry.as_str()) {
                return Err("invalid entry".into());
            }
            let path = dir.join(entry).join("state.json");
            if path.parent().is_none_or(Path::is_symlink) || path.is_symlink() {
                return Err("invalid entry".into());
            }
            let value: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
            if value[super::export::TOKEN] != row.get::<_, String>(2)? {
                return Err("changed".into());
            }
            let mut run: PersistedRun = serde_json::from_value(value)?;
            // Lazy delivery has not necessarily tombstoned the previous process's runs yet.
            use crate::agents::background_persistence::RunPhase;
            if run.phase == RunPhase::Running
                && instance
                    .zip(run.generation)
                    .is_some_and(|(current, owner)| current != owner.core_instance)
            {
                run.phase = RunPhase::Abandoned;
            }
            if run.request_id != row.get::<_, String>(0)? || run.root_session != session {
                return Err("changed".into());
            }
            let phase = crate::agents::background_persistence::settled_label(&run);
            let b = run.binding.as_ref();
            children.push(RecoveryChild {
                request_id: run.request_id,
                binding_pending: b.is_none() && run.pending_binding.is_some(),
                parent_run_id: b
                    .or(run.pending_binding.as_ref())
                    .and_then(|v| v.parent_run_id.clone()),
                phase: phase.to_owned(),
                model_provider: b.map(|v| v.provider.clone()),
                model: b.and_then(|v| v.model.clone()),
                session_mode: b.and_then(|v| v.session_mode).map(|m| m.id().to_owned()),
                think_level: b.and_then(|v| v.effort).map(|level| level.id().to_owned()),
                timeout_secs: b.map(|v| v.timeout_secs),
            });
        }
    }
    Ok((commit, children))
}

impl Head {
    pub(crate) fn has_sources(&self) -> bool {
        self.source_mask != Some(0)
    }

    pub(crate) fn facts(&self, instance: Option<uuid::Uuid>) -> Option<Facts> {
        let root = self.root.as_ref()?;
        let data = root.parent()?;
        let key = super::export::source_key(&self.scope, self.at.visibility).ok()?;
        let session = self.scope.session.to_key_string();
        let manifest = covered(root, &self.scope);
        // Visibility retirement resets source cursors without replacing the
        // incarnation. Bind every position independently of replica progress.
        let mut facts = Facts {
            revision: RecoveryRevision {
                visibility: self.at.visibility.to_string(),
                session: self.at.commit.to_string(),
                ..Default::default()
            },
            ..Facts::default()
        };
        for (source, name, dir) in [
            (Source::Session, "session", ""),
            (Source::Task, "task", "coord.db"),
            (Source::Child, "child", "background_subagents"),
            (Source::Queue, "queue", "busy_queue"),
            (Source::Process, "process", "background_processes"),
        ] {
            let position = manifest.as_ref().and_then(|v| {
                v.iter()
                    .find(|p| p.source == source && p.visibility == self.at.visibility)
            });
            let covered = position.map_or(0, |p| p.commit);
            let mut lag = SourceLag {
                source: name.into(),
                covered,
                pending: 0,
                oldest_at_ms: None,
                error_code: self
                    .errors
                    .iter()
                    .find(|(kind, _)| *kind == source)
                    .map(|(_, code)| code.clone())
                    .or_else(|| manifest.is_none().then(|| "replica_unavailable".into())),
            };
            if source == Source::Session {
                // Session commit IDs are shared across all conversations.
                #[cfg(unix)]
                let (_, conn) = super::restore::open_selected_primary(root).ok()?;
                #[cfg(not(unix))]
                let conn = open_sqlite_readonly(&root.with_file_name("sessions.db")).ok()?;
                (lag.pending, lag.oldest_at_ms) = conn
                    .query_row(
                        "SELECT COUNT(*),MIN(e.created_at) FROM session_continuity_batches b
                    LEFT JOIN session_events e ON e.session_id=?1 AND e.seq=b.first_seq
                    WHERE b.scope_cursor=?2 AND b.commit_id>?3 AND b.commit_id<=?4",
                        params![
                            serde_json::to_string(&self.scope.session).ok()?,
                            self.cursor,
                            covered,
                            self.at.commit
                        ],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .ok()?;
            } else {
                let result = if source == Source::Task {
                    tasks(&data.join(dir), &key, &self.scope.owner).map(
                        |(commit, tasks, attempts)| {
                            facts.attempts = attempts;
                            facts.tasks = tasks;
                            commit
                        },
                    )
                } else {
                    files(&data.join(dir), source, &key, &session, instance).map(
                        |(commit, children)| {
                            facts.children.extend(children);
                            commit
                        },
                    )
                };
                let position = match source {
                    Source::Task => &mut facts.revision.task,
                    Source::Child => &mut facts.revision.child,
                    Source::Queue => &mut facts.revision.queue,
                    Source::Process => &mut facts.revision.process,
                    Source::Session => unreachable!(),
                };
                match result {
                    Ok(commit)
                        if commit >= covered
                            && (commit > 0
                                || self
                                    .source_mask
                                    .is_some_and(|mask| mask & source.bit() == 0)) =>
                    {
                        *position = commit.to_string();
                        lag.pending = commit - covered;
                    }
                    _ => {
                        *position = "unavailable".into();
                        facts.incomplete = true;
                        lag.error_code = Some("source_unavailable".into());
                    }
                }
            }
            facts.lag.push(lag);
        }
        Some(facts)
    }
}
